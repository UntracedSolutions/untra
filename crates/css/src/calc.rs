// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/, файлы под BSD):
//   core/css/css_math_expression_node.cc (CSSMathExpressionNodeParser, CSSMathType,
//     CreateArithmeticOperationSimplified, MaybeSimplifySumOrProductNode,
//     CollectSumOrProductInOrder, Create*Function, EvaluateOperator, CustomCSSText,
//     ResolvedUnitType, CanEagerlySimplify, UnitCategory)
//   core/css/css_math_function_value.cc (CustomCSSText, ClampToPermittedRange)
//   core/css/css_numeric_literal_value.cc (CustomCSSText)
//   platform/geometry/math_functions.h (EvaluateSteppedValueFunction, EvaluateSignFunction)
// Перевод единиц в канонические — по CSS Values 4 (§6.2, §7); точные значения синуса, косинуса
// и тангенса кратных 90° и 45° — наблюдаемое поведение Chrome.

//! Математические функции CSS Values 4 (`CSSMathFunctionValue`): разбор `calc()`, `min()`,
//! `max()`, `clamp()`, `round()`, `mod()`, `rem()`, тригонометрии, `pow()`/`sqrt()`/`hypot()`/
//! `log()`/`exp()`, `abs()`/`sign()` и констант; упрощение, типизация, сериализация и
//! вычисление дерева.

use std::f64::consts::{E, PI};

use cssparser::{ParseError, Parser, Token};

use crate::typed_om::Numeric;
use crate::value::{Unit, format_number};

/// Предел вложенности выражения (`kMaxExpressionDepth`).
const MAX_DEPTH: u32 = 100;

/// Категория результата (`CalculationResultCategory`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CalcCategory {
    Number,
    Length,
    Percent,
    /// Длина с процентом (`calc(10% + 1px)`).
    LengthFunction,
    Angle,
    /// Угол с процентом.
    PercentAngle,
    Time,
    Frequency,
    Resolution,
    /// Составной тип (`1px * 1px`).
    Intermediate,
    Ident,
    Other,
}

/// Допустимый диапазон значения (`CSSPrimitiveValue::ValueRange`): вне него значение
/// ограничивается при вычислении, а не при разборе.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ValueRange {
    All,
    NonNegative,
    Integer,
    NonNegativeInteger,
    PositiveInteger,
}

/// `CSSMathOperator`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Op {
    Add,
    Sub,
    Mul,
    /// Только при создании: `a / b` хранится как `a * (1 / b)`.
    Div,
    Invert,
    Min,
    Max,
    Clamp,
    RoundNearest,
    RoundUp,
    RoundDown,
    RoundToZero,
    Mod,
    Rem,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Pow,
    Sqrt,
    Hypot,
    Log,
    Exp,
    Abs,
    Sign,
}

impl Op {
    fn name(self) -> &'static str {
        match self {
            Op::Add => "+",
            Op::Sub => "-",
            Op::Mul => "*",
            Op::Div | Op::Invert => "/",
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

    fn is_add_sub(self) -> bool {
        matches!(self, Op::Add | Op::Sub)
    }

    fn is_mul_div(self) -> bool {
        matches!(self, Op::Mul | Op::Div)
    }

    /// `IsArithmeticOperation`.
    fn is_arithmetic(self) -> bool {
        self.is_add_sub() || self.is_mul_div() || self == Op::Invert
    }

    fn is_round(self) -> bool {
        matches!(self, Op::RoundNearest | Op::RoundUp | Op::RoundDown | Op::RoundToZero)
    }

    /// `CSSMathExpressionOperation::IsMathFunction` (без `calc-size()` и `progress()`).
    fn is_math_function(self) -> bool {
        matches!(
            self,
            Op::Min
                | Op::Max
                | Op::Clamp
                | Op::RoundNearest
                | Op::RoundUp
                | Op::RoundDown
                | Op::RoundToZero
                | Op::Mod
                | Op::Rem
                | Op::Sin
                | Op::Cos
                | Op::Tan
                | Op::Asin
                | Op::Acos
                | Op::Atan
                | Op::Atan2
                | Op::Abs
                | Op::Sign
        )
    }
}

// --- Единицы (CSS Values 4) ---

const ABSOLUTE_LENGTHS: &[&str] = &["px", "cm", "mm", "q", "in", "pt", "pc", "__user"];

/// `UnitCategory` для литерала.
fn unit_category(u: Unit) -> CalcCategory {
    match u {
        Unit::Number | Unit::Integer => CalcCategory::Number,
        Unit::Percent => CalcCategory::Percent,
        Unit::Length(_) => CalcCategory::Length,
        Unit::Angle(_) => CalcCategory::Angle,
        Unit::Time(_) => CalcCategory::Time,
        Unit::Frequency(_) => CalcCategory::Frequency,
        Unit::Resolution(_) => CalcCategory::Resolution,
        Unit::Flex => CalcCategory::Other,
    }
}

/// `IsRelativeUnit`.
fn is_relative(u: Unit) -> bool {
    match u {
        Unit::Percent => true,
        Unit::Length(s) => !ABSOLUTE_LENGTHS.contains(&s),
        _ => false,
    }
}

/// `UnitTypeToUnitCategory`: `None` — `kUOther` (относительные длины, `fr`).
fn unit_kind(u: Unit) -> Option<CalcCategory> {
    match u {
        Unit::Number | Unit::Integer => Some(CalcCategory::Number),
        Unit::Percent => Some(CalcCategory::Percent),
        Unit::Length(s) if ABSOLUTE_LENGTHS.contains(&s) => Some(CalcCategory::Length),
        Unit::Time(_) => Some(CalcCategory::Time),
        Unit::Angle(_) => Some(CalcCategory::Angle),
        Unit::Frequency(_) => Some(CalcCategory::Frequency),
        Unit::Resolution(_) => Some(CalcCategory::Resolution),
        Unit::Length(_) | Unit::Flex => None,
    }
}

/// `CanonicalUnitTypeForCategory`.
fn canonical_for(kind: CalcCategory) -> Option<Unit> {
    match kind {
        CalcCategory::Number => Some(Unit::Number),
        CalcCategory::Length => Some(Unit::Length("px")),
        CalcCategory::Time => Some(Unit::Time("s")),
        CalcCategory::Angle => Some(Unit::Angle("deg")),
        CalcCategory::Frequency => Some(Unit::Frequency("hz")),
        CalcCategory::Resolution => Some(Unit::Resolution("dppx")),
        _ => None,
    }
}

/// `CSSPrimitiveValue::CanonicalUnit`.
fn canonical_unit(u: Option<Unit>) -> Option<Unit> {
    u.and_then(unit_kind).and_then(canonical_for)
}

/// `ConversionToCanonicalUnitsScaleFactor`.
fn scale(u: Unit) -> f64 {
    const CM: f64 = 96.0 / 2.54;
    match u {
        Unit::Length("cm") => CM,
        Unit::Length("mm") => CM / 10.0,
        Unit::Length("q") => CM / 40.0,
        Unit::Length("in") => 96.0,
        Unit::Length("pt") => 96.0 / 72.0,
        Unit::Length("pc") => 96.0 / 6.0,
        Unit::Time("ms") => 0.001,
        Unit::Resolution("dpcm") => 1.0 / CM,
        Unit::Resolution("dpi") => 1.0 / 96.0,
        Unit::Angle("rad") => 180.0 / PI,
        Unit::Angle("grad") => 0.9,
        Unit::Angle("turn") => 360.0,
        Unit::Frequency("khz") => 1000.0,
        _ => 1.0,
    }
}

/// Множитель перевода в каноническую единицу (`css::typed_om`).
pub(crate) fn unit_scale(u: Unit) -> f64 {
    scale(u)
}

/// Каноническая единица того же типа.
pub(crate) fn canonical_unit_of(u: Unit) -> Option<Unit> {
    canonical_unit(Some(u))
}

/// `ResolvedUnitTypeForSimplification`.
fn simpl(u: Unit) -> Unit {
    if u == Unit::Integer { Unit::Number } else { u }
}

// --- Тип (`CSSMathType`) ---

const LENGTH: usize = 0;
const ANGLE: usize = 1;
const TIME: usize = 2;
const FREQUENCY: usize = 3;
const RESOLUTION: usize = 4;
const PERCENT: usize = 6;
const BASES: usize = 7;

/// Степени базовых типов (`length`, `angle`, `time`, `frequency`, `resolution`, `flex`,
/// `percent`) и подсказка процента.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct MathType {
    powers: [i8; BASES],
    hint: Option<usize>,
    valid: bool,
}

impl Default for MathType {
    fn default() -> Self {
        MathType { powers: [0; BASES], hint: None, valid: true }
    }
}

impl MathType {
    fn invalid() -> Self {
        MathType { valid: false, ..Default::default() }
    }

