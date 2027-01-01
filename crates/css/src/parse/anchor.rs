// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/properties/):
//   css_parsing_utils.cc (ConsumeAnchoredFallbackQueryValue, ConsumeDashedIdentOrTactic,
//     ConsumeFlipsInto, ConsumePositionAreaKeyword, ConsumePositionArea,
//     IsRepeatedPositionAreaValue)

//! Значение `fallback` в `anchored()` запроса контейнера: `<dashed-ident> || <try-tactic>`
//! или `<position-area-query>`.

use cssparser::Token;

use super::{Context, P, R, custom_ident, ident_in, peek_id};
use crate::keywords::ValueId as K;
use crate::value::{Sep, Value};

/// `ConsumeAnchoredFallbackQueryValue`. Неудачная пара `<position-area>` оставляет оба слова
/// прочитанными, как в Blink.
pub(crate) fn anchored_fallback(p: &mut P, ctx: &Context) -> R<Value> {
    dashed_ident_or_tactic(p, ctx).or_else(|| position_area(p, ctx, true))
}

/// `ConsumeDashedIdent`.
fn dashed_ident(p: &mut P, ctx: &Context) -> R<Value> {
    let state = p.state();
    let dashed = matches!(p.next(), Ok(Token::Ident(s)) if crate::variable::is_valid_name(s));
    p.reset(&state);
    if dashed { custom_ident(p, ctx) } else { None }
}

/// `ConsumeDashedIdentOrTactic`: имя и тактика в любом порядке; вывод — имя, затем слова
/// тактики в порядке записи.
pub(super) fn dashed_ident_or_tactic(p: &mut P, ctx: &Context) -> R<Value> {
    let mut name = None;
    let mut flips = Vec::new();
    while !p.is_exhausted() {
        if name.is_none()
            && let Some(v) = dashed_ident(p, ctx)
        {
            name = Some(v);
            continue;
        }
        if ctx.ua_sheet && name.is_none() {
            let state = p.state();
            let internal = matches!(p.next(), Ok(Token::Ident(s)) if s.starts_with("-internal-"));
            p.reset(&state);
            if internal {
                name = custom_ident(p, ctx);
                continue;
            }
        }
        if flips.is_empty() && flips_into(p, ctx, &mut flips) {
            continue;
        }
        break;
    }
    if name.is_none() && flips.is_empty() {
        return None;
    }
    let list = name.into_iter().chain(flips.into_iter().map(Value::Ident)).collect();
    Some(Value::List(Sep::Space, list))
}

/// `ConsumeFlipsInto`: каждое из `flip-block`, `flip-inline`, `flip-start`, `flip-x`,
/// `flip-y` — не больше раза.
fn flips_into(p: &mut P, ctx: &Context, flips: &mut Vec<K>) -> bool {
    const FLIPS: [K; 5] = [K::FlipBlock, K::FlipInline, K::FlipStart, K::FlipX, K::FlipY];
    while !p.is_exhausted() {
        let rest: Vec<K> = FLIPS.into_iter().filter(|k| !flips.contains(k)).collect();
        match ident_in(p, ctx, &rest) {
            Some(k) => flips.push(k),
            None => break,
        }
    }
    !flips.is_empty()
}

/// Ось слова `<position-area>` (`PositionAreaKeyword::Type`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    General,
    Horizontal,
    Vertical,
    Block,
    Inline,
    SelfBlock,
    SelfInline,
    StartEnd,
    SelfStartEnd,
}

/// `ConsumePositionAreaKeyword`; `any` — только в запросе.
fn area_keyword(p: &mut P, ctx: &Context, allow_any: bool) -> R<(K, Axis)> {
    use Axis::*;
    let id = peek_id(p)?;
    let axis = match id {
        K::Any if !allow_any => return None,
        K::Any | K::SpanAll | K::Center => General,
        K::Left
        | K::Right
        | K::SpanLeft
        | K::SpanRight
        | K::XStart
        | K::XEnd
        | K::SpanXStart
        | K::SpanXEnd
        | K::SelfXStart
        | K::SelfXEnd
        | K::SpanSelfXStart
        | K::SpanSelfXEnd => Horizontal,
        K::Top
        | K::Bottom
        | K::SpanTop
        | K::SpanBottom
        | K::YStart
        | K::YEnd
        | K::SpanYStart
        | K::SpanYEnd
        | K::SelfYStart
        | K::SelfYEnd
        | K::SpanSelfYStart
        | K::SpanSelfYEnd => Vertical,
        K::BlockStart | K::BlockEnd | K::SpanBlockStart | K::SpanBlockEnd => Block,
        K::InlineStart | K::InlineEnd | K::SpanInlineStart | K::SpanInlineEnd => Inline,
        K::SelfBlockStart | K::SelfBlockEnd | K::SpanSelfBlockStart | K::SpanSelfBlockEnd => {
            SelfBlock
        }
        K::SelfInlineStart | K::SelfInlineEnd | K::SpanSelfInlineStart | K::SpanSelfInlineEnd => {
            SelfInline
        }
        K::Start | K::End | K::SpanStart | K::SpanEnd => StartEnd,
        K::SelfStart | K::SelfEnd | K::SpanSelfStart | K::SpanSelfEnd => SelfStartEnd,
        _ => return None,
    };
    Some((ident_in(p, ctx, &[id])?, axis))
}

/// `PositionAreaKeyword::IsCompatiblePair` (после упорядочения).
fn compatible(a: Axis, b: Axis) -> bool {
    use Axis::*;
    a == General
        || b == General
        || matches!(
            (a, b),
            (Horizontal, Vertical)
                | (Block, Inline)
                | (SelfBlock, SelfInline)
                | (StartEnd, StartEnd)
                | (SelfStartEnd, SelfStartEnd)
        )
}

/// `IsRepeatedPositionAreaValue`.
fn repeated(id: K) -> bool {
    matches!(
        id,
        K::SpanAll
            | K::Center
            | K::Start
            | K::End
            | K::SpanStart
            | K::SpanEnd
            | K::SelfStart
            | K::SelfEnd
            | K::SpanSelfStart
            | K::SpanSelfEnd
            | K::Any
    )
}

/// `ConsumePositionArea`: одно или два слова; пара упорядочивается (горизонталь или блок —
/// первой), слово по умолчанию (`span-all`, в запросе `any`) рядом с неповторяемым
/// опускается.
pub(super) fn position_area(p: &mut P, ctx: &Context, allow_any: bool) -> R<Value> {
    let mut first = area_keyword(p, ctx, allow_any)?;
    let Some(mut second) = area_keyword(p, ctx, allow_any) else {
        return Some(Value::Ident(first.0));
    };
    if matches!(first.1, Axis::Vertical | Axis::Inline | Axis::SelfInline)
        || matches!(second.1, Axis::Horizontal | Axis::Block | Axis::SelfBlock)
    {
        std::mem::swap(&mut first, &mut second);
    }
    if !compatible(first.1, second.1) {
        return None;
    }
    let (a, b) = (first.0, second.0);
    if a == b {
        return Some(Value::Ident(a));
    }
    let default = if allow_any { K::Any } else { K::SpanAll };
    if a == default && !repeated(b) {
        return Some(Value::Ident(b));
    }
    if b == default && !repeated(a) {
        return Some(Value::Ident(a));
    }
    Some(Value::List(Sep::Space, vec![Value::Ident(a), Value::Ident(b)]))
}
