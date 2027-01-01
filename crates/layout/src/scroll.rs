//! Прокрутка прямоугольника в видимую область по цепочке контейнеров прокрутки и окну (Blink
//! `scroll_into_view_util::ScrollRectToVisible`, `GetScrollOffsetToExpose`).

use crate::{
    BoxEdges, Child, Geom, Layout, LayoutUnit, PhysicalOffset, PhysicalRect, ScrollState, scroll_shift,
};

/// Куда ставить прямоугольник по оси (Blink `mojom::ScrollAlignment::Behavior`): `Start` — к
/// левому/верхнему краю области, `End` — к правому/нижнему, `ClosestEdge` — к ближнему.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScrollBehavior {
    NoScroll,
    Center,
    Start,
    End,
    ClosestEdge,
}

/// Выравнивание по оси (Blink `mojom::ScrollAlignment`): поведение, когда прямоугольник виден
/// целиком, не виден и виден частично.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ScrollAlign {
    pub visible: ScrollBehavior,
    pub hidden: ScrollBehavior,
    pub partial: ScrollBehavior,
}

impl ScrollAlign {
    const fn all(b: ScrollBehavior) -> ScrollAlign {
        ScrollAlign {
            visible: b,
            hidden: b,
            partial: b,
        }
    }

    /// `ScrollAlignment::CenterIfNeeded` (`scrollIntoViewIfNeeded(true)`, фокус).
    pub const CENTER_IF_NEEDED: ScrollAlign = ScrollAlign {
        visible: ScrollBehavior::NoScroll,
        hidden: ScrollBehavior::Center,
        partial: ScrollBehavior::ClosestEdge,
    };
    /// `ScrollAlignment::ToEdgeIfNeeded` (`nearest`, `scrollIntoViewIfNeeded(false)`).
    pub const TO_EDGE_IF_NEEDED: ScrollAlign = ScrollAlign {
        visible: ScrollBehavior::NoScroll,
        hidden: ScrollBehavior::ClosestEdge,
        partial: ScrollBehavior::ClosestEdge,
    };
    /// `ScrollAlignment::CenterAlways` (`center`).
    pub const CENTER_ALWAYS: ScrollAlign = ScrollAlign::all(ScrollBehavior::Center);
    /// `TopAlways`/`LeftAlways` (`start` по физической оси).
    pub const START_ALWAYS: ScrollAlign = ScrollAlign::all(ScrollBehavior::Start);
    /// `BottomAlways`/`RightAlways` (`end` по физической оси).
    pub const END_ALWAYS: ScrollAlign = ScrollAlign::all(ScrollBehavior::End);
}

/// Область, сдвинутая [`Layout::scroll_rect_into_view`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScrolledArea {
    Element(u32),
    Window,
}

/// Отрезок оси: начало и конец.
fn range(r: PhysicalRect, horizontal: bool) -> (LayoutUnit, LayoutUnit) {
    if horizontal {
        (r.offset.left, r.offset.left + r.size.width)
    } else {
        (r.offset.top, r.offset.top + r.size.height)
    }
}

/// Длина пересечения отрезков оси.
fn overlap(a: PhysicalRect, b: PhysicalRect, horizontal: bool) -> LayoutUnit {
    let (a0, a1) = range(a, horizontal);
    let (b0, b1) = range(b, horizontal);
    a1.min(b1) - a0.max(b0)
}

/// Blink `CalculateScrollAlignment`: виден целиком — с полями `scroll-margin` (`expose`), виден
/// частично — без них (`bare`).
fn behavior(
    align: ScrollAlign,
    horizontal: bool,
    port: PhysicalRect,
    bare: PhysicalRect,
    expose: PhysicalRect,
) -> ScrollBehavior {
    let inter = overlap(port, expose, horizontal);
    let (a0, a1) = range(port, horizontal);
    let (b0, b1) = range(expose, horizontal);
    // `FullyIntersects`: пересечение равно одному из отрезков.
    if inter == a1 - a0 || inter == b1 - b0 {
        return align.visible;
    }
    if overlap(port, bare, horizontal) > LayoutUnit::ZERO {
        return align.partial;
    }
    align.hidden
}

/// Прямоугольник с полями `scroll-margin` (Blink `PhysicalRect::Expand`).
fn expand(r: PhysicalRect, m: BoxEdges) -> PhysicalRect {
    PhysicalRect {
        offset: PhysicalOffset {
            left: r.offset.left - m.left,
            top: r.offset.top - m.top,
        },
        size: crate::PhysicalSize {
            width: r.size.width + m.left + m.right,
            height: r.size.height + m.top + m.bottom,
        },
    }
}

