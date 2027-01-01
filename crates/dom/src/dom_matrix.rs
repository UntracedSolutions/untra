// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/):
//   geometry/dom_matrix_read_only.cc, geometry/dom_matrix.cc,
//   geometry/dom_point_read_only.cc, geometry/dom_point.cc,
//   css/resolver/transform_builder.cc (применение операций `transform`)

//! Geometry Interfaces §3 «DOMPointReadOnly», «DOMPoint» и §6 «DOMMatrixReadOnly», «DOMMatrix».
//! Один тип Rust на пару интерфейсов: `mutable` — изменяемый `DOMPoint` или `DOMMatrix`.

use crate::Dom;
use crate::forms::js_number_string;
use crate::node::{current_window, dom_err};
use untra_bindings::{
    DOMMatrixInit, DOMMatrixMethods, DOMMatrixReadOnlyMethods, DOMPointInit, DOMPointMethods, DOMPointReadOnlyMethods,
    SequenceUnrestrictedDoubleOrString as MatrixSource,
};
use untra_css::{self as css, PropertyId, Unit, Value, ValueId};
use untra_js::{
    BufferKind, Error, Fallible, Gc, GcCell, JsBuffer, JsObject, JsValue, Scope, Trace, Wrappable, WrapperSlot,
};
use untra_style::matrix::{Transform, rad_to_deg};

/// Имена элементов по столбцам.
const ELEMENTS: [&str; 16] = [
    "m11", "m12", "m13", "m14", "m21", "m22", "m23", "m24", "m31", "m32", "m33", "m34", "m41", "m42", "m43", "m44",
];
/// Номера элементов `a`…`f` (`m11`, `m12`, `m21`, `m22`, `m41`, `m42`).
const PLANE: [usize; 6] = [0, 1, 4, 5, 12, 13];
const M33: usize = 10;
const M44: usize = 15;

const SEQUENCE_ERROR: &str = "The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.";

fn type_error(text: &str) -> Error {
    Error::Type(text.into())
}

/// Значение матрицы: `matrix_` и `is2d_`. Методы повторяют `DOMMatrix::…Self`.
#[derive(Clone, Copy)]
pub(crate) struct Matrix {
    t: Transform,
    is_2d: bool,
}

impl Matrix {
    pub(crate) const IDENTITY: Matrix = Matrix { t: Transform::IDENTITY, is_2d: true };

    /// `CreateForSerialization`: 6 или 16 элементов.
    pub(crate) fn from_sequence(v: &[f64]) -> Option<Matrix> {
        if let Ok(v) = <[f64; 6]>::try_from(v) {
            return Some(Matrix { t: Transform::affine(v), is_2d: true });
        }
        let v = <[f64; 16]>::try_from(v).ok()?;
        Some(Matrix { t: Transform::col_major(v), is_2d: false })
    }

    /// `ValidateAndFixup` и `fromMatrix`.
    fn from_init(init: &DOMMatrixInit) -> Fallible<Matrix> {
        let b = &init.base;
        let pairs =
            [(b.a, b.m11, 1.0), (b.b, b.m12, 0.0), (b.c, b.m21, 0.0), (b.d, b.m22, 1.0), (b.e, b.m41, 0.0), (b.f, b.m42, 0.0)];
        let mut plane = [0.0; 6];
        for (slot, (alias, element, default)) in plane.iter_mut().zip(pairs) {
            if let (Some(x), Some(y)) = (alias, element)
                && x != y
                && !(x.is_nan() && y.is_nan())
            {
                return Err(type_error("Property mismatch on matrix initialization."));
            }
            *slot = element.or(alias).unwrap_or(default);
        }
        // Как приведение `double` к `bool`: NaN — истина.
        let flat = [init.m31, init.m32, init.m13, init.m23, init.m43, init.m14, init.m24, init.m34]
            .iter()
            .all(|v| *v == 0.0)
            && init.m33 == 1.0
            && init.m44 == 1.0;
        if init.is2_d == Some(true) && !flat {
            return Err(type_error("The is2D member is set to true but the input matrix is a 3d matrix."));
        }
        if init.is2_d.unwrap_or(flat) {
            return Ok(Matrix { t: Transform::affine(plane), is_2d: true });
        }
        let [a, b, c, d, e, f] = plane;
        let t = Transform::col_major([
            a, b, init.m13, init.m14, c, d, init.m23, init.m24, init.m31, init.m32, init.m33, init.m34, e, f, init.m43,
            init.m44,
        ]);
        Ok(Matrix { t, is_2d: false })
    }

