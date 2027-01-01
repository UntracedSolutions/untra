// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/):
//   properties/css_parsing_utils.cc (ConsumeShadow, ParseSingleShadow)

//! Грамматика `box-shadow`, `text-shadow` и тени `drop-shadow()`.

use super::{Bound, Context, P, R, color, ident_value, length_percent};
use crate::keywords::ValueId as K;
use crate::value::{Sep, Value};

/// `AllowInsetAndSpread`.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum InsetAndSpread {
    Allow,
    Forbid,
}

/// `ConsumeShadow`: `none` или тени через запятую — всегда список, и из одной тени.
pub(super) fn list(p: &mut P, ctx: &Context, extra: InsetAndSpread) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    let mut items = Vec::new();
    loop {
        items.push(single(p, ctx, extra)?);
        if p.try_parse(|p| p.expect_comma()).is_err() {
            return Some(Value::List(Sep::Comma, items));
        }
    }
}

/// `ParseSingleShadow`: два смещения, необязательные неотрицательный радиус размытия и
/// распространение подряд; цвет и `inset` — до или после них, в любом порядке. Части — в порядке
/// записи `getComputedStyle` и `style`: цвет, длины, `inset`; пропущенные не дописываются.
pub(super) fn single(p: &mut P, ctx: &Context, extra: InsetAndSpread) -> R<Value> {
    let allow = extra == InsetAndSpread::Allow;
    let inset = |p: &mut P| if allow { ident_value(p, ctx, &[K::Inset]) } else { None };
    let mut c = color(p, ctx);
    let mut style = inset(p);
    if style.is_some() && c.is_none() {
        c = color(p, ctx);
    }
    let x = length_percent(p, ctx, Bound::All, false)?;
    let y = length_percent(p, ctx, Bound::All, false)?;
    let blur = length_percent(p, ctx, Bound::NonNegative, false);
    let spread = if allow && blur.is_some() { length_percent(p, ctx, Bound::All, false) } else { None };
    if c.is_none() {
        c = color(p, ctx);
    }
    if style.is_none() {
        style = inset(p);
        if style.is_some() && c.is_none() {
            c = color(p, ctx);
        }
    }
    let parts = c.into_iter().chain([x, y]).chain(blur).chain(spread).chain(style).collect();
    Some(Value::List(Sep::Space, parts))
}
