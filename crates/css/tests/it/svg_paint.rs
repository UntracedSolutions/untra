//! `fill`, `stroke` и `stroke-*`. Ожидания — код Blink 157 (`ConsumeSVGPaint`,
//! `Stroke*::ParseSingleValue`).

use untra_css::{Context, DeclarationBlock, PropertyId};

fn off(_: &str) -> bool {
    false
}
const CTX: Context = Context { enabled: &off, ua_sheet: false, quirks: false };

fn id(name: &str) -> PropertyId {
    PropertyId::from_name(name).expect(name)
}

fn parsed(prop: &str, value: &str) -> Option<String> {
    let mut b = DeclarationBlock::new();
    b.set(id(prop), value, false, &CTX).then(|| b.value(id(prop), &off))
}

fn valid(prop: &str, value: &str, expected: &str) {
    assert_eq!(parsed(prop, value).as_deref(), Some(expected), "{prop}: {value}");
}

fn bad(prop: &str, value: &str) {
    assert_eq!(parsed(prop, value), None, "{prop}: {value}");
}

#[test]
fn paint() {
    for prop in ["fill", "stroke"] {
        for same in ["none", "context-fill", "context-stroke", "red", "currentcolor", "rgb(1, 2, 3)", "var(--c)"] {
            valid(prop, same, same);
        }
        valid(prop, "url(\"#a\")", "url(\"#a\")");
        valid(prop, "url(#a) none", "url(\"#a\") none");
        valid(prop, "url(#a) rgb(1, 2, 3)", "url(\"#a\") rgb(1, 2, 3)");
        bad(prop, "none red");
        bad(prop, "red url(#a)");
        bad(prop, "auto");
    }
}

#[test]
fn opacity() {
    for prop in ["fill-opacity", "stroke-opacity", "stop-opacity", "flood-opacity"] {
        valid(prop, "0.5", "0.5");
        valid(prop, "50%", "0.5");
        bad(prop, "1px");
    }
}

/// Число без единицы — длина и в таблице: эти свойства сами включают `kSVGAttributeMode`
/// (longhands_custom.cc:9717, 9751, 9813) и пишется числом (`kUserUnits`; WPT
/// svg/painting/parsing/stroke-{width,dashoffset,dasharray}-valid.svg).
#[test]
fn stroke() {
    valid("stroke-width", "2", "2");
    valid("stroke-width", "0", "0");
    valid("stroke-width", "2px", "2px");
    valid("stroke-width", "0.5em", "0.5em");
    valid("stroke-width", "10%", "10%");
    bad("stroke-width", "-1");
    valid("stroke-dashoffset", "-3", "-3");
    valid("stroke-dasharray", "none", "none");
    valid("stroke-dasharray", "1 2,3px", "1, 2, 3px");
    valid("stroke-dasharray", "0, 5", "0, 5");
    bad("stroke-dasharray", "1,");
    bad("stroke-dasharray", "1 -2");
    // WPT svg/painting/parsing/stroke-width-{valid,invalid}.svg.
    valid("stroke-width", "calc(2 + 1)", "calc(3)");
    bad("stroke-width", "calc(2px + 3)");
    bad("stroke-width", "calc(10% + 5)");
    bad("stroke-width", "10px 20px");
    valid("stroke-miterlimit", "0", "0");
    bad("stroke-miterlimit", "-1");
}

/// Режим `kSVGAttributeMode` действует только внутри этих свойств и за ними не остаётся.
#[test]
fn unitless_length_stays_inside_svg_properties() {
    valid("stroke-width", "2", "2");
    bad("stroke-width", "2 2");
    for prop in ["font-size", "letter-spacing", "word-spacing"] {
        bad(prop, "5");
        bad(prop, "calc(5)");
    }
}

/// `ConsumeSVGGeometryPropertyLength` (css_parsing_utils.cc:1533).
#[test]
fn geometry() {
    for prop in ["x", "y", "cx", "cy", "r", "rx", "ry"] {
        valid(prop, "10px", "10px");
        valid(prop, "5%", "5%");
        valid(prop, "10", "10");
        // WPT svg/geometry/parsing/{cx,r,rx}-valid.svg.
        valid(prop, "0", "0px");
        bad(prop, "none");
        bad(prop, "1px 2px");
    }
    for prop in ["x", "y", "cx", "cy"] {
        valid(prop, "-1px", "-1px");
        bad(prop, "auto");
    }
    for prop in ["r", "rx", "ry"] {
        bad(prop, "-1px");
    }
    bad("r", "auto");
    valid("rx", "auto", "auto");
    valid("ry", "auto", "auto");
}

