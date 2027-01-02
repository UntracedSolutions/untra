#![forbid(unsafe_code)]
//! Раскладка после правок документа (Blink `SetNeedsLayout` затронутых поддеревьев): серия правок
//! в живой странице даёт ту же геометрию и тот же снимок, что и полная раскладка после каждой.

use std::sync::Arc;
use std::time::Duration;

use untra_dom::layout_count_for_testing as layouts;
use untra_page::{ClipRect, DeviceMetrics, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, ScreenshotParams, Tainting, Url};

#[path = "partial_children.rs"]
mod children;

/// Шрифт страниц: ширина текста не зависит от шрифтов машины.
const AHEM: &[u8] = include_bytes!("../data/Ahem.ttf");

struct Server;

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let (status, ty, body) = if request.url.path() == "/Ahem.ttf" {
            (200, "font/ttf", AHEM.to_vec())
        } else {
            (404, "text/plain", Vec::new())
        };
        reply.send(Ok(Response {
            nav: None,
            status,
            headers: vec![("content-type".into(), ty.into())],
            body,
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
        }));
    }
}

/// Полная пересборка стилей и раскладка без смены дерева: правка `<meta>` — вне точечной.
const FULL: &str = "document.querySelector('meta').toggleAttribute('data-full'); 0";

/// Геометрия каждого элемента документа и открытых теней и каждого текста.
const SNAP: &str = "(() => { const out = [], n = v => Math.round(v * 1000) / 1000, \
    rects = l => [...l].map(r => [r.x, r.y, r.width, r.height].map(n)).join('|'); \
    const walk = r => { for (const e of r.childNodes) { \
        if (e.nodeType === 3) { const g = document.createRange(); g.selectNodeContents(e); out.push('текст ' + rects(g.getClientRects())); } \
        if (e.nodeType !== 1) continue; \
        out.push([e.tagName + '#' + e.id, 'клиент:' + rects(e.getClientRects()), \
            'смещение:' + [e.offsetLeft, e.offsetTop, e.offsetWidth, e.offsetHeight], \
            'внутри:' + [e.clientLeft, e.clientTop, e.clientWidth, e.clientHeight], \
            'прокрутка:' + [e.scrollWidth, e.scrollHeight]].join(' ')); \
        if (e.shadowRoot) walk(e.shadowRoot); walk(e); } }; \
    walk(document); return out.join('\\n'); })()";

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Страница без кадров (у профиля снята частота экрана): раскладку после правки запускает чтение
/// геометрии или снимок, а не кадр; с кадрами — [`frames`].
fn load(html: &str) -> Page {
    let mut prof = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
    prof.screen.refresh_rate = None;
    load_on(html, prof)
}

fn load_as(html: &str, text: &str) -> Page {
    load_on(html, untra_profile::load(text).expect("пример профиля"))
}

fn load_on(html: &str, profile: untra_profile::Profile) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("адрес")),
        loader: Some(Arc::new(Server)),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

/// Геометрия и снимок окна после каждой правки; `full` — с полной раскладкой перед чтением. В
/// своём потоке: на потоке — одна страница.
fn run(html: &str, setup: &str, steps: &[&str], full: bool) -> Vec<(String, Vec<u8>)> {
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut p = load(html);
            assert_eq!(ev(&mut p, "document.fonts.status + document.fonts.check('16px Ahem')"), "loadedtrue");
            assert_eq!(ev(&mut p, &format!("{setup}; 0")), "0", "{setup}");
            std::iter::once(&"0")
                .chain(steps)
                .map(|step| {
                    assert_eq!(ev(&mut p, &format!("{{ {step} }}; 0")), "0", "{step}");
                    idle(&mut p);
                    if full {
                        assert_eq!(ev(&mut p, FULL), "0");
                    }
                    let geometry = ev(&mut p, SNAP);
                    assert!(geometry.lines().count() > 5, "{geometry}");
                    (geometry, p.capture_screenshot(ScreenshotParams::default()).expect("снимок"))
                })
                .collect()
        })
        .join()
        .expect("поток страницы")
    })
}

/// После каждой правки серии — то же, что после полной раскладки; каждая правка видна, кроме
/// перечисленных в `unpainted` — от них изменения снимка не требуется.
fn check(style: &str, body: &str, setup: &str, steps: &[&str], unpainted: &[&str]) {
    let html = format!(
        "<!DOCTYPE html><meta><style id=st>@font-face {{ font-family: Ahem; src: url(/Ahem.ttf) }} body {{ margin: 0; font: 16px/20px Ahem }} {style}</style><body>{body}</body>"
    );
    let live = run(&html, setup, steps, false);
    let full = run(&html, setup, steps, true);
    let mut unseen = Vec::new();
    for (k, step) in std::iter::once(&"загрузка").chain(steps).enumerate() {
        let line = live[k].0.lines().zip(full[k].0.lines()).find(|(a, b)| a != b);
        assert_eq!(line, None, "{step}: {line:?}");
        assert!(live[k].0 == full[k].0, "{step}: разное число строк");
        assert!(live[k].1 == full[k].1, "{step}: снимки разные");
        if k > 0 && full[k] == full[k - 1] && !unpainted.contains(step) {
            unseen.push(*step);
        }
    }
    assert!(unseen.is_empty(), "правки не видны: {unseen:#?}");
}

