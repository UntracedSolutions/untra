//! Рамки по `BoxBorderPainter` Blink
//! (`third_party/blink/renderer/core/paint/box_border_painter.cc`,
//! `platform/graphics/styled_stroke_data.cc`). Все координаты — целые пиксели устройства.

use skia_safe as sk;
use sk::{Canvas, ClipOp, Color4f, Paint, PaintCap, PaintStyle, Path, Point};

use crate::raster::{BorderContour, BorderStyle, Contour, Map, Rect, Rgba, Snapped};

const TOP: usize = 0;
const RIGHT: usize = 1;
const BOTTOM: usize = 2;
const LEFT: usize = 3;

/// Сторона рамки в пикселях устройства, стиль уже эффективный (`BorderEdge::EffectiveStyle`).
#[derive(Clone, Copy)]
pub(crate) struct Edge {
    pub w: i32,
    pub color: Rgba,
    pub style: BorderStyle,
}

impl Edge {
    pub(crate) fn new(w: i32, color: Rgba, style: BorderStyle) -> Edge {
        let w = if style == BorderStyle::None { 0 } else { w.max(0) };
        Edge { w, color, style: effective_style(style, w) }
    }
    fn visible_color_and_style(&self) -> bool {
        self.style != BorderStyle::None && self.color.a != 0
    }
    fn renders(&self) -> bool {
        self.w > 0 && self.visible_color_and_style()
    }
}

/// `BorderEdge::EffectiveStyle`: `double` тоньше 3 px рисуется сплошной.
fn effective_style(style: BorderStyle, w: i32) -> BorderStyle {
    if style == BorderStyle::Double && w < 3 { BorderStyle::Solid } else { style }
}

#[derive(Clone, Copy, PartialEq)]
enum Miter {
    None,
    Soft,
    Hard,
}

/// Прямоугольник в пикселях устройства: левый, верхний, правый, нижний края.
#[derive(Clone, Copy)]
pub(crate) struct IRect {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
}

impl IRect {
    fn sk(self) -> sk::Rect {
        sk::Rect::new(self.l as f32, self.t as f32, self.r as f32, self.b as f32)
    }
    pub(crate) fn sk_irect(self) -> sk::IRect {
        sk::IRect::new(self.l, self.t, self.r, self.b)
    }
    fn inset(self, t: i32, r: i32, b: i32, l: i32) -> IRect {
        IRect { l: self.l + l, t: self.t + t, r: self.r - r, b: self.b - b }
    }
}

fn color4f(c: Rgba, alpha: f32) -> Color4f {
    Color4f::new(f32::from(c.r) / 255.0, f32::from(c.g) / 255.0, f32::from(c.b) / 255.0, alpha)
}

fn fill_paint(c: Color4f, aa: bool) -> Paint {
    let mut p = Paint::new(c, None);
    p.set_anti_alias(aa);
    p
}

fn alpha(c: Rgba) -> f32 {
    f32::from(c.a) / 255.0
}

fn adjacent(side: usize) -> (usize, usize) {
    if side == TOP || side == BOTTOM { (LEFT, RIGHT) } else { (TOP, BOTTOM) }
}

/// `kStylePriority`.
fn style_priority(s: BorderStyle) -> u32 {
    match s {
        BorderStyle::None => 0,
        BorderStyle::Dotted | BorderStyle::Dashed | BorderStyle::Double => 1,
        BorderStyle::Solid => 3,
    }
}
const SIDE_PRIORITY: [u32; 4] = [0, 2, 1, 3];

fn fills_area(s: BorderStyle) -> bool {
    !matches!(s, BorderStyle::Dotted | BorderStyle::Dashed | BorderStyle::Double)
}

fn dotted_or_dashed(s: BorderStyle) -> bool {
    matches!(s, BorderStyle::Dotted | BorderStyle::Dashed)
}

pub(crate) struct BorderPainter<'c> {
    canvas: &'c Canvas,
    outer: IRect,
    inner: IRect,
    edges: [Edge; 4],
    visible: u8,
    round: Option<Round>,
}

/// Контуры скруглённой рамки.
struct Round {
    contour: Contour,
    map: Map,
    outer: Snapped,
    inner: Snapped,
    clipped: bool,
}

impl Round {
    fn inset(&self, w: [i32; 4]) -> Snapped {
        self.contour.snap_inset(self.map, w)
    }
}

