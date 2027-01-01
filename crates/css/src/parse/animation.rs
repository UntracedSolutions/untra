// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/):
//   properties/css_parsing_utils.cc (ConsumeAnimationTimingFunction, ConsumeLinear,
//     ConsumeLinearStop, ConsumeSteps, ConsumeCubicBezier, ConsumeTimelineRangeName,
//     ConsumeTimelineRangeNameAndPercent)
//   parser/css_parser_impl.cc (ConsumeKeyframeKeyList)
//   properties/longhands/longhands_custom.cc (ParseSingleValue: AnimationTimingFunction,
//     TransitionTimingFunction, AnimationComposition)

//! Грамматики анимаций: `<easing-function>`, ключи кадров `@keyframes`, `animation-composition`.

use cssparser::{ParseError, Token};

use super::{Bound, Context, P, R, exact, ident_in, number, percent, positive_integer_with, with_start};
use crate::calc;
use crate::keywords::ValueId as K;
use crate::keyframes::{KeyframeOffset, RangeName};
use crate::timing::{Consumed, StepPosition, TimingFunction, steps_count, steps_value};
use crate::value::{Sep, Unit, Value};

fn fail() -> ParseError<()> {
    ParseError::custom(())
}

/// Известное без контекста значение числа или процента (`GetValueIfKnown`).
fn known(v: &Value) -> Option<f64> {
    match v {
        Value::Numeric(x, _) => Some(*x),
        Value::Math(m) => m.value_if_known(),
        _ => None,
    }
}

/// `ConsumeCommaIncludingWhitespace`.
fn comma(p: &mut P) -> bool {
    p.try_parse(|p| p.expect_comma()).is_ok()
}

fn at_comma(p: &mut P) -> bool {
    let state = p.state();
    let r = matches!(p.next(), Ok(Token::Comma));
    p.reset(&state);
    r
}

/// `ConsumeAnimationTimingFunction`.
pub(super) fn timing_function(p: &mut P, ctx: &Context) -> R<Consumed> {
    p.try_parse(|p| {
        p.skip_whitespace();
        let tok = p.next().map_err(|_| ())?.clone();
        match tok {
            Token::Ident(name) => {
                let id = K::from_name(&name).ok_or(())?;
                let f = match id {
                    K::Linear => TimingFunction::linear(),
                    K::Ease | K::EaseIn | K::EaseOut | K::EaseInOut => {
                        TimingFunction::from_value(&Value::Ident(id)).ok_or(())?
                    }
                    K::StepStart => TimingFunction::step_start(),
                    K::StepEnd => TimingFunction::step_end(),
                    _ => return Err(()),
                };
                Ok((Value::Ident(id), f))
            }
            Token::Function(name) if name.eq_ignore_ascii_case("linear") => {
                p.parse_nested_block(|p| linear(p, ctx).ok_or_else(fail)).map_err(|_: ParseError<()>| ())
            }
            Token::Function(name) if name.eq_ignore_ascii_case("steps") => {
                p.parse_nested_block(|p| steps(p, ctx).ok_or_else(fail)).map_err(|_: ParseError<()>| ())
            }
            Token::Function(name) if name.eq_ignore_ascii_case("cubic-bezier") => p
                .parse_nested_block(|p| cubic_bezier(p, ctx).ok_or_else(fail))
                .map_err(|_: ParseError<()>| ()),
            _ => Err(()),
        }
    })
    .ok()
}

/// `ConsumeCommaSeparatedList(ConsumeAnimationTimingFunction)`: весь вход — список.
pub(crate) fn timing_function_list_text(text: &str, ctx: &Context) -> R<Vec<Consumed>> {
    let mut p = cssparser::Parser::new(text);
    let list = timing_function_list(&mut p, ctx)?;
    p.is_exhausted().then_some(list)
}

fn timing_function_list(p: &mut P, ctx: &Context) -> R<Vec<Consumed>> {
    let mut out = vec![timing_function(p, ctx)?];
    while comma(p) {
        out.push(timing_function(p, ctx)?);
    }
    Some(out)
}

