//! Тени боксов и текста. Первая в списке CSS — верхняя.

use untra_gfx::{self as gfx, BoxShadow, Contour, Item, ShadowLayer};
use untra_layout::{PaintBox, Shadow};

/// Внешние тени; `contour` — внешний контур рамки.
pub(super) fn outer(out: &mut Vec<Item<'_>>, b: &PaintBox<'_>, contour: &Contour) {
    out.extend(boxed(b, contour, false).map(|s| Item::Shadow(gfx::Shadow::Outer(s))));
}

/// Внутренние тени; `contour` — внутренний контур рамки.
pub(super) fn inner(out: &mut Vec<Item<'_>>, b: &PaintBox<'_>, contour: &Contour) {
    out.extend(boxed(b, contour, true).map(|s| Item::Shadow(gfx::Shadow::Inner(s))));
}

/// Тени одного вида; `None` — рисовать нечего.
fn boxed(b: &PaintBox<'_>, contour: &Contour, inset: bool) -> Option<BoxShadow> {
    // `ShadowIsFullyObscured`: тень без сдвига, размытия и `spread` закрыта самим боксом.
    let seen = |s: &&Shadow| s.inset == inset && [s.x, s.y, s.blur, s.spread] != [0.0; 4];
    let layers = layers(b.shadows.iter().filter(seen));
    let opaque = b.background.is_some_and(|c| c.a >= 1.0) && !b.shadows.iter().any(|s| s.inline_box);
    (!layers.is_empty()).then_some(BoxShadow { contour: *contour, edges: b.edges, opaque, layers })
}

/// Тени текста — под командами `out[start..]`. Порядок Blink (`TextFragmentPainter::Paint`): тени
/// глифов, `underline` и `overline` со своими тенями, глифы, тени `line-through` поверх глифов и
/// сама линия.
pub(super) fn text(out: &mut Vec<Item<'_>>, start: usize, shadows: &[Shadow]) {
    let layers = layers(shadows.iter());
    if layers.is_empty() {
        return;
    }
    let drawn = out.split_off(start);
    for layer in &layers {
        out.extend(drawn.iter().filter_map(|i| match i {
            Item::Text { font, text, x, baseline, spacing, .. } => Some(Item::Shadow(gfx::Shadow::Text {
                font: font.clone(),
                text: text.clone(),
                x: *x,
                baseline: *baseline,
                spacing: *spacing,
                layer: *layer,
            })),
            _ => None,
        }));
    }
    let glyphs = drawn.iter().position(|i| matches!(i, Item::Text { .. })).unwrap_or(drawn.len());
    let (under, over) = drawn.split_at(glyphs);
    let (under, over) = (lines(under, &layers), lines(over, &layers));
    let mut drawn = drawn.into_iter().peekable();
    out.extend(under);
    out.extend(drawn.by_ref().take(glyphs));
    while let Some(i) = drawn.next_if(|i| matches!(i, Item::Text { .. })) {
        out.push(i);
    }
    out.extend(over);
    out.extend(drawn);
}

/// Тени линий среди `items`.
fn lines<'f>(items: &[Item<'f>], layers: &[ShadowLayer]) -> Option<Item<'f>> {
    let lines: Vec<_> = items
        .iter()
        .filter_map(|i| match i {
            Item::Decoration(d) => Some((**d).clone()),
            _ => None,
        })
        .collect();
    (!lines.is_empty()).then(|| Item::Shadow(gfx::Shadow::Lines { lines, layers: layers.to_vec() }))
}

/// Видимые слои снизу вверх.
fn layers<'a>(shadows: impl DoubleEndedIterator<Item = &'a Shadow>) -> Vec<ShadowLayer> {
    shadows
        .rev()
        .filter(|s| s.color.a > 0.0)
        .map(|s| {
            let c = s.color;
            ShadowLayer {
                x: s.x,
                y: s.y,
                blur: s.blur,
                spread: s.spread,
                color: [c.r / 255.0, c.g / 255.0, c.b / 255.0, c.a],
            }
        })
        .collect()
}
