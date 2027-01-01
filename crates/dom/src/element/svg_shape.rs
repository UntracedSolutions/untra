//! Рамка геометрической SVG-фигуры для `getBoundingClientRect`/`getClientRects` (Blink
//! `Element::ClientQuads`, element.cc:3434: для `SVGGraphicsElement` не корня и не
//! `foreignObject` — `LocalToAbsoluteQuad(ObjectBoundingBox())`, рамка фигуры без обводки).
//! Цепочка: свои `transform` фигуры и предков, `x`/`y` и `viewBox` вложенных `svg`, затем
//! `viewBox` внешнего `svg` (`LayoutSVGRoot::LocalToBorderBoxTransform`) и сдвиг на область
//! содержимого его бокса. Контур `path` не разбирается (рамки нет — прежний путь, нули).

use crate::node::Node;
use html5ever::ns;
use untra_js::{Gc, Scope};

/// Предел длины свойства геометрии: `x="1e999"` в Chrome 157 — 33554428.
const MAX_LENGTH: f64 = 33_554_428.0;

/// Аффинная матрица `[a b c d e f]` (SVG `matrix(a b c d e f)`).
#[derive(Clone, Copy)]
struct M([f64; 6]);

const ID: M = M([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

impl M {
    /// `self * o`: сначала `o`, затем `self`.
    fn mul(self, o: M) -> M {
        let (a, b) = (self.0, o.0);
        M([
            a[0] * b[0] + a[2] * b[1],
            a[1] * b[0] + a[3] * b[1],
            a[0] * b[2] + a[2] * b[3],
            a[1] * b[2] + a[3] * b[3],
            a[0] * b[4] + a[2] * b[5] + a[4],
            a[1] * b[4] + a[3] * b[5] + a[5],
        ])
    }
    fn translate(x: f64, y: f64) -> M {
        M([1.0, 0.0, 0.0, 1.0, x, y])
    }
    fn apply(self, x: f64, y: f64) -> (f64, f64) {
        let m = self.0;
        (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
    }
}

fn is_svg(n: Gc<'_, Node>) -> bool {
    n.qual_name().is_some_and(|q| q.ns == ns!(svg))
}

fn local(n: Gc<'_, Node>) -> String {
    n.qual_name().map_or_else(String::new, |q| q.local.to_string())
}

/// Разбор числа в начале `s`: значение и остаток.
fn number(s: &str) -> Option<(f64, &str)> {
    let b = s.as_bytes();
    let mut i = 0;
    if matches!(b.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let d0 = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i - d0;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let f0 = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        // Точка без цифр после неё — не число (`GenericParseNumber`).
        if i == f0 {
            return None;
        }
        digits += i - f0;
    }
    if digits == 0 {
        return None;
    }
    if i < b.len() && matches!(b[i], b'e' | b'E') {
        let mut j = i + 1;
        if j < b.len() && matches!(b[j], b'+' | b'-') {
            j += 1;
        }
        let e0 = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > e0 {
            i = j;
        }
    }
    s[..i].parse().ok().map(|v| (v, &s[i..]))
}

fn skip_sep(s: &str) -> &str {
    s.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',')
}

/// Список чисел (`points`, `viewBox`, аргументы преобразований): между числами не больше одной
/// запятой (`SVGPointList::Parse`); ошибка разбора и число вне `float` — `None`.
fn numbers(s: &str) -> Option<Vec<f64>> {
    let ws = |s| str::trim_start_matches(s, |c: char| c.is_ascii_whitespace());
    let mut out = Vec::new();
    let mut r = ws(s);
    while !r.is_empty() {
        let (v, rest) = number(r)?;
        if v.abs() > f64::from(f32::MAX) {
            return None;
        }
        out.push(v);
        r = ws(rest);
        if let Some(rest) = r.strip_prefix(',') {
            r = ws(rest);
        }
    }
    Some(out)
}

/// Атрибут `transform` (SVG 1.1 §7.6); ошибка разбора — единичная матрица.
fn transform(s: &str) -> M {
    let mut m = ID;
    let mut r = s.trim_start();
    while !r.is_empty() {
        let Some(open) = r.find('(') else { return ID };
        let Some(close) = r[open..].find(')') else { return ID };
        let name = r[..open].trim();
        let Some(a) = numbers(&r[open + 1..open + close]) else { return ID };
        let t = match (name, a.as_slice()) {
            ("matrix", &[a, b, c, d, e, f]) => M([a, b, c, d, e, f]),
            ("translate", &[x]) => M::translate(x, 0.0),
            ("translate", &[x, y]) => M::translate(x, y),
            ("scale", &[x]) => M([x, 0.0, 0.0, x, 0.0, 0.0]),
            ("scale", &[x, y]) => M([x, 0.0, 0.0, y, 0.0, 0.0]),
            ("rotate", &[g]) => rotate(g),
            ("rotate", &[g, cx, cy]) => M::translate(cx, cy).mul(rotate(g)).mul(M::translate(-cx, -cy)),
            ("skewX", &[g]) => M([1.0, 0.0, g.to_radians().tan(), 1.0, 0.0, 0.0]),
            ("skewY", &[g]) => M([1.0, g.to_radians().tan(), 0.0, 1.0, 0.0, 0.0]),
            _ => return ID,
        };
        m = m.mul(t);
        r = skip_sep(r[open + close + 1..].trim_start());
    }
    m
}

fn rotate(deg: f64) -> M {
    let (s, c) = deg.to_radians().sin_cos();
    M([c, s, -s, c, 0.0, 0.0])
}

struct Ctx<'a, 's, 'c> {
    cx: &'a mut Scope<'s, 'c>,
    /// Размер ближайшего видового окна (для `%`).
    vp: (f64, f64),
}

impl<'s> Ctx<'_, 's, '_> {
    fn attr(&mut self, n: Gc<'s, Node>, name: &str) -> Option<String> {
        n.attribute(self.cx, name)
    }

    /// SVG-длина: `None` — атрибута нет или он неверен. `%` — от `vp` по оси (`0` x, `1` y,
    /// иначе диагональ).
    fn length(&mut self, n: Gc<'s, Node>, name: &str, axis: u8) -> Option<f64> {
        let s = self.attr(n, name)?;
        let (v, unit) = number(s.trim())?;
        let (w, h) = self.vp;
        let k = match unit.trim() {
            "" | "px" => 1.0,
            "pt" => 4.0 / 3.0,
            "pc" => 16.0,
            "mm" => 96.0 / 25.4,
            "cm" => 96.0 / 2.54,
            "in" => 96.0,
            "q" | "Q" => 96.0 / 101.6,
            "%" => {
                let base = match axis {
                    0 => w,
                    1 => h,
                    _ => ((w * w + h * h) / 2.0).sqrt(),
                };
                base / 100.0
            }
            "em" | "ex" | "rem" | "ch" | "lh" => {
                let fs = crate::style::computed_style(self.cx, n)
                    .and_then(|s| s.value("font-size"))
                    .and_then(|v| v.trim_end_matches("px").parse::<f64>().ok())
                    .unwrap_or(16.0);
                match unit.trim() {
                    "ex" | "ch" => fs / 2.0,
                    _ => fs,
                }
            }
            _ => return None,
        };
        Some((v.clamp(-MAX_LENGTH, MAX_LENGTH) * k).clamp(-MAX_LENGTH, MAX_LENGTH))
    }

    fn len(&mut self, n: Gc<'s, Node>, name: &str, axis: u8) -> f64 {
        self.length(n, name, axis).unwrap_or(0.0)
    }

    /// Неотрицательная длина: отрицательную разбор CSS отвергает, как отсутствующую.
    fn size(&mut self, n: Gc<'s, Node>, name: &str, axis: u8) -> Option<f64> {
        self.length(n, name, axis).filter(|v| *v >= 0.0)
    }

    /// Рамка фигуры в её системе координат: `(x, y, w, h)`; `None` — фигура не строится.
    fn shape_box(&mut self, n: Gc<'s, Node>) -> Option<(f64, f64, f64, f64)> {
        match local(n).as_str() {
            "rect" => {
                let (x, y) = (self.len(n, "x", 0), self.len(n, "y", 1));
                Some((x, y, self.size(n, "width", 0).unwrap_or(0.0), self.size(n, "height", 1).unwrap_or(0.0)))
            }
            "circle" => {
                let (cx, cy, r) = (self.len(n, "cx", 0), self.len(n, "cy", 1), self.size(n, "r", 2).unwrap_or(0.0));
                Some((cx - r, cy - r, 2.0 * r, 2.0 * r))
            }
            "ellipse" => {
                let (cx, cy) = (self.len(n, "cx", 0), self.len(n, "cy", 1));
                // `auto` (и неверное значение) берёт второй радиус (`LayoutSVGEllipse::CalculateRadiiAndCenter`).
                let (rx, ry) = (self.size(n, "rx", 0), self.size(n, "ry", 1));
                let (rx, ry) = (rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0));
                Some((cx - rx, cy - ry, 2.0 * rx, 2.0 * ry))
            }
            "line" => {
                let (x1, y1) = (self.len(n, "x1", 0), self.len(n, "y1", 1));
                let (x2, y2) = (self.len(n, "x2", 0), self.len(n, "y2", 1));
                Some((x1.min(x2), y1.min(y2), (x2 - x1).abs(), (y2 - y1).abs()))
            }
            "polyline" | "polygon" => {
                // `SVGPointList::SetValueAsString`: ошибка разбора очищает список, непарное число
                // отбрасывается; рамка пустого контура — `(0, 0, 0, 0)`.
                let p = self.attr(n, "points").and_then(|s| numbers(&s)).unwrap_or_default();
                let Some((first, rest)) = p.as_chunks::<2>().0.split_first() else { return Some((0.0, 0.0, 0.0, 0.0)) };
                let (mut x0, mut y0, mut x1, mut y1) = (first[0], first[1], first[0], first[1]);
                for q in rest {
                    (x0, y0, x1, y1) = (x0.min(q[0]), y0.min(q[1]), x1.max(q[0]), y1.max(q[1]));
                }
                Some((x0, y0, x1 - x0, y1 - y0))
            }
            _ => None,
        }
    }

    /// `viewBox`: `(x, y, w, h)`; нулевой или отрицательный размер — как отсутствие.
    fn view_box(&mut self, n: Gc<'s, Node>) -> Option<[f64; 4]> {
        let v = numbers(&self.attr(n, "viewBox")?)?;
        let [x, y, w, h] = v[..] else { return None };
        (w > 0.0 && h > 0.0).then_some([x, y, w, h])
    }

    /// `ViewBoxToViewTransform` (SVG 1.1 §7.8) для `svg` `n` и области `(w, h)`.
    fn view_box_matrix(&mut self, n: Gc<'s, Node>, w: f64, h: f64) -> M {
        // `SVGFitToViewBox::ViewBoxToViewTransform`: пустая область просмотра — единичная матрица.
        if w <= 0.0 || h <= 0.0 {
            return ID;
        }
        let Some([vx, vy, vw, vh]) = self.view_box(n) else { return ID };
        let par = self.attr(n, "preserveAspectRatio").unwrap_or_default();
        let mut it = par.split_ascii_whitespace().peekable();
        if it.peek() == Some(&"defer") {
            it.next();
        }
        let align = it.next().unwrap_or("xMidYMid");
        let slice = it.next() == Some("slice");
        let (sx, sy) = (w / vw, h / vh);
        if align == "none" {
            return M([sx, 0.0, 0.0, sy, -vx * sx, -vy * sy]);
        }
        let s = if slice { sx.max(sy) } else { sx.min(sy) };
        let frac = |a: &str| match a {
            "Min" => 0.0,
            "Max" => 1.0,
            _ => 0.5,
        };
        let (ax, ay) = (align.get(1..4).map_or(0.5, frac), align.get(5..8).map_or(0.5, frac));
        M([s, 0.0, 0.0, s, (w - vw * s) * ax - vx * s, (h - vh * s) * ay - vy * s])
    }
}

