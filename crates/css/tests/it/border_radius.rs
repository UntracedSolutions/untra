//! `border-*-radius` и `border-radius`. Значения — из WPT 157 `css/css-backgrounds/parsing`
//! (`border-radius-valid`, `border-radius-invalid`, `webkit-border-radius-valid`), разложение по
//! углам — `ConsumeRadii` и `BorderRadius::ParseShorthand` Blink 157.

use untra_css::{Context, DeclarationBlock, PropertyId, parse_declaration_list};

fn off(_: &str) -> bool {
    false
}

/// Углы в порядке longhands `border-radius`.
const CORNERS: [&str; 4] =
    ["border-top-left-radius", "border-top-right-radius", "border-bottom-right-radius", "border-bottom-left-radius"];
const LOGICAL: [&str; 4] =
    ["border-start-start-radius", "border-start-end-radius", "border-end-start-radius", "border-end-end-radius"];

fn block(prop: &str, value: &str, quirks: bool) -> Option<DeclarationBlock> {
    let ctx = Context { enabled: &off, ua_sheet: false, quirks };
    let mut b = DeclarationBlock::new();
    b.set(PropertyId::from_name(prop).expect(prop), value, false, &ctx).then_some(b)
}

fn get(b: &DeclarationBlock, prop: &str) -> String {
    b.value(PropertyId::from_name(prop).expect(prop), &off)
}

fn corners(prop: &str, value: &str) -> [String; 4] {
    let b = block(prop, value, false).unwrap_or_else(|| panic!("{prop}: {value} отклонено"));
    CORNERS.map(|c| get(&b, c))
}

#[test]
fn shorthand_sets_corners() {
    for (value, expected) in [
        ("1px", ["1px"; 4]),
        ("1px 5%", ["1px", "5%", "1px", "5%"]),
        ("1px 2% 3px", ["1px", "2%", "3px", "2%"]),
        ("1px 2% 3px 4%", ["1px", "2%", "3px", "4%"]),
        ("1px / 2px", ["1px 2px"; 4]),
        ("5em / 1px 2% 3px 4%", ["5em 1px", "5em 2%", "5em 3px", "5em 4%"]),
        ("1px 2% / 3px 4px", ["1px 3px", "2% 4px", "1px 3px", "2% 4px"]),
        ("1px 2px 3em / 1px 2px 3%", ["1px", "2px", "3em 3%", "2px"]),
        ("1px 2% / 2px 3em 4px 5em", ["1px 2px", "2% 3em", "1px 4px", "2% 5em"]),
        ("1px 2% 3px 4% / 5em", ["1px 5em", "2% 5em", "3px 5em", "4% 5em"]),
        ("1px 1px 1px 2% / 1px 2% 1px 2%", ["1px", "1px 2%", "1px", "2%"]),
        ("1px 1px 1px 1px / 1px 1px 2% 1px", ["1px", "1px", "1px 2%", "1px"]),
        ("1px 2% 2% 2% / 1px 2% 3px 2%", ["1px", "2%", "2% 3px", "2%"]),
        ("0", ["0px"; 4]),
        ("1px/2px", ["1px 2px"; 4]),
        ("calc(1px + 2%) 3px", ["calc(2% + 1px)", "3px", "calc(2% + 1px)", "3px"]),
    ] {
        assert_eq!(corners("border-radius", value), expected, "{value}");
    }
}

/// `-webkit-border-radius: a b` — это `a / b`; прочие формы те же, что без префикса.
#[test]
fn webkit_alias_keeps_legacy_syntax() {
    for (value, expected) in [
        ("1px", ["1px"; 4]),
        ("1px 5%", ["1px 5%"; 4]),
        ("1px 1px", ["1px"; 4]),
        ("1px 2% 3px", ["1px", "2%", "3px", "2%"]),
        ("1px / 2px", ["1px 2px"; 4]),
        ("1px 2% / 3px 4px", ["1px 3px", "2% 4px", "1px 3px", "2% 4px"]),
        ("1px 1px 2% 2%", ["1px", "1px", "2%", "2%"]),
    ] {
        assert_eq!(corners("-webkit-border-radius", value), expected, "{value}");
    }
    let b = block("-webkit-border-bottom-right-radius", "30px 40%", false).unwrap();
    assert_eq!(get(&b, "border-bottom-right-radius"), "30px 40%");
}

#[test]
fn corners_take_one_or_two_values() {
    for prop in CORNERS.into_iter().chain(LOGICAL) {
        for (value, expected) in
            [("10px", "10px"), ("20%", "20%"), ("30px 40%", "30px 40%"), ("50% 60px", "50% 60px"), ("5px 5px", "5px"), ("40px 0px", "40px 0px")]
        {
            let b = block(prop, value, false).unwrap_or_else(|| panic!("{prop}: {value} отклонено"));
            assert_eq!(get(&b, prop), expected, "{prop}: {value}");
        }
        for value in ["10px 20px 30px", "-1px", "1px -2px", "1px / 2px", "auto", "none", ""] {
            assert!(block(prop, value, false).is_none(), "{prop}: {value}");
        }
    }
}

#[test]
fn invalid_shorthands() {
    for prop in ["border-radius", "-webkit-border-radius"] {
        for value in [
            "auto",
            "none",
            "1px 2px 3px 4px 5px",
            "-1px",
            "1px -2px",
            "1em /",
            "/ 1em",
            "1px / -2px",
            "1px / 2px / 3px",
            "4 / 5",
            "5em 1px 5em 2% 5em 3px 5em 4%",
            "1px 5em 2% 5em 3px 5em 4% 5em",
        ] {
            assert!(block(prop, value, false).is_none(), "{prop}: {value}");
        }
    }
}

