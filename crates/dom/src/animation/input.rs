// Copyright 2013-2024 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из эталонной версии Chromium (`versions.toml`):
//   third_party/blink/renderer/core/animation/effect_input.cc
//   third_party/blink/renderer/core/animation/animation_input_helpers.cc (ParseTimingFunction)
//   third_party/blink/renderer/core/animation/keyframe_effect.cc (ValidatePseudoElement)

//! Разбор аргументов страницы: кадры (Web Animations §5.3.2 «process a keyframes argument»),
//! функция времени и псевдоэлемент. Порядок чтения членов и тексты исключений — Blink.

use super::keyframes::{Keyframe, animatable, property_of_attribute};
use crate::cssom::{self, Pseudo as ParsedPseudo};
use crate::node::dom_err;
use crate::typed_om::StyleValue;
use cssparser::{Parser, Token};
use untra_bindings::downcast_interface;
use untra_css::{CalcCategory, Context, PropertyId, TimingFunction, Unit, Value, parse_value};
use untra_js::{Error, Fallible, Gc, JsObject, JsValue, Scope, ValueKind};
use untra_style::{AnimatedProp, Composite, Pseudo};

/// `AnimationInputHelpers::ParseTimingFunction`.
pub(super) fn easing(text: &str, ctx: &Context) -> Fallible<TimingFunction> {
    if let Some(f) = TimingFunction::parse_easing(text, ctx) {
        return Ok(f);
    }
    Err(Error::Type(if text.is_empty() {
        "Easing may not be the empty string".into()
    } else if is_list(text, ctx) {
        "Easing may not be set to a list of values".into()
    } else {
        format!("'{text}' is not a valid value for easing")
    }))
}

/// Несколько функций времени через запятую.
fn is_list(text: &str, ctx: &Context) -> bool {
    parse_value(PropertyId::TransitionTimingFunction, text, ctx)
        .is_some_and(|v| v.iter().any(|(_, v)| matches!(v, Value::List(_, l) if l.len() > 1)))
}

/// Имя свойства CSS.
pub(super) fn property_name(p: &AnimatedProp) -> String {
    match p {
        AnimatedProp::Standard(p) => p.name().to_string(),
        AnimatedProp::Custom(name) => name.to_string(),
    }
}

/// `ValidatePseudoElement`: нормальная запись псевдоэлемента и его вид.
pub(super) fn pseudo_element(text: Option<String>, ctx: &Context) -> Fallible<Option<(String, Option<Pseudo>)>> {
    let Some(text) = text else { return Ok(None) };
    if text.starts_with(':')
        && let ParsedPseudo::Element(kind) = cssom::parse_pseudo(&text, ctx.enabled)
    {
        let full = if text.starts_with("::") { text } else { format!(":{text}") };
        return Ok(Some((full.to_ascii_lowercase(), kind)));
    }
    Err(dom_err("SyntaxError", format!("{text} is a syntactically invalid pseudo-element")))
}

/// `EffectInput::ParseKeyframesArgument`.
pub(super) fn keyframes<'s>(cx: &mut Scope<'s, '_>, arg: Option<JsObject<'s>>, ctx: &Context) -> Fallible<Vec<Keyframe>> {
    let Some(obj) = arg else { return Ok(Vec::new()) };
    let mut frames = Vec::new();
    let array = obj.iterate(cx, |cx, item| {
        frames.push(array_item(cx, item, ctx)?);
        Ok(())
    })?;
    if array { array_form(cx, frames, ctx) } else { object_form(cx, obj, ctx) }
}

/// Именованные диапазоны `TimelineRange`.
const RANGES: [&str; 7] = ["cover", "contain", "entry", "entry-crossing", "exit", "exit-crossing", "scroll"];

/// Смещение кадра (`ParsedOffset`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Offset {
    Number(f64),
    /// Смещение от именованного диапазона таймлайна: числового у кадра нет.
    Range,
}

