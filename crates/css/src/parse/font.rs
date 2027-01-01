// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   core/css/properties/css_parsing_utils.cc (ConsumeFontFamily, ConsumeGenericFamily,
//     ConsumeFamilyName, ConcatenateFamilyName, ConsumeFontStyle, IsAngleWithinLimits, IsAngleZero,
//     ConsumeAngle, ConsumeFontWeight, ConsumeFontStretch, ConsumeFontStretchKeywordOnly,
//     ConsumeFontVariantCSS21)
//   core/css/parser/font_variant_ligatures_parser.h, font_variant_numeric_parser.h,
//     font_variant_east_asian_parser.h, font_variant_alternates_parser.cc
//   core/css/properties/longhands/longhands_custom.cc (ParseSingleValue: FontVariantLigatures,
//     FontVariantNumeric, FontVariantEastAsian, FontVariantAlternates)
//   core/css/properties/shorthands/shorthands_custom.cc (ConsumeFont, FontVariant::ParseShorthand,
//     FontSynthesis::ParseShorthand)
//   core/css/properties/css_parsing_utils.cc (ConsumeFontSettings, ConsumeFontLanguageOverride,
//     ConsumeFontSizeAdjust, ConsumeFontPalette, ConsumePaletteMixFunction,
//     ConsumeColorInterpolationSpace, ConsumeIntegerOrNumberCalc)
//   core/css/properties/longhands/longhands_custom.cc (ConsumeFontVariationTag)
//   core/css/css_color_mix_value.cc (PercentageValuesForSerialization)
//   core/css/parser/at_rule_font_palette_values_descriptor_parser.cc

//! Грамматики шрифтов: `font-family`, `font-style`, `font-weight`, `font-stretch`,
//! `font-variant-*`, `font-feature-settings`, `font-variation-settings`, `font-size-adjust`,
//! `font-language-override`, `font-palette`, shorthands `font`, `font-variant`, `font-synthesis` и
//! значения внутри `@font-feature-values` и `@font-palette-values`.

use cssparser::{ParseError, Token};

use super::{is_css_wide_in, 
    Bound, Context, P, Parsed, R, Syntax, color, custom_ident, font_size, function, ident, ident_in,
    ident_value, integer, line_height, math, named_color, number, peek_id, percent, slash,
};
use crate::PropertyId as Id;
use crate::calc::{CalcCategory, ValueRange};
use crate::keywords::ValueId as K;
use crate::value::{Sep, Unit, Value};

/// Список слов через пробел; одно слово — само слово.
fn words(ids: Vec<K>) -> Value {
    if ids.len() == 1 {
        Value::Ident(ids[0])
    } else {
        Value::List(Sep::Space, ids.into_iter().map(Value::Ident).collect())
    }
}

// --- font-family ---

/// `ConsumeFontFamily`: `[<generic-family> | <family-name>]#`.
pub(super) fn family(p: &mut P, ctx: &Context) -> R<Value> {
    let mut items = Vec::new();
    loop {
        items.push(generic_family(p).or_else(|| family_name(p, ctx))?);
        if p.try_parse(|p| p.expect_comma()).is_err() {
            break;
        }
    }
    Some(Value::List(Sep::Comma, items))
}

/// `ConsumeGenericFamily`: `serif`…`math`.
fn generic_family(p: &mut P) -> R<Value> {
    p.try_parse(|p| {
        let id = K::from_name(p.expect_ident().map_err(|_| ())?).ok_or(())?;
        if id.between(K::Serif, K::Math) {
            Ok(Value::Ident(id))
        } else {
            Err(())
        }
    })
    .ok()
}

/// `ConsumeFamilyName`: строка или идентификаторы через пробел; одно слово не может быть
/// CSS-wide словом или `default`.
fn family_name(p: &mut P, ctx: &Context) -> R<Value> {
    if let Ok(s) = p.try_parse(|p| p.expect_string().map(|s| s.to_string())) {
        return Some(Value::FamilyName(s));
    }
    let mut parts: Vec<String> = Vec::new();
    while let Ok(s) = p.try_parse(|p| p.expect_ident().map(|s| s.to_string())) {
        parts.push(s);
    }
    if parts.len() == 1 {
        let first = &parts[0];
        if K::from_name(first).is_some_and(|id| is_css_wide_in(id, ctx)) || first.eq_ignore_ascii_case("default") {
            return None;
        }
    }
    (!parts.is_empty()).then(|| Value::FamilyName(parts.join(" ")))
}