/// `ConsumeLengthOrPercent` здесь без `UnitlessQuirk::kAllow`.
#[test]
fn no_unitless_quirk() {
    assert!(block("border-radius", "5", true).is_none());
    assert!(block("border-top-left-radius", "5", true).is_none());
}

#[test]
fn css_wide_and_substitution() {
    for word in ["initial", "inherit", "unset", "revert"] {
        assert_eq!(corners("border-radius", word), [word; 4]);
    }
    assert!(block("border-radius", "var(--r) / 2px", false).is_some());
}

fn list(text: &str) -> DeclarationBlock {
    parse_declaration_list(text, &Context { enabled: &off, ua_sheet: false, quirks: false })
}

/// `test_valid_value` WPT: `style.borderRadius` и `cssText` после присваивания, затем то же после
/// повторного разбора своей сериализации.
#[test]
fn shorthand_serialization() {
    for (prop, cases) in [
        (
            "border-radius",
            &[
                ("initial", "initial"),
                ("revert", "revert"),
                ("1px", "1px"),
                ("1px 5%", "1px 5%"),
                ("1px 2% 3px", "1px 2% 3px"),
                ("1px 2% 3px 4%", "1px 2% 3px 4%"),
                ("1px / 2px", "1px / 2px"),
                ("5em / 1px 2% 3px 4%", "5em / 1px 2% 3px 4%"),
                ("1px 2% / 3px 4px", "1px 2% / 3px 4px"),
                ("1px 2px 3em / 1px 2px 3%", "1px 2px 3em / 1px 2px 3%"),
                ("1px 2% / 2px 3em 4px 5em", "1px 2% / 2px 3em 4px 5em"),
                ("1px 2% 3px 4% / 5em", "1px 2% 3px 4% / 5em"),
                ("1px 1px 1px 2% / 1px 2% 1px 2%", "1px 1px 1px 2% / 1px 2%"),
                ("1px 1px 1px 1px / 1px 1px 2% 1px", "1px / 1px 1px 2%"),
                ("1px 1px 2% 2%", "1px 1px 2% 2%"),
                ("1px 2% 1px 1px", "1px 2% 1px 1px"),
                ("1px 2% 2% 2% / 1px 2% 3px 2%", "1px 2% 2% / 1px 2% 3px"),
            ][..],
        ),
        ("-webkit-border-radius", &[("1px", "1px"), ("1px 5%", "1px / 5%"), ("1px 2% 3px", "1px 2% 3px")][..]),
    ] {
        for (value, expected) in cases {
            let b = block(prop, value, false).unwrap_or_else(|| panic!("{prop}: {value} отклонено"));
            assert_eq!(get(&b, "border-radius"), *expected, "{prop}: {value}");
            assert_eq!(get(&b, "-webkit-border-radius"), *expected, "{prop}: {value}");
            let text = b.css_text(&off);
            assert_eq!(text, format!("border-radius: {expected};"), "{prop}: {value}");
            assert_eq!(list(&text).css_text(&off), text);
        }
    }
}

/// `GetPropertyValue` shorthand-а: без одного угла или с разным `!important` — пусто, а `cssText`
/// перечисляет углы.
#[test]
fn incomplete_or_mixed_importance_has_no_shorthand() {
    let three = "border-top-left-radius: 1px; border-top-right-radius: 1px; border-bottom-right-radius: 1px;";
    let b = list(three);
    assert_eq!(get(&b, "border-radius"), "");
    assert_eq!(b.css_text(&off), three);
    let all = format!("{three} border-bottom-left-radius: 2px 3px;");
    assert_eq!(list(&all).css_text(&off), "border-radius: 1px 1px 1px 2px / 1px 1px 1px 3px;");

    let mixed = "border-top-left-radius: 1px !important; border-top-right-radius: 1px; border-bottom-right-radius: 1px; border-bottom-left-radius: 1px;";
    let b = list(mixed);
    assert_eq!(get(&b, "border-radius"), "");
    // `FilterProperties` (css_parser_impl.cc): `!important` переезжает в конец блока.
    let moved = "border-top-right-radius: 1px; border-bottom-right-radius: 1px; border-bottom-left-radius: 1px; border-top-left-radius: 1px !important;";
    assert_eq!(b.css_text(&off), moved);
    let b = list("border-radius: 1px / 2px !important");
    assert_eq!(get(&b, "border-radius"), "1px / 2px");
    assert_eq!(b.css_text(&off), "border-radius: 1px / 2px !important;");

    let b = list("border-radius: inherit; border-top-left-radius: 1px");
    assert_eq!(get(&b, "border-radius"), "");
}

/// Подстановка принадлежит shorthand-у целиком: углы пусты, с замещённым углом пуст и он сам.
#[test]
fn substitution_serialization() {
    for value in ["var(--r)", "var(--r) / 2px"] {
        let b = list(&format!("border-radius: {value}"));
        assert_eq!(get(&b, "border-radius"), value);
        assert_eq!(get(&b, "border-top-left-radius"), "");
        assert_eq!(b.css_text(&off), format!("border-radius: {value};"));
    }
    let b = list("border-radius: var(--r); border-top-left-radius: 1px");
    assert_eq!(get(&b, "border-radius"), "");
    assert_eq!(get(&b, "border-top-left-radius"), "1px");
    let b = list("border-radius: 1px; border-top-left-radius: var(--r)");
    assert_eq!(get(&b, "border-radius"), "");
    assert_eq!(get(&b, "border-top-left-radius"), "var(--r)");
}
