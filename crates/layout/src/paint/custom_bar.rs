//! Свои полосы прокрутки (`::-webkit-scrollbar-*`): части, их прямоугольники и порядок. Blink
//! `layout/custom_scrollbar.cc`, `paint/custom_scrollbar_theme.cc`, `scroll/scrollbar_theme.cc`.
//! Счёт — в целых физических px; часть рисуется как обычный бокс ([`PaintBox`], [`PaintImages`]).

use std::sync::Arc;

use taffy::ResolveOrZero;
use untra_css::{PropertyId as P, ValueId as K};
use untra_style::{ComputedStyle, ScrollbarPart as S, ScrollbarState, Styles};

use super::{Border, Color, Decor, PaintBox, PaintImages, PaintItem, PaintScrollbars, ScrollCorner, inset, radii_of};
use crate::background::{Area, Images};
use crate::calc::resolve;
use crate::scrollbar::Bars;
use crate::{
    BoxEdges, LayoutTree, LayoutUnit, PhysicalOffset, PhysicalRect, PhysicalSize, ScrollOffset, convert,
};

/// Наименьшая длина ползунка темы, CSS px (`NativeThemeMinimumThumbLength`; `MIN_THUMB` в `gfx`).
const MIN_THUMB: f32 = 17.0;

#[derive(Clone, Debug)]
struct Part {
    style: Arc<ComputedStyle>,
    /// Фон, рамка и тени; `visibility: hidden` их и картинок не даёт, но место части остаётся.
    decor: Decor,
    images: Option<Images>,
    padding: BoxEdges,
}

impl Part {
    /// `CustomScrollbar::UpdateScrollbarPart` (custom_scrollbar.cc:240); уголок и ручка `display` не
    /// читают. `None` — части нет.
    fn of(style: Arc<ComputedStyle>, part: S) -> Option<Part> {
        let display = convert::ident(&style, P::Display);
        let exists = match part {
            S::Corner | S::Resizer => true,
            S::BackEnd | S::ForwardStart => display == Some(K::Block),
            _ => display != Some(K::None),
        };
        let edges = convert::element_style(&style, taffy::Display::Block);
        let border = BoxEdges::of(edges.border.resolve_or_zero(None, resolve));
        let shown = convert::visible(&style);
        exists.then(|| Part {
            decor: Decor::of(&style, border, false).filter(|_| shown).unwrap_or_default(),
            images: Images::of(&style, false).filter(|_| shown),
            padding: BoxEdges::of(edges.padding.resolve_or_zero(None, resolve)),
            style,
        })
    }
}

#[derive(Clone, Debug)]
struct Axis {
    enabled: bool,
    /// Виден ли уголок (`:corner-present`).
    corner: bool,
    /// По порядку [`S::BAR`].
    parts: [Option<Part>; 9],
}

/// Место полос при отрисовке.
pub(super) struct Place {
    pub border_box: PhysicalRect,
    pub border: BoxEdges,
    /// Размер содержимого.
    pub total: PhysicalSize,
    /// Размер видимой области.
    pub visible: PhysicalSize,
    /// Прокрутка от начала диапазона.
    pub at: ScrollOffset,
    pub fixed: bool,
}

/// Свои полосы, уголок и ручка бокса или окна; уголок и ручка бывают и при полосах темы.
#[derive(Clone, Debug)]
pub(crate) struct CustomBars {
    /// Элемент, чьи это псевдоэлементы (`ScrollbarStyleSource`).
    host: u32,
    /// Горизонтальная и вертикальная полосы; при полосах темы пусто.
    axes: [Option<Axis>; 2],
    /// Есть ли полосы, в том числе темы.
    on: (bool, bool),
    /// Их толщины; без полос — толщина темы.
    thickness: [i32; 2],
    corner: Option<Part>,
    resizer: Option<Part>,
    can_resize: bool,
    /// Вертикальная полоса слева.
    left: bool,
    /// Толщина темы, CSS px: длина `auto` у кнопок.
    theme: crate::ScrollbarWidths,
    zoom: f32,
}

