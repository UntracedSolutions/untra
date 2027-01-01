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
// Перенесено из Chromium: third_party/blink/renderer/platform/geometry/float_rounded_rect.cc
// (`ConstrainRadii`, `Radii::Scale`, `Radii::Outset`, `IsRenderable`),
// core/paint/contoured_border_geometry.cc (`PixelSnappedContouredBorder`,
// `PixelSnappedContouredBorderWithOutsets`), platform/graphics/graphics_context.cc
// (`FillRoundedRect`).

//! Контур бокса: прямоугольник со скруглёнными углами. Привязка к пикселям устройства и сужение
//! радиусов — только здесь.

use skia_safe as sk;
use sk::{ClipOp, Paint};

use super::{Map, Rect, Rgba, layout_raw, line_width, sk_color, transform};
use crate::border::IRect;

/// Радиусы углов в CSS-пикселях, пары «по горизонтали, по вертикали»: верхний левый, верхний
/// правый, нижний правый, нижний левый. Не сужены по размеру бокса.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Radii(pub [[f32; 2]; 4]);

impl Radii {
    pub fn is_zero(&self) -> bool {
        self.0.iter().all(|[x, y]| *x <= 0.0 || *y <= 0.0)
    }
}

/// Контур: внешний край `rect` с радиусами `radii`, отступивший внутрь на `insets` (верх, право,
/// низ, лево; ширины рамки — внутренний контур, нули — внешний). Радиусы отступившего контура —
/// суженные внешние минус отступы.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Contour {
    pub rect: Rect,
    pub radii: Radii,
    pub insets: [f32; 4],
}

/// Контур внутри внутреннего края рамки или между краями: `outer` — внешний край и ширины рамки
/// (`insets`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct InnerContour {
    pub outer: Contour,
    /// Доля ширин рамки, на которую контур отступает от внешнего края: 1 — внутренний край.
    pub part: f32,
    /// Отступ сверх рамки (верх, право, низ, лево) — до поля содержимого.
    pub padding: [f32; 4],
}

impl InnerContour {
    /// `BackgroundContouredRectAdjustedForBleedAvoidance` при доле меньше 1 (края дробные), иначе
    /// `PixelSnappedContouredBorderWithOutsets`.
    fn snap(&self, map: Map) -> (sk::RRect, bool) {
        let border = self.outer.insets.map(|w| line_width(w * map.s));
        let edge = self.outer.snap_inset(map, [0; 4]);
        let (rect, by) = if self.part < 1.0 {
            let by = border.map(|w| w as f32 * self.part);
            let [top, right, bottom, left] = by;
            let r = edge.rect;
            let rect = sk::Rect::new(r.l as f32 + left, r.t as f32 + top, r.r as f32 - right, r.b as f32 - bottom);
            (rect, by)
        } else {
            let by = [0, 1, 2, 3].map(|i| border[i] as f32 + self.padding[i] * map.s);
            (sk::Rect::from(map.irect_inset(self.outer.rect, by.map(layout_raw)).sk_irect()), by)
        };
        let radii = inset_radii(edge.radii, by);
        let rounded = radii.iter().any(|r| r[0] > 0.0 && r[1] > 0.0);
        (sk::RRect::new_rect_radii(rect, &radii.map(|[x, y]| sk::Vector::new(x, y))), rounded)
    }
}

/// Радиусы контура, отступившего внутрь на `by`.
fn inset_radii(mut radii: [[f32; 2]; 4], by: [f32; 4]) -> [[f32; 2]; 4] {
    let [top, right, bottom, left] = by;
    for (r, by) in radii.iter_mut().zip([[left, top], [right, top], [right, bottom], [left, bottom]]) {
        for (v, w) in r.iter_mut().zip(by) {
            *v = (*v - w).max(0.0);
        }
    }
    radii
}

/// Контур в пикселях устройства, радиусы сужены.
#[derive(Clone, Copy)]
pub(crate) struct Snapped {
    pub rect: IRect,
    pub radii: [[f32; 2]; 4],
}

impl Contour {
    pub(super) fn snap(&self, map: Map) -> Snapped {
        self.snap_inset(map, self.insets.map(|w| line_width(w * map.s)))
    }

    /// `PixelSnappedContouredBorderWithOutsets`: контур внутри внешнего края на целые пиксели
    /// устройства `insets` (отступы самого контура не учитываются).
    pub(crate) fn snap_inset(&self, map: Map, insets: [i32; 4]) -> Snapped {
        let outer = map.irect(self.rect);
        let radii = self.radii.0.map(|r| if r[0] > 0.0 && r[1] > 0.0 { r.map(|v| v * map.s) } else { [0.0; 2] });
        let mut c = Snapped { rect: outer, radii };
        c.constrain();
        if insets != [0; 4] {
            c.rect = map.irect_inset(self.rect, insets.map(|w| i64::from(w) * 64));
            c.radii = inset_radii(c.radii, insets.map(|w| w as f32));
        }
        c
    }
}

impl Snapped {
    fn size(&self) -> (f32, f32) {
        ((self.rect.r - self.rect.l) as f32, (self.rect.b - self.rect.t) as f32)
    }

