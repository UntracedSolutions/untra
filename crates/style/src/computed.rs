//! `ComputedStyle`: вычисленные значения longhand-ов в группах с общими копиями при записи,
//! начальный стиль, наследование и сериализация `getComputedStyle` (`computed_text`).

use std::sync::{Arc, LazyLock, OnceLock};

use css::{Initial, PropertyId, Rgba, Sep, Unit, Value, ValueId};

use crate::groups::layout;
use crate::values::{FontSize, resolved_line_height};
use crate::vars::{Var, VarSet};

type Group = Vec<Option<Value>>;

/// Вычисленный стиль элемента. Группы делятся между стилями через `Arc`: наследуемые — с
/// родителем, ненаследуемые — с начальным стилем; запись копирует одну группу.
#[derive(Clone, Debug)]
pub struct ComputedStyle {
    pub(crate) groups: Box<[Arc<Group>]>,
    /// Заданный размер шрифта (`FontDescription::Size`): наследуется вместе с `font-size`.
    pub(crate) font_size: FontSize,
    /// Пользовательские свойства (`StyleInheritedVariables`; без `@property` все
    /// наследуются): общая копия с родителем, пока элемент их не задаёт.
    pub(crate) vars: Arc<VarSet>,
    /// Адреса таблиц, чьи `url()` стоят в значениях (Blink `CSSUrlData::GetReferrer`).
    pub(crate) url_bases: Arc<Vec<(PropertyId, Arc<str>)>>,
    /// `Length::Quirk` физических `margin-*` (биты `margin_bit`): не наследуется.
    pub(crate) margin_quirks: u8,
    /// `content: none` элемента: `getComputedStyle` отдаёт `normal` (`ValueForContentData`), но это
    /// другой бокс ([`Self::same_box`]). Не наследуется.
    pub(crate) no_content: bool,
    /// Стиль до анимаций, если он отличается (`StyleBaseData`): не наследуется.
    pub(crate) base: Option<Arc<ComputedStyle>>,
}

/// Равенство вычисленных значений; общие группы и наборы сравниваются по указателю. Базовый
/// стиль не сравнивается.
impl PartialEq for ComputedStyle {
    fn eq(&self, o: &Self) -> bool {
        fn same<T: PartialEq + ?Sized>(a: &Arc<T>, b: &Arc<T>) -> bool {
            Arc::ptr_eq(a, b) || **a == **b
        }
        self.font_size == o.font_size
            && self.margin_quirks == o.margin_quirks
            && self.no_content == o.no_content
            && self.groups.len() == o.groups.len()
            && self.groups.iter().zip(o.groups.iter()).all(|(a, b)| same(a, b))
            && same(&self.vars, &o.vars)
            && same(&self.url_bases, &o.url_bases)
    }
}

/// Одно и то же ли это значение: числа — побитно (`-0` и `0` равны, но не одинаковы). Функции и
/// `calc()` не сравниваются: лишняя запись безвредна.
fn identical(a: Option<&Value>, b: Option<&Value>) -> bool {
    let bits = |a: f64, b: f64| a.to_bits() == b.to_bits();
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => match (a, b) {
            (Value::Ident(a), Value::Ident(b)) => a == b,
            (Value::Numeric(a, u), Value::Numeric(b, v)) => bits(*a, *b) && u == v,
            (Value::Color(a), Value::Color(b)) => {
                bits(a.r, b.r) && bits(a.g, b.g) && bits(a.b, b.b) && bits(a.a, b.a)
            }
            (Value::String(a), Value::String(b))
            | (Value::CustomIdent(a), Value::CustomIdent(b))
            | (Value::FamilyName(a), Value::FamilyName(b)) => a == b,
            (Value::List(s, a), Value::List(t, b)) => {
                s == t
                    && a.len() == b.len()
                    && a.iter().zip(b).all(|(a, b)| identical(Some(a), Some(b)))
            }
            _ => false,
        },
        _ => false,
    }
}

/// Бит физического `margin-*` в `margin_quirks`; прочие свойства — 0.
pub(crate) fn margin_bit(p: PropertyId) -> u8 {
    match p {
        PropertyId::MarginTop => 1,
        PropertyId::MarginRight => 2,
        PropertyId::MarginBottom => 4,
        PropertyId::MarginLeft => 8,
        _ => 0,
    }
}