/// `KeyframeOffset?` до разбора.
enum RawOffset<'s> {
    Null,
    Number(f64),
    Text(String),
    /// `TimelineRangeOffset`.
    Dictionary { offset: Option<Gc<'s, StyleValue>>, named: bool },
}

/// Кадр массива: словарь `BaseKeyframe` и пары «имя — текст».
struct Item<'s> {
    offset: RawOffset<'s>,
    easing: String,
    composite: Option<Composite>,
    values: Vec<(String, String)>,
}

fn thrown<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>) -> Error {
    Error::value(cx, v)
}

fn get<'s>(cx: &mut Scope<'s, '_>, o: JsObject<'s>, key: &str) -> Fallible<JsValue<'s>> {
    o.get(cx, key).map_err(|e| thrown(cx, e))
}

fn text<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>) -> Fallible<String> {
    if v.kind(cx) == ValueKind::Symbol {
        return Err(Error::Type("Cannot convert a Symbol value to a string".into()));
    }
    v.to_string(cx).map_err(|e| thrown(cx, e))
}

/// Текст члена `name` словаря: ошибка символа — с его именем.
fn member_text<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>, dictionary: &str, name: &str) -> Fallible<String> {
    text(cx, v).map_err(|e| match e {
        Error::Type(m) => Error::Type(format!("Failed to read the '{name}' property from '{dictionary}': {m}")),
        e => e,
    })
}

/// `CompositeOperationOrAuto`; `auto` — `None`.
fn composite<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>, dictionary: &str) -> Fallible<Option<Composite>> {
    Ok(match member_text(cx, v, dictionary, "composite")?.as_str() {
        "replace" => Some(Composite::Replace),
        "add" => Some(Composite::Add),
        "accumulate" => Some(Composite::Accumulate),
        "auto" => None,
        other => {
            return Err(Error::Type(format!(
                "Failed to read the 'composite' property from '{dictionary}': The provided value '{other}' is not a \
                 valid enum value of type CompositeOperationOrAuto."
            )));
        }
    })
}

/// `KeyframeOffset?` — `(double or TimelineRangeOffset or DOMString)?`.
fn raw_offset<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>, dictionary: &str) -> Fallible<RawOffset<'s>> {
    if v.is_null() || v.is_undefined() {
        return Ok(RawOffset::Null);
    }
    if let Some(o) = v.as_object() {
        let fail = |name: &str, m: &str| {
            Error::Type(format!(
                "Failed to read the 'offset' property from '{dictionary}': Failed to read the '{name}' property from \
                 'TimelineRangeOffset': {m}"
            ))
        };
        let v = get(cx, o, "offset")?;
        let offset = if v.is_undefined() {
            None
        } else {
            let n = downcast_interface::<StyleValue>(cx, v, "CSSNumericValue");
            Some(n.ok_or_else(|| fail("offset", "Failed to convert value to 'CSSNumericValue'."))?)
        };
        let v = get(cx, o, "rangeName")?;
        let mut named = false;
        if !v.is_undefined() {
            let name = text(cx, v).map_err(|e| match e {
                Error::Type(m) => fail("rangeName", &m),
                e => e,
            })?;
            named = name != "none";
            if named && !RANGES.contains(&name.as_str()) {
                let m = format!("The provided value '{name}' is not a valid enum value of type TimelineRange.");
                return Err(fail("rangeName", &m));
            }
        }
        return Ok(RawOffset::Dictionary { offset, named });
    }
    if v.kind(cx) == ValueKind::Number {
        let x = v.to_number(cx).map_err(|e| thrown(cx, e))?;
        if !x.is_finite() {
            return Err(Error::Type(format!(
                "Failed to read the 'offset' property from '{dictionary}': The provided double value is non-finite."
            )));
        }
        return Ok(RawOffset::Number(x));
    }
    Ok(RawOffset::Text(member_text(cx, v, dictionary, "offset")?))
}

