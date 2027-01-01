//! `background`, `background-position` и longhands слоёв фона. Ожидания сверены с кодом Blink 157:
//! разбор — `ParseBackgroundOrMask`, `ConsumePosition`, `ConsumeBackgroundSize` и др.
//! (`css_parsing_utils.cc`), сериализация — `GetLayeredShorthandValue`
//! (`style_property_serializer.cc`). WPT `css/css-backgrounds/parsing` в refs нет.

use untra_css::{Context, DeclarationBlock, PropertyId};

fn off(_: &str) -> bool {
    false
}
fn on(_: &str) -> bool {
    true
}
const CTX: Context = Context {
    enabled: &off,
    ua_sheet: false,
    quirks: false,
};
const CTX_ON: Context = Context {
    enabled: &on,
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

fn bg(value: &str, expected: &str) {
    let b = block("background", value).unwrap_or_else(|| panic!("{value} отклонено"));
    assert_eq!(get(&b, "background"), expected, "{value}");
}

fn bad(prop: &str, value: &str) {
    assert!(block(prop, value).is_none(), "{prop}: {value} должно быть недопустимо");
}

#[test]
fn color_only() {
    bg("red", "red");
    let b = block("background", "red").unwrap();
    assert_eq!(b.css_text(&off), "background: red;");
    assert_eq!(get(&b, "background-color"), "red");
    for l in [
        "background-image",
        "background-position-x",
        "background-position-y",
        "background-size",
        "background-repeat",
        "background-attachment",
        "background-origin",
        "background-clip",
    ] {
        assert_eq!(get(&b, l), "initial", "{l}");
    }
    assert_eq!(b.declarations().count(), 9);
}

#[test]
fn full_layer() {
    let b = block("background", "url(a) no-repeat center / cover").unwrap();
    assert_eq!(get(&b, "background-image"), "url(\"a\")");
    assert_eq!(get(&b, "background-position-x"), "center");
    assert_eq!(get(&b, "background-position-y"), "center");
    assert_eq!(get(&b, "background-size"), "cover");
    assert_eq!(get(&b, "background-repeat"), "no-repeat");
    assert_eq!(get(&b, "background-color"), "initial");
    assert_eq!(get(&b, "background"), "url(\"a\") center center / cover no-repeat");
    assert_eq!(
        b.css_text(&off),
        "background: url(\"a\") center center / cover no-repeat;"
    );
    // Любой порядок компонентов.
    bg("no-repeat url(a) center / cover", "url(\"a\") center center / cover no-repeat");
    bg("#fff url(a) fixed", "url(\"a\") fixed rgb(255, 255, 255)");
}

#[test]
fn layers() {
    let b = block("background", "url(a) top, url(b) left / 10px red").unwrap();
    assert_eq!(get(&b, "background-image"), "url(\"a\"), url(\"b\")");
    assert_eq!(get(&b, "background-position-x"), "center, left");
    assert_eq!(get(&b, "background-position-y"), "top, center");
    assert_eq!(get(&b, "background-size"), "initial, 10px auto");
    assert_eq!(get(&b, "background-color"), "red");
    assert_eq!(
        get(&b, "background"),
        "url(\"a\") center top, url(\"b\") left center / 10px auto red"
    );
    bg("url(a), url(b)", "url(\"a\"), url(\"b\")");
}

#[test]
fn none_and_keywords() {
    bg("none", "none");
    bg("transparent", "transparent");
    bg("repeat-x", "repeat-x");
    bg("no-repeat repeat", "repeat-y");
    bg("repeat no-repeat", "repeat-x");
    bg("space space", "space");
    bg("round space", "round space");
    bg("local", "local");
    // Один <box> задаёт origin и clip.
    bg("padding-box", "padding-box padding-box");
    bg("padding-box content-box", "padding-box content-box");
    bg("text", "text");
    let b = block("background", "padding-box").unwrap();
    assert_eq!(get(&b, "background-origin"), "padding-box");
    assert_eq!(get(&b, "background-clip"), "padding-box");
    let b = block("background", "text").unwrap();
    assert_eq!(get(&b, "background-origin"), "initial");
}

#[test]
fn clip_border_area_resets_origin() {
    let mut b = DeclarationBlock::new();
    assert!(b.set(id("background"), "border-area", false, &CTX_ON));
    assert_eq!(get(&b, "background-origin"), "border-box");
    assert_eq!(get(&b, "background-clip"), "border-area");
    assert!(b.set(id("background"), "border-area text", false, &CTX_ON));
    assert_eq!(get(&b, "background-clip"), "border-area text");
    bad("background", "border-area");
}

#[test]
fn positions() {
    bg("10px 20px", "10px 20px");
    bg("left 10px top 5px", "left 10px top 5px");
    bg("right 3px bottom", "right 3px bottom");
    bg("top", "center top");
    bg("top left", "left top");
    bg("50% 0 / 20px 30%", "50% 0px / 20px 30%");
    bg("calc(1px + 2%) center", "calc(2% + 1px) center");
    let b = block("background", "left 10px top 5px").unwrap();
    assert_eq!(get(&b, "background-position-x"), "left 10px");
    assert_eq!(get(&b, "background-position-y"), "top 5px");
    bad("background", "top 10px");
    bad("background", "left right");
    bad("background", "10px top 5px bottom");
}

#[test]
fn size_forms() {
    bg("0 0 / auto", "0px 0px / auto");
    bg("0 0 / contain", "0px 0px / contain");
    bg("0 0 / 5px", "0px 0px / 5px auto");
    bg("0 0 / auto 5px", "0px 0px / auto 5px");
    bg("0 0 / auto auto", "0px 0px / auto");
    bad("background", "0 0 / -1px");
    bad("background", "0 0 /");
    bad("background", "/ cover");
    bad("background", "url(a) / cover");
    bad("background", "center url(a) / cover");
}

#[test]
fn invalid_rejects_whole() {
    for v in [
        "",
        "foo",
        "red blue",
        "red, blue",
        "red, url(a)",
        "url(a),",
        ", url(a)",
        "url(a) url(b)",
        "repeat-x repeat-y",
        "url(a) red 5",
        "no-repeat no-repeat no-repeat",
        "scroll fixed",
    ] {
        bad("background", v);
    }
}

#[test]
fn wide_keywords_and_important() {
    let b = block("background", "inherit").unwrap();
    assert_eq!(get(&b, "background"), "inherit");
    assert_eq!(get(&b, "background-size"), "inherit");
    let mut b = DeclarationBlock::new();
    assert!(b.set(id("background"), "red", true, &CTX));
    assert_eq!(b.css_text(&off), "background: red !important;");
}

#[test]
fn partial_longhands_do_not_serialize() {
    let b = block("background-color", "red").unwrap();
    assert_eq!(get(&b, "background"), "");
    assert_eq!(b.css_text(&off), "background-color: red;");
}

#[test]
fn background_position_shorthand() {
    let b = block("background-position", "left 10px top 5px").unwrap();
    assert_eq!(get(&b, "background-position"), "left 10px top 5px");
    assert_eq!(b.css_text(&off), "background-position: left 10px top 5px;");
    let b = block("background-position", "top, 5px").unwrap();
    assert_eq!(get(&b, "background-position-x"), "center, 5px");
    assert_eq!(get(&b, "background-position-y"), "top, center");
    assert_eq!(get(&b, "background-position"), "center top, 5px center");
    bad("background-position", "top 10px");
    bad("background-position", "red");
    bad("background-position", "left,");
}

#[test]
fn longhands() {
    let one = |p: &str, v: &str| {
        block(p, v).map(|b| get(&b, p)).unwrap_or_else(|| panic!("{p}: {v} отклонено"))
    };
    assert_eq!(one("background-position-x", "right"), "right");
    assert_eq!(one("background-position-x", "right 4px, center, 3%"), "right 4px, center, 3%");
    assert_eq!(one("background-position-y", "bottom -2px"), "bottom -2px");
    assert_eq!(one("background-size", "cover, 1px 2px, auto"), "cover, 1px 2px, auto");
    assert_eq!(one("background-size", "4px"), "4px auto");
    assert_eq!(one("background-repeat", "repeat no-repeat, round"), "repeat-x, round");
    assert_eq!(one("background-attachment", "fixed, local"), "fixed, local");
    assert_eq!(one("background-origin", "content-box"), "content-box");
    assert_eq!(one("background-clip", "border-box, text"), "border-box, text");
    assert_eq!(one("background-blend-mode", "multiply, normal"), "multiply, normal");
    assert_eq!(one("background-image", "none"), "none");
    assert_eq!(one("background-image", "none, url(x)"), "none, url(\"x\")");
    bad("background-position-x", "top");
    bad("background-position-y", "left");
    bad("background-position-x", "left 1px 2px");
    bad("background-size", "-1px");
    bad("background-repeat", "repeat-x repeat");
    bad("background-attachment", "scroll,");
    bad("background-origin", "text");
    bad("background-clip", "border-area");
}
