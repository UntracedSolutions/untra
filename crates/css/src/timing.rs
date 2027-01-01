// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78:
//   third_party/blink/renderer/platform/animation/timing_function.cc (ToString, Preset)
//   third_party/blink/renderer/core/css/css_timing_function_value.cc (CustomCSSText)
//   third_party/blink/renderer/core/css/resolver/css_to_style_map.cc (MapAnimationTimingFunction)
//   third_party/blink/renderer/core/animation/animation_input_helpers.cc (ParseTimingFunction)
//   ui/gfx/animation/keyframe/timing_function.cc (CreatePreset, IsTrivial)

//! Функции времени (`<easing-function>`): `linear`, `linear(…)`, `ease*`, `cubic-bezier()`,
//! `steps()`, `step-start`, `step-end`. Тип — `TimingFunction` Blink (`platform/animation`),
//! разбор — `ConsumeAnimationTimingFunction`, строка — `TimingFunction::ToString`
//! (Web Animations: `getTiming().easing`).

use std::fmt;

use crate::keywords::ValueId as K;
use crate::parse::{Context, parse_timing_function_list};
use crate::value::{Sep, Unit, Value};

/// `StepsTimingFunction::StepPosition`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepPosition {
    Start,
    End,
    JumpBoth,
    JumpEnd,
    JumpNone,
    JumpStart,
}

/// `CubicBezierTimingFunction::EaseType`: `Custom` — `cubic-bezier()`, прочие — ключевые слова.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EaseType {
    Ease,
    EaseIn,
    EaseOut,
    EaseInOut,
    Custom,
}

/// `gfx::LinearEasingPoint`: `input` в процентах (0–100), `output` — число.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearPoint {
    pub input: f64,
    pub output: f64,
}

/// `blink::TimingFunction`. Равенство — как `operator==` Blink: кубическая кривая — по типу
/// (ключевое слово не равно `cubic-bezier()` с теми же числами), ступени — по числу и позиции.
#[derive(Clone, Debug)]
pub enum TimingFunction {
    /// `LinearTimingFunction`: пустой список точек — ключевое слово `linear` («тривиальная»).
    Linear(Vec<LinearPoint>),
    /// `CubicBezierTimingFunction`; у ключевых слов координаты — значения `CreatePreset`.
    CubicBezier {
        ease: EaseType,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
    },
    /// `StepsTimingFunction`.
    Steps { steps: i32, position: StepPosition },
}

impl PartialEq for TimingFunction {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (TimingFunction::Linear(a), TimingFunction::Linear(b)) => a == b,
            (
                TimingFunction::CubicBezier { ease: ea, x1, y1, x2, y2 },
                TimingFunction::CubicBezier { ease: eb, x1: p1, y1: q1, x2: p2, y2: q2 },
            ) => {
                if *ea == EaseType::Custom && *eb == EaseType::Custom {
                    x1 == p1 && y1 == q1 && x2 == p2 && y2 == q2
                } else {
                    ea == eb
                }
            }
            (
                TimingFunction::Steps { steps: a, position: pa },
                TimingFunction::Steps { steps: b, position: pb },
            ) => a == b && pa == pb,
            _ => false,
        }
    }
}

impl TimingFunction {
    /// `LinearTimingFunction::Shared()`.
    pub fn linear() -> Self {
        TimingFunction::Linear(Vec::new())
    }

    /// `CubicBezierTimingFunction::Preset`.
    pub fn preset(ease: EaseType) -> Self {
        let (x1, y1, x2, y2) = match ease {
            EaseType::Ease => (0.25, 0.1, 0.25, 1.0),
            EaseType::EaseIn => (0.42, 0.0, 1.0, 1.0),
            EaseType::EaseOut => (0.0, 0.0, 0.58, 1.0),
            EaseType::EaseInOut => (0.42, 0.0, 0.58, 1.0),
            EaseType::Custom => (0.0, 0.0, 1.0, 1.0),
        };
        TimingFunction::CubicBezier { ease, x1, y1, x2, y2 }
    }

    /// Начальное значение `animation-timing-function` и `transition-timing-function`
    /// (`CSSTimingData::InitialTimingFunction`): `ease`.
    pub fn initial() -> Self {
        Self::preset(EaseType::Ease)
    }

    /// `StepsTimingFunction::Preset(START)` (`step-start`).
    pub fn step_start() -> Self {
        TimingFunction::Steps { steps: 1, position: StepPosition::Start }
    }

    /// `StepsTimingFunction::Preset(END)` (`step-end`).
    pub fn step_end() -> Self {
        TimingFunction::Steps { steps: 1, position: StepPosition::End }
    }

