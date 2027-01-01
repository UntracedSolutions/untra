//! Разбор и сериализация объявлений, `CSS.supports`. Ожидания сверены с кодом Blink 157:
//! разбор — `ParseSingleValue`/`ParseShorthand` свойств и `css_parsing_utils.cc`, сериализация —
//! `style_property_serializer.cc`, `CSS.supports` — `css_supports_parser.cc`.

use untra_css::{
    Context, DeclarationBlock, PropertyId, ValueId, attr_tainted_address, format_number,
    supports_condition, supports_property,
};

fn on(_: &str) -> bool {
    true
}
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

/// [`ser`] со всеми возможностями Blink.
fn ser_on(prop: &str, value: &str) -> Option<String> {
    let id = PropertyId::from_name(prop).expect(prop);
    let mut b = DeclarationBlock::new();
    b.set(id, value, false, &Context { enabled: &on, ..CTX }).then(|| b.value(id, &on))
}

fn valid(prop: &str, value: &str, expected: &str) {
    assert_eq!(ser(prop, value).as_deref(), Some(expected), "{prop}: {value}");
}

fn invalid(prop: &str, value: &str) {
    assert_eq!(ser(prop, value), None, "{prop}: {value} должно быть недопустимо");
}

#[test]
fn value_ids_follow_json5_order() {
    assert_eq!(ValueId::from_name("inherit"), Some(ValueId::Inherit));
    assert_eq!(ValueId::Inherit as u16, 0);
    assert_eq!(ValueId::from_name("CurrentColor"), Some(ValueId::Currentcolor));
    assert_eq!(ValueId::Currentcolor.name(), "currentcolor");
    assert_eq!(ValueId::from_name("no-such-keyword"), None);
    assert_eq!(ValueId::all().len(), ValueId::COUNT);
}

#[test]
fn numbers() {
    assert_eq!(format_number(0.5), "0.5");
    assert_eq!(format_number(1.0 / 3.0), "0.333333");
    assert_eq!(format_number(-12.0), "-12");
    assert_eq!(format_number(123456.7), "123457");
}

#[test]
fn display() {
    for v in [
        "none", "contents", "block", "inline", "inline-block", "flex", "inline-flex", "grid",
        "inline-grid", "flow-root", "list-item", "table", "table-row-group", "table-cell",
        "ruby", "ruby-text", "math",
    ] {
        valid("display", v, v);
    }
    valid("display", "flow", "block");
    valid("display", "block flow", "block");
    valid("display", "inline flow", "inline");
    valid("display", "block flex", "flex");
    valid("display", "inline flex", "inline-flex");
    valid("display", "inline flow-root", "inline-block");
    valid("display", "block grid", "grid");
    valid("display", "inline grid", "inline-grid");
    valid("display", "inline table", "inline-table");
    valid("display", "list-item block", "list-item");
    valid("display", "list-item block flow", "list-item");
    valid("display", "inline list-item", "inline list-item");
    valid("display", "flow-root list-item", "flow-root list-item");
    invalid("display", "flex flex");
    invalid("display", "list-item flex");
    invalid("display", "block inline");
    invalid("display", "grid-lanes");
    invalid("display", "-internal-list-item");
}

#[test]
fn margin_padding() {
    valid("margin-top", "10px", "10px");
    valid("margin-top", "-20%", "-20%");
    valid("margin-top", "0", "0px");
    valid("margin-left", "auto", "auto");
    valid("margin", "10px", "10px");
    valid("margin", "10px 20%", "10px 20%");
    valid("margin", "10px 20% 0px", "10px 20% 0px");
    valid("margin", "1px 2px 3px 4px", "1px 2px 3px 4px");
    valid("margin", "1px 2px 1px 2px", "1px 2px");
    valid("margin", "auto", "auto");
    valid("padding", "10px 20px 30px 40px", "10px 20px 30px 40px");
    valid("padding-top", "10%", "10%");
    invalid("padding-top", "-10px");
    invalid("padding-top", "auto");
    invalid("padding", "1px 2px 3px 4px 5px");
    invalid("margin", "10");
}

#[test]
fn sizing() {
    valid("width", "auto", "auto");
    valid("width", "10px", "10px");
    valid("width", "20%", "20%");
    valid("width", "min-content", "min-content");
    valid("width", "fit-content", "fit-content");
    valid("height", "0", "0px");
    valid("min-width", "auto", "auto");
    valid("max-width", "none", "none");
    valid("max-height", "max-content", "max-content");
    invalid("width", "-10px");
    invalid("width", "none");
    invalid("max-width", "auto");
    valid("box-sizing", "border-box", "border-box");
    invalid("box-sizing", "padding-box");
}

#[test]
fn position() {
    for v in ["static", "relative", "absolute", "fixed", "sticky"] {
        valid("position", v, v);
    }
    invalid("position", "center");
    valid("top", "auto", "auto");
    valid("left", "-10px", "-10px");
    valid("inset", "1px 2px", "1px 2px");
    valid("inset", "auto auto auto auto", "auto");
}

#[test]
fn border() {
    valid("border-top-width", "thin", "thin");
    valid("border-top-width", "10px", "10px");
    invalid("border-top-width", "10%");
    invalid("border-top-width", "-1px");
    valid("border-style", "dotted solid", "dotted solid");
    valid("border-color", "red", "red");
    valid("border-width", "thin medium thick 10px", "thin medium thick 10px");
    valid("border-top", "1px solid red", "1px solid red");
    valid("border-top", "red solid 1px", "1px solid red");
    valid("border-top", "double", "double");
    valid("border", "1px", "1px");
    valid("border", "solid red 3px", "3px solid red");
    invalid("border", "1px 2px");
    invalid("border", "solid solid");
}

#[test]
fn border_logical_shorthands() {
    for n in [
        "border-block",
        "border-inline",
        "border-block-start",
        "border-block-end",
        "border-inline-start",
        "border-inline-end",
    ] {
        valid(n, "1px solid red", "1px solid red");
        valid(n, "red solid 1px", "1px solid red");
        valid(n, "double", "double");
        invalid(n, "1px 2px");
        invalid(n, "solid solid");
    }
    for (n, a, b) in [
        ("border-block-width", "thin", "10px"),
        ("border-inline-width", "thin", "10px"),
        ("border-block-style", "dotted", "solid"),
        ("border-inline-style", "dotted", "solid"),
        ("border-block-color", "red", "blue"),
        ("border-inline-color", "red", "blue"),
    ] {
        valid(n, a, a);
        valid(n, &format!("{a} {b}"), &format!("{a} {b}"));
        invalid(n, &format!("{a} {b} {a}"));
    }
    invalid("border-block-width", "-1px");
    invalid("border-block-style", "red");
}

#[test]
fn color() {
    valid("color", "red", "red");
    valid("color", "currentcolor", "currentcolor");
    valid("color", "transparent", "transparent");
    valid("color", "#f00", "rgb(255, 0, 0)");
    valid("color", "#00ff00", "rgb(0, 255, 0)");
    valid("color", "#0000ff80", "rgba(0, 0, 255, 0.5)");
    valid("color", "rgb(1, 2, 3)", "rgb(1, 2, 3)");
    valid("color", "rgb(100%, 0%, 0%)", "rgb(255, 0, 0)");
    valid("color", "rgba(1, 2, 3, 0.4)", "rgba(1, 2, 3, 0.4)");
    valid("color", "rgb(1 2 3 / 50%)", "rgba(1, 2, 3, 0.5)");
    valid("color", "hsl(120, 100%, 50%)", "rgb(0, 255, 0)");
    valid("color", "hsla(0 100% 50% / 0.2)", "rgba(255, 0, 0, 0.2)");
    invalid("color", "rgb(1, 2%, 3)");
    invalid("color", "#12");
    invalid("color", "auto");
    invalid("color", "hsl(120, 100, 50)");
    valid("background-color", "lime", "lime");
}

#[test]
fn flex() {
    valid("flex-direction", "row-reverse", "row-reverse");
    valid("flex-grow", "2", "2");
    invalid("flex-grow", "-1");
    valid("flex-basis", "content", "content");
    valid("flex-basis", "10px", "10px");
    valid("order", "-3", "-3");
    invalid("order", "1.5");
    valid("flex", "none", "0 0 auto");
    valid("flex", "1", "1 1 0%");
    valid("flex", "2 3", "2 3 0%");
    valid("flex", "1 2 3px", "1 2 3px");
    valid("flex", "auto", "1 1 auto");
    valid("flex", "10px", "1 1 10px");
    valid("flex", "1 1 0", "1 1 0px");
    valid("flex", "4 content", "4 1 content");
    invalid("flex", "1 2 3 4");
    invalid("flex", "auto 1 2 3px");
    valid("flex-flow", "column", "column");
    valid("flex-flow", "wrap column", "column wrap");
    valid("flex-flow", "row nowrap", "row");
    valid("gap", "1px", "1px");
    valid("gap", "normal 2px", "normal 2px");
    invalid("gap", "-1px");
}