/// Блоки, строки, плавающие и позиционированные боксы, схлопывание отступов, прокрутка.
#[test]
fn flow_edits() {
    check(
        "#f { float: left; width: 80px; height: 50px; background: silver } #r { position: relative } \
         #abs { position: absolute; right: 5px; bottom: 5px; width: 30px; height: 10px; background: red } \
         #o { overflow: auto; height: 60px; width: 200px } .big { font-size: 30px; line-height: 40px }",
        "<div id=a><p id=p1>First <b id=b>bold</b> text</p><p id=p2>Second</p></div><div id=f></div>\
         <div id=t>Flowing around with text, which takes several lines <i id=i>and more</i></div>\
         <div id=r><div id=abs></div>inside</div><div id=o><div id=oi>scroll</div></div><div id=e></div>",
        "window.mk = (t, x) => { const e = document.createElement(t); e.textContent = x; return e; }",
        &[
            "p1.style.marginTop = '30px'",
            "b.className = 'big'",
            "b.firstChild.data = 'bold and longer'",
            "a.insertBefore(mk('p', 'insert'), p2)",
            "f.style.height = '15px'",
            "f.style.float = 'right'",
            "i.style.display = 'block'",
            "i.style.display = 'none'",
            "i.style.display = ''",
            "abs.style.bottom = '-20px'",
            "r.style.position = 'static'",
            "oi.style.height = '300px'",
            "o.style.overflow = 'visible'",
            "oi.style.height = '20px'",
            "e.append('text')",
            "e.append(mk('span', 'and element'))",
            "e.append(p1)",
            "a.firstElementChild.remove()",
            "a.style.display = 'none'; p2.className = 'big'",
            "a.style.display = ''",
            "t.style.color = 'red'",
            "t.style.background = 'blue'; b.style.width = '10px'",
            "b.style.color = 'green'; e.firstChild.data = 'edit nearby'",
            "document.body.prepend(mk('h1', 'Heading'))",
            "document.body.style.margin = '10px'",
            "document.documentElement.style.fontSize = '20px'; e.style.padding = '1rem'",
            "a.innerHTML = '<p>again <img width=40 height=30></p>tail'",
            "a.replaceChildren()",
        ],
        &[],
    );
}

/// Чтения стилей и несколько перестроек дерева между раскладками.
#[test]
fn edits_between_layouts() {
    check(
        ".w { width: 70px } .w b { display: block; height: 11px } #x::before { content: 'pre' } #x.c::before { content: 'longer' } \
         p { background: #ddd }",
        "<div id=l><p id=p1>1</p><p id=p2>2</p><p id=p3>3</p><p id=p4>4</p></div><div id=x>ex <b>b</b></div><div id=y>why</div>",
        "window.cs = e => getComputedStyle(e).color + getComputedStyle(e).display; \
         window.mk = x => { const e = document.createElement('p'); e.textContent = x; return e; }",
        &[
            "x.className = 'w'; cs(x); cs(x.lastChild)",
            "x.className = ''; cs(x); x.className = 'w c'; cs(x)",
            "l.prepend(mk('new')); cs(p1); p2.remove(); cs(p3); l.append(mk('tail')); cs(p4)",
            "p1.style.height = '40px'; cs(p1); l.prepend(mk('before')); cs(p1)",
            "p1.style.color = 'red'; cs(p1); l.firstChild.remove(); cs(p1); p4.style.height = '50px'",
            "y.append(p3); cs(p3); l.append(p3); cs(p3); p3.firstChild.data = 'moved'",
            "const q = p4; q.remove(); cs(l); q.style.width = '33px'; l.prepend(q); cs(q)",
            "x.lastChild.remove(); cs(x); x.append('t'); cs(x); y.style.paddingLeft = '9px'",
            "l.style.color = 'blue'; cs(p1)",
            "y.style.color = 'green'; cs(y); y.getBoundingClientRect(); y.style.height = '45px'",
        ],
        &[],
    );
}

/// Дети прямо в теневом корне: `counter()` и номера `li` после места правки считаются заново.
#[test]
fn shadow_root_counter_edits() {
    check(
        "",
        "<p>text</p><div id=o></div>",
        "window.q = o.attachShadow({ mode: 'open' }); q.innerHTML = '<style>:host { counter-reset: c 97 } li { list-style: decimal inside; \
         width: max-content } i { counter-increment: c } i::before { content: counter(c) }</style>' + '<li>p</li>'.repeat(9) + '<i></i> <i></i>'; \
         window.mk = (t, x) => { const e = document.createElement(t); e.textContent = x; return e; }; window.at = (t, n) => q.querySelectorAll(t)[n]",
        &[
            "at('li', 0).before(mk('li', 'n'))",
            "at('i', 0).before(mk('i', ''), ' ')",
            "at('i', 0).before('t')",
            "at('li', 9).remove()",
            "at('li', 4).value = 98",
            "at('li', 6).before(mk('li', 'n'))",
            "at('li', 4).remove()",
            "at('i', 1).remove()",
            "q.append(mk('i', ''), 't', mk('li', 'n'))",
        ],
        &[],
    );
}

/// `adoptedStyleSheets` документа и тени (замена списка, `push`, `pop`, порядок), правки принятой
/// таблицы и `media` у `<style>` вперемешку с правками дерева.
#[test]
fn adopted_sheets_and_media_edits() {
    check(
        "p { margin: 0 }",
        "<style id=m media=all>.k { border-left: 11px solid }</style><p id=a class=k>one two</p><div id=o></div><p id=b>three</p>",
        "window.made = t => { const s = new CSSStyleSheet(); s.replaceSync(t); return s; }; \
         window.a1 = made('.k { height: 31px; float: left }'); window.a2 = made('p { margin: 3px 7px } .k { width: 120px }'); \
         window.q = o.attachShadow({ mode: 'open' }); q.innerHTML = '<p class=k>four</p><p>five</p>'; window.last = b",
        &[
            "document.adoptedStyleSheets = [a1]",
            "document.adoptedStyleSheets.push(a2)",
            "a1.replaceSync('.k { padding: 5px; width: 90px }'); a.append(' six')",
            "document.adoptedStyleSheets = [a2, a1]",
            "a2.insertRule('div { line-height: 30px }')",
            "q.adoptedStyleSheets = [a1]; b.remove()",
            "q.adoptedStyleSheets.push(a2)",
            "a2.cssRules[1].style.margin = '13px'; o.after(last)",
            "q.adoptedStyleSheets.pop()",
            "m.media = 'print'",
            "m.media = '(min-width: 1px)'; b.className = 'k'",
            "m.media = '(min-width: 9999px)'",
            "m.media = ''",
            "document.adoptedStyleSheets = []",
        ],
        &[],
    );
}

