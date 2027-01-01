#![forbid(unsafe_code)]
//! Каким цветом рисуется вычисленный цвет: `color_paint.tsv` — точки снимка Linux Chrome
//! 157.0.8103.78 (`--headless --screenshot --force-color-profile=srgb`) при `color: rgb(200, 0, 0)`:
//! значение, фон, рамка, `fill`, `stroke`, `fill=currentColor` у `<svg>` с этим `color`, текст,
//! холст страницы.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{DeviceMetrics, LoadOptions, Page, PrintParams, RunLimits, ScreenshotParams};

const LINUX: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
const WINDOWS: &str = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
const HEAD: &str = "<!DOCTYPE html><meta charset=utf-8><style>*{margin:0}body{color:rgb(200,0,0)}\
    i{position:absolute;width:20px;height:20px;overflow:hidden;box-sizing:border-box}svg{display:block}</style>";

fn load(html: &str) -> Page {
    load_with(html, untra_profile::load(LINUX).expect("пример профиля"))
}

fn load_with(html: &str, profile: untra_profile::Profile) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        // Не `about:blank`: у него в тёмном окне свой холст (`color_scheme::about_blank`).
        url: Some(untra_page::Url::parse("https://example.test/").expect("URL теста")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    p
}

/// Снимок `html`; точка — `rrggbb`.
fn shot(html: &str, width: u32, height: u32) -> impl Fn(u32, u32) -> String + use<> {
    shot_of(load(html), width, height)
}

fn shot_of(mut p: Page, width: u32, height: u32) -> impl Fn(u32, u32) -> String + use<> {
    p.set_device_metrics_override(DeviceMetrics { width: width as i32, height: height as i32, device_scale_factor: 1.0, ..DeviceMetrics::default() })
        .expect("метрики");
    let img = p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
    move |x, y| {
        let [r, g, b, _] = img.pixel(x, y).expect("точка");
        format!("{r:02x}{g:02x}{b:02x}")
    }
}

fn rows() -> Vec<Vec<&'static str>> {
    include_str!("color_paint.tsv").lines().map(|l| l.split('\t').collect()).collect()
}

fn check(bad: &[String]) {
    assert!(bad.is_empty(), "{} расхождений:\n{}", bad.len(), bad.join("\n"));
}

/// Блоки 20×20 по одному на значение: столбец `column` данных.
fn blocks(column: usize, block: &dyn Fn(&str) -> (String, String)) {
    blocks_except(column, &[], block);
}

/// То же, но значения `known` расходятся с Chrome (долг, SPEC `dom`): разошлись должны ровно они.
fn blocks_except(column: usize, known: &[&str], block: &dyn Fn(&str) -> (String, String)) {
    let rows = rows();
    let cell = |(i, r): (usize, &Vec<&str>)| {
        let (style, inner) = block(r[0]);
        format!("<i style='left:0;top:{}px;{style}'>{inner}</i>", i * 20)
    };
    let html = format!("{HEAD}{}", rows.iter().enumerate().map(cell).collect::<String>());
    let at = shot(&html, 20, rows.len() as u32 * 20);
    let bad: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (r, at(10, i as u32 * 20 + 10)))
        .filter(|(r, got)| (got != r[column]) != known.contains(&r[0]))
        .map(|(r, got)| format!("{}: {got}, Chrome {}", r[0], r[column]))
        .collect();
    check(&bad);
}

#[test]
fn background() {
    blocks(1, &|c| (format!("background-color:{c}"), String::new()));
}

#[test]
fn border() {
    blocks(2, &|c| (format!("border-top:20px solid {c}"), String::new()));
}

fn svg(attrs: &str) -> String {
    format!("<svg width=20 height=20><path d='M0 10H20' stroke-width=20 {attrs} /></svg>")
}

/// Функция от `currentcolor`: цвет узла знает только `gfx`, а ответ разбора — готовый цвет.
const SVG_KNOWN: &[&str] = &["color-mix(in oklab, currentcolor, blue)", "rgb(from currentcolor r g 200)"];

#[test]
fn svg_fill() {
    blocks_except(3, SVG_KNOWN, &|c| (String::new(), format!("<svg width=20 height=20><rect width=20 height=20 fill='{c}' /></svg>")));
}