/// Начальное значение longhand-а, чей `default_value` в json5 — выражение C++, а не ключевое
/// слово: начальное значение по спецификации свойства в форме вычисленного значения Blink 157.
enum Iv {
    Kw(&'static str),
    Px(f64),
    Num(f64),
    Int(f64),
    Pct(f64),
    Sec(f64),
    Deg(f64),
    Rgba(f64, f64, f64, f64),
    /// Список через пробел (`0 fill`, `50% 50%`).
    List(&'static [Iv]),
    /// Функция от ключевого слова (`superellipse(1)`).
    Fn(&'static str, &'static [Iv]),
}

const INITIAL: &[(&str, Iv)] = &[
    // Хранится в дополнительном поле `Display` (`default_value: "inline"`).
    ("display", Iv::Kw("inline")),
    ("color", Iv::Rgba(0.0, 0.0, 0.0, 1.0)),
    ("background-color", Iv::Rgba(0.0, 0.0, 0.0, 0.0)),
    ("border-top-color", Iv::Kw("currentcolor")),
    ("border-right-color", Iv::Kw("currentcolor")),
    ("border-bottom-color", Iv::Kw("currentcolor")),
    ("border-left-color", Iv::Kw("currentcolor")),
    // `medium` — 3px (`default_value: "3"`).
    ("border-top-width", Iv::Px(3.0)),
    ("border-right-width", Iv::Px(3.0)),
    ("border-bottom-width", Iv::Px(3.0)),
    ("border-left-width", Iv::Px(3.0)),
    ("border-top-left-radius", Iv::Px(0.0)),
    ("border-top-right-radius", Iv::Px(0.0)),
    ("border-bottom-left-radius", Iv::Px(0.0)),
    ("border-bottom-right-radius", Iv::Px(0.0)),
    ("margin-top", Iv::Px(0.0)),
    ("margin-right", Iv::Px(0.0)),
    ("margin-bottom", Iv::Px(0.0)),
    ("margin-left", Iv::Px(0.0)),
    ("padding-top", Iv::Px(0.0)),
    ("padding-right", Iv::Px(0.0)),
    ("padding-bottom", Iv::Px(0.0)),
    ("padding-left", Iv::Px(0.0)),
    ("top", Iv::Kw("auto")),
    ("right", Iv::Kw("auto")),
    ("bottom", Iv::Kw("auto")),
    ("left", Iv::Kw("auto")),
    ("width", Iv::Kw("auto")),
    ("height", Iv::Kw("auto")),
    ("min-width", Iv::Kw("auto")),
    ("min-height", Iv::Kw("auto")),
    ("max-width", Iv::Kw("none")),
    ("max-height", Iv::Kw("none")),
    ("opacity", Iv::Num(1.0)),
    ("z-index", Iv::Kw("auto")),
    ("order", Iv::Int(0.0)),
    ("flex-grow", Iv::Num(0.0)),
    ("flex-shrink", Iv::Num(1.0)),
    ("flex-basis", Iv::Kw("auto")),
    ("row-gap", Iv::Kw("normal")),
    ("column-gap", Iv::Kw("normal")),
    ("line-height", Iv::Kw("normal")),
    ("letter-spacing", Iv::Kw("normal")),
    ("word-spacing", Iv::Px(0.0)),
    ("text-indent", Iv::Px(0.0)),
    ("outline-color", Iv::Kw("currentcolor")),
    ("outline-width", Iv::Px(3.0)),
    ("outline-offset", Iv::Px(0.0)),
    ("perspective", Iv::Kw("none")),
    ("column-count", Iv::Kw("auto")),
    ("column-width", Iv::Kw("auto")),
    ("orphans", Iv::Int(2.0)),
    ("widows", Iv::Int(2.0)),
    ("zoom", Iv::Num(1.0)),
    ("box-shadow", Iv::Kw("none")),
    ("text-shadow", Iv::Kw("none")),
    ("text-decoration-color", Iv::Kw("currentcolor")),
    ("text-emphasis-color", Iv::Kw("currentcolor")),
    ("-webkit-text-fill-color", Iv::Kw("currentcolor")),
    ("-webkit-text-stroke-color", Iv::Kw("currentcolor")),
    ("-webkit-text-stroke-width", Iv::Px(0.0)),
    ("fill-opacity", Iv::Num(1.0)),
    ("stroke-opacity", Iv::Num(1.0)),
    ("flood-opacity", Iv::Num(1.0)),
    ("stop-opacity", Iv::Num(1.0)),
    ("stroke-miterlimit", Iv::Num(4.0)),
    ("shape-image-threshold", Iv::Num(0.0)),
    ("flood-color", Iv::Rgba(0.0, 0.0, 0.0, 1.0)),
    ("stop-color", Iv::Rgba(0.0, 0.0, 0.0, 1.0)),
    ("lighting-color", Iv::Rgba(255.0, 255.0, 255.0, 1.0)),
    ("cx", Iv::Px(0.0)),
    ("cy", Iv::Px(0.0)),
    ("r", Iv::Px(0.0)),
    ("x", Iv::Px(0.0)),
    ("y", Iv::Px(0.0)),
    ("rx", Iv::Kw("auto")),
    ("ry", Iv::Kw("auto")),
    ("offset-distance", Iv::Px(0.0)),
    ("shape-margin", Iv::Px(0.0)),
    ("-webkit-box-flex", Iv::Num(0.0)),
    ("-webkit-box-ordinal-group", Iv::Int(1.0)),
    ("list-style-image", Iv::Kw("none")),
    ("clip-path", Iv::Kw("none")),
    ("translate", Iv::Kw("none")),
    ("rotate", Iv::Kw("none")),
    ("scale", Iv::Kw("none")),
    ("scroll-margin-top", Iv::Px(0.0)),
    ("scroll-margin-right", Iv::Px(0.0)),
    ("scroll-margin-bottom", Iv::Px(0.0)),
    ("scroll-margin-left", Iv::Px(0.0)),
    ("scroll-padding-top", Iv::Kw("auto")),
    ("scroll-padding-right", Iv::Kw("auto")),
    ("scroll-padding-bottom", Iv::Kw("auto")),
    ("scroll-padding-left", Iv::Kw("auto")),
    // Сетка: `nullptr`, `kAutoFlowRow`, `GridTrackList(GridTrackSize(Length::Auto()))`,
    // `GridPosition()`.
    ("grid-template-rows", Iv::Kw("none")),
    ("grid-template-columns", Iv::Kw("none")),
    ("grid-template-areas", Iv::Kw("none")),
    ("grid-auto-flow", Iv::Kw("row")),
    ("grid-auto-rows", Iv::Kw("auto")),
    ("grid-auto-columns", Iv::Kw("auto")),
    ("grid-row-start", Iv::Kw("auto")),
    ("grid-row-end", Iv::Kw("auto")),
    ("grid-column-start", Iv::Kw("auto")),
    ("grid-column-end", Iv::Kw("auto")),
    // Шрифт (`FontDescription` без `default_value`); семейство по умолчанию — из настроек.
    ("font-style", Iv::Kw("normal")),
    ("font-weight", Iv::Num(400.0)),
    ("font-stretch", Iv::Pct(100.0)),
    ("font-variant-ligatures", Iv::Kw("normal")),
    ("font-variant-numeric", Iv::Kw("normal")),
    ("font-variant-east-asian", Iv::Kw("normal")),
    ("font-variant-alternates", Iv::Kw("normal")),
    ("font-variant-caps", Iv::Kw("normal")),
    ("font-variant-position", Iv::Kw("normal")),
    ("font-variant-emoji", Iv::Kw("normal")),
    ("font-kerning", Iv::Kw("auto")),
    ("font-optical-sizing", Iv::Kw("auto")),
    ("font-feature-settings", Iv::Kw("normal")),
    ("font-variation-settings", Iv::Kw("normal")),
    ("font-size-adjust", Iv::Kw("none")),
    ("font-language-override", Iv::Kw("normal")),
    // `VerticalAlign`/`AspectRatio`/`BackgroundImage`/`ListStyleType`/`-webkit-locale` и
    // промежутки ячеек (`short`): `default_value` — выражения C++.
    ("vertical-align", Iv::Kw("baseline")),
    ("aspect-ratio", Iv::Kw("auto")),
    ("background-image", Iv::Kw("none")),
    ("list-style-type", Iv::Kw("disc")),
    ("-webkit-locale", Iv::Kw("auto")),
    ("-webkit-border-horizontal-spacing", Iv::Px(0.0)),
    ("-webkit-border-vertical-spacing", Iv::Px(0.0)),
    // Остальные выражения C++ `default_value` (и поля вне `ComputedStyleBase`: слои фона и маски,
    // `CSSAnimationData`/`CSSTransitionData`, `NinePieceImage`) — в форме, которую отдаёт
    // `CSSValueFromComputedStyleInternal` (longhands_custom.cc, computed_style_utils.cc).
    // `StyleAutoColor::AutoColor()`; `StyleCaretColor()` — `auto` (разрешается в `color`).
    ("accent-color", Iv::Kw("auto")),
    ("caret-color", Iv::Kw("auto")),
    // `StyleContentAlignmentData`/`StyleSelfAlignmentData`: `kNormal`/`kAuto`; `justify-items:
    // legacy` без позиции — `normal` (`ValueForItemPositionWithOverflowAlignment`).
    ("align-content", Iv::Kw("normal")),
    ("align-items", Iv::Kw("normal")),
    ("align-self", Iv::Kw("auto")),
    ("justify-content", Iv::Kw("normal")),
    ("justify-items", Iv::Kw("normal")),
    ("justify-self", Iv::Kw("auto")),
    ("anchor-name", Iv::Kw("none")),
    ("anchor-scope", Iv::Kw("none")),
    ("appearance", Iv::Kw("none")),
    ("backdrop-filter", Iv::Kw("none")),
    ("filter", Iv::Kw("none")),
    // `CSSAnimationData`/`CSSTimingData` (`Initial*`): время — `0s`, функция — `ease`.
    ("animation-composition", Iv::Kw("replace")),
    ("animation-delay", Iv::Sec(0.0)),
    ("animation-direction", Iv::Kw("normal")),
    // `CSSAnimationData::InitialDuration()` — `auto` (`std::nullopt`).
    ("animation-duration", Iv::Kw("auto")),
    ("animation-fill-mode", Iv::Kw("none")),
    ("animation-iteration-count", Iv::Num(1.0)),
    ("animation-name", Iv::Kw("none")),
    ("animation-play-state", Iv::Kw("running")),
    ("animation-range-end", Iv::Kw("normal")),
    ("animation-range-start", Iv::Kw("normal")),
    ("animation-timeline", Iv::Kw("auto")),
    ("animation-timing-function", Iv::Kw("ease")),
    ("animation-trigger", Iv::Kw("none")),
    ("transition-behavior", Iv::Kw("normal")),
    ("transition-delay", Iv::Sec(0.0)),
    ("transition-duration", Iv::Sec(0.0)),
    ("transition-property", Iv::Kw("all")),
    ("transition-timing-function", Iv::Kw("ease")),
    // `FillLayer::InitialFill*` (фон и маска).
    ("background-attachment", Iv::Kw("scroll")),
    ("background-blend-mode", Iv::Kw("normal")),
    ("background-clip", Iv::Kw("border-box")),
    ("background-origin", Iv::Kw("padding-box")),
    ("background-repeat", Iv::Kw("repeat")),
    ("background-size", Iv::Kw("auto")),
    ("background-position-x", Iv::Pct(0.0)),
    ("background-position-y", Iv::Pct(0.0)),
    ("mask-clip", Iv::Kw("border-box")),
    ("mask-composite", Iv::Kw("add")),
    ("mask-image", Iv::Kw("none")),
    ("mask-mode", Iv::Kw("match-source")),
    ("mask-origin", Iv::Kw("border-box")),
    ("mask-repeat", Iv::Kw("repeat")),
    ("mask-size", Iv::Kw("auto")),
    ("-webkit-mask-position-x", Iv::Pct(0.0)),
    ("-webkit-mask-position-y", Iv::Pct(0.0)),
    // `NinePieceImage`: рамка — срез 100%, ширина 1; `-webkit-mask-box-image` —
    // `NinePieceImage::MaskDefaults()` (срез 0 с `fill`, ширина `auto`).
    ("border-image-outset", Iv::Num(0.0)),
    ("border-image-repeat", Iv::Kw("stretch")),
    ("border-image-slice", Iv::Pct(100.0)),
    ("border-image-source", Iv::Kw("none")),
    ("border-image-width", Iv::Num(1.0)),
    ("-webkit-border-image", Iv::Kw("none")),
    ("-webkit-mask-box-image-outset", Iv::Num(0.0)),
    ("-webkit-mask-box-image-repeat", Iv::Kw("stretch")),
    (
        "-webkit-mask-box-image-slice",
        Iv::List(&[Iv::Num(0.0), Iv::Kw("fill")]),
    ),
    ("-webkit-mask-box-image-source", Iv::Kw("none")),
    ("-webkit-mask-box-image-width", Iv::Kw("auto")),
    ("baseline-shift", Iv::Px(0.0)),
    ("border-shape", Iv::Kw("none")),
    ("clip", Iv::Kw("auto")),
    ("clip-rule", Iv::Kw("nonzero")),
    ("fill-rule", Iv::Kw("nonzero")),
    ("color-scheme", Iv::Kw("normal")),
    ("column-height", Iv::Kw("auto")),
    // `GapDataList::Default*`: `currentcolor`, `none`, `medium` (3px; стиль `none` не обнуляет).
    ("column-rule-color", Iv::Kw("currentcolor")),
    ("column-rule-style", Iv::Kw("none")),
    ("column-rule-width", Iv::Px(3.0)),
    ("row-rule-color", Iv::Kw("currentcolor")),
    ("row-rule-style", Iv::Kw("none")),
    ("row-rule-width", Iv::Px(3.0)),
    ("column-rule-inset-cap-end", Iv::Px(0.0)),
    ("column-rule-inset-cap-start", Iv::Px(0.0)),
    ("column-rule-inset-junction-end", Iv::Px(0.0)),
    ("column-rule-inset-junction-start", Iv::Px(0.0)),
    ("row-rule-inset-cap-end", Iv::Px(0.0)),
    ("row-rule-inset-cap-start", Iv::Px(0.0)),
    ("row-rule-inset-junction-end", Iv::Px(0.0)),
    ("row-rule-inset-junction-start", Iv::Px(0.0)),
    ("contain", Iv::Kw("none")),
    ("contain-intrinsic-width", Iv::Kw("none")),
    ("contain-intrinsic-height", Iv::Kw("none")),
    ("container-name", Iv::Kw("none")),
    ("container-type", Iv::Kw("normal")),
    ("content", Iv::Kw("normal")),
    // `Superellipse::Round()`.
    (
        "corner-top-left-shape",
        Iv::Fn("superellipse", &[Iv::Num(1.0)]),
    ),
    (
        "corner-top-right-shape",
        Iv::Fn("superellipse", &[Iv::Num(1.0)]),
    ),
    (
        "corner-bottom-left-shape",
        Iv::Fn("superellipse", &[Iv::Num(1.0)]),
    ),
    (
        "corner-bottom-right-shape",
        Iv::Fn("superellipse", &[Iv::Num(1.0)]),
    ),
    ("counter-increment", Iv::Kw("none")),
    ("counter-reset", Iv::Kw("none")),
    ("counter-set", Iv::Kw("none")),
    ("d", Iv::Kw("none")),
    ("dynamic-range-limit", Iv::Kw("no-limit")),
    // `SVGPaint::CreateInitialBlack()` / `CreateInitial()`.
    ("fill", Iv::Rgba(0.0, 0.0, 0.0, 1.0)),
    ("stroke", Iv::Kw("none")),
    ("stroke-dasharray", Iv::Kw("none")),
    ("stroke-dashoffset", Iv::Px(0.0)),
    ("stroke-linecap", Iv::Kw("butt")),
    ("stroke-linejoin", Iv::Kw("miter")),
    ("stroke-width", Iv::Px(1.0)),
    ("flex-line-count", Iv::Int(1.0)),
    ("flex-wrap", Iv::Kw("nowrap")),
    ("font-palette", Iv::Kw("normal")),
    ("font-synthesis-small-caps", Iv::Kw("auto")),
    ("font-synthesis-style", Iv::Kw("auto")),
    ("font-synthesis-weight", Iv::Kw("auto")),
    ("hyphenate-character", Iv::Kw("auto")),
    ("hyphenate-limit-chars", Iv::Kw("auto")),
    ("image-orientation", Iv::Kw("from-image")),
    ("initial-letter", Iv::Kw("normal")),
    ("interest-delay-end", Iv::Kw("normal")),
    ("interest-delay-start", Iv::Kw("normal")),
    ("margin-trim", Iv::Kw("none")),
    ("marker-end", Iv::Kw("none")),
    ("marker-mid", Iv::Kw("none")),
    ("marker-start", Iv::Kw("none")),
    ("math-depth", Iv::Int(0.0)),
    // `LengthPoint(Length::Percent(50), Length::Percent(50))`; `TransformOrigin` без `z` — две
    // длины (`ValueForTransformOrigin` пишет `z`, только если она не 0).
    ("object-position", Iv::List(&[Iv::Pct(50.0), Iv::Pct(50.0)])),
    (
        "perspective-origin",
        Iv::List(&[Iv::Pct(50.0), Iv::Pct(50.0)]),
    ),
    (
        "transform-origin",
        Iv::List(&[Iv::Pct(50.0), Iv::Pct(50.0)]),
    ),
    ("object-view-box", Iv::Kw("none")),
    ("offset-anchor", Iv::Kw("auto")),
    ("offset-path", Iv::Kw("none")),
    ("offset-position", Iv::Kw("normal")),
    ("offset-rotate", Iv::List(&[Iv::Kw("auto"), Iv::Deg(0.0)])),
    ("overflow-clip-margin", Iv::Px(0.0)),
    ("paint-order", Iv::Kw("normal")),
    ("position-anchor", Iv::Kw("normal")),
    ("position-area", Iv::Kw("none")),
    ("position-try-fallbacks", Iv::Kw("none")),
    ("position-visibility", Iv::Kw("anchor-visible")),
    ("quotes", Iv::Kw("auto")),
    ("reading-order", Iv::Int(0.0)),
    ("scroll-behavior", Iv::Kw("auto")),
    ("scroll-marker-group", Iv::Kw("none")),
    ("scroll-snap-align", Iv::Kw("none")),
    ("scroll-snap-type", Iv::Kw("none")),
    ("scroll-timeline-axis", Iv::Kw("block")),
    ("scroll-timeline-name", Iv::Kw("none")),
    ("scrollbar-color", Iv::Kw("auto")),
    ("scrollbar-gutter", Iv::Kw("auto")),
    ("shape-outside", Iv::Kw("none")),
    // `TabSize(8)` — число пробелов.
    ("tab-size", Iv::Num(8.0)),
    ("text-box-edge", Iv::Kw("auto")),
    ("text-decoration-inset", Iv::Px(0.0)),
    ("text-decoration-thickness", Iv::Kw("auto")),
    // `InitialTextEmphasisPosition()` — `over right`; `right` по умолчанию не пишется.
    ("text-emphasis-position", Iv::Kw("over")),
    ("text-emphasis-style", Iv::Kw("none")),
    ("text-fit", Iv::Kw("none")),
    ("text-justify", Iv::Kw("auto")),
    ("text-overflow", Iv::Kw("clip")),
    ("text-rendering", Iv::Kw("auto")),
    ("text-size-adjust", Iv::Kw("auto")),
    ("text-spacing-trim", Iv::Kw("normal")),
    ("text-underline-offset", Iv::Kw("auto")),
    ("text-underline-position", Iv::Kw("auto")),
    ("timeline-scope", Iv::Kw("none")),
    ("timeline-trigger-activation-range-end", Iv::Kw("normal")),
    ("timeline-trigger-activation-range-start", Iv::Kw("normal")),
    ("timeline-trigger-active-range-end", Iv::Kw("auto")),
    ("timeline-trigger-active-range-start", Iv::Kw("auto")),
    ("timeline-trigger-name", Iv::Kw("none")),
    ("timeline-trigger-source", Iv::Kw("auto")),
    ("touch-action", Iv::Kw("auto")),
    ("transform", Iv::Kw("none")),
    ("trigger-scope", Iv::Kw("none")),
    ("view-timeline-axis", Iv::Kw("block")),
    ("view-timeline-inset", Iv::Kw("auto")),
    ("view-timeline-name", Iv::Kw("none")),
    ("view-transition-class", Iv::Kw("none")),
    ("view-transition-group", Iv::Kw("normal")),
    ("view-transition-name", Iv::Kw("none")),
    ("white-space-collapse", Iv::Kw("collapse")),
    ("will-change", Iv::Kw("auto")),
    ("-webkit-box-reflect", Iv::Kw("none")),
    ("-webkit-font-smoothing", Iv::Kw("auto")),
    ("-webkit-line-clamp", Iv::Kw("none")),
    // `LayoutTheme::kDefaultTapHighlightColor` — `0x2e000000`.
    (
        "-webkit-tap-highlight-color",
        Iv::Rgba(0.0, 0.0, 0.0, 46.0 / 255.0),
    ),
    ("-webkit-text-decorations-in-effect", Iv::Kw("none")),
    // За флагами, не включёнными в стабильном Chrome 157: `FlowTolerance(kNormal)`,
    // `GridLanesDirection()`, `default_value: "start end"`, `Length::None()`, `nullptr`.
    ("flow-tolerance", Iv::Kw("normal")),
    ("grid-lanes-direction", Iv::Kw("normal")),
    (
        "text-decoration-skip-spaces",
        Iv::List(&[Iv::Kw("start"), Iv::Kw("end")]),
    ),
    ("path-length", Iv::Kw("none")),
    ("link-parameters", Iv::Kw("none")),
];

fn iv(v: &Iv) -> Option<Value> {
    Some(match *v {
        Iv::Sec(n) => Value::Numeric(n, Unit::Time("s")),
        Iv::Deg(n) => Value::Numeric(n, Unit::Angle("deg")),
        Iv::List(l) => Value::List(Sep::Space, l.iter().map(iv).collect::<Option<_>>()?),
        Iv::Fn(f, a) => Value::Function(
            ValueId::from_name(f)?,
            a.iter().map(iv).collect::<Option<_>>()?,
        ),
        Iv::Kw(k) => Value::Ident(ValueId::from_name(k)?),
        Iv::Px(n) => Value::Numeric(n, Unit::Length("px")),
        Iv::Num(n) => Value::Numeric(n, Unit::Number),
        Iv::Int(n) => Value::Numeric(n, Unit::Integer),
        Iv::Pct(n) => Value::Numeric(n, Unit::Percent),
        Iv::Rgba(r, g, b, a) => Value::Color(Rgba { r, g, b, a }),
    })
}

/// Начальное значение longhand-а: таблица выше, иначе ключевое слово из `default_value`.
/// `None` — начальное значение свойства ещё не перенесено.
pub fn initial_value(prop: PropertyId) -> Option<Value> {
    let prop = prop.resolve();
    if let Some((_, v)) = INITIAL.iter().find(|(n, _)| *n == prop.source_name()) {
        return iv(v);
    }
    match prop.initial()? {
        Initial::Keyword(k) => ValueId::from_name(k).map(Value::Ident),
        Initial::Expr(_) => None,
    }
}

const KEYWORD_TEMPLATES: [&str; 4] = [
    "keyword",
    "keyword_custom",
    "multi_keyword",
    "bitset_keyword",
];

/// Место значения по `PropertyId::index`, как его ищет `get`: у алиаса и суррогата — место цели.
/// `u16::MAX` — места нет.
static PLACES: LazyLock<Vec<(u16, u16)>> = LazyLock::new(|| {
    PropertyId::all()
        .map(|p| place(p).unwrap_or((u16::MAX, u16::MAX)))
        .collect()
});

fn place(prop: PropertyId) -> Option<(u16, u16)> {
    layout().slots[crate::logical::surrogate(prop.resolve()).index()]
}

/// Место дополнительного поля `name`.
fn extra_place(name: &str) -> Option<(u16, u16)> {
    layout().extra.iter().find(|e| e.name() == name).map(|e| e.at)
}

static DARK_SCHEME: LazyLock<Option<(u16, u16)>> = LazyLock::new(|| extra_place("DarkColorScheme"));
static NORMAL_SCHEME: LazyLock<Option<(u16, u16)>> =
    LazyLock::new(|| extra_place("ColorSchemeFlagsIsNormal"));

impl ComputedStyle {
    /// Элемент недоступен для ввода (`IsInert` = `IsHTMLInert || IsCSSInert`, ставит каскад —
    /// `apply_inertness`): читается у каждого бокса, поэтому места полей ищутся один раз.
    pub fn is_inert(&self) -> bool {
        static AT: std::sync::LazyLock<[(usize, usize); 2]> = std::sync::LazyLock::new(|| {
            ["IsHTMLInert", "IsCSSInert"].map(|n| {
                let e = layout().extra.iter().find(|e| e.name() == n).expect("поле инертности есть в раскладке стиля");
                (e.at.0 as usize, e.at.1 as usize)
            })
        });
        AT.iter().any(|&(g, i)| matches!(self.groups[g][i], Some(Value::Ident(ValueId::True))))
    }

    /// Начальный стиль (`ComputedStyle::GetInitialStyle`): общий для всех вызовов.
    pub fn initial() -> Arc<ComputedStyle> {
        static S: OnceLock<Arc<ComputedStyle>> = OnceLock::new();
        S.get_or_init(|| {
            let l = layout();
            let mut groups: Vec<Group> = l.groups.iter().map(|g| vec![None; g.len]).collect();
            for p in PropertyId::all() {
                if let Some((g, s)) = l.slots[p.index()] {
                    groups[g as usize][s as usize] = initial_value(p);
                }
            }
            for e in l.extra {
                // Ключевые слова и флаги `monotonic_flag` (`default_value: "false"`).
                let kw = e
                    .template()
                    .is_some_and(|t| KEYWORD_TEMPLATES.contains(&t) || t == "monotonic_flag");
                if kw {
                    let v = e.default().and_then(ValueId::from_name);
                    groups[e.at.0 as usize][e.at.1 as usize] = v.map(Value::Ident);
                }
            }
            Arc::new(ComputedStyle {
                groups: groups.into_iter().map(Arc::new).collect(),
                // Без родителя — `FontDescription::Size(0, 0, false)`.
                font_size: FontSize::default(),
                vars: Arc::default(),
                url_bases: Arc::default(),
                margin_quirks: 0,
                no_content: false,
                base: None,
            })
        })
        .clone()
    }

    /// Равно ли всё, что ребёнок наследует (`InheritedEqualIncludingInheritedVariables`).
    pub(crate) fn inherits_equal(&self, o: &Self) -> bool {
        fn same<T: PartialEq + ?Sized>(a: &Arc<T>, b: &Arc<T>) -> bool {
            Arc::ptr_eq(a, b) || **a == **b
        }
        self.font_size == o.font_size
            && layout()
                .groups
                .iter()
                .zip(self.groups.iter().zip(o.groups.iter()))
                .all(|(g, (a, b))| !g.inherited || same(a, b))
            && same(&self.url_bases, &o.url_bases)
            && same(&self.vars, &o.vars)
    }

    /// Стиль ребёнка до каскада: наследуемые группы — от `parent`, остальные — начальные.
    pub fn inherit_from(parent: &ComputedStyle) -> ComputedStyle {
        parent.child(&Self::initial())
    }

    /// [`Self::inherit_from`] с начальным стилем `init`.
    pub(crate) fn child(&self, init: &ComputedStyle) -> ComputedStyle {
        let parent = self;
        let groups = layout()
            .groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                if g.inherited {
                    parent.groups[i].clone()
                } else {
                    init.groups[i].clone()
                }
            })
            .collect();
        let inherited = |p: &PropertyId| {
            layout().slots[p.index()].is_some_and(|(g, _)| layout().groups[g as usize].inherited)
        };
        let url_bases = if parent.url_bases.iter().all(|(p, _)| inherited(p)) {
            parent.url_bases.clone()
        } else {
            let own = parent.url_bases.iter().filter(|(p, _)| inherited(p));
            Arc::new(own.cloned().collect())
        };
        ComputedStyle {
            groups,
            font_size: parent.font_size,
            vars: VarSet::inherited(&parent.vars),
            url_bases,
            margin_quirks: 0,
            no_content: false,
            base: None,
        }
    }

