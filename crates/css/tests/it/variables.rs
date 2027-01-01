//! Пользовательские свойства и `var()`/`env()` в значениях — по `css_variable_parser.cc`,
//! `css_variable_data.cc` и `CSSPropertyParser::ParseValueStart` Blink 157.

use cssparser::ToCss;
use untra_css::{Context, DeclarationBlock, PropertyId, Rule, parse_stylesheet, supports_property};

fn off(_: &str) -> bool {
    false
}
fn stable(f: &str) -> bool {
    matches!(f, "CSSFunctions" | "ViewportSegments")
}
const CTX: Context = Context {
    enabled: &off,
    ua_sheet: false,
    quirks: false,
};
const STABLE: Context = Context {
    enabled: &stable,
    ua_sheet: false,
    quirks: false,
};

fn custom_with(value: &str, ctx: &Context) -> Option<String> {
    let mut b = DeclarationBlock::new();
    b.set_custom("--x", value, false, ctx).then(|| b.custom_value("--x"))
}

fn custom(value: &str) -> Option<String> {
    custom_with(value, &CTX)
}

fn prop(name: &str, value: &str) -> Option<String> {
    let id = PropertyId::from_name(name).expect(name);
    let mut b = DeclarationBlock::new();
    b.set(id, value, false, &CTX).then(|| b.value(id, &off))
}

fn rule_text(css: &str) -> String {
    match &parse_stylesheet(css, &CTX).rules[..] {
        [Rule::Style(s)] => format!("{} {{ {} }}", s.selectors.to_css_string(), s.declarations.css_text(&off)),
        r => panic!("{css}: {} правил", r.len()),
    }
}

#[test]
fn custom_property_storage() {
    let mut b = DeclarationBlock::new();
    assert!(b.set_custom("--a", "  1px  /* c */ ", false, &CTX));
    assert!(b.set(PropertyId::Color, "red", false, &CTX));
    assert!(b.set_custom("--B", "{ x; y }", true, &CTX));
    assert_eq!(b.custom_value("--a"), "1px");
    assert_eq!(b.custom_value("--B"), "{ x; y }");
    assert_eq!(b.custom_value("--b"), "", "имена чувствительны к регистру");
    assert!(b.custom_important("--B"));
    assert_eq!(b.css_text(&off), "--a: 1px; color: red; --B: { x; y } !important;");
    // Замена на месте, пустая строка удаляет.
    assert!(b.set_custom("--a", "2", false, &CTX));
    assert!(b.set_custom("--B", "", false, &CTX));
    assert_eq!(b.css_text(&off), "--a: 2; color: red;");
    assert_eq!(b.custom_properties().count(), 1);
    assert_eq!(b.declarations().count(), 1);
    b.remove_custom("--a");
    assert_eq!(b.css_text(&off), "color: red;");
    // Имя короче трёх символов — не пользовательское свойство.
    assert!(!b.set_custom("--", "1", false, &CTX));
    assert!(!b.set_custom("-x", "1", false, &CTX));
}

#[test]
fn custom_property_values() {
    assert_eq!(custom(" ").as_deref(), Some(""));
    assert_eq!(custom("/**/").as_deref(), Some(""));
    assert_eq!(custom("INHERIT").as_deref(), Some("inherit"));
    assert_eq!(custom("initial ").as_deref(), Some("initial"));
    assert_eq!(custom("initial 1").as_deref(), Some("initial 1"));
    assert_eq!(custom("a  b").as_deref(), Some("a  b"));
    assert_eq!(custom("calc( 1px+2px )").as_deref(), Some("calc( 1px+2px )"));
    assert_eq!(custom("[{()}]").as_deref(), Some("[{()}]"));
    assert_eq!(custom("var(--y, )").as_deref(), Some("var(--y, )"));
    assert_eq!(custom("a /* b */").as_deref(), Some("a"));
    assert_eq!(custom("'a /* b */'").as_deref(), Some("'a /* b */'"));
    assert_eq!(custom("a\\ ").as_deref(), Some("a\u{fffd}"));
    assert_eq!(custom("a\\").as_deref(), Some("a\u{fffd}"));
    assert_eq!(custom("\"a\\").as_deref(), Some("\"a\""));
    assert_eq!(custom("url(a\\").as_deref(), Some("url(a\u{fffd})"));
    assert_eq!(custom("(a"), Some("(a".into()));
    for bad in ["a)", "]", "}", "a;b", "a !important", "!", "\"a\nb\"", "url(a b)", "var(x)"] {
        assert_eq!(custom(bad), None, "{bad}");
    }
    assert_eq!(custom(&"a".repeat(2_097_153)), None);
    assert_eq!(custom(&"a".repeat(2_097_152)).map(|s| s.len()), Some(2_097_152));
}