#[test]
fn alignment() {
    valid("justify-content", "safe center", "safe center");
    valid("justify-content", "space-between", "space-between");
    valid("justify-content", "left", "left");
    invalid("justify-content", "baseline");
    valid("align-content", "first baseline", "baseline");
    invalid("align-content", "last baseline");
    valid("align-items", "unsafe flex-end", "unsafe flex-end");
    invalid("align-items", "auto");
    valid("align-self", "auto", "auto");
    invalid("align-self", "left");
    valid("justify-self", "right", "right");
    valid("justify-items", "right legacy", "legacy right");
    invalid("justify-items", "legacy legacy");
}

#[test]
fn css_wide_and_var() {
    valid("margin", "inherit", "inherit");
    valid("color", "UNSET", "unset");
    valid("margin-top", "var(--x)", "var(--x)");
    valid("margin", " var(--x) 1px ", "var(--x) 1px");
    let mut b = DeclarationBlock::new();
    assert!(b.set(PropertyId::Margin, "var(--a)", false, &CTX));
    assert_eq!(b.value(PropertyId::MarginTop, &off), "");
    assert_eq!(b.css_text(&off), "margin: var(--a);");
    invalid("margin", "inherit 1px");
}

#[test]
fn css_text() {
    let mut b = DeclarationBlock::new();
    assert!(b.set(PropertyId::Margin, "0", false, &CTX));
    assert!(b.set(PropertyId::Color, "red", true, &CTX));
    assert_eq!(b.css_text(&off), "margin: 0px; color: red !important;");
    assert!(b.set(PropertyId::MarginTop, "1px", true, &CTX));
    assert_eq!(b.value(PropertyId::Margin, &off), "");
    assert_eq!(
        b.css_text(&off),
        "margin-top: 1px !important; margin-right: 0px; margin-bottom: 0px; margin-left: 0px; \
         color: red !important;"
    );
    let mut b = DeclarationBlock::new();
    assert!(b.set(PropertyId::Border, "1px solid", false, &CTX));
    assert_eq!(b.css_text(&off), "border: 1px solid;");
    assert_eq!(b.value(PropertyId::BorderImageSource, &off), "none");
    assert_eq!(b.value(PropertyId::BorderImageSlice, &off), "100%");
    assert_eq!(b.value(PropertyId::BorderImageWidth, &off), "1");
    assert_eq!(b.value(PropertyId::BorderImageOutset, &off), "0");
    assert_eq!(b.value(PropertyId::BorderImageRepeat, &off), "stretch");
    assert_eq!(b.value(PropertyId::BorderImage, &off), "none");
}

// `Border::ParseShorthand`: все ширины, затем все стили, затем все цвета, затем `border-image`;
// `cssText` пробует каждый shorthand один раз и не повторяет выведенные longhands.
#[test]
fn border_expansion_order() {
    let mut b = DeclarationBlock::new();
    assert!(b.set(PropertyId::Border, "1px solid red", false, &CTX));
    let names: Vec<&str> = b.declarations().map(|d| d.property.name()).collect();
    assert_eq!(
        names,
        [
            "border-top-width", "border-right-width", "border-bottom-width", "border-left-width",
            "border-top-style", "border-right-style", "border-bottom-style", "border-left-style",
            "border-top-color", "border-right-color", "border-bottom-color", "border-left-color",
            "border-image-source", "border-image-slice", "border-image-width",
            "border-image-outset", "border-image-repeat",
        ]
    );
    assert!(b.set(PropertyId::BorderTopWidth, "2px", true, &CTX));
    assert_eq!(b.value(PropertyId::Border, &off), "");
    assert_eq!(
        b.css_text(&off),
        "border-top-width: 2px !important; border-right: 1px solid red; \
         border-bottom: 1px solid red; border-left: 1px solid red; border-top-style: solid; \
         border-top-color: red; border-image: none;"
    );
}

// `initial` вперемешку с явными значениями: `CommonShorthandChecks` с `AllowInitialInShorthand`.
#[test]
fn initial_mixed_with_values() {
    let mut b = DeclarationBlock::new();
    assert!(b.set(PropertyId::Margin, "1px", false, &CTX));
    assert!(b.set(PropertyId::MarginTop, "initial", false, &CTX));
    assert_eq!(b.value(PropertyId::Margin, &off), "");
    let mut b = DeclarationBlock::new();
    assert!(b.set(PropertyId::Flex, "1", false, &CTX));
    assert!(b.set(PropertyId::FlexGrow, "initial", false, &CTX));
    assert_eq!(b.value(PropertyId::Flex, &off), "");
    let mut b = DeclarationBlock::new();
    assert!(b.set(PropertyId::Border, "1px solid red", false, &CTX));
    assert!(b.set(PropertyId::BorderTopStyle, "initial", false, &CTX));
    assert_eq!(b.value(PropertyId::Border, &off), "");
    assert_eq!(b.value(PropertyId::BorderTop, &off), "1px initial red");
    assert!(b.set(PropertyId::BorderStyle, "initial", false, &CTX));
    assert_eq!(b.value(PropertyId::Border, &off), "1px initial red");
    assert!(b.set(PropertyId::BorderImageSource, "initial", false, &CTX));
    assert_eq!(b.value(PropertyId::Border, &off), "1px initial red");
    let mut b = DeclarationBlock::new();
    assert!(b.set(PropertyId::Gap, "10px", false, &CTX));
    assert!(b.set(PropertyId::RowGap, "initial", false, &CTX));
    assert_eq!(b.value(PropertyId::Gap, &off), "initial 10px");
}

#[test]
fn supports() {
    assert!(supports_property("display", "flex", &CTX));
    assert!(supports_property("DISPLAY", "flex", &CTX));
    assert!(!supports_property("display", "flex;", &CTX));
    assert!(!supports_property("no-such", "1", &CTX));
    assert!(supports_property("--foo", "anything ( )", &CTX));
    assert!(supports_property("-webkit-flex-direction", "column", &CTX));
    assert!(supports_condition("(display: flex)", &CTX));
    assert!(supports_condition("display: flex", &CTX));
    assert!(supports_condition("(display: flex !important)", &CTX));
    assert!(supports_condition("not (display: nope)", &CTX));
    assert!(supports_condition("(display: nope) or (color: red)", &CTX));
    assert!(!supports_condition("(display: flex) and (color: nope)", &CTX));
    assert!(!supports_condition("(display: flex) and (color: red) or (width: 1px)", &CTX));
    assert!(supports_condition("((display: flex))", &CTX));
    assert!(!supports_condition("(display: flex) and", &CTX));
    assert!(!supports_condition("foo(bar)", &CTX));
    assert!(supports_condition("not foo(bar)", &CTX));
    assert!(!supports_condition("display:flex)", &CTX));
}

#[test]
fn runtime_flags() {
    let ctx = Context {
        enabled: &on,
        ..CTX
    };
    let mut b = DeclarationBlock::new();
    assert!(b.set(PropertyId::Display, "inline grid-lanes", false, &ctx));
    assert_eq!(b.value(PropertyId::Display, &on), "inline-grid-lanes");
}

#[test]
fn font_size() {
    for v in [
        "xx-small", "x-small", "small", "medium", "large", "x-large", "xx-large", "xxx-large",
        "-webkit-xxx-large", "larger", "smaller", "math", "12px", "1.5em", "0px", "50%", "0%",
        "inherit",
    ] {
        valid("font-size", v, v);
    }
    valid("font-size", "MEDIUM", "medium");
    valid("font-size", "0", "0px");
    for v in ["-1px", "-5%", "12", "auto", "normal", "12px 1px", "red"] {
        invalid("font-size", v);
    }
}

#[test]
fn font_size_unitless_quirk() {
    let quirks = Context {
        quirks: true,
        ..CTX
    };
    let id = PropertyId::FontSize;
    let mut b = DeclarationBlock::new();
    assert!(b.set(id, "12", false, &quirks));
    assert_eq!(b.value(id, &off), "12px");
    assert!(!b.set(id, "-12", false, &quirks));
}

