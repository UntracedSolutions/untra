//! Смена таблиц стилей вместе с правками дерева (Blink `StyleEngine::UpdateActiveStyle`:
//! `ApplyRuleSetChanges` поверх накопленной инвалидации) — без полной пересборки стилей. Стили
//! после каждого шага сверяются со страницей, где тот же шаг всегда пересобирает всё с нуля.

use std::sync::Arc;
use std::time::Duration;
use untra_dom::{style_rebuild_count_for_testing as rebuilds, style_recalc_count_for_testing as recalcs};
use untra_page::{DeviceMetrics, LoadOptions, MouseAction, MouseButton, MouseInput, Page, RunLimits, RunOutcome};

/// `<meta>` и `zz` — для полной пересборки ([`FULL`]). `s1`–`s4` спорят за одни элементы; `x1`, `x2`
/// вставляются и снимаются; `ad`, `sad` — конструируемые; `ss` — таблица тени.
const HTML: &str = "<!DOCTYPE html><meta><style id=zz></style><style>body { margin: 0 } b, i, u, span { display: block } .c { container-type: inline-size; width: 200px } \
    @container (min-width: 100px) { .c b { letter-spacing: 2px } }</style>\
    <style id=s1>.k { color: rgb(1, 1, 1) } #l > :nth-child(2n) { width: 20px } .k + b { height: 21px } #l:has(.k) { padding-left: 3px } \
    b::before { content: 'x'; display: block; width: 5px } .k::after { content: 'y'; color: rgb(2, 2, 2) } #f:focus { width: 70px } \
    #t:hover { width: 71px } .on u { margin-top: 4px } #h { height: 40px }</style>\
    <style id=s2>#l > .k { color: rgb(3, 3, 3); font-size: 11px } #l > :nth-child(2n) { width: 22px } #l > :last-child { margin-left: 6px } \
    #l:has(> .k) ~ div { padding-top: 2px } b::before { width: 7px } :focus-within > #f { height: 23px } div:empty { height: 9px } \
    #t:hover ~ #l { margin-top: 8px } .on > b { line-height: 24px }</style>\
    <style id=s3>#l b { opacity: 0.5 }</style><style id=s4>.k { margin-top: 1px }</style>\
    <body><div id=t>t</div><div id=l><b id=l1>1</b><b id=l2 class=k>2</b><i id=l3><u>3</u></i><b id=l4>4</b></div>\
    <div id=c class=c><b>5</b></div><div id=e></div><input id=f><div id=h><span id=p1>s</span><span id=p2 slot=n><b>n</b></span></div><div id=w></div>";

const SETUP: &str = "for (const n of ['zz', 's1', 's2', 's3', 's4', 't', 'l', 'l1', 'l2', 'l3', 'l4', 'c', 'e', 'f', 'h', 'p1', 'p2', 'w']) window[n] = document.getElementById(n); \
    window.mk = (t, c) => { const e = document.createElement(t); if (c) e.className = c; return e; }; \
    window.sheet = t => Object.assign(document.createElement('style'), { textContent: t }); \
    window.made = t => { const s = new CSSStyleSheet(); s.replaceSync(t); return s; }; \
    window.r = h.attachShadow({ mode: 'open' }); \
    r.innerHTML = '<style id=ss>:host { padding-left: 5px } :host(.on) { padding-top: 6px } ::slotted(span) { width: 31px } b { width: 32px } \
        .k { color: rgb(5, 5, 5) } b::before { content: \"z\"; margin-left: 1px } slot { font-size: 13px }</style>\
        <div id=box><b id=rb>r</b><b>q</b></div><slot></slot><slot name=n></slot>'; \
    window.ss = r.getElementById('ss'); window.box = r.getElementById('box'); window.rb = r.getElementById('rb'); \
    window.x1 = sheet('.k { color: rgb(6, 6, 6) } #l:has(i) { padding-right: 7px } b:first-child::after { content: \"f\" } #f:focus { width: 72px }'); \
    window.x2 = sheet('#l > b { margin-left: 8px } #l > :nth-child(3) { height: 25px } .k ~ b { text-indent: 3px }'); \
    window.x3 = sheet('.k { text-indent: 4px } :host { margin-left: 9px } ::slotted(#p1) { width: 33px }'); \
    window.ad = made('b:nth-child(2n + 1) { line-height: 26px }'); window.sad = made(':host { color: rgb(7, 7, 7) } b { height: 27px }'); \
    window.names = ['display', 'width', 'height', 'margin-top', 'margin-left', 'padding-top', 'padding-left', 'padding-right', 'color', \
        'font-size', 'line-height', 'letter-spacing', 'text-indent', 'opacity', 'content', 'font-family']; \
    window.snap = every => { const all = r => [...r.querySelectorAll('*')].flatMap(e => e.shadowRoot ? [e, ...all(e.shadowRoot)] : [e]); \
        return all(document).map(e => [null, '::before', '::after'].map(p => { const cs = getComputedStyle(e, p); \
            return (p || e.tagName + '#' + e.id + '.' + e.className) + ' ' + (every && !p ? [...cs] : names).map(n => n + ':' + cs.getPropertyValue(n).replaceAll(' ', '')).join(' '); \
        }).join(' ')).join('\\n'); }";

