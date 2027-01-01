// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/cssom/):
//   css_numeric_value.cc, css_unit_value.cc, css_math_*.h, css_numeric_array.h, css_unit_values.h

//! Члены `CSSNumericValue`, `CSSUnitValue`, `CSSMath*` и `CSSNumericArray`, видимые странице.

use super::numeric::Numberish;
use super::{Data, MathOp, NumericArray, StyleValue};
use crate::Dom;
use crate::node::dom_err;
use untra_bindings::{
    CSSMathClampMethods, CSSMathInvertMethods, CSSMathMaxMethods, CSSMathMinMethods, CSSMathNegateMethods,
    CSSMathOperator, CSSMathProductMethods, CSSMathSumMethods, CSSMathValueMethods, CSSNumericArrayMethods,
    CSSNumericBaseType, CSSNumericType, CSSNumericValueMethods, CSSNumericValueOrDouble, CSSUnitValueMethods,
};
use untra_css::{self as css, BaseType, Numeric};
use untra_js::{Error, Fallible, Gc, GcCell, Scope};

/// Операнд `CSSMath*` номер `i`; число операндов задаёт конструктор.
fn operand<'s>(this: Gc<'s, StyleValue>, cx: &mut Scope<'s, '_>, i: usize) -> Numberish<'s> {
    CSSNumericValueOrDouble::CSSNumericValue(this.operand(cx, i).unwrap_or(this))
}

impl CSSNumericValueMethods<Dom> for StyleValue {
    fn add<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, values: Vec<Numberish<'s>>) -> Fallible<Gc<'s, Self>> {
        StyleValue::combine(this, cx, MathOp::Sum, false, values)
    }
    fn sub<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, values: Vec<Numberish<'s>>) -> Fallible<Gc<'s, Self>> {
        StyleValue::combine(this, cx, MathOp::Sum, true, values)
    }
    fn mul<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, values: Vec<Numberish<'s>>) -> Fallible<Gc<'s, Self>> {
        StyleValue::combine(this, cx, MathOp::Product, false, values)
    }
    fn div<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, values: Vec<Numberish<'s>>) -> Fallible<Gc<'s, Self>> {
        StyleValue::combine(this, cx, MathOp::Product, true, values)
    }
    fn min<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, values: Vec<Numberish<'s>>) -> Fallible<Gc<'s, Self>> {
        StyleValue::combine(this, cx, MathOp::Min, false, values)
    }
    fn max<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, values: Vec<Numberish<'s>>) -> Fallible<Gc<'s, Self>> {
        StyleValue::combine(this, cx, MathOp::Max, false, values)
    }
    fn equals<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, values: Vec<Numberish<'s>>) -> bool {
        let Some(own) = this.snapshot(cx) else { return false };
        values.into_iter().all(|v| {
            let v = StyleValue::from_numberish(cx, v);
            v.snapshot(cx).is_some_and(|v| own.equals(&v))
        })
    }
    fn to<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, unit: String) -> Fallible<Gc<'s, Self>> {
        this.convert(cx, &unit)
    }
    fn to_sum<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, units: Vec<String>) -> Fallible<Gc<'s, Self>> {
        this.convert_to_sum(cx, &units)
    }
    /// `CSSNumericValue::type`: в словаре только ненулевые показатели.
    fn type_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> CSSNumericType {
        let ty = this.numeric_type(cx).unwrap_or_default();
        let of = |b: BaseType| Some(ty.exponent(b)).filter(|e| *e != 0);
        CSSNumericType {
            angle: of(BaseType::Angle),
            flex: of(BaseType::Flex),
            frequency: of(BaseType::Frequency),
            length: of(BaseType::Length),
            percent: of(BaseType::Percent),
            percent_hint: ty.percent_hint().map(|b| match b {
                BaseType::Length => CSSNumericBaseType::Length,
                BaseType::Angle => CSSNumericBaseType::Angle,
                BaseType::Time => CSSNumericBaseType::Time,
                BaseType::Frequency => CSSNumericBaseType::Frequency,
                BaseType::Resolution => CSSNumericBaseType::Resolution,
                BaseType::Flex => CSSNumericBaseType::Flex,
                BaseType::Percent => CSSNumericBaseType::Percent,
            }),
            resolution: of(BaseType::Resolution),
            time: of(BaseType::Time),
        }
    }
    fn static_parse<'s>(cx: &mut Scope<'s, '_>, css_text: String) -> Fallible<Gc<'s, Self>> {
        Numeric::parse(&css_text)
            .and_then(|n| StyleValue::from_numeric(cx, &n))
            .ok_or_else(|| dom_err("SyntaxError", "Invalid math expression"))
    }
}