impl<'c> BorderPainter<'c> {
    /// `InitFromEdges`: внутренний край — из исходных ширин с обнулением отрицательного размера
    /// (`PixelSnappedContouredInnerBorder`), затем `ClampWidth` по размерам внешнего края.
    pub(crate) fn new(canvas: &'c Canvas, outer: IRect, mut edges: [Edge; 4]) -> Self {
        let l = outer.l + edges[LEFT].w;
        let t = outer.t + edges[TOP].w;
        let inner = IRect {
            l,
            t,
            r: l + (outer.r - outer.l - edges[LEFT].w - edges[RIGHT].w).max(0),
            b: t + (outer.b - outer.t - edges[TOP].w - edges[BOTTOM].w).max(0),
        };
        let mut visible = 0;
        for (i, e) in edges.iter().enumerate() {
            if e.renders() {
                visible |= 1 << i;
            }
        }
        let (width, height) = (outer.r - outer.l, outer.b - outer.t);
        for (side, max) in [(TOP, height), (RIGHT, width), (BOTTOM, height), (LEFT, width)] {
            let e = &mut edges[side];
            if e.w > max {
                e.w = max;
                e.style = effective_style(e.style, max);
            }
        }
        BorderPainter { canvas, outer, inner, edges, visible, round: None }
    }

    /// Рамка со скруглёнными углами; без радиусов после привязки — обычная.
    pub(crate) fn rounded(canvas: &'c Canvas, map: Map, c: &BorderContour, edges: [Edge; 4]) -> Self {
        let contour = Contour { rect: c.border.rect, radii: c.radii, insets: [0.0; 4] };
        let outer = contour.snap_inset(map, [0; 4]);
        let inner = contour.snap_inset(map, edges.map(|e| e.w));
        let mut p = BorderPainter::new(canvas, outer.rect, edges);
        if outer.rounded() {
            p.inner = inner.rect;
            p.round = Some(Round { contour, map, outer, inner, clipped: c.clipped });
        }
        p
    }

    /// `BoxBorderPainter::Paint`.
    pub(crate) fn paint(&self) {
        if self.visible == 0 || self.round.as_ref().is_some_and(|r| r.outer.is_empty()) || self.paint_fast_path() {
            return;
        }
        let Some(r) = &self.round else { return self.paint_sides() };
        self.canvas.save();
        if !r.clipped {
            self.canvas.clip_rrect(r.outer.sk(), ClipOp::Intersect, true);
        }
        if r.inner.renderable() && !r.inner.is_empty() {
            self.canvas.clip_rrect(r.inner.sk(), ClipOp::Difference, true);
        }
        self.paint_sides();
        self.canvas.restore();
    }

    /// `ComplexBorderInfo` и `PaintOpacityGroup`.
    fn paint_sides(&self) {
        let mut sorted: Vec<usize> = (0..4).filter(|&s| self.visible & (1 << s) != 0).collect();
        sorted.sort_by_key(|&s| {
            let e = &self.edges[s];
            (e.color.a, style_priority(e.style), SIDE_PRIORITY[s])
        });
        let mut groups: Vec<(u8, Vec<usize>, u8)> = Vec::new();
        for s in sorted {
            let a = self.edges[s].color.a;
            match groups.last_mut() {
                Some(g) if g.0 == a => {
                    g.1.push(s);
                    g.2 |= 1 << s;
                }
                _ => groups.push((a, vec![s], 1 << s)),
            }
        }
        self.paint_group(&groups, 0, 1.0);
    }

    /// `InitFromEdges` + `PaintBorderFastPath`.
    fn paint_fast_path(&self) -> bool {
        let mut first: Option<&Edge> = None;
        let (mut uniform_width, mut uniform_color, mut uniform_style) = (true, true, true);
        let mut transparency = false;
        for e in &self.edges {
            if !e.renders() {
                if e.w > 0 && !e.visible_color_and_style() {
                    uniform_width = false;
                    uniform_color = false;
                }
                continue;
            }
            transparency |= e.color.a != 255;
            match first {
                None => first = Some(e),
                Some(f) => {
                    uniform_width &= e.w == f.w;
                    uniform_color &= e.color == f.color;
                    uniform_style &= e.style == f.style;
                }
            }
        }
        let Some(f) = first else { return true };
        if !uniform_color || !uniform_style || !matches!(f.style, BorderStyle::Solid | BorderStyle::Double) {
            return false;
        }
        let c = color4f(f.color, alpha(f.color));
        if let Some(r) = &self.round {
            if self.visible != 0b1111 || !r.inner.renderable() {
                return false;
            }
            if f.style == BorderStyle::Solid {
                self.fill_bleed_adjusted(r, &r.inner, c);
            } else {
                self.fill_bleed_adjusted(r, &r.inset(self.stripes(1)), c);
                fill_drrect(self.canvas, &r.inset(self.stripes(2)), &r.inner, c);
            }
            return true;
        }
        if self.visible == 0b1111 {
            if f.style == BorderStyle::Solid {
                if uniform_width {
                    // DrawSolidBorderRect: штрих по середине рамки.
                    let half = f.w as f32 / 2.0;
                    let r = self.outer.sk().with_outset((-half, -half));
                    let mut p = fill_paint(c, true);
                    p.set_style(PaintStyle::Stroke);
                    p.set_stroke_width(f.w as f32);
                    self.canvas.draw_rect(r, &p);
                } else {
                    self.fill_dr(self.outer, self.inner, c);
                }
            } else {
                // DrawDoubleBorder.
                let stripe = |k: i32| {
                    let [t, r, b, l] = self.stripes(k);
                    self.outer.inset(t, r, b, l)
                };
                self.fill_dr(self.outer, stripe(1), c);
                self.fill_dr(stripe(2), self.inner, c);
            }
            return true;
        }
        if f.style == BorderStyle::Solid && transparency {
            let mut path = sk::PathBuilder::new();
            for s in 0..4 {
                if self.visible & (1 << s) != 0 {
                    path.add_rect(self.side_rect(s).sk(), None, None);
                }
            }
            self.canvas.draw_path(&path.detach(), &fill_paint(c, true));
            return true;
        }
        false
    }

