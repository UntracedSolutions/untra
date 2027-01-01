//! Строчный ruby (Blink `LogicalLineBuilder::PlaceRubyColumn`, `ruby_utils.cc`): колонки строки,
//! `ruby-align: space-around` (`ApplyRubyAlign`), место аннотаций над базой
//! (`RubyBlockPositionCalculator`, `ComputeAnnotationOverflow`).

use super::{column, Height, Piece, P, ZERO};
use crate::{FontMetrics, LayoutUnit};

/// Колонка ruby строки: индексы открывающего отрезка, начала аннотации и конца колонки.
pub(super) struct Col {
    pub open: usize,
    pub annot: usize,
    pub close: usize,
    /// Строка аннотации (Blink `RubyLevel`): уровень строки, где колонка стоит, и номер снизу
    /// вверх над ней — на один выше колонок, вложенных в базу.
    pub level: Vec<usize>,
}

/// Колонки строки в порядке открытия (внешняя раньше вложенных); `line` — чья аннотация (от
/// `Annot` до `ColClose`) содержит отрезок, самая внутренняя; `None` — отрезок в строке базы.
pub(super) struct Columns {
    pub list: Vec<Col>,
    pub line: Vec<Option<usize>>,
}

impl Columns {
    pub(super) fn of(p: &[Piece]) -> Columns {
        let mut list: Vec<Col> = Vec::new();
        let mut line = vec![None; p.len()];
        for open in (0..p.len()).filter(|&k| p[k].kind == P::ColOpen) {
            let (annot, close) = column(p, open);
            line[annot..=close].fill(Some(list.len()));
            list.push(Col {
                open,
                annot,
                close,
                level: Vec::new(),
            });
        }
        let mut over = vec![1; list.len()];
        for c in (0..list.len()).rev() {
            let col = &list[c];
            for i in c + 1..list.len() {
                if list[i].open < col.annot && line[list[i].open] == line[col.open] {
                    over[c] = over[c].max(over[i] + 1);
                }
            }
        }
        for c in 0..list.len() {
            let mut level = line[list[c].open].map_or(Vec::new(), |o: usize| list[o].level.clone());
            level.push(over[c]);
            list[c].level = level;
        }
        Columns { list, line }
    }

    /// Базовые линии аннотаций колонок от базовой линии строки и верх аннотаций над ней (Blink
    /// `RubyBlockPositionCalculator::PlaceLines`). `base` — подъём em-боксов баз, `ann` —
    /// em-боксы аннотаций по колонкам.
    pub(super) fn place(&self, base: LayoutUnit, ann: &[(LayoutUnit, LayoutUnit)]) -> (Vec<LayoutUnit>, LayoutUnit) {
        let mut at = vec![ZERO; self.list.len()];
        let top = self.stack(&[], ZERO, base, ann, &mut at);
        (at, top)
    }

    /// Строки аннотаций над строкой уровня `level` с базовой линией `y` и подъёмом `ascent`
    /// (`ComputeRelativeOffsets`): каждая — над предыдущей вместе с её собственными аннотациями.
    /// Возвращает подъём строки с ними.
    fn stack(
        &self,
        level: &[usize],
        y: LayoutUnit,
        ascent: LayoutUnit,
        ann: &[(LayoutUnit, LayoutUnit)],
        at: &mut [LayoutUnit],
    ) -> LayoutUnit {
        let mut top = ascent;
        for n in 1.. {
            let child = [level, &[n]].concat();
            let cols: Vec<usize> = (0..at.len()).filter(|&c| self.list[c].level == child).collect();
            if cols.is_empty() {
                break;
            }
            let em = cols.iter().fold((ZERO, ZERO), |em, &c| unite(em, Some(ann[c])));
            let line = y - top - em.1;
            cols.iter().for_each(|&c| at[c] = line);
            top += em.1 + self.stack(&child, line, em.0, ann, at);
        }
        top
    }
}

/// Объединение высот (Blink `FontHeight::Unite` от пустой высоты `0, 0`).
pub(super) fn unite(a: (LayoutUnit, LayoutUnit), b: Height) -> (LayoutUnit, LayoutUnit) {
    b.map_or(a, |(x, y)| (a.0.max(x), a.1.max(y)))
}

