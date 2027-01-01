//! Полосы прокрутки, занимающие место (Blink `PaintLayerScrollableArea::ComputeScrollbarExistence`,
//! `LayoutBox::ComputeScrollbarsInternal`): толщину даёт вызывающий (`LayoutTree::scrollbars`).

use taffy::{BoxSizing, Direction, LengthPercentage, Overflow, Point, Size, Style};
use untra_style::{ComputedStyle, ScrollbarPart, ScrollbarState, Styles};

use crate::calc::{minus, minus_auto};
use crate::convert;
use crate::{LayoutUnit, ScrollbarWidths, unit};

/// Полосы после раскладки — начало следующей раскладки того же документа (Blink: полосы живут в
/// `PaintLayerScrollableArea` между раскладками, лишние убирает `UpdateAfterLayout`).
/// Берётся из [`crate::Layout::scrollbar_hint`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScrollbarHint {
    /// Полосы окна.
    pub(crate) window: Option<Bars>,
    /// Полосы контейнеров прокрутки по элементу: `auto` и свои.
    pub(crate) elements: std::collections::HashMap<u32, Bars>,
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

    /// Есть ли свои полосы (`::-webkit-scrollbar`).
    pub fn has_custom(&self) -> bool {
        self.window.iter().chain(self.elements.values()).any(|b| b.custom)
    }

    /// Контейнеры с полосой хотя бы по одной оси.
    pub fn shown(&self) -> impl Iterator<Item = u32> + '_ {
        self.elements.iter().filter(|(_, b)| b.on.x || b.on.y).map(|(&i, _)| i)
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
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Bars {
    /// Толщина: `width` — вертикальной полосы, `height` — горизонтальной.
    pub thickness: Size<f32>,
    mode: Point<Mode>,
    on: Point<bool>,
    /// `scrollbar-gutter: stable` — место полосы занято всегда (какой — [`Self::vertical`]);
    /// `both-edges` — и на противоположной стороне.
    stable: bool,
    both_edges: bool,
    /// Полоса появилась после раскладки: убирать её нельзя (Blink `FreezeScrollbarsRootScope`).
    pub frozen: bool,
    /// Оси, чьё состояние `enabled` не меняется ([`Self::hold_appeared`]).
    pub held: Point<bool>,
    /// Свои полосы (`::-webkit-scrollbar`): толщина — от их состояния ([`Bars::refresh`]).
    pub custom: bool,
    /// Полосы окна со стилями `body`, а не корня.
    pub body: bool,
    /// По оси есть что прокручивать (Blink `Scrollbar::Enabled`); у `auto` — всегда: такая
    /// полоса появляется от переполнения.
    enabled: Point<bool>,
    /// Вертикальное письмо: место `scrollbar-gutter` — у горизонтальной полосы
    /// (`LayoutBox::HasScrollbarGutters`).
    vertical: bool,
    /// Есть уголок изменения размера (`PaintLayerScrollableArea::CanResize`).
    resizer: bool,
    /// Место `both-edges`, отданное рамке бокса ([`Bars::reserve_start`]).
    reserved: Option<f32>,
}

/// Толщина своей полосы элемента `idx` в состоянии `bar` (`CustomScrollbar::UpdateScrollbarParts`);
/// `None` — полосы темы.
fn part<T: crate::LayoutTree>(tree: &T, styles: &mut Styles, idx: u32, bar: ScrollbarState) -> Option<f32> {
    let s = styles.scrollbar_part(tree, idx, bar)?;
    let zoom = styles.layout_zoom();
    let auto = convert::scrollbar_thickness(&s, tree.scrollbars()).to_f32();
    Some(convert::scrollbar_part_size(&s, bar.horizontal, auto, 0.0, zoom))
}

/// Свои ли полосы у элемента `idx` (`ComputedStyle::HasCustomScrollbarStyle`).
pub(crate) fn custom<T: crate::LayoutTree>(tree: &T, styles: &mut Styles, idx: u32) -> bool {
    let bar = ScrollbarState {
        part: ScrollbarPart::Bar,
        horizontal: false,
        enabled: true,
        corner: false,
    };
    styles.scrollbar_part(tree, idx, bar).is_some()
}

/// Толщина полос темы по `scrollbar-width`.
pub(crate) fn theme(s: &ComputedStyle, widths: ScrollbarWidths) -> Size<f32> {
    let t = convert::scrollbar_thickness(s, widths).to_f32();
    Size { width: t, height: t }
}

