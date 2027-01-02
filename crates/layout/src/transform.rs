//! Преобразования боксов (Blink `ComputedStyle::ApplyTransform`, `LayoutObject::
//! MapLocalToAncestor`, `gfx::Transform`): `transform`, `translate`, `rotate`, `scale`,
//! `transform-origin`, `transform-box`, `perspective`, `transform-style`. `offset-path` — долг
//! (`SPEC.md`).

use taffy::Size;
use untra_css::{PropertyId as P, Unit, Value, ValueId as K};
use untra_style::ComputedStyle;

use crate::{Layout, LayoutUnit, PhysicalOffset, PhysicalRect, PhysicalSize, ScrollState};

/// Углы прямоугольника после преобразований, координаты окна (Blink `gfx::QuadF`): левый
/// верхний, правый верхний, правый нижний, левый нижний.
pub type Quad = [(f32, f32); 4];

/// Прямоугольник в `f32` (Blink `gfx::RectF`).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl RectF {
    /// `gfx::QuadF::BoundingBox`.
    pub(crate) fn bounding(q: Quad) -> RectF {
        let (mut l, mut t) = q[0];
        let (mut r, mut b) = q[0];
        for (x, y) in &q[1..] {
            (l, t, r, b) = (l.min(*x), t.min(*y), r.max(*x), b.max(*y));
        }
        RectF {
            x: l,
            y: t,
            width: r - l,
            height: b - t,
        }
    }

    /// `gfx::RectF::Union`: пустой результат заменяется, пустой добавляемый пропускается.
    pub(crate) fn union(self, o: RectF) -> RectF {
        let empty = |r: &RectF| r.width <= 0.0 || r.height <= 0.0;
        if empty(&self) {
            return o;
        }
        if empty(&o) {
            return self;
        }
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        RectF {
            x,
            y,
            width: (self.x + self.width).max(o.x + o.width) - x,
            height: (self.y + self.height).max(o.y + o.height) - y,
        }
    }
}

impl From<PhysicalRect> for RectF {
    fn from(r: PhysicalRect) -> RectF {
        RectF {
            x: r.offset.left.to_f32(),
            y: r.offset.top.to_f32(),
            width: r.size.width.to_f32(),
            height: r.size.height.to_f32(),
        }
    }
}

pub(crate) fn quad(r: PhysicalRect) -> Quad {
    let r = RectF::from(r);
    let (x2, y2) = (r.x + r.width, r.y + r.height);
    [(r.x, r.y), (x2, r.y), (x2, y2), (r.x, y2)]
}

/// Матрица 4×4 (`gfx::Transform`), строка — первый индекс.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Matrix([[f64; 4]; 4]);

/// `gfx::SinCosDegrees`: точные значения у кратных 90°.
fn sin_cos(deg: f64) -> (f64, f64) {
    match deg.rem_euclid(360.0) {
        0.0 => (0.0, 1.0),
        90.0 => (1.0, 0.0),
        180.0 => (0.0, -1.0),
        270.0 => (-1.0, 0.0),
        _ => deg.to_radians().sin_cos(),
    }
}

