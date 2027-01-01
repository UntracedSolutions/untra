//! `mask`, `mask-position` и longhands слоёв маски. Ожидания — WPT `css/css-masking/parsing`
//! (mask-valid.sub, mask-invalid, mask-composite-*, mask-position-*, mask-repeat-*,
//! mask-size-*) и код Blink 157 (`ParseBackgroundOrMask`, `GetLayeredShorthandValue`).

use untra_css::{Context, DeclarationBlock, PropertyId};

fn off(_: &str) -> bool {
    false
}
const CTX: Context = Context {
    enabled: &off,
    ua_sheet: false,
    quirks: false,
};

fn id(name: &str) -> PropertyId {
    PropertyId::from_name(name).expect(name)
}

fn block(prop: &str, value: &str) -> Option<DeclarationBlock> {
    let mut b = DeclarationBlock::new();
    b.set(id(prop), value, false, &CTX).then_some(b)
}

fn get(b: &DeclarationBlock, prop: &str) -> String {
    b.value(id(prop), &off)
}

fn valid(prop: &str, value: &str, expected: &str) {
    let b = block(prop, value).unwrap_or_else(|| panic!("{prop}: {value} отклонено"));
    assert_eq!(get(&b, prop), expected, "{prop}: {value}");
}

fn bad(prop: &str, value: &str) {
    assert!(block(prop, value).is_none(), "{prop}: {value} должно быть недопустимо");
}

const GRAD: &str = "linear-gradient(to left bottom, red, blue)";

#[test]
fn shorthand_valid() {
    valid("mask", "none", "none");
    valid("mask", GRAD, GRAD);
    valid("mask", &format!("{GRAD} luminance"), &format!("{GRAD} luminance"));
    valid("mask", "url(\"https://e.test/\")", "url(\"https://e.test/\")");
    valid("mask", &format!("{GRAD} 1px 2px"), &format!("{GRAD} 1px 2px"));
    valid("mask", "url(\"https://e.test/\") 1px 2px / contain", "url(\"https://e.test/\") 1px 2px / contain");
    valid("mask", "repeat-y", "repeat-y");
    valid("mask", "border-box", "none");
    valid("mask", "border-box border-box", "none");
    valid("mask", "content-box", "content-box");
    valid("mask", "content-box content-box", "content-box");
    valid("mask", "border-box content-box", "border-box content-box");
    valid("mask", "border-box no-clip", "no-clip");
    valid("mask", "no-clip", "no-clip");
    valid("mask", "view-box", "view-box");
    valid("mask", "url(\"https://e.test/\") add", "url(\"https://e.test/\")");
    valid("mask", "subtract", "subtract");
    valid("mask", "none alpha", "alpha");
    valid(
        "mask",
        &format!("intersect no-clip space round 1px 2px / contain stroke-box {GRAD} luminance"),
        &format!("{GRAD} 1px 2px / contain space round stroke-box no-clip intersect luminance"),
    );
    valid(
        "mask",
        &format!("intersect no-clip space round 1px 2px / contain view-box, stroke-box {GRAD} luminance"),
        &format!("1px 2px / contain space round view-box no-clip intersect, {GRAD} stroke-box luminance"),
    );
}

#[test]
fn shorthand_invalid() {
    bad("mask", &format!("none {GRAD}"));
    bad("mask", "none alpha luminance");
    bad("mask", "1px 2px 3px");
    bad("mask", "1px 2px 3px 4px");
    bad("mask", "1px 2px / contain / cover");
    bad("mask", "repeat-y repeat-x");
    bad("mask", "stroke-box no-clip view-box");
    bad("mask", "border-box view-box padding-box");
    bad("mask", "margin-box");
    bad("mask", "add intersect");
}

