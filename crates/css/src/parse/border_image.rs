// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/):
//   properties/css_parsing_utils.cc (ConsumeBorderImageRepeat, ConsumeBorderImageSlice,
//     ConsumeBorderImageWidth, ConsumeBorderImageOutset, ConsumeBorderImageComponents,
//     ConsumeWebkitBorderImage)
//   properties/shorthands/shorthands_custom.cc (BorderImage, WebkitMaskBoxImage: ParseShorthand)
//   css_border_image.cc (CreateBorderImageValue)

//! Разбор `border-image`, `-webkit-mask-box-image`, `-webkit-border-image` и их частей
//! `-repeat`, `-slice`, `-width` и `-outset`. Значение части — всегда список, даже из
//! одного элемента: у Blink это пара и четвёрка (`CSSValuePair`, `CSSQuadValue`), и Typed OM
//! отличает их от одиночного значения, записанного через `StylePropertyMap`. Стороны, которые
//! сериализация пары и четвёрки опускает, не хранятся.

use super::{Bound, Context, P, Parsed, R, border_image_initial, ident_value, length_percent, misc, number, percent, slash};
use crate::PropertyId as Id;
use crate::keywords::ValueId as K;
use crate::value::{Sep, Value};

/// `ConsumeBorderImageRepeat`.
pub(super) fn repeat(p: &mut P, ctx: &Context) -> R<Value> {
    sides(2, || ident_value(p, ctx, &[K::Stretch, K::Repeat, K::Space, K::Round])).map(list)
}

/// `ConsumeBorderImageSlice`: `fill` — до или после чисел, сериализуется последним;
/// `default_fill` (`DefaultFill::kFill`) — есть и без слова.
pub(super) fn slice(p: &mut P, ctx: &Context, default_fill: bool) -> R<Value> {
    let before = ident_value(p, ctx, &[K::Fill]);
    let mut out = sides(4, || percent(p, Bound::NonNegative).or_else(|| number(p, Bound::NonNegative)))?;
    let after = ident_value(p, ctx, &[K::Fill]);
    if before.is_some() && after.is_some() {
        return None;
    }
    out.extend(before.or(after).or(default_fill.then_some(Value::Ident(K::Fill))));
    Some(list(out))
}

/// `ConsumeBorderImageWidth`.
pub(super) fn width(p: &mut P, ctx: &Context) -> R<Value> {
    sides(4, || {
        number(p, Bound::NonNegative)
            .or_else(|| length_percent(p, ctx, Bound::NonNegative, true))
            .or_else(|| ident_value(p, ctx, &[K::Auto]))
    })
    .map(list)
}

/// `ConsumeBorderImageOutset`.
pub(super) fn outset(p: &mut P, ctx: &Context) -> R<Value> {
    sides(4, || number(p, Bound::NonNegative).or_else(|| length_percent(p, ctx, Bound::NonNegative, false))).map(list)
}

/// Части в порядке longhands `border-image`: источник, срез, ширина, вынос, повтор.
type Parts = [Option<Value>; 5];

/// `ConsumeBorderImageComponents`: источник, повтор и `срез [/ ширина? [/ вынос]]` в любом порядке.
/// Где Blink выходит из цикла, оставив неразобранный остаток, здесь — отказ.
fn components(p: &mut P, ctx: &Context, default_fill: bool) -> R<Parts> {
    let mut parts = Parts::default();
    loop {
        if parts[0].is_none() && let Some(v) = misc::image_or_none(p, ctx) {
            parts[0] = Some(v);
        } else if parts[4].is_none() && let Some(v) = repeat(p, ctx) {
            parts[4] = Some(v);
        } else if parts[1].is_none() {
            parts[1] = Some(slice(p, ctx, default_fill)?);
            if slash(p) {
                parts[2] = width(p, ctx);
                if slash(p) {
                    parts[3] = Some(outset(p, ctx)?);
                } else if parts[2].is_none() {
                    return None;
                }
            }
        } else {
            return None;
        }
        if p.is_exhausted() {
            return Some(parts);
        }
    }
}

/// `BorderImage::ParseShorthand` и `WebkitMaskBoxImage::ParseShorthand`: пропущенная часть —
/// своё начальное значение у рамки и `initial` у маски, где срез всегда с `fill`.
pub(super) fn shorthand(prop: Id, p: &mut P, ctx: &Context) -> R<Parsed> {
    let mask = prop == Id::WebkitMaskBoxImage;
    let parts = components(p, ctx, mask)?;
    Some(if mask {
        let part = |(&l, v): (&Id, Option<Value>)| (l, v.unwrap_or(Value::Ident(K::Initial)));
        prop.longhands().iter().zip(parts).map(part).collect()
    } else {
        border_image_initial().into_iter().zip(parts).map(|((l, init), v)| (l, v.unwrap_or(init))).collect()
    })
}

/// `ConsumeWebkitBorderImage` и `CreateBorderImageValue`: одно значение из заданных частей.
pub(super) fn webkit(p: &mut P, ctx: &Context) -> R<Value> {
    let [source, slice, width, outset, repeat] = components(p, ctx, true)?;
    let sides = if width.is_some() || outset.is_some() {
        Some(Value::List(Sep::Slash, [slice, width, outset].into_iter().flatten().collect()))
    } else {
        slice
    };
    Some(list([source, sides, repeat].into_iter().flatten().collect()))
}

fn list(items: Vec<Value>) -> Value {
    Value::List(Sep::Space, items)
}

/// От одной до `max` сторон подряд без повторов, которые опускает сериализация: левая равна
/// правой, нижняя — верхней, правая — верхней.
fn sides(max: usize, mut side: impl FnMut() -> R<Value>) -> R<Vec<Value>> {
    let mut out = vec![side()?];
    while out.len() < max
        && let Some(v) = side()
    {
        out.push(v);
    }
    while let [.., last] = &out[..]
        && let Some(same) = [None, Some(0), Some(0), Some(1)][out.len() - 1]
        && out[same] == *last
    {
        out.pop();
    }
    Some(out)
}
