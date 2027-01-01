//! Замер текста поверх `untra-gfx` (ADR 003). Округления — Blink 157:
//! `ShapeResult::SnappedWidth` = `LayoutUnit::FromFloatCeil(width)`
//! (`third_party/blink/renderer/platform/fonts/shaping/shape_result.h`); метрики —
//! `SimpleFontData::GetFontMetrics` (`FixedAscent`/`FixedDescent`/`LineSpacing`,
//! `platform/fonts/font_metrics.h`), целые px после `AscentDescentWithHacks` в `gfx`.
//! Нет шрифта ни одного семейства списка — запасной `fonts.defaults.standard` профиля
//! (`-webkit-standard`, как Blink берёт стандартный шрифт настроек); нет и его — последний
//! запасной (`gfx::Fonts::last_resort`, `FontCache::GetLastResortFallbackFont`); ширина 0 и
//! нулевые метрики — только если в профиле нет ни одного доступного семейства. Выбор шрифта
//! по символам и грани документа — `font_select.rs`.

use std::ops::Range;

use untra_css::{PropertyId, Unit, Value, ValueId};
use untra_gfx::{Fonts, Spacing};
use untra_profile::types::Fonts as ProfileFonts;
use untra_profile::types::Locale;
use untra_style::ComputedStyle;

use crate::font_select::{FontList, FontSelector, NoFontFaces, pass_width};
use crate::{FontMetrics, LayoutUnit, TextMeasure};

/// `TextMeasure` по шрифтам профиля.
pub struct GfxText {
    fonts: Fonts,
}

impl GfxText {
    /// `None`, если Skia не создала shaper.
    pub fn new(settings: &ProfileFonts) -> Option<GfxText> {
        Some(GfxText {
            fonts: Fonts::new(settings)?,
        })
    }

    /// Подбор семейств как Blink на Windows (для профиля Windows; `gfx::Fonts::windows_rules`).
    pub fn windows_rules(mut self, on: bool) -> GfxText {
        self.fonts = self.fonts.windows_rules(on);
        self
    }

    /// Языки профиля для Han запасного шрифта (`gfx::Fonts::han_locales`): `locale.languages`, `locale.ui`.
    pub fn han_locales(mut self, locale: Option<&Locale>) -> GfxText {
        if let Some(l) = locale {
            self.fonts = self.fonts.han_locales(&l.languages, &l.ui);
        }
        self
    }

    /// Набор шрифтов профиля: из него [`FontSelector`] строит шрифты граней документа.
    pub fn fonts(&self) -> &Fonts {
        &self.fonts
    }

    /// Замер с шрифтами документа (`@font-face`) поверх шрифтов профиля.
    pub fn with_selector<'a>(&'a self, selector: &'a dyn FontSelector) -> DocumentText<'a> {
        DocumentText { text: self, selector, zoom: 1.0 }
    }

    /// Первичный шрифт `style` (метрики строки): первое найденное семейство `font-family`, затем
    /// `-webkit-standard`, затем последний запасной шрифт. `None` — в профиле нет ни одного
    /// доступного семейства.
    pub fn font(&self, style: &ComputedStyle) -> Option<untra_gfx::Font<'_>> {
        FontList::new(&self.fonts, &NoFontFaces, style).primary()
    }

    /// Отрезки `text` по шрифтам, которыми они замеряются (и должны рисоваться): диапазоны байт
    /// по возрастанию, без пропусков; пусто — шрифта нет.
    pub fn runs(&self, text: &str, style: &ComputedStyle) -> Vec<(Range<usize>, untra_gfx::Font<'_>)> {
        FontList::new(&self.fonts, &NoFontFaces, style).runs(text)
    }
}

/// `TextMeasure` с шрифтами документа: [`GfxText::with_selector`].
pub struct DocumentText<'a> {
    text: &'a GfxText,
    selector: &'a dyn FontSelector,
    zoom: f32,
}