#[test]
fn svg_stroke() {
    blocks_except(4, SVG_KNOWN, &|c| (String::new(), svg(&format!("stroke='{c}'"))));
}

/// Слова ссылок в `fill` — цвета `<body link alink>` документа.
#[test]
fn svg_link_words() {
    let rect = |fill: &str| format!("<svg width=20 height=20><rect width=20 height=20 fill='{fill}' /></svg>");
    let html = format!(
        "<!DOCTYPE html><style>*{{margin:0}}svg{{display:block}}</style><body link='#123456' alink='#654321'>{}{}",
        rect("-webkit-link"),
        rect("-webkit-activelink")
    );
    let at = shot(&html, 60, 60);
    assert_eq!([at(10, 10), at(10, 30)], ["123456", "654321"]);
}

#[test]
fn svg_current_color() {
    blocks(5, &|c| (format!("color:{c}"), svg("stroke=currentColor")));
}

#[test]
fn text() {
    let rows = rows();
    let line = |(i, r): (usize, &Vec<&str>)| {
        format!("<b style='position:absolute;left:0;top:{}px;font:bold 60px/60px sans-serif;color:{}'>H</b>", i * 60, r[0])
    };
    let html = format!("{HEAD}{}", rows.iter().enumerate().map(line).collect::<String>());
    let at = shot(&html, 60, rows.len() as u32 * 60);
    let mut bad = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        let top = i as u32 * 60;
        let solid = (top..top + 60).flat_map(|y| (0..60).map(move |x| (x, y))).filter(|&(x, y)| at(x, y) == r[6]).count();
        if solid < 200 {
            bad.push(format!("{}: точек цвета {} — {solid}", r[0], r[6]));
        }
    }
    check(&bad);
}

/// Фон `<body>` уходит на холст страницы.
#[test]
fn canvas() {
    let mut bad = Vec::new();
    for r in rows() {
        let html = format!("<!DOCTYPE html><style>html{{color:rgb(200,0,0)}}body{{background-color:{}}}</style>", r[0]);
        let got = shot(&html, 40, 40)(20, 20);
        if got != r[7] {
            bad.push(format!("{}: {got}, Chrome {}", r[0], r[7]));
        }
    }
    check(&bad);
}

/// Фон `<body>` на заданном базовом цвете окна (`--default-background-color`), точка с альфой.
#[test]
fn canvas_on_base_color() {
    use untra_page::Rgba;
    let shots = |base: Rgba| {
        ["transparent", "alpha(from red / 0.5)", "oklch(0.5 0.2 30 / 0.5)", "color-mix(in srgb, red 30%, transparent)", "rgb(1, 2, 3)"].map(|c| {
            let mut p = load(&format!("<!DOCTYPE html><style>body{{background-color:{c}}}</style>"));
            let params = ScreenshotParams { background_override: Some(base), ..ScreenshotParams::default() };
            p.capture_screenshot_pixels(params).expect("снимок").pixel(20, 20).expect("точка")
        })
    };
    let clear = [[0, 0, 0, 0], [255, 0, 0, 128], [185, 14, 2, 128], [255, 0, 0, 77], [1, 2, 3, 255]];
    assert_eq!(shots(Rgba::new(0, 0, 0, 0)), clear);
    let blue = [[16, 32, 48, 255], [136, 16, 24, 255], [101, 23, 24, 255], [88, 22, 34, 255], [1, 2, 3, 255]];
    assert_eq!(shots(Rgba::new(16, 32, 48, 255)), blue);
}

