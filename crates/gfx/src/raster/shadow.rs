// Copyright (C) 2013 Adobe Systems Incorporated. All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
//
// 1. Redistributions of source code must retain the above
//    copyright notice, this list of conditions and the following
//    disclaimer.
// 2. Redistributions in binary form must reproduce the above
//    copyright notice, this list of conditions and the following
//    disclaimer in the documentation and/or other materials
//    provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS
// FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE
// COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT,
// INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
// (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
// SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
// HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT,
// STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
// ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED
// OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Copyright (C) 2013 Google Inc. All rights reserved.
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
// Copyright 2014 The Chromium Authors
// Copyright 2024 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   platform/geometry/float_rounded_rect.cc (`OutsetWithCornerCorrection`) — Adobe
//   platform/graphics/draw_looper_builder.cc (`AddShadow`) — Google
//   core/paint/box_painter_base.cc — The Chromium Authors, 2014 (`PaintNormalBoxShadow`,
//     `PaintInsetBoxShadow`, `ClipToBorderEdge`, `ClipToSides`, `AdjustRectForSideClipping`,
//     `ApplySpreadToShadowShape`, `AreaCastingShadowInHole`)
//   core/paint/text_shadow_painter.cc — The Chromium Authors, 2024

//! Тени боксов и текста (`box-shadow`, `text-shadow`): команда `Item::Shadow` и её рисование.

use skia_safe as sk;
use sk::{BlurStyle, ClipOp, Color4f, MaskFilter, Paint, RRect};

use super::contour::Snapped;
use super::shaped::Shaped;
use super::{Contour, Decoration, Map, decoration, draw_text, draw_text_vector};
use crate::{Font, Spacing};

/// Один слой тени: сдвиг, размытие и `spread` — CSS px.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ShadowLayer {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    /// У теней текста — ноль.
    pub spread: f32,
    /// sRGB без премультипликации, каналы и альфа `0..=1`: дробная альфа не округляется до 1/255.
    pub color: [f32; 4],
}

/// Команда тени. Слои — в порядке рисования: первый — нижний (в CSS он последний).
#[derive(Clone)]
pub enum Shadow<'f> {
    Outer(BoxShadow),
    Inner(BoxShadow),
    /// Тень отрезка текста: глифы [`super::Item::Text`] цветом слоя.
    Text { font: Font<'f>, text: String, x: f32, baseline: f32, spacing: Spacing, layer: ShadowLayer },
    /// Тени линий `text-decoration`; сами линии команда не рисует.
    Lines { lines: Vec<Decoration<'f>>, layers: Vec<ShadowLayer> },
}

/// Тени бокса одного вида.
#[derive(Debug, Clone)]
pub struct BoxShadow {
    /// У внешних теней — внешний контур рамки, у внутренних — внутренний.
    pub contour: Contour,
    /// Есть ли у фрагмента строчного бокса левый и правый край бокса.
    pub edges: [bool; 2],
    /// Под внешними тенями рисуется непрозрачный цвет фона: вырез бокса на 1 px меньше, щели
    /// между тенью и боксом нет.
    pub opaque: bool,
    pub layers: Vec<ShadowLayer>,
}

pub(super) fn draw<'f>(canvas: &sk::Canvas, map: Map, shadow: &Shadow<'f>, vector: bool, shaped: &mut Shaped<'f>) {
    match shadow {
        Shadow::Outer(s) => outer(canvas, map, s),
        Shadow::Inner(s) => inner(canvas, map, s),
        Shadow::Text { font, text, x, baseline, spacing, layer } => {
            let l = Layer::new(layer, map);
            let (x, y) = map.pt(*x, *baseline);
            let (origin, p) = ((x + l.x, y + l.y), l.paint());
            if vector {
                draw_text_vector(canvas, font, text, *spacing, origin, &p, None);
            } else {
                draw_text(canvas, font, text, *spacing, origin, map.s, &p, l.reach(), None);
            }
        }
        Shadow::Lines { lines, layers } => {
            let filters: Vec<_> = layers
                .iter()
                .map(|l| Layer::new(l, map))
                .map(|l| sk::image_filters::drop_shadow_only((l.x, l.y), (l.sigma(), l.sigma()), l.color, None, None, None))
                .collect();
            let mut p = Paint::default();
            p.set_image_filter(sk::image_filters::merge(filters, None));
            canvas.save_layer(&sk::canvas::SaveLayerRec::default().paint(&p));
            for d in lines {
                decoration::draw(canvas, map, d, shaped);
            }
            canvas.restore();
        }
    }
}

