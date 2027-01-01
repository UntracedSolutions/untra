// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/properties/):
//   longhands/longhands_custom.cc (ParseSingleValue: Perspective, PerspectiveOrigin, Rotate,
//     Scale, TransformOrigin, Translate; CanonicalizeAxis)
//   css_parsing_utils.cc (ConsumeTransformList, ConsumeTransformValue, ConsumePerspective,
//     ConsumeNumbers, ConsumeNumbersOrPercents, ConsumeTranslate3d, ConsumeAxis)
//   css/css_axis_value.cc (имя оси x, y, z у числовой оси)

//! Грамматики `transform`, `translate`, `rotate`, `scale`, `perspective`, `perspective-origin`
//! и `transform-origin`.
//!
//! `legacy` — разбор через алиас (`-webkit-transform`, `-webkit-perspective`,
//! `UseAliasParsing`): число без единицы в `perspective` — длина в `px`.

use cssparser::{ParseError, Parser, Token};

use super::font::angle;
use super::gradient::{angle as angle_or_zero, one_or_two_position, position};
use super::{Bound, Context, P, R, alpha, ident_value, length_percent, number};
use crate::calc::{self, CalcCategory, ValueRange};
use crate::keywords::ValueId as K;
use crate::value::{Sep, Unit, Value};

/// Число и единица литерала либо значение выражения, известное без раскладки
/// (`GetValueIfKnown`).
fn known(v: &Value) -> Option<f64> {
    match v {
        Value::Numeric(n, _) => Some(*n),
        Value::Math(m) => m.value_if_known(),
        _ => None,
    }
}

/// `HasPercentage`.
fn has_percent(v: &Value) -> bool {
    match v {
        Value::Numeric(_, u) => *u == Unit::Percent,
        Value::Math(m) => matches!(m.category(), CalcCategory::Percent | CalcCategory::LengthFunction),
        _ => false,
    }
}

/// Числовой литерал без единицы (`IsNumericLiteralValue` у числа).
fn literal_number(v: &Value) -> Option<f64> {
    match v {
        Value::Numeric(n, Unit::Number | Unit::Integer) => Some(*n),
        _ => None,
    }
}

fn comma(p: &mut P) -> bool {
    p.try_parse(|p| p.expect_comma()).is_ok()
}

/// `ConsumeLength(kAll)`.
fn length(p: &mut P, ctx: &Context) -> R<Value> {
    length_percent(p, ctx, Bound::All, false)
}

/// `ConsumeLengthOrPercent(kAll)`.
fn length_or_percent(p: &mut P, ctx: &Context) -> R<Value> {
    length_percent(p, ctx, Bound::All, true)
}

/// `ConsumeTransformList`: `none | <transform-function>+`.
pub(super) fn transform(p: &mut P, ctx: &Context, legacy: bool) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    let mut list = Vec::new();
    while !p.is_exhausted() {
        list.push(transform_function(p, ctx, legacy)?);
    }
    (!list.is_empty()).then_some(Value::List(Sep::Space, list))
}

/// `ConsumeTransformValue`: функция с аргументами через запятую; всё содержимое скобок
/// должно разобраться.
pub(super) fn transform_function(p: &mut P, ctx: &Context, legacy: bool) -> R<Value> {
    p.try_parse(|p| {
        let id = match p.next() {
            Ok(Token::Function(name)) => K::from_name(name),
            _ => None,
        }
        .ok_or(())?;
        p.parse_nested_block(|p| {
            transform_args(id, p, ctx, legacy)
                .filter(|_| p.is_exhausted())
                .map(|args| Value::Function(id, args))
                .ok_or_else(|| ParseError::<()>::custom(()))
        })
        .map_err(|_| ())
    })
    .ok()
}

/// Один аргумент или два через запятую (`skew`, `scale`, `translate`).
fn one_or_two(p: &mut P, f: impl Fn(&mut P) -> R<Value>) -> R<Vec<Value>> {
    let first = f(p)?;
    if !comma(p) {
        return Some(vec![first]);
    }
    Some(vec![first, f(p)?])
}