impl CustomBars {
    /// Стилем элемента `host` у полос `bars`, `left` — вертикальная слева; `None` — всё рисует тема.
    pub(crate) fn of<T: LayoutTree>(
        tree: &T,
        styles: &mut Styles,
        host: u32,
        bars: Option<&Bars>,
        can_resize: bool,
        left: bool,
    ) -> Option<CustomBars> {
        let bars = bars.filter(|b| b.on() != (false, false));
        let on = bars.map_or((false, false), Bars::on);
        let custom = bars.is_some_and(|b| b.custom);
        let zoom = styles.layout_zoom();
        let mut part = |s: ScrollbarState| Part::of(styles.scrollbar_part(tree, host, s)?, s.part);
        let axes = [(true, on.0), (false, on.1)].map(|(horizontal, on)| {
            let b = bars.filter(|_| on && custom)?;
            let parts = S::BAR.map(|p| part(b.state(horizontal, p)));
            let ScrollbarState { enabled, corner, .. } = b.state(horizontal, S::Bar);
            Some(Axis { enabled, corner, parts })
        });
        let resizer = if can_resize { part(ScrollbarState::apart(S::Resizer)) } else { None };
        let corner = if has_corner(on, can_resize) { part(ScrollbarState::apart(S::Corner)) } else { None };
        let theme = tree.scrollbars();
        let size = bars.map_or([theme.auto.to_f32(); 2], |b| [b.thickness.height, b.thickness.width]);
        (custom || corner.is_some() || resizer.is_some()).then(|| CustomBars {
            host,
            axes,
            on,
            thickness: size.map(|v| (v * zoom).round() as i32),
            corner,
            resizer,
            can_resize,
            left,
            theme,
            zoom,
        })
    }

    /// Состояния частей, чьи стили просит Blink, в его порядке (`CustomScrollbar::UpdateScrollbarParts`,
    /// custom_scrollbar.cc:174): полоса создаётся включённой и выключается после раскладки.
    pub(crate) fn asked(&self) -> Vec<ScrollbarState> {
        const ORDER: [S; 9] = [
            S::Bar,
            S::BackStart,
            S::ForwardStart,
            S::BackTrack,
            S::Thumb,
            S::ForwardTrack,
            S::BackEnd,
            S::ForwardEnd,
            S::Track,
        ];
        let mut out = Vec::new();
        for (axis, horizontal) in self.axes.iter().zip([true, false]) {
            let Some(&Axis { enabled, corner, .. }) = axis.as_ref() else { continue };
            for enabled in [true, false].into_iter().filter(|&e| e || !enabled) {
                out.extend(ORDER.map(|part| ScrollbarState { part, horizontal, enabled, corner }));
            }
        }
        out.extend(self.corner.as_ref().map(|_| ScrollbarState::apart(S::Corner)));
        out.extend(self.resizer.as_ref().map(|_| ScrollbarState::apart(S::Resizer)));
        out
    }

    /// Чьи стили читают части.
    pub(crate) fn host(&self) -> u32 {
        self.host
    }

    /// Ширина и высота уголка (`PaintLayerScrollableArea::CornerRect`).
    fn corner_size(&self) -> (i32, i32) {
        let [h, v] = self.thickness;
        match self.on {
            (true, false) => (h, h),
            (false, true) => (v, v),
            _ => (v, h),
        }
    }

    /// Что из команды темы `b` рисуется до своих частей (полосы и уголок) и после них (ручка).
    fn split(&self, b: PaintScrollbars) -> [Option<PaintScrollbars>; 2] {
        let corner = match &self.corner {
            _ if !has_corner(self.on, self.can_resize) => ScrollCorner::Auto,
            Some(_) => ScrollCorner::Bare,
            None => ScrollCorner::Filled,
        };
        let under = PaintScrollbars { resizer: false, corner, ..b };
        let corner = if self.axes.iter().any(Option::is_some) {
            let (w, h) = self.corner_size();
            ScrollCorner::Sized(w as f32 / self.zoom, h as f32 / self.zoom)
        } else {
            ScrollCorner::Auto
        };
        let over = PaintScrollbars { horizontal: None, vertical: None, corner, ..b };
        [
            (b.horizontal.is_some() || b.vertical.is_some()).then_some(under),
            (b.resizer && self.resizer.is_none()).then_some(over),
        ]
    }

