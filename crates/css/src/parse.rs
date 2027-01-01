// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   core/css/parser/css_property_parser.cc (ParseValueStart, ConsumeCSSWideKeyword)
//   core/css/properties/css_parsing_utils.cc (ConsumeIdent, ConsumeNumber, ConsumeLength,
//     ConsumeLengthOrPercent, ConsumeWidthOrHeight, ConsumeMaxWidthOrHeight,
//     ConsumeMarginOrOffset, ConsumeBorderWidth, ConsumeColor, ConsumeShorthandVia4Longhands,
//     ConsumeContentDistributionOverflowPosition, ConsumeSelfPositionOverflowPosition)
//   core/css/properties/longhands/longhands_custom.cc (ParseSingleValue: Display, FlexGrow,
//     FlexShrink, FlexBasis, Order, RowGap, ColumnGap, выравнивание)
//   core/css/properties/shorthands/shorthands_custom.cc (ParseShorthand: Flex, FlexFlow, Gap,
//     Border, BorderTop…BorderLeft, BorderWidth/Style/Color)
//   core/css/style_color.cc (IsColorKeyword)
//   core/css/properties/css_parsing_utils.cc (ConsumeLineHeight, ConsumeFontSize, ShouldAcceptUnitlessLength,
//     ConsumeCustomIdent, ConsumeIntegerInternal, ConsumePercent)
//   core/css/properties/shorthands/shorthands_custom.cc (ParseShorthand: PlaceContent, PlaceItems,
//     PlaceSelf)
// Грамматики шрифтов и сетки — в `parse/font.rs` и `parse/grid.rs`.

//! Разбор значений объявлений: CSS-wide слова, `var()`, частные грамматики подмножества
//! раскладки и общий разбор по `keywords`/`typedom_types` из `css_properties.json5`.

use cssparser::{ParseError, Parser, Token};

use crate::PropertyId as Id;
use crate::keywords::ValueId as K;
use crate::calc::{self, CalcCategory, ValueRange};
use crate::value::{Rgba, Sep, Unit, Value, is_css_wide};
use crate::variable;
use color::color;

mod anchor;
mod animation;
mod animation_props;
mod background;
mod border_image;
mod color;
mod color_fast;
mod contain;
mod content;
mod filter;
mod font;
mod gradient;
mod grid;
mod mask;
mod misc;
#[path = "property_rule.rs"]
mod property_rule;
mod radius;
mod shadow;
mod shorthands;
mod svg;
mod svg_path;
mod text;
mod transform;

pub(crate) use anchor::anchored_fallback;
pub use svg_path::absolute_path;
pub(crate) use svg_path::css_text as path_text;
pub(crate) use animation::keyframe_key_list;
pub(crate) use animation_props::{serialize_layered, serialize_range};
pub(crate) use contain::single_container_name;
pub(crate) use font::{feature_index, named_families, palette_descriptor};
pub(crate) use mask::serialize as serialize_mask;
pub(crate) use shorthands::serialize as serialize_shorthand;
pub use property_rule::{PropertyRule, Syntax, SyntaxType, SyntaxValue};

/// Longhands слоёв маски (`mask-*`, `-webkit-mask-position-x/y`).
fn is_mask_longhand(prop: Id) -> bool {
    use Id::*;
    matches!(
        prop,
        MaskImage | WebkitMaskPositionX | WebkitMaskPositionY | MaskSize | MaskRepeat
            | MaskOrigin | MaskClip | MaskComposite | MaskMode
    )
}

/// Режим разбора (`CSSParserContext`).
#[derive(Clone, Copy)]
pub struct Context<'a> {
    /// Включён ли признак `runtime_enabled_features.json5` по имени.
    pub enabled: &'a dyn Fn(&str) -> bool,
    pub ua_sheet: bool,
    pub quirks: bool,
}

type P<'i> = Parser<'i>;
type R<T> = Option<T>;

/// Объявление после разбора: longhand и его значение.
pub type Parsed = Vec<(Id, Value)>;

/// `CSSPropertyParser::ParseValue`: значение `text` для свойства `prop` (алиас разрешается);
/// для shorthand — значения всех его longhands. `None` — значение недопустимо.
pub fn parse_value(prop: Id, text: &str, ctx: &Context) -> R<Parsed> {
    // `UseAliasParsing`: разбор через алиас (`-webkit-transform`, `-webkit-perspective`).
    let alias = prop.is_alias();
    let prop = prop.resolve();
    if let Some(id) = css_wide_keyword(text, ctx) {
        return Some(expand(prop, |_| Value::Ident(id)));
    }
    let mut p = Parser::new(text);
    let parsed = p
        .try_parse(|p| {
            let out = if prop == Id::Mask {
                mask::mask(p, ctx, alias)
            } else if prop == Id::MaskPosition {
                mask::mask_position(p, ctx, alias)
            } else if prop == Id::BorderRadius {
                radius::shorthand(prop.longhands(), p, ctx, alias)
            } else if is_mask_longhand(prop) {
                mask::longhand(prop, p, ctx, alias).map(|v| vec![(prop, v)])
            } else if animation_props::handles(prop) {
                animation_props::parse(prop, p, ctx)
            } else if prop.is_shorthand() {
                shorthand(prop, p, ctx)
            } else if alias && prop == Id::Transform {
                transform::transform(p, ctx, true).map(|v| vec![(prop, v)])
            } else if alias && prop == Id::Perspective {
                transform::perspective(p, ctx, true).map(|v| vec![(prop, v)])
            } else {
                longhand(prop, p, ctx).map(|v| vec![(prop, v)])
            };
            out.filter(|_| p.is_exhausted()).ok_or(())
        })
        .ok();
    if parsed.is_some() {
        return parsed;
    }
    // Без подстановки не разобралось — значение с `var()`/`env()` (`ParseValueStart`).
    let text = variable::unparsed(&mut Parser::new(text), true, true, ctx)?;
    Some(if prop.is_shorthand() {
        expand(prop, |_| Value::PendingSubstitution(prop, text.clone()))
    } else {
        vec![(prop, Value::Unparsed(text))]
    })
}

/// `ConsumeCommaSeparatedList(ConsumeAnimationTimingFunction)` на всём тексте: значение
/// объявления и функция времени каждого элемента.
pub(crate) fn parse_timing_function_list(
    text: &str,
    ctx: &Context,
) -> R<Vec<(Value, crate::timing::TimingFunction)>> {
    animation::timing_function_list_text(text, ctx)
}

/// `CSSParserFastPaths::MaybeParseValue` перед `parse_value`: вызывают только `CSSParser::ParseValue`
/// (`setProperty`, `style.x = …`), `ParseForPresentationStyle` и `CSSParser::ParseColor` (canvas);
/// таблицы стилей, `style=""` и подстановка `var()` идут полным `parse_value`. Пробелов по краям
/// быстрый путь не терпит — они уходят в полный разбор.
pub fn parse_value_fast(prop: Id, text: &str, ctx: &Context) -> R<Parsed> {
    let resolved = prop.resolve();
    if is_fast_color_property(resolved)
        && let Some(c) = color_fast::fast_color(text)
    {
        let v = Value::Color(c);
        // У `column-rule-color` и `row-rule-color` значение — список (`gap_list`), быстрый цвет — его
        // единственный элемент.
        let v = if matches!(resolved, Id::ColumnRuleColor | Id::RowRuleColor) { Value::List(Sep::Comma, vec![v]) } else { v };
        return Some(vec![(resolved, v)]);
    }
    parse_value(prop, text, ctx)
}

/// `IsColorPropertyID` быстрого пути (из нашего набора свойств: `caret-color` разбора в этом
/// крейте пока не имеет). `-webkit-tap-highlight-color` в списке
/// Blink нет.
fn is_fast_color_property(prop: Id) -> bool {
    use Id::*;
    matches!(
        prop,
        Color | BackgroundColor | BorderTopColor | BorderRightColor | BorderBottomColor
            | BorderLeftColor | BorderBlockStartColor | BorderBlockEndColor
            | BorderInlineStartColor | BorderInlineEndColor | OutlineColor | TextDecorationColor
            | TextEmphasisColor | FloodColor | LightingColor | StopColor | WebkitTextFillColor
            | WebkitTextStrokeColor | ColumnRuleColor | RowRuleColor | Fill | Stroke
    )
}

/// `IsCSSWideKeyword`: `revert-rule` — только с флагом `CSSRevertRule`.
pub(crate) fn is_css_wide_in(id: K, ctx: &Context) -> bool {
    is_css_wide(id) || (id == K::RevertRule && (ctx.enabled)("CSSRevertRule"))
}

