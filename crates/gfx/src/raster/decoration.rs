//! Линии `text-decoration`: команда `Item::Decoration` и её рисование. Расчёт — в пикселях
//! устройства, как в Blink с zoom-for-DSF: `TextDecorationInfo` (text_decoration_info.cc),
//! `TextDecorationOffset` (layout/text_decoration_offset.cc), `DecorationLinePainter`
//! (decoration_line_painter.cc).

use std::ops::Range;
use std::rc::Rc;

use sk::{ClipOp, Paint, PaintCap, PaintStyle, TileMode};
use skia_safe as sk;

use super::shaped::{Run, Shaped};
use super::{Map, Rect, Rgba, sk_color};
use crate::{Font, Spacing};

/// `text-decoration-style`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineStyle {
    #[default]
    Solid,
    Double,
    Dotted,
    Dashed,
    Wavy,
}

/// `text-decoration-thickness`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum LineThickness {
    #[default]
    Auto,
    FromFont,
    Px(f32),
}

/// `text-underline-position` без сторон вертикального письма.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LinePosition {
    #[default]
    Auto,
    FromFont,
    Under,
}

/// `text-underline-offset`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum LineOffset {
    #[default]
    Auto,
    Px(f32),
}

/// Вид линий одной записи `text-decoration`; длины — CSS-пиксели.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LineSpec {
    pub style: LineStyle,
    pub thickness: LineThickness,
    pub position: LinePosition,
    pub offset: LineOffset,
    /// `text-decoration-inset: auto`.
    pub auto_inset: bool,
}

/// Какая линия рисуется.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Underline,
    Overline,
    LineThrough,
}

/// Отрезок текста над линией, как в его команде [`super::Item::Text`]: по его глифам линия
/// прерывается (`text-decoration-skip-ink`).
#[derive(Clone)]
pub struct Ink<'f> {
    pub font: Font<'f>,
    pub text: String,
    pub x: f32,
    pub baseline: f32,
    pub spacing: Spacing,
}

/// Линия под, над или поперёк отрезка текста. Координаты — CSS-пиксели страницы.
#[derive(Clone)]
pub struct Decoration<'f> {
    pub kind: LineKind,
    pub spec: LineSpec,
    pub color: Rgba,
    /// Края линии.
    pub x: Range<f32>,
    /// Линию слева и справа продолжает соседний отрезок: общий край — по пикселю устройства.
    pub joined: [bool; 2],
    /// Базовая линия текста и его первичный шрифт.
    pub baseline: f32,
    pub text_font: Font<'f>,
    /// Левый край и базовая линия определяющего бокса, его первичный шрифт.
    pub box_left: f32,
    pub box_baseline: f32,
    pub font: Font<'f>,
    /// Сглаживать штрихи.
    pub antialias: bool,
    /// Отрезки одного текста у всех его линий — один список: формуются они один раз.
    pub ink: Rc<[Ink<'f>]>,
    /// Прерывает ли линию глиф знака.
    pub skips: fn(char) -> bool,
}

impl Decoration<'_> {
    /// Область линии на странице в масштабе устройства `scale`; линия не рисуется — пустая.
    pub fn bounds(&self, scale: f32) -> Rect {
        let g = geometry(Map { x: 0.0, y: 0.0, s: scale }, self);
        if !g.drawn() {
            return Rect::new(0.0, 0.0, 0.0, 0.0);
        }
        let wave = (self.spec.style == LineStyle::Wavy).then(|| Wave::new(g.thickness));
        let (top, height) = band(self.spec.style, &g, wave.as_ref());
        Rect::new(g.x / scale, top / scale, g.width / scale, height / scale)
    }
}

/// `kDecorationClipMaxDilation` (text_painter.cc).
const MAX_DILATION: f32 = 13.0;

/// Прямоугольник линии и сдвиг второй линии `double` или волны (`DecorationGeometry`).
struct Geometry {
    x: f32,
    y: f32,
    width: f32,
    thickness: f32,
    double_offset: f32,
    wavy_offset: f32,
    /// Сдвиг начала линии от определяющего бокса: фаза волны.
    shift: f32,
}

impl Geometry {
    fn drawn(&self) -> bool {
        self.width > 0.0 && [self.x, self.y, self.width, self.thickness].iter().all(|v| v.is_finite())
    }
}

