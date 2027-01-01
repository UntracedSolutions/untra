#![forbid(unsafe_code)]
//! Строчный ruby на шрифтах профиля linux-x64 (Blink 157 `LogicalLineBuilder::PlaceRubyColumn`,
//! `RubyBlockPositionCalculator`, `SetAnnotationOverflow`). Ожидания — отношения из правил Blink.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

const HTML: &str = "<!DOCTYPE html><style>body { margin: 0; font: 16px sans-serif } div { margin: 0 }</style><body>\
    <div id=d>Text <ruby id=r>漢<rt id=a>kan</rt></ruby> <span id=s>after</span></div>\
    <div id=w><ruby id=rw>字<rt id=aw>a much longer annotation</rt></ruby></div>";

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

fn rect(p: &mut Page, id: &str, side: &str) -> f64 {
    num(p, &format!("{id}.getBoundingClientRect().{side}"))
}

/// Аннотация — над базой, в начале колонки; `ruby` на одной базовой линии с соседним текстом того
/// же шрифта. Вплотную стоят em-боксы (16 у базы, 8 у `rt`), а прямоугольники — области
/// содержимого шрифта, они выходят за em: перекрытие не больше суммы этих выходов. Подъём
/// аннотации (em базы + em `rt`) выше подъёма строки: строка опущена от края блока без полей
/// (`ComputeAnnotationOverflow`), и аннотация в блоке.
#[test]
fn annotation_sits_above_base() {
    let mut p = load();
    let excess = rect(&mut p, "r", "height") - 16.0 + rect(&mut p, "a", "height") - 8.0;
    assert!(rect(&mut p, "a", "bottom") - rect(&mut p, "r", "top") <= excess + 1.0);
    assert!(rect(&mut p, "a", "top") < rect(&mut p, "r", "top"));
    assert_eq!(rect(&mut p, "a", "left"), rect(&mut p, "r", "left"));
    assert_eq!(rect(&mut p, "r", "top"), rect(&mut p, "s", "top"));
    assert!(rect(&mut p, "s", "top") > rect(&mut p, "d", "top"));
    assert!(rect(&mut p, "a", "top") >= rect(&mut p, "d", "top") - 1.0);
}

/// Колонка шириной в аннотацию, база растянута по краям (`ruby-align: space-around`).
#[test]
fn column_is_as_wide_as_annotation() {
    let mut p = load();
    assert_eq!(rect(&mut p, "rw", "width"), rect(&mut p, "aw", "width"));
    assert_eq!(rect(&mut p, "rw", "left"), rect(&mut p, "aw", "left"));
    assert!(rect(&mut p, "aw", "width") > 100.0);
}
