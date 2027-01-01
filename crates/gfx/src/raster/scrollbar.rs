//! Полосы прокрутки Chrome Windows и Linux (Blink `ScrollbarThemeFluent`, рисует
//! `ui::NativeThemeFluent`): кнопки, дорожка, ползунок, угол, ручка `resize`. Размеры темы заданы в
//! DIP и округляются в пикселях устройства.

use skia_safe as sk;

use super::{IRect, Map, Rect, Rgba, line_width, sk_color};
use crate::{Font, analytic, tess_stroke};

/// Ось прокрутки: размер содержимого и смещение от начала диапазона, CSS px.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ScrollAxis {
    pub total: f32,
    pub position: f32,
}

/// Чем рисуются стрелки кнопок.
#[derive(Clone)]
pub enum ScrollArrows<'f> {
    /// Треугольник `NativeThemeBase::PathForArrow`: шрифта значков у системы нет.
    Triangle,
    /// Глифы `Segoe Fluent Icons`; без гарнитуры на хосте — контур, снятый с них.
    Icons(Option<Font<'f>>),
}

/// Место уголка и ручки (`PaintLayerScrollableArea::CornerRect`, `ScrollCornerRect`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum ScrollCorner {
    /// Есть при обеих полосах или ручке темы, стороны — толщина полосы темы.
    #[default]
    Auto,
    /// То же, и есть при одной полосе: ручку рисует не тема.
    Filled,
    /// Место вычтено из полос, но уголок рисует не тема.
    Bare,
    /// Ширина и высота уголка полос не темы, CSS px.
    Sized(f32, f32),
}

/// Полосы прокрутки одного бокса или окна.
#[derive(Clone)]
pub struct Scrollbars<'f> {
    pub border_box: Rect,
    /// Ширины рамки: верх, право, низ, лево.
    pub border: [f32; 4],
    /// Вертикальная полоса слева.
    pub left: bool,
    pub horizontal: Option<ScrollAxis>,
    pub vertical: Option<ScrollAxis>,
    /// `scrollbar-width: thin`.
    pub thin: bool,
    /// Ползунок и стрелки.
    pub thumb: Rgba,
    /// Дорожка, кнопки и угол.
    pub track: Rgba,
    pub arrows: ScrollArrows<'f>,
    /// Ручка изменения размера.
    pub resizer: bool,
    pub corner: ScrollCorner,
}

/// Размеры темы (native_theme_fluent.h) в DIP: толщина полосы, длина кнопки, толщина ползунка,
/// его наименьшая длина.
const TRACK: f32 = 15.0;
const BUTTON: f32 = 18.0;
const THUMB: f32 = 9.0;
const MIN_THUMB: f32 = 17.0;
/// `ScrollbarThemeFluent::Proportion` для `thin`.
const THIN: f32 = 2.0 / 3.0;
/// Сторона стрелки на кнопке в [`BUTTON`].
const ARROW: f32 = 9.0;

#[derive(Clone, Copy, PartialEq)]
enum Arrow {
    Up,
    Down,
    Left,
    Right,
}

/// Размеры в пикселях устройства.
#[derive(Clone, Copy)]
struct Theme {
    bar: i32,
    button: i32,
    thumb: i32,
    min_thumb: i32,
}

impl Theme {
    fn new(scale: f32, thin: bool) -> Theme {
        let k = scale * if thin { THIN } else { 1.0 };
        let px = |v: f32| (v * k).round() as i32;
        let (bar, thumb) = (px(TRACK), px(THUMB));
        // Чётность ползунка — как у полосы: отступы с двух сторон равны.
        Theme { bar, button: px(BUTTON), thumb: thumb - (bar - thumb) % 2, min_thumb: (MIN_THUMB * k) as i32 }
    }
}

/// `NativeThemeFluent::GetArrowIcon`.
fn glyph(a: Arrow) -> i32 {
    match a {
        Arrow::Up => 0xEDDB,
        Arrow::Down => 0xEDDC,
        Arrow::Left => 0xEDD9,
        Arrow::Right => 0xEDDA,
    }
}

struct Painter<'a, 'f> {
    canvas: &'a sk::Canvas,
    bars: &'a Scrollbars<'f>,
    theme: Theme,
    scale: f32,
}