#[test]
fn variable_references() {
    for ok in [
        "var(--a)",
        "VAR( --a )",
        "var(--a,)",
        "var(--a, 1px 2px)",
        "var(--a, var(--b, {}))",
        "env(safe-area-inset-top)",
        "env(safe-area-inset-top, 1px)",
        "calc(var(--a) * 2)",
    ] {
        assert!(prop("width", ok).is_some(), "{ok}");
    }
    for bad in [
        "var(a)",
        "var(--a b)",
        "var(--a, ;)",
        "var(--a, !)",
        "var(--a, ])",
        "var(--)",
        "var()",
        "env()",
        "env(1)",
        "env(viewport-segment-width 0 0)",
        "var(--a) {}",
        "{var(--a)} 1",
        "var(--a);",
        "inherit(--a)",
    ] {
        assert_eq!(prop("width", bad), None, "{bad}");
    }
    assert_eq!(prop("width", "{var(--a)}").as_deref(), Some("{var(--a)}"));
    assert_eq!(prop("width", " var(--a)  /**/ ").as_deref(), Some("var(--a)"));
    // Без функции подстановки неразобранное значение недопустимо.
    assert_eq!(prop("width", "foo(--a)"), None);
    let mut b = DeclarationBlock::new();
    assert!(b.set_custom("--x", "env(viewport-segment-width 0 0)", false, &STABLE));
    assert!(!b.set_custom("--x", "env(viewport-segment-width 0 -1)", false, &STABLE));
    assert!(!b.set_custom("--x", "env(viewport-segment-width 0.5)", false, &STABLE));
}

#[test]
fn ordinary_parse_wins_over_substitution() {
    // Значение без `var()` разбирается как обычно; с ним — хранится текстом.
    assert_eq!(prop("width", "calc(1px + 2px)").as_deref(), Some("calc(3px)"));
    assert_eq!(prop("width", "calc(1px + var(--a))").as_deref(), Some("calc(1px + var(--a))"));
    assert_eq!(prop("color", "var(--a)red").as_deref(), Some("var(--a)red"));
}

#[test]
fn shorthands_with_substitution() {
    let mut b = DeclarationBlock::new();
    assert!(b.set(PropertyId::Margin, "var(--a) 1px", false, &CTX));
    assert_eq!(b.value(PropertyId::Margin, &off), "var(--a) 1px");
    assert_eq!(b.value(PropertyId::MarginTop, &off), "");
    assert_eq!(b.css_text(&off), "margin: var(--a) 1px;");
    assert!(b.set(PropertyId::MarginTop, "2px", false, &CTX));
    assert_eq!(b.value(PropertyId::Margin, &off), "");
    assert!(b.set(PropertyId::Flex, "var(--a)\\", false, &CTX));
    assert_eq!(b.value(PropertyId::Flex, &off), "var(--a)\u{fffd}");
}

