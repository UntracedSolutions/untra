// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/cssom/):
//   css_transform_value.cc, css_transform_component.cc, css_translate.cc, css_scale.cc,
//   css_rotate.cc, css_skew.cc, css_skew_x.cc, css_skew_y.cc, css_perspective.cc,
//   css_matrix_component.cc

//! `CSSTransformValue` и компоненты трансформаций.

use super::numeric::Numberish;
use super::{Data, StyleValue};
use crate::Dom;
use crate::dom_matrix::{DomMatrix, Matrix};
use untra_bindings::{
    CSSKeywordValueOrCSSNumericValueOrString as PerspectiveLength, CSSMatrixComponentMethods, CSSMatrixComponentOptions,
    CSSNumericValueOrDouble, CSSPerspectiveMethods,
    CSSRotateMethods, CSSScaleMethods, CSSSkewMethods, CSSSkewXMethods, CSSSkewYMethods, CSSTransformComponentMethods,
    CSSTransformValueMethods, CSSTranslateMethods,
};
use untra_css::{BaseType, Sep, Unit, Value, ValueId, ValueRange};
use untra_js::{AnyGc, Error, Fallible, Gc, GcCell, Member, MemberVec, Scope, Trace, Wrappable, WrapperSlot};

const PX: Unit = Unit::Length("px");
const DEG: Unit = Unit::Angle("deg");
/// Номера элементов `DOMMatrix` по столбцам.
const M12: usize = 1;
const M21: usize = 4;
const NOT_PX: &str = "Cannot create matrix if units are not compatible with px";

/// `CSSTransformComponent::TransformComponentType`.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Translate,
    Scale,
    Rotate,
    Skew,
    SkewX,
    SkewY,
    Perspective,
    /// `matrix()`, `matrix3d()`.
    Matrix,
}

/// Объект `CSSTransformComponent` или производного интерфейса. Параметры: `x`, `y`, `z`; углы
/// наклона `ax`, `ay` — в `x` и `y`; угол поворота и длина перспективы — в `extra`.
#[derive(Trace)]
pub struct TransformComponent {
    wrapper: WrapperSlot,
    #[no_trace]
    kind: Kind,
    #[no_trace]
    is_2d: GcCell<bool>,
    x: Member<StyleValue>,
    y: Member<StyleValue>,
    z: Member<StyleValue>,
    extra: Member<StyleValue>,
    /// Матрица `CSSMatrixComponent`: страница получает и меняет сам объект.
    matrix: Member<DomMatrix>,
}

/// Место в списке `CSSTransformValue`: индексный сеттер заменяет содержимое.
#[derive(Trace)]
pub(crate) struct ComponentSlot {
    component: Member<TransformComponent>,
}

impl Wrappable for TransformComponent {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        match self.kind {
            Kind::Translate => "CSSTranslate",
            Kind::Scale => "CSSScale",
            Kind::Rotate => "CSSRotate",
            Kind::Skew => "CSSSkew",
            Kind::SkewX => "CSSSkewX",
            Kind::SkewY => "CSSSkewY",
            Kind::Perspective => "CSSPerspective",
            Kind::Matrix => "CSSMatrixComponent",
        }
    }
}

fn type_error(text: &str) -> Error {
    Error::Type(text.into())
}

fn matches(cx: &mut Scope<'_, '_>, v: Gc<'_, StyleValue>, base: BaseType) -> bool {
    v.numeric_type(cx).is_some_and(|t| t.matches_base(base))
}

/// `IsValidTranslateXY`.
fn is_offset(cx: &mut Scope<'_, '_>, v: Gc<'_, StyleValue>) -> bool {
    v.numeric_type(cx).is_some_and(|t| t.matches_base_or_percentage(BaseType::Length))
}

/// `IsValidRotateCoord`.
fn is_number(cx: &mut Scope<'_, '_>, v: Gc<'_, StyleValue>) -> bool {
    v.numeric_type(cx).is_some_and(|t| t.matches_number())
}

/// `IsValidScaleCoord`.
fn is_scale(cx: &mut Scope<'_, '_>, v: Gc<'_, StyleValue>) -> bool {
    if v.as_unit(cx).is_some() {
        return is_number(cx, v);
    }
    v.snapshot(cx).is_some_and(|n| n.resolves_to_number())
}

