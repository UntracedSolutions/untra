//! Скругления боксов (`border-*-radius`): радиусы команд отрисовки, отсечений и попадания.

use untra_css::{PropertyId as P, Sep, Unit, Value, ValueId as K};
use untra_gfx::Radii;
use untra_style::ComputedStyle;

use crate::background::{Area, css_length};
use crate::{BoxEdges, Geom, Layout, LayoutUnit, PhysicalOffset, PhysicalRect, PhysicalSize};

/// Отсечение внутренним контуром: рамка бокса, радиусы её углов и ширины сторон рамки.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct RoundedClip {
    pub border_box: PhysicalRect,
    pub radii: Radii,
    pub widths: BoxEdges,
}

/// Радиусы углов бокса со стилем `s` и размером рамки `size` (база процентов): CSS px, не сужены
/// по размеру; `None` — углы прямые. Прямые они и тогда, когда сумма радиусов стороны не вмещается в
/// `f32`: множитель сужения у Blink — 0 (`FloatRoundedRect::ConstrainRadii`).
pub(crate) fn radii_of(s: &ComputedStyle, size: PhysicalSize) -> Option<Radii> {
    let basis = [size.width.to_f32(), size.height.to_f32()];
    let radii = Radii(
        [
            P::BorderTopLeftRadius,
            P::BorderTopRightRadius,
            P::BorderBottomRightRadius,
            P::BorderBottomLeftRadius,
        ]
        .map(|p| corner(s.get(p), basis)),
    );
    let [tl, tr, br, bl] = radii.0;
    let sums = [tl[0] + tr[0], bl[0] + br[0], tl[1] + bl[1], tr[1] + br[1]];
    (!radii.is_zero() && sums.iter().all(|s| s.is_finite())).then_some(radii)
}

/// Радиус угла по горизонтали и вертикали: одно значение — на обе оси, проценты — от своей.
fn corner(v: Option<&Value>, basis: [f32; 2]) -> [f32; 2] {
    match v {
        Some(Value::List(Sep::Space, pair)) if pair.len() == 2 => {
            [length(&pair[0], basis[0]), length(&pair[1], basis[1])]
        }
        Some(v) => basis.map(|b| length(v, b)),
        None => [0.0; 2],
    }
}

/// Длина или процент в CSS px, не меньше нуля. Процент и `calc` с ним Blink не ограничивает
/// (`MinimumValueForLength`), длину — `ClampToCSSLengthRange`.
fn length(v: &Value, basis: f32) -> f32 {
    let v = match v {
        Value::Numeric(n, Unit::Length("px")) => css_length(*n),
        Value::Numeric(n, Unit::Percent) => basis * *n as f32 / 100.0,
        Value::Math(m) => match m.evaluate(&|_, _| None, None) {
            Some(px) => css_length(px),
            None => m
                .evaluate(&|_, _| None, Some(f64::from(basis)))
                .unwrap_or(0.0) as f32,
        },
        _ => 0.0,
    };
    v.max(0.0)
}

/// Размер склеенной строки строчного бокса (Blink `flow_box_size`): сумма ширин фрагментов кроме
/// `opaque` (строки блоков внутри него) и высота строки.
pub(crate) fn flow_size(fragments: &[PhysicalRect], opaque: &[usize]) -> PhysicalSize {
    let own = || {
        fragments
            .iter()
            .enumerate()
            .filter(|(i, _)| !opaque.contains(i))
            .map(|(_, f)| f.size)
    };
    PhysicalSize {
        width: own().fold(LayoutUnit::ZERO, |sum, s| sum + s.width),
        height: own().next().unwrap_or_default().height,
    }
}

/// Значения слоёв свойства: список через запятую или одно значение.
fn list(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::List(Sep::Comma, items)) => items,
        Some(v) => std::slice::from_ref(v),
        None => &[],
    }
}

/// Область `background-color` — `background-clip` нижнего слоя; `text` и `border-area` не
/// поддержаны (рисуется по рамке).
pub(super) fn color_area(s: &ComputedStyle) -> Area {
    let layers = list(s.get(P::BackgroundImage)).len().max(1);
    let clips = list(s.get(P::BackgroundClip));
    match clips.get((layers - 1) % clips.len().max(1)) {
        Some(Value::Ident(K::PaddingBox)) => Area::Padding,
        Some(Value::Ident(K::ContentBox)) => Area::Content,
        _ => Area::Border,
    }
}

