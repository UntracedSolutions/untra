// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/):
//   properties/css_parsing_utils.cc (ConsumeTime, ConsumeAnimationName, ConsumeAnimationDuration,
//     ConsumeAnimationDelay, ConsumeAnimationIterationCount, ConsumeAnimationTimeline,
//     ConsumeScrollFunction, ConsumeViewFunction, ConsumeAnimationRange, ConsumeAnimationShorthand,
//     ConsumeTransitionProperty, ConsumeTransitionBehavior, IsValidPropertyList,
//     GetImpliedRangeEnd)
//   properties/shorthands/shorthands_custom.cc (Animation, AnimationRange, Transition::ParseShorthand)
//   style_property_serializer.cc (GetLayeredShorthandValue, AnimationRangeShorthandValue)

//! Свойства `animation-*`, `transition-*` и сокращённые `animation`, `animation-range`,
//! `transition`.

use cssparser::Token;

use super::{
    Bound, Context, P, Parsed, R, animation, custom_ident, exact, ident_in, length_percent, math,
    number, with_start,
};
use crate::PropertyId as Id;
use crate::calc::CalcCategory;
use crate::keyframes::RangeName;
use crate::keywords::ValueId as K;
use crate::value::{Sep, Unit, Value};

/// Свойства, которые разбирает этот модуль.
pub(super) fn handles(prop: Id) -> bool {
    matches!(
        prop,
        Id::AnimationTimingFunction
            | Id::TransitionTimingFunction
            | Id::AnimationComposition
            | Id::AnimationDelay
            | Id::AnimationDirection
            | Id::AnimationDuration
            | Id::AnimationFillMode
            | Id::AnimationIterationCount
            | Id::AnimationName
            | Id::AnimationPlayState
            | Id::AnimationRangeStart
            | Id::AnimationRangeEnd
            | Id::AnimationTimeline
            | Id::TransitionBehavior
            | Id::TransitionDelay
            | Id::TransitionDuration
            | Id::TransitionProperty
            | Id::Animation
            | Id::AnimationRange
            | Id::Transition
    )
}

pub(super) fn parse(prop: Id, p: &mut P, ctx: &Context) -> R<Parsed> {
    match prop {
        Id::Animation => animation_shorthand(prop, p, ctx),
        Id::Transition => transition_shorthand(prop, p, ctx),
        Id::AnimationRange => {
            range_shorthand(prop.longhands(), p, |p, percent| range(p, ctx, percent), K::Normal)
        }
        _ => longhand(prop, p, ctx).map(|v| vec![(prop, v)]),
    }
}

pub(super) fn comma(p: &mut P) -> bool {
    p.try_parse(|p| p.expect_comma()).is_ok()
}

fn at_comma(p: &mut P) -> bool {
    let state = p.state();
    let r = matches!(p.next(), Ok(Token::Comma));
    p.reset(&state);
    r
}

/// `ConsumeCommaSeparatedList`.
pub(super) fn comma_list(p: &mut P, mut f: impl FnMut(&mut P) -> R<Value>) -> R<Value> {
    let mut out = vec![f(p)?];
    while comma(p) {
        out.push(f(p)?);
    }
    Some(Value::List(Sep::Comma, out))
}