    fn fill_dr(&self, outer: IRect, inner: IRect, c: Color4f) {
        let (o, i) = (sk::RRect::new_rect(outer.sk()), sk::RRect::new_rect(inner.sk()));
        self.canvas.draw_drrect(o, i, &fill_paint(c, true));
    }

    /// `DoubleStripeOutsets`: отступы полос `double` — `round(w/3)` и `round(2w/3)`
    /// (`GetDoubleBorderStripeWidth`), `k` — 1 или 2.
    fn stripes(&self, k: i32) -> [i32; 4] {
        self.edges.map(|e| (e.w as f32 * k as f32 / 3.0).round() as i32)
    }

    /// `DrawBleedAdjustedDRRect`: внутри отсечения внешним контуром заливается всё снаружи `inner`.
    fn fill_bleed_adjusted(&self, r: &Round, inner: &Snapped, c: Color4f) {
        if r.clipped {
            let mut path = sk::PathBuilder::new_with_fill_type(sk::PathFillType::InverseWinding);
            path.add_rrect(inner.sk(), None, None);
            self.canvas.draw_path(&path.detach(), &fill_paint(c, true));
        } else {
            fill_drrect(self.canvas, &r.outer, inner, c);
        }
    }

    fn side_rect(&self, side: usize) -> IRect {
        let (o, w) = (self.outer, self.edges[side].w);
        match side {
            TOP => IRect { b: o.t + w, ..o },
            BOTTOM => IRect { t: o.b - w, ..o },
            LEFT => IRect { r: o.l + w, ..o },
            _ => IRect { l: o.r - w, ..o },
        }
    }

    /// `PaintOpacityGroup`: группы по альфе, слои для полупрозрачных.
    fn paint_group(&self, groups: &[(u8, Vec<usize>, u8)], index: usize, mut effective: f32) -> u8 {
        let n = groups.len();
        if index >= n {
            return !self.visible & 0b1111;
        }
        let (a, sides, flags) = &groups[n - index - 1];
        let galpha = f32::from(*a) / 255.0;
        let mut paint_alpha = galpha / effective;
        let adjacent_edges = flags & 0b0101 != 0 && flags & 0b1010 != 0;
        let needs_layer = *a != 255 && (adjacent_edges || index + 1 < n);
        if needs_layer {
            self.canvas.save_layer_alpha_f(None, galpha / effective);
            crate::raster::hold_layer(self.canvas);
            effective = galpha;
            paint_alpha = 1.0;
        }
        let mut completed = self.paint_group(groups, index + 1, effective);
        for &s in sides {
            self.paint_side(s, paint_alpha, completed);
            completed |= 1 << s;
        }
        if needs_layer {
            self.canvas.restore();
        }
        completed
    }

    fn colors_match(&self, side: usize, adj: usize) -> bool {
        self.edges[adj].renders() && self.edges[side].color == self.edges[adj].color
    }

    /// `ComputeMiter`.
    fn miter(&self, side: usize, adj: usize, completed: u8) -> Miter {
        let a = &self.edges[adj];
        if a.w == 0 {
            return Miter::None;
        }
        if completed & (1 << adj) == 0 && fills_area(a.style) {
            return Miter::None;
        }
        if !self.colors_match(side, adj) {
            return Miter::Soft;
        }
        let s = self.edges[side].style;
        let require = s == BorderStyle::Double
            || a.style == BorderStyle::Double
            || dotted_or_dashed(s) != dotted_or_dashed(a.style)
            || s != a.style;
        if require { Miter::Hard } else { Miter::None }
    }