/// Значение `animation-timing-function` / `transition-timing-function`: список
/// (`CSSValueList`) значений функций.
pub(super) fn timing_function_value(p: &mut P, ctx: &Context) -> R<Value> {
    let list = timing_function_list(p, ctx)?;
    Some(Value::List(Sep::Comma, list.into_iter().map(|(v, _)| v).collect()))
}

/// `AnimationComposition::ParseSingleValue`: `<single-animation-composition>#`.
pub(super) fn composition_value(p: &mut P, ctx: &Context) -> R<Value> {
    let one = |p: &mut P| ident_in(p, ctx, &[K::Replace, K::Add, K::Accumulate]).map(Value::Ident);
    let mut out = vec![one(p)?];
    while comma(p) {
        out.push(one(p)?);
    }
    Some(Value::List(Sep::Comma, out))
}

/// `linear-stop`: число и до двух процентов в любом порядке (`ConsumeLinearStop`).
struct Stop {
    number: f64,
    a: Option<f64>,
    b: Option<f64>,
}

fn linear_stop(p: &mut P) -> Option<Stop> {
    let mut num: Option<f64> = None;
    let mut a: Option<f64> = None;
    let mut b: Option<f64> = None;
    while !p.is_exhausted() {
        if at_comma(p) {
            break;
        }
        let value = number(p, Bound::All);
        if let Some(v) = &value
            && num.is_none()
            && matches!(v, Value::Numeric(_, Unit::Number) | Value::Math(_))
        {
            num = Some(known(v)?);
            continue;
        }
        let value = percent(p, Bound::All);
        if let Some(v) = &value
            && a.is_none()
            && is_percent(v)
        {
            a = Some(known(v)?);
            if let Some(v2) = percent(p, Bound::All)
                && is_percent(&v2)
            {
                b = Some(known(&v2)?);
            }
            continue;
        }
        return None;
    }
    Some(Stop { number: num?, a, b })
}

fn is_percent(v: &Value) -> bool {
    matches!(v, Value::Numeric(_, Unit::Percent) | Value::Math(_))
}

/// `ConsumeLinear`: точки по CSS Easing 2 §linear-easing-function-parsing.
fn linear(p: &mut P, _ctx: &Context) -> R<Consumed> {
    use crate::timing::LinearPoint;
    p.skip_whitespace();
    let mut stops = Vec::new();
    loop {
        stops.push(linear_stop(p)?);
        if !comma(p) {
            break;
        }
    }
    if !p.is_exhausted() || stops.len() < 2 {
        return None;
    }
    let mut points: Vec<LinearPoint> = Vec::new();
    let mut largest = f64::MIN;
    let last = stops.len() - 1;
    for (i, s) in stops.iter().enumerate() {
        let mut point = LinearPoint { input: f64::NAN, output: s.number };
        if let Some(a) = s.a {
            point.input = a.max(largest);
            largest = point.input;
            points.push(point);
            if let Some(b) = s.b {
                let input = b.max(largest);
                points.push(LinearPoint { input, output: s.number });
                largest = input;
            }
        } else {
            if i == 0 {
                point.input = 0.0;
                largest = 0.0;
            } else if i == last {
                point.input = largest.max(100.0);
            }
            points.push(point);
        }
    }
    // Пробелы во входах — линейная интерполяция между ближайшими заданными.
    let mut upper = 0usize;
    for i in 1..points.len() {
        if points[i].input.is_nan() {
            if i > upper {
                upper = (i + 1..points.len()).find(|&j| !points[j].input.is_nan()).unwrap_or(points.len());
            }
            let hi = points.get(upper).map_or(f64::NAN, |q| q.input);
            let lo = points[i - 1].input;
            points[i].input = lo + (hi - lo) / (upper - (i - 1)) as f64;
        }
    }
    let value = Value::Function(
        K::Linear,
        points
            .iter()
            .map(|q| {
                Value::List(
                    Sep::Space,
                    vec![Value::Numeric(q.output, Unit::Number), Value::Numeric(q.input, Unit::Percent)],
                )
            })
            .collect(),
    );
    Some((value, TimingFunction::Linear(points)))
}

