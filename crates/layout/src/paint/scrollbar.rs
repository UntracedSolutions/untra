//! Полосы прокрутки бокса и окна для отрисовки: какие есть, что прокручивают, `scrollbar-width`,
//! `scrollbar-color`, цветовая схема, ручка `resize`. Прямоугольники полос, кнопок и ползунка — в
//! пикселях устройства, их считает растр (`untra_gfx::Scrollbars`).

use untra_css::{PropertyId as P, Sep, Value, ValueId as K};
use untra_style::ComputedStyle;

use untra_gfx::ScrollCorner;

use super::custom_bar::Place;
use super::{Color, PaintItem};
use crate::scrollbar::Bars;
use crate::{
    BoxEdges, Geom, Layout, LayoutUnit, PhysicalOffset, PhysicalRect, PhysicalSize, Repaint,
    ScrollOffset, ScrollState, convert,
};

/// Ось прокрутки полосы.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ScrollbarAxis {
    /// Размер содержимого по оси (Blink `ContentsSize`).
    pub total: LayoutUnit,
    /// Смещение от начала диапазона прокрутки (Blink `Scrollbar::ScrollableAreaCurrentPos`).
    pub position: i32,
}

/// Полосы прокрутки бокса `el` или окна (`None`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct PaintScrollbars {
    pub el: Option<u32>,
    pub border_box: PhysicalRect,
    /// Ширины рамки (без места `scrollbar-gutter`).
    pub border: BoxEdges,
    pub horizontal: Option<ScrollbarAxis>,
    pub vertical: Option<ScrollbarAxis>,
    /// Вертикальная полоса слева.
    pub left: bool,
    /// `scrollbar-width: thin`.
    pub thin: bool,
    /// `scrollbar-color`: ползунок и дорожка; `None` — `auto`.
    pub colors: Option<(Color, Color)>,
    /// Используемая цветовая схема стиля — тёмная.
    pub dark: bool,
    /// Полосы главного окна без схем у корня и страницы: схему выбирает система (Blink
    /// `PaintLayerScrollableArea::UsedColorSchemeScrollbars`).
    pub system_scheme: bool,
    /// Ручка изменения размера (Blink `LayoutBox::CanResize`).
    pub resizer: bool,
    pub corner: ScrollCorner,
    pub fixed: bool,
}

/// Стиль полос контейнера прокрутки.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BarStyle {
    /// Есть ли полосы темы: горизонтальная, вертикальная.
    on: (bool, bool),
    left: bool,
    thin: bool,
    colors: Option<(Color, Color)>,
    dark: bool,
    system_scheme: bool,
    /// Полосы главного окна.
    main: bool,
    resizer: bool,
}

impl BarStyle {
    /// Полосы `bars` бокса со стилем `s` и ручка `resizer` (бывает и без полос: `overflow: hidden`,
    /// `scrollbar-width: none`); `None` — рисовать нечего.
    pub(crate) fn of(s: &ComputedStyle, bars: Option<&Bars>, resizer: bool) -> Option<BarStyle> {
        let on = bars.map_or((false, false), Bars::themed);
        BarStyle::new(s, on, BarStyle::on_left(s), resizer)
    }

    /// Вертикальная полоса бокса со стилем `s` — слева.
    pub(crate) fn on_left(s: &ComputedStyle) -> bool {
        convert::direction(s) == taffy::Direction::Rtl && !convert::vertical_writing(s)
    }

    /// Полосы окна: `s` — стиль корня (`StyleResolver::PropagateStyleToViewport`), `left` — сторона
    /// вертикальной, `main` — главное окно.
    pub(crate) fn window(
        s: &ComputedStyle,
        bars: &Bars,
        left: bool,
        main: bool,
    ) -> Option<BarStyle> {
        BarStyle::new(s, bars.themed(), left, false).map(|b| BarStyle {
            system_scheme: main && s.normal_scheme(),
            main,
            ..b
        })
    }

    fn new(s: &ComputedStyle, on: (bool, bool), left: bool, resizer: bool) -> Option<BarStyle> {
        let any = on.0 || on.1;
        (any || resizer).then(|| BarStyle {
            on,
            left,
            // Ручка без полос — толщины `auto` (`PaintLayerScrollableArea::CornerRect`).
            thin: any && convert::ident(s, P::ScrollbarWidth) == Some(K::Thin),
            colors: colors(s),
            dark: s.dark_scheme(),
            system_scheme: false,
            main: false,
            resizer,
        })
    }

    /// Со свежими цветами стиля `s`: из того, что читают полосы, отрисовку без раскладки меняют
    /// только `currentcolor` в `scrollbar-color` и цветовая схема.
    pub(crate) fn recolored(self, s: &ComputedStyle) -> BarStyle {
        BarStyle {
            colors: colors(s),
            dark: s.dark_scheme(),
            system_scheme: self.main && s.normal_scheme(),
            ..self
        }
    }

    fn item(
        &self,
        el: Option<u32>,
        border_box: PhysicalRect,
        border: BoxEdges,
        axes: [ScrollbarAxis; 2],
        fixed: bool,
    ) -> PaintScrollbars {
        PaintScrollbars {
            el,
            border_box,
            border,
            horizontal: self.on.0.then_some(axes[0]),
            vertical: self.on.1.then_some(axes[1]),
            left: self.left,
            thin: self.thin,
            colors: self.colors,
            dark: self.dark,
            system_scheme: self.system_scheme,
            resizer: self.resizer,
            corner: ScrollCorner::Auto,
            fixed,
        }
    }
}