/// `ConsumeCSSWideKeyword`: всё значение — одно CSS-wide слово.
pub(crate) fn css_wide_keyword(text: &str, ctx: &Context) -> R<K> {
    let mut p = Parser::new(text);
    // `IsCSSWideKeyword`: `revert-rule` — только с флагом `CSSRevertRule`.
    let id = ident(&mut p, ctx).filter(|&id| is_css_wide_in(id, ctx))?;
    p.is_exhausted().then_some(id)
}

/// Значение пользовательского свойства (`ConsumeVariableValue`): CSS-wide слово или исходный
/// текст `<declaration-value>?` (`{}` допустимы где угодно, пустое значение допустимо).
pub(crate) fn custom_property_value(text: &str, ctx: &Context) -> R<Value> {
    if let Some(id) = css_wide_keyword(text, ctx) {
        return Some(Value::Ident(id));
    }
    variable::unparsed(&mut Parser::new(text), false, false, ctx).map(Value::Unparsed)
}

fn expand(prop: Id, f: impl Fn(Id) -> Value) -> Parsed {
    if prop.is_shorthand() {
        prop.longhands().iter().map(|&l| (l, f(l))).collect()
    } else {
        vec![(prop, f(prop))]
    }
}

// --- Примитивы (`css_parsing_utils`) ---

/// `IsValueAllowedInMode`.
fn allowed(id: K, ctx: &Context) -> bool {
    if id.name().starts_with("-internal-") {
        return ctx.ua_sheet;
    }
    !id.is_ua_or_quirks_only() || ctx.ua_sheet || ctx.quirks
}

fn ident(p: &mut P, ctx: &Context) -> R<K> {
    p.try_parse(|p| {
        let s = p.expect_ident().map_err(|_| ())?;
        K::from_name(s).filter(|&id| allowed(id, ctx)).ok_or(())
    })
    .ok()
}

fn ident_in(p: &mut P, ctx: &Context, set: &[K]) -> R<K> {
    p.try_parse(|p| ident(p, ctx).filter(|id| set.contains(id)).ok_or(()))
        .ok()
}

fn ident_value(p: &mut P, ctx: &Context, set: &[K]) -> R<Value> {
    ident_in(p, ctx, set).map(Value::Ident)
}

#[derive(Clone, Copy, PartialEq)]
enum Bound {
    All,
    NonNegative,
}

impl Bound {
    fn range(self) -> ValueRange {
        match self {
            Bound::All => ValueRange::All,
            Bound::NonNegative => ValueRange::NonNegative,
        }
    }
}

/// `MathFunctionParser`: математическая функция одной из категорий `accept`.
fn math(p: &mut P, percent: bool, range: ValueRange, accept: &[CalcCategory]) -> R<Value> {
    calc::parse(p, percent, range, &|c| accept.contains(&c)).map(|m| Value::Math(Box::new(m)))
}

/// Выражение с `anchor()` хранится текстом (страница не видит дерево с запросом якоря).
fn anchor_value(m: calc::Math) -> Value {
    if m.is_opaque() { Value::Unparsed(m.css_text()) } else { Value::Math(Box::new(m)) }
}

/// Числовое значение токена как `double` (Blink хранит `double`, cssparser отдаёт `f32`): число
/// берётся из исходного текста токена, начиная с `start` (позиция после пропуска пробелов, см.
/// `with_start`), если оно с точностью до ulp `f32` совпадает со значением токена `f / scale`.
/// Как у Blink (`css_parser_token.cc:45`), значение зажимается в `±f32::MAX`.
fn exact(p: &P, start: cssparser::SourcePosition, f: f32, scale: f64) -> f64 {
    let text = p.slice_from(start);
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E')))
        .unwrap_or(text.len());
    let mut num = &text[..end];
    let max = f64::from(f32::MAX);
    while !num.is_empty() {
        if let Ok(d) = num.parse::<f64>() {
            let d = d.clamp(-max, max);
            let g = f64::from(f);
            let ok = if g.is_infinite() {
                d.abs() == max
            } else {
                (d / scale - g).abs() <= g.abs() * 2.5e-7
            };
            return if ok { d } else { g * scale };
        }
        num = &num[..num.len() - 1];
    }
    if f.is_infinite() { f64::from(f32::MAX.copysign(f)) * scale } else { f64::from(f) * scale }
}

/// Разбор одного токена с позицией его начала (после пробелов и комментариев) для `exact`.
fn with_start<'i, T>(
    p: &mut P<'i>,
    f: impl FnOnce(&mut P<'i>, cssparser::SourcePosition) -> Result<T, ()>,
) -> Result<T, ()> {
    p.try_parse(|p| {
        p.skip_whitespace();
        let start = p.position();
        f(p, start)
    })
}

/// `ConsumeNumber`.
fn number(p: &mut P, range: Bound) -> R<Value> {
    with_start(p, |p, start| match *p.next().map_err(|_| ())? {
        Token::Number { value, .. } if range == Bound::All || value >= 0.0 => {
            Ok(Value::Numeric(exact(p, start, value, 1.0), Unit::Number))
        }
        _ => Err(()),
    })
    .ok()
    .or_else(|| math(p, true, range.range(), &[CalcCategory::Number]))
}

/// `ConsumeAlphaValue` → `ConsumeNumberOrPercent(kAll)`: процент-литерал становится числом
/// (`ClampedDoubleValue() / 100`), `calc()` с процентом остаётся выражением (процент делит
/// вычисление числа).
fn alpha(p: &mut P) -> R<Value> {
    number(p, Bound::All).or_else(|| {
        with_start(p, |p, start| match *p.next().map_err(|_| ())? {
            Token::Percentage { unit_value, .. } => {
                Ok(Value::Numeric(exact(p, start, unit_value, 100.0) / 100.0, Unit::Number))
            }
            _ => Err(()),
        })
        .ok()
        .or_else(|| math(p, true, Bound::All.range(), &[CalcCategory::Percent]))
    })
}

/// `ConsumeInteger` (диапазон `kInteger`).
fn integer(p: &mut P) -> R<Value> {
    p.try_parse(|p| match *p.next().map_err(|_| ())? {
        Token::Number {
            int_value: Some(i), ..
        } => Ok(Value::Numeric(i as f64, Unit::Integer)),
        _ => Err(()),
    })
    .ok()
    .or_else(|| math(p, false, ValueRange::Integer, &[CalcCategory::Number]))
}

/// `ConsumeLength` и `ConsumeLengthOrPercent`: ноль без единицы — `0px`; `calc()` и прочие
/// математические функции категории длины (и процента, если он разрешён).
fn length_percent(p: &mut P, ctx: &Context, range: Bound, percent: bool) -> R<Value> {
    length_percent_anchor(p, ctx, range, percent, 0)
}

/// `ConsumeLengthOrPercent` с разрешёнными запросами якоря (`CSSAnchorQueryTypes`).
fn length_percent_anchor(p: &mut P, ctx: &Context, range: Bound, percent: bool, anchors: u8) -> R<Value> {
    with_start(p, |p, start| {
        let v = match *p.next().map_err(|_| ())? {
            Token::Dimension {
                value, ref unit, ..
            } => match Unit::from_dimension(unit) {
                Some(u @ Unit::Length(_)) => Value::Numeric(exact(p, start, value, 1.0), u),
                // `kQuirkyEms` — только в листе UA.
                None if ctx.ua_sheet && unit.eq_ignore_ascii_case("__qem") => {
                    Value::Numeric(exact(p, start, value, 1.0), Unit::QUIRKY_EMS)
                }
                _ => return Err(()),
            },
            Token::Percentage { unit_value, .. } if percent => {
                Value::Numeric(exact(p, start, unit_value * 100.0, 1.0), Unit::Percent)
            }
            // `ShouldAcceptUnitlessLength` (css_parsing_utils.cc:1295, 1383): и ноль — `kUserUnits`.
            Token::Number { value, .. } if svg::attribute_mode() => {
                Value::Numeric(exact(p, start, value, 1.0), Unit::USER_UNITS)
            }
            Token::Number { value: 0.0, .. } => {
                Value::Numeric(0.0, Unit::Length("px"))
            }
            _ => return Err(()),
        };
        match v {
            Value::Numeric(n, _) if range == Bound::NonNegative && n < 0.0 => Err(()),
            v => Ok(v),
        }
    })
    .ok()
    .or_else(|| {
        if percent {
            // `CanConsumeCalcValue` (css_parsing_utils.cc:1464).
            let accept = [CalcCategory::Length, CalcCategory::Percent, CalcCategory::LengthFunction];
            let accept = |c| accept.contains(&c) || (c == CalcCategory::Number && svg::attribute_mode());
            calc::parse_full(p, true, range.range(), &accept, &[], anchors).map(anchor_value)
        } else {
            math(p, false, range.range(), &[CalcCategory::Length])
        }
    })
}