/// Полная пересборка: правка `<meta>` — вне точечной, новый набор таблиц — новые правила и реестр.
const FULL: &str = "document.querySelector('meta').toggleAttribute('data-full'); zz.textContent = zz.textContent ? '' : 'zz {}'";

/// Правки дерева и состояния: каждая — точечная.
const TREE: [&str; 14] = [
    "0",
    "l2.classList.toggle('k')",
    "l.prepend(l.lastElementChild)",
    "l.append(mk('b', 'k'))",
    "l.children.length > 3 ? l.children[1].remove() : l.append(mk('i'))",
    "e.textContent = e.textContent ? '' : 'q'",
    "(l3.parentNode === w ? l : w).append(l3)",
    "l.classList.toggle('on')",
    "rb.classList.toggle('k')",
    "box.children.length > 3 ? box.children[1].remove() : box.append(mk('b', 'k'))",
    "document.activeElement === f ? f.blur() : f.focus()",
    "l1.style.width = l1.style.width ? '' : '55px'",
    "h.classList.toggle('on')",
    "c.style.width = c.style.width ? '' : '50px'",
];

/// Смены таблиц: каждая — по правилам изменённых.
const SHEETS: [&str; 14] = [
    "s1.sheet.disabled = !s1.sheet.disabled",
    "x1.isConnected ? x1.remove() : document.head.append(x1)",
    "x2.isConnected ? x2.remove() : l.prepend(x2)",
    "s2.media = s2.media === 'print' ? 'all' : 'print'",
    "s2.sheet.cssRules.length > 9 ? s2.sheet.deleteRule(0) : s2.sheet.insertRule('#l > b { color: rgb(8, 8, 8) !important }', 0)",
    "{ const d = s3.sheet.cssRules[0].style; d.opacity = d.opacity === '0.5' ? '0.7' : '0.5'; }",
    "document.adoptedStyleSheets = document.adoptedStyleSheets.length ? [] : [ad]",
    "ad.replaceSync(ad.cssRules[0].style.lineHeight === '26px' ? 'b:nth-child(2n) { line-height: 28px }' : 'b:nth-child(2n + 1) { line-height: 26px }')",
    "r.adoptedStyleSheets = r.adoptedStyleSheets.length ? [] : [sad]",
    "ss.sheet.disabled = !ss.sheet.disabled",
    "x3.isConnected ? x3.remove() : box.append(x3)",
    "s4.textContent = s4.textContent.includes('1px') ? '.k { margin-top: 2px } i { margin-top: 3px }' : '.k { margin-top: 1px }'",
    "s1.nextElementSibling === s2 ? s2.after(s1) : s1.after(s2)",
    "s4.type = s4.type ? '' : 'text/plain'",
];

