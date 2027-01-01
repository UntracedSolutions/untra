// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/properties/):
//   css_parsing_utils.cc (ConsumePositionComponent, ConsumePosition, PositionFrom*Value*,
//     ConsumeBackgroundAttachment, ConsumeBackgroundBox, ConsumeBackgroundClip,
//     ConsumeBackgroundSize, ConsumeBackgroundPosition, ParseBackgroundOrMask,
//     ConsumeRepeatStyleValue, ConsumeBackgroundBlendMode)
//   css_parsing_utils.h (ConsumeBackgroundPositionLonghand, режим SideRelativeBackgroundPosition)
//   longhands/longhands_custom.cc (BackgroundPositionX/Y, BackgroundRepeat, BackgroundClip, …)
//   shorthands/shorthands_custom.cc (Background, BackgroundPosition)

//! Разбор `background`, `background-position` и longhands слоёв фона. Значения слоёв — как в
//! Blink: один слой не оборачивается в список; пара позиции — `List(Space)`; `background-repeat`
//! хранит `repeat-x`/`repeat-y` одним словом, одинаковая пара — одним словом.

use cssparser::Token;

use super::{Bound, Context, P, Parsed, R, color, ident_in, keyword_of, length_percent, misc, peek_id, slash};
use crate::PropertyId as Id;
use crate::keywords::ValueId as K;
use crate::value::{Sep, Value};

fn initial() -> Value {
    Value::Ident(K::Initial)
}

fn peek_ident(p: &mut P) -> bool {
    let state = p.state();
    let found = matches!(p.next(), Ok(Token::Ident(_)));
    p.reset(&state);
    found
}

pub(super) fn peek_comma(p: &mut P) -> bool {
    let state = p.state();
    let found = matches!(p.next(), Ok(Token::Comma));
    p.reset(&state);
    found
}

/// `GetSingleValueOrMakeList`.
pub(super) fn single_or_list(mut items: Vec<Value>) -> Value {
    if items.len() == 1 {
        items.remove(0)
    } else {
        Value::List(Sep::Comma, items)
    }
}

/// `ConsumeCommaSeparatedList`.
pub(super) fn comma_list(p: &mut P, mut f: impl FnMut(&mut P) -> R<Value>) -> R<Value> {
    let mut items = Vec::new();
    loop {
        items.push(f(p)?);
        if p.try_parse(|p| p.expect_comma()).is_err() {
            break;
        }
    }
    Some(single_or_list(items))
}

fn is_ident(v: &Value) -> bool {
    matches!(v, Value::Ident(_))
}

fn is_one_of(v: &Value, set: &[K]) -> bool {
    matches!(v, Value::Ident(id) if set.contains(id))
}

fn ident(id: K) -> Value {
    Value::Ident(id)
}

/// `ConsumePositionComponent`.
fn component(p: &mut P, ctx: &Context, quirk: bool, horizontal: &mut bool, vertical: &mut bool) -> R<Value> {
    if !peek_ident(p) {
        return length_percent(p, ctx, Bound::All, true).or_else(|| super::unitless_quirk(p, ctx, quirk, Bound::All));
    }
    let id = peek_id(p)?;
    match id {
        K::Left | K::Right => {
            if *horizontal {
                return None;
            }
            *horizontal = true;
        }
        K::Top | K::Bottom => {
            if *vertical {
                return None;
            }
            *vertical = true;
        }
        K::Center => {}
        _ => return None,
    }
    ident_in(p, ctx, &[id]).map(Value::Ident)
}

/// `PositionFromOneValue`.
fn from_one(v: Value) -> (Value, Value) {
    if is_one_of(&v, &[K::Top, K::Bottom]) {
        (ident(K::Center), v)
    } else {
        (v, ident(K::Center))
    }
}

/// `PositionFromTwoValues`.
fn from_two(a: Value, b: Value) -> (Value, Value) {
    let must_yx = is_one_of(&a, &[K::Top, K::Bottom]) || is_one_of(&b, &[K::Left, K::Right]);
    if must_yx { (b, a) } else { (a, b) }
}

