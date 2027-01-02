#![forbid(unsafe_code)]
//! Скругления на снимке страницы и в `elementFromPoint`. Цвета точек и попадания сняты с Chrome
//! for Testing 157 (Linux, плотность 1, с видеокартой и без — одинаково): бокс начинается в
//! (10, 8), точки — сплошные участки вдали от сглаженных краёв.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{DeviceMetrics, LoadOptions, Page, RunLimits, RunOutcome, ScreenshotImage, ScreenshotParams};

/// PNG 4×2, сплошной `rgb(0, 128, 255)`.
const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAQAAAACCAIAAADwyuo0AAAAD0lEQVR4nGNgaPiPQMgcAJO6C/kR1rgoAAAAAElFTkSuQmCC";
const KID: &str = "<div style='width:90px;height:60px;background:#0a7;margin:-5px'></div>";

const WHITE: [u8; 3] = [255; 3];
const RED: [u8; 3] = [204, 0, 51];
const BLUE: [u8; 3] = [0, 102, 204];
const DARK: [u8; 3] = [51; 3];
const PIC: [u8; 3] = [0, 128, 255];
const GREEN: [u8; 3] = [0, 170, 119];

/// Известные расхождения листа: ячейка, число точек и наибольшая разница канала. Сверяются точно;
/// причины — «Отрисовка» в `layout/SPEC.md`.
const KNOWN: [(&str, usize, u8); 6] = [
    ("blend-elliptic", 3, 8),
    ("blend-nested", 16, 1),
    ("blend-filter", 6, 1),
    ("blend-turned", 5, 38),
    ("blend-by-solid-quarter", 14, 39),
    ("blend-by-solid-rotate", 45, 64),
];

/// Чем пробная правка обнулила ячейку или приблизила её к Chrome.
const NO_SURFACE: &str = "нет поверхности группы без 3D (`RenderSurfaceReason::kBlendMode`, property_tree_manager.cc:1314)";
const PARTLY: &str = "частично — нет поверхности группы без 3D (`RenderSurfaceReason::kBlendMode`), остаток не установлен";
const UNKNOWN: &str = "причина не установлена";

/// Открытые расхождения листа: как [`KNOWN`], сверяются точно.
const OPEN: [(&str, usize, u8, &str); 11] = [
    ("blend-corners", 2, 6, NO_SURFACE),
    ("blend-by-solid-opacity", 3, 7, NO_SURFACE),
    ("blend-by-solid-own-scale", 4, 8, NO_SURFACE),
    ("blend-by-solid-own-filter", 8, 3, PARTLY),
    ("blend-own-solid", 1, 10, UNKNOWN),
    ("blend-by-solid-ellipse-in-circle", 3, 7, UNKNOWN),
    ("blend-by-solid-circle-in-ellipse", 7, 8, UNKNOWN),
    ("blend-by-solid-circles", 17, 2, UNKNOWN),
    ("blend-by-scene", 3, 12, PARTLY),
    ("blend-escaped", 16, 1, UNKNOWN),
    ("blend-escaped-shift", 10, 1, UNKNOWN),
];

fn load(body: &str) -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let html = format!("<!DOCTYPE html><body style='margin: 0; height: 600px'>{body}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    let m = DeviceMetrics { width: 800, height: 600, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    p.set_device_metrics_override(m).expect("метрики");
    p
}

fn shot(html: &str) -> ScreenshotImage {
    let mut p = load(&format!("<div style='position:absolute;left:10px;top:8px'>{html}</div>"));
    p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок")
}

fn check(name: &str, html: &str, points: &[(u32, u32, [u8; 3])]) {
    let img = shot(html);
    for &(x, y, c) in points {
        assert_eq!(img.pixel(x, y).expect("пиксель")[..3], c, "{name} ({x}, {y})");
    }
}

fn div(style: &str, kid: &str) -> String {
    format!("<div style='width:60px;height:40px;{style}'>{kid}</div>")
}

#[test]
fn fills() {
    let f = |r: &str| div(&format!("background:#c03;border-radius:{r}"), "");
    check("px", &f("10px"), &[(10, 8, WHITE), (11, 10, WHITE), (13, 9, WHITE), (20, 8, RED), (40, 28, RED)]);
    check("50%", &f("50%"), &[(15, 12, WHITE), (40, 28, RED)]);
    check("эллипс", &f("30px / 10px"), &[(12, 9, WHITE), (25, 8, WHITE), (11, 28, RED), (40, 28, RED)]);
    check("4 угла", &f("4px 12px 20px 0"), &[(69, 8, WHITE), (67, 46, WHITE), (10, 47, RED)]);
    check("тесно", &f("50px 40px 10px 0"), &[(20, 10, WHITE), (12, 40, RED), (68, 40, RED)]);
    check("calc", &f("calc(10% + 3px)"), &[(10, 8, WHITE), (40, 28, RED)]);
}

