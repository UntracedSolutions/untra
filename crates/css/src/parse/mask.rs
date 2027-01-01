// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/):
//   properties/css_parsing_utils.cc (ConsumeCoordBox, ConsumeCoordBoxOrNoClip,
//     ConsumePrefixedBackgroundBox, ConsumeMaskComposite, ConsumePrefixedMaskComposite,
//     ConsumeMaskMode, ParseMaskSize, ParseBackgroundOrMask — ветка `mask`)
//   properties/longhands/longhands_custom.cc (MaskImage, MaskMode, MaskClip, MaskComposite,
//     MaskOrigin, MaskRepeat, MaskSize, WebkitMaskPositionX/Y: ParseSingleValue, InitialValue)
//   properties/shorthands/shorthands_custom.cc (Mask, MaskPosition)
//   style_property_serializer.cc (GetLayeredShorthandValue — ветка `mask`,
//     SerializeMaskOriginAndClip)

//! Разбор и сериализация `mask`, `mask-position` и longhands слоёв маски (`mask-image`,
//! `-webkit-mask-position-x/y`, `mask-size`, `mask-repeat`, `mask-origin`, `mask-clip`,
//! `mask-composite`, `mask-mode`). Слои — как у фона; `-webkit-*` алиасы разбирают значения
//! clip/origin/composite в прежней (префиксной) грамматике (`UseAliasParsing`).

use super::background::{comma_list, peek_comma, position, position_longhand, position_with, repeat, single_or_list, size};
use super::{Context, P, Parsed, R, ident, misc, slash};
use crate::PropertyId as Id;
use crate::keywords::ValueId as K;
use crate::value::{Sep, Unit, Value};

/// Слово, подошедшее под `pred`; иначе позиция не меняется (`ConsumeIdent<…>`/`ConsumeIdentRange`).
fn ident_where(p: &mut P, ctx: &Context, pred: impl Fn(K) -> bool) -> R<Value> {
    p.try_parse(|p| ident(p, ctx).filter(|&id| pred(id)).map(Value::Ident).ok_or(()))
        .ok()
}

/// `ConsumeCoordBox`.
fn coord_box(p: &mut P, ctx: &Context) -> R<Value> {
    ident_where(p, ctx, |id| {
        matches!(
            id,
            K::ContentBox | K::PaddingBox | K::BorderBox | K::FillBox | K::StrokeBox | K::ViewBox
        )
    })
}

/// `ConsumeCoordBoxOrNoClip`.
fn coord_box_or_no_clip(p: &mut P, ctx: &Context) -> R<Value> {
    ident_where(p, ctx, |id| id == K::NoClip).or_else(|| coord_box(p, ctx))
}

/// `ConsumePrefixedBackgroundBox`: `border | border-box | content | content-box | padding |
/// padding-box` и, если разрешено, `text`.
fn prefixed_box(p: &mut P, ctx: &Context, allow_text: bool) -> R<Value> {
    ident_where(p, ctx, |id| id.between(K::Border, K::PaddingBox) || (allow_text && id == K::Text))
}

fn clip(p: &mut P, ctx: &Context, alias: bool) -> R<Value> {
    if alias { prefixed_box(p, ctx, true) } else { coord_box_or_no_clip(p, ctx) }
}

fn origin(p: &mut P, ctx: &Context, alias: bool) -> R<Value> {
    if alias { prefixed_box(p, ctx, false) } else { coord_box(p, ctx) }
}

/// `ConsumeMaskComposite` / `ConsumePrefixedMaskComposite` (`clear … plus-lighter`).
fn composite(p: &mut P, ctx: &Context, alias: bool) -> R<Value> {
    if alias {
        ident_where(p, ctx, |id| id.between(K::Clear, K::PlusLighter))
    } else {
        ident_where(p, ctx, |id| {
            matches!(id, K::Add | K::Subtract | K::Intersect | K::Exclude)
        })
    }
}

/// `ConsumeMaskMode`.
fn mode(p: &mut P, ctx: &Context) -> R<Value> {
    ident_where(p, ctx, |id| matches!(id, K::Alpha | K::Luminance | K::MatchSource))
}

