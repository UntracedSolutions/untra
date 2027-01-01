// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/cssom/):
//   css_numeric_value.cc, css_unit_value.cc, css_math_*.cc, css_numeric_array.h

//! `CSSNumericValue` и производные: создание, арифметика, снимок дерева.

use super::{Data, MathOp, Shape, StyleValue};
use crate::Dom;
use crate::node::dom_err;
use untra_bindings::CSSNumericValueOrDouble;
use untra_css::{self as css, Numeric, NumericType, SumError, Unit};
use untra_js::{Error, Fallible, Gc, GcCell, Member, MemberVec, Scope, Trace, Wrappable, WrapperSlot};

/// `CSSNumberish`.
pub(crate) type Numberish<'s> = CSSNumericValueOrDouble<'s, Dom>;

/// Пределы снимка дерева. Страница строит дерево любой глубины, а общий операнд
/// (`new CSSMathSum(a, a)`) удваивает снимок на каждом уровне; обход рекурсивный, поэтому
/// дерево больше предела считается невыразимым.
const MAX_DEPTH: u32 = 1024;
const MAX_NODES: u32 = 1 << 20;

/// `CSSNumericArray`: вид на операнды `CSSMathSum` и подобных.
#[derive(Trace)]
pub struct NumericArray {
    wrapper: WrapperSlot,
    owner: Member<StyleValue>,
}

impl Wrappable for NumericArray {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "CSSNumericArray"
    }
}

impl NumericArray {
    pub(super) fn len(&self, cx: &mut Scope<'_, '_>) -> usize {
        self.owner.get(cx).map_or(0, |o| o.operand_count(cx))
    }

    pub(super) fn at<'s>(&self, cx: &mut Scope<'s, '_>, i: usize) -> Option<Gc<'s, StyleValue>> {
        self.owner.get(cx)?.operand(cx, i)
    }
}

impl Shape {
    fn unit(u: Unit) -> Shape {
        Shape { ty: NumericType::of_unit(u), depth: 0, nodes: 1 }
    }
}

fn incompatible() -> Error {
    Error::Type("Incompatible types".into())
}

/// `CSSMathVariadic`: конструкторы без операндов.
fn no_arguments() -> Error {
    dom_err("SyntaxError", "Arguments can't be empty")
}

impl StyleValue {
    pub(crate) fn unit<'s>(cx: &mut Scope<'s, '_>, value: f64, unit: Unit) -> Gc<'s, StyleValue> {
        StyleValue::new(cx, Data::Unit { value: GcCell::new(value), unit })
    }

