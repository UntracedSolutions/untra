// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/, файлы под BSD):
//   core/css/css_math_expression_node.cc (ToCalculationExpression,
//     CheckArithmeticTreeConstraints, ComputeValueInCanonicalUnit, Create(CalculationExpressionNode),
//     Create(PixelsAndPercent), CreateArithmeticOperation, CreateComparisonFunction,
//     CreateSteppedValueFunction, CreateExponentialFunction, CreateSignRelatedFunction,
//     CreateTrigonometricFunction, CreateInvertFunction, CanEagerlySimplify, EvaluateOperator,
//     CSSMathType, CollectSumOrProductInOrder, CustomCSSText, EvaluateValueIfNaNorInfinity)
//   core/css/css_math_function_value.cc (CustomCSSText)
//   core/css/css_numeric_literal_value.cc (CustomCSSText)
//   platform/geometry/calculation_expression_node.cc (CreateSimplified, Evaluate,
//     EvaluatesToNumber, Zoom)
//   platform/geometry/math_functions.h (EvaluateSteppedValueFunction,
//     EvaluateTrigonometricFunction, EvaluateSignFunction)
// Действия с парой «px + %» в `CreateSimplified` — по `css::PixelsAndPercent` и его
// `css::MathNode::to_pixels_and_percent` (CSS Values 4 §10.9).

//! Вычисленное нелинейное выражение с процентом (`CalculationExpressionNode`): понижение дерева
//! `css::Math` с длинами в `px`, упрощение (`CreateSimplified`) и вычисление в `float`,
//! обратное построение дерева CSS (`CSSMathExpressionNode::Create`) и его сериализация.
//! В дереве CSS после понижения — только литералы `px`, `%`, числа и (у энергично
//! вычисленной тригонометрии) `deg`: типы сведены к степеням длины, угла и процента.

use std::ops::{Add, Div, Mul, Neg, Rem, Sub};

use css::{CalcCategory, MathNode, MathNodeKind, MathOperator as Op, PixelsAndPercent, Unit};

type Length<'a> = &'a dyn Fn(f64, &str) -> Option<f64>;

// --- Арифметика `float`/`double` (`math_functions.h`) ---

trait Float:
    Copy
    + PartialOrd
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
    + Div<Output = Self>
    + Rem<Output = Self>
    + Neg<Output = Self>
{
    fn of(v: f64) -> Self;
    fn to_f64(self) -> f64;
    fn abs(self) -> Self;
    fn is_infinite(self) -> bool;
    fn is_nan(self) -> bool;
    fn is_sign_negative(self) -> bool;
    fn tan(self) -> Self;
    fn asin(self) -> Self;
    fn acos(self) -> Self;
    fn atan(self) -> Self;
    fn atan2(self, b: Self) -> Self;
    fn to_degrees(self) -> Self;
    fn to_radians(self) -> Self;
    fn copysign(self, s: Self) -> Self;
}

macro_rules! float_impl {
    ($t:ty) => {
        impl Float for $t {
            fn of(v: f64) -> Self {
                v as $t
            }
            fn to_f64(self) -> f64 {
                f64::from(self)
            }
            fn abs(self) -> Self {
                <$t>::abs(self)
            }
            fn is_infinite(self) -> bool {
                <$t>::is_infinite(self)
            }
            fn is_nan(self) -> bool {
                <$t>::is_nan(self)
            }
            fn is_sign_negative(self) -> bool {
                <$t>::is_sign_negative(self)
            }
            fn tan(self) -> Self {
                <$t>::tan(self)
            }
            fn asin(self) -> Self {
                <$t>::asin(self)
            }
            fn acos(self) -> Self {
                <$t>::acos(self)
            }
            fn atan(self) -> Self {
                <$t>::atan(self)
            }
            fn atan2(self, b: Self) -> Self {
                <$t>::atan2(self, b)
            }
            fn to_degrees(self) -> Self {
                <$t>::to_degrees(self)
            }
            fn to_radians(self) -> Self {
                <$t>::to_radians(self)
            }
            fn copysign(self, s: Self) -> Self {
                <$t>::copysign(self, s)
            }
        }
    };
}

float_impl!(f32);
float_impl!(f64);

/// `std::min` (первый аргумент при равенстве и NaN во втором).
fn cpp_min<T: PartialOrd>(a: T, b: T) -> T {
    if b < a { b } else { a }
}

/// `std::max`.
fn cpp_max<T: PartialOrd>(a: T, b: T) -> T {
    if a < b { b } else { a }
}

/// `GetNearestMultiples`.
fn nearest_multiples<T: Float>(a: T, b: T) -> (T, T) {
    let negative = a < T::of(0.0);
    let (mut a, mut b) = (a.abs(), b.abs());
    let mut c = -(a % b);
    let mut lower = a + c;
    if a.abs() > c.abs() {
        std::mem::swap(&mut a, &mut c);
    }
    if a.abs() > b.abs() {
        std::mem::swap(&mut a, &mut b);
    }
    if b.abs() > c.abs() {
        std::mem::swap(&mut b, &mut c);
    }
    let mut upper = a + b + c;
    if negative {
        std::mem::swap(&mut lower, &mut upper);
        lower = -lower;
        upper = -upper;
    }
    (lower, upper)
}

fn is_round(op: Op) -> bool {
    matches!(
        op,
        Op::RoundNearest | Op::RoundUp | Op::RoundDown | Op::RoundToZero
    )
}

