// Copyright (c) 2011, 2012 Google Inc. All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//     * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//     * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//     * Neither the name of Google Inc. nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено из Skia fef60e46: src/ports/SkScalerContext_win_dw.cpp, src/core/SkMaskGamma.cpp,
// src/core/SkGlyphRunPainter.cpp, src/core/SkScalerContext.cpp, src/core/SkPaintPriv.cpp.

//! Маска глифа DirectWrite для профиля Windows: Skia `SkScalerContext_DW`
//! (src/ports/SkScalerContext_win_dw.cpp, skia fef60e46) берёт у DirectWrite альфа-текстуру
//! ClearType 3x1 и сводит её в A8 (`RGBToA8`, :1998-2015) с таблицей предсмешивания
//! `SkMaskGamma` (src/core/SkMaskGamma.cpp). Перенесены: выбор режима (конструктор, :292-407),
//! субпиксельное положение (`prepare_for_direct_mask_drawing`, SkGlyphRunPainter.cpp:121-160;
//! `SkGlyph.h`:69, 184-205), таблица (`SkTMaskGamma_build_correcting_lut`) и яркость краски
//! (`SkPaintPriv::ComputeLuminanceColor`, `SkScalerContext::PreprocessRec`, :77-87).
//! Растеризацию DirectWrite исходников нет: выборки восстановлены по пикселям Chrome Windows
//! (`DW_*` ниже, вывод — в отчёте задачи g/dw-glyph-mask).

use std::collections::HashMap;
use std::rc::Rc;

use skia_safe::{
    self as sk, Canvas, Color, Font, GlyphId, IRect, ImageInfo, M44, Matrix, MaskFilter, Paint, Path,
    PathBuilder, Point, SamplingOptions, TileMode, path::Verb,
};
use skrifa::outline::{
    DrawSettings, Engine, HintingInstance, HintingOptions, OutlineGlyphFormat, OutlinePen, SmoothMode, Target,
};
use skrifa::prelude::{FontRef, MetadataProvider, Size, Tag};

/// Режим отрисовки `DWRITE_RENDERING_MODE`, который Skia выбирает для шрифта и размера.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Без вертикального сглаживания (`NATURAL`).
    Natural,
    /// Со сглаживанием по вертикали (`NATURAL_SYMMETRIC`).
    Symmetric,
}

/// Выборок на пиксель по горизонтали в `NATURAL`: каналы текстуры ClearType 3x1 — треть
/// пикселя, по две выборки на канал; по вертикали — одна, в центре строки. По пикселям Chrome:
/// уровни каналов кратны 1/6 (округление половины вверх), серое — кратно 1/18.
const DW_X_SAMPLES: i32 = 6;

/// Веса строк выборки по вертикали в `NATURAL_SYMMETRIC` (сглаживание по y): строка `i` — в
/// `top + (i + 0.5) / 5`, вес `w[i] / 36`. Внутренность dwrite.dll, исходника нет; по пикселям
/// Chrome 157 Windows (проба logs/g-dw-sym-ysamples-probe.md, шрифт без инструкций): пороги
/// уровней горизонтальной кромки — 0.1/0.3/0.5/0.7/0.9 строки (6 уровней), полосы на отдельных
/// строках выборки дают 28/64/71/64/28 из 255 и складываются; размытия между строками нет.
const DW_Y_WEIGHTS_SYMMETRIC: [u16; 5] = [4, 9, 10, 9, 4];

/// Веса строк выборки по вертикали: `NATURAL` — одна, в центре строки.
fn y_weights(mode: Mode) -> &'static [u16] {
    match mode {
        Mode::Natural => &[1],
        Mode::Symmetric => &DW_Y_WEIGHTS_SYMMETRIC,
    }
}

/// Режим конструктора `SkScalerContext_DW` (:302-386) для гарнитуры и размера по вертикали
/// `real` (`scale.fY`). `None` — режимы, где маску строит не эта модель (`ALIASED`,
/// `GDI_CLASSIC` со встроенным растром).
pub(crate) fn mode(tf: &sk::Typeface, real: f32, embedded_bitmaps: bool) -> Option<Mode> {
    let gdi = (real * 64.0).round() / 64.0;
    let gdi = if gdi == 0.0 { 1.0 } else { gdi };
    let gasp = crate::sfnt_table(tf, b"gasp");
    if embedded_bitmaps
        && crate::embedded_strike(&crate::sfnt_table(tf, b"EBLC"), &crate::sfnt_table(tf, b"EBSC"), &gasp, real)
    {
        return None;
    }
    if gasp_version(&gasp) >= Some(1)
        && let Some((_, _, flags)) = crate::gasp_range(&gasp, gdi.round() as i32)
    {
        // GASP_SYMMETRIC_SMOOTHING.
        return Some(if flags & 0x8 != 0 { Mode::Symmetric } else { Mode::Natural });
    }
    if real > 20.0 || !is_hinted(&crate::sfnt_table(tf, b"maxp")) {
        Some(Mode::Symmetric)
    } else {
        Some(Mode::Natural)
    }
}

fn gasp_version(gasp: &[u8]) -> Option<u16> {
    gasp.get(0..2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

/// `is_hinted` (:109-122): `maxp` версии 1.0 с ненулевым `maxSizeOfInstructions`.
fn is_hinted(maxp: &[u8]) -> bool {
    maxp.len() >= 32 && maxp[0..4] == [0, 1, 0, 0] && maxp[26..28] != [0, 0]
}

/// Покрытие маски до таблицы: взвешенное число выборок внутри контура, `0..=full`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Coverage {
    pub left: i32,
    pub top: i32,
    pub width: usize,
    pub height: usize,
    /// На пиксель: выборки каналов R, G, B.
    pub counts: Vec<[u16; 3]>,
    /// Вес выборок канала при полном покрытии.
    pub full: u16,
}

impl Coverage {
    /// Альфа-текстура ClearType 3x1 -> A8 (`RGBToA8`): каналы в байты, среднее с отбрасыванием.
    pub fn gray(&self) -> Vec<u8> {
        let full = u32::from(self.full);
        self.counts
            .iter()
            .map(|c| {
                let ch = |k: u16| (u32::from(k) * 255 + full / 2) / full;
                ((ch(c[0]) + ch(c[1]) + ch(c[2])) / 3) as u8
            })
            .collect()
    }
}

/// Отрезки контура в координатах устройства (заливка non-zero, как у глифов TrueType/CFF).
struct Edges(Vec<(Point, Point)>);

impl Edges {
    fn from_path(path: &Path, m: &Matrix) -> Edges {
        const TOL: f32 = 1.0 / 256.0;
        let mut out = Vec::new();
        let map = |p: Point| m.map_point(p);
        let mut it = sk::path::Iter::new(path, true);
        while let Some((verb, pts)) = it.next() {
            let pts: Vec<Point> = pts.into_iter().map(map).collect();
            match verb {
                Verb::Line => out.push((pts[0], pts[1])),
                Verb::Quad | Verb::Conic => {
                    let w = if verb == Verb::Conic { it.conic_weight().unwrap_or(1.0) } else { 1.0 };
                    let d = (pts[0] - pts[1] * 2.0 + pts[2]).length() / 4.0;
                    let n = ((d / TOL).sqrt().ceil() as usize).clamp(1, 1024);
                    let mut prev = pts[0];
                    for i in 1..=n {
                        let t = i as f32 / n as f32;
                        let (a, b, c) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t) * w, t * t);
                        let s = a + b + c;
                        let p = Point::new(
                            (pts[0].x * a + pts[1].x * b + pts[2].x * c) / s,
                            (pts[0].y * a + pts[1].y * b + pts[2].y * c) / s,
                        );
                        out.push((prev, p));
                        prev = p;
                    }
                }
                Verb::Cubic => {
                    let d1 = (pts[0] - pts[1] * 2.0 + pts[2]).length();
                    let d2 = (pts[1] - pts[2] * 2.0 + pts[3]).length();
                    let d = d1.max(d2) * 0.75;
                    let n = ((d / TOL).sqrt().ceil() as usize).clamp(1, 1024);
                    let mut prev = pts[0];
                    for i in 1..=n {
                        let t = i as f32 / n as f32;
                        let u = 1.0 - t;
                        let (a, b, c, e) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                        let p = Point::new(
                            pts[0].x * a + pts[1].x * b + pts[2].x * c + pts[3].x * e,
                            pts[0].y * a + pts[1].y * b + pts[2].y * c + pts[3].y * e,
                        );
                        out.push((prev, p));
                        prev = p;
                    }
                }
                _ => {}
            }
        }
        Edges(out)
    }

    /// Отрезки `[a, b]` по `x`, где строка `y` внутри контура по правилу non-zero или на его
    /// границе: объединение пересечений по правилам `lo <= y < hi` и `lo < y <= hi` (выборка на
    /// горизонтальной кромке — внутри с обеих сторон, как у DirectWrite).
    fn spans(&self, y: f32, out: &mut Vec<(f32, f32)>) {
        out.clear();
        for upper in [false, true] {
            let mut xs: Vec<(f32, i32)> = Vec::new();
            for (p, q) in &self.0 {
                let (lo, hi, dir) = if p.y < q.y { (p, q, 1) } else { (q, p, -1) };
                let hit = if upper { lo.y < y && y <= hi.y } else { lo.y <= y && y < hi.y };
                if hit {
                    let t = (y - lo.y) / (hi.y - lo.y);
                    xs.push((lo.x + (hi.x - lo.x) * t, dir));
                }
            }
            xs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut w = 0;
            let mut start = 0.0;
            for (x, d) in xs {
                let nw = w + d;
                if w == 0 && nw != 0 {
                    start = x;
                } else if w != 0 && nw == 0 && x > start {
                    out.push((start, x));
                }
                w = nw;
            }
        }
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut merged: Vec<(f32, f32)> = Vec::with_capacity(out.len());
        for &(a, b) in out.iter() {
            match merged.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        *out = merged;
    }
}

