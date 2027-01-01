//! Метрики первичного шрифта для единиц `ex`, `ch`, `ic` (CSS Values 4 §6.1.1): признак высоты x
//! и продвижение глифа символа без формирования.
//!
//! Перенесено из Chromium 157 (BSD-3-Clause, Copyright 2006-2012 Apple Inc., Google Inc.,
//! The Chromium Authors):
//! - `third_party/blink/renderer/platform/fonts/simple_font_data.cc:146-168` (`PlatformInit`:
//!   `SetHasXHeight(false)` при `fXHeight == 0`), `:437-447` (`IdeographicAdvanceWidth`),
//!   `:551-559` (`WidthForGlyph`), `:561-598` (`ZeroInlineSize`);
//! - `third_party/blink/renderer/platform/fonts/skia/skia_text_metrics.cc:216-223`
//!   (`SkFontGetWidthForGlyph`);
//! - `third_party/blink/renderer/platform/fonts/opentype/open_type_vertical_data.cc:154-299`
//!   (`LoadMetrics`, `AdvanceHeight`), `shaping/harfbuzz_font_data.h:62-77` (`height_fallback_`).

use crate::Font;

impl Font<'_> {
    /// `FontMetrics::HasXHeight`: `SkFontMetrics::fXHeight` не нуль. Нет — `x_height` даёт
    /// `ascent * 0.56`, а `ex` считается как `0.5em`.
    pub fn has_x_height(&self) -> bool {
        self.font.metrics().1.x_height != 0.0
    }

    /// `SimpleFontData::WidthForGlyph` глифа символа `c` (`GlyphForCharacter`): продвижение
    /// `SkFont::getWidth` без формирования (без признаков OpenType, лигатур и `letter-spacing`),
    /// без субпикселей — округлённое; нулевой размер — 0. `None` — глифа нет.
    fn char_advance(&self, c: char) -> Option<f32> {
        let glyph = self.font.unichar_to_glyph(c as i32);
        if glyph == 0 {
            return None;
        }
        if self.font.size() == 0.0 {
            return Some(0.0);
        }
        let mut w = [0.0];
        self.font.get_widths(&[glyph], &mut w);
        Some(if self.font.is_subpixel() { w[0] } else { w[0].round() })
    }

    /// Вертикальное продвижение глифа символа `c` при `kVerticalUpright`
    /// (`OpenTypeVerticalData::AdvanceHeight`, open_type_vertical_data.cc:154-299): `vmtx`
    /// (`advanceHeight` × размер / `unitsPerEm`; за последней записью — последняя), если `hhea`,
    /// `hmtx`, `vhea` и `vmtx` целы; иначе `lroundf(ascent) + lroundf(descent)`
    /// (`HarfBuzzFontData::UpdateFallbackMetricsAndScale`, harfbuzz_font_data.h:62-77). `None` —
    /// глифа нет.
    fn char_vertical_advance(&self, c: char) -> Option<f32> {
        let glyph = self.font.unichar_to_glyph(c as i32);
        if glyph == 0 {
            return None;
        }
        let tf = self.font.typeface();
        let be16 = |t: &[u8], at: usize| t.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
        // `ValidateTable`: таблица не короче структуры (`hhea`/`vhea` — 36 байт, записи
        // `hmtx`/`vmtx` — по 4 байта); число записей — со смещения 34.
        let metrics_count = |head: &[u8; 4], body: &[u8; 4]| -> Option<(u16, Vec<u8>)> {
            let h = crate::sfnt_table(&tf, head);
            let n = be16(&h, 34).filter(|n| h.len() >= 36 && *n > 0)?;
            let b = crate::sfnt_table(&tf, body);
            (b.len() >= usize::from(n) * 4).then_some((n, b))
        };
        let vertical = metrics_count(b"hhea", b"hmtx").and_then(|_| metrics_count(b"vhea", b"vmtx"));
        if let Some((n, vmtx)) = vertical {
            let upem = tf.units_per_em().filter(|u| *u > 0).unwrap_or(1);
            let at = usize::from(glyph.min(n - 1)) * 4;
            return be16(&vmtx, at).map(|h| f32::from(h) * (self.font.size() / upem as f32));
        }
        let (ascent, descent) = self.ascent_descent(false);
        Some(ascent.round() + descent.round())
    }

    /// `SimpleFontData::ZeroInlineSize` (`FontMetrics::ZeroWidth`, база `ch`): продвижение «0»
    /// по оси строки — горизонтальное, при `upright` (`kVerticalUpright`) — вертикальное; глифа
    /// нет — `0.5em` (`CSSChUnitSpecCompliantFallback`, stable), при `upright` — `1em`.
    pub fn zero_inline_size(&self, upright: bool) -> f32 {
        let advance = if upright { self.char_vertical_advance('0') } else { self.char_advance('0') };
        advance.unwrap_or_else(|| {
            let size = self.font.size();
            if upright { size } else { size * 0.5 }
        })
    }

    /// `SimpleFontData::IdeographicInlineSize` (база `ic`): продвижение «水» (U+6C34) по оси
    /// строки — горизонтальное, при `upright` — вертикальное. `None` — глифа нет (`ic` = `1em`).
    pub fn ideographic_inline_size(&self, upright: bool) -> Option<f32> {
        const CJK_WATER: char = '\u{6C34}';
        if upright { self.char_vertical_advance(CJK_WATER) } else { self.char_advance(CJK_WATER) }
    }
}