fn longhand(prop: Id, p: &mut P, ctx: &Context) -> R<Value> {
    match prop {
        Id::AnimationTimingFunction | Id::TransitionTimingFunction => {
            animation::timing_function_value(p, ctx)
        }
        Id::AnimationComposition => animation::composition_value(p, ctx),
        Id::AnimationDelay => comma_list(p, |p| time(p, Bound::All)),
        Id::AnimationDuration => comma_list(p, |p| animation_duration(p, ctx)),
        Id::TransitionDelay => comma_list(p, |p| time(p, Bound::All)),
        Id::TransitionDuration => comma_list(p, |p| time(p, Bound::NonNegative)),
        Id::AnimationDirection => comma_list(p, |p| direction(p, ctx)),
        Id::AnimationFillMode => comma_list(p, |p| fill_mode(p, ctx)),
        Id::AnimationPlayState => comma_list(p, |p| play_state(p, ctx)),
        Id::AnimationIterationCount => comma_list(p, |p| iteration_count(p, ctx)),
        Id::AnimationName => comma_list(p, |p| animation_name(p, ctx)),
        Id::AnimationTimeline => comma_list(p, |p| timeline(p, ctx)),
        Id::AnimationRangeStart => comma_list(p, |p| range(p, ctx, 0.0)),
        Id::AnimationRangeEnd => comma_list(p, |p| range(p, ctx, 100.0)),
        Id::TransitionBehavior => comma_list(p, |p| transition_behavior(p, ctx)),
        Id::TransitionProperty => {
            let list = comma_list(p, |p| transition_property(p, ctx))?;
            valid_property_list(&list).then_some(list)
        }
        _ => None,
    }
}

/// `ConsumeTime`.
pub(super) fn time(p: &mut P, range: Bound) -> R<Value> {
    with_start(p, |p, start| match *p.next().map_err(|_| ())? {
        Token::Dimension { value, ref unit, .. } => match Unit::from_dimension(unit) {
            Some(u @ Unit::Time(_)) if range == Bound::All || value >= 0.0 => {
                Ok(Value::Numeric(exact(p, start, value, 1.0), u))
            }
            _ => Err(()),
        },
        _ => Err(()),
    })
    .ok()
    .or_else(|| math(p, false, range.range(), &[CalcCategory::Time]))
}

fn animation_duration(p: &mut P, ctx: &Context) -> R<Value> {
    ident_in(p, ctx, &[K::Auto]).map(Value::Ident).or_else(|| time(p, Bound::NonNegative))
}

fn direction(p: &mut P, ctx: &Context) -> R<Value> {
    ident_in(p, ctx, &[K::Normal, K::Alternate, K::Reverse, K::AlternateReverse]).map(Value::Ident)
}

fn fill_mode(p: &mut P, ctx: &Context) -> R<Value> {
    ident_in(p, ctx, &[K::None, K::Forwards, K::Backwards, K::Both]).map(Value::Ident)
}

fn play_state(p: &mut P, ctx: &Context) -> R<Value> {
    ident_in(p, ctx, &[K::Running, K::Paused]).map(Value::Ident)
}

fn iteration_count(p: &mut P, ctx: &Context) -> R<Value> {
    ident_in(p, ctx, &[K::Infinite]).map(Value::Ident).or_else(|| number(p, Bound::NonNegative))
}

fn transition_behavior(p: &mut P, ctx: &Context) -> R<Value> {
    ident_in(p, ctx, &[K::Normal, K::AllowDiscrete]).map(Value::Ident)
}

/// `ConsumeAnimationName`: строка допустима, как у устаревшего синтаксиса.
fn animation_name(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(id) = ident_in(p, ctx, &[K::None]) {
        return Some(Value::Ident(id));
    }
    let s = p.try_parse(|p| p.expect_string().map(|s| s.to_string()).map_err(|_| ())).ok();
    if let Some(name) = s {
        if name.is_empty() {
            return None;
        }
        return Some(if crate::keyframes::valid_animation_name(&name, ctx) {
            Value::CustomIdent(name)
        } else {
            Value::String(name)
        });
    }
    custom_ident(p, ctx)
}

/// Имя временной шкалы `--*` (`ConsumeDashedIdent`).
pub(super) fn dashed_ident(p: &mut P) -> R<Value> {
    p.try_parse(|p| {
        let s = p.expect_ident().map_err(|_| ())?;
        if s.starts_with("--") { Ok(Value::CustomIdent(s.to_string())) } else { Err(()) }
    })
    .ok()
}