/// Покрытие контура `path`, перенесённого матрицей `m` в пиксели устройства (начало маски —
/// целые координаты, дробная часть сдвига уже в `m`), в режиме `mode`: по x — выборки
/// [`DW_X_SAMPLES`] и окна каналов, по y — строки выборки с весами [`y_weights`]. Выборка на
/// кромке контура — внутри (по пикселям Chrome Windows, по x и по y).
pub(crate) fn coverage(path: &Path, m: &Matrix, mode: Mode) -> Option<Coverage> {
    let edges = Edges::from_path(path, m);
    let b = m.map_rect(path.bounds()).0;
    if edges.0.is_empty() || b.is_empty() {
        return None;
    }
    let wy = y_weights(mode);
    let ys = wy.len();
    let n = DW_X_SAMPLES;
    // Фильтр каналов выходит за контур на треть пикселя с каждой стороны.
    let left = b.left.floor() as i32 - 1;
    let right = b.right.ceil() as i32 + 1;
    let top = b.top.floor() as i32 - 1;
    let bottom = b.bottom.ceil() as i32 + 1;
    let width = (right - left) as usize;
    let height = (bottom - top) as usize;
    let samples = width * n as usize;
    // Выборки строки: сумма весов строк выборки внутри для каждой выборки по x.
    let mut row = vec![0u16; samples];
    let mut spans = Vec::new();
    let mut counts = vec![[0u16; 3]; width * height];
    for py in 0..height {
        row.iter_mut().for_each(|v| *v = 0);
        for (sy, &w) in wy.iter().enumerate() {
            let y = (top + py as i32) as f32 + (sy as f32 + 0.5) / ys as f32;
            edges.spans(y, &mut spans);
            for &(a, b) in &spans {
                // Выборка j — в точке left + (j + 0.5) / n; концы отрезка включены.
                let j0 = ((a - left as f32) * n as f32 - 0.5).ceil().max(0.0) as usize;
                let j1 = (((b - left as f32) * n as f32 - 0.5).floor() + 1.0).clamp(0.0, samples as f32) as usize;
                for v in row.iter_mut().take(j1).skip(j0) {
                    *v += w;
                }
            }
        }
        for px in 0..width {
            let c = &mut counts[py * width + px];
            for (ch, off) in [-2i32, 0, 2].into_iter().enumerate() {
                let from = px as i32 * n + off;
                c[ch] = (from..from + n)
                    .filter(|&j| j >= 0 && (j as usize) < samples)
                    .map(|j| row[j as usize])
                    .sum();
            }
        }
    }
    let full = n as u16 * wy.iter().sum::<u16>();
    Some(Coverage { left, top, width, height, counts, full })
}

/// Контраст и гамма предсмешивания в том виде, в каком их хранит дескриптор strike Skia
/// (`SkScalerContextRec`, src/core/SkScalerContext.h:88-101): контраст — в 1/255 с округлением,
/// гамма — в 1/64 с отбрасыванием, 0 — кривая sRGB.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Preblend {
    contrast: u8,
    gamma: u8,
}

impl Default for Preblend {
    /// Chrome Windows (skia/BUILD.gn: `SK_GAMMA_CONTRAST=1.0`, `SK_GAMMA_SRGB`).
    fn default() -> Preblend {
        Preblend::new(None, None)
    }
}

impl Preblend {
    /// Контраст `0..=1` и гамма `0..4` (`SkSurfaceProps`); `None` — значение Chrome Windows.
    pub(crate) fn new(contrast: Option<f64>, gamma: Option<f64>) -> Preblend {
        Preblend {
            contrast: (contrast.unwrap_or(1.0) as f32 * 255.0 + 0.5) as u8,
            gamma: (gamma.unwrap_or(0.0) as f32 * 64.0) as u8,
        }
    }

    fn contrast(self) -> f32 {
        f32::from(self.contrast) / 255.0
    }

    /// `SkColorSpaceLuminance::Fetch` (SkMaskGamma.cpp): 0 — sRGB, иначе степень; линейная
    /// кривая Skia (гамма 1) — та же степень с показателем 1.
    fn value_to_luma(self, v: f32) -> f32 {
        if self.gamma != 0 {
            v.powf(f32::from(self.gamma) / 64.0)
        } else if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }

    fn luma_to_value(self, v: f32) -> f32 {
        if self.gamma != 0 {
            v.powf(1.0 / (f32::from(self.gamma) / 64.0))
        } else if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    }
}

/// `SkTMaskGamma_build_correcting_lut`.
fn correcting_lut(src_i: u8, preblend: Preblend) -> [u8; 256] {
    let src = f32::from(src_i) / 255.0;
    let lin_src = preblend.value_to_luma(src);
    let dst = 1.0 - src;
    let lin_dst = preblend.value_to_luma(dst);
    let adjusted = preblend.contrast() * lin_dst;
    let mut table = [0u8; 256];
    for (i, t) in table.iter_mut().enumerate() {
        let raw = i as f32 / 255.0;
        let srca = raw + (1.0 - raw) * adjusted * raw;
        let v = if (src - dst).abs() < 1.0 / 256.0 {
            255.0 * srca
        } else {
            let lin_out = lin_src * srca + (1.0 - srca) * lin_dst;
            let out = preblend.luma_to_value(lin_out);
            255.0 * ((out - dst) / (src - dst))
        };
        // sk_float_round2int: floor(x + 0.5).
        *t = (v + 0.5).floor() as u8;
    }
    table
}

/// `SkMaskGamma::CanonicalColor` для канала: 3 бита яркости, растянутые на байт.
fn canonical(c: u8) -> u8 {
    let i = c >> 5;
    (i << 5) | (i << 2) | (i >> 1)
}

/// Яркость, по которой выбирается таблица A8: `ComputeLuminanceColor` (краска со
/// шейдером -> серый 0.5), `setLuminanceColor` (канонизация каналов), `PreprocessRec`
/// (`SkComputeLuminance`) и снова канонизация.
pub(crate) fn luminance(paint: &Paint) -> u8 {
    let c = if paint.shader().is_some() { Color::from_rgb(128, 128, 128) } else { paint.color().with_a(255) };
    let (r, g, b) = (canonical(c.r()), canonical(c.g()), canonical(c.b()));
    let l = (u32::from(r) * 54 + u32::from(g) * 183 + u32::from(b) * 19) >> 8;
    canonical(l as u8)
}