impl Matrix {
    const IDENTITY: Matrix = Matrix([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);

    fn mul(&self, o: &Matrix) -> Matrix {
        Matrix(std::array::from_fn(|r| {
            std::array::from_fn(|c| (0..4).map(|k| self.0[r][k] * o.0[k][c]).sum())
        }))
    }

    fn translate(x: f64, y: f64, z: f64) -> Matrix {
        let mut m = Matrix::IDENTITY;
        (m.0[0][3], m.0[1][3], m.0[2][3]) = (x, y, z);
        m
    }

    fn scale(x: f64, y: f64, z: f64) -> Matrix {
        let mut m = Matrix::IDENTITY;
        (m.0[0][0], m.0[1][1], m.0[2][2]) = (x, y, z);
        m
    }

    /// `Transform::RotateAbout`: ось нулевой длины — без поворота.
    fn rotate(x: f64, y: f64, z: f64, deg: f64) -> Matrix {
        let len = (x * x + y * y + z * z).sqrt();
        if len == 0.0 {
            return Matrix::IDENTITY;
        }
        let (x, y, z) = (x / len, y / len, z / len);
        let (s, c) = sin_cos(deg);
        let t = 1.0 - c;
        Matrix([
            [t * x * x + c, t * x * y - s * z, t * x * z + s * y, 0.0],
            [t * x * y + s * z, t * y * y + c, t * y * z - s * x, 0.0],
            [t * x * z - s * y, t * y * z + s * x, t * z * z + c, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// `Transform::Skew`.
    fn skew(x: f64, y: f64) -> Matrix {
        let mut m = Matrix::IDENTITY;
        (m.0[0][1], m.0[1][0]) = (x.to_radians().tan(), y.to_radians().tan());
        m
    }

    /// `Transform::ApplyPerspectiveDepth`.
    fn perspective(depth: f64) -> Matrix {
        let mut m = Matrix::IDENTITY;
        m.0[3][2] = -1.0 / depth;
        m
    }

    /// Отображение плоскости `z = 0` с отбрасыванием `z` результата (`Transform::Flatten`).
    fn flatten(&self) -> Plane {
        let m = &self.0;
        Plane([0, 1, 3].map(|r| [m[r][0], m[r][1], m[r][3]]))
    }

    /// Матрица `self` вокруг точки `(x, y)`.
    pub(crate) fn around(&self, x: f64, y: f64) -> Matrix {
        Matrix::translate(x, y, 0.0)
            .mul(self)
            .mul(&Matrix::translate(-x, -y, 0.0))
    }

    /// Определитель без строки `r` и столбца `c`.
    fn minor(&self, r: usize, c: usize) -> f64 {
        let without = |k: usize| -> [usize; 3] { std::array::from_fn(|i| i + usize::from(i >= k)) };
        let ([r0, r1, r2], [c0, c1, c2]) = (without(r), without(c));
        let m = &self.0;
        m[r0][c0] * (m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1])
            - m[r0][c1] * (m[r1][c0] * m[r2][c2] - m[r1][c2] * m[r2][c0])
            + m[r0][c2] * (m[r1][c0] * m[r2][c1] - m[r1][c1] * m[r2][c0])
    }

    fn cofactor(&self, r: usize, c: usize) -> f64 {
        let minor = self.minor(r, c);
        if (r + c).is_multiple_of(2) { minor } else { -minor }
    }

    fn determinant(&self) -> f64 {
        (0..4).map(|c| self.0[0][c] * self.cofactor(0, c)).sum()
    }

    /// Обратная матрица; у вырожденной — единичная (`gfx::Transform::GetInverse`, transform.cc:479).
    fn inverse(&self) -> Matrix {
        let det = self.determinant();
        if !det.is_normal() {
            return Matrix::IDENTITY;
        }
        Matrix(std::array::from_fn(|r| std::array::from_fn(|c| self.cofactor(c, r) / det)))
    }

    /// `gfx::Transform::IsBackFaceVisible` (transform.cc:424): знак `z` нормали плоскости `z = 0`.
    fn back_face_visible(&self) -> bool {
        let det = self.determinant();
        det != 0.0 && self.minor(2, 2) * det < 0.0
    }

    /// По каким осям бокс с этой матрицей передаёт содержимому дробный остаток своего начала (Blink
    /// `CanPropagateSubpixelAccumulation`, paint_property_tree_builder.cc:713): перенос — по обеим,
    /// масштаб с переносом — по осям с масштабом 1, прочие — ни по одной.
    fn keeps_subpixel(&self) -> [bool; 2] {
        let m = &self.0;
        let scale = (0..4).all(|r| (0..3).all(|c| r == c || m[r][c] == 0.0)) && m[3][3] == 1.0;
        [scale && m[0][0] == 1.0, scale && m[1][1] == 1.0]
    }
}

/// Отображение плоскости в плоскость в однородных координатах.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Plane([[f64; 3]; 3]);

impl Plane {
    /// Точка (`Transform::MapPoint`): деление на `w`, если он не 1 и нормальное число.
    fn map(&self, x: f64, y: f64) -> (f64, f64) {
        let [px, py, w] = self.0.map(|r| r[0] * x + r[1] * y + r[2]);
        if w != 1.0 && w.is_normal() {
            (px / w, py / w)
        } else {
            (px, py)
        }
    }

    pub fn map_quad(&self, q: Quad) -> Quad {
        q.map(|(x, y)| {
            let (x, y) = self.map(f64::from(x), f64::from(y));
            (x as f32, y as f32)
        })
    }

    /// Строки подряд.
    pub(crate) fn rows(&self) -> [f64; 9] {
        std::array::from_fn(|i| self.0[i / 3][i % 3])
    }

    /// Точка плоскости, видимая в точке `x`, `y` (`Transform::ProjectPoint` обратной матрицы);
    /// вырожденное преобразование и точка за наблюдателем — `None`.
    pub fn unmap(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let m = &self.0;
        let minor = |r: usize, c: usize| {
            let (r1, r2, c1, c2) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
            m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
        };
        let det: f64 = (0..3).map(|c| m[0][c] * minor(0, c)).sum();
        if !det.is_normal() {
            return None;
        }
        let [px, py, w] =
            [0, 1, 2].map(|c| (minor(0, c) * x + minor(1, c) * y + minor(2, c)) / det);
        (w > 0.0).then(|| (px / w, py / w))
    }
}

/// Преобразование бокса и его место в цепочке содержащих блоков.
pub(crate) struct Transform {
    /// Матрица в координатах рамки, с `transform-origin`.
    matrix: Matrix,
    /// `perspective` контейнера — родительского элемента: элемент и матрица в его координатах.
    perspective: Option<(u32, Matrix)>,
    /// Контейнер — родительский элемент с `preserve-3d`: плоскость не сводится.
    accumulate: bool,
    /// Сам бокс — `preserve-3d`: матрицы детей складываются с его.
    preserves: bool,
    /// Следующий бокс с преобразованием в цепочке контейнеров.
    parent: Option<u32>,
    /// Начало бокса при отрисовке округляется до целого пикселя (Blink
    /// `NeedsPaintOffsetTranslation`): есть своё преобразование или скрыта обратная сторона.
    snaps: bool,
    /// Есть своя матрица (а не только `perspective` родителя, `preserve-3d`, обратная сторона).
    pub moves: bool,
    /// Своя матрица записана трёхмерной операцией: содержимое — слой cc (Blink `k3DTransform`,
    /// compositing_reason_finder.cc:548).
    solid: bool,
    /// Содержимое рисуется группой ([`scales`]).
    scales: bool,
    backface: Backface,
    /// Лист `preserve-3d`: родитель — `preserve-3d`, в том числе строчный, сам бокс — нет.
    leaf: bool,
    /// Преобразования, скрытая обратная сторона которых прячет бокс мимо цепочки контейнеров.
    escapes: Vec<u32>,
}

/// Обратная сторона бокса (Blink `TransformPaintPropertyNode::BackfaceVisibility`,
/// paint_property_tree_builder.cc:1627).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Backface {
    Hidden,
    Visible,
    /// Как у ближайшего бокса с преобразованием в цепочке контейнеров.
    Inherited,
}

/// `ComputedStyle::Has3DTransformOperation` (computed_style.h:2117): трёхмерная по записи операция,
/// кроме `perspective()`.
fn has_3d_operation(cs: &ComputedStyle) -> bool {
    let [translate, rotate, scale, list] =
        [P::Translate, P::Rotate, P::Scale, P::Transform].map(|p| items(value(cs, p)));
    let turned = match rotate {
        [Value::Ident(k), _] => matches!(k, K::X | K::Y),
        [Value::List(_, l), _] if l.len() == 3 => number(&l[0]) != 0.0 || number(&l[1]) != 0.0,
        _ => false,
    };
    turned
        || translate
            .get(2)
            .is_some_and(|z| length(Some(z), 0.0) != 0.0)
        || scale.get(2).is_some_and(|z| number(z) != 1.0)
        || list.iter().any(|f| {
            matches!(
                f,
                Value::Function(
                    K::ScaleZ
                        | K::Scale3d
                        | K::TranslateZ
                        | K::Translate3d
                        | K::RotateX
                        | K::RotateY
                        | K::Rotate3d
                        | K::Matrix3d,
                    _
                )
            )
        })
}

fn value(cs: &ComputedStyle, p: P) -> Option<&Value> {
    cs.get(p)
        .filter(|v| !matches!(v, Value::Ident(K::None | K::Auto)))
}

/// Число, процент (доля) или угол в градусах.
pub(crate) fn number(v: &Value) -> f64 {
    match v {
        Value::Numeric(n, u) => match u {
            Unit::Percent => n / 100.0,
            Unit::Angle("rad") => n.to_degrees(),
            Unit::Angle("grad") => n * 0.9,
            Unit::Angle("turn") => n * 360.0,
            _ => *n,
        },
        Value::Math(m) => m.evaluate(&|_, _| None, Some(1.0)).unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Длина или процент от `basis` (`FloatValueForLength`).
fn length(v: Option<&Value>, basis: f32) -> f64 {
    match v {
        Some(Value::Numeric(n, Unit::Length("px"))) => f64::from(*n as f32),
        Some(Value::Numeric(n, Unit::Percent)) => f64::from(basis * *n as f32 / 100.0),
        Some(Value::Math(m)) => m
            .evaluate(&|_, _| None, Some(f64::from(basis)))
            .map_or(0.0, |v| f64::from(v as f32)),
        Some(Value::Ident(K::Left | K::Top)) | None => 0.0,
        Some(Value::Ident(K::Right | K::Bottom)) => f64::from(basis),
        Some(Value::Ident(K::Center)) => f64::from(basis / 2.0),
        _ => 0.0,
    }
}

fn items(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::List(_, l)) => l,
        Some(v) => std::slice::from_ref(v),
        None => &[],
    }
}

/// `TransformBuilder::CreateTransformOperations` и `TransformOperation::Apply`.
fn function(id: K, a: &[Value], size: Size<f32>) -> Matrix {
    let n = |i: usize| a.get(i).map(number);
    let x = |i| length(a.get(i), size.width);
    let y = |i| length(a.get(i), size.height);
    let one = |i| n(i).unwrap_or(1.0);
    let zero = |i| n(i).unwrap_or(0.0);
    match id {
        K::Translate | K::Translate3d => Matrix::translate(x(0), y(1), length(a.get(2), 0.0)),
        K::TranslateX => Matrix::translate(x(0), 0.0, 0.0),
        K::TranslateY => Matrix::translate(0.0, y(0), 0.0),
        K::TranslateZ => Matrix::translate(0.0, 0.0, length(a.first(), 0.0)),
        K::Scale => Matrix::scale(one(0), n(1).unwrap_or(one(0)), 1.0),
        K::ScaleX => Matrix::scale(one(0), 1.0, 1.0),
        K::ScaleY => Matrix::scale(1.0, one(0), 1.0),
        K::ScaleZ => Matrix::scale(1.0, 1.0, one(0)),
        K::Scale3d => Matrix::scale(one(0), one(1), one(2)),
        K::Rotate | K::RotateZ => Matrix::rotate(0.0, 0.0, 1.0, zero(0)),
        K::RotateX => Matrix::rotate(1.0, 0.0, 0.0, zero(0)),
        K::RotateY => Matrix::rotate(0.0, 1.0, 0.0, zero(0)),
        K::Rotate3d => Matrix::rotate(zero(0), zero(1), zero(2), zero(3)),
        K::Skew => Matrix::skew(zero(0), zero(1)),
        K::SkewX => Matrix::skew(zero(0), 0.0),
        K::SkewY => Matrix::skew(0.0, zero(0)),
        K::Matrix if a.len() == 6 => Matrix([
            [zero(0), zero(2), 0.0, zero(4)],
            [zero(1), zero(3), 0.0, zero(5)],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]),
        K::Matrix3d if a.len() == 16 => Matrix(std::array::from_fn(|r| {
            std::array::from_fn(|c| zero(c * 4 + r))
        })),
        K::Perspective if !matches!(a.first(), Some(Value::Ident(_)) | None) => {
            Matrix::perspective(length(a.first(), 0.0).max(1.0))
        }
        _ => Matrix::IDENTITY,
    }
}

/// `ComputedStyle::ApplyTransform`: матрица в координатах рамки; `None` — `HasTransform` нет.
/// `content` — поле содержимого (`transform-box: content-box`), `border` — рамка.
fn matrix(cs: &ComputedStyle, border: Size<f32>, content: taffy::Rect<f32>) -> Option<Matrix> {
    let (left, top, size) = reference_box(cs, border, content);
    let parts = parts(cs, size);
    if parts.iter().all(Option::is_none) {
        return None;
    }

    let o = items(cs.get(P::TransformOrigin));
    let origin = match o {
        [] => (
            f64::from(size.width / 2.0),
            f64::from(size.height / 2.0),
            0.0,
        ),
        _ => (
            length(o.first(), size.width),
            length(o.get(1), size.height),
            length(o.get(2), 0.0),
        ),
    };
    let origin = (origin.0 + left, origin.1 + top, origin.2);
    let mut m = Matrix::translate(origin.0, origin.1, origin.2);
    for part in parts.into_iter().flatten() {
        m = m.mul(&part);
    }
    Some(m.mul(&Matrix::translate(-origin.0, -origin.1, -origin.2)))
}

/// Матрицы `translate`, `rotate`, `scale` и `transform` без `transform-origin`; `None` — не задано.
fn parts(cs: &ComputedStyle, size: Size<f32>) -> [Option<Matrix>; 4] {
    let [translate, rotate, scale, list] =
        [P::Translate, P::Rotate, P::Scale, P::Transform].map(|p| value(cs, p));
    let turn = rotate.and_then(|_| items(rotate).split_last()).map(|(angle, axis)| {
        let (x, y, z) = match axis {
            [Value::Ident(K::X)] => (1.0, 0.0, 0.0),
            [Value::Ident(K::Y)] => (0.0, 1.0, 0.0),
            [Value::List(_, l)] if l.len() == 3 => (number(&l[0]), number(&l[1]), number(&l[2])),
            _ => (0.0, 0.0, 1.0),
        };
        Matrix::rotate(x, y, z, number(angle))
    });
    let grow = scale.map(|_| {
        let s = items(scale);
        let x = s.first().map_or(1.0, number);
        let y = s.get(1).map_or(x, number);
        Matrix::scale(x, y, s.get(2).map_or(1.0, number))
    });
    let list = list.map(|_| {
        items(list).iter().fold(Matrix::IDENTITY, |m, f| match f {
            Value::Function(id, a) => m.mul(&function(*id, a, size)),
            _ => m,
        })
    });
    [translate.map(|_| function(K::Translate3d, items(translate), size)), rotate.map(|_| turn.unwrap_or(Matrix::IDENTITY)), grow, list]
}

/// Своя матрица бокса — двумерный масштаб без сдвига, и содержимое рисуется группой (Blink
/// `NeedsEffectFor2DScaleTransform`, paint_property_tree_builder.cc:1865). Замещаемый элемент
/// отсеивает вызывающий. `backdrop-filter` у потомка не проверяется: он не рисуется вовсе.
fn scales(cs: &ComputedStyle, size: Size<f32>) -> bool {
    let mut found = false;
    for m in parts(cs, size).into_iter().flatten().filter(|m| m.0 != Matrix::IDENTITY.0) {
        let Matrix(m) = m;
        if m[2][2] != 1.0 || m[3][3] != 1.0 || (0..4).any(|r| (0..4).any(|c| r != c && m[r][c] != 0.0)) {
            return false;
        }
        found = true;
    }
    found
        && value(cs, P::OffsetPath).is_none()
        && value(cs, P::BackdropFilter).is_none()
        && !has_3d_operation(cs)
        && !preserves_3d(cs)
        && !crate::positioned::will_transform(cs)
}

/// Поле отсчёта `transform`: сдвиг от рамки и размер.
fn reference_box(cs: &ComputedStyle, border: Size<f32>, content: taffy::Rect<f32>) -> (f64, f64, Size<f32>) {
    // `UsedTransformBox` у бокса CSS: `fill-box` — поле содержимого.
    match cs.get(P::TransformBox) {
        Some(Value::Ident(K::ContentBox | K::FillBox)) => (
            f64::from(content.left),
            f64::from(content.top),
            Size {
                width: (border.width - content.left - content.right).max(0.0),
                height: (border.height - content.top - content.bottom).max(0.0),
            },
        ),
        _ => (0.0, 0.0, border),
    }
}

/// `ComputedStyle::Preserves3D`: `preserve-3d` без группирующих свойств
/// (`HasGroupingPropertyForUsedTransformStyle3D`).
pub(crate) fn preserves_3d(cs: &ComputedStyle) -> bool {
    let word = |p, ks: &[K]| matches!(cs.get(p), Some(Value::Ident(k)) if ks.contains(k));
    let visible = |p| cs.get(p).is_none() || word(p, &[K::Visible]);
    word(P::TransformStyle, &[K::Preserve3d])
        && visible(P::OverflowX)
        && visible(P::OverflowY)
        && crate::convert::opacity(cs) >= 1.0
        && !word(P::Isolation, &[K::Isolate])
        && (cs.get(P::MixBlendMode).is_none() || word(P::MixBlendMode, &[K::Normal]))
        && [
            P::Filter,
            P::BackdropFilter,
            P::ClipPath,
            P::MaskImage,
            P::ViewTransitionName,
        ]
        .into_iter()
        .all(|p| value(cs, p).is_none())
        && !words(cs.get(P::Contain)).any(|k| matches!(k, K::Paint | K::Strict | K::Content))
}

fn words(v: Option<&Value>) -> impl Iterator<Item = K> {
    items(v).iter().filter_map(|v| match v {
        Value::Ident(k) => Some(*k),
        _ => None,
    })
}

/// `perspective` и `perspective-origin` бокса размера `size` (`GetTransformFromContainer`).
fn perspective(cs: &ComputedStyle, size: Size<f32>) -> Option<Matrix> {
    let d = length(Some(value(cs, P::Perspective)?), 0.0).max(1.0);
    let o = items(cs.get(P::PerspectiveOrigin));
    let (x, y) = match o {
        [] => (f64::from(size.width / 2.0), f64::from(size.height / 2.0)),
        _ => (length(o.first(), size.width), length(o.get(1), size.height)),
    };
    Some(
        Matrix::translate(x, y, 0.0)
            .mul(&Matrix::perspective(d))
            .mul(&Matrix::translate(-x, -y, 0.0)),
    )
}

/// Контейнер бокса — элемент, родительский для него: стиль и размер рамки.
pub(crate) struct Container<'a> {
    pub el: u32,
    pub cs: &'a ComputedStyle,
    pub size: Size<f32>,
}

impl Transform {
    /// `None` — бокс координат не меняет, 3D-контекста не создаёт и обратной стороны под чужим
    /// преобразованием не скрывает. `apart` — бокс в [`Layout::inline_leaves`], `past_surface` —
    /// [`Layout::past_surface`].
    pub fn new(
        cs: &ComputedStyle,
        l: &taffy::Layout,
        container: Option<Container<'_>>,
        apart: bool,
        past_surface: bool,
        parent: Option<u32>,
    ) -> Option<Transform> {
        let bp = l.border + l.padding;
        let own = matrix(cs, l.size, bp);
        let persp = container
            .as_ref()
            .and_then(|c| Some((c.el, perspective(c.cs, c.size)?)));
        let hides = |cs: &ComputedStyle| matches!(cs.get(P::BackfaceVisibility), Some(Value::Ident(K::Hidden)));
        let hidden = hides(cs);
        let preserves = preserves_3d(cs);
        let accumulate = container.as_ref().is_some_and(|c| preserves_3d(c.cs));
        // Лист без своей матрицы повёрнут вместе с контейнером и со скрытой обратной стороной того
        // скрыт целиком ([`Layout::flattens`]).
        let behind = accumulate && own.is_none() && !preserves && container.is_some_and(|c| hides(c.cs));
        if own.is_none() && persp.is_none() && !preserves && !((hidden || apart) && parent.is_some()) && !behind && !past_surface {
            return None;
        }
        let backface = if hidden || behind {
            Backface::Hidden
        } else if preserves || apart || past_surface || (own.is_some() && (accumulate || has_3d_operation(cs))) {
            Backface::Visible
        } else {
            Backface::Inherited
        };
        Some(Transform {
            solid: own.is_some() && has_3d_operation(cs),
            scales: scales(cs, reference_box(cs, l.size, bp).2),
            leaf: apart || (accumulate && !preserves),
            escapes: Vec::new(),
            snaps: own.is_some() || hidden || apart,
            moves: own.is_some(),
            backface,
            matrix: own.unwrap_or(Matrix::IDENTITY),
            perspective: persp,
            accumulate,
            preserves,
            parent,
        })
    }
}

/// Разрешённое значение `transform` (Blink `ComputedStyleUtils::ResolvedTransform`): только
/// список `transform` от рамки размера `size` (у строчного незамещённого — пустой), без
/// `transform-origin` и отдельных `translate`/`rotate`/`scale`. `ValueForTransform`: `matrix()`
/// у плоской матрицы (`Is2dTransform`), иначе `matrix3d()`; числа по столбцам, `double`.
pub(crate) fn used(cs: &ComputedStyle, size: Size<f32>) -> Option<crate::UsedTransform> {
    let list = value(cs, P::Transform)?;
    let m = items(Some(list))
        .iter()
        .fold(Matrix::IDENTITY, |m, f| match f {
            Value::Function(id, a) => m.mul(&function(*id, a, size)),
            _ => m,
        })
        .0;
    let f = |r: usize, c: usize| m[r][c];
    let flat = f(2, 2) == 1.0
        && f(3, 3) == 1.0
        && [
            (0, 2),
            (1, 2),
            (2, 0),
            (2, 1),
            (2, 3),
            (3, 0),
            (3, 1),
            (3, 2),
        ]
        .iter()
        .all(|&(r, c)| f(r, c) == 0.0);
    Some(if flat {
        crate::UsedTransform::Matrix([f(0, 0), f(1, 0), f(0, 1), f(1, 1), f(0, 3), f(1, 3)])
    } else {
        crate::UsedTransform::Matrix3d(std::array::from_fn(|i| f(i % 4, i / 4)))
    })
}

/// Место бокса в 3D-сцене.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SceneRole {
    /// Не `preserve-3d`.
    None,
    /// `preserve-3d` вне чужой сцены: начинает свою.
    Root,
    /// `preserve-3d` внутри сцены.
    Inner,
}

/// Накопленная матрица бокса до корня его 3D-контекста.
pub(crate) struct Accumulated {
    matrix: Matrix,
    /// Следующий бокс с преобразованием за корнем контекста.
    pub parent: Option<u32>,
}

impl Accumulated {
    /// Матрица сведённой плоскости.
    pub fn plane(&self) -> Plane {
        self.matrix.flatten()
    }

