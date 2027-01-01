//! Математические функции CSS Values 4: разбор, упрощение, типизация и сериализация — по
//! `css_math_expression_node.cc`, `css_math_function_value.cc` и
//! `css_numeric_literal_value.cc` Blink 157; места, где они допустимы, — по
//! `css_parsing_utils.cc` (`ConsumeNumber`, `ConsumeInteger`, `ConsumeLength`,
//! `ConsumeLengthOrPercent`).

use untra_css::{Context, DeclarationBlock, PropertyId, format_number};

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

/// Снято с Chrome 157: к `int` прижат только литерал вне математической функции.
#[test]
fn integers_in_math_are_numbers() {
    valid("z-index", "2147483648", "2147483647");
    valid("z-index", "calc(999999)", "calc(999999)");
    for prop in ["z-index", "order", "line-height"] {
        valid(prop, "calc(1000000)", "calc(1e+06)");
    }
    valid("z-index", "calc(4294967296)", "calc(4.29497e+09)");
    valid("z-index", "calc(-2147483649)", "calc(-2.14748e+09)");
    valid("z-index", "max(1000000, 3)", "calc(1e+06)");
}

#[test]
fn literals_fold_to_canonical_units() {
    valid("width", "calc(1px + 2px)", "calc(3px)");
    valid("width", "calc(1in)", "calc(96px)");
    valid("width", "calc(1in + 4px)", "calc(100px)");
    valid("width", "CALC(1PX)", "calc(1px)");
    valid("width", "-webkit-calc(1px + 2px)", "calc(3px)");
    valid("width", "calc(0.1px + 0.2px)", "calc(0.3px)");
    valid("width", "calc(1000000px)", "calc(1e+06px)");
    valid("width", "calc(1px * 2)", "calc(2px)");
    valid("width", "calc(2 * 1em)", "calc(2em)");
    valid("width", "calc(1em / 2)", "calc(0.5em)");
    valid("width", "calc(calc(1px) + 1em)", "calc(1em + 1px)");
    valid("width", "calc( 1px )", "calc(1px)");
    valid("width", "calc(/**/1px/**/)", "calc(1px)");
}

#[test]
fn sums_are_sorted_and_combined() {
    valid("width", "calc(10% + 1px)", "calc(10% + 1px)");
    valid("width", "calc(1px + 10%)", "calc(10% + 1px)");
    valid("width", "calc(1px + 1em + 2em)", "calc(3em + 1px)");
    valid("width", "calc(1px - (2em - 3px))", "calc(-2em + 4px)");
    valid("width", "calc(1em - 2px)", "calc(1em - 2px)");
    valid("width", "calc(2 * (1px + 1em))", "calc(2em + 2px)");
    valid("width", "calc((1em + 1px) * 2)", "calc(2em + 2px)");
    valid("width", "calc(1vw + 1em + 1px + 1%)", "calc(1% + 1em + 1px + 1vw)");
}

#[test]
fn constants_and_degenerate_values() {
    valid("flex-grow", "calc(e)", "calc(2.71828)");
    valid("flex-grow", "calc(PI)", "calc(3.14159)");
    valid("width", "calc(infinity * 1px)", "calc(infinity * 1px)");
    valid("width", "calc(-infinity * 1px)", "calc(-infinity * 1px)");
    valid("width", "calc(NaN * 1px)", "calc(NaN * 1px)");
    valid("width", "calc(1px / 0)", "calc(infinity * 1px)");
    valid("width", "calc(1em / 0)", "calc(infinity * 1em)");
    valid("flex-grow", "calc(infinity)", "calc(infinity)");
}

#[test]
fn comparison_functions() {
    valid("width", "min(10px, 5%)", "min(10px, 5%)");
    valid("width", "min(10px, 20px)", "calc(10px)");
    valid("width", "max(1in, 20px)", "calc(96px)");
    valid("width", "min(1em)", "calc(1em)");
    valid("width", "clamp(1px, 2em, 3px)", "clamp(1px, 2em, 3px)");
    valid("width", "clamp(1px, 5px, 3px)", "calc(3px)");
    valid("width", "clamp(none, 1em, 20px)", "min(1em, 20px)");
    valid("width", "clamp(1px, 2em, none)", "max(1px, 2em)");
    valid("width", "clamp(none, 2em, none)", "calc(2em)");
    valid("width", "calc(min(1em, 2px) + 1px)", "calc(1px + min(1em, 2px))");
    invalid("width", "clamp(1px, none, 2px)");
    invalid("width", "calc(none)");
    invalid("width", "min(1px, 1s)");
    invalid("width", "clamp(1px, 2px)");
}