pub(super) fn paint(canvas: &sk::Canvas, map: Map, b: &Scrollbars<'_>) {
    let o = map.irect(b.border_box);
    let [top, right, bottom, left] = b.border.map(|w| line_width(w * map.s));
    // Внутренний край рамки.
    let p = IRect { l: o.l + left, t: o.t + top, r: o.r - right, b: o.b - bottom };
    let theme = Theme::new(map.s, b.thin);
    let painter = Painter { canvas, bars: b, theme, scale: map.s };
    let (h, v) = (b.horizontal, b.vertical);
    // paint_layer_scrollable_area.cc:317 `CornerRect`: обе полосы либо ручка.
    let corner = b.resizer || (h.is_some() && v.is_some()) || matches!(b.corner, ScrollCorner::Filled | ScrollCorner::Bare);
    let cut = if corner { theme.bar } else { 0 };
    let client = |len: i32, bar: bool| (len - if bar { theme.bar } else { 0 }).max(0);
    if let Some(axis) = h {
        let l = if b.left { p.l + cut } else { p.l };
        let r = IRect { l, t: p.b - theme.bar, r: (l + p.r - p.l - cut).max(l), b: p.b };
        painter.bar(r, false, axis, client(p.r - p.l, v.is_some()));
    }
    if let Some(axis) = v {
        let l = if b.left { p.l } else { p.r - theme.bar };
        let r = IRect { l, t: p.t, r: l + theme.bar, b: (p.b - cut).max(p.t) };
        painter.bar(r, true, axis, client(p.b - p.t, h.is_some()));
    }
    if corner {
        let px = |v: f32| (v * map.s).round() as i32;
        let (w, height) = match b.corner {
            ScrollCorner::Sized(w, h) => (px(w), px(h)),
            _ => (theme.bar, theme.bar),
        };
        let l = if b.left { p.l } else { p.r - w };
        let r = IRect { l, t: p.b - height, r: l + w, b: p.b };
        if b.corner != ScrollCorner::Bare && (h.is_some() || v.is_some()) {
            painter.fill(r, b.track);
        }
        if b.resizer {
            painter.resizer(r);
        }
    }
}

impl Painter<'_, '_> {
    fn fill(&self, r: IRect, c: Rgba) {
        if r.r > r.l && r.b > r.t {
            self.canvas.draw_irect(r.sk_irect(), &paint_of(c, false));
        }
    }

    /// Полоса `r`; `visible` — клиентский размер бокса по её оси. Порядок частей — Blink
    /// `ScrollbarTheme::Paint`: кнопки, дорожка, ползунок.
    fn bar(&self, r: IRect, vertical: bool, axis: ScrollAxis, visible: i32) {
        let len = if vertical { r.b - r.t } else { r.r - r.l };
        if len <= 0 {
            return;
        }
        // scrollbar_theme_aura.cc `ButtonSize`: короткая полоса делится пополам.
        let button = if len < 2 * self.theme.button { len / 2 } else { self.theme.button };
        let part = |from: i32, to: i32| {
            if vertical { IRect { t: r.t + from, b: r.t + to, ..r } } else { IRect { l: r.l + from, r: r.l + to, ..r } }
        };
        let (back, forward) = if vertical { (Arrow::Up, Arrow::Down) } else { (Arrow::Left, Arrow::Right) };
        self.button(part(0, button), back);
        self.button(part(len - button, len), forward);
        let track = len - 2 * button;
        // scrollbar_theme_aura.cc `TrackRect`: между кнопками ничего — нет ни дорожки, ни ползунка.
        if track <= 0 {
            return;
        }
        self.fill(part(button, len - button), self.bars.track);
        let total = (axis.total * self.scale).round() as i32;
        // `Scrollbar::Enabled`: прокручивать нечего — ползунка нет.
        if total <= visible {
            return;
        }
        let (at, size) = thumb(axis.position * self.scale, total, visible, track, self.theme.min_thumb);
        let mut t = part(button + at, button + at + size);
        let gap = self.theme.bar - self.theme.thumb;
        let side = gap - gap / 2;
        if vertical {
            (t.l, t.r) = (r.l + side, r.l + side + self.theme.thumb);
        } else {
            (t.t, t.b) = (r.t + side, r.t + side + self.theme.thumb);
        }
        self.thumb(t);
    }