/// Окно и шрифты сменились вместе с правкой дерева: частичная раскладка держит размеры прежних, и
/// геометрия — как у полной.
#[test]
fn edits_with_viewport_and_font_changes() {
    let html = "<!DOCTYPE html><meta><style>body { margin: 0; font: 16px/20px Late, monospace } p { margin: 0 } #v { width: 50vw }</style>\
        <body><p id=a>one two three four five six seven eight nine ten</p><p id=v>eleven twelve thirteen fourteen</p>\
        <p id=b><span>fifteen</span></p></body>";
    let steps: [(Option<i32>, &str); 7] = [
        (Some(500), "b.append(' q')"),
        (Some(300), "a.append(' q')"),
        (Some(700), "0"),
        (None, "window.late = new FontFace('Late', 'url(/Ahem.ttf)'); document.fonts.add(late); late.load(); b.append(' w')"),
        (None, "document.fonts.delete(late); b.append(' e')"),
        (None, "document.fonts.add(late)"),
        (Some(400), "document.fonts.delete(late); b.lastChild.remove()"),
    ];
    let run = |full: bool| -> Vec<String> {
        let work = || {
            let mut p = load(html);
            let mut out = vec![ev(&mut p, SNAP)];
            for (width, js) in steps {
                if let Some(width) = width {
                    let to = DeviceMetrics { width, height: 600, ..Default::default() };
                    p.set_device_metrics_override(to).expect("метрики");
                }
                assert_eq!(ev(&mut p, &format!("{js}; 0")), "0", "{js}");
                idle(&mut p);
                if full {
                    assert_eq!(ev(&mut p, FULL), "0");
                }
                out.push(ev(&mut p, SNAP));
            }
            out
        };
        std::thread::scope(|s| s.spawn(work).join().expect("поток страницы"))
    };
    let (live, full) = (run(false), run(true));
    for (k, (_, js)) in steps.iter().enumerate() {
        let line = live[k + 1].lines().zip(full[k + 1].lines()).find(|(a, b)| a != b);
        assert_eq!(line, None, "шаг {k}, {js}");
        assert_eq!(live[k + 1], full[k + 1], "шаг {k}, {js}");
        // Абзац, которого правка дерева не касалась, переложен по новым окну и шрифтам.
        let kept = |s: &String| s.lines().find(|l| l.starts_with("P#v ")).map(str::to_string);
        assert_ne!(kept(&live[k]), kept(&live[k + 1]), "шаг {k}, {js}: абзац прежний");
    }
}

/// Контексты, где порядок и обёртки зависят от соседей: flex, grid, таблицы, колонки, списки.
#[test]
fn container_edits() {
    check(
        "#f { display: flex; width: 400px } #g { display: grid; grid-template-columns: 1fr 2fr; width: 300px } \
         #c { columns: 2; width: 300px } td { padding: 2px } .k { border-collapse: collapse } \
         ol { counter-reset: z; list-style-position: inside } li::after { counter-increment: z; content: ' ' counter(z) } q { quotes: 'o' 'c' } * { min-width: 0 }",
        "<div id=f><div id=f1>one</div>bare<div id=f2>two</div></div><div id=g><p id=g1>1</p><p id=g2>2</p><p>3</p></div>\
         <table id=t border=1><tr id=tr><td id=t1>a</td><td>b</td></tr><tr><td id=t2>v</td><td>g</td></tr></table>\
         <div id=c><p id=c1>column</p><p>other</p></div><ol id=o><li id=o1>p</li><li>r</li></ol><p id=z>pre <q id=q>quote</q></p>",
        "window.mk = (t, x) => { const e = document.createElement(t); e.textContent = x; return e; }",
        &[
            "f1.style.flex = '1'",
            "f1.firstChild.data = 'one and one more'",
            "f2.style.order = '-1'",
            "f.append('tail')",
            "f.insertBefore(mk('b', 'b'), f1)",
            "f.style.flexDirection = 'column'",
            "g1.style.height = '50px'",
            "g.append(mk('p', '4'))",
            "g2.style.display = 'none'",
            "t1.firstChild.data = 'long cell'",
            "t2.style.height = '40px'",
            "t2.setAttribute('colspan', '2')",
            "t2.width = 300",
            "tr.append(mk('td', 'fresh'))",
            "t.className = 'k'",
            "tr.remove()",
            "c1.style.height = '70px'",
            "c.append(mk('p', 'third'))",
            "o.prepend(mk('li', 'first'))",
            "o1.value = 70",
            "o.start = 33",
            "o.reversed = true; o.removeAttribute('start')",
            "o1.style.display = 'block'",
            "q.append(mk('q', 'nested'))",
            "q.remove()",
        ],
        &[],
    );
}

/// Поля форм, `details`, `fieldset`, `ruby`: содержимое бокса — из состояния и атрибутов.
#[test]
fn control_edits() {
    check(
        "input, textarea, select, button { font: 16px/20px Ahem } fieldset { width: 200px }",
        "<form id=fm><input id=i value=a><input id=k type=checkbox><textarea id=ta rows=2>text</textarea>\
         <select id=s><option id=o1>one<option id=o2>longer<optgroup id=og label=g><option>three</optgroup></select><button id=b>bt</button></form>\
         <fieldset id=fs><legend id=lg>legend</legend><p id=fp>field</p></fieldset>\
         <details id=d><summary id=sm>total</summary><p>inside</p></details><ruby id=rb>字<rt id=rt>ji</rt></ruby>\
         <progress id=pr max=10 value=3></progress>",
        "0",
        &[
            "i.value = 'b and v'",
            "i.size = 5",
            "i.type = 'button'",
            "i.type = 'text'; i.value = ''; i.placeholder = 'hint text'",
            "k.checked = true",
            "ta.value = 'another'",
            "ta.rows = 5",
            "s.selectedIndex = 1",
            "s.size = 3",
            "s.multiple = true",
            "og.label = 'group with a long name'",
            "o1.textContent = 'the longest item of this list'",
            "s.multiple = false; s.size = 0",
            "b.firstChild.data = 'button'",
            "lg.style.fontSize = '30px'",
            "fp.style.height = '60px'",
            "d.open = true",
            "sm.append(' details')",
            "d.open = false",
            "rt.firstChild.data = 'long reading'",
            "rb.append('kan')",
            "pr.value = 8",
            "fm.reset(); i.style.width = '50px'",
        ],
        &[
            "i.value = 'b and v'",
            "k.checked = true",
            "ta.value = 'another'",
            "s.selectedIndex = 1",
            "s.multiple = true",
            "pr.value = 8",
        ],
    );
}