pub(super) fn axis(p: &mut P, ctx: &Context) -> R<K> {
    ident_in(p, ctx, &[K::Block, K::Inline, K::X, K::Y])
}

/// `ConsumeAnimationTimeline`.
pub(super) fn timeline(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(id) = ident_in(p, ctx, &[K::None, K::Auto]) {
        return Some(Value::Ident(id));
    }
    dashed_ident(p).or_else(|| view_function(p, ctx)).or_else(|| scroll_function(p, ctx))
}

fn function_block(
    p: &mut P,
    name: &str,
    f: impl FnOnce(&mut P) -> R<Value>,
) -> R<Value> {
    p.try_parse(|p| {
        match p.next() {
            Ok(Token::Function(n)) if n.eq_ignore_ascii_case(name) => {}
            _ => return Err(()),
        }
        p.parse_nested_block(|p| f(p).ok_or_else(|| cssparser::ParseError::<()>::custom(())))
            .map_err(|_| ())
    })
    .ok()
}

fn space_args(f: K, items: Vec<Value>) -> Value {
    match items.len() {
        0 => Value::Function(f, vec![]),
        1 => Value::Function(f, items),
        _ => Value::Function(f, vec![Value::List(Sep::Space, items)]),
    }
}

/// `ConsumeScrollFunction`.
fn scroll_function(p: &mut P, ctx: &Context) -> R<Value> {
    function_block(p, "scroll", |p| {
        let (mut scroller, mut ax) = (None, None);
        while !(scroller.is_some() && ax.is_some()) && !p.is_exhausted() {
            if scroller.is_none()
                && let Some(k) = ident_in(p, ctx, &[K::Root, K::Nearest, K::SelfKw])
            {
                scroller = Some(k);
                continue;
            }
            if ax.is_none()
                && let Some(k) = axis(p, ctx)
            {
                ax = Some(k);
                continue;
            }
            return None;
        }
        if !p.is_exhausted() {
            return None;
        }
        let mut items = Vec::new();
        items.extend(scroller.filter(|k| *k != K::Nearest).map(Value::Ident));
        items.extend(ax.filter(|k| *k != K::Block).map(Value::Ident));
        Some(space_args(K::Scroll, items))
    })
}

/// `ConsumeSingleTimelineInsetSide`.
pub(super) fn inset_side(p: &mut P, ctx: &Context) -> R<Value> {
    ident_in(p, ctx, &[K::Auto]).map(Value::Ident).or_else(|| length_percent(p, ctx, Bound::All, true))
}

/// `ConsumeViewFunction`.
fn view_function(p: &mut P, ctx: &Context) -> R<Value> {
    function_block(p, "view", |p| {
        let (mut ax, mut inset) = (None, None);
        while !(ax.is_some() && inset.is_some()) && !p.is_exhausted() {
            if ax.is_none()
                && let Some(k) = axis(p, ctx)
            {
                ax = Some(k);
                continue;
            }
            if inset.is_none()
                && let Some(start) = inset_side(p, ctx)
            {
                let end = inset_side(p, ctx).unwrap_or_else(|| start.clone());
                inset = Some((start, end));
                continue;
            }
            return None;
        }
        if !p.is_exhausted() {
            return None;
        }
        let mut items = Vec::new();
        items.extend(ax.filter(|k| *k != K::Block).map(Value::Ident));
        if let Some((s, e)) = inset {
            let auto = Value::Ident(K::Auto);
            if !(s == auto && e == auto) {
                // `CSSValuePair::kDropIdenticalValues`.
                items.push(if s == e { s } else { Value::List(Sep::Space, vec![s, e]) });
            }
        }
        Some(space_args(K::View, items))
    })
}

fn range_name_value(p: &mut P) -> R<Value> {
    let name: RangeName = animation::range_name(p)?;
    K::from_name(name.name()).map(Value::Ident)
}

