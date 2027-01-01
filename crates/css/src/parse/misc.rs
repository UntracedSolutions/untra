// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/properties/):
//   longhands/longhands_custom.cc (ParseSingleValue: AspectRatio, ListStyleType, VerticalAlign,
//     WebkitBorderHorizontalSpacing, WebkitBorderVerticalSpacing, WebkitLocale, BackgroundImage,
//     ScrollbarColor, ScrollbarGutter)
//   css_parsing_utils.cc (ConsumeImageSet, ConsumeImageSetOption, ConsumeImageSetType,
//     ConsumeResolution, ConsumeRatio, ConsumeCounterStyleName,
//     ShouldLowerCaseCounterStyleNameOnParse, ConsumeImageOrNone, ConsumeUrlAsToken)
//   css_parser_fast_paths.cc (IsValidKeywordPropertyAndValue: resize)
//   css/ua_counter_style_map.cc (имена предопределённых счётчиков)

//! Грамматики `vertical-align`, `aspect-ratio`, `background-image`, `list-style-type`,
//! `-webkit-locale`, `scrollbar-gutter`, `scrollbar-color`, `resize` и промежутков ячеек таблицы.

use cssparser::Token;

use super::{
    Bound, Context, P, R, color, ident, ident_in, is_css_wide_in, keyword_of, length_percent, number,
};
use crate::PropertyId as Id;
use crate::calc::{CalcCategory, ValueRange};
use crate::keywords::ValueId as K;
use crate::value::{Sep, Unit, Value};

/// `VerticalAlign::ParseSingleValue`: слова `baseline`…`-webkit-baseline-middle`, иначе длина или
/// процент (в quirks — число без единицы как `px`).
pub(super) fn vertical_align(p: &mut P, ctx: &Context) -> R<Value> {
    if let Ok(id) = p.try_parse(|p| {
        ident(p, ctx).filter(|id| id.between(K::Baseline, K::WebkitBaselineMiddle)).ok_or(())
    }) {
        return Some(Value::Ident(id));
    }
    length_percent(p, ctx, Bound::All, true).or_else(|| super::unitless_quirk(p, ctx, true, Bound::All))
}

/// `ConsumeRatio`: `<number [0,∞]> [ / <number [0,∞]> ]?`; без знаменателя — `1`.
fn ratio(p: &mut P) -> R<Value> {
    p.try_parse(|p| {
        let first = number(p, Bound::NonNegative).ok_or(())?;
        let second = if p.try_parse(|p| p.expect_delim('/')).is_ok() {
            number(p, Bound::NonNegative).ok_or(())?
        } else {
            Value::Numeric(1.0, Unit::Integer)
        };
        Ok::<_, ()>(Value::List(Sep::Slash, vec![first, second]))
    })
    .ok()
}

/// `AspectRatio::ParseSingleValue`: `auto | auto <ratio> | <ratio> auto | <ratio>`.
pub(super) fn aspect_ratio(p: &mut P, ctx: &Context) -> R<Value> {
    let mut auto = ident_in(p, ctx, &[K::Auto]).map(Value::Ident);
    let Some(ratio) = ratio(p) else { return auto };
    if auto.is_none() {
        auto = ident_in(p, ctx, &[K::Auto]).map(Value::Ident);
    }
    Some(match auto {
        Some(a) => Value::List(Sep::Space, vec![a, ratio]),
        None => ratio,
    })
}

/// `ConsumeUrlAsToken`: `url(…)` без кавычек или `url("…")`.
pub(super) fn url(p: &mut P) -> R<Value> {
    p.try_parse(|p| {
        let s = match p.next().map_err(|_| ())? {
            Token::UnquotedUrl(s) => s.to_string(),
            Token::Function(f) if f.eq_ignore_ascii_case("url") => p
                .parse_nested_block(|p| {
                    p.expect_string().map(|s| s.to_string()).map_err(Into::into)
                })
                .map_err(|_: cssparser::ParseError<()>| ())?,
            _ => return Err(()),
        };
        Ok(Value::Function(K::Url, vec![Value::String(s)]))
    })
    .ok()
}

/// `ConsumeImageOrNone`: `none | <image>` (из `<image>` — `url()` и градиенты).
pub(super) fn image_or_none(p: &mut P, ctx: &Context) -> R<Value> {
    ident_in(p, ctx, &[K::None])
        .map(Value::Ident)
        .or_else(|| image(p, ctx))
}