    /// `AnimationInputHelpers::ParseTimingFunction` без исключений: строка `easing` должна быть
    /// ровно одним значением `transition-timing-function`; пустая строка, список, CSS-wide
    /// слово, `var()` и неверное значение — `None` (там `TypeError`).
    pub fn parse_easing(text: &str, ctx: &Context) -> Option<TimingFunction> {
        if text.is_empty() {
            return None;
        }
        let mut list = parse_timing_function_list(text, ctx)?;
        if list.len() != 1 {
            return None;
        }
        list.pop().map(|(_, typed)| typed)
    }

    /// `CSSToStyleMap::MapAnimationTimingFunction` по значению одного элемента списка
    /// `animation-timing-function` (форма, которую даёт разбор объявления). Позиция `jump-end`
    /// в значении объявления неотличима от `end` (CSSOM печатает обе как `steps(n)`), поэтому
    /// здесь это `End`; `jump-none` с n < 2 — 2.
    pub fn from_value(v: &Value) -> Option<TimingFunction> {
        match v {
            Value::Ident(K::Linear) => Some(Self::linear()),
            Value::Ident(K::Ease) => Some(Self::preset(EaseType::Ease)),
            Value::Ident(K::EaseIn) => Some(Self::preset(EaseType::EaseIn)),
            Value::Ident(K::EaseOut) => Some(Self::preset(EaseType::EaseOut)),
            Value::Ident(K::EaseInOut) => Some(Self::preset(EaseType::EaseInOut)),
            Value::Ident(K::StepStart) => Some(Self::step_start()),
            Value::Ident(K::StepEnd) => Some(Self::step_end()),
            Value::Function(K::Linear, stops) => {
                let mut points = Vec::with_capacity(stops.len());
                for s in stops {
                    let Value::List(Sep::Space, xs) = s else { return None };
                    let [Value::Numeric(output, _), Value::Numeric(input, _)] = xs.as_slice() else {
                        return None;
                    };
                    points.push(LinearPoint { input: *input, output: *output });
                }
                Some(TimingFunction::Linear(points))
            }
            Value::Function(K::CubicBezier, args) => {
                let n: Vec<f64> = args
                    .iter()
                    .filter_map(|a| match a {
                        Value::Numeric(x, _) => Some(*x),
                        _ => None,
                    })
                    .collect();
                let [x1, y1, x2, y2] = n.as_slice() else { return None };
                Some(TimingFunction::CubicBezier { ease: EaseType::Custom, x1: *x1, y1: *y1, x2: *x2, y2: *y2 })
            }
            Value::Function(K::Steps, args) => {
                let steps = steps_count(args.first()?)?;
                let position = match args.get(1) {
                    None => StepPosition::End,
                    Some(Value::Ident(id)) => position_of(*id)?,
                    Some(_) => return None,
                };
                Some(Self::steps(steps, position))
            }
            _ => None,
        }
    }

    /// `MapAnimationTimingFunction` для `steps()`: `jump-none` с n < 2 — 2.
    pub(crate) fn steps(steps: i32, position: StepPosition) -> Self {
        let steps = if position == StepPosition::JumpNone { steps.max(2) } else { steps };
        TimingFunction::Steps { steps, position }
    }

    /// Значение объявления для функции (`CSSValue`): `linear`, `ease*`, `step-start`/`step-end`
    /// — ключевые слова; ступени `(1, start)` и `(1, end)` остаются `steps()`, как у значения,
    /// набранного вручную.
    pub fn to_value(&self) -> Value {
        match self {
            TimingFunction::Linear(p) if p.is_empty() => Value::Ident(K::Linear),
            TimingFunction::Linear(p) => Value::Function(
                K::Linear,
                p.iter()
                    .map(|p| {
                        Value::List(
                            Sep::Space,
                            vec![Value::Numeric(p.output, Unit::Number), Value::Numeric(p.input, Unit::Percent)],
                        )
                    })
                    .collect(),
            ),
            TimingFunction::CubicBezier { ease: EaseType::Ease, .. } => Value::Ident(K::Ease),
            TimingFunction::CubicBezier { ease: EaseType::EaseIn, .. } => Value::Ident(K::EaseIn),
            TimingFunction::CubicBezier { ease: EaseType::EaseOut, .. } => Value::Ident(K::EaseOut),
            TimingFunction::CubicBezier { ease: EaseType::EaseInOut, .. } => Value::Ident(K::EaseInOut),
            TimingFunction::CubicBezier { x1, y1, x2, y2, .. } => Value::Function(
                K::CubicBezier,
                [x1, y1, x2, y2].iter().map(|x| Value::Numeric(**x, Unit::Number)).collect(),
            ),
            TimingFunction::Steps { steps, position } => {
                steps_value(Value::Numeric(f64::from(*steps), Unit::Integer), *position)
            }
        }
    }
}

