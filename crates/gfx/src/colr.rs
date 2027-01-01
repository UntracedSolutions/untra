// Copyright (c) 2011 Google Inc. All rights reserved.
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
// Перенесено из Skia fef60e46: src/ports/SkScalerContext_win_dw.cpp (`drawColorV1Paint`,
// `truncateToStopInterpolating`, `drawColorV1Image`, `generateColorV1Image`,
// `generateColorV1PaintBounds`, `generateColorV1Metrics`, ветка цвета `generateMetrics`,
// конструктор — `fTextSizeRender`), src/ports/SkTypeface_win_dw.cpp (`initializePalette`),
// src/core/SkScalerContext.cpp (`SaturateGlyphBounds`), src/core/SkDraw_text.cpp (`paintMasks`:
// образ ARGB32 — `drawSprite`).

//! Цветные глифы COLR профиля Windows: `SkScalerContext_DW` (Skia fef60e46) при
//! `fIsColorFont` для каждого глифа отдельно спрашивает у DirectWrite дерево красок COLRv1
//! (`IDWritePaintReader`, уровень `COLR_V1`): глиф с записью COLR рисуется образом ARGB32,
//! глиф без записи (`paintType NONE`, напр. региональные индикаторы флагов) — маской DW.
//!
//! Читатель DirectWrite закрыт; его элементы (`DWRITE_PAINT_ELEMENT`) восстановлены здесь из
//! таблиц `COLR`/`CPAL` по их документированной форме: координаты в em с осью y вниз, цвета
//! уже разрешены (палитра 0 — `initializePalette`, индекс 0xFFFF — цвет краски, альфа слоя
//! умножена), стопы упорядочены, преобразования любых форматов — одна матрица, углы sweep —
//! в градусах со сдвигом OpenType 1.9.1. Обход дерева (`drawColorV1Paint`) и границы
//! (`generateColorV1PaintBounds`) перенесены дословно.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use skia_safe::{
    self as sk, BlendMode, Canvas, ClipOp, Color, Color4f, Font, GlyphId, IRect, Image, ImageInfo, Matrix, Paint,
    Path, PathBuilder, PathFillType, Point, Rect, RoundOut, Shader, TileMode, Typeface, canvas::SaveLayerRec, gradient,
};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::prelude::{FontRef, MetadataProvider, Size, Tag};
use skrifa::raw::TableProvider;
use skrifa::raw::tables::colr::{self, Colr, CompositeMode, Extend};
use skrifa::raw::tables::variations::{DeltaSetIndex, DeltaSetIndexMap, ItemVariationStore};
use skrifa::raw::types::{F2Dot14, F48Dot16};

/// Стоп градиента `D2D1_GRADIENT_STOP`: позиция и разрешённый цвет.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stop {
    position: f32,
    color: Color4f,
}

/// Элемент дерева красок `DWRITE_PAINT_ELEMENT`; координаты — em, ось y вниз.
#[derive(Clone, Debug, PartialEq)]
enum Element {
    /// `DWRITE_PAINT_TYPE_NONE`: краска не прочитана.
    None,
    Layers(Vec<Element>),
    /// Слой COLRv0: контур глифа, залитый цветом.
    SolidGlyph { glyph: u16, color: Color4f },
    Solid(Color4f),
    Linear { p0: Point, p1: Point, p2: Point, tile: TileMode, stops: Vec<Stop> },
    Radial { c0: Point, r0: f32, c1: Point, r1: f32, tile: TileMode, stops: Vec<Stop> },
    /// Углы — градусы против часовой стрелки шрифта, сдвиг +180 уже применён.
    Sweep { center: Point, start: f32, end: f32, tile: TileMode, stops: Vec<Stop> },
    Glyph { glyph: u16, child: Box<Element> },
    /// Пустой `clip` — у глифа нет клипа.
    ColorGlyph { clip: Rect, child: Box<Element> },
    Transform { matrix: Matrix, child: Box<Element> },
    Composite { mode: BlendMode, source: Box<Element>, backdrop: Box<Element> },
}

/// Глубина вложенности красок, после которой ветвь не читается (защита от циклов
/// `PaintColrGlyph`/`PaintColrLayers`). Предел DirectWrite неизвестен — догадка.
const MAX_DEPTH: usize = 64;

/// Предел посещённых красок на глиф: ветви `PaintComposite`/`PaintColrLayers` могут сходиться к
/// одной краске, и тогда небольшая таблица разворачивается в дерево экспоненциального размера.
/// Число — `MAX_NODES` skrifa 0.48 из Chrome 157 (`src/color/traversal.rs:54`); сверх него глиф
/// не рисуется.
pub(crate) const MAX_NODES: u32 = 16384;
/// Предел стопов градиентов на глиф. Свой: skrifa держит один буфер стопов, а здесь дерево
/// строится целиком, и без предела 16384 градиента по 65535 стопов заняли бы ~21 ГБ.
const MAX_STOPS: usize = 1 << 20;

/// Гарнитура с таблицами `COLR` и `CPAL` (`fIsColorFont`): данные шрифта, точка вариаций,
/// палитра 0 (`initializePalette`: `GetPaletteEntries` — байты CPAL / 255).
struct Face {
    data: sk::Data,
    index: u32,
    coords: Vec<F2Dot14>,
    upem: f32,
    palette: Vec<Color4f>,
}

impl Face {
    fn new(tf: &Typeface) -> Option<Face> {
        let (data, index) = crate::font_file(tf)?;
        let font = FontRef::from_index(data.as_bytes(), index).ok()?;
        font.colr().ok()?;
        let cpal = font.cpal().ok()?;
        let upem = f32::from(font.head().ok()?.units_per_em());
        let records = cpal.color_records_array().and_then(|r| r.ok()).unwrap_or_default();
        let first = cpal.color_record_indices().first().map_or(0, |i| usize::from(i.get()));
        let palette = (0..usize::from(cpal.num_palette_entries()))
            .map(|i| {
                records.get(first + i).map_or(Color4f::new(0.0, 0.0, 0.0, 0.0), |c| {
                    let f = |v: u8| f32::from(v) / 255.0;
                    Color4f::new(f(c.red()), f(c.green()), f(c.blue()), f(c.alpha()))
                })
            })
            .collect();
        let position = tf.variation_design_position().unwrap_or_default();
        let coords =
            font.axes().location(position.iter().map(|c| (Tag::from_u32(*c.axis), c.value))).coords().to_vec();
        Some(Face { data, index, coords, upem, palette })
    }

    fn font(&self) -> Option<FontRef<'_>> {
        FontRef::from_index(self.data.as_bytes(), self.index).ok()
    }

    /// Есть ли у глифа дерево красок (`SetCurrentGlyph` не `NONE`): запись COLRv1 или COLRv0.
    fn has_paint(&self, g: GlyphId) -> bool {
        let Some(colr) = self.font().and_then(|f| f.colr().ok()) else { return false };
        let gid = skrifa::GlyphId::from(g);
        colr.v1_base_glyph(gid).is_some() || colr.v0_base_glyph(gid).is_some_and(|r| !r.is_empty())
    }
}

/// Читатель красок одного шрифта (`IDWritePaintReader` с `SetTextColor` и
/// `SetCustomColorPalette`).
struct Reader<'a> {
    colr: Colr<'a>,
    face: &'a Face,
    foreground: Color4f,
    index_map: Option<DeltaSetIndexMap<'a>>,
    store: Option<ItemVariationStore<'a>>,
    /// Остаток [`MAX_NODES`] и [`MAX_STOPS`] текущего глифа; `None` — предел превышен.
    budget: Cell<Option<(u32, usize)>>,
}

