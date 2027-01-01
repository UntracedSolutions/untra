//! Длины без единицы в quirks (`UnitlessQuirk::kAllow`). Таблица снята `element.style.setProperty`
//! в документе без doctype и с ним в Chrome 157; в стандартном режиме все значения отвергаются.

use untra_css::{Context, parse_declaration_list, supports_condition};

fn off(_: &str) -> bool {
    false
}

fn css_text(declaration: &str, quirks: bool) -> String {
    let ctx = Context { enabled: &off, ua_sheet: false, quirks };
    parse_declaration_list(declaration, &ctx).css_text(&off)
}

/// Свойство, значение, ожидаемое объявление в quirks.
const ACCEPTED: &[(&str, &str, &str)] = &[
    ("width", "5", "5px"),
    ("width", "1.5", "1.5px"),
    ("height", "5", "5px"),
    ("min-width", "5", "5px"),
    ("min-height", "5", "5px"),
    ("max-width", "5", "5px"),
    ("max-height", "5", "5px"),
    ("margin-top", "-5", "-5px"),
    ("margin-right", "5", "5px"),
    ("margin-bottom", "-5", "-5px"),
    ("margin-left", "1.5", "1.5px"),
    ("margin", "5", "5px"),
    ("margin", "5 -5", "5px -5px"),
    ("margin", "auto 5", "auto 5px"),
    ("margin", "5px 6", "5px 6px"),
    ("padding-top", "5", "5px"),
    ("padding-right", "5", "5px"),
    ("padding-bottom", "5", "5px"),
    ("padding-left", "5", "5px"),
    ("padding", "1 2 3 4", "1px 2px 3px 4px"),
    ("top", "-5", "-5px"),
    ("right", "5", "5px"),
    ("bottom", "1.5", "1.5px"),
    ("left", "-5", "-5px"),
    ("border-top-width", "5", "5px"),
    ("border-right-width", "5", "5px"),
    ("border-bottom-width", "5", "5px"),
    ("border-left-width", "1.5", "1.5px"),
    ("border-width", "thin 5", "thin 5px"),
    ("border-spacing", "5 6", "5px 6px"),
    ("background-position", "5 -5", "5px -5px"),
    ("background-position", "left 5 top 6", "left 5px top 6px"),
    ("mask-position", "5", "5px center"),
    ("font-size", "5", "5px"),
    ("letter-spacing", "-5", "-5px"),
    ("word-spacing", "-5", "-5px"),
    ("text-indent", "-5", "-5px"),
    ("text-indent", "each-line 5", "5px each-line"),
    ("vertical-align", "-5", "-5px"),
    ("grid-template-columns", "fit-content(5)", "fit-content(5px)"),
    ("grid-auto-rows", "fit-content(5)", "fit-content(5px)"),
];

/// Отвергается и в quirks: отрицательные у неотрицательных, математические функции, логические
/// свойства, shorthand с `kForbid`.
const REJECTED: &[(&str, &str)] = &[
    ("width", "-5"),
    ("max-height", "-5"),
    ("padding-top", "-5"),
    ("padding", "5 -5"),
    ("border-top-width", "-5"),
    ("border-width", "-5"),
    ("border-spacing", "-5"),
    ("font-size", "-5"),
    ("grid-template-columns", "fit-content(-5)"),
    ("width", "calc(5)"),
    ("width", "calc(5 + 5px)"),
    ("width", "max(5, 1px)"),
    ("margin-top", "min(5px, 5)"),
    ("width", "fit-content(5)"),
    ("width", "calc-size(5, size)"),
    ("inline-size", "5"),
    ("block-size", "5"),
    ("min-inline-size", "5"),
    ("max-block-size", "5"),
    ("margin-block-start", "5"),
    ("margin-inline-end", "5"),
    ("margin-inline", "5"),
    ("-webkit-margin-start", "5"),
    ("padding-inline-start", "5"),
    ("padding-block", "5"),
    ("inset", "5"),
    ("inset-block-start", "5"),
    ("inset-inline", "5"),
    ("border-block-start-width", "5"),
    ("border-inline-width", "5"),
    ("border", "5 solid"),
    ("border-top", "5 solid"),
    ("border-inline-start", "5 solid"),
    ("outline-width", "5"),
    ("outline", "5 solid"),
    ("outline-offset", "5"),
    ("column-width", "5"),
    ("column-rule-width", "5"),
    ("gap", "5"),
    ("flex-basis", "5"),
    ("background", "5 5"),
    ("background-position-x", "5"),
    ("mask", "5 5"),
    ("-webkit-mask-position-x", "5"),
    ("object-position", "5 5"),
    ("transform-origin", "5 5"),
    ("perspective-origin", "5 5"),
    ("scroll-margin", "5"),
    ("scroll-padding-top", "5"),
    ("grid-template-columns", "5"),
];

#[test]
fn quirks_mode_accepts_unitless_lengths() {
    for &(prop, value, expected) in ACCEPTED {
        let declaration = format!("{prop}: {value}");
        assert_eq!(css_text(&declaration, true), format!("{prop}: {expected};"), "{declaration}");
        assert_eq!(css_text(&declaration, false), "", "{declaration} вне quirks");
    }
}

#[test]
fn quirk_is_limited_to_its_grammars() {
    for &(prop, value) in REJECTED {
        assert_eq!(css_text(&format!("{prop}: {value}"), true), "", "{prop}: {value}");
    }
}

/// `@supports` разбирается режимом таблицы, `CSS.supports` — вызывающий даёт стандартный.
#[test]
fn supports_follows_context_mode() {
    let ctx = |quirks| Context { enabled: &off, ua_sheet: false, quirks };
    assert!(supports_condition("(width: 5)", &ctx(true)));
    assert!(!supports_condition("(width: 5)", &ctx(false)));
}