    /// Базовый стиль — каскад без анимаций и переходов, с поправками `StyleAdjuster`
    /// (`GetBaseComputedStyle`, computed_style.cc:648): от него запускаются переходы. `None` —
    /// анимаций нет или они ничего не изменили: базовый стиль — сам этот
    /// (`GetBaseComputedStyleOrThis`).
    pub fn base_style(&self) -> Option<&Arc<ComputedStyle>> {
        self.base.as_ref()
    }

    /// Адрес таблицы (без фрагмента), в которой стоят `url()` значения longhand-а, — источник
    /// реферера их запросов (Blink `CSSUrlData::GetReferrer`); наследуется вместе со значением.
    /// `None` — `url()` нет или у объявления нет адреса таблицы (атрибут `style`, подсказка).
    pub fn url_base(&self, prop: PropertyId) -> Option<&str> {
        let prop = crate::logical::surrogate(prop.resolve());
        let found = self.url_bases.iter().find(|(p, _)| *p == prop);
        found.map(|(_, base)| &**base)
    }

    pub(crate) fn set_url_base(&mut self, prop: PropertyId, base: Option<&str>) {
        if self.url_base(prop) == base {
            return;
        }
        let prop = crate::logical::surrogate(prop.resolve());
        let bases = Arc::make_mut(&mut self.url_bases);
        bases.retain(|(p, _)| *p != prop);
        bases.extend(base.map(|b| (prop, Arc::from(b))));
    }