/// Скрытые пункты и их содержимое входят в ширину `select` (Blink `MenuListIntrinsicInlineSize`:
/// тексты всех пунктов), прочитан их стиль или нет.
#[test]
fn hidden_option_edits() {
    check(
        "select { font: 16px/20px Ahem }",
        "<select id=s><option>one</select><i>x</i><select id=l size=4><option>one</select><i>y</i>",
        "mk = (t, h, ...c) => { const e = document.createElement(t); e.hidden = h; e.append(...c); return e }; \
         cs = (...l) => l.forEach(e => getComputedStyle(e).color); \
         s.append(og = mk('optgroup', true), mk('option', false, 'two', b = mk('b', true, 'in'))); \
         l.append(mk('option', false, 'two', lb = mk('b', true, 'in')), lo = mk('option', true, 'three')); cs(og, b, lb, lo)",
        &[
            "og.append(o = mk('option', false, 'a long option')); cs(o)",
            "o.firstChild.data = 'an even longer option'; cs(o)",
            "o.append(u = mk('u', true, ' with a tail')); cs(u)",
            "u.append(' more')",
            "og.replaceChildren()",
            "b.firstChild.data = ' inside an option'",
            "b.append(' and more')",
            "b.remove()",
            "lb.firstChild.data = ' inside an option'",
            "lb.append(' and more')",
            "lb.remove()",
        ],
        &[],
    );
}

/// Смены стиля не через атрибуты: таблицы, фокус, анимации, переменные, цвета ссылок, `:has()`.
#[test]
fn indirect_style_edits() {
    check(
        "#v { --h: 10px } #v p { height: var(--h); background: silver } .n p { margin: 0 } \
         #u:focus { padding: 7px } #w:has(.y) { width: 90px } a { display: block } #n > p:nth-child(2) { height: 33px } p:empty { height: 5px }",
        "<a id=u href=#>link</a><div id=v><p id=v1>vari</p><p>able</p></div><div id=w><span id=wi>has</span></div>\
         <div id=n><p id=n1>1</p><p>2</p><p>3</p></div><p id=em></p><div id=an>animation</div>",
        "window.sh = st.sheet; window.a1 = null",
        &[
            "v.style.setProperty('--h', '25px')",
            "v.className = 'n'",
            "u.focus()",
            "u.blur()",
            "wi.className = 'y'",
            "n1.remove()",
            "em.append('t')",
            "sh.insertRule('#w { height: 44px }', sh.cssRules.length)",
            "sh.insertRule('#v1::before { content: \"pre \" }', sh.cssRules.length)",
            "sh.deleteRule(sh.cssRules.length - 1)",
            "sh.insertRule('.late::after { content: \"\"; display: block; height: 8px }', sh.cssRules.length); v.offsetWidth; em.className = 'late'",
            "sh.cssRules[3].style.height = '12px'",
            "const c = new CSSStyleSheet(); c.replaceSync('#n { padding: 6px }'); document.adoptedStyleSheets = [c]",
            "document.adoptedStyleSheets = []",
            "a1 = an.animate([{ marginLeft: '0px' }, { marginLeft: '100px' }], 1000); a1.pause(); a1.currentTime = 500",
            "a1.currentTime = 750",
            "a1.cancel()",
            "a1 = an.animate([{ color: 'red' }, { color: 'blue' }], 1000); a1.pause(); a1.currentTime = 500",
            "a1.currentTime = 900; v1.style.height = '31px'",
            "a1.cancel(); a1 = an.animate({ height: ['0px', '80px'] }, { duration: 1000, pseudoElement: '::before' }); \
             sh.insertRule('#an::before { content: \"\"; display: block }', sh.cssRules.length); a1.pause(); a1.currentTime = 500",
            "document.body.setAttribute('link', 'lime'); u.style.height = '30px'",
            "document.body.append(Object.assign(document.createElement('style'), { textContent: 'p { height: 9px !important }' }))",
            "document.body.lastChild.remove()",
        ],
        &[],
    );
}

/// Страница, где смена `opacity` и анимации идут вперемешку с правками дерева: `a` перекрыт соседом
/// (порядок наложения зависит от контекста), у `k` правило `::before` сначала не подходит.
const MIXED_STYLE: &str = "p { margin: 3px 0 } #a { width: 200px; height: 30px; background: blue } \
    #n { width: 150px; height: 30px; margin-top: -15px; background: lime } #g { background: silver } #g::before { content: 'pre ' } \
    #f { float: left; width: 40px; height: 25px; background: teal } .no::before { content: 'x'; display: block } \
    @keyframes fade { from { opacity: .1 } to { opacity: .9 } } @keyframes grow { from { opacity: .3; width: 60px } to { opacity: .7; width: 260px } }";
const MIXED_BODY: &str = "<div id=s><div id=a>one</div><div id=n>two</div></div><div id=l><p>1</p><p>2</p><p>3</p></div>\
    <div id=f></div><div id=t>text</div><div id=g>gray</div><div id=k>last</div>";
const MIXED_SETUP: &str = "window.mk = x => { const e = document.createElement('p'); e.textContent = x; return e; }; \
    window.read = () => document.body.offsetHeight; window.cs = e => getComputedStyle(e).opacity; window.an = null; \
    window.run = (e, k, o) => { an = e.animate(k, { duration: 1000, ...o }); an.pause(); an.currentTime = 100 }";

/// Скругления и круглые отсечения: правка самих радиусов и `overflow`, а процентные радиусы — и от правки
/// содержимого, от которой меняется размер бокса или его строчных фрагментов.
#[test]
fn radius_and_clip_edits() {
    check(
        "#o { overflow: hidden; width: 120px; border-radius: 20px / 30% } #c { background: teal; height: 50px } \
         #p { border-radius: 50%; background: gold; border: 3px solid navy; width: 90px } #s { border-radius: 40%; background: pink } \
         #m { mix-blend-mode: multiply; background: silver; height: 20px }",
        "<div id=o><div id=c>clipped</div><div id=m></div></div><div id=p>round</div><div id=t>line <span id=s>inline</span> tail</div><div id=e></div>",
        "window.mk = (t, x) => { const e = document.createElement(t); e.textContent = x; return e; }",
        &[
            "o.style.borderRadius = '35px'",
            "o.append(mk('p', 'taller'))",
            "p.append(mk('div', 'more lines'))",
            "p.style.borderTopLeftRadius = '0'; e.append('nearby')",
            "s.firstChild.data = 'inline text that is long enough to take two lines of the window or even more than two of them'",
            "s.style.borderRadius = '9px'; o.lastChild.remove()",
            "o.style.overflow = 'visible'",
            "o.style.overflow = 'clip'; c.style.height = '70px'",
            "m.style.transform = 'translate(3px, 2px)'; e.append(mk('p', 'after'))",
            "m.append(mk('p', 'in group')); o.style.borderRadius = '50% 10px'",
            "o.style.borderRadius = '0'; p.style.borderRadius = '0'; s.remove()",
        ],
        &[],
    );
}

