//! Полосы прокрутки, занимающие место (Blink `PaintLayerScrollableArea::ComputeScrollbarExistence`,
//! `LayoutBox::ComputeScrollbarsInternal`): толщину даёт вызывающий (`LayoutTree::scrollbars`).

use taffy::{BoxSizing, Direction, LengthPercentage, Overflow, Point, Size, Style};
use untra_style::ComputedStyle;

use crate::calc::{minus, minus_auto};
use crate::convert;
use crate::{LayoutUnit, ScrollbarWidths, unit};

/// Полосы `auto` после раскладки — начало следующей раскладки того же документа (Blink: полосы
/// живут в `PaintLayerScrollableArea` между раскладками, лишние убирает `UpdateAfterLayout`).
/// Берётся из [`crate::Layout::scrollbar_hint`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScrollbarHint {
    /// Полосы окна: горизонтальная, вертикальная.
    pub(crate) window: (bool, bool),
    /// Полосы контейнеров прокрутки по элементу.
    pub(crate) elements: std::collections::HashMap<u32, (bool, bool)>,
}

impl ScrollbarHint {
    /// Только полосы окна: номера элементов принадлежат раскладке, из которой взята подсказка,
    /// и после смены дерева указывают на другие элементы.
    pub fn window_only(&self) -> ScrollbarHint {
        ScrollbarHint {
            window: self.window,
            elements: std::collections::HashMap::new(),
        }
    }

    /// Контейнеры с полосой хотя бы по одной оси.
    pub fn shown(&self) -> impl Iterator<Item = u32> + '_ {
        self.elements.iter().filter(|(_, on)| on.0 || on.1).map(|(&i, _)| i)
    }
}

/// Blink `mojom::ScrollbarMode`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    AlwaysOff,
    Auto,
    AlwaysOn,
}

/// Полосы прокрутки контейнера. Оси — прокрутки: `x` — горизонтальная полоса (занимает высоту).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bars {
    thickness: f32,
    mode: Point<Mode>,
    on: Point<bool>,
    /// `scrollbar-gutter: stable` — место вертикальной полосы занято всегда; `both-edges` — и на
    /// противоположной стороне.
    stable: bool,
    both_edges: bool,
    /// Полоса появилась после раскладки: убирать её нельзя (Blink `FreezeScrollbarsRootScope`).
    pub frozen: bool,
}

impl Bars {
    /// `overflow` — вычисленные значения осей, `s` — стиль со `scrollbar-width` и
    /// `scrollbar-gutter`; `None` — полосы места не занимают.
    pub fn new(mode: Point<Mode>, s: &ComputedStyle, widths: ScrollbarWidths) -> Option<Bars> {
        let thickness = convert::scrollbar_thickness(s, widths).to_f32();
        if thickness <= 0.0 {
            return None;
        }
        let (stable, both_edges) = convert::scrollbar_gutter(s);
        Some(Bars {
            thickness,
            mode,
            on: Point {
                x: mode.x == Mode::AlwaysOn,
                y: mode.y == Mode::AlwaysOn,
            },
            stable,
            both_edges,
            frozen: false,
        })
    }

    /// Полосы, как после [`Self::new`]: `auto` выключены, ничего не заморожено.
    pub fn fresh(&self) -> Bars {
        Bars {
            on: Point {
                x: self.mode.x == Mode::AlwaysOn,
                y: self.mode.y == Mode::AlwaysOn,
            },
            frozen: false,
            ..*self
        }
    }

    /// Начать с полос прошлой раскладки ([`ScrollbarHint`]): только у осей `auto`; ненужные
    /// убирает [`Self::update`] после первого прохода.
    pub fn resume(&mut self, on: (bool, bool)) {
        self.on.x |= self.mode.x == Mode::Auto && on.0;
        self.on.y |= self.mode.y == Mode::Auto && on.1;
    }

    /// Есть ли полосы: горизонтальная, вертикальная.
    pub fn on(&self) -> (bool, bool) {
        (self.on.x, self.on.y)
    }

    pub fn has_auto(&self) -> bool {
        self.mode.x == Mode::Auto || self.mode.y == Mode::Auto
    }

    /// Появилась только вертикальная полоса, а горизонтальная — `auto` (решается в той же ширине).
    pub fn vertical_appeared(&self, before: &Bars) -> bool {
        self.on.y && !before.on.y && !self.on.x && self.mode.x == Mode::Auto
    }

    /// Место сбоку от содержимого на стороне начала строки (`both-edges`).
    pub fn start(&self) -> f32 {
        if self.stable && self.both_edges {
            self.thickness
        } else {
            0.0
        }
    }

