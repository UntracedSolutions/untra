//! Интервалы `letter-spacing` и `word-spacing` по кластерам формирования — перенос
//! `ShapeResultSpacing` (platform/fonts/shaping/shape_result_spacing.cc) и их места в
//! `ShapeResult::ApplySpacingImpl`: интервал — после последнего глифа кластера в визуальном
//! порядке, в RTL тоже.

use skia_safe::shaper::run_handler::{Buffer, RunInfo};
use skia_safe::shaper::{Feature, RunHandler};
use skia_safe::{FourByteTag, GlyphId, Point, Shaper};

use crate::cluster_data as cd;

/// Единица `TextRunLayoutUnit` (1/65536 px).
const UNIT: f32 = 65536.0;

/// Интервалы отрезка текста. Нулевые — формирование и ширина те же, что без них.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Spacing {
    letter: i32,
    word: i32,
}

impl Spacing {
    /// Из вычисленных `letter-spacing` и `word-spacing` в px. Перевод в `TextRunLayoutUnit` — с
    /// усечением и насыщением, как `LayoutUnit::ClampRawValue`.
    pub fn new(letter: f32, word: f32) -> Spacing {
        Spacing { letter: (letter * UNIT) as i32, word: (word * UNIT) as i32 }
    }

    pub fn is_zero(self) -> bool {
        self == Spacing::default()
    }

    /// `ShapeResultSpacing::ComputeSpacing` для кластера, который начинается с `c`. Первый
    /// пробел строчного контекста (индекс 0) различает вызывающий: здесь виден только отрезок.
    fn of_cluster(self, c: char, cursive: bool) -> i32 {
        let space = matches!(c, ' ' | '\n' | '\u{A0}');
        let mut s = 0i32;
        if self.letter != 0 && (!cursive || space) && !zero_width(c) {
            s = self.letter;
        }
        if space { s.saturating_add(self.word) } else { s }
    }
}

/// `Character::TreatAsZeroWidthSpace` от первого кода UTF-16 кластера (`text_[index]`): суррогат
/// нулевым не бывает.
fn zero_width(c: char) -> bool {
    matches!(c, '\u{C}' | '\r' | '\u{FFFC}') || (('\u{AD}'..='\u{FFFF}').contains(&c) && in_ranges(&cd::IGNORABLE, c))
}

fn in_ranges(table: &[(u32, u32)], c: char) -> bool {
    let u = c as u32;
    let i = table.partition_point(|r| r.1 < u);
    table.get(i).is_some_and(|r| r.0 <= u)
}

/// Письменности, буквы которых соединяются: `letter-spacing` между ними не действует (CSS Text 4
/// §8.2.1, `IsCursiveScript`).
fn cursive(script: FourByteTag) -> bool {
    const TAGS: [(char, char, char, char); 7] = [
        ('A', 'r', 'a', 'b'),
        ('R', 'o', 'h', 'g'),
        ('M', 'a', 'n', 'd'),
        ('M', 'o', 'n', 'g'),
        ('N', 'k', 'o', 'o'),
        ('P', 'h', 'a', 'g'),
        ('S', 'y', 'r', 'c'),
    ];
    TAGS.iter().any(|&t| script == FourByteTag::from(t))
}

/// Символ с байта `at` продолжает кластер предыдущего: Skia формирует с уровнем кластеров
/// `MONOTONE_CHARACTERS`, Blink — `MONOTONE_GRAPHEMES`, где HarfBuzz сливает графемы сам
/// (`hb_set_unicode_props`, hb-ot-shape.cc; чамо — hb-ot-shaper-hangul.cc).
fn continues(text: &str, at: usize) -> bool {
    let (Some(before), Some(after)) = (text.get(..at), text.get(at..)) else { return false };
    let Some(c) = after.chars().next() else { return false };
    if c < '\u{300}' {
        return false;
    }
    let Some(prev) = before.chars().next_back() else { return false };
    match c {
        '\u{200D}' | '\u{FF9E}' | '\u{FF9F}' | '\u{1F3FB}'..='\u{1F3FF}' | '\u{E0020}'..='\u{E007F}' => true,
        // Второй символ пары флага.
        '\u{1F1E6}'..='\u{1F1FF}' => {
            before.chars().rev().take_while(|p| ('\u{1F1E6}'..='\u{1F1FF}').contains(p)).count() % 2 == 1
        }
        '\u{1160}'..='\u{11FF}' | '\u{D7B0}'..='\u{D7FB}' => {
            matches!(prev, '\u{1100}'..='\u{11FF}' | '\u{A960}'..='\u{A97C}' | '\u{AC00}'..='\u{D7FB}')
        }
        _ => in_ranges(&cd::MARKS, c) || (prev == '\u{200D}' && in_ranges(&cd::PICTOGRAPHIC, c)),
    }
}