/// `ConsumeAnimationRange`.
pub(super) fn range(p: &mut P, ctx: &Context, default_percent: f64) -> R<Value> {
    if let Some(id) = ident_in(p, ctx, &[K::Normal]) {
        return Some(Value::Ident(id));
    }
    let name = range_name_value(p);
    let offset = length_percent(p, ctx, Bound::All, true);
    let mut items: Vec<Value> = name.iter().cloned().collect();
    match offset {
        Some(o)
            if !(name.is_some() && known_percent(&o) == Some(default_percent)) =>
        {
            items.push(o)
        }
        _ if name.is_none() => return None,
        _ => {}
    }
    Some(Value::List(Sep::Space, items))
}

/// `IsPercentage()` вместе с `GetValueIfKnown()`: процент-литерал или `calc()` с известным значением.
fn known_percent(v: &Value) -> Option<f64> {
    match v {
        Value::Numeric(x, Unit::Percent) => Some(*x),
        Value::Math(m) if m.category() == CalcCategory::Percent => m.value_if_known(),
        _ => None,
    }
}

/// `GetImpliedRangeEnd`.
pub(super) fn implied_range_end(start: &Value) -> R<Value> {
    match start {
        Value::List(Sep::Space, items) if matches!(items.first(), Some(Value::Ident(_))) => {
            Some(Value::List(Sep::Space, vec![items[0].clone()]))
        }
        _ => None,
    }
}

/// `ConsumeTransitionProperty`.
fn transition_property(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(id) = ident_in(p, ctx, &[K::None]) {
        return Some(Value::Ident(id));
    }
    let known = p
        .try_parse(|p| {
            let s = p.expect_ident().map_err(|_| ())?;
            match Id::parse_name(s, ctx.enabled, ctx.ua_sheet) {
                Some(crate::NameMatch::Property(id)) if id.resolve().is_property() => Ok(id),
                _ => Err(()),
            }
        })
        .ok();
    match known {
        Some(id) => Some(Value::CustomIdent(id.name().to_string())),
        None => custom_ident(p, ctx),
    }
}

/// `IsValidPropertyList`.
fn valid_property_list(list: &Value) -> bool {
    match list {
        Value::List(_, items) if items.len() >= 2 => {
            !items.contains(&Value::Ident(K::None))
        }
        _ => true,
    }
}

/// Значение longhand по умолчанию, одно на элемент списка (`InitialValue`).
fn initial_item(prop: Id) -> Value {
    let id = |k| Value::Ident(k);
    let secs = |v| Value::Numeric(v, Unit::Time("s"));
    match prop {
        Id::AnimationDuration | Id::AnimationTimeline => id(K::Auto),
        Id::AnimationTimingFunction | Id::TransitionTimingFunction => id(K::Ease),
        Id::AnimationDelay | Id::TransitionDelay | Id::TransitionDuration => secs(0.0),
        Id::AnimationIterationCount => Value::Numeric(1.0, Unit::Number),
        Id::AnimationDirection | Id::AnimationRangeStart | Id::AnimationRangeEnd
        | Id::TransitionBehavior => id(K::Normal),
        Id::AnimationFillMode | Id::AnimationName => id(K::None),
        Id::AnimationPlayState => id(K::Running),
        Id::TransitionProperty => id(K::All),
        _ => id(K::Initial),
    }
}