/// Шаг: ширина окна и тёмная схема `env`, указатель на высоте `y` (если заданы), затем скрипт `js`
/// до первого чтения стилей.
#[derive(Clone, Default)]
struct Step {
    env: Option<(i32, bool)>,
    y: Option<f64>,
    js: String,
}

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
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

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Снимки после каждого шага (и после загрузок, начатых им) и число пересборок до первого
/// снимка. `full` — каждый шаг пересобирает стили с нуля. В своём потоке: на потоке — одна
/// страница.
fn run(steps: &[Step], every: bool, full: bool) -> Vec<(String, String, u64)> {
    let work = || {
        let mut p = load(HTML);
        assert_eq!(ev(&mut p, &format!("{SETUP}; 0")), "0");
        let read = format!("snap({every})");
        let first = ev(&mut p, &read);
        assert!(first.lines().count() > 30, "{first}");
        let tail = if full { FULL } else { "0" };
        steps
            .iter()
            .map(|s| {
                let before = rebuilds();
                if let Some((width, dark)) = s.env {
                    p.set_device_metrics_override(DeviceMetrics { width, height: 600, ..Default::default() }).expect("метрики");
                    let scheme = if dark { "dark" } else { "light" };
                    p.set_emulated_media("", vec![("prefers-color-scheme".to_owned(), scheme.to_owned())]);
                }
                if let Some(y) = s.y {
                    let mv = MouseInput { action: MouseAction::Move, x: 5.0, y, button: MouseButton::None, buttons: 0, click_count: 0, modifiers: 0, force: None };
                    p.dispatch_mouse(&mv);
                }
                assert_eq!(ev(&mut p, &format!("{}; {tail}; 0", s.js)), "0", "{}", s.js);
                let now = ev(&mut p, &read);
                let n = rebuilds() - before;
                idle(&mut p);
                assert_eq!(ev(&mut p, &format!("{tail}; 0")), "0");
                (now, ev(&mut p, &read), n)
            })
            .collect()
    };
    std::thread::scope(|s| s.spawn(work).join().expect("поток страницы"))
}

/// Первая различающаяся строка снимков.
fn difference(a: &str, b: &str) -> String {
    match a.lines().zip(b.lines()).find(|(x, y)| x != y) {
        Some((x, y)) => {
            let diff: Vec<String> =
                x.split(' ').zip(y.split(' ')).filter(|(u, v)| u != v).map(|(u, v)| format!("{u} != {v}")).collect();
            format!("{} | {}", x.split(' ').next().unwrap_or(""), diff.join(", "))
        }
        None => "разная длина".to_string(),
    }
}

/// Шаги `(шаг, пересборок)`: стили — как у пересобранных с нуля, пересборок — сколько указано.
/// Возвращает снимки после шагов.
fn check(steps: &[(Step, u64)], every: bool) -> Vec<String> {
    let list: Vec<Step> = steps.iter().map(|(s, _)| s.clone()).collect();
    let all = run(&list, every, true);
    let inc = run(&list, every, false);
    for (((step, want), a), i) in steps.iter().zip(&all).zip(&inc) {
        let name = &step.js;
        assert!(a.2 > 0, "{name}: сверка без пересборки");
        assert!(i.0 == a.0, "{name}: {}", difference(&i.0, &a.0));
        assert!(i.1 == a.1, "{name}, после загрузок: {}", difference(&i.1, &a.1));
        assert_eq!(i.2, *want, "{name}: пересборок");
    }
    inc.into_iter().map(|i| i.0).collect()
}

/// Каждая правка дерева с каждой сменой таблиц до одного чтения стилей; порядок внутри шага
/// чередуется.
#[test]
fn tree_and_sheet_changes_match_full_rebuild() {
    let mut steps = Vec::new();
    for (i, tree) in TREE.iter().enumerate() {
        for (j, sheet) in SHEETS.iter().enumerate() {
            let js = if (i + j) % 2 == 0 { format!("{tree}; {sheet}") } else { format!("{sheet}; {tree}") };
            steps.push((Step { js, ..Default::default() }, 0));
        }
    }
    check(&steps, false);
}