impl<'a> Reader<'a> {
    fn new(font: &FontRef<'a>, face: &'a Face, foreground: Color4f) -> Option<Reader<'a>> {
        let colr = font.colr().ok()?;
        let index_map = colr.var_index_map().and_then(|r| r.ok());
        let store = colr.item_variation_store().and_then(|r| r.ok());
        Some(Reader { colr, face, foreground, index_map, store, budget: Cell::new(None) })
    }

    /// Списывает краски и стопы с остатка глифа; `None` — предел превышен, глиф не рисуется.
    fn charge(&self, nodes: u32, stops: usize) -> Option<()> {
        let left = self.budget.get().and_then(|(n, s)| Some((n.checked_sub(nodes)?, s.checked_sub(stops)?)));
        self.budget.set(left);
        left.map(|_| ())
    }

    /// Дельты вариаций `N` значений от `base` (OpenType COLR, «Variation data»; так же
    /// skrifa `ColrInstance::var_deltas`). Без осей — нули.
    fn deltas<const N: usize>(&self, base: u32) -> [F48Dot16; N] {
        let mut out = [F48Dot16::ZERO; N];
        let Some(store) = self.store.as_ref() else { return out };
        if self.face.coords.is_empty() || base == u32::MAX {
            return out;
        }
        for (i, d) in out.iter_mut().enumerate().take(((u32::MAX - base) as usize).min(N)) {
            let ix = base + i as u32;
            let delta_ix = match self.index_map.as_ref() {
                Some(map) => match map.get(ix) {
                    Ok(v) => v,
                    Err(_) => continue,
                },
                None => DeltaSetIndex { outer: (ix >> 16) as u16, inner: ix as u16 },
            };
            *d = store.compute_delta(delta_ix, &self.face.coords).unwrap_or_default();
        }
        out
    }

    /// Цвет записи палитры с множителем альфы; 0xFFFF — цвет текста (`SetTextColor`).
    /// Индекс за пределами палитры — прозрачный (поведение DirectWrite неизвестно, догадка).
    fn color(&self, index: u16, alpha: f32) -> Color4f {
        let c = if index == 0xFFFF {
            self.foreground
        } else {
            self.face.palette.get(usize::from(index)).copied().unwrap_or(Color4f::new(0.0, 0.0, 0.0, 0.0))
        };
        Color4f::new(c.r, c.g, c.b, c.a * alpha)
    }

    /// Точка шрифта (единицы, y вверх) -> em, y вниз.
    fn point(&self, x: f32, y: f32) -> Point {
        Point::new(x / self.face.upem, -y / self.face.upem)
    }

    fn matrix(&self, m: [f32; 6]) -> Matrix {
        dw_matrix(m, self.face.upem)
    }

    /// Клип глифа `ClipList` в em (y вниз); без клипа — пустой.
    fn clip_box(&self, g: skrifa::GlyphId) -> Rect {
        let Some(cb) = self.colr.v1_clip_box(g) else { return Rect::new_empty() };
        let (x0, y0, x1, y1) = match cb {
            colr::ClipBox::Format1(b) => (
                f32::from(b.x_min().to_i16()),
                f32::from(b.y_min().to_i16()),
                f32::from(b.x_max().to_i16()),
                f32::from(b.y_max().to_i16()),
            ),
            colr::ClipBox::Format2(b) => {
                let d = self.deltas::<4>(b.var_index_base());
                (b.x_min().apply_delta(d[0]), b.y_min().apply_delta(d[1]), b.x_max().apply_delta(d[2]), b.y_max().apply_delta(d[3]))
            }
        };
        let (a, b) = (self.point(x0, y1), self.point(x1, y0));
        Rect::new(a.x, a.y, b.x, b.y)
    }

    /// `SetCurrentGlyph`: корень дерева и клип глифа; `None` — у глифа нет красок или их граф
    /// больше [`MAX_NODES`]/[`MAX_STOPS`].
    fn current_glyph(&self, g: u16) -> Option<(Element, Rect)> {
        let gid = skrifa::GlyphId::from(g);
        if let Some((paint, _)) = self.colr.v1_base_glyph(gid) {
            let mut glyphs = vec![g];
            self.budget.set(Some((MAX_NODES, MAX_STOPS)));
            let root = self.paint(&paint, &mut glyphs, 0);
            self.budget.get()?;
            return Some((root, self.clip_box(gid)));
        }
        let range = self.colr.v0_base_glyph(gid).filter(|r| !r.is_empty())?;
        let layers = range
            .filter_map(|i| self.colr.v0_layer(i))
            .map(|(glyph, index)| Element::SolidGlyph { glyph: glyph.to_u16(), color: self.color(index, 1.0) })
            .collect();
        Some((Element::Layers(layers), Rect::new_empty()))
    }

    fn tile(extend: Extend) -> TileMode {
        match extend {
            Extend::Repeat => TileMode::Repeat,
            Extend::Reflect => TileMode::Mirror,
            _ => TileMode::Clamp,
        }
    }

    /// `GetGradientStops`: стопы, упорядоченные по позиции (порядок равных сохраняется).
    fn ordered(mut stops: Vec<Stop>) -> Vec<Stop> {
        stops.sort_by(|a, b| a.position.total_cmp(&b.position));
        stops
    }

    fn stops(&self, line: Result<colr::ColorLine<'a>, skrifa::raw::ReadError>) -> Option<(TileMode, Vec<Stop>)> {
        let line = line.ok()?;
        self.charge(0, line.color_stops().len())?;
        let stops = line
            .color_stops()
            .iter()
            .map(|s| Stop { position: s.stop_offset().to_f32(), color: self.color(s.palette_index(), s.alpha().to_f32()) })
            .collect();
        Some((Self::tile(line.extend()), Self::ordered(stops)))
    }

    fn var_stops(&self, line: Result<colr::VarColorLine<'a>, skrifa::raw::ReadError>) -> Option<(TileMode, Vec<Stop>)> {
        let line = line.ok()?;
        self.charge(0, line.color_stops().len())?;
        let stops = line
            .color_stops()
            .iter()
            .map(|s| {
                let d = self.deltas::<2>(s.var_index_base());
                Stop {
                    position: s.stop_offset().apply_delta(d[0]),
                    color: self.color(s.palette_index(), s.alpha().apply_delta(d[1])),
                }
            })
            .collect();
        Some((Self::tile(line.extend()), Self::ordered(stops)))
    }

    fn child(&self, p: Result<colr::Paint<'a>, skrifa::raw::ReadError>, glyphs: &mut Vec<u16>, depth: usize) -> Box<Element> {
        Box::new(p.map_or(Element::None, |p| self.paint(&p, glyphs, depth + 1)))
    }

    fn transform(&self, m: [f32; 6], p: Result<colr::Paint<'a>, skrifa::raw::ReadError>, glyphs: &mut Vec<u16>, depth: usize) -> Element {
        Element::Transform { matrix: self.matrix(m), child: self.child(p, glyphs, depth) }
    }

    /// Краска COLRv1 -> элемент. Преобразования (`PaintTranslate` … `PaintSkewAroundCenter`)
    /// — одной матрицей, как `DWRITE_PAINT_TYPE_TRANSFORM`; формулы — OpenType COLR
    /// («Transformation»), как skrifa `ResolvedPaint::as_transform`.
    fn paint(&self, p: &colr::Paint<'a>, glyphs: &mut Vec<u16>, depth: usize) -> Element {
        use colr::Paint as P;
        if self.charge(1, 0).is_none() || depth > MAX_DEPTH {
            return Element::None;
        }
        let fw = |v: skrifa::raw::types::FWord| f32::from(v.to_i16());
        let scale = |sx: f32, sy: f32, c: Option<(f32, f32)>| {
            let (cx, cy) = c.unwrap_or_default();
            [sx, 0.0, 0.0, sy, cx - sx * cx, cy - sy * cy]
        };
        let rotate = |a: f32, c: Option<(f32, f32)>| {
            let (s, co) = ((a * 180.0).to_radians().sin(), (a * 180.0).to_radians().cos());
            let (cx, cy) = c.unwrap_or_default();
            let (dx, dy) = if c.is_some() { (s * cy + (1.0 - co) * cx, -s * cx + (1.0 - co) * cy) } else { (0.0, 0.0) };
            [co, s, -s, co, dx, dy]
        };
        let skew = |ax: f32, ay: f32, c: Option<(f32, f32)>| {
            let (tx, ty) = ((ax * 180.0).to_radians().tan(), (ay * 180.0).to_radians().tan());
            let (cx, cy) = c.unwrap_or_default();
            let (dx, dy) = if c.is_some() { (tx * cy, -ty * cx) } else { (0.0, 0.0) };
            [1.0, ty, -tx, 1.0, dx, dy]
        };
        match p {
            P::ColrLayers(l) => {
                let first = l.first_layer_index() as usize;
                let children = (first..first + usize::from(l.num_layers()))
                    .map(|i| self.colr.v1_layer(i).map_or(Element::None, |(p, _)| self.paint(&p, glyphs, depth + 1)))
                    .collect();
                Element::Layers(children)
            }
            P::Solid(s) => Element::Solid(self.color(s.palette_index(), s.alpha().to_f32())),
            P::VarSolid(s) => {
                let d = self.deltas::<1>(s.var_index_base());
                Element::Solid(self.color(s.palette_index(), s.alpha().apply_delta(d[0])))
            }
            P::LinearGradient(g) => match self.stops(g.color_line()) {
                Some((tile, stops)) => Element::Linear {
                    p0: self.point(fw(g.x0()), fw(g.y0())),
                    p1: self.point(fw(g.x1()), fw(g.y1())),
                    p2: self.point(fw(g.x2()), fw(g.y2())),
                    tile,
                    stops,
                },
                None => Element::None,
            },
            P::VarLinearGradient(g) => match self.var_stops(g.color_line()) {
                Some((tile, stops)) => {
                    let d = self.deltas::<6>(g.var_index_base());
                    Element::Linear {
                        p0: self.point(g.x0().apply_delta(d[0]), g.y0().apply_delta(d[1])),
                        p1: self.point(g.x1().apply_delta(d[2]), g.y1().apply_delta(d[3])),
                        p2: self.point(g.x2().apply_delta(d[4]), g.y2().apply_delta(d[5])),
                        tile,
                        stops,
                    }
                }
                None => Element::None,
            },
            P::RadialGradient(g) => match self.stops(g.color_line()) {
                Some((tile, stops)) => Element::Radial {
                    c0: self.point(fw(g.x0()), fw(g.y0())),
                    r0: f32::from(g.radius0().to_u16()) / self.face.upem,
                    c1: self.point(fw(g.x1()), fw(g.y1())),
                    r1: f32::from(g.radius1().to_u16()) / self.face.upem,
                    tile,
                    stops,
                },
                None => Element::None,
            },
            P::VarRadialGradient(g) => match self.var_stops(g.color_line()) {
                Some((tile, stops)) => {
                    let d = self.deltas::<6>(g.var_index_base());
                    Element::Radial {
                        c0: self.point(g.x0().apply_delta(d[0]), g.y0().apply_delta(d[1])),
                        r0: g.radius0().apply_delta(d[2]) / self.face.upem,
                        c1: self.point(g.x1().apply_delta(d[3]), g.y1().apply_delta(d[4])),
                        r1: g.radius1().apply_delta(d[5]) / self.face.upem,
                        tile,
                        stops,
                    }
                }
                None => Element::None,
            },
            P::SweepGradient(g) => match self.stops(g.color_line()) {
                Some((tile, stops)) => Element::Sweep {
                    center: self.point(fw(g.center_x()), fw(g.center_y())),
                    start: g.start_angle().to_f32() * 180.0 + 180.0,
                    end: g.end_angle().to_f32() * 180.0 + 180.0,
                    tile,
                    stops,
                },
                None => Element::None,
            },
            P::VarSweepGradient(g) => match self.var_stops(g.color_line()) {
                Some((tile, stops)) => {
                    let d = self.deltas::<4>(g.var_index_base());
                    Element::Sweep {
                        center: self.point(g.center_x().apply_delta(d[0]), g.center_y().apply_delta(d[1])),
                        start: g.start_angle().apply_delta(d[2]) * 180.0 + 180.0,
                        end: g.end_angle().apply_delta(d[3]) * 180.0 + 180.0,
                        tile,
                        stops,
                    }
                }
                None => Element::None,
            },
            P::Glyph(g) => Element::Glyph { glyph: g.glyph_id().to_u16(), child: self.child(g.paint(), glyphs, depth) },
            P::ColrGlyph(g) => {
                let id = g.glyph_id().to_u16();
                let gid = skrifa::GlyphId::from(id);
                let Some((root, _)) = self.colr.v1_base_glyph(gid).filter(|_| !glyphs.contains(&id)) else {
                    return Element::None;
                };
                glyphs.push(id);
                let child = Box::new(self.paint(&root, glyphs, depth + 1));
                glyphs.pop();
                Element::ColorGlyph { clip: self.clip_box(gid), child }
            }
            P::Transform(t) => match t.transform() {
                Ok(m) => {
                    let m = [m.xx(), m.yx(), m.xy(), m.yy(), m.dx(), m.dy()].map(|v| v.to_f32());
                    self.transform(m, t.paint(), glyphs, depth)
                }
                Err(_) => Element::None,
            },
            P::VarTransform(t) => match t.transform() {
                Ok(m) => {
                    let d = self.deltas::<6>(m.var_index_base());
                    let v = [m.xx(), m.yx(), m.xy(), m.yy(), m.dx(), m.dy()];
                    let m = std::array::from_fn(|i| v[i].apply_delta(d[i]));
                    self.transform(m, t.paint(), glyphs, depth)
                }
                Err(_) => Element::None,
            },
            P::Translate(t) => self.transform([1.0, 0.0, 0.0, 1.0, fw(t.dx()), fw(t.dy())], t.paint(), glyphs, depth),
            P::VarTranslate(t) => {
                let d = self.deltas::<2>(t.var_index_base());
                let m = [1.0, 0.0, 0.0, 1.0, t.dx().apply_delta(d[0]), t.dy().apply_delta(d[1])];
                self.transform(m, t.paint(), glyphs, depth)
            }
            P::Scale(s) => self.transform(scale(s.scale_x().to_f32(), s.scale_y().to_f32(), None), s.paint(), glyphs, depth),
            P::VarScale(s) => {
                let d = self.deltas::<2>(s.var_index_base());
                let m = scale(s.scale_x().apply_delta(d[0]), s.scale_y().apply_delta(d[1]), None);
                self.transform(m, s.paint(), glyphs, depth)
            }
            P::ScaleAroundCenter(s) => {
                let c = Some((fw(s.center_x()), fw(s.center_y())));
                self.transform(scale(s.scale_x().to_f32(), s.scale_y().to_f32(), c), s.paint(), glyphs, depth)
            }
            P::VarScaleAroundCenter(s) => {
                let d = self.deltas::<4>(s.var_index_base());
                let c = Some((s.center_x().apply_delta(d[2]), s.center_y().apply_delta(d[3])));
                let m = scale(s.scale_x().apply_delta(d[0]), s.scale_y().apply_delta(d[1]), c);
                self.transform(m, s.paint(), glyphs, depth)
            }
            P::ScaleUniform(s) => {
                let v = s.scale().to_f32();
                self.transform(scale(v, v, None), s.paint(), glyphs, depth)
            }
            P::VarScaleUniform(s) => {
                let d = self.deltas::<1>(s.var_index_base());
                let v = s.scale().apply_delta(d[0]);
                self.transform(scale(v, v, None), s.paint(), glyphs, depth)
            }
            P::ScaleUniformAroundCenter(s) => {
                let v = s.scale().to_f32();
                let c = Some((fw(s.center_x()), fw(s.center_y())));
                self.transform(scale(v, v, c), s.paint(), glyphs, depth)
            }
            P::VarScaleUniformAroundCenter(s) => {
                let d = self.deltas::<3>(s.var_index_base());
                let v = s.scale().apply_delta(d[0]);
                let c = Some((s.center_x().apply_delta(d[1]), s.center_y().apply_delta(d[2])));
                self.transform(scale(v, v, c), s.paint(), glyphs, depth)
            }
            P::Rotate(r) => self.transform(rotate(r.angle().to_f32(), None), r.paint(), glyphs, depth),
            P::VarRotate(r) => {
                let d = self.deltas::<1>(r.var_index_base());
                self.transform(rotate(r.angle().apply_delta(d[0]), None), r.paint(), glyphs, depth)
            }
            P::RotateAroundCenter(r) => {
                let c = Some((fw(r.center_x()), fw(r.center_y())));
                self.transform(rotate(r.angle().to_f32(), c), r.paint(), glyphs, depth)
            }
            P::VarRotateAroundCenter(r) => {
                let d = self.deltas::<3>(r.var_index_base());
                let c = Some((r.center_x().apply_delta(d[1]), r.center_y().apply_delta(d[2])));
                self.transform(rotate(r.angle().apply_delta(d[0]), c), r.paint(), glyphs, depth)
            }
            P::Skew(s) => self.transform(skew(s.x_skew_angle().to_f32(), s.y_skew_angle().to_f32(), None), s.paint(), glyphs, depth),
            P::VarSkew(s) => {
                let d = self.deltas::<2>(s.var_index_base());
                let m = skew(s.x_skew_angle().apply_delta(d[0]), s.y_skew_angle().apply_delta(d[1]), None);
                self.transform(m, s.paint(), glyphs, depth)
            }
            P::SkewAroundCenter(s) => {
                let c = Some((fw(s.center_x()), fw(s.center_y())));
                self.transform(skew(s.x_skew_angle().to_f32(), s.y_skew_angle().to_f32(), c), s.paint(), glyphs, depth)
            }
            P::VarSkewAroundCenter(s) => {
                let d = self.deltas::<4>(s.var_index_base());
                let c = Some((s.center_x().apply_delta(d[2]), s.center_y().apply_delta(d[3])));
                let m = skew(s.x_skew_angle().apply_delta(d[0]), s.y_skew_angle().apply_delta(d[1]), c);
                self.transform(m, s.paint(), glyphs, depth)
            }
            P::Composite(c) => Element::Composite {
                mode: blend_mode(c.composite_mode()),
                source: self.child(c.source_paint(), glyphs, depth),
                backdrop: self.child(c.backdrop_paint(), glyphs, depth),
            },
        }
    }
}