    /// Матрица 4×4 по строкам.
    pub fn full(&self) -> [[f64; 4]; 4] {
        self.matrix.0
    }

    /// Плоскость экрана в координатах бокса: обращается полная матрица, сводится результат.
    pub fn screen_plane(&self) -> Plane {
        self.matrix.inverse().flatten()
    }
}

impl Layout {
    /// Матрицы `el` и его контейнеров до сведения плоскости; `origin` — начало бокса, вокруг
    /// которого берётся его матрица, `container` — начало контейнера с `perspective`.
    pub(crate) fn accumulated(
        &self,
        el: u32,
        mut origin: impl FnMut(u32) -> (f64, f64),
        mut container: impl FnMut(u32) -> (f64, f64),
    ) -> Option<Accumulated> {
        let mut acc = Matrix::IDENTITY;
        let mut root = el;
        loop {
            let t = self.transforms.get(&root)?;
            let (x, y) = origin(root);
            acc = t.matrix.around(x, y).mul(&acc);
            if let Some((c, p)) = &t.perspective {
                let (x, y) = container(*c);
                acc = p.around(x, y).mul(&acc);
            }
            match t.parent {
                Some(p) if t.accumulate => root = p,
                parent => {
                    return Some(Accumulated { matrix: acc, parent });
                }
            }
        }
    }

