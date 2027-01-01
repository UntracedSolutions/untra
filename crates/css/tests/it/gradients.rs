//! `background-image` с градиентами: разбор `ConsumeGeneratedImage` и сериализация
//! `CSSGradientValue::CustomCSSText` (Blink 157).

use untra_css::{Context, DeclarationBlock, PropertyId};

fn off(_: &str) -> bool {
    false
}
const CTX: Context = Context { enabled: &off, ua_sheet: false, quirks: false };

fn ser(value: &str) -> Option<String> {
    let id = PropertyId::from_name("background-image").unwrap();
    let mut b = DeclarationBlock::new();
    b.set(id, value, false, &CTX).then(|| b.value(id, &off))
}

fn valid(value: &str, expected: &str) {
    assert_eq!(ser(value).as_deref(), Some(expected), "{value}");
}

fn invalid(value: &str) {
    assert_eq!(ser(value), None, "{value} должно быть недопустимо");
}

#[test]
fn linear_defaults_are_dropped() {
    valid("linear-gradient(red, blue)", "linear-gradient(red, blue)");
    valid("linear-gradient(to bottom, red, blue)", "linear-gradient(red, blue)");
    valid("linear-gradient(180deg, red, blue)", "linear-gradient(red, blue)");
    valid("linear-gradient(0.5turn, red, blue)", "linear-gradient(red, blue)");
    valid("linear-gradient(200grad, red, blue)", "linear-gradient(red, blue)");
    valid("linear-gradient(calc(180deg), red, blue)", "linear-gradient(calc(180deg), red, blue)");
    valid("LINEAR-GRADIENT(0, red, blue)", "linear-gradient(0deg, red, blue)");
}

#[test]
fn linear_directions() {
    valid("linear-gradient(to top, red, blue)", "linear-gradient(to top, red, blue)");
    valid("linear-gradient(to right, red, blue)", "linear-gradient(to right, red, blue)");
    valid("linear-gradient(to top left, red, blue)", "linear-gradient(to left top, red, blue)");
    valid("linear-gradient(to left top, red, blue)", "linear-gradient(to left top, red, blue)");
    valid("linear-gradient(to bottom right, red, blue)", "linear-gradient(to right bottom, red, blue)");
    valid("linear-gradient(45deg, red, blue)", "linear-gradient(45deg, red, blue)");
    valid("linear-gradient(-1rad, red, blue)", "linear-gradient(-1rad, red, blue)");
}

#[test]
fn stops_and_hints() {
    valid("linear-gradient(red 10%, 30%, blue 20px 90%)",
        "linear-gradient(red 10%, 30%, blue 20px, blue 90%)");
    valid("linear-gradient(red, calc(10% + 5px), blue)",
        "linear-gradient(red, calc(10% + 5px), blue)");
    valid("linear-gradient(#f00, rgb(0 0 255 / 50%))",
        "linear-gradient(rgb(255, 0, 0), rgba(0, 0, 255, 0.5))");
    valid("linear-gradient(red)", "linear-gradient(red)");
    valid("linear-gradient(currentcolor, transparent)", "linear-gradient(currentcolor, transparent)");
}

#[test]
fn interpolation_space() {
    valid("linear-gradient(in srgb, red, blue)", "linear-gradient(red, blue)");
    valid("linear-gradient(in oklab, red, blue)", "linear-gradient(in oklab, red, blue)");
    valid("linear-gradient(to right in oklch, red, blue)",
        "linear-gradient(to right in oklch, red, blue)");
    valid("linear-gradient(in oklch longer hue 45deg, red, blue)",
        "linear-gradient(45deg in oklch longer hue, red, blue)");
    valid("linear-gradient(in hsl shorter hue, red, blue)", "linear-gradient(in hsl, red, blue)");
    valid("linear-gradient(to bottom in xyz, red, blue)", "linear-gradient(in xyz-d65, red, blue)");
    invalid("linear-gradient(in, red, blue)");
    invalid("linear-gradient(in foo, red, blue)");
    invalid("linear-gradient(in oklch longer, red, blue)");
    invalid("linear-gradient(in oklab longer hue, red, blue)");
    invalid("linear-gradient(in oklab red, blue)");
}