impl TransformComponent {
    fn create<'s>(
        cx: &mut Scope<'s, '_>,
        kind: Kind,
        is_2d: bool,
        [x, y, z, extra]: [Option<Gc<'s, StyleValue>>; 4],
    ) -> Gc<'s, Self> {
        let c = Gc::new(
            cx,
            TransformComponent {
                wrapper: WrapperSlot::new(),
                kind,
                is_2d: GcCell::new(is_2d),
                x: Member::empty(),
                y: Member::empty(),
                z: Member::empty(),
                extra: Member::empty(),
                matrix: Member::empty(),
            },
        );
        c.x.set(cx, x);
        c.y.set(cx, y);
        c.z.set(cx, z);
        c.extra.set(cx, extra);
        c
    }

    /// Значение параметра; `None` — у вида такого параметра нет или он числом не выражается.
    fn value(&self, cx: &mut Scope<'_, '_>, slot: &Member<StyleValue>) -> Option<Value> {
        slot.get(cx)?.snapshot(cx)?.to_value()
    }

    /// Параметр как значение атрибута.
    fn read<'s>(cx: &mut Scope<'s, '_>, slot: &Member<StyleValue>) -> Gc<'s, StyleValue> {
        match slot.get(cx) {
            Some(v) => v,
            None => StyleValue::unit(cx, 0.0, Unit::Number),
        }
    }

    fn read_numberish<'s>(cx: &mut Scope<'s, '_>, slot: &Member<StyleValue>) -> Numberish<'s> {
        CSSNumericValueOrDouble::CSSNumericValue(Self::read(cx, slot))
    }

    /// Сеттеры координат `CSSScale` и `CSSRotate`.
    fn write_number<'s>(
        cx: &mut Scope<'s, '_>,
        slot: &Member<StyleValue>,
        v: Numberish<'s>,
        valid: fn(&mut Scope<'_, '_>, Gc<'_, StyleValue>) -> bool,
    ) -> Fallible<()> {
        let v = StyleValue::from_numberish(cx, v);
        if !valid(cx, v) {
            return Err(type_error("Must specify a number unit"));
        }
        slot.set(cx, Some(v));
        Ok(())
    }

    /// Сеттеры углов `CSSSkew`, `CSSSkewX`, `CSSSkewY`.
    fn write_skew<'s>(cx: &mut Scope<'s, '_>, slot: &Member<StyleValue>, v: Gc<'s, StyleValue>) -> Fallible<()> {
        if !matches(cx, v, BaseType::Angle) {
            return Err(type_error("Must specify an angle unit"));
        }
        slot.set(cx, Some(v));
        Ok(())
    }

    /// `ToCSSValue`.
    fn to_value(&self, cx: &mut Scope<'_, '_>) -> Option<Value> {
        let flat = self.is_2d.get(cx);
        let (id, args) = match self.kind {
            Kind::Translate | Kind::Scale => {
                let mut args = vec![self.value(cx, &self.x)?, self.value(cx, &self.y)?];
                if !flat {
                    args.push(self.value(cx, &self.z)?);
                }
                let id = match (self.kind == Kind::Translate, flat) {
                    (true, true) => ValueId::Translate,
                    (true, false) => ValueId::Translate3d,
                    (false, true) => ValueId::Scale,
                    (false, false) => ValueId::Scale3d,
                };
                (id, args)
            }
            Kind::Rotate if flat => (ValueId::Rotate, vec![self.value(cx, &self.extra)?]),
            Kind::Rotate => {
                let mut args = Vec::with_capacity(4);
                for slot in [&self.x, &self.y, &self.z, &self.extra] {
                    args.push(self.value(cx, slot)?);
                }
                (ValueId::Rotate3d, args)
            }
            Kind::Skew => {
                let (ax, ay) = (self.value(cx, &self.x)?, self.value(cx, &self.y)?);
                let zero = self.y.get(cx).and_then(|v| v.as_unit(cx)).is_some_and(|(v, _)| v == 0.0);
                (ValueId::Skew, if zero { vec![ax] } else { vec![ax, ay] })
            }
            Kind::SkewX => (ValueId::SkewX, vec![self.value(cx, &self.x)?]),
            Kind::SkewY => (ValueId::SkewY, vec![self.value(cx, &self.y)?]),
            Kind::Perspective => {
                let length = self.extra.get(cx)?;
                let value = if length.keyword_text(cx).is_some() {
                    length.keyword_to_value(cx)?
                } else if length.as_unit(cx).is_some_and(|(v, _)| v < 0.0) {
                    // Длина вне диапазона — в `calc()`.
                    length.snapshot(cx)?.to_wrapped_value(ValueRange::All)?
                } else {
                    length.snapshot(cx)?.to_value()?
                };
                (ValueId::Perspective, vec![value])
            }
            Kind::Matrix => {
                let m = self.matrix.get(cx)?.matrix(cx);
                let number = |v: f64| Value::Numeric(v, Unit::Number);
                if flat {
                    (ValueId::Matrix, m.plane().map(number).to_vec())
                } else {
                    (ValueId::Matrix3d, m.elements().map(number).to_vec())
                }
            }
        };
        Some(Value::Function(id, args))
    }

    /// `CSSTransformComponent::FromCSSValue`.
    fn from_value<'s>(cx: &mut Scope<'s, '_>, v: &Value) -> Option<Gc<'s, Self>> {
        let Value::Function(id, args) = v else { return None };
        if matches!(id, ValueId::Matrix | ValueId::Matrix3d) {
            return Self::matrix_from_value(cx, args);
        }
        if *id == ValueId::Perspective {
            let length = match args.first()? {
                Value::Ident(id) => StyleValue::keyword(cx, id.name().to_string()),
                v => StyleValue::number_from_value(cx, v)?,
            };
            return Some(Self::create(cx, Kind::Perspective, false, [None, None, None, Some(length)]));
        }
        let mut given = [None; 4];
        for (slot, arg) in given.iter_mut().zip(args) {
            *slot = Some(StyleValue::number_from_value(cx, arg)?);
        }
        let [a, b, c, d] = given;
        a?;
        let mut constant = |v: f64, u: Unit| Some(StyleValue::unit(cx, v, u));
        let (kind, flat, params) = match id {
            ValueId::Translate | ValueId::TranslateX => {
                (Kind::Translate, true, [a, b.or_else(|| constant(0.0, PX)), constant(0.0, PX), None])
            }
            ValueId::TranslateY => (Kind::Translate, true, [constant(0.0, PX), a, constant(0.0, PX), None]),
            ValueId::TranslateZ => (Kind::Translate, false, [constant(0.0, PX), constant(0.0, PX), a, None]),
            ValueId::Translate3d => (Kind::Translate, false, [a, b, c, None]),
            // `scale(x)` — оба множителя один и тот же объект.
            ValueId::Scale => (Kind::Scale, true, [a, b.or(a), constant(1.0, Unit::Number), None]),
            ValueId::ScaleX | ValueId::ScaleY | ValueId::ScaleZ => {
                let one = constant(1.0, Unit::Number);
                match id {
                    ValueId::ScaleX => (Kind::Scale, true, [a, one, constant(1.0, Unit::Number), None]),
                    ValueId::ScaleY => (Kind::Scale, true, [one, a, constant(1.0, Unit::Number), None]),
                    _ => (Kind::Scale, false, [one, one, a, None]),
                }
            }
            ValueId::Scale3d => (Kind::Scale, false, [a, b, c, None]),
            ValueId::Rotate | ValueId::RotateX | ValueId::RotateY | ValueId::RotateZ => {
                let mut axis = |on: bool| constant(f64::from(u8::from(on)), Unit::Number);
                let params = [
                    axis(*id == ValueId::RotateX),
                    axis(*id == ValueId::RotateY),
                    axis(matches!(id, ValueId::Rotate | ValueId::RotateZ)),
                    a,
                ];
                (Kind::Rotate, *id == ValueId::Rotate, params)
            }
            ValueId::Rotate3d => (Kind::Rotate, false, [a, b, c, d]),
            ValueId::Skew => {
                (Kind::Skew, true, [a, b.or_else(|| constant(0.0, Unit::Angle("deg"))), None, None])
            }
            ValueId::SkewX => (Kind::SkewX, true, [a, None, None, None]),
            ValueId::SkewY => (Kind::SkewY, true, [None, a, None, None]),
            _ => return None,
        };
        Some(Self::create(cx, kind, flat, params))
    }

    /// `CSSMatrixComponent::FromCSSValue`; `None` — элемент без известного значения.
    fn matrix_from_value<'s>(cx: &mut Scope<'s, '_>, args: &[Value]) -> Option<Gc<'s, Self>> {
        let mut entries = Vec::with_capacity(16);
        for v in args {
            entries.push(match v {
                Value::Numeric(v, _) => *v,
                Value::Math(m) => m.value_if_known()?,
                _ => return None,
            });
        }
        let m = Matrix::from_sequence(&entries)?;
        Some(Self::with_matrix(cx, m, m.is_2d()))
    }
}