#[test]
fn stepped_and_sign_functions() {
    valid("width", "round(up, 15px, 10px)", "calc(20px)");
    valid("width", "round(down, 15px, 10px)", "calc(10px)");
    valid("width", "round(to-zero, -15px, 10px)", "calc(-10px)");
    valid("width", "round(15px, 10px)", "calc(20px)");
    valid("width", "round(1.5em, 1px)", "round(1.5em, 1px)");
    valid("width", "round(up, 1.5em, 1px)", "round(up, 1.5em, 1px)");
    valid("flex-grow", "round(1.5)", "calc(2)");
    valid("flex-grow", "round(-1.5)", "calc(-1)");
    valid("width", "mod(7px, 3px)", "calc(1px)");
    valid("width", "mod(-7px, 3px)", "calc(2px)");
    valid("width", "rem(-7px, 3px)", "calc(-1px)");
    valid("width", "mod(1em, 3px)", "mod(1em, 3px)");
    valid("width", "abs(-1px)", "calc(1px)");
    valid("width", "abs(1em)", "abs(1em)");
    valid("flex-grow", "sign(-3)", "calc(-1)");
    valid("flex-grow", "sign(1em)", "sign(1em)");
    invalid("width", "round(1.5em)");
    invalid("width", "round(nearest 1px, 2px)");
    invalid("width", "mod(1px, 1s)");
}

#[test]
fn trigonometric_and_exponential_functions() {
    valid("flex-grow", "sin(90deg)", "calc(1)");
    valid("flex-grow", "cos(0)", "calc(1)");
    valid("flex-grow", "tan(45deg)", "calc(1)");
    valid("flex-grow", "calc(sin(0.25turn) * 2)", "calc(2)");
    valid("flex-grow", "pow(2, 3)", "calc(8)");
    valid("flex-grow", "sqrt(4)", "calc(2)");
    valid("flex-grow", "log(8, 2)", "calc(3)");
    valid("flex-grow", "exp(0)", "calc(1)");
    valid("width", "hypot(3px, 4px)", "calc(5px)");
    valid("width", "hypot(3em, 4px)", "calc(hypot(3em, 4px))");
    valid("width", "calc(sqrt(4) * 1px)", "calc(2px)");
    valid("width", "calc(sin(1em / 1px) * 1px)", "calc(1px * sin(1em / 1px))");
    invalid("flex-grow", "sin(1px)");
    invalid("flex-grow", "asin(1deg)");
    invalid("flex-grow", "pow(2px, 2)");
    invalid("flex-grow", "atan2(1, 1px)");
}

#[test]
fn invalid_expressions() {
    invalid("width", "calc(1px+2px)");
    invalid("width", "calc(1px +2px)");
    invalid("width", "calc(1px+ 2px)");
    invalid("width", "calc(1px + 2s)");
    invalid("width", "calc(1px * 1px)");
    invalid("width", "calc(1px / 1px)");
    invalid("width", "calc(1 / 1px)");
    invalid("width", "calc(1fr)");
    invalid("width", "calc()");
    invalid("width", "calc(1px, 2px)");
    invalid("width", "calc(1px 2px)");
    invalid("width", "calc([1px])");
    invalid("width", "calc(foo)");
    invalid("width", "progress(1px, 0px, 2px)");
    invalid("width", "calc(1px) 2px");
    let deep = format!("{}1px{}", "calc(".repeat(101), ")".repeat(101));
    invalid("width", &deep);
    let ok = format!("{}1px{}", "calc(".repeat(50), ")".repeat(50));
    valid("width", &ok, "calc(1px)");
}