/// Longhands слоёв маски; `alias` — разбор через `-webkit-*` имя.
pub(super) fn longhand(prop: Id, p: &mut P, ctx: &Context, alias: bool) -> R<Value> {
    match prop {
        Id::MaskImage => comma_list(p, |p| misc::image_or_none(p, ctx)),
        Id::WebkitMaskPositionX => {
            comma_list(p, |p| position_longhand(p, ctx, K::Left, K::Right))
        }
        Id::WebkitMaskPositionY => {
            comma_list(p, |p| position_longhand(p, ctx, K::Top, K::Bottom))
        }
        Id::MaskSize => comma_list(p, |p| size(p, ctx)),
        Id::MaskRepeat => comma_list(p, |p| repeat(p, ctx)),
        Id::MaskOrigin => comma_list(p, |p| origin(p, ctx, alias)),
        Id::MaskClip => comma_list(p, |p| clip(p, ctx, alias)),
        Id::MaskComposite => comma_list(p, |p| composite(p, ctx, alias)),
        Id::MaskMode => comma_list(p, |p| mode(p, ctx)),
        _ => None,
    }
}

/// `MaskPosition::ParseShorthand` (`ParseBackgroundOrMaskPosition`).
pub(super) fn mask_position(p: &mut P, ctx: &Context, alias: bool) -> R<Parsed> {
    let (mut xs, mut ys) = (Vec::new(), Vec::new());
    loop {
        let (x, y) = position_with(p, ctx, alias, true)?;
        xs.push(x);
        ys.push(y);
        if p.try_parse(|p| p.expect_comma()).is_err() {
            break;
        }
    }
    Some(vec![
        (Id::WebkitMaskPositionX, single_or_list(xs)),
        (Id::WebkitMaskPositionY, single_or_list(ys)),
    ])
}

/// `Longhand::InitialValue` longhands маски (шорткат подставляет их явно).
fn initial_of(prop: Id) -> Value {
    match prop {
        Id::WebkitMaskPositionX | Id::WebkitMaskPositionY => Value::Numeric(0.0, Unit::Percent),
        Id::MaskSize => Value::Ident(K::Auto),
        Id::MaskRepeat => Value::Ident(K::Repeat),
        Id::MaskOrigin | Id::MaskClip => Value::Ident(K::BorderBox),
        Id::MaskComposite => Value::Ident(K::Add),
        Id::MaskMode => Value::Ident(K::MatchSource),
        // `Longhand::InitialValue` по умолчанию — `CSSInitialValue`.
        _ => Value::Ident(K::Initial),
    }
}

/// `Mask::ParseShorthand` (`ParseBackgroundOrMask`, ветка `mask`): слои через запятую, в слое
/// компоненты в любом порядке.
pub(super) fn mask(p: &mut P, ctx: &Context, alias: bool) -> R<Parsed> {
    const N: usize = 9;
    let lh = Id::Mask.longhands();
    debug_assert_eq!(lh.len(), N);
    let mut cols: [Vec<Value>; N] = Default::default();
    loop {
        let mut parsed = [false; N];
        let mut origin_value: Option<Value> = None;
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
                    Id::WebkitMaskPositionX => {
                        let Some((x, y)) = position(p, ctx) else { continue };
                        position_parsed = true;
                        value_y = Some(y);
                        x
                    }
                    Id::WebkitMaskPositionY => continue,
                    Id::MaskSize => {
                        if !slash(p) {
                            continue;
                        }
                        match size(p, ctx) {
                            Some(v) if position_parsed => v,
                            _ => return None,
                        }
                    }
                    Id::MaskImage => match misc::image_or_none(p, ctx) {
                        Some(v) => v,
                        None => continue,
                    },
                    Id::MaskRepeat => match repeat(p, ctx) {
                        Some(v) => v,
                        None => continue,
                    },
                    Id::MaskOrigin => match self::origin(p, ctx, alias) {
                        Some(v) => v,
                        None => continue,
                    },
                    Id::MaskClip => match clip(p, ctx, alias) {
                        Some(v) => v,
                        None => continue,
                    },
                    Id::MaskComposite => match composite(p, ctx, alias) {
                        Some(v) => v,
                        None => continue,
                    },
                    Id::MaskMode => match mode(p, ctx) {
                        Some(v) => v,
                        None => continue,
                    },
                    _ => continue,
                };
                if lh[i] == Id::MaskOrigin {
                    origin_value = Some(value.clone());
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
        if !found_any {
            return None;
        }
        for i in 0..N {
            if parsed[i] {
                continue;
            }
            if lh[i] == Id::MaskClip && let Some(o) = &origin_value {
                cols[i].push(o.clone());
                continue;
            }
            cols[i].push(initial_of(lh[i]));
        }
        if p.try_parse(|p| p.expect_comma()).is_err() {
            break;
        }
    }
    Some(lh.iter().zip(cols).map(|(&l, col)| (l, single_or_list(col))).collect())
}