#[test]
fn supports_selector_function() {
    let s = |t: &str| supports_condition(t, &CTX);
    assert!(s("selector(a > b)"));
    assert!(s("selector(:is(a, b) c)"));
    assert!(s("selector(::before)"));
    assert!(s("selector(:state(x))"));
    assert!(s("selector(&)"));
    assert!(!s("selector(a, b)"));
    assert!(!s("selector(:is(a, :bogus))"));
    assert!(!s("selector(:is())"));
    assert!(!s("selector(:bogus)"));
    assert!(!s("selector()"));
    assert!(!s("selector(::-webkit-unknown-thing)"));
    assert!(s("selector(::-webkit-slider-thumb)"));
    assert!(s("not selector(:bogus)"));
    assert!(s("(selector(a)) and (selector(b))"));
}

/// `ConsumeLineHeight` (`css_parsing_utils.cc`): `normal`, число, длина или процент, всё
/// неотрицательное; число — до длины, поэтому `0` остаётся числом.
#[test]
fn line_height() {
    valid("line-height", "normal", "normal");
    valid("line-height", "NORMAL", "normal");
    valid("line-height", "1.5", "1.5");
    valid("line-height", "0", "0");
    valid("line-height", "+.5", "0.5");
    valid("line-height", "20px", "20px");
    valid("line-height", "0px", "0px");
    valid("line-height", "150%", "150%");
    valid("line-height", "1.2em", "1.2em");
    valid("line-height", "calc(1 + 1)", "calc(2)");
    valid("line-height", "calc(10px + 5%)", "calc(5% + 10px)");
    valid("line-height", "inherit", "inherit");
    // Диапазон `calc()` ограничивается при вычислении, а не при разборе.
    valid("line-height", "calc(-1)", "calc(-1)");
    for bad in [
        "-1", "-1px", "-10%", "", "auto", "none", "1 2", "normal normal", "1px 2px", "2deg",
        "1s", "1/2",
    ] {
        invalid("line-height", bad);
    }
    assert!(supports_property("line-height", "1.5", &CTX));
    assert!(supports_property("line-height", "normal", &CTX));
    assert!(supports_property("line-height", "10%", &CTX));
    assert!(!supports_property("line-height", "-1", &CTX));
    assert!(!supports_property("line-height", "auto", &CTX));
    assert!(supports_condition("(line-height: 1.5)", &CTX));
    assert!(!supports_condition("(line-height: -1px)", &CTX));
}

#[test]
fn declaration_list() {
    use untra_css::parse_declaration_list;
    let b = parse_declaration_list(
        "color: red; bogus: 1; width: 10px !important;; @x{a:b} line-height: 2; width: 5px; --v: a b",
        &CTX,
    );
    assert_eq!(b.css_text(&off), "color: red; line-height: 2; --v: a b; width: 10px !important;");
    assert_eq!(parse_declaration_list("", &CTX).css_text(&off), "");
    // Без вложенных правил `a{b:c} color: blue` — одно недопустимое объявление до `;`.
    assert_eq!(parse_declaration_list("a{b:c} color: blue; color: red", &CTX).css_text(&off), "color: red;");
    assert_eq!(
        parse_declaration_list("margin: 1px 2px", &CTX).css_text(&off),
        "margin: 1px 2px;"
    );
}

#[test]
fn z_index_and_two_value_shorthands() {
    valid("z-index", "auto", "auto");
    valid("z-index", "-3", "-3");
    valid("z-index", "10000000", "10000000");
    valid("z-index", "calc(1 + 2)", "calc(3)");
    for bad in ["1.5", "1px", "none", "1 2"] {
        invalid("z-index", bad);
    }
    valid("margin-block", "1px", "1px");
    valid("margin-block", "1px 1px", "1px");
    valid("margin-inline", "auto 2px", "auto 2px");
    valid("padding-block", "1px 2px", "1px 2px");
    valid("inset-inline", "0 auto", "0px auto");
    invalid("padding-inline", "auto");
    invalid("padding-block", "-1px");
    invalid("margin-block", "1px 2px 3px");
    valid("overflow", "hidden", "hidden");
    valid("overflow", "hidden auto", "hidden auto");
    valid("overflow", "scroll scroll", "scroll");
    invalid("overflow", "hidden none");
    let mut b = DeclarationBlock::new();
    assert!(b.set(
        PropertyId::from_name("margin-block").unwrap(),
        "1px 2px",
        false,
        &CTX
    ));
    assert_eq!(
        b.value(PropertyId::from_name("margin-block-start").unwrap(), &off),
        "1px"
    );
    assert_eq!(
        b.value(PropertyId::from_name("margin-block-end").unwrap(), &off),
        "2px"
    );
}

fn block(decls: &[(&str, &str)]) -> DeclarationBlock {
    let mut b = DeclarationBlock::new();
    for (p, v) in decls {
        assert!(
            b.set(PropertyId::from_name(p).expect(p), v, false, &CTX),
            "{p}: {v}"
        );
    }
    b
}

#[test]
fn font_longhands() {
    valid(
        "font-family",
        "Times New Roman, serif",
        "\"Times New Roman\", serif",
    );
    valid("font-family", "'Arial'", "Arial");
    valid("font-family", "\"serif\"", "\"serif\"");
    valid("font-family", "a  b", "\"a b\"");
    valid("font-family", "sans-serif", "sans-serif");
    for bad in [
        "",
        "a,",
        "serif b",
        "default",
        "a, inherit",
        "1px",
        "a, , b",
    ] {
        invalid("font-family", bad);
    }
    valid("font-weight", "bold", "bold");
    valid("font-weight", "500", "500");
    valid("font-weight", "calc(100 * 2)", "calc(200)");
    for bad in ["0", "1001", "-1", "100px", "bolder bold"] {
        invalid("font-weight", bad);
    }
    valid("font-stretch", "condensed", "condensed");
    valid("font-stretch", "50%", "50%");
    invalid("font-stretch", "-1%");
    valid("font-style", "italic", "italic");
    valid("font-style", "oblique", "oblique");
    valid("font-style", "oblique 10deg", "oblique 10deg");
    valid("font-style", "oblique 0deg", "oblique 0deg");
    for bad in ["oblique 91deg", "oblique 10", "italic 10deg"] {
        invalid("font-style", bad);
    }
}

#[test]
fn font_variant_longhands() {
    valid("font-variant-ligatures", "none", "none");
    valid(
        "font-variant-ligatures",
        "no-contextual common-ligatures",
        "no-contextual common-ligatures",
    );
    for bad in [
        "none common-ligatures",
        "common-ligatures no-common-ligatures",
        "small-caps",
    ] {
        invalid("font-variant-ligatures", bad);
    }
    valid(
        "font-variant-numeric",
        "slashed-zero lining-nums",
        "slashed-zero lining-nums",
    );
    invalid("font-variant-numeric", "lining-nums oldstyle-nums");
    valid(
        "font-variant-east-asian",
        "full-width ruby jis78",
        "jis78 full-width ruby",
    );
    invalid("font-variant-east-asian", "jis78 simplified");
    valid(
        "font-variant-alternates",
        "styleset(a, b) swash(c)",
        "styleset(a, b) swash(c)",
    );
    valid(
        "font-variant-alternates",
        "swash(c) historical-forms stylistic(s)",
        "stylistic(s) historical-forms swash(c)",
    );
    for bad in [
        "swash(a, b)",
        "swash(a) swash(b)",
        "swash()",
        "normal swash(a)",
    ] {
        invalid("font-variant-alternates", bad);
    }
    valid("font-variant", "small-caps", "small-caps");
    valid("font-variant", "none", "none");
    valid("font-variant", "normal", "normal");
    valid(
        "font-variant",
        "lining-nums small-caps common-ligatures",
        "common-ligatures small-caps lining-nums",
    );
    invalid("font-variant", "none small-caps");
    invalid("font-variant", "small-caps all-small-caps");
}