impl TransformComponent {
    /// `CSSMatrixComponent`: матрица — собственная копия.
    fn with_matrix<'s>(cx: &mut Scope<'s, '_>, m: Matrix, is_2d: bool) -> Gc<'s, Self> {
        let c = Self::create(cx, Kind::Matrix, is_2d, [None; 4]);
        let m = DomMatrix::new(cx, m);
        c.matrix.set(cx, Some(m));
        c
    }

    /// `CSSNumericValue::to(unit)` параметра; `None` — единицы не приводятся.
    fn amount(cx: &mut Scope<'_, '_>, slot: &Member<StyleValue>, unit: Unit) -> Option<f64> {
        slot.get(cx)?.snapshot(cx)?.to_unit(unit)
    }

    fn axes(&self, cx: &mut Scope<'_, '_>, unit: Unit) -> Option<[f64; 3]> {
        Some([
            Self::amount(cx, &self.x, unit)?,
            Self::amount(cx, &self.y, unit)?,
            Self::amount(cx, &self.z, unit)?,
        ])
    }

    /// `toMatrix` каждого вида компонента.
    fn own_matrix(&self, cx: &mut Scope<'_, '_>) -> Fallible<Matrix> {
        let flat = self.is_2d.get(cx);
        let mut out = Matrix::IDENTITY;
        match self.kind {
            Kind::Translate => {
                let v = self.axes(cx, PX).ok_or_else(|| type_error(NOT_PX))?;
                out.translate(v[0], v[1], if flat { 0.0 } else { v[2] });
            }
            Kind::Scale => {
                let text = "Cannot create matrix if values are not numbers";
                let v = self.axes(cx, Unit::Number).ok_or_else(|| type_error(text))?;
                out.scale([v[0], v[1], if flat { 1.0 } else { v[2] }], [0.0; 3]);
            }
            Kind::Rotate => {
                let text = "Cannot create matrix if units cannot be converted to CSSUnitValue";
                let axis = self.axes(cx, Unit::Number).ok_or_else(|| type_error(text))?;
                let angle = Self::amount(cx, &self.extra, DEG).ok_or_else(|| type_error(text))?;
                out.rotate_axis_angle(if flat { [0.0, 0.0, 1.0] } else { axis }, angle);
            }
            Kind::Skew => {
                let rad = Unit::Angle("rad");
                let ay = Self::amount(cx, &self.y, rad).unwrap_or(0.0);
                let ax = Self::amount(cx, &self.x, rad).unwrap_or(0.0);
                out.set(M12, ay.tan());
                out.set(M21, ax.tan());
            }
            Kind::SkewX => out.skew(Self::amount(cx, &self.x, DEG).unwrap_or(0.0), 0.0),
            Kind::SkewY => out.skew(0.0, Self::amount(cx, &self.y, DEG).unwrap_or(0.0)),
            Kind::Perspective => {
                let length = Self::read(cx, &self.extra);
                if length.keyword_text(cx).is_none() {
                    let depth = Self::amount(cx, &self.extra, PX).ok_or_else(|| type_error(NOT_PX))?;
                    out.perspective(depth.max(1.0));
                }
            }
            Kind::Matrix => {
                let m = self.matrix.get(cx).map_or(Matrix::IDENTITY, |m| m.matrix(cx));
                out = if flat && !m.is_2d() { m.to_2d() } else { m };
            }
        }
        Ok(out)
    }
}