/// Матрица шрифта `[xx yx xy yy dx dy]` (x' = xx·x + xy·y + dx, y вверх, сдвиг в единицах) ->
/// `DWRITE_MATRIX` в em с осью y вниз: сопряжение отражением по y.
fn dw_matrix([xx, yx, xy, yy, dx, dy]: [f32; 6], upem: f32) -> Matrix {
    Matrix::new_all(xx, -xy, dx / upem, -yx, yy, -dy / upem, 0.0, 0.0, 1.0)
}

/// `sk_blend_mode_from(DWRITE_COLOR_COMPOSITE_MODE)`.
fn blend_mode(m: CompositeMode) -> BlendMode {
    use CompositeMode as C;
    match m {
        C::Clear => BlendMode::Clear,
        C::Src => BlendMode::Src,
        C::Dest => BlendMode::Dst,
        C::SrcOver => BlendMode::SrcOver,
        C::DestOver => BlendMode::DstOver,
        C::SrcIn => BlendMode::SrcIn,
        C::DestIn => BlendMode::DstIn,
        C::SrcOut => BlendMode::SrcOut,
        C::DestOut => BlendMode::DstOut,
        C::SrcAtop => BlendMode::SrcATop,
        C::DestAtop => BlendMode::DstATop,
        C::Xor => BlendMode::Xor,
        C::Plus => BlendMode::Plus,
        C::Screen => BlendMode::Screen,
        C::Overlay => BlendMode::Overlay,
        C::Darken => BlendMode::Darken,
        C::Lighten => BlendMode::Lighten,
        C::ColorDodge => BlendMode::ColorDodge,
        C::ColorBurn => BlendMode::ColorBurn,
        C::HardLight => BlendMode::HardLight,
        C::SoftLight => BlendMode::SoftLight,
        C::Difference => BlendMode::Difference,
        C::Exclusion => BlendMode::Exclusion,
        C::Multiply => BlendMode::Multiply,
        C::HslHue => BlendMode::Hue,
        C::HslSaturation => BlendMode::Saturation,
        C::HslColor => BlendMode::Color,
        C::HslLuminosity => BlendMode::Luminosity,
        _ => BlendMode::Dst,
    }
}

/// Чем залить плоскость элементом градиента.
#[derive(Debug, PartialEq)]
enum Fill {
    /// Ничего не рисовать.
    Nothing,
    Solid(Color4f),
    Linear { points: [Point; 2], tile: TileMode, stops: Vec<Stop> },
    Conical { start: Point, start_radius: f32, end: Point, end_radius: f32, tile: TileMode, stops: Vec<Stop> },
    Sweep { center: Point, start: f32, end: f32, tile: TileMode, stops: Vec<Stop> },
}

/// `lerpSkColor`.
fn lerp_color(c0: Color4f, c1: Color4f, t: f32) -> Color4f {
    if t < 0.0 {
        return c0;
    }
    if t > 1.0 {
        return c1;
    }
    let l = |a: f32, b: f32| a + (b - a) * t;
    Color4f::new(l(c0.r, c1.r), l(c0.g, c1.g), l(c0.b, c1.b), l(c0.a, c1.a))
}

#[derive(Clone, Copy, PartialEq)]
enum Truncate {
    Start,
    End,
}

