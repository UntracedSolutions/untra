#![forbid(unsafe_code)]
//! Полосы прокрутки на снимке. Ожидания — съёмка Chrome for Testing 157 (Windows 11, окно 929×861,
//! DSF 1, тёмная схема системы), кроме помеченных кодом Blink.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{ClipRect, LoadOptions, Page, RunLimits, RunOutcome, ScreenshotImage, ScreenshotParams};

const TRACK: [u8; 3] = [0x2c; 3];
const THUMB: [u8; 3] = [0x9f; 3];
const LIGHT_TRACK: [u8; 3] = [0xfc; 3];
const LIGHT_THUMB: [u8; 3] = [0x8b; 3];
const CONTENT: [u8; 3] = [0xdd, 0xee, 0xff];

fn load(profile: &str, html: &str) -> Page {
    let profile = untra_profile::load(profile).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn windows(html: &str) -> Page {
    load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json"), html)
}

fn page(css: &str, width: &str) -> String {
    format!("<!doctype html><meta charset=utf8><style>body{{margin:0;}}{css}</style><body><div style=\"height:3000px;width:{width};background:#def\"></div>")
}

fn shot(p: &mut Page) -> ScreenshotImage {
    p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок")
}

fn px(s: &ScreenshotImage, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * s.width + x) * 4) as usize;
    [s.rgba[i], s.rgba[i + 1], s.rgba[i + 2]]
}

type Point = (u32, u32, [u8; 3]);

#[track_caller]
fn check(s: &ScreenshotImage, points: &[Point]) {
    check_known(s, points, &[]);
}

/// `known` — точки `points`, где наш цвет другой по известной причине, и этот цвет: иной ответ, в том
/// числе верный, роняет тест.
#[track_caller]
fn check_known(s: &ScreenshotImage, points: &[Point], known: &[Point]) {
    let ours = |x, y| known.iter().find(|k| (k.0, k.1) == (x, y)).map(|k| k.2);
    for k in known {
        assert!(points.iter().any(|p| (p.0, p.1) == (k.0, k.1) && p.2 != k.2), "лишняя строка {k:x?}");
    }
    let bad: Vec<_> = points.iter().filter(|&&(x, y, c)| px(s, x, y) != ours(x, y).unwrap_or(c)).map(|&(x, y, c)| (x, y, c, px(s, x, y))).collect();
    assert!(bad.is_empty(), "(x, y, Chrome, наше): {bad:x?}");
}

#[test]
fn window_vertical_bar_follows_scroll() {
    let mut p = windows(&page("", "auto"));
    let s = shot(&mut p);
    assert_eq!((s.width, s.height), (929, 861));
    check(
        &s,
        &[
            (913, 100, CONTENT),
            (914, 100, TRACK),
            (916, 100, TRACK),
            (917, 100, THUMB),
            (925, 100, THUMB),
            (926, 100, TRACK),
            (928, 100, TRACK),
            (921, 17, TRACK),
            (921, 18, THUMB),
            (921, 254, THUMB),
            (921, 255, TRACK),
            (921, 860, TRACK),
        ],
    );
    p.evaluate("scrollTo(0, 700)").expect("прокрутка");
    let s = shot(&mut p);
    check(&s, &[(921, 209, TRACK), (921, 210, THUMB), (921, 446, THUMB), (921, 447, TRACK), (917, 330, THUMB)]);
}

/// Концы ползунка: покрытие пикселей дуги — шейдера скругления на GPU, а не растра CPU (съёмка win-y,
/// win-xy). Известное расхождение: Skia CPU смешивает в 8 битах с отбрасыванием дроби, GPU округляет —
/// `KNOWN`, (Chrome, наше).
#[test]
fn thumb_ends() {
    const END: [[u8; 9]; 5] = [
        [0x2c, 0x2c, 0x69, 0x93, 0x9f, 0x93, 0x69, 0x2c, 0x2c],
        [0x2c, 0x84, 0x9f, 0x9f, 0x9f, 0x9f, 0x9f, 0x84, 0x2c],
        [0x69, 0x9f, 0x9f, 0x9f, 0x9f, 0x9f, 0x9f, 0x9f, 0x69],
        [0x93, 0x9f, 0x9f, 0x9f, 0x9f, 0x9f, 0x9f, 0x9f, 0x93],
        [0x9f; 9],
    ];
    const KNOWN: [(u8, u8); 2] = [(0x69, 0x68), (0x93, 0x92)];
    let end = END.map(|row| row.map(|c| KNOWN.iter().find(|k| k.0 == c).map_or(c, |k| k.1)));
    let s = shot(&mut windows(&page("", "auto")));
    let row = |y: u32| [0, 1, 2, 3, 4, 5, 6, 7, 8].map(|x| px(&s, 917 + x, y)[0]);
    assert_eq!([18, 19, 20, 21, 22].map(row), end);
    assert_eq!([254, 253, 252, 251, 250].map(row), end);
    let s = shot(&mut windows(&page("", "2000px")));
    let column = |x: u32| [0, 1, 2, 3, 4, 5, 6, 7, 8].map(|y| px(&s, x, 849 + y)[0]);
    assert_eq!([18, 19, 20, 21, 22].map(column), end);
}

