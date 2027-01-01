//! Текст canvas 2D: `TextMetrics` (`core/html/canvas/text_metrics.cc`), базовые линии шрифта
//! (`SimpleFontData`, `OpenTypeBaselineMetrics`) и сегментация на слова (`PlainTextNode`) Blink 157.
//! См. `SPEC.md`, раздел «Текст canvas 2D».

use crate::Font;
use std::ops::Range;
use skia_safe::{
    self as sk, GlyphId, Point,
    shaper::run_handler::{Buffer, RunHandler, RunInfo},
};

/// `CanvasTextAlign`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    #[default]
    Start,
    End,
    Left,
    Right,
    Center,
}

/// `CanvasTextBaseline`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextBaseline {
    Top,
    Hanging,
    Middle,
    #[default]
    Alphabetic,
    Ideographic,
    Bottom,
}

/// Состояние текста контекста: `textAlign`, `textBaseline`, `direction` (уже разрешённое:
/// `inherit` — по стилю холста, это делает вызывающий).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextLayout {
    pub align: TextAlign,
    pub baseline: TextBaseline,
    pub rtl: bool,
}

/// Метрики первичного шрифта canvas (`SimpleFontData` с `subpixel_ascent_descent`, как у шрифта
/// `CanvasRenderingContext2DState`), px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CanvasFontMetrics {
    /// `FontMetrics::FloatAscent/FloatDescent`: округлённые (`AscentDescentWithHacks`), у мелких
    /// шрифтов (`-fAscent < 3` или `-fAscent + fDescent < 2`) — без округления.
    pub ascent: f32,
    pub descent: f32,
    /// `SimpleFontData::NormalizedTypoAscentAndDescent`: OS/2 `sTypoAscender:sTypoDescender`,
    /// приведённые к 1em, в `LayoutUnit` (1/64 px); `em_ascent + em_descent` — em-высота.
    pub em_ascent: f32,
    pub em_descent: f32,
    /// Таблица `BASE` (`hb_ot_layout_get_baseline`, скрипт и язык по умолчанию): `romn`, `hang`,
    /// `ideo`; `None` — нет значения (тогда — запасные формулы `TextMetrics`).
    pub alphabetic: Option<f32>,
    pub hanging: Option<f32>,
    pub ideographic: Option<f32>,
}

/// `TextMetrics` (все поля — как их отдаёт `measureText`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TextMetrics {
    pub width: f64,
    pub actual_bounding_box_left: f64,
    pub actual_bounding_box_right: f64,
    pub font_bounding_box_ascent: f64,
    pub font_bounding_box_descent: f64,
    pub actual_bounding_box_ascent: f64,
    pub actual_bounding_box_descent: f64,
    pub em_height_ascent: f64,
    pub em_height_descent: f64,
    pub hanging_baseline: f64,
    pub alphabetic_baseline: f64,
    pub ideographic_baseline: f64,
}

/// `kHangingAsPercentOfAscent`.
const HANGING_PERCENT: f32 = 80.0;

/// `gfx::RectF` с семантикой `Union` Chromium: пустой (нулевая ширина или высота) заменяется
/// другим, даже пустым; пустой другой не меняет непустой.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct RectF {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl RectF {
    fn is_empty(&self) -> bool {
        self.w == 0.0 || self.h == 0.0
    }
    fn right(&self) -> f32 {
        self.x + self.w
    }
    fn bottom(&self) -> f32 {
        self.y + self.h
    }
    fn union(&mut self, r: RectF) {
        if self.is_empty() {
            *self = r;
            return;
        }
        if r.is_empty() {
            return;
        }
        let (x, y) = (self.x.min(r.x), self.y.min(r.y));
        let (rx, by) = (self.right().max(r.right()), self.bottom().max(r.bottom()));
        *self = RectF { x, y, w: (rx - x).max(0.0), h: (by - y).max(0.0) };
    }
}

/// Прогон формирования одного слова: шрифт прогона, глифы, перо (от начала прогона) и смещения.
pub(crate) struct ShapedRun {
    pub(crate) font: sk::Font,
    pub(crate) advance: f32,
    pub(crate) glyphs: Vec<GlyphId>,
    pub(crate) pen: Vec<Point>,
    pub(crate) offsets: Vec<Point>,
    /// [`Font::fontations_run`]: модель DirectWrite к прогону не применяется.
    pub(crate) fontations: bool,
}

/// Слово (`PlainTextItem`): начало по x и прогоны.
pub(crate) struct ShapedItem {
    pub(crate) x: f32,
    pub(crate) runs: Vec<ShapedRun>,
}

/// Текст canvas, сформированный по словам (`PlainTextNode::SegmentText` + `Shape`).
pub(crate) struct ShapedText {
    pub(crate) width: f32,
    pub(crate) items: Vec<ShapedItem>,
    /// Профиль Windows: границы глифов по x — текстура DirectWrite (`dwmask::texture_x_bounds`).
    pub(crate) dw: bool,
}

#[derive(Default)]
struct Collect {
    runs: Vec<ShapedRun>,
}

