//! Линии `text-decoration` отрезка текста.

use std::rc::Rc;

use untra_gfx::{Ink, Item, LineKind};
use untra_layout::{DocumentText, PaintText};

use super::rgba;

/// `underline` и `overline` отрезка с началом `x` на базовой линии `baseline`: встают перед его
/// глифами — командами `out[start..]` (по ним же — `skip-ink`). Порядок — от внешнего предка, у
/// записи сначала `underline` (Blink `TextDecorationPainter::PaintExceptLineThrough`).
pub(super) fn under<'f>(
    out: &mut Vec<Item<'f>>,
    start: usize,
    t: &PaintText<'_>,
    (x, baseline): (f32, f32),
    text: &DocumentText<'f>,
) {
    let ink: Rc<[Ink<'f>]> = if t.decorations.iter().any(|d| (d.underline || d.overline) && d.skip_ink.test().is_some()) {
        out[start..].iter().filter_map(ink).collect()
    } else {
        Rc::default()
    };
    let mut lines = Vec::new();
    for d in t.decorations.iter() {
        let kinds = [(d.underline, LineKind::Underline), (d.overline, LineKind::Overline)];
        for (_, kind) in kinds.into_iter().filter(|k| k.0) {
            lines.extend(line(d, kind, ink.clone(), t, (x, baseline), text));
        }
    }
    out.splice(start..start, lines);
}

/// `line-through`: поверх глифов.
pub(super) fn over<'f>(
    out: &mut Vec<Item<'f>>,
    t: &PaintText<'_>,
    (x, baseline): (f32, f32),
    text: &DocumentText<'f>,
) {
    for d in t.decorations.iter().filter(|d| d.line_through) {
        out.extend(line(d, LineKind::LineThrough, Rc::default(), t, (x, baseline), text));
    }
}

fn line<'f>(
    d: &untra_layout::Decoration,
    kind: LineKind,
    ink: Rc<[Ink<'f>]>,
    t: &PaintText<'_>,
    (x, baseline): (f32, f32),
    text: &DocumentText<'f>,
) -> Option<Item<'f>> {
    d.line(kind, (rgba(d.color), ink), t, (x, baseline), text).map(|l| Item::Decoration(Box::new(l)))
}

/// Отрезок команды `item`, по глифам которого прерываются линии.
fn ink<'f>(item: &Item<'f>) -> Option<Ink<'f>> {
    let Item::Text { font, text, x, baseline, spacing, .. } = item else { return None };
    Some(Ink { font: font.clone(), text: text.clone(), x: *x, baseline: *baseline, spacing: *spacing })
}
