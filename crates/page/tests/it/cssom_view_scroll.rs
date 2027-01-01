#![forbid(unsafe_code)]
//! CSSOM View: прокрутка из скрипта — `scrollTop`/`scrollLeft` (чтение и запись), события
//! `scroll`/`scrollend`, `document.scrollingElement`, `scrollIntoView(arg)`,
//! `scrollIntoViewIfNeeded`. Окно — профиль windows-x64 (929×861), полосы накладные ([`load_bars`]).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

/// Документ: `t` на 1008..1028 px документа, контейнер `c` (100 px, содержимое 570 px) на
/// 2028..2128, в нём `u` на 250..270 от начала содержимого; высота документа 3136 px.
const HTML: &str = "<!DOCTYPE html><style>body { margin: 8px } div { width: 200px }</style><body>\
    <div style='height: 1000px'></div><div id=t style='height: 20px'></div>\
    <div style='height: 1000px'></div>\
    <div id=c style='overflow: auto; height: 100px'><div style='height: 250px; width: 350px'></div>\
    <div id=u style='height: 20px'></div><div style='height: 300px'></div></div>\
    <div style='height: 1000px'></div><span id=s></span>";

fn load(html: &str) -> Page {
    load_bars(html, 0)
}

/// `thickness` — `screen.scrollbar_thickness`: 0 — накладные полосы, 15 — классические
/// (Linux/Windows, как в примере профиля); тесты накладных полос задают толщину сами.
fn load_bars(html: &str, thickness: u32) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    // Частота кадров: события `scroll`/`scrollend` — в кадре.
    let mut profile = untra_profile::load(text).expect("пример профиля");
    profile.screen.refresh_rate = Some(60.0);
    profile.screen.scrollbar_thickness = thickness;
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits {
        max_tasks: 10_000,
        max_time: Duration::from_secs(10),
    };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn scroll_top_left_of_viewport_and_container() {
    let mut p = load(HTML);
    let root = "var d = document.documentElement; d.scrollTop = 100; [scrollY, d.scrollTop, document.body.scrollTop].join()";
    assert_eq!(ev(&mut p, root), "100,100,0");
    // Зажим в диапазон: 3136 − 861 = 2275; не число — 0 (`NormalizeNonFiniteScroll`).
    assert_eq!(ev(&mut p, "d.scrollTop = 1e6; d.scrollTop"), "2275");
    assert_eq!(ev(&mut p, "d.scrollTop = NaN; scrollY"), "0");
    // Контейнер: диапазон 570 − 100 по вертикали, 350 − 200 по горизонтали.
    let c = "c.scrollTop = 50; let a = c.scrollTop; c.scrollTop = 1e4; c.scrollLeft = 1e4; [a, c.scrollTop, c.scrollLeft, scrollY].join()";
    assert_eq!(ev(&mut p, c), "50,470,150,0");
    // Не контейнер прокрутки — без действия; без бокса — 0.
    assert_eq!(ev(&mut p, "t.scrollTop = 10; s.scrollTop = 5; [t.scrollTop, s.scrollTop].join()"), "0,0");
    let none = "let n = document.createElement('div'); n.scrollTop = 7; n.scrollTop";
    assert_eq!(ev(&mut p, none), "0");
}