    /// Заданы `scrollbar-width` или `scrollbar-color`: `::-webkit-scrollbar` не действует
    /// (`ComputedStyle::UsesStandardScrollbarStyle`, computed_style.h:725).
    pub fn uses_standard_scrollbar_style(&self) -> bool {
        [PropertyId::ScrollbarWidth, PropertyId::ScrollbarColor]
            .into_iter()
            .any(|p| !matches!(self.get(p), None | Some(Value::Ident(ValueId::Auto))))
    }

    /// Бокс элемента при смене стиля на `o` остаётся прежним: `display` и `content` те же (Blink
    /// `ComputedStyle::NeedsReattachLayoutTree`).
    pub fn same_box(&self, o: &ComputedStyle) -> bool {
        self.no_content == o.no_content && [PropertyId::Display, PropertyId::Content].into_iter().all(|p| self.get(p) == o.get(p))
    }

    /// `ComputedStyle::Opacity()`: вычисленная прозрачность в `[0, 1]`.
    pub fn opacity(&self) -> f32 {
        match self.get(PropertyId::Opacity) {
            Some(Value::Numeric(n, _)) => *n as f32,
            _ => 1.0,
        }
    }

    /// `Length::Quirk` поля `margin-*` (логическое — по режиму письма стиля): значение — литерал
    /// `__qem` листа UA (`ConvertQuirkyLength`, style_builder_converter.cc:2561). Вход раскладки
    /// в режиме quirks (`HasMarginBlockStartQuirk`/`HasMarginBlockEndQuirk`).
    pub fn margin_quirk(&self, prop: PropertyId) -> bool {
        let p = crate::logical::physical(prop, writing_mode(self));
        self.margin_quirks & margin_bit(p) != 0
    }