/// `ParseOffset`.
fn parse_offset(cx: &mut Scope<'_, '_>, raw: &RawOffset<'_>, ctx: &Context) -> Fallible<Option<Offset>> {
    match raw {
        RawOffset::Null => Ok(None),
        RawOffset::Number(x) => Ok(Some(Offset::Number(*x))),
        RawOffset::Text(t) => offset_text(t, ctx).ok_or_else(|| {
            Error::Type("timeline offset must be of the form [timeline-range-name] <percentage>".into())
        }),
        RawOffset::Dictionary { offset: None, .. } => {
            Err(Error::Type("timeline offset must be a range offset pair.  Missing the offset.".into()))
        }
        RawOffset::Dictionary { offset: Some(v), named } => {
            let percent = match v.snapshot(cx).and_then(|n| n.to_value()) {
                Some(Value::Numeric(x, Unit::Percent)) => Some(x),
                Some(Value::Math(m)) if m.category() == CalcCategory::Percent => m.value_if_known(),
                _ => None,
            };
            let x = percent.ok_or_else(|| {
                Error::Type(
                    "CSSNumericValue must be a percentage, resolvable at parse time, for a keyframe offset".into(),
                )
            })?;
            Ok(Some(if *named { Offset::Range } else { Offset::Number(x / 100.0) }))
        }
    }
}

/// `ParseOffsetFromCssText`: число, процент или имя диапазона с процентом. `Some(None)` — число
/// зависит от элемента (`sibling-index()`): смещения у кадра нет.
fn offset_text(t: &str, ctx: &Context) -> Option<Option<Offset>> {
    // Грамматика `opacity` — те же `ConsumeNumber` и `ConsumePercent` (`kAll`), в `double`.
    let number = parse_value(PropertyId::Opacity, t, ctx).and_then(|v| v.into_iter().next());
    match number {
        Some((_, Value::Numeric(x, _))) => return Some(Some(Offset::Number(x))),
        Some((_, Value::Math(m))) => {
            let scale = if m.category() == CalcCategory::Percent { 100.0 } else { 1.0 };
            return Some(m.value_if_known().map(|x| Offset::Number(x / scale)));
        }
        _ => {}
    }
    let mut p = Parser::new(t);
    let first = p.next().ok()?.clone();
    let out = match first {
        Token::Ident(name)
            if RANGES.iter().any(|n| name.eq_ignore_ascii_case(n)) =>
        {
            let Token::Percentage { .. } = p.next().ok()? else { return None };
            Offset::Range
        }
        _ => return None,
    };
    p.is_exhausted().then_some(Some(out))
}

/// Проверки порядка и границ смещений: порядок — раньше.
fn check_order(previous: &mut f64, x: f64) -> Fallible<()> {
    if x < *previous {
        return Err(Error::Type("Offsets must be monotonically non-decreasing.".into()));
    }
    *previous = x;
    Ok(())
}

fn check_range(x: f64) -> Fallible<()> {
    if (0.0..=1.0).contains(&x) {
        return Ok(());
    }
    Err(Error::Type("Offsets must be null or in the range [0,1].".into()))
}

/// Собственные имена-свойства кадра по кодовым единицам (`GetOwnPropertyNames`, `std::sort`),
/// кроме членов словаря и неанимируемых (`IsAnimatableKeyframeAttribute`).
fn property_names<'s>(cx: &mut Scope<'s, '_>, o: JsObject<'s>, ctx: &Context) -> Fallible<Vec<String>> {
    let mut names = o.own_names(cx)?;
    names.retain(|n| {
        !matches!(n.as_str(), "offset" | "float" | "composite" | "easing")
            && property_of_attribute(n, ctx.enabled).is_some_and(|p| animatable(&p))
    });
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    Ok(names)
}