/// Правила, которые и в Blink действуют на весь документ (`kLayerRules` не в конце,
/// `kFontFaceRules`), `@container`, импорт, указатель, другой документ и правки вне точечной
/// (`attachShadow`, назначение слотам, `<meta>`) — вместе со сменой таблиц.
#[test]
fn document_wide_sheet_changes_match_full_rebuild() {
    let steps: Vec<(Option<f64>, &str, u64)> = vec![
        (Some(5.0), "s1.sheet.disabled = true", 0),
        (Some(500.0), "s1.sheet.disabled = false", 0),
        (Some(5.0), "document.head.append(x1); l.append(mk('b', 'k'))", 0),
        (Some(500.0), "s2.sheet.deleteRule(7)", 0),
        (None, "f.focus(); s1.sheet.insertRule('#f:focus { width: 73px }', 10)", 0),
        (None, "f.remove(); s1.sheet.deleteRule(10)", 0),
        (None, "window.y1 = sheet('@layer p, q; @layer q { b { width: 41px } } @layer p { b { width: 42px; height: 43px } }'); document.head.append(y1)", 0),
        (None, "window.y2 = sheet('@layer q { b { height: 44px } } @layer z { i { width: 45px } }'); document.head.prepend(y2); l2.className = ''", 0),
        (None, "y1.remove(); l2.className = 'k'", 0),
        (None, "y2.sheet.cssRules[0].insertRule('b { height: 46px }', 1)", 0),
        (None, "window.y3 = sheet('@font-face { font-family: qq; src: local(Arial) } u { font-family: qq }'); document.head.append(y3); l.prepend(mk('u'))", 0),
        (None, "y3.sheet.deleteRule(0); l.firstChild.remove()", 0),
        (None, "window.y4 = sheet('@container (max-width: 100px) { .c b { width: 47px } } .c b { height: 5cqw }'); document.head.append(y4); c.style.width = '60px'", 0),
        (None, "y4.disabled = true; c.append(mk('b'))", 0),
        (None, "window.y5 = sheet('@import url(\"data:text/css,b{text-indent:9px}\"); u { height: 48px }'); document.head.append(y5); l.append(mk('b'))", 0),
        (None, "y5.media = 'print'; l.lastChild.remove()", 0),
        (None, "y5.textContent += 'i { height: 49px }'; y5.media = ''", 0),
        (None, "window.y6 = sheet('@scope { b { margin-left: 50px } :scope { margin-top: 51px } }'); w.append(y6, mk('b'))", 0),
        (None, "l.append(w)", 0),
        (None, "c.append(y6)", 0),
        (None, "window.fr = document.createElement('iframe'); w.append(fr); fr.contentDocument.head.append(fr.contentDocument.createElement('style')); y6.remove()", 0),
        (None, "fr.contentDocument.querySelector('style').textContent = 'b { width: 1px }'; l2.classList.toggle('k')", 0),
        (None, "e.attachShadow({ mode: 'open' }).innerHTML = '<style>:host { height: 52px } b { width: 53px }</style><b>e</b>'; s3.sheet.disabled = true", 1),
        (None, "e.shadowRoot.firstChild.sheet.insertRule('b { height: 54px }'); s3.sheet.disabled = false; e.shadowRoot.lastChild.append(mk('i'))", 0),
        (None, "p2.slot = ''; ss.sheet.disabled = true", 1),
        (None, "ss.sheet.disabled = false; p1.append(mk('b'))", 0),
        (None, "document.querySelector('meta').name = 'q'; s4.remove()", 1),
        (None, "h.remove(); s1.remove()", 1),
        (None, "w.append(h); document.head.append(s1)", 1),
        (None, "document.querySelectorAll('style').forEach(s => s.remove())", 0),
        (None, "document.head.append(s1, s2)", 0),
    ];
    let steps: Vec<(Step, u64)> = steps.into_iter().map(|(y, js, n)| (Step { y, js: js.to_string(), ..Default::default() }, n)).collect();
    check(&steps, true);
}

/// Таблицы с `@property --p0`…`--p13` и правила, чьи значения зависят от каждой регистрации:
/// без неё потомки `#l` наследуют `2em`, с ней — начальное значение.
const REGISTRY_SETUP: &str = "window.prop = (n, v) => `@property --p${n} { syntax: \"<length>\"; inherits: false; initial-value: ${v}px }`; \
    window.all = f => [...Array(14).keys()].map(f).join(' '); names.push(...Array(14).keys().map(n => '--p' + n), '--r'); \
    window.q = [sheet(prop(0, 4)), sheet(prop(1, 5)), sheet(prop(2, 6)), sheet(prop(3, 7)), sheet(`@media all { ${prop(4, 8)} }`), sheet('@media all { }'), \
        sheet(`@supports (width: 1px) { ${prop(6, 9)} }`), made(prop(7, 10)), made(prop(8, 11)), sheet('@layer a, b;'), sheet(prop(10, 12)), sheet('u { }'), \
        sheet(`@media (max-width: 600px) { ${prop(12, 13)} }`), sheet(`@media (prefers-color-scheme: dark) { ${prop(13, 14)} }`)]; \
    for (const e of q) if (e.localName) document.head.append(e); document.adoptedStyleSheets = [q[8]]; \
    document.head.append(sheet(`@layer a { ${prop(9, 15)} } @layer b { ${prop(9, 16)} }`), sheet(`#l { ${all(n => `--p${n}: 2em;`)} --r: 2em } \
        #l > b { margin-left: var(--p0, 1px); width: calc(var(--p12) + var(--p4)) } .k { height: var(--p5); padding-top: var(--r) } i { text-indent: var(--p9) }`))";

