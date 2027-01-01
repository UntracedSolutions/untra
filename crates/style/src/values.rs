//! Вычисленные значения длин (CSS Values 4 §6, CSS Fonts 4 §2.5 для `font-size`): абсолютные
//! единицы, `em`, `rem`, `ex`/`ch`/`cap`/`ic` (метрики первичного шрифта от вызывающего; без
//! них `ex`/`ch` — приближение `0.5em`), единицы окна просмотра — в
//! `px`; проценты `font-size` — от размера шрифта родителя; минимальный размер шрифта из
//! настроек. Длина хранится как `float` (`blink::Length`). `calc()` и прочие математические
//! функции (CSS Values 4 §10) с длинами без процентов вычисляются в `px`, с числами — в число,
//! с процентами — в пару «px + %» (`PixelsAndPercent`).

use css::{
    CalcCategory, Context, Math, PixelsAndPercent, PropertyId, Unit, Value, ValueId, ValueRange,
};

use std::cell::OnceCell;
use std::sync::Arc;

use crate::calc::Expr;
use crate::computed::ComputedStyle;

/// Метрики первичного шрифта для единиц `ex`, `ch`, `cap`, `ic` в px
/// (`CSSToLengthConversionData::FontSizes`, css_to_length_conversion_data.cc:95–189): вход от
/// вызывающего (шрифты — `gfx` через `layout`), `Styles::set_font_metrics`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FontUnitMetrics {
    /// `FontMetrics::XHeight`; `None` — у шрифта нет высоты x (`HasXHeight`): `ex` = `0.5em`.
    pub x_height: Option<f64>,
    /// `ZeroWidth` шрифта с цифрой «0» (`PrimaryFontWithDigitZero`); `None` — такого шрифта
    /// нет: `ch` = 0.
    pub zero_width: Option<f64>,
    /// `FontMetrics::CapHeight`.
    pub cap_height: f64,
    /// `IdeographicInlineSize` шрифта с «水» (`PrimaryFontWithCjkWater`); `None` — `ic` = `1em`.
    pub ideographic_width: Option<f64>,
    /// `FontMetrics::LineSpacing` (font_metrics.h:93): целое число px, `round(ascent) +
    /// round(descent) + round(line_gap)` — высота строки при `line-height: normal`.
    pub line_spacing: f64,
}

/// Поставщик метрик: стиль с вычисленными свойствами шрифта → метрики его первичного шрифта;
/// `None` — первичного шрифта нет (`ex` = `0.5em`, `ch` и `cap` = 0, `ic` = `1em`).
pub type FontMetricsFn = dyn Fn(&ComputedStyle) -> Option<FontUnitMetrics> + Send + Sync;

/// Метрики шрифта одного стиля для баз длин: запрашиваются лениво, при первой единице шрифта.
#[derive(Default)]
pub(crate) struct FontUnits {
    source: Option<(Arc<FontMetricsFn>, Arc<ComputedStyle>)>,
    cell: OnceCell<Option<FontUnitMetrics>>,
}

impl FontUnits {
    /// Метрики шрифта `style`; без поставщика — приближение.
    pub(crate) fn of(f: Option<&Arc<FontMetricsFn>>, style: &Arc<ComputedStyle>) -> Self {
        FontUnits {
            source: f.map(|f| (f.clone(), style.clone())),
            cell: OnceCell::new(),
        }
    }

    /// `None` — поставщика нет; `Some(None)` — нет первичного шрифта.
    fn get(&self) -> Option<Option<FontUnitMetrics>> {
        let (f, style) = self.source.as_ref()?;
        Some(*self.cell.get_or_init(|| f(style)))
    }

    /// Множители `ex`, `ch`, `cap`, `ic` при `em` = `em`. Без поставщика `ex`/`ch` — `0.5em`
    /// (CSS Values 4 §6.1.1), `cap`/`ic` не переводятся.
    pub(crate) fn ex(&self, em: f64) -> f64 {
        match self.get() {
            Some(m) => m.and_then(|m| m.x_height).unwrap_or(em / 2.0),
            None => em / 2.0,
        }
    }

    pub(crate) fn ch(&self, em: f64) -> f64 {
        match self.get() {
            Some(m) => m.and_then(|m| m.zero_width).unwrap_or(0.0),
            None => em / 2.0,
        }
    }

    pub(crate) fn cap(&self) -> Option<f64> {
        Some(self.get()?.map_or(0.0, |m| m.cap_height))
    }

    pub(crate) fn ic(&self, em: f64) -> Option<f64> {
        Some(self.get()?.and_then(|m| m.ideographic_width).unwrap_or(em))
    }

    /// `ComputedLineHeight` при `normal`: `LineSpacing` первичного шрифта, без него — 0.
    pub(crate) fn line_spacing(&self) -> Option<f64> {
        Some(self.get()?.map_or(0.0, |m| m.line_spacing))
    }
}

/// Среда стилей: окно просмотра и шрифт по умолчанию — входом от `page` из профиля.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Media {
    /// Ширина и высота окна просмотра в CSS px: база `vw`/`vh`/`vmin`/`vmax`.
    pub viewport_width: f64,
    pub viewport_height: f64,
    /// Размер шрифта по умолчанию в px: `medium` и `font-size` корня (настройка
    /// `default_font_size`).
    pub default_font_size: f64,
}

/// Размеры контейнеров запросов для `cqw`…`cqmax` (`CSSToLengthConversionData::ContainerSizes`):
/// ищутся при первой такой единице, по каждой физической оси отдельно.
pub(crate) struct ContainerUnits<'a> {
    /// Размер ближайшего контейнера по оси (`true` — ширина); `None` — контейнера нет.
    find: &'a dyn Fn(bool) -> Option<f64>,
    /// Вертикальный режим письма самого элемента: оси `cqi` и `cqb`.
    vertical: bool,
    width: OnceCell<Option<f64>>,
    height: OnceCell<Option<f64>>,
}

impl<'a> ContainerUnits<'a> {
    pub(crate) fn new(find: &'a dyn Fn(bool) -> Option<f64>, vertical: bool) -> Self {
        ContainerUnits { find, vertical, width: OnceCell::new(), height: OnceCell::new() }
    }

    fn size(&self, width: bool) -> Option<f64> {
        let cell = if width { &self.width } else { &self.height };
        *cell.get_or_init(|| (self.find)(width))
    }
}

