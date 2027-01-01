// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/cssom/).

//! CSS Typed OM (Blink `core/css/cssom`). Все интерфейсы, производные от `CSSStyleValue`, — один
//! тип Rust [`StyleValue`], вид — [`Data`]. Вложенные значения — живые ссылки: страница видит
//! тот же объект (`sum.values[0] === unit`) и меняет его (`unit.value = 2`).
//! Вычисления идут над снимком дерева (`css::Numeric`).

mod factory;
mod keyword;
mod map;
mod numeric;
mod numeric_bindings;
mod position;
mod transform;
mod unparsed;

pub use map::StylePropertyMap;
pub use numeric::NumericArray;
pub(crate) use numeric::Numberish;
pub use transform::TransformComponent;
pub use unparsed::VariableReference;

use untra_css::{NumericType, PropertyId, Rgba, Unit, Value};
use untra_js::{Gc, GcCell, Member, MemberVec, Scope, Trace, Wrappable, WrapperSlot};

/// `CSSMathOperator` без `random` (признак `CSSRandomFunctionTypedOM` выключен).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MathOp {
    Sum,
    Product,
    Negate,
    Invert,
    Min,
    Max,
    Clamp,
}

/// Объект `CSSStyleValue` или производного интерфейса.
#[derive(Trace)]
pub struct StyleValue {
    wrapper: WrapperSlot,
    data: Data,
}

/// Вид значения (`CSSStyleValue::StyleValueType`).
#[derive(Trace)]
pub(crate) enum Data {
    /// `CSSKeywordValue`.
    Keyword(#[no_trace] GcCell<String>),
    /// `CSSUnitValue`.
    Unit {
        #[no_trace]
        value: GcCell<f64>,
        #[no_trace]
        unit: Unit,
    },
    /// `CSSMathValue`: операнды в порядке атрибутов (`lower`, `value`, `upper` у `clamp`).
    Math {
        #[no_trace]
        op: MathOp,
        operands: MemberVec<StyleValue>,
        /// Тип и размер дерева: известны, когда операнды собраны.
        #[no_trace]
        shape: GcCell<Shape>,
        /// `values` (SameObject).
        array: Member<NumericArray>,
    },
    /// `CSSPositionValue`.
    Position { x: Member<StyleValue>, y: Member<StyleValue> },
    /// `CSSTransformValue`.
    Transform(MemberVec<transform::ComponentSlot>),
    /// `CSSUnparsedValue`.
    Unparsed(MemberVec<unparsed::SegmentSlot>),
    /// `CSSImageValue` (`CSSURLImageValue`): значение `url()`.
    Image(#[no_trace] Value),
    /// `CSSUnsupportedStyleValue`, `CSSUnsupportedColor`: значение, для которого в Typed OM нет
    /// своего класса. Страница видит `CSSStyleValue`.
    Unsupported {
        /// Свойство, которому значение можно вернуть (`IsValidFor`).
        #[no_trace]
        name: Option<PropertyName>,
        /// `StyleValueFactory::FromString` заменяет сериализацию исходным текстом.
        #[no_trace]
        text: GcCell<String>,
        #[no_trace]
        color: Option<Rgba>,
    },
}

/// `CSSPropertyName`.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum PropertyName {
    Standard(PropertyId),
    Custom(String),
}

/// Тип числа и размер его дерева; тип операндов не меняется, поэтому считается один раз.
#[derive(Clone, Copy, Default)]
pub(crate) struct Shape {
    pub(crate) ty: NumericType,
    depth: u32,
    nodes: u32,
}

impl StyleValue {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, data: Data) -> Gc<'s, StyleValue> {
        Gc::new(cx, StyleValue { wrapper: WrapperSlot::new(), data })
    }

    pub(crate) fn keyword<'s>(cx: &mut Scope<'s, '_>, text: String) -> Gc<'s, StyleValue> {
        StyleValue::new(cx, Data::Keyword(GcCell::new(text)))
    }

    /// Текст ключевого слова; у прочих видов — `None`.
    pub(crate) fn keyword_text(&self, cx: &mut Scope<'_, '_>) -> Option<String> {
        match &self.data {
            Data::Keyword(text) => Some(text.with(cx, |t| t.clone())),
            _ => None,
        }
    }
}

impl Wrappable for StyleValue {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        match &self.data {
            Data::Keyword(_) => "CSSKeywordValue",
            Data::Unit { .. } => "CSSUnitValue",
            Data::Math { op, .. } => match op {
                MathOp::Sum => "CSSMathSum",
                MathOp::Product => "CSSMathProduct",
                MathOp::Negate => "CSSMathNegate",
                MathOp::Invert => "CSSMathInvert",
                MathOp::Min => "CSSMathMin",
                MathOp::Max => "CSSMathMax",
                MathOp::Clamp => "CSSMathClamp",
            },
            Data::Position { .. } => "CSSPositionValue",
            Data::Transform(_) => "CSSTransformValue",
            Data::Unparsed(_) => "CSSUnparsedValue",
            Data::Image(_) => "CSSImageValue",
            Data::Unsupported { .. } => "CSSStyleValue",
        }
    }
}