    /// Ползунок со скруглёнными на полтолщины концами: Chrome рисует его на GPU, и покрытие дуги —
    /// шейдера Graphite, а не доля площади, как у растра CPU.
    fn thumb(&self, t: IRect) {
        let radius = self.theme.thumb as f32 / 2.0;
        if !self.canvas.local_to_device_as_3x3().is_translate() {
            // Под поворотом или масштабом сетки пикселей нет.
            self.canvas.draw_rrect(sk::RRect::new_rect_xy(sk::Rect::from_irect(t.sk_irect()), radius, radius), &paint_of(self.bars.thumb, true));
            return;
        }
        let (w, h) = (t.r - t.l, t.b - t.t);
        let cap = (radius.ceil() as i32).min(h / 2);
        self.fill(IRect { t: t.t + cap, b: t.b - cap, ..t }, self.bars.thumb);
        let shape = analytic::RRect { ltrb: [0.0, 0.0, w as f32, h as f32], xr: [radius; 4], yr: [radius; 4] };
        for (i, coverage) in analytic::rrect_fill(&shape, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0], w, h) {
            let (x, y) = (i as i32 % w, i as i32 / w);
            if coverage > 0.0 && (y < cap || y >= h - cap) {
                self.pixel(t.l + x, t.t + y, self.bars.thumb, coverage);
            }
        }
    }

    /// `NativeThemeFluent::PaintArrowButton`.
    fn button(&self, r: IRect, a: Arrow) {
        self.fill(r, self.bars.track);
        let (w, h) = (r.r - r.l, r.b - r.t);
        if w <= 0 || h <= 0 {
            return;
        }
        let longest = w.max(h) as f32;
        let mut side = (ARROW * longest / BUTTON).ceil() as i32;
        let shift = (longest / BUTTON).round();
        let (dx, dy) = match a {
            Arrow::Up => (0.0, -shift),
            Arrow::Down => (0.0, shift),
            Arrow::Left => (-shift, 0.0),
            Arrow::Right => (shift, 0.0),
        };
        let start = |from: i32, len: i32, side: i32| from as f32 + (len - side) as f32 / 2.0;
        let color = self.bars.thumb;
        let ScrollArrows::Icons(font) = &self.bars.arrows else {
            // Без шрифта значков стрелка встаёт на целые пиксели: сторона — чётности кнопки.
            side += (w.min(h) - side) % 2;
            let (x, y) = (start(r.l, w, side).floor() + dx, start(r.t, h, side).floor() + dy);
            self.canvas.draw_path(&triangle(x, y, side, a), &paint_of(color, false));
            return;
        };
        let (x, y) = (start(r.l, w, side) + dx, start(r.t, h, side) + dy);
        let size = side as f32;
        let face = font.as_ref().map(|f| f.font.typeface()).filter(|f| f.unichar_to_glyph(glyph(a)) != 0);
        if let Some(face) = face {
            let mut icons = sk::Font::new(face, size);
            icons.set_subpixel(true);
            icons.set_edging(sk::font::Edging::AntiAlias);
            let id = icons.typeface().unichar_to_glyph(glyph(a));
            let mut run = sk::TextBlobBuilder::new();
            run.alloc_run(&icons, 1, (0.0, 0.0), None).copy_from_slice(&[id]);
            if let Some(blob) = run.make() {
                self.canvas.draw_text_blob(&blob, (x, y + size), &paint_of(color, true));
            }
            return;
        }
        // Skia ставит базовую линию на целый пиксель.
        self.canvas.draw_path(&icon(x, (y + size + 0.5).floor() - size, size, a), &paint_of(color, true));
    }

    /// `ScrollableAreaPainter::DrawPlatformResizerImage` (scrollable_area_painter.cc:116).
    fn resizer(&self, r: IRect) {
        let (w, h) = (r.r - r.l, r.b - r.t);
        if w <= 0 || h <= 0 {
            return;
        }
        let gap = |len: i32| ((2.0 * self.scale).round() as i32).min(len / 4).max(1);
        let size = |len: i32| ((7.0 * self.scale).round() as i32).min(len - gap(len)).max(1);
        let gap_min = gap(w).min(gap(h));
        let large = size(w).min(size(h));
        let small = (large / 2).max(1);
        let offset = self.scale.ceil();
        let sign = if self.bars.left { -1.0 } else { 1.0 };
        let edge = if self.bars.left { r.l + gap_min } else { r.r - gap_min };
        let edge = edge as f32;
        let bottom = (r.b - gap_min) as f32;
        // `down` — сдвиг светлых линий.
        let lines = |down: f32| {
            let mut p = sk::PathBuilder::new();
            for len in [large as f32, small as f32] {
                p.move_to((edge, bottom - len + down));
                p.line_to((edge - sign * len + sign * down, bottom));
            }
            p.detach()
        };
        for (down, shade) in [(0.0, 0), (offset, 255)] {
            let color = Rgba::new(shade, shade, shade, 153);
            let mut p = paint_of(color, true);
            p.set_style(sk::PaintStyle::Stroke);
            p.set_stroke_width(offset);
            if !self.canvas.local_to_device_as_3x3().is_translate() {
                self.canvas.draw_path(&lines(down), &p);
                continue;
            }
            // Путь Chrome рисует на GPU четырьмя выборками на пиксель.
            let style = tess_stroke::Style::new(offset, p.stroke_miter(), p.stroke_join(), p.stroke_cap());
            let xf = tess_stroke::Xform { m: [1.0, 0.0, -(r.l as f32), 0.0, 1.0, -(r.t as f32)], max_scale: 1.0 };
            let (w, h) = (w as usize, h as usize);
            let mut bits = vec![0u8; w * h];
            tess_stroke::coverage(&lines(down), &style, xf, w, h, &mut bits);
            for (i, m) in bits.iter().enumerate().filter(|(_, m)| **m != 0) {
                self.pixel(r.l + (i % w) as i32, r.t + (i / w) as i32, color, m.count_ones() as f32 / 4.0);
            }
        }
    }

    /// Пиксель `(x, y)`, покрытый на долю `coverage`.
    fn pixel(&self, x: i32, y: i32, c: Rgba, coverage: f32) {
        let mut p = paint_of(c, false);
        p.set_alpha_f(p.alpha_f() * coverage);
        self.canvas.draw_irect(sk::IRect::new(x, y, x + 1, y + 1), &p);
    }
}