/// Место полос бокса со стилем Taffy `s`: у него полоса есть при `Overflow::Scroll`
/// ([`Bars::apply`]).
pub(crate) fn taken(s: &Style) -> Size<f32> {
    let bar = |o, t| if o == Overflow::Scroll { t } else { 0.0 };
    Size {
        width: bar(s.overflow.y, s.scrollbar_width),
        height: bar(s.overflow.x, s.scrollbar_height),
    }
}

impl Bars {
    /// Полосы темы: `mode` — режимы осей, `s` — стиль со `scrollbar-gutter`, `thickness` —
    /// [`theme`]; `None` — полосы места не занимают.
    pub fn new(mode: Point<Mode>, s: &ComputedStyle, thickness: Size<f32>) -> Option<Bars> {
        (thickness.width > 0.0 || thickness.height > 0.0).then(|| Bars::with(mode, s, thickness, false))
    }

    /// Свои полосы ([`custom`]), толщину ставит [`Self::begin`]; `s` — стиль со
    /// `scrollbar-gutter`, `resizer` — есть ли уголок изменения размера.
    pub fn new_custom(mode: Point<Mode>, s: &ComputedStyle, resizer: bool) -> Bars {
        Bars {
            resizer,
            ..Bars::with(mode, s, Size::ZERO, true)
        }
    }

    fn with(mode: Point<Mode>, s: &ComputedStyle, thickness: Size<f32>, custom: bool) -> Bars {
        let (stable, both_edges) = convert::scrollbar_gutter(s);
        Bars {
            thickness,
            mode,
            on: Point {
                x: mode.x == Mode::AlwaysOn,
                y: mode.y == Mode::AlwaysOn,
            },
            stable,
            both_edges,
            frozen: false,
            held: Point { x: false, y: false },
            custom,
            body: false,
            enabled: Point { x: true, y: true },
            vertical: convert::vertical_writing(s),
            resizer: false,
            reserved: None,
        }
    }

    /// Полосы к началу раскладки: продолжают полосы прошлой (`kept`), если источник прежний
    /// (`NeedsScrollbarReconstruction`). Стиль элемента `idx` с тех пор сменился (`restyled`) —
    /// появляются и уходят полосы по новым режимам, затем обе пересчитываются ещё раз
    /// (`UpdateAfterStyleChange`); иначе толщины прежние.
    pub fn begin<T: crate::LayoutTree>(
        &mut self,
        tree: &T,
        styles: &mut Styles,
        idx: u32,
        kept: Option<&Bars>,
        restyled: bool,
    ) {
        let kept = kept.filter(|k| (k.custom, k.body) == (self.custom, self.body));
        if let Some(k) = kept {
            self.resume(k.on());
        }
        if !self.custom {
            return;
        }
        let was = kept.copied().unwrap_or(Bars { on: Point { x: false, y: false }, ..*self });
        self.thickness = was.thickness;
        self.enabled = Point { x: !self.on.x || was.enabled.x, y: !self.on.y || was.enabled.y };
        if kept.is_some() && !restyled && self.on == was.on {
            return;
        }
        self.refresh(tree, styles, idx, &was);
        self.recalc(tree, styles, idx, true);
        self.recalc(tree, styles, idx, false);
    }

    /// Свои полосы элемента `idx` после смены его стиля без раскладки; `true` — сменились сами или
    /// толщиной, нужна раскладка (`CustomScrollbar::UpdateScrollbarParts` → `SetNeedsLayout`).
    pub fn restyle<T: crate::LayoutTree>(&mut self, tree: &T, styles: &mut Styles, idx: u32) -> bool {
        let style = styles.resolve(tree, idx);
        let was = *self;
        *self = Bars::new_custom(convert::scrollbar_modes(&style), &style, was.resizer);
        self.begin(tree, styles, idx, Some(&was), true);
        self.differs(&was)
    }

