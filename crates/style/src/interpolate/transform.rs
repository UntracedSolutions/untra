//! Списки функций `transform`: попарное смешение, дополнение единичными и композиция.
//!
//! Перенесено из эталонной версии Chromium (`versions.toml`, BSD-3-Clause), каталог
//! `third_party/blink/renderer/platform/transforms/` (Copyright 1999-2013 Lars Knoll, Apple Inc.,
//! The Chromium Authors): `transform_operations.cc` — списки,
//! `{translate,scale,rotate,skew,perspective}_transform_operation.cc` — пары функций;
//! `platform/geometry/{length,calculation_value}.cc` — длины внутри `translate*()`.
//!
//! Остаток списков без общего префикса смешивает матрица (`decompose.rs`). Не перенесено:
//! `InterpolatedTransformOperation` — остаток, где есть проценты; такая пара не сливается.

use css::{PixelsAndPercent, Unit, Value, ValueId as K, ValueRange};

use super::decompose;
use super::rotation::Rotation;
use crate::matrix::Transform;

/// `blink::Blend` (platform/geometry/blend.h:30).
fn blend(from: f64, to: f64, progress: f64) -> f64 {
    from + (to - from) * progress
}

/// `Length` функции `translate*()`: `Fixed`, `Percent` или `Calculated` без выражения.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Offset {
    Px(f32),
    Percent(f32),
    Calc { px: f32, percent: f32 },
}

impl Offset {
    const ZERO: Offset = Offset::Px(0.0);

    /// `None` — выражение с `min()`, `max()` и прочим, что не сводится к паре.
    fn of(v: &Value) -> Option<Offset> {
        match v {
            Value::Numeric(n, Unit::Length("px")) => Some(Offset::Px(*n as f32)),
            Value::Numeric(n, Unit::Percent) => Some(Offset::Percent(*n as f32)),
            Value::Math(m) => {
                let p = m.to_pixels_and_percent(&|_, _| None, 1.0)?;
                Some(if p.has_explicit_percent {
                    Offset::Calc { px: p.pixels, percent: p.percent }
                } else {
                    Offset::Px(p.pixels)
                })
            }
            _ => None,
        }
    }

    fn value(self) -> Value {
        match self {
            Offset::Px(n) => px(f64::from(n)),
            Offset::Percent(n) => Value::Numeric(f64::from(n), Unit::Percent),
            Offset::Calc { px, percent } => Value::Math(Box::new(
                PixelsAndPercent {
                    pixels: px,
                    percent,
                    has_explicit_pixels: true,
                    has_explicit_percent: true,
                }
                .to_math(ValueRange::All),
            )),
        }
    }

    /// `Length::IsZero`: выражение нулём не бывает.
    fn is_zero(self) -> bool {
        matches!(self, Offset::Px(0.0) | Offset::Percent(0.0))
    }

    /// `Length::GetPixelsAndPercent`.
    fn pair(self) -> (f32, f32) {
        match self {
            Offset::Px(n) => (n, 0.0),
            Offset::Percent(n) => (0.0, n),
            Offset::Calc { px, percent } => (px, percent),
        }
    }

    /// `Length::Blend` (length.h:367-387) с диапазоном `kAll`.
    fn blend(from: Offset, to: Offset, progress: f64) -> Offset {
        if progress == 0.0 {
            return from;
        }
        if progress == 1.0 {
            return to;
        }
        let mix = |a: f32, b: f32| (f64::from(a) + f64::from(b - a) * progress) as f32;
        let finite = |v: f32| if v.is_infinite() { f32::MAX.copysign(v) } else { v };
        match (from, to) {
            _ if from.is_zero() && to.is_zero() => to,
            (Offset::Px(a), Offset::Px(b)) => Offset::Px(finite(mix(a, b))),
            (Offset::Percent(a), Offset::Percent(b)) => Offset::Percent(finite(mix(a, b))),
            // `BlendSameTypes`: ноль любого типа берёт тип другого конца.
            (Offset::Percent(a), Offset::Px(0.0)) => Offset::Percent(finite(mix(a, 0.0))),
            (Offset::Px(0.0), Offset::Percent(b)) => Offset::Percent(finite(mix(0.0, b))),
            (Offset::Px(a), Offset::Percent(0.0)) => Offset::Px(finite(mix(a, 0.0))),
            (Offset::Percent(0.0), Offset::Px(b)) => Offset::Px(finite(mix(0.0, b))),
            // `BlendMixedTypes`, `CalculationValue::Blend`.
            _ => {
                let ((apx, apc), (bpx, bpc)) = (from.pair(), to.pair());
                Offset::Calc { px: mix(apx, bpx), percent: mix(apc, bpc) }
            }
        }
    }

