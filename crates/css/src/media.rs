// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   core/css/parser/media_query_parser.cc (разбор списка, запроса и признака, IsAllowed*,
//     IsRangeTypeFeature, ConsumeComparison)
//   core/css/parser/conditional_parser.cc (ConsumeCondition, ConsumeInner,
//     ConsumeGeneralEnclosed)
//   core/css/conditional_exp_node.cc (сериализация и вычисление узлов по Клини)
//   core/css/css_length_resolver.cc (ZoomedComputedPixels: перевод длины в px)
//
// media_query_exp.cc, media_query_evaluator.cc, media_query.cc и media_list.cc — LGPL/BSD-2
// (Apple, Nokia): не переносятся; разбор значений, сериализация запроса и вычисление признаков
// написаны заново по наблюдаемому поведению Chrome 157.

//! Медиа-запросы (Media Queries 4): `MediaList` — разбор, `mediaText`, вычисление против среды
//! `MediaEnv`, которую передаёт вызывающий.

use cssparser::{ParseError, Parser, Token};

use crate::calc::{self, CalcCategory, ValueRange};
use crate::keywords::ValueId;
use crate::parse::Context;
use crate::supports::any_value;
use crate::value::{Unit, Value, serialize_identifier};

type Pe = ParseError<()>;

/// `MediaQuerySet`: пустой список истинен.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct MediaList {
    queries: Vec<MediaQuery>,
}

/// `MediaQuery::RestrictorType`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Restrictor {
    None,
    Not,
    Only,
}

/// Запрос: ограничитель, тип (строчными) и условие.
#[derive(Clone, PartialEq, Debug)]
pub struct MediaQuery {
    pub restrictor: Restrictor,
    pub media_type: String,
    pub condition: Option<Condition>,
}

/// `ConditionalExpNode`.
#[derive(Clone, PartialEq, Debug)]
pub enum Condition {
    Not(Box<Condition>),
    And(Box<Condition>, Box<Condition>),
    Or(Box<Condition>, Box<Condition>),
    /// `( … )`.
    Nested(Box<Condition>),
    Feature(Box<Feature>),
    /// `<general-enclosed>`: исходный текст, значение «неизвестно».
    Unknown(String),
    /// Функция запроса контейнера (`ConditionalExpNodeFunction`): `style(…)`,
    /// `scroll-state(…)`, `anchored(…)`.
    Function(QueryFunction, Box<Condition>),
}

/// Имя функции запроса контейнера.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum QueryFunction {
    Style,
    ScrollState,
    Anchored,
}

impl QueryFunction {
    pub fn name(self) -> &'static str {
        match self {
            QueryFunction::Style => "style",
            QueryFunction::ScrollState => "scroll-state",
            QueryFunction::Anchored => "anchored",
        }
    }
}

/// `MediaQueryOperator`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    /// Простая форма `name: value`.
    None,
    Eq,
    Lt,
    Le,
    Gt,
    Ge,
}

/// `MediaQueryExp`: имя (строчными) и границы. Логическая форма — обе границы `None`, простая —
/// `right` с `Op::None`, диапазон — `left` (`value op name`) и/или `right` (`name op value`).
#[derive(Clone, PartialEq, Debug)]
pub struct Feature {
    pub name: String,
    /// Диапазон стилей (`style(--a < 10px)`): средний операнд — значение
    /// (`Value::Unparsed`) вместо имени; `name` пуст.
    pub reference: Option<Value>,
    pub left: Option<(MqValue, Op)>,
    pub right: Option<(MqValue, Op)>,
}

/// `MediaQueryExpValue`. Числа и размерности — `Value::Numeric` (место для `calc()` — в `Value`).
#[derive(Clone, PartialEq, Debug)]
pub enum MqValue {
    Value(Value),
    Ratio(Value, Value),
    Ident(ValueId),
}

// --- Среда ---

/// Размер области просмотра в CSS px.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

/// Размеры шрифта для относительных единиц в px (`EmFontSize`, `RemFontSize`, … начального
/// стиля документа).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct FontSizes {
    pub em: f64,
    pub rem: f64,
    pub ex: f64,
    pub rex: f64,
    pub ch: f64,
    pub rch: f64,
    pub ic: f64,
    pub ric: f64,
    pub cap: f64,
    pub rcap: f64,
    pub lh: f64,
    pub rlh: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PointerType {
    None,
    Coarse,
    Fine,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HoverType {
    None,
    Hover,
}

/// Доступные указатели (`AvailablePointerTypes`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Pointers {
    pub none: bool,
    pub coarse: bool,
    pub fine: bool,
}

/// Доступные типы наведения (`AvailableHoverTypes`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Hovers {
    pub none: bool,
    pub hover: bool,
}

/// Охват цвета экрана, сведённый к классам `color-gamut` (`ColorSpaceGamut`: до sRGB — `Srgb`,
/// P3/AdobeRGB/Wide — `P3`, BT.2020/ProPhoto/UltraWide — `Rec2020`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ColorGamut {
    Srgb,
    P3,
    Rec2020,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ColorScheme {
    Light,
    Dark,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Contrast {
    NoPreference,
    More,
    Less,
    Custom,
}

/// `blink::mojom::DisplayMode`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DisplayMode {
    Browser,
    MinimalUi,
    Standalone,
    Fullscreen,
    WindowControlsOverlay,
    Tabbed,
    Borderless,
    PictureInPicture,
}