/// Радиус больше любой длины (`rounded-full` в Tailwind 4 — `calc(infinity * 1px)`) — такая же пилюля, как у просто
/// большого: длину ограничивает `ClampToCSSLengthRange`. Проценты и `calc` с ними не ограничены, сумма радиусов стороны
/// переполняет `float`, и `ConstrainRadii` спрямляет углы. Снято с CfT 157: фон, отсечение и попадание.
#[test]
fn huge_radius_is_a_pill_and_huge_percent_is_square() {
    let size = "width:100px;height:40px";
    let picture = |r: &str| {
        shot(&format!(
            "<div style='{size};background:#c03;border-radius:{r}'></div>\
             <div style='{size};box-sizing:border-box;border:6px solid #06c;box-shadow:3px 4px 5px 2px #333;margin:20px 0;border-radius:{r}'></div>\
             <img src='{PNG}' style='{size};display:block;border-radius:{r}'>\
             <div style='{size};overflow:hidden;margin:20px 0;border-radius:{r}'><div style='{size};background:#0a7'></div></div>"
        ))
    };
    let pill = picture("9999px");
    for (x, y, c) in [(10, 8, WHITE), (13, 12, WHITE), (60, 28, RED), (100, 28, RED), (10, 128, WHITE), (60, 148, PIC), (10, 188, WHITE), (60, 208, GREEN)] {
        assert_eq!(pill.pixel(x, y).expect("пиксель")[..3], c, "9999px ({x}, {y})");
    }
    let square = picture("0");
    let round = ["9999px", "calc(infinity * 1px)", "3e38px"];
    let straight = ["calc(infinity * 1%)", "1e39%", "1e38%", "calc(1% + 3e38px)", "calc(1% + infinity * 1px)"];
    let mut report = Vec::new();
    for (r, want) in round.map(|r| (r, &pill)).into_iter().chain(straight.map(|r| (r, &square))) {
        let img = picture(r);
        let differ = (0..260).flat_map(|y| (0..130).map(move |x| (x, y))).filter(|&(x, y)| img.pixel(x, y) != want.pixel(x, y));
        let differ: Vec<_> = differ.collect();
        if let Some(first) = differ.first() {
            report.push(format!("{r}: точек {}, первая {first:?}", differ.len()));
        }
        let mut p = load(&format!(
            "<div id=box style='position:absolute;left:0;top:0;{size};border-radius:{r}'></div>\
             <div id=clip style='position:absolute;left:0;top:100px;{size};border-radius:{r};overflow:hidden;pointer-events:none'>\
             <div id=kid style='{size};pointer-events:auto'></div></div>"
        ));
        for (x, y, id, corner) in [(2, 2, "box", true), (97, 37, "box", true), (50, 20, "box", false), (0, 20, "box", false), (2, 102, "kid", true), (97, 137, "kid", true), (50, 120, "kid", false)] {
            let id = if corner && round.contains(&r) { "" } else { id };
            let got = p.evaluate(&format!("document.elementFromPoint({x}, {y})?.id ?? ''")).expect("значение");
            if got != id {
                report.push(format!("{r} ({x}, {y}): {got}, в Chrome {id:?}"));
            }
        }
    }
    assert!(report.is_empty(), "{}", report.join("\n"));
}

#[test]
fn borders() {
    let b = |s: &str| div(s, "");
    check(
        "равная",
        &b("background:#c03;border:6px solid #06c;border-radius:12px"),
        &[(10, 8, WHITE), (12, 11, WHITE), (14, 12, BLUE), (30, 10, BLUE), (40, 30, RED)],
    );
    check(
        "разные ширины",
        &b("background:#c03;border:solid #06c;border-width:2px 8px 12px 4px;border-radius:14px"),
        &[(11, 9, WHITE), (13, 11, WHITE), (11, 30, BLUE), (78, 30, BLUE), (40, 55, BLUE), (75, 14, BLUE), (40, 30, RED)],
    );
    check(
        "цвета",
        &b("border:8px solid;border-color:#c00 #0a0 #00c #cc0;border-radius:16px"),
        &[(13, 11, WHITE), (80, 20, [0, 170, 0]), (30, 58, [0, 0, 204]), (12, 40, [204, 204, 0]), (70, 12, [204, 0, 0])],
    );
    check(
        "толще радиуса",
        &b("border:18px solid #06c;border-radius:10px;width:30px;height:10px"),
        &[(10, 8, WHITE), (12, 10, WHITE), (30, 14, BLUE), (28, 31, WHITE), (40, 31, WHITE)],
    );
    check(
        "прозрачная",
        &b("background:#c03;border:5px solid transparent;border-radius:14px"),
        &[(10, 8, WHITE), (12, 12, WHITE), (12, 28, RED), (40, 28, RED)],
    );
    check(
        "background-clip",
        &b("background:#c03;border:4px solid rgba(0,0,0,.3);padding:5px;background-clip:content-box;border-radius:16px;width:42px;height:22px"),
        &[(16, 28, WHITE), (20, 28, RED), (30, 28, RED)],
    );
}