pub(super) fn draw<'f>(canvas: &sk::Canvas, map: Map, line: &Decoration<'f>, shaped: &mut Shaped<'f>) {
    let g = geometry(map, line);
    if !g.drawn() {
        return;
    }
    let wave = (line.spec.style == LineStyle::Wavy).then(|| Wave::new(g.thickness));
    canvas.save();
    if line.kind != LineKind::LineThrough && !line.ink.is_empty() {
        skip_ink(canvas, map, line, &g, wave.as_ref(), shaped.of(&line.ink, map));
    }
    let mut p = Paint::default();
    p.set_color(sk_color(line.color));
    p.set_anti_alias(true);
    match (line.spec.style, wave) {
        (LineStyle::Solid, _) => draw_solid(canvas, &p, &g, g.y),
        (LineStyle::Double, _) => {
            draw_solid(canvas, &p, &g, g.y);
            draw_solid(canvas, &p, &g, g.y + g.double_offset);
        }
        (LineStyle::Dotted | LineStyle::Dashed, _) => {
            p.set_anti_alias(line.antialias);
            draw_stroke(canvas, p, &g, line.spec.style == LineStyle::Dotted);
        }
        (LineStyle::Wavy, wave) => {
            if let Some(w) = wave {
                w.draw(canvas, p, &g, line.color);
            }
        }
    }
    canvas.restore();
}

/// Копия шрифта с кеглем в пикселях устройства.
fn scaled<'f>(font: &Font<'f>, s: f32) -> Font<'f> {
    let mut f = font.clone();
    f.font.set_size(font.font.size() * s);
    f
}

fn geometry(map: Map, d: &Decoration<'_>) -> Geometry {
    let s = map.s;
    let font = scaled(&d.font, s);
    let size = font.font.size();
    let ascent = font.metrics().ascent;
    let t = thickness(d.spec.thickness, &font, s);
    // Верх текста — на целом пикселе (`ComputePhysicalBoxGeometry`, text_fragment_painter.cc:99).
    let text_top = (map.pt(0.0, d.baseline).1 - scaled(&d.text_font, s).metrics().ascent + 0.5).floor();
    let y = match d.kind {
        LineKind::Underline => {
            map.pt(0.0, d.box_baseline).1 - ascent + underline_offset(d.spec, &font, size, ascent, t, s) as f32
        }
        LineKind::Overline => text_top - t.floor(),
        LineKind::LineThrough => text_top + 2.0 * ascent / 3.0 - t / 2.0,
    };
    let step = t + 1.0;
    let (double_offset, wavy_offset) = match d.kind {
        LineKind::Underline => (step, step),
        LineKind::Overline => (-step, -step),
        LineKind::LineThrough => (step.floor(), 0.0),
    };
    // `TextDecorationInset::ResolveAutoInset`.
    let inset = if d.spec.auto_inset { (t / 2.0).clamp(1.0, 2.0) } else { 0.0 };
    let edge = |x: f32, joined: bool, inset: f32| {
        let x = map.pt(x, 0.0).0;
        if joined { (x + 0.5).floor() } else { x + inset }
    };
    let x = edge(d.x.start, d.joined[0], inset);
    Geometry {
        x,
        y,
        width: edge(d.x.end, d.joined[1], -inset) - x,
        thickness: t,
        double_offset,
        wavy_offset,
        shift: x - map.pt(d.box_left, 0.0).0,
    }
}

/// `TextDecorationInfo::ComputeThickness`, `TextDecorationThickness::Resolve`.
fn thickness(t: LineThickness, font: &Font<'_>, s: f32) -> f32 {
    let auto = font.font.size() / 10.0;
    let t = match t {
        LineThickness::Auto => auto,
        LineThickness::FromFont => font.underline().map_or(auto, |u| u.thickness),
        LineThickness::Px(v) => (v * s).round(),
    };
    t.max(1.0)
}

/// `TextDecorationOffset::ComputeUnderlineOffset`: от верха определяющего бокса.
fn underline_offset(spec: LineSpec, font: &Font<'_>, size: f32, ascent: f32, t: f32, s: f32) -> i32 {
    let (offset, is_auto) = match spec.offset {
        LineOffset::Auto => (0.0, true),
        LineOffset::Px(v) => (v * s, false),
    };
    let auto = || {
        let gap = if is_auto { ((t / 2.0).ceil() as i32).max(1) } else { 0 };
        (ascent + gap as f32 + offset.round()) as i32
    };
    match spec.position {
        LinePosition::Auto => auto(),
        LinePosition::FromFont => match font.underline() {
            Some(u) => (ascent + u.position + offset).round() as i32,
            None => auto(),
        },
        LinePosition::Under => {
            // `LayoutUnit`: и перевод, и сложение — с насыщением.
            let unit = |v: f32| (v * 64.0).round() as i32;
            // `SimpleFontData::NormalizedTypoDescent`.
            let em_descent = font.em_ascent().map_or(0, |a| unit(size).saturating_sub(unit(a)));
            (unit(ascent).saturating_add(em_descent).saturating_add(unit(offset)) >> 6) + 1
        }
    }
}