/// `ConsumeFontSize`: `xx-small`…`-webkit-xxx-large`, `math`, иначе неотрицательная длина или
/// процент; при `quirk` (`UnitlessQuirk::kAllow`) в режиме quirks — число без единицы как `px`.
fn font_size(p: &mut P, ctx: &Context, quirk: bool) -> R<Value> {
    if let Ok(id) = p.try_parse(|p| {
        let id = K::from_name(p.expect_ident().map_err(|_| ())?).ok_or(())?;
        if id.between(K::XxSmall, K::WebkitXxxLarge) || id == K::Math {
            Ok(id)
        } else {
            Err(())
        }
    }) {
        return Some(Value::Ident(id));
    }
    length_percent(p, ctx, Bound::NonNegative, true).or_else(|| unitless_quirk(p, ctx, quirk, Bound::NonNegative))
}

/// `UnitlessQuirk::kAllow` (`ShouldAcceptUnitlessLength`): в режиме quirks число без единицы вне
/// математической функции — `px`. `quirk` — разрешает ли это грамматика свойства (или shorthand,
/// из которого оно разбирается), `range` — допустимы ли отрицательные.
fn unitless_quirk(p: &mut P, ctx: &Context, quirk: bool, range: Bound) -> R<Value> {
    if !quirk || !ctx.quirks {
        return None;
    }
    with_start(p, |p, start| match *p.next().map_err(|_| ())? {
        Token::Number { value, .. } if range == Bound::All || value >= 0.0 => {
            Ok(Value::Numeric(exact(p, start, value, 1.0), Unit::Length("px")))
        }
        _ => Err(()),
    })
    .ok()
}

/// `ConsumePercent`: процент или математическая функция категории процента.
fn percent(p: &mut P, range: Bound) -> R<Value> {
    with_start(p, |p, start| match *p.next().map_err(|_| ())? {
        Token::Percentage { unit_value, .. } if range == Bound::All || unit_value >= 0.0 => {
            Ok(Value::Numeric(exact(p, start, unit_value, 100.0), Unit::Percent))
        }
        _ => Err(()),
    })
    .ok()
    .or_else(|| math(p, true, range.range(), &[CalcCategory::Percent]))
}

/// `ConsumeInteger` с минимумом 1 (`ConsumePositiveInteger`): литерал целого типа не меньше 1,
/// математическая функция — с диапазоном `kPositiveInteger`.
fn positive_integer(p: &mut P) -> R<Value> {
    positive_integer_with(p, 0)
}

/// То же; `anchors` — признаки разбора calc (`calc::TREE_COUNT` для числа шагов `steps()`).
pub(crate) fn positive_integer_with(p: &mut P, anchors: u8) -> R<Value> {
    p.try_parse(|p| match *p.next().map_err(|_| ())? {
        Token::Number {
            int_value: Some(i), ..
        } if i >= 1 => Ok(Value::Numeric(i as f64, Unit::Integer)),
        _ => Err(()),
    })
    .ok()
    .or_else(|| {
        calc::parse_full(
            p,
            false,
            ValueRange::PositiveInteger,
            &|c| c == CalcCategory::Number,
            &[],
            anchors,
        )
        .map(|m| Value::Math(Box::new(m)))
    })
}

/// `ConsumeColumnCount`: `auto | <integer [1,∞]>`.
fn column_count(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::Auto]).or_else(|| positive_integer(p))
}

/// `ConsumeColumnLength`: `auto | <length [0,∞]>`; длина всегда в строгом режиме (без quirk).
fn column_length(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::Auto]).or_else(|| length_percent(p, ctx, Bound::NonNegative, false))
}

/// `Columns::ParseShorthand` (`ConsumeColumnWidthOrCount` до двух раз): `<column-width> ||
/// <column-count> [/ <column-height>]`, `auto` не занимает место; пропущенное — `auto`.
fn columns(p: &mut P, ctx: &Context) -> R<Parsed> {
    let (mut width, mut count) = (None, None);
    for i in 0..2 {
        if ident_value(p, ctx, &[K::Auto]).is_some() {
            continue;
        }
        if width.is_none() && let Some(v) = column_length(p, ctx) {
            width = Some(v);
        } else if count.is_none() && let Some(v) = column_count(p, ctx) {
            count = Some(v);
        } else if i == 0 {
            return None;
        }
    }
    // `/ [auto | <length [0,∞]>]`: высота колонок.
    let height = if slash(p) {
        Some(
            ident_value(p, ctx, &[K::Auto])
                .or_else(|| length_percent(p, ctx, Bound::NonNegative, false))?,
        )
    } else {
        None
    };
    let auto = || Value::Ident(K::Auto);
    Some(vec![
        (Id::ColumnWidth, width.unwrap_or_else(auto)),
        (Id::ColumnCount, count.unwrap_or_else(auto)),
        (Id::ColumnHeight, height.unwrap_or_else(auto)),
        (Id::ColumnWrap, auto()),
    ])
}

/// `ConsumeCustomIdent`: идентификатор, кроме CSS-wide слов и `default`; регистр сохраняется.
fn custom_ident(p: &mut P, ctx: &Context) -> R<Value> {
    p.try_parse(|p| {
        let s = p.expect_ident().map_err(|_| ())?;
        if K::from_name(s).is_some_and(|id| is_css_wide_in(id, ctx)) || s.eq_ignore_ascii_case("default") {
            return Err(());
        }
        Ok(Value::CustomIdent(s.to_string()))
    })
    .ok()
}

/// Слово следующего токена без его разбора (`stream.Peek().Id()`).
fn peek_id(p: &mut P) -> R<K> {
    let state = p.state();
    let id = match p.next() {
        Ok(Token::Ident(s)) => K::from_name(s),
        _ => None,
    };
    p.reset(&state);
    id
}

/// Следующий токен — функция `name` (`stream.Peek().FunctionId()`).
fn peek_function(p: &mut P, name: K) -> bool {
    let state = p.state();
    let found = matches!(p.next(), Ok(Token::Function(f)) if K::from_name(f) == Some(name));
    p.reset(&state);
    found
}

/// Конец ввода или токен-разделитель (`/`, `!`, …).
fn at_end_or_delim(p: &mut P) -> bool {
    let state = p.state();
    let end = matches!(p.next(), Err(_) | Ok(Token::Delim(_)));
    p.reset(&state);
    end
}

/// `/` с пробелами вокруг (`ConsumeSlashIncludingWhitespace`).
fn slash(p: &mut P) -> bool {
    p.try_parse(|p| p.expect_delim('/')).is_ok()
}

/// Функция `name(…)`, всё содержимое которой разбирает `f`; иначе позиция не меняется.
fn function<T>(p: &mut P, name: K, f: impl FnOnce(&mut P) -> R<T>) -> R<T> {
    p.try_parse(|p| {
        if !matches!(p.next(), Ok(Token::Function(n)) if K::from_name(n) == Some(name)) {
            return Err(());
        }
        p.parse_nested_block(|p| {
            f(p).filter(|_| p.is_exhausted())
                .ok_or_else(|| ParseError::<()>::custom(()))
        })
        .map_err(|_| ())
    })
    .ok()
}

/// `ConsumeLineHeight`: `normal`, неотрицательное число, затем неотрицательные длина или процент
/// (число без единицы — до длины, поэтому `0` — число).
fn line_height(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::Normal])
        .or_else(|| number(p, Bound::NonNegative))
        .or_else(|| length_percent(p, ctx, Bound::NonNegative, true))
}

// --- Цвет (`ConsumeColor`) ---

/// `StyleColor::IsColorKeyword`: слово, допустимое как `<color>` (именованные, системные,
/// `transparent`, `currentcolor`, внутренние).
pub fn is_color_keyword(id: K) -> bool {
    id.between(K::Aqua, K::InternalCurrentSearchTextColor)
        || id.between(K::Aliceblue, K::Yellowgreen)
        || id == K::Menu
}

/// Цвет слова, не зависящий от темы и элемента: именованный цвет CSS Color 4 §6.1 (таблица
/// `cssparser::color`) или `transparent` (§6.3, `rgb(0 0 0 / 0)`). Системные цвета, `currentcolor`
/// и внутренние слова зависят от цветовой схемы, темы или элемента — `None`.
pub fn named_color(id: K) -> Option<Rgba> {
    if !is_color_keyword(id) {
        return None;
    }
    if id == K::Transparent {
        return Some(Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 });
    }
    let (r, g, b) = cssparser::color::parse_named_color(id.name()).ok()?;
    Some(Rgba { r: f64::from(r), g: f64::from(g), b: f64::from(b), a: 1.0 })
}