// --- font-style, font-weight, font-stretch ---

/// `ConsumeAngle` без нуля без единицы.
pub(super) fn angle(p: &mut P) -> R<Value> {
    super::with_start(p, |p, start| match *p.next().map_err(|_| ())? {
        Token::Dimension {
            value, ref unit, ..
        } => match Unit::from_dimension(unit) {
            Some(u @ Unit::Angle(_)) => Ok(Value::Numeric(super::exact(p, start, value, 1.0), u)),
            _ => Err(()),
        },
        _ => Err(()),
    })
    .ok()
    .or_else(|| math(p, false, ValueRange::All, &[CalcCategory::Angle]))
}

/// `ConsumeFontStyle`: `normal | italic | oblique <angle>?`. Литеральный угол — в [-90, 90]
/// (по числу без пересчёта единиц, как в Blink); нулевой — `normal`.
pub(super) fn style(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::Normal, K::Italic]) {
        return Some(v);
    }
    let oblique = ident_value(p, ctx, &[K::Oblique])?;
    let Some(angle) = angle(p) else {
        return Some(oblique);
    };
    if let Value::Numeric(n, _) = angle {
        if !(-90.0..=90.0).contains(&n) {
            return None;
        }
        if n == 0.0 && (ctx.enabled)("FontStyleObliqueZeroDegreeAsNormal") {
            return Some(Value::Ident(K::Normal));
        }
    }
    Some(Value::List(Sep::Space, vec![oblique, angle]))
}

/// `ConsumeFontWeight`: `normal | bold | bolder | lighter | <number [1, 1000]>`; диапазон
/// проверяется только у литерала.
pub(super) fn weight(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::Normal, K::Bold, K::Bolder, K::Lighter]) {
        return Some(v);
    }
    p.try_parse(|p| match number(p, Bound::NonNegative) {
        Some(Value::Numeric(n, _)) if !(1.0..=1000.0).contains(&n) => Err(()),
        Some(v) => Ok(v),
        None => Err(()),
    })
    .ok()
}

/// `ConsumeFontStretchKeywordOnly`.
fn stretch_keyword(p: &mut P, ctx: &Context) -> R<Value> {
    p.try_parse(|p| {
        let id = ident(p, ctx).ok_or(())?;
        if id == K::Normal || id.between(K::UltraCondensed, K::UltraExpanded) {
            Ok(Value::Ident(id))
        } else {
            Err(())
        }
    })
    .ok()
}

/// `ConsumeFontStretch`: слово или неотрицательный процент.
pub(super) fn stretch(p: &mut P, ctx: &Context) -> R<Value> {
    stretch_keyword(p, ctx).or_else(|| percent(p, Bound::NonNegative))
}

// --- font-variant-* ---

#[derive(PartialEq)]
enum Step {
    Consumed,
    Disallowed,
    Unknown,
}

/// Разбор слов по группам (`FontVariant{Ligatures,Numeric,EastAsian}Parser`): из каждой группы —
/// не больше одного слова.
struct Groups {
    groups: &'static [&'static [K]],
    seen: Vec<Option<K>>,
    order: Vec<K>,
}

const LIGATURES: &[&[K]] = &[
    &[K::CommonLigatures, K::NoCommonLigatures],
    &[K::DiscretionaryLigatures, K::NoDiscretionaryLigatures],
    &[K::HistoricalLigatures, K::NoHistoricalLigatures],
    &[K::Contextual, K::NoContextual],
];
const NUMERIC: &[&[K]] = &[
    &[K::LiningNums, K::OldstyleNums],
    &[K::ProportionalNums, K::TabularNums],
    &[K::DiagonalFractions, K::StackedFractions],
    &[K::Ordinal],
    &[K::SlashedZero],
];
const EAST_ASIAN: &[&[K]] = &[
    &[
        K::Jis78,
        K::Jis83,
        K::Jis90,
        K::Jis04,
        K::Simplified,
        K::Traditional,
    ],
    &[K::FullWidth, K::ProportionalWidth],
    &[K::Ruby],
];

