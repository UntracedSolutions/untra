//! Фон и рамка бокса, отсечение его содержимого.

use untra_gfx::{self as gfx, BorderContour, Contour, InnerContour, Item};
use untra_layout::{BorderSide, BorderStyle, ImageArea, Images, PaintBox, PaintClip, PaintImages, PhysicalRect};

use super::images::{self, Fetch, FrameItem, Layer};
use super::{ClipRect, rect, rgba, shadow};

/// Как фон не выглядывает из-под сглаженного скруглённого края (Blink `BackgroundBleedAvoidance`).
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Bleed {
    None,
    /// Рамка закрывает край фона: фон отступает под неё на эту долю её ширины.
    Shrink(f32),
    /// Фон и рамка — в одном слое, отсечённом внешним контуром.
    Layer,
}

/// `BoxDecorationData::ComputeBleedAvoidance`. Непрозрачность верхней картинки
/// (`ImageOccludesNextLayers`) не проверяется: слой тогда лишний, картина та же.
fn bleed(b: &PaintBox<'_>, images: Option<&PaintImages<'_>>) -> Bleed {
    let layers = images.map_or(0, |p| p.images.background.len());
    if b.radii.is_zero() || (b.background.is_none() && layers == 0) {
        return Bleed::None;
    }
    let sides = [b.border.top, b.border.right, b.border.bottom, b.border.left];
    if !sides.iter().any(visible) {
        return if layers > usize::from(b.background.is_none()) { Bleed::Layer } else { Bleed::None };
    }
    // `BorderEdge::ObscuresBackgroundEdge`; сторон, которых у фрагмента строчного бокса нет, не
    // видно, и фон они не открывают.
    let present = [true, b.edges[1], true, b.edges[0]];
    let open = |s: BorderStyle| matches!(s, BorderStyle::Hidden | BorderStyle::Dotted | BorderStyle::Dashed);
    let obscures = |s: &BorderSide| s.color.a >= 1.0 && !open(s.style);
    if !sides.iter().zip(present).all(|(s, present)| !present || obscures(s)) {
        return Bleed::Layer;
    }
    // `BackgroundContouredRectAdjustedForBleedAvoidance`; `double` тоньше 3 px — сплошная.
    let double = sides.iter().any(|s| s.style == BorderStyle::Double && s.width.to_f32() >= 3.0);
    Bleed::Shrink(if double { 1.0 / 6.0 } else { 0.5 })
}

fn visible(s: &BorderSide) -> bool {
    s.width.to_f32() > 0.0 && border_style(s.style) != gfx::BorderStyle::None
}

/// Команды бокса в порядке `BoxFragmentPainter::PaintBoxDecorationBackground`: внешние тени, цвет и
/// картинки фона, внутренние тени, рамка; затем содержимое замещаемого элемента. `pictures` —
/// картинки этого же бокса, `viewport`, `fetch` и `frame` — для них ([`super::display_list`]).
pub(super) fn paint(
    out: &mut Vec<Item<'_>>,
    b: &PaintBox<'_>,
    shift: (f32, f32),
    pictures: Option<&PaintImages<'_>>,
    viewport: ClipRect,
    fetch: &mut Fetch<'_>,
    frame: &mut FrameItem<'_>,
) {
    let area = rect(b.border_box, shift);
    let contour = Contour { rect: area, radii: b.radii, insets: [0.0; 4] };
    shadow::outer(out, b, &contour);
    let sides = [b.border.top, b.border.right, b.border.bottom, b.border.left];
    let widths = sides.map(|s: BorderSide| s.width.to_f32());
    let inner = Contour { insets: widths, ..contour };
    let bleed = bleed(b, pictures);
    if bleed == Bleed::Layer {
        out.push(Item::PushClipContour(Box::new((area, contour))));
        out.push(Item::PushOpacity(1.0));
    }
    if let Some(c) = b.background {
        let color = rgba(c);
        out.push(match (b.background_clip, bleed) {
            (ImageArea::Border, Bleed::Shrink(part)) => {
                Item::FillInner { contour: Box::new(InnerContour { outer: inner, part, padding: [0.0; 4] }), color }
            }
            (ImageArea::Border, Bleed::None) if !b.radii.is_zero() => Item::FillContour { contour: Box::new(contour), color },
            (ImageArea::Border, _) => Item::Fill { rect: area, color },
            (ImageArea::Padding, _) => Item::FillContour { contour: Box::new(inner), color },
            (ImageArea::Content, _) => {
                let padding = insets(b.padding_box, b.content_box);
                Item::FillInner { contour: Box::new(InnerContour { outer: inner, part: 1.0, padding }), color }
            }
        });
    }
    if let Some(p) = pictures {
        layers(out, p, shift, viewport, (Layer::Background, widths, bleed), fetch, frame);
    }
    shadow::inner(out, b, &inner);
    if sides.iter().any(visible) {
        let border = gfx::Border {
            rect: area,
            widths,
            colors: sides.map(|s| rgba(s.color)),
            styles: sides.map(|s| border_style(s.style)),
        };
        out.push(if b.radii.is_zero() {
            Item::Border(border)
        } else {
            Item::BorderContour(Box::new(BorderContour { border, radii: b.radii, clipped: bleed == Bleed::Layer }))
        });
    }
    if bleed == Bleed::Layer {
        out.extend([Item::PopOpacity, Item::PopClip]);
    }
    if let Some(p) = pictures {
        layers(out, p, shift, viewport, (Layer::Content, widths, bleed), fetch, frame);
    }
}