/// Стрелка вверх: сплошные пиксели строк 6–11 и чистая дорожка вокруг.
#[test]
fn window_arrows() {
    let mut p = windows(&page("", "auto"));
    let s = shot(&mut p);
    check(&s, &[(921, 4, TRACK), (921, 7, THUMB), (921, 10, THUMB), (918, 10, THUMB), (924, 10, THUMB), (916, 10, TRACK), (926, 10, TRACK), (921, 12, TRACK)]);
    check(&s, &[(921, 849, TRACK), (921, 851, THUMB), (918, 851, THUMB), (924, 851, THUMB), (921, 855, THUMB), (921, 857, TRACK)]);
}

#[test]
fn both_window_bars_and_corner() {
    let mut p = windows(&page("", "2000px"));
    let s = shot(&mut p);
    check(
        &s,
        &[
            (928, 860, TRACK),
            (914, 846, TRACK),
            (913, 845, CONTENT),
            (0, 846, TRACK),
            (9, 853, THUMB),
            (4, 849, TRACK),
            (17, 853, TRACK),
            (18, 853, THUMB),
            (30, 849, THUMB),
            (30, 857, THUMB),
            (30, 858, TRACK),
            (30, 848, TRACK),
        ],
    );
}

#[test]
fn scrollbar_color_and_thin() {
    let (red, yellow) = ([255, 0, 0], [255, 255, 0]);
    let mut p = windows(&page("html{scrollbar-color:red #ff0}", "auto"));
    let s = shot(&mut p);
    check(&s, &[(921, 100, red), (915, 100, yellow), (921, 7, red), (921, 500, yellow), (914, 0, yellow)]);
    drop(p);
    let mut p = windows(&page("html{scrollbar-width:thin}", "auto"));
    let s = shot(&mut p);
    check(
        &s,
        &[(918, 100, CONTENT), (919, 100, TRACK), (920, 100, TRACK), (921, 100, THUMB), (926, 100, THUMB), (927, 100, TRACK), (923, 11, TRACK), (923, 13, THUMB), (923, 5, THUMB), (923, 0, TRACK)],
    );
}

/// `clip` и `captureBeyondViewport` — без полос окна (съёмка: win-y-clip, win-y-beyond).
#[test]
fn window_bars_absent_from_clip_and_document_shots() {
    let mut p = windows(&page("", "auto"));
    let clip = Some(ClipRect { x: 0.0, y: 0.0, width: 929.0, height: 861.0 });
    let s = p.capture_screenshot_pixels(ScreenshotParams { clip, ..ScreenshotParams::default() }).expect("снимок");
    assert_ne!(px(&s, 921, 100), THUMB);
    assert_ne!(px(&s, 921, 100), TRACK);
    let s = p.capture_screenshot_pixels(ScreenshotParams { capture_beyond_viewport: true, ..ScreenshotParams::default() }).expect("снимок");
    assert_ne!(px(&s, 921, 100), THUMB);
}

/// Полосы блоков: при `color-scheme: normal` светлые и в тёмной системе, над фоном, под отсечением
/// содержимого; без переполнения — без ползунка; в RTL — слева (съёмка scroll-block).
#[test]
fn block_bars() {
    let html = "<!doctype html><style>*{box-sizing:border-box}html,body{margin:0;background:#fff}body{height:600px;overflow:hidden;position:relative}\
        .c{position:absolute;top:30px;width:120px;height:90px;background:#eee}.c>div{width:300px;height:400px;background:#def}</style>\
        <div class=c style=\"left:30px;overflow:auto\"><div></div></div>\
        <div class=c style=\"left:330px;overflow-y:scroll\"></div>\
        <div class=c style=\"left:480px;overflow:scroll;direction:rtl\"><div></div></div>\
        <div class=c style=\"left:630px;overflow:scroll;color-scheme:dark\"><div></div></div>";
    let mut p = windows(html);
    let s = shot(&mut p);
    check(
        &s,
        &[
            (134, 32, CONTENT),
            (135, 32, LIGHT_TRACK),
            (142, 40, LIGHT_THUMB),
            (142, 95, LIGHT_THUMB),
            (149, 119, LIGHT_TRACK),
            (142, 102, LIGHT_TRACK),
            // Нечего прокручивать: стрелки есть, ползунка нет.
            (442, 40, LIGHT_THUMB),
            (442, 75, LIGHT_TRACK),
            (442, 110, LIGHT_THUMB),
            // RTL: полоса у левого края, содержимое — у правого.
            (481, 32, LIGHT_TRACK),
            (487, 40, LIGHT_THUMB),
            (598, 32, CONTENT),
            (735, 32, TRACK),
            (742, 40, THUMB),
        ],
    );
    assert_eq!(px(&s, 921, 100), [255; 3], "полосы окна нет");
}