/// Сдвиг смещения прокрутки по оси, чтобы показать `bare` с полями `margin` в `port` (Blink
/// `GetScrollOffsetToExpose`); `None` — ось не прокручивается.
fn axis_delta(
    align: ScrollAlign,
    horizontal: bool,
    port: PhysicalRect,
    bare: PhysicalRect,
    margin: BoxEdges,
) -> Option<f32> {
    let expose = expand(bare, margin);
    let mut b = behavior(align, horizontal, port, bare, expose);
    let (p0, p1) = range(port, horizontal);
    let (e0, e1) = range(expose, horizontal);
    if b == ScrollBehavior::ClosestEdge {
        let (pw, ew) = (p1 - p0, e1 - e0);
        if (e1 > p1 && ew < pw) || (e1 < p1 && ew > pw) {
            b = ScrollBehavior::End;
        }
    }
    let d = match b {
        ScrollBehavior::NoScroll => return None,
        ScrollBehavior::End => e1 - p1,
        // `LayoutUnit / 2`: деление сырого значения с отбрасыванием дроби.
        ScrollBehavior::Center => (e0 + e1 - (p0 + p1)) / 2,
        ScrollBehavior::Start | ScrollBehavior::ClosestEdge => e0 - p0,
    };
    Some(d.to_f32())
}

/// Blink `PhysicalRect::Intersect`: без пересечения — пустой прямоугольник в начале пересечения.
fn intersect(a: PhysicalRect, b: PhysicalRect) -> PhysicalRect {
    let left = a.offset.left.max(b.offset.left);
    let top = a.offset.top.max(b.offset.top);
    let mut right = (a.offset.left + a.size.width).min(b.offset.left + b.size.width);
    let mut bottom = (a.offset.top + a.size.height).min(b.offset.top + b.size.height);
    if left >= right || top >= bottom {
        right = left;
        bottom = top;
    }
    PhysicalRect {
        offset: PhysicalOffset { left, top },
        size: crate::PhysicalSize {
            width: right - left,
            height: bottom - top,
        },
    }
}

/// Прямоугольник обрезки `r` бокса `g` без границ по оси, где `overflow` — `visible` (Blink
/// `PhysicalRect::InfiniteIntRect` по этой оси: `overflow: clip` по одной оси).
pub(crate) fn clip_axes(mut r: PhysicalRect, g: &Geom) -> PhysicalRect {
    let (start, size) = (LayoutUnit::from_raw(i32::MIN / 2), LayoutUnit::from_raw(i32::MAX));
    if !g.clip_x {
        r.offset.left = start;
        r.size.width = size;
    }
    if !g.clip_y {
        r.offset.top = start;
        r.size.height = size;
    }
    r
}

fn is_empty(r: PhysicalRect) -> bool {
    r.size.width <= LayoutUnit::ZERO || r.size.height <= LayoutUnit::ZERO
}

impl Layout {
    /// Видимая область контейнера прокрутки (поле отступа без полос) в координатах
    /// `absolute_rect`.
    fn scrollport(&self, state: &ScrollState, g: &Geom) -> PhysicalRect {
        let r = self.absolute_rect(state, g);
        PhysicalRect {
            offset: r.offset
                + PhysicalOffset {
                    left: g.client_left(),
                    top: g.client_top(),
                },
            size: g.padding_box_size(),
        }
    }

    /// Обрезка переполнения бокса `el` (`g`) в координатах `absolute_rect`: поле отступа без
    /// полос со сдвигом `overflow-clip-margin`, по необрезаемой оси — без границ.
    pub(crate) fn overflow_clip_rect(&self, state: &ScrollState, el: u32, g: &Geom) -> PhysicalRect {
        self.clip_rect(el, self.scrollport(state, g), g)
    }

    /// Обрезка бокса `el` (`g`) по его полю отступа без полос `r` (поведение Blink
    /// `LayoutBox::OverflowClipRect`): по необрезаемой оси без границ, при обрезке по обеим —
    /// со сдвигом краёв `overflow-clip-margin` (поле отсчёта и длина). `layout_box.cc` Blink —
    /// LGPL (ADR 010 п. 3): код свой, не перенос.
    pub(crate) fn clip_rect(&self, el: u32, mut r: PhysicalRect, g: &Geom) -> PhysicalRect {
        if let Some(m) = self.clip_margins.get(&el) {
            r.offset.left -= m.left;
            r.offset.top -= m.top;
            r.size.width = r.size.width + m.left + m.right;
            r.size.height = r.size.height + m.top + m.bottom;
        }
        clip_axes(r, g)
    }

