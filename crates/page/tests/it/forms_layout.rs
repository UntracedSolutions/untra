#![forbid(unsafe_code)]
//! Атрибуты полей форм доходят до раскладки (`form::control_by_element`) и таблица агента видит
//! `:-internal-list-box`. Ожидания — отношения, выводимые из Blink, а не числа шрифта; профиль
//! linux-x64 (шрифты DejaVu).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

const HTML: &str = "<!DOCTYPE html><style>body { margin: 0; font: 14px sans-serif }</style><body>\
    <p><input id=i0> <input id=i10 size=10> <input id=b0 type=button value=''> \
    <input id=b1 type=button value='Input button'></p><p>\
    <textarea id=t1 rows=1></textarea> <textarea id=t2 rows=2></textarea> \
    <textarea id=t4 rows=4></textarea></p><p><textarea id=c20></textarea> <textarea id=c30 cols=30></textarea></p><p>\
    <select id=s><option>a</option></select> <select id=m multiple><option>a</option></select> \
    <select id=m1 multiple size=1><option>a</option></select> <select id=z size=2><option>a</option></select></p>";

fn load() -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(HTML.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn num(p: &mut Page, src: &str) -> f64 {
    p.evaluate(src).expect("значение").parse().expect("число")
}

/// `size` у `input` задаёт число знаков (`HTMLInputElement::size`, `LayoutTextControlSingleLine::
/// PreferredContentLogicalWidth`: `factor * avgCharWidth`), по умолчанию 20: в два раза меньше
/// знаков — заметно уже поле.
#[test]
fn input_size_attribute_sets_width() {
    let mut p = load();
    let (w0, w10) = (num(&mut p, "i0.offsetWidth"), num(&mut p, "i10.offsetWidth"));
    assert!(w10 < w0 * 0.7, "{w10} {w0}");
    // DejaVu Sans 14px: avg = 1038/2048*14 = 7.095, max = round(5763/2048*14) = 39; содержимое
    // `size*avg + (max-avg)` (20: 173.9, 10: 102.9) + padding и border; `offsetWidth` Chrome 157 — 179 и 109.
    assert_eq!((w0, w10), (179.0, 109.0));
}

/// У `input type=button` надпись — `value` (`HTMLInputElement::ValueOrDefaultLabel`): с текстом
/// шире, чем с пустым.
#[test]
fn button_value_is_label() {
    let mut p = load();
    // Chrome 157: пустая — 16 (padding 6*2 + border 2*2), с надписью «Input button» — 99.
    assert_eq!((num(&mut p, "b0.offsetWidth"), num(&mut p, "b1.offsetWidth")), (16.0, 99.0));
}

/// `rows` и `cols` у `textarea` (`LayoutTextControlMultiLine`: высота — `rows * строка`, ширина —
/// `cols * avgCharWidth`): высота линейна по `rows`, шире при `cols` больше.
#[test]
fn textarea_rows_and_cols() {
    let mut p = load();
    let (h1, h2, h4) = (num(&mut p, "t1.offsetHeight"), num(&mut p, "t2.offsetHeight"), num(&mut p, "t4.offsetHeight"));
    assert!(h1 < h2 && (h4 - h2 - 2.0 * (h2 - h1)).abs() < 0.01, "{h1} {h2} {h4}");
    // `offsetWidth` Chrome 157: `cols` 20 — 182, 30 — 262 (у `textarea` — monospace 13.33px,
    // avg = 1233/2048*13.33 = 8.03: `ceil(20*avg)` = 161, `ceil(30*avg)` = 241, разница 80 при
    // полосе прокрутки и рамке одинаковых); высоты 21, 36, 66 (строка 15 на ряд).
    assert_eq!((h1, h2, h4), (21.0, 36.0, 66.0));
    assert_eq!((num(&mut p, "c20.offsetWidth"), num(&mut p, "c30.offsetWidth")), (182.0, 262.0));
}

/// Нижний край textarea на базовой линии строки (`overflow: auto` — базовая линия
/// `ForceInlineBaselineSynthesis`): у разной высоты нижние края совпадают.
#[test]
fn textareas_share_bottom_edge() {
    let mut p = load();
    let b = |p: &mut Page, id: &str| num(p, &format!("{id}.getBoundingClientRect().bottom"));
    assert!((b(&mut p, "t1") - b(&mut p, "t4")).abs() < 0.01);
}

/// `html.css`: `select:-internal-list-box` (список: `multiple` или `size` > 1 при
/// `!UsesMenuList()`) — `overflow-block: scroll`; прочие `select` — `overflow: clip`.
#[test]
fn ua_sheet_list_box_pseudo_class() {
    let mut p = load();
    let o = |p: &mut Page, id: &str| p.evaluate(&format!("getComputedStyle({id}).overflowY")).unwrap();
    assert_eq!(o(&mut p, "s"), "clip");
    assert_eq!(o(&mut p, "m1"), "clip");
    assert_eq!(o(&mut p, "m"), "scroll");
    assert_eq!(o(&mut p, "z"), "scroll");
}

/// Страница `:-internal-*` не видит (`IsUASheetBehavior`): селектор недопустим.
#[test]
fn author_cannot_use_list_box() {
    let mut p = load();
    let r = p.evaluate("(() => { try { document.querySelector('select:-internal-list-box'); return 'принят'; } catch (e) { return e.name; } })()");
    assert_eq!(r.unwrap(), "SyntaxError");
}