/// Рамка рисуется поверх картинки фона, картинка обрезана контуром.
#[test]
fn pictures() {
    check(
        "фон и рамка",
        &div(&format!("background:url({PNG}) #c03 0 0/11px 7px;border:4px solid #333;border-radius:12px"), ""),
        &[(30, 10, DARK), (15, 13, DARK), (40, 30, PIC)],
    );
    check(
        "фон и штрихи",
        &div(&format!("background:url({PNG}) #c03 0 0/11px 7px;border:4px dashed #333;border-radius:12px"), ""),
        &[(10, 8, WHITE), (30, 10, PIC), (40, 30, PIC)],
    );
    check(
        "поле содержимого",
        &div(&format!("background:url({PNG});background-clip:content-box;padding:6px;border-radius:16px;width:48px;height:28px"), ""),
        &[(12, 28, WHITE), (16, 14, WHITE), (40, 28, PIC)],
    );
    let img = |s: &str| format!("<img src='{PNG}' style='display:block;{s}'>");
    check(
        "img круг",
        &img("width:40px;height:40px;border-radius:50%;object-fit:cover"),
        &[(10, 8, WHITE), (30, 28, PIC)],
    );
    check(
        "img в рамке",
        &img("width:40px;height:30px;border:3px solid #333;padding:4px;border-radius:14px"),
        &[(10, 8, WHITE), (12, 11, WHITE), (17, 15, WHITE), (18, 16, WHITE), (30, 28, PIC)],
    );
}

#[test]
fn clips() {
    check(
        "overflow",
        &div("overflow:hidden;border-radius:14px", KID),
        &[(10, 8, WHITE), (13, 10, WHITE), (40, 20, GREEN)],
    );
    check(
        "с рамкой",
        &div("overflow:hidden;border:solid #333;border-width:2px 10px 6px 3px;border-radius:14px", KID),
        &[(11, 9, WHITE), (12, 11, WHITE), (14, 14, DARK), (75, 30, DARK), (40, 30, GREEN)],
    );
    let nested = format!("<div style='overflow:hidden;border-radius:0 0 0 30px;height:34px;background:#fc0'>{KID}</div>");
    check(
        "вложенный",
        &div("overflow:hidden;border-radius:20px", &nested),
        &[(10, 8, WHITE), (14, 12, WHITE), (12, 40, WHITE), (16, 38, WHITE), (40, 20, GREEN)],
    );
}

/// Смешивание внутри скруглённого отсечения: край режется дважды, только если свой слой cc есть раньше.
/// Допуск — единица канала.
#[test]
fn blend_in_rounded_clip() {
    let kid = "<div style='width:60px;height:40px;background:#0a7;mix-blend-mode:multiply'></div>";
    let clip = format!("<style>body{{background:#fff}}</style>{}", div("overflow:hidden;border-radius:14px;background:#fc0", kid));
    let turned = "<div style='width:4px;height:4px;background:#06c;transform:perspective(200px) rotateY(35deg)'></div>";
    let once = [(16, 9, [251, 252, 248]), (17, 9, [151, 202, 118]), (18, 9, [26, 146, 15]), (12, 13, [209, 230, 189]), (17, 46, [153, 204, 121])];
    let twice = [(16, 13, [254, 253, 250]), (17, 13, [212, 221, 138]), (18, 13, [50, 152, 16]), (12, 17, [246, 242, 205]), (17, 50, [214, 222, 140])];
    let near = |name: &str, html: &str, points: &[(u32, u32, [u8; 3])]| {
        let img = shot(html);
        for &(x, y, c) in points {
            let got = img.pixel(x, y).expect("пиксель");
            assert!(got.iter().zip(&c).all(|(a, b)| a.abs_diff(*b) <= 1), "{name} ({x}, {y}): {got:?}, в Chrome {c:?}");
        }
    };
    near("один", &clip, &once);
    near("слой позже", &format!("{clip}{turned}"), &once);
    near("слой раньше", &format!("{turned}{clip}"), &twice);
}