    /// Толщина своих полос элемента `idx` после перехода от `was` (`UpdateAfterLayout`): полоса
    /// появляется с толщиной темы, и появление или уход любой пересчитывает обе
    /// (`SetHasHorizontalScrollbar`, `SetHasVerticalScrollbar`), затем — та, что включилась или
    /// выключилась (`CustomScrollbar::SetEnabled`). Порядок виден: пересчёт читает уголок, а уголок
    /// — толщину обеих ([`Self::corner`]).
    pub fn refresh<T: crate::LayoutTree>(&mut self, tree: &T, styles: &mut Styles, idx: u32, was: &Bars) {
        const AXES: [bool; 2] = [true, false];
        let new = theme(&styles.resolve(tree, idx), tree.scrollbars());
        let (on, enabled) = (self.on, self.enabled);
        (self.on, self.enabled, self.thickness) = (was.on, was.enabled, was.thickness);
        for horizontal in AXES {
            let (bar, want, size, new) = if horizontal {
                (&mut self.on.x, on.x, &mut self.thickness.height, new.height)
            } else {
                (&mut self.on.y, on.y, &mut self.thickness.width, new.width)
            };
            if *bar == want {
                continue;
            }
            (*bar, *size) = (want, new);
            let shown = self.on;
            for axis in AXES.into_iter().filter(|&h| if h { shown.x } else { shown.y }) {
                self.recalc(tree, styles, idx, axis);
            }
        }
        for horizontal in AXES {
            let (bar, want) = if horizontal {
                (&mut self.enabled.x, enabled.x)
            } else {
                (&mut self.enabled.y, enabled.y)
            };
            if std::mem::replace(bar, want) != want {
                self.recalc(tree, styles, idx, horizontal);
            }
        }
        // Полосы нет — толщина для `scrollbar-gutter` (`ComputeHypotheticalScrollbarThickness`).
        for axis in AXES.into_iter().filter(|&h| if h { !on.x } else { !on.y }) {
            self.recalc(tree, styles, idx, axis);
        }
    }

    /// Толщина одной оси в её нынешнем состоянии (`CustomScrollbar::UpdateScrollbarParts`).
    fn recalc<T: crate::LayoutTree>(&mut self, tree: &T, styles: &mut Styles, idx: u32, horizontal: bool) {
        let size = part(tree, styles, idx, self.state(horizontal, ScrollbarPart::Bar)).unwrap_or(0.0);
        if horizontal {
            self.thickness.height = size;
        } else {
            self.thickness.width = size;
        }
    }

    /// Состояние части `part` полосы одной оси.
    pub fn state(&self, horizontal: bool, part: ScrollbarPart) -> ScrollbarState {
        let enabled = if horizontal { self.enabled.x } else { self.enabled.y };
        ScrollbarState { part, horizontal, enabled, corner: self.corner() }
    }

    /// Виден ли уголок при нынешних толщинах (`IsScrollCornerVisible`): есть обе полосы или одна
    /// и `resize`, и они занимают место (`PaintLayerScrollableArea::ScrollCornerRect`).
    fn corner(&self) -> bool {
        let Size { width, height } = self.thickness;
        match (self.on.y, self.on.x) {
            (true, true) => width > 0.0 && height > 0.0,
            (true, false) => self.resizer && width > 0.0,
            (false, true) => self.resizer && height > 0.0,
            (false, false) => false,
        }
    }

    /// Полосы, как после [`Self::new`]: `auto` выключены, ничего не заморожено. Толщину своих
    /// ставит [`Self::begin`].
    pub fn fresh(&self) -> Bars {
        Bars {
            on: Point {
                x: self.mode.x == Mode::AlwaysOn,
                y: self.mode.y == Mode::AlwaysOn,
            },
            frozen: false,
            held: Point { x: false, y: false },
            enabled: Point { x: true, y: true },
            ..*self
        }
    }

    /// Раскладка заново после перехода от `was`: ось, занявшая место, до конца раскладки бокса не
    /// включается и не выключается (`AddScrollbarFreeze`, length_utils.cc:1975;
    /// `UpdateScrollbarEnabledState`, paint_layer_scrollable_area.cc:987).
    pub fn hold_appeared(&mut self, was: &Bars) {
        let (now, was) = (self.size(), was.size());
        self.held.x |= was.height == 0.0 && now.height > 0.0;
        self.held.y |= was.width == 0.0 && now.width > 0.0;
    }

    /// Полосы для следующей раскладки: [`Self::frozen`] и [`Self::held`] действуют только в той, где
    /// полоса появилась.
    pub fn settled(&self) -> Bars {
        Bars {
            frozen: false,
            held: Point { x: false, y: false },
            ..*self
        }
    }

    /// Начать с полос прошлой раскладки ([`ScrollbarHint`]): только у осей `auto`; ненужные
    /// убирает [`Self::update`] после первого прохода.
    fn resume(&mut self, on: (bool, bool)) {
        self.on.x |= self.mode.x == Mode::Auto && on.0;
        self.on.y |= self.mode.y == Mode::Auto && on.1;
    }

    /// Есть ли полосы: горизонтальная, вертикальная.
    pub fn on(&self) -> (bool, bool) {
        (self.on.x, self.on.y)
    }

    /// Зависят ли полосы от раскладки: появление `auto`, толщина своих.
    pub fn follows_layout(&self) -> bool {
        self.has_auto() || self.custom
    }