    /// Вычисленное значение longhand-а (`None` — начальное значение не перенесено).
    pub fn get(&self, prop: PropertyId) -> Option<&Value> {
        let (g, s) = PLACES[prop.index()];
        self.groups.get(g as usize)?[s as usize].as_ref()
    }

    /// Записывает вычисленное значение longhand-а; копирует только его группу, если она общая и
    /// значение в ней другое (`SetIfChanged` полей Blink).
    /// Shorthand — без действия.
    pub fn set(&mut self, prop: PropertyId, value: Value) {
        self.put(prop, Some(value));
    }

    pub(crate) fn put(&mut self, prop: PropertyId, value: Option<Value>) {
        self.margin_quirks &= !margin_bit(prop);
        let (g, s) = PLACES[prop.index()];
        if let Some(group) = self.groups.get_mut(g as usize)
            && !identical(group[s as usize].as_ref(), value.as_ref())
        {
            Arc::make_mut(group)[s as usize] = value;
        }
    }

    /// `content: none`. Группа, в которой больше ничего не записано, — одна на всех: так
    /// кончается почти каждый `::before`/`::after`, до которого дошло правило с `*`.
    pub(crate) fn put_no_content(&mut self) {
        static HIDDEN: OnceLock<(usize, Arc<Group>)> = OnceLock::new();
        let none = Some(Value::Ident(ValueId::None));
        let init = Self::initial();
        let (at, hidden) = HIDDEN.get_or_init(|| {
            let (g, s) = layout().slots[PropertyId::Content.index()].expect("longhand");
            let mut group = init.groups[g as usize].clone();
            Arc::make_mut(&mut group)[s as usize] = none.clone();
            (g as usize, group)
        });
        if Arc::ptr_eq(&self.groups[*at], &init.groups[*at]) {
            self.groups[*at] = hidden.clone();
        } else {
            self.put(PropertyId::Content, none);
        }
    }