#[test]
fn font_shorthand() {
    valid(
        "font",
        "italic bold 12px/2 serif",
        "italic bold 12px / 2 serif",
    );
    valid(
        "font",
        "12px/normal Times New Roman",
        "12px \"Times New Roman\"",
    );
    valid(
        "font",
        "small-caps condensed 600 1em a, b",
        "small-caps 600 condensed 1em a, b",
    );
    valid("font", "normal normal normal normal 10px x", "10px x");
    valid("font", "oblique 10deg 10px x", "oblique 10deg 10px x");
    for bad in [
        "12px",
        "bold serif",
        "italic italic 12px x",
        "all-small-caps 12px x",
        "12px/ x",
    ] {
        invalid("font", bad);
    }
    let b = block(&[("font", "bold 12px serif")]);
    assert_eq!(b.value(PropertyId::FontWeight, &off), "bold");
    assert_eq!(b.value(PropertyId::FontVariantLigatures, &off), "normal");
    assert_eq!(b.value(PropertyId::LineHeight, &off), "normal");
    assert_eq!(b.css_text(&off), "font: bold 12px serif;");
    let b = block(&[("font", "12px serif"), ("font-variant-numeric", "ordinal")]);
    assert_eq!(b.value(PropertyId::Font, &off), "");
    let b = block(&[("font", "12px serif"), ("font-stretch", "62.5%")]);
    assert_eq!(b.value(PropertyId::Font, &off), "extra-condensed 12px serif");
    let b = block(&[("font", "12px serif"), ("font-stretch", "60%")]);
    assert_eq!(b.value(PropertyId::Font, &off), "");
    let b = block(&[
        ("font", "12px serif"),
        ("font-variant-caps", "all-small-caps"),
    ]);
    assert_eq!(b.value(PropertyId::Font, &off), "");
    // Без font-size и quirks число без единиц недопустимо.
    invalid("font", "12 serif");
    assert!(supports_property("font", "bold 12px serif", &CTX));
    assert!(!supports_property("font", "bold serif", &CTX));
    assert!(supports_condition("(font-variant: small-caps)", &CTX));
}

/// Longhands включённых признаков (`font-size-adjust`, `font-language-override`) обязательны
/// для `font`; выключенных — пропускаются.
#[test]
fn font_shorthand_runtime_flags() {
    let ctx = Context {
        enabled: &on,
        ..CTX
    };
    let mut b = DeclarationBlock::new();
    assert!(b.set(PropertyId::Font, "12px serif", false, &ctx));
    assert_eq!(b.value(PropertyId::FontSizeAdjust, &on), "none");
    assert_eq!(b.value(PropertyId::Font, &on), "12px serif");
    assert_eq!(b.css_text(&on), "font: 12px serif;");
    b.remove(PropertyId::FontSizeAdjust);
    assert_eq!(b.value(PropertyId::Font, &on), "");
    assert_eq!(b.value(PropertyId::Font, &off), "12px serif");
    assert!(!b.css_text(&on).starts_with("font:"));
}

#[test]
fn grid_tracks() {
    valid("grid-template-columns", "none", "none");
    valid("grid-template-columns", "10px 1fr auto", "10px 1fr auto");
    valid(
        "grid-template-columns",
        "[a] 10px [b c] 20%",
        "[a] 10px [b c] 20%",
    );
    valid("grid-template-columns", "[] 10px", "10px");
    valid(
        "grid-template-columns",
        "repeat(2, 10px [a] 1fr)",
        "repeat(2, 10px [a] 1fr)",
    );
    valid(
        "grid-template-columns",
        "repeat(auto-fill, minmax(10px, 1fr)) 5px",
        "repeat(auto-fill, minmax(10px, 1fr)) 5px",
    );
    valid(
        "grid-template-columns",
        "fit-content(10%)",
        "fit-content(10%)",
    );
    valid(
        "grid-template-rows",
        "minmax(min-content, 2fr)",
        "minmax(min-content, 2fr)",
    );
    valid(
        "grid-template-rows",
        "subgrid [a] [] repeat(2, [b])",
        "subgrid [a] [] repeat(2, [b])",
    );
    for bad in [
        "repeat(auto-fill, 1fr)",
        "repeat(auto-fill, 1px) repeat(auto-fit, 1px)",
        "repeat(0, 1px)",
        "minmax(1fr, 1px)",
        "-1px",
        "-1fr",
        "[auto] 1px",
        "none 1px",
        "fit-content(auto)",
        "subgrid 1px",
    ] {
        invalid("grid-template-columns", bad);
    }
    valid("grid-auto-rows", "10px 1fr", "10px 1fr");
    valid("grid-auto-columns", "auto", "auto");
    invalid("grid-auto-rows", "none");
    invalid("grid-auto-rows", "[a] 1px");
    valid("grid-auto-flow", "row", "row");
    valid("grid-auto-flow", "dense column", "column dense");
    valid("grid-auto-flow", "dense", "dense");
    invalid("grid-auto-flow", "row column");
}

#[test]
fn grid_areas() {
    valid("grid-template-areas", "none", "none");
    valid("grid-template-areas", "\"a  b\" \"c .\"", "\"a b\" \"c .\"");
    valid("grid-template-areas", "\"a a\" \"a a\"", "\"a a\" \"a a\"");
    valid("grid-template-areas", "\"a...b\"", "\"a . b\"");
    for bad in [
        "\"a b\" \"a\"",
        "\"a b a\"",
        "\"a b\" \"b a\"",
        "\"\"",
        "a",
        "\"a\" none",
    ] {
        invalid("grid-template-areas", bad);
    }
}

#[test]
fn grid_lines() {
    valid("grid-row-start", "auto", "auto");
    valid("grid-row-start", "3", "3");
    valid("grid-row-start", "a 2", "2 a");
    valid("grid-row-start", "span a 2", "span 2 a");
    valid("grid-row-start", "span a", "span a");
    for bad in [
        "0",
        "span 0",
        "span -1",
        "span",
        "auto auto",
        "a b",
        "span 1 span",
        "2 3",
    ] {
        invalid("grid-row-start", bad);
    }
    valid("grid-row", "1 / 3", "1 / 3");
    valid("grid-row", "a", "a");
    valid("grid-row", "a / a", "a");
    valid("grid-row", "span 2 / auto", "span 2");
    valid("grid-column", "a / auto", "a / auto");
    invalid("grid-row", "1 / 2 / 3");
    let b = block(&[("grid-row", "a")]);
    assert_eq!(b.value(PropertyId::GridRowEnd, &off), "a");
    let b = block(&[("grid-row", "2")]);
    assert_eq!(b.value(PropertyId::GridRowEnd, &off), "auto");
    valid("grid-area", "a", "a");
    valid("grid-area", "1 / 2", "1 / 2");
    valid("grid-area", "a / b / c / d", "a / b / c / d");
    valid(
        "grid-area",
        "auto / auto / auto / 3",
        "auto / auto / auto / 3",
    );
    invalid("grid-area", "1 / 2 / 3 / 4 / 5");
    let b = block(&[("grid-area", "x / 2")]);
    assert_eq!(b.value(PropertyId::GridRowEnd, &off), "x");
    assert_eq!(b.value(PropertyId::GridColumnEnd, &off), "auto");
}

#[test]
fn grid_template_and_grid() {
    valid("grid-template", "none", "none");
    valid("grid-template", "10px / 20px", "10px / 20px");
    valid(
        "grid-template",
        "\"a\" 10px \"b\" / 1fr",
        "\"a\" 10px \"b\" / 1fr",
    );
    valid(
        "grid-template",
        "[x] \"a\" 10px [y] [z] \"b\"",
        "[x] \"a\" 10px [y z] \"b\"",
    );
    invalid("grid-template", "\"a\" / repeat(2, 1px)");
    invalid("grid-template", "\"a\" repeat(2, 1px)");
    invalid("grid-template", "10px");
    let b = block(&[("grid-template", "\"a b\" / 1px")]);
    assert_eq!(b.value(PropertyId::GridTemplateRows, &off), "auto");
    assert_eq!(b.value(PropertyId::GridTemplateAreas, &off), "\"a b\"");
    let b = block(&[
        ("grid-template", "repeat(2, 1px) / 1px"),
        ("grid-template-areas", "\"a\" \"b\""),
    ]);
    assert_eq!(b.value(PropertyId::GridTemplate, &off), "");

    valid("grid", "none", "none");
    valid("grid", "10px / 20px", "10px / 20px");
    valid("grid", "auto-flow / 10px", "none / 10px");
    valid("grid", "auto-flow dense / 10px", "auto-flow dense / 10px");
    valid(
        "grid",
        "auto-flow dense 5px / 10px",
        "auto-flow dense 5px / 10px",
    );
    valid(
        "grid",
        "10px / dense auto-flow 5px",
        "10px / auto-flow dense 5px",
    );
    invalid("grid", "auto-flow / auto-flow");
    invalid("grid", "auto-flow");
    let b = block(&[("grid", "10px / auto-flow")]);
    assert_eq!(b.value(PropertyId::GridAutoFlow, &off), "column");
    assert_eq!(b.value(PropertyId::GridAutoRows, &off), "auto");
    assert_eq!(b.value(PropertyId::GridTemplateColumns, &off), "none");
    let b = block(&[("grid", "1px / 2px"), ("grid-auto-flow", "column")]);
    assert_eq!(b.value(PropertyId::Grid, &off), "");
}

