// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   core/css/parser/css_supports_parser.cc
//   core/css/parser/css_supports_parser.h (Result и операции над ним)
//   core/css/parser/css_at_rule_id.cc (CssAtRuleID для at-rule())
//   core/css/properties/css_parsing_utils.cc (ConsumeFontTechIdent, IsSupportedKeywordTech/Format)
//   core/css/parser/css_parser.cc (ParseSupportsCondition)

//! `CSS.supports(property, value)` и `CSS.supports(conditionText)`.

use cssparser::{Delimiter, ParseError, Parser, Token};

use crate::parse::{Context, custom_property_value, parse_value};
use crate::{NameMatch, PropertyId};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Res {
    Supported,
    Unsupported,
    ParseFailure,
}

impl Res {
    fn and(self, o: Res) -> Res {
        match (self, o) {
            (Res::ParseFailure, _) | (_, Res::ParseFailure) => Res::ParseFailure,
            (Res::Supported, Res::Supported) => Res::Supported,
            _ => Res::Unsupported,
        }
    }
    fn or(self, o: Res) -> Res {
        match (self, o) {
            (Res::ParseFailure, _) | (_, Res::ParseFailure) => Res::ParseFailure,
            (Res::Supported, _) | (_, Res::Supported) => Res::Supported,
            _ => Res::Unsupported,
        }
    }
    fn not(self) -> Res {
        match self {
            Res::Supported => Res::Unsupported,
            Res::Unsupported => Res::Supported,
            Res::ParseFailure => Res::ParseFailure,
        }
    }
}

/// `CSS.supports(property, value)`: имя — как `UnresolvedCSSPropertyID`, значение — разбор
/// значения этого свойства.
/// Пустая строка недопустима и для `--*` (`ParseValueForCustomProperty`).
pub fn supports_property(name: &str, value: &str, ctx: &Context) -> bool {
    !value.is_empty() && declaration_supported(name, value, ctx)
}

/// Объявление `name: value` (без `!important`) допустимо.
fn declaration_supported(name: &str, value: &str, ctx: &Context) -> bool {
    match PropertyId::parse_name(name, ctx.enabled, ctx.ua_sheet) {
        Some(NameMatch::Property(p)) => parse_value(p, value, ctx).is_some(),
        Some(NameMatch::Variable) => custom_property_value(value, ctx).is_some(),
        None => false,
    }
}

/// `CSS.supports(conditionText)` (Blink `CSSParser::ParseSupportsCondition`): условие
/// разбирается как обёрнутое в скобки — `(conditionText)`.
pub fn supports_condition(text: &str, ctx: &Context) -> bool {
    let wrapped = format!("({text})");
    let mut p = Parser::new(&wrapped);
    let r = condition(&mut p, ctx);
    r == Res::Supported && p.expect_exhausted().is_ok()
}

/// `CSSSupportsParser::ConsumeSupportsCondition` в потоке (prelude `@supports`, `supports()` у
/// `@import`): `Some(выполнено)`; `None` — ошибка разбора.
pub(crate) fn consume_condition(p: &mut Parser, ctx: &Context) -> Option<bool> {
    match condition(p, ctx) {
        Res::Supported => Some(true),
        Res::Unsupported => Some(false),
        Res::ParseFailure => None,
    }
}

fn ident_is(p: &mut Parser, word: &str) -> bool {
    p.try_parse(|p| match p.next() {
        Ok(Token::Ident(s)) if s.eq_ignore_ascii_case(word) => Ok(()),
        _ => Err(()),
    })
    .is_ok()
}

fn condition(p: &mut Parser, ctx: &Context) -> Res {
    if ident_is(p, "not") {
        return in_parens(p, ctx).not();
    }
    let mut r = in_parens(p, ctx);
    let peek = |p: &mut Parser, w: &str| {
        let s = p.state();
        let hit = ident_is(p, w);
        p.reset(&s);
        hit
    };
    if peek(p, "and") {
        while ident_is(p, "and") {
            r = r.and(in_parens(p, ctx));
        }
    } else if peek(p, "or") {
        while ident_is(p, "or") {
            r = r.or(in_parens(p, ctx));
        }
    }
    r
}