    /// Дополнительное поле `computed_style_extra_fields.json5` по имени (`Display`, `IsLink`…);
    /// заполнены только поля с шаблонами ключевых слов и флаги `monotonic_flag`.
    pub fn extra(&self, name: &str) -> Option<&Value> {
        let (g, s) = extra_place(name)?;
        self.groups[g as usize][s as usize].as_ref()
    }

    /// Флаг `monotonic_flag` из `computed_style_extra_fields.json5` (`IsFlexOrGridOrCustomItem`…).
    pub(crate) fn flag(&self, name: &str) -> bool {
        matches!(self.extra(name), Some(Value::Ident(ValueId::True)))
    }

    /// Флаг `IsEnsuredInDisplayNone`: читается у каждого изменившегося стиля, поэтому место поля
    /// ищется один раз.
    pub fn ensured_in_display_none(&self) -> bool {
        static AT: std::sync::LazyLock<(usize, usize)> = std::sync::LazyLock::new(|| {
            let e = layout().extra.iter().find(|e| e.name() == "IsEnsuredInDisplayNone").expect("поле есть в раскладке стиля");
            (e.at.0 as usize, e.at.1 as usize)
        });
        matches!(self.groups[AT.0][AT.1], Some(Value::Ident(ValueId::True)))
    }

    /// Флаг `DarkColorScheme` (`UsedColorScheme`): читается для каждого цвета, поэтому место поля
    /// ищется один раз.
    pub fn dark_scheme(&self) -> bool {
        self.flag_at(*DARK_SCHEME)
    }

    /// Флаг `ColorSchemeFlagsIsNormal`: у элемента `color-scheme: normal` (или только незнакомые
    /// имена), и страница схем не назвала.
    pub fn normal_scheme(&self) -> bool {
        self.flag_at(*NORMAL_SCHEME)
    }

    pub(crate) fn set_scheme(&mut self, dark: bool, normal: bool) {
        for (at, on) in [(*DARK_SCHEME, dark), (*NORMAL_SCHEME, normal)] {
            // Группа копируется только при смене значения.
            if let Some((g, s)) = at.filter(|_| self.flag_at(at) != on) {
                let value = if on { ValueId::True } else { ValueId::False };
                Arc::make_mut(&mut self.groups[g as usize])[s as usize] = Some(Value::Ident(value));
            }
        }
    }

    fn flag_at(&self, at: Option<(u16, u16)>) -> bool {
        at.is_some_and(|(g, s)| {
            matches!(self.groups[g as usize][s as usize], Some(Value::Ident(ValueId::True)))
        })
    }

    /// `ComputedStyle::InlinifiesChildren`: `ruby`, `block ruby`, `ruby-text` — всегда; `contents`,
    /// `inline` и `inline list-item` — внутри них (`IsInInlinifyingDisplay`).
    pub fn inlinifies_children(&self) -> bool {
        use ValueId::{Block, Contents, Inline, ListItem, Ruby, RubyText};
        let chained = match self.get(PropertyId::Display) {
            Some(Value::Ident(Ruby | RubyText)) => return true,
            Some(Value::Ident(Contents | Inline)) => true,
            Some(Value::List(_, l)) => match l[..] {
                [Value::Ident(Block), Value::Ident(Ruby)] => return true,
                [Value::Ident(Inline), Value::Ident(ListItem)] => true,
                _ => false,
            },
            _ => false,
        };
        static AT: LazyLock<Option<(u16, u16)>> =
            LazyLock::new(|| extra_place("IsInInlinifyingDisplay"));
        chained && self.flag_at(*AT)
    }

    /// Ставит флаг `monotonic_flag` (`ComputedStyleBuilder::Set…()`); копирует только его группу.
    pub(crate) fn set_flag(&mut self, name: &str) {
        if let Some(e) = layout().extra.iter().find(|e| e.name() == name) {
            Arc::make_mut(&mut self.groups[e.at.0 as usize])[e.at.1 as usize] =
                Some(Value::Ident(ValueId::True));
        }
    }

    /// Переносит дополнительное поле по имени из `from` (`CopyHighlightPropertiesFrom`).
    pub(crate) fn copy_extra(&mut self, name: &str, from: &ComputedStyle) {
        if let Some(e) = layout().extra.iter().find(|e| e.name() == name) {
            Arc::make_mut(&mut self.groups[e.at.0 as usize])[e.at.1 as usize] =
                from.groups[e.at.0 as usize][e.at.1 as usize].clone();
        }
    }

    /// Ставит поле с шаблоном ключевых слов (`ComputedStyleBuilder::Set…(E…::k…)`): значение —
    /// слово из `keywords` поля; копирует только его группу.
    pub(crate) fn set_extra(&mut self, name: &str, value: ValueId) {
        if let Some(e) = layout().extra.iter().find(|e| e.name() == name) {
            Arc::make_mut(&mut self.groups[e.at.0 as usize])[e.at.1 as usize] =
                Some(Value::Ident(value));
        }
    }

