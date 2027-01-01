//! Отметки окна `--show` поверх картинки страницы: след, кольца кликов, удержание кнопки, курсор, направление
//! прокрутки и плашки с текстом. Размеры — в точках 96 DPI и сразу в пикселях окна, поэтому чёткие при любом масштабе.

use std::cell::OnceCell;

use skia_safe as sk;
use sk::font::Edging;
use sk::shaper::run_handler::{Buffer, RunHandler, RunInfo};
use sk::{Color, GlyphId, Paint, PaintCap, PaintJoin, PaintStyle, PathBuilder, Point, Rect, TileMode, gradient};

use super::Scene;

/// Кнопка мыши, которой сделан клик.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingButton {
    Left,
    Right,
    Other,
}

/// Кольцо клика: точка в CSS px `viewport`, возраст 0..1 (1 — погасло).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ring {
    pub x: f32,
    pub y: f32,
    pub age: f32,
    pub button: RingButton,
}

/// Удерживаемая кнопка: где нажата, CSS px `viewport`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Held {
    pub x: f32,
    pub y: f32,
    pub button: RingButton,
}

/// Что делает агент; пустое и `None` не рисуется.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Marks<'a> {
    /// Плашка в левом верхнем углу: загрузка и адрес.
    pub status: &'a str,
    /// Плашка под курсором, без курсора — под `status`: набранное и клавиши, новое — в конце.
    pub typed: &'a str,
    /// Прокрутка: знаки сдвига вправо и вниз. Стрелка у курсора, без него — посередине.
    pub scroll: Option<(i8, i8)>,
    pub held: Option<Held>,
}

/// Больше этого масштаб отметок не растёт.
const MAX_SCALE: f32 = 16.0;

const TRAIL: Color = Color::from_rgb(0x9b, 0x4d, 0xff);
const TRAIL_WIDTH: f32 = 3.0;
/// Радиус кольца: в начале и сколько прибавляется к концу.
const RING_RADIUS: (f32, f32) = (5.0, 19.0);
const RING_WIDTH: f32 = 3.0;

/// Удержание: точка нажатия, линия от неё к курсору, кольцо вокруг курсора.
const HELD_DOT: f32 = 4.0;
const HELD_WIDTH: f32 = 2.0;
const HELD_RING: f32 = 10.0;

/// Кружок со стрелкой прокрутки: радиус и место его центра от острия курсора; без курсора вбок не сдвинут.
const SCROLL_RADIUS: f32 = 12.0;
const SCROLL_SHIFT: (f32, f32) = (30.0, 12.0);

const PLATE: Color = Color::from_rgb(0x1b, 0x1b, 0x22);
const PLATE_ALPHA: f32 = 0.92;
const PLATE_HIGH: f32 = 24.0;
const PLATE_PAD: f32 = 8.0;
/// Отступ плашек от краёв окна.
const PLATE_MARGIN: f32 = 8.0;
/// Плашка под курсором — ниже его стрелки.
const PLATE_BELOW: f32 = 28.0;
const TEXT_SIZE: f32 = 13.0;
/// Шрифты интерфейса систем; нет ни одного — шрифт системы по умолчанию.
const FACES: [&str; 3] = ["Segoe UI", "Helvetica Neue", "DejaVu Sans"];

/// Стрелка: вершины от острия, пиксели окна при масштабе 1. Обводка идёт по центрам пикселей, поэтому пиксель
/// острия — ровно тот, в который попала точка.
const ARROW: [(f32, f32); 7] = [(0.0, 0.0), (0.0, 21.0), (5.0, 16.5), (8.0, 23.5), (11.5, 22.0), (8.5, 15.0), (15.0, 15.0)];

/// Дальше этого от начала окна (px) точки не рисуются: Skia считает во `f32`.
const FAR: f32 = 1e6;

/// Все отметки `scene` в окне размера `size`.
pub(super) fn draw(canvas: &sk::Canvas, scene: &Scene<'_>, size: (f32, f32), letters: &OnceCell<Option<Letters>>) {
    let view = View { size, viewport: scene.viewport };
    let scale = mark_scale(scene.scale);
    let cursor = scene.cursor.and_then(|(x, y)| view.point(x, y));
    draw_trail(canvas, view, scene.trail, scale);
    if let Some(held) = scene.marks.held {
        draw_held(canvas, view, held, cursor, scale);
    }
    draw_rings(canvas, view, scene.rings, scale);
    if let Some(at) = cursor {
        draw_cursor(canvas, at, scale);
    }
    if let Some(way) = scene.marks.scroll {
        draw_scroll(canvas, size, cursor, way, scale);
    }
    draw_plates(canvas, size, cursor, &scene.marks, letters, scale);
}