/// `EvaluateSteppedValueFunction`.
fn stepped<T: Float>(op: Op, a: T, b: T) -> T {
    let zero = T::of(0.0);
    let nan = T::of(f64::NAN);
    let inf = T::of(f64::INFINITY);
    if b == zero || (a.is_infinite() && b.is_infinite()) {
        return nan;
    }
    if is_round(op) && (a % b == zero || (a.is_infinite() && !b.is_infinite())) {
        return a;
    }
    if matches!(op, Op::Mod | Op::Rem) && a.is_infinite() {
        return nan;
    }
    let (mut lower, mut upper) = nearest_multiples(a, b);
    let finite_a_inf_b = !a.is_infinite() && b.is_infinite();
    let signed_zero = |a: T| if a.is_sign_negative() { -zero } else { zero };
    match op {
        Op::RoundNearest => {
            if finite_a_inf_b {
                return signed_zero(a);
            }
            let negative = a < zero;
            if negative {
                std::mem::swap(&mut lower, &mut upper);
            }
            let distance = (a % b).abs();
            let half = b.abs() / T::of(2.0);
            if distance < half || (negative && distance == half) {
                lower
            } else {
                upper
            }
        }
        Op::RoundUp => {
            if !finite_a_inf_b {
                upper
            } else if a == zero {
                a
            } else if a.is_sign_negative() {
                -zero
            } else {
                inf
            }
        }
        Op::RoundDown => {
            if !finite_a_inf_b {
                lower
            } else if a == zero {
                a
            } else if a.is_sign_negative() {
                -inf
            } else {
                zero
            }
        }
        Op::RoundToZero => {
            if finite_a_inf_b {
                signed_zero(a)
            } else if upper.abs() < lower.abs() {
                upper
            } else {
                lower
            }
        }
        Op::Mod => {
            if b.is_infinite() && a.is_sign_negative() != b.is_sign_negative() {
                return nan;
            }
            let r = a % b;
            if r == zero {
                zero.copysign(b)
            } else if r.is_sign_negative() != b.is_sign_negative() {
                r + b
            } else {
                r
            }
        }
        _ => a % b,
    }
}

/// `EvaluateSignFunction`.
fn sign<T: Float>(v: T) -> T {
    let zero = T::of(0.0);
    if v == zero || v.is_nan() {
        v
    } else if v > zero {
        T::of(1.0)
    } else {
        T::of(-1.0)
    }
}

/// `gfx::SinCosDegrees` (всегда `double`).
fn sin_cos_degrees(deg: f64) -> (f64, f64) {
    if deg > -90_000_000.0 && deg < 90_000_000.0 {
        let n90 = deg / 90.0;
        let n = n90 as i32;
        if f64::from(n) == n90 {
            return match n & 3 {
                0 => (0.0, 1.0),
                1 => (1.0, 0.0),
                2 => (0.0, -1.0),
                _ => (-1.0, 0.0),
            };
        }
    }
    let r = deg.to_radians();
    (r.sin(), r.cos())
}

/// `TanDegrees`.
fn tan_degrees<T: Float>(deg: T) -> T {
    if deg > T::of(-90_000_000.0) && deg < T::of(90_000_000.0) {
        let n45 = deg / T::of(45.0);
        let octant = n45.to_f64() as i32;
        if T::of(f64::from(octant)) == n45 {
            const TAN: [f64; 8] = [
                0.0,
                1.0,
                f64::INFINITY,
                -1.0,
                0.0,
                1.0,
                f64::NEG_INFINITY,
                -1.0,
            ];
            return T::of(TAN[(octant & 7) as usize]);
        }
    }
    deg.to_radians().tan()
}

/// `EvaluateTrigonometricFunction`: аргумент синуса, косинуса и тангенса — в градусах.
fn trig<T: Float>(op: Op, a: T, b: T) -> T {
    match op {
        Op::Sin => T::of(sin_cos_degrees(a.to_f64()).0),
        Op::Cos => T::of(sin_cos_degrees(a.to_f64()).1),
        Op::Tan => tan_degrees(a),
        Op::Asin => a.asin().to_degrees(),
        Op::Acos => a.acos().to_degrees(),
        Op::Atan => a.atan().to_degrees(),
        _ => a.atan2(b).to_degrees(),
    }
}

/// `ShouldConvertRad2DegForOperator`.
fn rad_to_deg_operator(op: Op) -> bool {
    matches!(op, Op::Sin | Op::Cos | Op::Tan)
}

/// `CSSMathExpressionOperation::EvaluateOperator` (`double`).
fn evaluate_operator(v: &[f64], op: Op) -> f64 {
    if let Some(&nan) = v.iter().find(|x| x.is_nan()) {
        return nan;
    }
    let zero_pair =
        |a: f64, b: f64| a == 0.0 && b == 0.0 && a.is_sign_negative() != b.is_sign_negative();
    match op {
        Op::Add => v[0] + v[1],
        Op::Subtract => v[0] - v[1],
        Op::Multiply => v[0] * v[1],
        Op::Invert => 1.0 / v[0],
        Op::Min => {
            let mut m = v[0];
            for &x in v {
                if zero_pair(m, x) {
                    m = -0.0;
                    continue;
                }
                m = cpp_min(m, x);
            }
            m
        }
        Op::Max => {
            let mut m = v[0];
            for &x in v {
                if zero_pair(m, x) {
                    m = 0.0;
                    continue;
                }
                m = cpp_max(m, x);
            }
            m
        }
        Op::Clamp => {
            let (min, val, max) = (v[0], v[1], v[2]);
            let mut minimum = cpp_min(val, max);
            if val == 0.0 && max == 0.0 && !val.is_sign_negative() && max.is_sign_negative() {
                minimum = -0.0;
            }
            let mut maximum = cpp_max(min, minimum);
            if min == 0.0 && minimum == 0.0 && min.is_sign_negative() && !minimum.is_sign_negative()
            {
                maximum = 0.0;
            }
            maximum
        }
        Op::RoundNearest | Op::RoundUp | Op::RoundDown | Op::RoundToZero | Op::Mod | Op::Rem => {
            stepped(op, v[0], v[1])
        }
        Op::Exp => v[0].exp(),
        Op::Log if v.len() == 2 => v[0].log2() / v[1].log2(),
        Op::Log => v[0].ln(),
        Op::Sqrt => v[0].sqrt(),
        Op::Hypot => v.iter().fold(0.0, |acc: f64, &x| acc.hypot(x)),
        Op::Abs => v[0].abs(),
        Op::Sign => sign(v[0]),
        Op::Pow => v[0].powf(v[1]),
        Op::Sin | Op::Cos | Op::Tan | Op::Asin | Op::Acos | Op::Atan => trig(op, v[0], 0.0),
        Op::Atan2 => trig(op, v[0], v[1]),
    }
}

/// `IsArithmeticOperation`.
fn is_arithmetic(op: Op) -> bool {
    matches!(op, Op::Add | Op::Subtract | Op::Multiply | Op::Invert)
}