/// `n` значений через запятую (`ConsumeNumbers`, `ConsumeNumbersOrPercents`).
fn several(p: &mut P, n: usize, f: impl Fn(&mut P) -> R<Value>) -> R<Vec<Value>> {
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        if i > 0 && !comma(p) {
            return None;
        }
        out.push(f(p)?);
    }
    Some(out)
}

fn transform_args(id: K, p: &mut P, ctx: &Context, legacy: bool) -> R<Vec<Value>> {
    Some(match id {
        K::Rotate | K::RotateX | K::RotateY | K::RotateZ | K::SkewX | K::SkewY => {
            vec![angle_or_zero(p)?]
        }
        K::Skew => one_or_two(p, angle_or_zero)?,
        K::ScaleX | K::ScaleY | K::ScaleZ => vec![alpha(p)?],
        K::Scale => one_or_two(p, alpha)?,
        K::Perspective => vec![perspective_value(p, ctx, legacy)?],
        K::TranslateX | K::TranslateY => vec![length_or_percent(p, ctx)?],
        K::Translate => one_or_two(p, |p| length_or_percent(p, ctx))?,
        K::TranslateZ => vec![length(p, ctx)?],
        K::Matrix => several(p, 6, |p| number(p, Bound::All))?,
        K::Matrix3d => several(p, 16, |p| number(p, Bound::All))?,
        K::Scale3d => several(p, 3, alpha)?,
        K::Rotate3d => {
            let mut v = several(p, 3, |p| number(p, Bound::All))?;
            if !comma(p) {
                return None;
            }
            v.push(angle_or_zero(p)?);
            v
        }
        K::Translate3d => {
            let x = length_or_percent(p, ctx)?;
            if !comma(p) {
                return None;
            }
            let y = length_or_percent(p, ctx)?;
            if !comma(p) {
                return None;
            }
            vec![x, y, length(p, ctx)?]
        }
        _ => return None,
    })
}

/// Аргумент `perspective()` (`ConsumePerspective`): неотрицательная длина или `none`.
fn perspective_value(p: &mut P, ctx: &Context, legacy: bool) -> R<Value> {
    length_percent(p, ctx, Bound::NonNegative, false)
        .or_else(|| ident_value(p, ctx, &[K::None]))
        .or_else(|| unitless_px(p, legacy))
}

/// Число без единицы при разборе через алиас: известное значение — длина в `px`.
fn unitless_px(p: &mut P, legacy: bool) -> R<Value> {
    if !legacy {
        return None;
    }
    let n = known(&number(p, Bound::NonNegative)?)?;
    Some(Value::Numeric(n, Unit::Length("px")))
}

/// `Perspective::ParseSingleValue`: `none | <length [0,∞]>`.
pub(super) fn perspective(p: &mut P, ctx: &Context, legacy: bool) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    length_percent(p, ctx, Bound::NonNegative, false).or_else(|| unitless_px(p, legacy))
}

/// `PerspectiveOrigin::ParseSingleValue`: `<position>` без трёхзначной формы — всегда пара.
pub(super) fn perspective_origin(p: &mut P, ctx: &Context) -> R<Value> {
    let (x, y) = position(p, ctx)?;
    Some(Value::List(Sep::Space, vec![x, y]))
}

/// `TransformOrigin::ParseSingleValue`: одно- или двухзначная позиция (пара) и длина `z`.
pub(super) fn transform_origin(p: &mut P, ctx: &Context) -> R<Value> {
    let (x, y) = one_or_two_position(p, ctx)?;
    let mut out = vec![x, y];
    out.extend(length(p, ctx));
    Some(Value::List(Sep::Space, out))
}

/// `Translate::ParseSingleValue`: `none | <length-percentage> [<length-percentage> <length>?]?`.
/// Известный нулевой `z` опускается; нулевой `y` без процента — тоже, если `z` нет.
pub(super) fn translate(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    let mut out = vec![length_or_percent(p, ctx)?];
    if let Some(y) = length_or_percent(p, ctx) {
        let z = length(p, ctx).filter(|z| known(z) != Some(0.0));
        if known(&y) != Some(0.0) || has_percent(&y) || z.is_some() {
            out.push(y);
            out.extend(z);
        }
    }
    Some(Value::List(Sep::Space, out))
}