    /// Вычисленное значение пользовательского свойства `--*` (`GetVariableData`): текст после
    /// подстановки; `None` — guaranteed-invalid (не задано, `initial`, цикл, недействительно).
    pub fn custom_property(&self, name: &str) -> Option<&str> {
        self.vars
            .get(name)
            .and_then(Option::as_ref)
            .map(Var::as_str)
    }

    /// Имена пользовательских свойств, записанных объявлениями элемента и предков (и
    /// guaranteed-invalid тоже), в порядке `getComputedStyle` (`GetVariableNames`: обход
    /// `HashSet<AtomicString>`, см. `hash_order`).
    pub fn custom_property_names(&self) -> impl ExactSizeIterator<Item = &str> {
        self.vars.names().iter().map(String::as_str)
    }

    /// `custom_property_names()` по индексу, без обхода списка.
    pub fn custom_property_name_at(&self, index: usize) -> Option<&str> {
        self.vars.names().get(index).map(String::as_str)
    }

    /// Число сверенных на потоке ячеек наборов `--*`: у наборов, равных по указателю, — ноль.
    pub fn custom_property_compares_for_testing() -> usize {
        crate::vars::compared()
    }

    /// Делят ли два стиля группу, в которой лежит `prop` (проверка общих копий).
    pub fn shares_group(&self, other: &ComputedStyle, prop: PropertyId) -> bool {
        layout()
            .slots
            .get(crate::logical::surrogate(prop.resolve()).index())
            .copied()
            .flatten()
            .is_some_and(|(g, _)| Arc::ptr_eq(&self.groups[g as usize], &other.groups[g as usize]))
    }
}

/// Режим письма вычисленного стиля (`direction`, `writing-mode`).
pub(crate) fn writing_mode(style: &ComputedStyle) -> crate::logical::Mode {
    let id = |p| match style.get(p) {
        Some(Value::Ident(id)) => Some(*id),
        _ => None,
    };
    crate::logical::Mode::new(id(PropertyId::Direction), id(PropertyId::WritingMode))
}

fn is_ident(v: Option<&Value>, ids: &[ValueId]) -> bool {
    matches!(v, Some(Value::Ident(id)) if ids.contains(id))
}

fn zero_px(v: &Value) -> bool {
    matches!(v, Value::Numeric(n, Unit::Length(_)) if *n == 0.0)
}

/// Используемое значение от раскладки для физического longhand-а (`None` — нет).
pub(crate) type Used<'a> = &'a dyn Fn(PropertyId) -> Option<Value>;

/// Сериализация `getComputedStyle` (`CSSValueFromComputedStyleInternal`, фаза разрешённого
/// значения) для longhand-а или shorthand-а. `used` — используемое значение `prop` от раскладки
/// для longhand-ов `layout_dependent`; без него — вычисленное. Shorthand собирается из
/// вычисленных значений longhand-ов (с используемыми — `computed_text_with`). `None` — Blink
/// отдаёт пустую строку или значение не перенесено.
pub fn computed_text(
    style: &ComputedStyle,
    prop: PropertyId,
    used: Option<&Value>,
) -> Option<String> {
    if prop.resolve().is_longhand() {
        longhand_text(style, prop, &|_| used.cloned())
    } else {
        crate::shorthands::text(style, prop, &|_| None)
    }
}

/// `computed_text` с используемыми значениями от раскладки для каждого физического longhand-а
/// (`margin` из `margin-*` и т. п.): `used(p)` — значение `p` или `None`.
pub fn computed_text_with(
    style: &ComputedStyle,
    prop: PropertyId,
    used: &dyn Fn(PropertyId) -> Option<Value>,
) -> Option<String> {
    if prop.resolve().is_longhand() {
        longhand_text(style, prop, used)
    } else {
        crate::shorthands::text(style, prop, used)
    }
}

/// Сериализация longhand-а; `used` спрашивается для физического свойства.
pub(crate) fn longhand_text(style: &ComputedStyle, prop: PropertyId, used: Used) -> Option<String> {
    let named = prop.resolve();
    // `ValueForNinePieceImage` от `border-image`: своего места в стиле нет.
    if named == PropertyId::WebkitBorderImage {
        return crate::shorthands::text(style, PropertyId::BorderImage, used);
    }
    // Логическое свойство — значение физического по режиму письма элемента
    // (`CSSDirectionAwareResolver`; Blink отдаёт `ResolveDirectionAwareProperty`).
    let prop = crate::logical::physical(named, writing_mode(style));
    if prop.layout_dependent()
        && let Some(u) = used(prop)
    {
        return Some(u.css_text());
    }
    let v = style.get(prop)?;
    // `ValueForAnimationDurationList`: при единственной `animation-timeline: auto` `auto`
    // разрешается в `0s`.
    if prop == PropertyId::AnimationDuration
        && is_ident(style.get(PropertyId::AnimationTimeline), &[ValueId::Auto])
    {
        let zero = |v: &Value| match v {
            Value::Ident(ValueId::Auto) => Value::Numeric(0.0, Unit::Time("s")),
            v => v.clone(),
        };
        return Some(
            match v {
                Value::List(sep, l) => Value::List(*sep, l.iter().map(zero).collect()),
                v => zero(v),
            }
            .css_text(),
        );
    }
    // Суррогаты со своей сериализацией (longhands_custom.cc): `WebkitRubyPosition` — `before`/
    // `after`, `WebkitTextOrientation` — `mixed` как `vertical-right`.
    let renamed = match (named, v) {
        (PropertyId::WebkitRubyPosition, Value::Ident(ValueId::Over)) => Some(ValueId::Before),
        (PropertyId::WebkitRubyPosition, Value::Ident(ValueId::Under)) => Some(ValueId::After),
        (PropertyId::WebkitTextOrientation, Value::Ident(ValueId::Mixed)) => {
            Some(ValueId::VerticalRight)
        }
        _ => None,
    };
    if let Some(id) = renamed {
        return Some(id.name().to_owned());
    }
    // `currentcolor`, системные слова и цветовые функции — цвет (`StyleColor::Resolve`,
    // `ToCSSValue` отдаёт `CSSColor`).
    let color_text = |c: &Value| crate::color_value::serialized(style, c).css_text();
    // `CaretColor::CSSValueFromComputedStyleInternal`: `auto` — `currentcolor`.
    if prop == PropertyId::CaretColor && is_ident(Some(v), &[ValueId::Auto]) {
        return style.get(PropertyId::Color).map(color_text);
    }
    // Ширина рамки при стиле `none`/`hidden` — 0 (CSS Backgrounds 3 §4.3; `outline-width` Blink
    // не обнуляет).
    let style_of = match prop {
        PropertyId::BorderTopWidth => Some(PropertyId::BorderTopStyle),
        PropertyId::BorderRightWidth => Some(PropertyId::BorderRightStyle),
        PropertyId::BorderBottomWidth => Some(PropertyId::BorderBottomStyle),
        PropertyId::BorderLeftWidth => Some(PropertyId::BorderLeftStyle),
        _ => None,
    };
    if style_of.is_some_and(|s| is_ident(style.get(s), &[ValueId::None, ValueId::Hidden])) {
        return Some("0px".to_owned());
    }
    // `Float::CSSValueFromComputedStyleInternal`: вне потока — `none`.
    if prop == PropertyId::Float
        && is_ident(
            style.get(PropertyId::Position),
            &[ValueId::Absolute, ValueId::Fixed],
        )
    {
        return Some("none".to_owned());
    }
    // Остановки градиентов (`GetComputedStopColor`) и тени фильтров — цвета.
    if matches!(prop, PropertyId::Content | PropertyId::Filter | PropertyId::BackdropFilter)
        || crate::cascade::image_valued(prop)
        || crate::system_color::color_valued(prop)
        || is_ident(Some(v), &[ValueId::Currentcolor])
    {
        return Some(color_text(v));
    }
    // `MinWidth`/`MinHeight::CSSValueFromComputedStyleInternal` →
    // `ComputedStyleUtils::MinWidthOrMinHeightAuto`: `auto` — только у flex-, grid- и прочих
    // блокифицированных элементов вне поддерева `display: none`, иначе `0px`.
    if matches!(prop, PropertyId::MinWidth | PropertyId::MinHeight)
        && is_ident(Some(v), &[ValueId::Auto])
    {
        let item = style.flag("IsFlexOrGridOrCustomItem") && !style.ensured_in_display_none();
        return Some(if item { "auto" } else { "0px" }.to_owned());
    }
    // `LineHeight::CSSValueFromComputedStyleInternal` → `ValueForLineHeight`: число — длина от
    // вычисленного размера шрифта.
    if prop == PropertyId::LineHeight
        && let Some(Value::Numeric(font, Unit::Length(_))) = style.get(PropertyId::FontSize)
        && let Some(r) = resolved_line_height(v, *font)
    {
        return Some(r.css_text());
    }
    // `LetterSpacing::CSSValueFromComputedStyleInternal`: нулевой интервал — `normal`.
    if prop == PropertyId::LetterSpacing && zero_px(v) {
        return Some("normal".to_owned());
    }
    // `WordSpacing::CSSValueFromComputedStyleInternal`: `normal` — нулевая длина (`ConvertSpacing`).
    if prop == PropertyId::WordSpacing && is_ident(Some(v), &[ValueId::Normal]) {
        return Some("0px".to_owned());
    }
    Some(v.css_text())
}