/// Один элемент массива кадров (`ConvertArrayForm`, обход).
fn array_item<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>, ctx: &Context) -> Fallible<Item<'s>> {
    const DICTIONARY: &str = "BaseKeyframe";
    let mut item = Item { offset: RawOffset::Null, easing: "linear".into(), composite: None, values: Vec::new() };
    let Some(o) = v.as_object() else {
        if v.is_null() || v.is_undefined() {
            return Ok(item);
        }
        return Err(Error::Type("Keyframes must be objects, or null or undefined".into()));
    };
    let c = get(cx, o, "composite")?;
    if !c.is_undefined() {
        item.composite = composite(cx, c, DICTIONARY)?;
    }
    let e = get(cx, o, "easing")?;
    if !e.is_undefined() {
        item.easing = member_text(cx, e, DICTIONARY, "easing")?;
    }
    let f = get(cx, o, "offset")?;
    item.offset = raw_offset(cx, f, DICTIONARY)?;
    for name in property_names(cx, o, ctx)? {
        let value = get(cx, o, &name)?;
        // Значение-массив кадру массива не подходит.
        if value.as_object().is_some_and(|a| a.array_length().is_some()) {
            continue;
        }
        let value = text(cx, value)?;
        item.values.push((name, value));
    }
    Ok(item)
}

fn set_value(frame: &mut Keyframe, name: &str, value: &str, ctx: &Context) {
    if let Some(p) = property_of_attribute(name, ctx.enabled) {
        // Неразобранное значение Blink пропускает (с предупреждением в консоль).
        frame.set(p, value, ctx);
    }
}

/// `ConvertArrayForm` после обхода.
fn array_form(cx: &mut Scope<'_, '_>, items: Vec<Item<'_>>, ctx: &Context) -> Fallible<Vec<Keyframe>> {
    let mut previous = f64::NEG_INFINITY;
    let mut offsets = Vec::with_capacity(items.len());
    for item in &items {
        let offset = parse_offset(cx, &item.offset, ctx)?;
        if let Some(Offset::Number(x)) = offset {
            check_order(&mut previous, x)?;
        }
        offsets.push(offset);
    }
    for offset in &offsets {
        if let Some(Offset::Number(x)) = offset {
            check_range(*x)?;
        }
    }
    let mut out = Vec::with_capacity(items.len());
    for (item, offset) in items.into_iter().zip(offsets) {
        let mut frame = Keyframe::new(number(offset), TimingFunction::linear(), item.composite);
        for (name, value) in &item.values {
            set_value(&mut frame, name, value, ctx);
        }
        frame.easing = easing(&item.easing, ctx)?;
        if offset != Some(Offset::Range) {
            out.push(frame);
        }
    }
    Ok(out)
}

fn number(offset: Option<Offset>) -> Option<f64> {
    match offset {
        Some(Offset::Number(x)) => Some(x),
        _ => None,
    }
}

/// Значение или последовательность (`(T or sequence<T>)`).
fn one_or_many<'s, T>(
    cx: &mut Scope<'s, '_>,
    v: JsValue<'s>,
    mut convert: impl FnMut(&mut Scope<'s, '_>, JsValue<'s>) -> Fallible<T>,
) -> Fallible<Vec<T>> {
    let mut out = Vec::new();
    // Массив Blink читает по индексам, без `@@iterator` (`NativeValueTraits<IDLSequence>`).
    if let Some((o, length)) = v.as_object().and_then(|o| Some((o, o.array_length()?))) {
        for i in 0..length {
            let item = get(cx, o, &i.to_string())?;
            out.push(convert(cx, item)?);
        }
        return Ok(out);
    }
    if let Some(o) = v.as_object()
        && o.iterate(cx, |cx, item| {
            out.push(convert(cx, item)?);
            Ok(())
        })?
    {
        return Ok(out);
    }
    Ok(vec![convert(cx, v)?])
}