/// Субпиксельное положение по x (`SkPackedGlyphID`, 4 позиции) и целое начало глифа:
/// к позиции прибавляется половина шага выборки (1/8 по x, 1/2 по y), затем пол.
fn place(p: Point, subpixel: bool) -> (Point, f32) {
    let hx = if subpixel { 1.0 / 8.0 } else { 0.5 };
    let (x, y) = (p.x + hx, p.y + 0.5);
    let (fx, fy) = (x.floor(), y.floor());
    let sub = if subpixel { ((x - fx) * 4.0).floor() / 4.0 } else { 0.0 };
    (Point::new(fx, fy), sub)
}

/// Сдвиг глифа в текстуре DirectWrite: субпиксельное положение Skia (`fXform.dx`,
/// `generateDWMetrics`) ложится на сетку выборок 1/6 с округлением половины вверх — по
/// пикселям Chrome Windows (сдвиги 0, 1/4, 1/2, 3/4 дают 0, 2, 3, 5 выборок).
fn sample_offset(sub: f32) -> f32 {
    (sub * DW_X_SAMPLES as f32 + 0.5).floor() / DW_X_SAMPLES as f32
}

/// Предел кеша масок: `SK_DEFAULT_FONT_CACHE_LIMIT` (src/core/SkStrikeCache.cpp), 2 МБ.
const CACHE_BYTES: usize = 2 << 20;
/// Учёт записи сверх пикселей маски (ключ, образ, узел таблицы).
const ENTRY_BYTES: usize = 96;

/// Ключ маски: гарнитура (`uniqueID`), размер и масштаб устройства, глиф, сдвиг в выборках,
/// яркость, контраст и гамма таблицы — как дескриптор strike Skia плюс `SkPackedGlyphID`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    face: u32,
    size: u32,
    sx: u32,
    sy: u32,
    glyph: GlyphId,
    offset: u8,
    luminance: u8,
    preblend: Preblend,
}

/// Готовая маска глифа в координатах от начала глифа на устройстве.
#[derive(Clone)]
enum Glyph {
    /// Пустой контур.
    Empty,
    /// Больше атласа (`SkGlyph::FitsInAtlas`): рисуется контуром.
    Big,
    /// Покрытие A8 построчно, `left`/`top` — от целого начала глифа.
    Mask { left: i32, top: i32, width: i32, height: i32, data: Rc<[u8]> },
}

impl Glyph {
    fn bytes(&self) -> usize {
        ENTRY_BYTES + if let Glyph::Mask { data, .. } = self { data.len() } else { 0 }
    }
}

#[derive(Default)]
struct Generation {
    glyphs: HashMap<GlyphKey, Glyph>,
    /// Режим по (гарнитура, размер по вертикали): чтение таблиц `gasp`/`EBLC`/`maxp` дорого.
    modes: HashMap<(u32, u32), Option<Mode>>,
    /// Интерпретатор инструкций по (гарнитура, размер по вертикали); `None` — контур без хинтинга.
    hinters: HashMap<(u32, u32), Option<Rc<Hinter>>>,
    bytes: usize,
}

/// Кеш масок DirectWrite одного набора шрифтов (`Fonts`), как strike cache Skia: память
/// ограничена [`CACHE_BYTES`]. Два поколения: заполненное наполовину текущее становится
/// старым, прежнее старое освобождается; найденное в старом переносится в текущее — давно
/// не использованное уходит первым.
#[derive(Default)]
pub(crate) struct Cache {
    cur: Generation,
    old: Generation,
    /// Контраст и гамма новых масок: настройки набора шрифтов.
    preblend: Preblend,
    /// Таблицы предсмешивания по яркости (8 канонических уровней), контрасту и гамме.
    luts: HashMap<(u8, Preblend), [u8; 256]>,
}

impl Cache {
    pub(crate) fn new(preblend: Preblend) -> Cache {
        Cache { preblend, ..Cache::default() }
    }

    /// Модель ни разу не применялась: режим гарнитуры не спрашивали ([`draw_glyphs`]).
    #[cfg(test)]
    pub(crate) fn is_unused(&self) -> bool {
        self.cur.modes.is_empty() && self.old.modes.is_empty()
    }

    fn charge(&mut self, bytes: usize) {
        self.cur.bytes += bytes;
        if self.cur.bytes > CACHE_BYTES / 2 {
            self.old = std::mem::take(&mut self.cur);
        }
    }

    fn mode(&mut self, tf: &sk::Typeface, real: f32) -> Option<Mode> {
        let key = (tf.unique_id(), real.to_bits());
        if let Some(&m) = self.cur.modes.get(&key) {
            return m;
        }
        let m = match self.old.modes.remove(&key) {
            Some(m) => m,
            None if has_unported_color_tables(tf) => None,
            // FontPlatformData::SetupSkFont: встроенный растр, кроме блок-листа.
            None => mode(tf, real, !crate::avoids_embedded_bitmaps(tf)),
        };
        self.cur.modes.insert(key, m);
        self.charge(ENTRY_BYTES);
        m
    }

    /// Интерпретатор для режима `mode`, выбранного [`Cache::mode`] по тем же гарнитуре и размеру.
    fn hinter(&mut self, tf: &sk::Typeface, real: f32, mode: Mode) -> Option<Rc<Hinter>> {
        let key = (tf.unique_id(), real.to_bits());
        if let Some(h) = self.cur.hinters.get(&key) {
            return h.clone();
        }
        let h = match self.old.hinters.remove(&key) {
            Some(h) => h,
            None => Hinter::new(tf, render_size(tf, real, mode), mode == Mode::Symmetric).map(Rc::new),
        };
        self.cur.hinters.insert(key, h.clone());
        self.charge(ENTRY_BYTES);
        h
    }

    fn lut(&mut self, luminance: u8, preblend: Preblend) -> &[u8; 256] {
        self.luts.entry((luminance, preblend)).or_insert_with(|| correcting_lut(luminance, preblend))
    }

    fn glyph(&mut self, key: GlyphKey, make: impl FnOnce(&[u8; 256]) -> Glyph) -> Glyph {
        if let Some(g) = self.cur.glyphs.get(&key) {
            return g.clone();
        }
        let g = match self.old.glyphs.remove(&key) {
            Some(g) => g,
            None => make(self.lut(key.luminance, key.preblend)),
        };
        self.cur.glyphs.insert(key, g.clone());
        self.charge(g.bytes());
        g
    }
}

/// Цветные таблицы, кроме `COLR`: `generateMetrics` (:1788-1815) идёт COLRv1 -> COLRv0 -> SVG
/// -> PNG -> маска DW; глифы `COLR` выбираются по глифу ([`crate::colr::is_color_glyph`]),
/// `SVG `/`CBDT`/`sbix` не перенесены — у такой гарнитуры модель не применяется вовсе (долг).
fn has_unported_color_tables(tf: &sk::Typeface) -> bool {
    let color = [*b"CBDT", *b"sbix", *b"SVG "].map(u32::from_be_bytes);
    tf.read_table_tags().is_some_and(|tags| tags.iter().any(|t| color.contains(t)))
}

/// `fTextSizeRender` конструктора (:357-386): `NATURAL_SYMMETRIC` (`gasp` версии 1 или больше
/// 20 px / без инструкций) — размер устройства `realTextSize`; `NATURAL` при `gasp` версии 1 —
/// тоже `realTextSize`, иначе (шрифт с инструкциями, до 20 px) — `gdiTextSize`.
fn render_size(tf: &sk::Typeface, real: f32, mode: Mode) -> f32 {
    if mode == Mode::Symmetric {
        return real;
    }
    let gdi = (real * 64.0).round() / 64.0;
    let gdi = if gdi == 0.0 { 1.0 } else { gdi };
    let gasp = crate::sfnt_table(tf, b"gasp");
    if gasp_version(&gasp) >= Some(1) && crate::gasp_range(&gasp, gdi.round() as i32).is_some() { real } else { gdi }
}

/// Контур глифа с инструкциями TrueType (`DWRITE_GRID_FIT_MODE_ENABLED`, :395-403: хинтинг
/// профиля не `none`) — интерпретатор skrifa в режиме ClearType (ADR 152): цель `Lcd` (текстура
/// `CLEARTYPE_3x1`), симметричное сглаживание (`GETINFO`, бит 11) — только в `NATURAL_SYMMETRIC`,
/// x-движения подавлены (`preserve_linear_metrics`). Ppem шрифтов с флагом `head` «целый ppem»
/// округляет сам skrifa. Только `glyf`; данные шрифта — общие с гарнитурой.
struct Hinter {
    data: sk::Data,
    index: u32,
    instance: HintingInstance,
}