    /// `AddLengths` (translate_transform_operation.cc:31-42).
    fn add(a: Offset, b: Offset) -> Offset {
        let ((apx, apc), (bpx, bpc)) = (a.pair(), b.pair());
        match (apx + bpx, apc + bpc) {
            (px, 0.0) => Offset::Px(px),
            (0.0, percent) => Offset::Percent(percent),
            (px, percent) => Offset::Calc { px, percent },
        }
    }
}

fn px(n: f64) -> Value {
    Value::Numeric(n, Unit::Length("px"))
}

/// Длина без процентов в `double` (`z` и `perspective()`).
pub(super) fn fixed(v: &Value) -> Option<f64> {
    match v {
        Value::Numeric(n, Unit::Length("px")) => Some(*n),
        Value::Math(m) => m.evaluate(&|_, _| None, None),
        _ => None,
    }
}

/// Множитель: число или процент (`ComputeNumber`).
pub(super) fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Numeric(n, Unit::Number | Unit::Integer) => Some(*n),
        Value::Numeric(n, Unit::Percent) => Some(n / 100.0),
        Value::Math(m) => m.evaluate(&|_, _| None, Some(1.0)),
        _ => None,
    }
}

/// Угол в градусах (`ComputeDegrees`).
pub(super) fn degrees(v: &Value) -> Option<f64> {
    match v {
        Value::Numeric(n, Unit::Angle(unit)) => Some(match *unit {
            "rad" => n.to_degrees(),
            "grad" => n * 9.0 / 10.0,
            "turn" => n * 360.0,
            _ => *n,
        }),
        Value::Math(m) => m.evaluate(&|_, _| None, Some(1.0)),
        _ => None,
    }
}

fn angle(n: f64) -> Value {
    Value::Numeric(n, Unit::Angle("deg"))
}

fn plain(n: f64) -> Value {
    Value::Numeric(n, Unit::Number)
}

/// `TransformOperation`: функция и её тип (`OperationType`) — имя функции CSS.
#[derive(Clone, PartialEq, Debug)]
pub(super) enum Op {
    Translate(K, Offset3),
    Scale(K, [f64; 3]),
    Rotate(K, Rotation),
    Skew(K, [f64; 2]),
    /// `None` — `perspective(none)`.
    Perspective(Option<f64>),
    /// `matrix()` или `matrix3d()`.
    Matrix(K, Transform),
}

/// Сдвиг `translate*()`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Offset3 {
    x: Offset,
    y: Offset,
    z: f64,
}

/// `Is3DOperation`.
fn is_3d(ty: K) -> bool {
    matches!(ty, K::TranslateZ | K::Translate3d | K::ScaleZ | K::Scale3d)
}

/// `CommonPrimitiveForInterpolation`: тип пары `translate*()` или `scale*()`.
fn common_type(a: K, b: K, flat: K, deep: K) -> K {
    if a == b {
        a
    } else if is_3d(a) || is_3d(b) {
        deep
    } else {
        flat
    }
}

/// `UsedPerspective`, обратная величина; `none` — 0 (`InverseUsedPerspective`).
fn inverse_perspective(p: Option<f64>) -> f64 {
    p.map_or(0.0, |p| 1.0 / p.max(1.0))
}

