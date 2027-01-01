//! `appearance` и `text-decoration-*`: ожидания по `ParseSingleValue`/`ParseShorthand` Blink 157
//! и `StylePropertySerializer::TextDecorationValue`.

use untra_css::{Context, DeclarationBlock, PropertyId};

fn off(_: &str) -> bool {
    false
}
const CTX: Context = Context {
    enabled: &off,
    ua_sheet: false,
    quirks: false,
};

fn ser(prop: &str, value: &str) -> Option<String> {
    let id = PropertyId::from_name(prop).expect(prop);
    let mut b = DeclarationBlock::new();
    b.set(id, value, false, &CTX).then(|| b.value(id, &off))
}

fn valid(prop: &str, value: &str, expected: &str) {
    assert_eq!(ser(prop, value).as_deref(), Some(expected), "{prop}: {value}");
}

fn invalid(prop: &str, value: &str) {
    assert_eq!(ser(prop, value), None, "{prop}: {value} должно быть недопустимо");
}

#[test]
fn appearance() {
    for v in ["auto", "none", "checkbox", "menulist-button", "textfield", "base-select"] {
        valid("appearance", v, v);
        valid("-webkit-appearance", v, v);
    }
    invalid("appearance", "button button");
    invalid("appearance", "bogus");
    invalid("appearance", "1px");
}

#[test]
fn decoration_line() {
    valid("text-decoration-line", "none", "none");
    valid("text-decoration-line", "line-through underline", "underline line-through");
    valid("text-decoration-line", "blink overline underline", "underline overline blink");
    valid("text-decoration-line", "spelling-error", "spelling-error");
    invalid("text-decoration-line", "underline underline");
    invalid("text-decoration-line", "none underline");
    invalid("text-decoration-line", "spelling-error underline");
    invalid("text-decoration-line", "dotted");
}

#[test]
fn decoration_misc() {
    valid("text-decoration-thickness", "from-font", "from-font");
    valid("text-decoration-thickness", "2px", "2px");
    valid("text-decoration-thickness", "10%", "10%");
    invalid("text-decoration-thickness", "none");
    valid("text-underline-offset", "auto", "auto");
    valid("text-underline-offset", "-1em", "-1em");
    valid("text-underline-position", "under left", "under left");
    valid("text-underline-position", "right from-font", "from-font right");
    valid("text-underline-position", "left", "left");
    invalid("text-underline-position", "under from-font");
    invalid("text-underline-position", "left right");
    valid("text-decoration-style", "wavy", "wavy");
    valid("text-decoration-skip-ink", "all", "all");
}

#[test]
fn decoration_shorthand() {
    valid("text-decoration", "underline", "underline");
    valid("text-decoration", "none", "none");
    valid("text-decoration", "red", "red");
    valid("text-decoration", "wavy overline blue 2px", "overline 2px wavy blue");
    valid("text-decoration", "solid", "none");
    valid("text-decoration", "auto currentcolor", "none");
    invalid("text-decoration", "underline underline");
    invalid("text-decoration", "wavy wavy");
    invalid("text-decoration", "bogus");
}

#[test]
fn spacing() {
    for p in ["letter-spacing", "word-spacing"] {
        valid(p, "normal", "normal");
        valid(p, "2px", "2px");
        valid(p, "-0.5em", "-0.5em");
        valid(p, "10%", "10%");
        valid(p, "calc(1px + 2px)", "calc(3px)");
        invalid(p, "2");
        invalid(p, "1px 2px");
        invalid(p, "auto");
    }
}

#[test]
fn text_indent() {
    valid("text-indent", "2px", "2px");
    valid("text-indent", "0", "0px");
    valid("text-indent", "-10%", "-10%");
    valid("text-indent", "calc(10px + 50%)", "calc(50% + 10px)");
    valid("text-indent", "2em hanging", "2em hanging");
    valid("text-indent", "hanging 2em", "2em hanging");
    valid("text-indent", "each-line 2em", "2em each-line");
    valid("text-indent", "each-line 5% hanging", "5% hanging each-line");
    invalid("text-indent", "hanging");
    invalid("text-indent", "each-line hanging");
    invalid("text-indent", "2px hanging hanging");
    invalid("text-indent", "2px 3px");
    invalid("text-indent", "2");
    invalid("text-indent", "auto");
}