/// Используемое значение цвета `v` из `scrollbar-color` стиля `s` (`currentcolor`, системные цвета
/// его схемы).
fn resolved(s: &ComputedStyle, v: Value) -> Color {
    let mut probe = ComputedStyle::clone(s);
    probe.set(P::OutlineColor, v);
    convert::color(&probe, P::OutlineColor)
}

/// `scrollbar-color`: ползунок и дорожка.
fn colors(s: &ComputedStyle) -> Option<(Color, Color)> {
    match s.get(P::ScrollbarColor) {
        Some(Value::List(Sep::Space, v)) if v.len() == 2 => {
            Some((resolved(s, v[0].clone()), resolved(s, v[1].clone())))
        }
        _ => None,
    }
}

impl Layout {
    /// Команды полос бокса `el` — темы и своих; аргументы — как у [`Layout::box_scrollbars`].
    pub(super) fn paint_scrollbars<'a>(
        &'a self,
        el: u32,
        g: &Geom,
        shift: PhysicalOffset,
        state: &ScrollState,
        fresh: Option<&Repaint>,
        out: &mut Vec<PaintItem<'a>>,
    ) {
        let theme = self.box_scrollbars(el, g, shift, state, fresh);
        let Some(own) = self.own_bars.get(&el) else {
            out.extend(theme.map(PaintItem::Scrollbars));
            return;
        };
        let (at, range) = (self.element_scroll(state, el), g.scroll_range());
        let place = Place {
            border_box: PhysicalRect { offset: g.rect.offset + shift, size: g.rect.size },
            border: BoxEdges {
                top: g.border_top,
                right: g.border_right,
                bottom: g.border_bottom,
                left: g.border_left,
            },
            total: g.scroll_size,
            visible: g.padding_box_size(),
            at: ScrollOffset { x: at.x - range.x.0, y: at.y - range.y.0 },
            fixed: !g.window_scrolled,
        };
        own.paint(theme, &place, out);
    }

    /// Полосы темы бокса `el`, сдвинутого прокруткой предков на `shift`, с частями `fresh`; `None` —
    /// их нет.
    fn box_scrollbars(
        &self,
        el: u32,
        g: &Geom,
        shift: PhysicalOffset,
        state: &ScrollState,
        fresh: Option<&Repaint>,
    ) -> Option<PaintScrollbars> {
        let style = fresh.and_then(|f| f.bars.get(&el)).or_else(|| self.bar_styles.get(&el))?;
        let (at, range) = (self.element_scroll(state, el), g.scroll_range());
        let border_box = PhysicalRect {
            offset: g.rect.offset + shift,
            size: g.rect.size,
        };
        let border = BoxEdges {
            top: g.border_top,
            right: g.border_right,
            bottom: g.border_bottom,
            left: g.border_left,
        };
        let axes = [
            ScrollbarAxis {
                total: g.scroll_size.width,
                position: at.x - range.x.0,
            },
            ScrollbarAxis {
                total: g.scroll_size.height,
                position: at.y - range.y.0,
            },
        ];
        Some(style.item(Some(el), border_box, border, axes, !g.window_scrolled))
    }

    /// Команды полос окна, темы или своих (`::-webkit-scrollbar` у `body` или корня), в координатах
    /// окна; рисуются поверх страницы и с ней не прокручиваются. `fresh` — как у
    /// [`Layout::paint_screen`].
    pub fn paint_window_scrollbars(&self, state: &ScrollState, fresh: Option<&Repaint>) -> Vec<PaintItem<'_>> {
        let theme = self.window_scrollbars(state, fresh);
        let Some(own) = &self.window_own_bars else {
            return theme.map(PaintItem::Scrollbars).into_iter().collect();
        };
        let (at, range) = (self.window_scroll(state), self.window_range());
        let place = Place {
            border_box: PhysicalRect {
                offset: PhysicalOffset::default(),
                size: PhysicalSize { width: self.viewport.width, height: self.viewport.height },
            },
            border: BoxEdges::default(),
            total: self.document_size,
            visible: self.client,
            at: ScrollOffset { x: at.x - range.x.0, y: at.y - range.y.0 },
            fixed: true,
        };
        let mut out = Vec::new();
        own.paint(theme, &place, &mut out);
        out
    }

    /// Полосы темы у окна; `None` — их нет. Аргументы — как у [`Layout::paint_window_scrollbars`].
    pub fn window_scrollbars(&self, state: &ScrollState, fresh: Option<&Repaint>) -> Option<PaintScrollbars> {
        let style = fresh.and_then(|f| f.window_bars.as_ref()).or(self.window_bar_style.as_ref())?;
        let at = self.window_scroll(state);
        let border_box = PhysicalRect {
            offset: PhysicalOffset::default(),
            size: PhysicalSize {
                width: self.viewport.width,
                height: self.viewport.height,
            },
        };
        let range = self.window_range();
        let axes = [
            ScrollbarAxis {
                total: self.document_size.width,
                position: at.x - range.x.0,
            },
            ScrollbarAxis {
                total: self.document_size.height,
                position: at.y - range.y.0,
            },
        ];
        Some(style.item(None, border_box, BoxEdges::default(), axes, true))
    }
}