impl Op {
    /// Функция вычисленного списка (`TransformBuilder::CreateTransformOperations`).
    fn of(v: &Value) -> Option<Op> {
        let Value::Function(ty, args) = v else {
            return None;
        };
        let ty = *ty;
        let offset = |i: usize| args.get(i).map_or(Some(Offset::ZERO), Offset::of);
        let factor = |i: usize| args.get(i).map_or(Some(1.0), number);
        let turn = |i: usize| args.get(i).map_or(Some(0.0), degrees);
        let zero = Offset::ZERO;
        Some(match ty {
            K::Translate => Op::Translate(ty, Offset3 { x: offset(0)?, y: offset(1)?, z: 0.0 }),
            K::TranslateX => Op::Translate(ty, Offset3 { x: offset(0)?, y: zero, z: 0.0 }),
            K::TranslateY => Op::Translate(ty, Offset3 { x: zero, y: offset(0)?, z: 0.0 }),
            K::TranslateZ => {
                Op::Translate(ty, Offset3 { x: zero, y: zero, z: fixed(args.first()?)? })
            }
            K::Translate3d => Op::Translate(
                ty,
                Offset3 { x: offset(0)?, y: offset(1)?, z: fixed(args.get(2)?)? },
            ),
            K::Scale => {
                let x = factor(0)?;
                Op::Scale(ty, [x, args.get(1).map_or(Some(x), number)?, 1.0])
            }
            K::ScaleX => Op::Scale(ty, [factor(0)?, 1.0, 1.0]),
            K::ScaleY => Op::Scale(ty, [1.0, factor(0)?, 1.0]),
            K::ScaleZ => Op::Scale(ty, [1.0, 1.0, factor(0)?]),
            K::Scale3d => Op::Scale(ty, [factor(0)?, factor(1)?, factor(2)?]),
            K::Rotate | K::RotateZ => {
                Op::Rotate(ty, Rotation { axis: [0.0, 0.0, 1.0], angle: turn(0)? })
            }
            K::RotateX => Op::Rotate(ty, Rotation { axis: [1.0, 0.0, 0.0], angle: turn(0)? }),
            K::RotateY => Op::Rotate(ty, Rotation { axis: [0.0, 1.0, 0.0], angle: turn(0)? }),
            K::Rotate3d => {
                let axis = |i: usize| Some(number(args.get(i)?)? as f32);
                Op::Rotate(
                    ty,
                    Rotation { axis: [axis(0)?, axis(1)?, axis(2)?], angle: degrees(args.get(3)?)? },
                )
            }
            K::Skew => Op::Skew(ty, [turn(0)?, turn(1)?]),
            K::SkewX => Op::Skew(ty, [turn(0)?, 0.0]),
            K::SkewY => Op::Skew(ty, [0.0, turn(0)?]),
            K::Perspective => Op::Perspective(match args.first()? {
                Value::Ident(K::None) => None,
                v => Some(fixed(v)?),
            }),
            K::Matrix | K::Matrix3d => {
                let n: Vec<f64> = args.iter().map(number).collect::<Option<_>>()?;
                Op::Matrix(
                    ty,
                    if ty == K::Matrix {
                        Transform::affine(n.try_into().ok()?)
                    } else {
                        Transform::col_major(n.try_into().ok()?)
                    },
                )
            }
            _ => return None,
        })
    }

    fn value(&self) -> Value {
        let (ty, args) = match self {
            Op::Translate(ty, Offset3 { x, y, z }) => (
                *ty,
                match ty {
                    K::TranslateX => vec![x.value()],
                    K::TranslateY => vec![y.value()],
                    K::TranslateZ => vec![px(*z)],
                    K::Translate => vec![x.value(), y.value()],
                    _ => vec![x.value(), y.value(), px(*z)],
                },
            ),
            Op::Scale(ty, [x, y, z]) => (
                *ty,
                match ty {
                    K::ScaleX => vec![plain(*x)],
                    K::ScaleY => vec![plain(*y)],
                    K::ScaleZ => vec![plain(*z)],
                    K::Scale => vec![plain(*x), plain(*y)],
                    _ => vec![plain(*x), plain(*y), plain(*z)],
                },
            ),
            Op::Rotate(ty, r) => (
                *ty,
                if *ty == K::Rotate3d {
                    let mut args: Vec<Value> = r.axis.iter().map(|&n| plain(f64::from(n))).collect();
                    args.push(angle(r.angle));
                    args
                } else {
                    vec![angle(r.angle)]
                },
            ),
            Op::Skew(ty, [x, y]) => (
                *ty,
                match ty {
                    K::SkewX => vec![angle(*x)],
                    K::SkewY => vec![angle(*y)],
                    _ => vec![angle(*x), angle(*y)],
                },
            ),
            Op::Perspective(p) => {
                (K::Perspective, vec![p.map_or(Value::Ident(K::None), px)])
            }
            Op::Matrix(ty, m) => {
                let e = m.elements();
                (
                    *ty,
                    if *ty == K::Matrix {
                        [0, 1, 4, 5, 12, 13].map(|i| plain(e[i])).to_vec()
                    } else {
                        e.map(plain).to_vec()
                    },
                )
            }
        };
        Value::Function(ty, args)
    }

