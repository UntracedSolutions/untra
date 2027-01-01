// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/properties/):
//   css_parsing_utils.cc (ConsumeFilterFunctionList, ConsumeFilterFunction,
//     ShouldClampFilterFunctionArgument)

//! Грамматика `filter` и `backdrop-filter`.

use cssparser::{ParseError, Token};

use super::misc::url;
use super::shadow::{self, InsetAndSpread};
use super::{Bound, Context, P, R, ident_value, length_percent, number, percent};
use crate::keywords::ValueId as K;
use crate::value::{Sep, Unit, Value};

/// `ConsumeFilterFunctionList`: `none | [<url> | <filter-function>]+`.
pub(super) fn filter_list(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    let mut list = Vec::new();
    while !p.is_exhausted() {
        list.push(url(p).or_else(|| filter_function(p, ctx))?);
    }
    (!list.is_empty()).then_some(Value::List(Sep::Space, list))
}

/// `ConsumeFilterFunction`: функции `invert`…`drop-shadow`. Пустые скобки допустимы (кроме
/// `drop-shadow`) и дают функцию без аргумента.
fn filter_function(p: &mut P, ctx: &Context) -> R<Value> {
    p.try_parse(|p| {
        let id = match p.next() {
            Ok(Token::Function(name)) => K::from_name(name),
            _ => None,
        }
        .filter(|id| id.between(K::Invert, K::DropShadow))
        .ok_or(())?;
        p.parse_nested_block(|p| {
            filter_args(id, p, ctx)
                .filter(|_| p.is_exhausted())
                .map(|args| Value::Function(id, args))
                .ok_or_else(|| ParseError::<()>::custom(()))
        })
        .map_err(|_| ())
    })
    .ok()
}

fn filter_args(id: K, p: &mut P, ctx: &Context) -> R<Vec<Value>> {
    if id == K::DropShadow {
        return Some(vec![shadow::single(p, ctx, InsetAndSpread::Forbid)?]);
    }
    if p.is_exhausted() {
        return Some(Vec::new());
    }
    let v = match id {
        // `ConsumeAngle` с нулём без единицы.
        K::HueRotate => super::gradient::angle(p)?,
        // Стандартный режим: число без единицы — только ноль.
        K::Blur => length_percent(p, ctx, Bound::NonNegative, false)?,
        _ => {
            let v = percent(p, Bound::NonNegative).or_else(|| number(p, Bound::NonNegative))?;
            // `ShouldClampFilterFunctionArgument`: литерал больше 100% или 1 — сам предел;
            // выражения ограничиваются при вычислении.
            if matches!(id, K::Grayscale | K::Invert | K::Opacity | K::Sepia) {
                match v {
                    Value::Numeric(n, Unit::Percent) if n > 100.0 => {
                        Value::Numeric(100.0, Unit::Percent)
                    }
                    Value::Numeric(n, Unit::Number) if n > 1.0 => Value::Numeric(1.0, Unit::Number),
                    v => v,
                }
            } else {
                v
            }
        }
    };
    Some(vec![v])
}
