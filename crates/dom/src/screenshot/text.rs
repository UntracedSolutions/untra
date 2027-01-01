//! Отрезок текста: глифы по шрифтам, линии `text-decoration` и тени под ними.

use untra_gfx::Item;
use untra_layout::{DocumentText, PaintText};

use super::{decoration, rgba, shadow};

pub(super) fn paint<'f>(
    out: &mut Vec<Item<'f>>,
    t: &PaintText<'_>,
    shift: (f32, f32),
    text: &DocumentText<'f>,
) {
    let start = out.len();
    let (left, baseline) = (t.x.to_f32() + shift.0, t.baseline.to_f32() + shift.1);
    let mut x = left;
    let spacing = untra_layout::text_spacing(t.style);
    for (r, font) in text.runs(t.text, t.style) {
        let piece = &t.text[r];
        let width = font.width_spaced(piece, spacing);
        out.push(Item::Text {
            font,
            text: piece.to_owned(),
            x,
            baseline,
            color: rgba(t.color),
            spacing,
        });
        x += width;
    }
    if !t.decorations.is_empty() {
        decoration::under(out, start, t, (left, baseline), text);
        decoration::over(out, t, (left, baseline), text);
    }
    shadow::text(out, start, &t.shadows());
}
