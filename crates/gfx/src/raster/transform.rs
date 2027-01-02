//! Преобразование команд списка отображения (`Item::PushTransform`).

use skia_safe as sk;

use super::Map;

/// Матрица 3×3 по строкам в `f64`: viz перемножает преобразования в `gfx::Transform` и округляет до
/// `f32` один раз, у готовой матрицы (`gfx::TransformToFlattenedSkMatrix`).
pub(super) type Exact = [f64; 9];

pub(super) fn mul(a: &Exact, b: &Exact) -> Exact {
    std::array::from_fn(|i| (0..3).map(|k| a[i / 3 * 3 + k] * b[k * 3 + i % 3]).sum())
}

pub(super) fn exact(m: &sk::Matrix) -> Exact {
    std::array::from_fn(|i| f64::from(m[i]))
}

pub(super) fn rounded(m: &Exact) -> sk::Matrix {
    let [a, b, c, d, e, f, g, h, i] = m.map(|v| v as f32);
    sk::Matrix::new_all(a, b, c, d, e, f, g, h, i)
}

/// Матрица страницы `m` в пикселях устройства: `T·m·I⁻¹`, где `T` — перевод `map`, `I` — перевод
/// `inside` команд под матрицей.
pub(super) fn device(map: Map, inside: Map, m: &Exact) -> Exact {
    let (x, y, s) = (f64::from(map.x), f64::from(map.y), f64::from(map.s));
    let to = [s, 0.0, -x * s, 0.0, s, -y * s, 0.0, 0.0, 1.0];
    let (x, y, s) = (f64::from(inside.x), f64::from(inside.y), f64::from(inside.s));
    let from = [1.0 / s, 0.0, x, 0.0, 1.0 / s, y, 0.0, 0.0, 1.0];
    mul(&mul(&to, m), &from)
}

fn det(m: &Exact) -> f64 {
    m[0] * (m[4] * m[8] - m[5] * m[7]) - m[1] * (m[3] * m[8] - m[5] * m[6]) + m[2] * (m[3] * m[7] - m[4] * m[6])
}

pub(super) fn singular(m: &Exact) -> bool {
    !det(m).is_normal()
}

/// Обратная матрица; у вырожденной её нет.
pub(super) fn inverse(m: &Exact) -> Option<Exact> {
    let [a, b, c, d, e, f, g, h, i] = *m;
    let adjugate =
        [e * i - f * h, c * h - b * i, b * f - c * e, f * g - d * i, a * i - c * g, c * d - a * f, d * h - e * g, b * g - a * h, a * e - b * d];
    let det = det(m);
    det.is_normal().then(|| adjugate.map(|v| v / det))
}

/// Кладёт на холст матрицу страницы `m` ([`device`]). Под вырожденной не рисуется ничего (cc `HasSingularTransform`,
/// draw_property_utils.cc), как и под матрицей, не вместившейся в `f32` Skia: Chrome 157 оставляет
/// `scale(1e39)` и `scale(1e100, 1e-100)` пустыми.
pub(super) fn concat(canvas: &sk::Canvas, map: Map, inside: Map, m: &Exact) {
    canvas.concat(&rounded(&device(map, inside, m)));
    if singular(m) || !canvas.local_to_device_as_3x3().is_finite() {
        canvas.clip_rect(sk::Rect::new_empty(), sk::ClipOp::Intersect, false);
    }
}

/// Отсечение прямоугольником устройства; под матрицей (`transformed`) — сглаженное, как у cc
/// (`paint_chunks_to_cc_layer.cc:572`): без неё края на целых пикселях.
pub(super) fn clip(canvas: &sk::Canvas, r: sk::IRect, transformed: bool) {
    if transformed {
        canvas.clip_rect(sk::Rect::from(r), sk::ClipOp::Intersect, true);
    } else {
        canvas.clip_irect(r, sk::ClipOp::Intersect);
    }
}