/// Правка, которую раскладка не читает (`opacity`, кадр анимации), — до чтения геометрии, после него и
/// в одной пачке с правкой дерева: частичная раскладка отдаёт отрисовке и её.
#[test]
fn paint_only_changes_between_edits() {
    check(
        MIXED_STYLE,
        MIXED_BODY,
        MIXED_SETUP,
        &[
            "a.style.opacity = '.5'",
            "a.style.opacity = '.3'; read(); l.append(mk('tail'))",
            "l.firstChild.remove(); read(); a.style.opacity = '.6'",
            "a.style.opacity = '.2'; read(); s.before(mk('new'))",
            "a.style.opacity = '.4'; read(); t.firstChild.data = 'text and more'; read(); a.style.opacity = '.7'; read()",
            "a.style.opacity = '1'; l.prepend(mk('head'))",
            "a.style.opacity = '.8'; cs(a); l.append(a)",
            "a.style.opacity = '.1'; read(); s.prepend(a); read()",
            "a.style.opacity = '.9'; read(); k.className = 'no'",
            "a.style.opacity = '.5'; read(); a.style.opacity = '1'; read(); l.lastChild.remove()",
            "run(g, [{ opacity: .2 }, { opacity: .8 }]); read(); t.firstChild.data = 'short'",
            "an.currentTime = 500; read(); l.append(mk('while fading'))",
            "an.currentTime = 700; cs(g); g.append(' inside')",
            "an.currentTime = 800; read(); l.lastChild.remove(); read(); an.currentTime = 300; read()",
            "an.currentTime = 900; read(); l.prepend(g)",
            "an.cancel(); read(); f.style.height = '45px'",
            "run(g, [{ color: 'red' }, { color: 'blue' }], { pseudoElement: '::before' }); read(); l.append(mk('pseudo'))",
            "an.currentTime = 800; read(); k.before(g); read()",
            "an.cancel(); run(a, [{ opacity: 1, width: '80px' }, { opacity: .4, width: '180px' }]); t.append('!')",
            "an.currentTime = 0; s.append(mk('at one'))",
            "an.currentTime = 600; read(); s.lastChild.remove()",
            "an.cancel(); a.style.opacity = '.3'; read(); a.remove()",
        ],
        &[],
    );
}

/// Геометрия и пиксели после каждой задачи страницы, пока идут анимации и скрипт кадра правит дерево;
/// `full` — с полной раскладкой перед чтением.
fn frames(full: bool) -> Vec<(String, Vec<u8>)> {
    let html = format!(
        "<!DOCTYPE html><meta><style>@font-face {{ font-family: Ahem; src: url(/Ahem.ttf) }} body {{ margin: 0; font: 16px/20px Ahem }} {MIXED_STYLE}</style><body>{MIXED_BODY}</body>"
    );
    std::thread::scope(|s| {
        s.spawn(|| {
            // Кадры идут только у профиля с частотой экрана.
            let mut p = load_as(&html, include_str!("../../../profile/examples/linux-x64-cft157-ref.json"));
            let start = "window.i = 0; g.style.animation = 'fade 300ms linear'; n.style.animation = 'grow 400ms linear'; \
                const step = () => { switch (++i % 6) { \
                    case 0: l.append(mk('frame ' + i)); break; \
                    case 1: t.firstChild.data += ' x'; read(); break; \
                    case 2: a.style.opacity = i % 4 ? '.5' : '1'; break; \
                    case 3: read(); l.firstChild.remove(); break; \
                    case 4: a.style.opacity = '.' + i % 9; read(); g.append(' y'); break; \
                    case 5: k.classList.toggle('no'); read(); s.append(a) } \
                    if (i < 30) requestAnimationFrame(step) }; requestAnimationFrame(step)";
            assert_eq!(ev(&mut p, &format!("{MIXED_SETUP}; {{ {start} }}; 0")), "0");
            let one = RunLimits { max_tasks: 1, max_time: Duration::from_secs(10) };
            let clip = Some(ClipRect { x: 0.0, y: 0.0, width: 420.0, height: 420.0 });
            let mut out = Vec::new();
            for _ in 0..500 {
                let done = p.run_until_idle(one) == RunOutcome::Idle;
                if full {
                    assert_eq!(ev(&mut p, FULL), "0");
                }
                let shot = p.capture_screenshot_pixels(ScreenshotParams { clip, ..ScreenshotParams::default() }).expect("снимок");
                out.push((format!("кадр {}\n{}", ev(&mut p, "i"), ev(&mut p, SNAP)), shot.rgba));
                if done {
                    break;
                }
            }
            assert_eq!(ev(&mut p, "i"), "30", "кадры прошли");
            out
        })
        .join()
        .expect("поток страницы")
    })
}

#[test]
fn edits_in_animation_frames() {
    let (live, full) = (frames(false), frames(true));
    assert_eq!(live.len(), full.len(), "задач");
    for (n, (a, b)) in live.iter().zip(&full).enumerate() {
        let line = a.0.lines().zip(b.0.lines()).find(|(a, b)| a != b);
        assert_eq!(line, None, "задача {n}, {}", b.0.lines().next().unwrap_or_default());
        assert!(a == b, "задача {n}, {}: снимки разные", b.0.lines().next().unwrap_or_default());
    }
    let pictures: std::collections::BTreeSet<_> = full.iter().map(|f| &f.1).collect();
    assert!(pictures.len() > 25, "разных снимков {}", pictures.len());
}