/// Базы относительных длин элемента.
pub(crate) struct Bases<'a> {
    /// Заданный размер шрифта (`SpecifiedFontSize`, до минимума из настроек; для самого
    /// `font-size` — родителя).
    pub font: f64,
    /// Заданный размер шрифта корня (для `font-size` корня — начальный).
    pub root_font: f64,
    pub vw: f64,
    pub vh: f64,
    /// Метрики шрифта элемента (для самого `font-size` — родителя) и корня.
    pub units: FontUnits,
    pub root_units: FontUnits,
    /// Высота строки для `lh` и `rlh` (`LineHeightSize::Lh`/`Rlh`).
    pub lh: LineBase,
    pub root_lh: LineBase,
    pub containers: ContainerUnits<'a>,
}

impl Bases<'_> {
    /// Сотая доля `cqw` (`width`) или `cqh`: без контейнера — малое окно
    /// (`CSSToLengthConversionData::ContainerWidth`/`ContainerHeight`).
    fn container(&self, width: bool) -> f64 {
        let window = if width { self.vw } else { self.vh };
        self.containers.size(width).unwrap_or(window) / 100.0
    }
}

/// База `lh`/`rlh`: высота строки стиля.
#[derive(Default)]
pub(crate) enum LineBase {
    /// Не вычислена: единица остаётся как есть.
    #[default]
    Unknown,
    Px(f64),
    /// `normal`: `LineSpacing` шрифта, чьи метрики в `FontUnits` (запрашиваются при первой `lh`).
    Normal(FontUnits),
}

impl LineBase {
    /// База стиля `style`; `units` строится только при `normal`.
    pub(crate) fn of(
        style: &ComputedStyle,
        settings: &FontSettings,
        units: impl FnOnce() -> FontUnits,
    ) -> Self {
        match style.get(PropertyId::LineHeight) {
            None | Some(Value::Ident(ValueId::Normal)) => LineBase::Normal(units()),
            _ => line_height_px(style, settings).map_or(LineBase::Unknown, LineBase::Px),
        }
    }

    /// База вычисленного стиля вне каскада (контейнерные запросы): `font-size` в стиле — уже
    /// вычисленный размер (`font_value`), настройки шрифта не нужны.
    pub(crate) fn of_computed(style: &ComputedStyle, units: impl FnOnce() -> FontUnits) -> Self {
        match style.get(PropertyId::LineHeight) {
            None | Some(Value::Ident(ValueId::Normal)) => LineBase::Normal(units()),
            Some(Value::Numeric(n, Unit::Length("px"))) => LineBase::Px(*n),
            Some(Value::Numeric(n, Unit::Number | Unit::Integer)) => match style.get(PropertyId::FontSize) {
                Some(Value::Numeric(size, Unit::Length("px"))) => LineBase::Px(number_line_height(*n, *size)),
                _ => LineBase::Unknown,
            },
            _ => LineBase::Unknown,
        }
    }

    pub(crate) fn px(&self) -> Option<f64> {
        match self {
            LineBase::Unknown => None,
            LineBase::Px(v) => Some(*v),
            LineBase::Normal(u) => u.line_spacing(),
        }
    }
}

/// `LayoutUnit(float)`: усечение до 1/64.
fn trunc64(v: f32) -> f32 {
    (v * 64.0).trunc() / 64.0
}

/// `ComputedLineHeight` для заданной высоты строки стиля: длина в px или число от вычисленного
/// размера шрифта; `normal` — `None`.
pub(crate) fn line_height_px(style: &ComputedStyle, settings: &FontSettings) -> Option<f64> {
    match style.get(PropertyId::LineHeight)? {
        Value::Numeric(n, Unit::Length("px")) => Some(*n),
        Value::Numeric(n, Unit::Number | Unit::Integer) => {
            Some(number_line_height(*n, computed_font_size(style.font_size, settings)))
        }
        _ => None,
    }
}

/// `ComputedLineHeight` числа `n` при вычисленном размере шрифта `size`:
/// `MinimumValueForLength(lh, LayoutUnit(ComputedSize()))` — размер и результат в 1/64.
fn number_line_height(n: f64, size: f64) -> f64 {
    let font = trunc64(size as f32);
    f64::from(trunc64((n * 100.0) as f32 * font / 100.0))
}

/// Размеры единиц шрифта медиазапросов (`MediaValues::CalculateEmSize` … `CalculateLineHeight`,
/// media_values.cc:236-281): шрифт стиля окна (`StyleResolver::StyleForViewport` — начальный
/// стиль: `medium` от шрифта по умолчанию `media`, стандартное семейство настроек `family` —
/// как у родителя корня в каскаде), `line-height: normal`; корневые единицы равны обычным
/// (`MediaValuesDynamic::RemFontSize` …: «based on the initial font»). Метрики — от `metrics`;
/// без поставщика `ex`/`ch` — `0.5em`, `cap`, `ic`, `lh` — `1em`.
pub fn initial_font_sizes(
    media: &Media,
    settings: &FontSettings,
    family: Option<&str>,
    metrics: Option<&Arc<FontMetricsFn>>,
) -> css::FontSizes {
    let mut s = (*ComputedStyle::initial()).clone();
    s.font_size = initial_font_size(media, settings);
    s.set(PropertyId::FontSize, font_value(s.font_size, settings));
    if let Some(name) = family {
        s.set(PropertyId::FontFamily, standard_family(name));
    }
    let style = Arc::new(s);
    // `FontSizes::Em`: заданный размер (`SpecifiedFontSize`).
    let em = f64::from(style.font_size.specified);
    let units = FontUnits::of(metrics, &style);
    let (ex, ch) = (units.ex(em), units.ch(em));
    let cap = units.cap().unwrap_or(em);
    let ic = units.ic(em).unwrap_or(em);
    let lh = LineBase::of(&style, settings, || units).px().unwrap_or(em);
    css::FontSizes { em, rem: em, ex, rex: ex, ch, rch: ch, ic, ric: ic, cap, rcap: cap, lh, rlh: lh }
}