/// `HandleInputPerspective`.
fn perspective_length<'s>(cx: &mut Scope<'s, '_>, v: PerspectiveLength<'s, Dom>) -> Fallible<Gc<'s, StyleValue>> {
    let v = match v {
        PerspectiveLength::CSSNumericValue(v) => {
            return if matches(cx, v, BaseType::Length) { Ok(v) } else { Err(perspective_error()) };
        }
        PerspectiveLength::String(s) => StyleValue::keyword(cx, s),
        PerspectiveLength::CSSKeywordValue(v) => v,
    };
    let is_none = v.keyword_text(cx).is_some_and(|t| t.eq_ignore_ascii_case("none"));
    if is_none { Ok(v) } else { Err(perspective_error()) }
}

fn perspective_error() -> Error {
    type_error("Must pass length or none to CSSPerspective")
}

impl CSSTransformComponentMethods<Dom> for TransformComponent {
    fn to_string<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.to_value(cx).map_or_else(String::new, |v| v.css_text())
    }
    fn is2_d<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.is_2d.get(cx)
    }
    fn set_is2_d<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        // У наклонов и перспективы сеттер пуст.
        if !matches!(this.kind, Kind::Skew | Kind::SkewX | Kind::SkewY | Kind::Perspective) {
            this.is_2d.set(cx, value);
        }
    }
    fn to_matrix<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, DomMatrix>> {
        let m = this.own_matrix(cx)?;
        Ok(DomMatrix::new(cx, m))
    }
}