    /// Контейнеры прокрутки цепочки узла и прокрутка окном: `None` — бокса нет.
    fn scrollers_of(&self, node: Child) -> Option<(Option<u32>, bool)> {
        match node {
            Child::Element(el) => self.boxes.get(&el).map(|g| (g.scroll_parent, g.window_scrolled)),
            Child::Text(id) => self
                .texts
                .get(&id)
                .map(|t| (t.scrollers.element, t.scrollers.window)),
        }
    }

    /// Первая область, которую прокручивает [`Layout::scroll_rect_into_view`] для узла `node`,
    /// сдвинется её смещение или нет: ближайший контейнер прокрутки цепочки содержащих блоков
    /// (свой контейнер прокрутки элемента не в счёт, у текста — его родитель), иначе окно; бокс
    /// внутри `fixed` в окне без контейнера прокрутки и узел без бокса — `None`. Blink
    /// `PerformBubblingScrollIntoViewWithResult` с `container` (`scrollIntoView({container:
    /// "nearest"})`): `stop_at` — предки цели, первый же бокс с `GetScrollableAreaForLayoutBox`
    /// останавливает всплытие.
    pub fn scroll_area(&self, node: Child) -> Option<ScrolledArea> {
        match self.scrollers_of(node)? {
            (Some(el), _) => Some(ScrolledArea::Element(el)),
            (None, window) => window.then_some(ScrolledArea::Window),
        }
    }

    /// Бокс элемента `el` — контейнер прокрутки (Blink `LayoutObject::IsScrollContainer`):
    /// `overflow` по одной из осей не `visible`/`clip`; строчный бокс, элемент, определяющий окно,
    /// и элемент без бокса — нет.
    pub fn is_scroll_container(&self, el: u32) -> bool {
        self.scroll_container(el).is_some()
    }