    /// Занятое место: по ширине — со стороны полосы и всего (`start`), по высоте.
    pub fn size(&self) -> Size<f32> {
        Size {
            width: if self.on.y || self.stable {
                self.thickness + self.start()
            } else {
                0.0
            },
            height: if self.on.x { self.thickness } else { 0.0 },
        }
    }

    /// Сами полосы, без `scrollbar-gutter`.
    pub fn visible_size(&self) -> Size<f32> {
        Size {
            width: if self.on.y { self.thickness } else { 0.0 },
            height: if self.on.x { self.thickness } else { 0.0 },
        }
    }

    /// Стиль Taffy контейнера прокрутки: место под полосу отводит `Overflow::Scroll`, без неё —
    /// `Hidden` (в остальном они в Taffy одинаковы).
    pub fn apply(&self, s: &mut Style) {
        let o = |on| {
            if on {
                Overflow::Scroll
            } else {
                Overflow::Hidden
            }
        };
        s.scrollbar_width = self.thickness;
        s.overflow = Point {
            x: o(self.on.x),
            y: o(self.on.y || self.stable),
        };
    }

    /// Место на стороне начала строки (`both-edges`) в Taffy — часть рамки; при `content-box`
    /// оно, как и полоса, берётся из заданной ширины содержимого. Один раз на бокс. Полоса
    /// слева, а место справа — при `rtl` в горизонтальном письме (`vertical` — вертикальное).
    pub fn reserve_start(&self, s: &mut Style, flex_row_item: bool, vertical: bool) {
        let w = self.start();
        if w == 0.0 {
            return;
        }
        let side = if s.direction == Direction::Rtl && !vertical {
            &mut s.border.right
        } else {
            &mut s.border.left
        };
        *side = LengthPercentage::length(side.into_raw().value() + w);
        if s.box_sizing == BoxSizing::ContentBox {
            s.size.width = minus(s.size.width, w);
            s.min_size.width = minus_auto(s.min_size.width, w);
            s.max_size.width = minus_auto(s.max_size.width, w);
            if flex_row_item {
                s.flex_basis = minus(s.flex_basis, w);
            }
        }
    }

    /// Новое состояние полос `auto` после раскладки (`HasHorizontalOverflow`,
    /// `HasVerticalOverflow`): `client` — поле отступа без полос, `reach` — область прокрутки.
    /// Возвращает, изменилось ли что-то; убирать можно при `remove` и не `frozen`.
    pub fn update(&mut self, client: Size<f32>, reach: (f32, f32), remove: bool) -> bool {
        let taken = self.size();
        let need = |reach: f32, client: f32, cross: f32| {
            unit(reach).round() > unit(client).clamp_negative_to_zero().round()
                && unit(cross).to_int() > 0
        };
        let need = Point {
            x: need(reach.0, client.width, client.height + taken.height),
            y: need(reach.1, client.height, client.width + taken.width),
        };
        let keep = self.frozen || !remove;
        // Полосы, нужные только друг другу, убираются вместе (Blink `TryRemovingAutoScrollbars`):
        // содержимое без округления не больше бокса с полосами. Для окна Blink размер бокса
        // округляет, но `LayoutView` и так в целых пикселях экрана.
        let fits = unit(reach.0) <= unit(client.width + taken.width) && unit(reach.1) <= unit(client.height + taken.height);
        let need = if !keep && self.mode == (Point { x: Mode::Auto, y: Mode::Auto }) && fits {
            Point { x: false, y: false }
        } else {
            need
        };
        let next = |mode, on, need| match mode {
            Mode::Auto => need || (on && keep),
            _ => on,
        };
        let on = Point {
            x: next(self.mode.x, self.on.x, need.x),
            y: next(self.mode.y, self.on.y, need.y),
        };
        let changed = on != self.on;
        self.on = on;
        changed
    }
}

/// Кто держит ширину бокса, у которого появилась вертикальная полоса. Blink (`BlockNode::Layout`,
/// `AddScrollbarFreeze`) раскладывает бокс заново в ширине из пространства ограничений и решает о
/// горизонтальной полосе в ней; ширину по новому собственному размеру (с полосой) пересчитывают
/// только предки с шириной по содержимому — в своём `BlockNode::Layout` (`inline_size_before`), и
/// тогда полоса решается заново, — и flex-контейнер.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Hold {
    /// Элемент flex-строки: контейнер раскладывается заново с замороженными полосами
    /// (`kNeedsRelayoutWithNoChildScrollbarChanges`, `FreezeScrollbarsScope`) — ширина новая,
    /// горизонтальная полоса остаётся.
    Flex,
    /// Дорожка grid или столбец таблицы: размеры уже посчитаны, контейнер заново не
    /// раскладывается — ширина прежняя.
    Track,
}