    /// Суммы радиусов по сторонам: наибольшая горизонтальная и наибольшая вертикальная.
    fn sums(&self) -> (f32, f32) {
        let [tl, tr, br, bl] = self.radii;
        ((tl[0] + tr[0]).max(bl[0] + br[0]), (tl[1] + bl[1]).max(tr[1] + br[1]))
    }

    /// `ConstrainRadii`: один множитель на все углы.
    fn constrain(&mut self) {
        let ((w, h), (sw, sh)) = (self.size(), self.sums());
        let mut factor = 1.0f32;
        if sw > w {
            factor = factor.min(w / sw);
        }
        if sh > h {
            factor = factor.min(h / sh);
        }
        if factor == 1.0 {
            return;
        }
        for r in &mut self.radii {
            *r = r.map(|v| v * factor);
            if r[0] == 0.0 || r[1] == 0.0 {
                *r = [0.0; 2];
            }
        }
    }

    /// `IsRounded`: есть скруглённый угол.
    pub(crate) fn rounded(&self) -> bool {
        self.radii.iter().any(|r| r[0] > 0.0 && r[1] > 0.0)
    }

    /// `IsRenderable`: радиусы помещаются на сторонах. У внутреннего контура при рамке разной
    /// ширины это не всегда так.
    pub(crate) fn renderable(&self) -> bool {
        const TOLERANCE: f32 = 1.0001;
        let ((w, h), (sw, sh)) = (self.size(), self.sums());
        sw <= w * TOLERANCE && sh <= h * TOLERANCE
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rect.r <= self.rect.l || self.rect.b <= self.rect.t
    }

    /// Контур для Skia; не помещающиеся радиусы сужает `SkRRect::setRectRadii`.
    pub(crate) fn sk(&self) -> sk::RRect {
        let radii = self.radii.map(|[x, y]| sk::Vector::new(x, y));
        sk::RRect::new_rect_radii(sk::Rect::from(self.rect.sk_irect()), &radii)
    }
}

/// Под матрицей (`transformed`) края прямого контура сглажены, как у `Fill`.
pub(super) fn fill(canvas: &sk::Canvas, map: Map, contour: &Contour, color: Rgba, transformed: bool) {
    let c = contour.snap(map);
    if contour.radii.is_zero() {
        return fill_square(canvas, map.irect(contour.rect), c.rect.sk_irect(), color, transformed);
    }
    let mut p = Paint::default();
    p.set_color(sk_color(color));
    let rounded = c.rounded() && c.renderable();
    p.set_anti_alias(rounded || transformed);
    if rounded {
        canvas.draw_rrect(c.sk(), &p);
    } else {
        canvas.draw_rect(sk::Rect::from(c.rect.sk_irect()), &p);
    }
}

/// Цвет фона бокса без радиусов при `background-clip` не по рамке: `PaintFillLayer`
/// (box_painter_base.cc:1532) заливает бокс `outer` внутри `GraphicsContext::Clip` — отсечения
/// `clip` без сглаживания и под матрицей.
fn fill_square(canvas: &sk::Canvas, outer: IRect, clip: sk::IRect, color: Rgba, transformed: bool) {
    let mut p = Paint::default();
    p.set_color(sk_color(color));
    p.set_anti_alias(transformed);
    if !transformed {
        canvas.draw_rect(sk::Rect::from(clip), &p);
        return;
    }
    canvas.save();
    canvas.clip_irect(clip, ClipOp::Intersect);
    canvas.draw_rect(sk::Rect::from(outer.sk_irect()), &p);
    canvas.restore();
}

/// Отсечение прямоугольником `area` и контуром. Прямоугольник, вмещающий контур, не участвует
/// (`CombineClip`, paint_chunks_to_cc_layer.cc:463): под матрицей край сглаживается один раз.
pub(super) fn clip_both(canvas: &sk::Canvas, map: Map, area: Rect, contour: &Contour, transformed: bool) {
    let (a, c) = (map.irect(area), contour.snap(map).rect);
    if a.l > c.l || a.t > c.t || a.r < c.r || a.b < c.b {
        transform::clip(canvas, a.sk_irect(), transformed);
    }
    clip(canvas, map, contour, transformed);
}

pub(super) fn clip(canvas: &sk::Canvas, map: Map, contour: &Contour, transformed: bool) {
    let c = contour.snap(map);
    // `GraphicsContext::ClipContouredRect`.
    if c.rounded() {
        canvas.clip_rrect(c.sk(), ClipOp::Intersect, true);
    } else {
        transform::clip(canvas, c.rect.sk_irect(), transformed);
    }
}

pub(super) fn fill_inner(canvas: &sk::Canvas, map: Map, contour: &InnerContour, color: Rgba, transformed: bool) {
    let (shape, _) = contour.snap(map);
    if contour.outer.radii.is_zero() {
        return fill_square(canvas, map.irect(contour.outer.rect), shape.rect().round(), color, transformed);
    }
    let mut p = Paint::default();
    p.set_color(sk_color(color));
    p.set_anti_alias(true);
    canvas.draw_rrect(shape, &p);
}

pub(super) fn clip_inner(canvas: &sk::Canvas, map: Map, contour: &InnerContour, transformed: bool) {
    let (shape, rounded) = contour.snap(map);
    if rounded {
        canvas.clip_rrect(shape, ClipOp::Intersect, true);
    } else {
        canvas.clip_rect(shape.rect(), ClipOp::Intersect, transformed || contour.part < 1.0);
    }
}