impl CSSMatrixComponentMethods<Dom> for TransformComponent {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        matrix: Gc<'s, DomMatrix>,
        options: CSSMatrixComponentOptions,
    ) -> Fallible<Gc<'s, Self>> {
        let m = matrix.matrix(cx);
        Ok(Self::with_matrix(cx, m, options.is2_d.unwrap_or(m.is_2d())))
    }
    fn matrix<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DomMatrix> {
        match this.matrix.get(cx) {
            Some(m) => m,
            None => DomMatrix::new(cx, Matrix::IDENTITY),
        }
    }
    fn set_matrix<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, DomMatrix>) {
        this.matrix.set(cx, Some(value));
    }
}

impl CSSTranslateMethods<Dom> for TransformComponent {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        x: Gc<'s, StyleValue>,
        y: Gc<'s, StyleValue>,
        z: Option<Gc<'s, StyleValue>>,
    ) -> Fallible<Gc<'s, Self>> {
        let plane = is_offset(cx, x) && is_offset(cx, y);
        let Some(z) = z else {
            if !plane {
                return Err(type_error("Must pass length or percentage to X and Y of CSSTranslate"));
            }
            let z = StyleValue::unit(cx, 0.0, PX);
            return Ok(Self::create(cx, Kind::Translate, true, [Some(x), Some(y), Some(z), None]));
        };
        if !plane || !matches(cx, z, BaseType::Length) {
            return Err(type_error("Must pass length or percentage to X, Y and Z of CSSTranslate"));
        }
        Ok(Self::create(cx, Kind::Translate, false, [Some(x), Some(y), Some(z), None]))
    }
    fn x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, StyleValue> {
        Self::read(cx, &this.x)
    }
    fn set_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, StyleValue>) -> Fallible<()> {
        if !is_offset(cx, value) {
            return Err(type_error("Must pass length or percentage to X of CSSTranslate"));
        }
        this.x.set(cx, Some(value));
        Ok(())
    }
    fn y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, StyleValue> {
        Self::read(cx, &this.y)
    }
    fn set_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, StyleValue>) -> Fallible<()> {
        if !is_offset(cx, value) {
            return Err(type_error("Must pass length or percent to Y of CSSTranslate"));
        }
        this.y.set(cx, Some(value));
        Ok(())
    }
    fn z<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, StyleValue> {
        Self::read(cx, &this.z)
    }
    fn set_z<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, StyleValue>) -> Fallible<()> {
        if !matches(cx, value, BaseType::Length) {
            return Err(type_error("Must pass length to Z of CSSTranslate"));
        }
        this.z.set(cx, Some(value));
        Ok(())
    }
}

impl CSSScaleMethods<Dom> for TransformComponent {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        x: Numberish<'s>,
        y: Numberish<'s>,
        z: Option<Numberish<'s>>,
    ) -> Fallible<Gc<'s, Self>> {
        let (x, y) = (StyleValue::from_numberish(cx, x), StyleValue::from_numberish(cx, y));
        let plane = is_scale(cx, x) && is_scale(cx, y);
        let Some(z) = z else {
            if !plane {
                return Err(type_error("Must specify an number unit"));
            }
            let z = StyleValue::unit(cx, 1.0, Unit::Number);
            return Ok(Self::create(cx, Kind::Scale, true, [Some(x), Some(y), Some(z), None]));
        };
        let z = StyleValue::from_numberish(cx, z);
        if !plane || !is_scale(cx, z) {
            return Err(type_error("Must specify a number for X, Y and Z"));
        }
        Ok(Self::create(cx, Kind::Scale, false, [Some(x), Some(y), Some(z), None]))
    }
    fn x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Numberish<'s> {
        Self::read_numberish(cx, &this.x)
    }
    fn set_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Numberish<'s>) -> Fallible<()> {
        Self::write_number(cx, &this.x, value, is_scale)
    }
    fn y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Numberish<'s> {
        Self::read_numberish(cx, &this.y)
    }
    fn set_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Numberish<'s>) -> Fallible<()> {
        Self::write_number(cx, &this.y, value, is_scale)
    }
    fn z<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Numberish<'s> {
        Self::read_numberish(cx, &this.z)
    }
    fn set_z<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Numberish<'s>) -> Fallible<()> {
        Self::write_number(cx, &this.z, value, is_scale)
    }
}

