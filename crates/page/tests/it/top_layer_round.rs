#![forbid(unsafe_code)]
//! Верхний слой и скругления вместе: круглое отсечение предка не режет `dialog` и popover, сами они
//! своё содержимое режут; `::backdrop` и тени по радиусам; группы внутри `dialog`, из-под отсечения
//! которых выходит потомок. `top_layer_round.tsv` — попадания и строки снимка Linux Chrome
//! 157.0.8103.78, снимает `top_layer_round.py`.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{DeviceMetrics, LoadOptions, Page, RunLimits, RunOutcome, ScreenshotParams};

const SHEET: &str = include_str!("top_layer_round.tsv");
/// Точки попаданий: строки × столбцы.
const HITS: ([u32; 6], [u32; 6]) = ([3, 43, 47, 100, 157, 197], [3, 43, 47, 150, 217, 257]);

const COVERED: &str = "фон, закрытый непрозрачным потомком, Chrome не рисует (`ComputeBackgroundIsKnownToBeObscured`)";
const UNKNOWN: &str = "причина не установлена";

/// Известные расхождения снимка: страница, число точек сверх допуска, наибольшая разница канала и
/// причина. Сверяются точно: исправление роняет тест, и запись снимают. `*-as-box` — та же страница с
/// обычным боксом вместо верхнего слоя, `*-bare` — без закрытого фона. Долг — «Отрисовка» в
/// `layout/SPEC.md`.
const KNOWN: [(&str, usize, u8, &str); 14] = [
    ("round-dialog-clips", 58, 77, COVERED),
    ("dialog-clips-as-box", 58, 77, COVERED),
    ("round-popover-clips", 69, 64, COVERED),
    ("popover-clips-as-box", 69, 64, COVERED),
    ("round-dialog-in-clip", 74, 67, COVERED),
    ("dialog-in-clip-as-box", 74, 67, COVERED),
    // Остаток двух страниц выше без закрытого фона.
    ("round-dialog-bare", 43, 2, UNKNOWN),
    ("round-dialog-in-clip-bare", 2, 8, UNKNOWN),
    ("round-backdrop", 11, 1, UNKNOWN),
    ("backdrop-as-box", 11, 1, UNKNOWN),
    ("dialog-shadow", 14, 2, UNKNOWN),
    ("shadow-as-box", 14, 2, UNKNOWN),
    ("backdrop-scaled", 3, 1, UNKNOWN),
    ("scaled-as-box", 3, 1, UNKNOWN),
];

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(format!("<!DOCTYPE html><meta charset=utf-8>{html}").as_bytes(), opts).expect("загрузка");
    let m = DeviceMetrics { width: 800, height: 600, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    p.set_device_metrics_override(m).expect("окно");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn row(runs: &str) -> impl Iterator<Item = [u8; 3]> + '_ {
    runs.split(' ').flat_map(|r| {
        let (hex, n) = r.split_once('*').expect("точки");
        let v = u32::from_str_radix(hex, 16).expect("цвет");
        std::iter::repeat_n([(v >> 16) as u8, (v >> 8) as u8, v as u8], n.parse().expect("повторы"))
    })
}

#[test]
fn matches_chrome() {
    let mut bad = Vec::new();
    for line in SHEET.lines() {
        let [name, html, hits, rows] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
        let mut p = load(html);
        let (ys, xs) = HITS;
        let points = ys.iter().flat_map(|y| xs.map(|x| format!("[{x},{y}]"))).collect::<Vec<_>>().join(",");
        let got = p.evaluate(&format!("[{points}].map(p => document.elementFromPoint(...p)?.id || '-').join(' ')")).expect("попадания");
        if got != hits {
            bad.push(format!("{name}: попадания\n  {got}\n  {hits}"));
        }
        let img = p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
        // У размытия Chrome и сам от запуска к запуску расходится на 1 (`backdrop-shadow`, 7 съёмок).
        let tolerance = u8::from(html.contains("box-shadow"));
        let mut diff = Vec::new();
        for (y, runs) in (2..).step_by(5).zip(rows.split('/')) {
            for (x, want) in (0..).zip(row(runs)) {
                let [r, g, b, _] = img.pixel(x, y).expect("точка");
                let off = [r, g, b].iter().zip(want).map(|(a, b)| a.abs_diff(b)).max();
                if off > Some(tolerance) {
                    diff.push((off, x, y, [r, g, b], want));
                }
            }
        }
        let known = KNOWN.iter().find(|k| k.0 == name);
        let worst = diff.iter().max();
        if (diff.len(), worst.map_or(0, |d| d.0.unwrap_or(0))) != known.map_or((0, 0), |k| (k.1, k.2)) {
            let why = known.map_or("", |k| k.3);
            bad.push(format!("{name}: точек {}, худшая (отличие, x, y, у нас, Chrome) {worst:?}; {why}", diff.len()));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
