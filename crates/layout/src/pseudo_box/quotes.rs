// Copyright 2023 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file of Chromium.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/css/
//   style_containment_scope.cc (`ComputeInitialQuoteDepth`, `UpdateQuotesRecursively`: глубина
//   внутри `contain: style` начинается с внешней и наружу не выходит).
// `layout_quote.cc` и `quotes_data.cc` Blink — LGPL (ADR 010 п. 3): кавычки написаны по
// CSS Generated Content 3 §2.2 (глубина вложенности, последняя пара для глубины больше числа
// пар, `close-quote` на нулевой глубине — пусто).

//! Кавычки `content`: `open-quote`, `close-quote`, `no-open-quote`, `no-close-quote`. Глубина —
//! по порядку дерева.

use untra_css::{PropertyId as P, Value, ValueId as K};
use untra_style::ComputedStyle;

/// Кавычки Chrome без языка: U+201C U+201D, U+2018 U+2019.
const BASIC: [(&str, &str); 2] = [("\u{201C}", "\u{201D}"), ("\u{2018}", "\u{2019}")];

/// Пары кавычек стиля: `quotes: none` — пусто, `auto` — `BASIC` (кавычки языка из данных ICU,
/// Blink `LayoutLocale::GetQuotesData`, — долг, `SPEC.md`).
fn pairs(cs: &ComputedStyle) -> Vec<(String, String)> {
    match cs.get(P::Quotes) {
        Some(Value::Ident(K::None)) => Vec::new(),
        Some(Value::List(_, l)) => l
            .chunks(2)
            .filter_map(|p| match p {
                [Value::String(a), Value::String(b)] => Some((a.clone(), b.clone())),
                _ => None,
            })
            .collect(),
        _ => BASIC
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect(),
    }
}

/// Текст кавычки `kind` при глубине `depth` и следующая глубина.
pub(crate) fn quote(cs: &ComputedStyle, kind: K, depth: i32) -> (String, i32) {
    let pick = |i: i32, open: bool| {
        let p = pairs(cs);
        if i < 0 || p.is_empty() {
            return String::new();
        }
        let (a, b) = &p[(i as usize).min(p.len() - 1)];
        if open { a.clone() } else { b.clone() }
    };
    match kind {
        K::OpenQuote => (pick(depth, true), depth + 1),
        K::NoOpenQuote => (String::new(), depth + 1),
        K::CloseQuote => (pick(depth - 1, false), (depth - 1).max(0)),
        _ => (String::new(), (depth - 1).max(0)),
    }
}