/// `ClampTo<float>`: NaN — ноль.
fn clamp_f32(v: f64) -> f32 {
    if v.is_nan() {
        0.0
    } else {
        v.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32
    }
}

/// Пара из одних пикселей (`PixelsAndPercent(px)` в `CreateSimplified`, явная пара
/// `(px, 0, true, false)` в `ToCalculationExpression`): как у литерала `px` в
/// `css::MathNode::to_pixels_and_percent` — пиксели явные, процента нет.
fn px_only(pixels: f32) -> PixelsAndPercent {
    PixelsAndPercent {
        pixels,
        percent: 0.0,
        has_explicit_pixels: true,
        has_explicit_percent: false,
    }
}

/// Сумма (`sign` 1) или разность (−1) пар: как у `+`/`-` в `css::MathNode::to_pixels_and_percent`
/// — части складываются, признаки явных частей объединяются.
fn pp_add(a: &PixelsAndPercent, b: &PixelsAndPercent, sign: f32) -> PixelsAndPercent {
    PixelsAndPercent {
        pixels: a.pixels + sign * b.pixels,
        percent: a.percent + sign * b.percent,
        has_explicit_pixels: a.has_explicit_pixels || b.has_explicit_pixels,
        has_explicit_percent: a.has_explicit_percent || b.has_explicit_percent,
    }
}

/// Произведение пары на число: как у `*` в `css::MathNode::to_pixels_and_percent` — обе части
/// умножаются, признаки сохраняются.
fn pp_scale(p: &PixelsAndPercent, k: f32) -> PixelsAndPercent {
    PixelsAndPercent {
        pixels: p.pixels * k,
        percent: p.percent * k,
        ..*p
    }
}

// --- `CalculationExpressionNode` ---

/// Узел `CalculationExpressionNode`: пара «px + %», число или операция.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Expr {
    Pp(PixelsAndPercent),
    Number(f32),
    Op(Op, Vec<Expr>),
}

/// `CheckArithmeticTreeConstraints`: (чистая арифметика, есть литерал угла, времени, частоты
/// или разрешения).
fn arithmetic_constraints(n: MathNode<'_>) -> (bool, bool) {
    match n.kind() {
        MathNodeKind::ClampNone => (false, false),
        MathNodeKind::Literal(..) => (
            true,
            matches!(
                n.category(),
                CalcCategory::Angle
                    | CalcCategory::Time
                    | CalcCategory::Frequency
                    | CalcCategory::Resolution
            ),
        ),
        MathNodeKind::Operation(op) if !is_arithmetic(op) => (false, false),
        MathNodeKind::Operation(_) => {
            let mut typed = false;
            for a in n.operands() {
                let (pure, t) = arithmetic_constraints(a);
                if !pure {
                    return (false, false);
                }
                typed |= t;
            }
            (true, typed)
        }
    }
}

/// `HasPercentage`.
fn has_percentage(n: MathNode<'_>) -> bool {
    match n.kind() {
        MathNodeKind::Literal(_, u) => u == Unit::Percent,
        MathNodeKind::ClampNone => false,
        MathNodeKind::Operation(_) => n.operands().any(has_percentage),
    }
}

/// `HasNestedIntermediateResult`: у арифметической операции — промежуточный тип (`1px * 1px`)
/// у неё или у вложенной арифметики.
fn nested_intermediate(n: MathNode<'_>) -> bool {
    match n.kind() {
        MathNodeKind::Operation(op) if is_arithmetic(op) => {
            n.category() == CalcCategory::Intermediate || n.operands().any(nested_intermediate)
        }
        _ => false,
    }
}

/// `ComputeValueInCanonicalUnit(length_resolver)`.
fn canonical(n: MathNode<'_>, length: Length<'_>) -> Option<f64> {
    match n.kind() {
        MathNodeKind::Literal(v, u) => match (n.category(), u) {
            (CalcCategory::Length, Unit::Length("px")) => Some(v),
            (CalcCategory::Length, Unit::Length(s)) => length(v, s),
            (
                CalcCategory::Number
                | CalcCategory::Percent
                | CalcCategory::Angle
                | CalcCategory::Time
                | CalcCategory::Frequency
                | CalcCategory::Resolution,
                _,
            ) => Some(v),
            _ => None,
        },
        MathNodeKind::ClampNone => None,
        MathNodeKind::Operation(op) => {
            if matches!(
                n.category(),
                CalcCategory::LengthFunction
                    | CalcCategory::PercentAngle
                    | CalcCategory::Ident
                    | CalcCategory::Other
            ) {
                return None;
            }
            let args = n
                .operands()
                .map(|a| canonical(a, length))
                .collect::<Option<Vec<_>>>()?;
            Some(evaluate_operator(&args, op))
        }
    }
}

impl Expr {
    /// `CSSMathExpressionNode::ToCalculationExpression`; `length` — относительная длина в `px`.
    /// `None` — единица не переводится.
    pub(crate) fn lower(n: MathNode<'_>, length: Length<'_>) -> Option<Expr> {
        let op = match n.kind() {
            MathNodeKind::Literal(v, _) => {
                return match n.category() {
                    // Литералы времени, частоты и разрешения — уже в канонических единицах.
                    CalcCategory::Number
                    | CalcCategory::Time
                    | CalcCategory::Frequency
                    | CalcCategory::Resolution => Some(Expr::Number(v as f32)),
                    _ => n.to_pixels_and_percent(length, 1.0).map(Expr::Pp),
                };
            }
            // `none` в `clamp()` `css` убирает при разборе (`MaybeSimplifyComparisonFunction`:
            // `clamp(none, a, b)` — `min(a, b)`), в разобранном дереве его нет.
            MathNodeKind::ClampNone => return None,
            MathNodeKind::Operation(op) => op,
        };
        // Условие `!HasUnresolvablePercentages()` всегда истинно: признак ставит только
        // `random()` с процентами от используемого значения, а в дереве `css` его нет.
        if arithmetic_constraints(n) == (true, true) {
            let folded = match n.category() {
                CalcCategory::Number => canonical(n, length).map(|v| Expr::Number(clamp_f32(v))),
                CalcCategory::Length | CalcCategory::Angle if !has_percentage(n) => {
                    canonical(n, length).map(|v| Expr::Pp(px_only(clamp_f32(v))))
                }
                CalcCategory::Percent => canonical(n, length).map(|v| {
                    Expr::Pp(PixelsAndPercent {
                        pixels: 0.0,
                        percent: clamp_f32(v),
                        has_explicit_pixels: false,
                        has_explicit_percent: true,
                    })
                }),
                _ => None,
            };
            if folded.is_some() {
                return folded;
            }
        }
        let args = n
            .operands()
            .map(|a| Expr::lower(a, length))
            .collect::<Option<Vec<_>>>()?;
        if is_arithmetic(op) && nested_intermediate(n) {
            return Some(Expr::Op(op, args));
        }
        Some(Expr::simplified(op, args))
    }

