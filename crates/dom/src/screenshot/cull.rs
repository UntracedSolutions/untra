//! Отсев того, что заведомо мимо кадра зрителя: у такого текста не подбираются шрифты, у таких
//! картинок не берётся изображение. Снимок страницы, печать и вложенные кадры рисуют всё.
//!
//! Команды не переставляются, скобки, заливки, рамки, полосы прокрутки и вложенные кадры остаются. Где габарит
//! содержимого неизвестен (фильтр, маска, плоскость 3D-сцены, перспектива), отсева нет.

use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
use untra_css::{PropertyId, Unit, Value};
use untra_layout::{PaintImages, PaintItem, PaintText, text_spacing};

use super::{ClipRect, rect, transform};

/// Вынос глифа за перо и базовую линию в долях размера шрифта. Сам глиф до подбора шрифта неизвестен:
/// это предел координат контура (`int16`) у гарнитуры с 1000 единицами на кегль.
const GLYPH_REACH: f64 = 33.0;

/// Относительная погрешность координат: растр считает их в `f32`.
const ROUNDING: f64 = 1e-6;

/// Прямоугольник краями: левый, верхний, правый, нижний.
type Area = [f64; 4];

/// Видимая область по ходу команд отрисовки.
pub(crate) struct Cull {
    /// В координатах текущей команды; `None` — отсева нет.
    seen: Option<Area>,
    /// Она же снаружи открытых скобок.
    outer: Vec<Option<Area>>,
    /// Привязка к пикселям и сглаживание, CSS px.
    slack: f64,
    /// Наибольший `size-adjust` граней документа.
    adjust: f64,
}

impl Cull {
    /// Рисуется всё.
    pub(super) fn off() -> Cull {
        Cull { seen: None, outer: Vec::new(), slack: 0.0, adjust: 1.0 }
    }

    /// Кадр показывает `area` документа в масштабе `scale`; `adjust` — см. [`Cull::adjust`].
    pub(super) fn to(area: ClipRect, scale: f32, adjust: f32) -> Cull {
        let slack = 2.0 / f64::from(scale);
        Cull { seen: Some(grown(edges(area), slack)), outer: Vec::new(), slack, adjust: f64::from(adjust) }
    }

    /// Учесть скобку `item`; `at` — сдвиг команд, `fixed` и прочих.
    pub(super) fn step(&mut self, item: &PaintItem<'_>, at: impl Fn(bool) -> (f32, f32)) {
        let inside = match item {
            PaintItem::ClipBegin(c) => self.seen.map(|s| meet(s, grown(edges(rect(c.rect, at(c.fixed))), self.slack))),
            PaintItem::ClipPolygon { .. } => self.seen,
            PaintItem::OpacityBegin { surface, .. } | PaintItem::BlendBegin { surface, .. } => self.seen.filter(|_| !surface),
            PaintItem::TransformBegin { matrix, surface: None, fixed, .. } => {
                self.seen.and_then(|s| before(&transform::moved(matrix, at(*fixed)), s))
            }
            PaintItem::TransformBegin { .. } | PaintItem::FilterBegin { .. } | PaintItem::MaskBegin { .. } => None,
            PaintItem::ClipEnd
            | PaintItem::OpacityEnd
            | PaintItem::BlendEnd
            | PaintItem::FilterEnd
            | PaintItem::TransformEnd
            | PaintItem::MaskEnd(_) => {
                self.seen = self.outer.pop().flatten();
                return;
            }
            PaintItem::Box(_) | PaintItem::Text(_) | PaintItem::Images(_) | PaintItem::Canvas { .. } | PaintItem::Scrollbars(_) => return,
        };
        self.outer.push(std::mem::replace(&mut self.seen, inside));
    }

    /// Отрезок с тенями заведомо не виден.
    pub(super) fn hides_text(&self, t: &PaintText<'_>, (dx, dy): (f32, f32)) -> bool {
        let Some(seen) = self.seen else { return false };
        // Толщина и отступ линий здесь неизвестны.
        if !t.decorations.is_empty() {
            return false;
        }
        let Some(Value::Numeric(size, Unit::Length("px"))) = t.style.get(PropertyId::FontSize) else { return false };
        let glyph = GLYPH_REACH * size * self.adjust;
        let (x, y) = (f64::from(t.x.to_f32() + dx), f64::from(t.baseline.to_f32() + dy));
        let end = x + f64::from(t.width.to_f32()).max(0.0);
        // Отрицательный интервал уводит перо за ширину отрезка: по горизонтали не судим.
        let (left, right) = if text_spacing(t.style).is_zero() { (x, end) } else { (seen[0], seen[2]) };
        let hidden = |by: f64| !self.touches(seen, grown([left, y, right.max(left), y], by));
        if !hidden(glyph) {
            return false;
        }
        // Знаки встают стопкой, каждый — не дальше глифа от предыдущего.
        let marks = t.text.chars().filter(|&c| c >= '\u{300}' && is_mark(c)).count();
        // `ShadowData::RectOutsets`.
        let shadow = |s: &untra_layout::Shadow| f64::from((1.5 * s.blur).ceil() + s.x.abs().max(s.y.abs()));
        hidden(glyph * (1 + marks) as f64 + t.shadows().iter().map(shadow).fold(0.0, f64::max))
    }

    /// Картинки бокса заведомо не видны: слои фона — внутри рамки, содержимое — внутри своего поля.
    pub(super) fn hides_images(&self, p: &PaintImages<'_>, shift: (f32, f32)) -> bool {
        self.seen.is_some_and(|s| [p.border_box, p.content_box].iter().all(|r| !self.touches(s, edges(rect(*r, shift)))))
    }

    fn touches(&self, seen: Area, r: Area) -> bool {
        let far = r.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let r = grown(r, self.slack + far * ROUNDING);
        // NaN — виден.
        !(r[2] < seen[0] || r[0] > seen[2] || r[3] < seen[1] || r[1] > seen[3])
    }
}

fn is_mark(c: char) -> bool {
    GeneralCategoryGroup::Mark.contains(CodePointMapData::<GeneralCategory>::new().get(c))
}

fn edges(r: ClipRect) -> Area {
    let [x, y, w, h] = [r.x, r.y, r.width, r.height].map(f64::from);
    [x, y, x + w, y + h]
}

fn grown([l, t, r, b]: Area, by: f64) -> Area {
    [l - by, t - by, r + by, b + by]
}

fn meet(a: Area, b: Area) -> Area {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

/// Что под матрицей `m` попадает в `seen`; `None` — перспектива или вырожденная.
fn before(m: &[f64; 9], seen: Area) -> Option<Area> {
    let [a, b, c, d, e, f, g, h, w] = *m;
    let det = a * e - b * d;
    if [g, h, w] != [0.0, 0.0, 1.0] || det == 0.0 {
        return None;
    }
    let [l, t, r, bottom] = seen;
    // Пустая область остаётся пустой.
    if l > r || t > bottom {
        return Some([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY]);
    }
    let points = [(l, t), (r, t), (r, bottom), (l, bottom)].map(|(x, y)| {
        let (x, y) = (x - c, y - f);
        ((e * x - b * y) / det, (a * y - d * x) / det)
    });
    let all = points.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |s, &(x, y)| {
        [s[0].min(x), s[1].min(y), s[2].max(x), s[3].max(y)]
    });
    points.iter().all(|(x, y)| x.is_finite() && y.is_finite()).then_some(all)
}

#[cfg(test)]
mod tests;