/// Начальное семейство из настроек (`GenericFontFamilySettings::Standard`): родовое имя —
/// словом (font_family.cc:63 `InferredTypeFor`), иное — именем семейства.
pub(crate) fn standard_family(name: &str) -> Value {
    const GENERIC: [&str; 7] = ["cursive", "fantasy", "monospace", "sans-serif", "serif", "system-ui", "math"];
    let v = match ValueId::from_name(name) {
        Some(id) if GENERIC.contains(&name) => Value::Ident(id),
        _ => Value::FamilyName(name.to_owned()),
    };
    Value::List(css::Sep::Comma, vec![v])
}

/// Значение в `px` для длины `n` в единице `unit`; `None` — единица не переводится (уже `px`
/// либо без поставщика метрик: `cap`/`ic`, `lh`/`rlh` при `line-height: normal`).
/// `ex`, `ch`, `cap`, `ic` — по метрикам первичного шрифта (`FontUnits`).
pub(crate) fn to_px(n: f64, unit: &str, b: &Bases) -> Option<f64> {
    Some(float(n * factor(unit, b)?))
}

/// Множитель единицы `unit` к `px` (см. `to_px`).
pub(crate) fn factor(unit: &str, b: &Bases) -> Option<f64> {
    Some(match unit {
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "q" => 96.0 / 101.6,
        "in" => 96.0,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        // `kUserUnits` (`Unit::USER_UNITS`) — число длины SVG без единицы, равно `px`.
        "__user" => 1.0,
        // `kQuirkyEms` листа UA — как `em` (css_length_resolver.cc:271–273); признак
        // `Length::Quirk` у полей — `ComputedStyle::margin_quirk`.
        "em" | "__qem" => b.font,
        "rem" => b.root_font,
        "ex" => b.units.ex(b.font),
        "ch" => b.units.ch(b.font),
        "cap" => b.units.cap()?,
        "ic" => b.units.ic(b.font)?,
        "rex" => b.root_units.ex(b.root_font),
        "rch" => b.root_units.ch(b.root_font),
        "rcap" => b.root_units.cap()?,
        "ric" => b.root_units.ic(b.root_font)?,
        "lh" => b.lh.px()?,
        "rlh" => b.root_lh.px()?,
        // Окно без панелей браузера: малое, большое и динамическое окна совпадают; `vi`/`vb` —
        // при горизонтальном письме.
        "vw" | "svw" | "lvw" | "dvw" | "vi" | "svi" | "lvi" | "dvi" => b.vw / 100.0,
        "vh" | "svh" | "lvh" | "dvh" | "vb" | "svb" | "lvb" | "dvb" => b.vh / 100.0,
        "vmin" | "svmin" | "lvmin" | "dvmin" => b.vw.min(b.vh) / 100.0,
        "vmax" | "svmax" | "lvmax" | "dvmax" => b.vw.max(b.vh) / 100.0,
        // css_length_resolver.cc:119–143.
        "cqw" => b.container(true),
        "cqh" => b.container(false),
        "cqi" => b.container(!b.containers.vertical),
        "cqb" => b.container(b.containers.vertical),
        "cqmin" => b.container(true).min(b.container(false)),
        "cqmax" => b.container(true).max(b.container(false)),
        _ => return None,
    })
}

/// Значение математической функции в канонических единицах (`px` для длин) с ограничением
/// диапазоном; относительные длины — от баз `b` в `double`, как `ComputeLengthPx`. `percent` —
/// база процента. `None` — единица не переводится.
pub(crate) fn evaluate(m: &Math, b: &Bases, percent: Option<f64>) -> Option<f64> {
    m.evaluate(&|n, u| factor(u, b).map(|k| n * k), percent)
}

/// `ClampTo<float>(CensorNaNToZero(v))` (`CSSValueClampingUtils::ClampLength`).
fn clamp_length(v: f32) -> f32 {
    if v.is_nan() {
        0.0
    } else {
        v.clamp(f32::MIN, f32::MAX)
    }
}

/// `CSSMathExpressionNode::ToCalcValue`, линейная часть: `ToPixelsAndPercent` с относительными
/// длинами от баз `b` (масштаб 1); сумма NaN — обе части нулевые и явные
/// (`CreateClampedSamePixelsAndPercent`), иначе каждая — `ClampLength`. `None` — выражение не
/// сводится к «px + %» (`min()`, `max()`…) или единица не переводится.
fn pixels_and_percent(m: &Math, b: &Bases) -> Option<PixelsAndPercent> {
    let mut pp = m.to_pixels_and_percent(&|n, u| factor(u, b).map(|k| n * k), 1.0)?;
    if (pp.pixels + pp.percent).is_nan() {
        pp = PixelsAndPercent {
            pixels: 0.0,
            percent: 0.0,
            has_explicit_pixels: true,
            has_explicit_percent: true,
        };
    } else {
        pp.pixels = clamp_length(pp.pixels);
        pp.percent = clamp_length(pp.percent);
    }
    Some(pp)
}

/// `CSSMathExpressionNode::ToCalcValue`: пара «px + %» (`pixels_and_percent`), иначе дерево
/// `CalculationExpressionNode` (`ToCalculationExpression`, упрощение `CreateSimplified`);
/// `fold` — признак `CSSCalcEarlyNaNAndInfFolding`: бесконечное или NaN значение дерева
/// сворачивается в пару. `None` — единица не переводится.
pub(crate) fn calc_value(m: &Math, b: &Bases, fold: bool) -> Option<Expr> {
    if let Some(pp) = pixels_and_percent(m, b) {
        return Some(Expr::Pp(pp));
    }
    let e = Expr::lower(m.root(), &|n, u| factor(u, b).map(|k| n * k))?;
    Some(match e.nan_or_infinity() {
        Some(pp) if fold => Expr::Pp(pp),
        _ => e,
    })
}

/// `CalculationValue::Evaluate(max_value)`: в `float`, NaN — ноль, неотрицательный диапазон —
/// не меньше нуля, `ClampTo<float>`.
fn evaluate_calculation(e: &Expr, max_value: f32, range: ValueRange) -> f32 {
    let mut v = e.evaluate(max_value);
    if v.is_nan() {
        v = 0.0;
    }
    if range != ValueRange::All && v < 0.0 {
        v = 0.0;
    }
    clamp_length(v)
}