#[test]
fn repeating_linear() {
    valid("repeating-linear-gradient(45deg, red 0 10px, blue 10px 20px)",
        "repeating-linear-gradient(45deg, red 0px, red 10px, blue 10px, blue 20px)");
    valid("repeating-linear-gradient(red, blue 20px)", "repeating-linear-gradient(red, blue 20px)");
}

#[test]
fn linear_errors() {
    invalid("linear-gradient()");
    invalid("linear-gradient(red, 10%)");
    invalid("linear-gradient(10%, red)");
    invalid("linear-gradient(red, 10%, 20%, blue)");
    invalid("linear-gradient(to, red, blue)");
    invalid("linear-gradient(to left right, red, blue)");
    invalid("linear-gradient(to top top, red, blue)");
    invalid("linear-gradient(45deg red, blue)");
    invalid("linear-gradient(45, red, blue)");
    invalid("linear-gradient(red blue)");
    invalid("linear-gradient(red,, blue)");
    invalid("linear-gradient(red, blue,)");
    invalid("linear-gradient(red 10% 20% 30%, blue)");
    invalid("linear-gradient(45deg)");
    invalid("linear-gradient(red, blue) red");
}

#[test]
fn radial_shapes_and_sizes() {
    valid("radial-gradient(red, blue)", "radial-gradient(red, blue)");
    valid("radial-gradient(ellipse, red, blue)", "radial-gradient(red, blue)");
    valid("radial-gradient(ellipse farthest-corner, red, blue)", "radial-gradient(red, blue)");
    valid("radial-gradient(circle, red, blue)", "radial-gradient(circle, red, blue)");
    valid("radial-gradient(circle farthest-corner, red, blue)", "radial-gradient(circle, red, blue)");
    valid("radial-gradient(circle closest-side, red, blue)",
        "radial-gradient(circle closest-side, red, blue)");
    valid("radial-gradient(closest-side circle, red, blue)",
        "radial-gradient(circle closest-side, red, blue)");
    valid("radial-gradient(farthest-side, red, blue)", "radial-gradient(farthest-side, red, blue)");
    valid("radial-gradient(10px, red, blue)", "radial-gradient(10px, red, blue)");
    valid("radial-gradient(circle 10px, red, blue)", "radial-gradient(10px, red, blue)");
    valid("radial-gradient(10px 20%, red, blue)", "radial-gradient(10px 20%, red, blue)");
    valid("radial-gradient(ellipse 10px 20px, red, blue)", "radial-gradient(10px 20px, red, blue)");
    valid("radial-gradient(0, red, blue)", "radial-gradient(0px, red, blue)");
}

#[test]
fn radial_position() {
    valid("radial-gradient(at center, red, blue)", "radial-gradient(red, blue)");
    valid("radial-gradient(at 50% 50%, red, blue)", "radial-gradient(red, blue)");
    valid("radial-gradient(at left, red, blue)", "radial-gradient(at left center, red, blue)");
    valid("radial-gradient(at top, red, blue)", "radial-gradient(at center top, red, blue)");
    valid("radial-gradient(at 10px 20px, red, blue)", "radial-gradient(at 10px 20px, red, blue)");
    valid("radial-gradient(at top left, red, blue)", "radial-gradient(at left top, red, blue)");
    valid("radial-gradient(at right 10px bottom 20%, red, blue)",
        "radial-gradient(at right 10px bottom 20%, red, blue)");
    valid("radial-gradient(circle 5px at 10% 20%, red, blue)",
        "radial-gradient(5px at 10% 20%, red, blue)");
    valid("radial-gradient(circle closest-side at left, red, blue)",
        "radial-gradient(circle closest-side at left center, red, blue)");
    valid("radial-gradient(in oklab at top, red, blue)",
        "radial-gradient(at center top in oklab, red, blue)");
    valid("radial-gradient(at top in oklab, red, blue)",
        "radial-gradient(at center top in oklab, red, blue)");
    valid("repeating-radial-gradient(circle at 0 0, red, blue 10px)",
        "repeating-radial-gradient(circle at 0px 0px, red, blue 10px)");
}

