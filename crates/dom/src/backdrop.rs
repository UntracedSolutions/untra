//! Рамка `::backdrop` модального диалога для проверки попадания: попадание в бокс псевдоэлемента
//! отдаётся диалогу (Blink `LayoutObject::NodeForHitTest`). Раскладка бокса не строит, поэтому
//! рамка считается здесь по вычисленному стилю — абсолютное положение (CSS Positioned Layout 3,
//! §4) в окне. Поведение снято в Chrome 157 (`page/tests/it/inert.rs`).

use crate::dom_matrix::Matrix;
use untra_css::{PropertyId as P, Unit, Value, ValueId as K};
use untra_layout::{LayoutUnit, PhysicalSize, inside_border_contour};
use untra_style::ComputedStyle;

/// Подложка со стилем `s` под точкой окна `at`; `view` — клиентская область окна, `scroll` — его
/// прокрутка.
pub(crate) fn contains(s: &ComputedStyle, view: (f64, f64), scroll: (f64, f64), at: (f64, f64)) -> bool {
    let is = |p: P, k: K| s.get(p) == Some(&Value::Ident(k));
    if s.is_inert() || is(P::Display, K::None) || !is(P::Visibility, K::Visible) || is(P::PointerEvents, K::None) {
        return false;
    }
    // В верхнем слое всё, кроме `fixed`, — `absolute` от начального содержащего блока.
    let shift = if is(P::Position, K::Fixed) { (0.0, 0.0) } else { scroll };
    // Проценты `margin` и `padding` — от ширины содержащего блока на обеих осях.
    let x = axis(s, &X, view.0, view.0);
    let y = axis(s, &Y, view.1, view.0);
    let at = (at.0 + shift.0 - x.0, at.1 + shift.1 - y.0);
    let Some(at) = untransformed(s, (x.1, y.1), at) else { return false };
    // Угол за скруглением рамки точку не берёт (Blink `BoxFragmentPainter::HitTestClippedOutByBorder`).
    let size = PhysicalSize { width: LayoutUnit::from_f64(x.1), height: LayoutUnit::from_f64(y.1) };
    at.0 >= 0.0 && at.1 >= 0.0 && at.0 < x.1 && at.1 < y.1 && inside_border_contour(s, size, at.0, at.1)
}

/// Точка рамки размера `size` до преобразований (`ComputedStyle::ApplyTransform`); обе — от угла
/// рамки. `None` — рамка вырождена или точка за наблюдателем.
fn untransformed(s: &ComputedStyle, size: (f64, f64), at: (f64, f64)) -> Option<(f64, f64)> {
    let items = |p: P| match s.get(p) {
        None | Some(Value::Ident(K::None)) => &[][..],
        Some(Value::List(_, l)) => l,
        Some(v) => std::slice::from_ref(v),
    };
    let [translate, rotate, scale, list] = [P::Translate, P::Rotate, P::Scale, P::Transform].map(items);
    if [translate, rotate, scale, list].iter().all(|v| v.is_empty()) {
        return Some(at);
    }
    // Проценты сдвигов — от рамки: по первой оси от ширины, по второй от высоты.
    let args = |id: K, a: &[Value]| -> Vec<f64> {
        let basis = |i: usize| if id == K::TranslateY || i == 1 { size.1 } else { size.0 };
        a.iter().enumerate().map(|(i, v)| number(v, basis(i)).unwrap_or(0.0)).collect()
    };
    let o = args(K::Translate, items(P::TransformOrigin));
    let origin = |i: usize, default: f64| o.get(i).copied().unwrap_or(default);
    let (ox, oy, oz) = (origin(0, size.0 / 2.0), origin(1, size.1 / 2.0), origin(2, 0.0));
    let mut m = Matrix::IDENTITY;
    m.translate(ox, oy, oz);
    if !translate.is_empty() {
        m.apply(K::Translate3d, &args(K::Translate3d, translate));
    }
    if let Some((angle, axis)) = rotate.split_last() {
        let axis = match axis {
            [Value::Ident(K::X)] => vec![1.0, 0.0, 0.0],
            [Value::Ident(K::Y)] => vec![0.0, 1.0, 0.0],
            [Value::List(_, l)] if l.len() == 3 => args(K::Rotate3d, l),
            _ => vec![0.0, 0.0, 1.0],
        };
        m.apply(K::Rotate3d, &[axis[0], axis[1], axis[2], number(angle, 0.0)?]);
    }
    if !scale.is_empty() {
        let v = args(K::Scale3d, scale);
        m.apply(K::Scale3d, &[v[0], v.get(1).copied().unwrap_or(v[0]), v.get(2).copied().unwrap_or(1.0)]);
    }
    for f in list {
        if let Value::Function(id, a) = f
            && !(*id == K::Perspective && matches!(a[..], [Value::Ident(_)]))
        {
            m.apply(*id, &args(*id, a));
        }
    }
    m.translate(-ox, -oy, -oz);
    // Плоскость рамки (z = 0) на окно — проективное отображение; обращение по Крамеру.
    let e = m.elements();
    let ([a, d, g], [b, e, h], [c, f, i]) = ([e[0], e[1], e[3]], [e[4], e[5], e[7]], [e[12], e[13], e[15]]);
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    let row = |p: f64, q: f64, r: f64| (p * at.0 + q * at.1 + r) / det;
    let w = row(d * h - e * g, b * g - a * h, a * e - b * d);
    let u = row(e * i - f * h, c * h - b * i, b * f - c * e) / w;
    let v = row(f * g - d * i, a * i - c * g, c * d - a * f) / w;
    (w > 0.0 && u.is_finite() && v.is_finite()).then_some((u, v))
}

