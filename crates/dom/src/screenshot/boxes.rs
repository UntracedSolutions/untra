//! Фон и рамка бокса, отсечение его содержимого.

use untra_gfx::{self as gfx, Contour, Item};
use untra_layout::{BorderSide, BorderStyle, PaintBox, PaintClip};

use super::images::Layer;
use super::{rect, rgba, shadow};

/// Команды бокса: внешние тени, цвет и картинки фона, внутренние тени, рамка (Blink
/// `BoxPainterBase`/`BoxFragmentPainter::PaintBoxDecorationBackgroundWithRectImpl`), содержимое
/// замещаемого элемента; картинки рисует `images`.
pub(super) fn paint<'f>(
    out: &mut Vec<Item<'f>>,
    b: &PaintBox<'_>,
    shift: (f32, f32),
    images: &mut dyn FnMut(&mut Vec<Item<'f>>, Layer),
) {
    let rect = rect(b.border_box, shift);
    let contour = Contour { rect, radii: b.radii, insets: [0.0; 4] };
    shadow::outer(out, b, &contour);
    if let Some(c) = b.background {
        let color = rgba(c);
        out.push(if b.radii.is_zero() { Item::Fill { rect, color } } else { Item::FillContour { contour: Box::new(contour), color } });
    }
    let sides = [b.border.top, b.border.right, b.border.bottom, b.border.left];
    let widths = sides.map(|s: BorderSide| s.width.to_f32());
    images(out, Layer::Background);
    shadow::inner(out, b, &Contour { insets: widths, ..contour });
    if sides.iter().any(|s| s.width.to_f32() > 0.0 && border_style(s.style) != gfx::BorderStyle::None) {
        out.push(Item::Border(gfx::Border {
            rect,
            widths,
            colors: sides.map(|s| rgba(s.color)),
            styles: sides.map(|s| border_style(s.style)),
        }));
    }
    images(out, Layer::Content);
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
