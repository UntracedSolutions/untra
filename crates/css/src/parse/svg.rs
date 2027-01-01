//! Свойства SVG (`fill`, `stroke*`, `marker-*`, `paint-order`, геометрия, `d`) и режим
//! `kSVGAttributeMode`, который они включают сами.

use std::cell::Cell;

use super::{Bound, Context, K, P, R, ident_in, ident_value, length_percent, misc};
use crate::value::{Sep, Unit, Value};

thread_local! {
    static ATTRIBUTE_MODE: Cell<bool> = const { Cell::new(false) };
}

/// Включён ли `kSVGAttributeMode` (`context.Mode()`).
pub(super) fn attribute_mode() -> bool {
    ATTRIBUTE_MODE.get()
}

/// `ParserModeOverridingScope(context, kSVGAttributeMode)`: прежний режим возвращается и при панике.
fn in_attribute_mode<T>(f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            ATTRIBUTE_MODE.set(self.0);
        }
    }
    let _restore = Restore(ATTRIBUTE_MODE.replace(true));
    f()
}

/// `ConsumeSVGPaint` (css_parsing_utils.cc:9760): `none | context-fill | context-stroke | <color> |
/// <url> [none | <color>]?`.
pub(super) fn paint(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None, K::ContextFill, K::ContextStroke]) {
        return Some(v);
    }
    let Some(url) = misc::url(p) else { return super::color(p, ctx) };
    Some(match ident_value(p, ctx, &[K::None]).or_else(|| super::color(p, ctx)) {
        Some(fallback) => Value::List(Sep::Space, vec![url, fallback]),
        None => url,
    })
}

/// `<length-percentage>` свойств, которые сами включают `kSVGAttributeMode` (`StrokeWidth`,
/// longhands_custom.cc:9809; `ConsumeSVGGeometryPropertyLength`, css_parsing_utils.cc:1533): число
/// без единицы — длина и в таблице.
pub(super) fn length(p: &mut P, ctx: &Context, range: Bound) -> R<Value> {
    in_attribute_mode(|| length_percent(p, ctx, range, true))
}

/// Длина `x`, `y`, `cx`, `cy`, `r`, `rx`, `ry`: ноль без единицы забирает быстрый путь
/// с единицей `px` (`ParseSimpleLengthValue`, css_parser_fast_paths.cc:147).
pub(super) fn geometry(p: &mut P, ctx: &Context, range: Bound) -> R<Value> {
    Some(match length(p, ctx, range)? {
        Value::Numeric(0.0, Unit::USER_UNITS) => Value::Numeric(0.0, Unit::Length("px")),
        v => v,
    })
}

/// `Rx`/`Ry::ParseSingleValue` (longhands_custom.cc:8782).
pub(super) fn radius(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::Auto]).or_else(|| geometry(p, ctx, Bound::NonNegative))
}

/// `BaselineShift::ParseSingleValue` (longhands_custom.cc:1308).
pub(super) fn baseline_shift(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::Baseline, K::Sub, K::Super]).or_else(|| length(p, ctx, Bound::All))
}

/// `MarkerStart::ParseSingleValue` (longhands_custom.cc:7151): `none | <url>`.
pub(super) fn marker(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::None]).or_else(|| misc::url(p))
}

/// `PaintOrder::ParseSingleValue` (longhands_custom.cc:8307): слова, которые следуют из порядка по
/// умолчанию, отбрасываются.
pub(super) fn paint_order(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::Normal]) {
        return Some(v);
    }
    let mut order = Vec::new();
    while let Some(id) = ident_in(p, ctx, &[K::Fill, K::Stroke, K::Markers]) {
        if order.contains(&id) {
            return None;
        }
        order.push(id);
    }
    let first = *order.first()?;
    let kept = if first == K::Markers { K::Stroke } else { K::Markers };
    let second = order.get(1).copied().filter(|&id| id == kept);
    Some(Value::List(Sep::Space, std::iter::once(first).chain(second).map(Value::Ident).collect()))
}

/// `ConsumePathOrNone` (css_parsing_utils.cc:9018): `none | path(<string>)`; пустой путь — `none`.
pub(super) fn d(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    p.try_parse(|p| {
        let name = p.expect_function().map_err(|_| ())?;
        if !name.eq_ignore_ascii_case("path") {
            return Err(());
        }
        let data = p
            .parse_nested_block(|p| p.expect_string().map(|s| s.to_string()).map_err(Into::into))
            .map_err(|_: cssparser::ParseError<()>| ())?;
        let path = super::svg_path::normalized(&data).ok_or(())?;
        Ok(if path.is_empty() {
            Value::Ident(K::None)
        } else {
            Value::Function(K::Path, vec![Value::String(path)])
        })
    })
    .ok()
}

/// `StrokeDasharray::ParseSingleValue` (longhands_custom.cc:9707): `none` или длины через запятую
/// либо пробел; запятая в конце недопустима.
pub(super) fn dasharray(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    let mut dashes = vec![length(p, ctx, Bound::NonNegative)?];
    loop {
        let comma = p.try_parse(|p| p.expect_comma()).is_ok();
        match length(p, ctx, Bound::NonNegative) {
            Some(v) => dashes.push(v),
            None if comma => return None,
            None => return Some(Value::List(Sep::Comma, dashes)),
        }
    }
}