    /// Корень 3D-контекста бокса `el` — бокс, после матрицы которого плоскость сводится
    /// ([`accumulated`](Self::accumulated)), — и следующее за ним преобразование.
    pub(crate) fn context_root(&self, el: u32) -> (u32, Option<u32>) {
        let mut root = el;
        loop {
            let Some(t) = self.transforms.get(&root) else { return (root, None) };
            match t.parent {
                Some(p) if t.accumulate => root = p,
                parent => return (root, parent),
            }
        }
    }

    /// Лист `preserve-3d`: сводит содержимое в свою плоскость и скрытой обратной стороной прячет его
    /// целиком — у листа узел эффекта (Blink `kTransform3DSceneLeaf`).
    pub(crate) fn flattens(&self, el: u32) -> bool {
        self.transforms.get(&el).is_some_and(|t| t.leaf)
    }

    /// Родитель-элемент с боксом: `display: contents` бокса не создаёт, и стиль родителя Blink берёт
    /// сквозь него (`LayoutObject::NearestAncestorForElement`).
    pub(crate) fn element_parent<T: crate::LayoutTree>(&self, tree: &T, el: u32) -> Option<u32> {
        self.ancestors(tree, el).find(|p| self.boxes.contains_key(p))
    }

    /// Вынесенный бокс `el` выходит из листа строчного `preserve-3d` к преобразованию `outer` со
    /// скрытой обратной стороной. Рисуется он в поверхность листа, и сторона его слоя считается до
    /// неё, а не до `outer` (cc `IsTargetSpaceTransformBackFaceVisible`, draw_property_utils.cc:420).
    pub(crate) fn past_surface<T: crate::LayoutTree>(&self, tree: &T, el: u32, outer: Option<u32>) -> bool {
        !self.inline_leaves.is_empty()
            && outer.and_then(|o| self.transforms.get(&o)).is_some_and(|t| t.backface != Backface::Visible)
            && self.ancestors(tree, el)
                .take_while(|p| Some(*p) != outer)
                .any(|p| self.inline_leaves.contains(&p) && self.transforms.get(&p).is_some_and(|t| t.leaf))
    }