/// Полосы окон вложенных кадров: в тёмной системе светлые, тёмные — по своей `color-scheme`, в RTL —
/// слева; ползунок наименьшей длины и во всю короткую дорожку; ручка `resize` без полос и на уголке.
/// Известное расхождение — смешение в 8 битах, как в `thumb_ends`.
#[test]
fn frame_bars_and_resizers() {
    let frame = |at: &str, doc: &str| format!("<iframe style=\"left:{at}\" srcdoc=\"<!doctype html>{doc}\"></iframe>");
    let html = [
        "<!doctype html><meta charset=utf8><style>body{margin:0;background:#ddd}iframe{position:absolute;top:20px;width:100px;height:100px;border:0}\
         div[style*=resize]{position:absolute;top:140px;width:100px;height:60px;resize:both;background:#fff}</style>",
        &frame("20px", "<style>body{margin:0;height:600px;background:#def}</style>"),
        &frame(
            "140px",
            "<style>html{scrollbar-color:currentcolor #ff0;color:#c80000}body{margin:0;height:3000px;background:#def}</style><script>onload=()=>scrollTo(0,5000)</script>",
        ),
        &frame("260px", "<style>body{margin:0;width:600px;height:600px;background:#def}</style>"),
        &frame("380px", "<style>html{color-scheme:dark}body{margin:0;height:600px}</style>"),
        &frame("20px;top:140px;width:120px", "<html dir=rtl><style>body{margin:0;height:600px;background:#def}</style>"),
        "<div style=\"left:300px;overflow:hidden;resize:both\"></div><div style=\"left:420px;overflow:scroll;resize:both\"><p style=\"margin:0;height:400px\"></div>",
    ]
    .concat();
    let mut p = windows(&html);
    let s = shot(&mut p);
    let (red, yellow) = ([0xc8, 0, 0], [255, 255, 0]);
    check_known(
        &s,
        &[
            (104, 46, CONTENT),
            (105, 46, LIGHT_TRACK),
            (107, 46, LIGHT_TRACK),
            (108, 46, LIGHT_THUMB),
            (116, 46, LIGHT_THUMB),
            (117, 46, LIGHT_TRACK),
            (112, 37, LIGHT_TRACK),
            (112, 38, LIGHT_THUMB),
            (112, 54, LIGHT_THUMB),
            (112, 55, LIGHT_TRACK),
            (232, 28, red),
            (232, 46, yellow),
            (232, 84, yellow),
            (232, 85, red),
            (232, 101, red),
            (232, 102, yellow),
            (277, 112, LIGHT_TRACK),
            (278, 112, LIGHT_THUMB),
            (294, 112, LIGHT_THUMB),
            (295, 112, LIGHT_TRACK),
            (352, 112, LIGHT_TRACK),
            (465, 46, TRACK),
            (468, 46, THUMB),
            (476, 46, THUMB),
            (477, 46, TRACK),
            (20, 166, LIGHT_TRACK),
            (23, 166, LIGHT_THUMB),
            (31, 166, LIGHT_THUMB),
            (32, 166, LIGHT_TRACK),
            (35, 166, CONTENT),
            (391, 195, [255; 3]),
            (393, 195, [0x7d; 3]),
            (397, 195, [0x7d; 3]),
            // Выборки MSAA: одна из четырёх по бокам линии, все четыре на её конце.
            (397, 190, [0xd9; 3]),
            (396, 191, [0xd9; 3]),
            (397, 192, [0xf0; 3]),
            (391, 197, [0x66; 3]),
            (391, 198, [0xd9; 3]),
            (512, 157, LIGHT_TRACK),
            (512, 158, LIGHT_THUMB),
            (512, 166, LIGHT_THUMB),
            (512, 167, LIGHT_TRACK),
            (460, 192, LIGHT_TRACK),
            (513, 195, [0x7c; 3]),
            (517, 195, [0x7c; 3]),
        ],
        &[
            (393, 195, [0x7c; 3]),
            (397, 195, [0x7c; 3]),
        ],
    );
}

/// Linux: та же тема, светлая схема профиля, стрелки — `PathForArrow` (native_theme_base.cc:511).
#[test]
fn linux_window_bar() {
    let mut p = load(include_str!("../../../profile/examples/linux-x64-cft157-ref.json"), &page("", "auto"));
    let s = shot(&mut p);
    let r = s.width;
    check(&s, &[(r - 16, 100, CONTENT), (r - 15, 100, LIGHT_TRACK), (r - 8, 100, LIGHT_THUMB), (r - 8, 17, LIGHT_TRACK), (r - 8, 9, LIGHT_THUMB), (r - 1, s.height - 1, LIGHT_TRACK)]);
}