/// `ConsumeSteps`.
fn steps(p: &mut P, ctx: &Context) -> R<Consumed> {
    p.skip_whitespace();
    let n = positive_integer_with(p, calc::TREE_COUNT)?;
    let mut position = StepPosition::End;
    if comma(p) {
        let id = ident_in(
            p,
            ctx,
            &[K::Start, K::End, K::JumpBoth, K::JumpEnd, K::JumpNone, K::JumpStart],
        )?;
        position = match id {
            K::Start => StepPosition::Start,
            K::End => StepPosition::End,
            K::JumpBoth => StepPosition::JumpBoth,
            K::JumpEnd => StepPosition::JumpEnd,
            K::JumpNone => StepPosition::JumpNone,
            _ => StepPosition::JumpStart,
        };
    }
    if !p.is_exhausted() {
        return None;
    }
    if position == StepPosition::JumpNone && known(&n).is_some_and(|k| k < 2.0) {
        return None;
    }
    let steps = steps_count(&n)?;
    Some((steps_value(n, position), TimingFunction::steps(steps, position)))
}

/// `ConsumeCubicBezier`: x1 и x2 в [0, 1].
fn cubic_bezier(p: &mut P, _ctx: &Context) -> R<Consumed> {
    p.skip_whitespace();
    let mut a = [0.0f64; 4];
    for (i, slot) in a.iter_mut().enumerate() {
        let v = number(p, Bound::All)?;
        let ok = if i < 3 { comma(p) } else { p.is_exhausted() };
        if !ok {
            return None;
        }
        *slot = known(&v)?;
    }
    if a[0] < 0.0 || a[0] > 1.0 || a[2] < 0.0 || a[2] > 1.0 {
        return None;
    }
    let value = Value::Function(K::CubicBezier, a.iter().map(|x| Value::Numeric(*x, Unit::Number)).collect());
    Some((
        value,
        TimingFunction::CubicBezier {
            ease: crate::timing::EaseType::Custom,
            x1: a[0],
            y1: a[1],
            x2: a[2],
            y2: a[3],
        },
    ))
}

/// `ConsumeTimelineRangeName` (`ScrollTimelineNamedRangeScroll` — стабильный признак).
pub(super) fn range_name(p: &mut P) -> R<RangeName> {
    p.try_parse(|p| {
        let s = p.expect_ident().map_err(|_| ())?;
        RangeName::from_name(s).ok_or(())
    })
    .ok()
}

/// `ConsumeKeyframeKeyList` на всём входе потока `p` (до конца). `None` — список недопустим.
pub(crate) fn keyframe_key_list(p: &mut P) -> R<Vec<KeyframeOffset>> {
    let mut out = Vec::new();
    loop {
        p.skip_whitespace();
        let state = p.state();
        let start = p.position();
        match p.next().ok()?.clone() {
            Token::Percentage { unit_value, .. } => {
                let v = exact(p, start, unit_value, 100.0);
                if !(0.0..=100.0).contains(&v) {
                    return None;
                }
                out.push(KeyframeOffset { range: None, offset: v / 100.0 });
            }
            Token::Ident(name) if name.eq_ignore_ascii_case("from") => {
                out.push(KeyframeOffset { range: None, offset: 0.0 });
            }
            Token::Ident(name) if name.eq_ignore_ascii_case("to") => {
                out.push(KeyframeOffset { range: None, offset: 1.0 });
            }
            Token::Ident(_) => {
                p.reset(&state);
                let name = range_name(p)?;
                // `ConsumePercent(kAll)`, результат обязан быть литералом.
                let v = with_start(p, |p, start| match *p.next().map_err(|_| ())? {
                    Token::Percentage { unit_value, .. } => Ok(exact(p, start, unit_value, 100.0)),
                    _ => Err(()),
                })
                .ok()?;
                out.push(KeyframeOffset { range: Some(name), offset: v / 100.0 });
            }
            _ => return None,
        }
        p.skip_whitespace();
        if !comma(p) {
            return Some(out);
        }
    }
}