    /// `SetMatrixValueFromString`.
    fn from_text(cx: &mut Scope<'_, '_>, text: &str) -> Fallible<Matrix> {
        if text.is_empty() {
            return Ok(Matrix { t: Transform::affine([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]), is_2d: true });
        }
        let syntax = |m: String| dom_err("SyntaxError", m);
        let value = {
            let enabled = crate::css_namespace::enabled(cx);
            let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks: false };
            css::parse_single(PropertyId::Transform, text, &ctx)
        };
        let functions = match value {
            Some(Value::Ident(ValueId::None)) => return Ok(Matrix::IDENTITY),
            Some(Value::List(_, items)) => items,
            _ => return Err(syntax(format!("Failed to parse '{text}'."))),
        };
        let mut m = Matrix::IDENTITY;
        let mut operations = Vec::with_capacity(functions.len());
        for f in &functions {
            let Value::Function(id, args) = f else {
                return Err(syntax(format!("Failed to parse '{text}'.")));
            };
            // Chrome 157 на `perspective(none)` роняет рендерер: слово приводится к числу.
            let args = args.iter().map(resolved).collect::<Option<Vec<_>>>();
            operations.push((*id, args.ok_or_else(|| syntax("Values must be resolvable at parse time".into()))?));
        }
        for (id, args) in operations {
            m.apply(id, &args);
        }
        Ok(m)
    }

    /// `TransformOperation::Apply` для функции `transform`.
    pub(crate) fn apply(&mut self, id: ValueId, args: &[f64]) {
        let arg = |i: usize, default: f64| args.get(i).copied().unwrap_or(default);
        let (x, y) = (arg(0, 0.0), arg(1, 0.0));
        let t = &mut self.t;
        match id {
            ValueId::Scale => t.scale(x as f32, arg(1, x) as f32),
            ValueId::ScaleX => t.scale(x as f32, 1.0),
            ValueId::ScaleY => t.scale(1.0, x as f32),
            ValueId::ScaleZ => t.scale_3d(1.0, 1.0, x as f32),
            ValueId::Scale3d => t.scale_3d(x as f32, y as f32, arg(2, 1.0) as f32),
            ValueId::Translate => t.translate(x as f32, y as f32),
            ValueId::TranslateX => t.translate(x as f32, 0.0),
            ValueId::TranslateY => t.translate(0.0, x as f32),
            ValueId::TranslateZ => t.translate_3d(0.0, 0.0, x as f32),
            ValueId::Translate3d => t.translate_3d(x as f32, y as f32, arg(2, 0.0) as f32),
            ValueId::Rotate | ValueId::RotateZ => t.rotate_about_z(x),
            ValueId::RotateX => t.rotate_about_x(x),
            ValueId::RotateY => t.rotate_about_y(x),
            // Ось операции — `gfx::Vector3dF`.
            ValueId::Rotate3d => t.rotate_about([x, y, arg(2, 0.0)].map(|v| f64::from(v as f32)), arg(3, 0.0)),
            ValueId::Skew => t.skew(x, y),
            ValueId::SkewX => t.skew(x, 0.0),
            ValueId::SkewY => t.skew(0.0, x),
            ValueId::Perspective => t.perspective(x.max(1.0)),
            _ => {
                if let Some(m) = Matrix::from_sequence(args) {
                    t.pre_concat(&m.t);
                }
            }
        }
        // `Is3DOperation`.
        let flat = !matches!(
            id,
            ValueId::ScaleZ
                | ValueId::Scale3d
                | ValueId::TranslateZ
                | ValueId::Translate3d
                | ValueId::RotateX
                | ValueId::RotateY
                | ValueId::Rotate3d
                | ValueId::Matrix3d
                | ValueId::Perspective
        );
        self.is_2d &= flat;
    }

    pub(crate) fn is_2d(&self) -> bool {
        self.is_2d
    }

    /// Элементы `m11`…`m44` по столбцам.
    pub(crate) fn elements(&self) -> [f64; 16] {
        self.t.elements()
    }

    /// Элементы `a`…`f`.
    pub(crate) fn plane(&self) -> [f64; 6] {
        let m = self.elements();
        PLANE.map(|i| m[i])
    }

    /// `To2DMatrix` у `CSSMatrixComponent`.
    pub(crate) fn to_2d(self) -> Matrix {
        Matrix { t: Transform::affine(self.plane()), is_2d: true }
    }

    /// Сеттеры элементов (`setM11`…`setM44`).
    pub(crate) fn set(&mut self, i: usize, v: f64) {
        self.t.set(i, v);
        self.is_2d &= match i {
            M33 | M44 => v == 1.0,
            _ => PLANE.contains(&i) || v == 0.0,
        };
    }

    pub(crate) fn multiply(&mut self, other: &Matrix) {
        self.is_2d &= other.is_2d;
        self.t.pre_concat(&other.t);
    }

    fn pre_multiply(&mut self, other: &Matrix) {
        self.is_2d &= other.is_2d;
        let mut t = other.t;
        t.pre_concat(&self.t);
        self.t = t;
    }

    pub(crate) fn translate(&mut self, x: f64, y: f64, z: f64) {
        if x == 0.0 && y == 0.0 && z == 0.0 {
            return;
        }
        self.is_2d &= z == 0.0;
        if self.is_2d {
            self.t.translate(x as f32, y as f32);
        } else {
            self.t.translate_3d(x as f32, y as f32, z as f32);
        }
    }

    pub(crate) fn scale(&mut self, [sx, sy, sz]: [f64; 3], [ox, oy, oz]: [f64; 3]) {
        self.is_2d &= sz == 1.0 && oz == 0.0;
        if sx == 1.0 && sy == 1.0 && sz == 1.0 {
            return;
        }
        self.translate(ox, oy, oz);
        if self.is_2d {
            self.t.scale(sx as f32, sy as f32);
        } else {
            self.t.scale_3d(sx as f32, sy as f32, sz as f32);
        }
        self.translate(-ox, -oy, -oz);
    }

    /// `scaleSelf` с необязательным `scaleY`. Blink различает вызовы по числу аргументов: один —
    /// `scaleY = scaleX`; больше — пропущенный `scaleY` становится NaN.
    fn scale_args(&mut self, sx: f64, sy: Option<f64>, sz: f64, origin: [f64; 3]) {
        let single = sz == 1.0 && origin == [0.0; 3];
        self.scale([sx, sy.unwrap_or(if single { sx } else { f64::NAN }), sz], origin);
    }

    /// `rotateSelf`: один аргумент — поворот вокруг Z.
    fn rotate(&mut self, x: f64, y: Option<f64>, z: Option<f64>) {
        let (x, y, z) = match (y, z) {
            (None, None) => (0.0, 0.0, x),
            (Some(y), None) => (x, y, 0.0),
            (y, Some(z)) => (x, y.unwrap_or(f64::NAN), z),
        };
        if z != 0.0 {
            self.t.rotate_about_z(z);
        }
        if y != 0.0 {
            self.t.rotate_about_y(y);
            self.is_2d = false;
        }
        if x != 0.0 {
            self.t.rotate_about_x(x);
            self.is_2d = false;
        }
    }

    fn rotate_from_vector(&mut self, x: f64, y: f64) {
        self.t.rotate_about_z(rad_to_deg(y.atan2(x)));
    }

    pub(crate) fn rotate_axis_angle(&mut self, axis: [f64; 3], angle: f64) {
        self.t.rotate_about(axis, angle);
        self.is_2d &= axis[0] == 0.0 && axis[1] == 0.0;
    }

    /// `skewXSelf`, `skewYSelf`: углы в градусах.
    pub(crate) fn skew(&mut self, x: f64, y: f64) {
        self.t.skew(x, y);
    }

    /// `perspectiveSelf`: `is2D` не меняется.
    pub(crate) fn perspective(&mut self, depth: f64) {
        self.t.perspective(depth);
    }

    fn invert(&mut self) {
        *self = match self.t.inverse() {
            Some(t) => Matrix { t, is_2d: self.is_2d },
            None => Matrix { t: Transform::col_major([f64::NAN; 16]), is_2d: false },
        };
    }

    /// `flipX`, `flipY`: знак четырёх элементов столбца меняют сеттеры.
    fn flip(&mut self, column: usize) {
        for i in column * 4..column * 4 + 4 {
            let v = -self.elements()[i];
            self.set(i, v);
        }
    }

    /// `transformPoint`, `DOMPointReadOnly::matrixTransform`.
    fn map(&self, [x, y, z, w]: [f64; 4]) -> [f64; 4] {
        let m = self.elements();
        if self.is_2d && z == 0.0 && w == 1.0 {
            return [x * m[0] + y * m[4] + m[12], x * m[1] + y * m[5] + m[13], 0.0, 1.0];
        }
        std::array::from_fn(|r| x * m[r] + y * m[4 + r] + z * m[8 + r] + w * m[12 + r])
    }

    /// Элементы для текста и структурного копирования: 6 у плоской матрицы, иначе 16.
    fn sequence(&self) -> Vec<f64> {
        if self.is_2d { self.plane().to_vec() } else { self.elements().to_vec() }
    }

    /// `toString`.
    fn text(&self) -> Fallible<String> {
        let v = self.sequence();
        if !v.iter().all(|v| v.is_finite()) {
            let text = "DOMMatrix cannot be serialized with NaN or Infinity values.";
            return Err(dom_err("InvalidStateError", text));
        }
        let name = if self.is_2d { "matrix" } else { "matrix3d" };
        let v: Vec<String> = v.into_iter().map(js_number_string).collect();
        Ok(format!("{name}({})", v.join(", ")))
    }
}