#[test]
fn gaps_and_place() {
    valid("gap", "1px", "1px");
    valid("gap", "1px 2%", "1px 2%");
    valid("gap", "normal 1px", "normal 1px");
    invalid("gap", "-1px");
    valid("row-gap", "normal", "normal");
    valid("place-content", "center", "center");
    valid("place-content", "baseline", "baseline start");
    invalid("place-content", "last baseline");
    valid("place-content", "start end", "start end");
    valid("place-content", "space-between left", "space-between left");
    invalid("place-content", "left");
    invalid("place-content", "center baseline");
    valid("place-items", "center", "center");
    valid("place-items", "baseline legacy", "baseline legacy");
    invalid("place-items", "auto");
    valid("place-self", "auto center", "auto center");
    valid("place-self", "start", "start");
    invalid("place-self", "left");
    let b = block(&[("place-self", "end")]);
    assert_eq!(b.value(PropertyId::JustifySelf, &off), "end");
}

#[test]
fn white_space_shorthand() {
    valid("white-space", "pre", "pre");
    valid("white-space", "normal", "normal");
    valid("white-space", "pre-wrap", "pre-wrap");
    valid("white-space", "pre-line", "pre-line");
    valid("white-space", "nowrap", "nowrap");
    valid("white-space", "break-spaces", "break-spaces");
    valid("white-space", "collapse nowrap", "nowrap");
    valid("white-space", "nowrap collapse", "nowrap");
    valid("white-space", "preserve nowrap", "pre");
    valid("white-space", "preserve wrap", "pre-wrap");
    valid("white-space", "preserve-breaks", "pre-line");
    valid("white-space", "preserve-breaks nowrap", "preserve-breaks nowrap");
    valid("white-space", "break-spaces nowrap", "break-spaces nowrap");
    valid("white-space", "wrap", "normal");
    valid("white-space", "preserve", "pre-wrap");
    invalid("white-space", "pre nowrap");
    invalid("white-space", "foo");
    invalid("white-space", "preserve preserve");
    let id = PropertyId::from_name("white-space").unwrap();
    let mut b = DeclarationBlock::new();
    assert!(b.set(id, "pre", true, &CTX));
    assert_eq!(b.css_text(&off), "white-space: pre !important;");
}

#[test]
fn content_baseline_and_anchor_center_items() {
    // Сверено с Chrome 157: у `align-content` только `first baseline`.
    invalid("place-content", "last baseline");
    invalid("align-content", "last baseline");
    valid("place-content", "first baseline", "baseline start");
    // `DisableAnchorCenterOnAlignJustifyItems` (stable): в `*-items` нет `anchor-center`.
    let ctx = Context { enabled: &on, ua_sheet: false, quirks: false };
    let id = PropertyId::from_name("align-items").unwrap();
    let mut b = DeclarationBlock::new();
    assert!(!b.set(id, "anchor-center", false, &ctx));
    let id = PropertyId::from_name("align-self").unwrap();
    assert!(b.set(id, "anchor-center", false, &ctx));
}

#[test]
fn anchor_queries() {
    // Ожидания сверены с Chrome 157.
    valid("top", "anchor(BOTTOM)", "anchor(bottom)");
    valid("top", "ANCHOR(--A Bottom)", "anchor(--A bottom)");
    valid("top", "anchor(bottom --a)", "anchor(--a bottom)");
    valid("top", "anchor(--a bottom, 10px)", "anchor(--a bottom, 10px)");
    valid("top", "anchor(bottom, calc(1px + 2px))", "anchor(bottom, calc(3px))");
    valid("top", "anchor(bottom, 0)", "anchor(bottom, 0px)");
    valid("top", "anchor(-10%)", "anchor(-10%)");
    valid("top", "anchor(--a top, anchor(--b bottom))", "anchor(--a top, anchor(--b bottom))");
    valid("top", "calc(anchor(bottom) + 10px)", "calc(10px + anchor(bottom))");
    valid("top", "calc(anchor(bottom) / 2)", "calc(0.5 * anchor(bottom))");
    valid("top", "calc(anchor(bottom) * 2 + anchor(top))", "calc((2 * anchor(bottom)) + anchor(top))");
    valid("top", "min(anchor(bottom), 10px)", "min(anchor(bottom), 10px)");
    valid("top", "anchor-size(--a self-block, 10px)", "anchor-size(--a self-block, 10px)");
    valid("top", "anchor-size()", "anchor-size()");
    valid("top", "anchor-size(--a)", "anchor-size(--a)");
    valid("inset", "anchor(top) 10px anchor(bottom) 1px", "anchor(top) 10px anchor(bottom) 1px");
    valid("width", "calc(anchor-size(height) * 2)", "calc(2 * anchor-size(height))");
    valid("margin", "anchor-size(width) 1px", "anchor-size(width) 1px");
    valid("top", "anchor-size(10PX)", "anchor-size(10px)");
    valid("top", "anchor-size(calc(1px + 2px))", "anchor-size(calc(3px))");
    valid("width", "calc(anchor-size(10px) + 1px)", "calc(1px + anchor-size(10px))");
    invalid("top", "anchor-size(--a 10px)");
    invalid("top", "anchor-size(5)");
    valid("top", "anchor(calc(10%))", "anchor(calc(10%))");
    valid("top", "anchor(calc(10% * 2) --a)", "anchor(--a calc(20%))");
    valid("top", "anchor(min(10%, 20%), 5px)", "anchor(min(10%, 20%), 5px)");
    invalid("top", "anchor(calc(10px))");
    invalid("top", "anchor(calc(10%) top)");
    invalid("top", "anchor(--a)");
    invalid("top", "anchor()");
    invalid("top", "anchor(bottom, )");
    invalid("top", "anchor(bottom 10px)");
    invalid("top", "anchor(top left)");
    invalid("top", "anchor(calc(10% + 5px))");
    invalid("top", "anchor-size(top)");
    invalid("top", "anchor(auto bottom)");
    invalid("top", "calc(anchor(bottom) * anchor(top))");
    invalid("width", "anchor(bottom)");
    invalid("margin-top", "anchor(bottom)");
    invalid("padding-top", "anchor-size(width)");
    invalid("color", "anchor(top)");
}

#[test]
fn deep_nesting_is_rejected_not_fatal() {
    let deep = |open: &str, n: usize| open.repeat(n);
    // Переполнение стека раньше роняло процесс.
    let mut b = DeclarationBlock::new();
    let _ = b.set_custom("--x", &deep("(", 1_000_000), false, &CTX);
    assert!(!supports_condition(&deep("(", 100_000), &CTX));
    assert!(!supports_condition(&format!("selector({})", deep(":is(", 100_000)), &CTX));
    // Неверный вложенный color-mix разбирался за 2^d.
    let t = std::time::Instant::now();
    let nested = format!("{}red{}", "color-mix(in srgb, ".repeat(60), ", blue)".repeat(60));
    let id = PropertyId::from_name("color").unwrap();
    let mut b = DeclarationBlock::new();
    let _ = b.set(id, &format!("{nested} x"), false, &CTX);
    let bad = format!("{}x", "color-mix(in srgb, ".repeat(60));
    assert!(!b.set(id, &bad, false, &CTX));
    assert!(t.elapsed().as_secs() < 5);
}

#[test]
fn outline_and_column_rule() {
    valid("outline-width", "thick", "thick");
    valid("outline-width", "2PX", "2px");
    invalid("outline-width", "-1px");
    invalid("outline-width", "5");
    valid("outline-offset", "-3px", "-3px");
    invalid("outline-offset", "10%");
    valid("outline-style", "auto", "auto");
    invalid("outline-style", "hidden");
    valid("column-rule-width", "thin", "thin");
    invalid("column-rule-width", "-2px");
    valid("column-rule-width", "1px, 2px", "1px, 2px");
    valid("column-rule-width", "repeat(2, 1px, 3px), 4px", "repeat(2, 1px, 3px), 4px");
    valid("column-rule-width", "repeat(auto, 1px)", "repeat(auto, 1px)");
    invalid("column-rule-width", "repeat(auto, 1px), repeat(auto, 2px)");
    invalid("column-rule-width", "repeat(0, 1px)");
    valid("column-rule-style", "dashed", "dashed");
    invalid("column-rule-style", "auto");

    let mut b = DeclarationBlock::new();
    let id = PropertyId::from_name("outline").unwrap();
    assert!(b.set(id, "1px solid red", false, &CTX));
    assert_eq!(b.value(PropertyId::from_name("outline-style").unwrap(), &off), "solid");
    assert_eq!(b.value(PropertyId::from_name("outline-width").unwrap(), &off), "1px");
    assert_eq!(b.value(id, &off), "red solid 1px");
    assert!(!b.set(id, "1px 2px", false, &CTX));

    let id = PropertyId::from_name("column-rule").unwrap();
    assert!(b.set(id, "2px dotted blue", false, &CTX));
    assert_eq!(b.value(id, &off), "2px dotted blue");
    assert!(b.set(id, "solid", false, &CTX));
    assert_eq!(b.value(id, &off), "solid");
    assert_eq!(b.value(PropertyId::from_name("column-rule-width").unwrap(), &off), "medium");
    assert!(b.set(id, "none", false, &CTX));
    assert_eq!(b.value(id, &off), "medium");
    assert!(b.set(id, "1px red, repeat(auto, 2px dashed)", false, &CTX));
    assert_eq!(b.value(id, &off), "1px red, repeat(auto, 2px dashed)");
    assert!(!b.set(id, "1px 2px", false, &CTX));
}