#[test]
fn radial_errors() {
    invalid("radial-gradient(circle circle, red, blue)");
    invalid("radial-gradient(closest-side farthest-side, red, blue)");
    invalid("radial-gradient(closest-side 10px, red, blue)");
    invalid("radial-gradient(circle 10px 20px, red, blue)");
    invalid("radial-gradient(ellipse 10px, red, blue)");
    invalid("radial-gradient(50%, red, blue)");
    invalid("radial-gradient(-10px, red, blue)");
    invalid("radial-gradient(10px 20px 30px, red, blue)");
    invalid("radial-gradient(calc(10% + 1px) 5px, red, blue)");
    invalid("radial-gradient(at, red, blue)");
    invalid("radial-gradient(at 10px red, blue)");
    invalid("radial-gradient(circle red, blue)");
    invalid("radial-gradient(circle)");
}

#[test]
fn conic() {
    valid("conic-gradient(red, blue)", "conic-gradient(red, blue)");
    valid("conic-gradient(from 0deg, red, blue)", "conic-gradient(red, blue)");
    valid("conic-gradient(from 0, red, blue)", "conic-gradient(red, blue)");
    valid("conic-gradient(from 90deg, red, blue)", "conic-gradient(from 90deg, red, blue)");
    valid("conic-gradient(from 0.25turn at 10px 20px, red, blue)",
        "conic-gradient(from 0.25turn at 10px 20px, red, blue)");
    valid("conic-gradient(at center, red, blue)", "conic-gradient(red, blue)");
    valid("conic-gradient(at left top, red, blue)", "conic-gradient(at left top, red, blue)");
    valid("conic-gradient(red 0deg, blue 50%, green 1turn)",
        "conic-gradient(red 0deg, blue 50%, green 1turn)");
    valid("conic-gradient(red 10% 20%, 30deg, blue)",
        "conic-gradient(red 10%, red 20%, 30deg, blue)");
    valid("conic-gradient(in oklch from 10deg, red, blue)",
        "conic-gradient(from 10deg in oklch, red, blue)");
    valid("repeating-conic-gradient(red 0 10deg, blue 10deg 20deg)",
        "repeating-conic-gradient(red 0deg, red 10deg, blue 10deg, blue 20deg)");
    valid("conic-gradient(red calc(10deg + 1%), blue)",
        "conic-gradient(red calc(1% + 10deg), blue)");
    invalid("conic-gradient(red 10px, blue)");
    invalid("conic-gradient(red 1, blue)");
    invalid("conic-gradient(from red, blue)");
    invalid("conic-gradient(from 10deg red, blue)");
    invalid("conic-gradient(from 10%, red, blue)");
    invalid("conic-gradient(at, red, blue)");
    invalid("conic-gradient(red, 10%)");
    invalid("conic-gradient(from 10deg)");
}

#[test]
fn lists_and_mix() {
    valid("linear-gradient(red, blue), url(a.png), none",
        "linear-gradient(red, blue), url(\"a.png\"), none");
    valid("none, radial-gradient(circle, red, blue), conic-gradient(red, blue)",
        "none, radial-gradient(circle, red, blue), conic-gradient(red, blue)");
    invalid("linear-gradient(red, blue),");
    invalid("linear-gradient(red, blue) linear-gradient(red, blue)");
    invalid("gradient(red, blue)");
}

#[test]
fn css_text_and_style_declaration() {
    let id = PropertyId::from_name("background-image").unwrap();
    let mut b = DeclarationBlock::new();
    assert!(b.set(id, "linear-gradient(to bottom, red, blue)", false, &CTX));
    assert_eq!(b.css_text(&off), "background-image: linear-gradient(red, blue);");
}

#[test]
fn interpolation_space_with_non_legacy_colors() {
    valid("linear-gradient(in srgb, color(display-p3 1 0 0), blue)",
        "linear-gradient(in srgb, color(display-p3 1 0 0), blue)");
    valid("linear-gradient(in oklab, oklch(0.5 0.1 20), blue)",
        "linear-gradient(oklch(0.5 0.1 20), blue)");
    valid("linear-gradient(in oklab, red, blue)", "linear-gradient(in oklab, red, blue)");
    valid("linear-gradient(in lab, lab(50 10 10), blue)",
        "linear-gradient(in lab, lab(50 10 10), blue)");
    valid("linear-gradient(in srgb, color-mix(in srgb, red, blue), blue)",
        "linear-gradient(color-mix(in srgb, red, blue), blue)");
}