/// Сериализация `getComputedStyle` для пользовательского свойства (`CSSVariableData::Serialize`
/// текста после подстановки). `None` — guaranteed-invalid.
pub fn computed_custom_text(style: &ComputedStyle, name: &str) -> Option<String> {
    style
        .custom_property(name)
        .map(|t| Value::Unparsed(t.to_owned()).css_text())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Таблица мест совпадает с поиском по раскладке у каждого свойства, а запись видна чтением
    /// того же свойства и его цели; поля без места читаются как `None`.
    #[test]
    fn places_match_layout() {
        let init = ComputedStyle::initial();
        for p in PropertyId::all() {
            let slot = layout().slots[crate::logical::surrogate(p.resolve()).index()];
            let old = slot.and_then(|(g, s)| init.groups[g as usize][s as usize].as_ref());
            assert_eq!(init.get(p), old, "{p:?}");
            let mut st = (*init).clone();
            let v = Value::Ident(ValueId::Inherit);
            st.set(p, v.clone());
            assert_eq!(st.get(p), slot.map(|_| &v), "{p:?}");
            assert_eq!(st.get(p.resolve()), slot.map(|_| &v), "{p:?}");
        }
        for name in ["DarkColorScheme", "ColorSchemeFlagsIsNormal", "IsInInlinifyingDisplay"] {
            assert!(extra_place(name).is_some(), "{name}");
        }
    }

    /// Запись того же значения группу не копирует, другого — копирует; `-0` — другое, чем `0`.
    #[test]
    fn equal_value_keeps_the_group_shared() {
        let at = |p: PropertyId| layout().slots[p.index()].expect("longhand").0 as usize;
        let init = ComputedStyle::initial();
        let px = |n| Value::Numeric(n, Unit::Length("px"));
        let list = |n| Value::List(css::Sep::Space, vec![px(1.0), px(n)]);
        let color = |a| Value::Color(css::Rgba { r: 1.0, g: 2.0, b: 3.0, a });
        let text = |s: &str| Value::String(s.to_owned());
        let p = PropertyId::MarginLeft;
        let pairs = [
            (px(0.0), px(-0.0)),
            (px(1.0), Value::Numeric(1.0, Unit::Percent)),
            (list(0.0), list(-0.0)),
            (color(0.0), color(-0.0)),
            (text("a"), text("b")),
            (Value::Ident(ValueId::Auto), Value::Ident(ValueId::None)),
        ];
        for (a, b) in pairs {
            let mut parent = ComputedStyle::inherit_from(&init);
            parent.set(p, a.clone());
            let mut same = parent.clone();
            same.set(p, a.clone());
            assert!(Arc::ptr_eq(&same.groups[at(p)], &parent.groups[at(p)]), "{a:?}");
            let mut other = parent.clone();
            other.set(p, b.clone());
            assert_eq!(format!("{:?}", other.get(p)), format!("{:?}", Some(&b)));
            assert_eq!(format!("{:?}", parent.get(p)), format!("{:?}", Some(&a)));
        }
    }

    /// `content: none` без других записей группы — общая группа, иначе — запись в своей.
    #[test]
    fn no_content_shares_the_group() {
        let g = layout().slots[PropertyId::Content.index()].expect("longhand").0 as usize;
        let init = ComputedStyle::initial();
        let none = Some(&Value::Ident(ValueId::None));
        let (mut a, mut b) = (ComputedStyle::inherit_from(&init), ComputedStyle::inherit_from(&init));
        a.put_no_content();
        b.put_no_content();
        assert_eq!(a.get(PropertyId::Content), none);
        assert!(Arc::ptr_eq(&a.groups[g], &b.groups[g]));
        let other = PropertyId::all().find(|p| {
            *p != PropertyId::Content && layout().slots[p.index()].is_some_and(|at| at.0 as usize == g)
        });
        let (p, v) = (other.expect("группа не из одного поля"), Value::Ident(ValueId::Inherit));
        let mut own = ComputedStyle::inherit_from(&init);
        own.set(p, v.clone());
        own.put_no_content();
        assert_eq!((own.get(PropertyId::Content), own.get(p)), (none, Some(&v)));
        assert_ne!(init.get(PropertyId::Content), none);
    }

    /// Источник `url()` наследуется только у наследуемых свойств.
    #[test]
    fn url_base_inheritance() {
        let mut parent = ComputedStyle::inherit_from(&ComputedStyle::initial());
        parent.set_url_base(PropertyId::Cursor, Some("https://e.test/c.css"));
        parent.set_url_base(PropertyId::BackgroundImage, Some("https://e.test/b.css"));
        let mut child = ComputedStyle::inherit_from(&parent);
        assert_eq!(
            child.url_base(PropertyId::Cursor),
            Some("https://e.test/c.css")
        );
        assert_eq!(child.url_base(PropertyId::BackgroundImage), None);
        child.set_url_base(PropertyId::Cursor, None);
        assert_eq!(child.url_base(PropertyId::Cursor), None);
        assert!(parent.url_base(PropertyId::Cursor).is_some());
    }
}