    /// `CalculationExpressionOperationNode::CreateSimplified` (`float`).
    fn simplified(op: Op, children: Vec<Expr>) -> Expr {
        // Пиксели пары без процента (`!pixels_and_percent->Percent()`).
        let px = |c: &Expr| match c {
            Expr::Pp(p) if p.percent == 0.0 => Some(p.pixels),
            _ => None,
        };
        let all_px = || children.iter().map(px).collect::<Option<Vec<f32>>>();
        let simplified = match op {
            Op::Add | Op::Subtract => match &children[..] {
                [Expr::Pp(a), Expr::Pp(b)] => {
                    let sign = if op == Op::Add { 1.0 } else { -1.0 };
                    Some(Expr::Pp(pp_add(a, b, sign)))
                }
                _ => None,
            },
            Op::Multiply => {
                let (number, other) = match &children[..] {
                    [Expr::Number(n), other] => (Some(*n), other),
                    [other, Expr::Number(n)] => (Some(*n), other),
                    _ => (None, &children[0]),
                };
                match (number, other) {
                    (Some(k), Expr::Pp(p)) => Some(Expr::Pp(pp_scale(p, k))),
                    _ => None,
                }
            }
            Op::Invert => match children[0] {
                Expr::Number(n) => Some(Expr::Number((1.0 / f64::from(n)) as f32)),
                _ => None,
            },
            Op::Min | Op::Max => all_px().map(|v| {
                let fold = if op == Op::Min { cpp_min } else { cpp_max };
                Expr::Pp(px_only(v[1..].iter().fold(v[0], |m, &x| fold(m, x))))
            }),
            Op::Clamp => all_px().map(|v| Expr::Pp(px_only(cpp_max(v[0], cpp_min(v[1], v[2]))))),
            Op::RoundNearest
            | Op::RoundUp
            | Op::RoundDown
            | Op::RoundToZero
            | Op::Mod
            | Op::Rem
            | Op::Atan2 => match (px(&children[0]), px(&children[1])) {
                (Some(a), Some(b)) if op == Op::Atan2 => Some(Expr::Pp(px_only(trig(op, a, b)))),
                (Some(a), Some(b)) => Some(Expr::Pp(px_only(stepped(op, a, b)))),
                _ => None,
            },
            Op::Log => all_px().map(|v| {
                Expr::Pp(px_only(if v.len() == 1 {
                    v[0].ln()
                } else {
                    v[0].log2() / v[1].log2()
                }))
            }),
            Op::Hypot => {
                all_px().map(|v| Expr::Pp(px_only(v.iter().fold(0.0f32, |acc, &x| acc.hypot(x)))))
            }
            Op::Sin
            | Op::Cos
            | Op::Tan
            | Op::Asin
            | Op::Acos
            | Op::Atan
            | Op::Abs
            | Op::Exp
            | Op::Sqrt
            | Op::Sign => px(&children[0]).map(|v| match op {
                Op::Abs => Expr::Pp(px_only(v.abs())),
                Op::Sign => Expr::Number(sign(v)),
                Op::Exp => Expr::Number(v.exp()),
                Op::Sqrt => Expr::Number(v.sqrt()),
                // Ребёнок — пара, не число: перевода радиан в градусы нет.
                _ => Expr::Number(trig(op, v, 0.0)),
            }),
            Op::Pow => match children[..] {
                [Expr::Number(a), Expr::Number(b)] => Some(Expr::Number(a.powf(b))),
                _ => None,
            },
        };
        simplified.unwrap_or(Expr::Op(op, children))
    }

    /// `EvaluatesToNumber`.
    fn evaluates_to_number(&self) -> bool {
        match self {
            Expr::Pp(_) => false,
            Expr::Number(_) => true,
            Expr::Op(op, c) => match op {
                Op::Log | Op::Exp | Op::Sqrt | Op::Sign | Op::Pow | Op::Sin | Op::Cos | Op::Tan => {
                    true
                }
                Op::Asin | Op::Acos | Op::Atan | Op::Atan2 => false,
                Op::Multiply => c[0].evaluates_to_number() && c[1].evaluates_to_number(),
                _ => c[0].evaluates_to_number(),
            },
        }
    }

    /// `CalculationExpressionNode::Evaluate(max_value)` (`float`).
    pub(crate) fn evaluate(&self, max_value: f32) -> f32 {
        let c = match self {
            Expr::Pp(p) => return p.pixels + p.percent / 100.0 * max_value,
            Expr::Number(v) => return *v,
            Expr::Op(_, c) => c,
        };
        let op = match self {
            Expr::Op(op, _) => *op,
            _ => unreachable!(),
        };
        let e = |i: usize| c[i].evaluate(max_value);
        match op {
            Op::Add => e(0) + e(1),
            Op::Subtract => e(0) - e(1),
            Op::Multiply => e(0) * e(1),
            Op::Invert => (1.0 / f64::from(e(0))) as f32,
            Op::Min => c
                .iter()
                .fold(e(0), |m, x| cpp_min(m, x.evaluate(max_value))),
            Op::Max => c
                .iter()
                .fold(e(0), |m, x| cpp_max(m, x.evaluate(max_value))),
            Op::Clamp => cpp_max(e(0), cpp_min(e(1), e(2))),
            Op::RoundNearest
            | Op::RoundUp
            | Op::RoundDown
            | Op::RoundToZero
            | Op::Mod
            | Op::Rem => stepped(op, e(0), e(1)),
            Op::Log if c.len() == 1 => e(0).ln(),
            Op::Log => e(0).log2() / e(1).log2(),
            Op::Hypot => c
                .iter()
                .fold(0.0f32, |acc, x| acc.hypot(x.evaluate(max_value))),
            Op::Abs => e(0).abs(),
            Op::Exp => e(0).exp(),
            Op::Sign => sign(e(0)),
            Op::Sqrt => e(0).sqrt(),
            Op::Pow => e(0).powf(e(1)),
            Op::Sin | Op::Cos | Op::Tan | Op::Asin | Op::Acos | Op::Atan | Op::Atan2 => {
                let mut a = e(0);
                if rad_to_deg_operator(op) && c[0].evaluates_to_number() {
                    a = a.to_degrees();
                }
                let b = if op == Op::Atan2 { e(1) } else { 0.0 };
                trig(op, a, b)
            }
        }
    }