type Pe = ParseError<()>;

fn in_parens(p: &mut Parser, ctx: &Context) -> Res {
    let Some(_guard) = crate::nest::enter() else {
        return Res::ParseFailure;
    };
    // `( <supports-condition> )`.
    if p
        .try_parse(|p| {
            p.expect_parenthesis_block().map_err(|_| ())?;
            p.parse_nested_block(|p| {
                if condition(p, ctx) == Res::Supported {
                    p.expect_exhausted()?;
                    Ok(())
                } else {
                    Err::<(), Pe>(ParseError::custom(()))
                }
            })
            .map_err(|_| ())
        })
        .is_ok()
    {
        return Res::Supported;
    }
    // `( <declaration> )`.
    if p
        .try_parse(|p| {
            p.expect_parenthesis_block().map_err(|_| ())?;
            p.parse_nested_block(|p| -> Result<(), Pe> {
                let name = p.expect_ident()?.to_string();
                p.expect_colon()?;
                let value = p.parse_until_before(Delimiter::Bang, |p| -> Result<String, Pe> {
                    let start = p.position();
                    while p.next_including_whitespace_and_comments().is_ok() {}
                    Ok(p.slice_from(start).to_string())
                })?;
                if !p.is_exhausted() {
                    cssparser::parse_important(p)?;
                }
                p.expect_exhausted()?;
                if declaration_supported(&name, &value, ctx) {
                    Ok(())
                } else {
                    Err(ParseError::custom(()))
                }
            })
            .map_err(|_| ())
        })
        .is_ok()
    {
        return Res::Supported;
    }
    // `blink-feature(<ident>)` (`ConsumeBlinkFeatureFn`): только в таблице агента.
    if ctx.ua_sheet
        && p
            .try_parse(|p| match p.next() {
                Ok(Token::Function(name)) if name.eq_ignore_ascii_case("blink-feature") => p
                    .parse_nested_block(|p| {
                        let feature = p.expect_ident()?.to_string();
                        p.expect_exhausted()?;
                        if (ctx.enabled)(&feature) {
                            Ok(())
                        } else {
                            Err::<(), Pe>(ParseError::custom(()))
                        }
                    })
                    .map_err(|_| ()),
                _ => Err(()),
            })
            .is_ok()
    {
        return Res::Supported;
    }
    // `<supports-selector-fn>`: `selector(<complex-selector>)`.
    if p
        .try_parse(|p| match p.next() {
            Ok(Token::Function(name)) if name.eq_ignore_ascii_case("selector") => p
                .parse_nested_block(|p| {
                    if crate::selector::supports_selector(p) {
                        Ok(())
                    } else {
                        Err::<(), Pe>(ParseError::custom(()))
                    }
                })
                .map_err(|_| ()),
            _ => Err(()),
        })
        .is_ok()
    {
        return Res::Supported;
    }
    // `font-tech()`, `font-format()`, `at-rule()`, `named-feature()` (`ConsumeSupportsFeature`).
    if p.try_parse(|p| feature_fn(p, ctx)).is_ok() {
        return Res::Supported;
    }
    // `<general-enclosed>`: скобки или функция с любым содержимым.
    if p
        .try_parse(|p| match p.next() {
            Ok(Token::ParenthesisBlock | Token::Function(_)) => p
                .parse_nested_block(|p| {
                    if any_value(p) {
                        Ok(())
                    } else {
                        Err::<(), Pe>(ParseError::custom(()))
                    }
                })
                .map_err(|_| ()),
            _ => Err(()),
        })
        .is_ok()
    {
        return Res::Unsupported;
    }
    Res::ParseFailure
}