    /// `PaintSide` + `PaintOneBorderSide`.
    fn paint_side(&self, side: usize, paint_alpha: f32, completed: u8) {
        let e = self.edges[side];
        let color = color4f(e.color, paint_alpha);
        if let Some(r) = &self.round
            && (e.style == BorderStyle::Double
                || !r.inner.renderable()
                || side_corners(side).iter().any(|&c| r.inner.radii[c] != [0.0; 2]))
        {
            return self.paint_curved_side(r, side, color);
        }
        let r = self.side_rect(side);
        let (adj1, adj2) = adjacent(side);
        let mut m1 = self.miter(side, adj1, completed);
        let mut m2 = self.miter(side, adj2, completed);
        let clip = m1 == Miter::Hard
            || m2 == Miter::Hard
            || ((m1 != Miter::None || m2 != Miter::None) && dotted_or_dashed(e.style));
        if clip {
            self.canvas.save();
            self.clip_side_polygon(side, m1, m2);
            m1 = Miter::None;
            m2 = Miter::None;
        }
        let w1 = if m1 != Miter::None { self.edges[adj1].w } else { 0 };
        let w2 = if m2 != Miter::None { self.edges[adj2].w } else { 0 };
        draw_line_for_box_side(self.canvas, r, side, color, e.style, w1, w2);
        if clip {
            self.canvas.restore();
        }
    }

    /// `PaintOneBorderSide` по кривой: сторона вырезается многоугольником из рамки, уже обрезанной
    /// внешним и внутренним контурами.
    fn paint_curved_side(&self, r: &Round, side: usize, color: Color4f) {
        let (adj1, adj2) = adjacent(side);
        let miter = |adj: usize| if self.colors_match(side, adj) { Miter::Hard } else { Miter::Soft };
        self.canvas.save();
        self.clip_side_polygon(side, miter(adj1), miter(adj2));
        if !r.inner.renderable() {
            let (rect, radii) = adjusted_inner(&r.inner, side);
            if !rect.is_empty() {
                self.canvas.clip_rrect(sk::RRect::new_rect_radii(rect, &radii), ClipOp::Difference, true);
            }
        }
        let e = self.edges[side];
        match e.style {
            BorderStyle::Dotted | BorderStyle::Dashed => {
                let thickness = e.w.max(self.edges[adj1].w).max(self.edges[adj2].w);
                self.stroke_centerline(r, e, thickness, color);
            }
            BorderStyle::Double => self.fill_curved_double(r, color),
            BorderStyle::Solid | BorderStyle::None => {
                self.canvas.draw_rect(self.outer.sk(), &fill_paint(color, true));
            }
        }
        self.canvas.restore();
    }

    /// `DrawCurvedDashedDottedBoxSide`: штрихи и точки по замкнутой средней линии всей рамки.
    fn stroke_centerline(&self, r: &Round, e: Edge, thickness: i32, color: Color4f) {
        // Путь идёт по середине, лишнюю толщину штриха режут контуры; множитель — запас на
        // сглаживание их краёв (`kThicknessMultiplier`).
        const MULTIPLIER: f32 = 2.0 * 1.1;
        let center = r.inset(self.edges.map(|e| e.w / 2));
        let path = if center.rounded() {
            Path::rrect_with_start_index(center.sk(), sk::PathDirection::CW, 0)
        } else {
            Path::rect(center.rect.sk(), None)
        };
        let length = sk::PathMeasure::new(&path, false, None).length() as i32;
        let dotted = e.style == BorderStyle::Dotted;
        let width = e.w as f32;
        let mut stroke = fill_paint(color, true);
        stroke.set_style(PaintStyle::Stroke);
        stroke.set_stroke_width(if stroke_is_dashed(width, dotted) { thickness as f32 * MULTIPLIER } else { width });
        stroke.set_stroke_miter(4.0);
        setup_dash(&mut stroke, dotted, width, length as f32, true);
        self.canvas.draw_path(&path, &stroke);
    }

    /// `DrawCurvedDoubleBoxSide`: внутренняя полоса — внутри своего контура, внешняя — снаружи
    /// своего; остальное режут контуры рамки.
    fn fill_curved_double(&self, r: &Round, color: Color4f) {
        let paint = fill_paint(color, true);
        let outer_stripe = if r.clipped {
            // Контур раздвигается на пиксель, отступы полосы — тоже: радиусы на пиксель меньше.
            let (px, Rect { x, y, width, height }) = (1.0 / r.map.s, r.contour.rect);
            let rect = Rect::new(x - px, y - px, width + 2.0 * px, height + 2.0 * px);
            Contour { rect, ..r.contour }.snap_inset(r.map, self.stripes(1).map(|w| w + 1))
        } else {
            r.inset(self.stripes(1))
        };
        for (contour, op) in [(r.inset(self.stripes(2)), ClipOp::Intersect), (outer_stripe, ClipOp::Difference)] {
            self.canvas.save();
            self.canvas.clip_rrect(contour.sk(), op, true);
            self.canvas.draw_rect(self.outer.sk(), &paint);
            self.canvas.restore();
        }
    }