impl CSSRotateMethods<Dom> for TransformComponent {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, angle_value: Gc<'s, StyleValue>) -> Fallible<Gc<'s, Self>> {
        if !matches(cx, angle_value, BaseType::Angle) {
            return Err(type_error("Must pass an angle to CSSRotate"));
        }
        let [x, y, z] = [0.0, 0.0, 1.0].map(|v| Some(StyleValue::unit(cx, v, Unit::Number)));
        Ok(Self::create(cx, Kind::Rotate, true, [x, y, z, Some(angle_value)]))
    }
    fn constructor_2<'s>(
        cx: &mut Scope<'s, '_>,
        x: Numberish<'s>,
        y: Numberish<'s>,
        z: Numberish<'s>,
        angle: Gc<'s, StyleValue>,
    ) -> Fallible<Gc<'s, Self>> {
        let axis = [x, y, z].map(|v| StyleValue::from_numberish(cx, v));
        if !axis.iter().all(|v| is_number(cx, *v)) {
            return Err(type_error("Must specify an number unit"));
        }
        if !matches(cx, angle, BaseType::Angle) {
            return Err(type_error("Must pass an angle to CSSRotate"));
        }
        let [x, y, z] = axis.map(Some);
        Ok(Self::create(cx, Kind::Rotate, false, [x, y, z, Some(angle)]))
    }
    fn angle<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, StyleValue> {
        Self::read(cx, &this.extra)
    }
    fn set_angle<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, StyleValue>) -> Fallible<()> {
        if !matches(cx, value, BaseType::Angle) {
            return Err(type_error("Must pass an angle to CSSRotate"));
        }
        this.extra.set(cx, Some(value));
        Ok(())
    }
    fn x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Numberish<'s> {
        Self::read_numberish(cx, &this.x)
    }
    fn set_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Numberish<'s>) -> Fallible<()> {
        Self::write_number(cx, &this.x, value, is_number)
    }
    fn y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Numberish<'s> {
        Self::read_numberish(cx, &this.y)
    }
    fn set_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Numberish<'s>) -> Fallible<()> {
        Self::write_number(cx, &this.y, value, is_number)
    }
    fn z<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Numberish<'s> {
        Self::read_numberish(cx, &this.z)
    }
    fn set_z<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Numberish<'s>) -> Fallible<()> {
        Self::write_number(cx, &this.z, value, is_number)
    }
}

impl CSSSkewMethods<Dom> for TransformComponent {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, ax: Gc<'s, StyleValue>, ay: Gc<'s, StyleValue>) -> Fallible<Gc<'s, Self>> {
        if !matches(cx, ax, BaseType::Angle) || !matches(cx, ay, BaseType::Angle) {
            return Err(type_error("CSSSkew does not support non-angles"));
        }
        Ok(Self::create(cx, Kind::Skew, true, [Some(ax), Some(ay), None, None]))
    }
    fn ax<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, StyleValue> {
        Self::read(cx, &this.x)
    }
    fn set_ax<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, StyleValue>) -> Fallible<()> {
        Self::write_skew(cx, &this.x, value)
    }
    fn ay<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, StyleValue> {
        Self::read(cx, &this.y)
    }
    fn set_ay<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, StyleValue>) -> Fallible<()> {
        Self::write_skew(cx, &this.y, value)
    }
}

impl CSSSkewXMethods<Dom> for TransformComponent {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, ax: Gc<'s, StyleValue>) -> Fallible<Gc<'s, Self>> {
        if !matches(cx, ax, BaseType::Angle) {
            return Err(type_error("CSSSkewX does not support non-angles"));
        }
        Ok(Self::create(cx, Kind::SkewX, true, [Some(ax), None, None, None]))
    }
    fn ax<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, StyleValue> {
        Self::read(cx, &this.x)
    }
    fn set_ax<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, StyleValue>) -> Fallible<()> {
        Self::write_skew(cx, &this.x, value)
    }
}