// --- Longhands (`ParseSingleValue`) ---

const WIDTH_KEYWORDS: &[K] = &[
    K::WebkitMinContent,
    K::WebkitMaxContent,
    K::WebkitFillAvailable,
    K::WebkitFitContent,
    K::MinContent,
    K::MaxContent,
    K::FitContent,
    K::Stretch,
];

fn width_or_height(p: &mut P, ctx: &Context, extra: K, quirk: bool) -> R<Value> {
    ident_value(p, ctx, &[extra])
        .or_else(|| ident_value(p, ctx, WIDTH_KEYWORDS))
        .or_else(|| length_percent_anchor(p, ctx, Bound::NonNegative, true, calc::ANCHOR_SIZE))
        .or_else(|| unitless_quirk(p, ctx, quirk, Bound::NonNegative))
}

/// `anchors` — `ANCHOR | ANCHOR_SIZE` у `inset`, `ANCHOR_SIZE` у полей.
fn margin_or_offset(p: &mut P, ctx: &Context, anchors: u8, quirk: bool) -> R<Value> {
    ident_value(p, ctx, &[K::Auto])
        .or_else(|| length_percent_anchor(p, ctx, Bound::All, true, anchors))
        .or_else(|| unitless_quirk(p, ctx, quirk, Bound::All))
}

fn is_inset(prop: Id) -> bool {
    matches!(
        prop,
        Id::Top | Id::Right | Id::Bottom | Id::Left | Id::InsetBlockStart | Id::InsetBlockEnd
            | Id::InsetInlineStart | Id::InsetInlineEnd
    )
}

fn offset_anchors(prop: Id) -> u8 {
    if is_inset(prop) { calc::ANCHOR | calc::ANCHOR_SIZE } else { calc::ANCHOR_SIZE }
}

fn border_width(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::Thin, K::Medium, K::Thick])
        .or_else(|| length_percent(p, ctx, Bound::NonNegative, false))
}

/// `ParseBorderWidthSide` у физической стороны — longhand или `border-width`: с quirk
/// (`border`, `border-top` и логические стороны — без него).
fn quirky_border_width(p: &mut P, ctx: &Context) -> R<Value> {
    border_width(p, ctx).or_else(|| unitless_quirk(p, ctx, true, Bound::NonNegative))
}

fn padding(p: &mut P, ctx: &Context, quirk: bool) -> R<Value> {
    length_percent(p, ctx, Bound::NonNegative, true)
        .or_else(|| unitless_quirk(p, ctx, quirk, Bound::NonNegative))
}

fn gap(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::Normal]).or_else(|| length_percent(p, ctx, Bound::NonNegative, true))
}

fn keyword_of(prop: Id, p: &mut P, ctx: &Context) -> R<Value> {
    p.try_parse(|p| {
        let id = ident(p, ctx).ok_or(())?;
        if prop.keywords().iter().any(|k| k.eq_ignore_ascii_case(id.name())) {
            Ok(Value::Ident(id))
        } else {
            Err(())
        }
    })
    .ok()
}

fn is_margin(prop: Id) -> bool {
    matches!(
        prop,
        Id::MarginTop
            | Id::MarginRight
            | Id::MarginBottom
            | Id::MarginLeft
            | Id::MarginBlockStart
            | Id::MarginBlockEnd
            | Id::MarginInlineStart
            | Id::MarginInlineEnd
            | Id::Top
            | Id::Right
            | Id::Bottom
            | Id::Left
            | Id::InsetBlockStart
            | Id::InsetBlockEnd
            | Id::InsetInlineStart
            | Id::InsetInlineEnd
    )
}