    /// `EvaluateValueIfNaNorInfinity` (признак `CSSCalcEarlyNaNAndInfFolding`): бесконечное или
    /// NaN значение — пара из одинаковых ограниченных частей (`CreateClampedSamePixelsAndPercent`).
    pub(crate) fn nan_or_infinity(&self) -> Option<PixelsAndPercent> {
        let v = self.evaluate(1.0);
        if v.is_finite() {
            return None;
        }
        let v = if v.is_nan() {
            0.0
        } else {
            v.clamp(f32::MIN, f32::MAX)
        };
        Some(PixelsAndPercent {
            pixels: v,
            percent: v,
            has_explicit_pixels: true,
            has_explicit_percent: true,
        })
    }

    /// `Zoom(1)` перед сериализацией: операции пересоздаются через `CreateSimplified`.
    fn zoomed(&self) -> Expr {
        match self {
            Expr::Op(op, c) => Expr::simplified(*op, c.iter().map(Expr::zoomed).collect()),
            e => e.clone(),
        }
    }

    /// Текст вычисленного значения: `CSSMathFunctionValue::Create(Length, 1)` —
    /// `CSSMathExpressionNode::Create` от упрощённого дерева — и `CustomCSSText`. `None` —
    /// фабрика узла отказала (у Blink — `nullptr`).
    pub(crate) fn css_text(&self) -> Option<String> {
        let node = create(&self.zoomed())?;
        let text = node_text(&node);
        let is_function = node.as_op().is_some_and(|o| is_math_function(o.op));
        Some(if is_function {
            text
        } else if text.starts_with('(') {
            format!("calc{text}")
        } else {
            format!("calc({text})")
        })
    }
}

// --- Дерево CSS (`CSSMathExpressionNode`) ---

const LENGTH: usize = 0;
const ANGLE: usize = 1;
const PERCENT: usize = 2;
const BASES: usize = 3;

/// `CSSMathType` для степеней длины, угла и процента.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Ty {
    powers: [i8; BASES],
    hint: Option<usize>,
    valid: bool,
}

impl Default for Ty {
    fn default() -> Self {
        Ty {
            powers: [0; BASES],
            hint: None,
            valid: true,
        }
    }
}

impl Ty {
    fn invalid() -> Self {
        Ty {
            valid: false,
            ..Default::default()
        }
    }

    fn from_category(c: CalcCategory) -> Self {
        let base = match c {
            CalcCategory::Number => return Self::default(),
            CalcCategory::Length | CalcCategory::LengthFunction => LENGTH,
            CalcCategory::Percent => PERCENT,
            CalcCategory::Angle | CalcCategory::PercentAngle => ANGLE,
            _ => return Self::invalid(),
        };
        let mut t = Self::default();
        t.powers[base] = 1;
        t.hint = match c {
            CalcCategory::LengthFunction => Some(LENGTH),
            CalcCategory::PercentAngle => Some(ANGLE),
            _ => None,
        };
        t
    }

    fn of(n: &Node) -> Self {
        match n.as_op() {
            Some(o) if is_arithmetic(o.op) => o.ty,
            _ => Self::from_category(n.category()),
        }
    }

    fn category(&self) -> CalcCategory {
        if !self.valid {
            return CalcCategory::Other;
        }
        let mut base = 0;
        let mut sum: i16 = 0;
        for (i, &p) in self.powers.iter().enumerate() {
            if p == 0 {
                continue;
            }
            if sum != 0 {
                if i != PERCENT {
                    return CalcCategory::Intermediate;
                }
                sum += i16::from(p);
                break;
            }
            base = i;
            sum += i16::from(p);
        }
        if sum == 0 {
            return CalcCategory::Number;
        }
        if sum != 1 {
            return CalcCategory::Intermediate;
        }
        if self.hint.is_some() {
            return if self.powers[LENGTH] != 0 {
                CalcCategory::LengthFunction
            } else if self.powers[ANGLE] != 0 {
                CalcCategory::PercentAngle
            } else {
                CalcCategory::Other
            };
        }
        match base {
            LENGTH => CalcCategory::Length,
            PERCENT => CalcCategory::Percent,
            _ => CalcCategory::Angle,
        }
    }

    fn is_intermediate(&self) -> bool {
        self.valid && self.category() == CalcCategory::Intermediate
    }

    fn apply_hint(&mut self, hint: usize) {
        if self.hint.is_some() {
            return;
        }
        self.hint = Some(hint);
        if hint != PERCENT {
            self.powers[hint] = self.powers[hint].wrapping_add(self.powers[PERCENT]);
            self.powers[PERCENT] = 0;
        }
    }

    fn unify_hints(a: &mut Self, b: &mut Self) -> bool {
        match (a.hint, b.hint) {
            (Some(x), Some(y)) if x != y => false,
            (Some(x), None) => {
                b.apply_hint(x);
                true
            }
            (None, Some(y)) => {
                a.apply_hint(y);
                true
            }
            _ => true,
        }
    }

    fn add(mut a: Self, mut b: Self) -> Self {
        if !a.valid || !b.valid || !Self::unify_hints(&mut a, &mut b) {
            return Self::invalid();
        }
        if a == b {
            return a;
        }
        let other_than_percent = |t: &Self| {
            let sum: i32 = t.powers.iter().map(|&p| i32::from(p)).sum();
            i32::from(t.powers[PERCENT]) != sum
        };
        let percent = a.powers[PERCENT] != 0 || b.powers[PERCENT] != 0;
        if percent && (other_than_percent(&a) || other_than_percent(&b)) {
            for base in [LENGTH, ANGLE] {
                let (mut x, mut y) = (a, b);
                x.apply_hint(base);
                y.apply_hint(base);
                if x == y {
                    return x;
                }
            }
        }
        Self::invalid()
    }