    /// Скрытые обратные стороны, из которых боксы выходят цепочкой контейнеров: эффект листа, в
    /// отличие от содержащего блока, действует на всех потомков в дереве элементов (cc
    /// `EffectTree::UpdateBackfaceVisibility`, property_tree.cc:1228).
    pub(crate) fn find_escapes<T: crate::LayoutTree>(&mut self, tree: &T) {
        let hides = |t: &Transform| t.leaf && t.backface == Backface::Hidden;
        if self.inline_leaves.is_empty() && !self.transforms.values().any(hides) {
            return;
        }
        // Преобразование, обратная сторона которого прячет эффект элемента.
        let hidden_by = |p: u32| match self.transforms.get(&p) {
            Some(t) => hides(t).then_some(p),
            // Строчный лист без слоя своего узла не имеет: эффект — в преобразовании вокруг него.
            None => self
                .boxes
                .get(&p)
                .filter(|g| g.inline && !g.positioned && g.stack.is_none())
                .filter(|_| self.inline_leaves.contains(&p))
                .and_then(|g| g.transform),
        };
        let found: Vec<(u32, Vec<u32>)> = self
            .transforms
            .keys()
            .filter_map(|&el| {
                let (root, outer) = self.context_root(el);
                // Строчные листы под одним преобразованием дают одно и то же.
                let mut seen = std::collections::HashSet::new();
                let by: Vec<u32> = self.ancestors(tree, root)
                    .take_while(|p| Some(*p) != outer)
                    .filter_map(hidden_by)
                    .filter(|&t| seen.insert(t))
                    .collect();
                (!by.is_empty()).then_some((el, by))
            })
            .collect();
        crate::counts::add(|c| c.escapes += found.iter().map(|(_, by)| by.len() as u64).sum::<u64>());
        for (el, by) in found {
            self.transforms.get_mut(&el).expect("найденный бокс").escapes = by;
        }
    }