/// `IsResolvableAtParseTime` и вычисление аргумента в канонических единицах (px, deg, число).
fn resolved(v: &Value) -> Option<f64> {
    match v {
        Value::Numeric(v, u) => match u {
            Unit::Number | Unit::Integer => Some(*v),
            Unit::Angle(_) => css::convert_unit(*v, *u, Unit::Angle("deg")),
            _ => css::convert_unit(*v, *u, Unit::Length("px")),
        },
        Value::Math(m) if !m.may_have_relative_unit() => m.value_if_known(),
        _ => None,
    }
}

fn to_bytes(v: &[f64]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

fn from_bytes(data: &[u8]) -> Option<Vec<f64>> {
    let (chunks, rest) = data.as_chunks::<8>();
    rest.is_empty().then(|| chunks.iter().map(|c| f64::from_le_bytes(*c)).collect())
}

#[derive(Trace)]
pub struct DomMatrix {
    wrapper: WrapperSlot,
    /// `DOMMatrix`, иначе `DOMMatrixReadOnly`.
    #[no_trace]
    mutable: bool,
    #[no_trace]
    m: GcCell<Matrix>,
}

impl Wrappable for DomMatrix {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        if self.mutable { "DOMMatrix" } else { "DOMMatrixReadOnly" }
    }
}