/// `ConsumeFontTechFn`, `ConsumeFontFormatFn`, `ConsumeAtRuleFn`, `ConsumeNamedFeatureFn`:
/// функция с одним поддержанным аргументом (пробелы вокруг допустимы).
fn feature_fn(p: &mut Parser, ctx: &Context) -> Result<(), ()> {
    let name = match p.next() {
        Ok(Token::Function(name)) => name.to_ascii_lowercase(),
        _ => return Err(()),
    };
    let at_rule = (ctx.enabled)("CSSSupportsAtRuleFunction");
    let named = (ctx.enabled)("CSSSupportsNamedFeatureFunction");
    p.parse_nested_block(|p| -> Result<(), Pe> {
        let ok = match name.as_str() {
            "font-tech" => font_tech_supported(&p.expect_ident()?.to_ascii_lowercase(), ctx),
            "font-format" => {
                // `ConsumeFontFormatIdent` + `IsSupportedKeywordFormat`.
                matches!(
                    p.expect_ident()?.to_ascii_lowercase().as_str(),
                    "collection" | "opentype" | "truetype" | "woff" | "woff2"
                )
            }
            "at-rule" if at_rule => match p.next()? {
                Token::AtKeyword(n) => {
                    let n = n.to_ascii_lowercase();
                    n != "charset" && at_rule_known(&n, ctx)
                }
                _ => false,
            },
            "named-feature" if named => match p.expect_ident()?.to_ascii_lowercase().as_str() {
                "anchor-position-follows-transforms" => true,
                "single-axis-scroll-container" => (ctx.enabled)("SingleAxisScrollContainers"),
                _ => false,
            },
            _ => false,
        };
        if !ok {
            return Err(ParseError::custom(()));
        }
        p.expect_exhausted()?;
        Ok(())
    })
    .map_err(|_| ())
}

/// `ConsumeFontTechIdent` + `IsSupportedKeywordTech` (`avar2` первым не распознаётся).
fn font_tech_supported(tech: &str, ctx: &Context) -> bool {
    match tech {
        "features-opentype" | "features-aat" | "color-colrv0" | "color-colrv1" | "color-sbix"
        | "color-cbdt" | "variations" | "palettes" => true,
        "incremental" => (ctx.enabled)("IncrementalFontTransfer"),
        _ => false,
    }
}

/// `CssAtRuleID(name) != kCSSAtRuleInvalid` (`css_at_rule_id.cc`: `kAtRuleEntries` и
/// `kFlaggedAtRuleEntries` с признаками); `name` — строчными.
fn at_rule_known(name: &str, ctx: &Context) -> bool {
    const PLAIN: &[&str] = &[
        "-webkit-keyframes", "annotation", "bottom-center", "bottom-left", "bottom-left-corner",
        "bottom-right", "bottom-right-corner", "character-variant", "charset", "container",
        "counter-style", "font-face", "font-feature-values", "font-palette-values", "import",
        "keyframes", "layer", "left-bottom", "left-middle", "left-top", "media", "namespace",
        "ornaments", "page", "position-try", "property", "right-bottom", "right-middle", "right-top",
        "scope", "starting-style", "styleset", "stylistic", "supports", "swash", "top-center",
        "top-left", "top-left-corner", "top-right", "top-right-corner", "view-transition",
    ];
    const FLAGGED: &[(&str, &str)] = &[
        ("apply", "CSSMixins"),
        ("contents", "CSSMixins"),
        ("custom-media", "CSSCustomMedia"),
        ("function", "CSSFunctions"),
        ("location", "RouteMatching"),
        ("mixin", "CSSMixins"),
        ("navigation", "RouteMatching"),
        ("private", "CSSPrivate"),
        ("result", "CSSMixins"),
    ];
    PLAIN.contains(&name) || FLAGGED.iter().any(|&(n, f)| n == name && (ctx.enabled)(f))
}

fn nested_any_value(p: &mut Parser) -> bool {
    let Some(_guard) = crate::nest::enter() else {
        return false;
    };
    p.parse_nested_block(|p| Ok::<bool, Pe>(any_value(p))).unwrap_or(false)
}

/// `ConsumeAnyValue`: без неверных токенов.
pub(crate) fn any_value(p: &mut Parser) -> bool {
    while let Ok(t) = p.next_including_whitespace_and_comments() {
        let nested = match t {
            Token::BadString(_) | Token::BadUrl(_) => return false,
            Token::CloseParenthesis | Token::CloseSquareBracket | Token::CloseCurlyBracket => {
                return false;
            }
            Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock => true,
            _ => false,
        };
        if nested && !nested_any_value(p) {
            return false;
        }
    }
    true
}