    /// `CSSNumericValue::FromNumberish`.
    pub(crate) fn from_numberish<'s>(cx: &mut Scope<'s, '_>, v: Numberish<'s>) -> Gc<'s, StyleValue> {
        match v {
            CSSNumericValueOrDouble::Double(v) => StyleValue::unit(cx, v, Unit::Number),
            CSSNumericValueOrDouble::CSSNumericValue(v) => v,
        }
    }

    /// Значение и единица `CSSUnitValue`.
    pub(crate) fn as_unit(&self, cx: &mut Scope<'_, '_>) -> Option<(f64, Unit)> {
        match &self.data {
            Data::Unit { value, unit } => Some((value.get(cx), *unit)),
            _ => None,
        }
    }

    pub(super) fn math_op(&self) -> Option<MathOp> {
        match &self.data {
            Data::Math { op, .. } => Some(*op),
            _ => None,
        }
    }

    pub(super) fn operand_count(&self, cx: &mut Scope<'_, '_>) -> usize {
        match &self.data {
            Data::Math { operands, .. } => operands.len(cx),
            _ => 0,
        }
    }

    pub(super) fn operand<'s>(&self, cx: &mut Scope<'s, '_>, i: usize) -> Option<Gc<'s, StyleValue>> {
        match &self.data {
            Data::Math { operands, .. } => operands.get(cx, i),
            _ => None,
        }
    }

    /// Тип и размер числа; у нечисловых видов — `None`.
    fn shape(&self, cx: &mut Scope<'_, '_>) -> Option<Shape> {
        match &self.data {
            Data::Unit { unit, .. } => Some(Shape::unit(*unit)),
            Data::Math { shape, .. } => Some(shape.get(cx)),
            _ => None,
        }
    }

    /// `CSSNumericValue::Type`.
    pub(crate) fn numeric_type(&self, cx: &mut Scope<'_, '_>) -> Option<NumericType> {
        self.shape(cx).map(|s| s.ty)
    }

    /// Пустой узел: операнды добавляет `push_operand`, тип считает `finish`.
    fn open_math<'s>(cx: &mut Scope<'s, '_>, op: MathOp) -> Gc<'s, StyleValue> {
        StyleValue::new(
            cx,
            Data::Math {
                op,
                operands: MemberVec::new(),
                shape: GcCell::new(Shape::default()),
                array: Member::empty(),
            },
        )
    }

    fn push_operand(&self, cx: &mut Scope<'_, '_>, v: Gc<'_, StyleValue>) {
        if let Data::Math { operands, .. } = &self.data {
            operands.push(cx, v);
        }
    }

    /// `TypeCheck` и конструктор: тип узла по операндам.
    fn finish<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        let Data::Math { op, shape, .. } = &this.data else { return Ok(this) };
        let mut total: Option<Shape> = None;
        for i in 0..this.operand_count(cx) {
            let Some(s) = this.operand(cx, i).and_then(|v| v.shape(cx)) else { continue };
            total = Some(match total {
                None => s,
                Some(t) => Shape {
                    ty: match op {
                        MathOp::Product => t.ty.multiply(s.ty),
                        _ => t.ty.checked_add(s.ty),
                    }
                    .ok_or_else(incompatible)?,
                    depth: t.depth.max(s.depth),
                    nodes: t.nodes.saturating_add(s.nodes),
                },
            });
        }
        let mut total = total.ok_or_else(no_arguments)?;
        if *op == MathOp::Invert {
            total.ty = total.ty.negated();
        }
        total.depth = total.depth.saturating_add(1);
        total.nodes = total.nodes.saturating_add(1);
        shape.set(cx, total);
        Ok(this)
    }

    /// Конструкторы `CSSMath*` и узлы из `calc()`.
    pub(super) fn math<'s>(
        cx: &mut Scope<'s, '_>,
        op: MathOp,
        args: impl IntoIterator<Item = Numberish<'s>>,
    ) -> Fallible<Gc<'s, StyleValue>> {
        let node = StyleValue::open_math(cx, op);
        for arg in args {
            let v = StyleValue::from_numberish(cx, arg);
            node.push_operand(cx, v);
        }
        StyleValue::finish(node, cx)
    }

    /// `CSSMathNegate`, `CSSMathInvert`: один операнд, тип всегда есть.
    pub(super) fn unary<'s>(cx: &mut Scope<'s, '_>, op: MathOp, v: Gc<'s, StyleValue>) -> Gc<'s, StyleValue> {
        let node = StyleValue::open_math(cx, op);
        node.push_operand(cx, v);
        StyleValue::finish(node, cx).unwrap_or(node)
    }

    /// `CSSNumericValue::Negate`.
    pub(crate) fn negate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Self> {
        if let Some((v, u)) = this.as_unit(cx) {
            return StyleValue::unit(cx, -v, u);
        }
        match this.math_op() {
            Some(MathOp::Negate) => this.operand(cx, 0).unwrap_or(this),
            _ => StyleValue::unary(cx, MathOp::Negate, this),
        }
    }

    /// `CSSNumericValue::Invert`; `None` — деление на ноль.
    fn invert<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Self>> {
        if let Some((v, Unit::Number)) = this.as_unit(cx) {
            return (v != 0.0).then(|| StyleValue::unit(cx, 1.0 / v, Unit::Number));
        }
        Some(match this.math_op() {
            Some(MathOp::Invert) => this.operand(cx, 0).unwrap_or(this),
            _ => StyleValue::unary(cx, MathOp::Invert, this),
        })
    }

    /// `add`, `sub`, `mul`, `div`, `min`, `max`: `op` — вид результата, `inverse` — аргументы
    /// берутся обратными (`sub`, `div`).
    pub(super) fn combine<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        op: MathOp,
        inverse: bool,
        args: Vec<Numberish<'s>>,
    ) -> Fallible<Gc<'s, Self>> {
        let node = StyleValue::open_math(cx, op);
        // `PrependValueForArithmetic`: узел того же вида раскрывается.
        if this.math_op() == Some(op) {
            for i in 0..this.operand_count(cx) {
                if let Some(v) = this.operand(cx, i) {
                    node.push_operand(cx, v);
                }
            }
        } else {
            node.push_operand(cx, this);
        }
        for arg in args {
            let mut v = StyleValue::from_numberish(cx, arg);
            if inverse {
                v = match op {
                    MathOp::Product => {
                        StyleValue::invert(v, cx).ok_or_else(|| Error::Range("Can't divide-by-zero".into()))?
                    }
                    _ => StyleValue::negate(v, cx),
                };
            }
            node.push_operand(cx, v);
        }
        if let Some((v, u)) = node.simplified(cx, op) {
            return Ok(StyleValue::unit(cx, v, u));
        }
        StyleValue::finish(node, cx)
    }

    /// `MaybeSimplifyAsUnitValue` / `MaybeMultiplyAsUnitValue`.
    fn simplified(&self, cx: &mut Scope<'_, '_>, op: MathOp) -> Option<(f64, Unit)> {
        let (mut total, mut unit) = self.operand(cx, 0)?.as_unit(cx)?;
        if op == MathOp::Product {
            // `final_value = 1.0` до первого множителя.
            total *= 1.0;
        }
        for i in 1..self.operand_count(cx) {
            let (v, u) = self.operand(cx, i)?.as_unit(cx)?;
            if op == MathOp::Product {
                if u != Unit::Number {
                    if unit != Unit::Number {
                        return None;
                    }
                    unit = u;
                }
                total *= v;
                continue;
            }
            if u != unit {
                return None;
            }
            // `std::min(a, b)` и `std::max(a, b)`: при NaN остаётся `a`.
            total = match op {
                MathOp::Min if v < total => v,
                MathOp::Max if total < v => v,
                MathOp::Min | MathOp::Max => total,
                _ => total + v,
            };
        }
        Some((total, unit))
    }

    /// Снимок дерева; `None` — не число или дерево больше предела.
    pub(crate) fn snapshot(&self, cx: &mut Scope<'_, '_>) -> Option<Numeric> {
        let shape = self.shape(cx)?;
        (shape.depth <= MAX_DEPTH && shape.nodes <= MAX_NODES).then(|| self.snapshot_node(cx))?
    }

    fn snapshot_node(&self, cx: &mut Scope<'_, '_>) -> Option<Numeric> {
        if let Some((v, u)) = self.as_unit(cx) {
            return Some(Numeric::Unit(v, u));
        }
        let op = self.math_op()?;
        let mut parts = Vec::with_capacity(self.operand_count(cx));
        for i in 0..self.operand_count(cx) {
            parts.push(self.operand(cx, i)?.snapshot_node(cx)?);
        }
        Some(match op {
            MathOp::Sum => Numeric::Sum(parts),
            MathOp::Product => Numeric::Product(parts),
            MathOp::Min => Numeric::Min(parts),
            MathOp::Max => Numeric::Max(parts),
            MathOp::Negate => Numeric::Negate(Box::new(parts.pop()?)),
            MathOp::Invert => Numeric::Invert(Box::new(parts.pop()?)),
            MathOp::Clamp => Numeric::Clamp(Box::new(parts.try_into().ok()?)),
        })
    }

    /// Объекты по снимку (`CalcToNumericValue`); `None` — типы операндов несовместимы.
    pub(crate) fn from_numeric<'s>(cx: &mut Scope<'s, '_>, n: &Numeric) -> Option<Gc<'s, StyleValue>> {
        let (op, parts): (MathOp, &[Numeric]) = match n {
            Numeric::Unit(v, u) => return Some(StyleValue::unit(cx, *v, *u)),
            Numeric::Sum(v) => (MathOp::Sum, v),
            Numeric::Product(v) => (MathOp::Product, v),
            Numeric::Min(v) => (MathOp::Min, v),
            Numeric::Max(v) => (MathOp::Max, v),
            Numeric::Negate(v) => (MathOp::Negate, std::slice::from_ref(&**v)),
            Numeric::Invert(v) => (MathOp::Invert, std::slice::from_ref(&**v)),
            Numeric::Clamp(v) => (MathOp::Clamp, &v[..]),
        };
        let node = StyleValue::open_math(cx, op);
        for part in parts {
            let v = StyleValue::from_numeric(cx, part)?;
            node.push_operand(cx, v);
        }
        StyleValue::finish(node, cx).ok()
    }

    /// `CSSNumericValue::FromCSSValue`.
    pub(crate) fn number_from_value<'s>(cx: &mut Scope<'s, '_>, v: &css::Value) -> Option<Gc<'s, StyleValue>> {
        StyleValue::from_numeric(cx, &Numeric::from_value(v)?)
    }

    /// `CSSNumericValue::to(unit)`.
    pub(super) fn convert<'s>(&self, cx: &mut Scope<'s, '_>, name: &str) -> Fallible<Gc<'s, StyleValue>> {
        let unit = conversion_unit(name)?;
        match self.snapshot(cx).and_then(|n| n.to_unit(unit)) {
            Some(v) => Ok(StyleValue::unit(cx, v, unit)),
            None => Err(Error::Type(format!("Cannot convert to {name}"))),
        }
    }

    /// `CSSNumericValue::toSum(units)`.
    pub(super) fn convert_to_sum<'s>(&self, cx: &mut Scope<'s, '_>, names: &[String]) -> Fallible<Gc<'s, StyleValue>> {
        let units = names.iter().map(|n| conversion_unit(n)).collect::<Fallible<Vec<_>>>()?;
        let sum = self.snapshot(cx).ok_or(SumError::InvalidValue).and_then(|n| n.to_sum(&units));
        let parts = sum.map_err(|e| {
            Error::Type(
                match e {
                    SumError::InvalidValue => "Invalid value for conversion",
                    SumError::Leftover => "There were leftover terms that were not converted",
                }
                .into(),
            )
        })?;
        let node = StyleValue::open_math(cx, MathOp::Sum);
        for (v, u) in parts {
            let v = StyleValue::unit(cx, v, u);
            node.push_operand(cx, v);
        }
        StyleValue::finish(node, cx)
    }

    /// `values` у `CSSMathSum` и подобных (SameObject).
    pub(super) fn values_array<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NumericArray> {
        let held = match &this.data {
            Data::Math { array, .. } => array.get(cx),
            _ => None,
        };
        if let Some(a) = held {
            return a;
        }
        let a = Gc::new(cx, NumericArray { wrapper: WrapperSlot::new(), owner: Member::empty() });
        a.owner.set(cx, Some(this));
        if let Data::Math { array, .. } = &this.data {
            array.set(cx, Some(a));
        }
        a
    }
}

fn conversion_unit(name: &str) -> Fallible<Unit> {
    css::unit_from_name(name).ok_or_else(|| dom_err("SyntaxError", "Invalid unit for conversion"))
}