/// Не число, бесконечность, ноль и меньше — 1.
fn mark_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 { scale.min(MAX_SCALE) } else { 1.0 }
}

/// Пересчёт CSS px `viewport` в пиксели окна, по каждой оси отдельно.
#[derive(Clone, Copy)]
struct View {
    size: (f32, f32),
    viewport: (f32, f32),
}

impl View {
    /// `None` — не число (в том числе из-за нулевого `viewport`) или слишком далеко.
    fn point(self, x: f32, y: f32) -> Option<Point> {
        let p = Point::new(x * self.size.0 / self.viewport.0, y * self.size.1 / self.viewport.1);
        (p.x.abs() <= FAR && p.y.abs() <= FAR).then_some(p)
    }
}

impl RingButton {
    fn color(self) -> Color {
        match self {
            RingButton::Left => Color::from_rgb(0x1e, 0x88, 0xff),
            RingButton::Right => Color::from_rgb(0xff, 0x57, 0x22),
            RingButton::Other => Color::from_rgb(0x2e, 0xb8, 0x72),
        }
    }
}

/// Непрозрачность по возрасту: линейно от 1 до 0; не число — погасло.
fn fade(age: f32) -> f32 {
    if age.is_nan() { 0.0 } else { 1.0 - age.clamp(0.0, 1.0) }
}

fn stroke(color: Color, alpha: f32, width: f32) -> Paint {
    let mut p = fill(color, alpha);
    p.set_style(PaintStyle::Stroke).set_stroke_width(width);
    p
}

fn fill(color: Color, alpha: f32) -> Paint {
    let mut p = Paint::new(sk::Color4f { a: alpha, ..color.into() }, None);
    p.set_anti_alias(true);
    p
}

/// Отрезки между соседними точками; непрозрачность вдоль отрезка — от возраста одной точки к другой.
fn draw_trail(canvas: &sk::Canvas, view: View, trail: &[(f32, f32, f32)], scale: f32) {
    for pair in trail.windows(2) {
        let [(ax, ay, a_age), (bx, by, b_age)] = [pair[0], pair[1]];
        let (Some(a), Some(b)) = (view.point(ax, ay), view.point(bx, by)) else { continue };
        let (from, to) = (fade(a_age), fade(b_age));
        if a == b || (from == 0.0 && to == 0.0) {
            continue;
        }
        let colors = [from, to].map(|k| sk::Color4f { a: k, ..TRAIL.into() });
        let colors = gradient::Colors::new(&colors, None, TileMode::Clamp, None);
        let mut p = stroke(TRAIL, 1.0, TRAIL_WIDTH * scale);
        p.set_shader(gradient::shaders::linear_gradient((a, b), &gradient::Gradient::new(colors, gradient::Interpolation::default()), None));
        canvas.draw_line(a, b, &p);
    }
}

fn draw_rings(canvas: &sk::Canvas, view: View, rings: &[Ring], scale: f32) {
    for ring in rings {
        let alpha = fade(ring.age);
        let Some(at) = view.point(ring.x, ring.y).filter(|_| alpha > 0.0) else { continue };
        let radius = (RING_RADIUS.0 + RING_RADIUS.1 * (1.0 - alpha)) * scale;
        // Белая кайма: кольцо видно и на фоне своего цвета.
        canvas.draw_circle(at, radius, &stroke(Color::WHITE, alpha * 0.6, (RING_WIDTH + 2.0) * scale));
        canvas.draw_circle(at, radius, &stroke(ring.button.color(), alpha, RING_WIDTH * scale));
    }
}

fn draw_held(canvas: &sk::Canvas, view: View, held: Held, cursor: Option<Point>, scale: f32) {
    let Some(from) = view.point(held.x, held.y) else { return };
    let to = cursor.unwrap_or(from);
    // Сначала вся белая кайма, поверх — цвет кнопки.
    for (color, alpha, wider) in [(Color::WHITE, 0.6, 2.0), (held.button.color(), 1.0, 0.0)] {
        let line = stroke(color, alpha, (HELD_WIDTH + wider) * scale);
        if from != to {
            canvas.draw_line(from, to, &line);
        }
        canvas.draw_circle(to, HELD_RING * scale, &line);
        canvas.draw_circle(from, (HELD_DOT + wider / 2.0) * scale, &fill(color, alpha));
    }
}