impl Layout {
    /// Радиусы углов рамки бокса `el`: CSS px, проценты — от её размера (у строчного — от
    /// склеенной строки), не сужены.
    pub(super) fn radii(&self, el: u32) -> Radii {
        self.radii.get(&el).copied().unwrap_or_default()
    }

    /// Скруглённое отсечение содержимого бокса `el`; `shift` — сдвиг прокруткой контейнеров.
    /// Бокс, чьё поле обрезки `overflow-clip-margin` шире поля отступа, режет прямоугольником.
    pub(super) fn rounded_clip(
        &self,
        el: u32,
        g: &Geom,
        shift: PhysicalOffset,
    ) -> Option<RoundedClip> {
        let radii = self.radii(el);
        let wider = self.clip_margins.get(&el).is_some_and(|m| {
            [m.top, m.right, m.bottom, m.left]
                .iter()
                .any(|v| *v > LayoutUnit::ZERO)
        });
        (!radii.is_zero() && g.clip_x && g.clip_y && !wider).then(|| RoundedClip {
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

    /// Точка внутри контура фрагмента `i` бокса `el` с рамкой `rect` (Blink
    /// `HitTestLocation::Intersects(ContouredRect)`); прямоугольник проверяет вызывающий.
    pub(crate) fn inside_contour(
        &self,
        el: u32,
        i: usize,
        rect: PhysicalRect,
        x: f64,
        y: f64,
    ) -> bool {
        let mut radii = self.radii(el);
        if radii.is_zero() {
            return true;
        }
        if let Some(frags) = self.fragments.get(&el) {
            let mut own = (0..frags.len()).filter(|&i| !self.is_opaque(el, i));
            let first = own.next();
            let last = own.next_back().or(first);
            radii = fragment(radii, first == Some(i), last == Some(i));
        }
        contains(rect, radii, BoxEdges::default(), x, y)
    }

    /// Точка внутри внутреннего контура бокса `el`, обрезающего содержимое; `shift` — от рамки в
    /// координатах раскладки к координатам точки.
    pub(crate) fn inside_clip(
        &self,
        el: u32,
        g: &Geom,
        shift: PhysicalOffset,
        x: f64,
        y: f64,
    ) -> bool {
        self.rounded_clip(el, g, shift)
            .is_none_or(|c| contains(c.border_box, c.radii, c.widths, x, y))
    }
}

/// Радиусы углов контура, отступившего внутрь бокса размера `size` на `widths`.
fn inner_radii(size: PhysicalSize, radii: Radii, widths: BoxEdges) -> [[f64; 2]; 4] {
    let (w, h) = (size.width.to_f64(), size.height.to_f64());
    let mut r = radii.0.map(|r| {
        let r = r.map(f64::from);
        if r[0] > 0.0 && r[1] > 0.0 {
            r
        } else {
            [0.0; 2]
        }
    });
    // Радиусы, не помещающиеся на стороне, сужаются одним множителем (CSS Backgrounds 3 §4.5).
    let sums = [
        (w, r[0][0] + r[1][0]),
        (w, r[3][0] + r[2][0]),
        (h, r[0][1] + r[3][1]),
        (h, r[1][1] + r[2][1]),
    ];
    let k = sums
        .iter()
        .filter(|(side, sum)| sum > side)
        .fold(1.0, |k: f64, (side, sum)| k.min(side / sum));
    let [top, right, bottom, left] =
        [widths.top, widths.right, widths.bottom, widths.left].map(LayoutUnit::to_f64);
    for (r, by) in r
        .iter_mut()
        .zip([[left, top], [right, top], [right, bottom], [left, bottom]])
    {
        *r = [(r[0] * k - by[0]).max(0.0), (r[1] * k - by[1]).max(0.0)];
    }
    r
}

impl RoundedClip {
    /// У каждого угла радиусы по осям равны.
    pub(super) fn is_circular(&self) -> bool {
        inner_radii(self.border_box.size, self.radii, self.widths).iter().all(|[x, y]| x == y)
    }
}

/// Пересекает ли квадрат точки (1 px от неё вправо и вниз, `RectForPoint`) контур, отступивший
/// внутрь `rect` на `widths`: проверяются только углы (`FloatRoundedRect::IntersectsQuad`).
fn contains(rect: PhysicalRect, radii: Radii, widths: BoxEdges, x: f64, y: f64) -> bool {
    let (l, t) = (rect.offset.left.to_f64(), rect.offset.top.to_f64());
    let (w, h) = (rect.size.width.to_f64(), rect.size.height.to_f64());
    let r = inner_radii(rect.size, radii, widths);
    let [top, right, bottom, left] =
        [widths.top, widths.right, widths.bottom, widths.left].map(LayoutUnit::to_f64);
    let (l, t, rr, b) = (l + left, t + top, l + w - right, t + h - bottom);
    // Центры эллипсов углов и направление от центра к углу.
    let corners = [
        (l + r[0][0], t + r[0][1], -1.0, -1.0),
        (rr - r[1][0], t + r[1][1], 1.0, -1.0),
        (rr - r[2][0], b - r[2][1], 1.0, 1.0),
        (l + r[3][0], b - r[3][1], -1.0, 1.0),
    ];
    r.iter().zip(corners).all(|(&[rx, ry], (cx, cy, sx, sy))| {
        if rx <= 0.0 || ry <= 0.0 {
            return true;
        }
        // Ближайшая к центру точка квадрата; за пределами четверти угла контур прямой.
        let dx = (cx.clamp(x, x + 1.0) - cx) * sx;
        let dy = (cy.clamp(y, y + 1.0) - cy) * sy;
        dx <= 0.0 || dy <= 0.0 || (dx / rx).powi(2) + (dy / ry).powi(2) <= 1.0
    })
}

/// Точка внутри внешнего контура рамки размера `size` со стилем `s`; `x`, `y` — от угла рамки.
/// Прямоугольник проверяет вызывающий. Для боксов, которых в `Layout` проверка попадания не отдаёт.
pub fn inside_border_contour(s: &ComputedStyle, size: PhysicalSize, x: f64, y: f64) -> bool {
    let rect = PhysicalRect { offset: PhysicalOffset::default(), size };
    radii_of(s, size).is_none_or(|r| contains(rect, r, BoxEdges::default(), x, y))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(w: i32, h: i32) -> PhysicalRect {
        PhysicalRect {
            offset: PhysicalOffset::default(),
            size: PhysicalSize {
                width: LayoutUnit::from_int(w),
                height: LayoutUnit::from_int(h),
            },
        }
    }

    #[test]
    fn point_against_contour() {
        let edges = |v| BoxEdges {
            top: LayoutUnit::from_int(v),
            right: LayoutUnit::from_int(v),
            bottom: LayoutUnit::from_int(v),
            left: LayoutUnit::from_int(v),
        };
        let circle = Radii([[500.0; 2]; 4]);
        let at = |r: Radii, w: i32, x: f64, y: f64| contains(rect(100, 100), r, edges(w), x, y);
        // Круг радиуса 50: угол снаружи, квадрат точки (14, 14) касается дуги (14.64).
        assert!(!at(circle, 0, 5.0, 5.0));
        assert!(!at(circle, 0, 13.0, 13.0));
        assert!(at(circle, 0, 14.0, 14.0));
        assert!(at(circle, 0, 50.0, 0.0));
        assert!(!at(circle, 0, 95.0, 95.0));
        // Внутренний контур рамки 20: радиус 30, центр тот же.
        assert!(!at(circle, 20, 25.0, 25.0));
        assert!(at(circle, 20, 29.0, 29.0));
        // Один угол: у прочих контур прямой; рамка толще радиуса спрямляет внутренний угол.
        let one = Radii([[0.0; 2], [40.0, 20.0], [0.0; 2], [0.0; 2]]);
        assert!(at(one, 0, 0.0, 0.0));
        assert!(at(one, 0, 99.0, 99.0));
        assert!(!at(one, 0, 98.0, 1.0));
        assert!(at(one, 20, 79.0, 20.0));
    }
}