impl DomMatrix {
    /// Новый `DOMMatrix`.
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, m: Matrix) -> Gc<'s, DomMatrix> {
        Self::create(cx, true, m)
    }

    fn create<'s>(cx: &mut Scope<'s, '_>, mutable: bool, m: Matrix) -> Gc<'s, DomMatrix> {
        Gc::new(cx, DomMatrix { wrapper: WrapperSlot::new(), mutable, m: GcCell::new(m) })
    }

    pub(crate) fn matrix(&self, cx: &mut Scope<'_, '_>) -> Matrix {
        self.m.get(cx)
    }

    fn element(&self, cx: &mut Scope<'_, '_>, i: usize) -> f64 {
        self.m.get(cx).elements()[i]
    }

    /// Методы `DOMMatrixReadOnly`: действие над копией.
    fn derive<'s>(&self, cx: &mut Scope<'s, '_>, f: impl FnOnce(&mut Matrix)) -> Gc<'s, DomMatrix> {
        let mut m = self.m.get(cx);
        f(&mut m);
        Self::new(cx, m)
    }

    /// Методы `…Self`: действие над самим объектом.
    fn update<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, f: impl FnOnce(&mut Matrix)) -> Gc<'s, Self> {
        let mut m = this.m.get(cx);
        f(&mut m);
        this.m.set(cx, m);
        this
    }

    fn construct<'s>(
        cx: &mut Scope<'s, '_>,
        mutable: bool,
        init: Option<MatrixSource>,
    ) -> Fallible<Gc<'s, Self>> {
        let m = match init {
            None => Matrix::IDENTITY,
            Some(MatrixSource::String(text)) => {
                if current_window(cx).is_none() {
                    return Err(type_error("DOMMatrix can't be constructed with strings on workers."));
                }
                Matrix::from_text(cx, &text)?
            }
            Some(MatrixSource::SequenceUnrestrictedDouble(v)) => {
                Matrix::from_sequence(&v).ok_or_else(|| type_error(SEQUENCE_ERROR))?
            }
        };
        Ok(Self::create(cx, mutable, m))
    }

    /// `fromFloat32Array`, `fromFloat64Array`.
    fn from_array<'s>(
        cx: &mut Scope<'s, '_>,
        mutable: bool,
        array: JsBuffer<'s>,
        error: &str,
    ) -> Fallible<Gc<'s, Self>> {
        let bytes = array.to_vec(cx);
        let v: Vec<f64> = if array.kind() == BufferKind::Float32 {
            bytes.as_chunks::<4>().0.iter().map(|c| f64::from(f32::from_le_bytes(*c))).collect()
        } else {
            bytes.as_chunks::<8>().0.iter().map(|c| f64::from_le_bytes(*c)).collect()
        };
        let m = Matrix::from_sequence(&v).ok_or_else(|| type_error(error))?;
        Ok(Self::create(cx, mutable, m))
    }

    fn deserialize<'s>(cx: &mut Scope<'s, '_>, mutable: bool, data: &[u8]) -> Option<Gc<'s, Self>> {
        let m = Matrix::from_sequence(&from_bytes(data)?)?;
        Some(Self::create(cx, mutable, m))
    }
}