#[test]
fn custom_functions() {
    let f = |v: &str| custom_with(v, &STABLE);
    assert!(f("--f()").is_some());
    assert!(f("--f(1, 2)").is_some());
    assert!(f("--f({a, b}, 2)").is_some());
    assert!(f("--f({})").is_none());
    assert!(f("--f({a} )").is_none());
    assert!(f("--f(1,)").is_none());
    assert!(f("--f(1,,2)").is_none());
    assert!(f("--f({a} b)").is_none());
    assert!(f("--f(--a: 1)").is_none());
    assert!(f("--f(1 !)").is_none());
    // Без признака `CSSFunctions` — обычная функция.
    assert!(custom("--f(1,,2)").is_some());
    let mut b = DeclarationBlock::new();
    assert!(b.set(PropertyId::Width, "--f(1)", false, &STABLE));
    assert!(!b.set(PropertyId::Width, "--f(1)", false, &CTX));
}

#[test]
fn custom_properties_in_stylesheets() {
    assert_eq!(rule_text("a { --x: 1px; color: red }"), "a { --x: 1px; color: red; }");
    assert_eq!(rule_text("a { --x:; --y: {a;b} }"), "a { --x: ; --y: {a;b}; }");
    assert_eq!(rule_text("a { --x: 1 !important; --x: 2 }"), "a { --x: 1 !important; }");
    assert_eq!(rule_text("a { --x: 1; --x: 2 }"), "a { --x: 2; }");
    assert_eq!(rule_text("a { --x: 1 ! b; --y: ) }"), "a {  }");
    assert_eq!(
        rule_text("a { margin: var(--m) !important; width: var(--w) }"),
        // Важные — после обычных (`FilterProperties`).
        "a { width: var(--w); margin: var(--m) !important; }"
    );
    assert_eq!(rule_text("a { width: {var(--w)} ; }"), "a {  }");
    // Пользовательские свойства после вложенного правила дают `NestedDeclarations`.
    match &parse_stylesheet("a { b {} --x: 1 }", &CTX).rules[..] {
        [Rule::Style(s)] => match &s.rules[..] {
            [Rule::Style(_), Rule::NestedDeclarations(d)] => assert_eq!(d.css_text(&off), "--x: 1;"),
            r => panic!("{} вложенных правил", r.len()),
        },
        r => panic!("{} правил", r.len()),
    }
}

#[test]
fn supports_custom_properties() {
    assert!(supports_property("--x", " ", &CTX));
    assert!(!supports_property("--x", "", &CTX));
    assert!(!supports_property("--x", "a)", &CTX));
    assert!(supports_property("width", "var(--a)", &CTX));
    assert!(untra_css::supports_condition("(--x:)", &CTX));
    assert!(untra_css::supports_condition("(width: var(--a))", &CTX));
}

#[test]
fn shorthand_with_var_longhand_is_not_serialized() {
    let mut b = DeclarationBlock::new();
    let set = |b: &mut DeclarationBlock, n: &str, v: &str| {
        assert!(b.set(PropertyId::from_name(n).unwrap(), v, false, &CTX), "{n}");
    };
    for n in ["margin-top", "margin-right", "margin-bottom", "margin-left"] {
        set(&mut b, n, "1px");
    }
    let margin = PropertyId::from_name("margin").unwrap();
    assert_eq!(b.value(margin, &off), "1px");
    set(&mut b, "margin-top", "var(--a)");
    assert_eq!(b.value(margin, &off), "");
    assert!(!b.css_text(&off).contains("margin:"), "{}", b.css_text(&off));
}

#[test]
fn escaped_var_name_counts_as_substitution() {
    let mut b = DeclarationBlock::new();
    for n in ["margin-top", "margin-right", "margin-bottom", "margin-left"] {
        assert!(b.set(PropertyId::from_name(n).unwrap(), "1px", false, &CTX));
    }
    assert!(b.set(PropertyId::from_name("margin-top").unwrap(), "v\\61r(--a)", false, &CTX));
    let margin = PropertyId::from_name("margin").unwrap();
    assert_eq!(b.value(margin, &off), "");
}
