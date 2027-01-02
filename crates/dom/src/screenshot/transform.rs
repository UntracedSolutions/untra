//! Преобразования списка отображения.

use untra_gfx::{Item, Rect, Surface};
use untra_layout::{PaintSurface, RectF};

/// Начало преобразования `m`, заданного от точки `(dx, dy)` страницы (у `fixed` — прокрутка окна):
/// `T·m·T⁻¹`; `origin` — начало координат содержимого, от той же точки. Закрывает
/// `Item::PopTransform`.
pub(super) fn begin(m: &[f64; 9], origin: (f32, f32), shift: (f32, f32)) -> Item<'static> {
    Item::PushTransform(Box::new(moved(m, shift)), (origin.0 + shift.0, origin.1 + shift.1))
}

/// То же для плоскости 3D-сцены; закрывает `Item::PopSurface`.
pub(super) fn surface(m: &[f64; 9], s: &PaintSurface, (dx, dy): (f32, f32)) -> Item<'static> {
    let rect = |r: RectF| Rect::new(r.x + dx, r.y + dy, r.width, r.height);
    Item::PushSurface(Box::new(Surface {
        matrix: moved(m, (dx, dy)),
        scale: s.scale,
        origin: (s.origin.0 + dx, s.origin.1 + dy),
        rect: rect(s.rect),
        reach: rect(s.reach),
        layer: s.layer,
    }))
}

/// Поверхность группы вокруг 3D-сцены, если она нужна; у группы листа сцены она уже есть — его плоскость.
pub(super) fn group(out: &mut Vec<Item<'_>>, surface: bool) -> bool {
    let open = surface && !matches!(out.last(), Some(Item::PushSurface(_)));
    if open {
        out.push(Item::PushSurface(Box::new(Surface::group())));
    }
    open
}

pub(super) fn moved(m: &[f64; 9], (dx, dy): (f32, f32)) -> [f64; 9] {
    let (dx, dy) = (f64::from(dx), f64::from(dy));
    let [x, y, w] = [0, 3, 6].map(|r| [m[r], m[r + 1], m[r + 2] - m[r] * dx - m[r + 1] * dy]);
    let row = |r: [f64; 3], d: f64| [r[0] + d * w[0], r[1] + d * w[1], r[2] + d * w[2]];
    let ([a, b, c], [d, e, f], [g, h, i]) = (row(x, dx), row(y, dy), w);
    [a, b, c, d, e, f, g, h, i]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Поворот на 90° вокруг начала окна при прокрутке (10, 20) — вокруг точки (10, 20) страницы.
    #[test]
    fn fixed_transform_turns_around_scroll_offset() {
        let Item::PushTransform(m, _) = begin(
            &[0.0, -1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0],
            (0.0, 0.0),
            (10.0, 20.0),
        ) else {
            panic!("не преобразование");
        };
        assert_eq!(*m, [0.0, -1.0, 30.0, 1.0, 0.0, 10.0, 0.0, 0.0, 1.0]);
    }
}