/// `PositionFromThreeOrFourValues`.
fn from_three_or_four(vals: Vec<Value>) -> R<(Value, Value)> {
    let (mut x, mut y, mut center) = (None, None, None);
    let mut i = 0;
    while i < vals.len() {
        let Value::Ident(id) = vals[i] else { return None };
        if id == K::Center {
            center = Some(vals[i].clone());
            i += 1;
            continue;
        }
        let result = if i + 1 < vals.len() && !is_ident(&vals[i + 1]) {
            i += 1;
            Value::List(Sep::Space, vec![ident(id), vals[i].clone()])
        } else {
            ident(id)
        };
        i += 1;
        let slot = match id {
            K::Left | K::Right => &mut x,
            K::Top | K::Bottom => &mut y,
            _ => return None,
        };
        if slot.replace(result).is_some() {
            return None;
        }
    }
    if let Some(c) = center {
        if x.is_none() {
            x = Some(c);
        } else if y.is_none() {
            y = Some(c);
        } else {
            return None;
        }
    }
    Some((x?, y?))
}

/// `ConsumePosition` с разрешёнными тремя значениями (`kThreeValuedPositionBackground`).
pub(super) fn position(p: &mut P, ctx: &Context) -> R<(Value, Value)> {
    position_with(p, ctx, true, false)
}

/// `ConsumePosition`; `three_value` — задан ли `three_value_position` (иначе три значения
/// не допускаются и разбор откатывается к двум).
pub(super) fn position_with(p: &mut P, ctx: &Context, three_value: bool, quirk: bool) -> R<(Value, Value)> {
    let (mut horizontal, mut vertical) = (false, false);
    let v1 = component(p, ctx, quirk, &mut horizontal, &mut vertical)?;
    if !is_ident(&v1) {
        horizontal = true;
    }
    let after_first = p.state();
    let Some(v2) = component(p, ctx, quirk, &mut horizontal, &mut vertical) else {
        return Some(from_one(v1));
    };
    let after_second = p.state();
    let mut v3 = None;
    let key = if is_ident(&v2) { &v2 } else { &v1 };
    if is_ident(&v1) && is_ident(&v2) != peek_ident(p) && !is_one_of(key, &[K::Center]) {
        v3 = component(p, ctx, quirk, &mut horizontal, &mut vertical);
    }
    let Some(v3) = v3 else {
        if vertical && !is_ident(&v2) {
            p.reset(&after_first);
            return Some(from_one(v1));
        }
        return Some(from_two(v1, v2));
    };
    let mut vals = vec![v1, v2, v3];
    let mut has_v4 = false;
    if matches!(vals[2], Value::Ident(id) if id != K::Center) && !peek_ident(p)
        && let Some(v4) = component(p, ctx, quirk, &mut horizontal, &mut vertical)
    {
        vals.push(v4);
        has_v4 = true;
    }
    if !has_v4 && !three_value {
        let (v1, v2) = (vals.remove(0), vals.remove(0));
        if vertical && !is_ident(&v2) {
            p.reset(&after_first);
            return Some(from_one(v1));
        }
        p.reset(&after_second);
        return Some(from_two(v1, v2));
    }
    from_three_or_four(vals)
}

/// `ConsumeBackgroundPositionLonghand` (`SideRelativeBackgroundPosition` включён).
pub(super) fn position_longhand(p: &mut P, ctx: &Context, start: K, end: K) -> R<Value> {
    let origin = ident_in(p, ctx, &[start, end, K::Center]);
    if origin == Some(K::Center) {
        return Some(ident(K::Center));
    }
    let offset = length_percent(p, ctx, Bound::All, true);
    match (origin, offset) {
        (Some(o), Some(off)) => Some(Value::List(Sep::Space, vec![ident(o), off])),
        (Some(o), None) => Some(ident(o)),
        (None, off) => off,
    }
}

