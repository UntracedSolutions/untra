//! Пересчёт точек между окном кадра и окнами его предков (Blink `LocalFrameView::
//! ConvertToContainingEmbeddedContentView`/`ConvertFromContainingEmbeddedContentView`,
//! local_frame_view.cc:3977-4030): начало окна кадра — блок содержимого элемента-владельца
//! (рамка и отступ учтены) с преобразованиями его бокса и контейнеров. Прокрутка окон входит в
//! координаты раскладки. Только для доверенного ввода и CDP: то, что видит страница
//! (`getBoundingClientRect`, `elementFromPoint`), остаётся в координатах своего окна.

use crate::node::{Node, window_of};
use crate::node_geometry::{self, GeometryError, NodeBoxModel, Quad};
use crate::style;
use crate::window::Window;
use untra_js::{Gc, Scope};
use untra_layout::{LayoutUnit, PhysicalOffset, PhysicalRect, PhysicalSize};

/// Четыре угла: левый верхний, правый верхний, правый нижний, левый нижний.
type Corners = [(f64, f64); 4];

/// Блок содержимого владельца кадра в окне его документа.
#[derive(Clone, Copy)]
struct ContentBox {
    /// Без преобразований.
    rect: PhysicalRect,
    /// После преобразований бокса и контейнеров; стороны не меньше 1 px, чтобы отображение было
    /// обратимым.
    quad: Corners,
}

/// Прямоугольник со сторонами не меньше 1 px.
fn not_empty(mut r: PhysicalRect) -> PhysicalRect {
    r.size.width = r.size.width.max(LayoutUnit::from_int(1));
    r.size.height = r.size.height.max(LayoutUnit::from_int(1));
    r
}

fn corners(r: PhysicalRect) -> Corners {
    let (l, t) = (r.offset.left.to_f64(), r.offset.top.to_f64());
    let (rt, b) = (l + r.size.width.to_f64(), t + r.size.height.to_f64());
    [(l, t), (rt, t), (rt, b), (l, b)]
}

/// Владелец кадра окна `w` в документе родителя; у верхнего и снятого окна — нет.
pub(crate) fn owner<'s>(cx: &Scope<'s, '_>, w: Gc<'s, Window>) -> Option<Gc<'s, Node>> {
    w.frames_state(cx)?.frame_element.get(cx)
}

/// Прямоугольник `r` в координатах содержимого владельца `owner` — углами в окне его документа.
/// `None` — у владельца нет бокса.
fn place<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>, r: PhysicalRect) -> Option<Corners> {
    style::element_layout(cx, owner, |l, _, scroll, i| {
        let c = content_rect(&l.box_model(scroll, i)?);
        let q = l.transformed_quad(scroll, i, PhysicalRect { offset: c.offset + r.offset, size: r.size });
        Some(q.map(|(x, y)| (f64::from(x), f64::from(y))))
    })
    .flatten()
}

fn content_rect(m: &untra_layout::BoxModel) -> PhysicalRect {
    let (b, e, p) = (m.border_box, m.border, m.padding);
    PhysicalRect {
        offset: PhysicalOffset { left: b.offset.left + e.left + p.left, top: b.offset.top + e.top + p.top },
        size: PhysicalSize {
            width: (b.size.width - e.left - e.right - p.left - p.right).clamp_negative_to_zero(),
            height: (b.size.height - e.top - e.bottom - p.top - p.bottom).clamp_negative_to_zero(),
        },
    }
}

fn content_box<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>) -> Option<ContentBox> {
    style::element_layout(cx, owner, |l, _, scroll, i| {
        let rect = content_rect(&l.box_model(scroll, i)?);
        let q = l.transformed_quad(scroll, i, not_empty(rect));
        Some(ContentBox { rect, quad: q.map(|(x, y)| (f64::from(x), f64::from(y))) })
    })
    .flatten()
}

/// Размер вида кадра владельца `owner`: блок содержимого, округлённый до целых px (Chrome 157: место
/// бокса на округление не влияет). `None` — бокса нет.
pub(crate) fn content_size<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>) -> Option<(u32, u32)> {
    let size = style::element_layout(cx, owner, |l, _, scroll, i| l.box_model(scroll, i).map(|m| content_rect(&m).size)).flatten()?;
    Some(view_size(size))
}