impl Groups {
    fn new(groups: &'static [&'static [K]]) -> Self {
        Groups {
            groups,
            seen: vec![None; groups.len()],
            order: Vec::new(),
        }
    }

    fn consume(&mut self, p: &mut P, ctx: &Context) -> Step {
        let Some(id) = peek_id(p) else {
            return Step::Unknown;
        };
        let Some(g) = self.groups.iter().position(|g| g.contains(&id)) else {
            return Step::Unknown;
        };
        if self.seen[g].is_some() {
            return Step::Disallowed;
        }
        if ident(p, ctx).is_none() {
            return Step::Unknown;
        }
        self.seen[g] = Some(id);
        self.order.push(id);
        Step::Consumed
    }

    /// `FinalizeValue`: в порядке разбора или, при `by_group`, в порядке групп; пусто — `normal`.
    fn finish(self, by_group: bool) -> Value {
        let ids: Vec<K> = if by_group {
            self.seen.into_iter().flatten().collect()
        } else {
            self.order
        };
        if ids.is_empty() {
            Value::Ident(K::Normal)
        } else {
            words(ids)
        }
    }
}

/// `FontVariantAlternatesParser`: `historical-forms` и функции, каждая не больше раза.
#[derive(Default)]
struct Alternates {
    historical: bool,
    /// `stylistic`, `styleset`, `character-variant`, `swash`, `ornaments`, `annotation`.
    functions: [Option<Value>; 6],
}

const ALTERNATE_FUNCTIONS: [K; 6] = [
    K::Stylistic,
    K::Styleset,
    K::CharacterVariant,
    K::Swash,
    K::Ornaments,
    K::Annotation,
];

impl Alternates {
    fn consume(&mut self, p: &mut P, ctx: &Context) -> Step {
        if ident_in(p, ctx, &[K::HistoricalForms]).is_some() {
            self.historical = true;
            return Step::Consumed;
        }
        let parsed = p.try_parse(|p| {
            let f = match p.next() {
                Ok(Token::Function(name)) => K::from_name(name).ok_or(())?,
                _ => return Err(()),
            };
            let slot = ALTERNATE_FUNCTIONS.iter().position(|&a| a == f).ok_or(())?;
            if self.functions[slot].is_some() {
                return Err(());
            }
            let multiple = matches!(f, K::Styleset | K::CharacterVariant);
            let args = p
                .parse_nested_block(|p| {
                    let args = p
                        .parse_comma_separated(|p| {
                            custom_ident(p, ctx).ok_or_else(|| ParseError::<()>::custom(()))
                        })
                        .map_err(|_| ParseError::<()>::custom(()))?;
                    if args.len() > 1 && !multiple {
                        return Err(ParseError::<()>::custom(()));
                    }
                    Ok(args)
                })
                .map_err(|_| ())?;
            Ok::<_, ()>((slot, Value::Function(f, args)))
        });
        match parsed {
            Ok((slot, v)) => {
                self.functions[slot] = Some(v);
                Step::Consumed
            }
            Err(()) => Step::Unknown,
        }
    }

    /// `FinalizeValue`: `stylistic`, `historical-forms`, `styleset`, `character-variant`, `swash`,
    /// `ornaments`, `annotation`; пусто — `normal`.
    fn finish(self) -> Value {
        let [stylistic, rest @ ..] = self.functions;
        let mut items: Vec<Value> = stylistic.into_iter().collect();
        if self.historical {
            items.push(Value::Ident(K::HistoricalForms));
        }
        items.extend(rest.into_iter().flatten());
        match items.len() {
            0 => Value::Ident(K::Normal),
            1 => items.pop().unwrap_or(Value::Ident(K::Normal)),
            _ => Value::List(Sep::Space, items),
        }
    }
}

/// Longhand по группам: `normal` (и `none`, если разрешён) или слова до конца значения.
fn grouped(
    p: &mut P,
    ctx: &Context,
    groups: &'static [&'static [K]],
    none: bool,
    by_group: bool,
) -> R<Value> {
    let simple: &[K] = if none {
        &[K::Normal, K::None]
    } else {
        &[K::Normal]
    };
    if let Some(v) = ident_value(p, ctx, simple) {
        return Some(v);
    }
    let mut g = Groups::new(groups);
    loop {
        if g.consume(p, ctx) != Step::Consumed {
            return None;
        }
        if p.is_exhausted() {
            return Some(g.finish(by_group));
        }
    }
}

pub(super) fn ligatures(p: &mut P, ctx: &Context) -> R<Value> {
    grouped(p, ctx, LIGATURES, true, false)
}

