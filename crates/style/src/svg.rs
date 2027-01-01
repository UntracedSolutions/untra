// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   core/css/css_primitive_value.cc (ConvertToLength, CreateFromLength)

//! Вычисленные значения `d` и длин SVG: путь через `blink::Length`, как у Blink.

use css::{CalcCategory, Context, PropertyId, Unit, Value, ValueId, ValueRange, absolute_path};

use crate::calc::Expr;
use crate::values::{Bases, calc_value, evaluate, to_px};

/// `blink::Length` длины или процента.
enum Length {
    Fixed(f32),
    Percent(f32),
    /// `CalculationValue`; признак — неотрицательный диапазон (`IsNonNegative`).
    Calculated(Expr, bool),
}

impl Length {
    /// `CSSPrimitiveValue::ConvertToLength`; `None` — не длина или единица не переводится.
    fn of(v: &Value, b: &Bases, fold: bool) -> Option<Length> {
        match v {
            Value::Numeric(n, Unit::Percent) => Some(Length::Percent(*n as f32)),
            Value::Numeric(n, Unit::Length("px")) => Some(Length::Fixed(*n as f32)),
            Value::Numeric(n, Unit::Length(u)) => to_px(*n, u, b).map(|n| Length::Fixed(n as f32)),
            Value::Math(m) => match m.category() {
                CalcCategory::Length => evaluate(m, b, None).map(|n| Length::Fixed(n as f32)),
                CalcCategory::Percent => {
                    evaluate(m, b, Some(100.0)).map(|n| Length::Percent(n as f32))
                }
                // И число длины SVG (`stroke-width: calc(3)`): для `IsResolvableLength` не «длина»,
                // остаётся выражением из одних пикселей без зажима диапазоном.
                _ => calc_value(m, b, fold)
                    .map(|e| Length::Calculated(e, m.range() != ValueRange::All)),
            },
            _ => None,
        }
    }

    /// `CSSPrimitiveValue::CreateFromLength`: выражение без пикселей — процент.
    fn value(self) -> Option<Value> {
        let percent = |p: f32| Value::Numeric(f64::from(p), Unit::Percent);
        Some(match self {
            Length::Fixed(n) => Value::Numeric(f64::from(n), Unit::Length("px")),
            Length::Percent(p) => percent(p),
            Length::Calculated(Expr::Pp(p), non_negative) if p.pixels == 0.0 => {
                percent(if non_negative {
                    p.percent.max(0.0)
                } else {
                    p.percent
                })
            }
            Length::Calculated(e, _) => Value::Unparsed(e.css_text()?),
        })
    }
}

/// Свойства, чьё вычисленное значение считает `computed` этого модуля.
pub(crate) fn handles(p: PropertyId) -> bool {
    use PropertyId as P;
    matches!(
        p,
        P::D | P::StrokeWidth
            | P::StrokeDashoffset
            | P::StrokeDasharray
            | P::BaselineShift
            | P::X
            | P::Y
            | P::Cx
            | P::Cy
            | P::R
            | P::Rx
            | P::Ry
    )
}

/// Вычисленное значение свойства из `handles`. Выражения с процентом встают разбором своего
/// текста, как в `values::computed`.
pub(crate) fn computed(p: PropertyId, v: &Value, b: &Bases, ctx: &Context) -> Value {
    if let (PropertyId::BaselineShift, Value::Ident(ValueId::Baseline)) = (p, v) {
        return Value::Numeric(0.0, Unit::Length("px"));
    }
    let lengths = Lengths {
        b,
        fold: (ctx.enabled)("CSSCalcEarlyNaNAndInfFolding"),
    };
    let out = lengths.value(v).unwrap_or_else(|| v.clone());
    let text = out.css_text();
    css::parse_value(p, &text, ctx)
        .and_then(|parsed| parsed.into_iter().find(|(l, _)| l.resolve() == p))
        .map(|(_, v)| v)
        .filter(|v| has_unparsed(&out) && v.css_text() == text)
        .unwrap_or(out)
}

fn has_unparsed(v: &Value) -> bool {
    match v {
        Value::Unparsed(_) => true,
        Value::List(_, items) | Value::Function(_, items) => items.iter().any(has_unparsed),
        _ => false,
    }
}

struct Lengths<'a> {
    b: &'a Bases<'a>,
    fold: bool,
}

impl Lengths<'_> {
    fn length(&self, v: &Value) -> Option<Length> {
        Length::of(v, self.b, self.fold)
    }

    /// Длины, списки длин и путь; `None` — значение остаётся как есть.
    fn value(&self, v: &Value) -> Option<Value> {
        match v {
            Value::List(sep, items) => Some(Value::List(
                *sep,
                items
                    .iter()
                    .map(|i| self.value(i).unwrap_or_else(|| i.clone()))
                    .collect(),
            )),
            Value::Function(ValueId::Path, args) => {
                let [Value::String(path)] = &args[..] else {
                    return None;
                };
                Some(Value::Function(
                    ValueId::Path,
                    vec![Value::String(absolute_path(path))],
                ))
            }
            v => self.length(v)?.value(),
        }
    }
}