/// `truncateToStopInterpolating` (:586-615).
fn truncate_to_stop_interpolating(zero_radius_stop: f32, stops: &mut Vec<Stop>, side: Truncate) {
    if stops.len() <= 1 || zero_radius_stop < stops[0].position || stops[stops.len() - 1].position < zero_radius_stop {
        return;
    }
    let after = match side {
        Truncate::Start => stops.partition_point(|s| s.position < zero_radius_stop),
        Truncate::End => stops.partition_point(|s| s.position <= zero_radius_stop),
    };
    // Как у Skia: индекс `after` — 1..len при позиции внутри диапазона; на краю (`after` == 0
    // или len) Skia читает за границей массива — здесь берётся ближайший стоп.
    let (a, b) = (after.clamp(1, stops.len() - 1) - 1, after.clamp(1, stops.len() - 1));
    let t = (zero_radius_stop - stops[a].position) / (stops[b].position - stops[a].position);
    let color = lerp_color(stops[a].color, stops[b].color, t);
    match side {
        Truncate::Start => {
            stops.drain(..after);
            stops.insert(0, Stop { position: 0.0, color });
        }
        Truncate::End => {
            stops.truncate(after);
            stops.push(Stop { position: 1.0, color });
        }
    }
}

/// `SkVectorProjection` (:547-556).
fn vector_projection(a: Point, b: Point) -> Point {
    let length = b.length();
    if length == 0.0 {
        return Point::default();
    }
    let mut n = b;
    n.normalize();
    n * (Point::dot_product(a, b) / length)
}

/// `DWRITE_PAINT_TYPE_LINEAR_GRADIENT` (:690-813).
fn linear_fill(p0: Point, p1: Point, p2: Point, tile: TileMode, stops: &[Stop]) -> Fill {
    if stops.is_empty() {
        return Fill::Nothing;
    }
    let mut stops = stops.to_vec();
    if stops.len() == 1 {
        return Fill::Solid(stops[0].color);
    }
    if p1 == p0 || p2 == p0 || Point::cross_product(p1 - p0, p2 - p0) == 0.0 {
        return Fill::Solid(stops[0].color);
    }
    let d = p2 - p0;
    let perpendicular = Point::new(d.y, -d.x);
    let p3 = p0 + vector_projection(p1 - p0, perpendicular);
    let mut points = [p0, p3];
    let mut range = stops[stops.len() - 1].position - stops[0].position;
    if range == 0.0 {
        if tile != TileMode::Clamp {
            return Fill::Nothing;
        }
        let last = stops[stops.len() - 1];
        stops.push(Stop { position: last.position + 1.0, color: last.color });
        range = 1.0;
    }
    let (first, last) = (stops[0].position, stops[stops.len() - 1].position);
    if range != 1.0 || first != 0.0 {
        let p0p3 = p3 - p0;
        points = [p0 + p0p3 * first, p0 + p0p3 * last];
        let scale = 1.0 / range;
        for s in &mut stops {
            s.position = (s.position - first) * scale;
        }
    }
    Fill::Linear { points, tile, stops }
}

/// `DWRITE_PAINT_TYPE_RADIAL_GRADIENT` (:815-1005).
fn radial_fill(c0: Point, r0: f32, c1: Point, r1: f32, tile: TileMode, stops: &[Stop]) -> Fill {
    let (mut start, mut start_radius, mut end, mut end_radius) = (c0, r0, c1, r1);
    if stops.is_empty() {
        return Fill::Nothing;
    }
    let mut stops = stops.to_vec();
    if stops.len() == 1 {
        return Fill::Solid(stops[0].color);
    }
    let mut range = stops[stops.len() - 1].position - stops[0].position;
    if range == 0.0 {
        if tile != TileMode::Clamp {
            return Fill::Nothing;
        }
        let last = stops[stops.len() - 1];
        stops.push(Stop { position: last.position + 1.0, color: last.color });
        range = 1.0;
    }
    let (first, last) = (stops[0].position, stops[stops.len() - 1].position);
    if range != 1.0 || first != 0.0 {
        let start_to_end = end - start;
        let radius_diff = end_radius - start_radius;
        let scale = 1.0 / range;
        end = start + start_to_end * last;
        start += start_to_end * first;
        end_radius = start_radius + radius_diff * last;
        start_radius += radius_diff * first;
        for s in &mut stops {
            s.position = (s.position - first) * scale;
        }
    }
    if start_radius < 0.0 || end_radius < 0.0 {
        if start_radius == end_radius && start_radius < 0.0 {
            return Fill::Nothing;
        }
        if tile == TileMode::Clamp {
            let start_to_end = end - start;
            let radius_diff = end_radius - start_radius;
            let mut zero_radius_stop = 0.0;
            let mut side = Truncate::Start;
            if start_radius < 0.0 {
                side = Truncate::Start;
                zero_radius_stop = -start_radius / (end_radius - start_radius);
                start_radius = 0.0;
                start += (end - start) * zero_radius_stop;
            }
            if end_radius < 0.0 {
                side = Truncate::End;
                zero_radius_stop = -start_radius / (end_radius - start_radius);
                end_radius = 0.0;
                end -= (end - start) * (1.0 - zero_radius_stop);
            }
            if !(start_radius == 0.0 && end_radius == 0.0) {
                truncate_to_stop_interpolating(zero_radius_stop, &mut stops, side);
            } else if radius_diff > 0.0 {
                end = start + start_to_end;
                end_radius = radius_diff;
                stops.drain(..stops.len() - 1);
            } else {
                start -= start_to_end;
                start_radius = -radius_diff;
                stops.truncate(1);
            }
        } else {
            let round_integer_multiple = |factor: f32| {
                let mut m = if factor > 0.0 { factor.ceil() as i32 } else { factor.floor() as i32 - 1 };
                if tile == TileMode::Mirror && m % 2 != 0 {
                    m += if m < 0 { -1 } else { 1 };
                }
                m
            };
            let start_to_end = end - start;
            let radius_diff = end_radius - start_radius;
            let factor_zero_crossing = start_radius / (start_radius - end_radius);
            let in_range = (0.0..=1.0).contains(&factor_zero_crossing);
            let direction = if in_range && radius_diff < 0.0 { -1.0 } else { 1.0 };
            let projection = round_integer_multiple(factor_zero_crossing * direction) as f32;
            let shift = start_to_end * projection;
            start_radius += projection * radius_diff;
            end_radius += projection * radius_diff;
            start += shift;
            end += shift;
        }
    }
    Fill::Conical { start, start_radius, end, end_radius, tile, stops }
}

/// `DWRITE_PAINT_TYPE_SWEEP_GRADIENT` (:1007-1129).
fn sweep_fill(center: Point, start_angle: f32, end_angle: f32, tile: TileMode, stops: &[Stop]) -> Fill {
    if stops.is_empty() {
        return Fill::Nothing;
    }
    let mut stops = stops.to_vec();
    if stops.len() == 1 {
        return Fill::Solid(stops[0].color);
    }
    let sector = end_angle - start_angle;
    if sector == 0.0 && tile != TileMode::Clamp {
        return Fill::Nothing;
    }
    let mut start = start_angle + sector * stops[0].position;
    let mut end = start_angle + sector * stops[stops.len() - 1].position;
    let mut range = stops[stops.len() - 1].position - stops[0].position;
    if range == 0.0 {
        if tile != TileMode::Clamp {
            return Fill::Nothing;
        }
        let last = stops[stops.len() - 1];
        stops.push(Stop { position: last.position + 1.0, color: last.color });
        range = 1.0;
    }
    let scale = 1.0 / range;
    let first = stops[0].position;
    for s in &mut stops {
        s.position = (s.position - first) * scale;
    }
    start = 360.0 - start;
    end = 360.0 - end;
    if start >= end {
        std::mem::swap(&mut start, &mut end);
        stops.reverse();
        for s in &mut stops {
            s.position = 1.0 - s.position;
        }
    }
    Fill::Sweep { center, start, end, tile, stops }
}

impl Fill {
    /// Краска заливки: градиент — `InPremul::kNo`, sRGB, цвет краски чёрный (`drawPaint`).
    fn paint(&self) -> Option<Paint> {
        let shader = |stops: &[Stop], tile: TileMode, make: &dyn Fn(&gradient::Gradient) -> Option<Shader>| {
            let colors: Vec<Color4f> = stops.iter().map(|s| s.color).collect();
            let pos: Vec<f32> = stops.iter().map(|s| s.position).collect();
            let interp = gradient::Interpolation {
                in_premul: gradient::interpolation::InPremul::No,
                color_space: gradient::interpolation::ColorSpace::SRGB,
                ..Default::default()
            };
            let grad = gradient::Gradient::new(gradient::Colors::new(&colors, Some(&pos), tile, None), interp);
            let shader = make(&grad)?;
            let mut p = Paint::default();
            p.set_color(Color::BLACK);
            p.set_shader(shader);
            Some(p)
        };
        match self {
            Fill::Nothing => None,
            Fill::Solid(c) => Some(Paint::new(*c, None)),
            Fill::Linear { points, tile, stops } => {
                shader(stops, *tile, &|g| gradient::shaders::linear_gradient((points[0], points[1]), g, None))
            }
            Fill::Conical { start, start_radius, end, end_radius, tile, stops } => shader(stops, *tile, &|g| {
                gradient::shaders::two_point_conical_gradient((*start, *start_radius), (*end, *end_radius), g, None)
            }),
            Fill::Sweep { center, start, end, tile, stops } => {
                shader(stops, *tile, &|g| gradient::shaders::sweep_gradient(*center, (*start, *end), g, None))
            }
        }
    }
}

/// Перо skrifa -> путь Skia: y шрифта вверх, устройства — вниз.
struct Pen(PathBuilder);

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((x, -y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((x, -y));
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.0.quad_to((cx0, -cy0), (x, -y));
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.0.cubic_to((cx0, -cy0), (cx1, -cy1), (x, -y));
    }
    fn close(&mut self) {
        self.0.close();
    }
}

/// Отрисовка дерева красок одного глифа при размере `fTextSizeRender`.
struct Painter<'a> {
    font: FontRef<'a>,
    coords: &'a [F2Dot14],
    /// `fTextSizeRender`.
    render: f32,
    /// `fRenderingMode != DWRITE_RENDERING_MODE_ALIASED`.
    aa: bool,
}