/// `ConsumeBackgroundSize` (`ParsingStyle::kNotLegacy`).
pub(super) fn size(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(id) = ident_in(p, ctx, &[K::Contain, K::Cover]) {
        return Some(ident(id));
    }
    let axis = |p: &mut P| {
        ident_in(p, ctx, &[K::Auto])
            .map(ident)
            .or_else(|| length_percent(p, ctx, Bound::NonNegative, true))
    };
    let horizontal = axis(p)?;
    let vertical = axis(p).unwrap_or_else(|| ident(K::Auto));
    if horizontal == ident(K::Auto) && vertical == ident(K::Auto) {
        return Some(horizontal);
    }
    Some(Value::List(Sep::Space, vec![horizontal, vertical]))
}

/// `ConsumeRepeatStyleValue`: `repeat-x`/`repeat-y` — слово; одинаковые слова — одно.
pub(super) fn repeat(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(id) = ident_in(p, ctx, &[K::RepeatX, K::RepeatY]) {
        return Some(ident(id));
    }
    let words = [K::Repeat, K::NoRepeat, K::Round, K::Space];
    let x = ident_in(p, ctx, &words)?;
    let Some(y) = ident_in(p, ctx, &words) else {
        return Some(ident(x));
    };
    Some(match (x, y) {
        _ if x == y => ident(x),
        (K::Repeat, K::NoRepeat) => ident(K::RepeatX),
        (K::NoRepeat, K::Repeat) => ident(K::RepeatY),
        _ => Value::List(Sep::Space, vec![ident(x), ident(y)]),
    })
}

fn attachment(p: &mut P, ctx: &Context) -> R<Value> {
    ident_in(p, ctx, &[K::Scroll, K::Fixed, K::Local]).map(ident)
}

fn boxed(p: &mut P, ctx: &Context) -> R<Value> {
    ident_in(p, ctx, &[K::BorderBox, K::PaddingBox, K::ContentBox]).map(ident)
}

/// `ConsumeBackgroundClip`: `<visual-box> | [ border-area || text ]`.
fn clip(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = boxed(p, ctx) {
        return Some(v);
    }
    let mut text = ident_in(p, ctx, &[K::Text]);
    let mut area = None;
    if (ctx.enabled)("CSSBackgroundClipBorderArea") {
        area = ident_in(p, ctx, &[K::BorderArea]);
    }
    if text.is_none() {
        text = ident_in(p, ctx, &[K::Text]);
    }
    match (area, text) {
        (Some(a), Some(t)) => Some(Value::List(Sep::Space, vec![ident(a), ident(t)])),
        (None, Some(t)) => Some(ident(t)),
        (Some(a), None) => Some(ident(a)),
        (None, None) => None,
    }
}

/// `ConsumeBackgroundBlendMode`.
fn blend_mode(p: &mut P, ctx: &Context) -> R<Value> {
    keyword_of(Id::BackgroundBlendMode, p, ctx)
}

/// Longhands слоёв фона.
pub(super) fn longhand(prop: Id, p: &mut P, ctx: &Context) -> R<Value> {
    match prop {
        Id::BackgroundImage => comma_list(p, |p| misc::image_or_none(p, ctx)),
        Id::BackgroundPositionX => {
            comma_list(p, |p| position_longhand(p, ctx, K::Left, K::Right))
        }
        Id::BackgroundPositionY => {
            comma_list(p, |p| position_longhand(p, ctx, K::Top, K::Bottom))
        }
        Id::BackgroundSize => comma_list(p, |p| size(p, ctx)),
        Id::BackgroundRepeat => comma_list(p, |p| repeat(p, ctx)),
        Id::BackgroundAttachment => comma_list(p, |p| attachment(p, ctx)),
        Id::BackgroundOrigin => comma_list(p, |p| boxed(p, ctx)),
        Id::BackgroundClip => comma_list(p, |p| clip(p, ctx)),
        Id::BackgroundBlendMode => comma_list(p, |p| blend_mode(p, ctx)),
        _ => None,
    }
}

/// `BackgroundPosition::ParseShorthand`.
pub(super) fn background_position(p: &mut P, ctx: &Context) -> R<Parsed> {
    let (mut xs, mut ys) = (Vec::new(), Vec::new());
    loop {
        let (x, y) = position_with(p, ctx, true, true)?;
        xs.push(x);
        ys.push(y);
        if p.try_parse(|p| p.expect_comma()).is_err() {
            break;
        }
    }
    Some(vec![
        (Id::BackgroundPositionX, single_or_list(xs)),
        (Id::BackgroundPositionY, single_or_list(ys)),
    ])
}