    /// `CanBlendWith`: общая примитивная функция (`PrimitiveType`); у `skew*()` её нет — только
    /// тот же тип.
    fn matches(&self, other: &Op) -> bool {
        match (self, other) {
            (Op::Translate(..), Op::Translate(..))
            | (Op::Scale(..), Op::Scale(..))
            | (Op::Rotate(..), Op::Rotate(..))
            | (Op::Perspective(_), Op::Perspective(_)) => true,
            (Op::Skew(a, _), Op::Skew(b, _)) | (Op::Matrix(a, _), Op::Matrix(b, _)) => a == b,
            _ => false,
        }
    }

    /// Единичная функция того же типа, которой дополняется короткий список.
    fn identity(&self) -> Op {
        match self {
            Op::Translate(ty, _) => {
                Op::Translate(*ty, Offset3 { x: Offset::ZERO, y: Offset::ZERO, z: 0.0 })
            }
            Op::Scale(ty, _) => Op::Scale(*ty, [1.0; 3]),
            Op::Rotate(ty, r) => Op::Rotate(*ty, Rotation { axis: r.axis, angle: 0.0 }),
            Op::Skew(ty, _) => Op::Skew(*ty, [0.0; 2]),
            Op::Perspective(_) => Op::Perspective(None),
            Op::Matrix(ty, _) => Op::Matrix(*ty, Transform::affine([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])),
        }
    }

    /// Функция от пустого блока: проценты — ноль.
    fn without_percent(&self) -> Op {
        match self {
            Op::Translate(ty, Offset3 { x, y, z }) => {
                let fixed = |o: &Offset| Offset::Px(o.pair().0);
                Op::Translate(*ty, Offset3 { x: fixed(x), y: fixed(y), z: *z })
            }
            op => op.clone(),
        }
    }

    /// `TransformOperation::Apply` без размера блока; `None` — есть проценты
    /// (`BoxSizeDependencies`).
    fn apply(&self, t: &mut Transform) -> Option<()> {
        match self {
            Op::Translate(_, Offset3 { x, y, z }) => {
                let (Offset::Px(x), Offset::Px(y)) = (*x, *y) else {
                    return None;
                };
                t.translate_3d(x, y, *z as f32);
            }
            Op::Scale(_, s) => t.scale_3d(s[0] as f32, s[1] as f32, s[2] as f32),
            Op::Rotate(K::Rotate, r) => t.rotate_about_z(r.angle),
            Op::Rotate(_, r) => t.rotate_about(r.axis.map(f64::from), r.angle),
            Op::Skew(_, [x, y]) => t.skew(*x, *y),
            Op::Perspective(p) => {
                if let Some(p) = p {
                    t.perspective(p.max(1.0));
                }
            }
            Op::Matrix(_, m) => t.pre_concat(m),
        }
        Some(())
    }