/// Анимации между записями цвета, половина пути: данные `style`, но кадры — из таблицы стилей.
#[test]
fn animations() {
    let rows: Vec<Vec<&str>> = include_str!("../../../style/tests/style/data/color_uses.tsv")
        .lines()
        .map(|l| l.split('\t').collect::<Vec<_>>())
        .filter(|r| r[0] == "anim")
        .collect();
    assert!(!rows.is_empty());
    let mut css = String::from(
        "p{color:rgb(10,20,30);background-color:oklch(0.6 0.1 50)}\
         i{color:rgb(200,0,0);border:1px solid;animation:1s -.5s linear paused both}",
    );
    let mut body = String::new();
    for (i, r) in rows.iter().enumerate() {
        css += &format!("@keyframes k{i}{{from{{{0}:{1}}}to{{{0}:{2}}}}}#e{i}{{animation-name:k{i}}}", r[1], r[2], r[3]);
        body += &format!("<i id=e{i} data-p={}></i>", r[1]);
    }
    let got = load(&format!("<!DOCTYPE html><style>{css}</style><p>{body}</p>"))
        .evaluate("[...document.querySelectorAll('i')].map(e=>getComputedStyle(e).getPropertyValue(e.dataset.p)).join('\\n')")
        .expect("сценарий");
    let got: Vec<&str> = got.lines().collect();
    assert_eq!(got.len(), rows.len());
    let bad: Vec<_> = rows
        .iter()
        .zip(got)
        .filter(|(r, got)| !near(got, r[6]))
        .map(|(r, got)| format!("{}: {} -> {}: {got}, Chrome {}", r[1], r[2], r[3], r[6]))
        .collect();
    check(&bad);
}

/// Равны с точностью до единицы шестой значащей цифры (`float` Blink).
fn near(a: &str, b: &str) -> bool {
    let words = |s: &str| s.split([' ', ',', '(', ')']).map(str::to_owned).collect::<Vec<_>>();
    let (a, b) = (words(a), words(b));
    a.len() == b.len()
        && a.iter().zip(&b).all(|(a, b)| {
            a == b || a.contains('.') && a.parse::<f64>().ok().zip(b.parse::<f64>().ok()).is_some_and(|(a, b)| (a - b).abs() < 1.1e-6)
        })
}

/// Рамка от `currentcolor` ссылки идёт плавно
/// (`InterpolableColor::current_color_`). Ожидания — `getComputedStyle` того же Chrome.
#[test]
fn border_animates_from_current_color() {
    let run = "animation:k 1s -.5s linear paused both";
    let link = "<a id=a href=http://x.test/n>t<b id=b>u</b></a>";
    let got = load(&format!(
        "<!DOCTYPE html><style>@keyframes k{{to{{border-top-color:red}}}}a{{border:1px solid;{run}}}</style>{link}"
    ))
    .evaluate(
        "{const g=(i,p)=>getComputedStyle(document.getElementById(i)).getPropertyValue(p);\
         [g('a','color'),g('b','color'),g('a','border-top-color')].join('|')}",
    )
    .expect("сценарий");
    assert_eq!(got, "rgb(0, 0, 238)|rgb(0, 0, 238)|rgb(128, 0, 119)");
}

const SELECTION: &str = "<!DOCTYPE html><style>*{margin:0}body{color:rgb(200,0,0)}div{height:20px}svg{display:block}</style>\
    <div id=a style='background-color:Highlight'></div><div id=b style='background-color:HighlightText'></div>\
    <div id=c style='box-sizing:border-box;border-top:20px solid Highlight'></div>\
    <div id=d style='color:Highlight'></div>\
    <svg width=20 height=20><rect width=20 height=20 fill='Highlight' /></svg>\
    <img width=20 height=20 src=\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'><rect width='20' height='20' fill='Highlight'/></svg>\">";

/// Что видит сайт (`getComputedStyle` фона, рамки и `color`) и что нарисовано: четыре блока, `fill`
/// в `<svg>` и в SVG-изображении.
fn selection(profile: untra_profile::Profile) -> (String, [String; 5]) {
    let mut p = load_with(SELECTION, profile);
    let seen = p
        .evaluate("[[a,'background-color'],[b,'background-color'],[c,'border-top-color'],[d,'color']].map(([e,n])=>getComputedStyle(e).getPropertyValue(n)).join('|')")
        .expect("стили");
    let at = shot_of(p, 60, 130);
    (seen, [10, 30, 50, 90, 110].map(|y| at(10, y)))
}

/// Linux: слова выделения — съёмка Chrome (`style/tests/style/data/system_words.tsv`): 80 % на белом.
#[test]
fn selection_words_linux() {
    let (seen, drawn) = selection(untra_profile::load(LINUX).expect("профиль"));
    assert_eq!(seen, "rgba(0, 65, 198, 0.8)|rgb(255, 255, 255)|rgba(0, 65, 198, 0.8)|rgba(0, 65, 198, 0.8)");
    assert_eq!(drawn, ["3367d1", "ffffff", "3367d1", "3367d1", "3367d1"]);
}