impl Painter<'_> {
    /// `GetGlyphRunOutline` при `fTextSizeRender` без хинтинга (пиксели, y вниз), с
    /// `SkDWriteGeometrySink`: заливка `WINDING`; кубики-поднятые квадратики DirectWrite
    /// sink возвращает квадратиками — у `glyf` это исходные квадратики skrifa.
    fn outline(&self, g: u16) -> Option<PathBuilder> {
        let glyph = self.font.outline_glyphs().get(skrifa::GlyphId::from(g))?;
        let mut pen = Pen(PathBuilder::new_with_fill_type(PathFillType::Winding));
        glyph.draw(DrawSettings::unhinted(Size::new(self.render), self.coords), &mut pen).ok()?;
        Some(pen.0)
    }

    /// Контур в em: `builder.transform(SkMatrix::Scale(1 / fTextSizeRender))`.
    fn em_outline(&self, g: u16) -> Option<Path> {
        let k = 1.0 / self.render;
        Some(self.outline(g)?.detach_and_transform(&Matrix::scale((k, k))))
    }

    /// `drawColorV1Paint` (:618-1211).
    fn draw(&self, canvas: &Canvas, el: &Element) {
        let restore = canvas.save();
        match el {
            Element::None => {}
            Element::Layers(children) => {
                for c in children {
                    self.draw(canvas, c);
                }
            }
            Element::SolidGlyph { glyph, color } => {
                if let Some(path) = self.em_outline(*glyph) {
                    let mut p = Paint::new(*color, None);
                    p.set_anti_alias(self.aa);
                    canvas.draw_path(&path, &p);
                }
            }
            Element::Solid(c) => {
                canvas.draw_paint(&Paint::new(*c, None));
            }
            Element::Linear { p0, p1, p2, tile, stops } => self.fill(canvas, linear_fill(*p0, *p1, *p2, *tile, stops)),
            Element::Radial { c0, r0, c1, r1, tile, stops } => {
                self.fill(canvas, radial_fill(*c0, *r0, *c1, *r1, *tile, stops))
            }
            Element::Sweep { center, start, end, tile, stops } => {
                self.fill(canvas, sweep_fill(*center, *start, *end, *tile, stops))
            }
            Element::Glyph { glyph, child } => {
                if let Some(path) = self.em_outline(*glyph) {
                    canvas.clip_path(&path, ClipOp::Intersect, self.aa);
                    self.draw(canvas, child);
                }
            }
            Element::ColorGlyph { clip, child } => {
                if !clip.is_empty() {
                    canvas.clip_rect(clip, ClipOp::Intersect, self.aa);
                }
                self.draw(canvas, child);
            }
            Element::Transform { matrix, child } => {
                canvas.concat(matrix);
                self.draw(canvas, child);
            }
            Element::Composite { mode, source, backdrop } => {
                let mut blend = Paint::default();
                blend.set_blend_mode(*mode);
                canvas.save_layer(&SaveLayerRec::default());
                self.draw(canvas, backdrop);
                canvas.save_layer(&SaveLayerRec::default().paint(&blend));
                self.draw(canvas, source);
            }
        }
        canvas.restore_to_count(restore);
    }

    fn fill(&self, canvas: &Canvas, fill: Fill) {
        if let Some(p) = fill.paint() {
            canvas.draw_paint(&p);
        }
    }

    /// `generateColorV1PaintBounds` (:1286-1422): границы в координатах `ctm`.
    fn bounds(&self, ctm: &Matrix, bounds: &mut Rect, el: &Element) -> bool {
        match el {
            Element::None => false,
            Element::Layers(children) => {
                for c in children {
                    self.bounds(ctm, bounds, c);
                }
                true
            }
            Element::SolidGlyph { glyph, .. } | Element::Glyph { glyph, .. } => {
                let Some(mut builder) = self.outline(*glyph) else { return false };
                let k = 1.0 / self.render;
                let t = Matrix::concat(ctm, &Matrix::scale((k, k)));
                bounds.join(builder.detach_and_transform(&t).bounds());
                true
            }
            Element::Solid(_) | Element::Linear { .. } | Element::Radial { .. } | Element::Sweep { .. } => true,
            Element::ColorGlyph { clip, child } => {
                if clip.is_empty() {
                    self.bounds(ctm, bounds, child);
                    return true;
                }
                bounds.join(ctm.map_rect(clip).0);
                true
            }
            Element::Transform { matrix, child } => {
                self.bounds(&Matrix::concat(ctm, matrix), bounds, child);
                true
            }
            Element::Composite { source, backdrop, .. } => {
                self.bounds(ctm, bounds, source);
                self.bounds(ctm, bounds, backdrop);
                true
            }
        }
    }

    /// `generateColorV1Metrics` (:1424-1478): клип глифа, отображённый `matrix`, иначе
    /// границы красок.
    fn metrics(&self, root: &Element, clip: &Rect, matrix: &Matrix) -> Option<Rect> {
        if !clip.is_empty() {
            return Some(matrix.map_rect(clip).0);
        }
        let mut r = Rect::new_empty();
        self.bounds(matrix, &mut r, root).then_some(r)
    }
}