fn position_of(id: K) -> Option<StepPosition> {
    Some(match id {
        K::Start => StepPosition::Start,
        K::End => StepPosition::End,
        K::JumpBoth => StepPosition::JumpBoth,
        K::JumpEnd => StepPosition::JumpEnd,
        K::JumpNone => StepPosition::JumpNone,
        K::JumpStart => StepPosition::JumpStart,
        _ => return None,
    })
}

/// `NumberOfSteps()->ComputeInteger`: литерал или `calc()`; известное без элемента значение
/// берётся как есть, `em`/`rem` — от 16px, зависящее от элемента (`sibling-index()`) — минимум 1.
pub(crate) fn steps_count(v: &Value) -> Option<i32> {
    let n = match v {
        Value::Numeric(n, _) => n.round(),
        Value::Math(m) => m
            .value_if_known()
            .or_else(|| {
                m.evaluate(
                    &|n, u| matches!(u.to_ascii_lowercase().as_str(), "em" | "rem").then_some(n * 16.0),
                    None,
                )
            })
            .unwrap_or(1.0),
        _ => return None,
    };
    Some(n.clamp(1.0, f64::from(i32::MAX)) as i32)
}

/// `CSSStepsTimingFunctionValue` как значение: позиция `end`/`jump-end` не печатается
/// (`CustomCSSText`), поэтому в значении её нет.
pub(crate) fn steps_value(steps: Value, position: StepPosition) -> Value {
    let mut args = vec![steps];
    let pos = match position {
        StepPosition::Start => Some(K::Start),
        StepPosition::JumpBoth => Some(K::JumpBoth),
        StepPosition::JumpNone => Some(K::JumpNone),
        StepPosition::JumpStart => Some(K::JumpStart),
        StepPosition::End | StepPosition::JumpEnd => None,
    };
    args.extend(pos.map(Value::Ident));
    Value::Function(K::Steps, args)
}

/// `TimingFunction::ToString` (Web Animations: `easing`, `getComputedTiming().easing`).
impl fmt::Display for TimingFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TimingFunction::Linear(points) if points.is_empty() => f.write_str("linear"),
            TimingFunction::Linear(points) => {
                f.write_str("linear(")?;
                for (i, p) in points.iter().enumerate() {
                    if i != 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{} {}%", es_number(p.output), es_number(p.input))?;
                }
                f.write_str(")")
            }
            TimingFunction::CubicBezier { ease, x1, y1, x2, y2 } => match ease {
                EaseType::Ease => f.write_str("ease"),
                EaseType::EaseIn => f.write_str("ease-in"),
                EaseType::EaseOut => f.write_str("ease-out"),
                EaseType::EaseInOut => f.write_str("ease-in-out"),
                EaseType::Custom => write!(
                    f,
                    "cubic-bezier({}, {}, {}, {})",
                    es_number(*x1),
                    es_number(*y1),
                    es_number(*x2),
                    es_number(*y2)
                ),
            },
            TimingFunction::Steps { steps, position } => {
                let pos = match position {
                    StepPosition::Start => Some("start"),
                    StepPosition::JumpBoth => Some("jump-both"),
                    StepPosition::JumpNone => Some("jump-none"),
                    StepPosition::JumpStart => Some("jump-start"),
                    StepPosition::End | StepPosition::JumpEnd => None,
                };
                match pos {
                    Some(p) => write!(f, "steps({steps}, {p})"),
                    None => write!(f, "steps({steps})"),
                }
            }
        }
    }
}

/// `String::NumberToStringEcmaScript`: `Number::toString` ECMAScript (кратчайшая запись,
/// показатель при порядке вне [-7, 21)).
pub(crate) fn es_number(v: f64) -> String {
    if v.is_nan() {
        return "NaN".into();
    }
    if v == 0.0 {
        return "0".into();
    }
    if v.is_infinite() {
        return if v < 0.0 { "-Infinity" } else { "Infinity" }.into();
    }
    let sign = if v < 0.0 { "-" } else { "" };
    let sci = format!("{:e}", v.abs());
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i32;
    // `n`: десятичная точка стоит после n-й цифры.
    let n = exp.parse::<i32>().unwrap_or(0) + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let es = format!("e{}{}", if e < 0 { '-' } else { '+' }, e.abs());
        if k == 1 {
            format!("{digits}{es}")
        } else {
            format!("{}.{}{es}", &digits[..1], &digits[1..])
        }
    };
    format!("{sign}{body}")
}

/// Результат разбора одного значения `<easing-function>`: значение объявления и функция
/// времени (`MapAnimationTimingFunction`) без потерь (`end` и `jump-end` в значении неотличимы).
pub(crate) type Consumed = (Value, TimingFunction);