/// [`ShadowLayer`] в пикселях устройства.
struct Layer {
    x: f32,
    y: f32,
    blur: f32,
    spread: f32,
    color: Color4f,
}

impl Layer {
    fn new(l: &ShadowLayer, map: Map) -> Layer {
        let [r, g, b, a] = l.color;
        // Длины Blink — уже с масштабом и конечны (`ClampTo<float>`, css_primitive_value.cc:364):
        // бесконечная sigma дала бы тень без размытия, а не её отсутствие.
        let px = |v: f32| (v * map.s).clamp(f32::MIN, f32::MAX);
        Layer { x: px(l.x), y: px(l.y), blur: px(l.blur), spread: px(l.spread), color: Color4f::new(r, g, b, a) }
    }

    /// `ShadowData::BlurAsSigma`.
    fn sigma(&self) -> f32 {
        self.blur * 0.5
    }

    /// Насколько размытие выходит за форму (`ShadowData::RectOutsets`).
    fn reach(&self) -> f32 {
        (3.0 * self.sigma()).ceil()
    }

    /// Слой `DrawLooper`: чёрная форма через `SrcIn` цвета тени — то же, что форма этим цветом.
    fn paint(&self) -> Paint {
        let mut p = Paint::new(self.color, None);
        p.set_anti_alias(true);
        if self.blur > 0.0 {
            p.set_mask_filter(MaskFilter::blur(BlurStyle::Normal, self.sigma(), true));
        }
        p
    }
}

/// `FloatRoundedRect`: углы — верхний левый, верхний правый, нижний правый, нижний левый.
#[derive(Clone, Copy)]
struct Form {
    rect: sk::Rect,
    radii: [[f32; 2]; 4],
}

impl Form {
    fn new(c: &Snapped) -> Form {
        Form { rect: sk::Rect::from(c.rect.sk_irect()), radii: c.radii }
    }

    fn is_empty(&self) -> bool {
        self.rect.right <= self.rect.left || self.rect.bottom <= self.rect.top
    }

    fn is_rounded(&self) -> bool {
        self.radii.iter().any(|r| r[0] > 0.0 && r[1] > 0.0)
    }

    /// Радиусы больше сторон сужает сам `SkRRect` — одним множителем, как `ConstrainRadii`.
    fn rrect(&self) -> RRect {
        RRect::new_rect_radii(self.rect, &self.radii.map(|[x, y]| sk::Vector::new(x, y)))
    }

    /// `FloatRoundedRect::Inset(1)`.
    fn inset_one(self) -> Form {
        Form { rect: outset(self.rect, -1.0), radii: self.radii.map(|r| r.map(|v| (v - 1.0).max(0.0))) }
    }

    /// `AdjustRectForSideClipping`: у стороны без края тень продолжается за фрагмент.
    fn extend(mut self, l: &Layer, [left, right]: [bool; 2]) -> Form {
        if !left {
            self.rect.left -= l.x.max(0.0) + l.blur;
        }
        if !right {
            self.rect.right -= l.x.min(0.0) - l.blur;
        }
        self
    }

    /// `ApplySpreadToShadowShape`.
    fn spread(self, by: f32) -> Form {
        if by == 0.0 {
            return self;
        }
        let (w, h) = (self.rect.width(), self.rect.height());
        let radii = if w > 0.0 && h > 0.0 { self.radii.map(|r| corrected(r, (w, h), by)) } else { self.radii };
        Form { rect: outset(self.rect, by), radii }
    }

    fn draw(&self, canvas: &sk::Canvas, p: &Paint) {
        if self.is_rounded() {
            canvas.draw_rrect(self.rrect(), p);
        } else {
            canvas.draw_rect(self.rect, p);
        }
    }

    fn clip(&self, canvas: &sk::Canvas, op: ClipOp) {
        if self.is_rounded() {
            canvas.clip_rrect(self.rrect(), op, true);
        } else {
            canvas.clip_rect(self.rect, op, false);
        }
    }
}

/// `gfx::RectF::Outset`: размер не меньше нуля.
fn outset(r: sk::Rect, by: f32) -> sk::Rect {
    let (l, t) = (r.left - by, r.top - by);
    sk::Rect::new(l, t, l + (r.width() + 2.0 * by).max(0.0), t + (r.height() + 2.0 * by).max(0.0))
}