/// Вычисленное значение математической функции (`CSSMathFunctionValue::ConvertToLength`,
/// `ComputeLength`): длина без процентов — `Length::Fixed` в `px`, число — число (целое при
/// целом диапазоне). С процентом — `CalculationValue` (`calc_value`): в стиле это выражение
/// `CSSMathExpressionNode::Create` (`calc(50% + 160px)`, `min(16px, 50%)`); пока оно — текст
/// `Unparsed`, разбираемый `computed`.
fn math(v: &Value, m: &Math, b: &Bases, mixed: &mut Mixed) -> Value {
    let computed = match m.category() {
        CalcCategory::Percent | CalcCategory::LengthFunction => calc_value(m, b, mixed.fold)
            .and_then(|e| e.css_text())
            .map(|text| {
                mixed.found = true;
                Value::Unparsed(text)
            }),
        CalcCategory::Length => evaluate(m, b, None).map(|x| px(float(x))),
        CalcCategory::Number => evaluate(m, b, None).map(|x| {
            let integer = matches!(
                m.range(),
                ValueRange::Integer | ValueRange::NonNegativeInteger | ValueRange::PositiveInteger
            );
            Value::Numeric(x, if integer { Unit::Integer } else { Unit::Number })
        }),
        _ => None,
    };
    computed.unwrap_or_else(|| v.clone())
}

/// Точность `float` вычисленной длины Blink.
fn float(v: f64) -> f64 {
    v as f32 as f64
}

fn px(v: f64) -> Value {
    Value::Numeric(v, Unit::Length("px"))
}

/// Вычисленное значение свойства `prop`: длины в `px` (в списках и аргументах функций тоже),
/// математические функции — по `math`. Выражения с процентом встают в значение разбором его
/// вычисленного текста (`css` строит дерево `Math` только разбором), если разобранное значение
/// сериализуется в тот же текст; иначе (разбор упростил бы дерево иначе, чем `Create`) —
/// хранится текстом.
pub(crate) fn computed(prop: PropertyId, v: &Value, b: &Bases, ctx: &Context) -> Value {
    let mut mixed = Mixed {
        fold: (ctx.enabled)("CSSCalcEarlyNaNAndInfFolding"),
        found: false,
    };
    let out = absolutize(v, b, &mut mixed);
    if matches!(prop, PropertyId::BoxShadow | PropertyId::TextShadow) {
        return shadow_list(out, prop == PropertyId::BoxShadow);
    }
    if !mixed.found {
        return out;
    }
    let text = out.css_text();
    css::parse_value(prop, &text, ctx)
        .and_then(|parsed| parsed.into_iter().find(|(l, _)| l.resolve() == prop))
        .map(|(_, v)| v)
        .filter(|v| v.css_text() == text)
        .unwrap_or(out)
}

/// `StyleBuilderConverter::ConvertShadowList` в форме `ComputedStyleUtils::ValueForShadowData`: у
/// каждой тени есть цвет (без него — `currentcolor`), смещения, размытие и, при `spread`,
/// распространение (пропущенные — `0px`), затем `inset`; длины — `ClampLength`. Повторный вызов ничего не меняет.
fn shadow_list(v: Value, spread: bool) -> Value {
    let lengths = if spread { 4 } else { 3 };
    let shadow = |v: Value| match v {
        Value::List(sep, mut parts) => {
            let length = |v: &Value| matches!(v, Value::Numeric(..) | Value::Math(_));
            if parts.first().is_some_and(length) {
                parts.insert(0, Value::Ident(ValueId::Currentcolor));
            }
            let given = parts.iter().filter(|v| length(v)).count();
            for v in &mut parts {
                if let Value::Numeric(n, Unit::Length("px")) = v {
                    *n = f64::from(clamp_length(*n as f32));
                }
            }
            parts.splice(1 + given..1 + given, (given..lengths).map(|_| px(0.0)));
            Value::List(sep, parts)
        }
        v => v,
    };
    match v {
        Value::List(sep, items) => Value::List(sep, items.into_iter().map(shadow).collect()),
        v => v,
    }
}

/// Разрешение в `dppx`; прочие значения — как есть.
pub(crate) fn resolution(v: Value, b: &Bases) -> Value {
    let n = match &v {
        Value::Numeric(n, Unit::Resolution("dpi")) => Some(n / 96.0),
        Value::Numeric(n, Unit::Resolution("dpcm")) => Some(n * 2.54 / 96.0),
        Value::Numeric(n, Unit::Resolution("x")) => Some(*n),
        Value::Math(m) if m.category() == CalcCategory::Resolution => evaluate(m, b, None),
        _ => None,
    };
    n.map_or(v, |n| Value::Numeric(n, Unit::Resolution("dppx")))
}

/// Вычисленное значение примитива зарегистрированного свойства (`ComputeRegisteredPropertyValue`):
/// длина — `px`, угол — `deg`, время — `s`, разрешение — `dppx`, `calc()` числа — число; с
/// процентом и длиной — текст `calc_value`.
pub(crate) fn absolute(v: &Value, b: &Bases, ctx: &Context) -> Value {
    let numeric = |n: f64, u: Unit| Value::Numeric(n, u);
    let done = match v {
        Value::Numeric(n, Unit::Length(u)) if *u != "px" => to_px(*n, u, b).map(|n| px(float(n))),
        Value::Numeric(_, Unit::Angle(_)) => Some(gradient_angle(v, b)),
        Value::Numeric(n, Unit::Time("ms")) => Some(numeric(n / 1000.0, Unit::Time("s"))),
        Value::Numeric(_, Unit::Resolution(_)) => Some(resolution(v.clone(), b)),
        Value::Math(m) => match m.category() {
            CalcCategory::Length => evaluate(m, b, None).map(|n| px(float(n))),
            CalcCategory::Percent => evaluate(m, b, Some(100.0)).map(|n| numeric(float(n), Unit::Percent)),
            CalcCategory::LengthFunction => calc_value(m, b, (ctx.enabled)("CSSCalcEarlyNaNAndInfFolding"))
                .and_then(|e| e.css_text())
                .map(Value::Unparsed),
            CalcCategory::Number => evaluate(m, b, None).map(|n| numeric(n, Unit::Number)),
            CalcCategory::Angle => evaluate(m, b, None).map(|n| numeric(n, Unit::Angle("deg"))),
            CalcCategory::Time => evaluate(m, b, None).map(|n| numeric(n, Unit::Time("s"))),
            CalcCategory::Resolution => Some(resolution(v.clone(), b)),
            _ => None,
        },
        _ => None,
    };
    done.unwrap_or_else(|| v.clone())
}