/// Рамка `[x, y, w, h]` фигуры `el` в координатах окна; `None` — это не фигура внутри
/// внешнего `svg` с боксом (остаётся обычный путь); `Some(None)` — бокса нет (`IsNonRendered`).
pub(super) fn client_rect<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Option<[f64; 4]>> {
    if !is_svg(el) || !matches!(local(el).as_str(), "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon") {
        return None;
    }
    // Предки до внешнего svg (внешний — первый, чей родитель не SVG).
    let mut chain = vec![el];
    let mut cur = el;
    loop {
        let p = cur.parent(cx)?;
        if !p.is_element() || !is_svg(p) {
            return None;
        }
        chain.push(p);
        if !p.parent(cx).is_some_and(|q| q.is_element() && is_svg(q)) {
            break;
        }
        cur = p;
    }
    let outer = *chain.last()?;
    if local(outer) != "svg" {
        return None;
    }
    // Бокс фигуры есть только внутри контейнеров отрисовки: в `defs`, `symbol` и ресурсах
    // (`LayoutSVGHiddenContainer`, `SVGGraphicsElement::IsNonRendered`) и внутри прочих
    // элементов его нет.
    if chain[1..].iter().any(|n| !matches!(local(*n).as_str(), "svg" | "g" | "a" | "switch")) {
        return Some(None);
    }
    // `display: none` у фигуры или предка — бокса нет, нули. Презентационный атрибут `display` в
    // каскад не заведён (`hints`: у SVG только размеры корня), читается здесь; авторское правило,
    // перебивающее его, не учитывается.
    for n in &chain {
        let attr = n.attribute(cx, "display").is_some_and(|v| v.trim().eq_ignore_ascii_case("none"));
        if attr || crate::style::computed_style(cx, *n).and_then(|s| s.value("display")).as_deref() == Some("none") {
            return Some(None);
        }
    }
    // Бокс самого внешнего svg: рамка до преобразований, ширины рамок и поля (`client_size` у
    // корня .svg-документа — окно, здесь не годится). Без бокса — `display: none` у предка из HTML.
    let (model, origin) = crate::style::element_layout(cx, outer, |l, _, s, i| {
        let r = l.bounding_client_rect(s, i);
        (l.box_model(s, i), (r.offset.left.to_f64(), r.offset.top.to_f64()))
    })?;
    let Some(bm) = model else { return Some(None) };
    let (size, b, p) = (bm.border_box.size, bm.border, bm.padding);
    let (left, top) = (b.left.to_f64() + p.left.to_f64(), b.top.to_f64() + p.top.to_f64());
    let content = (
        (size.width.to_f64() - left - b.right.to_f64() - p.right.to_f64()).max(0.0),
        (size.height.to_f64() - top - b.bottom.to_f64() - p.bottom.to_f64()).max(0.0),
    );
    let mut c = Ctx { cx, vp: content };
    // Внешний svg: viewBox → область содержимого, затем сдвиг в окно.
    let mut m = M::translate(origin.0 + left, origin.1 + top).mul(c.view_box_matrix(outer, content.0, content.1));
    if let Some([_, _, w, h]) = c.view_box(outer) {
        c.vp = (w, h);
    }
    for &n in chain[1..chain.len() - 1].iter().rev() {
        if local(n) == "svg" {
            let (x, y) = (c.len(n, "x", 0), c.len(n, "y", 1));
            let w = c.length(n, "width", 0).unwrap_or(c.vp.0);
            let h = c.length(n, "height", 1).unwrap_or(c.vp.1);
            // Пустая область просмотра боксов не отменяет; матрица viewBox тогда единичная.
            let (w, h) = (w.max(0.0), h.max(0.0));
            // `LayoutSVGViewportContainer::UpdateLocalTransform`: `transform`, затем x/y и viewBox.
            if let Some(t) = c.attr(n, "transform") {
                m = m.mul(transform(&t));
            }
            m = m.mul(M::translate(x, y)).mul(c.view_box_matrix(n, w, h));
            c.vp = c.view_box(n).map_or((w, h), |v| (v[2], v[3]));
        } else if let Some(t) = c.attr(n, "transform") {
            m = m.mul(transform(&t));
        }
    }
    let Some((x, y, w, h)) = c.shape_box(el) else { return Some(None) };
    if let Some(t) = c.attr(el, "transform") {
        m = m.mul(transform(&t));
    }
    let pts = [m.apply(x, y), m.apply(x + w, y), m.apply(x, y + h), m.apply(x + w, y + h)];
    let (mut x0, mut y0, mut x1, mut y1) = (pts[0].0, pts[0].1, pts[0].0, pts[0].1);
    for p in &pts[1..] {
        (x0, y0, x1, y1) = (x0.min(p.0), y0.min(p.1), x1.max(p.0), y1.max(p.1));
    }
    let f = |v: f64| f64::from(v as f32);
    Some(Some([f(x0), f(y0), f(x1 - x0), f(y1 - y0)]))
}