impl RunHandler for Collect {
    fn begin_line(&mut self) {}
    fn run_info(&mut self, _: &RunInfo) {}
    fn commit_run_info(&mut self) {}
    fn run_buffer(&mut self, info: &RunInfo) -> Buffer<'_> {
        let n = info.glyph_count;
        self.runs.push(ShapedRun {
            font: info.font.clone(),
            advance: info.advance.x,
            glyphs: vec![0; n],
            pen: vec![Point::default(); n],
            offsets: vec![Point::default(); n],
            fontations: false,
        });
        let r = self.runs.last_mut().expect("только что добавлен");
        Buffer {
            glyphs: &mut r.glyphs,
            positions: &mut r.pen,
            offsets: Some(&mut r.offsets),
            clusters: None,
            point: Point::default(),
        }
    }
    fn commit_run_buffer(&mut self, _: &RunInfo) {}
    fn commit_line(&mut self) {}
}

/// `PlainTextNode::NormalizeSpacesAndMaybeBidi` для canvas: пробельные U+0009..U+000D -> пробел,
/// `TreatAsSpace` (кроме NBSP) -> пробел, `TreatAsZeroWidthSpaceInComplexScriptLegacy` -> ZWS.
/// Второе значение — строка 16-битная (`!Is8Bit()`): есть символ вне Latin-1 или была замена
/// (буфер замены в Blink 16-битный).
fn normalize(text: &str) -> (Vec<char>, bool) {
    let mut wide = false;
    let out = text
        .chars()
        .map(|c| {
            let n = match c {
                '\u{9}'..='\u{D}' | ' ' => ' ',
                '\u{AD}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{FEFF}'
                | '\u{FFFC}' => '\u{200B}',
                _ => c,
            };
            wide |= n != c || u32::from(c) > 0xFF;
            n
        })
        .collect();
    (out, wide)
}

/// `Character::MaybeBidiRtl`.
fn maybe_bidi_rtl(c: char) -> bool {
    let c = u32::from(c);
    c >= 0x590
        && c != 0x200B
        && !(0x2010..=0x2029).contains(&c)
        && !(0x206A..=0xD7FF).contains(&c)
        && !(0xFF00..=0xFFFF).contains(&c)
        && !(0x1AFF0..=0x1B16F).contains(&c)
        && !(0x20000..=0x323AF).contains(&c)
}

/// `BidiParagraph::SetParagraph` + `GetVisualRuns` по исходному тексту: логические прогоны ICU
/// (`ubidi_setPara` с уровнем абзаца по `rtl`) в порядке `ubidi_reorderVisual`; границы — в
/// символах, флаг — прогон справа налево. `None` — двунаправленность не нужна (абзац слева
/// направо и все уровни чётные: `IsUnidirectional() && IsLtr()`) или ICU недоступна.
fn visual_runs(text: &str, rtl: bool) -> Option<Vec<(usize, usize, bool)>> {
    use skia_safe::shaper::RunIterator;
    if text.is_empty() {
        return None;
    }
    let mut it = sk::Shaper::new_icu_bidi_run_iterator(text, u8::from(rtl))?;
    let mut runs = Vec::new();
    let (mut byte, mut ch) = (0, 0);
    while !it.at_end() {
        it.consume();
        let end = it.end_of_current_run();
        let n = text.get(byte..end)?.chars().count();
        runs.push((ch, ch + n, it.current_level()));
        (byte, ch) = (end, ch + n);
    }
    if !rtl && runs.iter().all(|r| r.2 % 2 == 0) {
        return None;
    }
    let levels: Vec<u8> = runs.iter().map(|r| r.2).collect();
    Some(reorder_visual(&levels).into_iter().map(|i| (runs[i].0, runs[i].1, runs[i].2 % 2 == 1)).collect())
}

/// `ubidi_reorderVisual` (UAX #9, L2): от наибольшего уровня до наименьшего нечётного каждая
/// наибольшая подпоследовательность с уровнем не ниже текущего разворачивается.
fn reorder_visual(levels: &[u8]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..levels.len()).collect();
    let Some(&max) = levels.iter().max() else { return order };
    let min_odd = levels.iter().copied().min().unwrap_or(0) | 1;
    let mut level = max;
    while level >= min_odd {
        let mut i = 0;
        while i < order.len() {
            if levels[order[i]] >= level {
                let mut j = i;
                while j < order.len() && levels[order[j]] >= level {
                    j += 1;
                }
                order[i..j].reverse();
                i = j;
            } else {
                i += 1;
            }
        }
        level -= 1;
    }
    order
}

/// `IsWordDelimiter<split_by_zws>`.
fn is_delimiter(c: char, zws: bool) -> bool {
    c == ' ' || c == '\t' || (zws && c == '\u{200B}')
}

/// `NextWordEndIndex` (без отдельной разбивки CJK по символам — см. долги SPEC).
fn next_word_end(t: &[char], start: usize, wide: bool) -> usize {
    if start + 1 == t.len() || is_delimiter(t[start], true) {
        return start + 1;
    }
    let zws = wide;
    (start + 1..t.len()).find(|&i| is_delimiter(t[i], zws)).unwrap_or(t.len())
}