#[test]
fn revert_rule_needs_flag() {
    fn flag(f: &str) -> bool {
        f == "CSSRevertRule"
    }
    let ctx = Context { enabled: &flag, ua_sheet: false, quirks: false };
    let id = PropertyId::from_name("color").unwrap();
    let mut b = DeclarationBlock::new();
    assert!(b.set(id, "revert-rule", false, &ctx));
    assert_eq!(b.value(id, &off), "revert-rule");
    invalid("color", "revert-rule");
}

#[test]
fn accent_color_keyword_needs_flag() {
    invalid("color", "AccentColor");
    invalid("color", "accentcolortext");
    fn flag(f: &str) -> bool {
        f == "CSSAccentColorKeyword"
    }
    let ctx = Context { enabled: &flag, ua_sheet: false, quirks: false };
    let id = PropertyId::from_name("color").unwrap();
    let mut b = DeclarationBlock::new();
    assert!(b.set(id, "AccentColor", false, &ctx));
    assert_eq!(b.value(id, &off), "accentcolor");
}

#[test]
fn partial_outline_keeps_initial() {
    let mut b = DeclarationBlock::new();
    let id = PropertyId::from_name("outline").unwrap();
    assert!(b.set(id, "1px", false, &CTX));
    assert_eq!(b.value(id, &off), "1px");
    assert_eq!(b.value(PropertyId::from_name("outline-color").unwrap(), &off), "initial");
    assert_eq!(b.value(PropertyId::from_name("outline-style").unwrap(), &off), "initial");
    assert!(b.set(id, "solid", false, &CTX));
    assert_eq!(b.value(id, &off), "solid");
    // `column-rule` заполняет пропущенное начальными значениями свойств.
    let id = PropertyId::from_name("column-rule").unwrap();
    assert!(b.set(id, "2px", false, &CTX));
    assert_eq!(b.value(PropertyId::from_name("column-rule-style").unwrap(), &off), "none");
    assert_eq!(b.value(id, &off), "2px");
}

#[test]
fn revert_rule_is_custom_ident_without_flag() {
    valid("grid-row", "revert-rule", "revert-rule");
    valid("font-family", "revert-rule", "revert-rule");
    invalid("grid-row", "default");
}

#[test]
fn table_and_text_props() {
    valid("vertical-align", "middle", "middle");
    valid("vertical-align", "-webkit-baseline-middle", "-webkit-baseline-middle");
    valid("vertical-align", "-5px", "-5px");
    valid("vertical-align", "10%", "10%");
    valid("vertical-align", "0", "0px");
    valid("vertical-align", "top", "top");
    invalid("vertical-align", "left");
    invalid("vertical-align", "5");
    invalid("vertical-align", "middle 5px");

    valid("aspect-ratio", "auto", "auto");
    valid("aspect-ratio", "16/9", "16 / 9");
    valid("aspect-ratio", "2", "2 / 1");
    valid("aspect-ratio", "1.5 / 2", "1.5 / 2");
    valid("aspect-ratio", "auto 4/3", "auto 4 / 3");
    valid("aspect-ratio", "4/3 auto", "auto 4 / 3");
    invalid("aspect-ratio", "-1");
    invalid("aspect-ratio", "1 / -2");
    invalid("aspect-ratio", "auto auto");
    invalid("aspect-ratio", "1 /");
    invalid("aspect-ratio", "none");

    valid("background-image", "none", "none");
    valid("background-image", "url(a.png)", "url(\"a.png\")");
    valid("background-image", "url('a b.png'), none", "url(\"a b.png\"), none");
    invalid("background-image", "url(a.png) none x");
    invalid("background-image", "red");
    invalid("background-image", "none,");

    valid("list-style-type", "square", "square");
    valid("list-style-type", "none", "none");
    valid("list-style-type", "DECIMAL", "decimal");
    valid("list-style-type", "Foo", "Foo");
    valid("list-style-type", "\"-\"", "\"-\"");
    invalid("list-style-type", "default");
    invalid("list-style-type", "1");
    invalid("list-style-type", "disc disc");

    valid("-webkit-locale", "auto", "auto");
    valid("-webkit-locale", "'en'", "\"en\"");
    invalid("-webkit-locale", "en");

    valid("-webkit-user-modify", "read-write", "read-write");
    valid("-webkit-user-modify", "read-write-plaintext-only", "read-write-plaintext-only");
    invalid("-webkit-user-modify", "auto");
    valid("-webkit-user-drag", "element", "element");
    invalid("-webkit-user-drag", "all");
    valid("-webkit-line-break", "after-white-space", "after-white-space");
    invalid("-webkit-line-break", "anywhere");

    valid("-webkit-border-horizontal-spacing", "2px", "2px");
    valid("-webkit-border-vertical-spacing", "0", "0px");
    invalid("-webkit-border-vertical-spacing", "-1px");
    invalid("-webkit-border-horizontal-spacing", "5%");
    invalid("-webkit-border-horizontal-spacing", "3");
    valid("-webkit-border-horizontal-spacing", "inherit", "inherit");
}

/// `opacity`: `ConsumeAlphaValue` — число или процент (процент-литерал сразу числом), без
/// зажима на разборе; `calc()` как у чисел и процентов.
#[test]
fn opacity() {
    valid("opacity", "0.5", "0.5");
    valid("opacity", "50%", "0.5");
    valid("opacity", "2", "2");
    valid("opacity", "-1", "-1");
    valid("opacity", "150%", "1.5");
    valid("opacity", "calc(1 / 4)", "calc(0.25)");
    valid("opacity", "calc(50%)", "calc(50%)");
    invalid("opacity", "1px");
    invalid("opacity", "auto");
    invalid("opacity", "calc(1px)");
}

/// `kQuirkyEms` (`__qem`): `ConsumeLength` принимает только в листе UA; вывод — `em`
/// (`UnitTypeToString`); в `calc()` не поддержан (`CSSMathExpressionNode` `IsSupported`).
#[test]
fn quirky_ems() {
    use untra_css::{Unit, Value};
    let ua = Context {
        enabled: &off,
        ua_sheet: true,
        quirks: false,
    };
    for (text, n) in [("1__qem", 1.0), ("0.67__QEM", 0.67), ("-2__qem", -2.0)] {
        let mut b = DeclarationBlock::new();
        assert!(b.set(PropertyId::MarginBlockStart, text, false, &ua), "{text}");
        let d = b.declarations().next().unwrap();
        assert_eq!(d.value, Value::Numeric(n, Unit::QUIRKY_EMS), "{text}");
        assert_eq!(b.value(PropertyId::MarginBlockStart, &off), format!("{}em", format_number(n)));
    }
    let mut b = DeclarationBlock::new();
    assert!(!b.set(PropertyId::MarginTop, "calc(1__qem)", false, &ua));
    assert!(!b.set(PropertyId::MarginTop, "1_qem", false, &ua));
    invalid("margin-block-start", "1__qem");
    invalid("margin", "1__qem");
}