/// Геттеры элементов по номеру.
macro_rules! getters {
    ($($name:ident $i:expr),* $(,)?) => {$(
        fn $name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
            this.element(cx, $i)
        }
    )*};
}

/// Сеттеры элементов по номеру.
macro_rules! setters {
    ($($name:ident $i:expr),* $(,)?) => {$(
        fn $name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
            Self::update(this, cx, |m| m.set($i, value));
        }
    )*};
}

impl DOMMatrixReadOnlyMethods<Dom> for DomMatrix {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, init: Option<MatrixSource>) -> Fallible<Gc<'s, Self>> {
        Self::construct(cx, false, init)
    }
    fn from_matrix<'s>(cx: &mut Scope<'s, '_>, other: DOMMatrixInit) -> Fallible<Gc<'s, Self>> {
        let m = Matrix::from_init(&other)?;
        Ok(Self::create(cx, false, m))
    }
    fn from_float32_array<'s>(cx: &mut Scope<'s, '_>, array32: JsBuffer<'s>) -> Fallible<Gc<'s, Self>> {
        // Опечатка самого Chrome.
        let text = "The sequence must contain 6 elements for a 2D matrix or 16 elements a for 3D matrix.";
        Self::from_array(cx, false, array32, text)
    }
    fn from_float64_array<'s>(cx: &mut Scope<'s, '_>, array64: JsBuffer<'s>) -> Fallible<Gc<'s, Self>> {
        Self::from_array(cx, false, array64, SEQUENCE_ERROR)
    }
    getters! {
        a 0, b 1, c 4, d 5, e 12, f 13,
        m11 0, m12 1, m13 2, m14 3, m21 4, m22 5, m23 6, m24 7,
        m31 8, m32 9, m33 M33, m34 11, m41 12, m42 13, m43 14, m44 M44,
    }
    fn is2_d<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.m.get(cx).is_2d
    }
    fn is_identity<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.m.get(cx).t.is_identity()
    }
    fn translate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, tx: f64, ty: f64, tz: f64) -> Gc<'s, DomMatrix> {
        this.derive(cx, |m| m.translate(tx, ty, tz))
    }
    fn scale<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        scale_x: f64,
        scale_y: Option<f64>,
        scale_z: f64,
        origin_x: f64,
        origin_y: f64,
        origin_z: f64,
    ) -> Gc<'s, DomMatrix> {
        this.derive(cx, |m| m.scale_args(scale_x, scale_y, scale_z, [origin_x, origin_y, origin_z]))
    }
    fn scale_non_uniform<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        scale_x: f64,
        scale_y: f64,
    ) -> Gc<'s, DomMatrix> {
        this.derive(cx, |m| m.scale([scale_x, scale_y, 1.0], [0.0; 3]))
    }
    fn scale3d<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        scale: f64,
        origin_x: f64,
        origin_y: f64,
        origin_z: f64,
    ) -> Gc<'s, DomMatrix> {
        this.derive(cx, |m| m.scale([scale; 3], [origin_x, origin_y, origin_z]))
    }
    fn rotate<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        rot_x: f64,
        rot_y: Option<f64>,
        rot_z: Option<f64>,
    ) -> Gc<'s, DomMatrix> {
        this.derive(cx, |m| m.rotate(rot_x, rot_y, rot_z))
    }
    fn rotate_from_vector<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) -> Gc<'s, DomMatrix> {
        this.derive(cx, |m| m.rotate_from_vector(x, y))
    }
    fn rotate_axis_angle<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        x: f64,
        y: f64,
        z: f64,
        angle: f64,
    ) -> Gc<'s, DomMatrix> {
        this.derive(cx, |m| m.rotate_axis_angle([x, y, z], angle))
    }
    fn skew_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, sx: f64) -> Gc<'s, DomMatrix> {
        this.derive(cx, |m| m.skew(sx, 0.0))
    }
    fn skew_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, sy: f64) -> Gc<'s, DomMatrix> {
        this.derive(cx, |m| m.skew(0.0, sy))
    }
    fn multiply<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, other: DOMMatrixInit) -> Fallible<Gc<'s, DomMatrix>> {
        let other = Matrix::from_init(&other)?;
        Ok(this.derive(cx, |m| m.multiply(&other)))
    }
    fn flip_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DomMatrix> {
        this.derive(cx, |m| m.flip(0))
    }
    fn flip_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DomMatrix> {
        this.derive(cx, |m| m.flip(1))
    }
    fn inverse<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DomMatrix> {
        this.derive(cx, Matrix::invert)
    }
    fn transform_point<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, point: DOMPointInit) -> Gc<'s, DomPoint> {
        let v = this.m.get(cx).map(point_values(&point));
        DomPoint::create(cx, true, v)
    }
    fn to_float32_array<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsBuffer<'s> {
        let bytes = this.m.get(cx).elements().iter().flat_map(|v| (*v as f32).to_le_bytes()).collect();
        JsBuffer::new(cx, BufferKind::Float32, bytes).expect("массив из 16 чисел")
    }
    fn to_float64_array<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsBuffer<'s> {
        let bytes = to_bytes(&this.m.get(cx).elements());
        JsBuffer::new(cx, BufferKind::Float64, bytes).expect("массив из 16 чисел")
    }
    fn to_string<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<String> {
        this.m.get(cx).text()
    }
    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        let o = JsObject::object(cx);
        let m = this.m.get(cx);
        let plane = ["a", "b", "c", "d", "e", "f"].into_iter().zip(m.plane());
        for (k, v) in plane.chain(ELEMENTS.into_iter().zip(m.elements())) {
            let v = JsValue::number(cx, v);
            let _ = o.create_data_property(cx, k, v);
        }
        for (k, v) in [("is2D", m.is_2d), ("isIdentity", m.t.is_identity())] {
            let v = JsValue::boolean(cx, v);
            let _ = o.create_data_property(cx, k, v);
        }
        o
    }
    fn serialization_steps<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<u8> {
        to_bytes(&this.m.get(cx).sequence())
    }
    fn deserialization_steps<'s>(cx: &mut Scope<'s, '_>, data: &[u8]) -> Option<Gc<'s, Self>> {
        Self::deserialize(cx, false, data)
    }
}