impl Hinter {
    /// Экземпляр при ppem `size` (`fTextSizeRender`) в точке вариаций гарнитуры.
    fn new(tf: &sk::Typeface, size: f32, symmetric_rendering: bool) -> Option<Hinter> {
        let _t = crate::stages::span(crate::stages::Stage::Hinter);
        let (data, index) = crate::font_file(tf)?;
        let font = FontRef::from_index(data.as_bytes(), index).ok()?;
        let outlines = font.outline_glyphs();
        if outlines.format() != Some(OutlineGlyphFormat::Glyf) {
            return None;
        }
        let position = tf.variation_design_position().unwrap_or_default();
        let location = font.axes().location(position.iter().map(|c| (Tag::from_u32(*c.axis), c.value)));
        let options = HintingOptions {
            engine: Engine::Interpreter,
            target: Target::Smooth { mode: SmoothMode::Lcd, symmetric_rendering, preserve_linear_metrics: true },
        };
        let instance = HintingInstance::new(&outlines, Size::new(size), &location, options).ok()?;
        Some(Hinter { data, index, instance })
    }

    /// Хинтованный контур глифа `g` в пикселях устройства (y вниз); x дополнительно растянут
    /// на `kx` = `sx / sy` (`fSkXform`, `computeMatrices(kVertical)`).
    fn path(&self, g: GlyphId, kx: f32) -> Option<Path> {
        let font = FontRef::from_index(self.data.as_bytes(), self.index).ok()?;
        let glyph = font.outline_glyphs().get(skrifa::GlyphId::from(g))?;
        let mut pen = Pen { path: PathBuilder::new(), kx };
        glyph.draw(DrawSettings::hinted(&self.instance, false), &mut pen).ok()?;
        Some(pen.path.detach())
    }
}

/// Перо skrifa -> путь Skia: y шрифта вверх, устройства — вниз.
struct Pen {
    path: PathBuilder,
    kx: f32,
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.move_to((x * self.kx, -y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line_to((x * self.kx, -y));
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.path.quad_to((cx0 * self.kx, -cy0), (x * self.kx, -y));
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.path.cubic_to((cx0 * self.kx, -cy0), (cx1 * self.kx, -cy1), (x * self.kx, -y));
    }
    fn close(&mut self) {
        self.path.close();
    }
}

/// Маска глифа `g` при масштабе устройства `(sx, sy)` и сдвиге `offset` по x; контур —
/// хинтованный (`hinter`) или, без инструкций, контур Skia.
fn make_glyph(
    font: &Font,
    mode: Mode,
    hinter: Option<&Hinter>,
    g: GlyphId,
    (sx, sy): (f32, f32),
    offset: f32,
    lut: &[u8; 256],
) -> Glyph {
    let _t = crate::stages::span(crate::stages::Stage::GlyphMask);
    let (path, mut m) = match hinter.and_then(|h| h.path(g, sx / sy)) {
        Some(path) => (path, Matrix::new_identity()),
        None => {
            let Some(path) = font.get_path(g) else { return Glyph::Empty };
            (path, Matrix::scale((sx, sy)))
        }
    };
    m.post_translate((offset, 0.0));
    let Some(cov) = coverage(&path, &m, mode) else { return Glyph::Empty };
    // SkGlyph::FitsInAtlas: маска больше 256 px рисуется контуром (SkGlyphRunPainter).
    if cov.width > 256 || cov.height > 256 {
        return Glyph::Big;
    }
    let data = cov.gray().into_iter().map(|v| lut[usize::from(v)]).collect();
    Glyph::Mask { left: cov.left, top: cov.top, width: cov.width as i32, height: cov.height as i32, data }
}

/// Границы текстуры глифа по x для `SkFont::getBounds` (measureText): `generateMetrics` ->
/// `generateDWMetrics` (SkScalerContext_win_dw.cpp:1540-1620) берёт целый `RECT`
/// `GetAlphaTextureBounds(CLEARTYPE_3x1)` при субпиксельном сдвиге 0 (`SkFont::getBounds`
/// без позиции) в обоих режимах (`fRenderingMode`, :1818); модель — [`coverage`]: фильтр каналов по x
/// у `NATURAL` и `NATURAL_SYMMETRIC` один, границы контура расширяются на его охват.
/// `None` — режим, где маску строит не эта модель, или контура нет (цветные таблицы, встроенный растр): остаются границы контура.
pub(crate) fn texture_x_bounds(font: &Font, g: GlyphId) -> Option<(f32, f32)> {
    let tf = font.typeface();
    if has_unported_color_tables(&tf) || crate::colr::is_color_glyph(&tf, g) || mode(&tf, font.size(), !crate::avoids_embedded_bitmaps(&tf)).is_none() {
        return None;
    }
    let b = *font.get_path(g)?.bounds();
    if b.is_empty() {
        return None;
    }
    // Текстура — целые пиксели, до которых достаёт фильтр каналов (`coverage`: ±2 выборки).
    let reach = 2.0 / DW_X_SAMPLES as f32;
    Some(((b.left - reach).floor(), (b.right + reach).ceil()))
}

/// Покрытие `data` (A8, `rect`) краской `paint`, как `SkDraw::drawDevMask`: покрытие задаёт
/// фильтр маски из образа. Иные пути Skia расходятся с покрытием маски на 1-2 уровня:
/// `drawImage` образа A8 смешивает его как альфу, `clipShader` — как покрытие клипа.
fn blit_mask(canvas: &Canvas, data: &[u8], rect: IRect, paint: &mut Paint) {
    let info = ImageInfo::new_a8((rect.width(), rect.height()));
    let Some(image) = sk::images::raster_from_data(&info, sk::Data::new_copy(data), rect.width() as usize) else {
        return;
    };
    let m = Matrix::translate((rect.left as f32, rect.top as f32));
    let Some(shader) = image.to_shader((TileMode::Decal, TileMode::Decal), SamplingOptions::default(), &m) else {
        return;
    };
    #[allow(deprecated)]
    paint.set_mask_filter(MaskFilter::from_shader(shader));
    canvas.draw_irect(rect, paint);
}

/// Маски глифов прогона одним буфером покрытия: глиф дописывается, пока ни один его пиксель с
/// покрытием не ложится на уже занятый, иначе буфер сначала рисуется. Каждый пиксель
/// смешивается с краской столько же раз, с тем же покрытием и в том же порядке, что при
/// отрисовке по глифу (`paintMasks`: маска каждого глифа отдельно; нулевое покрытие пиксель не
/// меняет), а отрисовок меньше, чем глифов. Цена отрисовки фильтром маски растёт с площадью,
/// поэтому буфер не делится на слои.
struct Composer {
    bounds: IRect,
    buf: Vec<u8>,
    dirty: Option<IRect>,
}

impl Composer {
    fn new(bounds: IRect) -> Composer {
        let n = (bounds.width().max(0) * bounds.height().max(0)) as usize;
        Composer { bounds, buf: vec![0; n], dirty: None }
    }

    /// Строки маски `data` (`rect`) с началом каждой в буфере `bounds`.
    fn rows(bounds: IRect, rect: IRect, data: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
        let w = rect.width() as usize;
        let bw = bounds.width() as usize;
        let (dx, dy) = ((rect.left - bounds.left) as usize, (rect.top - bounds.top) as usize);
        data.chunks_exact(w).enumerate().map(move |(y, row)| ((dy + y) * bw + dx, row))
    }

    fn add(&mut self, canvas: &Canvas, paint: &mut Paint, rect: IRect, data: &[u8]) {
        let busy =
            Self::rows(self.bounds, rect, data).any(|(at, row)| row.iter().zip(&self.buf[at..]).any(|(&v, &b)| v != 0 && b != 0));
        if busy {
            self.flush(canvas, paint);
        }
        for (at, row) in Self::rows(self.bounds, rect, data) {
            for (b, &v) in self.buf[at..at + row.len()].iter_mut().zip(row) {
                if v != 0 {
                    *b = v;
                }
            }
        }
        self.dirty = Some(match self.dirty {
            Some(d) => IRect::new(d.left.min(rect.left), d.top.min(rect.top), d.right.max(rect.right), d.bottom.max(rect.bottom)),
            None => rect,
        });
    }