#[test]
fn categories_per_property() {
    // `ConsumeLength` без процентов.
    valid("border-top-width", "calc(1px + 1em)", "calc(1em + 1px)");
    invalid("border-top-width", "calc(10% + 1px)");
    // Отрицательное значение ограничивается при вычислении, а не при разборе.
    valid("padding-top", "calc(-1px)", "calc(-1px)");
    valid("margin-left", "calc(50% - 10px)", "calc(50% - 10px)");
    valid("font-size", "calc(1em + 2px)", "calc(1em + 2px)");
    valid("row-gap", "max(1px, 2%)", "max(1px, 2%)");
    // `ConsumeNumber` и `ConsumeInteger`.
    valid("flex-grow", "calc(1 + 2)", "calc(3)");
    valid("flex-shrink", "calc(-1)", "calc(-1)");
    invalid("flex-grow", "calc(1px)");
    invalid("flex-grow", "calc(10%)");
    valid("order", "calc(1 + 1)", "calc(2)");
    valid("order", "calc(1.5)", "calc(1.5)");
    invalid("order", "calc(1px)");
    invalid("order", "calc(1%)");
    valid("flex-basis", "calc(10px + 5%)", "calc(5% + 10px)");
}

#[test]
fn flex_shorthand_with_math() {
    valid("flex-grow", "calc(2)", "calc(2)");
    let mut b = DeclarationBlock::new();
    assert!(b.set(PropertyId::Flex, "calc(2) 1 10px", false, &CTX));
    assert_eq!(b.value(PropertyId::FlexGrow, &off), "calc(2)");
    assert_eq!(b.value(PropertyId::FlexBasis, &off), "10px");
    // Нулевая основа без единицы — только литерал `0`.
    assert!(b.set(PropertyId::Flex, "1 1 0", false, &CTX));
    assert_eq!(b.value(PropertyId::FlexBasis, &off), "0px");
    assert!(!b.set(PropertyId::Flex, "1 1 calc(0)", false, &CTX));
}

#[test]
fn number_format_follows_printf_g() {
    assert_eq!(format_number(0.0001), "0.0001");
    assert_eq!(format_number(0.00001), "1e-05");
    assert_eq!(format_number(1e6), "1e+06");
    assert_eq!(format_number(999999.0), "999999");
    assert_eq!(format_number(0.000123456789), "0.000123457");
}

mod tree {
    use super::*;
    use untra_css::{MathNodeKind, MathOperator, Value, parse_value, strip_trailing_whitespace_and_comments};

    fn math(text: &str) -> untra_css::Math {
        let id = PropertyId::from_name("width").unwrap();
        let parsed = parse_value(id, text, &CTX).expect(text);
        match parsed.into_iter().next().unwrap().1 {
            Value::Math(m) => *m,
            v => panic!("не Math: {v:?}"),
        }
    }

    fn rel(v: f64, u: &str) -> Option<f64> {
        (u == "em").then_some(v * 16.0)
    }

    #[test]
    fn walks_tree() {
        let m = math("calc(10px + 5%)");
        let MathNodeKind::Operation(op) = m.root().kind() else { panic!() };
        assert_eq!(op, MathOperator::Add);
        assert_eq!(m.root().operands().len(), 2);
    }

    #[test]
    fn pixels_and_percent_text() {
        let pp = |t: &str| math(t).to_pixels_and_percent(&rel, 1.0).map(|p| p.css_text());
        assert_eq!(pp("calc(10px + 5%)").as_deref(), Some("calc(5% + 10px)"));
        assert_eq!(pp("calc(5% - 10px)").as_deref(), Some("calc(5% - 10px)"));
        assert_eq!(pp("calc(1em + 50% * 2)").as_deref(), Some("calc(100% + 16px)"));
        assert_eq!(pp("min(10px, 5%)"), None);
    }

    #[test]
    fn zoom_scales_absolute_lengths() {
        let m = math("calc(10px + 5%)");
        let p = m.to_pixels_and_percent(&rel, 2.0).unwrap();
        assert_eq!((p.pixels, p.percent), (20.0, 5.0));
        assert_eq!(p.css_text(), "calc(5% + 20px)");
    }

    #[test]
    fn strips_trailing() {
        assert_eq!(strip_trailing_whitespace_and_comments("a /* c */ "), "a");
    }
}