    /// Команды полос на месте `place`, `theme` — команда темы тех же полос
    /// (`ScrollableAreaPainter::PaintOverflowControls`).
    pub(super) fn paint<'a>(
        &'a self,
        theme: Option<PaintScrollbars>,
        place: &Place,
        out: &mut Vec<PaintItem<'a>>,
    ) {
        let [under, over] = theme.map_or([None; 2], |b| self.split(b));
        out.extend(under.map(PaintItem::Scrollbars));
        self.paint_parts(place, out);
        out.extend(over.map(PaintItem::Scrollbars));
    }

    fn paint_parts<'a>(&'a self, place: &Place, out: &mut Vec<PaintItem<'a>>) {
        let (el, border_box, edges) = (self.host, place.border_box, place.border);
        let px = |v: LayoutUnit| LayoutUnit::from_f32(v.to_f32() * self.zoom);
        let (x, y) = (px(border_box.offset.left), px(border_box.offset.top));
        let [top, right, bottom, left] =
            [edges.top, edges.right, edges.bottom, edges.left].map(|v| px(v).round());
        // Внутренний край рамки от угла бокса.
        let right = LayoutUnit::snap_size_to_pixel(px(border_box.size.width), x) - right;
        let bottom = LayoutUnit::snap_size_to_pixel(px(border_box.size.height), y) - bottom;
        let mut draw = |part: Option<&'a Part>, [l, t, w, h]: [i32; 4]| {
            if w <= 0 || h <= 0 {
                return;
            }
            let css = |v: i32| LayoutUnit::from_f32(v as f32 / self.zoom);
            let border_box = PhysicalRect {
                offset: PhysicalOffset { left: css(x.round() + l), top: css(y.round() + t) },
                size: PhysicalSize { width: css(w), height: css(h) },
            };
            let border = part.map_or_else(Border::default, |p| p.decor.border);
            let padding_box = inset(border_box, border.widths());
            let content_box = inset(padding_box, part.map_or_else(BoxEdges::default, |p| p.padding));
            let radii = part.and_then(|p| radii_of(&p.style, border_box.size)).unwrap_or_default();
            let fixed = place.fixed;
            out.push(PaintItem::Box(PaintBox {
                el,
                border_box,
                radii,
                padding_box,
                content_box,
                // Уголок без стиля — белый (`CustomScrollbarTheme::PaintScrollCorner`).
                background: part.map_or(Some(Color { r: 255.0, g: 255.0, b: 255.0, a: 1.0 }), |p| p.decor.background),
                background_clip: part.map_or(Area::Border, |p| p.decor.clip),
                border,
                shadows: part.map_or(&[][..], |p| &p.decor.shadows[..]),
                edges: [true; 2],
                fixed,
            }));
            if let Some(images) = part.and_then(|p| p.images.as_ref()) {
                out.push(PaintItem::Images(PaintImages {
                    el,
                    border_box,
                    padding_box,
                    content_box,
                    radii,
                    images,
                    obscured: images.obscured,
                    unfixed: true,
                    fixed,
                }));
            }
        };
        // `RectForHorizontalScrollbar`, `RectForVerticalScrollbar`.
        let ([h, v], (cw, ch)) = (self.thickness, self.corner_size());
        let corner = [if self.left { left } else { right - cw }, bottom - ch, cw, ch];
        let cut = has_corner(self.on, self.can_resize);
        let (cut_w, cut_h) = if cut { (cw, ch) } else { (0, 0) };
        let start = if self.left { left + cut_w } else { left };
        let (total, client, at) = (place.total, place.visible, place.at);
        if let Some(axis) = &self.axes[0] {
            let scroll = (px(total.width).round(), px(client.width).round(), at.x as f32 * self.zoom);
            for (part, (at, size)) in self.spans(axis, true, (right - left - cut_w).max(0), scroll) {
                draw(Some(part), [start + at, bottom - h, size, h]);
            }
        }
        if let Some(axis) = &self.axes[1] {
            let scroll = (px(total.height).round(), px(client.height).round(), at.y as f32 * self.zoom);
            for (part, (at, size)) in self.spans(axis, false, (bottom - top - cut_h).max(0), scroll) {
                draw(Some(part), [if self.left { left } else { right - v }, top + at, v, size]);
            }
        }
        // Уголок полос темы без своего стиля закрасила она.
        if cut && (self.corner.is_some() || self.axes.iter().any(Option::is_some)) {
            draw(self.corner.as_ref(), corner);
        }
        if self.resizer.is_some() {
            draw(self.resizer.as_ref(), corner);
        }
    }

    /// Части полосы длиной `len`: начало и длина вдоль оси; `scroll` — размеры содержимого и видимой
    /// области и смещение.
    fn spans<'a>(
        &self,
        axis: &'a Axis,
        horizontal: bool,
        len: i32,
        (total, visible, position): (i32, i32, f32),
    ) -> impl Iterator<Item = (&'a Part, (i32, i32))> + use<'a> {
        let part = |p: S| S::BAR.iter().position(|&b| b == p).and_then(|i| axis.parts[i].as_ref());
        let length = |p: S| {
            part(p).map_or(0, |part| {
                let auto = match p {
                    S::Thumb => (MIN_THUMB * self.zoom).trunc() / self.zoom,
                    _ => convert::scrollbar_thickness(&part.style, self.theme).to_f32(),
                };
                let base = len as f32 / self.zoom;
                let size = convert::scrollbar_part_size(&part.style, !horizontal, auto, base, self.zoom);
                (size * self.zoom).round() as i32
            })
        };
        let margins = |p: S| {
            part(p).map_or([0; 2], |p| convert::scrollbar_part_margins(&p.style, horizontal, self.zoom))
        };
        // `ButtonRect`, `HasButtons`, `TrackRect`.
        let [b0, f0, b1, f1] = [S::BackStart, S::ForwardStart, S::BackEnd, S::ForwardEnd].map(length);
        let buttons = b0 + f0 + b1 + f1 <= len;
        let track = if buttons {
            let [s, e] = margins(S::Track);
            (b0 + f0 + s, (len - b0 - f0 - b1 - f1 - s - e).max(0))
        } else {
            (0, len)
        };
        // `ConstrainTrackRectToTrackPieces`.
        let piece = |p: S| {
            let [s, e] = margins(p);
            (track.0 + s, (track.1 - s - e).max(0))
        };
        let (from, last) = (piece(S::BackTrack).0, piece(S::ForwardTrack));
        let free = (last.0 + last.1 - from).max(0);
        // Ползунок: `ThumbLength`, `ThumbPosition`, `SplitTrack`.
        let (at, size) = if axis.enabled { thumb(free, length(S::Thumb), total, visible, position) } else { (0, 0) };
        let back = at + size / 2;
        let spans = S::BAR.map(|p| match p {
            S::BackStart if buttons => (0, b0),
            S::ForwardStart if buttons => (b0, f0),
            S::BackEnd if buttons => (len - f1 - b1, b1),
            S::ForwardEnd if buttons => (len - f1, f1),
            S::Bar => (0, len),
            S::Track => track,
            S::BackTrack => (from, back),
            S::ForwardTrack => (from + back, free - back),
            S::Thumb => (from + at, size),
            _ => (0, 0),
        });
        axis.parts.iter().zip(spans).filter_map(|(p, span)| Some((p.as_ref()?, span)))
    }
}

