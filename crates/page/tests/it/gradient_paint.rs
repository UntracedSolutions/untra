#![forbid(unsafe_code)]
//! Градиенты фона и маски на снимке страницы против Chrome. Сцены 120×80 — `gradient_paint.html`;
//! ожидания `gradient_paint.tsv` сняты Chrome for Testing 157.0.8103.78 (Linux, `--headless=new`,
//! окно 1060×910, плотность 1): строка — имя, x, y сцены и 12×8 точек `rrggbb` с шагом 10 от (3, 4).

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{DeviceMetrics, LoadOptions, Page, RunLimits, RunOutcome, ScreenshotImage, ScreenshotParams};

const LINUX: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");

/// Расхождение канала, которое даёт округление и дизеринг.
const TOLERANCE: u8 = 2;

fn shot(html: &str, width: i32, height: i32) -> (ScreenshotImage, Vec<u8>) {
    let profile = Some(Arc::new(untra_profile::load(LINUX).expect("пример профиля")));
    let mut p = Page::load_with(html.as_bytes(), LoadOptions { virtual_time: true, profile, ..LoadOptions::DEFAULT }).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    let m = DeviceMetrics { width, height, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    p.set_device_metrics_override(m).expect("метрики");
    let png = p.capture_screenshot(ScreenshotParams::default()).expect("снимок PNG");
    (p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок"), png)
}

#[test]
fn gradients_match_chrome() {
    let (img, png) = shot(include_str!("gradient_paint.html"), 1060, 910);
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("gradient_paint.png");
    std::fs::write(&path, png).expect("запись снимка");
    let mut report = String::new();
    let mut scenes = 0;
    for line in include_str!("gradient_paint.tsv").lines() {
        let f: Vec<&str> = line.split('\t').collect();
        let (x, y): (u32, u32) = (f[1].parse().unwrap(), f[2].parse().unwrap());
        assert_eq!(f[3].len(), 12 * 8 * 6, "{}", f[0]);
        scenes += 1;
        let (mut bad, mut first) = (0, None);
        for i in 0..12 * 8u32 {
            let (px, py) = (x + 3 + 10 * (i % 12), y + 4 + 10 * (i / 12));
            let at = i as usize * 6;
            let want = [0, 2, 4].map(|c| u8::from_str_radix(&f[3][at + c..at + c + 2], 16).unwrap());
            let got = img.pixel(px, py).expect("пиксель сцены");
            if (0..3).any(|c| want[c].abs_diff(got[c]) > TOLERANCE) {
                bad += 1;
                first.get_or_insert(((px - x, py - y), got, want));
            }
        }
        if let Some((at, got, want)) = first {
            writeln!(report, "{}: {bad} точек, первая {at:?}: {got:?}, в Chrome {want:?}", f[0]).unwrap();
        }
    }
    assert!(scenes > 70, "сцен {scenes}");
    assert!(report.is_empty(), "снимок {}\n{report}", path.display());
}

/// Крайние значения — `calc(infinity)`, `calc(NaN)`, числа больше `f32` и `LayoutUnit`, альфа 0 и меньше
/// шага — в `transform`, градиентах и `background-size`. `extreme_paint.tsv` — того же Chrome (окно
/// 929×861): имя, x, y ячейки 100×60, HTML и 10×3 точек `rrggbb` с шагом 10 от x = 5, y = 3, 22, 40.
#[test]
fn extreme_values_match_chrome() {
    let rows: Vec<Vec<&str>> = include_str!("extreme_paint.tsv").lines().map(|l| l.split('\t').collect()).collect();
    assert!(rows.len() > 80, "ячеек {}", rows.len());
    let mut html = String::from("<!doctype html><meta charset=utf-8><style>body{margin:0;background:#fff}</style>");
    for r in &rows {
        write!(html, "<div style='position:absolute;left:{}px;top:{}px;width:100px;height:60px;overflow:hidden'>{}</div>", r[1], r[2], r[3]).unwrap();
    }
    let (img, _) = shot(&html, 929, 861);
    let mut report = String::new();
    for r in &rows {
        let (x, y): (u32, u32) = (r[1].parse().unwrap(), r[2].parse().unwrap());
        for i in 0..30u32 {
            let (px, py) = (5 + 10 * (i % 10), [3, 22, 40][i as usize / 10]);
            let at = i as usize * 6;
            let want = [0, 2, 4].map(|c| u8::from_str_radix(&r[4][at + c..at + c + 2], 16).unwrap());
            let got = img.pixel(x + px, y + py).expect("пиксель ячейки");
            if (0..3).any(|c| want[c].abs_diff(got[c]) > TOLERANCE) {
                writeln!(report, "{} ({px}, {py}): {got:?}, в Chrome {want:?}", r[0]).unwrap();
            }
        }
    }
    assert!(report.is_empty(), "{report}");
}