/// longhands_custom.cc:1308.
#[test]
fn baseline_shift() {
    for same in ["baseline", "sub", "super", "-2px", "10%", "3", "0"] {
        valid("baseline-shift", same, same);
    }
    bad("baseline-shift", "top");
}

/// longhands_custom.cc:7151; shorthands_custom.cc:4354.
#[test]
fn markers() {
    for prop in ["marker-start", "marker-mid", "marker-end"] {
        valid(prop, "none", "none");
        valid(prop, "url(#m)", "url(\"#m\")");
        bad(prop, "url(#m) none");
        bad(prop, "auto");
        let mut b = DeclarationBlock::new();
        assert!(b.set(id("marker"), "url(#m)", false, &CTX));
        assert_eq!(b.value(id(prop), &off), "url(\"#m\")");
    }
}

/// WPT svg/painting/parsing/paint-order-valid.svg; longhands_custom.cc:8307.
#[test]
fn paint_order() {
    for (value, expected) in [
        ("normal", "normal"),
        ("fill", "fill"),
        ("fill stroke", "fill"),
        ("fill markers", "fill markers"),
        ("stroke fill", "stroke"),
        ("stroke markers fill", "stroke markers"),
        ("markers fill stroke", "markers"),
        ("markers stroke fill", "markers stroke"),
    ] {
        valid("paint-order", value, expected);
    }
    bad("paint-order", "fill fill");
    bad("paint-order", "normal fill");
    bad("paint-order", "");
}

/// WPT svg/path/property/serialization.svg; svg_path_string_source.cc, dtoa.cc:125.
#[test]
fn path() {
    for (data, expected) in [
        ("m 10 20 q 30 60 40 50 q 100 70 90 80", "m 10 20 q 30 60 40 50 q 100 70 90 80"),
        ("m 10 20   l 20 30   Z   l 50 60", "m 10 20 l 20 30 Z l 50 60"),
        ("m 10.0 170.0 h 90.00 v 30.00 m 0 0 s 1 2 3 4 z c 9 8 7 6 5 4", "m 10 170 h 90 v 30 m 0 0 s 1 2 3 4 Z c 9 8 7 6 5 4"),
        // Неявные команды, числа без разделителей, слитые флаги дуги.
        ("M1,2 3-4.5.5 6", "M 1 2 L 3 -4.5 L 0.5 6"),
        ("m0 0a1 1 0 0110 10", "m 0 0 a 1 1 0 0 1 10 10"),
        ("M1e2 1234567", "M 100 1.23457e+6"),
        ("M-0 .00001", "M 0 0.00001"),
    ] {
        valid("d", &format!("path(\"{data}\")"), &format!("path(\"{expected}\")"));
    }
    valid("d", "none", "none");
    valid("d", "path(\" \")", "none");
    for data in ["L 1 2", "M 1", "M 1 2 X", "M 1 2 Z 3 4", "M 1. 2", "M 0 0 A 1 1 0 2 0 1 1", "M 1e39 0"] {
        bad("d", &format!("path(\"{data}\")"));
    }
    bad("d", "path(evenodd, \"M 1 2\")");
    bad("d", "path()");
    bad("d", "url(#a)");
}

/// Свойства SVG против съёмки Chrome 157.0.8103.78 (CfT Linux)
/// `fixtures/svg.tsv` (относительные `url()` — в `relative_urls`): свойство, значение, заданное (пусто — отвергнуто), вычисленное (проверяет
/// `untra-style`).
#[test]
fn as_chrome() {
    let mut bad = Vec::new();
    for line in include_str!("../fixtures/svg.tsv").lines() {
        let [prop, value, want, _] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
        let got = parsed(prop, value).unwrap_or_default();
        if got != want {
            bad.push(format!("{prop}: {value}\n    {got}\n    {want}"));
        }
    }
    assert!(bad.is_empty(), "{} расхождений:\n{}", bad.len(), bad.join("\n"));
}

/// Заданный адрес остаётся относительным. Вычисленный у Chrome абсолютный, у нас — тоже
/// относительный: адрес документа знает `dom`.
#[test]
fn relative_urls() {
    valid("fill", "url(a.svg#b) red", "url(\"a.svg#b\") red");
    valid("marker-start", "url(a.svg#b)", "url(\"a.svg#b\")");
}