    /// `ClipBorderSidePolygon`: четырёхугольник стороны «внешние углы — внутренние углы»; при разных
    /// видах скоса — два клипа, каждый со своим сглаживанием, вытянутые вдоль скоса на
    /// `kExtensionLength`. Внутренняя вершина у скруглённого угла уходит вглубь, чтобы многоугольник
    /// вмещал половину дуги.
    ///
    /// Четыре ветки Blink по сторонам — повороты одной: счёт в координатах стороны, `x` — вдоль неё
    /// по часовой стрелке, `y` — вглубь бокса.
    fn clip_side_polygon(&self, side: usize, first: Miter, second: Miter) {
        const EXT: Point = Point::new(-0.1, 0.0);
        let turn = |x: f32, y: f32| match side {
            TOP => Point::new(x, y),
            RIGHT => Point::new(y, -x),
            BOTTOM => Point::new(-x, -y),
            _ => Point::new(-y, x),
        };
        let back = |p: Point| match side {
            TOP => p,
            RIGHT => Point::new(-p.y, p.x),
            BOTTOM => Point::new(-p.x, -p.y),
            _ => Point::new(p.y, -p.x),
        };
        let corners = |r: IRect| {
            let all = [(r.l, r.t), (r.r, r.t), (r.r, r.b), (r.l, r.b)].map(|(x, y)| turn(x as f32, y as f32));
            [0, 1, 2, 3].map(|i| all[(side + i) % 4])
        };
        let (outer, inner) = (corners(self.outer), corners(self.inner));
        // Соседние стороны заданы как «верх или лево, низ или право», обход — по часовой стрелке.
        let (first, second) = if side == BOTTOM || side == LEFT { (second, first) } else { (first, second) };
        let mut q = [outer[0], inner[0], inner[1], outer[1]];
        let mut depth = q[1].y;
        let mut pentagon = None;
        if let Some(r) = &self.round {
            // Порядок углов — как в Blink: сначала верхний левый, верхний правый или нижний левый.
            let order = if side == TOP || side == RIGHT { [0, 1] } else { [1, 0] };
            for i in order {
                let radius = r.inner.radii[(side + i) % 4];
                if radius == [0.0; 2] {
                    continue;
                }
                let [along, deep] = if side == TOP || side == BOTTOM { radius } else { [radius[1], radius[0]] };
                let (from, at) = if i == 0 { (q[0], 1) } else { (q[3], 2) };
                // Внутрь от угла вдоль стороны.
                let dir = if i == 0 { 1.0 } else { -1.0 };
                let mut meet = |a: Point, b: Point| {
                    if let Some(p) = intersection(from, q[at], a, b) {
                        q[at] = p;
                    }
                    q[at]
                };
                let corner = inner[i];
                let mut p = meet(corner + Point::new(dir * along, 0.0), corner + Point::new(0.0, deep));
                depth = depth.max(p.y);
                // Не дальше сторон внутреннего прямоугольника, сходящихся в противоположном углу.
                let opposite = inner[i + 2];
                if p.y > opposite.y {
                    p = meet(inner[3], inner[2]);
                }
                if (p.x - opposite.x) * dir > 0.0 {
                    meet(inner[1 - i], opposite);
                }
                let (deeper, shallow) = (q[at], q[3 - at]);
                if shallow.y < deeper.y && q[2].x > q[1].x {
                    pentagon = Some([q[0], q[1], Point::new(shallow.x, deeper.y), q[2], q[3]]);
                }
            }
        }
        let (b1, b2) = (Point::new(q[0].x, depth), Point::new(q[3].x, depth));
        let clip = |pts: &[Point], m: Miter| {
            let pts: Vec<Point> = pts.iter().map(|&p| back(p)).collect();
            self.canvas.clip_path(&Path::polygon(&pts, false, None, None), ClipOp::Intersect, m == Miter::Soft);
        };
        if first == second {
            match pentagon {
                Some(p) if self.round.as_ref().is_some_and(|r| !r.inner.renderable()) => clip(&p, first),
                _ => clip(&q, first),
            }
            return;
        }
        if first != Miter::None {
            let p1 = intersection(q[0], q[1], b1, b2).unwrap_or_default() + EXT;
            clip(&[q[0] + EXT, p1, b2, q[3]], first);
        }
        if second != Miter::None {
            let p2 = intersection(q[2], q[3], b1, b2).unwrap_or_default() - EXT;
            clip(&[q[0], b1, p2, q[3] - EXT], second);
        }
    }
}

/// Углы стороны по часовой стрелке (порядок [`Snapped::radii`]).
fn side_corners(side: usize) -> [usize; 2] {
    [side, (side + 1) % 4]
}

/// `GraphicsContext::FillDRRect`: рамка равной ширины с круглыми углами — штрих, прочая — область
/// между контурами.
fn fill_drrect(canvas: &Canvas, outer: &Snapped, inner: &Snapped, c: Color4f) {
    let mut p = fill_paint(c, true);
    let Some(w) = simple_drrect_width(outer, inner) else {
        canvas.draw_drrect(outer.sk(), inner.sk(), &p);
        return;
    };
    p.set_style(PaintStyle::Stroke);
    p.set_stroke_width(w);
    canvas.draw_rrect(outer.sk().with_inset((w / 2.0, w / 2.0)), &p);
}