/// Вычисленное значение `opacity` (`StyleBuilderConverter::ConvertAlpha`:
/// `ClampTo<float>(ConvertNumberOrPercentage, 0, 1)`): число — как есть, `calc()` сводится в число
/// (процент — `/100`), NaN — 0, зажим в `[0, 1]`.
pub(crate) fn opacity(v: &Value, b: &Bases) -> Value {
    match opacity_number(v, b) {
        Value::Numeric(n, unit) => Value::Numeric(n.clamp(0.0, 1.0), unit),
        v => v,
    }
}

/// `opacity` числом до зажима: концы интерполяции зажимает только применение итога.
pub(crate) fn opacity_number(v: &Value, b: &Bases) -> Value {
    let n = match v {
        Value::Numeric(n, _) => Some(*n),
        Value::Math(m) => match m.category() {
            CalcCategory::Number => evaluate(m, b, None),
            CalcCategory::Percent => evaluate(m, b, Some(1.0)),
            _ => None,
        },
        _ => None,
    };
    let Some(n) = n else {
        return v.clone();
    };
    let n = n as f32;
    let n = if n.is_nan() { 0.0 } else { n };
    Value::Numeric(f64::from(n), Unit::Number)
}

/// Вычисленное значение `line-height` (`StyleBuilderConverter::ConvertLineHeight`): `normal` и
/// число остаются; процент и выражение с процентом — длина от вычисленного размера шрифта
/// `font` (процент усекается до целого, как `ClampTo<int>`); прочие длины — в `px`.
pub(crate) fn line_height(v: &Value, b: &Bases, font: f64, ctx: &Context) -> Value {
    // Размер шрифта и результат `ValueForLength` — `LayoutUnit` (1/64 px, усечение).
    let layout_unit = |x: f32| (x * 64.0) as i32 as f32 / 64.0;
    // Процент — от `ComputedSize()` (`float`) без `LayoutUnit`; в `LayoutUnit` — только выражение.
    let font_unit = layout_unit(font as f32);
    match v {
        Value::Numeric(p, Unit::Percent) => px(f64::from(font as f32 * (*p as i32) as f32 / 100.0)),
        Value::Math(m)
            if matches!(
                m.category(),
                CalcCategory::Percent | CalcCategory::LengthFunction
            ) =>
        {
            let fold = (ctx.enabled)("CSSCalcEarlyNaNAndInfFolding");
            let r = calc_value(m, b, fold).map_or(0.0, |e| {
                evaluate_calculation(&e, font_unit, ValueRange::NonNegative)
            });
            px(f64::from(layout_unit(r)))
        }
        _ => computed(PropertyId::LineHeight, v, b, ctx),
    }
}

/// Разрешённое значение `line-height` для `getComputedStyle` (`ComputedStyleUtils::
/// ValueForLineHeight`): число — `px` от вычисленного размера шрифта `font` (`float`).
pub(crate) fn resolved_line_height(v: &Value, font: f64) -> Option<Value> {
    match v {
        Value::Numeric(n, Unit::Number) => {
            let percent = (*n * 100.0) as f32;
            Some(px(f64::from(percent * font as f32 / 100.0)))
        }
        _ => None,
    }
}

/// Выражения с процентом в `absolutize`: `fold` — свёртка NaN и бесконечностей
/// (`CSSCalcEarlyNaNAndInfFolding`), `found` — сведено ли хоть одно.
struct Mixed {
    fold: bool,
    found: bool,
}

fn absolutize(v: &Value, b: &Bases, mixed: &mut Mixed) -> Value {
    match v {
        Value::Numeric(n, Unit::Length(u)) => to_px(*n, u, b).map_or_else(|| v.clone(), px),
        Value::Math(m) => math(v, m, b, mixed),
        Value::List(sep, items) => Value::List(
            *sep,
            items.iter().map(|i| absolutize(i, b, mixed)).collect(),
        ),
        Value::Function(f, args) => {
            Value::Function(*f, args.iter().map(|a| absolutize(a, b, mixed)).collect())
        }
        _ => v.clone(),
    }
}

/// Размеры ключевых слов `xx-small`…`xxx-large` для `medium` 9–16 px (стандартный режим):
/// строки — `medium`, столбцы — слова. Числа — факты из таблицы `FontSizeFunctions` Blink 157
/// (стандартный режим), код не перенесён.
const KEYWORD_TABLE: [[u8; 8]; 8] = [
    [9, 9, 9, 9, 11, 14, 18, 27],
    [9, 9, 9, 10, 12, 15, 20, 30],
    [9, 9, 10, 11, 13, 17, 22, 33],
    [9, 9, 10, 12, 14, 18, 24, 36],
    [9, 10, 12, 13, 16, 20, 26, 39],
    [9, 10, 12, 14, 17, 21, 28, 42],
    [9, 10, 13, 15, 18, 23, 30, 45],
    [9, 10, 13, 16, 18, 24, 32, 48],
];

/// Коэффициенты к `medium` вне таблицы (`font_size_functions.cc` Blink 157, float-литералы).
const KEYWORD_FACTORS: [f32; 8] = [0.60, 0.75, 0.89, 1.0, 1.2, 1.5, 2.0, 3.0];

/// Множитель `larger`/`smaller` от размера родителя (CSS Fonts 4 §2.5.2, relative-size).
const RELATIVE_SCALE: f64 = 1.2;

/// Верхняя граница размера шрифта (`kMaximumAllowedFontSize`, computed_style_constants.h).
const MAX_FONT_SIZE: f32 = 10000.0;

/// Минимальные размеры шрифта из настроек браузера (`Settings::MinimumFontSize`,
/// `MinimumLogicalFontSize`, целые px) — вход от `page` из профиля. По умолчанию — нули: как у
/// документа без настроек.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FontSettings {
    /// Жёсткий минимум: для любого ненулевого размера.
    pub minimum_font_size: i32,
    /// «Умный» минимум: только для размеров, выведенных из шрифта по умолчанию (ключевые слова,
    /// `em` и проценты от них), не для явных длин.
    pub minimum_logical_font_size: i32,
    /// `Settings::DefaultFixedFontSize`: `medium` при единственном семействе `monospace`
    /// (`fonts.default_sizes.fixed` профиля). 0 — не задан: как обычный шрифт по умолчанию.
    pub default_fixed_font_size: i32,
}