impl CSSSkewYMethods<Dom> for TransformComponent {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, ay: Gc<'s, StyleValue>) -> Fallible<Gc<'s, Self>> {
        if !matches(cx, ay, BaseType::Angle) {
            return Err(type_error("CSSSkewY does not support non-angles"));
        }
        Ok(Self::create(cx, Kind::SkewY, true, [None, Some(ay), None, None]))
    }
    fn ay<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, StyleValue> {
        Self::read(cx, &this.y)
    }
    fn set_ay<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, StyleValue>) -> Fallible<()> {
        Self::write_skew(cx, &this.y, value)
    }
}

impl CSSPerspectiveMethods<Dom> for TransformComponent {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, length: PerspectiveLength<'s, Dom>) -> Fallible<Gc<'s, Self>> {
        let length = perspective_length(cx, length)?;
        Ok(Self::create(cx, Kind::Perspective, false, [None, None, None, Some(length)]))
    }
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> PerspectiveLength<'s, Dom> {
        let length = Self::read(cx, &this.extra);
        if length.keyword_text(cx).is_some() {
            PerspectiveLength::CSSKeywordValue(length)
        } else {
            PerspectiveLength::CSSNumericValue(length)
        }
    }
    fn set_length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: PerspectiveLength<'s, Dom>) -> Fallible<()> {
        let length = perspective_length(cx, value)?;
        this.extra.set(cx, Some(length));
        Ok(())
    }
}

impl StyleValue {
    fn components(&self) -> Option<&MemberVec<ComponentSlot>> {
        match &self.data {
            Data::Transform(v) => Some(v),
            _ => None,
        }
    }

    fn component<'s>(&self, cx: &mut Scope<'s, '_>, i: usize) -> Option<Gc<'s, TransformComponent>> {
        self.components()?.get(cx, i)?.component.get(cx)
    }

    fn push_component<'s>(&self, cx: &mut Scope<'s, '_>, c: Gc<'s, TransformComponent>) {
        if let Some(list) = self.components() {
            let slot = Gc::new(cx, ComponentSlot { component: Member::empty() });
            slot.component.set(cx, Some(c));
            list.push(cx, slot);
        }
    }

    /// `CSSTransformValue::FromCSSValue`.
    pub(crate) fn transform_from_value<'s>(cx: &mut Scope<'s, '_>, v: &Value) -> Option<Gc<'s, Self>> {
        let Value::List(_, items) = v else { return None };
        if items.is_empty() {
            return None;
        }
        let out = StyleValue::new(cx, Data::Transform(MemberVec::new()));
        for item in items {
            let c = TransformComponent::from_value(cx, item)?;
            out.push_component(cx, c);
        }
        Some(out)
    }

    /// `CSSTransformValue::ToCSSValue`.
    pub(super) fn transform_to_value(&self, cx: &mut Scope<'_, '_>) -> Option<Value> {
        let n = self.components()?.len(cx);
        let mut items = Vec::with_capacity(n);
        for i in 0..n {
            items.push(self.component(cx, i)?.to_value(cx)?);
        }
        Some(Value::List(Sep::Space, items))
    }
}

impl CSSTransformValueMethods<Dom> for StyleValue {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, transforms: Vec<AnyGc<'s>>) -> Fallible<Gc<'s, Self>> {
        if transforms.is_empty() {
            return Err(type_error("CSSTransformValue must have at least one component"));
        }
        let out = StyleValue::new(cx, Data::Transform(MemberVec::new()));
        for c in transforms {
            if let Some(c) = c.downcast::<TransformComponent>() {
                out.push_component(cx, c);
            }
        }
        Ok(out)
    }
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.components().map_or(0, |v| v.len(cx) as u32)
    }
    fn is2_d<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        let n = this.components().map_or(0, |v| v.len(cx));
        (0..n).all(|i| this.component(cx, i).is_some_and(|c| c.is_2d.get(cx)))
    }
    fn to_matrix<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, DomMatrix>> {
        let mut out = Matrix::IDENTITY;
        for i in 0..this.components().map_or(0, |v| v.len(cx)) {
            if let Some(c) = this.component(cx, i) {
                let m = c.own_matrix(cx)?;
                out.multiply(&m);
            }
        }
        Ok(DomMatrix::new(cx, out))
    }
}