/// Свойства одной оси; пары — начало и конец.
struct Axis {
    inset: [P; 2],
    margin: [P; 2],
    padding: [P; 2],
    border: [(P, P); 2],
    size: P,
    min: P,
    max: P,
    inline: bool,
}

const X: Axis = Axis {
    inset: [P::Left, P::Right],
    margin: [P::MarginLeft, P::MarginRight],
    padding: [P::PaddingLeft, P::PaddingRight],
    border: [(P::BorderLeftWidth, P::BorderLeftStyle), (P::BorderRightWidth, P::BorderRightStyle)],
    size: P::Width,
    min: P::MinWidth,
    max: P::MaxWidth,
    inline: true,
};

const Y: Axis = Axis {
    inset: [P::Top, P::Bottom],
    margin: [P::MarginTop, P::MarginBottom],
    padding: [P::PaddingTop, P::PaddingBottom],
    border: [(P::BorderTopWidth, P::BorderTopStyle), (P::BorderBottomWidth, P::BorderBottomStyle)],
    size: P::Height,
    min: P::MinHeight,
    max: P::MaxHeight,
    inline: false,
};

/// Начало и размер рамки по оси; `room` — размер содержащего блока, `width` — его ширина.
fn axis(s: &ComputedStyle, a: &Axis, room: f64, width: f64) -> (f64, f64) {
    let edges: f64 = a.padding.iter().filter_map(|&p| length(s, p, width)).sum::<f64>()
        + a.border.iter().map(|&(w, st)| border(s, w, st)).sum::<f64>();
    let extra = if s.get(P::BoxSizing) == Some(&Value::Ident(K::BorderBox)) { 0.0 } else { edges };
    let sized = |p: P| length(s, p, room).map(|v| (v + extra).max(edges));
    let [start, end] = a.inset.map(|p| length(s, p, room));
    let margins = a.margin.map(|p| length(s, p, width));
    let taken = margins.iter().flatten().sum::<f64>();
    let free = room - start.unwrap_or(0.0) - end.unwrap_or(0.0) - taken;
    let auto = s.get(a.size) == Some(&Value::Ident(K::Auto));
    let mut size = match sized(a.size) {
        Some(v) => v,
        None if auto && start.is_some() && end.is_some() => free.max(edges),
        // По содержимому: у подложки его нет.
        None => edges,
    };
    size = sized(a.max).map_or(size, |v| size.min(v));
    size = sized(a.min).map_or(size, |v| size.max(v));
    let from = match (start, end) {
        (Some(v), Some(_)) => {
            let left = free - size;
            // Растянутая рамка с `auto` в полях поля обнуляет.
            let before = match margins {
                _ if auto => margins[0].unwrap_or(0.0),
                [None, None] if a.inline && left < 0.0 => 0.0,
                [None, None] => left / 2.0,
                [None, Some(_)] => left,
                [Some(m), _] => m,
            };
            v + before
        }
        (None, Some(v)) => room - v - margins[1].unwrap_or(0.0) - size,
        (start, None) => start.unwrap_or(0.0) + margins[0].unwrap_or(0.0),
    };
    (from, size)
}

/// Длина в `px` при базе процентов `basis`; `None` — ключевое слово.
fn length(s: &ComputedStyle, p: P, basis: f64) -> Option<f64> {
    number(s.get(p)?, basis)
}

/// Число, угол в градусах или длина в `px` при базе процентов `basis`.
fn number(v: &Value, basis: f64) -> Option<f64> {
    match v {
        Value::Numeric(n, Unit::Number | Unit::Integer | Unit::Length("px")) => Some(*n),
        Value::Numeric(n, u @ Unit::Angle(_)) => untra_css::convert_unit(*n, *u, Unit::Angle("deg")),
        Value::Numeric(n, Unit::Percent) => Some(basis * n / 100.0),
        Value::Math(m) => m.evaluate(&|_, _| None, Some(basis)),
        _ => None,
    }
}

fn border(s: &ComputedStyle, width: P, style: P) -> f64 {
    if matches!(s.get(style), Some(Value::Ident(K::None | K::Hidden)) | None) {
        return 0.0;
    }
    match s.get(width) {
        Some(Value::Ident(K::Thin)) => 1.0,
        Some(Value::Ident(K::Medium)) => 3.0,
        Some(Value::Ident(K::Thick)) => 5.0,
        _ => length(s, width, 0.0).unwrap_or(0.0),
    }
}