    fn flush(&mut self, canvas: &Canvas, paint: &mut Paint) {
        let Some(d) = self.dirty.take() else { return };
        let mut region = Vec::with_capacity((d.width() * d.height()) as usize);
        let bw = self.bounds.width() as usize;
        for y in d.top..d.bottom {
            let at = (y - self.bounds.top) as usize * bw + (d.left - self.bounds.left) as usize;
            let row = &mut self.buf[at..at + d.width() as usize];
            region.extend_from_slice(row);
            row.fill(0);
        }
        blit_mask(canvas, &region, d, paint);
    }
}

/// Глиф прогона после выбора пути `generateMetrics`.
enum Placed {
    /// Маска DirectWrite.
    Mask(Glyph),
    /// Образ COLR со сдвигом субпикселя по x.
    Color(f32),
}

/// Рисует глифы маской DirectWrite и возвращает `true`. `false` — ничего не нарисовано:
/// глиф не идёт прямой маской (`SkGlyphRunPainter`: перспектива, контур крупнее 256 px; маска
/// с фильтром маски или эффектом пути строится иначе — `SkScalerContext`), модель
/// неприменима (наклон, встроенный растр, цветные таблицы кроме `COLR`) — рисует
/// вызывающий. Глиф с красками `COLR` (`generateMetrics`, :1788-1801) — образом ARGB32
/// ([`crate::colr::draw_glyph`]) в порядке глифов, остальные — маской DW.
pub(crate) fn draw_glyphs(
    canvas: &Canvas,
    cache: &mut Cache,
    font: &Font,
    glyphs: &[GlyphId],
    positions: &[Point],
    paint: &Paint,
) -> bool {
    let ctm = canvas.local_to_device_as_3x3();
    if ctm.has_perspective() || ctm.skew_x() != 0.0 || ctm.skew_y() != 0.0 || ctm.scale_x() <= 0.0 || ctm.scale_y() <= 0.0
    {
        return false;
    }
    // Фильтр маски (тень с размытием) и эффект пути входят в маску глифа (SkScalerContext:
    // `fMaskFilter`, `fGenerateImageFromPath`), обводка строится из контура; фильтр образа
    // применяется к слою всего текста (`AutoLayerForImageFilter`).
    if paint.mask_filter().is_some()
        || paint.path_effect().is_some()
        || paint.image_filter().is_some()
        || paint.style() != sk::paint::Style::Fill
    {
        return false;
    }
    // Без сглаживания DirectWrite рисует ALIASED; полужирность шрифта не моделируется.
    // Искусственные наклон и растяжение (`fSkXform`) перенесены только для образов COLR: в
    // маске DW они не моделируются, прогон с такими глифами рисует вызывающий.
    let tf = font.typeface();
    if font.edging() == sk::font::Edging::Alias
        || font.is_embolden()
        || ((font.skew_x() != 0.0 || font.scale_x() != 1.0) && !glyphs.iter().all(|&g| crate::colr::is_color_glyph(&tf, g)))
    {
        return false;
    }
    // SkStrikeSpec::ShouldDrawAsPath: крупнее 256 px — контуром, не маской.
    if font.size() * ctm.scale_x().max(ctm.scale_y()) > 256.0 {
        return false;
    }
    let Some(mode) = cache.mode(&tf, font.size() * ctm.scale_y()) else { return false };
    let luminance = luminance(paint);
    let mut mask_paint = paint.clone();
    if let Some(shader) = paint.shader() {
        mask_paint.set_shader(shader.with_local_matrix(&ctm));
    }
    let (sx, sy) = (ctm.scale_x(), ctm.scale_y());
    let (face, size) = (tf.unique_id(), font.size().to_bits());
    let hinter = cache.hinter(&tf, font.size() * sy, mode);
    let subpixel = font.is_subpixel();
    canvas.save();
    canvas.reset_matrix();
    let mut placed = Vec::with_capacity(glyphs.len());
    let (mut l, mut t, mut r, mut b) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for (&g, &p) in glyphs.iter().zip(positions) {
        let (origin, sub) = place(ctm.map_point(p), subpixel);
        let at = (origin.x as i32, origin.y as i32);
        if crate::colr::is_color_glyph(&tf, g) {
            placed.push((g, p, at, Placed::Color(sub)));
            continue;
        }
        let offset = sample_offset(sub);
        let key = GlyphKey {
            face,
            size,
            sx: sx.to_bits(),
            sy: sy.to_bits(),
            glyph: g,
            offset: (offset * DW_X_SAMPLES as f32) as u8,
            luminance,
            preblend: cache.preblend,
        };
        let glyph = cache.glyph(key, |lut| make_glyph(font, mode, hinter.as_deref(), g, (sx, sy), offset, lut));
        if let Glyph::Mask { left, top, width, height, .. } = glyph {
            (l, t) = (l.min(at.0 + left), t.min(at.1 + top));
            (r, b) = (r.max(at.0 + left + width), b.max(at.1 + top + height));
        }
        placed.push((g, p, at, Placed::Mask(glyph)));
    }
    let mut composer = Composer::new(if l < r { IRect::new(l, t, r, b) } else { IRect::new_empty() });
    for (g, p, at, glyph) in placed {
        let glyph = match glyph {
            Placed::Mask(glyph) => glyph,
            // `paintMasks`: образ ARGB32 — `drawSprite` в порядке глифов, после уже набранных масок.
            Placed::Color(sub) => {
                composer.flush(canvas, &mut mask_paint);
                crate::colr::draw_glyph(canvas, font, g, (sx, sy), at, sub, paint);
                continue;
            }
        };
        match glyph {
            Glyph::Empty => {}
            Glyph::Big => {
                composer.flush(canvas, &mut mask_paint);
                let Some(path) = font.get_path(g) else { continue };
                canvas.save();
                canvas.set_matrix(&M44::from(ctm));
                canvas.draw_path(&path.make_offset(p), paint);
                canvas.restore();
            }
            Glyph::Mask { left, top, width, height, data } => {
                let rect = IRect::from_xywh(at.0 + left, at.1 + top, width, height);
                composer.add(canvas, &mut mask_paint, rect, &data);
            }
        }
    }
    composer.flush(canvas, &mut mask_paint);
    canvas.restore();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect_path(l: f32, t: f32, r: f32, b: f32) -> Path {
        Path::rect(sk::Rect::new(l, t, r, b), None)
    }

    /// Сумма каналов пикселя — целое число выборок из 18 (6 на канал); внутри контура — все.
    #[test]
    fn natural_coverage_is_eighteenths() {
        let cov = coverage(&rect_path(2.3, 1.2, 7.55, 5.8), &Matrix::new_identity(), Mode::Natural).unwrap();
        assert_eq!(cov.full, 6);
        let mut levels = std::collections::BTreeSet::new();
        for (i, c) in cov.counts.iter().enumerate() {
            let sum = c.iter().sum::<u16>();
            assert!(sum <= 18);
            levels.insert(sum);
            let (x, y) = (cov.left + (i % cov.width) as i32, cov.top + (i / cov.width) as i32);
            if (4..=5).contains(&x) && (2..=4).contains(&y) {
                assert_eq!(sum, 18, "({x}, {y})");
            }
        }
        assert!(levels.len() > 2, "{levels:?}");
        // NATURAL: строка выборки — центр пикселя, строки 1 (центр 1.5) .. 5 (5.5).
        let rows: Vec<i32> = (0..cov.height)
            .filter(|&r| cov.counts[r * cov.width..(r + 1) * cov.width].iter().any(|c| c[1] > 0))
            .map(|r| cov.top + r as i32)
            .collect();
        assert_eq!(rows, vec![1, 2, 3, 4, 5]);
    }

    /// `NATURAL_SYMMETRIC`: строки выборки 0.1/0.3/0.5/0.7/0.9 с весами 4/9/10/9/4 (из 36) —
    /// кромка на 1.4 покрывает в строке 1 выборки 1.5, 1.7, 1.9: 10 + 9 + 4 = 23 из 36.
    #[test]
    fn symmetric_coverage_weights_rows() {
        let cov = coverage(&rect_path(1.0, 1.4, 9.0, 3.0), &Matrix::new_identity(), Mode::Symmetric).unwrap();
        assert_eq!(cov.full, 216);
        let at = |x: i32, y: i32| cov.counts[(y - cov.top) as usize * cov.width + (x - cov.left) as usize];
        assert_eq!(at(4, 1), [138, 138, 138]);
        assert_eq!(at(4, 2), [216, 216, 216]);
        assert_eq!(at(4, 3), [0, 0, 0]);
        // Левый край на целом x: каналы видят 4/6, 6/6, 6/6 выборок по x.
        assert_eq!(at(1, 2), [144, 216, 216]);
        // Та же кромка в NATURAL — одна выборка в центре строки (1.5): строка 1 покрыта целиком.
        let nat = coverage(&rect_path(1.0, 1.4, 9.0, 3.0), &Matrix::new_identity(), Mode::Natural).unwrap();
        assert_eq!(nat.counts[(1 - nat.top) as usize * nat.width + (4 - nat.left) as usize], [6, 6, 6]);
    }

    /// Выборка ровно на кромке — внутри с обеих сторон (по x и по y): прямоугольник
    /// x 1.25..3.25 (выборки 7.5/6 и 19.5/6), y 1.5..2.5 (центры строк 1 и 2).
    #[test]
    fn coverage_includes_samples_on_edges() {
        let cov = coverage(&rect_path(1.25, 1.5, 3.25, 2.5), &Matrix::new_identity(), Mode::Natural).unwrap();
        let at = |x: i32, y: i32| cov.counts[(y - cov.top) as usize * cov.width + (x - cov.left) as usize];
        // Выборки по x внутри: 7..=19 (13 штук); строки 1 и 2 — обе.
        let total = |y: i32| (cov.left..cov.left + cov.width as i32).map(|x| at(x, y)[1]).sum::<u16>();
        assert_eq!(total(1), 13);
        assert_eq!(total(2), 13);
        assert_eq!(total(0) + total(3), 0);
    }

    /// Зеркальный контур даёт зеркальную маску: фильтр каналов симметричен.
    #[test]
    fn coverage_is_mirror_symmetric() {
        let a = coverage(&rect_path(1.2, 0.0, 4.5, 3.0), &Matrix::new_identity(), Mode::Natural).unwrap();
        // Отражение x -> 10 - x.
        let b = coverage(&rect_path(5.5, 0.0, 8.8, 3.0), &Matrix::new_identity(), Mode::Natural).unwrap();
        let sum = |c: &Coverage, x: i32, y: i32| -> u16 {
            let (cx, cy) = (x - c.left, y - c.top);
            if cx < 0 || cy < 0 || cx as usize >= c.width || cy as usize >= c.height {
                return 0;
            }
            c.counts[cy as usize * c.width + cx as usize].iter().sum()
        };
        for y in -1..4 {
            for x in -2..12 {
                assert_eq!(sum(&a, x, y), sum(&b, 9 - x, y), "({x}, {y})");
            }
        }
    }

    /// Серое A8: каналы в байты с округлением, среднее с отбрасыванием (`RGBToA8`).
    #[test]
    fn gray_rounds_channels_then_truncates() {
        let cov = Coverage { left: 0, top: 0, width: 3, height: 1, counts: vec![[6, 6, 6], [1, 0, 0], [2, 1, 0]], full: 6 };
        // round(255/6) = 43, round(510/6) = 85: (43 + 0 + 0) / 3 = 14, (85 + 43) / 3 = 42.
        assert_eq!(cov.gray(), vec![255, 14, 42]);
    }

    /// Таблица для чёрного и белого текста: концы на месте, монотонна; значения совпадают с
    /// уровнями пикселей Chrome Windows (чёрный по прозрачному: 57 -> 51, 241 -> 245).
    #[test]
    fn lut_values() {
        let t = correcting_lut(0, Preblend::default());
        assert_eq!((t[0], t[255]), (0, 255));
        assert!(t.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!((t[57], t[128], t[241]), (51, 119, 245));
        let w = correcting_lut(255, Preblend::default());
        assert_eq!((w[57], w[128], w[241]), (130, 188, 249));
    }

    /// Таблицы целиком — как у самой Skia: значения сняты программой, собранной с
    /// `src/core/SkMaskGamma.cpp` (`SkTMaskGamma_build_correcting_lut`), уровни 57, 128, 241 и
    /// FNV-1a всех 256 байт. Контраст 0 с гаммой 1 — тождество (`linear_gamma`).
    #[test]
    fn preblend_tables_match_skia() {
        let fnv = |t: &[u8; 256]| t.iter().fold(2_166_136_261u32, |h, &b| (h ^ u32::from(b)).wrapping_mul(16_777_619));
        for (contrast, gamma, src, levels, hash) in [
            (1.0, 0.0, 0, (51, 119, 245), 0x0cc7_ae7d),
            (1.0, 0.0, 73, (54, 124, 240), 0x7822_35d2),
            (1.0, 0.0, 146, (73, 149, 245), 0xa7ba_74cd),
            (1.0, 0.0, 255, (130, 188, 249), 0xf7ac_d47e),
            (0.5, 0.0, 0, (39, 91, 208), 0xd48b_7cc8),
            (0.0, 1.0, 73, (57, 128, 241), 0x90a4_58c5),
            (1.0, 1.0, 0, (101, 192, 254), 0x22c2_7905),
            (0.2, 1.2, 0, (57, 125, 236), 0xddd0_6c52),
            (0.2, 1.2, 255, (72, 143, 243), 0x04cf_cc16),
            (0.5, 2.2, 73, (48, 112, 235), 0x82a8_5b2c),
            (0.5, 2.2, 146, (69, 144, 244), 0xdabc_2300),
            (1.0, 3.9, 0, (31, 77, 198), 0xdc13_a91d),
            (1.0, 3.9, 255, (174, 214, 251), 0x9b84_ea14),
        ] {
            let t = correcting_lut(src, Preblend::new(Some(contrast), Some(gamma)));
            assert_eq!((t[0], t[255]), (0, 255), "{contrast} {gamma} {src}");
            assert_eq!(((t[57], t[128], t[241]), fnv(&t)), (levels, hash), "{contrast} {gamma} {src}");
        }
    }

    /// Поля нет — значение Chrome Windows; значения ложатся на сетку дескриптора Skia, гамма у
    /// самой границы (в f32 уже 4.0) остаётся последней ступенью.
    #[test]
    fn preblend_steps() {
        assert_eq!(Preblend::default(), Preblend::new(Some(1.0), Some(0.0)));
        assert_eq!(Preblend::new(Some(0.5), Some(1.2)), Preblend { contrast: 128, gamma: 76 });
        assert_eq!(Preblend::new(Some(0.0), Some(1.0 / 65.0)), Preblend { contrast: 0, gamma: 0 });
        assert_eq!(Preblend::new(None, Some(3.999_999_999)), Preblend { contrast: 255, gamma: 255 });
    }

    /// Чем текст отличается от прямого системного шрифта профиля Windows.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Case {
        Plain,
        Rotated,
        /// `scale(-1, 1)`.
        Mirrored,
        SyntheticBold,
        SyntheticItalic,
        /// Встроенный растр на этом размере (`EBLC`): маску DW модель не строит.
        EmbeddedBitmap,
        /// Веб-шрифт, который строит Fontations (`fontations_web_face`).
        Fontations,
        /// Обводка: только холст.
        Stroke,
        /// `fonts.antialiasing`: `grayscale` и `none`.
        Grayscale,
        NoAntialiasing,
        /// Размытая тень; сам текст — за краем.
        BlurredShadow,
        LinuxProfile,
    }

    impl Case {
        /// Рисуется ли хоть один глиф маской DirectWrite.
        fn masked(self, canvas: bool) -> bool {
            match self {
                Case::Plain => true,
                // Страница берёт маски только при `Edging::SubpixelAntiAlias` (`raster::draw_text`). У тени
                // холста маской нарисован сам текст.
                Case::Grayscale | Case::BlurredShadow => canvas,
                _ => false,
            }
        }
    }

    /// Текст «Quick Ящик» шрифтом DejaVu Serif на холсте или странице; контраст и гамма — поля профиля.
    fn text_pixels(case: Case, canvas: bool, contrast: Option<f64>, gamma: Option<f64>) -> crate::Pixels {
        use untra_profile::types::Antialiasing;
        crate::testfonts::setup();
        let windows = case != Case::LinuxProfile;
        let load = |name: &str| {
            let path = format!("{}/../profile/examples/{name}.json", env!("CARGO_MANIFEST_DIR"));
            untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap().fonts
        };
        let linux = crate::Fonts::new(&load("linux-x64-cft157-ref")).unwrap();
        let q = crate::FontQuery { families: &["DejaVu Serif"], size_px: 15.0, weight: 400, italic: false };
        let mut tf = linux.font(&q).unwrap().font.typeface();
        if case == Case::EmbeddedBitmap {
            let eblc = crate::embedded_strike_tests::eblc(15, 4, 4671);
            let data = crate::strike_memo_tests::with_table(&crate::font_file(&tf).unwrap().0, b"EBLC", &eblc);
            tf = sk::FontMgr::new().new_from_data(sk::Data::new_copy(&data), None).unwrap();
            assert!(crate::has_embedded_strike(&tf, 15.0));
        }
        let mut settings = load(if windows { "windows-x64-cft157-ref" } else { "linux-x64-cft157-ref" });
        (settings.text_contrast, settings.text_gamma) = (contrast, gamma);
        match case {
            Case::Grayscale => settings.antialiasing = Antialiasing::Grayscale,
            Case::NoAntialiasing => settings.antialiasing = Antialiasing::None,
            _ => {}
        }
        let fonts = crate::Fonts::new(&settings).unwrap().windows_rules(windows);
        let mut font = fonts.font_of("DejaVu Serif", tf, 15.0);
        font.font.set_embolden(case == Case::SyntheticBold);
        font.font.set_skew_x(if case == Case::SyntheticItalic { -0.25 } else { 0.0 });
        font.fontations = case == Case::Fontations;
        // Строки матрицы: x' = a·x + c·y + e, y' = b·x + d·y + f.
        let [a, b, c, d, e, f] = match case {
            Case::Rotated => [0.995, 0.0998, -0.0998, 0.995, 0.0, 0.0],
            Case::Mirrored => [-1.0, 0.0, 0.0, 1.0, 120.0, 0.0],
            _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0f64],
        };
        let (text, x, baseline) = ("Quick Ящик", 4.3, 20.0);
        let pixels = if canvas {
            let mut g = crate::Canvas2D::with_raster(120, 40, crate::CanvasRaster::Cpu, windows).unwrap();
            g.transform(a as f32, b as f32, c as f32, d as f32, e as f32, f as f32);
            let away = if case == Case::BlurredShadow { 400.0 } else { 0.0 };
            if away != 0.0 {
                g.set_shadow(away, 0.0, 2.0, crate::Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 });
            }
            g.fill_text(&font, text, x - away, baseline, case == Case::Stroke);
            g.snapshot().unwrap()
        } else {
            let (text, spacing) = (text.to_string(), crate::Spacing::default());
            let item = if case == Case::BlurredShadow {
                let layer = crate::ShadowLayer { blur: 2.0, color: [0.0, 0.0, 0.0, 1.0], ..Default::default() };
                crate::Item::Shadow(crate::Shadow::Text { font, text, x, baseline, spacing, layer })
            } else {
                crate::Item::Text { font, text, x, baseline, color: crate::Rgba::new(0, 0, 0, 255), spacing }
            };
            let matrix = Box::new([a, c, e, b, d, f, 0.0, 0.0, 1.0]);
            let items = match case {
                Case::Rotated | Case::Mirrored => vec![crate::Item::PushTransform(matrix), item, crate::Item::PopTransform],
                _ => vec![item],
            };
            let white = Some(crate::Rgba::new(255, 255, 255, 255));
            crate::rasterize(&crate::DisplayList { items }, crate::Rect::new(0.0, 0.0, 120.0, 40.0), 1.0, white).unwrap()
        };
        assert!(pixels.data().iter().any(|&v| v != pixels.data()[0]), "{case:?}, холст {canvas}: пусто");
        assert_eq!(!fonts.dw_masks.borrow().cur.glyphs.is_empty(), case.masked(canvas), "{case:?}, холст {canvas}");
        pixels
    }

    /// Контраст и гамма порознь меняют пиксели текста и холста, и страницы; повтор — те же.
    #[test]
    fn preblend_reaches_canvas_and_page() {
        for (case, canvas) in [(Case::Plain, true), (Case::Plain, false), (Case::Grayscale, true)] {
            let draw = |contrast, gamma| text_pixels(case, canvas, contrast, gamma);
            let base = draw(None, None);
            assert_eq!(base, draw(Some(1.0), Some(0.0)), "{case:?}, холст {canvas}");
            let (contrast, gamma) = (draw(Some(0.2), None), draw(None, Some(2.2)));
            assert_ne!(contrast, base, "{case:?}, холст {canvas}");
            assert_ne!(gamma, base, "{case:?}, холст {canvas}");
            assert_ne!(gamma, contrast, "{case:?}, холст {canvas}");
            assert_eq!(contrast, draw(Some(0.2), None), "{case:?}, холст {canvas}");
        }
    }

    #[track_caller]
    fn same_with_any_preblend(case: Case, canvas: bool) {
        let base = text_pixels(case, canvas, None, None);
        for (contrast, gamma) in [(Some(0.2), None), (None, Some(2.2)), (Some(0.0), Some(1.0))] {
            assert!(text_pixels(case, canvas, contrast, gamma) == base, "{case:?}, холст {canvas}: {contrast:?} {gamma:?}");
        }
    }

    /// Известный предел, а не поведение Chrome: этот текст рисует Skia с контрастом и гаммой
    /// поверхности, а поля профиля до поверхностей не доведены (долг — crates/gfx/SPEC.md,
    /// `fonts.text_contrast`). Когда дойдут, случаи переносятся в `preblend_reaches_canvas_and_page`.
    #[test]
    fn known_limit_skia_text_ignores_profile_preblend() {
        for case in [Case::Rotated, Case::Mirrored, Case::SyntheticBold, Case::SyntheticItalic, Case::EmbeddedBitmap, Case::Fontations] {
            same_with_any_preblend(case, true);
            same_with_any_preblend(case, false);
        }
        same_with_any_preblend(Case::Stroke, true);
        same_with_any_preblend(Case::Grayscale, false);
    }

    /// Не предел: размытую тень Skia рисует без предсмешивания (`SkScalerContext::PreprocessRec`), текст без
    /// сглаживания — двухцветной маской, а с профилем Linux поля не действуют.
    #[test]
    fn preblend_never_applies() {
        for case in [Case::BlurredShadow, Case::NoAntialiasing, Case::LinuxProfile] {
            same_with_any_preblend(case, true);
            same_with_any_preblend(case, false);
        }
    }

    #[test]
    fn luminance_buckets() {
        let mut p = Paint::default();
        p.set_color(Color::BLACK);
        assert_eq!(luminance(&p), 0);
        p.set_color(Color::WHITE);
        assert_eq!(luminance(&p), 255);
        // Красный: каналы канонизируются раньше яркости.
        p.set_color(Color::from_rgb(255, 0, 0));
        assert_eq!(luminance(&p), canonical(((255u32 * 54) >> 8) as u8));
    }

    /// Инструкции шрифта ставят горизонтальные кромки на сетку: у хинтованного «x» DejaVu Serif
    /// 14px верх (x-height) и низ (база) — целые пиксели, у контура Skia без хинтинга верх дробный.
    #[test]
    fn hinted_outline_snaps_horizontal_edges() {
        crate::testfonts::setup();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
        let text = std::fs::read_to_string(path).unwrap();
        let fonts = crate::Fonts::new(&untra_profile::load(&text).unwrap().fonts).unwrap();
        let q = crate::FontQuery { families: &["DejaVu Serif"], size_px: 14.0, weight: 400, italic: false };
        let f = fonts.font(&q).unwrap();
        let tf = f.font.typeface();
        let g = tf.unichar_to_glyph('x' as i32);
        let hinted = *Hinter::new(&tf, 14.0, false).unwrap().path(g, 1.0).unwrap().bounds();
        let plain = *f.font.get_path(g).unwrap().bounds();
        assert_ne!(plain.top, plain.top.round(), "{plain:?}");
        assert_eq!((hinted.top, hinted.bottom), (hinted.top.round(), 0.0), "{hinted:?}");
    }

    /// Неосновной экземпляр `fvar` из каталога шрифтов: интерпретатор получает шрифт, а контур —
    /// этого экземпляра. Программ глифов в Inter VF нет, поэтому эталон — контур Skia той же
    /// гарнитуры без хинтинга (с точностью до сетки 1/64), и он не равен контуру веса 400.
    #[test]
    fn hinter_reads_named_instance_of_variable_font() {
        let sfnt = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/webfont/Inter-VF.subset.ttf")).unwrap();
        let size = 64.0;
        let bounds = |weight: i32| {
            let tf = crate::fontdir::single_file_face(&sfnt, "dwmask", weight);
            let mut font = Font::from_typeface(&tf, size);
            font.set_hinting(sk::FontHinting::None).set_subpixel(true).set_linear_metrics(true);
            let (_, index) = tf.to_font_bytes().unwrap();
            let hinter = Hinter::new(&tf, size, false).unwrap_or_else(|| panic!("вес {weight}, индекс {index:#x}: нет шрифта"));
            (1..tf.count_glyphs() as GlyphId)
                .filter_map(|g| {
                    let plain = *font.get_path(g).filter(|p| !p.is_empty())?.bounds();
                    Some((*hinter.path(g, 1.0).unwrap().bounds(), plain))
                })
                .collect::<Vec<_>>()
        };
        let far = |a: &sk::Rect, b: &sk::Rect| {
            [a.left - b.left, a.top - b.top, a.right - b.right, a.bottom - b.bottom].iter().fold(0.0f32, |m, d| m.max(d.abs()))
        };
        let (regular, black) = (bounds(400), bounds(900));
        assert!(!black.is_empty());
        for (hinted, plain) in regular.iter().chain(&black) {
            assert!(far(hinted, plain) <= 1.0 / 32.0, "{hinted:?} {plain:?}");
        }
        assert!(regular.iter().zip(&black).any(|(r, b)| far(&r.0, &b.0) > 0.5), "{regular:?} {black:?}");
    }

    #[test]
    fn hinted_by_maxp() {
        let mut maxp = vec![0u8; 32];
        maxp[0..4].copy_from_slice(&[0, 1, 0, 0]);
        assert!(!is_hinted(&maxp));
        maxp[27] = 1;
        assert!(is_hinted(&maxp));
        maxp[1] = 0;
        maxp[0..4].copy_from_slice(&[0, 0, 0x50, 0]);
        assert!(!is_hinted(&maxp));
    }

    /// Субпиксель: 4 позиции по x, по y — округление.
    #[test]
    fn subpixel_placement() {
        assert_eq!(place(Point::new(10.0, 20.4), true), (Point::new(10.0, 20.0), 0.0));
        assert_eq!(place(Point::new(10.2, 20.6), true), (Point::new(10.0, 21.0), 0.25));
        assert_eq!(place(Point::new(10.9, 0.0), true), (Point::new(11.0, 0.0), 0.0));
        assert_eq!(place(Point::new(10.6, 0.0), false), (Point::new(11.0, 0.0), 0.0));
    }

    #[test]
    fn offsets_on_sixths() {
        let six: Vec<f32> = [0.0, 0.25, 0.5, 0.75].map(|s| sample_offset(s) * 6.0).to_vec();
        assert_eq!(six, vec![0.0, 2.0, 3.0, 5.0]);
    }

    fn mask(n: i32) -> Glyph {
        Glyph::Mask { left: 0, top: 0, width: n, height: n, data: vec![0u8; (n * n) as usize].into() }
    }

    fn key(glyph: GlyphId) -> GlyphKey {
        GlyphKey { face: 1, size: 0, sx: 0, sy: 0, glyph, offset: 0, luminance: 0, preblend: Preblend::default() }
    }

    /// Маска строится один раз; память кеша ограничена, недавно использованное переживает
    /// смену поколений.
    #[test]
    fn cache_reuses_masks_within_limit() {
        let mut cache = Cache::default();
        let mut made = 0;
        for _ in 0..3 {
            cache.glyph(key(7), |_| {
                made += 1;
                mask(64)
            });
        }
        assert_eq!(made, 1);
        for g in 0..2000 {
            cache.glyph(key(g), |_| mask(64));
            cache.glyph(key(7), |_| panic!("глиф 7 вытеснен"));
            assert!(cache.cur.bytes + cache.old.bytes <= CACHE_BYTES + mask(64).bytes());
        }
        assert!(cache.cur.glyphs.len() + cache.old.glyphs.len() < 2000);
    }

    /// Маски и таблицы разных контраста и гаммы в одном кеше не подменяют друг друга.
    #[test]
    fn cache_keeps_preblends_apart() {
        let mut cache = Cache::default();
        let mut level = |preblend| {
            let made = cache.glyph(GlyphKey { preblend, ..key(7) }, |lut| {
                Glyph::Mask { left: 0, top: 0, width: 1, height: 1, data: vec![lut[128]].into() }
            });
            let Glyph::Mask { data, .. } = made else { panic!("нет маски") };
            data[0]
        };
        let (base, other) = (Preblend::default(), Preblend::new(Some(0.5), Some(2.2)));
        for _ in 0..2 {
            assert_eq!((level(base), level(other)), (119, 93));
        }
    }

    /// Буфер прогона даёт те же пиксели, что маски по глифу, в том числе при наложении глифов,
    /// для цвета с альфой, градиента и режима не src-over.
    #[test]
    fn composed_run_equals_per_glyph_masks() {
        let masks: Vec<(IRect, Vec<u8>)> = [(2, 2, 14, 7), (12, 3, 10, 6), (30, 1, 6, 9), (20, 2, 12, 5)]
            .into_iter()
            .enumerate()
            .map(|(k, (x, y, w, h))| {
                let data = (0..w * h).map(|i| if i % 5 == k as i32 % 5 { 0 } else { ((i * 37 + k as i32 * 11) % 256) as u8 }).collect();
                (IRect::from_xywh(x, y, w, h), data)
            })
            .collect();
        use sk::gradient;
        let colors = [sk::Color4f::from(Color::RED), sk::Color4f::from(Color::BLUE)];
        let grad = gradient::Gradient::new(gradient::Colors::new(&colors, None, TileMode::Clamp, None), gradient::Interpolation::default());
        let shader = gradient::shaders::linear_gradient(((0.0, 0.0), (40.0, 0.0)), &grad, None).unwrap();
        for (gradient, mode) in [(false, sk::BlendMode::SrcOver), (true, sk::BlendMode::SrcOver), (false, sk::BlendMode::Multiply)] {
            let draw = |composed: bool| {
                let dst = ImageInfo::new_n32_premul((40, 12), None);
                let mut s = sk::surfaces::raster(&dst, None, None).unwrap();
                s.canvas().clear(Color::from_argb(200, 30, 160, 90));
                let mut p = Paint::default();
                p.set_color(Color::from_argb(180, 20, 40, 230));
                p.set_blend_mode(mode);
                if gradient {
                    p.set_shader(shader.clone());
                }
                if composed {
                    let mut c = Composer::new(IRect::new(2, 1, 36, 11));
                    for (r, d) in &masks {
                        c.add(s.canvas(), &mut p, *r, d);
                    }
                    c.flush(s.canvas(), &mut p);
                } else {
                    // Маска покрытия по глифу: фильтр маски из образа (blitMask A8).
                    for (r, d) in &masks {
                        let info = ImageInfo::new_a8((r.width(), r.height()));
                        let image = sk::images::raster_from_data(&info, sk::Data::new_copy(d), r.width() as usize).unwrap();
                        let m = Matrix::translate((r.left as f32, r.top as f32));
                        let sh = image.to_shader((TileMode::Decal, TileMode::Decal), SamplingOptions::default(), &m).unwrap();
                        #[allow(deprecated)]
                        p.set_mask_filter(MaskFilter::from_shader(sh));
                        s.canvas().draw_irect(*r, &p);
                    }
                }
                let mut px = vec![0u8; 40 * 12 * 4];
                assert!(s.read_pixels(&dst, &mut px, 40 * 4, (0, 0)));
                px
            };
            assert!(draw(true) == draw(false), "{gradient} {mode:?}");
        }
    }
}