/// `ConsumeImage`: `url()`, градиент, `image-set()`, `light-dark()`.
pub(super) fn image(p: &mut P, ctx: &Context) -> R<Value> {
    image_at(p, ctx, 0)
}

fn image_at(p: &mut P, ctx: &Context, depth: u32) -> R<Value> {
    url(p)
        .or_else(|| super::gradient::gradient(p, ctx))
        .or_else(|| image_set(p, ctx, depth))
        .or_else(|| light_dark_image(p, ctx, depth))
}

/// `light-dark()` изображений: обе ветви — `<image> | none`.
fn light_dark_image(p: &mut P, ctx: &Context, depth: u32) -> R<Value> {
    super::color::light_dark_of(p, depth, |p| {
        ident_in(p, ctx, &[K::None]).map(Value::Ident).or_else(|| image_at(p, ctx, depth + 1))
    })
}

/// `ColorScheme::ParseSingleValue`: `normal` — только один; `only` впереди переносится в конец, а
/// после имён завершает список; прочие имена — `<custom-ident>`.
pub(super) fn color_scheme(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(id) = ident_in(p, ctx, &[K::Normal]) {
        return Some(Value::Ident(id));
    }
    let mut only = false;
    let mut names = Vec::new();
    while !p.is_exhausted() {
        if super::peek_id(p) == Some(K::Normal) {
            return None;
        }
        if ident_in(p, ctx, &[K::Only]).is_some() {
            if only {
                return None;
            }
            only = true;
            if names.is_empty() {
                continue;
            }
            break;
        }
        let name = ident_in(p, ctx, &[K::Dark, K::Light]).map(Value::Ident);
        let Some(name) = name.or_else(|| super::custom_ident(p, ctx)) else { break };
        names.push(name);
    }
    if names.is_empty() {
        return None;
    }
    if only {
        names.push(Value::Ident(K::Only));
    }
    Some(Value::List(Sep::Space, names))
}

/// `ConsumeImageSetType`: `type(<string>)`.
fn image_set_type(p: &mut P) -> R<Value> {
    p.try_parse(|p| {
        match p.next().map_err(|_| ())? {
            Token::Function(f) if f.eq_ignore_ascii_case("type") => {}
            _ => return Err(()),
        }
        p.parse_nested_block(|p| {
            let s = p.expect_string().map(|s| s.to_string())?;
            p.expect_exhausted()?;
            Ok(Value::Function(K::Type, vec![Value::String(s)]))
        })
        .map_err(|_: cssparser::ParseError<()>| ())
    })
    .ok()
}

/// `ConsumeResolution`: неотрицательный литерал или математическая функция категории разрешения;
/// значение функции при разборе может быть неизвестно (`sign()` длин окна).
pub(super) fn resolution(p: &mut P) -> R<Value> {
    super::with_start(p, |p, start| match *p.next().map_err(|_| ())? {
        Token::Dimension { value, ref unit, .. } if value >= 0.0 => {
            match Unit::from_dimension(unit) {
                Some(u @ Unit::Resolution(_)) => Ok(Value::Numeric(super::exact(p, start, value, 1.0), u)),
                _ => Err(()),
            }
        }
        _ => Err(()),
    })
    .ok()
    .or_else(|| super::math(p, false, ValueRange::NonNegative, &[CalcCategory::Resolution]))
}

/// `ConsumeImageSetOption`: изображение (`url()`, строка, градиент, `light-dark()`), затем `type()` и
/// разрешение в любом порядке; разрешение по умолчанию — `1x`.
fn image_set_option(p: &mut P, ctx: &Context, depth: u32) -> R<Value> {
    let image = url(p)
        .or_else(|| {
            p.try_parse(|p| p.expect_string().map(|s| s.to_string()))
                .ok()
                .map(|s| Value::Function(K::Url, vec![Value::String(s)]))
        })
        .or_else(|| super::gradient::gradient(p, ctx))
        .or_else(|| light_dark_image(p, ctx, depth))?;
    let mut ty = image_set_type(p);
    let res = resolution(p);
    // `ConsumeImageSetOption`: разрешение с неизвестным при разборе значением недопустимо
    // (crbug.com/410746569).
    if matches!(&res, Some(Value::Math(m)) if m.value_if_known().is_none()) {
        return None;
    }
    if ty.is_none() {
        ty = image_set_type(p);
    }
    let mut parts = vec![image, res.unwrap_or(Value::Numeric(1.0, Unit::Resolution("x")))];
    parts.extend(ty);
    Some(Value::List(Sep::Space, parts))
}