/// Раскладок ровно столько, сколько правок дерева и снимков после смены одной отрисовки: частичная
/// раскладка берёт новые стили и снимок после неё ещё одной не требует, а кадр анимации `opacity`,
/// прочитанный только геометрией, раскладки не запускает.
#[test]
fn opacity_frames_around_edits_do_not_lay_out() {
    let html = format!("<!DOCTYPE html><style>body {{ margin: 0; font: 16px/20px Ahem }} {MIXED_STYLE}</style><body>{MIXED_BODY}</body>");
    let mut p = load(&html);
    ev(&mut p, &format!("{MIXED_SETUP}; run(g, [{{ opacity: .2 }}, {{ opacity: .8 }}]); read()"));
    p.capture_screenshot(ScreenshotParams::default()).expect("снимок");
    let count = |p: &mut Page, js: &str| {
        let before = layouts();
        if js.is_empty() {
            p.capture_screenshot(ScreenshotParams::default()).expect("снимок");
        } else {
            assert!(!ev(p, js).starts_with("ошибка"), "{js}");
        }
        layouts() - before
    };
    for (step, js, want) in [
        ("кадр", "an.currentTime = 200; read()", 0),
        ("правка", "l.append(mk('one')); read()", 1),
        ("снимок после правки", "", 0),
        ("кадр после правки", "an.currentTime = 300; read()", 0),
        ("смена значения", "a.style.opacity = '1'; read()", 0),
        ("снимок после кадра", "", 1),
        ("второй снимок", "", 0),
        ("кадр и правка", "an.currentTime = 400; read(); t.firstChild.data = 'long text'; read()", 1),
        ("снимок после них", "", 0),
        ("кадр и правка сразу", "an.currentTime = 500; l.firstChild.remove(); read()", 1),
        ("снимок после них", "", 0),
    ] {
        assert_eq!(count(&mut p, js), want, "{step}: {js}");
    }
}

/// Тени и слоты, запросы контейнеров, изображения и вертикальное письмо.
#[test]
fn special_tree_edits() {
    let svg = |w: u32, h: u32| {
        format!("data:image/svg+xml,<svg xmlns=%22http://www.w3.org/2000/svg%22 width=%22{w}%22 height=%22{h}%22><rect width=%229%22 height=%229%22/></svg>")
    };
    let small = format!("im.src = '{}'", svg(30, 20));
    let large = format!("im.src = '{}'", svg(60, 45));
    let both = format!("im.src = '{}'; im.after('near')", svg(35, 15));
    let marker = format!("bg.style.setProperty('--i', 'url(\"{}\")')", svg(24, 32));
    check(
        "#q { container-type: inline-size; width: 200px } @container (min-width: 250px) { #qi { height: 50px } } \
         #bg::before { content: var(--i, 'none') } dialog { padding: 0 } #vw { height: 100px }",
        "<div id=h><b id=hs slot=s>slot</b><i id=hd>unnamed</i></div><div id=q><div id=qi>c</div></div>\
         <img id=im><div id=bg>picture</div><dialog id=dl>window</dialog><div id=vw><p id=vi>down</p></div>",
        "h.attachShadow({ mode: 'open' }).innerHTML = '<style>:host(.on) { padding: 4px } p { margin: 2px }</style>\
            <p id=sp><slot name=s></slot></p><slot></slot>'",
        &[
            "hs.firstChild.data = 'slot longer'",
            "hs.slot = ''",
            "hs.slot = 's'; h.shadowRoot.getElementById('sp').style.paddingLeft = '20px'",
            "h.className = 'on'",
            "h.append('text to slot')",
            "h.shadowRoot.getElementById('sp').append('more')",
            "q.style.width = '300px'",
            "qi.firstChild.data = 'container'; q.style.width = '220px'",
            &small,
            &large,
            &both,
            "im.alt = 'no picture'; im.src = 'data:,'",
            &marker,
            "dl.open = true",
            "dl.append(' bigger')",
            "vi.style.height = '40px'; dl.open = false",
            "vw.style.writingMode = 'vertical-rl'",
            "vi.firstChild.data = 'top to bottom'",
            "vw.remove()",
        ],
        &[],
    );
}

/// Полоса прокрутки живёт, пока жив бокс (Blink `PaintLayerScrollableArea`): содержимое влезает
/// без полосы и не влезает с ней, поэтому виден каждый новый бокс. Числа — Chrome 157 Linux.
#[test]
fn scrollbars_live_with_the_box() {
    let html = "<!DOCTYPE html><style>.b { width: 200px; height: 100px; overflow: auto; margin: 5px } \
        .i { display: inline-block; width: 62px; height: 50px; vertical-align: top } .x { height: 300px }</style><body>\
        <div class=b id=a></div><div id=b></div><p id=o>o</p>";
    let mut p = load_as(html, include_str!("../../../profile/examples/linux-x64-cft157-ref.json"));
    ev(&mut p, "s = a.style; read = () => a.clientWidth + '/' + a.scrollHeight; 0");
    let items = "a.innerHTML = '<span class=i></span>'.repeat(6); read()";
    assert_eq!(ev(&mut p, items), "200/100", "новый бокс");
    // Правка, обратная к ней, полоса после той и после другой.
    let steps = [
        ("o.textContent = 'oo'", "", "185/150 185/150"),
        ("s.color = 'red'", "s.color = ''", "185/150 185/150"),
        ("s.float = 'left'", "s.float = ''", "185/150 185/150"),
        ("s.position = 'absolute'", "s.position = ''", "185/150 185/150"),
        ("document.documentElement.style.fontSize = '17px'", "", "185/150 185/150"),
        ("b.before(document.createElement('table'))", "", "185/150 185/150"),
        ("s.display = 'flow-root'", "s.display = ''", "200/100 200/100"),
        ("s.display = 'inline-block'", "s.display = ''", "200/100 200/100"),
        ("s.display = 'grid'", "s.display = ''", "185/300 200/100"),
        ("s.overflow = 'hidden'", "s.overflow = ''", "200/100 200/100"),
        ("s.overflow = 'visible'", "s.overflow = ''", "200/100 200/100"),
        ("document.body.append(a)", "", "200/100 200/100"),
        ("document.body.style.display = 'flex'", "document.body.style.display = ''", "200/100 200/100"),
        ("document.body.style.display = 'none'", "document.body.style.display = ''", "0/0 200/100"),
    ];
    for (edit, back, want) in steps {
        ev(&mut p, "a.innerHTML = '<div class=x></div>'; read()");
        assert_eq!(ev(&mut p, items), "185/150", "до: {edit}");
        let got = [edit, back].map(|e| ev(&mut p, &format!("{e}; read()"))).join(" ");
        assert_eq!(got, want, "{edit}");
    }
}