impl FontSettings {
    /// `medium` для ключевых слов размера (`RowFromMediumFontSizeInRange`).
    fn medium(&self, media: &Media, monospace: bool) -> f64 {
        if monospace && self.default_fixed_font_size > 0 {
            f64::from(self.default_fixed_font_size)
        } else {
            media.default_font_size
        }
    }
}

/// Системный шрифт слова `font` (`LayoutThemeFontProvider::SystemFontFamily`/`SystemFontSize`).
#[derive(Clone, Debug, PartialEq)]
pub struct SystemFont {
    pub family: String,
    /// Размер в px.
    pub size: f32,
}

/// Системный шрифт по умолчанию (layout_theme_font_provider_default.cc): семейство —
/// `DefaultGUIFont` (константа Blink на всех ОС этого поставщика), размер — шрифт по умолчанию
/// из среды, у `-webkit-*control` на 2pt меньше.
pub(crate) fn default_system_font(
    id: ValueId,
    media: &Media,
    settings: &FontSettings,
) -> SystemFont {
    let size = keyword_size(3, media.default_font_size, settings);
    let control = matches!(
        id,
        ValueId::WebkitMiniControl | ValueId::WebkitSmallControl | ValueId::WebkitControl
    );
    SystemFont {
        family: "Arial".to_owned(),
        size: if control {
            size - 2.0 / 72.0 * 96.0
        } else {
            size
        },
    }
}

/// Заданный размер шрифта (`FontDescription::Size`): база `em`, процентов, `larger`/`smaller`
/// у детей и `em`/`rem` прочих свойств, до минимума из настроек. `absolute` — выведен из явной
/// длины, а не из шрифта по умолчанию (`IsAbsoluteSize`): к нему не применяется «умный» минимум.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct FontSize {
    pub specified: f32,
    pub absolute: bool,
    /// Ключевое слово (`KeywordSize`, 1 — `xx-small` … 8 — `xxx-large`); 0 — не слово.
    pub keyword: u8,
}

/// `FontDescription::IsMonospace`: единственное семейство — родовое `monospace`.
pub(crate) fn is_monospace(style: &ComputedStyle) -> bool {
    matches!(
        style.get(PropertyId::FontFamily),
        Some(Value::List(_, l)) if matches!(l.as_slice(), [Value::Ident(ValueId::Monospace)])
    )
}

/// `FontBuilder::CheckForGenericFamilyChange` (font_builder.cc:333): неабсолютный размер при
/// переходе между `monospace` и прочими семействами — слово заново по таблице другого `medium`,
/// иначе множитель `DefaultFixedFontSize / DefaultFontSize`.
pub(crate) fn generic_family_change(
    size: FontSize,
    parent_monospace: bool,
    monospace: bool,
    media: &Media,
    settings: &FontSettings,
) -> FontSize {
    if size.absolute || parent_monospace == monospace {
        return size;
    }
    let specified = if size.keyword > 0 {
        keyword_size(
            usize::from(size.keyword) - 1,
            settings.medium(media, monospace),
            settings,
        )
    } else {
        let scale = settings.medium(media, true) as f32 / media.default_font_size as f32;
        if parent_monospace {
            size.specified / scale
        } else {
            size.specified * scale
        }
    };
    FontSize { specified, ..size }
}

/// Размер ключевого слова (индекс 0 — `xx-small` … 7 — `xxx-large`) при `medium` = `default`:
/// по таблице, вне её — коэффициент с нижней границей «умного» минимума (не меньше 1 px).
fn keyword_size(index: usize, default: f64, settings: &FontSettings) -> f32 {
    let rounded = default.round();
    if default == rounded && (9.0..=16.0).contains(&rounded) {
        return f32::from(KEYWORD_TABLE[rounded as usize - 9][index]);
    }
    let floor = settings.minimum_logical_font_size.max(1) as f32;
    (default as f32 * KEYWORD_FACTORS[index]).max(floor)
}

/// Индекс ключевого слова размера (`-webkit-xxx-large` — как `xxx-large`).
fn keyword_index(id: ValueId) -> Option<usize> {
    Some(match id {
        ValueId::XxSmall => 0,
        ValueId::XSmall => 1,
        ValueId::Small => 2,
        ValueId::Medium => 3,
        ValueId::Large => 4,
        ValueId::XLarge => 5,
        ValueId::XxLarge => 6,
        ValueId::XxxLarge | ValueId::WebkitXxxLarge => 7,
        _ => return None,
    })
}

/// Единицы от шрифта (`IsFontRelativeLength` Blink) кроме `rem`: размер от них наследует
/// признак `absolute` родителя. Корневые `rex`, `rch`… в Blink — тоже (исключён только `rem`).
fn font_relative(unit: &str) -> bool {
    matches!(
        unit,
        "em" | "ex" | "ch" | "ic" | "cap" | "lh" | "rex" | "rch" | "ric" | "rcap" | "rlh"
    )
}