    /// Отличаются ли от `before` полосами или занятым ими местом.
    pub fn differs(&self, before: &Bars) -> bool {
        self.on != before.on || self.thickness != before.thickness
    }

    /// [`Self::on`] у полос темы; свои рисуют стили `::-webkit-scrollbar-*`.
    pub fn themed(&self) -> (bool, bool) {
        if self.custom { (false, false) } else { self.on() }
    }

    pub fn has_auto(&self) -> bool {
        self.mode.x == Mode::Auto || self.mode.y == Mode::Auto
    }

    /// Появилась только вертикальная полоса, а горизонтальная — `auto` (решается в той же ширине).
    pub fn vertical_appeared(&self, before: &Bars) -> bool {
        self.on.y && !before.on.y && !self.on.x && self.mode.x == Mode::Auto
    }

    /// Письмо окна — от `body`, а не от корня (`PropagateStyleToViewport`).
    pub fn written(self, vertical: bool) -> Bars {
        Bars { vertical, ..self }
    }

    /// Занята ли ось местом полосы: сама полоса или `scrollbar-gutter`.
    fn taking(&self) -> Point<bool> {
        Point {
            x: self.on.x || (self.stable && self.vertical),
            y: self.on.y || (self.stable && !self.vertical),
        }
    }

    /// Место `both-edges` напротив полосы: слева (при `rtl` справа), в вертикальном письме —
    /// сверху.
    pub fn start(&self) -> Size<f32> {
        if !(self.stable && self.both_edges) {
            return Size::ZERO;
        }
        if self.vertical {
            Size {
                width: 0.0,
                height: self.reserved.unwrap_or(self.thickness.height),
            }
        } else {
            Size {
                width: self.reserved.unwrap_or(self.thickness.width),
                height: 0.0,
            }
        }
    }

    /// Занятое место по осям: со стороны полосы и напротив ([`Self::start`]).
    pub fn size(&self) -> Size<f32> {
        let (taking, start) = (self.taking(), self.start());
        let axis = |on, bar, start| if on { bar + start } else { 0.0 };
        Size {
            width: axis(taking.y, self.thickness.width, start.width),
            height: axis(taking.x, self.thickness.height, start.height),
        }
    }