/// Значение одного longhand; `None` — частной грамматики нет и общий разбор не подходит, либо
/// значение недопустимо.
fn longhand(prop: Id, p: &mut P, ctx: &Context) -> R<Value> {
    use Id::*;
    if is_margin(prop) {
        // Физические поля и смещения; у логических `UnitlessQuirk::kForbid`.
        let quirk = matches!(prop, MarginTop | MarginRight | MarginBottom | MarginLeft | Top | Right | Bottom | Left);
        return margin_or_offset(p, ctx, offset_anchors(prop), quirk);
    }
    match prop {
        Display => display(p, ctx),
        OutlineWidth => border_width(p, ctx),
        OutlineOffset => length_percent(p, ctx, Bound::All, false),
        // `CSSParserFastPaths::IsValidKeywordPropertyAndValue`: `auto | none | inset..double`
        // (без `hidden`).
        OutlineStyle => ident_value(
            p,
            ctx,
            &[K::Auto, K::None, K::Inset, K::Groove, K::Outset, K::Ridge, K::Dotted, K::Dashed,
              K::Solid, K::Double],
        ),
        ColumnRuleWidth | RowRuleWidth => gap_list(p, ctx, RuleKind::Width),
        ColumnRuleStyle | RowRuleStyle => gap_list(p, ctx, RuleKind::Style),
        ColumnRuleColor | RowRuleColor => gap_list(p, ctx, RuleKind::Color),
        BorderTopLeftRadius | BorderTopRightRadius | BorderBottomRightRadius | BorderBottomLeftRadius
        | BorderStartStartRadius | BorderStartEndRadius | BorderEndStartRadius
        | BorderEndEndRadius => radius::corner(p, ctx),
        BorderImageSource | WebkitMaskBoxImageSource => misc::image_or_none(p, ctx),
        BorderImageRepeat | WebkitMaskBoxImageRepeat => border_image::repeat(p, ctx),
        BorderImageSlice | WebkitMaskBoxImageSlice => border_image::slice(p, ctx, false),
        BorderImageWidth | WebkitMaskBoxImageWidth => border_image::width(p, ctx),
        BorderImageOutset | WebkitMaskBoxImageOutset => border_image::outset(p, ctx),
        WebkitBorderImage => border_image::webkit(p, ctx),
        // `*::ParseSingleValue` → `ConsumeColor`: в json5 у этих свойств `typedom_types` только
        // `Keyword` (`currentcolor`), грамматика — `<color>`.
        Color | BackgroundColor | BorderTopColor | BorderRightColor | BorderBottomColor
        | BorderLeftColor | BorderBlockStartColor | BorderBlockEndColor | BorderInlineStartColor
        | BorderInlineEndColor | OutlineColor | TextDecorationColor | TextEmphasisColor
        | FloodColor | LightingColor | StopColor | WebkitTextFillColor
        | WebkitTextStrokeColor | WebkitTapHighlightColor => color(p, ctx),
        PaddingTop | PaddingRight | PaddingBottom | PaddingLeft => padding(p, ctx, true),
        PaddingBlockStart | PaddingBlockEnd | PaddingInlineStart | PaddingInlineEnd => padding(p, ctx, false),
        Width | Height | MinWidth | MinHeight => width_or_height(p, ctx, K::Auto, true),
        InlineSize | BlockSize | MinInlineSize | MinBlockSize => width_or_height(p, ctx, K::Auto, false),
        MaxWidth | MaxHeight => width_or_height(p, ctx, K::None, true),
        MaxInlineSize | MaxBlockSize => width_or_height(p, ctx, K::None, false),
        BorderTopWidth | BorderRightWidth | BorderBottomWidth | BorderLeftWidth => quirky_border_width(p, ctx),
        BorderBlockStartWidth | BorderBlockEndWidth | BorderInlineStartWidth
        | BorderInlineEndWidth => border_width(p, ctx),
        FlexGrow | FlexShrink => number(p, Bound::NonNegative),
        FlexBasis => ident_value(p, ctx, &[K::Auto, K::Content])
            .or_else(|| ident_value(p, ctx, WIDTH_KEYWORDS))
            .or_else(|| length_percent(p, ctx, Bound::NonNegative, true)),
        Opacity | FillOpacity | StrokeOpacity | StopOpacity | FloodOpacity => alpha(p),
        Fill | Stroke => svg::paint(p, ctx),
        StrokeWidth => svg::length(p, ctx, Bound::NonNegative),
        StrokeDashoffset => svg::length(p, ctx, Bound::All),
        StrokeDasharray => svg::dasharray(p, ctx),
        StrokeMiterlimit => number(p, Bound::NonNegative),
        MarkerStart | MarkerMid | MarkerEnd => svg::marker(p, ctx),
        PaintOrder => svg::paint_order(p, ctx),
        BaselineShift => svg::baseline_shift(p, ctx),
        X | Y | Cx | Cy => svg::geometry(p, ctx, Bound::All),
        R => svg::geometry(p, ctx, Bound::NonNegative),
        Rx | Ry => svg::radius(p, ctx),
        D => svg::d(p, ctx),
        Order => integer(p),
        RowGap | ColumnGap => gap(p, ctx),
        ColumnCount => column_count(p, ctx),
        ColumnWidth | ColumnHeight => column_length(p, ctx),
        Orphans | Widows => positive_integer(p),
        JustifyContent => content_alignment(p, ctx, false),
        AlignContent => content_alignment(p, ctx, true),
        AlignItems => self_alignment(p, ctx, false, false),
        AlignSelf => self_alignment(p, ctx, true, false),
        JustifySelf => self_alignment(p, ctx, true, true),
        JustifyItems => justify_items(p, ctx),
        ZIndex => ident_value(p, ctx, &[K::Auto]).or_else(|| integer(p)),
        VerticalAlign => misc::vertical_align(p, ctx),
        AspectRatio => misc::aspect_ratio(p, ctx),
        BackgroundImage | BackgroundPositionX | BackgroundPositionY | BackgroundSize
        | BackgroundRepeat | BackgroundAttachment | BackgroundOrigin | BackgroundClip
        | BackgroundBlendMode => background::longhand(prop, p, ctx),
        ListStyleImage => misc::image_or_none(p, ctx),
        ListStyleType => misc::list_style_type(p, ctx),
        Content => content::content(p, ctx),
        Quotes => content::quotes(p, ctx),
        CounterIncrement => content::counters(p, ctx, 1.0),
        CounterReset | CounterSet => content::counters(p, ctx, 0.0),
        WebkitLocale => misc::locale(p, ctx),
        ScrollbarGutter => misc::scrollbar_gutter(p, ctx),
        ScrollbarColor => misc::scrollbar_color(p, ctx),
        Resize => misc::resize(p, ctx),
        ColorScheme => misc::color_scheme(p, ctx),
        WebkitBorderHorizontalSpacing | WebkitBorderVerticalSpacing => misc::border_spacing(p, ctx),
        LetterSpacing | WordSpacing => text::spacing(p, ctx),
        TextIndent => text::indent(p, ctx),
        TabSize => text::tab_size(p, ctx),
        TextDecorationSkipSpaces => text::skip_spaces(p, ctx),
        WebkitUserModify | WebkitUserDrag | WebkitLineBreak => keyword_of(prop, p, ctx),
        FontSize => font_size(p, ctx, true),
        LineHeight => line_height(p, ctx),
        FontFamily => font::family(p, ctx),
        FontStyle => font::style(p, ctx),
        FontWeight => font::weight(p, ctx),
        FontStretch => font::stretch(p, ctx),
        FontVariantLigatures => font::ligatures(p, ctx),
        FontVariantNumeric => font::numeric(p, ctx),
        FontVariantEastAsian => font::east_asian(p, ctx),
        FontVariantAlternates => font::alternates(p, ctx),
        // Настройки OpenType, подгонка размера, палитры.
        FontFeatureSettings => font::feature_settings(p, ctx),
        FontVariationSettings => font::variation_settings(p, ctx),
        FontSizeAdjust => font::size_adjust(p, ctx),
        FontLanguageOverride => font::language_override(p, ctx),
        FontPalette => font::palette(p, ctx),
        GridTemplateRows | GridTemplateColumns => grid::rows_or_columns(p, ctx),
        GridAutoRows | GridAutoColumns => grid::track_list(p, ctx, grid::TrackList::Auto),
        GridTemplateAreas => grid::areas(p, ctx),
        GridAutoFlow => grid::auto_flow(p, ctx),
        GridRowStart | GridRowEnd | GridColumnStart | GridColumnEnd => grid::line(p, ctx),
        Transform => transform::transform(p, ctx, false),
        Translate => transform::translate(p, ctx),
        Rotate => transform::rotate(p, ctx),
        Scale => transform::scale(p, ctx),
        Perspective => transform::perspective(p, ctx, false),
        PerspectiveOrigin => transform::perspective_origin(p, ctx),
        TransformOrigin => transform::transform_origin(p, ctx),
        Filter | BackdropFilter => filter::filter_list(p, ctx),
        BoxShadow => shadow::list(p, ctx, shadow::InsetAndSpread::Allow),
        TextShadow => shadow::list(p, ctx, shadow::InsetAndSpread::Forbid),
        Contain => contain::contain(p, ctx),
        Appearance => text::appearance(p, ctx),
        TextDecorationLine => text::line(p, ctx),
        TextDecorationThickness => text::thickness(p, ctx),
        TextDecorationInset => text::inset(p, ctx),
        TextUnderlineOffset => text::underline_offset(p, ctx),
        TextUnderlinePosition => text::underline_position(p, ctx),
        ContainerName => contain::container_name(p, ctx),
        ContainerType => contain::container_type(p, ctx),
        WillChange => contain::will_change(p, ctx),
        OverflowClipMargin => contain::overflow_clip_margin(p, ctx),
        // `ConsumeLength(kAll)` без quirk.
        ScrollMarginTop | ScrollMarginRight | ScrollMarginBottom | ScrollMarginLeft
        | ScrollMarginBlockStart | ScrollMarginBlockEnd | ScrollMarginInlineStart
        | ScrollMarginInlineEnd => length_percent(p, ctx, Bound::All, false),
        // `ConsumeScrollPadding`: `auto | <length-percentage [0,∞]>`.
        ScrollPaddingTop | ScrollPaddingRight | ScrollPaddingBottom | ScrollPaddingLeft
        | ScrollPaddingBlockStart | ScrollPaddingBlockEnd | ScrollPaddingInlineStart
        | ScrollPaddingInlineEnd => ident_value(p, ctx, &[K::Auto])
            .or_else(|| length_percent(p, ctx, Bound::NonNegative, true)),
        _ => shorthands::longhand(prop, p, ctx),
    }
}

/// Общий разбор: `keywords` свойства, если `typedom_types` — только `Keyword`. Остальные типы
/// (`Length`, `Number`, …) несут диапазоны и формы, которых в json5 нет, — без частной
/// грамматики свойство не разбирается.
fn generic(prop: Id, p: &mut P, ctx: &Context) -> R<Value> {
    let types = prop.typedom_types();
    if types.is_empty() || !types.iter().all(|t| t == "Keyword") {
        return None;
    }
    keyword_of(prop, p, ctx)
}

// `Display::ParseSingleValue` и `ParseDisplayMultipleKeywords`.
fn is_display_outside(id: K) -> bool {
    id.between(K::Inline, K::Block)
}
fn is_display_inside(id: K, ctx: &Context) -> bool {
    if id == K::GridLanes {
        return (ctx.enabled)("CSSGridLanesLayout");
    }
    id.between(K::FlowRoot, K::GridLanes) || id == K::Math || id == K::Ruby
}
fn is_display_box(id: K) -> bool {
    matches!(id, K::None | K::Contents)
}
fn is_display_internal(id: K) -> bool {
    id.between(K::TableRowGroup, K::RubyText)
}
fn is_display_legacy(id: K, ctx: &Context) -> bool {
    if id == K::InlineGridLanes {
        return (ctx.enabled)("CSSGridLanesLayout");
    }
    id.between(K::InlineBlock, K::WebkitInlineFlex)
}

fn display(p: &mut P, ctx: &Context) -> R<Value> {
    let first = ident(p, ctx)?;
    let mut words = vec![first];
    if let Some(second) = ident(p, ctx) {
        words.push(second);
        if let Some(third) = ident(p, ctx) {
            words.push(third);
        }
    } else {
        return if first == K::Flow {
            Some(Value::Ident(K::Block))
        } else if first == K::ListItem
            || is_display_box(first)
            || is_display_internal(first)
            || is_display_legacy(first, ctx)
            || is_display_inside(first, ctx)
            || is_display_outside(first)
        {
            Some(Value::Ident(first))
        } else {
            None
        };
    }
    let (mut outside, mut inside, mut list_item) = (None, None, None);
    for w in words {
        if outside.is_none() && is_display_outside(w) {
            outside = Some(w);
        } else if inside.is_none() && is_display_inside(w, ctx) {
            inside = Some(w);
        } else if list_item.is_none() && w == K::ListItem {
            list_item = Some(w);
        } else {
            return None;
        }
    }
    if list_item.is_some() && inside.is_some_and(|i| i != K::Flow && i != K::FlowRoot) {
        return None;
    }
    // `AdjustDisplayKeywords`.
    let (out0, in0) = (outside, inside);
    match in0 {
        Some(K::Flow) => {
            if out0.is_some() {
                inside = None;
            }
        }
        Some(i @ (K::Flex | K::FlowRoot | K::Grid | K::GridLanes | K::Table)) => {
            if out0 == Some(K::Block) {
                outside = None;
            } else if out0 == Some(K::Inline) && list_item.is_none() {
                outside = None;
                inside = Some(match i {
                    K::Flex => K::InlineFlex,
                    K::FlowRoot => K::InlineBlock,
                    K::Grid => K::InlineGrid,
                    K::GridLanes => K::InlineGridLanes,
                    _ => K::InlineTable,
                });
            }
        }
        Some(K::Math | K::Ruby) if out0 == Some(K::Inline) => outside = None,
        _ => {}
    }
    if list_item.is_some() {
        if out0 == Some(K::Block) {
            outside = None;
        }
        if in0 == Some(K::Flow) {
            inside = None;
        }
    }
    let list: Vec<Value> = [outside, inside, list_item]
        .into_iter()
        .flatten()
        .map(Value::Ident)
        .collect();
    Some(if list.len() == 1 {
        list.into_iter().next()?
    } else {
        Value::List(Sep::Space, list)
    })
}