    fn mul(mut a: Self, mut b: Self) -> Self {
        if !a.valid || !b.valid || !Self::unify_hints(&mut a, &mut b) {
            return Self::invalid();
        }
        for i in 0..BASES {
            a.powers[i] = a.powers[i].wrapping_add(b.powers[i]);
        }
        a
    }

    fn neg(mut self) -> Self {
        for p in &mut self.powers {
            *p = p.wrapping_neg();
        }
        self
    }
}

#[derive(Clone, Debug)]
enum Node {
    Literal(f64, Unit),
    Op(Box<Operation>),
}

#[derive(Clone, Debug)]
struct Operation {
    op: Op,
    args: Vec<Node>,
    category: CalcCategory,
    ty: Ty,
    /// `has_nested_intermediate_result_`.
    nested_intermediate: bool,
}

impl Node {
    fn operation(op: Op, args: Vec<Node>, category: CalcCategory, ty: Ty) -> Node {
        let nested_intermediate = ty.is_intermediate()
            || (is_arithmetic(op) && args.iter().any(Node::has_nested_intermediate));
        Node::Op(Box::new(Operation {
            op,
            args,
            category,
            ty,
            nested_intermediate,
        }))
    }

    fn as_op(&self) -> Option<&Operation> {
        match self {
            Node::Op(o) => Some(o),
            Node::Literal(..) => None,
        }
    }

    fn has_nested_intermediate(&self) -> bool {
        self.as_op().is_some_and(|o| o.nested_intermediate)
    }

    fn category(&self) -> CalcCategory {
        match self {
            Node::Op(o) => o.category,
            Node::Literal(_, Unit::Number | Unit::Integer) => CalcCategory::Number,
            Node::Literal(_, Unit::Percent) => CalcCategory::Percent,
            Node::Literal(_, Unit::Angle(_)) => CalcCategory::Angle,
            Node::Literal(..) => CalcCategory::Length,
        }
    }

    /// Значение литерала в канонической единице, если `CanEagerlySimplify` (не процент).
    fn eager_value(&self) -> Option<f64> {
        match self {
            Node::Literal(v, Unit::Number | Unit::Integer | Unit::Length(_) | Unit::Angle(_)) => {
                Some(*v)
            }
            _ => None,
        }
    }

    /// Каноническая единица литерала (`CanonicalUnit(ResolvedUnitType())`).
    fn unit(&self) -> Unit {
        match self {
            Node::Literal(_, Unit::Integer) => Unit::Number,
            Node::Literal(_, u) => *u,
            Node::Op(_) => Unit::Number,
        }
    }
}

/// `CanEagerlySimplify(operands)`: канонические значения всех операндов.
fn eager(args: &[Node]) -> Option<Vec<f64>> {
    args.iter().map(Node::eager_value).collect()
}

/// `IsMathFunction`.
fn is_math_function(op: Op) -> bool {
    !matches!(
        op,
        Op::Add
            | Op::Subtract
            | Op::Multiply
            | Op::Invert
            | Op::Pow
            | Op::Sqrt
            | Op::Hypot
            | Op::Log
            | Op::Exp
    )
}

/// `CreateArithmeticOperation` (без деления: его нет в дереве `CalculationExpressionNode`).
fn arithmetic(l: Node, r: Node, op: Op) -> Option<Node> {
    let (a, b) = (Ty::of(&l), Ty::of(&r));
    let ty = if op == Op::Multiply {
        Ty::mul(a, b)
    } else {
        Ty::add(a, b)
    };
    let category = ty.category();
    if !ty.valid || category == CalcCategory::Other {
        return None;
    }
    Some(Node::operation(op, vec![l, r], category, ty))
}

/// `CreateInvertFunction`.
fn invert(n: Node) -> Node {
    if let Node::Literal(v, Unit::Number | Unit::Integer) = n
        && v != 0.0
    {
        return Node::Literal(1.0 / v, Unit::Number);
    }
    if let Node::Op(o) = &n
        && o.op == Op::Invert
    {
        return o.args[0].clone();
    }
    if n.category() != CalcCategory::Number {
        let ty = Ty::of(&n).neg();
        return Node::operation(Op::Invert, vec![n], CalcCategory::Intermediate, ty);
    }
    Node::operation(Op::Invert, vec![n], CalcCategory::Number, Ty::default())
}

/// `DetermineComparisonCategory`.
fn comparison_category(args: &[Node]) -> CalcCategory {
    if args.len() == 1 {
        return args[0].category();
    }
    if args.iter().any(|a| {
        matches!(
            a.category(),
            CalcCategory::Other | CalcCategory::Ident | CalcCategory::Intermediate
        )
    }) {
        return CalcCategory::Other;
    }
    let mut ty = Ty::of(&args[0]);
    for a in &args[1..] {
        ty = Ty::add(ty, Ty::of(a));
        if !ty.valid {
            return CalcCategory::Other;
        }
    }
    ty.category()
}

/// `CreateComparisonFunction` (`min`, `max`, `clamp`; `none` в дереве нет).
fn comparison(args: Vec<Node>, op: Op) -> Option<Node> {
    let category = comparison_category(&args);
    if category == CalcCategory::Other {
        return None;
    }
    if let Some(v) = eager(&args) {
        return Some(Node::Literal(evaluate_operator(&v, op), args[0].unit()));
    }
    if args.len() == 1 {
        return args.into_iter().next();
    }
    Some(Node::operation(op, args, category, Ty::default()))
}

/// `CreateSteppedValueFunction`.
fn stepped_function(args: Vec<Node>, op: Op) -> Option<Node> {
    let category = comparison_category(&args);
    if category == CalcCategory::Other {
        return None;
    }
    if let Some(v) = eager(&args) {
        return Some(Node::Literal(stepped(op, v[0], v[1]), args[0].unit()));
    }
    Some(Node::operation(op, args, category, Ty::default()))
}