/// `ConsumeImageSet`: `image-set()` и `-webkit-image-set()`; значение всегда `image-set(…)`
/// (`CSSImageSetValue::CustomCSSText`).
fn image_set(p: &mut P, ctx: &Context, depth: u32) -> R<Value> {
    p.try_parse(|p| {
        match p.next().map_err(|_| ())? {
            Token::Function(f)
                if f.eq_ignore_ascii_case("image-set")
                    || f.eq_ignore_ascii_case("-webkit-image-set") => {}
            _ => return Err(()),
        }
        p.parse_nested_block(|p| {
            let mut opts = Vec::new();
            loop {
                opts.push(image_set_option(p, ctx, depth).ok_or_else(|| cssparser::ParseError::<()>::custom(()))?);
                if p.try_parse(|p| p.expect_comma()).is_err() {
                    break;
                }
            }
            if !p.is_exhausted() {
                return Err(cssparser::ParseError::<()>::custom(()));
            }
            Ok(Value::Function(K::ImageSet, opts))
        })
        .map_err(|_: cssparser::ParseError<()>| ())
    })
    .ok()
}

/// Имена счётчиков `ua_counter_style_map.cc`: при разборе приводятся к нижнему регистру.
const UA_COUNTER_STYLES: &[&str] = &[
    "decimal", "decimal-leading-zero", "arabic-indic", "armenian", "upper-armenian",
    "lower-armenian", "bengali", "cambodian", "khmer", "cjk-decimal", "devanagari", "georgian",
    "gujarati", "gurmukhi", "hebrew", "kannada", "lao", "malayalam", "mongolian", "myanmar",
    "oriya", "persian", "lower-roman", "upper-roman", "tamil", "telugu", "thai", "tibetan",
    "lower-alpha", "lower-latin", "upper-alpha", "upper-latin", "lower-greek", "hiragana",
    "hiragana-iroha", "katakana", "katakana-iroha", "disc", "circle", "square",
    "disclosure-open", "disclosure-closed", "cjk-earthly-branch", "cjk-heavenly-stem",
    "japanese-informal", "japanese-formal", "korean-hangul-formal", "korean-hanja-informal",
    "korean-hanja-formal", "simp-chinese-informal", "simp-chinese-formal",
    "trad-chinese-informal", "trad-chinese-formal", "cjk-ideographic", "ethiopic-numeric",
    "ethiopic-halehame", "ethiopic-halehame-am", "ethiopic-halehame-ti-er",
    "ethiopic-halehame-ti-et", "hangul", "hangul-consonant", "urdu",
];

/// `ListStyle::ParseShorthand`: `none` без явного типа — тип, иначе картинка.
pub(super) fn list_style(p: &mut P, ctx: &Context) -> R<super::Parsed> {
    let (mut none, mut position, mut image, mut ty) = (None, None, None, None);
    while !p.is_exhausted() {
        if none.is_none() {
            none = ident_in(p, ctx, &[K::None]).map(Value::Ident);
            if none.is_some() {
                continue;
            }
        }
        if position.is_none() {
            position = super::longhand(Id::ListStylePosition, p, ctx);
            if position.is_some() {
                continue;
            }
        }
        if image.is_none() {
            image = image_or_none(p, ctx);
            if image.is_some() {
                continue;
            }
        }
        if ty.is_none() {
            ty = list_style_type(p, ctx);
            if ty.is_some() {
                continue;
            }
        }
        break;
    }
    if none.is_some() {
        if ty.is_none() {
            ty = none;
        } else if image.is_none() {
            image = none;
        } else {
            return None;
        }
    }
    if position.is_none() && image.is_none() && ty.is_none() {
        return None;
    }
    let initial = || Value::Ident(K::Initial);
    Some(vec![
        (Id::ListStylePosition, position.unwrap_or_else(initial)),
        (Id::ListStyleImage, image.unwrap_or_else(initial)),
        (Id::ListStyleType, ty.unwrap_or_else(initial)),
    ])
}