/// Скругления вместе с тенями, вложенными кадрами, преобразованиями, масками и эффектами:
/// `border_radius.tsv` — ячейки 100×70 по 8 в ряд (имя, HTML, точки `x,y=rrggbb` от угла ячейки),
/// снято `border_radius_capture.py`. Расхождения с причинами — `KNOWN`.
#[test]
fn sheet_matches_chrome() {
    let rows: Vec<Vec<&str>> = include_str!("border_radius.tsv").lines().map(|l| l.split('\t').collect()).collect();
    let corner = |i: usize| (i as u32 % 8 * 100, i as u32 / 8 * 70);
    let cell = |(i, row): (usize, &Vec<&str>)| {
        let (x, y) = corner(i);
        format!("<div style='position:absolute;left:{}px;top:{}px'>{}</div>", x + 15, y + 12, row[1])
    };
    // Фон — как у страницы съёмки: `mix-blend-mode` в ячейке делает корень группой, и край фигур ложится на белое в ней.
    let cells: String = rows.iter().enumerate().map(cell).collect();
    let mut p = load(&format!("<style>body{{background:#fff}}</style>{cells}"));
    let height = rows.len().div_ceil(8) as i32 * 70;
    p.set_device_metrics_override(DeviceMetrics { width: 800, height, device_scale_factor: 1.0, ..DeviceMetrics::default() })
        .expect("метрики");
    let img = p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
    let mut report = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let (left, top) = corner(i);
        let (mut bad, mut worst) = (Vec::new(), 0);
        for point in row[2].split(' ') {
            let (at, want) = point.split_once('=').expect("точка");
            let (x, y) = at.split_once(',').expect("координаты");
            let (x, y): (u32, u32) = (x.parse().expect("x"), y.parse().expect("y"));
            let [r, g, b, _] = img.pixel(left + x, top + y).expect("пиксель");
            let color = u32::from_str_radix(want, 16).expect("цвет").to_be_bytes();
            let far = [r, g, b].iter().zip(&color[1..]).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
            if far > 0 {
                worst = worst.max(far);
                bad.push(format!("{at}={r:02x}{g:02x}{b:02x}, в Chrome {want}"));
            }
        }
        let open = OPEN.iter().find(|k| k.0 == row[0]);
        let known = KNOWN.iter().copied().chain(open.map(|k| (k.0, k.1, k.2))).find(|k| k.0 == row[0]).map_or((0, 0), |k| (k.1, k.2));
        if (bad.len(), worst) != known {
            let why = open.map_or("", |k| k.3);
            report.push(format!("{}: точек {}, до {worst}; {}; {why}", row[0], bad.len(), bad[..bad.len().min(4)].join("; ")));
        }
    }
    assert!(report.is_empty(), "{} из {}:\n{}", report.len(), rows.len(), report.join("\n"));
}

#[test]
fn element_from_point() {
    let mut p = load(
        "<style>.a{position:absolute;border-radius:50%}</style>\
         <div class=a id=circle style='left:0;top:0;width:100px;height:100px'></div>\
         <div class=a id=clip style='left:0;top:200px;width:60px;height:60px;border:20px solid;overflow:hidden'>\
         <div id=kid style='width:60px;height:60px'></div></div>\
         <div class=a style='left:600px;top:0;width:50px;font-size:0;line-height:20px;border-radius:0'>\
         <span id=inl style='border-radius:8px;padding:8px 0'><span class=i></span><wbr><span class=i></span></span></div>\
         <style>.i{display:inline-block;width:40px;height:4px;pointer-events:none}</style>",
    );
    for (x, y, id) in [
        (13, 13, ""),
        (14, 14, "circle"),
        (85, 85, "circle"),
        (86, 86, ""),
        (14, 214, "clip"),
        (25, 225, "clip"),
        (28, 228, "kid"),
        (600, 2, ""),
        (602, 4, "inl"),
        (601, 3, ""),
        (639, 3, "inl"),
        (603, 15, "inl"),
        (600, 23, "inl"),
        (639, 22, ""),
        (639, 37, ""),
        (637, 35, "inl"),
    ] {
        let got = p.evaluate(&format!("document.elementFromPoint({x}, {y})?.id ?? ''")).expect("значение");
        assert_eq!(got, id, "({x}, {y})");
    }
}

/// Индикатор ожидания: круглая рамка с одной цветной стороной, повёрнутая на 45° преобразованием или анимацией.
/// Дуга идёт по окружности радиуса 22 вокруг (34, 32) от верха до правого края; на месте сторон квадрата — фон.
#[test]
fn spinner_arc_is_round() {
    let ring = "width:40px;height:40px;border:4px solid transparent;border-top-color:#0a7;border-radius:50%";
    let keys = "<style>@keyframes turn{to{transform:rotate(360deg)}}</style>";
    for (name, turn) in [("transform", "transform:rotate(45deg)"), ("animation", "animation:turn 1s linear -.125s infinite paused")] {
        let points = [
            (49, 16, GREEN),
            (38, 10, GREEN),
            (55, 27, GREEN),
            (36, 3, WHITE),
            (62, 29, WHITE),
            (18, 16, WHITE),
            (18, 47, WHITE),
            (49, 47, WHITE),
        ];
        check(name, &format!("{keys}<div style='{ring};{turn}'></div>"), &points);
    }
}