pub(super) fn numeric(p: &mut P, ctx: &Context) -> R<Value> {
    grouped(p, ctx, NUMERIC, false, false)
}

pub(super) fn east_asian(p: &mut P, ctx: &Context) -> R<Value> {
    grouped(p, ctx, EAST_ASIAN, false, true)
}

pub(super) fn alternates(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::Normal]) {
        return Some(v);
    }
    let mut a = Alternates::default();
    loop {
        if a.consume(p, ctx) != Step::Consumed {
            return None;
        }
        if p.is_exhausted() {
            return Some(a.finish());
        }
    }
}

const CAPS: &[K] = &[
    K::SmallCaps,
    K::AllSmallCaps,
    K::PetiteCaps,
    K::AllPetiteCaps,
    K::Unicase,
    K::TitlingCaps,
];

/// `FontVariant::ParseShorthand`.
pub(super) fn variant(p: &mut P, ctx: &Context) -> R<Parsed> {
    let normal = || Value::Ident(K::Normal);
    if let Some(v) = ident_value(p, ctx, &[K::Normal, K::None]) {
        return Some(vec![
            (Id::FontVariantLigatures, v),
            (Id::FontVariantCaps, normal()),
            (Id::FontVariantNumeric, normal()),
            (Id::FontVariantEastAsian, normal()),
            (Id::FontVariantAlternates, normal()),
            (Id::FontVariantPosition, normal()),
            (Id::FontVariantEmoji, normal()),
        ]);
    }
    let mut ligatures = Groups::new(LIGATURES);
    let mut numeric = Groups::new(NUMERIC);
    let mut east_asian = Groups::new(EAST_ASIAN);
    let mut alternates = Alternates::default();
    let (mut caps, mut position, mut emoji) = (None, None, None);
    let mut first = true;
    loop {
        let steps = [
            ligatures.consume(p, ctx),
            numeric.consume(p, ctx),
            east_asian.consume(p, ctx),
            alternates.consume(p, ctx),
        ];
        if steps.contains(&Step::Consumed) {
            first = false;
        } else if steps.contains(&Step::Disallowed) {
            return None;
        } else {
            let id = peek_id(p);
            let slot = match id {
                Some(id) if CAPS.contains(&id) => &mut caps,
                Some(K::Sub | K::Super) => &mut position,
                Some(K::Text | K::Emoji | K::Unicode) => &mut emoji,
                _ => {
                    if first {
                        return None;
                    }
                    break;
                }
            };
            if slot.is_some() {
                return None;
            }
            *slot = Some(Value::Ident(ident(p, ctx)?));
            first = false;
        }
        if p.is_exhausted() {
            break;
        }
    }
    Some(vec![
        (Id::FontVariantLigatures, ligatures.finish(false)),
        (Id::FontVariantNumeric, numeric.finish(false)),
        (Id::FontVariantEastAsian, east_asian.finish(true)),
        (Id::FontVariantCaps, caps.unwrap_or_else(normal)),
        (Id::FontVariantAlternates, alternates.finish()),
        (Id::FontVariantPosition, position.unwrap_or_else(normal)),
        (Id::FontVariantEmoji, emoji.unwrap_or_else(normal)),
    ])
}

/// `CSSParserFastPaths::IsValidSystemFont`.
const SYSTEM_FONTS: [K; 9] = [
    K::Caption,
    K::Icon,
    K::Menu,
    K::MessageBox,
    K::SmallCaption,
    K::WebkitMiniControl,
    K::WebkitSmallControl,
    K::WebkitControl,
    K::StatusBar,
];