    /// `TransformOperation::Blend` функций с общей примитивной.
    fn blend(from: &Op, to: &Op, progress: f64) -> Option<Op> {
        let mix = |a: f64, b: f64| blend(a, b, progress);
        Some(match (from, to) {
            (Op::Translate(ta, a), Op::Translate(tb, b)) => Op::Translate(
                common_type(*ta, *tb, K::Translate, K::Translate3d),
                Offset3 {
                    x: Offset::blend(a.x, b.x, progress),
                    y: Offset::blend(a.y, b.y, progress),
                    z: mix(a.z, b.z),
                },
            ),
            (Op::Scale(ta, a), Op::Scale(tb, b)) => Op::Scale(
                common_type(*ta, *tb, K::Scale, K::Scale3d),
                [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2])],
            ),
            (Op::Rotate(ta, a), Op::Rotate(tb, b)) => Op::Rotate(
                if ta == tb { *ta } else { K::Rotate3d },
                Rotation::slerp(*a, *b, progress),
            ),
            (Op::Skew(ty, a), Op::Skew(_, b)) => Op::Skew(*ty, [mix(a[0], b[0]), mix(a[1], b[1])]),
            (Op::Perspective(a), Op::Perspective(b)) => {
                let inverse = mix(inverse_perspective(*a), inverse_perspective(*b));
                Op::Perspective((inverse > 0.0 && inverse.is_normal()).then(|| 1.0 / inverse))
            }
            // У `matrix()` с объёмным итогом тип меняется (matrix_transform_operation.cc).
            (Op::Matrix(ty, a), Op::Matrix(_, b)) => {
                let m = decompose::blend(a, b, progress)?;
                Op::Matrix(if m.is_2d() { *ty } else { K::Matrix3d }, m)
            }
            _ => return None,
        })
    }

    /// `TransformOperation::Accumulate`.
    fn accumulate(under: &Op, value: &Op) -> Option<Op> {
        Some(match (under, value) {
            (Op::Translate(_, a), Op::Translate(_, b)) => {
                let (x, y, z) = (Offset::add(a.x, b.x), Offset::add(a.y, b.y), a.z + b.z);
                // `GetTypeForTranslate` (translate_transform_operation.cc:59-75).
                let ty = match (x.is_zero(), y.is_zero(), z == 0.0) {
                    (_, true, true) => K::TranslateX,
                    (true, _, true) => K::TranslateY,
                    (true, true, _) => K::TranslateZ,
                    (_, _, true) => K::Translate,
                    _ => K::Translate3d,
                };
                Op::Translate(ty, Offset3 { x, y, z })
            }
            (Op::Scale(_, a), Op::Scale(_, b)) => {
                let v = [a[0] + b[0] - 1.0, a[1] + b[1] - 1.0, a[2] + b[2] - 1.0];
                // `GetTypeForScale` (scale_transform_operation.cc:29-49).
                let ty = match v.map(|n| n == 1.0) {
                    [true, true, false] => K::ScaleZ,
                    [_, _, false] => K::Scale3d,
                    [_, true, _] => K::ScaleX,
                    [true, _, _] => K::ScaleY,
                    _ => K::Scale,
                };
                Op::Scale(ty, v)
            }
            (Op::Rotate(_, a), Op::Rotate(_, b)) => {
                let r = Rotation::add(*a, *b);
                // `GetTypeForRotation` (rotate_transform_operation.cc:29-40). Отрицательную ось
                // имя функции не выразит: она остаётся в `rotate3d()`.
                let ty = match r.axis {
                    [x, 0.0, 0.0] if x > 0.0 => K::RotateX,
                    [0.0, y, 0.0] if y > 0.0 => K::RotateY,
                    [0.0, 0.0, z] if z > 0.0 => K::RotateZ,
                    _ => K::Rotate3d,
                };
                Op::Rotate(ty, r)
            }
            (Op::Skew(ty, a), Op::Skew(_, b)) => Op::Skew(*ty, [a[0] + b[0], a[1] + b[1]]),
            // −1/p − 1/p' = −1/p'' (perspective_transform_operation.cc:35-59).
            (Op::Perspective(a), Op::Perspective(b)) => Op::Perspective(match (a, b) {
                (None, p) | (p, None) => *p,
                (Some(a), Some(b)) => {
                    let (a, b) = (a.max(1.0), b.max(1.0));
                    Some((a * b) / (a + b))
                }
            }),
            (Op::Matrix(ty, a), Op::Matrix(_, b)) => Op::Matrix(*ty, decompose::accumulate(a, b)?),
            _ => return None,
        })
    }
}

/// `StyleBuilderConverter::ConvertTransformOperations`: `none` — пустой список. `None` — функция,
/// которой нет в [`Op`] или длина в ней не сводится к «px + %».
pub(super) fn convert(v: &Value) -> Option<Vec<Op>> {
    match v {
        Value::Ident(K::None) => Some(Vec::new()),
        Value::List(_, items) => items.iter().map(Op::of).collect(),
        _ => None,
    }
}