// Выравнивание (`css_parsing_utils`: `ConsumeContentDistributionOverflowPosition`,
// `ConsumeSelfPositionOverflowPosition`).
const CONTENT_DISTRIBUTION: &[K] = &[K::SpaceBetween, K::SpaceAround, K::SpaceEvenly, K::Stretch];
const CONTENT_POSITION: &[K] = &[K::Center, K::Start, K::End, K::FlexStart, K::FlexEnd];
const SELF_POSITION: &[K] = &[
    K::Center,
    K::Start,
    K::End,
    K::SelfStart,
    K::SelfEnd,
    K::FlexStart,
    K::FlexEnd,
];
const OVERFLOW_POSITION: &[K] = &[K::Unsafe, K::Safe];

/// `<baseline-position>`: `first baseline` сериализуется как `baseline`.
fn baseline_position(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::Baseline]) {
        return Some(v);
    }
    p.try_parse(|p| {
        let pre = ident_in(p, ctx, &[K::First, K::Last]).ok_or(())?;
        ident_in(p, ctx, &[K::Baseline]).ok_or(())?;
        Ok::<_, ()>(if pre == K::First {
            Value::Ident(K::Baseline)
        } else {
            Value::List(Sep::Space, vec![Value::Ident(K::Last), Value::Ident(K::Baseline)])
        })
    })
    .ok()
}

/// `baseline | first baseline`.
fn first_baseline(p: &mut P, ctx: &Context) -> R<Value> {
    p.try_parse(|p| {
        if ident_in(p, ctx, &[K::First]).is_some() {
            ident_in(p, ctx, &[K::Baseline]).ok_or(())?;
            return Ok(Value::Ident(K::Baseline));
        }
        ident_value(p, ctx, &[K::Baseline]).ok_or(())
    })
    .ok()
}

/// `<overflow-position>? <position>`.
fn overflow_position(p: &mut P, ctx: &Context, positions: &[K]) -> R<Value> {
    let overflow = ident_in(p, ctx, OVERFLOW_POSITION);
    let pos = ident_in(p, ctx, positions)?;
    Some(match overflow {
        Some(o) => Value::List(Sep::Space, vec![Value::Ident(o), Value::Ident(pos)]),
        None => Value::Ident(pos),
    })
}

fn content_alignment(p: &mut P, ctx: &Context, align: bool) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::Normal]) {
        return Some(v);
    }
    // `ConsumeFirstBaseline`: у `align-content` только `first baseline`.
    if align && let Some(v) = first_baseline(p, ctx) {
        return Some(v);
    }
    if let Some(v) = ident_value(p, ctx, CONTENT_DISTRIBUTION) {
        return Some(v);
    }
    let positions: Vec<K> = if align {
        CONTENT_POSITION.to_vec()
    } else {
        [CONTENT_POSITION, &[K::Left, K::Right]].concat()
    };
    p.try_parse(|p| overflow_position(p, ctx, &positions).ok_or(())).ok()
}

fn self_alignment(p: &mut P, ctx: &Context, auto: bool, justify: bool) -> R<Value> {
    let mut simple = vec![K::Normal, K::Stretch];
    // `DisableAnchorCenterOnAlignJustifyItems`: `align-items`/`justify-items` без `anchor-center`.
    if auto || !(ctx.enabled)("DisableAnchorCenterOnAlignJustifyItems") {
        simple.push(K::AnchorCenter);
    }
    if auto {
        simple.push(K::Auto);
    }
    if let Some(v) = ident_value(p, ctx, &simple) {
        return Some(v);
    }
    if let Some(v) = baseline_position(p, ctx) {
        return Some(v);
    }
    let positions: Vec<K> = if justify {
        [SELF_POSITION, &[K::Left, K::Right]].concat()
    } else {
        SELF_POSITION.to_vec()
    };
    p.try_parse(|p| overflow_position(p, ctx, &positions).ok_or(())).ok()
}

/// `justify-items`: как `justify-self` без `auto`, плюс `legacy && [left | right | center]`.
fn justify_items(p: &mut P, ctx: &Context) -> R<Value> {
    if let Ok(v) = p.try_parse(|p| {
        let a = ident_in(p, ctx, &[K::Legacy, K::Left, K::Right, K::Center]).ok_or(())?;
        let b = ident_in(p, ctx, &[K::Legacy, K::Left, K::Right, K::Center]);
        match (a, b) {
            (K::Legacy, None) => Ok(Value::Ident(K::Legacy)),
            (K::Legacy, Some(x)) if x != K::Legacy => {
                Ok(Value::List(Sep::Space, vec![Value::Ident(K::Legacy), Value::Ident(x)]))
            }
            (x, Some(K::Legacy)) if x != K::Legacy => {
                Ok(Value::List(Sep::Space, vec![Value::Ident(K::Legacy), Value::Ident(x)]))
            }
            _ => Err(()),
        }
    }) {
        return Some(v);
    }
    self_alignment(p, ctx, false, true)
}

// --- Shorthands (`ParseShorthand`) ---

/// `WhiteSpace::ParseShorthand`: готовое слово (`normal`, `pre`, …) только в конце значения,
/// иначе жадно `white-space-collapse || text-wrap-mode` (`ConsumeShorthandGreedilyViaLonghands`).
fn white_space(p: &mut P, ctx: &Context) -> R<Parsed> {
    let predefined = p.try_parse(|p| {
        let id = ident_in(p, ctx, &[K::BreakSpaces, K::Normal, K::Nowrap, K::Pre, K::PreLine, K::PreWrap])
            .ok_or(())?;
        if at_end_or_delim(p) { Ok(id) } else { Err(()) }
    });
    if let Ok(id) = predefined {
        let (collapse, wrap) = match id {
            K::BreakSpaces => (K::BreakSpaces, K::Wrap),
            K::Normal => (K::Collapse, K::Wrap),
            K::Nowrap => (K::Collapse, K::Nowrap),
            K::Pre => (K::Preserve, K::Nowrap),
            K::PreLine => (K::PreserveBreaks, K::Wrap),
            _ => (K::Preserve, K::Wrap),
        };
        return Some(vec![
            (Id::WhiteSpaceCollapse, Value::Ident(collapse)),
            (Id::TextWrapMode, Value::Ident(wrap)),
        ]);
    }
    let (mut collapse, mut wrap) = (None, None);
    for _ in 0..2 {
        if collapse.is_none() && let Some(v) = keyword_of(Id::WhiteSpaceCollapse, p, ctx) {
            collapse = Some(v);
        } else if wrap.is_none() && let Some(v) = keyword_of(Id::TextWrapMode, p, ctx) {
            wrap = Some(v);
        }
    }
    if collapse.is_none() && wrap.is_none() {
        return None;
    }
    Some(vec![
        // `use_initial_value_function = false`: пропущенное — ключевое слово `initial`.
        (Id::WhiteSpaceCollapse, collapse.unwrap_or(Value::Ident(K::Initial))),
        (Id::TextWrapMode, wrap.unwrap_or(Value::Ident(K::Initial))),
    ])
}