    /// Преобразования, скрытая обратная сторона которых прячет бокс `el` мимо цепочки контейнеров
    /// ([`find_escapes`](Self::find_escapes)).
    pub(crate) fn escapes(&self, el: u32) -> &[u32] {
        self.transforms.get(&el).map_or(&[], |t| &t.escapes)
    }

    /// Матрица бокса — трёхмерная по записи.
    pub(crate) fn is_solid(&self, el: u32) -> bool {
        self.transforms.get(&el).is_some_and(|t| t.solid)
    }

    /// Содержимое бокса рисуется группой из-за масштаба ([`scales`]).
    pub(crate) fn is_scaled(&self, el: u32) -> bool {
        self.transforms.get(&el).is_some_and(|t| t.scales)
    }

    /// Место бокса `el` в 3D-сцене (`transform-style: preserve-3d`).
    pub(crate) fn scene_role(&self, el: u32) -> SceneRole {
        match self.transforms.get(&el) {
            Some(t) if t.preserves && t.accumulate => SceneRole::Inner,
            Some(t) if t.preserves => SceneRole::Root,
            _ => SceneRole::None,
        }
    }

    /// Бокс, чьей матрицей рисуется плоскость `el`. Лист 3D-сцены без своей матрицы лежит в плоскости
    /// контейнера: `perspective` её точек не двигает, а содержащим блоком лист не служит — потомок с
    /// `position: absolute` рисуется матрицей контейнера, и общая у них скобка должна быть одна.
    pub(crate) fn matrix_box(&self, el: u32) -> u32 {
        self.transforms
            .get(&el)
            .filter(|t| t.accumulate && !t.moves && !t.preserves)
            .and_then(|t| t.parent)
            .unwrap_or(el)
    }