impl CSSUnitValueMethods<Dom> for StyleValue {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, value: f64, unit: String) -> Fallible<Gc<'s, Self>> {
        match css::unit_from_name(&unit) {
            Some(u) => Ok(StyleValue::unit(cx, value, u)),
            None => Err(Error::Type(format!("Invalid unit: {unit}"))),
        }
    }
    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.as_unit(cx).map_or(0.0, |(v, _)| v)
    }
    fn set_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        if let Data::Unit { value: held, .. } = &this.data {
            GcCell::set(held, cx, value);
        }
    }
    fn unit<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.as_unit(cx).map(|(_, u)| css::unit_name(u).to_string()).unwrap_or_default()
    }
}

impl CSSMathValueMethods<Dom> for StyleValue {
    fn operator<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> CSSMathOperator {
        match this.math_op() {
            Some(MathOp::Product) => CSSMathOperator::Product,
            Some(MathOp::Negate) => CSSMathOperator::Negate,
            Some(MathOp::Invert) => CSSMathOperator::Invert,
            Some(MathOp::Min) => CSSMathOperator::Min,
            Some(MathOp::Max) => CSSMathOperator::Max,
            Some(MathOp::Clamp) => CSSMathOperator::Clamp,
            Some(MathOp::Sum) | None => CSSMathOperator::Sum,
        }
    }
}

impl CSSMathSumMethods<Dom> for StyleValue {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, args: Vec<Numberish<'s>>) -> Fallible<Gc<'s, Self>> {
        StyleValue::math(cx, MathOp::Sum, args)
    }
    fn values<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NumericArray> {
        StyleValue::values_array(this, cx)
    }
}

impl CSSMathProductMethods<Dom> for StyleValue {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, args: Vec<Numberish<'s>>) -> Fallible<Gc<'s, Self>> {
        StyleValue::math(cx, MathOp::Product, args)
    }
    fn values<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NumericArray> {
        StyleValue::values_array(this, cx)
    }
}

impl CSSMathMinMethods<Dom> for StyleValue {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, args: Vec<Numberish<'s>>) -> Fallible<Gc<'s, Self>> {
        StyleValue::math(cx, MathOp::Min, args)
    }
    fn values<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NumericArray> {
        StyleValue::values_array(this, cx)
    }
}

impl CSSMathMaxMethods<Dom> for StyleValue {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, args: Vec<Numberish<'s>>) -> Fallible<Gc<'s, Self>> {
        StyleValue::math(cx, MathOp::Max, args)
    }
    fn values<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NumericArray> {
        StyleValue::values_array(this, cx)
    }
}

impl CSSMathNegateMethods<Dom> for StyleValue {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, arg: Numberish<'s>) -> Fallible<Gc<'s, Self>> {
        let v = StyleValue::from_numberish(cx, arg);
        Ok(StyleValue::unary(cx, MathOp::Negate, v))
    }
    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Numberish<'s> {
        operand(this, cx, 0)
    }
}

impl CSSMathInvertMethods<Dom> for StyleValue {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, arg: Numberish<'s>) -> Fallible<Gc<'s, Self>> {
        let v = StyleValue::from_numberish(cx, arg);
        Ok(StyleValue::unary(cx, MathOp::Invert, v))
    }
    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Numberish<'s> {
        operand(this, cx, 0)
    }
}

impl CSSMathClampMethods<Dom> for StyleValue {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        lower: Numberish<'s>,
        value: Numberish<'s>,
        upper: Numberish<'s>,
    ) -> Fallible<Gc<'s, Self>> {
        StyleValue::math(cx, MathOp::Clamp, [lower, value, upper])
    }
    fn lower<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Numberish<'s> {
        operand(this, cx, 0)
    }
    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Numberish<'s> {
        operand(this, cx, 1)
    }
    fn upper<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Numberish<'s> {
        operand(this, cx, 2)
    }
}

impl CSSNumericArrayMethods<Dom> for NumericArray {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.len(cx) as u32
    }
    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, StyleValue>> {
        this.at(cx, index as usize)
    }
}
