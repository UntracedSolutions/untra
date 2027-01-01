//! Разбор и сериализация `<color>`: Blink 157 (`css_color_function_parser.cc`,
//! `css_color_mix_value.cc`, `css_relative_color_value.cc`, `color.cc`).

use untra_css::{Context, DeclarationBlock, PropertyId};

fn on(_: &str) -> bool {
    true
}
const CTX: Context = Context { enabled: &on, ua_sheet: false, quirks: false };

fn ser(value: &str) -> Option<String> {
    let id = PropertyId::from_name("color").unwrap();
    let mut b = DeclarationBlock::new();
    b.set(id, value, false, &CTX).then(|| b.value(id, &on))
}

fn valid(value: &str, expected: &str) {
    assert_eq!(ser(value).as_deref(), Some(expected), "{value}");
}

fn invalid(value: &str) {
    assert_eq!(ser(value), None, "{value}");
}

#[test]
fn legacy_forms() {
    valid("rgb(10 20 30)", "rgb(10, 20, 30)");
    valid("rgb(10, 20, 30, 50%)", "rgba(10, 20, 30, 0.5)");
    valid("rgb(50% 50% 50%)", "rgb(128, 128, 128)");
    valid("hsl(120 100% 50%)", "rgb(0, 255, 0)");
    valid("hsl(120deg, 100%, 50%)", "rgb(0, 255, 0)");
    valid("hwb(0 0% 0%)", "rgb(255, 0, 0)");
    valid("hwb(0 100% 100%)", "rgb(128, 128, 128)");
    valid("rgb(calc(10 + 20) 0 0)", "rgb(30, 0, 0)");
    valid("rgb(300 -5 0)", "rgb(255, 0, 0)");
    invalid("rgb(10, 20 30)");
    invalid("rgb(10%, 20, 30)");
    invalid("rgb(none, 0, 0)");
    invalid("hsl(0, 1, 2)");
}

#[test]
fn none_and_modern_serialization() {
    valid("rgb(none 0 0)", "color(srgb none 0 0)");
    valid("rgb(255 0 0 / none)", "color(srgb 1 0 0 / none)");
    valid("hsl(none 50% 50%)", "hsl(none 50% 50%)");
    valid("hwb(120 10% 20% / 0.5)", "rgba(26, 204, 26, 0.5)");
    valid("lab(50% 40 30)", "lab(50 40 30)");
    valid("lab(50 40 30 / 50%)", "lab(50 40 30 / 0.5)");
    valid("lab(150 40 30)", "lab(100 40 30)");
    valid("lch(50 20 450deg)", "lch(50 20 90)");
    valid("lch(50 -20 0)", "lch(50 0 0)");
    valid("oklab(50% 50% 0)", "oklab(0.5 0.2 0)");
    valid("oklch(0.5 0.1 0.5turn)", "oklch(0.5 0.1 180)");
    valid("oklch(none none none)", "oklch(none none none)");
}

#[test]
fn color_function() {
    valid("color(srgb 1 0 0)", "color(srgb 1 0 0)");
    valid("color(display-p3 100% 0% 0% / 0.5)", "color(display-p3 1 0 0 / 0.5)");
    valid("color(xyz 0.1 0.2 0.3)", "color(xyz-d65 0.1 0.2 0.3)");
    valid("color(xyz-d50 0.1 0.2 0.3)", "color(xyz-d50 0.1 0.2 0.3)");
    valid("color(a98-rgb 0 0 0)", "color(a98-rgb 0 0 0)");
    valid("color(srgb calc(0.5) 0 0)", "color(srgb 0.5 0 0)");
    invalid("color(foo 1 0 0)");
    invalid("color(srgb 1 0)");
    invalid("color(srgb 1, 0, 0)");
}

#[test]
fn non_finite_channels() {
    valid("color(srgb calc(NaN) 0 0)", "color(srgb calc(NaN) 0 0)");
    valid("color(srgb 1 0 0 / calc(NaN))", "color(srgb 1 0 0 / 0)");
}

#[test]
fn calc_in_lab_family_is_preserved() {
    valid("lab(calc(30) 20 10)", "lab(calc(30) 20 10)");
    // Сверено с Chrome 157: альфа-`calc()` в `lab()` хранится текстом.
    valid("lab(calc(30) 20 10 / calc(NaN))", "lab(calc(30) 20 10 / calc(NaN))");
    valid("lab(30 20 10 / calc(infinity))", "lab(30 20 10 / calc(infinity))");
    valid("lab(calc(30) 20 10 / 2)", "lab(calc(30) 20 10)");
    valid("lab(calc(30) 20 10 / 0.5)", "lab(calc(30) 20 10 / 0.5)");
}

#[test]
fn relative_colors() {
    valid("rgb(from red r g b)", "rgb(from red r g b)");
    valid("hsl(from #ff0000 h s l / alpha)", "hsl(from rgb(255, 0, 0) h s l / alpha)");
    valid("lab(from red l a b)", "lab(from red l a b)");
    valid("color(from red srgb r g b)", "color(from red srgb r g b)");
    valid("rgb(from red 10 20 30)", "rgb(from red 10 20 30)");
    valid("rgb(from red calc(r / 2) g b)", "rgb(from red calc(0.5 * r) g b)");
    valid("hsl(from red calc(h + 30) s l / calc(alpha * 0.5))", "hsl(from red calc(30 + h) s l / calc(0.5 * alpha))");
    valid("lab(from red calc(l * 0.5) a b)", "lab(from red calc(0.5 * l) a b)");
    invalid("rgb(from red calc(x) g b)");
    invalid("rgb(calc(r) 0 0)");
    invalid("rgb(from red x g b)");
    invalid("rgb(from red r, g, b)");
    invalid("rgb(from r g b)");
}

#[test]
fn color_mix() {
    valid("color-mix(in srgb, red, blue)", "color-mix(in srgb, red, blue)");
    valid("color-mix(in oklab, red, blue)", "color-mix(red, blue)");
    valid("color-mix(red, blue)", "color-mix(red, blue)");
    valid("color-mix(in srgb, red 50%, blue 50%)", "color-mix(in srgb, red, blue)");
    valid("color-mix(in srgb, red 30%, blue)", "color-mix(in srgb, red 30%, blue 70%)");
    valid("color-mix(in srgb, red, blue 30%)", "color-mix(in srgb, red 70%, blue 30%)");
    valid("color-mix(in srgb, 20% red, blue 10%)", "color-mix(in srgb, red 20%, blue 10%)");
    valid("color-mix(in hsl longer hue, red, blue)", "color-mix(in hsl longer hue, red, blue)");
    valid("color-mix(in lch shorter hue, red, blue)", "color-mix(in lch, red, blue)");
    valid("color-mix(in xyz, red, blue)", "color-mix(in xyz-d65, red, blue)");
    valid("color-mix(in srgb, currentcolor, color-mix(in srgb, red, blue))",
        "color-mix(in srgb, currentcolor, color-mix(in srgb, red, blue))");
    invalid("color-mix(in srgb, red 120%, blue)");
    invalid("color-mix(in srgb red, blue)");
    invalid("color-mix(in foo, red, blue)");
    invalid("color-mix(in hsl longer, red, blue)");
    invalid("color-mix(in srgb, red)");
}

#[test]
fn light_dark_and_alpha() {
    valid("light-dark(red, blue)", "light-dark(red, blue)");
    invalid("light-dark(red)");
    valid("alpha(from red / 0.5)", "alpha(from red / 0.5)");
    invalid("alpha(from red)");
}