/// `start`, `reversed` у `ol` и `value` у `li` меняют номера уже разложенного списка. Числа — Chrome
/// 157.0.8103.78 (linux64).
#[test]
fn list_numbers_follow_attributes() {
    let html = "<!DOCTYPE html><style>@font-face { font-family: Ahem; src: url(/Ahem.ttf) } \
        body { margin: 0; font: 16px/1 Ahem } ol { margin: 0; padding: 0; list-style: decimal inside }</style><body>\
        <ol id=o><li><span>x</span><li id=l><span>x</span></ol>";
    let mut p = load(html);
    assert_eq!(ev(&mut p, "document.fonts.status + document.fonts.check('16px Ahem')"), "loadedtrue");
    ev(&mut p, "read = () => [...document.querySelectorAll('span')].map(s => s.offsetLeft).join(); 0");
    assert_eq!(ev(&mut p, "read()"), "48,48", "1, 2");
    let steps = [
        ("o.start = 10", "64,64"),
        ("o.start = 9", "48,64"),
        ("o.reversed = true", "48,48"),
        ("o.start = 10", "64,48"),
        ("o.reversed = false", "64,64"),
        ("l.value = 100", "64,80"),
        ("l.removeAttribute('value')", "64,64"),
        ("o.removeAttribute('start')", "48,48"),
    ];
    for (edit, want) in steps {
        assert_eq!(ev(&mut p, &format!("{edit}; read()")), want, "{edit}");
    }
}

/// Счётчик `list-item`, который `ol` заводит по имени тега, виден и следующим соседям списка: их
/// номера меняются с `start` пустого `ol`.
#[test]
fn list_start_reaches_siblings() {
    check(
        "ol { margin: 0 } #o li { display: block } .i { display: list-item; list-style: decimal inside }",
        "<div><ol id=o><li>block</ol><li class=i>one</li><p class=i>two</p></div><div><span id=w style='display: contents'><ol id=q></ol></span><li class=i>three</li></div>",
        "0",
        &["o.start = 10", "o.start = 1000", "o.removeAttribute('start')", "q.start = 10", "q.start = 1000", "q.removeAttribute('start')"],
        &[],
    );
}

/// `letter-spacing`, `word-spacing`, `tab-size` и `text-indent` меняют разбиение строк, а отступ
/// зависит и от соседей: первая строка анонимного блока — с отступом, только пока он первый.
#[test]
fn text_spacing_edits() {
    check(
        "div { width: 200px } pre { margin: 0; font: inherit } #n { width: 90px } #ib { display: inline-block }",
        "<div id=a>First words <b id=b>of a line</b> wrapped</div><pre id=t>a\tb\tc</pre>\
         <div id=m>anonymous text<p id=p>inner block</p>tail of the block</div>\
         <div id=n>iii WWW lil MMMM</div><div>text <span id=ib>box with words</span> after</div>",
        "0",
        &[
            "a.style.letterSpacing = '3px'",
            "b.style.letterSpacing = '-5px'",
            "b.style.wordSpacing = '20px'",
            "a.style.wordSpacing = '12px'",
            "b.firstChild.data = 'of one more line'",
            "a.style.textIndent = '40px'",
            "a.style.textIndent = '25%'",
            "a.style.width = '260px'",
            "a.style.textIndent = '30px hanging'",
            "a.style.letterSpacing = a.style.wordSpacing = ''",
            "t.style.tabSize = '2'",
            "t.style.tabSize = '70px'",
            "t.style.letterSpacing = '4px'",
            "t.style.textIndent = '10px each-line'",
            "t.firstChild.data = 'a\\tb\\nc\\td'",
            "m.style.textIndent = '50px'",
            "m.prepend(document.createElement('p')); m.firstChild.textContent = 'new first'",
            "m.firstChild.remove()",
            "p.style.display = 'inline'",
            "p.style.display = ''",
            "m.firstChild.data = ''",
            "n.style.letterSpacing = '-18px'",
            "n.style.width = '30px'",
            "n.style.letterSpacing = '-13px'",
            "n.firstChild.data = 'WWW iii MMMM'",
            "n.style.wordSpacing = '-30px'",
            "n.style.letterSpacing = '0px'",
            "ib.style.wordSpacing = '9px'",
            "ib.style.textIndent = '15px'",
            "document.body.style.letterSpacing = '1px'",
            "document.body.style.textIndent = '5px'",
        ],
        &[],
    );
}

/// Элементы с одинаковыми правилами берут готовый стиль друг у друга; раскладка и снимок — те же,
/// что при полном вычислении: во втором документе у каждого элемента и `::before` есть своё правило
/// (начальное значение), и общего стиля у них нет. Правки меняют наследуемые интервалы у части
/// родителей и у псевдоэлементов.
#[test]
fn text_spacing_with_shared_styles() {
    let style = "body { font: 16px/20px Ahem; margin: 0 } section { width: 230px; tab-size: 3 } .t { letter-spacing: 1px } \
        .w { word-spacing: 0.5em } .i { text-indent: 1.5em } .i b { display: inline-block } \
        pre { margin: 0; font: inherit } .t p { margin: 1px } i::before { content: 'x y ' } \
        .f p::first-letter { letter-spacing: 6px }";
    let group = |id: &str| {
        format!(
            "<section id={id}><p>some words <b>in bold</b> text</p><p>some words <i>and more</i> of it</p>\
             <pre>a\tb\tc</pre></section>"
        )
    };
    let body: String = ["s1", "s2", "s3", "s4"].map(group).concat();
    let steps = [
        "s1.className = s2.className = 't'",
        "s3.className = 't w'",
        "s2.className = 't w i'",
        "s4.style.letterSpacing = '1px'",
        "s4.style.letterSpacing = '-3px'",
        "s1.style.fontSize = '20px'; s1.className = 'w i'",
        "s3.style.textIndent = '30px hanging'",
        "s2.style.tabSize = '50px'; s4.style.tabSize = '5'",
        "s1.className = s2.className = s3.className = s4.className = 't f'",
        "document.body.className = 'i'",
    ];
    let html = |own: &str| {
        format!(
            "<!DOCTYPE html><meta><style>@font-face {{ font-family: Ahem; src: url(/Ahem.ttf) }} {style} {own}</style>\
             <body>{body}</body>"
        )
    };
    let shared = run(&html(""), "0", &steps, false);
    // Правило на каждый элемент — по его месту: `scroll-margin-top` на раскладку не влияет.
    let own: String = (1..=4)
        .flat_map(|s| {
            ["", "p:nth-child(1)", "p:nth-child(1) b", "p:nth-child(2)", "p:nth-child(2) i", "p:nth-child(2) i::before", "pre"]
                .map(|e| format!("#s{s} {e} {{ scroll-margin-top: 0px }} "))
        })
        .collect();
    let full = run(&html(&own), "0", &steps, true);
    for (k, step) in std::iter::once(&"загрузка").chain(&steps).enumerate() {
        let line = shared[k].0.lines().zip(full[k].0.lines()).find(|(a, b)| a != b);
        assert_eq!(line, None, "{step}");
        assert!(shared[k] == full[k], "{step}: снимки разные");
        assert!(k == 0 || full[k].0 != full[k - 1].0, "правка не видна: {step}");
    }
}