/// `IsSimpleDRRect`: ширина штриха, если область между контурами рисуется им.
fn simple_drrect_width(outer: &Snapped, inner: &Snapped) -> Option<f32> {
    let (o, i) = (outer.rect, inner.rect);
    let w = i.l - o.l;
    if w == 0 || i.t - o.t != w || o.r - i.r != w || o.b - i.b != w {
        return None;
    }
    // `SK_ScalarNearlyZero`.
    let near = |a: f32, b: f32| (a - b).abs() <= 1.0 / 4096.0;
    let simple = |(o, i): (&[f32; 2], &[f32; 2])| {
        (*o == [0.0; 2] && *i == [0.0; 2])
            || (near(o[0], o[1]) && near(i[0], i[1]) && near(o[0], i[0] + w as f32))
    };
    outer.radii.iter().zip(&inner.radii).all(simple).then_some(w as f32)
}

/// `CalculateAdjustedInnerBorder`: внутренний контур, чьи радиусы не помещаются, расширяется от
/// стороны `side`, чтобы её дуги сохранили форму; остальные углы — прямые.
fn adjusted_inner(inner: &Snapped, side: usize) -> (sk::Rect, [sk::Vector; 4]) {
    let mut r = inner.rect.sk();
    let [a, b] = side_corners(side);
    let horizontal = side == TOP || side == BOTTOM;
    let axis = usize::from(!horizontal);
    let (ra, rb) = (inner.radii[a], inner.radii[b]);
    // Угол стороны у начала оси (левый или верхний).
    let start = if side == TOP || side == RIGHT { ra } else { rb };
    let overshoot = ra[axis] + rb[axis] - if horizontal { r.width() } else { r.height() };
    if overshoot > 0.1 {
        let back = start[axis] == 0.0;
        match (horizontal, back) {
            (true, false) => r.right += overshoot,
            (true, true) => r.left -= overshoot,
            (false, false) => r.bottom += overshoot,
            (false, true) => r.top -= overshoot,
        }
    }
    let deep = ra[1 - axis].max(rb[1 - axis]);
    match side {
        TOP => r.bottom = r.bottom.max(r.top + deep),
        BOTTOM => r.top = r.top.min(r.bottom - deep),
        LEFT => r.right = r.right.max(r.left + deep),
        _ => r.left = r.left.min(r.right - deep),
    }
    let radii = [0, 1, 2, 3].map(|i| {
        let [x, y] = if i == a || i == b { inner.radii[i] } else { [0.0; 2] };
        sk::Vector::new(x, y)
    });
    (r, radii)
}

/// `gfx::LineF::IntersectionWith`: пересечение прямых `p1p2` и `d1d2`; `None` для параллельных.
fn intersection(p1: Point, p2: Point, d1: Point, d2: Point) -> Option<Point> {
    let (u, v) = (p2 - p1, d2 - d1);
    let cross = u.cross(v);
    if cross == 0.0 {
        return None;
    }
    let t = (d1 - p1).cross(v) / cross;
    Some(p1 + u * t)
}

/// `DrawLineForBoxSide`.
fn draw_line_for_box_side(c: &Canvas, r: IRect, side: usize, color: Color4f, style: BorderStyle, a1: i32, a2: i32) {
    let horizontal = side == TOP || side == BOTTOM;
    let (thickness, length) = if horizontal { (r.b - r.t, r.r - r.l) } else { (r.r - r.l, r.b - r.t) };
    if length <= 0 || thickness <= 0 {
        return;
    }
    match effective_style(style, thickness) {
        BorderStyle::Dotted | BorderStyle::Dashed => draw_dashed_or_dotted(c, r, horizontal, color, thickness, style),
        BorderStyle::Double => draw_double(c, r, side, length, color, thickness, a1, a2),
        BorderStyle::Solid => draw_solid(c, r, side, color, a1, a2),
        BorderStyle::None => {}
    }
}