/// Системные шрифты (`CSSPendingSystemFontValue`). Ожидания — Chrome 157.0.8103.78 linux-x64,
/// `element.style` в `--headless --dump-dom`.
#[test]
fn system_fonts() {
    let get = |b: &DeclarationBlock, p: &str| b.value(PropertyId::from_name(p).unwrap(), &on);
    let font = PropertyId::from_name("font").unwrap();
    let ctx = Context { enabled: &on, ua_sheet: false, quirks: false };
    let mut b = DeclarationBlock::new();
    assert!(b.set(font, "CAPTION", false, &ctx));
    assert_eq!(get(&b, "font"), "caption");
    assert_eq!(get(&b, "font-size"), "");
    assert_eq!(get(&b, "font-family"), "");
    assert_eq!(b.css_text(&on), "font: caption;");
    assert_eq!(b.declarations().count(), 19);
    assert!(b.set(PropertyId::from_name("font-size").unwrap(), "10px", false, &ctx));
    assert_eq!(get(&b, "font"), "");
    assert_eq!(
        b.css_text(&on),
        "font-style: ; font-variant: normal; font-weight: ; font-stretch: ; font-size: 10px; \
         line-height: ; font-family: ; font-optical-sizing: ; font-size-adjust: ; font-kerning: ; \
         font-feature-settings: ; font-variation-settings: ; font-language-override: ;"
    );
    for v in ["-webkit-mini-control", "-webkit-small-control", "-webkit-control", "status-bar"] {
        valid("font", v, v);
    }
    invalid("font", "menu 10px");
    invalid("font", "italic menu");
    invalid("font-size", "menu");
}

/// `content`, `quotes`, `counter-*`: ожидания — `style.setProperty`/`getPropertyValue` Chrome
/// 157.0.8103.78 linux-x64 (`--headless --dump-dom`).
#[test]
fn generated_content() {
    for (v, want) in [
        ("\"a\" \"b\"", "\"a\" \"b\""),
        ("none", "none"),
        ("normal", "normal"),
        (
            "open-quote \"a\" close-quote",
            "open-quote \"a\" close-quote",
        ),
        ("counter(a)", "counter(a)"),
        ("counter(a,disc)", "counter(a, disc)"),
        ("counter(a,decimal)", "counter(a)"),
        ("counter(A, DISC)", "counter(A, disc)"),
        ("counter(none)", "counter(none)"),
        ("counter(a,none)", "counter(a, none)"),
        ("counters(a,\"x\")", "counters(a, \"x\")"),
        ("counters(a,\"x\",decimal)", "counters(a, \"x\")"),
        ("\"a\" / \"b\"", "\"a\" / \"b\""),
        ("\"a\" / \"b\" \"c\"", "\"a\" / \"b\" \"c\""),
        ("\"a\" / counter(x)", "\"a\" / counter(x)"),
        ("url(x.png) \"a\"", "url(\"x.png\") \"a\""),
        ("linear-gradient(red,blue)", "linear-gradient(red, blue)"),
        (
            "-webkit-image-set(url(a.png) 1x)",
            "image-set(url(\"a.png\") 1x)",
        ),
        ("ATTR(x)", "ATTR(x)"),
        ("attr( X )", "attr( X )"),
        ("attr(x,\"y\")", "attr(x,\"y\")"),
        ("attr(x string)", "attr(x string)"),
        ("attr(x, )", "attr(x, )"),
        ("counter(a) / attr(x)", "counter(a) / attr(x)"),
        ("\"a\" var(--q)", "\"a\" var(--q)"),
    ] {
        valid("content", v, want);
    }
    for v in [
        "counters(a,none)",
        "\"a\" /",
        "none / \"a\"",
        "normal / \"x\"",
        "a",
        "\"a\" none",
        "counter(a,\"s\")",
        "element(x)",
    ] {
        invalid("content", v);
    }
    for v in ["auto", "none", "\"a\" \"b\"", "\"a\" \"b\" \"c\" \"d\""] {
        valid("quotes", v, v);
    }
    for v in ["\"a\"", "\"a\" \"b\" \"c\"", "normal", "match-parent"] {
        invalid("quotes", v);
    }
    for (p, default) in [
        ("counter-reset", 0),
        ("counter-increment", 1),
        ("counter-set", 0),
    ] {
        valid(p, "a", &format!("a {default}"));
        valid(p, "a 2 b", &format!("a 2 b {default}"));
        valid(p, "A b 0", &format!("A {default} b 0"));
        valid(p, "a calc(1 + 1)", "a calc(2)");
        valid(p, "none", "none");
        for v in [
            "a none",
            "a 1.5",
            "reversed(a)",
            "reversed(a) 3",
            "inherit a",
        ] {
            invalid(p, v);
        }
    }
}

/// `list-style`, `list-style-image`: ожидания сняты как у `generated_content`.
#[test]
fn list_style() {
    for (v, want, longhands) in [
        ("none", "none", ["initial", "initial", "none"]),
        ("none none", "none none", ["initial", "none", "none"]),
        ("inside", "inside", ["inside", "initial", "initial"]),
        ("none inside", "inside none", ["inside", "initial", "none"]),
        (
            "square inside url(a.png)",
            "inside url(\"a.png\") square",
            ["inside", "url(\"a.png\")", "square"],
        ),
        ("none square", "none square", ["initial", "none", "square"]),
        ("none url(a.png)", "url(\"a.png\") none", ["initial", "url(\"a.png\")", "none"]),
        ("inside inside", "inside inside", ["inside", "initial", "inside"]),
        ("DISC none inside", "inside none disc", ["inside", "none", "disc"]),
        ("initial", "initial", ["initial", "initial", "initial"]),
        ("var(--x)", "var(--x)", ["", "", ""]),
    ] {
        let mut b = DeclarationBlock::new();
        let get = |b: &DeclarationBlock, p: &str| b.value(PropertyId::from_name(p).unwrap(), &off);
        assert!(b.set(PropertyId::from_name("list-style").unwrap(), v, false, &CTX), "{v}");
        assert_eq!(get(&b, "list-style"), want, "{v}");
        let got = ["list-style-position", "list-style-image", "list-style-type"].map(|p| get(&b, p));
        assert_eq!(got, longhands, "{v}");
    }
    for v in ["none none none", "none disc url(a.png)", "none disc none", "foo bar"] {
        invalid("list-style", v);
    }
    valid("list-style-image", "none", "none");
    valid("list-style-image", "linear-gradient(red,blue)", "linear-gradient(red, blue)");
    invalid("list-style-image", "a");
    invalid("list-style-image", "none none");
}

/// WPT `css/css-overflow/parsing/scrollbar-gutter-{valid,invalid}.html`.
#[test]
fn scrollbar_gutter() {
    valid("scrollbar-gutter", "auto", "auto");
    valid("scrollbar-gutter", "stable", "stable");
    valid("scrollbar-gutter", "stable both-edges", "stable both-edges");
    valid("scrollbar-gutter", "both-edges stable", "stable both-edges");
    for v in [
        "auto both", "force auto", "auto always", "always stable", "force", "both", "force both", "",
        "0", "1px", "3em", "1 2 3", "none", "red", "stable both", "stable force",
        "stable both force", "always", "always both", "always force", "always both force",
        "auto stable", "auto both-edges", "both-edges", "both-edges auto", "stable auto",
    ] {
        invalid("scrollbar-gutter", v);
    }
}

/// WPT `css/css-scrollbars/parsing/scrollbar-color-{valid,invalid}.html`.
#[test]
fn scrollbar_color() {
    let ser = |v: &str| ser_on("scrollbar-color", v);
    for (v, want) in [
        ("auto", "auto"),
        ("red blue", "red blue"),
        ("currentcolor #0f0", "currentcolor rgb(0, 255, 0)"),
        ("light-dark(red, lime) canvas", "light-dark(red, lime) canvas"),
    ] {
        assert_eq!(ser(v).as_deref(), Some(want), "{v}");
    }
    for v in ["", "red", "auto red", "red auto", "auto auto", "red blue green", "1px red", "none"] {
        assert_eq!(ser(v), None, "{v}");
    }
}

/// `CSSParserFastPaths`: `-internal-textarea-auto` — только в листе UA, `auto` — с флагом
/// `CSSResizeAuto`.
#[test]
fn resize() {
    for v in ["none", "both", "horizontal", "vertical", "block", "inline"] {
        valid("resize", v, v);
    }
    for v in ["-internal-textarea-auto", "both both", "1px", ""] {
        invalid("resize", v);
        assert_eq!(ser_on("resize", v), None, "{v}");
    }
    invalid("resize", "auto");
    assert_eq!(ser_on("resize", "auto").as_deref(), Some("auto"));
}

#[test]
fn multicol_longhands() {
    valid("column-count", "auto", "auto");
    valid("column-count", "3", "3");
    valid("column-count", "calc(1 + 1)", "calc(2)");
    for v in ["0", "-1", "1.5", "2px", "none", "1 2"] {
        invalid("column-count", v);
    }
    valid("column-width", "auto", "auto");
    valid("column-width", "150px", "150px");
    valid("column-width", "0", "0px");
    valid("column-width", "2em", "2em");
    for v in ["-1px", "10%", "3", "normal"] {
        invalid("column-width", v);
    }
    for p in ["orphans", "widows"] {
        valid(p, "2", "2");
        for v in ["0", "-1", "auto", "1.5", "2px"] {
            invalid(p, v);
        }
    }
    valid("column-fill", "balance", "balance");
    valid("column-fill", "auto", "auto");
    valid("column-span", "all", "all");
    valid("column-span", "none", "none");
    invalid("column-span", "2");
    valid("break-inside", "avoid", "avoid");
    valid("break-before", "column", "column");
    valid("break-after", "avoid-column", "avoid-column");
}