/// Размер вида кадра при блоке содержимого владельца `size`.
pub(crate) fn view_size(size: PhysicalSize) -> (u32, u32) {
    let px = |v: LayoutUnit| v.to_f64().round() as u32;
    (px(size.width), px(size.height))
}

/// У владельца кадра есть бокс (Blink `LayoutEmbeddedContent`).
pub(crate) fn has_box<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>) -> bool {
    content_box(cx, owner).is_some()
}

/// Точка окна кадра владельца `owner` — в окне документа владельца. Владелец без бокса — точка
/// без изменений (Blink: нет `LayoutEmbeddedContent`).
fn to_parent<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>, p: (f64, f64)) -> (f64, f64) {
    let at = PhysicalOffset { left: LayoutUnit::from_f64_round(p.0), top: LayoutUnit::from_f64_round(p.1) };
    place(cx, owner, PhysicalRect { offset: at, size: PhysicalSize::default() }).map_or(p, |q| q[0])
}

/// Точка окна документа владельца `owner` — в окне его кадра (за пределами кадра — тоже).
/// `None` — у владельца нет бокса или его преобразование необратимо.
pub(crate) fn from_parent<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>, p: (f64, f64)) -> Option<(f64, f64)> {
    local(&content_box(cx, owner)?, p)
}

/// [`from_parent`] для точки в блоке содержимого владельца; вне его (рамка, отступ) — `None`:
/// событие получает сам владелец (Blink `LayoutEmbeddedContent::NodeAtPoint`,
/// layout_embedded_content.cc:199-322).
pub(crate) fn inside<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>, p: (f64, f64)) -> Option<(f64, f64)> {
    let b = content_box(cx, owner)?;
    let (x, y) = local(&b, p)?;
    let (l, t) = (LayoutUnit::from_f64_round(x), LayoutUnit::from_f64_round(y));
    let zero = LayoutUnit::from_int(0);
    (l >= zero && t >= zero && l < b.rect.size.width && t < b.rect.size.height).then_some((x, y))
}

fn local(b: &ContentBox, p: (f64, f64)) -> Option<(f64, f64)> {
    let full = not_empty(b.rect);
    if corners(full) == b.quad {
        return Some((p.0 - full.offset.left.to_f64(), p.1 - full.offset.top.to_f64()));
    }
    let (u, v) = unproject(&b.quad, p)?;
    Some((u * full.size.width.to_f64(), v * full.size.height.to_f64()))
}

/// Доли сторон прямоугольника, который проективное преобразование перевело в `q`, для точки `p`:
/// отображение единичного квадрата в четырёхугольник (Heckbert, «Fundamentals of Texture Mapping
/// and Image Warping», 2.2.3), решённое относительно исходной точки. `None` — вырождено.
fn unproject(q: &Corners, (x, y): (f64, f64)) -> Option<(f64, f64)> {
    let [(x0, y0), (x1, y1), (x2, y2), (x3, y3)] = *q;
    let (dx1, dx2, sx) = (x1 - x2, x3 - x2, x0 - x1 + x2 - x3);
    let (dy1, dy2, sy) = (y1 - y2, y3 - y2, y0 - y1 + y2 - y3);
    let den = dx1 * dy2 - dx2 * dy1;
    if den == 0.0 {
        return None;
    }
    let (g, h) = ((sx * dy2 - dx2 * sy) / den, (dx1 * sy - sx * dy1) / den);
    let (a, b) = (x1 - x0 + g * x1 - g * x, x3 - x0 + h * x3 - h * x);
    let (d, e) = (y1 - y0 + g * y1 - g * y, y3 - y0 + h * y3 - h * y);
    let det = a * e - b * d;
    if det == 0.0 {
        return None;
    }
    let (rx, ry) = (x - x0, y - y0);
    let (u, v) = ((rx * e - b * ry) / det, (a * ry - rx * d) / det);
    (u.is_finite() && v.is_finite() && g * u + h * v + 1.0 > 0.0).then_some((u, v))
}

/// Точка окна `w` — в окне корневого кадра (Blink `LocalFrameView::ConvertToRootFrame`).
pub(crate) fn to_root<'s>(cx: &mut Scope<'s, '_>, mut w: Gc<'s, Window>, mut p: (f64, f64)) -> (f64, f64) {
    while let (Some(o), Some(parent)) = (owner(cx, w), w.parent_window(cx)) {
        p = to_parent(cx, o, p);
        w = parent;
    }
    p
}