/// `DrawSolidBoxSide`: прямоугольник или четырёхугольник со скосами к соседним сторонам.
fn draw_solid(c: &Canvas, r: IRect, side: usize, color: Color4f, a1: i32, a2: i32) {
    if a1 == 0 && a2 == 0 {
        c.draw_rect(r.sk(), &fill_paint(color, true));
        return;
    }
    let (x1, y1, x2, y2) = (r.l, r.t, r.r, r.b);
    let p = |x: i32, y: i32| Point::new(x as f32, y as f32);
    let q = match side {
        TOP => [p(x1 + (-a1).max(0), y1), p(x1 + a1.max(0), y2), p(x2 - a2.max(0), y2), p(x2 - (-a2).max(0), y1)],
        BOTTOM => [p(x1 + a1.max(0), y1), p(x1 + (-a1).max(0), y2), p(x2 - (-a2).max(0), y2), p(x2 - a2.max(0), y1)],
        LEFT => [p(x1, y1 + (-a1).max(0)), p(x1, y2 - (-a2).max(0)), p(x2, y2 - a2.max(0)), p(x2, y1 + a1.max(0))],
        _ => [p(x1, y1 + a1.max(0)), p(x1, y2 - a2.max(0)), p(x2, y2 - (-a2).max(0)), p(x2, y1 + (-a1).max(0))],
    };
    c.draw_path(&Path::polygon(&q, false, None, None), &fill_paint(color, true));
}

/// `DrawDoubleBoxSide`.
#[allow(clippy::too_many_arguments)]
fn draw_double(c: &Canvas, r: IRect, side: usize, length: i32, color: Color4f, thickness: i32, a1: i32, a2: i32) {
    let third = (thickness + 1) / 3;
    let (x1, y1, x2, y2) = (r.l, r.t, r.r, r.b);
    if a1 == 0 && a2 == 0 {
        let p = fill_paint(color, true);
        let rect = |l: i32, t: i32, w: i32, h: i32| IRect { l, t, r: l + w, b: t + h }.sk();
        if side == TOP || side == BOTTOM {
            c.draw_rect(rect(x1, y1, length, third), &p);
            c.draw_rect(rect(x1, y2 - third, length, third), &p);
        } else {
            c.draw_rect(rect(x1, y1, third, length), &p);
            c.draw_rect(rect(x2 - third, y1, third, length), &p);
        }
        return;
    }
    let big_third = |a: i32| (if a > 0 { a + 1 } else { a - 1 }) / 3;
    let (b1, b2) = (big_third(a1), big_third(a2));
    let neg = |a: i32| ((-a * 2 + 1) / 3).max(0);
    let pos = |a: i32| ((a * 2 + 1) / 3).max(0);
    let solid = BorderStyle::Solid;
    let line = |l, t, rr, b| draw_line_for_box_side(c, IRect { l, t, r: rr, b }, side, color, solid, b1, b2);
    match side {
        TOP => {
            line(x1 + neg(a1), y1, x2 - neg(a2), y1 + third);
            line(x1 + pos(a1), y2 - third, x2 - pos(a2), y2);
        }
        LEFT => {
            line(x1, y1 + neg(a1), x1 + third, y2 - neg(a2));
            line(x2 - third, y1 + pos(a1), x2, y2 - pos(a2));
        }
        BOTTOM => {
            line(x1 + pos(a1), y1, x2 - pos(a2), y1 + third);
            line(x1 + neg(a1), y2 - third, x2 - neg(a2), y2);
        }
        _ => {
            line(x1, y1 + pos(a1), x1 + third, y2 - pos(a2));
            line(x2 - third, y1 + neg(a1), x2, y2 - neg(a2));
        }
    }
}

/// `DrawDashedOrDottedBoxSide` + `DrawLineWithStyle`.
fn draw_dashed_or_dotted(c: &Canvas, r: IRect, horizontal: bool, color: Color4f, thickness: i32, style: BorderStyle) {
    let (p1, p2) = if horizontal {
        let y = r.t + thickness / 2;
        ((r.l, y), (r.r, y))
    } else {
        let x = r.l + thickness / 2;
        ((x, r.t), (x, r.b))
    };
    let dotted = style == BorderStyle::Dotted;
    let width = thickness;
    let length = (p2.0 - p1.0) + (p2.1 - p1.1);
    let mut stroke = fill_paint(color, true);
    stroke.set_style(PaintStyle::Stroke);
    stroke.set_stroke_width(thickness as f32);
    stroke.set_stroke_miter(4.0);
    setup_dash(&mut stroke, dotted, thickness as f32, length as f32, false);

    let (mut p1, mut p2) = (Point::new(p1.0 as f32, p1.1 as f32), Point::new(p2.0 as f32, p2.1 as f32));
    if dotted {
        if stroke_is_dashed(width as f32, dotted) {
            enforce_dots_at_endpoints(c, &mut p1, &mut p2, length, width, color, !horizontal);
        } else if horizontal {
            p1.x += width as f32 / 2.0;
            p2.x -= width as f32 / 2.0;
        } else {
            p1.y += width as f32 / 2.0;
            p2.y -= width as f32 / 2.0;
        }
    }
    if width % 2 == 1 {
        if horizontal {
            p1.y += 0.5;
            p2.y += 0.5;
        } else {
            p1.x += 0.5;
            p2.x += 0.5;
        }
    }
    c.draw_line(p1, p2, &stroke);
}