/// Заданный `font-size` (CSS Fonts 4 §2.5; признак `absolute` — по `ConvertFontSize` Blink):
/// `em`, `ex`, `ch` и проценты — от заданного размера родителя (`b.font`), `rem` — корня,
/// ключевые слова — от шрифта по умолчанию, `larger`/`smaller` — от родителя, `math` — размер
/// родителя (`math-depth` не вычисляется: множитель при равной глубине — 1). Только
/// стандартный режим документа. Математическая функция (`ConvertFontSize`, `ComputeFontSize`):
/// только с процентами — как процент; длина — `ComputeLength<float>`; длина с процентом —
/// `CalculationValue::Evaluate` от размера родителя в `float`; обе абсолютны. Граница 10000 px
/// и отказ от отрицательного — общие (`FontBuilder::SetSize`). `None` — значение не вычисляется
/// (останется унаследованное). `monospace` — семейство самого элемента (`is_monospace`): `medium`
/// ключевых слов.
pub(crate) fn font_size(
    v: &Value,
    parent: FontSize,
    b: &Bases,
    media: &Media,
    settings: &FontSettings,
    monospace: bool,
) -> Option<FontSize> {
    let parent_size = f64::from(parent.specified);
    let relative = |value: f64| FontSize {
        specified: value as f32,
        absolute: parent.absolute,
        keyword: 0,
    };
    let size = match v {
        Value::Numeric(n, Unit::Percent) => relative(n * parent_size / 100.0),
        Value::Ident(ValueId::Larger) => relative(parent_size * RELATIVE_SCALE),
        Value::Ident(ValueId::Smaller) => relative(parent_size / RELATIVE_SCALE),
        Value::Ident(ValueId::Math) => parent,
        Value::Math(m) => match m.category() {
            // `ComputePercentage() * parent_size.value / 100.0f`.
            CalcCategory::Percent => relative(evaluate(m, b, Some(100.0))? * parent_size / 100.0),
            CalcCategory::Length => FontSize {
                specified: clamp_length(evaluate(m, b, None)? as f32),
                absolute: true,
                keyword: 0,
            },
            CalcCategory::LengthFunction => FontSize {
                // Свёртка NaN и бесконечностей не меняет итога: NaN — ноль, бесконечность —
                // граница размера.
                specified: evaluate_calculation(
                    &calc_value(m, b, false)?,
                    parent.specified,
                    m.range(),
                ),
                absolute: true,
                keyword: 0,
            },
            _ => return None,
        },
        Value::Ident(id) => {
            let i = keyword_index(*id)?;
            FontSize {
                specified: keyword_size(i, settings.medium(media, monospace), settings),
                absolute: false,
                keyword: i as u8 + 1,
            }
        }
        Value::Numeric(n, Unit::Length(u)) => {
            let px = if *u == "px" { *n } else { to_px(*n, u, b)? };
            FontSize {
                specified: px as f32,
                absolute: !font_relative(u) || parent.absolute,
                keyword: 0,
            }
        }
        _ => return None,
    };
    // Отрицательный размер не применяется (`FontBuilder::SetSize`), слишком большой — граница.
    (size.specified >= 0.0).then_some(FontSize {
        specified: size.specified.min(MAX_FONT_SIZE),
        ..size
    })
}

/// Вычисленный размер шрифта из заданного (`GetComputedSizeFromSpecifiedSize`, масштаб 1):
/// нулевой — без минимумов; затем жёсткий минимум, «умный» — для неабсолютных, верхняя граница.
pub(crate) fn computed_font_size(size: FontSize, settings: &FontSettings) -> f64 {
    let mut s = size.specified;
    if s.abs() < f32::EPSILON {
        return 0.0;
    }
    if s < settings.minimum_font_size as f32 {
        s = settings.minimum_font_size as f32;
    }
    if s < settings.minimum_logical_font_size as f32 && !size.absolute {
        s = settings.minimum_logical_font_size as f32;
    }
    f64::from(s.min(MAX_FONT_SIZE))
}

/// Начальный заданный размер (`medium`) при шрифте по умолчанию из среды.
pub(crate) fn initial_font_size(media: &Media, settings: &FontSettings) -> FontSize {
    FontSize {
        specified: keyword_size(3, media.default_font_size, settings),
        absolute: false,
        keyword: 4,
    }
}

/// Значение `font-size` в стиле: вычисленный размер в `px`.
pub(crate) fn font_value(size: FontSize, settings: &FontSettings) -> Value {
    px(computed_font_size(size, settings))
}

/// `Length::SubtractFromOneHundredPercent` для смещения позиции градиента (`ResolvePosition`):
/// `100% - v`. `None` — значение не сводится к «px + %».
fn from_hundred_percent(v: &Value, b: &Bases) -> Option<Value> {
    let pp = match v {
        Value::Numeric(p, Unit::Percent) => return Some(Value::Numeric(100.0 - p, Unit::Percent)),
        Value::Numeric(n, Unit::Length("px")) => PixelsAndPercent {
            pixels: *n as f32,
            percent: 0.0,
            has_explicit_pixels: true,
            has_explicit_percent: false,
        },
        Value::Math(m) => pixels_and_percent(m, b)?,
        _ => return None,
    };
    Some(Value::Unparsed(
        PixelsAndPercent {
            pixels: -pp.pixels,
            percent: 100.0 - pp.percent,
            has_explicit_pixels: true,
            has_explicit_percent: true,
        }
        .css_text(),
    ))
}

/// Вычисленная позиция `at <x> <y>` градиента (`ResolvePosition`/`ComputedPositionOrigin`):
/// `left`/`top` — `0%`, `center` — `50%`, `right`/`bottom` — `100%`, `right 10px` —
/// `calc(100% - 10px)`.
pub(crate) fn gradient_position(v: &Value, b: &Bases) -> Value {
    let pct = |p: f64| Value::Numeric(p, Unit::Percent);
    match v {
        Value::Ident(ValueId::Center) => pct(50.0),
        Value::Ident(ValueId::Left | ValueId::Top) => pct(0.0),
        Value::Ident(ValueId::Right | ValueId::Bottom) => pct(100.0),
        Value::List(_, l) => match l.as_slice() {
            [Value::Ident(ValueId::Left | ValueId::Top), off] => off.clone(),
            [Value::Ident(ValueId::Right | ValueId::Bottom), off] => {
                from_hundred_percent(off, b).unwrap_or_else(|| v.clone())
            }
            _ => v.clone(),
        },
        _ => v.clone(),
    }
}