/// `DrawLineAsRect`: по вертикали — целые пиксели.
fn draw_solid(canvas: &sk::Canvas, p: &Paint, g: &Geometry, y: f32) {
    let rect = sk::Rect::from_xywh(g.x, (y + 0.5).floor(), g.width, g.thickness.floor().max(1.0));
    canvas.draw_rect(rect, p);
}

/// Середина штриховой линии (`GetSnappedPointsForTextLine`).
fn stroke_mid(g: &Geometry) -> f32 {
    (g.y + (g.thickness / 2.0).max(0.5)).floor()
}

/// `DrawLineAsStroke`: штрихи и сдвиг на полпикселя — по округлённой толщине, ширина обводки — по
/// неокруглённой (`StrokeData::SetThickness`).
fn draw_stroke(canvas: &sk::Canvas, mut p: Paint, g: &Geometry, dotted: bool) {
    let t = g.thickness.round();
    let (mut x1, mut x2, mut y) = (g.x.trunc(), (g.x + g.width).trunc(), stroke_mid(g));
    let length = x2 - x1;
    if t as i32 % 2 == 1 {
        y += 0.5;
    }
    if dotted && t > 3.0 {
        x1 += t / 2.0;
        x2 -= t / 2.0;
    }
    p.set_style(PaintStyle::Stroke);
    p.set_stroke_width(g.thickness);
    if let Some((intervals, cap)) = dashes(dotted, t, length) {
        p.set_path_effect(sk::dash_path_effect::new(&intervals, 0.0));
        p.set_stroke_cap(cap);
    }
    canvas.draw_line((x1, y), (x2, y), &p);
}

/// `StyledStrokeData::SetupPaintDashPathEffect` для открытого пути (styled_stroke_data.cc:40).
fn dashes(dotted: bool, t: f32, length: f32) -> Option<([f32; 2], PaintCap)> {
    if dotted && t > 3.0 {
        let per_dot = t * 2.0;
        if length < per_dot {
            return Some(([0.0, per_dot], PaintCap::Round));
        }
        return Some(([0.0, best_dash_gap(length, t, t) + t - 1.0e-2], PaintCap::Round));
    }
    let (dash, gap) = match (dotted, t >= 3.0) {
        (true, _) => (t, t),
        (false, true) => (t * 2.0, t),
        (false, false) => (t * 3.0, t * 2.0),
    };
    if length <= dash * 2.0 {
        return None;
    }
    let least = 2.0 * dash + gap;
    if length <= least {
        let k = length / least;
        return Some(([dash * k, gap * k], PaintCap::Butt));
    }
    Some(([dash, if dotted { gap } else { best_dash_gap(length, dash, gap) }], PaintCap::Butt))
}

/// `SelectBestDashGap` для открытого пути.
fn best_dash_gap(length: f32, dash: f32, gap: f32) -> f32 {
    let min_dashes = ((length + gap) / (dash + gap)).floor();
    let max_dashes = min_dashes + 1.0;
    let min_gap = (length - min_dashes * dash) / (min_dashes - 1.0);
    let max_gap = (length - max_dashes * dash) / (max_dashes - 1.0);
    if max_gap <= 0.0 || (min_gap - gap).abs() < (max_gap - gap).abs() { min_gap } else { max_gap }
}

/// Точность обводки волны при расчёте её области: `kStrokePrecision` (`Path::StrokeBoundingRect`,
/// path.cc:162). У толщины больше 2^16 / 0.3 допуск Skia (1 / (4 × точность)) подошёл бы к шагу
/// `f32` на координатах волны (до 8 толщин), и `SkPathStroker` делил бы кривую до предела глубины,
/// 2^24 частей: там допуск — не меньше четырёх шагов.
fn stroke_precision(t: f32) -> f32 {
    (65536.0 / t).min(0.3)
}

/// Волна (`MakeWave`, `WavyGeometry`).
struct Wave {
    length: f32,
    path: sk::Path,
    stroke: Paint,
    /// Верх и высота обводки, целые.
    top: f32,
    height: f32,
}