impl Font<'_> {
    fn size_is_zero(&self) -> bool {
        self.font.size() == 0.0
    }

    /// Средняя и наибольшая ширина знака (`SimpleFontData::PlatformInit`, `simple_font_data.cc:
    /// 180-213`) по ОС профиля. Linux: наибольшая — `round(fXMax - fXMin)` (`head`), средняя —
    /// `fAvgCharWidth` (OS/2), при нуле — ширина глифа `x`, нет глифа — высота x. Windows: средняя —
    /// ширина глифа `x` (нет глифа — высота x; DirectWrite-Skia `fAvgCharWidth` не отдаёт), наибольшая — `round(fMaxCharWidth)`, при `< 1` — `ascent * 2`. Нулевой
    /// размер — `(0, 0)` (`font_metrics_.Reset()`).
    pub fn char_widths(&self, os: untra_profile::types::OsFamily) -> (f32, f32) {
        use untra_profile::types::OsFamily;
        if self.size_is_zero() {
            return (0.0, 0.0);
        }
        let m = self.font.metrics().1;
        let ascent = self.ascent_descent(false).0;
        let x_glyph = || {
            (self.font.typeface().unichar_to_glyph('x' as i32) != 0).then(|| self.width("x"))
        };
        let glyph_or_x_height = || x_glyph().unwrap_or_else(|| self.x_height());
        let os2_avg = || if m.avg_char_width != 0.0 { m.avg_char_width } else { glyph_or_x_height() };
        match os {
            OsFamily::Linux => (os2_avg(), (m.x_max - m.x_min + 0.5).floor()),
            OsFamily::Windows => {
                let max = (m.max_char_width + 0.5).floor();
                (glyph_or_x_height(), if max < 1.0 { ascent * 2.0 } else { max })
            }
        }
    }

    /// Метрики первичного шрифта для canvas (см. [`CanvasFontMetrics`]).
    pub fn canvas_metrics(&self) -> CanvasFontMetrics {
        if self.size_is_zero() {
            // `SimpleFontData::PlatformInit`: нулевой размер — нулевые метрики.
            return CanvasFontMetrics {
                ascent: 0.0,
                descent: 0.0,
                em_ascent: 0.0,
                em_descent: 0.0,
                alphabetic: None,
                hanging: None,
                ideographic: None,
            };
        }
        let (ascent, descent) = self.ascent_descent(true);
        let (em_ascent, em_descent) = self.normalized_typo(ascent, descent);
        CanvasFontMetrics {
            ascent,
            descent,
            em_ascent,
            em_descent,
            alphabetic: self.base_baseline(*b"romn"),
            hanging: self.base_baseline(*b"hang"),
            ideographic: self.base_baseline(*b"ideo"),
        }
    }

    /// `SimpleFontData::ComputeNormalizedTypoAscentAndDescent`: OS/2 со смещения 68, иначе
    /// ascent/descent шрифта; `(0, 0)`, если высота не положительна.
    fn normalized_typo(&self, ascent: f32, descent: f32) -> (f32, f32) {
        let os2 = self.table(*b"OS/2");
        // `-byteswap(int16)` — уже `int`: -(-32768) = 32768.
        let (ta, td) = match os2.get(68..72) {
            Some(b) => (i32::from(i16::from_be_bytes([b[0], b[1]])), -i32::from(i16::from_be_bytes([b[2], b[3]]))),
            None => (0, 0),
        };
        let size = self.font.size();
        if ta > 0
            && let Some(r) = normalize_em(ta as f32, td as f32, size)
        {
            return r;
        }
        normalize_em(ascent, descent, size).unwrap_or((0.0, 0.0))
    }

    fn table(&self, tag: [u8; 4]) -> Vec<u8> {
        let _t = crate::stages::span(crate::stages::Stage::FontTables);
        let tf = self.font.typeface();
        let tag = u32::from_be_bytes(tag);
        let Some(n) = tf.get_table_size(tag) else { return Vec::new() };
        let mut data = vec![0; n];
        let got = tf.get_table_data(tag, &mut data);
        data.truncate(got);
        data
    }

    /// `OpenTypeBaselineMetrics`: `hb_ot_layout_get_baseline` по горизонтальной оси `BASE`,
    /// скрипт `DFLT`; масштаб шрифта HarfBuzz Blink — `size * 65536` (16.16).
    fn base_baseline(&self, tag: [u8; 4]) -> Option<f32> {
        let base = self.table(*b"BASE");
        let coord = base_coord(&base, u32::from_be_bytes(tag))?;
        let upem = self.font.typeface().units_per_em().filter(|u| (16..=16384).contains(u)).unwrap_or(1000);
        // SkiaScalarToHarfBuzzPosition: ClampTo<int>(size * 65536).
        let scale = (self.font.size() * 65536.0) as i32;
        // hb_font_t: y_mult = y_scale * 0x10000 / upem; em_mult = (v * mult + 32768) >> 16.
        let mult = i64::from(scale) * 0x10000 / i64::from(upem);
        let pos = ((i64::from(coord) * mult + 32768) >> 16) as i32;
        Some(pos as f32 * (1.0 / 65536.0))
    }

    /// `TextMetrics::GetFontBaseline`: сдвиг базовой линии `textBaseline` от алфавитной вниз, px.
    pub fn font_baseline(&self, baseline: TextBaseline) -> f32 {
        font_baseline(&self.canvas_metrics(), baseline)
    }

    /// Формирование текста canvas по словам, как `PlainTextNode` (`SegmentText`, `SegmentWord`,
    /// `Shape`): при `rtl` или символах `MaybeBidiRtl` — прогоны ICU в порядке отображения, слова
    /// прогона справа налево — в обратном порядке; слово формируется в направлении прогона.
    ///
    /// `pieces` — отрезки `text` (байты исходной строки) со своими шрифтами (запасные шрифты,
    /// `HarfBuzzShaper::ShapeSegment`); слово формируется по отрезкам, прогон — шрифт отрезка.
    /// Символы вне отрезков — первичный шрифт.
    pub(crate) fn shape_canvas(&self, text: &str, rtl: bool, pieces: &[(Range<usize>, Font<'_>)]) -> ShapedText {
        let (chars, wide) = normalize(text);
        // Номер отрезка на каждый символ (`normalize` сохраняет число символов).
        let piece_of: Vec<Option<usize>> = text
            .char_indices()
            .map(|(b, _)| pieces.iter().position(|(r, _)| r.contains(&b)))
            .collect();
        let maybe_bidi = text.chars().any(maybe_bidi_rtl);
        let runs = if maybe_bidi || rtl { visual_runs(text, rtl) } else { None };
        let runs = runs.unwrap_or_else(|| vec![(0, chars.len(), false)]);
        let mut words: Vec<(usize, usize, bool)> = Vec::new();
        for (start, end, run_rtl) in runs {
            let at = words.len();
            let mut i = start;
            while i < end {
                let e = start + next_word_end(&chars[start..end], i - start, wide);
                if run_rtl {
                    words.insert(at, (i, e, true));
                } else {
                    words.push((i, e, false));
                }
                i = e;
            }
        }
        let mut items = Vec::with_capacity(words.len());
        let mut x = 0.0f32;
        let mut word = String::new();
        for (start, end, word_rtl) in words {
            // Отрезки слова по шрифту; при направлении справа налево — в порядке отображения.
            let mut segments: Vec<(usize, usize, Option<usize>)> = Vec::new();
            for (i, &piece) in piece_of.iter().enumerate().take(end).skip(start) {
                // Смежные отрезки одного шрифта формируются вместе (`ShapeSegment`: один шрифт на
                // сегмент): ZWJ-цепочка эмодзи, разбитая по символам, остаётся одной лигатурой.
                // Один шрифт — как `SimpleFontData`: `FontPlatformData` включает синтез жирного и
                // наклона; переопределения метрик `@font-face` — тоже свойство шрифта.
                let face = |p: Option<usize>| p.map(|p| &pieces[p].1);
                let same = |a: Option<usize>, b: Option<usize>| match (face(a), face(b)) {
                    (Some(x), Some(y)) => {
                        x.face == y.face
                            && x.family == y.family
                            && x.font.size() == y.font.size()
                            && x.font.is_embolden() == y.font.is_embolden()
                            && x.font.skew_x() == y.font.skew_x()
                            && x.overrides == y.overrides
                    }
                    (x, y) => x.is_none() && y.is_none(),
                };
                match segments.last_mut() {
                    Some(s) if same(s.2, piece) => s.1 = i + 1,
                    _ => segments.push((i, i + 1, piece)),
                }
            }
            if word_rtl {
                segments.reverse();
            }
            let mut c = Collect::default();
            for (s, e, piece) in segments {
                word.clear();
                word.extend(&chars[s..e]);
                let font = piece.map_or(self, |p| &pieces[p].1);
                let from = c.runs.len();
                let _t = crate::stages::span(crate::stages::Stage::Shape);
                self.fonts.shaper.shape(&word, &font.font, !word_rtl, f32::MAX, &mut c);
                for r in &mut c.runs[from..] {
                    r.fontations = font.fontations_run(&r.font);
                }
            }
            let width: f32 = c.runs.iter().map(|r| r.advance).sum();
            items.push(ShapedItem { x, runs: c.runs });
            x += width;
        }
        ShapedText { width: x, items, dw: self.fonts.windows }
    }

    /// Ширина текста как у `fillText` без `maxWidth` (слова слева направо, отрезки `pieces`).
    pub fn canvas_width(&self, text: &str, pieces: &[(Range<usize>, Font<'_>)]) -> f32 {
        self.shape_canvas(text, false, pieces).width
    }

    /// `measureText` (`TextMetrics::Update`).
    pub fn measure_text(&self, text: &str, layout: TextLayout) -> TextMetrics {
        self.measure_text_pieces(text, layout, &[])
    }

    /// `measureText` с запасными шрифтами: `pieces` — отрезки `text` (байты) со своими шрифтами
    /// (`GfxText::runs`); вне отрезков — этот шрифт.
    pub fn measure_text_pieces(&self, text: &str, layout: TextLayout, pieces: &[(Range<usize>, Font<'_>)]) -> TextMetrics {
        let shaped = self.shape_canvas(text, layout.rtl, pieces);
        let gb = shaped.ink_bounds();
        let m = self.canvas_metrics();
        let real_width = f64::from(shaped.width);
        let dx: f32 = match resolve_align(layout) {
            TextAlign::Center => (real_width / 2.0) as f32,
            TextAlign::Right => real_width as f32,
            _ => 0.0,
        };
        let b = font_baseline(&m, layout.baseline);
        TextMetrics {
            width: real_width,
            actual_bounding_box_left: f64::from(-gb.x + dx),
            actual_bounding_box_right: f64::from(gb.right() - dx),
            font_bounding_box_ascent: f64::from(m.ascent - b),
            font_bounding_box_descent: f64::from(m.descent + b),
            actual_bounding_box_ascent: f64::from(-gb.y - b),
            actual_bounding_box_descent: f64::from(gb.bottom() + b),
            em_height_ascent: f64::from(m.em_ascent - b),
            em_height_descent: f64::from(m.em_descent + b),
            hanging_baseline: f64::from(match m.hanging {
                Some(h) => h - b,
                None => m.ascent * HANGING_PERCENT / 100.0 - b,
            }),
            alphabetic_baseline: f64::from(m.alphabetic.map_or(-b, |a| a - b)),
            ideographic_baseline: f64::from(match m.ideographic {
                Some(i) => i - b,
                None => -m.descent - b,
            }),
        }
    }
}

/// `textAlign` с учётом направления: `start`/`end` -> `left`/`right`.
pub(crate) fn resolve_align(l: TextLayout) -> TextAlign {
    match (l.align, l.rtl) {
        (TextAlign::Start, false) | (TextAlign::End, true) => TextAlign::Left,
        (TextAlign::Start, true) | (TextAlign::End, false) => TextAlign::Right,
        (a, _) => a,
    }
}

fn font_baseline(m: &CanvasFontMetrics, baseline: TextBaseline) -> f32 {
    match baseline {
        TextBaseline::Top => m.em_ascent,
        TextBaseline::Hanging => {
            m.hanging.unwrap_or_else(|| (f64::from(m.ascent * HANGING_PERCENT) / 100.0) as f32)
        }
        TextBaseline::Ideographic => m.ideographic.unwrap_or(-m.descent),
        TextBaseline::Bottom => -m.em_descent,
        TextBaseline::Middle => (m.em_ascent - m.em_descent) / 2.0,
        TextBaseline::Alphabetic => m.alphabetic.unwrap_or(0.0),
    }
}

/// `LayoutUnit::FromFloatRound` -> `ToFloat`.
fn layout_unit_round(v: f32) -> i32 {
    // FromRawValueWithClamp(roundf(v * 64)): насыщение i32.
    (v * 64.0).round() as i32
}

/// `SimpleFontData::TrySetNormalizedTypoAscentAndDescent`.
fn normalize_em(ascent: f32, descent: f32, em: f32) -> Option<(f32, f32)> {
    let height = ascent + descent;
    if height <= 0.0 || ascent < 0.0 || ascent > height {
        return None;
    }
    let a = layout_unit_round(ascent * em / height);
    let d = layout_unit_round(em).saturating_sub(a);
    Some((a as f32 / 64.0, d as f32 / 64.0))
}

fn be16(d: &[u8], at: usize) -> Option<u16> {
    d.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn be32(d: &[u8], at: usize) -> Option<u32> {
    d.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Ненулевое смещение `Offset16` от `base`; нулевое — `Null` HarfBuzz (нет данных).
fn offset16(d: &[u8], base: usize, at: usize) -> Option<usize> {
    match be16(d, base + at)? {
        0 => None,
        o => Some(base + usize::from(o)),
    }
}

/// Координата `BASE` (единицы шрифта) для горизонтальной оси, скрипта `DFLT`: `Axis::get_baseline`
/// HarfBuzz (`BaseTagList.bfind`, `BaseScriptList.bsearch`, `BaseValues.baseCoords[index]`).
/// Форматы 1–4 — `coordinate`; поправка устройства формата 3 нулевая (ppem у шрифта HarfBuzz Blink
/// не задан, у нерегулируемых шрифтов нет вариаций).
fn base_coord(d: &[u8], tag: u32) -> Option<i16> {
    let axis = offset16(d, 0, 4)?;
    let tags = offset16(d, axis, 0)?;
    let n = usize::from(be16(d, tags)?);
    let tag_list: Vec<u32> = (0..n).map(|i| be32(d, tags + 2 + 4 * i)).collect::<Option<_>>()?;
    let index = tag_list.binary_search(&tag).ok()?;
    let scripts = offset16(d, axis, 2)?;
    let n = usize::from(be16(d, scripts)?);
    let records: Vec<(u32, usize)> = (0..n)
        .map(|i| Some((be32(d, scripts + 2 + 6 * i)?, scripts + 2 + 6 * i + 4)))
        .collect::<Option<_>>()?;
    let dflt = u32::from_be_bytes(*b"DFLT");
    let at = records.binary_search_by_key(&dflt, |r| r.0).ok()?;
    let script = match be16(d, records[at].1)? {
        0 => return None,
        o => scripts + usize::from(o),
    };
    let values = offset16(d, script, 0)?;
    let count = usize::from(be16(d, values + 2)?);
    if index >= count {
        return None;
    }
    let coord = offset16(d, values, 4 + 2 * index)?;
    match be16(d, coord)? {
        1..=4 => be16(d, coord + 2).map(|v| v as i16),
        _ => None,
    }
}

impl ShapedText {
    /// Глифы для отрисовки (`ShapeResultBloberizer::FillGlyphs`): слова подряд от `origin`
    /// (начало базовой линии слева), прогоны слова подряд, глиф — перо + смещение HarfBuzz.
    /// `unhinted` — контуры без хинтинга: обводку Skia строит по пути глифа, а DirectWrite
    /// отдаёт его нехинтованным (`SkScalerContext_DW::generatePath`, `GetGlyphRunOutline`);
    /// Fontations — с хинтингом шрифта (`SkTypeface_fontations.cpp`, `fHintingInstance`).
    pub(crate) fn blob(&self, origin: Point, unhinted: bool) -> Option<sk::TextBlob> {
        let mut builder = sk::TextBlobBuilder::new();
        for item in &self.items {
            let mut x = origin.x + item.x;
            for run in &item.runs {
                let mut f = run.font.clone();
                if unhinted && !run.fontations {
                    f.set_hinting(sk::FontHinting::None);
                }
                let (g, p) = builder.alloc_run_pos(&f, run.glyphs.len(), None);
                g.copy_from_slice(&run.glyphs);
                for ((p, pen), off) in p.iter_mut().zip(&run.pen).zip(&run.offsets) {
                    *p = Point::new(x + pen.x + off.x, origin.y + pen.y + off.y);
                }
                x += run.advance;
            }
        }
        builder.make()
    }

    /// Прогоны [`Self::blob`] списком (шрифт, глифы, позиции, [`ShapedRun::fontations`]) — для
    /// маски глифа DirectWrite.
    pub(crate) fn runs(&self, origin: Point) -> Vec<(sk::Font, Vec<GlyphId>, Vec<Point>, bool)> {
        let mut out = Vec::new();
        for item in &self.items {
            let mut x = origin.x + item.x;
            for run in &item.runs {
                let pos = run.pen.iter().zip(&run.offsets).map(|(pen, off)| Point::new(x + pen.x + off.x, origin.y + pen.y + off.y)).collect();
                out.push((run.font.clone(), run.glyphs.clone(), pos, run.fontations));
                x += run.advance;
            }
        }
        out
    }

    /// `TextMetrics::MeasureRuns`: объединение `PlainTextItem::InkBounds`, сдвинутых на начало слова.
    fn ink_bounds(&self) -> RectF {
        let mut gb = RectF::default();
        for item in &self.items {
            let mut r = item.ink_bounds(self.dw);
            r.x += item.x;
            gb.union(r);
        }
        gb
    }
}

impl ShapedItem {
    /// `ShapeResult::ComputeInkBounds`: по прогонам `GlyphBoundsAccumulator`; начало прогона —
    /// `InlineLayoutUnit::FromFloatCeil(run_advance)` (16.16), перо — в тех же единицах.
    fn ink_bounds(&self, dw: bool) -> RectF {
        let mut ink = RectF::default();
        let mut run_advance = 0.0f32;
        for run in &self.runs {
            let mut bounds = vec![sk::Rect::default(); run.glyphs.len()];
            if run.font.size() != 0.0 {
                // SkFontGetBoundsForGlyphs: без субпиксельного позиционирования — roundOut.
                run.font.get_bounds(&run.glyphs, &mut bounds, None);
                if !run.font.is_subpixel() {
                    for b in &mut bounds {
                        *b = sk::Rect::new(b.left.floor(), b.top.floor(), b.right.ceil(), b.bottom.ceil());
                    }
                }
            }
            // Windows, `SkScalerContext_DW::generateMetrics`: глиф с красками COLR — целые
            // границы цветного образа; иначе x-границы — целый RECT текстуры DirectWrite, y — как есть.
            // Прогон Fontations — границы Skia.
            if dw && !run.fontations && run.font.size() != 0.0 {
                for (b, &g) in bounds.iter_mut().zip(&run.glyphs) {
                    if let Some(c) = crate::colr::ink_bounds(&run.font, g) {
                        *b = c;
                    } else if run.font.edging() == sk::font::Edging::SubpixelAntiAlias
                        && let Some((l, r)) = crate::dwmask::texture_x_bounds(&run.font, g)
                    {
                        (b.left, b.right) = (l, r);
                    }
                }
            }
            let origin = (run_advance * 65536.0).ceil() as i64;
            // GlyphBoundsAccumulator: первый непустой глиф задаёт границы.
            let mut acc: Option<(f32, f32, f32, f32)> = None;
            for ((b, pen), off) in bounds.iter().zip(&run.pen).zip(&run.offsets) {
                if b.width() == 0.0 || b.height() == 0.0 {
                    continue;
                }
                let o = (origin + (pen.x * 65536.0).round() as i64) as f32 / 65536.0;
                let (l, t) = (b.left + o + off.x, b.top + off.y);
                let (r, bt) = (l + b.width(), t + b.height());
                acc = Some(match acc {
                    None => (l, r, t, bt),
                    Some((x0, x1, y0, y1)) => (x0.min(l), x1.max(r), y0.min(t), y1.max(bt)),
                });
            }
            let (x0, x1, y0, y1) = acc.unwrap_or_default();
            ink.union(RectF { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0) });
            run_advance += run.advance;
        }
        ink
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_like_plain_text_node() {
        let split = |s: &str| {
            let (t, wide) = normalize(s);
            let mut out = Vec::new();
            let mut i = 0;
            while i < t.len() {
                let e = next_word_end(&t, i, wide);
                out.push(t[i..e].iter().collect::<String>());
                i = e;
            }
            out
        };
        assert_eq!(split("a b"), ["a", " ", "b"]);
        assert_eq!(split("  x"), [" ", " ", "x"]);
        assert_eq!(split("a\tb\nc"), ["a", " ", "b", " ", "c"]);
        assert_eq!(split("ab\u{AD}cd"), ["ab", "\u{200B}", "cd"]);
        // В 8-битной строке ZWS невозможен, NBSP — не разделитель.
        assert_eq!(split("a\u{A0}b"), ["a\u{A0}b"]);
        assert!(split("").is_empty());
    }

    #[test]
    fn normalized_em_height_like_blink() {
        // DejaVu Sans: sTypoAscender 1556, sTypoDescender -492; 16px.
        assert_eq!(normalize_em(1556.0, 492.0, 16.0), Some((12.15625, 3.84375)));
        assert_eq!(normalize_em(0.0, 0.0, 16.0), None);
        assert_eq!(normalize_em(-1.0, 5.0, 16.0), None);
        assert_eq!(normalize_em(6.0, -1.0, 16.0), None);
    }

    /// Смежные отрезки одной гарнитуры и размера, но с разным синтезом или переопределениями
    /// метрик — разные `SimpleFontData`: формируются отдельно, каждый своим шрифтом.
    #[test]
    fn canvas_segments_split_on_synthesis_and_overrides() {
        crate::testfonts::setup();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
        let text = std::fs::read_to_string(path).unwrap();
        let fonts = crate::Fonts::new(&untra_profile::load(&text).unwrap().fonts).unwrap();
        let q = crate::FontQuery { families: &["DejaVu Serif"], size_px: 16.0, weight: 400, italic: false };
        let plain = fonts.font(&q).unwrap();
        let mut bold = plain.clone();
        bold.font.set_embolden(true);
        let mut slanted = plain.clone();
        slanted.font.set_skew_x(-0.25);
        let mut over = plain.clone();
        over.overrides.ascent = Some(0.5);
        for (other, what) in [(&bold, "embolden"), (&slanted, "skew_x"), (&over, "overrides")] {
            let pieces = [(0..1, plain.clone()), (1..2, other.clone())];
            let shaped = plain.shape_canvas("ab", false, &pieces);
            let runs = &shaped.items[0].runs;
            assert_eq!(runs.len(), 2, "{what}");
            assert_eq!(runs[1].font.is_embolden(), other.font.is_embolden(), "{what}");
            assert_eq!(runs[1].font.skew_x(), other.font.skew_x(), "{what}");
        }
        // Тот же шрифт — один сегмент.
        let pieces = [(0..1, plain.clone()), (1..2, plain.clone())];
        assert_eq!(plain.shape_canvas("ab", false, &pieces).items[0].runs.len(), 1);
    }

    /// Профиль Windows: веб-шрифт с COLR версии 1 (Chrome строит его Fontations) не проходит через
    /// модель DirectWrite ни в холсте, ни в растре, ни в границах — вместе с нецветными глифами.
    /// Обычный веб-шрифт, COLR версии 0 и та же гарнитура версии 1 как системная — проходят.
    #[test]
    fn colrv1_web_font_bypasses_directwrite_model() {
        crate::testfonts::setup();
        use crate::strike_memo_tests::with_table;
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let plain = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/webfont/KaTeX_Main-Regular.ttf")).unwrap();
        let tf = sk::FontMgr::new().new_from_data(sk::Data::new_copy(&plain), None).unwrap();
        // Цветной глиф — «M», «A» — обычный контур того же шрифта.
        let (m, a) = (tf.unichar_to_glyph('M' as i32), tf.unichar_to_glyph('A' as i32));
        // CPAL версии 0: одна палитра, один цвет (BGRA).
        let cpal = [0u8, 0, 0, 1, 0, 1, 0, 1, 0, 0, 0, 14, 0, 0, 0, 0, 255, 255];
        let [hi, lo] = m.to_be_bytes();
        // Версия 0: базовый глиф @14 с одним слоем @20.
        let v0 = [0u8, 0, 0, 1, 0, 0, 0, 14, 0, 0, 0, 20, 0, 1, hi, lo, 0, 0, 0, 1, hi, lo, 0, 0];
        // Версия 1: BaseGlyphList @34, запись -> PaintGlyph @+10 -> PaintSolid @+6.
        let mut v1 = vec![0u8; 34];
        (v1[1], v1[17]) = (1, 34);
        v1.extend([0, 0, 0, 1, hi, lo, 0, 0, 0, 10]);
        v1.extend([10, 0, 0, 6, hi, lo, 2, 0, 0, 0x40, 0]);
        let colr = |t: &[u8]| with_table(&with_table(&plain, b"COLR", t), b"CPAL", &cpal);
        let (v0, v1) = (colr(&v0), colr(&v1));
        let q = crate::WebFontQuery {
            computed_size: 32.0,
            specified_size: 32.0,
            request: crate::FontSelectionRequest::new(400.0, 100.0, 0.0),
            italic_keyword: false,
            synthesis_weight: true,
            synthesis_style: true,
            optical_sizing: true,
            variation_settings: &[],
        };
        for (what, data, web, dw) in [
            ("обычный", &plain, true, true),
            ("COLRv0", &v0, true, true),
            ("COLRv1", &v1, true, false),
            ("COLRv1 системный", &v1, false, true),
        ] {
            for canvas in [true, false] {
                let fonts = crate::Fonts::new(&profile.fonts).unwrap().windows_rules(true);
                let face = fonts.web_typeface(data).unwrap();
                let font = if web {
                    fonts.web_font(&face, &crate::FaceDescriptors::default(), &q)
                } else {
                    fonts.font_of("web", face.typeface.clone(), 32.0)
                };
                assert_eq!(font.font.edging(), sk::font::Edging::SubpixelAntiAlias, "{what}");
                if canvas {
                    let mut c = crate::Canvas2D::with_raster(80, 40, crate::CanvasRaster::Cpu, true).unwrap();
                    c.fill_text(&font, "MA", 5.3, 30.0, false);
                } else {
                    let color = crate::Rgba::new(0, 0, 0, 255);
                    let text = crate::Item::Text { font: font.clone(), text: "MA".into(), x: 5.3, baseline: 30.0, color, spacing: crate::Spacing::default() };
                    crate::rasterize(&crate::DisplayList { items: vec![text] }, crate::Rect::new(0.0, 0.0, 80.0, 40.0), 1.0, None).unwrap();
                }
                assert_eq!(fonts.dw_masks.borrow().is_unused(), !dw, "{what}, холст {canvas}");
                for (text, g) in [("M", m), ("A", a)] {
                    let mut skia = [sk::Rect::default()];
                    font.font.get_bounds(&[g], &mut skia, None);
                    let color = crate::colr::ink_bounds(&font.font, g).map(|b| b.left);
                    let want = if dw {
                        color.or_else(|| crate::dwmask::texture_x_bounds(&font.font, g).map(|b| b.0)).unwrap()
                    } else {
                        skia[0].left
                    };
                    assert_eq!(font.shape_canvas(text, false, &[]).items[0].ink_bounds(true).x, want, "{what} {text}");
                }
            }
        }
    }

    #[test]
    fn rect_union_keeps_last_empty_like_chromium() {
        let mut r = RectF::default();
        r.union(RectF { x: 3.0, y: 0.0, w: 0.0, h: 0.0 });
        assert_eq!(r.x, 3.0);
        r.union(RectF { x: 1.0, y: -2.0, w: 2.0, h: 3.0 });
        r.union(RectF { x: 9.0, y: 0.0, w: 0.0, h: 0.0 });
        assert_eq!(r, RectF { x: 1.0, y: -2.0, w: 2.0, h: 3.0 });
    }

    /// Синтетическая таблица BASE: оси, список тегов, скрипт DFLT, координаты формата 1.
    #[test]
    fn base_table_lookup() {
        let mut t = vec![0u8; 0];
        let p16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_be_bytes());
        // Заголовок: версия 1.0, HorizAxis = 8, VertAxis = 0.
        p16(&mut t, 1);
        p16(&mut t, 0);
        p16(&mut t, 8);
        p16(&mut t, 0);
        // Axis @8: BaseTagList @+4, BaseScriptList @+14.
        p16(&mut t, 4);
        p16(&mut t, 14);
        // BaseTagList @12: 2 тега (отсортированы).
        p16(&mut t, 2);
        t.extend_from_slice(b"hang");
        t.extend_from_slice(b"romn");
        // BaseScriptList @22: 1 запись DFLT -> BaseScript @+8.
        p16(&mut t, 1);
        t.extend_from_slice(b"DFLT");
        p16(&mut t, 8);
        // BaseScript @30: BaseValues @+6, MinMax 0, LangSys 0.
        p16(&mut t, 6);
        p16(&mut t, 0);
        p16(&mut t, 0);
        // BaseValues @36: default 1, 2 координаты @+8, @+12.
        p16(&mut t, 1);
        p16(&mut t, 2);
        p16(&mut t, 8);
        p16(&mut t, 12);
        // BaseCoord формат 1: 1500 и 0.
        p16(&mut t, 1);
        p16(&mut t, 1500);
        p16(&mut t, 1);
        p16(&mut t, 0);
        assert_eq!(base_coord(&t, u32::from_be_bytes(*b"hang")), Some(1500));
        assert_eq!(base_coord(&t, u32::from_be_bytes(*b"romn")), Some(0));
        assert_eq!(base_coord(&t, u32::from_be_bytes(*b"ideo")), None);
        assert_eq!(base_coord(&t[..20], u32::from_be_bytes(*b"hang")), None);
        assert_eq!(base_coord(&[], u32::from_be_bytes(*b"hang")), None);
    }
}
