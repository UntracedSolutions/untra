#![forbid(unsafe_code)]
//! `text-transform`: каретка по точке, выделение и `Range.getClientRects` — в смещениях DOM
//! (Blink `TextOffsetMap`). Ожидания сверены с Chrome 157 (`caretRangeFromPoint`, `Range`).

use std::sync::Arc;
use std::time::Duration;
use untra_dom::{MouseAction, MouseButton, MouseInput};
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let doc = format!(
        "<!DOCTYPE html><meta charset=utf-8><style>body {{ margin: 8px; font: 20px/30px monospace }} \
         p {{ margin: 0; text-transform: uppercase }}</style>{html}"
    );
    crate::testfonts::setup();
    let mut p = Page::load_with(doc.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn ev(p: &mut Page, js: &str) -> String {
    p.evaluate(js).unwrap_or_else(|e| panic!("{js}: {e}"))
}

fn mouse(p: &mut Page, action: MouseAction, x: f64, y: f64, buttons: u16) {
    let button = if action == MouseAction::Move && buttons == 0 { MouseButton::None } else { MouseButton::Left };
    p.dispatch_mouse(&MouseInput { action, x, y, button, buttons, click_count: 1, modifiers: 0, force: None });
}

/// Левый край, верх и ширина знака `#id` в знаках моноширинного шрифта.
fn cell(p: &mut Page) -> f64 {
    ev(p, "{ const r = document.createRange(); r.setStart(a.firstChild, 0); r.setEnd(a.firstChild, 1); r.getClientRects()[0].width }")
        .parse()
        .ok()
        .filter(|w| *w > 5.0)
        .expect("шрифт с ненулевой шириной")
}

/// Смещение каретки после щелчка в `k` знаков от начала строки `line` элемента `#id`.
fn click_at(p: &mut Page, id: &str, k: f64, line: u32) -> String {
    let w = cell(p);
    let top: f64 = ev(p, &format!("{id}.getBoundingClientRect().top")).parse().unwrap();
    let (x, y) = (8.0 + k * w, top + 15.0 + 30.0 * f64::from(line));
    mouse(p, MouseAction::Move, x, y, 0);
    mouse(p, MouseAction::Down, x, y, 1);
    mouse(p, MouseAction::Up, x, y, 0);
    ev(p, "getSelection().anchorOffset")
}

#[test]
fn caret_in_transformed_text() {
    let mut p = load("<p id=a>hello world</p><p id=s>straße</p><p id=m style='width:7ch'>hello world</p>");
    assert_eq!(click_at(&mut p, "a", 2.2, 0), "2");
    assert_eq!(click_at(&mut p, "a", 8.8, 0), "9");
    // `ß` занимает знаки 4–6: щелчок внутри расширения — перед ним.
    for (k, offset) in [(3.75, "4"), (5.0, "4"), (5.75, "5"), (6.75, "6")] {
        assert_eq!(click_at(&mut p, "s", k, 0), offset, "{k}");
    }
    for (k, line, offset) in [(2.2, 0, "2"), (2.2, 1, "8"), (4.8, 1, "11")] {
        assert_eq!(click_at(&mut p, "m", k, line), offset, "{k} {line}");
    }
}

#[test]
fn drag_selects_dom_offsets() {
    let mut p = load("<p id=a>straße und</p>");
    let w = cell(&mut p);
    let y = 23.0;
    mouse(&mut p, MouseAction::Move, 8.0 + 4.0 * w, y, 0);
    mouse(&mut p, MouseAction::Down, 8.0 + 4.0 * w, y, 1);
    mouse(&mut p, MouseAction::Move, 8.0 + 8.0 * w, y, 1);
    mouse(&mut p, MouseAction::Up, 8.0 + 8.0 * w, y, 0);
    assert_eq!(ev(&mut p, "getSelection().getRangeAt(0).toString()"), "ße ");
    // Как в Chrome 157: строка выделения — отображаемый текст.
    assert_eq!(ev(&mut p, "getSelection() + ''"), "SSE ");
}

#[test]
fn range_rects_with_length_change() {
    let mut p = load("<p id=a>straße</p>");
    let w = cell(&mut p);
    for (start, end, x, width) in [(0, 1, 0.0, 1.0), (4, 5, 4.0, 2.0), (5, 6, 6.0, 1.0), (4, 6, 4.0, 3.0)] {
        let js = format!(
            "{{ const r = document.createRange(); r.setStart(a.firstChild, {start}); r.setEnd(a.firstChild, {end}); \
             [...r.getClientRects()].map(c => [c.left - 8, c.width].join()).join(';') }}"
        );
        let got = ev(&mut p, &js);
        let (l, wd) = got.split_once(',').expect("один прямоугольник");
        assert!((l.parse::<f64>().unwrap() - x * w).abs() < 0.1, "{start}..{end}: {got}");
        assert!((wd.parse::<f64>().unwrap() - width * w).abs() < 0.1, "{start}..{end}: {got}");
    }
}

#[test]
fn script_change_of_text_transform_relayouts() {
    let mut p = load("<div><span id=a>straße</span></div>");
    let width = "a.getBoundingClientRect().width";
    ev(&mut p, "a.parentNode.style.textTransform = 'none'");
    let before: f64 = ev(&mut p, width).parse().unwrap();
    ev(&mut p, "a.parentNode.style.textTransform = 'uppercase'");
    let after: f64 = ev(&mut p, width).parse().unwrap();
    assert!((after - before * 7.0 / 6.0).abs() < 0.1, "{before} {after}");
    assert_eq!(ev(&mut p, "a.parentNode.innerText"), "STRASSE");
}