fn gasp_version(gasp: &[u8]) -> Option<u16> {
    gasp.get(0..2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

/// `is_hinted` (:109-122): `maxp` версии 1.0 с ненулевым `maxSizeOfInstructions`.
fn is_hinted(maxp: &[u8]) -> bool {
    maxp.len() >= 32 && maxp[0..4] == [0, 1, 0, 0] && maxp[26..28] != [0, 0]
}

/// `fTextSizeRender` конструктора `SkScalerContext_DW` (:300-386) для размера по вертикали
/// `real` (`scale.fY`): `gdiTextSize` при `kBW` и встроенном растре, `realTextSize` при `gasp`
/// версии 1 с диапазоном, крупнее 20 px или без инструкций, иначе `gdiTextSize`.
fn text_size_render(tf: &Typeface, real: f32, alias: bool) -> f32 {
    let gdi = (real * 64.0).round() / 64.0;
    let gdi = if gdi == 0.0 { 1.0 } else { gdi };
    if alias {
        return gdi;
    }
    let gasp = crate::sfnt_table(tf, b"gasp");
    // FontPlatformData::SetupSkFont: встроенный растр, кроме блок-листа.
    if !crate::avoids_embedded_bitmaps(tf)
        && crate::embedded_strike(&crate::sfnt_table(tf, b"EBLC"), &crate::sfnt_table(tf, b"EBSC"), &gasp, real)
    {
        return gdi;
    }
    if gasp_version(&gasp) >= Some(1) && crate::gasp_range(&gasp, gdi.round() as i32).is_some() {
        return real;
    }
    if real > 20.0 || !is_hinted(&crate::sfnt_table(tf, b"maxp")) { real } else { gdi }
}

/// Образ цветного глифа (`kARGB32_Format`, premul) от целого начала глифа.
#[derive(Clone)]
enum Glyph {
    /// Пустые границы: глиф ничего не рисует.
    Empty,
    Image { left: i32, top: i32, image: Image },
}

/// Ключ образа: дескриптор strike (гарнитура, размер, растяжение и наклон шрифта, масштаб
/// устройства, сглаживание, цвет текста — `fForegroundColor` при `kNeedsForegroundColor_Flag`)
/// и `SkPackedGlyphID`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    face: u32,
    size: u32,
    scale_x: u32,
    skew_x: u32,
    sx: u32,
    sy: u32,
    aa: bool,
    foreground: u32,
    glyph: GlyphId,
    sub: u8,
}

impl Key {
    fn new(tf: &Typeface, font: &Font, glyph: GlyphId, (sx, sy): (f32, f32), sub: f32, foreground: Color) -> Key {
        Key {
            face: tf.unique_id(),
            size: font.size().to_bits(),
            scale_x: font.scale_x().to_bits(),
            skew_x: font.skew_x().to_bits(),
            sx: sx.to_bits(),
            sy: sy.to_bits(),
            aa: font.edging() != sk::font::Edging::Alias,
            foreground: Color4f::from(foreground).to_bytes(),
            glyph,
            sub: (sub * 4.0) as u8,
        }
    }
}

/// `fSkXform` из `computeMatrices(kVertical)` (src/core/SkScalerContext.cpp:964-1060) при
/// матрице устройства `Scale(sx, sy)` (sx, sy > 0): полная матрица
/// `[sx·size·scaleX, sx·size·skewX; 0, sy·size]` без размера по вертикали `sy·size` —
/// `[sx·scaleX/sy, sx·skewX/sy; 0, 1]`.
fn sk_xform(font: &Font, (sx, sy): (f32, f32)) -> Matrix {
    Matrix::new_all(sx * font.scale_x() / sy, sx * font.skew_x() / sy, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0)
}

/// Предел кеша образов: `SK_DEFAULT_FONT_CACHE_LIMIT` (src/core/SkStrikeCache.cpp), 2 МБ.
const CACHE_BYTES: usize = 2 << 20;
/// Учёт записи сверх пикселей образа.
const ENTRY_BYTES: usize = 96;

#[derive(Default)]
struct Generation {
    faces: HashMap<u32, Option<Rc<Face>>>,
    glyphs: HashMap<Key, Glyph>,
    /// Целые границы для `SkFont::getBounds` (масштаб устройства 1, без сдвига и цвета).
    bounds: HashMap<Key, Option<IRect>>,
    bytes: usize,
}

/// Кеш образов, как общий на процесс `SkStrikeCache`: два поколения, заполненное наполовину
/// текущее становится старым, найденное в старом переносится в текущее.
#[derive(Default)]
struct Cache {
    cur: Generation,
    old: Generation,
}

impl Cache {
    fn charge(&mut self, bytes: usize) {
        self.cur.bytes += bytes;
        if self.cur.bytes > CACHE_BYTES / 2 {
            self.old = std::mem::take(&mut self.cur);
        }
    }

    fn face(&mut self, tf: &Typeface) -> Option<Rc<Face>> {
        let id = tf.unique_id();
        if let Some(f) = self.cur.faces.get(&id) {
            return f.clone();
        }
        let f = match self.old.faces.remove(&id) {
            Some(f) => f,
            None => Face::new(tf).map(Rc::new),
        };
        self.cur.faces.insert(id, f.clone());
        self.charge(ENTRY_BYTES);
        f
    }

    fn glyph(&mut self, key: Key, make: impl FnOnce() -> Glyph) -> Glyph {
        if let Some(g) = self.cur.glyphs.get(&key) {
            return g.clone();
        }
        let g = self.old.glyphs.remove(&key).unwrap_or_else(make);
        let bytes = ENTRY_BYTES + if let Glyph::Image { image, .. } = &g { image.width() as usize * image.height() as usize * 4 } else { 0 };
        self.cur.glyphs.insert(key, g.clone());
        self.charge(bytes);
        g
    }

    fn bounds(&mut self, key: Key, make: impl FnOnce() -> Option<IRect>) -> Option<IRect> {
        if let Some(b) = self.cur.bounds.get(&key) {
            return *b;
        }
        let b = self.old.bounds.remove(&key).unwrap_or_else(make);
        self.cur.bounds.insert(key, b);
        self.charge(ENTRY_BYTES);
        b
    }
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
}

/// `SetCurrentGlyph` для глифа `g` и разрешённое дерево с клипом.
fn tree(face: &Face, font: &FontRef<'_>, g: GlyphId, foreground: Color4f) -> Option<(Element, Rect)> {
    Reader::new(font, face, foreground)?.current_glyph(g)
}

/// Образ глифа: `generateColorV1Metrics` + `SaturateGlyphBounds` (roundOut) и
/// `generateColorV1Image`/`drawColorV1Image` — N32 premul, прозрачная очистка, сдвиг на
/// `-left, -top`, матрица `fSkXform · Scale(fTextSizeRender)` со сдвигом `sub` по x, клип
/// глифа без сглаживания. `None` — глиф не цветной.
fn make_glyph(face: &Face, tf: &Typeface, font: &Font, g: GlyphId, (sx, sy): (f32, f32), sub: f32, foreground: Color) -> Option<Glyph> {
    let fref = face.font()?;
    let (root, clip) = tree(face, &fref, g, Color4f::from(foreground))?;
    let alias = font.edging() == sk::font::Edging::Alias;
    let render = text_size_render(tf, font.size() * sy, alias);
    let painter = Painter { font: fref, coords: &face.coords, render, aa: !alias };
    let mut matrix = sk_xform(font, (sx, sy));
    matrix.pre_scale((render, render), None);
    matrix.post_translate((sub, 0.0));
    let bounds: IRect = painter.metrics(&root, &clip, &matrix)?.round_out();
    if bounds.width() <= 0 || bounds.height() <= 0 {
        return Some(Glyph::Empty);
    }
    let info = ImageInfo::new_n32_premul((bounds.width(), bounds.height()), None);
    let mut surface = sk::surfaces::raster(&info, None, None)?;
    let canvas = surface.canvas();
    canvas.clear(Color::TRANSPARENT);
    canvas.translate((-bounds.left as f32, -bounds.top as f32));
    canvas.concat(&matrix);
    if !clip.is_empty() {
        canvas.clip_rect(clip, ClipOp::Intersect, false);
    }
    painter.draw(canvas, &root);
    Some(Glyph::Image { left: bounds.left, top: bounds.top, image: surface.image_snapshot() })
}

/// Есть ли у глифа `g` гарнитуры `tf` дерево красок COLR — развилка `generateMetrics`
/// (:1788-1794): `true` — глиф рисуется образом [`draw_glyph`], `false` — маской DW.
pub(crate) fn is_color_glyph(tf: &Typeface, g: GlyphId) -> bool {
    CACHE.with_borrow_mut(|c| c.face(tf)).is_some_and(|f| f.has_paint(g))
}

/// Рисует цветной глиф `g` образом ARGB32, как `paintMasks` -> `drawSprite`: холст — в
/// координатах устройства (матрица сброшена), `at` — целое начало глифа, `sub` — субпиксельный
/// сдвиг по x (0, 1/4, 1/2, 3/4), `(sx, sy)` — масштаб устройства. От краски берутся альфа,
/// режим смешивания и фильтр цвета; шейдер не применяется, цвет текста задаёт краски
/// `0xFFFF`. `false` — глиф не цветной, ничего не нарисовано.
pub(crate) fn draw_glyph(
    canvas: &Canvas,
    font: &Font,
    g: GlyphId,
    (sx, sy): (f32, f32),
    at: (i32, i32),
    sub: f32,
    paint: &Paint,
) -> bool {
    let tf = font.typeface();
    let Some(face) = CACHE.with_borrow_mut(|c| c.face(&tf)) else { return false };
    if !face.has_paint(g) {
        return false;
    }
    let foreground = paint.color();
    let key = Key::new(&tf, font, g, (sx, sy), sub, foreground);
    let glyph = CACHE.with_borrow_mut(|c| {
        c.glyph(key, || make_glyph(&face, &tf, font, g, (sx, sy), sub, foreground).unwrap_or(Glyph::Empty))
    });
    if let Glyph::Image { left, top, image } = glyph {
        let mut p = paint.clone();
        p.set_shader(None);
        p.set_style(sk::paint::Style::Fill);
        canvas.draw_image(&image, ((at.0 + left) as f32, (at.1 + top) as f32), Some(&p));
    }
    true
}

/// Целые границы цветного глифа для `SkFont::getBounds` (measureText): `generateColorV1Metrics`
/// без субпиксельного сдвига при масштабе 1 и `SaturateGlyphBounds`. `None` — глиф не цветной.
pub(crate) fn ink_bounds(font: &Font, g: GlyphId) -> Option<Rect> {
    let tf = font.typeface();
    let face = CACHE.with_borrow_mut(|c| c.face(&tf))?;
    if !face.has_paint(g) {
        return None;
    }
    let alias = font.edging() == sk::font::Edging::Alias;
    let key = Key::new(&tf, font, g, (1.0, 1.0), 0.0, Color::BLACK);
    let b = CACHE.with_borrow_mut(|c| {
        c.bounds(key, || {
            let fref = face.font()?;
            let (root, clip) = tree(&face, &fref, g, Color4f::from(Color::BLACK))?;
            let render = text_size_render(&tf, font.size(), alias);
            let painter = Painter { font: fref, coords: &face.coords, render, aa: !alias };
            let mut matrix = sk_xform(font, (1.0, 1.0));
            matrix.pre_scale((render, render), None);
            Some(painter.metrics(&root, &clip, &matrix)?.round_out())
        })
    });
    Some(b.map_or(Rect::new_empty(), Rect::from_irect))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stop(position: f32, v: f32) -> Stop {
        Stop { position, color: Color4f::new(v, v, v, 1.0) }
    }

    #[test]
    fn truncate_start_interpolates_and_drops_before() {
        let mut s = vec![stop(0.0, 0.0), stop(0.5, 0.5), stop(1.0, 1.0)];
        truncate_to_stop_interpolating(0.25, &mut s, Truncate::Start);
        assert_eq!(s, vec![stop(0.0, 0.25), stop(0.5, 0.5), stop(1.0, 1.0)]);
        let mut s = vec![stop(0.0, 0.0), stop(0.5, 0.5), stop(1.0, 1.0)];
        truncate_to_stop_interpolating(0.75, &mut s, Truncate::End);
        assert_eq!(s, vec![stop(0.0, 0.0), stop(0.5, 0.5), stop(1.0, 0.75)]);
        // Вне диапазона стопов — без изменений.
        let mut s = vec![stop(0.2, 0.0), stop(0.8, 1.0)];
        truncate_to_stop_interpolating(0.1, &mut s, Truncate::Start);
        assert_eq!(s, vec![stop(0.2, 0.0), stop(0.8, 1.0)]);
    }

    #[test]
    fn linear_projects_onto_perpendicular_and_normalizes_stops() {
        // p2 по вертикали от p0: p3 = p1 по горизонтали; стопы 0.25..0.75 -> 0..1, концы
        // линии сдвигаются на ту же долю.
        let f = linear_fill(
            Point::new(0.0, 0.0),
            Point::new(4.0, 3.0),
            Point::new(0.0, 1.0),
            TileMode::Clamp,
            &[stop(0.25, 0.0), stop(0.75, 1.0)],
        );
        assert_eq!(
            f,
            Fill::Linear {
                points: [Point::new(1.0, 0.0), Point::new(3.0, 0.0)],
                tile: TileMode::Clamp,
                stops: vec![stop(0.0, 0.0), stop(1.0, 1.0)]
            }
        );
        // Параллельные p0p1 и p0p2 — первый цвет.
        let f = linear_fill(Point::new(0.0, 0.0), Point::new(1.0, 1.0), Point::new(2.0, 2.0), TileMode::Clamp, &[stop(0.0, 0.3), stop(1.0, 1.0)]);
        assert_eq!(f, Fill::Solid(stop(0.0, 0.3).color));
        // Совпавшие стопы: при повторе — ничего, при Clamp — добавлен стоп +1.
        let s = [stop(0.5, 0.0), stop(0.5, 1.0)];
        assert_eq!(linear_fill(Point::new(0.0, 0.0), Point::new(1.0, 0.0), Point::new(0.0, 1.0), TileMode::Repeat, &s), Fill::Nothing);
    }

    #[test]
    fn sweep_converts_ccw_to_cw_and_reverses_stops() {
        // 0..90 против часовой (шрифт) -> 270..360 по часовой; стопы обращены.
        let f = sweep_fill(Point::new(0.0, 0.0), 0.0, 90.0, TileMode::Clamp, &[stop(0.0, 0.0), stop(0.25, 0.5), stop(1.0, 1.0)]);
        assert_eq!(
            f,
            Fill::Sweep {
                center: Point::new(0.0, 0.0),
                start: 270.0,
                end: 360.0,
                tile: TileMode::Clamp,
                stops: vec![stop(0.0, 1.0), stop(0.75, 0.5), stop(1.0, 0.0)]
            }
        );
        assert_eq!(sweep_fill(Point::new(0.0, 0.0), 30.0, 30.0, TileMode::Mirror, &[stop(0.0, 0.0), stop(1.0, 1.0)]), Fill::Nothing);
    }

    #[test]
    fn radial_negative_start_radius_truncates_at_zero() {
        // r(t) = -1 + 2t: нулевой радиус при t = 0.5; начало сдвигается туда, первый стоп —
        // цвет середины.
        let f = radial_fill(Point::new(0.0, 0.0), -1.0, Point::new(4.0, 0.0), 1.0, TileMode::Clamp, &[stop(0.0, 0.0), stop(1.0, 1.0)]);
        assert_eq!(
            f,
            Fill::Conical {
                start: Point::new(2.0, 0.0),
                start_radius: 0.0,
                end: Point::new(4.0, 0.0),
                end_radius: 1.0,
                tile: TileMode::Clamp,
                stops: vec![stop(0.0, 0.5), stop(1.0, 1.0)]
            }
        );
        // Оба радиуса отрицательны и равны — ничего.
        assert_eq!(radial_fill(Point::new(0.0, 0.0), -1.0, Point::new(1.0, 0.0), -1.0, TileMode::Clamp, &[stop(0.0, 0.0), stop(1.0, 1.0)]), Fill::Nothing);
    }

    /// Шрифт `sfnt` с добавленными `COLR` версии 0 (глиф `base` — один слой, глиф `layer`) и
    /// `CPAL` из одного цвета. Суммы не пересчитываются.
    fn with_colr_v0(sfnt: &[u8], base: u16, layer: u16) -> Vec<u8> {
        let be = |v: &[u16]| v.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<u8>>();
        // Версия, число записей, смещение записей (14), смещение слоёв (20), число слоёв.
        let colr = be(&[0, 1, 0, 14, 0, 20, 1, base, 0, 1, layer, 0]);
        // Версия, цветов в палитре, палитр, записей, смещение записей (14), первая запись; BGRA.
        let mut cpal = be(&[0, 1, 1, 1, 0, 14, 0]);
        cpal.extend([0, 0, 255, 255]);
        let u32be = |o: usize| u32::from_be_bytes(sfnt[o..o + 4].try_into().unwrap()) as usize;
        let count = usize::from(u16::from_be_bytes([sfnt[4], sfnt[5]]));
        let mut tables: Vec<([u8; 4], &[u8])> = (0..count)
            .map(|i| 12 + i * 16)
            .map(|r| (sfnt[r..r + 4].try_into().unwrap(), &sfnt[u32be(r + 8)..][..u32be(r + 12)]))
            .collect();
        tables.extend([(*b"COLR", &colr[..]), (*b"CPAL", &cpal[..])]);
        tables.sort_by_key(|t| t.0);
        let mut out = sfnt[..4].to_vec();
        let log = tables.len().ilog2() as u16;
        out.extend(be(&[tables.len() as u16, 16 << log, log, tables.len() as u16 * 16 - (16 << log)]));
        let mut body = Vec::new();
        for (tag, data) in &tables {
            out.extend(tag);
            for v in [0, 12 + tables.len() * 16 + body.len(), data.len()] {
                out.extend((v as u32).to_be_bytes());
            }
            body.extend(*data);
            body.resize(body.len().next_multiple_of(4), 0);
        }
        out.extend(body);
        out
    }

    /// Неосновной экземпляр `fvar` из каталога шрифтов: краски глифа найдены, а точка вариаций —
    /// этого экземпляра, не основного начертания.
    #[test]
    fn named_instance_of_variable_font_keeps_color_glyphs() {
        let sfnt = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/webfont/Inter-VF.subset.ttf")).unwrap();
        let sfnt = with_colr_v0(&sfnt, 1, 2);
        let coords = |weight: i32| {
            let tf = crate::fontdir::single_file_face(&sfnt, "colr", weight);
            let (_, index) = tf.to_font_bytes().unwrap();
            assert!(is_color_glyph(&tf, 1), "вес {weight}, индекс {index:#x}");
            assert!(!is_color_glyph(&tf, 2));
            Face::new(&tf).unwrap().coords
        };
        let axis = |v: Vec<F2Dot14>| v.iter().map(|c| c.to_f32()).collect::<Vec<_>>();
        // Оси Inter: wght 100..400..900, slnt -10..0; крайние веса — концы нормированной оси.
        assert_eq!(axis(coords(400)), [0.0, 0.0]);
        assert_eq!(axis(coords(900)), [1.0, 0.0]);
        assert_eq!(axis(coords(100)), [-1.0, 0.0]);
    }

    /// Segoe UI Emoji (`seguiemj.ttf`, COLRv1): 😀 — цветной глиф с образом и целыми
    /// границами, региональный индикатор 🇺 — без красок (маска DW).
    #[test]
    #[ignore = "нужен UNTRA_FONTS_DIR"]
    fn segoe_emoji_color_decision_per_glyph() {
        let dir = std::path::PathBuf::from(std::env::var_os("UNTRA_FONTS_DIR").expect("UNTRA_FONTS_DIR"));
        let bytes = std::fs::read(dir.join("seguiemj.ttf")).unwrap();
        let tf = sk::FontMgr::new().new_from_data(sk::Data::new_copy(&bytes), None).unwrap();
        let font = Font::from_typeface(&tf, 32.0);
        let grin = font.unichar_to_glyph('\u{1F600}' as i32);
        let flag = font.unichar_to_glyph('\u{1F1FA}' as i32);
        assert!(grin != 0 && flag != 0);
        assert!(is_color_glyph(&tf, grin));
        assert!(!is_color_glyph(&tf, flag));
        assert!(ink_bounds(&font, flag).is_none());
        let b = ink_bounds(&font, grin).unwrap();
        assert!(b.width() > 20.0 && b.height() > 20.0 && b.left == b.left.floor() && b.bottom == b.bottom.floor());

        let info = ImageInfo::new_n32_premul((64, 64), None);
        let mut s = sk::surfaces::raster(&info, None, None).unwrap();
        s.canvas().clear(Color::WHITE);
        let paint = Paint::new(Color4f::from(Color::BLACK), None);
        assert!(draw_glyph(s.canvas(), &font, grin, (1.0, 1.0), (16, 48), 0.0, &paint));
        assert!(!draw_glyph(s.canvas(), &font, flag, (1.0, 1.0), (16, 48), 0.0, &paint));
        let img = s.image_snapshot();
        let px = img.peek_pixels().unwrap();
        let colored = (0..64)
            .flat_map(|y| (0..64).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let c = px.get_color((x, y));
                c.r().abs_diff(c.g()) > 40 || c.g().abs_diff(c.b()) > 40
            })
            .count();
        assert!(colored > 100, "цветных пикселей {colored}");
    }

    /// Синтетический курсив (`skewX` = -1/4, `FontPlatformData::SetupSkFont`) сразу после
    /// обычного начертания: границы берутся не из кеша обычного, наклон сдвигает правый край
    /// вправо, верх и низ не меняются.
    #[test]
    #[ignore = "нужен UNTRA_FONTS_DIR"]
    fn segoe_emoji_synthetic_italic_bounds_not_cached_as_upright() {
        let dir = std::path::PathBuf::from(std::env::var_os("UNTRA_FONTS_DIR").expect("UNTRA_FONTS_DIR"));
        let bytes = std::fs::read(dir.join("seguiemj.ttf")).unwrap();
        let tf = sk::FontMgr::new().new_from_data(sk::Data::new_copy(&bytes), None).unwrap();
        let mut font = Font::from_typeface(&tf, 32.0);
        let grin = font.unichar_to_glyph('\u{1F600}' as i32);
        let upright = ink_bounds(&font, grin).unwrap();
        font.set_skew_x(-0.25);
        let italic = ink_bounds(&font, grin).unwrap();
        assert!(italic.right > upright.right, "{upright:?} -> {italic:?}");
        assert_eq!((italic.top, italic.bottom), (upright.top, upright.bottom));
    }

    fn base64(s: &str) -> Vec<u8> {
        let val = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            _ => 63,
        };
        let s: Vec<u8> = s.bytes().filter(|&c| c != b'=').collect();
        s.chunks(4)
            .flat_map(|q| {
                let n = q.iter().enumerate().fold(0u32, |n, (i, &c)| n | (u32::from(val(c)) << (18 - 6 * i)));
                let b = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
                b.into_iter().take(q.len() - 1)
            })
            .collect()
    }

    /// `fillStyle` пробы: `#rgb` или `rgba(r,g,b,a)`.
    fn fill_color(s: &str) -> Color4f {
        if let Some(h) = s.strip_prefix('#') {
            let v: Vec<f32> = h.chars().map(|c| c.to_digit(16).unwrap() as f32 * 17.0 / 255.0).collect();
            return Color4f::new(v[0], v[1], v[2], 1.0);
        }
        let v: Vec<f32> = s.trim_start_matches("rgba(").trim_end_matches(')').split(',').map(|x| x.trim().parse().unwrap()).collect();
        Color4f::new(v[0] / 255.0, v[1] / 255.0, v[2] / 255.0, v[3])
    }

    /// Сверка с пикселями Chrome 157 Windows (проба на мосту, briefs/g-dw-colr-probe.md):
    /// для каждой сцены из одного цветного глифа — образ `draw_glyph` в той же точке на
    /// прозрачном холсте против `getImageData`, границы `ink_bounds` против
    /// `actualBoundingBox*`. Позиция — `SkGlyphPositionRoundingSpec` для субпикселя по x:
    /// `floor(x + 1/8)`, доля — четверть вниз; синтетический курсив — `skewX` = -1/4.
    /// Данные: `UNTRA_COLR_PROBE` = каталог пробы (`gpu/*.out`, `colr0.ttf`, `colr1.ttf`),
    /// Segoe UI Emoji — из `UNTRA_FONTS_DIR`.
    #[test]
    #[ignore = "нужны UNTRA_COLR_PROBE и UNTRA_FONTS_DIR"]
    fn chrome_probe_pixels_and_bounds() {
        let probe = std::path::PathBuf::from(std::env::var_os("UNTRA_COLR_PROBE").expect("UNTRA_COLR_PROBE"));
        let fonts = std::path::PathBuf::from(std::env::var_os("UNTRA_FONTS_DIR").expect("UNTRA_FONTS_DIR"));
        let mgr = sk::FontMgr::new();
        let load = |p: std::path::PathBuf| mgr.new_from_data(sk::Data::new_copy(&std::fs::read(p).unwrap()), None).unwrap();
        let faces: HashMap<&str, Typeface> = [
            ("Segoe UI Emoji", load(fonts.join("seguiemj.ttf"))),
            ("colr1", load(probe.join("colr1.ttf"))),
            ("colr0", load(probe.join("colr0.ttf"))),
        ]
        .into_iter()
        .collect();
        let mode = std::env::var("UNTRA_COLR_PROBE_MODE").unwrap_or_else(|_| "gpu".into());
        let mut outs: Vec<_> = std::fs::read_dir(probe.join(&mode))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "out"))
            .collect();
        outs.sort();
        let (mut total, mut fontations, mut bad_px, mut bad_bounds) = (0, 0, Vec::new(), Vec::new());
        for out in outs {
            let text = std::fs::read_to_string(&out).unwrap();
            let json = &text[text.find('{').expect("JSON пробы")..];
            let v: serde_json::Value = serde_json::from_str(json.trim()).unwrap();
            for s in v["scenes"].as_array().unwrap() {
                let chars: Vec<char> = s["text"].as_str().unwrap().chars().collect();
                let tf = &faces[s["font"].as_str().unwrap()];
                let px = s["px"].as_f64().unwrap() as f32;
                let mut font = Font::from_typeface(tf, px);
                font.set_subpixel(true);
                font.set_edging(sk::font::Edging::AntiAlias);
                if s["style"] == "italic" {
                    font.set_skew_x(-0.25);
                }
                let g = font.unichar_to_glyph(chars[0] as i32);
                if chars.len() != 1 || !is_color_glyph(tf, g) {
                    continue;
                }
                // Веб-шрифт с COLRv1 Chrome Windows строит Fontations, не DirectWrite
                // (`web_font_typeface_factory.cc`: `IsColrCpalColorFontV1` ->
                // `MakeFontationsFallbackPreferred`); COLRv0 — DirectWrite (`MakeColrV0Typeface`).
                if s["font"] == "colr1" {
                    fontations += 1;
                    continue;
                }
                total += 1;
                let id = format!("{}#{} {} U+{:X} {}px {} x={}", out.file_name().unwrap().to_string_lossy(), s["id"], s["font"], chars[0] as u32, px, s["style"], s["x"]);
                // Границы measureText: x-начало 0, базовая линия 0.
                let b = ink_bounds(&font, g).unwrap();
                let m: Vec<f64> = s["m"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
                let ours = [-b.left, b.right, -b.top, b.bottom].map(f64::from);
                if ours.iter().zip(&m[1..]).any(|(a, c)| (a - c).abs() > 1e-3) {
                    bad_bounds.push(format!("{id}: наши {ours:?}, Chrome {:?}", &m[1..]));
                }
                // Пиксели.
                let (w, h) = (s["w"].as_i64().unwrap() as i32, s["h"].as_i64().unwrap() as i32);
                let x = s["x"].as_f64().unwrap() as f32 + 0.125;
                let (at, sub) = ((x.floor() as i32, s["y"].as_i64().unwrap() as i32), ((x - x.floor()) * 4.0).floor() / 4.0);
                let info = ImageInfo::new_n32_premul((w, h), None);
                let mut surface = sk::surfaces::raster(&info, None, None).unwrap();
                surface.canvas().clear(Color::TRANSPARENT);
                let paint = Paint::new(fill_color(s["fill"].as_str().unwrap()), None);
                assert!(draw_glyph(surface.canvas(), &font, g, (1.0, 1.0), at, sub, &paint));
                let rgba = ImageInfo::new((w, h), sk::ColorType::RGBA8888, sk::AlphaType::Unpremul, None);
                let mut ours = vec![0u8; (w * h * 4) as usize];
                assert!(surface.read_pixels(&rgba, &mut ours, (w * 4) as usize, (0, 0)));
                let chrome = base64(s["rgba"].as_str().unwrap());
                assert_eq!(chrome.len(), ours.len(), "{id}");
                if let Some(dir) = std::env::var_os("UNTRA_COLR_DUMP") {
                    let name = format!("{}-{}.rgba", out.file_stem().unwrap().to_string_lossy(), s["id"]);
                    std::fs::write(std::path::Path::new(&dir).join(name), &ours).unwrap();
                }
                let diff: Vec<u8> = ours.iter().zip(&chrome).map(|(a, c)| a.abs_diff(*c)).collect();
                let n = diff.iter().filter(|&&d| d != 0).count();
                if n != 0 {
                    bad_px.push(format!("{id}: байтов {n}, макс {}", diff.iter().max().unwrap()));
                }
            }
        }
        eprintln!("сцен DirectWrite {total} (Fontations пропущено {fontations}); расходятся пиксели {}, границы {}", bad_px.len(), bad_bounds.len());
        for l in bad_px.iter().chain(&bad_bounds) {
            eprintln!("{l}");
        }
        assert!(total > 0);
        assert!(bad_px.is_empty() && bad_bounds.is_empty());
    }

    #[test]
    fn font_matrix_flips_y_and_scales_translation_to_em() {
        // Поворот на 90° против часовой в шрифте (y вверх) — по часовой на экране (y вниз):
        // ось x переходит в -y.
        let rot = dw_matrix([0.0, 1.0, -1.0, 0.0, 1024.0, 0.0], 2048.0);
        assert_eq!(rot.map_point((1.0, 0.0)), Point::new(0.5, -1.0));
        assert_eq!(rot.map_point((0.0, -1.0)), Point::new(-0.5, 0.0));
    }

    /// Дерево глифа «M» KaTeX с таблицей COLR версии 1, где корень — `paints` с начала.
    fn tree_of(paints: &[u8]) -> Option<Element> {
        use crate::strike_memo_tests::with_table;
        let plain =
            std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/webfont/KaTeX_Main-Regular.ttf")).unwrap();
        let mgr = sk::FontMgr::new();
        let gid = mgr.new_from_data(sk::Data::new_copy(&plain), None).unwrap().unichar_to_glyph('M' as i32);
        let [hi, lo] = gid.to_be_bytes();
        // BaseGlyphList @34: одна запись, краска сразу за ней.
        let mut table = vec![0u8; 34];
        (table[1], table[17]) = (1, 34);
        table.extend([0, 0, 0, 1, hi, lo, 0, 0, 0, 10]);
        table.extend(paints);
        let cpal = [0u8, 0, 0, 1, 0, 1, 0, 1, 0, 0, 0, 14, 0, 0, 0, 0, 255, 255];
        let font = with_table(&with_table(&plain, b"COLR", &table), b"CPAL", &cpal);
        let tf = mgr.new_from_data(sk::Data::new_copy(&font), None).unwrap();
        let face = Face::new(&tf).unwrap();
        assert!(face.has_paint(gid));
        let fref = face.font().unwrap();
        tree(&face, &fref, gid, Color4f::from(Color::BLACK)).map(|(root, _)| root)
    }

    /// `levels` красок `PaintComposite`, обе ветви каждой — следующая краска.
    fn composites(levels: usize) -> Vec<u8> {
        [32u8, 0, 0, 8, 3, 0, 0, 8].repeat(levels)
    }

    /// Предел — на посещённые краски, а не на байты: 14 уровней по 8 байт — уже 32767 красок.
    #[test]
    fn shared_paints_are_charged_per_visit() {
        // 13 уровней и лист — 16383 краски, каждый PaintTranslate сверху — ещё одна.
        let graph = |translates: usize, levels: usize| {
            let mut p = [14u8, 0, 0, 8, 0, 0, 0, 0].repeat(translates);
            p.extend(composites(levels));
            p.extend([2, 0, 0, 0x40, 0]);
            tree_of(&p)
        };
        assert!(graph(0, 13).is_some());
        assert!(graph(1, 13).is_some(), "ровно MAX_NODES");
        assert_eq!(graph(2, 13), None, "MAX_NODES + 1");
        assert_eq!(graph(0, 14), None);
    }

    /// Стопы общего градиента считаются на каждое посещение.
    #[test]
    fn shared_gradient_stops_are_charged_per_visit() {
        const STOPS: usize = 1 << 15;
        let gradient = {
            // PaintLinearGradient, ColorLine @+16.
            let mut g = vec![4u8, 0, 0, 16, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1];
            g.push(0);
            g.extend((STOPS as u16).to_be_bytes());
            g.extend([0u8, 0, 0, 0, 0x40, 0].repeat(STOPS));
            g
        };
        // 5 уровней — 32 градиента по 2^15 стопов: ровно MAX_STOPS.
        let mut fits = composites(5);
        fits.extend(&gradient);
        assert!(tree_of(&fits).is_some());
        // Ещё один градиент сверху: источник — тот же граф, фон — сам градиент.
        let mut over = vec![32u8, 0, 0, 8, 3, 0, 0, 48];
        over.extend(&fits);
        assert_eq!(tree_of(&over), None);
    }
}