/// `ConsumeSystemFont` либо `ConsumeFont`: до четырёх из `normal`, стиля, `small-caps`, насыщенности
/// и слова ширины, затем размер, `/ line-height` и семейство. Остальные longhands — начальные;
/// longhands выключенных признаков не задаются.
pub(super) fn font(p: &mut P, ctx: &Context) -> R<Parsed> {
    if let Some(Value::Ident(id)) = ident_value(p, ctx, &SYSTEM_FONTS) {
        return Some(super::expand(Id::Font, |_| Value::PendingSystemFont(id)));
    }
    let (mut style, mut caps, mut weight, mut stretch) = (None, None, None, None);
    for _ in 0..4 {
        if p.is_exhausted() {
            break;
        }
        let id = peek_id(p);
        if id == Some(K::Normal) {
            ident(p, ctx);
            continue;
        }
        if style.is_none() && matches!(id, Some(K::Italic | K::Oblique)) {
            style = Some(self::style(p, ctx)?);
            continue;
        }
        if caps.is_none() && id == Some(K::SmallCaps) {
            caps = ident_value(p, ctx, &[K::Normal, K::SmallCaps]);
            if caps.is_some() {
                continue;
            }
        }
        if weight.is_none() {
            weight = self::weight(p, ctx);
            if weight.is_some() {
                continue;
            }
        }
        if stretch.is_some() {
            break;
        }
        stretch = stretch_keyword(p, ctx);
        if stretch.is_none() {
            break;
        }
    }
    if p.is_exhausted() {
        return None;
    }
    let size = font_size(p, ctx, false)?;
    if p.is_exhausted() {
        return None;
    }
    let line_height = if slash(p) {
        line_height(p, ctx)?
    } else {
        Value::Ident(K::Normal)
    };
    let family = family(p, ctx)?;
    let normal = || Value::Ident(K::Normal);
    let auto = || Value::Ident(K::Auto);
    let out = vec![
        (Id::FontStyle, style.unwrap_or_else(normal)),
        (Id::FontVariantCaps, caps.unwrap_or_else(normal)),
        (Id::FontVariantLigatures, normal()),
        (Id::FontVariantNumeric, normal()),
        (Id::FontVariantEastAsian, normal()),
        (Id::FontVariantAlternates, normal()),
        (Id::FontSizeAdjust, Value::Ident(K::None)),
        (Id::FontLanguageOverride, normal()),
        (Id::FontKerning, auto()),
        (Id::FontOpticalSizing, auto()),
        (Id::FontFeatureSettings, normal()),
        (Id::FontVariationSettings, normal()),
        (Id::FontVariantPosition, normal()),
        (Id::FontVariantEmoji, normal()),
        (Id::FontWeight, weight.unwrap_or_else(normal)),
        (Id::FontStretch, stretch.unwrap_or_else(normal)),
        (Id::FontSize, size),
        (Id::LineHeight, line_height),
        (Id::FontFamily, family),
    ];
    Some(
        out.into_iter()
            .filter(|(id, _)| id.runtime_flag().is_none_or(|f| (ctx.enabled)(f)))
            .collect(),
    )
}

// --- font-feature-settings, font-variation-settings ---

/// Тег OpenType: строка ровно из четырёх знаков U+0020–U+007E.
fn opentype_tag(p: &mut P) -> R<Value> {
    p.try_parse(|p| {
        let s = p.expect_string().map_err(|_| ())?;
        if s.len() == 4 && s.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
            Ok(Value::String(s.to_string()))
        } else {
            Err(())
        }
    })
    .ok()
}

/// `normal` или список через запятую.
fn normal_or_list(p: &mut P, ctx: &Context, item: impl Fn(&mut P) -> R<Value>) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::Normal]) {
        return Some(v);
    }
    let mut items = Vec::new();
    loop {
        items.push(item(p)?);
        if p.try_parse(|p| p.expect_comma()).is_err() {
            return Some(Value::List(Sep::Comma, items));
        }
    }
}

/// `font-feature-settings`: `normal | [<тег> [<integer> | on | off]?]#`. Литерал 1 (и `on`) не
/// выводится, поэтому такой элемент — один тег; `calc(1)` выводится.
pub(super) fn feature_settings(p: &mut P, ctx: &Context) -> R<Value> {
    normal_or_list(p, ctx, |p| {
        let tag = opentype_tag(p)?;
        let value = integer(p).unwrap_or_else(|| {
            let off = ident_in(p, ctx, &[K::On, K::Off]) == Some(K::Off);
            Value::Numeric(if off { 0.0 } else { 1.0 }, Unit::Integer)
        });
        Some(if value == Value::Numeric(1.0, Unit::Integer) {
            tag
        } else {
            Value::List(Sep::Space, vec![tag, value])
        })
    })
}

/// `font-variation-settings`: `normal | [<тег> <number>]#`.
pub(super) fn variation_settings(p: &mut P, ctx: &Context) -> R<Value> {
    normal_or_list(p, ctx, |p| {
        let tag = opentype_tag(p)?;
        Some(Value::List(Sep::Space, vec![tag, number(p, Bound::All)?]))
    })
}