fn draw_cursor(canvas: &sk::Canvas, at: Point, scale: f32) {
    let points = ARROW.map(|(x, y)| Point::new(at.x.floor() + (0.5 + x) * scale, at.y.floor() + (0.5 + y) * scale));
    let path = PathBuilder::new().add_polygon(&points, true).detach();
    canvas.draw_path(&path, &fill(Color::WHITE, 1.0));
    let mut edge = stroke(Color::BLACK, 1.0, 1.25 * scale);
    edge.set_stroke_join(PaintJoin::Round).set_stroke_cap(PaintCap::Round);
    canvas.draw_path(&path, &edge);
}

/// Сдвигает отрезок `from`..`from + len` в пределы `low`..`high`; не помещается — от `low`.
fn within(from: f32, len: f32, low: f32, high: f32) -> f32 {
    from.min(high - len).max(low)
}

fn draw_scroll(canvas: &sk::Canvas, size: (f32, f32), cursor: Option<Point>, (right, down): (i8, i8), scale: f32) {
    let way = Point::new(f32::from(right.signum()), f32::from(down.signum()));
    let len = way.length();
    if len == 0.0 {
        return;
    }
    let (dx, dy) = (way.x / len, way.y / len);
    let r = SCROLL_RADIUS * scale;
    let at = cursor.unwrap_or(Point::new(size.0 / 2.0, size.1 / 2.0));
    let shift = SCROLL_SHIFT.0 * scale;
    let x = match cursor {
        None => at.x,
        Some(_) if at.x + shift + r <= size.0 => at.x + shift,
        // У правого края окна — слева от курсора: справа кружок закрыл бы стрелку.
        Some(_) => at.x - shift,
    };
    let y = at.y + SCROLL_SHIFT.1 * scale;
    let (cx, cy) = (within(x - r, r * 2.0, 0.0, size.0) + r, within(y - r, r * 2.0, 0.0, size.1) + r);
    let point = |along: f32, across: f32| Point::new(cx + (dx * along - dy * across) * scale, cy + (dy * along + dx * across) * scale);
    canvas.draw_circle((cx, cy), r, &fill(PLATE, PLATE_ALPHA));
    canvas.draw_line(point(-7.0, 0.0), point(1.0, 0.0), &stroke(Color::WHITE, 1.0, 2.5 * scale));
    let head = PathBuilder::new().add_polygon(&[point(7.5, 0.0), point(0.0, 5.0), point(0.0, -5.0)], true).detach();
    canvas.draw_path(&head, &fill(Color::WHITE, 1.0));
}

fn draw_plates(canvas: &sk::Canvas, size: (f32, f32), cursor: Option<Point>, marks: &Marks<'_>, letters: &OnceCell<Option<Letters>>, scale: f32) {
    let margin = (PLATE_MARGIN * scale).round();
    let room = size.0 - margin * 2.0;
    if (marks.status.is_empty() && marks.typed.is_empty()) || room < PLATE_HIGH * scale {
        return;
    }
    let Some(letters) = letters.get_or_init(Letters::new) else { return };
    let mut top = margin;
    if !marks.status.is_empty() {
        let plate = letters.plate(marks.status, false, room, scale);
        plate.draw(canvas, Point::new(margin, top));
        top += plate.high + (margin / 2.0).round();
    }
    if !marks.typed.is_empty() {
        let plate = letters.plate(marks.typed, true, room, scale);
        let at = cursor.map_or(Point::new(margin, top), |c| {
            let below = c.y + PLATE_BELOW * scale;
            let y = if below + plate.high <= size.1 - margin { below } else { c.y - margin - plate.high };
            Point::new(within(c.x, plate.wide, margin, size.0 - margin), within(y, plate.high, top, size.1 - margin))
        });
        plate.draw(canvas, at);
    }
}

/// Набор надписей. Шрифты — системы, на которой открыто окно: профиля и страницы они не касаются.
pub(super) struct Letters {
    shaper: sk::Shaper,
    face: sk::Typeface,
}

/// Плашка: строка и размер в целых пикселях окна.
struct Plate {
    text: Option<sk::TextBlob>,
    wide: f32,
    high: f32,
    scale: f32,
}