impl Wave {
    fn new(t: f32) -> Wave {
        let length = 1.0 + 2.0 * (2.0 * t + 0.5).round();
        let control = 0.5 + (3.0 * t + 0.5).round();
        let mut b = sk::PathBuilder::new();
        let mut x = -length;
        b.move_to((x, 0.5));
        while x < 2.0 * length {
            let mid = x + length * 0.5;
            b.cubic_to((mid, 0.5 + control), (mid, 0.5 - control), (x + length, 0.5));
            x += length;
        }
        let path = b.detach();
        let mut stroke = Paint::default();
        stroke.set_anti_alias(true);
        stroke.set_style(PaintStyle::Stroke);
        stroke.set_stroke_width(t);
        let mut outline = sk::PathBuilder::new();
        let precision = stroke_precision(t);
        let precision = sk::Matrix::scale((precision, precision));
        sk::path_utils::fill_path_with_paint(&path, &stroke, &mut outline, None, precision);
        let bounds = outline.detach().compute_tight_bounds();
        let top = bounds.top.floor();
        Wave { length, path, stroke, top, height: bounds.bottom.ceil() - top }
    }

    /// Верх полосы волны (`WavyGeometry::PaintRect`).
    fn y(&self, g: &Geometry) -> f32 {
        g.y + self.top + g.wavy_offset
    }

    /// Чёрная маска одной волны плиткой по x, цвет — фильтром `SrcIn`.
    fn draw(&self, canvas: &sk::Canvas, mut p: Paint, g: &Geometry, color: Rgba) {
        let tile = sk::Rect::from_wh(self.length, self.height);
        let mut rec = sk::PictureRecorder::new();
        let c = rec.begin_recording(tile, false);
        c.translate((0.0, -self.top));
        c.draw_path(&self.path, &self.stroke);
        let Some(picture) = rec.finish_recording_as_picture(None) else { return };
        let tiles = (TileMode::Repeat, TileMode::Decal);
        p.set_color(sk::Color::BLACK);
        p.set_shader(picture.to_shader(tiles, sk::FilterMode::Linear, None, Some(&tile)));
        p.set_color_filter(sk::color_filters::blend(sk_color(color), sk::BlendMode::SrcIn));
        let shift = g.shift.rem_euclid(self.length);
        canvas.save();
        canvas.translate((g.x - shift, self.y(g)));
        canvas.draw_rect(sk::Rect::from_xywh(shift, 0.0, g.width, self.height), &p);
        canvas.restore();
    }
}

/// Верх и высота линии (`DecorationLinePainter::Bounds`).
fn band(style: LineStyle, g: &Geometry, wave: Option<&Wave>) -> (f32, f32) {
    match (style, wave) {
        (LineStyle::Dotted | LineStyle::Dashed, _) => (stroke_mid(g) - g.thickness.round() / 2.0, g.thickness.round()),
        (LineStyle::Double, _) => (g.y + g.double_offset.min(0.0), g.thickness + g.double_offset.abs()),
        (_, Some(w)) => (w.y(g), w.height),
        _ => (g.y, g.thickness),
    }
}

/// `TextPainter::ClipDecorationLine` (text_painter.cc:564): линия прерывается у глифов, которые
/// её пересекают.
fn skip_ink(canvas: &sk::Canvas, map: Map, d: &Decoration<'_>, g: &Geometry, wave: Option<&Wave>, shaped: &[Vec<Run>]) {
    let (top, height) = band(d.spec.style, g, wave);
    // Пересечения меньше половины пикселя не в счёт.
    let (top, height) = (top + 0.5, (height - 1.0).max(0.0));
    let baseline = (map.pt(0.0, d.baseline).1 + 0.5).floor();
    let dilation = g.thickness.min(MAX_DILATION);
    let mut p = Paint::default();
    p.set_anti_alias(true);
    for (ink, runs) in d.ink.iter().zip(shaped) {
        // Позиции глифов — от базовой линии отрезка, границы — от округлённой.
        let y = map.pt(0.0, ink.baseline).1 - baseline;
        for run in runs {
            let (glyphs, positions) = run.skipping(&ink.text, d.skips);
            let cuts = run.font.get_intercepts(&glyphs, &positions, (top + y, top + height + y), Some(&p));
            for [left, right] in cuts.as_chunks::<2>().0 {
                let rect = sk::Rect::new(left - dilation, top - 1.0, right + dilation, top + height + 1.0);
                if rect.is_finite() {
                    canvas.clip_rect(rect, ClipOp::Difference, false);
                }
            }
        }
    }
}
