// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/):
//   properties/css_parsing_utils.cc (ConsumeBorderImageRepeat, ConsumeBorderImageSlice,
//     ConsumeBorderImageWidth, ConsumeBorderImageOutset)

//! Разбор `border-image-repeat`, `-slice`, `-width` и `-outset`. Значение — всегда список, даже из
//! одного элемента: у Blink это пара и четвёрка (`CSSValuePair`, `CSSQuadValue`), и Typed OM
//! отличает их от одиночного значения, записанного через `StylePropertyMap`. Стороны, которые
//! сериализация пары и четвёрки опускает, не хранятся.

use super::{Bound, Context, P, R, ident_value, length_percent, number, percent};
use crate::keywords::ValueId as K;
use crate::value::{Sep, Value};

/// `ConsumeBorderImageRepeat`.
pub(super) fn repeat(p: &mut P, ctx: &Context) -> R<Value> {
    sides(2, || ident_value(p, ctx, &[K::Stretch, K::Repeat, K::Space, K::Round])).map(list)
}

/// `ConsumeBorderImageSlice`: `fill` — до или после чисел, сериализуется последним.
pub(super) fn slice(p: &mut P, ctx: &Context) -> R<Value> {
    let before = ident_value(p, ctx, &[K::Fill]);
    let mut out = sides(4, || percent(p, Bound::NonNegative).or_else(|| number(p, Bound::NonNegative)))?;
    let after = ident_value(p, ctx, &[K::Fill]);
    if before.is_some() && after.is_some() {
        return None;
    }
    out.extend(before.or(after));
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