/// Есть ли уголок (`PaintLayerScrollableArea::ScrollCornerRect`).
fn has_corner(on: (bool, bool), can_resize: bool) -> bool {
    (on.0 && on.1) || (can_resize && (on.0 || on.1))
}

/// Смещение и длина ползунка на дорожке: `CalculateScrollbarThumbLength` (scroll_utils.cc:59),
/// `ThumbPosition` (scrollbar_theme.cc:193).
fn thumb(track: i32, min: i32, total: i32, visible: i32, position: f32) -> (i32, i32) {
    let share = if total > 0 { visible as f32 / total as f32 } else { 0.0 };
    let len = ((share * track as f32).round() as i32).max(min).min(track);
    let range = (total - visible) as f32;
    let at = if range == 0.0 { 0.0 } else { position.max(0.0) * (track - len) as f32 / range };
    (if at > 0.0 && at < 1.0 { 1 } else { at as i32 }, len)
}

#[cfg(test)]
mod tests {
    use super::thumb;

    /// По формулам `CalculateScrollbarThumbLength` (cc/input/scroll_utils.cc:66) и
    /// `ScrollbarTheme::ThumbPosition` (scrollbar_theme.cc:193) Chrome 157.
    #[test]
    fn thumb_length_and_position() {
        // (дорожка, минимум, содержимое, видимое, смещение) -> (начало, длина)
        let cases = [
            ((92, 17, 300, 110, 0.0), (0, 34)),
            ((92, 17, 300, 110, 95.0), (29, 34)),
            ((92, 17, 300, 110, 190.0), (58, 34)),
            // Сдвиг меньше пикселя виден как 1, дальше — усечение.
            ((92, 17, 300, 110, 1.0), (1, 34)),
            ((92, 17, 300, 110, 6.0), (1, 34)),
            ((92, 17, 300, 110, -5.0), (0, 34)),
            ((92, 50, 300, 110, 190.0), (42, 50)),
            ((20, 50, 300, 110, 190.0), (0, 20)),
            ((92, 0, 110, 110, 0.0), (0, 92)),
            ((92, 17, 0, 0, 0.0), (0, 17)),
        ];
        for ((track, min, total, visible, at), want) in cases {
            assert_eq!(thumb(track, min, total, visible, at), want, "{track} {min} {total} {visible} {at}");
        }
    }
}