/// Подъём и спуск em-бокса шрифта (Blink `SimpleFontData::NormalizedTypoAscentAndDescent`): в
/// сумме — `font-size`. `ascent` — [`crate::TextMeasure::em_ascent`]; без него — в отношении подъёма
/// к спуску шрифта `f`.
pub(super) fn normalized_em(f: FontMetrics, size: f32, ascent: Option<f32>) -> Option<(LayoutUnit, LayoutUnit)> {
    let (a, h) = (f.ascent.to_f32(), (f.ascent + f.descent).to_f32());
    let ascent = ascent.or_else(|| (h > 0.0 && a >= 0.0 && a <= h).then(|| a * size / h))?;
    let asc = LayoutUnit::from_f32_round(ascent);
    Some((asc, LayoutUnit::from_f32_round(size) - asc))
}

/// Em-бокс текста со сдвигом `shift` от базовой линии (Blink `ComputeEmHeight`): с округлением
/// вверх, не больше метрик первичного шрифта.
pub(super) fn text_em(f: FontMetrics, em: Option<(LayoutUnit, LayoutUnit)>, shift: LayoutUnit) -> Height {
    let (a, d) = em.unwrap_or((ZERO, ZERO));
    let a = LayoutUnit::from_int(a.ceil()).min(f.ascent);
    let d = LayoutUnit::from_int(d.ceil()).min(f.descent);
    Some((a - shift, d + shift))
}

/// Верх и низ текста с верхом `top`, поджатые к em-боксу (Blink
/// `AdjustTextOverUnderOffsetsForEmHeight`): на целую часть разницы метрик шрифта и em-бокса.
pub(super) fn text_over_under(
    f: FontMetrics,
    em: Option<(LayoutUnit, LayoutUnit)>,
    top: LayoutUnit,
) -> (LayoutUnit, LayoutUnit) {
    let under = top + f.ascent + f.descent;
    let Some((a, d)) = em else {
        return (top, under);
    };
    let floor = |v: LayoutUnit| LayoutUnit::from_int(v.clamp_negative_to_zero().floor());
    (top + floor(f.ascent - a), under - floor(f.descent - d))
}

/// `IsCjkIdeographOrSymbol` (Blink `character_property_data.h`) без знаков эмодзи из свойства
/// `Emoji_Presentation` ICU (`SPEC.md`, «Остаток»).
pub(super) fn is_cjk_ideograph_or_symbol(c: char) -> bool {
    const ONE: &[u32] = &[
        0x2C7, 0x2CA, 0x2CB, 0x2D9, 0x2020, 0x2021, 0x2030, 0x203B, 0x203C, 0x2042, 0x2047,
        0x2048, 0x2049, 0x2051, 0x20DD, 0x20DE, 0x2100, 0x2103, 0x2105, 0x2109, 0x210A, 0x2113,
        0x2116, 0x2121, 0x212B, 0x213B, 0x2150, 0x2151, 0x2152, 0x217F, 0x2189, 0x2307, 0x2312,
        0x23CE, 0x2423, 0x25A0, 0x25A1, 0x25A2, 0x25AA, 0x25AB, 0x25B1, 0x25B2, 0x25B3, 0x25B6,
        0x25B7, 0x25BC, 0x25BD, 0x25C0, 0x25C1, 0x25C6, 0x25C7, 0x25C9, 0x25CB, 0x25CC, 0x25EF,
        0x2605, 0x2606, 0x260E, 0x2616, 0x2617, 0x26A0, 0x2713, 0x271A, 0x273F, 0x2740, 0x2756,
        0x2763, 0x2B1A, 0xFE10, 0xFE11, 0xFE12, 0xFE19, 0xFF1D, 0x1F100, 0x1F200, 0x1F237,
        0x1F32C, 0x1F336, 0x1F37D, 0x1F43F, 0x1F54F, 0x1F93B, 0x1F946,
    ];
    const RANGES: &[(u32, u32)] = &[
        (0x2E80, 0x2FDF),
        (0x31C0, 0x31EF),
        (0x3400, 0x4DBF),
        (0x4E00, 0x9FFF),
        (0xF900, 0xFAFF),
        (0x20000, 0x2FFFF),
        (0x2156, 0x215A),
        (0x2160, 0x216B),
        (0x2170, 0x217B),
        (0x23BE, 0x23CC),
        (0x2460, 0x2492),
        (0x249C, 0x24FF),
        (0x25CE, 0x25D3),
        (0x25E2, 0x25E6),
        (0x2600, 0x2603),
        (0x2660, 0x266F),
        (0x2672, 0x267D),
        (0x2776, 0x277F),
        (0x2FF0, 0x302D),
        (0x3031, 0x312F),
        (0x3190, 0x31BF),
        (0x3200, 0x33FF),
        (0x4DC0, 0x4DFF),
        (0xF860, 0xF862),
        (0xFE30, 0xFE6F),
        (0xFF00, 0xFF0C),
        (0xFF0E, 0xFF1A),
        (0xFF1F, 0xFFEF),
        (0x16FE0, 0x16FFF),
        (0x17000, 0x187FF),
        (0x18800, 0x18AFF),
        (0x1B000, 0x1B0FF),
        (0x1B100, 0x1B12F),
        (0x1B170, 0x1B2FF),
        (0x1F110, 0x1F129),
        (0x1F130, 0x1F149),
        (0x1F150, 0x1F169),
        (0x1F170, 0x1F189),
        (0x1F202, 0x1F219),
        (0x1F21B, 0x1F22E),
        (0x1F230, 0x1F231),
        (0x1F23B, 0x1F24F),
        (0x1F252, 0x1F2FF),
        (0x1F321, 0x1F32A),
        (0x1F394, 0x1F39F),
        (0x1F3CD, 0x1F3CE),
        (0x1F3D4, 0x1F3DF),
        (0x1F3F1, 0x1F3F2),
        (0x1F3F5, 0x1F3F7),
        (0x1F4FD, 0x1F4FE),
        (0x1F53E, 0x1F54A),
        (0x1F568, 0x1F573),
        (0x1F576, 0x1F579),
        (0x1F57B, 0x1F58F),
        (0x1F591, 0x1F594),
        (0x1F597, 0x1F5A3),
        (0x1F5A5, 0x1F5E7),
        (0x1F5E9, 0x1F5FA),
        (0x1F650, 0x1F67F),
        (0x1F6C6, 0x1F6CB),
        (0x1F6CD, 0x1F6CF),
        (0x1F6D3, 0x1F6D4),
        (0x1F6D9, 0x1F6DB),
        (0x1F6E0, 0x1F6EA),
        (0x1F6ED, 0x1F6F3),
        (0x1F6FD, 0x1F6FF),
        (0x1F900, 0x1F90B),
        (0x1FAC9, 0x1FACC),
    ];
    let c = c as u32;
    c >= 0x2C7 && (ONE.contains(&c) || RANGES.iter().any(|&(a, b)| (a..=b).contains(&c)))
}