    /// Следующий бокс с преобразованием в цепочке контейнеров `el`; округляется ли начало рамки
    /// `el` при отрисовке и по каким осям остаток достаётся содержимому.
    pub(crate) fn transform_origin_rule(&self, el: u32) -> Option<(Option<u32>, bool, [bool; 2])> {
        let t = self.transforms.get(&el)?;
        Some((t.parent, t.snaps, t.matrix.keeps_subpixel()))
    }

    /// Содержимое бокса `from` скрыто: `backface-visibility: hidden` его или бокса, у которого он
    /// видимость обратной стороны наследует, при видимой обратной стороне относительно корня
    /// 3D-контекста (cc `IsTransformToRootOf3DRenderingContextBackFaceVisible`,
    /// draw_property_utils.cc:436).
    pub(crate) fn backface_hides(
        &self,
        from: Option<u32>,
        origin: impl FnMut(u32) -> (f64, f64),
        container: impl FnMut(u32) -> (f64, f64),
    ) -> bool {
        let mut next = from;
        while let Some(el) = next {
            let Some(t) = self.transforms.get(&el) else {
                return false;
            };
            match t.backface {
                Backface::Visible => return false,
                Backface::Hidden => {
                    return self
                        .accumulated(el, origin, container)
                        .is_some_and(|a| a.matrix.back_face_visible());
                }
                Backface::Inherited => next = t.parent,
            }
        }
        false
    }