fn is_zero_percent(v: &Value) -> bool {
    matches!(v, Value::Numeric(n, Unit::Percent) if *n == 0.0)
}

fn word(v: &Value, default: K) -> K {
    match v {
        Value::Ident(id) if *id != K::Initial => *id,
        _ => default,
    }
}

/// `SerializeMaskOriginAndClip`.
fn origin_and_clip(out: &mut String, origin: K, clip: K) {
    if origin == K::BorderBox && clip == K::BorderBox {
        return;
    }
    if !out.is_empty() {
        out.push(' ');
    }
    if origin == clip {
        out.push_str(origin.name());
    } else if origin == K::BorderBox && clip == K::NoClip {
        out.push_str(clip.name());
    } else {
        out.push_str(origin.name());
        out.push(' ');
        out.push_str(clip.name());
    }
}

/// `GetLayeredShorthandValue(maskShorthand())`: значения `vals` — в порядке longhands `mask`.
pub(crate) fn serialize(vals: &[&Value]) -> String {
    let layers = vals
        .iter()
        .map(|v| match v {
            Value::List(Sep::Comma, l) => l.len(),
            _ => 1,
        })
        .max()
        .unwrap_or(1);
    let lh = Id::Mask.longhands();
    let mut result = String::new();
    for layer in 0..layers {
        let mut out = String::new();
        let (mut x_done, mut y_done) = (false, false);
        let mut position_x: Option<&Value> = None;
        let mut origin_id = K::BorderBox;
        for (&prop, &v) in lh.iter().zip(vals) {
            let value = match v {
                Value::List(Sep::Comma, l) => l.get(layer),
                v => (layer == 0).then_some(v),
            };
            let Some(value) = value else { continue };
            let mut omit = *value == Value::Ident(K::Initial);
            match prop {
                Id::MaskImage => omit |= *value == Value::Ident(K::None),
                Id::MaskOrigin => {
                    if let Value::Ident(id) = value
                        && *id != K::Initial
                    {
                        origin_id = *id;
                    }
                    omit = true;
                }
                Id::MaskClip => {
                    origin_and_clip(&mut out, origin_id, word(value, K::BorderBox));
                    omit = true;
                }
                Id::MaskComposite => omit |= *value == Value::Ident(K::Add),
                Id::MaskMode => omit |= *value == Value::Ident(K::MatchSource),
                Id::MaskRepeat => omit |= *value == Value::Ident(K::Repeat),
                Id::MaskSize => omit |= *value == Value::Ident(K::Auto),
                Id::WebkitMaskPositionX => {
                    omit = true;
                    position_x = Some(value);
                }
                Id::WebkitMaskPositionY => {
                    omit = true;
                    if let Some(x) = position_x
                        && (!is_zero_percent(x) || !is_zero_percent(value))
                    {
                        x_done = true;
                        y_done = true;
                        if !out.is_empty() {
                            out.push(' ');
                        }
                        out.push_str(&x.css_text());
                        out.push(' ');
                        out.push_str(&value.css_text());
                    }
                }
                _ => {}
            }
            if omit {
                continue;
            }
            if prop == Id::MaskSize {
                out.push_str(if x_done || y_done { " / " } else { " 0% 0% / " });
            } else if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&value.css_text());
        }
        if out.is_empty() {
            out.push_str("none");
        }
        if !result.is_empty() {
            result.push_str(", ");
        }
        result.push_str(&out);
    }
    result
}