    /// Прокручивает прямоугольник `rect` (координаты окна) узла `node` (элемент или текст) в
    /// видимую область (Blink `scroll_into_view_util::ScrollRectToVisible`, мгновенно, без
    /// `scroll-padding` и привязки прокрутки) с полями `margin` (`scroll-margin` узла, у текста —
    /// родителя; Blink `ScrollMarginStrut`) на каждом шаге: по цепочке контейнеров прокрутки
    /// от ближайшего, содержащего бокс (контейнер прокрутки самого элемента не прокручивается,
    /// у текста — прокручивается его родитель), затем окно; бокс внутри `fixed` в окне окно не
    /// прокручивает (Blink `IsFixedToFrame`). Каждый следующий шаг показывает видимую часть
    /// прямоугольника после предыдущего. Возвращает области, чьё смещение изменилось, по порядку;
    /// нет бокса — пусто.
    pub fn scroll_rect_into_view(
        &self,
        state: &mut ScrollState,
        node: Child,
        rect: PhysicalRect,
        margin: BoxEdges,
        align_x: ScrollAlign,
        align_y: ScrollAlign,
    ) -> Vec<ScrolledArea> {
        let Some((mut parent, mut window)) = self.scrollers_of(node) else {
            return Vec::new();
        };
        let mut changed = Vec::new();
        // Координаты `absolute_rect`: окно не вычтено.
        let mut r = PhysicalRect {
            offset: rect.offset + scroll_shift(self.window_scroll(state)),
            size: rect.size,
        };
        let not_empty = |mut r: PhysicalRect| {
            if r.size.width <= LayoutUnit::ZERO {
                r.size.width = LayoutUnit::from_int(1);
            }
            if r.size.height <= LayoutUnit::ZERO {
                r.size.height = LayoutUnit::from_int(1);
            }
            r
        };
        while let Some(p) = parent {
            let Some(pg) = self.boxes.get(&p) else { break };
            r = not_empty(r);
            let mut port = self.scrollport(state, pg);
            let min = LayoutUnit::from_raw(1);
            if port.size.width <= LayoutUnit::ZERO {
                port.size.width = min;
            }
            if port.size.height <= LayoutUnit::ZERO {
                port.size.height = min;
            }
            let before = self.element_scroll(state, p);
            let dx = axis_delta(align_x, true, port, r, margin);
            let dy = axis_delta(align_y, false, port, r, margin);
            let x = dx.map(|d| f64::from(before.x as f32 + d));
            let y = dy.map(|d| f64::from(before.y as f32 + d));
            let next = pg.scroll_range().set(before, x, y);
            state.elements.insert(p, next);
            if next != before {
                changed.push(ScrolledArea::Element(p));
            }
            // Blink `PaintLayerScrollableArea::ScrollIntoView`: сдвиг и обрезка видимой областью.
            let diff = PhysicalOffset {
                left: LayoutUnit::from_int(next.x - before.x),
                top: LayoutUnit::from_int(next.y - before.y),
            };
            r.offset = r.offset - diff;
            let port = self.scrollport(state, pg);
            let inter = intersect(port, r);
            if !(is_empty(inter) && !is_empty(port) && !is_empty(r)) {
                r = inter;
            }
            window = pg.window_scrolled;
            parent = pg.scroll_parent;
        }
        if window {
            r = not_empty(r);
            let before = self.window_scroll(state);
            let port = PhysicalRect {
                offset: scroll_shift(before),
                size: crate::PhysicalSize {
                    width: self.inner.width,
                    height: self.inner.height,
                },
            };
            let dx = axis_delta(align_x, true, port, r, margin);
            let dy = axis_delta(align_y, false, port, r, margin);
            let x = dx.map(|d| f64::from(before.x as f32 + d));
            let y = dy.map(|d| f64::from(before.y as f32 + d));
            self.scroll_window(state, x, y);
            if self.window_scroll(state) != before {
                changed.push(ScrolledArea::Window);
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO: BoxEdges = BoxEdges {
        top: LayoutUnit::ZERO,
        right: LayoutUnit::ZERO,
        bottom: LayoutUnit::ZERO,
        left: LayoutUnit::ZERO,
    };

    fn rect(x: i32, y: i32, w: i32, h: i32) -> PhysicalRect {
        let u = LayoutUnit::from_int;
        PhysicalRect {
            offset: PhysicalOffset { left: u(x), top: u(y) },
            size: crate::PhysicalSize {
                width: u(w),
                height: u(h),
            },
        }
    }

    #[test]
    fn visible_rect_does_not_scroll_if_needed() {
        let port = rect(0, 0, 100, 100);
        let r = rect(10, 10, 20, 20);
        assert_eq!(axis_delta(ScrollAlign::CENTER_IF_NEEDED, false, port, r, NO), None);
        assert_eq!(axis_delta(ScrollAlign::START_ALWAYS, false, port, r, NO), Some(10.0));
    }

    #[test]
    fn closest_edge_picks_end_below_and_start_above() {
        let port = rect(0, 100, 100, 100);
        // Ниже и меньше области — к нижнему краю.
        assert_eq!(
            axis_delta(ScrollAlign::TO_EDGE_IF_NEEDED, false, port, rect(0, 250, 10, 20), NO),
            Some(70.0)
        );
        // Выше — к верхнему.
        assert_eq!(
            axis_delta(ScrollAlign::TO_EDGE_IF_NEEDED, false, port, rect(0, 40, 10, 20), NO),
            Some(-60.0)
        );
        // Больше области и частично виден снизу — к верхнему краю.
        assert_eq!(
            axis_delta(ScrollAlign::TO_EDGE_IF_NEEDED, false, port, rect(0, 150, 10, 300), NO),
            Some(50.0)
        );
    }

    #[test]
    fn center_hidden_and_partial_edge() {
        let port = rect(0, 0, 100, 100);
        assert_eq!(
            axis_delta(ScrollAlign::CENTER_IF_NEEDED, true, port, rect(300, 0, 20, 10), NO),
            Some(260.0)
        );
        assert_eq!(
            axis_delta(ScrollAlign::CENTER_IF_NEEDED, true, port, rect(90, 0, 20, 10), NO),
            Some(10.0)
        );
    }

    #[test]
    fn scroll_margin_widens_exposed_rect() {
        let port = rect(0, 0, 100, 100);
        let u = LayoutUnit::from_int;
        let bottom = BoxEdges { bottom: u(20), ..NO };
        // Виден, но не с полем — частично: к нижнему краю с полем, 120 − 100.
        assert_eq!(axis_delta(ScrollAlign::TO_EDGE_IF_NEEDED, false, port, rect(0, 90, 10, 10), NO), None);
        assert_eq!(
            axis_delta(ScrollAlign::TO_EDGE_IF_NEEDED, false, port, rect(0, 90, 10, 10), bottom),
            Some(20.0)
        );
        // Частичная видимость — без поля: виден только край поля — скрыт, центр (90 + 130 − 100) / 2.
        let top = BoxEdges { top: u(30), ..NO };
        assert_eq!(
            axis_delta(ScrollAlign::CENTER_IF_NEEDED, false, port, rect(0, 120, 10, 10), top),
            Some(60.0)
        );
        // `start` — к верху поля.
        assert_eq!(axis_delta(ScrollAlign::START_ALWAYS, false, port, rect(0, 120, 10, 10), top), Some(90.0));
    }

    #[test]
    fn intersect_without_overlap_is_empty_at_start() {
        let i = intersect(rect(0, 0, 10, 10), rect(20, 5, 10, 10));
        assert!(is_empty(i));
        assert_eq!(i.offset.left, LayoutUnit::from_int(20));
    }
}