fn shorthand(prop: Id, p: &mut P, ctx: &Context) -> R<Parsed> {
    use Id::*;
    let lh = prop.longhands();
    match prop {
        Margin | Inset => {
            let a = offset_anchors(lh[0]);
            four(lh, p, |p| margin_or_offset(p, ctx, a, prop == Margin))
        }
        Padding => four(lh, p, |p| padding(p, ctx, true)),
        ScrollMargin | ScrollPadding => four(lh, p, |p| longhand(lh[0], p, ctx)),
        Container => contain::container(p, ctx),
        Marker => {
            let v = svg::marker(p, ctx)?;
            Some(lh.iter().map(|&l| (l, v.clone())).collect())
        }
        TextDecoration => text::decoration(p, ctx),
        BorderSpacing => misc::border_spacing_shorthand(p, ctx),
        BorderWidth => four(lh, p, |p| quirky_border_width(p, ctx)),
        BorderStyle => four(lh, p, |p| keyword_of(lh[0], p, ctx)),
        BorderColor => four(lh, p, |p| color(p, ctx)),
        BorderTop | BorderRight | BorderBottom | BorderLeft => {
            let (w, s, c) = border_initial(border_line(p, ctx, false)?);
            Some(by_suffix(lh, w, s, c))
        }
        // `use_initial_value_function = false`: пропущенное — ключевое слово `initial`.
        BorderBlockStart | BorderBlockEnd | BorderInlineStart | BorderInlineEnd => {
            let [w, s, c] = border_line(p, ctx, false)?.map(|v| v.unwrap_or(Value::Ident(K::Initial)));
            Some(by_suffix(lh, w, s, c))
        }
        BorderBlock | BorderInline => {
            let (w, s, c) = border_initial(border_line(p, ctx, true)?);
            Some(by_suffix(lh, w, s, c))
        }
        BorderBlockWidth | BorderInlineWidth => two_with(lh, p, |p| border_width(p, ctx)),
        BorderBlockStyle | BorderInlineStyle => two_with(lh, p, |p| keyword_of(lh[0], p, ctx)),
        BorderBlockColor | BorderInlineColor => two_with(lh, p, |p| color(p, ctx)),
        Border => {
            let (w, s, c) = border_initial(border_line(p, ctx, true)?);
            // Все ширины, затем все стили, затем все цвета; `border-image` — в начальные значения.
            let mut out = Vec::new();
            for (sub, v) in [(BorderWidth, w), (BorderStyle, s), (BorderColor, c)] {
                out.extend(sub.longhands().iter().map(|&l| (l, v.clone())));
            }
            out.extend(border_image_initial());
            Some(out)
        }
        BorderImage | WebkitMaskBoxImage => border_image::shorthand(prop, p, ctx),
        // `ConsumeShorthandVia2Longhands`: каждое значение — грамматикой своего longhand.
        MarginBlock | MarginInline | InsetBlock | InsetInline | PaddingBlock | PaddingInline
        | ScrollMarginBlock | ScrollMarginInline | ScrollPaddingBlock | ScrollPaddingInline
        | Overflow => two(lh, p, ctx),
        Flex => flex(p, ctx),
        FlexFlow => {
            let (mut dir, mut wrap) = (None, None);
            for _ in 0..2 {
                if dir.is_none() && let Some(v) = keyword_of(FlexDirection, p, ctx) {
                    dir = Some(v);
                } else if wrap.is_none() && let Some(v) = keyword_of(FlexWrap, p, ctx) {
                    wrap = Some(v);
                }
            }
            if dir.is_none() && wrap.is_none() {
                return None;
            }
            Some(vec![
                (FlexDirection, dir.unwrap_or(Value::Ident(K::Row))),
                (FlexWrap, wrap.unwrap_or(Value::Ident(K::Nowrap))),
            ])
        }
        WhiteSpace => white_space(p, ctx),
        Gap => {
            let row = gap(p, ctx)?;
            let col = gap(p, ctx).unwrap_or_else(|| row.clone());
            Some(vec![(RowGap, row), (ColumnGap, col)])
        }
        Background => background::background(p, ctx),
        BackgroundPosition => background::background_position(p, ctx),
        Outline => outline(p, ctx),
        ListStyle => misc::list_style(p, ctx),
        ColumnRule => {
            let [w, s, c] = gap_rule_lists(p, ctx)?;
            Some(by_suffix(lh, w, s, c))
        }
        Columns => columns(p, ctx),
        Font => font::font(p, ctx),
        FontVariant => font::variant(p, ctx),
        FontSynthesis => font::synthesis(p, ctx),
        Grid => grid::grid(p, ctx),
        GridTemplate => {
            let (rows, columns, areas) = grid::template(p, ctx)?;
            Some(vec![
                (GridTemplateRows, rows),
                (GridTemplateColumns, columns),
                (GridTemplateAreas, areas),
            ])
        }
        GridRow | GridColumn => grid::position(lh, p, ctx),
        GridArea => grid::area(p, ctx),
        PlaceContent => place_content(p, ctx),
        PlaceItems | PlaceSelf => place_items(lh, p, ctx),
        _ => shorthands::shorthand(prop, p, ctx),
    }
}

/// `PlaceContent::ParseShorthand`: второе значение по умолчанию — первое, разобранное как
/// `justify-content`; для `<baseline-position>` — `start`.
fn place_content(p: &mut P, ctx: &Context) -> R<Parsed> {
    let start = p.state();
    let baseline = matches!(peek_id(p), Some(K::Baseline | K::First | K::Last));
    let align = content_alignment(p, ctx, true)?;
    let justify = match content_alignment(p, ctx, false) {
        Some(v) => v,
        None if baseline => Value::Ident(K::Start),
        None => {
            p.reset(&start);
            content_alignment(p, ctx, false)?
        }
    };
    Some(vec![
        (Id::AlignContent, align),
        (Id::JustifyContent, justify),
    ])
}

/// `PlaceItems::ParseShorthand` и `PlaceSelf::ParseShorthand`: второе значение по умолчанию —
/// первое, разобранное грамматикой второго longhand и занявшее тот же текст.
fn place_items(lh: &[Id], p: &mut P, ctx: &Context) -> R<Parsed> {
    let start = p.state();
    let align = longhand(lh[0], p, ctx)?;
    let justify = match longhand(lh[1], p, ctx) {
        Some(v) => v,
        None => {
            let align_end = p.position();
            p.reset(&start);
            let v = longhand(lh[1], p, ctx)?;
            if p.position() != align_end {
                return None;
            }
            v
        }
    };
    Some(vec![(lh[0], align), (lh[1], justify)])
}

/// Longhands `border-image` с их `Longhand::InitialValue()`, в порядке `borderImageShorthand()`.
pub(crate) fn border_image_initial() -> [(Id, Value); 5] {
    let one = |v| Value::List(Sep::Space, vec![v]);
    [
        (Id::BorderImageSource, Value::Ident(K::None)),
        (Id::BorderImageSlice, one(Value::Numeric(100.0, Unit::Percent))),
        (Id::BorderImageWidth, one(Value::Numeric(1.0, Unit::Number))),
        (Id::BorderImageOutset, one(Value::Numeric(0.0, Unit::Number))),
        (Id::BorderImageRepeat, one(Value::Ident(K::Stretch))),
    ]
}

/// `ConsumeShorthandVia2Longhands`: второе значение по умолчанию — первое.
fn two(lh: &[Id], p: &mut P, ctx: &Context) -> R<Parsed> {
    let first = longhand(lh[0], p, ctx)?;
    let second = longhand(lh[1], p, ctx).unwrap_or_else(|| first.clone());
    Some(vec![(lh[0], first), (lh[1], second)])
}

/// `ConsumeShorthandVia2Longhands` с общей грамматикой обоих longhands.
fn two_with(lh: &[Id], p: &mut P, mut f: impl FnMut(&mut P) -> R<Value>) -> R<Parsed> {
    let first = f(p)?;
    let second = f(p).unwrap_or_else(|| first.clone());
    Some(vec![(lh[0], first), (lh[1], second)])
}

/// `ConsumeShorthandVia4Longhands`.
fn four(lh: &[Id], p: &mut P, mut f: impl FnMut(&mut P) -> R<Value>) -> R<Parsed> {
    let top = f(p)?;
    let right = f(p);
    let bottom = right.as_ref().and_then(|_| f(p));
    let left = bottom.as_ref().and_then(|_| f(p));
    let right = right.unwrap_or_else(|| top.clone());
    let bottom = bottom.unwrap_or_else(|| top.clone());
    let left = left.unwrap_or_else(|| right.clone());
    Some(lh.iter().copied().zip([top, right, bottom, left]).collect())
}

/// `<line-width> || <line-style> || <color>`, пропуски — `None`. `commas` — сокращения через
/// `ConsumeBorderShorthand` (`border`, `border-block`, `border-inline`): после каждой части
/// допустима запятая (`1px, solid`); у сторон (`ConsumeShorthandGreedilyViaLonghands`) — нет.
fn border_line(p: &mut P, ctx: &Context, commas: bool) -> R<[Option<Value>; 3]> {
    let (mut w, mut s, mut c) = (None, None, None);
    loop {
        if w.is_none() && let Some(v) = border_width(p, ctx) {
            w = Some(v);
        } else if s.is_none() && let Some(v) = keyword_of(Id::BorderTopStyle, p, ctx) {
            s = Some(v);
        } else if c.is_none() && let Some(v) = color(p, ctx) {
            c = Some(v);
        } else {
            break;
        }
        if commas {
            let _ = p.try_parse(|p| p.expect_comma());
        }
    }
    let parts = [w, s, c];
    parts.iter().any(Option::is_some).then_some(parts)
}