/// Смены реестра таблицами: каждая — своего свойства.
const REGISTRY: [&str; 12] = [
    "q[0].isConnected ? q[0].remove() : document.head.append(q[0])",
    "q[1].sheet.disabled = !q[1].sheet.disabled",
    "q[2].media = q[2].media === 'print' ? 'all' : 'print'",
    "q[3].toggleAttribute('media') && q[3].setAttribute('media', '(max-width: 1px)')",
    "{ const s = q[4].sheet, on = s.cssRules[0].cssText.includes('all'); s.deleteRule(0); s.insertRule(`@media ${on ? 'print' : 'all'} { ${prop(4, 8)} }`, 0); }",
    "{ const s = q[5].sheet, on = s.cssRules[0].cssText.includes('--p5'); s.deleteRule(0); s.insertRule(`@media all { ${on ? '' : prop(5, 17)} }`, 0); }",
    "q[6].textContent = q[6].textContent.replace(/\\((width|nope): 1px\\)/, (_, n) => n === 'width' ? '(nope: 1px)' : '(width: 1px)')",
    "document.adoptedStyleSheets = document.adoptedStyleSheets.length > 1 ? [q[8]] : [q[8], q[7]]",
    "q[8].replaceSync(q[8].cssRules[0].initialValue === '11px' ? prop(8, 18) : prop(8, 11))",
    "q[9].textContent = q[9].textContent === '@layer a, b;' ? '@layer b, a;' : '@layer a, b;'",
    "q[10].textContent = q[10].textContent === prop(10, 12) ? prop(10, 19) : prop(10, 12)",
    "q[11].sheet.cssRules.length > 1 ? q[11].sheet.deleteRule(1) : q[11].sheet.insertRule(prop(11, 20), 1)",
];

/// `@property` в сменившихся таблицах, условия вокруг него и `CSS.registerProperty` меняют реестр,
/// от которого зависят пользовательские свойства всего документа (Blink
/// `StyleEngine::PropertyRegistryChanged`), — вместе с правками дерева и сменой среды.
#[test]
fn property_registry_changes_match_full_rebuild() {
    let step = |env: Option<(i32, bool)>, js: String| (Step { env, y: None, js }, 0);
    let mut steps = vec![step(Some((1200, false)), REGISTRY_SETUP.to_string())];
    // Шаги, после которых стили обязаны смениться.
    let mut visible = Vec::new();
    // Без правок дерева, туда и обратно: стили сменила только смена реестра.
    for js in REGISTRY.iter().chain(&REGISTRY) {
        visible.push(steps.len());
        steps.push(step(None, js.to_string()));
    }
    for (i, tree) in TREE.iter().enumerate().skip(1) {
        for (j, sheet) in REGISTRY.iter().enumerate() {
            steps.push(step(None, if (i + j) % 2 == 0 { format!("{tree}; {sheet}") } else { format!("{sheet}; {tree}") }));
        }
    }
    // Набор таблиц тот же, сменилась среда; затем — она же вместе со сменой таблиц и дерева.
    let mut env = (1200, false);
    for (k, js) in ["0"].iter().chain(&REGISTRY).chain(&SHEETS).chain(&TREE).enumerate() {
        env = if k % 3 == 2 { (env.0, !env.1) } else { (if env.0 == 1200 { 500 } else { 1200 }, env.1) };
        visible.push(steps.len());
        steps.push(step(Some(env), js.to_string()));
    }
    let register = |n: &str, v: u32| format!("CSS.registerProperty({{ name: '{n}', syntax: '<length>', inherits: false, initialValue: '{v}px' }})");
    for js in [
        register("--r", 21),
        // Скрипт главнее правила: снятие и возврат таблицы реестра не меняют.
        format!("{}; {}", register("--p0", 22), REGISTRY[0]),
        format!("{}; l.append(mk('b', 'k')); s1.sheet.disabled = !s1.sheet.disabled", register("--p1", 23)),
        format!("{}; {}", REGISTRY[2], register("--p2", 24)),
    ] {
        visible.push(steps.len());
        steps.push(step(None, js));
    }
    for js in [REGISTRY[0], REGISTRY[1], REGISTRY[2]] {
        steps.push(step(None, format!("{js}; l2.classList.toggle('k')")));
    }
    // `@property` в таблицах тени — вместе с правкой дерева и сменой реестра документа.
    for js in [
        "window.sp = sheet(prop(1, 25) + prop(4, 26)); box.append(sp); rb.classList.toggle('k')".to_string(),
        format!("sp.textContent = prop(4, 27); {}", REGISTRY[4]),
        format!("r.adoptedStyleSheets = [made(prop(10, 28))]; {}; l.append(mk('b', 'k'))", REGISTRY[10]),
        "sp.remove(); r.adoptedStyleSheets = []; l1.remove()".to_string(),
    ] {
        steps.push(step(None, js));
    }
    let snaps = check(&steps, false);
    let same: Vec<&str> = visible.into_iter().filter(|&k| snaps[k] == snaps[k - 1]).map(|k| &*steps[k].0.js).collect();
    assert!(same.is_empty(), "стили не сменились: {same:#?}");
}