/// Описанный прямоугольник `r` окна кадра владельца `owner` — в окне документа владельца
/// (Blink `LayoutView::LocalToAncestorRect` с `kTraverseDocumentBoundaries`). `None` — нет бокса.
pub(crate) fn rect_to_parent<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>, r: PhysicalRect) -> Option<PhysicalRect> {
    let q = place(cx, owner, r)?;
    let min = |f: fn(&(f64, f64)) -> f64| q.iter().map(f).fold(f64::INFINITY, f64::min);
    let max = |f: fn(&(f64, f64)) -> f64| q.iter().map(f).fold(f64::NEG_INFINITY, f64::max);
    let (l, t, rt, b) = (min(|p| p.0), min(|p| p.1), max(|p| p.0), max(|p| p.1));
    let u = LayoutUnit::from_f64_round;
    Some(PhysicalRect {
        offset: PhysicalOffset { left: u(l), top: u(t) },
        size: PhysicalSize { width: u(rt - l), height: u(b - t) },
    })
}

/// Углы `q` окна узла `node` — в окне корневого кадра (Blink `FrameQuadToViewport`,
/// inspector_highlight.cc:224-245).
fn quad_to_root<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, mut q: Quad) -> Quad {
    let doc = if node.is_document() { Some(node) } else { Node::owner_document(node, cx) };
    let Some(w) = doc.and_then(|d| window_of(cx, d)) else { return q };
    if owner(cx, w).is_none() {
        return q;
    }
    for p in q.as_chunks_mut::<2>().0 {
        *p = to_root(cx, w, (p[0], p[1])).into();
    }
    q
}

/// CDP `DOM.getContentQuads`: рамки элемента или строки текста ([`node_geometry::content_quads`])
/// в координатах окна корневого кадра.
pub fn content_quads<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Result<Vec<Quad>, GeometryError> {
    let quads = node_geometry::content_quads(cx, node)?;
    Ok(quads.into_iter().map(|q| quad_to_root(cx, node, q)).collect())
}

/// CDP `DOM.getBoxModel`: блочная модель узла ([`node_geometry::box_model`]) в координатах окна
/// корневого кадра; размеры — без пересчёта.
pub fn box_model<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Result<NodeBoxModel, GeometryError> {
    let m = node_geometry::box_model(cx, node)?;
    Ok(NodeBoxModel {
        content: quad_to_root(cx, node, m.content),
        padding: quad_to_root(cx, node, m.padding),
        border: quad_to_root(cx, node, m.border),
        margin: quad_to_root(cx, node, m.margin),
        width: m.width,
        height: m.height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: Option<(f64, f64)>, b: (f64, f64)) {
        let a = a.expect("обратимо");
        assert!((a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9, "{a:?} != {b:?}");
    }

    /// Без преобразования — вычитание начала блока содержимого.
    #[test]
    fn plain_box_subtracts_origin() {
        let u = LayoutUnit::from_int;
        let rect = PhysicalRect {
            offset: PhysicalOffset { left: u(30), top: u(40) },
            size: PhysicalSize { width: u(200), height: u(100) },
        };
        let b = ContentBox { rect, quad: corners(rect) };
        near(local(&b, (35.5, 39.0)), (5.5, -1.0));
    }

    /// Поворот на 90° и перспектива: доли сторон по углам и внутри.
    #[test]
    fn unproject_inverts_quad() {
        let turned = [(100.0, 0.0), (100.0, 200.0), (0.0, 200.0), (0.0, 0.0)];
        near(unproject(&turned, (75.0, 50.0)), (0.25, 0.25));
        // Образ квадрата при X = 100u/(0.5v+1), Y = 100v/(0.5v+1).
        let far = 100.0 / 1.5;
        let tapered = [(0.0, 0.0), (100.0, 0.0), (far, far), (0.0, far)];
        near(unproject(&tapered, (40.0, 40.0)), (0.5, 0.5));
    }

    /// Сжатый в линию бокс обратной точки не даёт.
    #[test]
    fn degenerate_quad() {
        assert_eq!(unproject(&[(0.0, 0.0), (10.0, 0.0), (10.0, 0.0), (0.0, 0.0)], (5.0, 0.0)), None);
    }
}