/// Держит ли раскладка-родитель ширину бокса `n` (см. `Hold`); `parent` — родитель каждого бокса.
/// Цепочка идёт вверх, пока ширина зависит от ширины родителя: заданная ширина и окно её
/// обрывают, ширина по содержимому (float, атомарный строчный, вынесенный, `min-content` и
/// подобные, элемент flex-столбца или grid без растяжения) отменяет удержание.
pub(crate) fn hold<T: crate::LayoutTree>(
    b: &crate::boxes::BoxTree<'_, T>,
    parent: &[usize],
    n: usize,
) -> Option<Hold> {
    use crate::boxes::{Kind, Level, VIEW};
    use crate::table::Role;
    use taffy::{AlignItems, Display, Float};
    let stretch = |own: Option<AlignItems>, items: AlignItems| {
        own.unwrap_or(items).is_stretch_or_normal()
    };
    let mut held = None;
    let mut c = n;
    while c != VIEW {
        let node = &b.nodes[c];
        let s = &node.style;
        let w = s.size.width.into_raw();
        if w.is_length_percentage_or_calc() {
            return held;
        }
        if w.is_intrinsic() && !w.is_auto() {
            return None;
        }
        if b.is_out_of_flow(c) {
            let both = !s.inset.left.is_auto() && !s.inset.right.is_auto();
            return if w.is_auto() && !both { None } else { held };
        }
        if s.float != Float::None
            || matches!(
                node.kind,
                Kind::Element {
                    level: Level::Atomic,
                    ..
                }
            )
        {
            return None;
        }
        let p = parent[c];
        let ps = &b.nodes[p].style;
        if let Some(part) = node.table.as_deref() {
            if part.role == Role::Cell {
                held.get_or_insert(Hold::Track);
            }
        } else if b.nodes[p].table.is_none() {
            match ps.display {
                Display::Flex if convert::is_row(ps.flex_direction) => {
                    held.get_or_insert(Hold::Flex);
                }
                Display::Flex if !stretch(s.align_self, ps.align_items) => return None,
                Display::Grid if !stretch(s.justify_self, ps.justify_items) => return None,
                Display::Grid => {
                    held.get_or_insert(Hold::Track);
                }
                _ => {}
            }
        }
        c = p;
    }
    held
}

/// Ширина бокса, закреплённая на проход: рамка `width` из прошлой раскладки (Taffy — по
/// `box-sizing`), прежние значения — чтобы вернуть.
#[derive(Clone, Copy)]
pub(crate) struct Pin {
    pub node: usize,
    pub hold: Hold,
    /// `width`, `flex-basis`; `min-width`, `max-width`.
    saved: ([taffy::Dimension; 2], [taffy::LengthPercentageAuto; 2]),
}

impl Pin {
    pub fn new(node: usize, hold: Hold, s: &mut Style, l: &taffy::Layout) -> Pin {
        let saved = (
            [s.size.width, s.flex_basis],
            [s.min_size.width, s.max_size.width],
        );
        let mut w = l.size.width;
        if s.box_sizing == BoxSizing::ContentBox {
            w -= l.border.left + l.border.right + l.padding.left + l.padding.right;
        }
        let w = w.max(0.0);
        s.size.width = taffy::Dimension::length(w);
        s.flex_basis = taffy::Dimension::length(w);
        s.min_size.width = taffy::LengthPercentageAuto::length(w);
        s.max_size.width = taffy::LengthPercentageAuto::length(w);
        Pin { node, hold, saved }
    }

    pub fn release(&self, s: &mut Style) {
        [s.size.width, s.flex_basis] = self.saved.0;
        [s.min_size.width, s.max_size.width] = self.saved.1;
    }
}

/// Окно: видимая область за вычетом полос (`inner`, начальный содержащий блок), её левый край в
/// окне и размер для `clientWidth`/`clientHeight` (без `scrollbar-gutter`: Blink
/// `LayoutView`, `VisibleContentRect(kExcludeScrollbars)`).
#[derive(Clone, Copy)]
pub(crate) struct Window {
    pub inner: crate::Viewport,
    pub left: LayoutUnit,
    pub client: crate::PhysicalSize,
}