/// Пересчёт — у элементов, которых коснулись правка и правила изменённых таблиц, а не у всех
/// абзацев документа (Blink `ApplyRuleSetInvalidationForElement`): на элемент — его стиль,
/// `::before` и `::after`, и столько же при любом числе абзацев.
#[test]
fn sheet_changes_with_tree_edits_restyle_matched_elements() {
    // Шаг и число затронутых элементов.
    let steps = [
        ("window.x = document.createElement('style'); x.textContent = '#d { width: 70px }'; document.head.append(x); o.append(document.createElement('b'))", 2),
        // `#d`, `#o` и унаследовавший цвет `b`.
        ("x.textContent = '#d { width: 71px }'; o.className = 'a'", 3),
        ("x.sheet.disabled = true; o.firstChild.remove()", 1),
        ("x.sheet.disabled = false; d.className = ''", 1),
        ("x.sheet.insertRule('#o { height: 5px }'); d.className = 'a'", 2),
        ("x.media = 'print'; o.className = ''", 2),
        ("document.adoptedStyleSheets = [new CSSStyleSheet()]; document.adoptedStyleSheets[0].insertRule('#d { height: 6px }'); o.append('t')", 1),
        ("x.remove(); o.textContent = ''", 0),
        // Регистрация та же, что у `s`: реестр прежний.
        ("x.media = ''; x.textContent = s.textContent.match(/@property.*?}/)[0]; document.head.append(x)", 0),
        ("x.remove(); o.className = 'a'", 1),
    ];
    let counts = |n: usize| -> Vec<u64> {
        let html = format!(
            "<!DOCTYPE html><style id=s>p {{ margin: 0 }} .a {{ color: red }} @property --z {{ syntax: '*'; inherits: false }}</style><div id=d class=a>d</div><div id=o></div>{}",
            "<p>x</p>".repeat(n)
        );
        let mut p = load(&html);
        ev(&mut p, "d.offsetWidth");
        let count = |(step, touched): &(&str, u64)| {
            let (b, r) = (rebuilds(), recalcs());
            ev(&mut p, &format!("{step}; d.offsetWidth"));
            assert_eq!(rebuilds() - b, 0, "{step}");
            let r = recalcs() - r;
            assert!(r <= 3 * touched, "{step}: пересчитано {r}, затронуто {touched}");
            r
        };
        steps.iter().map(count).collect()
    };
    assert_eq!(counts(3), counts(300));
}

/// `<style title>` задаёт предпочитаемый набор (Blink `StyleEngine::CreateSheet`), и загруженная
/// `alternate` того же набора раньше в дереве действует с первого же чтения стилей.
#[test]
fn style_title_activates_earlier_alternate_link() {
    let mut p = load(
        "<!DOCTYPE html><meta><style>#d { width: 40px; height: 40px }</style><style id=zz></style>\
         <link rel='alternate stylesheet' title=b href='data:text/css,%23d{width:41px}'><div id=d>d</div>",
    );
    let read = "getComputedStyle(d).width + ' ' + getComputedStyle(d).height";
    let before = ev(&mut p, read);
    ev(&mut p, "document.head.append(Object.assign(document.createElement('style'), { title: 'b', textContent: '#d { height: 42px }' }))");
    let first = ev(&mut p, read);
    idle(&mut p);
    let second = ev(&mut p, read);
    ev(&mut p, &format!("window.zz = document.getElementById('zz'); {FULL}"));
    let full = ev(&mut p, read);
    assert_eq!([&*before, &*first, &*second, &*full], ["40px 40px", "41px 42px", "41px 42px", "41px 42px"]);
}