    /// Отображение координат окна без преобразований в координаты окна с ними для содержимого
    /// бокса `from` — ближайшего с преобразованием в цепочке контейнеров.
    pub(crate) fn plane(&self, state: &ScrollState, from: Option<u32>) -> Option<Plane> {
        let origin = |el: u32| {
            let o = self.window_origin(state, el);
            (o.left.to_f64(), o.top.to_f64())
        };
        let mut next = from;
        let mut result: Option<Plane> = None;
        while let Some(el) = next {
            let a = self.accumulated(el, origin, origin)?;
            let p = a.matrix.flatten();
            result = Some(match result {
                None => p,
                Some(r) => Plane(std::array::from_fn(|i| {
                    std::array::from_fn(|j| (0..3).map(|k| p.0[i][k] * r.0[k][j]).sum())
                })),
            });
            next = a.parent;
        }
        result
    }

    /// Начало рамки бокса в координатах окна без преобразований.
    fn window_origin(&self, state: &ScrollState, el: u32) -> PhysicalOffset {
        self.boxes
            .get(&el)
            .map_or_else(PhysicalOffset::default, |g| {
                self.absolute_rect(state, g).offset - crate::scroll_shift(self.window_scroll(state))
            })
    }

    /// Прямоугольник `r` в координатах окна без преобразований ([`box_model`](Self::box_model))
    /// бокса `el` — после преобразований бокса и его контейнеров (Blink
    /// `LayoutObject::LocalToAbsoluteQuad`).
    pub fn transformed_quad(&self, state: &ScrollState, el: u32, r: PhysicalRect) -> Quad {
        let from = self.boxes.get(&el).and_then(|g| g.transform);
        self.quads(state, from, &[r])[0]
    }

    pub(crate) fn quads(
        &self,
        state: &ScrollState,
        from: Option<u32>,
        rects: &[PhysicalRect],
    ) -> Vec<Quad> {
        let plane = self.plane(state, from);
        rects
            .iter()
            .map(|&r| match &plane {
                Some(p) => p.map_quad(quad(r)),
                None => quad(r),
            })
            .collect()
    }

    /// Описанные прямоугольники с точностью `LayoutUnit`; без преобразований — как есть.
    pub(crate) fn placed(
        &self,
        state: &ScrollState,
        from: Option<u32>,
        rects: Vec<PhysicalRect>,
    ) -> Vec<PhysicalRect> {
        if from.is_none() {
            return rects;
        }
        let unit = LayoutUnit::from_f32_round;
        self.quads(state, from, &rects)
            .into_iter()
            .map(|q| {
                let r = RectF::bounding(q);
                PhysicalRect {
                    offset: PhysicalOffset {
                        left: unit(r.x),
                        top: unit(r.y),
                    },
                    size: PhysicalSize {
                        width: unit(r.width),
                        height: unit(r.height),
                    },
                }
            })
            .collect()
    }
}