impl Window {
    /// Вертикальная полоса — слева при `bar_left` (`boxes::window_bar_left`), иначе справа.
    pub fn new(viewport: crate::Viewport, bars: Option<&Bars>, bar_left: bool) -> Window {
        let (taken, bar, left) = bars.map_or((Size::ZERO, Size::ZERO, 0.0), |b| {
            let left = if bar_left {
                b.size().width - b.start()
            } else {
                b.start()
            };
            (b.size(), b.visible_size(), left)
        });
        let less = |v: LayoutUnit, w: f32| (v - unit(w)).clamp_negative_to_zero();
        Window {
            inner: crate::Viewport {
                width: less(viewport.width, taken.width),
                height: less(viewport.height, taken.height),
            },
            left: unit(left),
            client: crate::PhysicalSize {
                width: less(viewport.width, bar.width),
                height: less(viewport.height, bar.height),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PhysicalSize, Viewport};
    use taffy::Dimension;
    use untra_css::{PropertyId as P, Sep, Value, ValueId as K};

    /// `scrollbar-gutter: stable both-edges`: стиль — готовым значением. Ожидания —
    /// Chrome 157.0.8103.78 linux64.
    fn both_edges(mode: Mode) -> Bars {
        let mut s = ComputedStyle::clone(&ComputedStyle::initial());
        let words = vec![Value::Ident(K::Stable), Value::Ident(K::BothEdges)];
        s.set(P::ScrollbarGutter, Value::List(Sep::Space, words));
        let widths = ScrollbarWidths {
            auto: LayoutUnit::from_int(15),
            thin: LayoutUnit::from_int(10),
        };
        Bars::new(Point { x: mode, y: mode }, &s, widths).expect("толщина не ноль")
    }

    /// Окно 800×400 без переполнения: содержимое — 15…785, `clientWidth` корня — 800.
    #[test]
    fn both_edges_window() {
        let size = |w, h| (LayoutUnit::from_int(w), LayoutUnit::from_int(h));
        let (width, height) = size(800, 400);
        for bar_left in [false, true] {
            let w = Window::new(
                Viewport { width, height },
                Some(&both_edges(Mode::Auto)),
                bar_left,
            );
            assert_eq!((w.inner.width, w.inner.height), size(770, 400));
            assert_eq!(w.left, LayoutUnit::from_int(15));
            assert_eq!(w.client, PhysicalSize { width, height });
        }
    }

    /// Вертикальная полоса окна слева (кадр с `direction: rtl`): содержимое — от 15.
    #[test]
    fn window_bar_on_the_left() {
        let mut s = ComputedStyle::clone(&ComputedStyle::initial());
        s.set(P::OverflowY, Value::Ident(K::Scroll));
        let widths = ScrollbarWidths {
            auto: LayoutUnit::from_int(15),
            thin: LayoutUnit::from_int(10),
        };
        let mode = Point {
            x: Mode::Auto,
            y: Mode::AlwaysOn,
        };
        let bars = Bars::new(mode, &s, widths).expect("толщина не ноль");
        let viewport = Viewport {
            width: LayoutUnit::from_int(300),
            height: LayoutUnit::from_int(150),
        };
        for (bar_left, left) in [(false, 0), (true, 15)] {
            let w = Window::new(viewport, Some(&bars), bar_left);
            assert_eq!(w.left, LayoutUnit::from_int(left));
            assert_eq!(w.inner.width, LayoutUnit::from_int(285));
            assert_eq!(w.client.width, LayoutUnit::from_int(285));
        }
    }

    /// Содержимое бокса 100 px — 70 px от 15: рамка Taffy берёт одну сторону, полоса — другую.
    #[test]
    fn both_edges_box() {
        for (direction, left, right) in [(Direction::Ltr, 15.0, 0.0), (Direction::Rtl, 0.0, 15.0)] {
            let mut s = Style {
                direction,
                box_sizing: BoxSizing::ContentBox,
                border: taffy::Rect {
                    left: LengthPercentage::length(0.0),
                    right: LengthPercentage::length(0.0),
                    top: LengthPercentage::length(0.0),
                    bottom: LengthPercentage::length(0.0),
                },
                ..Style::default()
            };
            s.size.width = Dimension::length(100.0);
            let b = both_edges(Mode::AlwaysOff);
            b.apply(&mut s);
            b.reserve_start(&mut s, false, false);
            assert_eq!(s.size.width, Dimension::length(85.0));
            assert_eq!(s.border.left, LengthPercentage::length(left));
            assert_eq!(s.border.right, LengthPercentage::length(right));
            assert_eq!(
                (s.overflow.x, s.overflow.y),
                (Overflow::Hidden, Overflow::Scroll)
            );
            assert_eq!(s.scrollbar_width, 15.0);
            assert_eq!(b.size().width, 30.0);
        }
    }
}
