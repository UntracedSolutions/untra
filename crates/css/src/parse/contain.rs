// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/properties/):
//   longhands/longhands_custom.cc (ParseSingleValue: Contain, WillChange, OverflowClipMargin)
//   shorthands/shorthands_custom.cc (Container::ParseShorthand)
//   css_parsing_utils.cc (ConsumeContainerName, ConsumeSingleContainerName,
//     ConsumeContainerType, ConsumeVisualBox)

//! Грамматики `contain`, `container-name`, `container-type`, `container`, `will-change` и
//! `overflow-clip-margin`.

use cssparser::Token;

use super::{
    Bound, Context, P, Parsed, R, custom_ident, ident_in, ident_value, length_percent, peek_id,
    slash,
};
use crate::PropertyId as Id;
use crate::keywords::ValueId as K;
use crate::value::{Sep, Value};

/// `Contain::ParseSingleValue`: `none | strict | content | [[size | inline-size] || layout ||
/// style || paint]`; вывод — в порядке `size layout style paint`.
pub(super) fn contain(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    if let Some(v) = ident_value(p, ctx, &[K::Strict, K::Content]) {
        return Some(Value::List(Sep::Space, vec![v]));
    }
    let mut slots: [Option<Value>; 4] = Default::default();
    loop {
        let slot = match peek_id(p) {
            Some(K::Size | K::InlineSize) => 0,
            Some(K::Layout) => 1,
            Some(K::Style) => 2,
            Some(K::Paint) => 3,
            _ => break,
        };
        if slots[slot].is_some() {
            break;
        }
        slots[slot] = Some(Value::Ident(ident_in(p, ctx, &[K::Size, K::InlineSize, K::Layout,
                                                         K::Style, K::Paint])?));
    }
    let list: Vec<Value> = slots.into_iter().flatten().collect();
    (!list.is_empty()).then_some(Value::List(Sep::Space, list))
}

/// `ConsumeSingleContainerName`: `<custom-ident>`, кроме `none`, `not`, `and`, `or`.
pub(crate) fn single_container_name(p: &mut P, ctx: &Context) -> R<Value> {
    let state = p.state();
    let reserved = matches!(
        p.next(),
        Ok(Token::Ident(s)) if ["none", "not", "and", "or"].iter().any(|w| s.eq_ignore_ascii_case(w))
    );
    p.reset(&state);
    if reserved {
        return None;
    }
    custom_ident(p, ctx)
}

/// `ConsumeContainerName`: `none | <custom-ident>+`.
pub(super) fn container_name(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    let mut list = Vec::new();
    while let Some(v) = single_container_name(p, ctx) {
        list.push(v);
    }
    (!list.is_empty()).then_some(Value::List(Sep::Space, list))
}

/// `ConsumeContainerType`: `normal | [size | inline-size] || scroll-state || anchored`; вывод —
/// в этом порядке.
pub(super) fn container_type(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::Normal]) {
        return Some(v);
    }
    let mut slots: [Option<Value>; 3] = Default::default();
    loop {
        let (slot, set): (usize, &[K]) = if slots[0].is_none()
            && matches!(peek_id(p), Some(K::Size | K::InlineSize))
        {
            (0, &[K::Size, K::InlineSize])
        } else if slots[1].is_none() && peek_id(p) == Some(K::ScrollState) {
            (1, &[K::ScrollState])
        } else if slots[2].is_none() && peek_id(p) == Some(K::Anchored) {
            (2, &[K::Anchored])
        } else {
            break;
        };
        let Some(v) = ident_value(p, ctx, set) else { break };
        slots[slot] = Some(v);
        if p.is_exhausted() {
            break;
        }
    }
    let list: Vec<Value> = slots.into_iter().flatten().collect();
    (!list.is_empty()).then_some(Value::List(Sep::Space, list))
}

/// `Container::ParseShorthand`: `<'container-name'> [/ <'container-type'>]?`.
pub(super) fn container(p: &mut P, ctx: &Context) -> R<Parsed> {
    let name = container_name(p, ctx)?;
    let ty = if slash(p) { container_type(p, ctx)? } else { Value::Ident(K::Normal) };
    Some(vec![(Id::ContainerName, name), (Id::ContainerType, ty)])
}

/// `WillChange::ParseSingleValue`: `auto | <animateable-feature>#`, где признак —
/// `scroll-position`, `contents` или `<custom-ident>`, кроме `none`, `all`, `auto` и
/// `will-change`.
pub(super) fn will_change(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::Auto]) {
        return Some(v);
    }
    let mut list = Vec::new();
    loop {
        let state = p.state();
        let word = match p.next() {
            Ok(Token::Ident(s)) => s.to_ascii_lowercase(),
            _ => return None,
        };
        p.reset(&state);
        if let Some(v) = ident_value(p, ctx, &[K::Contents, K::ScrollPosition]) {
            list.push(v);
        } else if matches!(word.as_str(), "none" | "all" | "auto" | "will-change") {
            return None;
        } else {
            list.push(custom_ident(p, ctx)?);
        }
        if p.try_parse(|p| p.expect_comma()).is_err() {
            break;
        }
    }
    Some(Value::List(Sep::Comma, list))
}

/// `OverflowClipMargin::ParseSingleValue`: `<visual-box> || <length>`. Первый токен — слово
/// или размерность. `padding-box` опускается (без длины — `0px`); с другим полем нулевая
/// длина опускается.
pub(super) fn overflow_clip_margin(p: &mut P, ctx: &Context) -> R<Value> {
    let state = p.state();
    let ident_first = match p.next() {
        Ok(Token::Ident(_)) => true,
        Ok(Token::Dimension { .. }) => false,
        _ => return None,
    };
    p.reset(&state);
    const BOXES: &[K] = &[K::ContentBox, K::PaddingBox, K::BorderBox];
    let (mut reference_box, mut length) = if ident_first {
        let b = ident_in(p, ctx, BOXES);
        (b, length_percent(p, ctx, Bound::All, false))
    } else {
        let l = length_percent(p, ctx, Bound::All, false);
        (ident_in(p, ctx, BOXES), l)
    };
    if reference_box.is_none() && length.is_none() {
        return None;
    }
    if reference_box == Some(K::PaddingBox) {
        reference_box = None;
        length.get_or_insert(Value::Numeric(0.0, crate::value::Unit::Length("px")));
    } else if reference_box.is_some() && length.as_ref().is_some_and(is_known_zero) {
        length = None;
    }
    let list = reference_box.map(Value::Ident).into_iter().chain(length).collect();
    Some(Value::List(Sep::Space, list))
}

fn is_known_zero(v: &Value) -> bool {
    match v {
        Value::Numeric(n, _) => *n == 0.0,
        Value::Math(m) => m.value_if_known() == Some(0.0),
        _ => false,
    }
}