/// `ValueAsNumber`: `None` — не число.
fn as_number(n: &Node) -> Option<f64> {
    (n.category() == CalcCategory::Number)
        .then(|| n.eager_value())
        .flatten()
}

/// `CreateExponentialFunction` (`pow`, `sqrt`, `hypot`, `log`, `exp`).
fn exponential(args: Vec<Node>, op: Op) -> Option<Node> {
    if args[0].category() == CalcCategory::Intermediate {
        return None;
    }
    let number = |v: f64| Some(Node::Literal(v, Unit::Number));
    match op {
        Op::Pow => {
            let category = comparison_category(&args);
            if category != CalcCategory::Number {
                return None;
            }
            match eager(&args) {
                Some(v) => number(v[0].powf(v[1])),
                None => Some(Node::operation(op, args, category, Ty::default())),
            }
        }
        Op::Sqrt | Op::Exp => {
            if args[0].eager_value().is_none() {
                let category = if op == Op::Sqrt {
                    args[0].category()
                } else {
                    CalcCategory::Number
                };
                return Some(Node::operation(op, args, category, Ty::default()));
            }
            let a = as_number(&args[0])?;
            number(if op == Op::Sqrt { a.sqrt() } else { a.exp() })
        }
        Op::Hypot => {
            let category = comparison_category(&args);
            if category == CalcCategory::Other {
                return None;
            }
            match eager(&args) {
                Some(v) => Some(Node::Literal(
                    v.iter().fold(0.0, |acc: f64, &x| acc.hypot(x)),
                    args[0].unit(),
                )),
                None => Some(Node::operation(op, args, category, Ty::default())),
            }
        }
        _ => {
            let last = args.len() - 1;
            if args[0].category() != CalcCategory::Number
                || args[last].category() != CalcCategory::Number
            {
                return None;
            }
            if eager(&args).is_none() {
                return Some(Node::operation(
                    op,
                    args,
                    CalcCategory::Number,
                    Ty::default(),
                ));
            }
            let a = as_number(&args[0])?;
            if args.len() == 2 {
                number(a.log2() / as_number(&args[1])?.log2())
            } else {
                number(a.ln())
            }
        }
    }
}

/// `CreateSignRelatedFunction` (`abs`, `sign`).
fn sign_related(args: Vec<Node>, op: Op) -> Option<Node> {
    if Ty::of(&args[0]).is_intermediate() {
        return None;
    }
    let value = args[0].eager_value();
    if op == Op::Abs {
        return Some(match value {
            Some(v) => Node::Literal(v.abs(), args[0].unit()),
            None => {
                let category = args[0].category();
                Node::operation(op, args, category, Ty::default())
            }
        });
    }
    Some(match value {
        Some(v) => Node::Literal(sign(v), Unit::Number),
        None => Node::operation(op, args, CalcCategory::Number, Ty::default()),
    })
}

/// `CreateTrigonometricFunction`.
fn trigonometric(args: Vec<Node>, op: Op) -> Option<Node> {
    let number_output = rad_to_deg_operator(op);
    let first = args[0].category();
    if op != Op::Atan2 {
        let ok = if number_output {
            matches!(first, CalcCategory::Number | CalcCategory::Angle)
        } else {
            first == CalcCategory::Number
        };
        if !ok {
            return None;
        }
    } else if first != args[1].category() {
        return None;
    }
    let Some(v) = eager(&args) else {
        let category = if number_output {
            CalcCategory::Number
        } else {
            CalcCategory::Angle
        };
        return Some(Node::operation(op, args, category, Ty::default()));
    };
    let mut a = v[0];
    if number_output && first == CalcCategory::Number {
        a = a.to_degrees();
    }
    let b = if op == Op::Atan2 { v[1] } else { 0.0 };
    let unit = if number_output {
        Unit::Number
    } else {
        Unit::Angle("deg")
    };
    Some(Node::Literal(trig(op, a, b), unit))
}

/// `CSSMathExpressionNode::Create(PixelsAndPercent)`.
fn create_pp(p: &PixelsAndPercent) -> Option<Node> {
    let (percent, pixels) = (f64::from(p.percent), f64::from(p.pixels));
    if !p.has_explicit_pixels {
        return Some(Node::Literal(percent, Unit::Percent));
    }
    if !p.has_explicit_percent {
        return Some(Node::Literal(pixels, Unit::Length("px")));
    }
    let (op, pixels) = if pixels < 0.0 {
        (Op::Subtract, -pixels)
    } else {
        (Op::Add, pixels)
    };
    arithmetic(
        Node::Literal(percent, Unit::Percent),
        Node::Literal(pixels, Unit::Length("px")),
        op,
    )
}

/// `CSSMathExpressionNode::Create(CalculationExpressionNode)`.
fn create(e: &Expr) -> Option<Node> {
    let (op, children) = match e {
        Expr::Pp(p) => return create_pp(p),
        Expr::Number(v) => return Some(Node::Literal(f64::from(*v), Unit::Number)),
        Expr::Op(op, c) => (*op, c),
    };
    let args = children.iter().map(create).collect::<Option<Vec<_>>>()?;
    match op {
        Op::Add | Op::Subtract | Op::Multiply => {
            let mut it = args.into_iter();
            let (l, r) = (it.next()?, it.next()?);
            arithmetic(l, r, op)
        }
        Op::Invert => args.into_iter().next().map(invert),
        Op::Min | Op::Max | Op::Clamp => comparison(args, op),
        Op::RoundNearest | Op::RoundUp | Op::RoundDown | Op::RoundToZero | Op::Mod | Op::Rem => {
            stepped_function(args, op)
        }
        Op::Pow | Op::Sqrt | Op::Hypot | Op::Log | Op::Exp => exponential(args, op),
        Op::Abs | Op::Sign => sign_related(args, op),
        Op::Sin | Op::Cos | Op::Tan | Op::Asin | Op::Acos | Op::Atan | Op::Atan2 => {
            trigonometric(args, op)
        }
    }
}

// --- Сериализация (`CustomCSSText`) ---

