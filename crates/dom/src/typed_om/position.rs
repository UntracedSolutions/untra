// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/cssom/):
//   css_position_value.cc

//! `CSSPositionValue`.

use super::{Data, MathOp, StyleValue};
use crate::Dom;
use untra_bindings::{CSSNumericValueOrDouble, CSSPositionValueMethods};
use untra_css::{BaseType, Sep, Unit, Value, ValueId};
use untra_js::{Error, Fallible, Gc, Member, Scope};

/// `IsValidPositionCoord`.
fn check(cx: &mut Scope<'_, '_>, v: Gc<'_, StyleValue>, axis: &str) -> Fallible<()> {
    if v.numeric_type(cx).is_some_and(|t| t.matches_base_or_percentage(BaseType::Length)) {
        return Ok(());
    }
    Err(Error::Type(format!("Must pass length or percentage to {axis} in CSSPositionValue")))
}

impl StyleValue {
    fn position<'s>(cx: &mut Scope<'s, '_>, x: Gc<'s, Self>, y: Gc<'s, Self>) -> Fallible<Gc<'s, Self>> {
        check(cx, x, "x")?;
        check(cx, y, "y")?;
        let v = StyleValue::new(cx, Data::Position { x: Member::empty(), y: Member::empty() });
        v.coordinate(false).inspect(|m| m.set(cx, Some(x)));
        v.coordinate(true).inspect(|m| m.set(cx, Some(y)));
        Ok(v)
    }

    fn coordinate(&self, vertical: bool) -> Option<&Member<StyleValue>> {
        match &self.data {
            Data::Position { x, y } => Some(if vertical { y } else { x }),
            _ => None,
        }
    }

    /// `CSSPositionValue::FromCSSValue`: пара координат.
    pub(crate) fn position_from_value<'s>(cx: &mut Scope<'s, '_>, v: &Value) -> Option<Gc<'s, Self>> {
        let Value::List(Sep::Space, pair) = v else { return None };
        let [x, y] = &pair[..] else { return None };
        let (x, y) = (from_single_value(cx, x)?, from_single_value(cx, y)?);
        StyleValue::position(cx, x, y).ok()
    }

    /// `CSSPositionValue::ToCSSValue`.
    pub(super) fn position_to_value(&self, cx: &mut Scope<'_, '_>) -> Option<Value> {
        let (x, y) = (self.coordinate(false)?.get(cx)?, self.coordinate(true)?.get(cx)?);
        let (x, y) = (x.snapshot(cx)?.to_value()?, y.snapshot(cx)?.to_value()?);
        Some(Value::List(Sep::Space, vec![x, y]))
    }
}

/// `FromSingleValue`: сторона, смещение или смещение от стороны.
fn from_single_value<'s>(cx: &mut Scope<'s, '_>, v: &Value) -> Option<Gc<'s, StyleValue>> {
    match v {
        Value::Ident(side) => {
            let percent = match side {
                ValueId::Left | ValueId::Top => 0.0,
                ValueId::Center => 50.0,
                ValueId::Right | ValueId::Bottom => 100.0,
                _ => return None,
            };
            Some(StyleValue::unit(cx, percent, Unit::Percent))
        }
        Value::List(Sep::Space, pair) => {
            let [Value::Ident(side), offset] = &pair[..] else { return None };
            let offset = StyleValue::number_from_value(cx, offset)?;
            match side {
                ValueId::Left | ValueId::Top => Some(offset),
                ValueId::Right | ValueId::Bottom => {
                    let whole = StyleValue::unit(cx, 100.0, Unit::Percent);
                    let offset = StyleValue::negate(offset, cx);
                    let parts = [whole, offset].map(CSSNumericValueOrDouble::CSSNumericValue);
                    StyleValue::math(cx, MathOp::Sum, parts).ok()
                }
                _ => None,
            }
        }
        v => StyleValue::number_from_value(cx, v),
    }
}

impl CSSPositionValueMethods<Dom> for StyleValue {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, x: Gc<'s, Self>, y: Gc<'s, Self>) -> Fallible<Gc<'s, Self>> {
        StyleValue::position(cx, x, y)
    }
    fn x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Self> {
        this.coordinate(false).and_then(|m| m.get(cx)).unwrap_or(this)
    }
    fn set_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, Self>) -> Fallible<()> {
        check(cx, value, "x")?;
        this.coordinate(false).inspect(|m| m.set(cx, Some(value)));
        Ok(())
    }
    fn y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Self> {
        this.coordinate(true).and_then(|m| m.get(cx)).unwrap_or(this)
    }
    fn set_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, Self>) -> Fallible<()> {
        check(cx, value, "y")?;
        this.coordinate(true).inspect(|m| m.set(cx, Some(value)));
        Ok(())
    }
}