#[test]
fn scroll_events_after_script_scroll() {
    let mut p = load(HTML);
    let s = "window.log = []; for (let e of ['scroll', 'scrollend']) { \
        c.addEventListener(e, () => log.push('c' + e)); \
        document.addEventListener(e, ev => log.push('d' + e + (ev.target === document))); } \
        c.scrollTop = 40; document.documentElement.scrollTop = 30; c.scrollTop = 40; log.length";
    assert_eq!(ev(&mut p, s), "0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "cscroll,cscrollend,dscrolltrue,dscrollendtrue");
}

#[test]
fn scrolling_element_standard() {
    let mut p = load(HTML);
    assert_eq!(ev(&mut p, "document.scrollingElement === document.documentElement"), "true");
}

#[test]
fn scrolling_element_quirks() {
    // Quirks: `body` корня `html`; `body`-контейнер прокрутки — `null`.
    let mut q = load("<body><div style='height: 2000px'></div>");
    assert_eq!(ev(&mut q, "[document.compatMode, document.scrollingElement === document.body].join()"), "BackCompat,true");
    assert_eq!(ev(&mut q, "document.body.scrollTop = 120; [scrollY, document.body.scrollTop, document.documentElement.scrollTop].join()"), "120,120,0");
    let scroller = "document.documentElement.style.overflow = 'hidden'; document.body.style.cssText = 'overflow: scroll; height: 100px'; \
        document.scrollingElement";
    assert_eq!(ev(&mut q, scroller), "null");
    // Строчный бокс контейнером прокрутки не бывает, без бокса — тоже `body`.
    assert_eq!(ev(&mut q, "document.body.style.display = 'inline'; document.scrollingElement === document.body"), "true");
    assert_eq!(ev(&mut q, "document.body.style.display = 'none'; document.scrollingElement === document.body"), "true");
}

#[test]
fn scroll_into_view_alignments() {
    let mut p = load(HTML);
    let top = "var d = document.documentElement; let r = t.scrollIntoView(); [r instanceof Promise, scrollY].join()";
    assert_eq!(ev(&mut p, top), "true,1008");
    // `false` — нижний край к нижнему краю окна: 1028 − 861.
    assert_eq!(ev(&mut p, "t.scrollIntoView(false); scrollY"), "167");
    // Центр: (1008 + 1028 − 861) / 2 = 587.5 → 588 (округление, Blink `ToRoundedVector2d`).
    assert_eq!(ev(&mut p, "d.scrollTop = 0; t.scrollIntoView({block: 'center'}); scrollY"), "588");
    // `nearest`: видим — без прокрутки; скрыт снизу — нижний край к нижнему краю.
    assert_eq!(ev(&mut p, "t.scrollIntoView({block: 'nearest'}); scrollY"), "588");
    assert_eq!(ev(&mut p, "d.scrollTop = 0; t.scrollIntoView({block: 'nearest'}); scrollY"), "167");
    // `scroll-margin` расширяет цель: верх поля — к верху окна, низ поля — к низу.
    let margin = "t.style.scrollMargin = '10px 0 5px'; t.scrollIntoView(); scrollY";
    assert_eq!(ev(&mut p, margin), "998");
    // 1028 + 5 − 861.
    assert_eq!(ev(&mut p, "t.scrollIntoView(false); scrollY"), "172");
    // Видим без поля, но не с ним — `nearest` подтягивает край поля.
    assert_eq!(ev(&mut p, "d.scrollTop = 1003; t.scrollIntoView({block: 'nearest'}); scrollY"), "998");
}

#[test]
fn scroll_into_view_nested_and_promise() {
    let mut p = load(HTML);
    ev(&mut p, "var d = document.documentElement");
    // Контейнер — 250, затем окно — верх контейнера (2028).
    let all = "let r = u.scrollIntoView(); r.then(v => window.res = JSON.stringify(v)); \
        [c.scrollTop, scrollY, u.getBoundingClientRect().top, window.res].join()";
    assert_eq!(ev(&mut p, all), "250,2028,0,");
    idle(&mut p);
    assert_eq!(ev(&mut p, "res"), "{\"interrupted\":false}");
    // `container: 'nearest'` — только ближний контейнер.
    let near = "d.scrollTop = 0; c.scrollTop = 0; u.scrollIntoView({container: 'nearest', block: 'end'}); [c.scrollTop, scrollY].join()";
    assert_eq!(ev(&mut p, near), "170,0");
    // Ближний контейнер уже показывает `u` — всплытие останавливается на нём, окно не трогается
    // (Blink `stop_at`), хотя сам контейнер вне окна.
    let still = "d.scrollTop = 0; c.scrollTop = 200; u.scrollIntoView({container: 'nearest', block: 'nearest'}); [c.scrollTop, scrollY].join()";
    assert_eq!(ev(&mut p, still), "200,0");
    // Без бокса — промис всё равно исполняется.
    let none = "window.res = 0; document.createElement('p').scrollIntoView().then(v => window.res = v.interrupted); res";
    assert_eq!(ev(&mut p, none), "0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "res"), "false");
}

#[test]
fn scroll_into_view_if_needed() {
    let mut p = load(HTML);
    ev(&mut p, "var d = document.documentElement");
    // Скрыт — центр (`CenterIfNeeded`); виден — без прокрутки.
    assert_eq!(ev(&mut p, "t.scrollIntoViewIfNeeded(); scrollY"), "588");
    assert_eq!(ev(&mut p, "d.scrollTop += 300; t.scrollIntoViewIfNeeded(); scrollY"), "888");
    // Частично виден — ближний край (`ClosestEdge`): верх 1008 ниже верха окна 1015 → к верху.
    assert_eq!(ev(&mut p, "d.scrollTop = 1015; t.scrollIntoViewIfNeeded(); scrollY"), "1008");
    // `false` — `ToEdgeIfNeeded`: скрыт сверху — к верхнему краю.
    assert_eq!(ev(&mut p, "d.scrollTop = 2000; t.scrollIntoViewIfNeeded(false); scrollY"), "1008");
}

#[test]
fn window_scroll_to_and_by() {
    let mut p = load(HTML);
    let shape = "[scrollTo.length, scrollBy.length, scroll.length, scroll.name, scrollTo(0, 0) instanceof Promise].join()";
    assert_eq!(ev(&mut p, shape), "0,0,0,scroll,true");
    assert_eq!(ev(&mut p, "scrollTo(0, 100); scrollY"), "100");
    // Незаданная ось сохраняет смещение; горизонтально прокручивать нечего.
    assert_eq!(ev(&mut p, "scrollTo({left: 5}); [scrollX, scrollY].join()"), "0,100");
    assert_eq!(ev(&mut p, "scrollBy(0, 50); scrollY"), "150");
    // Не конечное смещение — 0 (`NormalizeNonFiniteScroll`).
    assert_eq!(ev(&mut p, "scrollBy({top: NaN}); scrollBy(0, Infinity); scrollY"), "150");
    assert_eq!(ev(&mut p, "scroll({top: 1e6}); scrollY"), "2275");
    assert_eq!(ev(&mut p, "scrollTo(0, NaN); scrollY"), "0");
    let res = "window.res = ''; scrollBy({top: 10}).then(v => res = JSON.stringify(v)); [scrollY, res].join()";
    assert_eq!(ev(&mut p, res), "10,");
    idle(&mut p);
    assert_eq!(ev(&mut p, "res"), "{\"interrupted\":false}");
}

#[test]
fn element_scroll_to_and_by() {
    let mut p = load(HTML);
    let shape = "let E = Element.prototype; [E.scrollTo.length, E.scrollBy.length, E.scroll.length, E.scrollBy.name].join()";
    assert_eq!(ev(&mut p, shape), "0,0,0,scrollBy");
    // Контейнер: диапазон 150 по горизонтали, 470 по вертикали.
    assert_eq!(ev(&mut p, "c.scrollTo(10, 20); [c.scrollLeft, c.scrollTop].join()"), "10,20");
    assert_eq!(ev(&mut p, "c.scrollTo({top: 40}); [c.scrollLeft, c.scrollTop].join()"), "10,40");
    assert_eq!(ev(&mut p, "c.scrollBy(5, 5); [c.scrollLeft, c.scrollTop].join()"), "15,45");
    assert_eq!(ev(&mut p, "c.scrollBy({left: 1e4}); [c.scrollLeft, c.scrollTop].join()"), "150,45");
    assert_eq!(ev(&mut p, "c.scroll({top: 0}); c.scroll(NaN, 1e4); [c.scrollLeft, c.scrollTop, scrollY].join()"), "0,470,0");
    // Элемент прокрутки окна — окно; не контейнер — без действия.
    let root = "var d = document.documentElement; d.scrollTo(0, 300); d.scrollBy({top: 10}); [scrollY, d.scrollTop].join()";
    assert_eq!(ev(&mut p, root), "310,310");
    assert_eq!(ev(&mut p, "t.scrollBy(0, 10); t.scrollTo(0, 10); [t.scrollTop, scrollY].join()"), "0,310");
    let res = "window.res = ''; c.scrollBy(0, -1).then(v => res = v.interrupted); [c.scrollTop, res].join()";
    assert_eq!(ev(&mut p, res), "469,");
    idle(&mut p);
    assert_eq!(ev(&mut p, "res"), "false");
}

fn backend(p: &mut Page, expr: &str) -> u32 {
    let ctx = p.main_context();
    let opts = untra_page::RemoteOptions { await_promise: false, return_by_value: false, group: None };
    match p.evaluate_remote(ctx, expr, &opts).expect("вычисление") {
        untra_page::Remote::Object(o) => p.remote_backend_node_id(o.handle).expect("узел"),
        _ => panic!("не объект: {expr}"),
    }
}

/// Переход по фрагменту — как `scrollIntoView()` (`block: start`, `inline: nearest`): с
/// `scroll-margin` цели и через контейнеры прокрутки (Blink `ElementFragmentAnchor`).
#[test]
fn fragment_anchor_margin_and_containers() {
    let mut p = load(HTML);
    ev(&mut p, "t.style.scrollMarginTop = '50px'");
    // 1008 − 50.
    assert_eq!(ev(&mut p, "location.hash = '#t'; scrollY"), "958");
    // Вложенный: контейнер прокручен к `u` (250), окно — к верху контейнера (2028).
    assert_eq!(ev(&mut p, "location.hash = '#u'; [c.scrollTop, scrollY].join()"), "250,2028");
    // Поле вложенной цели сдвигает и контейнер, и окно не меняется от него.
    assert_eq!(ev(&mut p, "u.style.scrollMarginTop = '30px'; location.hash = ''; location.hash = '#u'; [c.scrollTop, scrollY].join()"), "220,2028");
}

/// Поля в `em` и `calc()` сводятся вычисленным стилем к px.
#[test]
fn scroll_margin_em_and_calc() {
    let mut p = load(HTML);
    ev(&mut p, "var d = document.documentElement");
    assert_eq!(ev(&mut p, "t.style.scrollMarginTop = '2em'; t.scrollIntoView(); scrollY"), "976");
    assert_eq!(ev(&mut p, "t.style.scrollMarginTop = 'calc(10px + 1em)'; t.scrollIntoView(); scrollY"), "982");
    assert_eq!(ev(&mut p, "t.style.fontSize = '10px'; t.style.scrollMarginTop = '2em'; t.scrollIntoView(); scrollY"), "988");
}

/// Логические `scroll-margin-block/inline`, в том числе при вертикальном режиме письма.
#[test]
fn scroll_margin_logical() {
    let mut p = load(HTML);
    ev(&mut p, "var d = document.documentElement");
    assert_eq!(ev(&mut p, "t.style.scrollMarginBlock = '10px 5px'; t.scrollIntoView(); scrollY"), "998");
    assert_eq!(ev(&mut p, "t.scrollIntoView(false); scrollY"), "172");
    // `vertical-rl`: блок — по горизонтали (справа налево), инлайн — по вертикали.
    let vr = "t.style.cssText = 'height: 20px; writing-mode: vertical-rl; scroll-margin-inline-start: 30px'; \
        t.scrollIntoView({block: 'nearest', inline: 'start'}); scrollY";
    assert_eq!(ev(&mut p, vr), "978");
}

/// Узел-текст берёт поля у родителя (Blink `ScrollMargin` объекта раскладки).
#[test]
fn scroll_margin_of_text_node() {
    let html = "<!DOCTYPE html><style>body { margin: 0 }</style><body><div style='height: 1500px'></div>\
        <p id=p style='margin: 0; scroll-margin-top: 40px'>text</p><div style='height: 1500px'></div>";
    let mut p = load(html);
    let n = backend(&mut p, "p.firstChild");
    p.scroll_into_view(n, None).expect("прокрутка");
    // Центр: поле 40 px сверху сдвигает центр цели на 20 px вверх против прокрутки без поля.
    let with: f64 = ev(&mut p, "scrollY").parse().expect("число");
    ev(&mut p, "scrollTo(0, 0); p.style.scrollMarginTop = '0'");
    p.scroll_into_view(n, None).expect("прокрутка");
    let without: f64 = ev(&mut p, "scrollY").parse().expect("число");
    assert!(without > 1000.0 && (without - with - 20.0).abs() <= 1.0, "с полем {with}, без {without}");
    ev(&mut p, "scrollTo(0, 0); p.style.scrollMarginTop = '40px'");
    // Range.startContainer-текст через scrollIntoView родителя с тем же полем.
    assert_eq!(ev(&mut p, "p.scrollIntoView(); scrollY"), "1460");
}

/// CDP `DOM.scrollIntoViewIfNeeded` с `rect` и `scroll-margin`.
#[test]
fn cdp_scroll_into_view_with_rect_and_margin() {
    let mut p = load(HTML);
    let t = backend(&mut p, "t");
    // Прямоугольник 0,5 20×10 внутри `t`: 1013..1023 по центру окна: 1018 − 430.5 = 587.5 → 588.
    let r = untra_page::NodeRect { x: 0.0, y: 5.0, width: 20.0, height: 10.0 };
    p.scroll_into_view(t, Some(r)).expect("прокрутка");
    assert_eq!(ev(&mut p, "scrollY"), "588");
    // Поле расширяет и прямоугольник: 1013 − 100 .. 1023 + 100.
    ev(&mut p, "scrollTo(0, 0); t.style.scrollMargin = '100px 0'");
    p.scroll_into_view(t, Some(r)).expect("прокрутка");
    assert_eq!(ev(&mut p, "scrollY"), "588");
}

/// `container: "nearest"` с контейнером `overflow: hidden`: он прокручивается программно от
/// начала до конца, окно не трогается.
#[test]
fn container_nearest_overflow_hidden() {
    let html = "<!DOCTYPE html><style>body { margin: 0 }</style><body><div style='height: 500px'></div>\
        <div id=c style='overflow: hidden; height: 100px'><div style='height: 300px'></div>\
        <div id=e style='height: 20px'></div></div><div style='height: 2000px'></div>";
    let mut p = load(html);
    assert_eq!(ev(&mut p, "e.scrollIntoView({container: 'nearest', block: 'end'}); [c.scrollTop, scrollY].join()"), "220,0");
    assert_eq!(ev(&mut p, "c.scrollTop = 0; e.scrollIntoView({container: 'nearest', block: 'start'}); [c.scrollTop, scrollY].join()"), "220,0");
    assert_eq!(ev(&mut p, "c.scrollTop = 0; e.scrollIntoView({container: 'nearest', block: 'start'}); c.scrollTop"), "220");
}

/// Классические полосы 15 px: клиентская область контейнера — padding box минус полоса, диапазон
/// прокрутки — область прокрутки минус клиентская область (Blink `PaintLayerScrollableArea`,
/// `ScrollableArea::MaximumScrollOffset`): 350 − (200 − 15) = 165, 570 − (100 − 15) = 485; `u`
/// (250..270) по нижнему краю: 270 − 85 = 185. Окно (HTML без переполнения по ширине) по вертикали
/// прокручивается на 3136 − 861 = 2275, как без полос: полоса окна вычитается из ширины, не высоты.
#[test]
fn classic_scrollbars_shrink_container_range() {
    let mut p = load_bars(HTML, 15);
    let c = "c.scrollTop = 1e4; c.scrollLeft = 1e4; [c.scrollTop, c.scrollLeft, c.clientWidth, c.clientHeight].join()";
    assert_eq!(ev(&mut p, c), "485,165,185,85");
    let near = "c.scrollTop = 0; u.scrollIntoView({container: 'nearest', block: 'end'}); c.scrollTop";
    assert_eq!(ev(&mut p, near), "185");
}