/// Интервалы прогона: `add(i, s)` — после глифа `i` добавить `s` (1/65536 px). `clusters` — байты
/// `text` в визуальном порядке глифов, монотонные в пределах прогона.
fn for_run(text: &str, spacing: Spacing, info: &RunInfo, clusters: &[u32], mut add: impl FnMut(usize, i32)) {
    let cursive = cursive(info.script);
    let mut start = clusters.first().copied().unwrap_or(0);
    for (i, &c) in clusters.iter().enumerate() {
        if let Some(&next) = clusters.get(i + 1) {
            // Граница кластеров — перед логически более поздним из двух соседних.
            if next == c || continues(text, c.max(next) as usize) {
                continue;
            }
        }
        // В RTL кластеры убывают, и начало графемы — последний её глиф.
        let first = start.min(c);
        if let Some(ch) = text.get(first as usize..).and_then(|t| t.chars().next()) {
            add(i, spacing.of_cluster(ch, cursive));
        }
        start = clusters.get(i + 1).copied().unwrap_or(0);
    }
}

/// Сдвиги глифов отрисовки: интервалы копятся от прогона к прогону.
pub(crate) struct Shifts<'t> {
    text: &'t str,
    spacing: Spacing,
    scale: f32,
}

impl<'t> Shifts<'t> {
    /// `None` — интервалы нулевые, позиции глифов не меняются.
    pub(crate) fn new(text: &'t str, spacing: Spacing, scale: f32) -> Option<Shifts<'t>> {
        (!spacing.is_zero()).then_some(Shifts { text, spacing, scale })
    }

    /// Сдвигает позиции глифов прогона; ответ — сколько интервалы добавили к его ширине.
    pub(crate) fn apply(&self, info: &RunInfo, clusters: &[u32], positions: &mut [Point]) -> f32 {
        let mut total = 0i64;
        let mut from = 0;
        let px = |t: i64| t as f32 / UNIT * self.scale;
        for_run(self.text, self.spacing, info, clusters, |i, s| {
            if total != 0 {
                for p in positions.iter_mut().take(i + 1).skip(from) {
                    p.x += px(total);
                }
            }
            from = i + 1;
            total += i64::from(s);
        });
        px(total)
    }
}

/// Формирование с интервалами: при ненулевом `letter-spacing` лигатуры и контекстные замены
/// выключены (`FontFeatures::Initialize`, font_features.cc: liga, clig, calt), кернинг остаётся.
pub(crate) fn shape(
    shaper: &Shaper,
    text: &str,
    font: &skia_safe::Font,
    spacing: Spacing,
    handler: &mut impl RunHandler,
) {
    if spacing.letter != 0
        && let Some(mut bidi) = Shaper::new_icu_bidi_run_iterator(text, 0)
        && let Some(mut language) = Shaper::new_std_language_run_iterator(text)
    {
        let off = |a, b, c, d| Feature { tag: *FourByteTag::from((a, b, c, d)), value: 0, start: 0, end: text.len() };
        let features = [off('l', 'i', 'g', 'a'), off('c', 'l', 'i', 'g'), off('c', 'a', 'l', 't')];
        // Запасных шрифтов у `Shaper` набора нет (`SkFontMgr::RefEmpty`): прогон шрифта — весь отрезок.
        let mut fonts = Shaper::new_trivial_font_run_iterator(font, text.len());
        let mut script = Shaper::new_hb_icu_script_run_iterator(text);
        shaper.shape_with_iterators_and_features(
            text, &mut fonts, &mut bidi, &mut script, &mut language, &features, f32::MAX, handler,
        );
    } else {
        shaper.shape(text, font, true, f32::MAX, handler);
    }
}

/// Ширина отрезка с интервалами: advance всех прогонов и интервалы их кластеров.
pub(crate) fn width(shaper: &Shaper, text: &str, font: &skia_safe::Font, spacing: Spacing) -> f32 {
    let mut sum = SpacedSum { text, spacing, ..SpacedSum::default() };
    shape(shaper, text, font, spacing, &mut sum);
    sum.width + sum.added as f32 / UNIT
}

#[derive(Default)]
struct SpacedSum<'t> {
    text: &'t str,
    spacing: Spacing,
    width: f32,
    added: i64,
    glyphs: Vec<GlyphId>,
    positions: Vec<Point>,
    clusters: Vec<u32>,
}

impl RunHandler for SpacedSum<'_> {
    fn begin_line(&mut self) {}
    fn run_info(&mut self, info: &RunInfo) {
        self.width += info.advance.x;
    }
    fn commit_run_info(&mut self) {}
    fn run_buffer(&mut self, info: &RunInfo) -> Buffer<'_> {
        self.glyphs.clear();
        self.glyphs.resize(info.glyph_count, 0);
        self.positions.clear();
        self.positions.resize(info.glyph_count, Point::new(0.0, 0.0));
        self.clusters.clear();
        self.clusters.resize(info.glyph_count, 0);
        let mut b = Buffer::new(&mut self.glyphs, &mut self.positions, None);
        b.clusters = Some(&mut self.clusters);
        b
    }
    fn commit_run_buffer(&mut self, info: &RunInfo) {
        let added = &mut self.added;
        for_run(self.text, self.spacing, info, &self.clusters, |_, s| *added += i64::from(s));
    }
    fn commit_line(&mut self) {}
}