fn paint_of(c: Rgba, aa: bool) -> sk::Paint {
    let mut p = sk::Paint::default();
    p.set_color(sk_color(c));
    p.set_anti_alias(aa);
    p
}

/// Смещение и длина ползунка на дорожке длиной `track`: scroll_utils.cc
/// `CalculateScrollbarThumbLength`, scrollbar_theme.cc `ThumbPosition`.
fn thumb(position: f32, total: i32, visible: i32, track: i32, min: i32) -> (i32, i32) {
    let share = visible as f32 / total as f32;
    let len = ((share * track as f32).round() as i32).max(min).min(track);
    let pos = position.max(0.0) * (track - len) as f32 / (total - visible) as f32;
    // Едва прокрученное содержимое всё же сдвигает ползунок.
    let pos = if pos > 0.0 && pos < 1.0 { 1 } else { pos as i32 };
    (pos.min(track - len), len)
}

/// native_theme_base.cc:511 `PathForArrow` в квадрате `side` с началом `(x, y)`.
fn triangle(x: f32, y: f32, side: i32, a: Arrow) -> sk::Path {
    let (s, long) = (side as f32, side / 2 + 1);
    let (half, long) = ((long / 2) as f32, long as f32);
    let up = [(0.0, s - half + 1.0), (s, s - half + 1.0), (s / 2.0, s - half + 1.0 - long)];
    let right = [(half, 0.0), (half, s), (half + long, s / 2.0)];
    let points = match a {
        Arrow::Up => up,
        Arrow::Down => up.map(|(px, py)| (px, s - py)),
        Arrow::Right => right,
        Arrow::Left => right.map(|(px, py)| (s - px, py)),
    };
    let mut p = sk::PathBuilder::new();
    p.move_to((x + points[0].0, y + points[0].1));
    p.line_to((x + points[1].0, y + points[1].1));
    p.line_to((x + points[2].0, y + points[2].1));
    p.close();
    p.detach()
}

/// Контур значка `Segoe Fluent Icons` (U+EDD9…U+EDDC) в квадрате глифа: шрифт — часть Windows, в
/// поставке его нет, поэтому форма снята со стрелок Chrome 157 — треугольник со скруглёнными
/// вершинами. Вершины «вверх» и радиусы — в долях стороны квадрата.
fn icon(x: f32, y: f32, side: f32, a: Arrow) -> sk::Path {
    const TIP: (f32, f32, f32) = (0.5, -0.019, 0.178);
    const BASE: [(f32, f32, f32); 2] = [(1.119, 0.878, 0.133), (-0.119, 0.878, 0.133)];
    let place = |(px, py, r): (f32, f32, f32)| {
        let (px, py) = match a {
            Arrow::Up => (px, py),
            Arrow::Down => (px, 1.0 - py),
            Arrow::Left => (py, px),
            Arrow::Right => (1.0 - py, px),
        };
        (x + px * side, y + py * side, r * side)
    };
    rounded_triangle([TIP, BASE[0], BASE[1]].map(place))
}

/// Треугольник с вершинами `(x, y)`, скруглёнными радиусом `r` каждая.
fn rounded_triangle(v: [(f32, f32, f32); 3]) -> sk::Path {
    let mut p = sk::PathBuilder::new();
    for i in 0..3 {
        let (c, prev, next) = (v[i], v[(i + 2) % 3], v[(i + 1) % 3]);
        let unit = |to: (f32, f32, f32)| {
            let (dx, dy) = (to.0 - c.0, to.1 - c.1);
            let len = dx.hypot(dy);
            (dx / len, dy / len)
        };
        let (a, b) = (unit(prev), unit(next));
        // Половина угла вершины; точки касания — на расстоянии `r / tg`, вес коники — синус.
        let half = (a.0 * b.0 + a.1 * b.1).clamp(-1.0, 1.0).acos() / 2.0;
        let d = c.2 / half.tan();
        let (from, to) = ((c.0 + a.0 * d, c.1 + a.1 * d), (c.0 + b.0 * d, c.1 + b.1 * d));
        if i == 0 {
            p.move_to(from);
        } else {
            p.line_to(from);
        }
        p.conic_to((c.0, c.1), to, half.sin());
    }
    p.close();
    p.detach()
}