impl DOMMatrixMethods<Dom> for DomMatrix {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, init: Option<MatrixSource>) -> Fallible<Gc<'s, Self>> {
        Self::construct(cx, true, init)
    }
    fn from_matrix<'s>(cx: &mut Scope<'s, '_>, other: DOMMatrixInit) -> Fallible<Gc<'s, Self>> {
        let m = Matrix::from_init(&other)?;
        Ok(Self::new(cx, m))
    }
    fn from_float32_array<'s>(cx: &mut Scope<'s, '_>, array32: JsBuffer<'s>) -> Fallible<Gc<'s, Self>> {
        Self::from_array(cx, true, array32, SEQUENCE_ERROR)
    }
    fn from_float64_array<'s>(cx: &mut Scope<'s, '_>, array64: JsBuffer<'s>) -> Fallible<Gc<'s, Self>> {
        Self::from_array(cx, true, array64, SEQUENCE_ERROR)
    }
    getters! {
        a 0, b 1, c 4, d 5, e 12, f 13,
        m11 0, m12 1, m13 2, m14 3, m21 4, m22 5, m23 6, m24 7,
        m31 8, m32 9, m33 M33, m34 11, m41 12, m42 13, m43 14, m44 M44,
    }
    setters! {
        set_a 0, set_b 1, set_c 4, set_d 5, set_e 12, set_f 13,
        set_m11 0, set_m12 1, set_m13 2, set_m14 3, set_m21 4, set_m22 5, set_m23 6, set_m24 7,
        set_m31 8, set_m32 9, set_m33 M33, set_m34 11, set_m41 12, set_m42 13, set_m43 14, set_m44 M44,
    }
    fn multiply_self<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, other: DOMMatrixInit) -> Fallible<Gc<'s, Self>> {
        let other = Matrix::from_init(&other)?;
        Ok(Self::update(this, cx, |m| m.multiply(&other)))
    }
    fn pre_multiply_self<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        other: DOMMatrixInit,
    ) -> Fallible<Gc<'s, Self>> {
        let other = Matrix::from_init(&other)?;
        Ok(Self::update(this, cx, |m| m.pre_multiply(&other)))
    }
    fn translate_self<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, tx: f64, ty: f64, tz: f64) -> Gc<'s, Self> {
        Self::update(this, cx, |m| m.translate(tx, ty, tz))
    }
    fn scale_self<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        scale_x: f64,
        scale_y: Option<f64>,
        scale_z: f64,
        origin_x: f64,
        origin_y: f64,
        origin_z: f64,
    ) -> Gc<'s, Self> {
        Self::update(this, cx, |m| m.scale_args(scale_x, scale_y, scale_z, [origin_x, origin_y, origin_z]))
    }
    fn scale3d_self<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        scale: f64,
        origin_x: f64,
        origin_y: f64,
        origin_z: f64,
    ) -> Gc<'s, Self> {
        Self::update(this, cx, |m| m.scale([scale; 3], [origin_x, origin_y, origin_z]))
    }
    fn rotate_self<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        rot_x: f64,
        rot_y: Option<f64>,
        rot_z: Option<f64>,
    ) -> Gc<'s, Self> {
        Self::update(this, cx, |m| m.rotate(rot_x, rot_y, rot_z))
    }
    fn rotate_from_vector_self<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) -> Gc<'s, Self> {
        Self::update(this, cx, |m| m.rotate_from_vector(x, y))
    }
    fn rotate_axis_angle_self<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        x: f64,
        y: f64,
        z: f64,
        angle: f64,
    ) -> Gc<'s, Self> {
        Self::update(this, cx, |m| m.rotate_axis_angle([x, y, z], angle))
    }
    fn skew_x_self<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, sx: f64) -> Gc<'s, Self> {
        Self::update(this, cx, |m| m.skew(sx, 0.0))
    }
    fn skew_y_self<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, sy: f64) -> Gc<'s, Self> {
        Self::update(this, cx, |m| m.skew(0.0, sy))
    }
    fn invert_self<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Self> {
        Self::update(this, cx, Matrix::invert)
    }
    fn set_matrix_value<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        transform_list: String,
    ) -> Fallible<Gc<'s, Self>> {
        let m = Matrix::from_text(cx, &transform_list)?;
        this.m.set(cx, m);
        Ok(this)
    }
    fn serialization_steps<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<u8> {
        to_bytes(&this.m.get(cx).sequence())
    }
    fn deserialization_steps<'s>(cx: &mut Scope<'s, '_>, data: &[u8]) -> Option<Gc<'s, Self>> {
        Self::deserialize(cx, true, data)
    }
}