/// `ListStyleType::ParseSingleValue`: `none`, имя счётчика (`<custom-ident>`, кроме `none`),
/// иначе строка. `symbols()` не разбирается.
pub(super) fn list_style_type(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_in(p, ctx, &[K::None]) {
        return Some(Value::Ident(v));
    }
    counter_style_name(p, ctx).or_else(|| {
        p.try_parse(|p| p.expect_string().map(|s| Value::String(s.to_string())))
            .ok()
    })
}

/// `ConsumeCounterStyleName`: `<custom-ident>`, кроме `none`; имена Chrome — строчными.
pub(super) fn counter_style_name(p: &mut P, ctx: &Context) -> R<Value> {
    p.try_parse(|p| {
        let s = p.expect_ident().map_err(|_| ())?;
        if K::from_name(s).is_some_and(|id| is_css_wide_in(id, ctx))
            || s.eq_ignore_ascii_case("default")
            || s.eq_ignore_ascii_case("none")
        {
            return Err(());
        }
        let lower = s.to_ascii_lowercase();
        let name = if !ctx.ua_sheet && UA_COUNTER_STYLES.contains(&lower.as_str()) {
            lower
        } else {
            s.to_string()
        };
        Ok(Value::CustomIdent(name))
    })
    .ok()
}

/// `WebkitLocale::ParseSingleValue`: `auto | <string>`.
pub(super) fn locale(p: &mut P, ctx: &Context) -> R<Value> {
    ident_in(p, ctx, &[K::Auto]).map(Value::Ident).or_else(|| {
        p.try_parse(|p| p.expect_string().map(|s| Value::String(s.to_string())))
            .ok()
    })
}

/// `ScrollbarGutter::ParseSingleValue`: `auto | stable && both-edges?`; `both-edges` без
/// `stable` недопустимо, значение — `stable` или список `stable both-edges`.
pub(super) fn scrollbar_gutter(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_in(p, ctx, &[K::Auto]) {
        return Some(Value::Ident(v));
    }
    let (mut stable, mut both_edges) = (false, false);
    loop {
        if !stable && ident_in(p, ctx, &[K::Stable]).is_some() {
            stable = true;
        } else if !both_edges && ident_in(p, ctx, &[K::BothEdges]).is_some() {
            both_edges = true;
        } else {
            break;
        }
    }
    if !stable {
        return None;
    }
    Some(if both_edges {
        Value::List(Sep::Space, vec![Value::Ident(K::Stable), Value::Ident(K::BothEdges)])
    } else {
        Value::Ident(K::Stable)
    })
}

/// `ScrollbarColor::ParseSingleValue`: `auto | <color>{2}`.
pub(super) fn scrollbar_color(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_in(p, ctx, &[K::Auto]) {
        return Some(Value::Ident(v));
    }
    let thumb = color(p, ctx)?;
    let track = color(p, ctx)?;
    Some(Value::List(Sep::Space, vec![thumb, track]))
}

/// `resize` (`CSSParserFastPaths::IsValidKeywordPropertyAndValue`): к словам свойства —
/// `-internal-textarea-auto` листа UA и `auto` с флагом `CSSResizeAuto`.
pub(super) fn resize(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_in(p, ctx, &[K::InternalTextareaAuto]) {
        return Some(Value::Ident(v));
    }
    if (ctx.enabled)("CSSResizeAuto") && let Some(v) = ident_in(p, ctx, &[K::Auto]) {
        return Some(Value::Ident(v));
    }
    keyword_of(Id::Resize, p, ctx)
}

/// `WebkitBorder{Horizontal,Vertical}Spacing`: неотрицательная длина.
pub(super) fn border_spacing(p: &mut P, ctx: &Context) -> R<Value> {
    length_percent(p, ctx, Bound::NonNegative, false)
}

/// `BorderSpacing::ParseShorthand`: `<length [0,∞]>{1,2}` с `UnitlessQuirk::kAllow`; второе
/// значение по умолчанию равно первому.
pub(super) fn border_spacing_shorthand(p: &mut P, ctx: &Context) -> R<super::Parsed> {
    let one = |p: &mut P| {
        length_percent(p, ctx, Bound::NonNegative, false)
            .or_else(|| super::unitless_quirk(p, ctx, true, Bound::NonNegative))
    };
    let h = one(p)?;
    let v = one(p).unwrap_or_else(|| h.clone());
    Some(vec![
        (crate::PropertyId::WebkitBorderHorizontalSpacing, h),
        (crate::PropertyId::WebkitBorderVerticalSpacing, v),
    ])
}
