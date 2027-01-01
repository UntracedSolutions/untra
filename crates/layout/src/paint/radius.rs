//! Скругления боксов (`border-*-radius`): радиусы команд отрисовки и отсечений.

use untra_gfx::Radii;

use crate::{BoxEdges, Geom, Layout, PhysicalOffset, PhysicalRect};

/// Отсечение внутренним контуром: рамка бокса, радиусы её углов и ширины сторон рамки.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct RoundedClip {
    pub border_box: PhysicalRect,
    pub radii: Radii,
    pub widths: BoxEdges,
}

impl Layout {
    /// Радиусы углов рамки бокса `el`: CSS px, проценты — от её размера (у строчного — от
    /// склеенной строки), не сужены.
    pub(super) fn radii(&self, _el: u32) -> Radii {
        Radii::default()
    }

    /// Скруглённое отсечение содержимого бокса `el`; `shift` — сдвиг прокруткой контейнеров.
    pub(super) fn rounded_clip(
        &self,
        el: u32,
        g: &Geom,
        shift: PhysicalOffset,
    ) -> Option<RoundedClip> {
        let radii = self.radii(el);
        (!radii.is_zero() && g.clip_x && g.clip_y).then(|| RoundedClip {
            border_box: PhysicalRect {
                offset: g.rect.offset + shift,
                size: g.rect.size,
            },
            radii,
            widths: BoxEdges {
                top: g.border_top,
                right: g.border_right,
                bottom: g.border_bottom,
                left: g.border_left,
            },
        })
    }
}

/// Радиусы фрагмента строчного бокса (`box-decoration-break: slice`): левые углы — у первого,
/// правые — у последнего.
pub(super) fn fragment(radii: Radii, first: bool, last: bool) -> Radii {
    let [tl, tr, br, bl] = radii.0;
    let side = |on: bool, r: [f32; 2]| if on { r } else { [0.0; 2] };
    Radii([
        side(first, tl),
        side(last, tr),
        side(last, br),
        side(first, bl),
    ])
}