    /// Сами полосы, без `scrollbar-gutter`.
    pub fn visible_size(&self) -> Size<f32> {
        Size {
            width: if self.on.y { self.thickness.width } else { 0.0 },
            height: if self.on.x { self.thickness.height } else { 0.0 },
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
        s.scrollbar_width = self.thickness.width;
        s.scrollbar_height = self.thickness.height;
        let taking = self.taking();
        s.overflow = Point {
            x: o(taking.x),
            y: o(taking.y),
        };
    }

    /// Место `both-edges` ([`Self::start`]) в Taffy — часть рамки; при `content-box` оно, как и
    /// полоса, берётся из заданного размера содержимого. Один раз на бокс. `flex_item` — элемент
    /// flex: `true` — строки, `false` — столбца.
    pub fn reserve_start(&mut self, s: &mut Style, flex_item: Option<bool>) {
        let Size { width: w, height: h } = self.start();
        self.reserved = Some(w + h);
        if h > 0.0 {
            s.border.top = LengthPercentage::length(s.border.top.into_raw().value() + h);
            if s.box_sizing == BoxSizing::ContentBox {
                s.size.height = minus(s.size.height, h);
                s.min_size.height = minus_auto(s.min_size.height, h);
                s.max_size.height = minus_auto(s.max_size.height, h);
                if flex_item == Some(false) {
                    s.flex_basis = minus(s.flex_basis, h);
                }
            }
        }
        if w == 0.0 {
            return;
        }
        let side = if s.direction == Direction::Rtl {
            &mut s.border.right
        } else {
            &mut s.border.left
        };
        *side = LengthPercentage::length(side.into_raw().value() + w);
        if s.box_sizing == BoxSizing::ContentBox {
            s.size.width = minus(s.size.width, w);
            s.min_size.width = minus_auto(s.min_size.width, w);
            s.max_size.width = minus_auto(s.max_size.width, w);
            if flex_item == Some(true) {
                s.flex_basis = minus(s.flex_basis, w);
            }
        }
    }

    /// Новое состояние полос `auto` после раскладки (`HasHorizontalOverflow`,
    /// `HasVerticalOverflow`): `client` — поле отступа без полос, `reach` — область прокрутки.
    /// Возвращает, изменилось ли что-то; убирать можно при `remove` и не `frozen`, выключать
    /// (`UpdateScrollbarEnabledState`) — при `disable`.
    pub fn update(&mut self, client: Size<f32>, reach: (f32, f32), remove: bool, disable: bool) -> bool {
        let taken = self.size();
        let over = |reach: f32, client: f32| unit(reach).round() > unit(client).clamp_negative_to_zero().round();
        let over = Point {
            x: over(reach.0, client.width),
            y: over(reach.1, client.height),
        };
        let room = |cross: f32| unit(cross).to_int() > 0;
        let need = Point {
            x: over.x && room(client.height + taken.height),
            y: over.y && room(client.width + taken.width),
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
        let turn = |mode, held, was, over| {
            if held {
                was
            } else {
                mode != Mode::AlwaysOn || over || (was && !disable)
            }
        };
        let enabled = Point {
            x: turn(self.mode.x, self.held.x, self.enabled.x, over.x),
            y: turn(self.mode.y, self.held.y, self.enabled.y, over.y),
        };
        let changed = on != self.on || (self.custom && enabled != self.enabled);
        self.on = on;
        self.enabled = enabled;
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

/// Окно: видимая область за вычетом полос (`inner`, начальный содержащий блок), её начало в
/// окне и размер для `clientWidth`/`clientHeight` (без `scrollbar-gutter`: Blink
/// `LayoutView`, `VisibleContentRect(kExcludeScrollbars)`).
#[derive(Clone, Copy)]
pub(crate) struct Window {
    pub inner: crate::Viewport,
    pub origin: crate::PhysicalOffset,
    pub client: crate::PhysicalSize,
}

impl Window {
    /// Вертикальная полоса — слева при `bar_left` (`boxes::window_bar_left`), иначе справа.
    pub fn new(viewport: crate::Viewport, bars: Option<&Bars>, bar_left: bool) -> Window {
        let (taken, bar, start) = bars.map_or((Size::ZERO, Size::ZERO, Size::ZERO), |b| {
            let mut start = b.start();
            if bar_left {
                start.width = b.size().width - start.width;
            }
            (b.size(), b.visible_size(), start)
        });
        let less = |v: LayoutUnit, w: f32| (v - unit(w)).clamp_negative_to_zero();
        Window {
            inner: crate::Viewport {
                width: less(viewport.width, taken.width),
                height: less(viewport.height, taken.height),
            },
            origin: crate::PhysicalOffset {
                left: unit(start.width),
                top: unit(start.height),
            },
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
        Bars::new(Point { x: mode, y: mode }, &s, theme(&s, widths)).expect("толщина не ноль")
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
            assert_eq!(w.origin.left, LayoutUnit::from_int(15));
            assert_eq!(w.client, PhysicalSize { width, height });
        }
    }

    /// Вертикальное письмо: место — у горизонтальной полосы, снизу и сверху
    /// (`LayoutBox::ComputeScrollbarsInternal`).
    #[test]
    fn both_edges_vertical() {
        let b = both_edges(Mode::Auto).written(true);
        assert_eq!(b.size(), Size { width: 0.0, height: 30.0 });
        assert_eq!(b.visible_size(), Size::ZERO);
        let (width, height) = (LayoutUnit::from_int(800), LayoutUnit::from_int(400));
        let w = Window::new(Viewport { width, height }, Some(&b), false);
        assert_eq!((w.inner.width, w.inner.height), (width, LayoutUnit::from_int(370)));
        assert_eq!((w.origin.left, w.origin.top), (LayoutUnit::ZERO, LayoutUnit::from_int(15)));
        assert_eq!(w.client, PhysicalSize { width, height });
        let mut s = Style {
            box_sizing: BoxSizing::ContentBox,
            ..Style::default()
        };
        s.size.height = Dimension::length(100.0);
        let mut b = both_edges(Mode::AlwaysOff).written(true);
        b.apply(&mut s);
        b.reserve_start(&mut s, None);
        assert_eq!(s.size.height, Dimension::length(85.0));
        assert_eq!(s.border.top, LengthPercentage::length(15.0));
        assert_eq!((s.overflow.x, s.overflow.y), (Overflow::Scroll, Overflow::Hidden));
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
        let bars = Bars::new(mode, &s, theme(&s, widths)).expect("толщина не ноль");
        let viewport = Viewport {
            width: LayoutUnit::from_int(300),
            height: LayoutUnit::from_int(150),
        };
        for (bar_left, left) in [(false, 0), (true, 15)] {
            let w = Window::new(viewport, Some(&bars), bar_left);
            assert_eq!(w.origin.left, LayoutUnit::from_int(left));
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
            let mut b = both_edges(Mode::AlwaysOff);
            b.apply(&mut s);
            b.reserve_start(&mut s, None);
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