/// `ConsumeAnimationShorthand`: `order` — порядок попыток (для `transition` — `ForParsing`).
fn layers(
    order: &[Id],
    p: &mut P,
    ctx: &Context,
    item: &dyn Fn(Id, &mut P, &Context) -> R<Value>,
    reset_only: &dyn Fn(Id) -> bool,
) -> R<Vec<(Id, Vec<Value>)>> {
    let mut out: Vec<(Id, Vec<Value>)> = order.iter().map(|&l| (l, Vec::new())).collect();
    loop {
        let mut parsed = vec![false; order.len()];
        let mut found_any = false;
        loop {
            let mut found = false;
            for (i, &l) in order.iter().enumerate() {
                if parsed[i] {
                    continue;
                }
                if let Some(v) = item(l, p, ctx) {
                    parsed[i] = true;
                    found = true;
                    found_any = true;
                    out[i].1.push(v);
                    break;
                }
            }
            if !found || p.is_exhausted() || at_comma(p) {
                break;
            }
        }
        if !found_any {
            return None;
        }
        for (i, &l) in order.iter().enumerate() {
            if !parsed[i] && (!reset_only(l) || out[i].1.is_empty()) {
                out[i].1.push(initial_item(l));
            }
        }
        if !comma(p) {
            return Some(out);
        }
    }
}

/// Результат в порядке longhands shorthand-а.
fn ordered(prop: Id, mut layers: Vec<(Id, Vec<Value>)>) -> Parsed {
    prop.longhands()
        .iter()
        .filter_map(|&l| {
            let at = layers.iter().position(|(id, _)| *id == l)?;
            Some((l, Value::List(Sep::Comma, layers.swap_remove(at).1)))
        })
        .collect()
}

fn animation_item(prop: Id, p: &mut P, ctx: &Context) -> R<Value> {
    match prop {
        Id::AnimationDelay => time(p, Bound::All),
        Id::AnimationDirection => direction(p, ctx),
        Id::AnimationDuration => animation_duration(p, ctx),
        Id::AnimationFillMode => fill_mode(p, ctx),
        Id::AnimationIterationCount => iteration_count(p, ctx),
        Id::AnimationName => animation_name(p, ctx),
        Id::AnimationPlayState => play_state(p, ctx),
        Id::AnimationTimingFunction => animation::timing_function(p, ctx).map(|(v, _)| v),
        _ => None,
    }
}

fn animation_shorthand(prop: Id, p: &mut P, ctx: &Context) -> R<Parsed> {
    let reset_only = |l| matches!(l, Id::AnimationTimeline | Id::AnimationRangeStart | Id::AnimationRangeEnd);
    let out = layers(prop.longhands(), p, ctx, &animation_item, &reset_only)?;
    Some(ordered(prop, out))
}

fn transition_item(prop: Id, p: &mut P, ctx: &Context) -> R<Value> {
    match prop {
        Id::TransitionDelay => time(p, Bound::All),
        Id::TransitionDuration => time(p, Bound::NonNegative),
        Id::TransitionProperty => transition_property(p, ctx),
        Id::TransitionTimingFunction => animation::timing_function(p, ctx).map(|(v, _)| v),
        Id::TransitionBehavior => transition_behavior(p, ctx),
        _ => None,
    }
}

fn transition_shorthand(prop: Id, p: &mut P, ctx: &Context) -> R<Parsed> {
    // `transitionShorthandForParsing`.
    let order = [
        Id::TransitionBehavior,
        Id::TransitionDuration,
        Id::TransitionTimingFunction,
        Id::TransitionDelay,
        Id::TransitionProperty,
    ];
    let out = layers(&order, p, ctx, &transition_item, &|_| false)?;
    for (l, items) in &out {
        if *l == Id::TransitionProperty && !valid_property_list(&Value::List(Sep::Comma, items.clone())) {
            return None;
        }
    }
    Some(ordered(prop, out))
}

/// `ParseAnimationRangeShorthand`: `item` разбирает границу с данным процентом по умолчанию,
/// `end_word` — конец, если его нет и он не выводится из начала.
pub(super) fn range_shorthand(
    lh: &[Id],
    p: &mut P,
    mut item: impl FnMut(&mut P, f64) -> R<Value>,
    end_word: K,
) -> R<Parsed> {
    let (mut starts, mut ends) = (Vec::new(), Vec::new());
    loop {
        let start = item(p, 0.0);
        let end = item(p, 100.0);
        let end = end.or_else(|| start.as_ref().and_then(implied_range_end));
        let start = start?;
        starts.push(start);
        ends.push(end.unwrap_or(Value::Ident(end_word)));
        if !comma(p) {
            break;
        }
    }
    Some(vec![
        (lh[0], Value::List(Sep::Comma, starts)),
        (lh[1], Value::List(Sep::Comma, ends)),
    ])
}