pub(super) fn value(ops: &[Op]) -> Value {
    if ops.is_empty() {
        return Value::Ident(K::None);
    }
    Value::List(css::Sep::Space, ops.iter().map(Op::value).collect())
}

/// `MatchingPrefixLength`: сколько функций смешивается попарно. Короткий список, совпавший до
/// конца, дополняется отсутствующими.
fn matching_prefix(a: &[Op], b: &[Op]) -> usize {
    a.iter()
        .zip(b)
        .position(|(a, b)| !a.matches(b))
        .unwrap_or_else(|| a.len().max(b.len()))
}

/// `ApplyRemaining`: функции с номера `start` одной матрицей; `None` — среди них есть проценты.
fn remaining(ops: &[Op], start: usize) -> Option<Transform> {
    let mut t = Transform::IDENTITY;
    for op in ops.iter().skip(start) {
        op.apply(&mut t)?;
    }
    Some(t)
}

/// [`remaining`] от пустого блока.
fn remaining_unsized(ops: &[Op], start: usize) -> Option<Transform> {
    let flat: Vec<Op> = ops.iter().map(Op::without_percent).collect();
    remaining(&flat, start)
}

/// `CanSmoothlyBlendWith` (transform_operations.cc:459-479): вырожденную матрицу не разложить.
pub(super) fn smooth(a: &[Op], b: &[Op]) -> bool {
    let prefix = matching_prefix(a, b);
    [a, b].into_iter().all(|ops| {
        ops.iter().all(|op| !matches!(op, Op::Matrix(_, m) if !m.is_invertible()))
            && remaining_unsized(ops, prefix).is_some_and(|t| t.is_invertible())
    })
}

/// `TransformOperations::Blend`; `None` — плавно не смешать.
pub(super) fn blend_lists(from: &[Op], to: &[Op], progress: f64) -> Option<Vec<Op>> {
    if from == to {
        return Some(to.to_vec());
    }
    let prefix = matching_prefix(from, to);
    let mut out = (0..prefix)
        .map(|i| match (from.get(i), to.get(i)) {
            (Some(a), Some(b)) => Op::blend(a, b, progress),
            // Ось поворота сохраняется, доля — от угла (rotate_transform_operation.cc:85-92).
            (Some(Op::Rotate(ty, r)), None) => {
                Some(Op::Rotate(*ty, Rotation { angle: r.angle * (1.0 - progress), ..*r }))
            }
            (None, Some(Op::Rotate(ty, r))) => {
                Some(Op::Rotate(*ty, Rotation { angle: r.angle * progress, ..*r }))
            }
            (Some(a), None) => Op::blend(a, &a.identity(), progress),
            (None, Some(b)) => Op::blend(&b.identity(), b, progress),
            (None, None) => None,
        })
        .collect::<Option<Vec<_>>>()?;
    // `BlendRemainingByUsingMatrixInterpolation`.
    if prefix < from.len().max(to.len()) {
        let (a, b) = (remaining(from, prefix)?, remaining(to, prefix)?);
        if !a.is_invertible() || !b.is_invertible() {
            return None;
        }
        let m = decompose::blend(&a, &b, progress)
            .unwrap_or(if progress < 0.5 { a } else { b });
        out.push(Op::Matrix(K::Matrix3d, m));
    }
    Some(out)
}

/// `TransformOperations::Accumulate`; `None` — сложить нельзя, значение заменяет нижележащее.
/// Проценты остатка Chrome берёт от пустого блока, то есть нулём.
pub(super) fn accumulate(under: &[Op], value: &[Op]) -> Option<Vec<Op>> {
    let prefix = matching_prefix(under, value);
    let mut out = (0..prefix)
        .map(|i| match (under.get(i), value.get(i)) {
            (Some(a), Some(b)) => Op::accumulate(a, b),
            // accumulate(f, единичная) = f.
            (a, b) => b.or(a).cloned(),
        })
        .collect::<Option<Vec<_>>>()?;
    if prefix < under.len().max(value.len()) {
        let (a, b) = (remaining_unsized(under, prefix)?, remaining_unsized(value, prefix)?);
        let m = decompose::accumulate(&a, &b)?;
        out.push(Op::Matrix(K::Matrix3d, m));
    }
    Some(out)
}