/// `Background::ParseShorthand` (`ParseBackgroundOrMask`): слои через запятую, в слое
/// компоненты в любом порядке; цвет — только в последнем слое.
pub(super) fn background(p: &mut P, ctx: &Context) -> R<Parsed> {
    const N: usize = 9;
    let lh = Id::Background.longhands();
    debug_assert_eq!(lh.len(), N);
    let mut cols: [Vec<Value>; N] = Default::default();
    let mut prev_layer_had_color = false;
    loop {
        let mut parsed = [false; N];
        let (mut origin, mut clip_value): (Option<Value>, Option<Value>) = (None, None);
        let mut found_any = false;
        loop {
            let mut found = false;
            let mut position_parsed = false;
            for i in 0..N {
                if parsed[i] {
                    continue;
                }
                let mut value_y = None;
                let value = match lh[i] {
                    Id::BackgroundPositionX => {
                        let Some((x, y)) = position(p, ctx) else { continue };
                        position_parsed = true;
                        value_y = Some(y);
                        x
                    }
                    Id::BackgroundPositionY => continue,
                    Id::BackgroundSize => {
                        if !slash(p) {
                            continue;
                        }
                        match size(p, ctx) {
                            Some(v) if position_parsed => v,
                            _ => return None,
                        }
                    }
                    Id::BackgroundImage => match misc::image_or_none(p, ctx) {
                        Some(v) => v,
                        None => continue,
                    },
                    Id::BackgroundRepeat => match repeat(p, ctx) {
                        Some(v) => v,
                        None => continue,
                    },
                    Id::BackgroundAttachment => match attachment(p, ctx) {
                        Some(v) => v,
                        None => continue,
                    },
                    Id::BackgroundOrigin => match boxed(p, ctx) {
                        Some(v) => v,
                        None => continue,
                    },
                    Id::BackgroundClip => match clip(p, ctx) {
                        Some(v) => v,
                        None => continue,
                    },
                    Id::BackgroundColor => match color(p, ctx) {
                        Some(v) => v,
                        None => continue,
                    },
                    _ => continue,
                };
                match lh[i] {
                    Id::BackgroundOrigin => origin = Some(value.clone()),
                    Id::BackgroundClip => clip_value = Some(value.clone()),
                    _ => {}
                }
                parsed[i] = true;
                found = true;
                found_any = true;
                cols[i].push(value);
                if let Some(y) = value_y {
                    parsed[i + 1] = true;
                    cols[i + 1].push(y);
                }
            }
            if !(found && !p.is_exhausted() && !peek_comma(p)) {
                break;
            }
        }
        // Цвет разрешён только в последнем слое: прошлый слой с цветом — не последний.
        if !found_any || prev_layer_had_color {
            return None;
        }
        for i in 0..N {
            if lh[i] == Id::BackgroundColor && parsed[i] {
                prev_layer_had_color = true;
            }
            if parsed[i] {
                continue;
            }
            if lh[i] == Id::BackgroundClip && let Some(o) = &origin {
                cols[i].push(o.clone());
                continue;
            }
            // CSS Backgrounds 4: значение только для `background-clip` сбрасывает origin в
            // `border-box`.
            if lh[i] == Id::BackgroundOrigin
                && origin.is_none()
                && let Some(c) = &clip_value
                && (matches!(c, Value::Ident(K::BorderArea)) || matches!(c, Value::List(..)))
            {
                cols[i].push(ident(K::BorderBox));
                continue;
            }
            cols[i].push(initial());
        }
        if p.try_parse(|p| p.expect_comma()).is_err() {
            break;
        }
    }
    Some(
        lh.iter()
            .zip(cols)
            .map(|(&l, mut col)| {
                let v = if l == Id::BackgroundColor {
                    col.pop().unwrap_or_else(initial)
                } else {
                    single_or_list(col)
                };
                (l, v)
            })
            .collect(),
    )
}