/// `GetTimelineRangePercent`: имя диапазона и смещение в процентах (`-1` — не процент).
fn range_percent(v: &Value, default: f64) -> (Option<K>, f64) {
    let Value::List(_, items) = v else { return (None, default) };
    let pct = |v: &Value| known_percent(v).unwrap_or(-1.0);
    match items.first() {
        Some(Value::Ident(k)) => (Some(*k), items.get(1).map_or(default, pct)),
        Some(o) => (None, pct(o)),
        None => (None, default),
    }
}

/// `DropAnimationRangeEndValue`.
pub(super) fn drop_range_end(start: &Value, end: &Value) -> bool {
    let (name, _) = range_percent(start, 0.0);
    range_percent(end, 100.0) == (name, 100.0)
}

/// `AnimationRangeShorthandValue`; `None` — пустая строка.
pub(crate) fn serialize_range(start: &Value, end: &Value) -> Option<String> {
    let (Value::List(_, s), Value::List(_, e)) = (start, end) else { return None };
    if s.len() != e.len() {
        return None;
    }
    let items: Vec<String> = s
        .iter()
        .zip(e)
        .map(|(s, e)| {
            let mut t = s.css_text();
            if !drop_range_end(s, e) {
                t.push(' ');
                t.push_str(&e.css_text());
            }
            t
        })
        .collect();
    Some(items.join(", "))
}

/// `GetLayeredShorthandValue` для `animation` и `transition`; `vals` — по порядку longhands.
/// `None` — сокращённая запись не представима (пустая строка).
pub(crate) fn serialize_layered(sh: Id, vals: &[&Value]) -> Option<String> {
    let lists: Vec<&[Value]> = vals
        .iter()
        .map(|v| match v {
            Value::List(_, items) => items.as_slice(),
            v => std::slice::from_ref(*v),
        })
        .collect();
    let layers = lists.iter().map(|l| l.len()).max().unwrap_or(1).max(1);
    let transition = sh == Id::Transition;
    let mut result: Vec<String> = Vec::new();
    for layer in 0..layers {
        let mut parts: Vec<String> = Vec::new();
        for (i, &l) in sh.longhands().iter().enumerate() {
            let Some(v) = lists[i].get(layer) else { continue };
            // `value->IsInitialValue()`: только CSS-wide `initial`, не начальное значение свойства.
            let mut omit = *v == Value::Ident(K::Initial);
            match l {
                Id::AnimationTimeline => {
                    if *v != Value::Ident(K::Auto) || layer > 0 {
                        return None;
                    }
                    omit = true;
                }
                Id::AnimationRangeStart | Id::AnimationRangeEnd => {
                    if *v != Value::Ident(K::Normal) || layer > 0 {
                        return None;
                    }
                    omit = true;
                }
                Id::TransitionBehavior => omit = *v == Value::Ident(K::Normal),
                Id::TransitionDelay | Id::TransitionDuration => {
                    omit = matches!(v, Value::Numeric(x, Unit::Time(_)) if *x == 0.0)
                }
                Id::TransitionTimingFunction => omit = *v == Value::Ident(K::Ease),
                Id::TransitionProperty => {
                    omit = *v == Value::Ident(K::All)
                        || matches!(v, Value::CustomIdent(s) if s == "all")
                }
                _ => {}
            }
            if !omit {
                parts.push(v.css_text());
            }
        }
        if parts.is_empty() && transition {
            parts.push("all".to_string());
        }
        if !parts.is_empty() {
            result.push(parts.join(" "));
        }
    }
    Some(result.join(", "))
}