/// `StyledStrokeData::StrokeIsDashed`.
fn stroke_is_dashed(width: f32, dotted: bool) -> bool {
    !dotted || width <= 3.0
}

/// `SelectBestDashGap`; у замкнутого пути промежутков столько же, сколько штрихов.
fn best_dash_gap(stroke_length: f32, dash_length: f32, gap_length: f32, closed: bool) -> f32 {
    let (available, fewer) = if closed { (stroke_length, 0.0) } else { (stroke_length + gap_length, 1.0) };
    let min_dashes = (available / (dash_length + gap_length)).floor();
    let max_dashes = min_dashes + 1.0;
    let min_gap = (stroke_length - min_dashes * dash_length) / (min_dashes - fewer);
    let max_gap = (stroke_length - max_dashes * dash_length) / (max_dashes - fewer);
    if max_gap <= 0.0 || (min_gap - gap_length).abs() < (max_gap - gap_length).abs() { min_gap } else { max_gap }
}

/// `DashEffectFromStrokeStyle` + `SetupPaintDashPathEffect`.
fn setup_dash(p: &mut Paint, dotted: bool, dash_width: f32, path_length: f32, closed: bool) {
    let intervals = if stroke_is_dashed(dash_width, dotted) {
        let (mut dash, mut gap) = (dash_width, dash_width);
        if !dotted {
            dash *= if dash_width >= 3.0 { 2.0 } else { 3.0 };
            gap *= if dash_width >= 3.0 { 1.0 } else { 2.0 };
        }
        let two_dashes = if closed { 2.0 * dash + gap + gap } else { 2.0 * dash + gap };
        if path_length <= dash * 2.0 {
            None
        } else if path_length <= two_dashes {
            let k = path_length / two_dashes;
            Some(([dash * k, gap * k], PaintCap::Butt))
        } else {
            let g = if dotted { gap } else { best_dash_gap(path_length, dash, gap, closed) };
            Some(([dash, g], PaintCap::Butt))
        }
    } else {
        let per_dot = dash_width * 2.0;
        if path_length < per_dot {
            Some(([0.0, per_dot], PaintCap::Round))
        } else {
            let gap = best_dash_gap(path_length, dash_width, dash_width, closed);
            Some(([0.0, gap + dash_width - 1.0e-2], PaintCap::Round))
        }
    };
    if let Some((iv, cap)) = intervals {
        p.set_path_effect(sk::dash_path_effect::new(&iv, 0.0));
        p.set_stroke_cap(cap);
    }
}

/// `EnforceDotsAtEndpoints`: целые точки на концах тонкой пунктирной линии.
fn enforce_dots_at_endpoints(c: &Canvas, p1: &mut Point, p2: &mut Point, len: i32, width: i32, color: Color4f, vertical: bool) {
    let (mod4, mod6) = (len % 4, len % 6);
    let (mut start, mut start_growth, mut start_offset) = (false, 0, 0);
    let (mut end, mut end_growth) = (false, 0);
    if (width == 1 && len % 2 == 0) || (width == 3 && mod6 == 0) {
        start = true;
        start_growth = 1;
        start_offset = 1;
    }
    if (width == 2 && (mod4 == 0 || mod4 == 1)) || (width == 3 && (mod6 == 1 || mod6 == 2)) {
        start = true;
        start_offset = -1;
    }
    if (width == 2 && mod4 == 0) || (width == 3 && mod6 == 1) {
        end = true;
    }
    if (width == 2 && mod4 == 3) || (width == 3 && (mod6 == 4 || mod6 == 5)) {
        start = true;
        start_offset = 1;
    }
    if width == 3 && mod6 == 5 {
        end = true;
    } else if width == 3 && mod6 == 0 {
        end = true;
        end_growth = 1;
    }
    // Флаги заливки по умолчанию (`cc::PaintFlags`): без сглаживания.
    let fill = fill_paint(color, false);
    let (w, half, rest) = (width as f32, (width / 2) as f32, (width - width / 2) as f32);
    if start {
        let g = start_growth as f32;
        let rect = if vertical {
            let r = sk::Rect::new(p1.x - half, p1.y, p1.x + rest, p1.y + w + g);
            p1.y += (2 * width + start_offset) as f32;
            r
        } else {
            let r = sk::Rect::new(p1.x, p1.y - half, p1.x + w + g, p1.y + rest);
            p1.x += (2 * width + start_offset) as f32;
            r
        };
        c.draw_rect(rect, &fill);
    }
    if end {
        let g = end_growth as f32;
        let rect = if vertical {
            let r = sk::Rect::new(p2.x - half, p2.y - w - g, p2.x + rest, p2.y);
            p2.y -= w + g + 1.0;
            r
        } else {
            let r = sk::Rect::new(p2.x - w - g, p2.y - half, p2.x, p2.y + rest);
            p2.x -= w + g + 1.0;
            r
        };
        c.draw_rect(rect, &fill);
    }
}