impl<'a> DocumentText<'a> {
    /// Замер при `LayoutZoomFactor` — `zoom`: метрики строки целые в пикселях раскладки.
    pub fn zoomed(self, zoom: f32) -> DocumentText<'a> {
        DocumentText { zoom, ..self }
    }

    /// Первичный шрифт `style` с учётом граней документа (грузящаяся грань пропускается —
    /// метрики запасного шрифта).
    pub fn font(&self, style: &ComputedStyle) -> Option<untra_gfx::Font<'a>> {
        FontList::new(&self.text.fonts, self.selector, style).primary()
    }

    /// Как [`GfxText::runs`], с гранями документа.
    pub fn runs(&self, text: &str, style: &ComputedStyle) -> Vec<(Range<usize>, untra_gfx::Font<'a>)> {
        FontList::new(&self.text.fonts, self.selector, style).runs(text)
    }
}

pub(crate) fn families(style: &ComputedStyle) -> Vec<String> {
    fn one(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::FamilyName(s) | Value::String(s) | Value::CustomIdent(s) => out.push(s.clone()),
            Value::Ident(id) => out.push(id.name().to_string()),
            Value::List(_, l) => l.iter().for_each(|v| one(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Some(v) = style.get(PropertyId::FontFamily) {
        one(v, &mut out);
    }
    out
}

/// Целые пиксели раскладки (`LayoutZoomFactor` — `zoom`) в CSS px.
fn font_metrics(f: &untra_gfx::Font<'_>, zoom: f32) -> FontMetrics {
    let m = f.metrics_at(zoom);
    FontMetrics {
        ascent: LayoutUnit::from_f32_round(m.ascent / zoom),
        descent: LayoutUnit::from_f32_round(m.descent / zoom),
        line_spacing: LayoutUnit::from_f32_round(m.line_spacing as f32 / zoom),
    }
}

/// Длина `letter-spacing` или `word-spacing` в px: процент и `calc()` — от вычисленного размера
/// шрифта (`FontDescription::UpdateFromLength`, font_description.cc:205-229), `normal` — 0.
fn spacing_px(style: &ComputedStyle, prop: PropertyId) -> f32 {
    let size = || f64::from(crate::convert::font_size(style));
    match style.get(prop) {
        Some(Value::Numeric(n, Unit::Length("px"))) => *n as f32,
        Some(Value::Numeric(n, Unit::Percent)) => (size() * n / 100.0) as f32,
        Some(Value::Math(m)) => m.evaluate(&|_, _| None, Some(size())).unwrap_or(0.0) as f32,
        _ => 0.0,
    }
}

/// `letter-spacing` и `word-spacing` вычисленного стиля в px.
pub(crate) fn spacings(style: &ComputedStyle) -> (f32, f32) {
    (spacing_px(style, PropertyId::LetterSpacing), spacing_px(style, PropertyId::WordSpacing))
}

/// Копия стиля с нулевыми интервалами; `None` — интервалов у стиля нет.
pub(crate) fn without_spacing(style: &ComputedStyle) -> Option<ComputedStyle> {
    if spacings(style) == (0.0, 0.0) {
        return None;
    }
    let mut plain = style.clone();
    for p in [PropertyId::LetterSpacing, PropertyId::WordSpacing] {
        plain.set(p, Value::Numeric(0.0, Unit::Length("px")));
    }
    Some(plain)
}

/// Интервалы стиля для замера и отрисовки: одни и те же в раскладке, снимке и геометрии текста.
pub fn text_spacing(style: &ComputedStyle) -> Spacing {
    let (letter, word) = spacings(style);
    Spacing::new(letter, word)
}

/// `text-indent` вычисленного стиля; нулевого отступа нет (`Length::IsZero`).
#[derive(Clone, Copy)]
pub(crate) struct TextIndent<'a> {
    length: &'a Value,
    hanging: bool,
    each_line: bool,
}

impl<'a> TextIndent<'a> {
    /// Значение — длина или список через пробел «длина `hanging`? `each-line`?» (Blink
    /// `TextIndent::ParseSingleValue`, `ApplyValue`, longhands_custom.cc:10142, :10213).
    pub(crate) fn of(style: &'a ComputedStyle) -> Option<TextIndent<'a>> {
        let v = style.get(PropertyId::TextIndent)?;
        let (length, flags) = match v {
            Value::List(_, l) => l.split_first()?,
            v => (v, &[][..]),
        };
        if matches!(length, Value::Numeric(n, _) if *n == 0.0) {
            return None;
        }
        let has = |k| flags.iter().any(|v| matches!(v, Value::Ident(i) if *i == k));
        Some(TextIndent { length, hanging: has(ValueId::Hanging), each_line: has(ValueId::EachLine) })
    }

    /// Отступ строки (`ShouldApplyTextIndent`, line_breaker.cc:45): `first` — первая
    /// форматированная, `after_break` — после принудительного разрыва; `basis` — доступная ширина,
    /// при min/max-content — 0 (:855). Значение — `MinimumValueForLength`.
    pub(crate) fn line(&self, first: bool, after_break: bool, basis: LayoutUnit) -> LayoutUnit {
        if (first || after_break && self.each_line) == self.hanging {
            return LayoutUnit::ZERO;
        }
        match self.length {
            Value::Numeric(n, Unit::Length("px")) => LayoutUnit::from_f32(*n as f32),
            Value::Numeric(n, Unit::Percent) => LayoutUnit::from_f32(basis.to_f32() * *n as f32 / 100.0),
            Value::Math(m) => m
                .evaluate(&|_, _| None, Some(f64::from(basis.to_f32())))
                .map_or(LayoutUnit::ZERO, |v| LayoutUnit::from_f32(v as f32)),
            _ => LayoutUnit::ZERO,
        }
    }
}

/// `text-indent` строки блока со стилем `style`: `first` — первая строка, `after_break` — после
/// принудительного разрыва, `basis` — доступная ширина. Сдвигает начало только строки LTR.
pub fn text_indent(style: &ComputedStyle, first: bool, after_break: bool, basis: LayoutUnit) -> LayoutUnit {
    TextIndent::of(style).map_or(LayoutUnit::ZERO, |i| i.line(first, after_break, basis))
}

/// Шаг табуляции отрезка (Blink `Font::TabWidthInternal`, font.cc:303).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum TabStop {
    /// Позиций табуляции нет (`tab-size: 0`): ширина — `letter-spacing`.
    Fixed(f32),
    /// Позиции через `step` от начала строки; до ближайшей меньше `min` — до следующей.
    Every { step: f32, min: f32 },
}

impl TabStop {
    /// `tab-size` стиля `style` при шрифте `font` (`InlineNode::FontForTab`: шрифт корня строчного
    /// контекста) и ширине его пробела `space`: число — пробелов с интервалами, длина — сама
    /// (`TabSize::GetPixelSize`, tab_size.h:23).
    pub(crate) fn new(style: &ComputedStyle, font: &ComputedStyle, space: f32) -> TabStop {
        let (letter, word) = spacings(font);
        let per = space + letter + word;
        let step = match style.get(PropertyId::TabSize) {
            Some(Value::Numeric(n, Unit::Length("px"))) => *n as f32,
            Some(Value::Numeric(n, _)) => *n as f32 * per,
            Some(Value::Math(m)) => m.evaluate(&|_, _| None, None).unwrap_or(0.0) as f32,
            _ => 8.0 * per,
        };
        if step == 0.0 { TabStop::Fixed(letter) } else { TabStop::Every { step, min: space / 2.0 } }
    }

    /// Вторая и следующие табуляции подряд — ровно шаг (`CreateForTabulationCharacters`,
    /// shape_result.cc:1975).
    pub(crate) fn following(self) -> TabStop {
        match self {
            TabStop::Every { step, .. } => TabStop::Every { step, min: 0.0 },
            t => t,
        }
    }

    /// Ширина табуляции с позиции `x` (`Font::TabWidth`, font.cc:319).
    pub(crate) fn width(self, x: LayoutUnit) -> LayoutUnit {
        let w = match self {
            TabStop::Fixed(w) => w,
            TabStop::Every { step, min } => {
                let at = x.to_f32() % step;
                let d = step - if at < 0.0 { at + step } else { at };
                if d < min { d + step } else { d }
            }
        };
        LayoutUnit::from_f32_ceil(w).clamp_negative_to_zero()
    }
}

impl DocumentText<'_> {
    /// Сумма ширин отрезков по шрифтам; за проход раскладки — один замер на текст, шрифт стиля и
    /// интервалы ([`pass_width`]).
    fn spaced(&self, text: &str, style: &ComputedStyle, spacing: Spacing) -> f32 {
        pass_width(&self.text.fonts, self.selector, style, spacing, text, || {
            self.runs(text, style).iter().map(|(r, f)| f.width_spaced(&text[r.clone()], spacing)).sum()
        })
    }
}

impl TextMeasure for DocumentText<'_> {
    /// Сумма ширин отрезков по шрифтам (`ShapeResult` из прогонов разных шрифтов), вверх до 1/64.
    fn width(&self, text: &str, style: &ComputedStyle) -> LayoutUnit {
        LayoutUnit::from_f32_ceil(self.text_width(text, style))
    }

    fn text_width(&self, text: &str, style: &ComputedStyle) -> f32 {
        self.spaced(text, style, text_spacing(style))
    }

    fn plain_width(&self, text: &str, style: &ComputedStyle) -> f32 {
        self.spaced(text, style, Spacing::default())
    }

    fn metrics(&self, style: &ComputedStyle) -> FontMetrics {
        self.font(style).map(|f| font_metrics(&f, self.zoom)).unwrap_or_default()
    }

    fn layout_zoom(&self) -> f32 {
        self.zoom
    }

    fn used_fonts(&self, text: &str, style: &ComputedStyle) -> Vec<FontMetrics> {
        let mut v: Vec<FontMetrics> = Vec::new();
        for (_, f) in self.runs(text, style) {
            let m = font_metrics(&f, self.zoom);
            if !v.contains(&m) {
                v.push(m);
            }
        }
        v
    }

    fn x_height(&self, style: &ComputedStyle) -> Option<f32> {
        self.font(style).map(|f| f.x_height())
    }

    fn em_ascent(&self, style: &ComputedStyle) -> Option<f32> {
        self.font(style)?.em_ascent()
    }
}

impl TextMeasure for GfxText {
    fn width(&self, text: &str, style: &ComputedStyle) -> LayoutUnit {
        self.with_selector(&NoFontFaces).width(text, style)
    }

    fn text_width(&self, text: &str, style: &ComputedStyle) -> f32 {
        self.with_selector(&NoFontFaces).text_width(text, style)
    }

    fn plain_width(&self, text: &str, style: &ComputedStyle) -> f32 {
        self.with_selector(&NoFontFaces).plain_width(text, style)
    }

    fn metrics(&self, style: &ComputedStyle) -> FontMetrics {
        self.with_selector(&NoFontFaces).metrics(style)
    }

    fn x_height(&self, style: &ComputedStyle) -> Option<f32> {
        self.with_selector(&NoFontFaces).x_height(style)
    }

    fn em_ascent(&self, style: &ComputedStyle) -> Option<f32> {
        self.with_selector(&NoFontFaces).em_ascent(style)
    }

    fn used_fonts(&self, text: &str, style: &ComputedStyle) -> Vec<FontMetrics> {
        self.with_selector(&NoFontFaces).used_fonts(text, style)
    }
}