#[test]
fn columns_shorthand() {
    valid("columns", "auto", "auto");
    valid("columns", "auto auto", "auto");
    valid("columns", "3", "3");
    valid("columns", "100px", "100px");
    valid("columns", "3 100px", "100px 3");
    valid("columns", "100px 3", "100px 3");
    valid("columns", "auto 3", "3");
    valid("columns", "100px auto", "100px");
    valid("columns", "3 / 10px", "3 / 10px");
    valid("columns", "auto / 10px", "auto / 10px");
    valid("columns", "2 100px/auto", "100px 2");
    valid("columns", "100px / 0", "100px / 0px");
    for v in ["3 /", "3 / 2", "3 / -1px", "3 / 10%", "/ 10px", "3 / 1px 2px"] {
        invalid("columns", v);
    }
    // Все четыре longhands: высота и перенос сбрасываются в `auto`.
    let id = PropertyId::from_name("columns").unwrap();
    let mut b = DeclarationBlock::new();
    assert!(b.set(id, "3", false, &CTX));
    for (l, v) in [("column-width", "auto"), ("column-count", "3"), ("column-height", "auto"), ("column-wrap", "auto")] {
        assert_eq!(b.value(PropertyId::from_name(l).unwrap(), &off), v, "{l}");
    }
    valid("column-height", "auto", "auto");
    valid("column-height", "20px", "20px");
    invalid("column-height", "-1px");
    invalid("column-height", "10%");
    valid("column-wrap", "nowrap", "nowrap");
    valid("column-wrap", "wrap", "wrap");
    invalid("column-wrap", "balance");
    for v in ["", "3 4", "1px 2px", "-1px", "3 auto 4", "none"] {
        invalid("columns", v);
    }
}

// `ConsumeBorderImage*` и `ConsumeGapDecorationPropertyList`; ответы Chrome 157.
#[test]
fn border_image_and_row_rule() {
    valid("border-image-repeat", "round round", "round");
    valid("border-image-repeat", "round space", "round space");
    invalid("border-image-repeat", "round space round");
    valid("border-image-slice", "fill 1 2% 1 2%", "1 2% fill");
    valid("border-image-slice", "1 2 3 4 fill", "1 2 3 4 fill");
    valid("border-image-slice", "calc(-1)", "calc(-1)");
    invalid("border-image-slice", "fill 1 fill");
    invalid("border-image-slice", "1px");
    invalid("border-image-slice", "-1");
    valid("border-image-width", "1 1px auto 5%", "1 1px auto 5%");
    valid("border-image-width", "1 2 3 2", "1 2 3");
    invalid("border-image-width", "-1px");
    invalid("border-image-width", "1 2 3 4 5");
    valid("border-image-outset", "1 2px 1", "1 2px");
    invalid("border-image-outset", "5%");
    invalid("border-image-outset", "auto");
    valid("row-rule-width", "1px, 2px", "1px, 2px");
    valid("row-rule-width", "repeat(2, 1px)", "repeat(2, 1px)");
    invalid("row-rule-width", "-1px");
    valid("row-rule-style", "dashed, solid", "dashed, solid");
    invalid("row-rule-style", "auto");

    // Явно записанное начальное значение не мешает `border` и `border-image`.
    let block = |text: &str| {
        let mut b = DeclarationBlock::new();
        for (p, v) in text.split(';').filter_map(|d| d.split_once(':')) {
            assert!(b.set(PropertyId::from_name(p).unwrap(), v, false, &CTX), "{p}: {v}");
        }
        (b.value(PropertyId::Border, &off), b.value(PropertyId::BorderImage, &off))
    };
    let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
    for same in ["width:1", "slice:100%", "repeat:stretch", "outset:0"] {
        assert_eq!(block(&format!("border:1px solid red;border-image-{same}")), pair("1px solid red", "none"), "{same}");
    }
    assert_eq!(block("border:1px solid red;border-image-width:2"), pair("", "none 100% / 2 / 0 stretch"));
    let parts = |slice: &str| {
        block(&format!("border-image-source:none;border-image-slice:{slice};border-image-width:1;border-image-outset:0;border-image-repeat:stretch")).1
    };
    assert_eq!(parts("1"), "none 1 / 1 / 0 stretch");
    assert_eq!(parts("100%"), "none");
}

/// `color-scheme`: сериализация и отказы Chrome 157 (снимок CfT win64, `CSS.supports` и
/// `style.colorScheme`).
#[test]
fn color_scheme() {
    for same in [
        "normal", "light", "dark", "light dark", "dark light", "foo", "foo bar", "light foo", "foo dark", "dark dark",
        "light light dark", "none", "auto", "FooBar", "--x dark", "-dark", "light-dark", "only-dark", "тёмная",
        "no-preference", "light dark light dark", "light dark sepia only",
    ] {
        valid("color-scheme", same, same);
    }
    for (value, expected) in [
        ("only light", "light only"),
        ("dark only", "dark only"),
        ("only light dark", "light dark only"),
        ("only sepia light", "sepia light only"),
        ("NORMAL", "normal"),
        ("ONLY Dark", "dark only"),
        ("Light DARK Only", "light dark only"),
        ("  dark  ", "dark"),
        ("dark/**/light", "dark light"),
        ("\\64 ark light", "dark light"),
        ("foo\\ bar", "foo\\ bar"),
        ("\\31 x", "\\31 x"),
    ] {
        valid("color-scheme", value, expected);
    }
    for bad in [
        "", "only", "only only", "dark only only", "only only dark", "light only dark", "only light only",
        "normal light", "light normal", "normal normal", "only normal", "normal only", "light, dark", "light/dark",
        "\"dark\"", "1", "dark 1", "1px", "#fff", "light initial", "inherit dark", "default", "light default",
        "dark revert", "light unset", "light-dark(red, blue)", "calc(1)",
    ] {
        invalid("color-scheme", bad);
    }
}

/// `light-dark()` изображений (`CSSLightDarkImage`): ветви — `<image> | none`, не цвет.
#[test]
fn light_dark_images() {
    let pair = "light-dark(url(\"a\"), none)";
    for prop in ["background-image", "list-style-image", "border-image-source", "mask-image", "content"] {
        valid(prop, "light-dark(url(a), none)", pair);
        valid(prop, "light-dark(none, none)", "light-dark(none, none)");
        valid(
            prop,
            "light-dark(light-dark(url(a), none), linear-gradient(red, blue))",
            "light-dark(light-dark(url(\"a\"), none), linear-gradient(red, blue))",
        );
        for bad in ["light-dark(red, url(a))", "light-dark(url(a))", "light-dark(url(a), none, none)", "light-dark()"] {
            invalid(prop, bad);
        }
    }
    valid(
        "background-image",
        "image-set(light-dark(url(a), url(b)) 1x)",
        "image-set(light-dark(url(\"a\"), url(\"b\")) 1x)",
    );
    invalid("background-image", "image-set(light-dark(\"a\", \"b\") 1x)");
}

/// Границы адреса для метки `attr()`: от начала токена до следующего значимого токена.
#[test]
fn attr_tainted_addresses() {
    let hit = |text: &str, part: &str| {
        let at = text.find(part).unwrap();
        attr_tainted_address(text, std::slice::from_ref(&(at..at + part.len())))
    };
    for (text, part, want) in [
        ("image-set(\"a\" 1x)", "\"a\"", true),
        ("image-set(\"a\" 1x)", "1x", false),
        ("IMAGE-SET(\"a\" 1x, \"b\" 2x)", "\"b\"", true),
        ("image-set(\"a\" type(\"t\"))", "\"t\"", false),
        ("url(a) red", "red", false),
        ("url(a) red", "url(a)", true),
        ("url( \"a\" ) red", "\"a\"", true),
        ("url(a)/**/red", "/**/red", true),
        ("light-dark(url(a), none)", "url(a)", true),
        ("light-dark(url(a), none)", "none", false),
        ("\"a\" counter(b)", "\"a\"", false),
    ] {
        assert_eq!(hit(text, part), want, "{text} {part}");
    }
    assert!(!attr_tainted_address("url(a)", &[]));
}