fn operator_name(op: Op) -> &'static str {
    match op {
        Op::Add => "+",
        Op::Subtract => "-",
        Op::Multiply => "*",
        Op::Invert => "/",
        Op::Min => "min",
        Op::Max => "max",
        Op::Clamp => "clamp",
        Op::RoundNearest | Op::RoundUp | Op::RoundDown | Op::RoundToZero => "round",
        Op::Mod => "mod",
        Op::Rem => "rem",
        Op::Sin => "sin",
        Op::Cos => "cos",
        Op::Tan => "tan",
        Op::Asin => "asin",
        Op::Acos => "acos",
        Op::Atan => "atan",
        Op::Atan2 => "atan2",
        Op::Pow => "pow",
        Op::Sqrt => "sqrt",
        Op::Hypot => "hypot",
        Op::Log => "log",
        Op::Exp => "exp",
        Op::Abs => "abs",
        Op::Sign => "sign",
    }
}

/// `CSSNumericLiteralValue::CustomCSSText`.
fn literal_text(v: f64, u: Unit, out: &mut String) {
    let suffix = u.suffix();
    if (-999_999.0..=999_999.0).contains(&v) && v.trunc() == v {
        out.push_str(&(v as i32).to_string());
    } else if v.is_finite() {
        out.push_str(&css::format_number(v));
    } else {
        out.push_str(if v.is_nan() {
            "NaN"
        } else if v > 0.0 {
            "infinity"
        } else {
            "-infinity"
        });
        if !suffix.is_empty() {
            out.push_str(" * 1");
        }
    }
    out.push_str(suffix);
}

/// `TraverseNumericChildrenFromNode` (узлы `Create` не вложены: знак не меняется).
fn traverse(root: &Node, op: Op) -> Vec<(Op, &Node)> {
    let should = |n: &Node, op: Op| {
        n.as_op().is_some_and(|o| {
            !o.nested_intermediate
                && if op == Op::Multiply {
                    o.op == Op::Multiply
                } else {
                    matches!(o.op, Op::Add | Op::Subtract)
                }
        })
    };
    let mut out = Vec::new();
    let mut stack = vec![(root, op)];
    while let Some((n, op)) = stack.pop() {
        match n.as_op() {
            Some(o) if should(n, op) => {
                stack.push((&o.args[1], o.op));
                stack.push((&o.args[0], op));
            }
            _ => out.push((op, n)),
        }
    }
    out
}

/// `CollectSumOrProductInOrder`: числа, проценты, размерности по имени единицы, прочее.
fn sum_or_product_in_order(root: &Node, op: Op) -> Vec<(Op, &Node)> {
    let first = if op == Op::Multiply {
        Op::Multiply
    } else {
        Op::Add
    };
    let mut numeric: Vec<(Unit, Vec<(Op, &Node)>)> = Vec::new();
    let mut complex = Vec::new();
    for (op, n) in traverse(root, first) {
        if let Node::Literal(..) = n {
            let u = n.unit();
            match numeric.iter_mut().find(|(k, _)| *k == u) {
                Some((_, list)) => list.push((op, n)),
                None => numeric.push((u, vec![(op, n)])),
            }
        } else {
            complex.push((op, n));
        }
    }
    let rank = |u: &Unit| match u {
        Unit::Number => 0,
        Unit::Percent => 1,
        _ => 2,
    };
    numeric.sort_by(|(a, _), (b, _)| {
        rank(a).cmp(&rank(b)).then_with(|| {
            a.suffix()
                .to_ascii_lowercase()
                .cmp(&b.suffix().to_ascii_lowercase())
        })
    });
    numeric
        .into_iter()
        .flat_map(|(_, list)| list)
        .chain(complex)
        .collect()
}

/// `SerializeTopLevelNode`: без внешних скобок.
fn write_top_level(n: &Node, out: &mut String) {
    let text = node_text(n);
    match text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        Some(inner) => out.push_str(inner),
        None => out.push_str(&text),
    }
}

fn node_text(n: &Node) -> String {
    let mut s = String::new();
    write_node(n, &mut s);
    s
}

/// `CustomCSSText` узла.
fn write_node(n: &Node, out: &mut String) {
    let o = match n {
        Node::Literal(v, u) => return literal_text(*v, *u, out),
        Node::Op(o) => o,
    };
    match o.op {
        Op::Add | Op::Subtract | Op::Multiply => {
            let mut terms = sum_or_product_in_order(n, o.op);
            if terms.len() == 1 {
                terms = vec![(Op::Multiply, &o.args[0]), (o.op, &o.args[1])];
            }
            out.push('(');
            // `MaybeNegateFirstNode`.
            match terms[0] {
                (Op::Subtract, Node::Literal(v, u)) => literal_text(-v, *u, out),
                (_, first) => write_node(first, out),
            }
            for &(op, node) in &terms[1..] {
                if op == Op::Multiply
                    && let Some(inv) = node.as_op().filter(|i| i.op == Op::Invert)
                {
                    out.push_str(" / ");
                    write_node(&inv.args[0], out);
                    continue;
                }
                let (mut op, mut node) = (op, node.clone());
                if matches!(op, Op::Add | Op::Subtract)
                    && let Node::Literal(v, u) = node
                    && v < 0.0
                {
                    op = if op == Op::Add { Op::Subtract } else { Op::Add };
                    node = Node::Literal(-v, u);
                }
                out.push(' ');
                out.push_str(operator_name(op));
                out.push(' ');
                write_node(&node, out);
            }
            out.push(')');
        }
        Op::Invert => {
            out.push_str("(1 / ");
            write_node(&o.args[0], out);
            out.push(')');
        }
        Op::RoundNearest | Op::RoundUp | Op::RoundDown | Op::RoundToZero => {
            out.push_str("round(");
            match o.op {
                Op::RoundUp => out.push_str("up, "),
                Op::RoundDown => out.push_str("down, "),
                Op::RoundToZero => out.push_str("to-zero, "),
                _ => {}
            }
            write_top_level(&o.args[0], out);
            // `ShouldSerializeRoundingStep`.
            let omit = o.args[0].category() == CalcCategory::Number
                && matches!(o.args[1], Node::Literal(v, Unit::Number | Unit::Integer) if v == 1.0);
            if !omit {
                out.push_str(", ");
                write_top_level(&o.args[1], out);
            }
            out.push(')');
        }
        _ => {
            out.push_str(operator_name(o.op));
            out.push('(');
            for (i, a) in o.args.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_top_level(a, out);
            }
            out.push(')');
        }
    }
}