impl Letters {
    /// `None` — в системе нет шрифтов: плашек не будет.
    fn new() -> Option<Letters> {
        let (mgr, style) = (sk::FontMgr::new(), sk::FontStyle::normal());
        let face = FACES.iter().find_map(|name| mgr.match_family_style(name, style)).or_else(|| mgr.legacy_make_typeface(None::<&str>, style))?;
        Some(Letters { shaper: sk::Shaper::new_shape_then_wrap(mgr)?, face })
    }

    /// Плашка не шире `room`: лишнее в конце строки, а при `tail` — в начале, заменяет «…».
    fn plate(&self, text: &str, tail: bool, room: f32, scale: f32) -> Plate {
        let pad = (PLATE_PAD * scale).round();
        let (size, max) = (TEXT_SIZE * scale, room - pad * 2.0);
        let (mut blob, mut width) = self.line(text, size);
        if width > max {
            let all = text.chars().count();
            let cut = |n: usize| -> String {
                if tail { ['…'].into_iter().chain(text.chars().skip(all - n)).collect() } else { text.chars().take(n).chain(['…']).collect() }
            };
            // Наибольшее число знаков, которое помещается.
            let (mut fits, mut over) = (0, all);
            while over - fits > 1 {
                let n = usize::midpoint(fits, over);
                if self.line(&cut(n), size).1 <= max { fits = n } else { over = n }
            }
            (blob, width) = self.line(&cut(fits), size);
        }
        Plate { text: blob, wide: (width + pad * 2.0).ceil().min(room), high: (PLATE_HIGH * scale).round(), scale }
    }

    /// Строка от (0, 0) по базовой линии и её ширина.
    fn line(&self, text: &str, size: f32) -> (Option<sk::TextBlob>, f32) {
        let mut font = sk::Font::new(self.face.clone(), size);
        font.set_subpixel(true).set_edging(Edging::AntiAlias).set_hinting(sk::FontHinting::None);
        let mut line = Line { builder: sk::TextBlobBuilder::new(), glyphs: Vec::new(), positions: Vec::new(), end: Point::new(0.0, 0.0) };
        self.shaper.shape(text, &font, true, f32::MAX, &mut line);
        (line.builder.make(), line.end.x)
    }
}

impl Plate {
    fn draw(&self, canvas: &sk::Canvas, at: Point) {
        let (x, y) = (at.x.round(), at.y.round());
        let (radius, edge) = (4.0 * self.scale, self.scale.max(1.0).floor());
        canvas.draw_round_rect(Rect::from_xywh(x, y, self.wide, self.high), radius, radius, &fill(PLATE, PLATE_ALPHA));
        // Светлая кромка — по целым пикселям внутри плашки: на тёмной странице плашка тоже видна.
        let inner = Rect::from_xywh(x + edge / 2.0, y + edge / 2.0, self.wide - edge, self.high - edge);
        canvas.draw_round_rect(inner, radius, radius, &stroke(Color::WHITE, 0.35, edge));
        if let Some(text) = &self.text {
            // Прописные посередине плашки: их высота — около 0,72 размера.
            let base = ((self.high + TEXT_SIZE * self.scale * 0.72) / 2.0).round();
            canvas.draw_text_blob(text, (x + (PLATE_PAD * self.scale).round(), y + base), &fill(Color::WHITE, 1.0));
        }
    }
}

/// Прогоны одной строки подряд.
struct Line {
    builder: sk::TextBlobBuilder,
    glyphs: Vec<GlyphId>,
    positions: Vec<Point>,
    end: Point,
}

impl RunHandler for Line {
    fn begin_line(&mut self) {}
    fn run_info(&mut self, _: &RunInfo) {}
    fn commit_run_info(&mut self) {}
    fn run_buffer(&mut self, info: &RunInfo) -> Buffer<'_> {
        self.glyphs.clear();
        self.glyphs.resize(info.glyph_count, 0);
        self.positions.clear();
        self.positions.resize(info.glyph_count, Point::new(0.0, 0.0));
        Buffer::new(&mut self.glyphs, &mut self.positions, self.end)
    }
    fn commit_run_buffer(&mut self, info: &RunInfo) {
        if info.glyph_count == 0 {
            return;
        }
        let (glyphs, positions) = self.builder.alloc_run_pos(info.font, info.glyph_count, None);
        glyphs.copy_from_slice(&self.glyphs);
        positions.copy_from_slice(&self.positions);
        self.end.x += info.advance.x;
    }
    fn commit_line(&mut self) {}
}
