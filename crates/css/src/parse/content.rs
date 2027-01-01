// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/properties/):
//   longhands/longhands_custom.cc (ParseContentValue, ConsumeCounterContent, Quotes)
//   css_parsing_utils.cc (ConsumeCounter, ConsumeCounters)
//   css/css_counter_content_value.cc (CustomCSSText)

//! Грамматики `content`, `quotes`, `counter-reset`, `counter-increment`, `counter-set`.

use super::{Context, P, R, custom_ident, function, ident_in, integer, peek_id, slash};
use crate::keywords::ValueId as K;
use crate::value::{Sep, Unit, Value};

fn string(p: &mut P) -> R<Value> {
    p.try_parse(|p| p.expect_string().map(|s| Value::String(s.to_string())))
        .ok()
}

/// `ConsumeCounterContent`: `counter(<имя> [, <стиль>]?)`, `counters(<имя>, <строка> [, <стиль>]?)`.
/// Стиль `decimal` и пустой разделитель не хранятся: так их выводит `CustomCSSText`.
/// `symbols()` не разбирается.
fn counter_content(p: &mut P, ctx: &Context) -> R<Value> {
    let args = |p: &mut P, counters: bool| {
        let mut args = vec![custom_ident(p, ctx)?];
        if counters {
            p.expect_comma().ok()?;
            args.push(string(p)?);
        }
        if p.try_parse(|p| p.expect_comma()).is_ok() {
            let style = match ident_in(p, ctx, &[K::None]) {
                Some(_) => Value::CustomIdent("none".into()),
                None => super::misc::counter_style_name(p, ctx)?,
            };
            if !matches!(&style, Value::CustomIdent(s) if s == "decimal") {
                args.push(style);
            }
        }
        Some(args)
    };
    if let Some(v) = function(p, K::Counter, |p| args(p, false)) {
        return Some(Value::Function(K::Counter, v));
    }
    let mut v = function(p, K::Counters, |p| args(p, true))?;
    if matches!(&v[1], Value::String(s) if s.is_empty()) {
        v.remove(1);
        return Some(Value::Function(K::Counter, v));
    }
    Some(Value::Function(K::Counters, v))
}

/// `ParseContentValue`: `none | normal | [<image> | <quote> | <string> | <counter>]+
/// [ / [<string> | <counter>]+ ]?`. Список — всегда `Slash` из списков `Space` (второй —
/// замещающий текст). `attr()` — подстановка, сюда не доходит.
pub(super) fn content(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(id) = ident_in(p, ctx, &[K::None, K::Normal]) {
        return Some(Value::Ident(id));
    }
    let quotes = [K::OpenQuote, K::CloseQuote, K::NoOpenQuote, K::NoCloseQuote];
    let mut items = Vec::new();
    while let Some(v) = super::misc::image(p, ctx)
        .or_else(|| ident_in(p, ctx, &quotes).map(Value::Ident))
        .or_else(|| string(p))
        .or_else(|| counter_content(p, ctx))
    {
        items.push(v);
    }
    if items.is_empty() {
        return None;
    }
    let mut out = vec![Value::List(Sep::Space, items)];
    if slash(p) {
        let mut alt = Vec::new();
        while let Some(v) = counter_content(p, ctx).or_else(|| string(p)) {
            alt.push(v);
        }
        if alt.is_empty() {
            return None;
        }
        out.push(Value::List(Sep::Space, alt));
    }
    Some(Value::List(Sep::Slash, out))
}

/// `Quotes::ParseSingleValue`: `auto | none | [<string> <string>]+`.
pub(super) fn quotes(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(id) = ident_in(p, ctx, &[K::Auto, K::None]) {
        return Some(Value::Ident(id));
    }
    let mut items = Vec::new();
    while let Some(s) = string(p) {
        items.push(s);
    }
    (!items.is_empty() && items.len().is_multiple_of(2)).then_some(Value::List(Sep::Space, items))
}

/// `ConsumeCounters`: `none | [<имя> <integer>?]+`; список — пары «имя, число». `reversed()` —
/// за признаком, в stable выключен: не разбирается.
pub(super) fn counters(p: &mut P, ctx: &Context, default: f64) -> R<Value> {
    if let Some(id) = ident_in(p, ctx, &[K::None]) {
        return Some(Value::Ident(id));
    }
    let mut items = Vec::new();
    while peek_id(p) != Some(K::None)
        && let Some(name) = custom_ident(p, ctx)
    {
        items.push(name);
        items.push(integer(p).unwrap_or(Value::Numeric(default, Unit::Integer)));
    }
    (!items.is_empty()).then_some(Value::List(Sep::Space, items))
}