/// Стили внутри `display: none` меняются до показа, вместе с ним и после повторного скрытия: порция
/// правок одна или две, стили прочитаны или нет; дети `display: contents`, псевдоэлементы, слот и тень.
#[test]
fn styles_changed_in_display_none() {
    let inner = "l.style.height = '33px'; l.className = 'on'; m.style.marginTop = '7px'; m.style.visibility = 'visible'";
    let back = "l.style.height = ''; l.className = ''; m.style.marginTop = ''; m.style.visibility = ''";
    let read = "for (const e of [n, c, l, m, s, w]) { getComputedStyle(e).height; getComputedStyle(e, '::before').content }";
    let slot = "s.style.width = '55px'; q.style.paddingLeft = '9px'";
    let unslot = "s.style.width = ''; q.style.paddingLeft = ''";
    let mut steps = Vec::new();
    for r in ["", read] {
        steps.extend([
            // Правка и показ в одной порции, в обоих порядках.
            format!("n.className = 'hide'; {r}"),
            format!("{inner}; {r}; n.className = ''; {r}"),
            format!("n.className = 'hide'; {r}; {back}"),
            format!("n.className = ''; {r}; {inner}"),
            // Показ в следующей порции.
            format!("n.className = 'hide'; {r}; 0"),
            format!("{back}; {r}; 1"),
            format!("n.className = ''; {r}; 1"),
            // `display: contents` у предка и у корня скрытого поддерева.
            format!("n.className = 'hide'; {r}; 2"),
            format!("{inner}; c.style.display = 'block'; {r}"),
            format!("n.className = 'cont'; {r}"),
            format!("c.style.display = ''; {back}; {r}"),
            format!("n.className = ''; {r}; 3"),
            // Скрыт хозяин тени, затем слот внутри неё.
            format!("w.className = 'hide'; {r}"),
            format!("{slot}; {r}"),
            format!("w.className = ''; {r}"),
            format!("sl.style.display = 'none'; {r}"),
            format!("{unslot}; {r}"),
            format!("sl.style.display = ''; {r}"),
        ]);
    }
    let hidden: Vec<String> = steps
        .iter()
        .filter(|s| {
            [format!("{back}; "), format!("{inner}; c."), format!("{slot}; "), format!("{unslot}; ")].iter().any(|p| s.starts_with(p.as_str()))
        })
        .cloned()
        .collect();
    let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
    let hidden: Vec<&str> = hidden.iter().map(String::as_str).collect();
    check(
        ".hide { display: none } .cont { display: contents } #c { display: contents } #m { visibility: hidden; background: lime } \
         #l { background: silver } .on::before { content: 'pre'; display: block; background: red }",
        "<div id=a>before</div><div id=n><div id=c><p id=l>first</p><p id=m>second</p></div>text</div>\
         <div id=w><span id=s style='display: inline-block; background: aqua'>slotted</span></div><div id=z>after</div>",
        "w.attachShadow({ mode: 'open' }).innerHTML = '<div id=q><slot id=sl></slot></div>'; \
         window.q = w.shadowRoot.getElementById('q'); window.sl = w.shadowRoot.getElementById('sl')",
        &steps,
        &hidden,
    );
}

/// Элемент попадает внутрь `display: none` и выходит оттуда без смены `display` у предков: перенос в
/// скрытый контейнер, другой слот, смена имени слота, скрытая обёртка.
#[test]
fn moves_into_display_none() {
    let read = "for (const e of [n, s, i, z]) { getComputedStyle(e).height; getComputedStyle(e, '::before').content }";
    let mut steps = Vec::new();
    for r in ["", read] {
        steps.extend([
            format!("s.slot = 'x'; {r}"),
            format!("s.slot = ''; {r}"),
            format!("{r}; hid.name = ''; vis.name = 'x'; {r}"),
            format!("{r}; hid.name = 'x'; vis.name = ''; {r}"),
            format!("n.append(i); {r}"),
            format!("document.body.append(i); {r}"),
            format!("{{ const d = document.createElement('div'); d.className = 'hide'; z.before(d); d.append(i); {r} }}"),
            format!("z.after(i); {r}"),
            format!("s.slot = 'none'; {r}"),
            format!("s.slot = ''; {r}"),
        ]);
    }
    let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
    check(
        ".hide { display: none } #s { display: inline-block; height: 30px; background: aqua } #i { background: lime } #i::before { content: 'pre' }",
        "<div id=w><b id=s>slotted</b></div><div id=n class=hide>hidden</div><p id=i>moved</p><div id=z>after</div>",
        "w.attachShadow({ mode: 'open' }).innerHTML = '<div><slot id=vis></slot></div><div style=\"display: none\"><slot id=hid name=x></slot></div>'; \
         window.vis = w.shadowRoot.getElementById('vis'); window.hid = w.shadowRoot.getElementById('hid')",
        &steps,
        &[],
    );
}