/// `ui::mojom::WindowShowState`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WindowShowState {
    Default,
    Normal,
    Minimized,
    Maximized,
    Inactive,
    Fullscreen,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Update {
    None,
    Slow,
    Fast,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scripting {
    None,
    InitialOnly,
    Enabled,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NavigationControls {
    None,
    BackButton,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DevicePosture {
    Continuous,
    Folded,
}

/// `MediaValues`: всё, против чего вычисляется запрос. Значения даёт вызывающий (профиль и
/// состояние окна); крейт их не придумывает.
#[derive(Clone, PartialEq, Debug)]
pub struct MediaEnv {
    /// Тип носителя документа (`screen`, `print`).
    pub media_type: String,
    /// Не режим совместимости (`StrictMode`): безразмерное число в `width` допустимо лишь 0.
    pub strict_mode: bool,
    pub viewport: Size,
    pub small_viewport: Size,
    pub large_viewport: Size,
    pub dynamic_viewport: Size,
    /// Вертикальный режим письма начального стиля (`vi`/`vb`).
    pub vertical_writing: bool,
    pub font: FontSizes,
    /// `DeviceWidth`/`DeviceHeight` — целые CSS px экрана.
    pub device_width: i32,
    pub device_height: i32,
    pub device_pixel_ratio: f64,
    pub color_bits_per_component: i32,
    pub monochrome_bits_per_component: i32,
    pub color_gamut: ColorGamut,
    pub device_supports_hdr: bool,
    pub three_d_enabled: bool,
    pub primary_pointer: PointerType,
    pub available_pointers: Pointers,
    pub primary_hover: HoverType,
    pub available_hovers: Hovers,
    pub display_mode: DisplayMode,
    pub window_show_state: WindowShowState,
    pub resizable: bool,
    pub color_scheme: ColorScheme,
    pub contrast: Contrast,
    pub reduced_motion: bool,
    pub reduced_data: bool,
    pub reduced_transparency: bool,
    pub forced_colors: bool,
    pub inverted_colors: bool,
    pub navigation_controls: NavigationControls,
    pub horizontal_viewport_segments: i32,
    pub vertical_viewport_segments: i32,
    pub device_posture: DevicePosture,
    pub scripting: Scripting,
    /// Частота обновления экрана (`OutputDeviceUpdateAbilityType`): `None` у печати.
    pub update: Update,
}

// --- Разбор (`MediaQueryParser::ParseImpl`) ---

impl MediaList {
    /// `MediaQuerySet::Create(text)`: запрос с ошибкой — `not all`, остальные сохраняются.
    pub fn parse(text: &str, ctx: &Context) -> MediaList {
        let mut p = Parser::new(text);
        let mut queries = Vec::new();
        if p.is_exhausted() {
            return MediaList { queries };
        }
        loop {
            let q = query(&mut p, ctx);
            let ok = q.is_some() && (p.is_exhausted() || peek_comma(&mut p));
            queries.push(match q {
                Some(q) if ok => q,
                _ => MediaQuery::not_all(),
            });
            if p.is_exhausted() || !skip_past_comma(&mut p) {
                break;
            }
        }
        MediaList { queries }
    }

    pub fn queries(&self) -> &[MediaQuery] {
        &self.queries
    }

    /// `MediaList.mediaText`.
    pub fn media_text(&self) -> String {
        self.queries
            .iter()
            .map(MediaQuery::css_text)
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// `MediaQueryEvaluator::Eval(MediaQuerySet)`: пустой список истинен; иначе истинен хотя бы
    /// один запрос (неизвестное — ложь).
    pub fn matches(&self, env: &MediaEnv) -> bool {
        self.queries.is_empty() || self.queries.iter().any(|q| q.eval(env) == Some(true))
    }
}

fn peek_comma(p: &mut Parser) -> bool {
    let s = p.state();
    let hit = matches!(p.next(), Ok(Token::Comma));
    p.reset(&s);
    hit
}

/// `ConsumeUntilCommaInclusive`.
fn skip_past_comma(p: &mut Parser) -> bool {
    loop {
        match p.next() {
            Ok(Token::Comma) => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
}

fn ident_is(p: &mut Parser, word: &str) -> bool {
    p.try_parse(|p| match p.next() {
        Ok(Token::Ident(s)) if s.eq_ignore_ascii_case(word) => Ok(()),
        _ => Err(()),
    })
    .is_ok()
}

fn peek_ident(p: &mut Parser, word: &str) -> bool {
    let s = p.state();
    let hit = ident_is(p, word);
    p.reset(&s);
    hit
}

/// `ConsumeQuery`.
fn query(p: &mut Parser, ctx: &Context) -> Option<MediaQuery> {
    let start = p.state();
    let restrictor = if ident_is(p, "not") {
        Restrictor::Not
    } else if ident_is(p, "only") {
        Restrictor::Only
    } else {
        Restrictor::None
    };
    let media_type = p
        .try_parse(|p| match p.next() {
            Ok(Token::Ident(s))
                if !["not", "and", "or", "only", "layer"]
                    .iter()
                    .any(|w| s.eq_ignore_ascii_case(w)) =>
            {
                Ok(s.to_ascii_lowercase())
            }
            _ => Err(()),
        })
        .ok();
    if let Some(media_type) = media_type {
        if !ident_is(p, "and") {
            return Some(MediaQuery {
                restrictor,
                media_type,
                condition: None,
            });
        }
        return condition(p, ctx, G::Media, true).map(|c| MediaQuery {
            restrictor,
            media_type,
            condition: Some(c),
        });
    }
    p.reset(&start);
    condition(p, ctx, G::Media, false).map(|c| MediaQuery {
        restrictor: Restrictor::None,
        media_type: "all".into(),
        condition: Some(c),
    })
}

/// `ContainerQueryParser::ParseCondition` без проверки конца входа.
pub(crate) fn container_condition(p: &mut Parser, ctx: &Context) -> Option<Condition> {
    condition(p, ctx, G::Container, false)
}

/// Грамматика условия: наследник `ConditionalParser` со своими `ConsumeLeaf` и
/// `ConsumeFunction`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum G {
    /// `MediaQueryParser`: признаки медиа, функций нет.
    Media,
    /// `ContainerQueryParser`: признаки размера, функции `style()`, `scroll-state()`,
    /// `anchored()`.
    Container,
    /// `ExpressionParser` внутри функции контейнера: признаки набора, функций нет.
    Inside(Set),
}

/// `ConditionalParser::ConsumeCondition`; `without_or` — `ParseMode::kWithoutOr`.
fn condition(p: &mut Parser, ctx: &Context, g: G, without_or: bool) -> Option<Condition> {
    if ident_is(p, "not") {
        return inner(p, ctx, g).map(|c| Condition::Not(Box::new(c)));
    }
    let mut terms = vec![inner(p, ctx, g)?];
    if peek_ident(p, "and") {
        while ident_is(p, "and") {
            terms.push(inner(p, ctx, g)?);
        }
        chain(terms, Condition::And)
    } else {
        if !without_or && peek_ident(p, "or") {
            while ident_is(p, "or") {
                terms.push(inner(p, ctx, g)?);
            }
        }
        chain(terms, Condition::Or)
    }
}

/// Звенья `and`/`or` — деревом глубины ⌈log2 n⌉ с тем же порядком листьев: связки по Клини
/// ассоциативны. У Blink дерево левое (`ConsumeCondition`), длина цепочки не ограничена, и
/// обход вместе с освобождением рекурсивен по ней; здесь длинная цепочка стек не тратит.
fn chain(mut terms: Vec<Condition>, join: fn(Box<Condition>, Box<Condition>) -> Condition) -> Option<Condition> {
    while terms.len() > 1 {
        let mut next = Vec::with_capacity(terms.len().div_ceil(2));
        let mut it = terms.into_iter();
        while let Some(l) = it.next() {
            next.push(match it.next() {
                Some(r) => join(Box::new(l), Box::new(r)),
                None => l,
            });
        }
        terms = next;
    }
    terms.pop()
}

/// `ConsumeInner`: `( <лист> )`, `( <condition> )`, функция грамматики, иначе
/// `<general-enclosed>`.
fn inner(p: &mut Parser, ctx: &Context, g: G) -> Option<Condition> {
    let _guard = crate::nest::enter()?;
    let nested = p.try_parse(|p| {
        p.expect_parenthesis_block().map_err(|_| ())?;
        p.parse_nested_block(|p| {
            let save = p.state();
            let node = match leaf(p, ctx, g) {
                Some(f) => Some(Condition::Feature(Box::new(f))),
                None => {
                    p.reset(&save);
                    condition(p, ctx, g, false)
                }
            };
            match node {
                Some(n) if p.is_exhausted() => Ok(n),
                _ => Err::<_, Pe>(ParseError::custom(())),
            }
        })
        .map_err(|_| ())
    });
    if let Ok(n) = nested {
        return Some(Condition::Nested(Box::new(n)));
    }
    if g == G::Container
        && let Some(f) = container_function(p, ctx)
    {
        return Some(f);
    }
    general_enclosed(p)
}

/// `ConsumeLeaf`. У запроса контейнера признак размера должен занять всю скобку, иначе
/// скобка разбирается как условие.
fn leaf(p: &mut Parser, ctx: &Context, g: G) -> Option<Feature> {
    match g {
        G::Media => feature(p, ctx, Set::Media),
        G::Container => feature(p, ctx, Set::Size).filter(|_| p.is_exhausted()),
        G::Inside(set) => feature(p, ctx, set),
    }
}

/// `ContainerQueryParser::ConsumeFunction`: `style()`, `scroll-state()`, `anchored()` —
/// признак набора или условие из них. Если запрос разобран, но блок не исчерпан, узел
/// возвращается, а позиция остаётся перед функцией (`RestoringBlockGuard` без `Release`):
/// дальнейший разбор на ней спотыкается.
fn container_function(p: &mut Parser, ctx: &Context) -> Option<Condition> {
    let start = p.state();
    let (func, set) = match p.next() {
        Ok(Token::Function(name)) if name.eq_ignore_ascii_case("style") => {
            (QueryFunction::Style, Set::Style)
        }
        Ok(Token::Function(name)) if name.eq_ignore_ascii_case("scroll-state") => {
            (QueryFunction::ScrollState, Set::State)
        }
        Ok(Token::Function(name)) if name.eq_ignore_ascii_case("anchored") => {
            (QueryFunction::Anchored, Set::Anchored)
        }
        _ => {
            p.reset(&start);
            return None;
        }
    };
    let parsed = p.parse_nested_block(|p| {
        let node = feature_query(p, ctx, set);
        let exhausted = p.is_exhausted();
        while p.next().is_ok() {}
        Ok::<_, Pe>((node, exhausted))
    });
    let Ok((Some(node), exhausted)) = parsed else {
        p.reset(&start);
        return None;
    };
    if !exhausted {
        p.reset(&start);
    }
    Some(Condition::Function(func, Box::new(node)))
}

/// `ConsumeFeatureQuery`: признак набора, иначе условие из признаков набора.
fn feature_query(p: &mut Parser, ctx: &Context, set: Set) -> Option<Condition> {
    let start = p.state();
    if let Some(f) = feature(p, ctx, set) {
        return Some(Condition::Feature(Box::new(f)));
    }
    p.reset(&start);
    condition(p, ctx, G::Inside(set), false)
}

/// `ConsumeGeneralEnclosed`.
fn general_enclosed(p: &mut Parser) -> Option<Condition> {
    p.skip_whitespace();
    let start = p.position();
    p.try_parse(|p| match p.next() {
        Ok(Token::ParenthesisBlock | Token::Function(_)) => {
            if p.parse_nested_block(|p| Ok::<bool, Pe>(any_value(p))).unwrap_or(false) {
                Ok(())
            } else {
                Err(())
            }
        }
        _ => Err(()),
    })
    .ok()?;
    Some(Condition::Unknown(p.slice_from(start).to_string()))
}

/// `ConsumeFeature` внутри скобок: `<mf-boolean>`, `<mf-plain>`, затем `<mf-range>`.
fn feature(p: &mut Parser, ctx: &Context, set: Set) -> Option<Feature> {
    let start = p.state();

    if let Some(name) = allowed_name(p, ctx, set) {
        if p.is_exhausted() && allowed_without_value(&name, ctx, set) {
            return Some(Feature {
                name,
                reference: None,
                left: None,
                right: None,
            });
        }
        if p.try_parse(|p| p.expect_colon().map(|_| ())).is_ok()
            && let Some(v) = value(&name, p, ctx)
            && p.is_exhausted()
        {
            return Some(Feature {
                name,
                reference: None,
                left: None,
                right: Some((v, Op::None)),
            });
        }
    }
    p.reset(&start);

    // `SupportsStyleRange` (`CSSContainerStyleQueriesRange`): у стилей других форм нет.
    if set == Set::Style {
        return (ctx.enabled)("CSSContainerStyleQueriesRange")
            .then(|| style_range(p, ctx))
            .flatten();
    }

    // `<mf-name> <mf-comparison> <mf-value>`.
    if let Some(name) = range_name(p, ctx, set)
        && !p.is_exhausted()
    {
        let op = comparison(p);
        if op != Op::None
            && let Some(v) = value(&name, p, ctx)
            && p.is_exhausted()
        {
            return Some(Feature {
                name,
                reference: None,
                left: None,
                right: Some((v, op)),
            });
        }
    }
    p.reset(&start);

    // `<mf-value> <op> <mf-name> [<op> <mf-value>]`: имя ищется за первым сравнением, затем
    // `<mf-value>` разбирается по его грамматике.
    let offset_after_value1 = skip_until_comparison_or_colon(p)?;
    let op1 = comparison(p);
    if op1 == Op::None {
        return None;
    }
    let name = range_name(p, ctx, set)?;
    let after_name = p.state();
    p.reset(&start);
    let v1 = value(&name, p, ctx)?;
    p.skip_whitespace();
    if p.position() != offset_after_value1 {
        return None;
    }
    p.reset(&after_name);
    if p.is_exhausted() {
        return Some(Feature {
            name,
            reference: None,
            left: Some((v1, op1)),
            right: None,
        });
    }
    let op2 = comparison(p);
    let lt = |o| matches!(o, Op::Lt | Op::Le);
    let gt = |o| matches!(o, Op::Gt | Op::Ge);
    if !(lt(op1) && lt(op2) || gt(op1) && gt(op2)) {
        return None;
    }
    let v2 = value(&name, p, ctx)?;
    Some(Feature {
        name,
        reference: None,
        left: Some((v1, op1)),
        right: Some((v2, op2)),
    })
}

/// `SkipUntilComparisonOrColon`; позиция найденного токена (`LookAheadOffset`) или `None` в
/// конце.
fn skip_until_comparison_or_colon(p: &mut Parser) -> Option<cssparser::SourcePosition> {
    loop {
        p.skip_whitespace();
        let pos = p.position();
        let s = p.state();
        match p.next() {
            Ok(Token::Delim('<' | '>' | '=') | Token::Colon) => {
                p.reset(&s);
                return Some(pos);
            }
            Ok(_) => {}
            Err(_) => return None,
        }
    }
}

/// `ConsumeComparison`: `<=`/`>=` — без пробела между знаками.
fn comparison(p: &mut Parser) -> Op {
    let s = p.state();
    let first = match p.next() {
        Ok(&Token::Delim(c @ ('<' | '>' | '='))) => c,
        _ => {
            p.reset(&s);
            return Op::None;
        }
    };
    if first == '=' {
        return Op::Eq;
    }
    let eq = p
        .try_parse(|p| match p.next_including_whitespace() {
            Ok(Token::Delim('=')) => Ok(()),
            _ => Err(()),
        })
        .is_ok();
    match (first, eq) {
        ('<', true) => Op::Le,
        ('<', false) => Op::Lt,
        (_, true) => Op::Ge,
        _ => Op::Gt,
    }
}

/// `MediaQueryParser::FeatureSet`: признаки медиа-запроса и наборы функций запроса
/// контейнера (`container_query_parser.cc`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Set {
    Media,
    /// `SizeFeatureSet`: признаки размера контейнера.
    Size,
    /// `StateFeatureSet`: `scroll-state()`.
    State,
    /// `AnchoredFeatureSet`: `anchored()`.
    Anchored,
    /// `StyleFeatureSet`: `style()`, только пользовательские свойства.
    Style,
}

/// `ConsumeAllowedName`: имя (строчными, кроме набора стилей), если `IsAllowed`.
fn allowed_name(p: &mut Parser, ctx: &Context, set: Set) -> Option<String> {
    p.try_parse(|p| match p.next() {
        Ok(Token::Ident(s)) => {
            let name = if set == Set::Style { s.to_string() } else { s.to_ascii_lowercase() };
            if is_allowed(&name, ctx, set) { Ok(name) } else { Err(()) }
        }
        _ => Err(()),
    })
    .ok()
}

/// `ConsumeRangeContextFeatureName`.
fn range_name(p: &mut Parser, ctx: &Context, set: Set) -> Option<String> {
    allowed_name(p, ctx, set).filter(|n| match set {
        Set::Media => RANGE_FEATURES.contains(&n.as_str()),
        Set::Size => SIZE_BASE.contains(&n.as_str()),
        Set::State | Set::Anchored | Set::Style => false,
    })
}

/// Признаки размера без приставки: допустимы без значения и в диапазонной форме.
const SIZE_BASE: &[&str] =
    &["width", "height", "inline-size", "block-size", "aspect-ratio", "orientation"];

/// `FeatureSet::IsAllowed`.
fn is_allowed(name: &str, ctx: &Context, set: Set) -> bool {
    match set {
        Set::Media => is_allowed_media(name, ctx),
        Set::Size => {
            let base = ["min-", "max-"]
                .iter()
                .find_map(|pre| name.strip_prefix(pre))
                .filter(|b| *b != "orientation")
                .unwrap_or(name);
            SIZE_BASE.contains(&base)
        }
        Set::State => {
            matches!(name, "stuck" | "snapped" | "scrollable")
                || name == "scrolled" && (ctx.enabled)("CSSScrolledContainerQueries")
        }
        Set::Anchored => name == "fallback",
        Set::Style => crate::variable::is_valid_name(name),
    }
}

/// `MediaQueryFeatureSet::IsAllowed`. Пользовательские `--*` (`CSSCustomMedia`, статус `test`)
/// не поддержаны; признаки контейнера недопустимы.
fn is_allowed_media(name: &str, ctx: &Context) -> bool {
    !(matches!(
        name,
        "inline-size"
            | "min-inline-size"
            | "max-inline-size"
            | "block-size"
            | "min-block-size"
            | "max-block-size"
            | "stuck"
            | "snapped"
            | "scrollable"
            | "fallback"
    ) || name == "scrolled" && (ctx.enabled)("CSSScrolledContainerQueries")
        || name.starts_with("--"))
}

/// `IsAllowedWithoutValue`: у функций контейнера — любой признак набора.
fn allowed_without_value(name: &str, ctx: &Context, set: Set) -> bool {
    match set {
        Set::Media => {}
        Set::Size => return SIZE_BASE.contains(&name),
        Set::State | Set::Anchored | Set::Style => return true,
    }
    let on = |flag: &str| (ctx.enabled)(flag);
    match name {
        "monochrome" | "color" | "color-index" | "grid" | "height" | "width" | "device-height"
        | "device-width" | "orientation" | "aspect-ratio" | "device-aspect-ratio" | "hover"
        | "any-hover" | "-webkit-transform-3d" | "pointer" | "any-pointer"
        | "-webkit-device-pixel-ratio" | "resolution" | "display-mode" | "scan"
        | "color-gamut" | "dynamic-range" | "prefers-color-scheme" | "prefers-contrast"
        | "prefers-reduced-motion" | "overflow-inline" | "overflow-block" | "update"
        | "prefers-reduced-transparency" | "scripting" => true,
        "video-dynamic-range" => on("CSSVideoDynamicRangeMediaQueries"),
        "prefers-reduced-data" => on("PrefersReducedData"),
        "forced-colors" => on("ForcedColors"),
        "navigation-controls" => on("MediaQueryNavigationControls"),
        "horizontal-viewport-segments" | "vertical-viewport-segments" => on("ViewportSegments"),
        "device-posture" => on("DevicePosture"),
        "inverted-colors" => on("InvertedColors"),
        "display-state" | "resizable" => on("DesktopPWAsAdditionalWindowingControls"),
        _ => false,
    }
}

/// `IsRangeTypeFeature`.
const RANGE_FEATURES: &[&str] = &[
    "height",
    "width",
    "device-height",
    "device-width",
    "aspect-ratio",
    "device-aspect-ratio",
    "resolution",
    "color",
    "color-index",
    "monochrome",
    "-webkit-device-pixel-ratio",
    "horizontal-viewport-segments",
    "vertical-viewport-segments",
];

/// Имя без `min-`/`max-` и оператор приставки. У признака без такой формы — `None`.
fn split_prefix(name: &str) -> (&str, Option<Op>) {
    const PREFIXED: &[&str] = &[
        "width",
        "height",
        "device-width",
        "device-height",
        "inline-size",
        "block-size",
        "aspect-ratio",
        "device-aspect-ratio",
        "color",
        "color-index",
        "monochrome",
        "resolution",
    ];
    if let Some(rest) = name.strip_prefix("-webkit-min-")
        && rest == "device-pixel-ratio"
    {
        return ("-webkit-device-pixel-ratio", Some(Op::Ge));
    }
    if let Some(rest) = name.strip_prefix("-webkit-max-")
        && rest == "device-pixel-ratio"
    {
        return ("-webkit-device-pixel-ratio", Some(Op::Le));
    }
    for (prefix, op) in [("min-", Op::Ge), ("max-", Op::Le)] {
        if let Some(rest) = name.strip_prefix(prefix)
            && PREFIXED.contains(&rest)
        {
            return (rest, Some(op));
        }
    }
    (name, None)
}

// --- Значение признака (поведение `MediaQueryExpValue::Consume`) ---

fn expects_integer(base: &str, ctx: &Context) -> bool {
    matches!(base, "color" | "color-index" | "monochrome")
        || matches!(base, "horizontal-viewport-segments" | "vertical-viewport-segments")
            && (ctx.enabled)("ViewportSegments")
}

/// Математическая функция категории `cat` (`MathFunctionParser`).
fn math(p: &mut Parser, percent: bool, range: ValueRange, cat: CalcCategory) -> Option<Value> {
    calc::parse(p, percent, range, &|c| c == cat).map(|m| Value::Math(Box::new(m)))
}

/// Значение признака `name`: целое, число (если признак не ждёт целого), длина, разрешение
/// (каждое — и математической функцией) или слово из набора признака; затем проверка типа по
/// признаку.
fn value(name: &str, p: &mut Parser, ctx: &Context) -> Option<MqValue> {
    if crate::variable::is_valid_name(name) {
        return style_value(p, ctx).map(MqValue::Value);
    }
    if name == "fallback"
        && let Some(v) = crate::parse::anchored_fallback(p, ctx)
    {
        return Some(MqValue::Value(v));
    }
    let (base, prefix) = split_prefix(name);
    let base_only = |b: &str| base == b && prefix.is_none();
    let integer = expects_integer(base, ctx);
    let token = |p: &mut Parser, f: &dyn Fn(&Token) -> Option<Value>| {
        p.try_parse(|p| f(p.next().map_err(|_| ())?).ok_or(())).ok()
    };
    // `ConsumeInteger`, `ConsumeNumber`, `ConsumeLength`, `ConsumeResolution`.
    let v = token(p, &|t| match *t {
        Token::Number {
            int_value: Some(i), ..
        } => Some(Value::Numeric(i as f64, Unit::Integer)),
        _ => None,
    })
    .or_else(|| math(p, false, ValueRange::Integer, CalcCategory::Number))
    .or_else(|| {
        if integer {
            return None;
        }
        token(p, &|t| match *t {
            Token::Number { value, .. } => Some(Value::Numeric(value as f64, Unit::Number)),
            _ => None,
        })
        .or_else(|| math(p, true, ValueRange::All, CalcCategory::Number))
    })
    .or_else(|| {
        token(p, &|t| match *t {
            Token::Dimension {
                value, ref unit, ..
            } => match Unit::from_dimension(unit)? {
                u @ Unit::Length(_) => Some(Value::Numeric(value as f64, u)),
                _ => None,
            },
            _ => None,
        })
        .or_else(|| math(p, false, ValueRange::All, CalcCategory::Length))
    })
    .or_else(|| {
        token(p, &|t| match *t {
            Token::Dimension {
                value, ref unit, ..
            } if value >= 0.0 => match Unit::from_dimension(unit)? {
                u @ Unit::Resolution(_) => Some(Value::Numeric(value as f64, u)),
                _ => None,
            },
            _ => None,
        })
        .or_else(|| math(p, false, ValueRange::NonNegative, CalcCategory::Resolution))
    });
    let Some(v) = v else {
        let id = p
            .try_parse(|p| {
                let s = p.expect_ident().map_err(|_| ())?;
                ValueId::from_name(s).ok_or(())
            })
            .ok()?;
        return valid_ident(name, id, ctx).then_some(MqValue::Ident(id));
    };
    let known = value_if_known(&v);
    if matches!(base, "aspect-ratio" | "device-aspect-ratio") {
        if known.is_some_and(|n| n < 0.0) {
            return None;
        }
        if p.try_parse(|p| p.expect_delim('/')).is_err() {
            return Some(MqValue::Ratio(v, Value::Numeric(1.0, Unit::Number)));
        }
        let d = token(p, &|t| match *t {
            Token::Number { value, .. } if value >= 0.0 => {
                Some(Value::Numeric(value as f64, Unit::Number))
            }
            _ => None,
        })
        .or_else(|| math(p, true, ValueRange::NonNegative, CalcCategory::Number))?;
        if known == Some(0.0) && value_if_known(&d) == Some(0.0) {
            return Some(MqValue::Ratio(
                Value::Numeric(1.0, Unit::Number),
                Value::Numeric(0.0, Unit::Number),
            ));
        }
        return Some(MqValue::Ratio(v, d));
    }
    let (is_integer, is_number, is_length, is_resolution) = match &v {
        Value::Numeric(_, u) => (
            *u == Unit::Integer,
            matches!(u, Unit::Number | Unit::Integer),
            matches!(u, Unit::Length(_)),
            matches!(u, Unit::Resolution(_)),
        ),
        Value::Math(m) => {
            let c = m.category();
            let number = c == CalcCategory::Number;
            (number, number, c == CalcCategory::Length, c == CalcCategory::Resolution)
        }
        _ => return None,
    };
    let ok = (is_integer && integer)
        || (is_number && base == "-webkit-device-pixel-ratio")
        || (is_number && base_only("-webkit-transform-3d"))
        || (is_integer && known.is_none_or(|n| n == 0.0 || n == 1.0) && base_only("grid"))
        || ((is_length || is_number && known == Some(0.0))
            && matches!(
                base,
                "width" | "height" | "device-width" | "device-height" | "inline-size" | "block-size"
            ))
        || (is_resolution && known.is_none_or(|n| n >= 0.0) && base == "resolution");
    ok.then_some(MqValue::Value(v))
}

/// `GetValueIfKnown`: значение без раскладки и шрифта (литерал — как записан).
fn value_if_known(v: &Value) -> Option<f64> {
    match v {
        Value::Numeric(n, _) => Some(*n),
        Value::Math(m) => m.value_if_known(),
        _ => None,
    }
}

/// Направления `scrollable` и `scrolled`.
const SCROLL_DIRECTIONS: &[&str] = &[
    "none",
    "top",
    "left",
    "bottom",
    "right",
    "block-start",
    "block-end",
    "inline-start",
    "inline-end",
    "block",
    "inline",
    "x",
    "y",
];

/// Значение признака стиля (`--x: …`): CSS-wide слово или `<declaration-value>?`;
/// `!important` допустим и отбрасывается.
fn style_value(p: &mut Parser, ctx: &Context) -> Option<Value> {
    let text = p
        .parse_until_before(cssparser::Delimiter::Bang, |p| {
            let start = p.position();
            while p.next_including_whitespace_and_comments().is_ok() {}
            Ok::<_, Pe>(p.slice_from(start).to_string())
        })
        .ok()?;
    if !p.is_exhausted() {
        cssparser::parse_important(p).ok()?;
        p.expect_exhausted().ok()?;
    }
    crate::parse::custom_property_value(&text, ctx)
}

/// `ConsumeStyleFeatureRange`: `<value> <op> <value> [<op> <value>]`, операнды — текст до
/// знака сравнения. Средний операнд — `reference`. Операторы двойной формы различаются не
/// больше чем на шаг в порядке `= < <= > >=`.
fn style_range(p: &mut Parser, ctx: &Context) -> Option<Feature> {
    let start = p.state();
    let rank = |op: Op| op as i32;
    let r = (|| {
        let v1 = unparsed_operand(p, ctx)?;
        if p.is_exhausted() {
            return None;
        }
        let op1 = comparison(p);
        if op1 == Op::None {
            return None;
        }
        let reference = unparsed_operand(p, ctx)?;
        let mut f = Feature {
            name: String::new(),
            reference: Some(reference),
            left: Some((MqValue::Value(v1), op1)),
            right: None,
        };
        if p.is_exhausted() {
            return Some(f);
        }
        let op2 = comparison(p);
        if op2 == Op::None || (rank(op2) - rank(op1)).abs() > 1 {
            return None;
        }
        let v3 = unparsed_operand(p, ctx)?;
        if !p.is_exhausted() {
            return None;
        }
        f.right = Some((MqValue::Value(v3), op2));
        Some(f)
    })();
    if r.is_none() {
        p.reset(&start);
    }
    r
}

/// `ConsumeUnparsed`: текст до знака сравнения `<`, `>`, `=` верхнего уровня, разобранный как
/// `<declaration-value>` (`ParseDeclarationValue`); пустой текст недопустим.
fn unparsed_operand(p: &mut Parser, ctx: &Context) -> Option<Value> {
    p.skip_whitespace();
    let start = p.position();
    loop {
        let s = p.state();
        match p.next_including_whitespace_and_comments() {
            Ok(Token::Delim('<' | '>' | '=')) => {
                p.reset(&s);
                break;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let text = p.slice_from(start);
    if text.is_empty() {
        return None;
    }
    crate::variable::unparsed(&mut Parser::new(text), false, false, ctx).map(Value::Unparsed)
}

/// Слово значения допустимо для признака (`FeatureWithValidIdent`).
fn valid_ident(name: &str, id: ValueId, ctx: &Context) -> bool {
    let on = |flag: &str| (ctx.enabled)(flag);
    let set: &[&str] = match name {
        "display-mode" => &[
            "fullscreen",
            "unframed",
            "standalone",
            "minimal-ui",
            "window-controls-overlay",
            "browser",
            "tabbed",
            "picture-in-picture",
        ],
        "display-state" if on("DesktopPWAsAdditionalWindowingControls") => {
            &["fullscreen", "normal", "minimized", "maximized"]
        }
        "resizable" if on("DesktopPWAsAdditionalWindowingControls") => &["true", "false"],
        "orientation" => &["portrait", "landscape"],
        "pointer" | "any-pointer" => &["none", "coarse", "fine"],
        "hover" | "any-hover" => &["none", "hover"],
        "scan" => &["interlace", "progressive"],
        "color-gamut" => &["srgb", "p3", "rec2020"],
        "inverted-colors" if on("InvertedColors") => &["inverted", "none"],
        "prefers-color-scheme" => &["dark", "light"],
        "prefers-contrast" => &["no-preference", "more", "less", "custom"],
        "prefers-reduced-motion" | "prefers-reduced-transparency" => &["no-preference", "reduce"],
        "prefers-reduced-data" if on("PrefersReducedData") => &["no-preference", "reduce"],
        "dynamic-range" => &["standard", "high"],
        "video-dynamic-range" if on("CSSVideoDynamicRangeMediaQueries") => &["standard", "high"],
        "forced-colors" if on("ForcedColors") => &["none", "active"],
        "navigation-controls" if on("MediaQueryNavigationControls") => &["none", "back-button"],
        "device-posture" if on("DevicePosture") => &["continuous", "folded"],
        "overflow-inline" => &["none", "scroll"],
        "overflow-block" => &["none", "scroll", "paged"],
        "update" => &["none", "fast", "slow"],
        "scripting" => &["enabled", "initial-only", "none"],
        "stuck" => &[
            "none",
            "top",
            "left",
            "bottom",
            "right",
            "block-start",
            "block-end",
            "inline-start",
            "inline-end",
        ],
        "snapped" => &["none", "block", "inline", "x", "y", "both"],
        "scrollable" => SCROLL_DIRECTIONS,
        "scrolled" if on("CSSScrolledContainerQueries") => SCROLL_DIRECTIONS,
        "fallback" => &["none"],
        _ => &[],
    };
    set.contains(&id.name())
}

// --- Сериализация ---

impl MediaQuery {
    fn not_all() -> MediaQuery {
        MediaQuery {
            restrictor: Restrictor::Not,
            media_type: "all".into(),
            condition: None,
        }
    }

    /// Текст запроса, как `MediaQuery::Serialize`.
    pub fn css_text(&self) -> String {
        let mut out = String::new();
        match self.restrictor {
            Restrictor::Only => out.push_str("only "),
            Restrictor::Not => out.push_str("not "),
            Restrictor::None => {}
        }
        match &self.condition {
            None => serialize_identifier(&self.media_type, &mut out),
            Some(c) => {
                if self.media_type != "all" || self.restrictor != Restrictor::None {
                    serialize_identifier(&self.media_type, &mut out);
                    out.push_str(" and ");
                }
                c.write(&mut out);
            }
        }
        out
    }

    /// `MediaQueryEvaluator::Eval(MediaQuery)`: `None` — неизвестно.
    pub fn eval(&self, env: &MediaEnv) -> Option<bool> {
        let type_matches = self.media_type.is_empty()
            || self.media_type.eq_ignore_ascii_case("all")
            || self.media_type.eq_ignore_ascii_case(&env.media_type);
        let r = if !type_matches {
            Some(false)
        } else {
            match &self.condition {
                None => Some(true),
                Some(c) => c.eval(env),
            }
        };
        match self.restrictor {
            Restrictor::Not => r.map(|b| !b),
            _ => r,
        }
    }
}

impl Condition {
    pub fn css_text(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut String) {
        match self {
            Condition::Not(c) => {
                out.push_str("not ");
                c.write(out);
            }
            Condition::And(l, r) | Condition::Or(l, r) => {
                l.write(out);
                out.push_str(if matches!(self, Condition::And(..)) { " and " } else { " or " });
                r.write(out);
            }
            Condition::Nested(c) => {
                out.push('(');
                c.write(out);
                out.push(')');
            }
            Condition::Feature(f) => f.write(out),
            Condition::Unknown(t) => out.push_str(t),
            Condition::Function(func, c) => {
                out.push_str(func.name());
                out.push('(');
                c.write(out);
                out.push(')');
            }
        }
    }

    /// Вычисление медиа-запроса по Клини (`ConditionalExpNode::Evaluate`): `None` — неизвестно.
    pub fn eval(&self, env: &MediaEnv) -> Option<bool> {
        self.eval_with(&mut |c| match c {
            Condition::Feature(f) => Some(f.eval(env)),
            _ => None,
        })
    }

    /// Вычисление по Клини с вычислителем листьев: `leaf` получает `Feature`, `Function` и
    /// `Unknown` (запрос контейнера вычисляет вызывающий).
    pub fn eval_with(&self, leaf: &mut dyn FnMut(&Condition) -> Option<bool>) -> Option<bool> {
        match self {
            Condition::Not(c) => c.eval_with(leaf).map(|b| !b),
            Condition::And(l, r) => match l.eval_with(leaf) {
                Some(false) => Some(false),
                lv => match (lv, r.eval_with(leaf)) {
                    (_, Some(false)) => Some(false),
                    (Some(true), Some(true)) => Some(true),
                    _ => None,
                },
            },
            Condition::Or(l, r) => match l.eval_with(leaf) {
                Some(true) => Some(true),
                lv => match (lv, r.eval_with(leaf)) {
                    (_, Some(true)) => Some(true),
                    (Some(false), Some(false)) => Some(false),
                    _ => None,
                },
            },
            Condition::Nested(c) => c.eval_with(leaf),
            Condition::Feature(_) | Condition::Unknown(_) | Condition::Function(..) => leaf(self),
        }
    }
}

impl Op {
    fn text(self) -> &'static str {
        match self {
            Op::None => "",
            Op::Eq => "=",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Gt => ">",
            Op::Ge => ">=",
        }
    }

    fn reverse(self) -> Op {
        match self {
            Op::Lt => Op::Gt,
            Op::Le => Op::Ge,
            Op::Gt => Op::Lt,
            Op::Ge => Op::Le,
            o => o,
        }
    }
}

impl MqValue {
    pub fn css_text(&self) -> String {
        match self {
            MqValue::Value(v) => v.css_text(),
            MqValue::Ratio(a, b) => format!("{} / {}", a.css_text(), b.css_text()),
            MqValue::Ident(id) => id.name().to_string(),
        }
    }

    /// Число запроса: литерал или математическая функция категории `<number>`.
    fn number(&self, env: &MediaEnv) -> Option<f64> {
        match self {
            MqValue::Value(v @ Value::Numeric(_, Unit::Number | Unit::Integer)) => resolve(v, env),
            MqValue::Value(v @ Value::Math(m)) if m.category() == CalcCategory::Number => {
                resolve(v, env)
            }
            _ => None,
        }
    }

    fn ident(&self) -> Option<&'static str> {
        match self {
            MqValue::Ident(id) => Some(id.name()),
            _ => None,
        }
    }
}

impl Feature {
    pub fn is_range(&self) -> bool {
        self.left.is_some() || self.right.as_ref().is_some_and(|(_, op)| *op != Op::None)
    }

    fn write(&self, out: &mut String) {
        let name = |out: &mut String| match &self.reference {
            Some(v) => out.push_str(&v.css_text()),
            None => serialize_identifier(&self.name, out),
        };
        if !self.is_range() {
            name(out);
            if let Some((v, _)) = &self.right {
                out.push_str(": ");
                out.push_str(&v.css_text());
            }
            return;
        }
        if let Some((v, op)) = &self.left {
            out.push_str(&v.css_text());
            out.push(' ');
            out.push_str(op.text());
            out.push(' ');
        }
        name(out);
        if let Some((v, op)) = &self.right {
            out.push(' ');
            out.push_str(op.text());
            out.push(' ');
            out.push_str(&v.css_text());
        }
    }

    /// Признак без вычислителя — ложь; диапазон — обе границы (левая с обращённым оператором).
    fn eval(&self, env: &MediaEnv) -> bool {
        let (base, prefix) = split_prefix(&self.name);
        let Some(func) = evaluator(base) else {
            return false;
        };
        let call = |v: Option<&MqValue>, op: Op| func(v, prefix.unwrap_or(op), env);
        let mut result = true;
        if !self.is_range() || self.right.is_some() {
            result &= match &self.right {
                Some((v, op)) => call(Some(v), *op),
                None => call(None, Op::None),
            };
        }
        if let Some((v, op)) = &self.left {
            result &= call(Some(v), op.reverse());
        }
        result
    }
}

// --- Вычисление признаков (поведение `media_query_evaluator.cc`) ---

type Eval = fn(Option<&MqValue>, Op, &MediaEnv) -> bool;

fn evaluator(base: &str) -> Option<Eval> {
    let f: Eval = match base {
        "width" => |v, op, e| size(v, op, e, e.viewport.width),
        "height" => |v, op, e| size(v, op, e, e.viewport.height),
        "device-width" => |v, op, e| v.is_none_or(|v| length_cmp(v, op, e, e.device_width.into())),
        "device-height" => {
            |v, op, e| v.is_none_or(|v| length_cmp(v, op, e, e.device_height.into()))
        }
        "orientation" => |v, _, e| {
            let (w, h) = (e.viewport.width, e.viewport.height);
            match v.and_then(MqValue::ident) {
                Some(id) => id == if w > h { "landscape" } else { "portrait" },
                None => h >= 0.0 && w >= 0.0,
            }
        },
        "aspect-ratio" => |v, op, e| {
            // Размер окна усекается до целых, как в вызове `CompareAspectRatioValue` Blink.
            v.is_none_or(|v| ratio_cmp(v, op, e, e.viewport.width as i32, e.viewport.height as i32))
        },
        "device-aspect-ratio" => {
            |v, op, e| v.is_none_or(|v| ratio_cmp(v, op, e, e.device_width, e.device_height))
        }
        "resolution" => |v, op, e| {
            v.is_none_or(|v| match v {
                MqValue::Value(Value::Numeric(_, Unit::Resolution(_))) => true,
                MqValue::Value(Value::Math(m)) => m.category() == CalcCategory::Resolution,
                _ => false,
            }) && resolution(v, op, e)
        },
        "-webkit-device-pixel-ratio" => {
            |v, op, e| v.is_none_or(|v| v.number(e).is_some()) && resolution(v, op, e)
        }
        "color" => |v, op, e| bits(v, op, e, e.color_bits_per_component),
        "monochrome" => |v, op, e| bits(v, op, e, e.monochrome_bits_per_component),
        "color-index" => |v, op, e| v.and_then(|v| v.number(e)).is_some_and(|n| cmp(0, n as i32, op)),
        "grid" => |v, op, e| v.and_then(|v| v.number(e)).is_some_and(|n| cmp(n as i32, 0, op)),
        "-webkit-transform-3d" => |v, op, e| match v {
            Some(v) => v.number(e).is_some_and(|n| cmp(i32::from(e.three_d_enabled), n as i32, op)),
            None => e.three_d_enabled,
        },
        "hover" => |v, _, e| match v {
            None => e.primary_hover != HoverType::None,
            Some(v) => matches!(
                (e.primary_hover, v.ident()),
                (HoverType::None, Some("none")) | (HoverType::Hover, Some("hover"))
            ),
        },
        "any-hover" => |v, _, e| match v {
            None => e.available_hovers.hover,
            Some(v) => match v.ident() {
                Some("none") => e.available_hovers.none,
                Some("hover") => e.available_hovers.hover,
                _ => false,
            },
        },
        "pointer" => |v, _, e| match v {
            None => e.primary_pointer != PointerType::None,
            Some(v) => matches!(
                (e.primary_pointer, v.ident()),
                (PointerType::None, Some("none"))
                    | (PointerType::Coarse, Some("coarse"))
                    | (PointerType::Fine, Some("fine"))
            ),
        },
        "any-pointer" => |v, _, e| {
            let a = e.available_pointers;
            match v {
                None => a.coarse || a.fine,
                Some(v) => match v.ident() {
                    Some("none") => a.none,
                    Some("coarse") => a.coarse,
                    Some("fine") => a.fine,
                    _ => false,
                },
            }
        },
        "display-mode" => |v, _, e| {
            v.is_none_or(|v| {
                v.ident().is_some_and(|id| {
                    id == match e.display_mode {
                        DisplayMode::Browser => "browser",
                        DisplayMode::MinimalUi => "minimal-ui",
                        DisplayMode::Standalone => "standalone",
                        DisplayMode::Fullscreen => "fullscreen",
                        DisplayMode::WindowControlsOverlay => "window-controls-overlay",
                        DisplayMode::Tabbed => "tabbed",
                        DisplayMode::Borderless => "unframed",
                        DisplayMode::PictureInPicture => "picture-in-picture",
                    }
                })
            })
        },
        "display-state" => |v, _, e| {
            use WindowShowState as S;
            v.is_none_or(|v| match v.ident() {
                Some("fullscreen") => e.window_show_state == S::Fullscreen,
                Some("maximized") => e.window_show_state == S::Maximized,
                Some("minimized") => e.window_show_state == S::Minimized,
                Some("normal") => {
                    matches!(e.window_show_state, S::Default | S::Inactive | S::Normal)
                }
                _ => false,
            })
        },
        "resizable" => |v, _, e| match v {
            None => e.resizable,
            Some(v) => match v.ident() {
                Some("true") => e.resizable,
                Some("false") => !e.resizable,
                _ => false,
            },
        },
        "scan" => |v, _, e| {
            e.media_type.eq_ignore_ascii_case("tv")
                && v.is_none_or(|v| v.ident() == Some("progressive"))
        },
        "color-gamut" => |v, _, e| {
            v.is_none_or(|v| match v.ident() {
                Some("srgb") => true,
                Some("p3") => matches!(e.color_gamut, ColorGamut::P3 | ColorGamut::Rec2020),
                Some("rec2020") => e.color_gamut == ColorGamut::Rec2020,
                _ => false,
            })
        },
        "dynamic-range" | "video-dynamic-range" => |v, _, e| {
            v.is_none_or(|v| match v.ident() {
                Some("standard") => true,
                Some("high") => e.device_supports_hdr,
                _ => false,
            })
        },
        "prefers-color-scheme" => |v, _, e| {
            v.is_none_or(|v| {
                v.ident()
                    == Some(match e.color_scheme {
                        ColorScheme::Light => "light",
                        ColorScheme::Dark => "dark",
                    })
            })
        },
        "prefers-contrast" => |v, _, e| {
            let actual = match e.contrast {
                Contrast::NoPreference => "no-preference",
                Contrast::More => "more",
                Contrast::Less => "less",
                Contrast::Custom => "custom",
            };
            match v {
                None => e.contrast != Contrast::NoPreference,
                Some(v) => v.ident() == Some(actual),
            }
        },
        "prefers-reduced-motion" => |v, _, e| reduce_pref(v, e.reduced_motion),
        "prefers-reduced-data" => |v, _, e| reduce_pref(v, e.reduced_data),
        "prefers-reduced-transparency" => |v, _, e| reduce_pref(v, e.reduced_transparency),
        "forced-colors" => |v, _, e| match v.map(MqValue::ident) {
            None => e.forced_colors,
            Some(Some("none")) => !e.forced_colors,
            Some(Some("active")) => e.forced_colors,
            Some(_) => false,
        },
        "inverted-colors" => |v, _, e| match v {
            None => e.inverted_colors,
            Some(v) => v.ident().is_some_and(|id| (id == "none") != e.inverted_colors),
        },
        "navigation-controls" => |v, _, e| {
            let actual = match e.navigation_controls {
                NavigationControls::None => "none",
                NavigationControls::BackButton => "back-button",
            };
            match v {
                None => e.navigation_controls != NavigationControls::None,
                Some(v) => v.ident() == Some(actual),
            }
        },
        "horizontal-viewport-segments" => |v, op, e| {
            v.is_none_or(|v| {
                v.number(e).is_some_and(|n| cmp(e.horizontal_viewport_segments, n as i32, op))
            })
        },
        "vertical-viewport-segments" => |v, op, e| {
            v.is_none_or(|v| {
                v.number(e).is_some_and(|n| cmp(e.vertical_viewport_segments, n as i32, op))
            })
        },
        "device-posture" => |v, _, e| {
            v.is_none_or(|v| {
                v.ident()
                    == Some(match e.device_posture {
                        DevicePosture::Continuous => "continuous",
                        DevicePosture::Folded => "folded",
                    })
            })
        },
        "overflow-inline" => |v, _, e| {
            let scroll = !e.media_type.eq_ignore_ascii_case("print");
            match v.map(MqValue::ident) {
                None => scroll,
                Some(Some("none")) => !scroll,
                Some(Some("scroll")) => scroll,
                Some(_) => false,
            }
        },
        "overflow-block" => |v, _, e| {
            let scroll = !e.media_type.eq_ignore_ascii_case("print");
            match v.map(MqValue::ident) {
                None => true,
                Some(Some("scroll")) => scroll,
                Some(Some("paged")) => !scroll,
                Some(_) => false,
            }
        },
        "update" => |v, _, e| {
            let can = !e.media_type.eq_ignore_ascii_case("print");
            match v.map(MqValue::ident) {
                None => can,
                Some(Some("none")) => !can,
                Some(Some("slow")) => can && e.update == Update::Slow,
                Some(Some("fast")) => can && e.update == Update::Fast,
                Some(_) => false,
            }
        },
        "scripting" => |v, _, e| {
            let actual = match e.scripting {
                Scripting::None => "none",
                Scripting::InitialOnly => "initial-only",
                Scripting::Enabled => "enabled",
            };
            match v {
                None => e.scripting == Scripting::Enabled,
                Some(v) => v.ident() == Some(actual),
            }
        },
        _ => return None,
    };
    Some(f)
}

/// `CompareValue`: отрицательное значение запроса истинно лишь для `>`/`>=`.
fn cmp<T: PartialOrd + Default>(actual: T, query: T, op: Op) -> bool {
    if query < T::default() {
        return matches!(op, Op::Gt | Op::Ge);
    }
    match op {
        Op::Ge => actual >= query,
        Op::Le => actual <= query,
        Op::Eq | Op::None => actual == query,
        Op::Lt => actual < query,
        Op::Gt => actual > query,
    }
}

/// `CompareDoubleValue`: допуск `LayoutUnit::Epsilon()` (1/64).
fn cmp_double(actual: f64, query: f64, op: Op) -> bool {
    if query < 0.0 {
        return matches!(op, Op::Gt | Op::Ge);
    }
    const EPS: f64 = 1.0 / 64.0;
    match op {
        Op::Ge => actual >= query - EPS,
        Op::Le => actual <= query + EPS,
        Op::Eq | Op::None => (actual - query).abs() <= EPS,
        Op::Lt => actual < query,
        Op::Gt => actual > query,
    }
}

fn size(v: Option<&MqValue>, op: Op, env: &MediaEnv, actual: f64) -> bool {
    match v {
        Some(v) => length_cmp(v, op, env, actual),
        None => actual != 0.0,
    }
}

/// `ComputeLengthAndCompare`: безразмерное число — целое, вне режима совместимости только 0.
fn length_cmp(v: &MqValue, op: Op, env: &MediaEnv, actual: f64) -> bool {
    let len = if let Some(n) = v.number(env) {
        let i = f64::from(n as i32);
        if env.strict_mode && i != 0.0 {
            return false;
        }
        Some(i)
    } else {
        match v {
            MqValue::Value(Value::Numeric(n, Unit::Length(u))) => length_px(*n, u, env),
            MqValue::Value(Value::Math(m)) if m.category() == CalcCategory::Length => {
                m.evaluate(&|n, u| length_px(n, u, env), None)
            }
            _ => None,
        }
    };
    len.is_some_and(|len| cmp_double(actual, len, op))
}

/// `CompareAspectRatioValue`.
fn ratio_cmp(v: &MqValue, op: Op, env: &MediaEnv, width: i32, height: i32) -> bool {
    let MqValue::Ratio(num, den) = v else {
        return false;
    };
    let (Some(num), Some(den)) = (resolve(num, env), resolve(den, env)) else {
        return false;
    };
    cmp_double(f64::from(width) * den, f64::from(height) * num, op)
}

fn bits(v: Option<&MqValue>, op: Op, env: &MediaEnv, bits: i32) -> bool {
    match v {
        Some(v) => v.number(env).is_some_and(|n| cmp(bits, n as f32 as i32, op)),
        None => bits != 0,
    }
}

fn reduce_pref(v: Option<&MqValue>, on: bool) -> bool {
    match v {
        None => on,
        Some(v) => v.ident().is_some_and(|id| (id == "no-preference") != on),
    }
}

/// `EvalResolution`: у `screen` — плотность пикселей, у `print` — 300dpi, иначе 0; `dpcm`
/// сравнивается с точностью до сотых.
fn resolution(v: Option<&MqValue>, op: Op, env: &MediaEnv) -> bool {
    let actual: f32 = if env.media_type.eq_ignore_ascii_case("screen") {
        env.device_pixel_ratio as f32
    } else if env.media_type.eq_ignore_ascii_case("print") {
        (300.0 / 96.0) as f32
    } else {
        0.0
    };
    let Some(v) = v else {
        return actual != 0.0;
    };
    if let Some(n) = v.number(env) {
        return cmp(actual, n as f32, op);
    }
    if let MqValue::Value(Value::Math(m)) = v {
        return m
            .evaluate(&|n, u| length_px(n, u, env), None)
            .is_some_and(|dppx| cmp(actual, dppx as f32, op));
    }
    let MqValue::Value(Value::Numeric(n, Unit::Resolution(u))) = v else {
        return false;
    };
    let dppx = match *u {
        "dpi" => n / 96.0,
        "dpcm" => n * 2.54 / 96.0,
        _ => *n,
    } as f32;
    if *u == "dpcm" {
        let round = |x: f32| ((0.5 + f64::from(100.0 * x)) as f32).floor() / 100.0;
        return cmp(round(actual), round(dppx), op);
    }
    cmp(actual, dppx, op)
}

/// Число значения: литерал как записан, математическая функция — в канонических единицах.
fn resolve(v: &Value, env: &MediaEnv) -> Option<f64> {
    match v {
        Value::Numeric(n, _) => Some(*n),
        Value::Math(m) => m.evaluate(&|n, u| length_px(n, u, env), None),
        _ => None,
    }
}

/// `CSSLengthResolver::ZoomedComputedPixels` для `MediaValues` (масштаб 1; единицы контейнера —
/// малая область просмотра).
fn length_px(n: f64, unit: &str, env: &MediaEnv) -> Option<f64> {
    let f = &env.font;
    let inline_block = |s: Size| {
        if env.vertical_writing {
            (s.height, s.width)
        } else {
            (s.width, s.height)
        }
    };
    let viewport = |s: Size, axis: &str| -> f64 {
        let (i, b) = inline_block(s);
        match axis {
            "w" => s.width,
            "h" => s.height,
            "i" => i,
            "b" => b,
            "min" => s.width.min(s.height),
            _ => s.width.max(s.height),
        }
    };
    let px = match unit {
        "px" => 1.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "q" => 96.0 / 101.6,
        "in" => 96.0,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        "em" => f.em,
        "rem" => f.rem,
        "ex" => f.ex,
        "rex" => f.rex,
        "ch" => f.ch,
        "rch" => f.rch,
        "ic" => f.ic,
        "ric" => f.ric,
        "cap" => f.cap,
        "rcap" => f.rcap,
        "lh" => f.lh,
        "rlh" => f.rlh,
        _ => {
            let (size, axis) = if let Some(a) = unit.strip_prefix("sv") {
                (env.small_viewport, a)
            } else if let Some(a) = unit.strip_prefix("lv") {
                (env.large_viewport, a)
            } else if let Some(a) = unit.strip_prefix("dv") {
                (env.dynamic_viewport, a)
            } else if let Some(a) = unit.strip_prefix("cq") {
                (env.small_viewport, a)
            } else {
                (env.viewport, unit.strip_prefix('v')?)
            };
            if !matches!(axis, "w" | "h" | "i" | "b" | "min" | "max") {
                return None;
            }
            return Some(n * viewport(size, axis) / 100.0);
        }
    };
    Some(n * px)
}