/// `ConvertObjectForm`.
fn object_form<'s>(cx: &mut Scope<'s, '_>, o: JsObject<'s>, ctx: &Context) -> Fallible<Vec<Keyframe>> {
    const DICTIONARY: &str = "BasePropertyIndexedKeyframe";
    let c = get(cx, o, "composite")?;
    let composites =
        if c.is_undefined() { Vec::new() } else { one_or_many(cx, c, |cx, v| composite(cx, v, DICTIONARY))? };
    let e = get(cx, o, "easing")?;
    let easings = if e.is_undefined() {
        Vec::new()
    } else {
        one_or_many(cx, e, |cx, v| member_text(cx, v, DICTIONARY, "easing"))?
    };
    let f = get(cx, o, "offset")?;
    let raw = if f.is_undefined() || f.is_null() {
        Vec::new()
    } else {
        one_or_many(cx, f, |cx, v| raw_offset(cx, v, DICTIONARY))?
    };
    // Список Blink разбирает до конца (`ExtractPropertyIndexedKeyframeOffsets`): из нескольких
    // ошибок остаётся последняя.
    let mut offsets = Ok(Vec::with_capacity(raw.len()));
    for r in &raw {
        match (parse_offset(cx, r, ctx), &mut offsets) {
            (Ok(o), Ok(list)) => list.push(o),
            (Ok(_), Err(_)) => {}
            (Err(e), _) => offsets = Err(e),
        }
    }
    let offsets = offsets?;

    // Кадры по вычисленному смещению, в порядке смещений.
    let mut frames: Vec<(f64, Keyframe)> = Vec::new();
    for name in property_names(cx, o, ctx)? {
        let v = get(cx, o, &name)?;
        let values = one_or_many(cx, v, text)?;
        let last = values.len().saturating_sub(1);
        for (i, value) in values.iter().enumerate() {
            let at = if last == 0 { 1.0 } else { i as f64 / last as f64 };
            let k = match frames.binary_search_by(|(x, _)| x.total_cmp(&at)) {
                Ok(k) => k,
                Err(k) => {
                    frames.insert(k, (at, Keyframe::new(None, TimingFunction::linear(), None)));
                    k
                }
            };
            set_value(&mut frames[k].1, &name, value, ctx);
        }
    }

    let mut previous = 0.0;
    let mut out = Vec::with_capacity(frames.len());
    let count = frames.len();
    for (i, (_, mut frame)) in frames.into_iter().enumerate() {
        let offset = offsets.get(i).copied().flatten();
        if let Some(Offset::Number(x)) = offset {
            check_order(&mut previous, x)?;
            check_range(x)?;
        }
        frame.offset = number(offset);
        if !easings.is_empty() {
            frame.easing = easing(&easings[i % easings.len()], ctx)?;
        }
        if !composites.is_empty() {
            frame.composite = composites[i % composites.len()];
        }
        if offset != Some(Offset::Range) {
            out.push(frame);
        }
    }
    for e in easings.iter().skip(count) {
        easing(e, ctx)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{Offset, offset_text};
    use untra_css::Context;

    /// Формы смещения: число, процент, диапазон с процентом; прочее — ошибка.
    #[test]
    fn offsets_from_text() {
        let ctx = Context { enabled: &|_| true, ua_sheet: false, quirks: false };
        let parse = |t| offset_text(t, &ctx);
        let number = |x| Some(Some(Offset::Number(x)));
        assert_eq!(parse(" 0.5 "), number(0.5));
        assert_eq!(parse("25%"), number(0.25));
        // В `double`, а не из `float` разборщика.
        assert_eq!(parse("0.1"), number(0.1));
        assert_eq!(parse("33.3%"), number(33.3 / 100.0));
        assert_eq!(parse("calc(0.25 * 2)"), number(0.5));
        assert_eq!(parse("calc(10% + 20%)"), number(0.3));
        assert_eq!(parse("entry 10%"), Some(Some(Offset::Range)));
        for bad in ["", "x", "entry", "10px", "0.5 0.5", "true", "inherit", "calc(1px)"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