/// `ConsumeAxis`: `x | y | z | <number>{3}`. Числа разбираются по одному, как в Blink: при
/// неудаче уже разобранные остаются съеденными.
fn axis(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::X, K::Y, K::Z]) {
        return Some(v);
    }
    let x = number(p, Bound::All);
    let y = number(p, Bound::All);
    let z = number(p, Bound::All);
    Some(Value::List(Sep::Space, vec![x?, y?, z?]))
}

/// `CSSAxisValue`: у числовой оси из литералов единственная положительная составляющая
/// даёт имя `x`, `y` или `z`. `negative` — `CanonicalizeAxis` перевернул ось.
fn canonical_axis(axis: Value) -> (Value, bool) {
    let Value::List(_, ref items) = axis else { return (axis, false) };
    let [Some(mut x), Some(mut y), Some(mut z)] =
        [&items[0], &items[1], &items[2]].map(literal_number)
    else {
        return (axis, false);
    };
    // `CanonicalizeAxis`.
    let mut negative = true;
    if x < 0.0 && y == 0.0 && z == 0.0 {
        x = 1.0;
    } else if x == 0.0 && y < 0.0 && z == 0.0 {
        y = 1.0;
    } else if x == 0.0 && y == 0.0 && z < 0.0 {
        z = 1.0;
    } else {
        negative = false;
    }
    let name = if x > 0.0 && y == 0.0 && z == 0.0 {
        Some(K::X)
    } else if x == 0.0 && y > 0.0 && z == 0.0 {
        Some(K::Y)
    } else if x == 0.0 && y == 0.0 && z > 0.0 {
        Some(K::Z)
    } else {
        None
    };
    let v = match name {
        Some(id) => Value::Ident(id),
        None => Value::List(
            Sep::Space,
            [x, y, z].map(|n| Value::Numeric(n, Unit::Number)).to_vec(),
        ),
    };
    (v, negative)
}

/// `CSSPrimitiveValue::Multiply(-1)`: литерал меняет знак; выражение умножается на -1 с
/// упрощением (литерал после упрощения — без `calc()`).
fn negate(v: Value) -> R<Value> {
    match v {
        Value::Numeric(n, u) => Some(Value::Numeric(-n, u)),
        Value::Math(m) => {
            if let Some((n, u)) = m.literal() {
                return Some(Value::Numeric(-n, u));
            }
            let text = format!("calc({} * -1)", m.css_text());
            let m = calc::parse(&mut Parser::new(&text), false, ValueRange::All, &|c| {
                c == CalcCategory::Angle
            })?;
            Some(match m.literal() {
                Some((n, u)) => Value::Numeric(n, u),
                None => Value::Math(Box::new(m)),
            })
        }
        _ => None,
    }
}

/// `Rotate::ParseSingleValue`: `none | <angle> || [x | y | z | <number>{3}]`. Ось `z` не
/// выводится; отрицательная ось по одной координате переворачивается вместе с углом.
pub(super) fn rotate(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    let rotation = angle(p);
    let mut out = Vec::new();
    let mut negative = false;
    if let Some(a) = axis(p, ctx) {
        let (a, neg) = canonical_axis(a);
        negative = neg;
        if a != Value::Ident(K::Z) {
            out.push(a);
        }
    } else if rotation.is_none() {
        return None;
    }
    let rotation = match rotation {
        Some(r) => r,
        None => angle(p)?,
    };
    out.push(if negative { negate(rotation)? } else { rotation });
    Some(Value::List(Sep::Space, out))
}

/// `Scale::ParseSingleValue`: `none | [<number> | <percentage>]{1,3}`. `z`, равный литералу 1,
/// опускается; `y` — если он литерально равен `x`.
pub(super) fn scale(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    let x = alpha(p)?;
    let mut out = vec![x];
    if let Some(y) = alpha(p) {
        let z = alpha(p);
        match z {
            Some(z) if literal_number(&z) != Some(1.0) => {
                out.push(y);
                out.push(z);
            }
            _ => {
                let same = matches!(
                    (literal_number(&out[0]), literal_number(&y)),
                    (Some(a), Some(b)) if a == b
                );
                if !same {
                    out.push(y);
                }
            }
        }
    }
    Some(Value::List(Sep::Space, out))
}