#[test]
fn shorthand_longhands() {
    let b = block("mask", "none, linear-gradient(to left bottom, red, blue) padding-box").unwrap();
    assert_eq!(get(&b, "mask-image"), "none, linear-gradient(to left bottom, red, blue)");
    assert_eq!(get(&b, "mask-position"), "0% 0%, 0% 0%");
    assert_eq!(get(&b, "mask-size"), "auto, auto");
    assert_eq!(get(&b, "mask-repeat"), "repeat, repeat");
    assert_eq!(get(&b, "mask-origin"), "border-box, padding-box");
    assert_eq!(get(&b, "mask-clip"), "border-box, padding-box");
    assert_eq!(get(&b, "mask-composite"), "add, add");
    assert_eq!(get(&b, "mask-mode"), "match-source, match-source");
    let b = block("mask", "none").unwrap();
    assert_eq!(get(&b, "mask-image"), "none");
    assert_eq!(get(&b, "mask-position"), "0% 0%");
}

#[test]
fn longhands() {
    valid("mask-image", "url(/a.svg)", "url(\"/a.svg\")");
    valid("mask-image", "none, url(/a.svg)", "none, url(\"/a.svg\")");
    bad("mask-image", "1px");
    valid("mask-mode", "alpha, luminance, match-source", "alpha, luminance, match-source");
    bad("mask-mode", "auto");
    valid("mask-clip", "no-clip", "no-clip");
    valid("mask-clip", "fill-box, view-box", "fill-box, view-box");
    bad("mask-clip", "text");
    bad("mask-clip", "margin-box");
    valid("mask-origin", "stroke-box", "stroke-box");
    bad("mask-origin", "no-clip");
    valid("mask-composite", "add, subtract", "add, subtract");
    for w in ["auto", "add subtract", "clear", "copy", "source-over", "xor", "plus-lighter"] {
        bad("mask-composite", w);
    }
    for (v, e) in [("repeat repeat", "repeat"), ("repeat no-repeat", "repeat-x"),
        ("no-repeat repeat", "repeat-y"), ("space round", "space round"), ("round round", "round")]
    {
        valid("mask-repeat", v, e);
    }
    valid("mask-size", "1px", "1px auto");
    valid("mask-size", "auto auto", "auto");
    valid("mask-size", "auto 1px, 2% 3%, contain", "auto 1px, 2% 3%, contain");
    bad("mask-size", "-1px");
    bad("mask-size", "2% -3%");
    bad("mask-size", "1px 2px 3px");
    for v in ["auto", "repeat-z", "repeat undefined", "undefined repeat", "repeat; round"] {
        bad("mask-repeat", v);
    }
}

#[test]
fn position() {
    valid("mask-position", "10%", "10% center");
    valid("mask-position", "right 30% top 60px", "right 30% top 60px");
    valid("mask-position", "bottom 10% right 20%", "right 20% bottom 10%");
    valid("mask-position", "top", "center top");
    valid("mask-position", "center left", "left center");
    valid("mask-position", "top, center, left", "center top, center center, left center");
    valid("mask-position", "0% 0%", "0% 0%");
    for v in ["auto", "1px 2px 3px", "left right", "bottom 10%", "center left 1px", "bottom right 8%"] {
        bad("mask-position", v);
    }
}

#[test]
fn webkit_aliases() {
    valid("-webkit-mask-image", "url(/a.svg)", "url(\"/a.svg\")");
    // Префиксная грамматика (`UseAliasParsing`).
    valid("-webkit-mask-clip", "text", "text");
    valid("-webkit-mask-clip", "border, content", "border, content");
    valid("-webkit-mask-origin", "padding", "padding");
    bad("-webkit-mask-origin", "text");
    valid("-webkit-mask-composite", "xor", "xor");
    valid("-webkit-mask-composite", "source-over", "source-over");
    valid("-webkit-mask-size", "contain", "contain");
    valid("-webkit-mask-repeat", "repeat-x", "repeat-x");
    valid("-webkit-mask", "url(/a.svg) no-repeat", "url(\"/a.svg\") no-repeat");
    valid("-webkit-mask-position", "left top", "left top");
    let b = block("-webkit-mask", "url(/a.svg) xor").unwrap();
    assert_eq!(get(&b, "mask-composite"), "xor");
}

#[test]
fn mask_type() {
    for v in ["luminance", "alpha"] {
        valid("mask-type", v, v);
    }
    bad("mask-type", "add");
    bad("mask-type", "luminance alpha");
}