/// `Character::IsDefaultIgnorable` для знаков, что бывают в тексте строки.
fn default_ignorable(c: char) -> bool {
    matches!(c as u32,
        0xAD | 0x34F | 0x61C | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180F
        | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F
        | 0xFEFF | 0xFFA0 | 0xFFF0..=0xFFF8 | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A
        | 0xE0000..=0xE0FFF)
}

/// Возможности растяжения подстроки ruby (Blink `JustificationContext::CheckOpportunity`,
/// `text-justify: auto`): после пробела, до и после идеограммы; в начале подстроки растяжения
/// нет, последнее — в её конце — снимается (`ExpansionSetup`). Элементы — отрезок и его знаки
/// (у атомарного — U+FFFC); результат — отрезок и «до знака».
pub(super) fn opportunities(items: &[(usize, Vec<char>)]) -> Vec<(usize, bool)> {
    let mut out = Vec::new();
    let mut after = true;
    for (k, chars) in items {
        for &c in chars {
            if default_ignorable(c) {
                continue;
            }
            if matches!(c, ' ' | '\t' | '\n' | '\u{A0}') {
                after = true;
                out.push((*k, false));
            } else if is_cjk_ideograph_or_symbol(c) {
                if !after {
                    out.push((*k, true));
                }
                after = true;
                out.push((*k, false));
            } else {
                after = false;
            }
        }
    }
    if after {
        out.pop();
    }
    out
}

/// Растяжения подстроки ruby (Blink `ApplyRubyAlign` для `space-around` и
/// `ApplyJustificationInternal`): по краям и на каждую возможность. `cap` — предел отступа у
/// аннотации (`2 × font-size`). Без возможностей отступ — половина места с каждой стороны.
pub(super) fn ruby_spacing(
    space: LayoutUnit,
    count: usize,
    cap: Option<LayoutUnit>,
) -> (LayoutUnit, Vec<LayoutUnit>) {
    if space <= ZERO {
        return (ZERO, Vec::new());
    }
    if count == 0 {
        return (space / 2, Vec::new());
    }
    let mut inset = space / (count as i32 + 1);
    if let Some(cap) = cap {
        inset = inset.min(cap);
    }
    // `ShapeResultSpacing::NextExpansion`: поровну, остаток — последней возможности.
    let rest = space - inset;
    let per = rest / count as i32;
    let mut each = vec![per; count];
    each[count - 1] = rest - per * (count as i32 - 1);
    (inset / 2, each)
}