/// Вычисленный угол градиента (`ResolveAngle`): угол — `deg`, `calc()` угла — `deg`, `calc()`
/// угла с процентом — `deg` при 100% = 360deg.
pub(crate) fn gradient_angle(v: &Value, b: &Bases) -> Value {
    let deg = |d: f64| Value::Numeric(d, Unit::Angle("deg"));
    match v {
        Value::Numeric(n, Unit::Angle(u)) => deg(match *u {
            "rad" => n.to_degrees(),
            "grad" => n * 9.0 / 10.0,
            "turn" => n * 360.0,
            _ => *n,
        }),
        Value::Math(m) => match m.category() {
            CalcCategory::Angle => evaluate(m, b, None).map_or_else(|| v.clone(), deg),
            CalcCategory::PercentAngle => {
                evaluate(m, b, Some(360.0)).map_or_else(|| v.clone(), |d| deg(f64::from(d as f32)))
            }
            _ => v.clone(),
        },
        _ => v.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEDIA: Media = Media {
        viewport_width: 800.0,
        viewport_height: 600.0,
        default_font_size: 16.0,
    };

    fn bases(font: f64, root_font: f64) -> Bases<'static> {
        Bases {
            font,
            root_font,
            vw: MEDIA.viewport_width,
            vh: MEDIA.viewport_height,
            units: FontUnits::default(),
            root_units: FontUnits::default(),
            lh: LineBase::Unknown,
            root_lh: LineBase::Unknown,
            containers: ContainerUnits::new(&|_| None, false),
        }
    }

    fn len(n: f64, u: &'static str) -> Value {
        Value::Numeric(n, Unit::Length(u))
    }

    const NO_MIN: FontSettings = FontSettings {
        minimum_font_size: 0,
        minimum_logical_font_size: 0,
        default_fixed_font_size: 0,
    };

    /// Вычисленный `font-size` в `px` при родителе `parent` (заданный размер и признак
    /// `absolute`), корне 10 px и настройках `fonts`.
    fn fs(v: &Value, parent: FontSize, media: &Media, fonts: &FontSettings) -> (f64, bool) {
        let b = bases(f64::from(parent.specified), 10.0);
        let size = font_size(v, parent, &b, media, fonts, false).expect("вычисляется");
        (computed_font_size(size, fonts), size.absolute)
    }

    const PARENT: FontSize = FontSize {
        specified: 20.0,
        absolute: false,
        keyword: 0,
    };

    /// `font-size`: `em`, `ex`, `ch` и проценты — от заданного размера родителя, `rem` — от
    /// корня, ключевые слова — от шрифта по умолчанию (таблица и коэффициенты), признак
    /// `absolute` — по `ConvertFontSize`.
    #[test]
    fn font_size_relative_to_parent_and_root() {
        let f = |v: Value| fs(&v, PARENT, &MEDIA, &NO_MIN);
        let id = Value::Ident;
        assert_eq!(f(len(1.5, "em")), (30.0, false));
        assert_eq!(f(Value::Numeric(50.0, Unit::Percent)), (10.0, false));
        assert_eq!(f(len(2.0, "rem")), (20.0, true));
        assert_eq!(f(len(12.0, "pt")), (16.0, true));
        assert_eq!(f(len(10.0, "vw")), (80.0, true));
        // Приближение до метрик шрифта: `ex` и `ch` — половина `em` родителя.
        assert_eq!(f(len(2.0, "ex")), (20.0, false));
        assert_eq!(f(len(1.0, "ch")), (10.0, false));
        assert_eq!(f(id(ValueId::Medium)), (16.0, false));
        assert_eq!(f(id(ValueId::Larger)), (24.0, false));
        assert_eq!(f(id(ValueId::Smaller)).0, float(20.0 / 1.2));
        assert_eq!(f(id(ValueId::XxSmall)), (9.0, false));
        assert_eq!(f(id(ValueId::Large)), (18.0, false));
        assert_eq!(f(id(ValueId::XxxLarge)), (48.0, false));
        assert_eq!(f(id(ValueId::WebkitXxxLarge)), (48.0, false));
        assert_eq!(f(id(ValueId::Math)), (20.0, false));
        // От абсолютного родителя проценты и `em` тоже абсолютны.
        let abs = FontSize {
            absolute: true,
            ..PARENT
        };
        assert!(fs(&len(1.0, "em"), abs, &MEDIA, &NO_MIN).1);
        assert!(fs(&Value::Numeric(10.0, Unit::Percent), abs, &MEDIA, &NO_MIN).1);
        // Вне таблицы (20 px) — коэффициенты.
        let big = Media {
            default_font_size: 20.0,
            ..MEDIA
        };
        assert_eq!(
            fs(&id(ValueId::Small), PARENT, &big, &NO_MIN).0,
            f64::from(20.0f32 * 0.89f32)
        );
        assert_eq!(fs(&id(ValueId::XLarge), PARENT, &big, &NO_MIN).0, 30.0);
        // Слишком большой размер — граница 10000 px.
        assert_eq!(f(len(20000.0, "px")).0, 10000.0);
    }

    /// Минимальный размер шрифта: жёсткий — для любого ненулевого, «умный» — только для
    /// неабсолютных; нулевой размер без минимумов; «умный» минимум — нижняя граница ключевых
    /// слов вне таблицы.
    #[test]
    fn minimum_font_sizes() {
        let fonts = FontSettings {
            minimum_font_size: 4,
            minimum_logical_font_size: 6,
            ..NO_MIN
        };
        let f = |v: Value, parent: FontSize| fs(&v, parent, &MEDIA, &fonts).0;
        assert_eq!(f(len(2.0, "px"), PARENT), 4.0);
        assert_eq!(f(len(5.0, "px"), PARENT), 5.0);
        assert_eq!(f(len(0.0, "px"), PARENT), 0.0);
        assert_eq!(f(len(0.25, "em"), PARENT), 6.0);
        assert_eq!(f(Value::Numeric(10.0, Unit::Percent), PARENT), 6.0);
        let abs = FontSize {
            absolute: true,
            ..PARENT
        };
        assert_eq!(f(len(0.25, "em"), abs), 5.0);
        let tiny = Media {
            default_font_size: 5.0,
            ..MEDIA
        };
        assert_eq!(
            fs(&Value::Ident(ValueId::XxSmall), PARENT, &tiny, &fonts).0,
            6.0
        );
        // Без «умного» минимума нижняя граница слов — 1 px.
        let low = Media {
            default_font_size: 1.0,
            ..MEDIA
        };
        assert_eq!(
            fs(&Value::Ident(ValueId::XxSmall), PARENT, &low, &NO_MIN).0,
            1.0
        );
    }

    fn abs(v: &Value, b: &Bases) -> Value {
        absolutize(
            v,
            b,
            &mut Mixed {
                fold: false,
                found: false,
            },
        )
    }

    #[test]
    fn units_inside_lists_and_functions() {
        let b = bases(10.0, 16.0);
        let v = Value::List(
            css::Sep::Space,
            vec![
                len(1.0, "em"),
                len(1.0, "ex"),
                len(1.0, "rch"),
                len(1.0, "lh"),
            ],
        );
        assert_eq!(
            abs(&v, &b),
            Value::List(
                css::Sep::Space,
                vec![px(10.0), px(5.0), px(8.0), len(1.0, "lh")]
            )
        );
        // `float`: 1.1em при 16px — 17.6 с точностью `float`.
        assert_eq!(abs(&len(1.1, "em"), &bases(16.0, 16.0)), px(17.6f32 as f64));
        assert_eq!(abs(&len(1.0, "vmin"), &b), px(6.0));
    }
}