// --- font-size-adjust, font-language-override, font-synthesis ---

/// `font-size-adjust`: `none | <метрика>? [<number [0,∞]> | from-font]`; `ex-height` — метрика по
/// умолчанию и не хранится.
pub(super) fn size_adjust(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    let metric = ident_in(p, ctx, &[K::ExHeight, K::CapHeight, K::ChWidth, K::IcWidth, K::IcHeight]);
    let value = number(p, Bound::NonNegative).or_else(|| ident_value(p, ctx, &[K::FromFont]))?;
    Some(match metric {
        None | Some(K::ExHeight) => value,
        Some(m) => Value::List(Sep::Space, vec![Value::Ident(m), value]),
    })
}

/// `font-language-override`: `normal | <string>`. Длина (не больше четырёх) считается до среза
/// концевых пробелов; пустая строка и знаки вне ASCII недопустимы.
pub(super) fn language_override(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::Normal]) {
        return Some(v);
    }
    p.try_parse(|p| {
        let s = p.expect_string().map_err(|_| ())?;
        let tag = s.trim_end_matches([' ', '\t', '\n', '\r', '\x0c']);
        if s.len() > 4 || tag.is_empty() || !tag.is_ascii() {
            return Err(());
        }
        Ok(Value::String(tag.to_string()))
    })
    .ok()
}

/// `font-synthesis`: `none | [weight || style || small-caps]`.
pub(super) fn synthesis(p: &mut P, ctx: &Context) -> R<Parsed> {
    let mut on = [false; 3];
    if ident_in(p, ctx, &[K::None]).is_none() {
        const PARTS: [K; 3] = [K::Weight, K::Style, K::SmallCaps];
        while let Some(id) = ident_in(p, ctx, &PARTS) {
            let i = PARTS.iter().position(|k| *k == id)?;
            if std::mem::replace(&mut on[i], true) {
                return None;
            }
        }
        if on == [false; 3] {
            return None;
        }
    }
    let ids = [Id::FontSynthesisWeight, Id::FontSynthesisStyle, Id::FontSynthesisSmallCaps];
    Some(
        ids.into_iter()
            .zip(on)
            .map(|(id, on)| (id, Value::Ident(if on { K::Auto } else { K::None })))
            .collect(),
    )
}

// --- font-palette ---

/// Предел вложенности `palette-mix()`: рекурсия разбора не должна исчерпать стек.
const MAX_PALETTE_DEPTH: u32 = 64;

/// `ConsumeFontPalette`: `normal | light | dark | <palette-mix()> | <dashed-ident>`.
pub(super) fn palette(p: &mut P, ctx: &Context) -> R<Value> {
    palette_at(p, ctx, 0)
}

fn palette_at(p: &mut P, ctx: &Context, depth: u32) -> R<Value> {
    if depth > MAX_PALETTE_DEPTH {
        return None;
    }
    ident_value(p, ctx, &[K::Normal, K::Light, K::Dark])
        .or_else(|| function(p, K::PaletteMix, |p| palette_mix(p, ctx, depth)))
        .or_else(|| dashed_ident(p, ctx))
}

fn dashed_ident(p: &mut P, ctx: &Context) -> R<Value> {
    p.try_parse(|p| match custom_ident(p, ctx) {
        Some(Value::CustomIdent(s)) if s.starts_with("--") => Ok(Value::CustomIdent(s)),
        _ => Err(()),
    })
    .ok()
}

/// Аргументы `palette-mix()` в 157: ровно две палитры, запятая обязательна перед каждой — и когда
/// `in <пространство>` опущено. Пространство хранится всегда: оно выводится и для `oklab`.
fn palette_mix(p: &mut P, ctx: &Context, depth: u32) -> R<Value> {
    let (space, method) = color::interpolation(p, ctx)?.unwrap_or(("oklab", "shorter"));
    let (first, p1) = palette_mix_item(p, ctx, depth)?;
    let (second, p2) = palette_mix_item(p, ctx, depth)?;
    let (p1, p2) = color::serialized_percents(p1, p2);
    let item = |palette, percent: Option<Value>| match percent {
        Some(v) => Value::List(Sep::Space, vec![palette, v]),
        None => palette,
    };
    Some(Value::Function(K::PaletteMix, vec![color::interpolation_words(space, method), item(first, p1), item(second, p2)]))
}