/// `ComputeOutsetAdjustedBorderRadius` (CSS Backgrounds 3 §4.2, «corner shaping»): малый радиус
/// растёт медленнее `spread`, нулевой остаётся нулевым.
fn corrected(r: [f32; 2], (w, h): (f32, f32), by: f32) -> [f32; 2] {
    if r == [0.0; 2] {
        return r;
    }
    let coverage = 2.0 * (r[0] / w).min(r[1] / h);
    r.map(|v| {
        let v = if v > by || coverage > 1.0 {
            v + by
        } else {
            v + by * (1.0 - (1.0 - v / by).powi(3) * (1.0 - coverage.powi(3)))
        };
        v.max(0.0)
    })
}

/// `PaintNormalBoxShadow`: тени — только вне бокса, вырез общий на все слои.
fn outer(canvas: &sk::Canvas, map: Map, s: &BoxShadow) {
    let border = Form::new(&s.contour.snap(map));
    canvas.save();
    let hole = if s.opaque { border.inset_one() } else { border };
    if !hole.is_empty() {
        hole.clip(canvas, ClipOp::Difference);
    }
    for l in s.layers.iter().map(|l| Layer::new(l, map)) {
        if outset(border.rect, l.spread).is_empty() {
            continue;
        }
        canvas.save();
        if s.edges != [true; 2] {
            canvas.clip_rect(side_clip(border.rect, &l, s.edges), ClipOp::Intersect, false);
        }
        canvas.translate((l.x, l.y));
        border.extend(&l, s.edges).spread(l.spread).draw(canvas, &l.paint());
        canvas.restore();
    }
    canvas.restore();
}

/// `ClipToSides`: со стороны без края тень не выходит за фрагмент.
fn side_clip(border: sk::Rect, l: &Layer, [left, right]: [bool; 2]) -> sk::Rect {
    let by = l.reach() + l.spread;
    let (x, y) = (border.left - if left { by - l.x } else { 0.0 }, border.top - (by - l.y));
    let r = border.right + if right { by + l.x } else { 0.0 };
    sk::Rect::new(x, y, r.max(x), (border.bottom + by + l.y).max(y))
}

/// `PaintInsetBoxShadow`: тень от всего, что вне дыры, видна только внутри контура.
fn inner(canvas: &sk::Canvas, map: Map, s: &BoxShadow) {
    let bounds = Form::new(&s.contour.snap(map));
    if bounds.is_empty() {
        return;
    }
    for l in s.layers.iter().map(|l| Layer::new(l, map)) {
        let hole = bounds.extend(&l, s.edges).spread(-l.spread);
        if hole.is_empty() {
            let mut p = Paint::new(l.color, None);
            p.set_anti_alias(true);
            bounds.draw(canvas, &p);
            continue;
        }
        canvas.save();
        bounds.clip(canvas, ClipOp::Intersect);
        // `AreaCastingShadowInHole`.
        let near = outset(bounds.rect, l.blur + (-l.spread).max(0.0));
        let area = sk::Rect::join2(near, near.with_offset((-l.x, -l.y)));
        canvas.translate((l.x, l.y));
        canvas.draw_drrect(RRect::new_rect(area), hole.rrect(), &l.paint());
        canvas.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Поправка угла: значения — из формулы `AdjustedRadiusDimension` (float_rounded_rect.cc:136).
    #[test]
    fn corner_correction() {
        assert_eq!(corrected([0.0; 2], (100.0, 100.0), 20.0), [0.0; 2]);
        // Радиус больше `spread` или на половину стороны — прибавляется весь `spread`.
        assert_eq!(corrected([30.0; 2], (100.0, 100.0), 20.0), [50.0; 2]);
        assert_eq!(corrected([6.0; 2], (10.0, 10.0), 20.0), [26.0; 2]);
        // coverage 0,2, ratio 0,5: 10 + 20·(1 − 0,125·(1 − 0,008)) = 27,52.
        for v in corrected([10.0; 2], (100.0, 100.0), 20.0) {
            assert!((v - 27.52).abs() < 1e-4, "{v}");
        }
        assert_eq!(corrected([4.0, 12.0], (100.0, 100.0), -8.0), [0.0, 4.0]);
    }
}