/// Windows без `system_colors`: цвет — настройка ПК и не выдуман: сайт видит слово, фон не рисуется,
/// рамка — цветом текста.
#[test]
fn selection_words_windows_without_colors() {
    let profile = untra_profile::load(WINDOWS).expect("профиль");
    assert_eq!(profile.system_colors, None);
    let (seen, drawn) = selection(profile);
    assert_eq!(seen, "highlight|highlighttext|highlight|highlight");
    assert_eq!(drawn[..3], ["ffffff", "ffffff", "c80000"]);
}

/// Windows с разделом: оба слова — светлые цвета профиля, альфа — тоже.
#[test]
fn selection_words_from_profile() {
    use untra_profile::types::{SelectionColors, SystemColors};
    let pair = |h: &str, t: &str| SelectionColors { highlight: h.into(), highlight_text: t.into() };
    let mut profile = untra_profile::load(WINDOWS).expect("профиль");
    profile.system_colors = Some(SystemColors { light: pair("#010203", "#a0b0c080"), dark: pair("#0a0b0c", "#0d0e0f") });
    let (seen, drawn) = selection(profile);
    assert_eq!(seen, "rgb(1, 2, 3)|rgba(160, 176, 192, 0.5)|rgb(1, 2, 3)|rgb(1, 2, 3)");
    assert_eq!(drawn, ["010203", "cfd7df", "010203", "010203", "010203"]);
}

/// Фон холста — и в печати, когда фоны печатаются.
#[test]
fn canvas_is_printed() {
    let html = "<!DOCTYPE html><style>body{background-color:color-mix(in srgb, #003366, #003366)}</style>";
    let printed = |on| {
        let pdf = load(html).print_to_pdf(PrintParams { print_background: on, ..PrintParams::default() }).expect("PDF");
        let text = super::link_color::streams(&pdf);
        let words: Vec<&str> = text.split_whitespace().collect();
        words.windows(4).any(|w| w[0] == "0" && w[1].starts_with(".2") && w[2].starts_with(".4") && w[3] == "rg")
    };
    assert_eq!((printed(true), printed(false)), (true, false));
}

/// Смена `color` — отрисовка (`style/src/diff.rs`), и у потребителей `currentcolor`, `color-mix()` и
/// `fill` тоже: раскладка не повторяется, а снимок — как у страницы с этим цветом сразу.
#[test]
fn color_change_repaints_without_layout() {
    use untra_dom::layout_count_for_testing as layouts;
    let page = |color: &str| {
        load(&format!(
            "{HEAD}<style>div{{height:20px}}</style><body style='color:{color}'><div style='background-color:currentcolor'></div>\
             <div style='background-color:color-mix(in srgb,currentcolor,blue)'></div><div style='box-sizing:border-box;border-top:20px solid'></div>\
             <p><b><div style='background-color:oklch(from currentcolor l c h / .5)'></div></b></p>\
             <svg width=20 height=20><rect width=20 height=20 fill=currentColor /></svg><div>текст</div>"
        ))
    };
    let drawn = |p: &mut Page| p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
    let run = |p: &mut Page, src: &str| p.evaluate(src).expect("сценарий");
    let edits = [
        ("a.currentTime = 500", "rgb(100, 0, 100)"),
        ("a.cancel()", "rgb(200, 0, 0)"),
        ("document.body.style.color = 'rgb(0, 100, 0)'", "rgb(0, 100, 0)"),
    ];
    // Второй страницы на потоке быть не может: снимки новых страниц — заранее.
    let fresh = edits.map(|(_, color)| drawn(&mut page(color)).rgba);
    let mut p = page("rgb(200, 0, 0)");
    let mut before = drawn(&mut p).rgba;
    run(&mut p, "a = document.body.animate([{}, { color: 'rgb(0, 0, 200)' }], 1000); a.pause(); a.currentTime = 250; document.body.offsetHeight");
    for ((edit, _), fresh) in edits.into_iter().zip(fresh) {
        let count = layouts();
        run(&mut p, &format!("{edit}; document.body.offsetHeight"));
        assert_eq!(layouts() - count, 0, "{edit}: раскладок");
        let now = drawn(&mut p).rgba;
        assert!(now != before, "{edit}: снимок прежний");
        assert!(now == fresh, "{edit}: не как у новой страницы");
        before = now;
    }
}