#[test]
fn prefixed_linear() {
    valid("-webkit-linear-gradient(red, blue)", "-webkit-linear-gradient(top, red, blue)");
    valid("-webkit-linear-gradient(left, red, blue)", "-webkit-linear-gradient(left, red, blue)");
    valid("-webkit-linear-gradient(top left, red, blue)",
        "-webkit-linear-gradient(left top, red, blue)");
    valid("-webkit-linear-gradient(45deg, red 10px, blue)",
        "-webkit-linear-gradient(45deg, red 10px, blue)");
    valid("-webkit-repeating-linear-gradient(right bottom, red, blue 20px)",
        "-webkit-repeating-linear-gradient(right bottom, red, blue 20px)");
    invalid("-webkit-linear-gradient(to right, red, blue)");
    invalid("-webkit-linear-gradient(red, 10px, blue)");
}

#[test]
fn prefixed_radial() {
    valid("-webkit-radial-gradient(red, blue)", "-webkit-radial-gradient(center, red, blue)");
    valid("-webkit-radial-gradient(circle, red, blue)",
        "-webkit-radial-gradient(center, circle cover, red, blue)");
    valid("-webkit-radial-gradient(left, circle contain, red, blue)",
        "-webkit-radial-gradient(left center, circle contain, red, blue)");
    valid("-webkit-radial-gradient(10px 20px, 30px 40px, red, blue)",
        "-webkit-radial-gradient(10px 20px, 30px 40px, red, blue)");
    valid("-webkit-repeating-radial-gradient(farthest-corner, red, blue 10px)",
        "-webkit-repeating-radial-gradient(center, ellipse farthest-corner, red, blue 10px)");
    invalid("-webkit-radial-gradient(circle, red, 10%, blue)");
}

#[test]
fn deprecated_gradient() {
    valid("-webkit-gradient(linear, left top, right bottom, from(red), to(blue))",
        "-webkit-gradient(linear, 0% 0%, 100% 100%, from(red), to(blue))");
    valid("-webkit-gradient(linear, 0 0, 0 100, color-stop(0.5, red), color-stop(0, blue))",
        "-webkit-gradient(linear, 0 0, 0 100, color-stop(0.5, red), from(blue))");
    valid("-webkit-gradient(radial, center center, 5, 50% 50%, 10, from(red))",
        "-webkit-gradient(radial, 50% 50%, 5, 50% 50%, 10, from(red))");
    valid("-webkit-gradient(linear, left top, left bottom)",
        "-webkit-gradient(linear, 0% 0%, 0% 100%)");
    invalid("-webkit-gradient(conic, left top, left bottom)");
    invalid("-webkit-gradient(linear, left top, left bottom, from(currentcolor))");
    invalid("-webkit-gradient(radial, 0 0, 5, 0 0, from(red))");
    invalid("-webkit-gradient(linear, left top, left bottom, red)");
}

#[test]
fn image_set() {
    valid("image-set(url(a.png) 1x, url(b.png) 2x)", "image-set(url(\"a.png\") 1x, url(\"b.png\") 2x)");
    valid("-webkit-image-set(url(a.png) 1x)", "image-set(url(\"a.png\") 1x)");
    valid("image-set(\"a.png\")", "image-set(url(\"a.png\") 1x)");
    valid("image-set(url(a.png) type(\"image/png\") 2x, url(b.png) 96dpi type(\"image/avif\"))",
        "image-set(url(\"a.png\") 2x type(\"image/png\"), url(\"b.png\") 96dpi type(\"image/avif\"))");
    valid("image-set(linear-gradient(red, blue) 2x)", "image-set(linear-gradient(red, blue) 2x)");
    valid("image-set(url(a.png) calc(1x + 1x))", "image-set(url(\"a.png\") calc(2dppx))");
    invalid("image-set()");
    invalid("image-set(url(a.png) -1x)");
    invalid("image-set(url(a.png) calc(1x * sign(100vh - 10px)))");
    invalid("image-set(url(a.png) 1px)");
    invalid("image-set(image-set(url(a.png) 1x) 1x)");
    invalid("image-set(url(a.png) 1x 2x)");
    invalid("image-set(url(a.png) type(red))");
}