#[derive(Trace)]
pub struct DomPoint {
    wrapper: WrapperSlot,
    /// `DOMPoint`, иначе `DOMPointReadOnly`.
    #[no_trace]
    mutable: bool,
    /// `x`, `y`, `z`, `w`.
    #[no_trace]
    v: GcCell<[f64; 4]>,
}

impl Wrappable for DomPoint {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        if self.mutable { "DOMPoint" } else { "DOMPointReadOnly" }
    }
}

fn point_values(p: &DOMPointInit) -> [f64; 4] {
    [p.x, p.y, p.z, p.w]
}

impl DomPoint {
    fn create<'s>(cx: &mut Scope<'s, '_>, mutable: bool, v: [f64; 4]) -> Gc<'s, DomPoint> {
        Gc::new(cx, DomPoint { wrapper: WrapperSlot::new(), mutable, v: GcCell::new(v) })
    }

    fn element(&self, cx: &mut Scope<'_, '_>, i: usize) -> f64 {
        self.v.get(cx)[i]
    }

    fn set(&self, cx: &mut Scope<'_, '_>, i: usize, value: f64) {
        let mut v = self.v.get(cx);
        v[i] = value;
        self.v.set(cx, v);
    }

    fn deserialize<'s>(cx: &mut Scope<'s, '_>, mutable: bool, data: &[u8]) -> Option<Gc<'s, Self>> {
        let v = from_bytes(data)?.try_into().ok()?;
        Some(Self::create(cx, mutable, v))
    }
}

