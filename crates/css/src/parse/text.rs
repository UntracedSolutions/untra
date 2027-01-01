// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/properties/):
//   longhands/longhands_custom.cc (ParseSingleValue: Appearance, TextDecorationLine,
//     TabSize, TextDecorationInset, TextDecorationThickness, TextIndent, TextUnderlineOffset, TextUnderlinePosition)
//   css_parsing_utils.cc (ConsumeTextDecorationLine), shorthands_custom.cc (TextDecoration)

//! `appearance` и свойства оформления текста (`text-decoration-*`, `text-underline-*`).

use super::{Bound, Context, P, R, Parsed, color, ident_in, ident_value, length_percent, number, peek_id};
use crate::PropertyId as Id;
use crate::keywords::ValueId as K;
use crate::value::{Sep, Value};

/// `Appearance::ParseSingleValue` → `IsValidKeywordPropertyAndValue(kAppearance)`: ключевые слова
/// из json5 (`base` и `slider-vertical` — за флагами и в json5 их нет).
pub(super) fn appearance(p: &mut P, ctx: &Context) -> R<Value> {
    super::keyword_of(Id::Appearance, p, ctx)
}

/// `ConsumeTextDecorationLine`.
pub(super) fn line(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    if let Some(v) = ident_value(p, ctx, &[K::SpellingError, K::GrammarError]) {
        return Some(Value::List(Sep::Space, vec![v]));
    }
    let mut slots: [Option<Value>; 4] = Default::default();
    loop {
        let slot = match peek_id(p) {
            Some(K::Underline) => 0,
            Some(K::Overline) => 1,
            Some(K::LineThrough) => 2,
            Some(K::Blink) => 3,
            _ => break,
        };
        if slots[slot].is_some() {
            break;
        }
        slots[slot] = Some(Value::Ident(ident_in(
            p,
            ctx,
            &[K::Underline, K::Overline, K::LineThrough, K::Blink],
        )?));
    }
    let list: Vec<Value> = slots.into_iter().flatten().collect();
    (!list.is_empty()).then_some(Value::List(Sep::Space, list))
}

/// `TextDecorationThickness`: `from-font | auto | <length-percentage>`.
pub(super) fn thickness(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::FromFont, K::Auto])
        .or_else(|| length_percent(p, ctx, Bound::All, true))
}

/// `TextUnderlineOffset`: `auto | <length-percentage>`.
pub(super) fn underline_offset(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::Auto]).or_else(|| length_percent(p, ctx, Bound::All, true))
}

/// `TextDecorationInset`: `auto | <length-percentage>{1,2}`; длины — пара (`CSSValuePair`), её
/// одинаковая вторая часть не хранится.
pub(super) fn inset(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::Auto]) {
        return Some(v);
    }
    let start = length_percent(p, ctx, Bound::All, true)?;
    match length_percent(p, ctx, Bound::All, true) {
        Some(end) if end != start => Some(Value::List(Sep::Space, vec![start, end])),
        _ => Some(Value::List(Sep::Space, vec![start])),
    }
}

/// `TextUnderlinePosition`: `auto | [from-font | under] || [left | right]`.
pub(super) fn underline_position(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::Auto]) {
        return Some(v);
    }
    let mut side = ident_value(p, ctx, &[K::FromFont, K::Under]);
    let lr = ident_value(p, ctx, &[K::Left, K::Right]);
    if lr.is_some() && side.is_none() {
        side = ident_value(p, ctx, &[K::FromFont, K::Under]);
    }
    let list: Vec<Value> = side.into_iter().chain(lr).collect();
    (!list.is_empty()).then_some(Value::List(Sep::Space, list))
}

/// `TextDecoration::ParseShorthand`: жадно `line || thickness || style || color`; пропущенные —
/// `initial`.
pub(super) fn decoration(p: &mut P, ctx: &Context) -> R<Parsed> {
    let (mut l, mut t, mut s, mut c) = (None, None, None, None);
    loop {
        if l.is_none() && let Some(v) = line(p, ctx) {
            l = Some(v);
        } else if t.is_none() && let Some(v) = thickness(p, ctx) {
            t = Some(v);
        } else if s.is_none() && let Some(v) = super::keyword_of(Id::TextDecorationStyle, p, ctx) {
            s = Some(v);
        } else if c.is_none() && let Some(v) = color(p, ctx) {
            c = Some(v);
        } else {
            break;
        }
    }
    if l.is_none() && t.is_none() && s.is_none() && c.is_none() {
        return None;
    }
    let init = || Value::Ident(K::Initial);
    Some(vec![
        (Id::TextDecorationLine, l.unwrap_or_else(init)),
        (Id::TextDecorationThickness, t.unwrap_or_else(init)),
        (Id::TextDecorationStyle, s.unwrap_or_else(init)),
        (Id::TextDecorationColor, c.unwrap_or_else(init)),
    ])
}

/// `ParseSpacing` (`letter-spacing`, `word-spacing`): `normal | <length-percentage>`, в quirks —
/// число без единицы как `px` (`UnitlessQuirk::kAllow`, диапазон `kAll`).
pub(super) fn spacing(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::Normal]).or_else(|| {
        length_percent(p, ctx, Bound::All, true).or_else(|| super::unitless_quirk(p, ctx, true, Bound::All))
    })
}

/// `TextIndent::ParseSingleValue`: `<length-percentage> && hanging? && each-line?`, в quirks — число
/// без единицы как `px`. Порядок в значении — длина, `hanging`, `each-line`.
pub(super) fn indent(p: &mut P, ctx: &Context) -> R<Value> {
    let (mut length, mut hanging, mut each_line) = (None, None, None);
    loop {
        if length.is_none() {
            length = length_percent(p, ctx, Bound::All, true)
                .or_else(|| super::unitless_quirk(p, ctx, true, Bound::All));
            if length.is_some() {
                continue;
            }
        }
        if hanging.is_none() {
            hanging = ident_value(p, ctx, &[K::Hanging]);
            if hanging.is_some() {
                continue;
            }
        }
        if each_line.is_none() {
            each_line = ident_value(p, ctx, &[K::EachLine]);
            if each_line.is_some() {
                continue;
            }
        }
        break;
    }
    let length = length?;
    if hanging.is_none() && each_line.is_none() {
        return Some(length);
    }
    Some(Value::List(Sep::Space, [Some(length), hanging, each_line].into_iter().flatten().collect()))
}

/// `TabSize::ParseSingleValue`: число пробелов или длина, не меньше нуля (`0` — число).
pub(super) fn tab_size(p: &mut P, ctx: &Context) -> R<Value> {
    number(p, Bound::NonNegative).or_else(|| length_percent(p, ctx, Bound::NonNegative, false))
}

/// `ConsumeTextDecorationSkipSpaces`: `none | all | [start || end]`.
pub(super) fn skip_spaces(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    if let Some(v) = ident_value(p, ctx, &[K::All]) {
        return Some(Value::List(Sep::Space, vec![v]));
    }
    let (mut start, mut end) = (None, None);
    loop {
        if start.is_none() && let Some(v) = ident_value(p, ctx, &[K::Start]) {
            start = Some(v);
        } else if end.is_none() && let Some(v) = ident_value(p, ctx, &[K::End]) {
            end = Some(v);
        } else {
            break;
        }
    }
    let list: Vec<Value> = start.into_iter().chain(end).collect();
    (!list.is_empty()).then_some(Value::List(Sep::Space, list))
}
