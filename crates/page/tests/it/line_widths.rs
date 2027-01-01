#![forbid(unsafe_code)]
//! Ширины линий при дробной плотности: `lineWidths()` страницы `line_widths.html` против
//! `line_widths.tsv` — Chrome for Testing 157 Linux (`line_widths.py`).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{DeviceMetrics, LoadOptions, Page, PrintParams, RunLimits, RunOutcome};

const LINUX: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
const HTML: &str = include_str!("line_widths.html");
const CHROME: &str = include_str!("line_widths.tsv");

fn open(html: &str, density: f64) -> Page {
    let mut profile = untra_profile::load(LINUX).expect("пример профиля");
    profile.screen.device_pixel_ratio = density;
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

/// Долги: строки, где раскладка расходится с Chrome, — точные наши значения. У Chrome места и размеры
/// кратны 1/64 физического px, у нас — 1/64 px CSS: `LayoutUnit` плотности не знает (`layout/SPEC.md`).
const DEBTS: &str = include_str!("line_widths.debts.tsv");

#[test]
fn line_widths_as_chrome() {
    let mut debts: Vec<&str> = DEBTS.lines().collect();
    let mut bad = Vec::new();
    let mut seen = 0;
    for scene in CHROME.split("# ").skip(1) {
        let (density, want) = scene.split_once('\n').expect("заголовок");
        let got = open(HTML, density.parse().expect("плотность")).evaluate("lineWidths()").expect("сценарий");
        let (got, want): (Vec<_>, Vec<_>) = (got.lines().collect(), want.lines().collect());
        assert_eq!(got.len(), want.len(), "плотность {density}");
        seen += want.len();
        for (g, w) in got.iter().zip(&want).filter(|(g, w)| g != w) {
            let line = format!("{density}: {g}");
            match debts.iter().position(|d| *d == line) {
                Some(i) => drop(debts.remove(i)),
                None => bad.push(format!("{line}\n    Chrome: {w}")),
            }
        }
    }
    bad.extend(debts.iter().map(|d| format!("долга больше нет: {d}")));
    assert!(seen > 0);
    assert!(bad.is_empty(), "{} из {seen}\n{}", bad.len(), bad.join("\n"));
}

/// Переопределение плотности меняет `devicePixelRatio`, но не масштаб раскладки: усечение — по
/// плотности экрана (`line_widths.py` проверяет это у Chrome).
#[test]
fn override_keeps_line_widths() {
    let mut p = open(HTML, 1.5);
    let before = p.evaluate("lineWidths()").expect("сценарий");
    p.set_device_metrics_override(DeviceMetrics { width: 960, height: 800, device_scale_factor: 3.0, ..DeviceMetrics::default() })
        .expect("метрики");
    assert_eq!(p.evaluate("devicePixelRatio").expect("плотность"), "3");
    assert_eq!(p.evaluate("lineWidths()").expect("сценарий"), before);
}

/// Печать раскладывается без масштаба экрана: PDF от его плотности не зависит, а ширины рамок и
/// метрики строки на экране после неё прежние.
#[test]
fn print_ignores_screen_density() {
    let html = "<!DOCTYPE html><div id=a style='border:5px solid;width:50px;height:20px'></div><p id=t style='font:bold 34px monospace'>Ag</p>";
    let print = |density| {
        let mut p = open(html, density);
        let pdf = p.print_to_pdf(PrintParams::default()).expect("PDF");
        let width = p.evaluate("getComputedStyle(a).borderTopWidth + ' ' + t.offsetHeight + ' ' + t.getBoundingClientRect().height.toFixed(2)").expect("сценарий");
        // `streams` открывает свою страницу, а она на потоке одна.
        drop(p);
        (super::link_color::streams(&pdf), width)
    };
    let ((one, _), (dense, width)) = (print(1.0), print(1.5));
    assert!(one == dense, "PDF при плотности 1:\n{one}\nпри 1.5:\n{dense}");
    assert_eq!(width, "4.66667px 39 39.33");
}

/// Рамка при печати страницы с носителем `print` ещё до неё: окно рамки и медиа прежние, меняется
/// только масштаб раскладки, и метрики строк берутся при нём (Blink `InitialZoom`).
#[test]
fn frame_lines_follow_print_zoom() {
    let html = "<!DOCTYPE html><iframe id=f style='width:300px;height:400px' srcdoc=\"<!DOCTYPE html><p style='font:bold 13px monospace'>Ag</p><p style='font:bold 17px monospace'>Ag</p><p style='font:bold 34px monospace'>Ag</p>\"></iframe>";
    let heights = |density| {
        let mut p = open(html, density);
        let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
        assert_eq!(p.run_until_idle(lim), RunOutcome::Idle, "загрузка рамки");
        p.set_emulated_media("print", Vec::new());
        p.evaluate("var log=[],H=()=>log.push([...f.contentDocument.querySelectorAll('p')].map(e=>e.getBoundingClientRect().height.toFixed(2)).join(' '));H();matchMedia('(max-width:900px)').onchange=e=>{if(e.matches)H()};0")
            .expect("сценарий");
        p.print_to_pdf(PrintParams::default()).expect("PDF");
        p.evaluate("H();log.join()").expect("сценарий")
    };
    let (one, dense) = (heights(1.0), heights(1.5));
    let (one, dense): (Vec<_>, Vec<_>) = (one.split(',').collect(), dense.split(',').collect());
    assert_eq!((one.len(), dense.len()), (3, 3), "{one:?} {dense:?}");
    assert_eq!(one[0].split(' ').count(), 3, "абзацы рамки: {one:?}");
    assert_ne!(one[0], dense[0], "масштаб экрана в строках не виден");
    assert_eq!(dense[1], one[1], "при печати");
    assert_eq!(dense[2], dense[0], "после печати");
}
