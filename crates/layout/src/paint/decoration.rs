//! Линии `text-decoration` отрезка текста: команда для `PaintText`. Собирает их раскладка —
//! `text_decoration.rs`.

use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Arc;

use untra_gfx::{Ink, LineKind, LineSpec, Rgba};
use untra_style::ComputedStyle;

use super::{Color, PaintText, Run};
use crate::text_decoration::InkSkip;
use crate::{DocumentText, LayoutUnit, RectF, Repaint, TextGeom};

/// Линии одной записи `text-decoration` на отрезке текста. Расстояния — от начала отрезка
/// ([`super::PaintText::x`]) и его базовой линии.
#[derive(Clone, Debug)]
pub struct Decoration {
    /// Элемент, чья запись: по нему [`Repaint`] меняет цвет.
    pub(crate) owner: Option<u32>,
    pub underline: bool,
    pub overline: bool,
    pub line_through: bool,
    pub spec: LineSpec,
    pub color: Color,
    /// Стиль определяющего бокса: от его шрифта — толщина и место линий.
    pub style: Arc<ComputedStyle>,
    /// Края линии: вместе с растянутыми пробелами до соседнего отрезка.
    pub left: LayoutUnit,
    pub right: LayoutUnit,
    /// Линия продолжается у соседнего отрезка того же фрагмента слева и справа.
    pub joined: [bool; 2],
    /// Левый край содержимого и базовая линия определяющего бокса.
    pub box_left: LayoutUnit,
    pub box_baseline: LayoutUnit,
    /// `text-decoration-skip-ink` самого текста.
    pub skip_ink: InkSkip,
    /// Линии рисуются со сглаживанием: среди записей текста есть `dotted` или `dashed`.
    pub antialias: bool,
}

impl Decoration {
    /// Команда линии `kind` отрезка `t` с началом `x` на базовой линии `baseline`.
    pub fn line<'f>(
        &self,
        kind: LineKind,
        (color, ink): (Rgba, Rc<[Ink<'f>]>),
        t: &PaintText<'_>,
        (x, baseline): (f32, f32),
        text: &DocumentText<'f>,
    ) -> Option<untra_gfx::Decoration<'f>> {
        Some(untra_gfx::Decoration {
            kind,
            spec: self.spec,
            color,
            x: x + self.left.to_f32()..x + self.right.to_f32(),
            joined: self.joined,
            baseline,
            text_font: text.font(t.style)?,
            box_left: x + self.box_left.to_f32(),
            box_baseline: baseline + self.box_baseline.to_f32(),
            font: text.font(&self.style)?,
            antialias: self.antialias,
            ink,
            skips: self.skip_ink.test().unwrap_or(|_| false),
        })
    }
}

/// Область всех линий отрезка `t` в масштабе устройства `scale`
/// (`InkOverflow::ComputeAppliedDecorationOverflow`, ink_overflow.cc:666). Рамки линий складываются, и уже
/// сумма — в пределах `LayoutUnit` от верха отрезка (`LogicalRect::EnclosingRect`): сумма целиком за пределом пуста
/// и ничего не расширяет (`LogicalRect::Unite`), а далёкая линия вместе с близкой тянет область до предела.
pub(super) fn bounds(t: &PaintText<'_>, text: &DocumentText<'_>, scale: f32) -> RectF {
    let at = (t.x.to_f32(), t.baseline.to_f32());
    let mut area = RectF::default();
    for d in t.decorations.iter() {
        let kinds =
            [(d.underline, LineKind::Underline), (d.overline, LineKind::Overline), (d.line_through, LineKind::LineThrough)];
        for (_, kind) in kinds.into_iter().filter(|k| k.0) {
            if let Some(line) = d.line(kind, (Rgba::new(0, 0, 0, 0), Rc::default()), t, at, text) {
                let r = line.bounds(scale);
                area = area.union(RectF { x: r.x, y: r.y, width: r.width, height: r.height });
            }
        }
    }
    if t.decorations.is_empty() {
        return area;
    }
    let top = at.1 - text.font(t.style).map_or(0.0, |f| f.metrics().ascent);
    let (x, width) = within_units(area.x, area.width, at.0);
    let (y, height) = within_units(area.y, area.height, top);
    RectF { x, y, width, height }
}

/// Отрезок с началом `from` и длиной `size` в пределах `LayoutUnit` от `origin`; целиком лежащий в них не меняется.
fn within_units(from: f32, size: f32, origin: f32) -> (f32, f32) {
    let (min, max) = (origin + LayoutUnit::from_raw(i32::MIN).to_f32(), origin + LayoutUnit::MAX.to_f32());
    let to = from + size;
    if min <= from && to <= max {
        return (from, size);
    }
    let from = from.clamp(min, max);
    (from, to.clamp(min, max) - from)
}

/// Линии отрезка `run` текста `t`, от внешнего предка; `fresh` — новые цвета.
pub(super) fn of<'a>(t: &'a TextGeom, run: &'a Run, fresh: Option<&Repaint>) -> Cow<'a, [Decoration]> {
    let lines = t.lines.of(run.chars[0]);
    let color = |d: &Decoration| fresh?.lines.get(&d.owner?).copied();
    if lines.iter().all(|d| color(d).is_none()) {
        return Cow::Borrowed(lines);
    }
    lines.iter().map(|d| Decoration { color: color(d).unwrap_or(d.color), ..d.clone() }).collect()
}