/// Пропущенные части рамки — начальные значения longhands.
fn border_initial([w, s, c]: [Option<Value>; 3]) -> (Value, Value, Value) {
    (
        w.unwrap_or(Value::Ident(K::Medium)),
        s.unwrap_or(Value::Ident(K::None)),
        c.unwrap_or(Value::Ident(K::Currentcolor)),
    )
}

/// `outline`: `ConsumeShorthandGreedilyViaLonghands` по `outline-color`, `-style`, `-width`.
fn outline(p: &mut P, ctx: &Context) -> R<Parsed> {
    let (mut c, mut s, mut w) = (None, None, None);
    loop {
        if c.is_none() && let Some(v) = color(p, ctx) {
            c = Some(v);
        } else if s.is_none() && let Some(v) = longhand(Id::OutlineStyle, p, ctx) {
            s = Some(v);
        } else if w.is_none() && let Some(v) = border_width(p, ctx) {
            w = Some(v);
        } else {
            break;
        }
    }
    if c.is_none() && s.is_none() && w.is_none() {
        return None;
    }
    Some(vec![
        // `use_initial_value_function = false`: пропущенное — ключевое слово `initial`.
        (Id::OutlineColor, c.unwrap_or(Value::Ident(K::Initial))),
        (Id::OutlineStyle, s.unwrap_or(Value::Ident(K::Initial))),
        (Id::OutlineWidth, w.unwrap_or(Value::Ident(K::Initial))),
    ])
}

#[derive(Clone, Copy, PartialEq)]
enum RuleKind {
    Width,
    Style,
    Color,
}

/// `ConsumeGapDecorationPropertyValue`.
fn gap_value(p: &mut P, ctx: &Context, kind: RuleKind) -> R<Value> {
    match kind {
        RuleKind::Width => border_width(p, ctx),
        RuleKind::Style => keyword_of(Id::ColumnRuleStyle, p, ctx),
        RuleKind::Color => color(p, ctx),
    }
}

/// `auto | <integer [1,∞]>` и запятая после него (начало `repeat()`).
fn gap_repeat_head(p: &mut P, ctx: &Context) -> R<Value> {
    let head = ident_value(p, ctx, &[K::Auto])
        .or_else(|| integer(p).filter(|v| matches!(v, Value::Numeric(n, _) if *n >= 1.0) || matches!(v, Value::Math(_))))?;
    p.expect_comma().ok()?;
    Some(head)
}

/// `ConsumeGapDecorationPropertyList`: `[ <value> | repeat(auto | <n>, <value>#) ]#`, не более
/// одного `repeat(auto, …)`.
fn gap_list(p: &mut P, ctx: &Context, kind: RuleKind) -> R<Value> {
    if p.is_exhausted() {
        return None;
    }
    let mut auto_seen = false;
    let mut items = Vec::new();
    loop {
        let item = if let Some(v) = function(p, K::Repeat, |p| {
            let mut args = vec![gap_repeat_head(p, ctx)?];
            loop {
                args.push(gap_value(p, ctx, kind)?);
                if p.try_parse(|p| p.expect_comma()).is_err() {
                    break;
                }
            }
            Some(args)
        }) {
            if v[0] == Value::Ident(K::Auto) {
                if auto_seen {
                    return None;
                }
                auto_seen = true;
            }
            Value::Function(K::Repeat, v)
        } else if let Some(v) = gap_value(p, ctx, kind) {
            v
        } else {
            break;
        };
        items.push(item);
        if p.try_parse(|p| p.expect_comma()).is_err() {
            break;
        }
    }
    (!items.is_empty()).then_some(Value::List(Sep::Comma, items))
}

/// `ConsumeGapDecorationsLonghandsGreedily`: `<width> || <style> || <color>`, пропуски — начальные.
fn gap_rule(p: &mut P, ctx: &Context) -> R<[Value; 3]> {
    let mut slots: [Option<Value>; 3] = [None, None, None];
    loop {
        let mut progress = false;
        for (slot, kind) in slots.iter_mut().zip([RuleKind::Width, RuleKind::Style, RuleKind::Color]) {
            if let Some(v) = gap_value(p, ctx, kind) {
                if slot.is_some() {
                    return None;
                }
                *slot = Some(v);
                progress = true;
            }
        }
        if !progress {
            break;
        }
    }
    let [w, s, c] = slots;
    if w.is_none() && s.is_none() && c.is_none() {
        return None;
    }
    Some([
        w.unwrap_or(Value::Ident(K::Medium)),
        s.unwrap_or(Value::Ident(K::None)),
        c.unwrap_or(Value::Ident(K::Currentcolor)),
    ])
}

/// `ConsumeGapDecorationsRuleShorthand`: списки ширин, стилей и цветов.
fn gap_rule_lists(p: &mut P, ctx: &Context) -> R<[Value; 3]> {
    let mut lists: [Vec<Value>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut auto_seen = false;
    while !p.is_exhausted() {
        let rep = function(p, K::Repeat, |p| {
            let head = gap_repeat_head(p, ctx)?;
            let mut cols: [Vec<Value>; 3] = [vec![head.clone()], vec![head], vec![]];
            cols[2] = cols[0].clone();
            loop {
                let rule = gap_rule(p, ctx)?;
                for (c, v) in cols.iter_mut().zip(rule) {
                    c.push(v);
                }
                if p.try_parse(|p| p.expect_comma()).is_err() {
                    break;
                }
            }
            Some(cols)
        });
        if let Some(cols) = rep {
            if cols[0][0] == Value::Ident(K::Auto) {
                if auto_seen {
                    return None;
                }
                auto_seen = true;
            }
            for (l, c) in lists.iter_mut().zip(cols) {
                l.push(Value::Function(K::Repeat, c));
            }
        } else {
            let rule = gap_rule(p, ctx)?;
            for (l, v) in lists.iter_mut().zip(rule) {
                l.push(v);
            }
        }
        if p.try_parse(|p| p.expect_comma()).is_err() {
            break;
        }
    }
    if lists[0].is_empty() {
        return None;
    }
    Some(lists.map(|l| Value::List(Sep::Comma, l)))
}

fn by_suffix(lh: &[Id], w: Value, s: Value, c: Value) -> Parsed {
    lh.iter()
        .map(|&l| {
            let n = l.name();
            let v = if n.ends_with("-width") {
                w.clone()
            } else if n.ends_with("-style") {
                s.clone()
            } else {
                c.clone()
            };
            (l, v)
        })
        .collect()
}

/// `Flex::ParseShorthand`.
fn flex(p: &mut P, ctx: &Context) -> R<Parsed> {
    let num = |v| Value::Numeric(v, Unit::Number);
    let (mut grow, mut shrink, mut basis) = (None, None, None);
    if ident_in(p, ctx, &[K::None]).is_some() {
        grow = Some(num(0.0));
        shrink = Some(num(0.0));
        basis = Some(Value::Ident(K::Auto));
    } else {
        loop {
            let state = p.state();
            if let Some(n) = number(p, Bound::NonNegative) {
                if grow.is_none() {
                    grow = Some(n);
                } else if shrink.is_none() {
                    shrink = Some(n);
                } else if basis.is_none() && matches!(n, Value::Numeric(v, _) if v == 0.0) {
                    basis = Some(Value::Numeric(0.0, Unit::Length("px")));
                } else {
                    p.reset(&state);
                    break;
                }
            } else if basis.is_none() {
                basis = ident_value(
                    p,
                    ctx,
                    &[K::Auto, K::Content, K::MinContent, K::MaxContent, K::FitContent, K::Stretch],
                )
                .or_else(|| length_percent(p, ctx, Bound::NonNegative, true));
                if basis.is_none() {
                    break;
                }
                if grow.is_some() && shrink.is_none() {
                    shrink = Some(num(1.0));
                }
            } else {
                break;
            }
        }
        if grow.is_none() && shrink.is_none() && basis.is_none() {
            return None;
        }
    }
    Some(vec![
        (Id::FlexGrow, grow.unwrap_or(num(1.0))),
        (Id::FlexShrink, shrink.unwrap_or(num(1.0))),
        (
            Id::FlexBasis,
            basis.unwrap_or(Value::Numeric(0.0, Unit::Percent)),
        ),
    ])
}