/// Картинки бокса; у скруглённого каждый слой — внутри контура своей области (`background-clip`,
/// Blink `ContouredBorderRectForClip`), содержимое замещаемого элемента — внутри контура поля
/// содержимого. `what` — что рисовать, ширины рамки и защита от ореола.
pub(super) fn layers(
    out: &mut Vec<Item<'_>>,
    p: &PaintImages<'_>,
    shift: (f32, f32),
    viewport: ClipRect,
    what: (Layer, [f32; 4], Bleed),
    fetch: &mut Fetch<'_>,
    frame: &mut FrameItem<'_>,
) {
    let (layer, widths, bleed) = what;
    if p.radii.is_zero() {
        images::paint(out, p, shift, viewport, layer, fetch, frame);
        return;
    }
    let inner = Contour { rect: rect(p.border_box, shift), radii: p.radii, insets: widths };
    let clip = |area: ImageArea| {
        Some(match (area, bleed) {
            (ImageArea::Border, Bleed::Layer) => return None,
            (ImageArea::Border, Bleed::None) => Item::PushClipContour(Box::new((inner.rect, Contour { insets: [0.0; 4], ..inner }))),
            (ImageArea::Border, Bleed::Shrink(part)) => {
                Item::PushClipInner(Box::new(InnerContour { outer: inner, part, padding: [0.0; 4] }))
            }
            (ImageArea::Padding, _) => Item::PushClipContour(Box::new((inner.rect, inner))),
            (ImageArea::Content, _) => {
                let padding = insets(p.padding_box, p.content_box);
                Item::PushClipInner(Box::new(InnerContour { outer: inner, part: 1.0, padding }))
            }
        })
    };
    let mut clipped = |p: &PaintImages<'_>, area: ImageArea| {
        let start = out.len();
        images::paint(out, p, shift, viewport, layer, fetch, frame);
        // Недоступную картинку отсекать незачем, а кадр обрезан своим контуром (`Item::Frame`).
        if matches!(out[start..], [] | [Item::Frame { .. }]) {
            return;
        }
        if let Some(clip) = clip(area) {
            out.insert(start, clip);
            out.push(Item::PopClip);
        }
    };
    let list = match layer {
        Layer::Background => &p.images.background,
        Layer::Mask => &p.images.mask,
        Layer::Content => {
            if p.images.content.is_some() {
                clipped(p, ImageArea::Content);
            }
            return;
        }
    };
    for l in list.iter().rev() {
        let mut one = Images { background: Vec::new(), mask: Vec::new(), content: None, ..*p.images };
        let to = if layer == Layer::Mask { &mut one.mask } else { &mut one.background };
        to.push(l.clone());
        clipped(&PaintImages { images: &one, ..*p }, l.clip);
    }
}

/// [`layers`] картинок `p` без их [`PaintBox`]: ширины рамки — между рамкой и полем отступа.
pub(super) fn alone(p: &PaintImages<'_>, layer: Layer) -> (Layer, [f32; 4], Bleed) {
    (layer, insets(p.border_box, p.padding_box), Bleed::None)
}

/// Отступы `inner` от сторон `outer`: верх, право, низ, лево.
fn insets(outer: PhysicalRect, inner: PhysicalRect) -> [f32; 4] {
    let start = inner.offset - outer.offset;
    [
        start.top,
        outer.size.width - start.left - inner.size.width,
        outer.size.height - start.top - inner.size.height,
        start.left,
    ]
    .map(|v| v.to_f32())
}

/// Начало отсечения; закрывает `Item::PopClip`.
pub(super) fn clip(c: &PaintClip, shift: (f32, f32)) -> Item<'static> {
    let area = rect(c.rect, shift);
    match c.rounded {
        None => Item::PushClip(area),
        Some(r) => {
            let w = r.widths;
            let insets = [w.top, w.right, w.bottom, w.left].map(|v| v.to_f32());
            Item::PushClipContour(Box::new((area, Contour { rect: rect(r.border_box, shift), radii: r.radii, insets })))
        }
    }
}

/// Стили рамки, которых нет в `gfx` (`groove`, `ridge`, `inset`, `outset` — оттенки цвета по
/// сторонам), рисуются сплошными (долг в `SPEC.md`).
fn border_style(s: BorderStyle) -> gfx::BorderStyle {
    match s {
        BorderStyle::None | BorderStyle::Hidden => gfx::BorderStyle::None,
        BorderStyle::Solid | BorderStyle::Groove | BorderStyle::Ridge | BorderStyle::Inset | BorderStyle::Outset => {
            gfx::BorderStyle::Solid
        }
        BorderStyle::Dashed => gfx::BorderStyle::Dashed,
        BorderStyle::Dotted => gfx::BorderStyle::Dotted,
        BorderStyle::Double => gfx::BorderStyle::Double,
    }
}