#[test]
fn tab_size() {
    valid("tab-size", "4", "4");
    valid("tab-size", "0", "0");
    valid("tab-size", "2.5", "2.5");
    valid("tab-size", "10px", "10px");
    valid("tab-size", "2em", "2em");
    valid("tab-size", "calc(1 + 2)", "calc(3)");
    invalid("tab-size", "-1");
    invalid("tab-size", "-1px");
    invalid("tab-size", "10%");
    invalid("tab-size", "auto");
    invalid("tab-size", "4 4");
}

#[test]
fn border_spacing() {
    valid("border-spacing", "2px", "2px");
    valid("border-spacing", "2px 2px", "2px");
    valid("border-spacing", "2px 3px", "2px 3px");
    valid("border-spacing", "0", "0px");
    valid("-webkit-border-horizontal-spacing", "4px", "4px");
    invalid("border-spacing", "-1px");
    invalid("border-spacing", "1px -1px");
    invalid("border-spacing", "1px 2px 3px");
    invalid("border-spacing", "5%");
    invalid("border-spacing", "3");
    let id = PropertyId::from_name("border-spacing").unwrap();
    let mut b = DeclarationBlock::new();
    assert!(b.set(id, "7px 9px", false, &CTX));
    let h = PropertyId::from_name("-webkit-border-horizontal-spacing").unwrap();
    let v = PropertyId::from_name("-webkit-border-vertical-spacing").unwrap();
    assert_eq!(b.value(h, &off), "7px");
    assert_eq!(b.value(v, &off), "9px");
}

#[test]
fn skip_spaces() {
    let on = |n: &str| n == "CSSTextDecorationSkipSpaces";
    let ctx = Context { enabled: &on, ua_sheet: false, quirks: false };
    let id = PropertyId::from_name("text-decoration-skip-spaces").unwrap();
    for (v, e) in [
        ("none", Some("none")),
        ("all", Some("all")),
        ("start", Some("start")),
        ("end start", Some("start end")),
        ("start end", Some("start end")),
        ("start start", None),
        ("all none", None),
        ("bogus", None),
    ] {
        let mut b = DeclarationBlock::new();
        let ok = b.set(id, v, false, &ctx);
        assert_eq!(ok.then(|| b.value(id, &on)).as_deref(), e, "{v}");
    }
}

#[test]
fn long_fraction() {
    // Blink хранит double и печатает 6 значащих цифр: округление по исходному числу, не по f32.
    valid("letter-spacing", "0.1234567891em", "0.123457em");
    valid("letter-spacing", "16777217px", "1.67772e+07px");
    valid("word-spacing", "0.1234565px", "0.123456px");
    valid("word-spacing", "1.0000005px", "1px");
}

#[test]
fn long_fraction_multi_value() {
    // Второе и следующие значения: позиция токена после пропуска пробелов.
    valid("border-spacing", "1px 0.1234565px", "1px 0.123456px");
    valid("border-spacing", "0.1234565px    0.1234565px", "0.123456px");
    valid("border-spacing", "/* c */ 0.1234565px /* c */ 1px", "0.123456px 1px");
    valid("letter-spacing", "10.1234565%", "10.1235%");
    valid("word-spacing", "33.3333333%", "33.3333%");
    valid("padding", "1px 2.1234565px", "1px 2.12346px");
}

#[test]
fn extreme_numbers() {
    // `css_parser_token.cc:45`: числовое значение токена зажимается в ±float max.
    valid("letter-spacing", "1e39px", "3.40282e+38px");
    valid("letter-spacing", "-1e39px", "-3.40282e+38px");
}