/// `, <палитра> && <percentage [0,100]>?`; предел проверяется только у литерала.
fn palette_mix_item(p: &mut P, ctx: &Context, depth: u32) -> R<(Value, Option<Value>)> {
    p.try_parse(|p| p.expect_comma()).ok()?;
    let mut palette = palette_at(p, ctx, depth + 1);
    let share = percent(p, Bound::All);
    if palette.is_none() {
        // Без процента позиция та же: повторный разбор дал бы то же «нет» и удваивал бы время на
        // каждый уровень вложенности.
        share.as_ref()?;
        palette = palette_at(p, ctx, depth + 1);
    }
    if matches!(share, Some(Value::Numeric(v, _)) if !(0.0..=100.0).contains(&v)) {
        return None;
    }
    Some((palette?, share))
}

// --- Значения @font-feature-values и @font-palette-values ---

/// Имена семейств через запятую; родовое слово в списке недопустимо.
pub(crate) fn named_families(p: &mut P, ctx: &Context) -> R<Vec<String>> {
    let Value::List(_, items) = family(p, ctx)? else { return None };
    items
        .into_iter()
        .map(|v| match v {
            Value::FamilyName(name) => Some(name),
            _ => None,
        })
        .collect()
}

/// `ConsumeIntegerOrNumberCalc(kNonNegativeInteger)` со значением, известным при разборе.
pub(crate) fn feature_index(p: &mut P) -> R<u32> {
    let literal = p.try_parse(|p| match *p.next().map_err(|_| ())? {
        Token::Number { int_value: Some(i), .. } => u32::try_from(i).map_err(|_| ()),
        _ => Err(()),
    });
    literal.ok().or_else(|| {
        let v = math(p, true, ValueRange::NonNegativeInteger, &[CalcCategory::Number])?;
        let Value::Math(m) = v else { return None };
        // `ClampTo<int>`: приведение `as` насыщает.
        Some(m.value_if_known()?.clamp(0.0, f64::from(i32::MAX)) as u32)
    })
}

/// Целое не меньше нуля, не зависящее от элемента.
fn palette_index(p: &mut P) -> R<Value> {
    let literal = p.try_parse(|p| match *p.next().map_err(|_| ())? {
        Token::Number { int_value: Some(i), .. } if i >= 0 => {
            Ok(Value::Numeric(f64::from(i), Unit::Integer))
        }
        _ => Err(()),
    });
    literal.ok().or_else(|| {
        let v = math(p, false, ValueRange::NonNegativeInteger, &[CalcCategory::Number])?;
        matches!(&v, Value::Math(m) if m.value_if_known().is_some()).then_some(v)
    })
}

/// `ConsumeAbsoluteColor`: без `currentcolor`, системных цветов, `light-dark()` и значений,
/// зависящих от элемента, на любой глубине.
fn absolute_color(p: &mut P, ctx: &Context) -> R<Value> {
    fn absolute(v: &Value) -> bool {
        match v {
            Value::Ident(id) => !super::is_color_keyword(*id) || named_color(*id).is_some(),
            Value::Function(K::LightDark, _) => false,
            Value::List(_, items) | Value::Function(_, items) => items.iter().all(absolute),
            _ => true,
        }
    }
    p.skip_whitespace();
    let start = p.position();
    let value = color(p, ctx).filter(absolute)?;
    let independent = Syntax::parse("<color>")?
        .parse_value(p.slice_from(start), false, ctx)?
        .is_computationally_independent(ctx);
    independent.then_some(value)
}

/// Дескриптор `@font-palette-values` (`name` строчными); остаток проверяет вызывающий.
pub(crate) fn palette_descriptor(name: &str, p: &mut P, ctx: &Context) -> R<Value> {
    match name {
        "font-family" => {
            let names = named_families(p, ctx)?;
            Some(Value::List(Sep::Comma, names.into_iter().map(Value::FamilyName).collect()))
        }
        "base-palette" => ident_value(p, ctx, &[K::Light, K::Dark]).or_else(|| palette_index(p)),
        "override-colors" => {
            let mut items = Vec::new();
            loop {
                let index = palette_index(p)?;
                items.push(Value::List(Sep::Space, vec![index, absolute_color(p, ctx)?]));
                if p.try_parse(|p| p.expect_comma()).is_err() {
                    return Some(Value::List(Sep::Comma, items));
                }
            }
        }
        _ => None,
    }
}