    fn from_category(c: CalcCategory) -> Self {
        let base = match c {
            CalcCategory::Number => return Self::default(),
            CalcCategory::Length | CalcCategory::LengthFunction => LENGTH,
            CalcCategory::Percent => PERCENT,
            CalcCategory::Angle | CalcCategory::PercentAngle => ANGLE,
            CalcCategory::Time => TIME,
            CalcCategory::Frequency => FREQUENCY,
            CalcCategory::Resolution => RESOLUTION,
            CalcCategory::Intermediate | CalcCategory::Ident | CalcCategory::Other => {
                return Self::invalid();
            }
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

    /// `CSSMathType(const CSSMathExpressionNode&)`.
    fn of(n: &Node) -> Self {
        match &n.kind {
            Kind::Op(o) if o.op.is_arithmetic() => o.ty,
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
            ANGLE => CalcCategory::Angle,
            TIME => CalcCategory::Time,
            FREQUENCY => CalcCategory::Frequency,
            RESOLUTION => CalcCategory::Resolution,
            _ => CalcCategory::Other,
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

    /// Общая часть `operator+` и `operator*`: согласование подсказок.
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
            for base in 0..BASES {
                if base == PERCENT {
                    continue;
                }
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

// --- Дерево ---

#[derive(Clone, PartialEq, Debug)]
struct Node {
    kind: Kind,
    /// `IsNestedCalc`: узел был в скобках (или стал суммой после упрощения).
    nested: bool,
}

#[derive(Clone, PartialEq, Debug)]
enum Kind {
    Literal(f64, Unit),
    /// `none` в `clamp()` (`CSSMathExpressionKeywordLiteral`, контекст `kClamp`).
    ClampNone,
    /// Ключевое слово канала относительного цвета (`r`, `l`, `alpha`, …): число
    /// (`CSSMathExpressionIdentifierLiteral`).
    Channel(&'static str),
    /// `anchor()` / `anchor-size()` (`CSSMathExpressionAnchorQuery`): текст в каноническом виде.
    Anchor(String),
    /// `sibling-index()` / `sibling-count()` (`CSSMathExpressionTreeCounting`): целое, зависит
    /// от элемента, без него не вычисляется.
    TreeCount(&'static str),
    Op(Box<Operation>),
}

#[derive(Clone, PartialEq, Debug)]
struct Operation {
    op: Op,
    args: Vec<Node>,
    category: CalcCategory,
    ty: MathType,
    /// `has_nested_intermediate_result_`.
    nested_intermediate: bool,
}

impl Node {
    /// `CSSMathExpressionNumericLiteral::Create`: размерность, которую можно перевести в
    /// каноническую единицу без раскладки, переводится сразу.
    fn literal(v: f64, u: Unit) -> Node {
        let mut n = Node { kind: Kind::Literal(v, u), nested: false };
        if !matches!(u, Unit::Number | Unit::Integer)
            && can_eagerly_simplify(&n)
            && let Some(c) = canonical_unit(Some(u))
        {
            n.kind = Kind::Literal(v * scale(u), c);
        }
        n
    }

    fn operation(op: Op, args: Vec<Node>, category: CalcCategory, ty: MathType) -> Node {
        debug_assert!(op != Op::Div);
        let nested_intermediate = ty.is_intermediate()
            || (op.is_arithmetic() && args.iter().any(Node::has_nested_intermediate));
        Node {
            kind: Kind::Op(Box::new(Operation { op, args, category, ty, nested_intermediate })),
            nested: false,
        }
    }

    fn category(&self) -> CalcCategory {
        match &self.kind {
            Kind::Literal(_, u) => unit_category(*u),
            Kind::ClampNone => CalcCategory::Ident,
            Kind::Channel(_) | Kind::TreeCount(_) => CalcCategory::Number,
            Kind::Anchor(_) => CalcCategory::LengthFunction,
            Kind::Op(o) => o.category,
        }
    }

    fn as_op(&self) -> Option<&Operation> {
        match &self.kind {
            Kind::Op(o) => Some(o),
            _ => None,
        }
    }

    fn literal_value(&self) -> Option<(f64, Unit)> {
        match self.kind {
            Kind::Literal(v, u) => Some((v, u)),
            _ => None,
        }
    }

    fn is_clamp_none(&self) -> bool {
        matches!(self.kind, Kind::ClampNone)
    }

    fn has_nested_intermediate(&self) -> bool {
        self.as_op().is_some_and(|o| o.nested_intermediate)
    }

    /// `Copy()`: тот же узел без признака вложенности.
    fn copy(&self) -> Node {
        Node { kind: self.kind.clone(), nested: false }
    }

    /// `InvolvesLayout`.
    fn involves_layout(&self) -> bool {
        matches!(self.category(), CalcCategory::Percent | CalcCategory::LengthFunction)
            || self.as_op().is_some_and(|o| o.args.iter().any(Node::involves_layout))
    }

    /// `ComputeValueInCanonicalUnit` без раскладки (только литералы).
    fn canonical_value(&self) -> Option<f64> {
        let (v, u) = self.literal_value()?;
        match unit_category(u) {
            CalcCategory::Number | CalcCategory::Percent => Some(v),
            CalcCategory::Length if is_relative(u) => None,
            CalcCategory::Length
            | CalcCategory::Angle
            | CalcCategory::Time
            | CalcCategory::Frequency
            | CalcCategory::Resolution => Some(v * scale(u)),
            _ => None,
        }
    }

    /// `ResolvedUnitType`: `None` — `kUnknown` (или `kIdent` у `none`).
    fn resolved_unit(&self) -> Option<Unit> {
        let o = match &self.kind {
            Kind::Literal(_, u) => return Some(*u),
            Kind::ClampNone => return None,
            Kind::Channel(_) => return Some(Unit::Number),
            Kind::TreeCount(_) => return Some(Unit::Number),
            Kind::Anchor(_) => return None,
            Kind::Op(o) => o,
        };
        match o.category {
            CalcCategory::Number => Some(Unit::Number),
            CalcCategory::Length
            | CalcCategory::Angle
            | CalcCategory::Time
            | CalcCategory::Frequency
            | CalcCategory::Percent
            | CalcCategory::Resolution => match o.op {
                Op::Mul | Op::Div => {
                    if o.args[0].category() == CalcCategory::Number {
                        o.args[1].resolved_unit()
                    } else if o.args[1].category() == CalcCategory::Number {
                        o.args[0].resolved_unit()
                    } else {
                        None
                    }
                }
                Op::Sign | Op::Pow | Op::Sin | Op::Cos | Op::Tan | Op::Log | Op::Exp => {
                    Some(Unit::Number)
                }
                Op::Asin | Op::Acos | Op::Atan | Op::Atan2 => Some(Unit::Angle("deg")),
                _ => {
                    let first = o.args[0].resolved_unit()?;
                    o.args[1..]
                        .iter()
                        .all(|a| a.resolved_unit() == Some(first))
                        .then_some(first)
                }
            },
            _ => None,
        }
    }
}

/// `CanEagerlySimplify(node)`.
fn can_eagerly_simplify(n: &Node) -> bool {
    if n.involves_layout() || n.as_op().is_some() {
        return false;
    }
    match n.category() {
        CalcCategory::Number
        | CalcCategory::Angle
        | CalcCategory::Time
        | CalcCategory::Frequency
        | CalcCategory::Resolution => n.canonical_value().is_some(),
        CalcCategory::Length => n.resolved_unit().is_some_and(|u| !is_relative(u)),
        _ => false,
    }
}

fn can_eagerly_simplify_all(ns: &[Node]) -> bool {
    ns.iter().all(can_eagerly_simplify)
}

/// Числовой литерал (`IsNumericNodeWithDoubleValue`: у всех единиц литерала есть значение).
fn is_numeric(n: &Node) -> bool {
    matches!(n.kind, Kind::Literal(..))
}

fn number_literal(n: &Node) -> Option<f64> {
    match n.kind {
        Kind::Literal(v, u) if unit_category(u) == CalcCategory::Number => Some(v),
        _ => None,
    }
}

// --- Вычисление (`EvaluateOperator`, `math_functions.h`) ---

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

fn tan_degrees(deg: f64) -> f64 {
    if deg > -90_000_000.0 && deg < 90_000_000.0 {
        let n45 = deg / 45.0;
        let octant = n45 as i32;
        if f64::from(octant) == n45 {
            const TAN: [f64; 8] = [0.0, 1.0, f64::INFINITY, -1.0, 0.0, 1.0, f64::NEG_INFINITY, -1.0];
            return TAN[(octant & 7) as usize];
        }
    }
    deg.to_radians().tan()
}

fn trig(op: Op, a: f64, b: f64) -> f64 {
    match op {
        Op::Sin => sin_cos_degrees(a).0,
        Op::Cos => sin_cos_degrees(a).1,
        Op::Tan => tan_degrees(a),
        Op::Asin => a.asin().to_degrees(),
        Op::Acos => a.acos().to_degrees(),
        Op::Atan => a.atan().to_degrees(),
        _ => a.atan2(b).to_degrees(),
    }
}

/// `GetNearestMultiples`.
fn nearest_multiples(a: f64, b: f64) -> (f64, f64) {
    let negative = a < 0.0;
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

/// `EvaluateSteppedValueFunction`.
fn stepped(op: Op, a: f64, b: f64) -> f64 {
    if b == 0.0 || (a.is_infinite() && b.is_infinite()) {
        return f64::NAN;
    }
    if op.is_round() && (a % b == 0.0 || (a.is_infinite() && !b.is_infinite())) {
        return a;
    }
    if matches!(op, Op::Mod | Op::Rem) && a.is_infinite() {
        return f64::NAN;
    }
    let (mut lower, mut upper) = nearest_multiples(a, b);
    let finite_a_inf_b = !a.is_infinite() && b.is_infinite();
    let signed_zero = |a: f64| if a.is_sign_negative() { -0.0 } else { 0.0 };
    match op {
        Op::RoundNearest => {
            if finite_a_inf_b {
                return signed_zero(a);
            }
            let negative = a < 0.0;
            if negative {
                std::mem::swap(&mut lower, &mut upper);
            }
            let distance = (a % b).abs();
            let half = b.abs() / 2.0;
            if distance < half || (negative && distance == half) { lower } else { upper }
        }
        Op::RoundUp => {
            if finite_a_inf_b {
                if a == 0.0 {
                    a
                } else if a.is_sign_negative() {
                    -0.0
                } else {
                    f64::INFINITY
                }
            } else {
                upper
            }
        }
        Op::RoundDown => {
            if finite_a_inf_b {
                if a == 0.0 {
                    a
                } else if a.is_sign_negative() {
                    f64::NEG_INFINITY
                } else {
                    0.0
                }
            } else {
                lower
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
                return f64::NAN;
            }
            let r = a % b;
            if r == 0.0 {
                0.0_f64.copysign(b)
            } else if r.is_sign_negative() != b.is_sign_negative() {
                r + b
            } else {
                r
            }
        }
        _ => a % b,
    }
}

/// `std::min`/`std::max` из C++ (первый аргумент при равенстве и NaN во втором).
fn cpp_min(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

fn cpp_max(a: f64, b: f64) -> f64 {
    if a < b { b } else { a }
}

/// `CSSMathExpressionOperation::EvaluateOperator`.
fn evaluate_operator(v: &[f64], op: Op) -> f64 {
    if let Some(&nan) = v.iter().find(|x| x.is_nan()) {
        return nan;
    }
    let zero_pair = |a: f64, b: f64| a == 0.0 && b == 0.0 && a.is_sign_negative() != b.is_sign_negative();
    match op {
        Op::Add => v[0] + v[1],
        Op::Sub => v[0] - v[1],
        Op::Mul => v[0] * v[1],
        Op::Div => v[0] / v[1],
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
            if min == 0.0 && minimum == 0.0 && min.is_sign_negative() && !minimum.is_sign_negative() {
                maximum = 0.0;
            }
            maximum
        }
        Op::RoundNearest | Op::RoundUp | Op::RoundDown | Op::RoundToZero | Op::Mod | Op::Rem => {
            stepped(op, v[0], v[1])
        }
        Op::Exp => v[0].exp(),
        Op::Log => {
            if v.len() == 2 {
                v[0].log2() / v[1].log2()
            } else {
                v[0].ln()
            }
        }
        Op::Sqrt => v[0].sqrt(),
        Op::Hypot => v.iter().fold(0.0, |acc: f64, &x| acc.hypot(x)),
        Op::Abs => v[0].abs(),
        Op::Sign => sign(v[0]),
        Op::Pow => v[0].powf(v[1]),
        Op::Sin | Op::Cos | Op::Tan | Op::Asin | Op::Acos | Op::Atan => trig(op, v[0], 0.0),
        Op::Atan2 => trig(op, v[0], v[1]),
    }
}

/// `EvaluateSignFunction`.
fn sign(v: f64) -> f64 {
    if v == 0.0 || v.is_nan() {
        v
    } else if v > 0.0 {
        1.0
    } else {
        -1.0
    }
}

// --- Создание узлов (`CSSMathExpressionOperation::Create*`) ---

fn determine_type(l: &Node, r: &Node, op: Op) -> MathType {
    let (a, b) = (MathType::of(l), MathType::of(r));
    match op {
        Op::Add | Op::Sub => MathType::add(a, b),
        Op::Mul => MathType::mul(a, b),
        _ => MathType::mul(a, b.neg()),
    }
}

/// `CreateArithmeticOperation`.
fn arithmetic(l: Node, r: Node, op: Op) -> Option<Node> {
    let ty = determine_type(&l, &r, op);
    if !ty.valid {
        return None;
    }
    let category = ty.category();
    if category == CalcCategory::Other {
        return None;
    }
    let (r, op) = if op == Op::Div {
        let inverted = invert(r);
        if number_literal(&l) == Some(1.0) {
            return Some(inverted);
        }
        (inverted, Op::Mul)
    } else {
        (r, op)
    };
    Some(Node::operation(op, vec![l, r], category, ty))
}

/// `CreateInvertFunction`.
fn invert(n: Node) -> Node {
    if n.as_op().is_none()
        && n.category() == CalcCategory::Number
        && let Some(v) = n.canonical_value()
        && v != 0.0
    {
        return Node::literal(1.0 / v, Unit::Number);
    }
    if let Some(o) = n.as_op()
        && o.op == Op::Invert
    {
        return o.args[0].copy();
    }
    if n.category() != CalcCategory::Number {
        let ty = MathType::of(&n).neg();
        return Node::operation(Op::Invert, vec![n], CalcCategory::Intermediate, ty);
    }
    Node::operation(Op::Invert, vec![n], CalcCategory::Number, MathType::default())
}

/// `MaybeDistributeArithmeticOperation`: `(a ± b) * n` и `n * (a ± b)` из литералов.
/// `None` — не применимо; `Some(None)` — ошибка.
fn distribute(l: &Node, r: &Node, op: Op) -> Option<Option<Node>> {
    if !op.is_mul_div()
        || l.category() == CalcCategory::Intermediate
        || r.category() == CalcCategory::Intermediate
    {
        return None;
    }
    let numeric_sum = |n: &Node| {
        n.as_op()
            .filter(|o| o.op.is_add_sub() && o.args.iter().all(is_numeric))
            .map(|o| (o.op, o.args[0].clone(), o.args[1].clone()))
    };
    if let Some((sum_op, a, b)) = numeric_sum(l)
        && number_literal(r).is_some()
    {
        return Some((|| {
            let x = simplified(a, r.clone(), op)?;
            let y = simplified(b, r.clone(), op)?;
            let mut n = simplified(x, y, sum_op)?;
            n.nested = true;
            Some(n)
        })());
    }
    if let Some((sum_op, a, b)) = numeric_sum(r)
        && number_literal(l).is_some()
        && op != Op::Div
    {
        return Some((|| {
            let x = simplified(l.clone(), a, op)?;
            let y = simplified(l.clone(), b, op)?;
            let mut n = simplified(x, y, sum_op)?;
            n.nested = true;
            Some(n)
        })());
    }
    None
}

/// `CanArithmeticOperationBeSimplified`.
fn can_be_simplified(l: &Node, r: &Node, op: Op) -> bool {
    if !is_numeric(l) || !is_numeric(r) {
        return false;
    }
    if op.is_mul_div() && l.category() != CalcCategory::Number && r.category() != CalcCategory::Number {
        return false;
    }
    !determine_type(l, r, op).is_intermediate()
}

/// `CreateArithmeticOperationSimplified`.
fn simplified(l: Node, r: Node, op: Op) -> Option<Node> {
    if l.is_clamp_none() || r.is_clamp_none() {
        return None;
    }
    if let Some(n) = distribute(&l, &r, op) {
        return n;
    }
    if !can_be_simplified(&l, &r, op) {
        return arithmetic(l, r, op);
    }
    let (Some((lv, lu)), Some((rv, ru))) = (l.literal_value(), r.literal_value()) else {
        return arithmetic(l, r, op);
    };
    let (lc, rc) = (l.category(), r.category());
    if lc == CalcCategory::Number && rc == CalcCategory::Number {
        return Some(Node::literal(evaluate_operator(&[lv, rv], op), Unit::Number));
    }
    if op.is_add_sub() {
        if lc == rc {
            let (lt, rt) = (simpl(lu), simpl(ru));
            if lt == rt {
                return Some(Node::literal(evaluate_operator(&[lv, rv], op), lt));
            }
            if let Some(kind) = unit_kind(lt)
                && unit_kind(rt) == Some(kind)
                && let Some(canonical) = canonical_for(kind)
            {
                let v = evaluate_operator(&[lv * scale(lt), rv * scale(rt)], op);
                return Some(Node::literal(v, canonical));
            }
        }
    } else {
        if rc != CalcCategory::Number && op == Op::Div {
            return None;
        }
        let (number, other, other_unit) = if lc == CalcCategory::Number {
            (lv, rv, ru)
        } else if rc == CalcCategory::Number {
            (rv, lv, lu)
        } else {
            return arithmetic(l, r, op);
        };
        return Some(Node::literal(evaluate_operator(&[other, number], op), simpl(other_unit)));
    }
    arithmetic(l, r, op)
}

/// `TraverseNumericChildrenFromNode`: слагаемые (множители) суммы (произведения) по порядку
/// с их знаками; скобки после `-` меняют знак вложенных операций.
fn traverse(root: &Node, op: Op) -> Vec<(Op, Node)> {
    let should = |n: &Node, op: Op| {
        n.as_op().is_some_and(|o| {
            !o.nested_intermediate
                && if op == Op::Mul { o.op.is_mul_div() } else { o.op.is_add_sub() }
        })
    };
    let mut out = Vec::new();
    if !should(root, op) {
        out.push((op, root.clone()));
        return out;
    }
    let mut stack: Vec<(&Node, Op, bool)> = Vec::new();
    fn push_into<'a>(
        stack: &mut Vec<(&'a Node, Op, bool)>,
        n: &'a Node,
        op: Op,
        nesting: bool,
    ) {
        let o = n.as_op().expect("операция");
        let nesting = nesting || n.nested;
        let back = match (nesting && op == Op::Sub, o.op) {
            (true, Op::Add) => Op::Sub,
            (true, Op::Sub) => Op::Add,
            (_, x) => x,
        };
        stack.push((&o.args[1], back, nesting));
        stack.push((&o.args[0], op, nesting));
    }
    push_into(&mut stack, root, op, false);
    while let Some((n, o, nesting)) = stack.pop() {
        if should(n, o) {
            push_into(&mut stack, n, o, nesting);
        } else {
            out.push((o, n.clone()));
        }
    }
    out
}

/// `MaybeNegateFirstNode`.
fn negate_first(op: Op, n: &Node) -> Node {
    match n.kind {
        Kind::Literal(v, u) if op == Op::Sub => Node::literal(-v, u),
        _ => n.clone(),
    }
}

/// `MaybeSimplifySumOrProductNode`.
fn simplify_sum_or_product(root: Node) -> Option<Node> {
    let is_mul = root.as_op().is_some_and(|o| o.op.is_mul_div());
    let children = traverse(&root, if is_mul { Op::Mul } else { Op::Add });
    let mut combined: Vec<(Unit, f64)> = Vec::new();
    for (op, n) in &children {
        if let Some((v, u)) = n.literal_value() {
            let u = simpl(u);
            let v = if *op == Op::Sub { -v } else { v };
            match combined.iter_mut().find(|(k, _)| *k == u) {
                Some((_, acc)) if *op == Op::Mul => *acc *= v,
                Some((_, acc)) => *acc += v,
                None => combined.push((u, v)),
            }
        }
    }
    let mut factor = if is_mul {
        combined.iter().find(|(u, _)| *u == Unit::Number).map_or(1.0, |e| e.1)
    } else {
        1.0
    };
    let mut used: Vec<Unit> = Vec::new();
    let mut result: Option<Node> = None;
    for (op, n) in children {
        if is_mul && n.literal_value().is_some_and(|(_, u)| simpl(u) == Unit::Number) {
            continue;
        }
        // `MaybeReplaceNodeWithCombined`.
        let (op, n) = match n.literal_value() {
            Some((_, u)) => match combined.iter().find(|(k, _)| *k == simpl(u)) {
                Some(&(unit, mut value)) => {
                    let mut new_op = op;
                    if is_mul {
                        value *= factor;
                        factor = 1.0;
                    } else {
                        new_op = if value.is_sign_negative() { Op::Sub } else { Op::Add };
                        value = value.abs();
                    }
                    (new_op, Node::literal(value, unit))
                }
                None => (op, n),
            },
            None => (op, n),
        };
        if let Some((_, u)) = n.literal_value() {
            let u = simpl(u);
            if used.contains(&u) {
                continue;
            }
            used.push(u);
        }
        result = Some(match result {
            None => negate_first(op, &n).copy(),
            Some(acc) => simplified(acc, n, op)?,
        });
    }
    let mut result = if is_mul {
        match result {
            None => Node::literal(factor, Unit::Number),
            Some(acc) if factor != 1.0 => simplified(acc, Node::literal(factor, Unit::Number), Op::Mul)?,
            Some(acc) => acc,
        }
    } else {
        result?
    };
    result.nested = true;
    Some(result)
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
    let mut ty = MathType::of(&args[0]);
    for a in &args[1..] {
        ty = MathType::add(ty, MathType::of(a));
        if !ty.valid {
            return CalcCategory::Other;
        }
    }
    ty.category()
}

fn canonical_values(args: &[Node]) -> Vec<f64> {
    args.iter().map(|a| a.canonical_value().unwrap_or(f64::NAN)).collect()
}

/// Каноническая единица результата по первому аргументу.
fn front_canonical(args: &[Node]) -> Unit {
    canonical_unit(args[0].resolved_unit()).unwrap_or(Unit::Number)
}

/// `CreateComparisonFunction` (с `MaybeSimplifyComparisonFunction` для `clamp()`).
fn comparison(mut args: Vec<Node>, op: Op) -> Option<Node> {
    if op == Op::Clamp {
        let (min, val, max) = (&args[0], &args[1], &args[2]);
        if val.is_clamp_none() {
            return None;
        }
        match (min.is_clamp_none(), max.is_clamp_none()) {
            (true, true) => return Some(val.copy()),
            (true, false) => return comparison(vec![val.copy(), max.copy()], Op::Min),
            (false, true) => return comparison(vec![min.copy(), val.copy()], Op::Max),
            _ => {}
        }
    }
    let category = comparison_category(&args);
    if category == CalcCategory::Other {
        return None;
    }
    if can_eagerly_simplify_all(&args) {
        let v = evaluate_operator(&canonical_values(&args), op);
        return Some(Node::literal(v, front_canonical(&args)));
    }
    if args.len() == 1 {
        return Some(args.remove(0).copy());
    }
    Some(Node::operation(op, args, category, MathType::default()))
}

/// `CreateTrigonometricFunction`.
fn trigonometric(args: Vec<Node>, op: Op) -> Option<Node> {
    let number_output = matches!(op, Op::Sin | Op::Cos | Op::Tan);
    let front = args[0].category();
    if args.len() == 1 {
        let ok = if number_output {
            matches!(front, CalcCategory::Number | CalcCategory::Angle)
        } else {
            front == CalcCategory::Number
        };
        if !ok {
            return None;
        }
    } else if front != args[1].category() {
        return None;
    }
    if !can_eagerly_simplify_all(&args) {
        let category = if number_output { CalcCategory::Number } else { CalcCategory::Angle };
        return Some(Node::operation(op, args, category, MathType::default()));
    }
    let mut a = args[0].canonical_value()?;
    if number_output && front == CalcCategory::Number {
        a = a.to_degrees();
    }
    let b = if op == Op::Atan2 { args[1].canonical_value()? } else { 0.0 };
    let unit = if number_output { Unit::Number } else { Unit::Angle("deg") };
    Some(Node::literal(trig(op, a, b), unit))
}

/// `CreateSteppedValueFunction`.
fn stepped_function(args: Vec<Node>, op: Op) -> Option<Node> {
    let category = comparison_category(&args);
    if category == CalcCategory::Other {
        return None;
    }
    if can_eagerly_simplify_all(&args) {
        let a = args[0].canonical_value()?;
        let b = args[1].canonical_value()?;
        return Some(Node::literal(stepped(op, a, b), front_canonical(&args)));
    }
    Some(Node::operation(op, args, category, MathType::default()))
}

/// `CreateExponentialFunction`.
fn exponential(args: Vec<Node>, op: Op) -> Option<Node> {
    if args[0].category() == CalcCategory::Intermediate {
        return None;
    }
    let as_number = |n: &Node| number_literal(n);
    let (value, unit) = match op {
        Op::Pow => {
            if comparison_category(&args) != CalcCategory::Number {
                return None;
            }
            if !can_eagerly_simplify_all(&args) {
                return Some(Node::operation(op, args, CalcCategory::Number, MathType::default()));
            }
            (args[0].canonical_value()?.powf(args[1].canonical_value()?), Unit::Number)
        }
        Op::Sqrt => {
            if !can_eagerly_simplify(&args[0]) {
                let category = args[0].category();
                return Some(Node::operation(op, args, category, MathType::default()));
            }
            (as_number(&args[0])?.sqrt(), Unit::Number)
        }
        Op::Hypot => {
            let category = comparison_category(&args);
            if category == CalcCategory::Other {
                return None;
            }
            if !can_eagerly_simplify_all(&args) {
                return Some(Node::operation(op, args, category, MathType::default()));
            }
            let v = canonical_values(&args).into_iter().fold(0.0, |acc: f64, x| acc.hypot(x));
            (v, front_canonical(&args))
        }
        Op::Log => {
            if args[0].category() != CalcCategory::Number
                || args[args.len() - 1].category() != CalcCategory::Number
            {
                return None;
            }
            if !can_eagerly_simplify_all(&args) {
                return Some(Node::operation(op, args, CalcCategory::Number, MathType::default()));
            }
            let a = as_number(&args[0])?;
            let v = match args.get(1) {
                Some(b) => a.log2() / as_number(b)?.log2(),
                None => a.ln(),
            };
            (v, Unit::Number)
        }
        _ => {
            if !can_eagerly_simplify(&args[0]) {
                return Some(Node::operation(op, args, CalcCategory::Number, MathType::default()));
            }
            (as_number(&args[0])?.exp(), Unit::Number)
        }
    };
    Some(Node::literal(value, unit))
}

/// `CreateSignRelatedFunction`.
fn sign_related(args: Vec<Node>, op: Op) -> Option<Node> {
    let operand = &args[0];
    if operand.category() == CalcCategory::Intermediate || MathType::of(operand).is_intermediate() {
        return None;
    }
    if can_eagerly_simplify(operand) {
        let v = operand.canonical_value()?;
        return Some(if op == Op::Abs {
            Node::literal(v.abs(), operand.resolved_unit()?)
        } else {
            Node::literal(sign(v), Unit::Number)
        });
    }
    let category = if op == Op::Abs { operand.category() } else { CalcCategory::Number };
    Some(Node::operation(op, args, category, MathType::default()))
}

// --- Разбор (`CSSMathExpressionNodeParser`) ---

type Pe = ParseError<()>;

#[derive(Clone, Copy)]
struct State {
    depth: u32,
    allow_clamp_none: bool,
    allow_percent: bool,
    /// Допустимые ключевые слова каналов относительного цвета.
    channels: &'static [&'static str],
    /// Разрешённые запросы якоря: `ANCHOR` и `ANCHOR_SIZE` (`CSSAnchorQueryTypes`).
    anchors: u8,
}

/// Следующий токен без комментариев (пробел — токен), не потребляя его.
fn peek<'i>(p: &mut Parser<'i>) -> Option<Token<'i>> {
    let s = p.state();
    let t = p.next_including_whitespace().ok().cloned();
    p.reset(&s);
    t
}

fn at_end(p: &mut Parser) -> bool {
    peek(p).is_none()
}

/// `ConsumeWhitespace`; комментарии в Blink не токены. `true` — был пробел.
fn skip_ws(p: &mut Parser) -> bool {
    let mut ws = false;
    loop {
        let s = p.state();
        match p.next_including_whitespace_and_comments() {
            Ok(Token::WhiteSpace(_)) => ws = true,
            Ok(Token::Comment(_)) => {}
            _ => {
                p.reset(&s);
                return ws;
            }
        }
    }
}

fn skip_comments(p: &mut Parser) {
    loop {
        let s = p.state();
        if !matches!(p.next_including_whitespace_and_comments(), Ok(Token::Comment(_))) {
            p.reset(&s);
            return;
        }
    }
}

/// `ConsumeCommaIncludingWhitespace`.
fn consume_comma(p: &mut Parser) -> bool {
    if matches!(peek(p), Some(Token::Comma)) {
        let _ = p.next_including_whitespace();
        skip_ws(p);
        true
    } else {
        false
    }
}

/// Значение числового токена с двойной точностью из исходного текста (токены `cssparser`
/// хранят `f32`, Blink — `double`).
pub(crate) fn numeric_prefix(text: &str) -> Option<f64> {
    let b = text.as_bytes();
    let mut i = 0;
    if matches!(b.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let digits = |i: &mut usize| {
        while b.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
    };
    digits(&mut i);
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
        digits(&mut i);
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(b.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if b.get(j).is_some_and(u8::is_ascii_digit) {
            digits(&mut j);
            i = j;
        }
    }
    // `CSSTokenizer::ConsumeNumber`: число токена не выходит за пределы `float`.
    let v: f64 = text[..i].parse().ok()?;
    Some(v.clamp(f64::from(f32::MIN), f64::from(f32::MAX)))
}

fn function_op(name: &str) -> Option<Op> {
    Some(match name {
        "min" => Op::Min,
        "max" => Op::Max,
        "clamp" => Op::Clamp,
        "round" => Op::RoundNearest,
        "mod" => Op::Mod,
        "rem" => Op::Rem,
        "sin" => Op::Sin,
        "cos" => Op::Cos,
        "tan" => Op::Tan,
        "asin" => Op::Asin,
        "acos" => Op::Acos,
        "atan" => Op::Atan,
        "atan2" => Op::Atan2,
        "pow" => Op::Pow,
        "sqrt" => Op::Sqrt,
        "hypot" => Op::Hypot,
        "log" => Op::Log,
        "exp" => Op::Exp,
        "abs" => Op::Abs,
        "sign" => Op::Sign,
        _ => return None,
    })
}

/// `ParseMathFunction`: тело функции `name` (без имени и скобки).
fn math_function(name: &str, p: &mut Parser, mut st: State) -> Option<Node> {
    st.allow_clamp_none = false;
    let name = name.to_ascii_lowercase();
    let op = match name.as_str() {
        "calc" | "-webkit-calc" => None,
        n => Some(function_op(n)?),
    };
    let (min, max) = match op {
        None => (1, 1),
        Some(Op::Min | Op::Max) => (1, usize::MAX),
        Some(Op::Clamp) => {
            st.allow_clamp_none = true;
            (3, 3)
        }
        Some(Op::Pow | Op::Mod | Op::Rem | Op::Atan2) => (2, 2),
        Some(Op::Hypot) => (1, MAX_DEPTH as usize),
        Some(Op::Log | Op::RoundNearest) => (1, 2),
        Some(_) => (1, 1),
    };
    let mut round = Op::RoundNearest;
    if op == Some(Op::RoundNearest)
        && let Some(Token::Ident(s)) = peek(p)
    {
        let strategy = match s.to_ascii_lowercase().as_str() {
            "nearest" => Some(Op::RoundNearest),
            "up" => Some(Op::RoundUp),
            "down" => Some(Op::RoundDown),
            "to-zero" => Some(Op::RoundToZero),
            _ => None,
        };
        if let Some(r) = strategy {
            let _ = p.next_including_whitespace();
            skip_ws(p);
            if !consume_comma(p) {
                return None;
            }
            round = r;
        }
    }
    let mut args = Vec::new();
    while !at_end(p) && args.len() < max {
        if !args.is_empty() && !consume_comma(p) {
            return None;
        }
        skip_ws(p);
        args.push(value_expression(p, st)?);
    }
    if !at_end(p) || args.len() < min {
        return None;
    }
    match op {
        None => args.pop(),
        Some(o @ (Op::Min | Op::Max | Op::Clamp)) => comparison(args, o),
        Some(o @ (Op::Sin | Op::Cos | Op::Tan | Op::Asin | Op::Acos | Op::Atan | Op::Atan2)) => {
            trigonometric(args, o)
        }
        Some(o @ (Op::Pow | Op::Sqrt | Op::Hypot | Op::Log | Op::Exp)) => exponential(args, o),
        Some(Op::RoundNearest) => {
            // `CanonicalizeRoundArguments`: без шага `B` допустим только `<number>`, шаг — 1.
            if args.len() == 1 {
                if args[0].category() != CalcCategory::Number {
                    return None;
                }
                args.push(Node::literal(1.0, Unit::Number));
            }
            stepped_function(args, round)
        }
        Some(o @ (Op::Mod | Op::Rem)) => stepped_function(args, o),
        Some(o) => sign_related(args, o),
    }
}

/// `ParseValue`: число, процент, размерность или константа.
fn value(p: &mut Parser, st: State, ws_after: &mut bool) -> Option<Node> {
    skip_comments(p);
    let start = p.position();
    let token = p.next_including_whitespace().ok()?.clone();
    let text = p.slice_from(start);
    *ws_after = skip_ws(p);
    match token {
        Token::Ident(s) => {
            let v = match s.to_ascii_lowercase().as_str() {
                "infinity" => f64::INFINITY,
                "-infinity" => f64::NEG_INFINITY,
                "nan" => f64::NAN,
                "pi" => PI,
                "e" => E,
                n if st.channels.contains(&n) => {
                    let name = st.channels.iter().copied().find(|c| *c == n)?;
                    return Some(Node { kind: Kind::Channel(name), nested: false });
                }
                "none" if st.allow_clamp_none => {
                    return Some(Node { kind: Kind::ClampNone, nested: false });
                }
                _ => return None,
            };
            Some(Node::literal(v, Unit::Number))
        }
        // У числа-токена единица всегда `kNumber`, и у целого: внутри `calc()` оно не прижимается к `int`.
        Token::Number { .. } => Some(Node::literal(numeric_prefix(text)?, Unit::Number)),
        Token::Percentage { .. } if st.allow_percent => {
            Some(Node::literal(numeric_prefix(text)?, Unit::Percent))
        }
        Token::Dimension { ref unit, .. } => {
            let u = Unit::from_dimension(unit)?;
            if unit_category(u) == CalcCategory::Other {
                return None;
            }
            Some(Node::literal(numeric_prefix(text)?, u))
        }
        _ => None,
    }
}

const ANCHOR_SIDES: &[&str] = &[
    "top", "left", "right", "bottom", "start", "end", "self-start", "self-end", "center",
    "inside", "outside",
];
const ANCHOR_SIZES: &[&str] = &["width", "height", "block", "inline", "self-block", "self-inline"];

/// `anchor` (`false`) или `anchor-size` (`true`), если запрос разрешён контекстом.
fn anchor_kind(name: &str, st: State) -> Option<bool> {
    match name.to_ascii_lowercase().as_str() {
        "anchor" if st.anchors & ANCHOR != 0 => Some(false),
        "anchor-size" if st.anchors & ANCHOR_SIZE != 0 => Some(true),
        _ => None,
    }
}

/// Тело `anchor([<dashed-ident> || <side | percentage>] [, <length-percentage>])` и
/// `anchor-size([<dashed-ident> || <size>] [, <length-percentage>])`.
fn anchor_query(size: bool, p: &mut Parser, st: State) -> Option<Node> {
    let mut dashed: Option<String> = None;
    let mut key: Option<String> = None;
    loop {
        skip_ws(p);
        if !size
            && key.is_none()
            && let Some(m) = parse_full(p, true, ValueRange::All, &|c| c == CalcCategory::Percent, &[], 0)
        {
            // `ConsumePercent`: математическая функция с процентом.
            key = Some(m.css_text());
            continue;
        }
        let state = p.state();
        match p.next().ok().cloned() {
            Some(Token::Ident(s)) if s.starts_with("--") && s.len() > 2 && dashed.is_none() => {
                dashed = Some(s.to_string());
            }
            Some(Token::Ident(s)) if key.is_none() => {
                let lower = s.to_ascii_lowercase();
                let set = if size { ANCHOR_SIZES } else { ANCHOR_SIDES };
                if !set.contains(&lower.as_str()) {
                    return None;
                }
                key = Some(lower);
            }
            Some(Token::Percentage { unit_value, .. }) if !size && key.is_none() => {
                key = Some(format!("{}%", format_number(f64::from(unit_value) * 100.0)));
            }
            _ => {
                p.reset(&state);
                break;
            }
        }
    }
    if !size && key.is_none() {
        return None;
    }
    let mut text = if size { "anchor-size(" } else { "anchor(" }.to_string();
    if let Some(d) = &dashed {
        text.push_str(d);
        if key.is_some() {
            text.push(' ');
        }
    }
    if let Some(k) = &key {
        text.push_str(k);
    }
    skip_ws(p);
    if consume_comma(p) {
        skip_ws(p);
        let fallback = anchor_fallback(p, st)?;
        if !dashed.is_some() && key.is_none() {
            // `anchor-size(, 10px)` — пустое начало недопустимо.
            return None;
        }
        text.push_str(", ");
        text.push_str(&fallback);
    }
    skip_ws(p);
    // Как Chrome: у `anchor-size()` без имени и размера одно значение — запасное, без запятой.
    if size && dashed.is_none() && key.is_none() && !at_end(p) {
        text.push_str(&anchor_fallback(p, st)?);
        skip_ws(p);
    }
    if !at_end(p) {
        return None;
    }
    text.push(')');
    Some(Node { kind: Kind::Anchor(text), nested: false })
}

/// Запасное значение: длина, процент, `0` или математическая функция (`ConsumeLengthOrPercent`).
fn anchor_fallback(p: &mut Parser, st: State) -> Option<String> {
    let literal = p.try_parse(|p| {
        let t = p.next().map_err(|_| ())?.clone();
        match t {
            Token::Dimension { value, ref unit, .. } => match Unit::from_dimension(unit) {
                Some(u @ Unit::Length(_)) => Ok(format!("{}{}", format_number(f64::from(value)), u.suffix())),
                _ => Err(()),
            },
            Token::Percentage { unit_value, .. } => {
                Ok(format!("{}%", format_number(f64::from(unit_value) * 100.0)))
            }
            Token::Number { value: 0.0, .. } => Ok("0px".to_string()),
            _ => Err(()),
        }
    });
    if let Ok(t) = literal {
        return Some(t);
    }
    parse_full(
        p,
        true,
        ValueRange::All,
        &|c| matches!(c, CalcCategory::Length | CalcCategory::Percent | CalcCategory::LengthFunction),
        st.channels,
        st.anchors,
    )
    .map(|m| m.css_text())
}

/// `sibling-index()` и `sibling-count()`: без аргументов.
fn tree_count(name: &str, p: &mut Parser, st: State) -> Option<Node> {
    if st.anchors & TREE_COUNT == 0 {
        return None;
    }
    let name = match name.to_ascii_lowercase().as_str() {
        "sibling-index" => "sibling-index()",
        "sibling-count" => "sibling-count()",
        _ => return None,
    };
    skip_ws(p);
    at_end(p).then_some(Node { kind: Kind::TreeCount(name), nested: false })
}

/// `ParseValueTerm`.
fn value_term(p: &mut Parser, st: State, ws_after: &mut bool) -> Option<Node> {
    let token = peek(p)?;
    match token {
        Token::ParenthesisBlock => {}
        Token::Function(ref name) if name.eq_ignore_ascii_case("calc") => {}
        Token::Function(ref name) => {
            let name = name.to_string();
            let _ = p.next_including_whitespace();
            let r = p
                .parse_nested_block(|p| {
                    skip_ws(p);
                    if let Some(node) = tree_count(&name, p, st) {
                        return Ok(node);
                    }
                    if let Some(kind) = anchor_kind(&name, st) {
                        return anchor_query(kind, p, st)
                            .ok_or_else(|| ParseError::<()>::custom(()));
                    }
                    math_function(&name, p, st).ok_or_else(|| ParseError::<()>::custom(()))
                })
                .ok();
            *ws_after = skip_ws(p);
            return r;
        }
        Token::SquareBracketBlock | Token::CurlyBracketBlock => return None,
        _ => return value(p, st, ws_after),
    }
    let _ = p.next_including_whitespace();
    let r = p
        .parse_nested_block(|p| -> Result<Node, Pe> {
            skip_ws(p);
            let r = value_expression(p, st).filter(|r| !r.is_clamp_none());
            match r {
                Some(r) if at_end(p) => Ok(r),
                _ => Err(ParseError::custom(())),
            }
        })
        .ok();
    *ws_after = skip_ws(p);
    let mut r = r?;
    r.nested = true;
    Some(r)
}

/// `ParseValueExpression`.
fn value_expression(p: &mut Parser, mut st: State) -> Option<Node> {
    st.depth += 1;
    if st.depth > MAX_DEPTH {
        return None;
    }
    additive(p, st)
}

/// Оператор `ParseCSSArithmeticOperator` следующего токена.
fn operator(p: &mut Parser) -> Option<Op> {
    match peek(p)? {
        Token::Delim('+') => Some(Op::Add),
        Token::Delim('-') => Some(Op::Sub),
        Token::Delim('*') => Some(Op::Mul),
        Token::Delim('/') => Some(Op::Div),
        _ => None,
    }
}

/// Глубина дерева после очередной операции; `None` — превышен предел.
fn next_depth(result: &Node, depth: u32, st: State) -> Option<u32> {
    if result.as_op().is_some() {
        (depth < MAX_DEPTH).then_some(depth + 1)
    } else {
        Some(st.depth + 1)
    }
}

/// `ParseValueMultiplicativeExpression`.
fn multiplicative(p: &mut Parser, st: State, ws_after: &mut bool) -> Option<Node> {
    if at_end(p) {
        return None;
    }
    let mut result = value_term(p, st, ws_after)?;
    let mut depth = st.depth + 1;
    while let Some(op @ (Op::Mul | Op::Div)) = operator(p) {
        let _ = p.next_including_whitespace();
        skip_ws(p);
        let rhs = value_term(p, st, ws_after)?;
        result = simplified(result, rhs, op)?;
        depth = next_depth(&result, depth, st)?;
    }
    match result.as_op() {
        Some(o) if o.op.is_mul_div() && !o.nested_intermediate => simplify_sum_or_product(result),
        _ => Some(result),
    }
}

/// `ParseAdditiveValueExpression`: `+` и `-` окружены пробелами.
fn additive(p: &mut Parser, st: State) -> Option<Node> {
    if at_end(p) {
        return None;
    }
    let mut ws = false;
    let mut result = multiplicative(p, st, &mut ws)?;
    let mut depth = st.depth + 1;
    while let Some(op @ (Op::Add | Op::Sub)) = operator(p) {
        if !ws {
            return None;
        }
        let _ = p.next_including_whitespace();
        if !matches!(peek(p), Some(Token::WhiteSpace(_))) {
            return None;
        }
        skip_ws(p);
        let rhs = multiplicative(p, st, &mut ws)?;
        result = simplified(result, rhs, op)?;
        depth = next_depth(&result, depth, st)?;
    }
    match result.as_op() {
        Some(o) if o.op.is_add_sub() && !o.nested_intermediate => simplify_sum_or_product(result),
        _ => Some(result),
    }
}

// --- Сериализация ---

/// `CSSNumericLiteralValue::CustomCSSText`.
pub(crate) fn literal_text(v: f64, u: Unit, out: &mut String) {
    let suffix = u.suffix();
    if u == Unit::Integer {
        // `ComputeInteger`: `ClampTo<int>`.
        out.push_str(&(v as i32).to_string());
        return;
    }
    if (-999_999.0..=999_999.0).contains(&v) && v.trunc() == v {
        out.push_str(&(v as i32).to_string());
    } else if v.is_finite() {
        out.push_str(&format_number(v));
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

/// `CollectSumOrProductInOrder`: числа, проценты, размерности по имени единицы, прочее.
fn sum_or_product_in_order(root: &Node, op: Op) -> Vec<(Op, Node)> {
    let children = traverse(root, if op.is_add_sub() { Op::Add } else { Op::Mul });
    let mut numeric: Vec<(Unit, Vec<(Op, Node)>)> = Vec::new();
    let mut complex = Vec::new();
    for (op, n) in children {
        match n.literal_value() {
            Some((_, u)) => {
                let u = simpl(u);
                match numeric.iter_mut().find(|(k, _)| *k == u) {
                    Some((_, list)) => list.push((op, n)),
                    None => numeric.push((u, vec![(op, n)])),
                }
            }
            None => complex.push((op, n)),
        }
    }
    let rank = |u: &Unit| match u {
        Unit::Number => 0,
        Unit::Percent => 1,
        _ => 2,
    };
    numeric.sort_by(|(a, _), (b, _)| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.suffix().to_ascii_lowercase().cmp(&b.suffix().to_ascii_lowercase()))
    });
    numeric.into_iter().flat_map(|(_, list)| list).chain(complex).collect()
}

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
    let o = match &n.kind {
        Kind::Literal(v, u) => return literal_text(*v, *u, out),
        Kind::ClampNone => return out.push_str("none"),
        Kind::Channel(name) => return out.push_str(name),
        Kind::TreeCount(name) => return out.push_str(name),
        Kind::Anchor(text) => return out.push_str(text),
        Kind::Op(o) => o,
    };
    match o.op {
        Op::Add | Op::Sub | Op::Mul | Op::Div => {
            let mut terms = sum_or_product_in_order(n, o.op);
            if terms.len() == 1 {
                terms = vec![(Op::Mul, o.args[0].clone()), (o.op, o.args[1].clone())];
            }
            out.push('(');
            write_node(&negate_first(terms[0].0, &terms[0].1), out);
            for (op, node) in &terms[1..] {
                let mut op = *op;
                if op == Op::Mul
                    && let Some(inv) = node.as_op().filter(|i| i.op == Op::Invert)
                {
                    out.push_str(" / ");
                    write_node(&inv.args[0], out);
                    continue;
                }
                let mut node = node.clone();
                if op.is_add_sub()
                    && let Some((v, u)) = node.literal_value()
                    && v < 0.0
                {
                    op = if op == Op::Add { Op::Sub } else { Op::Add };
                    node = Node::literal(-v, u);
                }
                out.push(' ');
                out.push_str(op.name());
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
                && matches!(o.args[1].kind, Kind::Literal(v, Unit::Number | Unit::Integer) if v == 1.0);
            if !omit {
                out.push_str(", ");
                write_top_level(&o.args[1], out);
            }
            out.push(')');
        }
        _ => {
            out.push_str(o.op.name());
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

// --- Вычисление дерева ---

/// Значение узла в канонических единицах; `length` переводит относительную длину в px,
/// `percent` — база процента в единицах результата.
fn evaluate(n: &Node, length: &dyn Fn(f64, &str) -> Option<f64>, percent: Option<f64>) -> Option<f64> {
    let o = match &n.kind {
        Kind::Literal(v, u) => {
            return match *u {
                Unit::Percent => percent.map(|b| v * b / 100.0),
                Unit::Length(s) if is_relative(*u) => length(*v, s),
                Unit::Flex => None,
                u => Some(v * scale(u)),
            };
        }
        Kind::ClampNone | Kind::Channel(_) | Kind::Anchor(_) | Kind::TreeCount(_) => return None,
        Kind::Op(o) => o,
    };
    let mut args = Vec::with_capacity(o.args.len());
    for a in &o.args {
        args.push(evaluate(a, length, percent)?);
    }
    if matches!(o.op, Op::Sin | Op::Cos | Op::Tan) && o.args[0].category() == CalcCategory::Number {
        args[0] = args[0].to_degrees();
    }
    Some(evaluate_operator(&args, o.op))
}

/// `ComputeValueInCanonicalUnit` без раскладки: `None`, если нужна длина шрифта или области
/// просмотра.
fn known(n: &Node) -> Option<f64> {
    let o = match &n.kind {
        Kind::Literal(..) => return n.canonical_value(),
        Kind::ClampNone | Kind::Channel(_) | Kind::Anchor(_) | Kind::TreeCount(_) => return None,
        Kind::Op(o) => o,
    };
    let canonical = matches!(
        o.category,
        CalcCategory::Number
            | CalcCategory::Length
            | CalcCategory::Percent
            | CalcCategory::Angle
            | CalcCategory::Time
            | CalcCategory::Frequency
            | CalcCategory::Resolution
            | CalcCategory::Intermediate
    );
    if !canonical {
        return None;
    }
    let args = o.args.iter().map(known).collect::<Option<Vec<_>>>()?;
    Some(evaluate_operator(&args, o.op))
}

/// `CSSValueClampingUtils::ClampDouble`: NaN — ноль, бесконечность — предел `double`.
fn clamp_double(v: f64) -> f64 {
    if v.is_nan() { 0.0 } else { v.clamp(f64::MIN, f64::MAX) }
}

// --- Значение ---

/// `CSSMathFunctionValue`: дерево выражения и допустимый диапазон.
#[derive(Clone, PartialEq, Debug)]
pub struct Math {
    node: Node,
    range: ValueRange,
}

impl Math {
    /// В дереве есть ключевое слово канала относительного цвета или `anchor()`.
    pub(crate) fn is_opaque(&self) -> bool {
        fn walk(n: &Node) -> bool {
            match &n.kind {
                Kind::Channel(_) | Kind::Anchor(_) | Kind::TreeCount(_) => true,
                Kind::Op(o) => o.args.iter().any(walk),
                _ => false,
            }
        }
        walk(&self.node)
    }

    /// `Category()`.
    pub fn category(&self) -> CalcCategory {
        self.node.category()
    }

    pub fn range(&self) -> ValueRange {
        self.range
    }

    /// Литерал после упрощения (`calc(1px + 2px)` → 3px): значение и единица.
    pub fn literal(&self) -> Option<(f64, Unit)> {
        self.node.literal_value()
    }

    /// `CSSMathFunctionValue::CustomCSSText`.
    pub fn css_text(&self) -> String {
        let text = node_text(&self.node);
        let is_function = self.node.as_op().is_some_and(|o| o.op.is_math_function())
            || matches!(self.node.kind, Kind::Anchor(_) | Kind::TreeCount(_));
        if is_function {
            text
        } else if text.starts_with('(') {
            format!("calc{text}")
        } else {
            format!("calc({text})")
        }
    }

    /// Значение в канонических единицах (px, deg, s, Hz, dppx, число), ограниченное диапазоном
    /// (`ClampToPermittedRange`). `length(значение, единица)` — относительная длина в px;
    /// `percent` — база процента (`None` — проценты не разрешаются).
    pub fn evaluate(
        &self,
        length: &dyn Fn(f64, &str) -> Option<f64>,
        percent: Option<f64>,
    ) -> Option<f64> {
        let v = evaluate(&self.node, length, percent)?;
        Some(self.clamp_to_range(clamp_double(v)))
    }

    /// `GetValueIfKnown`: значение в канонических единицах, если оно не зависит от шрифта,
    /// области просмотра и базы процента.
    pub fn value_if_known(&self) -> Option<f64> {
        known(&self.node).map(|v| self.clamp_to_range(clamp_double(v)))
    }

    /// `MayHaveRelativeUnit`: в дереве есть процент или относительная длина.
    pub fn may_have_relative_unit(&self) -> bool {
        fn walk(n: &Node) -> bool {
            match &n.kind {
                Kind::Literal(_, u) => is_relative(*u),
                Kind::Op(o) => o.args.iter().any(walk),
                _ => false,
            }
        }
        walk(&self.node)
    }

    /// `ClampToPermittedRange`: NaN — ноль, затем граница диапазона.
    pub fn clamp_to_range(&self, v: f64) -> f64 {
        let v = if v.is_nan() { 0.0 } else { v };
        let round = |x: f64| (x + 0.5).floor();
        match self.range {
            ValueRange::All => v,
            ValueRange::NonNegative => v.max(0.0),
            ValueRange::Integer => round(v),
            ValueRange::NonNegativeInteger => round(v.max(0.0)),
            ValueRange::PositiveInteger => round(v.max(1.0)),
        }
    }
}

/// `PixelsAndPercent` (`platform/geometry/calculation_value.h`): линейная форма `px + %`.
/// Поля — `float`, как в Blink.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct PixelsAndPercent {
    pub pixels: f32,
    pub percent: f32,
    pub has_explicit_pixels: bool,
    pub has_explicit_percent: bool,
}

impl PixelsAndPercent {
    /// `CSSMathExpressionNode::Create(PixelsAndPercent)` в обёртке `CSSMathFunctionValue`:
    /// `calc(5%)`, `calc(10px)` или `calc(5% + 10px)` (отрицательные пиксели — `-`).
    pub fn css_text(&self) -> String {
        self.to_math(ValueRange::All).css_text()
    }

    /// `CalculationValue(PixelsAndPercent, range)` как `calc()` без разбора текста.
    pub fn to_math(&self, range: ValueRange) -> Math {
        let px = |v: f64| Node::literal(v, Unit::Length("px"));
        let pct = |v: f64| Node::literal(v, Unit::Percent);
        let (pixels, percent) = (f64::from(self.pixels), f64::from(self.percent));
        let node = if !self.has_explicit_pixels {
            pct(percent)
        } else if !self.has_explicit_percent {
            px(pixels)
        } else {
            let (op, pixels) = if pixels < 0.0 { (Op::Sub, -pixels) } else { (Op::Add, pixels) };
            arithmetic(pct(percent), px(pixels), op).expect("px и % складываются")
        };
        Math { node, range }
    }
}

/// Вид узла дерева (`CSSMathExpressionNode::GetType`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum MathNodeKind {
    /// `CSSMathExpressionNumericLiteral`: значение и единица (в канонической, если её можно
    /// получить без раскладки).
    Literal(f64, Unit),
    /// `none` в `clamp()` (`CSSMathExpressionKeywordLiteral`).
    ClampNone,
    /// `CSSMathExpressionOperation`.
    Operation(MathOperator),
}

/// `CSSMathOperator` (без `kDivide`: `a / b` хранится как `a * (1 / b)`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MathOperator {
    Add,
    Subtract,
    Multiply,
    Invert,
    Min,
    Max,
    Clamp,
    RoundNearest,
    RoundUp,
    RoundDown,
    RoundToZero,
    Mod,
    Rem,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Pow,
    Sqrt,
    Hypot,
    Log,
    Exp,
    Abs,
    Sign,
}

/// Узел дерева `Math` (`CSSMathExpressionNode`), только чтение.
#[derive(Clone, Copy, Debug)]
pub struct MathNode<'a>(&'a Node);

impl<'a> MathNode<'a> {
    pub fn kind(&self) -> MathNodeKind {
        match &self.0.kind {
            Kind::Literal(v, u) => MathNodeKind::Literal(*v, *u),
            Kind::ClampNone => MathNodeKind::ClampNone,
            // Недостижимо через `Value::Math`: выражения с ключевыми словами каналов и `anchor()` хранятся
            // текстом; `sibling-index()` и `sibling-count()` тут не различаются.
            Kind::Channel(_) | Kind::Anchor(_) | Kind::TreeCount(_) => MathNodeKind::ClampNone,
            Kind::Op(o) => MathNodeKind::Operation(match o.op {
                Op::Add => MathOperator::Add,
                Op::Sub => MathOperator::Subtract,
                Op::Mul | Op::Div => MathOperator::Multiply,
                Op::Invert => MathOperator::Invert,
                Op::Min => MathOperator::Min,
                Op::Max => MathOperator::Max,
                Op::Clamp => MathOperator::Clamp,
                Op::RoundNearest => MathOperator::RoundNearest,
                Op::RoundUp => MathOperator::RoundUp,
                Op::RoundDown => MathOperator::RoundDown,
                Op::RoundToZero => MathOperator::RoundToZero,
                Op::Mod => MathOperator::Mod,
                Op::Rem => MathOperator::Rem,
                Op::Sin => MathOperator::Sin,
                Op::Cos => MathOperator::Cos,
                Op::Tan => MathOperator::Tan,
                Op::Asin => MathOperator::Asin,
                Op::Acos => MathOperator::Acos,
                Op::Atan => MathOperator::Atan,
                Op::Atan2 => MathOperator::Atan2,
                Op::Pow => MathOperator::Pow,
                Op::Sqrt => MathOperator::Sqrt,
                Op::Hypot => MathOperator::Hypot,
                Op::Log => MathOperator::Log,
                Op::Exp => MathOperator::Exp,
                Op::Abs => MathOperator::Abs,
                Op::Sign => MathOperator::Sign,
            }),
        }
    }

    /// `Category()`.
    pub fn category(&self) -> CalcCategory {
        self.0.category()
    }

    /// `IsNestedCalc`.
    pub fn is_nested(&self) -> bool {
        self.0.nested
    }

    /// Операнды (`Operands()`); у литералов пусто.
    pub fn operands(&self) -> impl ExactSizeIterator<Item = MathNode<'a>> + 'a {
        let args: &'a [Node] = match &self.0.kind {
            Kind::Op(o) => &o.args,
            _ => &[],
        };
        args.iter().map(MathNode)
    }

    /// `CustomCSSText` узла.
    pub fn css_text(&self) -> String {
        node_text(self.0)
    }

    /// `ToPixelsAndPercent`: `None`, если выражение не сводится к `px + %`
    /// (`min()`, `max()`, деление на длину и прочее).
    pub fn to_pixels_and_percent(
        &self,
        length: &dyn Fn(f64, &str) -> Option<f64>,
        zoom: f32,
    ) -> Option<PixelsAndPercent> {
        pixels_and_percent(self.0, length, zoom)
    }
}

/// `ClampTo<float>`: за пределами `f32` — `±f32::MAX`; NaN — ноль.
fn clamp_f32(v: f64) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32 }
}

fn pixels_and_percent(
    n: &Node,
    length: &dyn Fn(f64, &str) -> Option<f64>,
    zoom: f32,
) -> Option<PixelsAndPercent> {
    let explicit_px = |pixels: f32| PixelsAndPercent {
        pixels,
        percent: 0.0,
        has_explicit_pixels: true,
        has_explicit_percent: false,
    };
    let o = match &n.kind {
        Kind::Literal(v, u) => {
            return match n.category() {
                CalcCategory::Length => {
                    let px = match *u {
                        Unit::Length(s) if is_relative(*u) => length(*v, s)?,
                        u => v * scale(u) * f64::from(zoom),
                    };
                    Some(explicit_px(clamp_f32(px)))
                }
                CalcCategory::Percent => Some(PixelsAndPercent {
                    pixels: 0.0,
                    percent: clamp_f32(*v),
                    has_explicit_pixels: false,
                    has_explicit_percent: true,
                }),
                CalcCategory::Number => {
                    Some(explicit_px(clamp_f32(clamp_double(*v)) * zoom))
                }
                CalcCategory::Angle => Some(explicit_px(clamp_f32(clamp_double(*v)))),
                _ => None,
            };
        }
        Kind::ClampNone | Kind::Channel(_) | Kind::Anchor(_) | Kind::TreeCount(_) => return None,
        Kind::Op(o) => o,
    };
    match o.op {
        Op::Add | Op::Sub => {
            let a = pixels_and_percent(&o.args[0], length, zoom)?;
            let b = pixels_and_percent(&o.args[1], length, zoom)?;
            let sign = if o.op == Op::Add { 1.0 } else { -1.0 };
            Some(PixelsAndPercent {
                pixels: a.pixels + sign * b.pixels,
                percent: a.percent + sign * b.percent,
                has_explicit_pixels: a.has_explicit_pixels || b.has_explicit_pixels,
                has_explicit_percent: a.has_explicit_percent || b.has_explicit_percent,
            })
        }
        Op::Mul => {
            // `GetNumericLiteralSide`: числовой литерал; первым проверяется левый.
            let is_number =
                |a: &Node| a.literal_value().is_some() && a.category() == CalcCategory::Number;
            let (number, other) = if is_number(&o.args[0]) {
                (&o.args[0], &o.args[1])
            } else if is_number(&o.args[1]) {
                (&o.args[1], &o.args[0])
            } else {
                return None;
            };
            let k = clamp_f32(number.literal_value()?.0);
            let mut r = pixels_and_percent(other, length, zoom)?;
            r.pixels *= k;
            r.percent *= k;
            Some(r)
        }
        _ => None,
    }
}

impl Math {
    /// Корень дерева.
    pub fn root(&self) -> MathNode<'_> {
        MathNode(&self.node)
    }

    /// `ToPixelsAndPercent` корня; `length` — относительные длины в px, `zoom` — масштаб
    /// (числа в `calc` считаются пикселями, как в Blink); абсолютные длины умножаются на `zoom`, `length` отдаёт уже масштабированные px.
    pub fn to_pixels_and_percent(
        &self,
        length: &dyn Fn(f64, &str) -> Option<f64>,
        zoom: f32,
    ) -> Option<PixelsAndPercent> {
        self.root().to_pixels_and_percent(length, zoom)
    }
}

/// Вход Typed OM (`cssom/css_math_*.cc`, `ToCalcExpressionNode`).
impl Math {
    /// Выражение `calc()` из числа Typed OM; `None` — типы несовместимы с `calc()`.
    pub(crate) fn from_numeric(n: &Numeric) -> Option<Math> {
        Some(Math { node: numeric_node(n)?, range: ValueRange::All })
    }

    /// Весь текст — тело `calc()` (`ParseMathFunction(kCalc, stream)`).
    pub(crate) fn parse_expression(text: &str) -> Option<Math> {
        let mut p = Parser::new(text);
        skip_ws(&mut p);
        let st = State { depth: 0, allow_clamp_none: false, allow_percent: true, channels: &[], anchors: 0 };
        let node = math_function("calc", &mut p, st)?;
        at_end(&mut p).then_some(Math { node, range: ValueRange::All })
    }

    /// `ResolvedUnitType` выражения — число.
    pub(crate) fn resolves_to_number(&self) -> bool {
        self.node.resolved_unit().is_some_and(|u| simpl(u) == Unit::Number)
    }

    /// Значение вне диапазона свойства: `calc()` вокруг литерала (`SetIsNestedCalc`).
    pub(crate) fn wrapped(mut self, range: ValueRange) -> Math {
        self.node.nested = true;
        self.range = range;
        self
    }

    pub(crate) fn with_range(mut self, range: ValueRange) -> Math {
        self.range = range;
        self
    }
}

fn numeric_node(n: &Numeric) -> Option<Node> {
    let chain = |parts: &[Numeric], op: Op| {
        let mut parts = parts.iter();
        let first = numeric_node(parts.next()?)?;
        parts.try_fold(first, |acc, part| arithmetic(acc, numeric_node(part)?, op))
    };
    let compare = |parts: &[Numeric], op: Op| {
        comparison(parts.iter().map(numeric_node).collect::<Option<Vec<_>>>()?, op)
    };
    match n {
        Numeric::Unit(v, u) => Some(Node::literal(*v, *u)),
        Numeric::Sum(parts) => chain(parts, Op::Add),
        Numeric::Product(parts) => chain(parts, Op::Mul),
        Numeric::Negate(v) => simplified(Node::literal(-1.0, Unit::Number), numeric_node(v)?, Op::Mul),
        Numeric::Invert(v) => arithmetic(Node::literal(1.0, Unit::Number), numeric_node(v)?, Op::Div),
        Numeric::Min(parts) => compare(parts, Op::Min),
        Numeric::Max(parts) => compare(parts, Op::Max),
        Numeric::Clamp(parts) => compare(&parts[..], Op::Clamp),
    }
}

/// `MathFunctionParser`: функция-токен верхнего уровня (`calc()`, `min()`, …) с допустимой
/// категорией; иначе разбор откатывается.
pub(crate) fn parse(
    p: &mut Parser,
    allow_percent: bool,
    range: ValueRange,
    accept: &dyn Fn(CalcCategory) -> bool,
) -> Option<Math> {
    parse_with_channels(p, allow_percent, range, accept, &[])
}

/// То же с ключевыми словами каналов относительного цвета (`color_channel_map`).
pub(crate) fn parse_with_channels(
    p: &mut Parser,
    allow_percent: bool,
    range: ValueRange,
    accept: &dyn Fn(CalcCategory) -> bool,
    channels: &'static [&'static str],
) -> Option<Math> {
    parse_full(p, allow_percent, range, accept, channels, 0)
}

pub(crate) const ANCHOR: u8 = 1;
pub(crate) const ANCHOR_SIZE: u8 = 2;
/// Разрешить `sibling-index()`/`sibling-count()`: пока `style` их не разрешает, только в `steps()`.
pub(crate) const TREE_COUNT: u8 = 4;

/// Полный вход: каналы цвета и разрешённые запросы якоря.
pub(crate) fn parse_full(
    p: &mut Parser,
    allow_percent: bool,
    range: ValueRange,
    accept: &dyn Fn(CalcCategory) -> bool,
    channels: &'static [&'static str],
    anchors: u8,
) -> Option<Math> {
    p.try_parse(|p| {
        let name = match p.next().map_err(|_| ())? {
            Token::Function(name) => name.to_string(),
            _ => return Err(()),
        };
        let st = State { depth: 0, allow_clamp_none: false, allow_percent, channels, anchors };
        let node = p
            .parse_nested_block(|p| {
                skip_ws(p);
                if let Some(node) = tree_count(&name, p, st) {
                    return Ok(node);
                }
                if let Some(kind) = anchor_kind(&name, st) {
                    return anchor_query(kind, p, st).ok_or_else(|| ParseError::<()>::custom(()));
                }
                math_function(&name, p, st).ok_or_else(|| ParseError::<()>::custom(()))
            })
            .map_err(|_| ())?;
        let math = Math { node, range };
        if accept(math.category()) { Ok(math) } else { Err(()) }
    })
    .ok()
}
