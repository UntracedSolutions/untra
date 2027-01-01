#![forbid(unsafe_code)]
//! Стили, которых раскладка не читала (внутри `display: none`, псевдоэлемент без правил), вычисленные
//! после неё, раскладки не требуют (в Blink у них нет `LayoutObject`: `EnsureComputedStyle` ничего не
//! помечает), а изменения, которые добавляют или меняют боксы, — требуют, прочитан стиль или нет.

use std::sync::Arc;
use std::time::Duration;
use untra_dom::layout_count_for_testing as layouts;
use untra_page::{DeviceMetrics, LoadOptions, Page, RunLimits, RunOutcome, ScreenshotParams};

const STYLE: &str = "body { margin: 0; font: 16px/20px sans-serif } .hide { display: none } .on::before { content: 'x'; display: block } \
    #q { container-type: inline-size; width: 100px } @container (min-width: 200px) { #r::before { content: 'y'; display: block } }";
const BODY: &str = "<div id=a>цель</div><div id=n class=hide><p id=h>скрыт</p><p id=k>ещё</p></div><div id=q><p id=r>в контейнере</p></div><div id=z>конец</div>";

fn load(style: &str, body: &str) -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(format!("<!DOCTYPE html><style>{style}</style><body>{body}</body>").as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    ev(
        &mut p,
        "cs = (e, s) => getComputedStyle(e, s).color + getComputedStyle(e, s).content; \
         anim = a.animate([{ backgroundColor: '#eee' }, { backgroundColor: '#333' }], 1000); anim.pause(); anim.currentTime = 100; \
         mk = (id, html) => { const e = document.createElement('div'); e.id = id; e.innerHTML = html; return e }; document.body.offsetWidth",
    );
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Число раскладок за `src` с чтением геометрии после него.
fn spent(p: &mut Page, src: &str) -> u64 {
    let before = layouts();
    let r = ev(p, &format!("{src}; document.body.offsetWidth"));
    assert!(!r.starts_with("ошибка"), "{src}: {r}");
    layouts() - before
}

fn rects(p: &mut Page) -> String {
    ev(p, "[...document.body.querySelectorAll('*')].map(e => { const r = e.getBoundingClientRect(); return [e.id, r.x, r.y, r.width, r.height] }).join('|')")
}

/// Кадр анимации фона после чтения стиля, которого раскладка не видела, — без раскладки.
#[test]
fn style_unread_by_layout_needs_no_layout() {
    for read in ["", "cs(h)", "cs(a, '::before')", "cs(k, '::after')", "cs(n); cs(h); cs(r, '::before')"] {
        let mut p = load(STYLE, BODY);
        assert_eq!(spent(&mut p, read), 0, "чтение: {read}");
        assert_eq!(spent(&mut p, "anim.currentTime = 500"), 0, "кадр после чтения: {read}");
        // Кадр уже пересчитал стили, но раскладки не было: следующее чтение — тоже первое.
        assert_eq!(spent(&mut p, "cs(z, '::after'); cs(k); anim.currentTime = 700"), 0, "второй кадр: {read}");
        assert_eq!(spent(&mut p, "anim.currentTime = 800; cs(q, '::before'); cs(n, '::after')"), 0, "чтение после правки: {read}");
    }
}

/// Анимация, переход и их параметры сами раскладки не требуют (в `VisualInvalidationDiff` из них есть
/// только именованные `timeline-trigger`).
#[test]
fn animation_properties_need_no_layout() {
    let style = format!(
        "{STYLE} @keyframes c {{ from {{ background-color: red }} to {{ background-color: blue }} }} @keyframes w {{ from, to {{ width: 50px }} }} \
         .c {{ animation: c 1000s paused }} .t {{ transition: color 1s ease-in 1s }} .w {{ animation: w 1000s paused }}"
    );
    let mut p = load(&style, BODY);
    assert_eq!(spent(&mut p, "z.className = 'c'"), 0, "animation");
    assert_eq!(ev(&mut p, "z.getAnimations().length"), "1");
    assert_eq!(spent(&mut p, "z.style.animationDuration = '500s'"), 0, "animation-duration");
    assert_eq!(spent(&mut p, "z.style.animationPlayState = 'running'"), 0, "animation-play-state");
    assert_eq!(spent(&mut p, "a.className = 't'"), 0, "transition");
    assert!(spent(&mut p, "z.className = 'w'") > 0, "анимация ширины");
    assert_eq!(ev(&mut p, "z.offsetWidth"), "50");
}

/// Чтение стиля до и после правки не отменяет нужную раскладку: геометрия — как у страницы,
/// загруженной сразу в конечном виде.
#[test]
fn needed_layout_survives_reads() {
    let reads = "cs(h); cs(k); cs(a, '::before'); cs(h, '::before'); cs(r, '::before')";
    // Правка и правило, которого нет в разметке (`insertRule`).
    let edits = [
        ("n.className = ''", ""),
        ("n.style.display = 'contents'", ""),
        ("a.className = 'on'", ""),
        ("h.className = 'on'; n.className = ''", ""),
        ("q.style.width = '300px'", ""),
        ("document.styleSheets[0].insertRule('#a::before { content: \"новый\"; display: block }')", "#a::before { content: 'новый'; display: block }"),
        ("document.styleSheets[0].insertRule('#z::after { content: \"новый\"; display: block }')", "#z::after { content: 'новый'; display: block }"),
        ("document.styleSheets[0].insertRule('#n { display: block !important }')", "#n { display: block !important }"),
        ("a.after(mk('new', '<b>вставка</b>'))", ""),
        ("n.append(mk('new', '<b>вставка</b>')); n.className = ''", ""),
        ("z.after(h)", ""),
    ];
    for (edit, rule) in edits {
        let after = format!("{reads}; const e = document.getElementById('new'); if (e) {{ cs(e); cs(e, '::before'); cs(e.firstChild) }}");
        for src in [
            edit.to_string(),
            format!("{{ {reads} }} {edit}"),
            format!("{edit}; {{ {after} }}"),
            // Между правкой и чтением геометрии — кадр, ничего не меняющий в раскладке.
            format!("{{ {reads} }} anim.currentTime = 400; document.body.offsetWidth; {edit}; {{ {after} }} anim.currentTime = 600"),
        ] {
            let (got, body) = {
                let mut p = load(STYLE, BODY);
                assert!(spent(&mut p, &src) > 0, "нет раскладки: {src}");
                (rects(&mut p), ev(&mut p, "document.body.innerHTML"))
            };
            let mut whole = load(&format!("{STYLE} {rule}"), &body);
            assert_eq!(got, rects(&mut whole), "{src}");
        }
    }
}

/// Стили внутри `display: none` меняются без раскладки, прочитаны они или нет; показ предка — с ней.
#[test]
fn styles_in_display_none_need_no_layout() {
    let style = format!("{STYLE} #h {{ visibility: hidden }} .v #h {{ visibility: visible; width: 40px }}");
    for read in ["", "cs(h); cs(k); cs(h, '::before')"] {
        let mut p = load(&style, BODY);
        // Раскладка видела стили поддерева показанным, затем оно скрыто.
        assert!(spent(&mut p, "n.className = ''") > 0);
        assert!(spent(&mut p, "n.className = 'hide'") > 0);
        for edit in [
            "document.documentElement.className = 'v'",
            "h.style.height = '70px'",
            "h.className = 'on'",
            "k.style.display = 'contents'",
            "k.style.visibility = 'collapse'",
            "h.style.display = 'none'",
            "h.style.display = ''",
        ] {
            assert_eq!(spent(&mut p, &format!("{edit}; {read}")), 0, "{edit}; {read}");
        }
        assert_eq!(ev(&mut p, "getComputedStyle(h).visibility + getComputedStyle(h).height"), "visible70px");
        assert!(spent(&mut p, "n.className = ''") > 0, "показ: {read}");
        assert_eq!(ev(&mut p, "[h.offsetWidth, h.offsetHeight].join()"), "40,70", "{read}");
        assert_eq!(ev(&mut p, "document.elementFromPoint(5, h.getBoundingClientRect().top + 5).id"), "h", "{read}");
        // Скрытый корень поддерева сам в нём не лежит.
        assert!(spent(&mut p, "h.style.display = 'none'") > 0, "корень: {read}");
    }
}

/// Геометрия и снимок после правки стиля, прочитанного до неё, — как у страницы, где правка
/// сделана при разборе, до первой раскладки: слот и тень, `@media`, псевдоэлементы UA, SVG.
#[test]
fn edits_of_read_styles_reach_layout_and_paint() {
    const PAGE: &str = "body { margin: 0; font: 16px/20px sans-serif } input { width: 150px } \
        .big { display: block; width: 90px; height: 45px; background: red } \
        @media (max-width: 500px) { #m { width: 60px; height: 33px; background: blue } #m::before { content: 'узко'; display: block } } \
        .m li::marker { content: 'длинный маркер '; color: red } .p input::placeholder { color: red; font-size: 10px } \
        .b dialog::backdrop { background: red } .c svg { color: red; fill: red } .r rect { fill: red } .s svg { width: 10px }";
    const TREE: &str = "<div id=host><span id=slotted>в слоте</span></div><div id=m>медиа</div><ul style='list-style-position: inside'><li id=l>пункт</li></ul>\
        <input id=i placeholder=подсказка><dialog id=d>окно</dialog><svg id=g width=40 height=30><rect id=t width=20 height=20 /><circle cx=30 cy=15 r=8 fill=currentColor /></svg><div id=a>цель</div><div id=z>конец</div>";
    const SETUP: &str = "root = host.attachShadow({ mode: 'open' }); \
        root.innerHTML = '<style>.on { display: block; height: 37px; background: green } .on::before { content: \"тень\" } \
            .wide ::slotted(span) { display: block; width: 120px; background: yellow } :host(.h) { padding: 11px; background: silver }</style>\
            <div id=in><b id=x>внутри</b><slot id=sl></slot></div>'; d.showModal(); x = root.querySelector('#x'); wrap = root.querySelector('#in')";
    const READ: &str = "for (const e of [...document.querySelectorAll('*'), ...root.querySelectorAll('*')]) \
        for (const s of [undefined, '::before', '::after', '::marker', '::placeholder', '::backdrop']) { const c = getComputedStyle(e, s); c.color + c.content + c.width }";
    const RECTS: &str = "[...document.body.querySelectorAll('*'), ...root.querySelectorAll('*')].filter(e => e.localName != 'script').map(e => { \
        const r = e.getBoundingClientRect(); return [e.id, r.x, r.y, r.width, r.height] }).join('|')";
    // Правка, ширина окна и видна ли она на снимке.
    let edits = [
        ("slotted.className = 'big'", 800, true),
        ("wrap.className = 'wide'", 800, true),
        ("host.className = 'h'", 800, true),
        ("x.className = 'on'", 800, true),
        ("slotted.slot = 'нет'", 800, true),
        ("0", 400, true),
        ("document.body.className = 'm'", 800, true),
        ("document.body.className = 'p'", 800, true),
        ("document.body.className = 'b'", 800, true),
        ("document.body.className = 'c'", 800, true),
        // Долг: стиль элементов внутри `<svg>` отрисовка не читает, только атрибуты.
        ("document.body.className = 'r'", 800, false),
        ("t.setAttribute('fill', 'red')", 800, true),
        ("document.body.className = 's'", 800, true),
    ];
    let size = |width| DeviceMetrics { width, height: 600, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    let shot = |p: &mut Page| (ev(p, RECTS), p.capture_screenshot(ScreenshotParams::default()).expect("снимок"));
    let script = |edit: &str| format!("{TREE}<script>{SETUP}; {edit}</script>");
    for (edit, width, seen) in edits {
        for read in [READ, "0"] {
            let (first, got) = {
                let mut p = load(PAGE, &script("0"));
                p.set_device_metrics_override(size(800)).expect("окно");
                ev(&mut p, "document.body.offsetWidth");
                assert_eq!(ev(&mut p, &format!("{read}; 'ok'")), "ok");
                let first = shot(&mut p);
                assert_eq!(ev(&mut p, &format!("{read}; {edit}; {read}; 'ok'")), "ok");
                if width != 800 {
                    p.set_device_metrics_override(size(width)).expect("окно");
                    assert_eq!(ev(&mut p, &format!("{read}; 'ok'")), "ok");
                }
                (first, shot(&mut p))
            };
            let mut whole = load(PAGE, &script(edit));
            whole.set_device_metrics_override(size(width)).expect("окно");
            let want = shot(&mut whole);
            assert_eq!(got.0, want.0, "{edit}, окно {width}");
            assert!(got.1 == want.1, "снимок: {edit}, окно {width}");
            assert_eq!(first.1 != got.1, seen, "видна ли правка: {edit}, окно {width}");
        }
    }
}