impl DOMPointReadOnlyMethods<Dom> for DomPoint {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, x: f64, y: f64, z: f64, w: f64) -> Fallible<Gc<'s, Self>> {
        Ok(Self::create(cx, false, [x, y, z, w]))
    }
    fn from_point<'s>(cx: &mut Scope<'s, '_>, other: DOMPointInit) -> Gc<'s, Self> {
        Self::create(cx, false, point_values(&other))
    }
    getters! { x 0, y 1, z 2, w 3 }
    fn matrix_transform<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        matrix: DOMMatrixInit,
    ) -> Fallible<Gc<'s, DomPoint>> {
        let m = Matrix::from_init(&matrix)?;
        let v = m.map(this.v.get(cx));
        Ok(Self::create(cx, true, v))
    }
    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        let o = JsObject::object(cx);
        for (k, v) in ["x", "y", "z", "w"].into_iter().zip(this.v.get(cx)) {
            let v = JsValue::number(cx, v);
            let _ = o.create_data_property(cx, k, v);
        }
        o
    }
    fn serialization_steps<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<u8> {
        to_bytes(&this.v.get(cx))
    }
    fn deserialization_steps<'s>(cx: &mut Scope<'s, '_>, data: &[u8]) -> Option<Gc<'s, Self>> {
        Self::deserialize(cx, false, data)
    }
}

impl DOMPointMethods<Dom> for DomPoint {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, x: f64, y: f64, z: f64, w: f64) -> Fallible<Gc<'s, Self>> {
        Ok(Self::create(cx, true, [x, y, z, w]))
    }
    fn from_point<'s>(cx: &mut Scope<'s, '_>, other: DOMPointInit) -> Gc<'s, Self> {
        Self::create(cx, true, point_values(&other))
    }
    getters! { x 0, y 1, z 2, w 3 }
    fn set_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        this.set(cx, 0, value);
    }
    fn set_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        this.set(cx, 1, value);
    }
    fn set_z<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        this.set(cx, 2, value);
    }
    fn set_w<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        this.set(cx, 3, value);
    }
    fn serialization_steps<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<u8> {
        to_bytes(&this.v.get(cx))
    }
    fn deserialization_steps<'s>(cx: &mut Scope<'s, '_>, data: &[u8]) -> Option<Gc<'s, Self>> {
        Self::deserialize(cx, true, data)
    }
}
