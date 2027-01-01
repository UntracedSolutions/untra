//! Разбор значений атрибутов SVG: числа, длины, списки, `transform`, `viewBox`,
//! `preserveAspectRatio`, данные пути. Грамматики — SVG 1.1 (8.3.9 «path data», 7.6 «transform»)
//! и SVG 2; разбор по образцу `SkSVGAttributeParser` (modules/svg/src/SkSVGAttributeParser.cpp).

use skia_safe as sk;
use sk::{Matrix, Path, PathBuilder, PathDirection, path_builder::ArcSize};

/// Единица длины SVG (`SkSVGLength::Unit`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Unit {
    Number,
    Percent,
    Em,
    Ex,
    Px,
    Cm,
    Mm,
    In,
    Pt,
    Pc,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Length {
    pub(crate) value: f32,
    pub(crate) unit: Unit,
}

impl Length {
    pub(crate) const fn px(value: f32) -> Length {
        Length { value, unit: Unit::Number }
    }
    pub(crate) const fn percent(value: f32) -> Length {
        Length { value, unit: Unit::Percent }
    }
}

/// Ось, от которой берутся проценты (`SkSVGLengthContext::LengthType`).
#[derive(Clone, Copy)]
pub(crate) enum Axis {
    X,
    Y,
    Other,
}

/// Перевод длины в пиксели пользовательской системы (`SkSVGLengthContext::resolve`): проценты —
/// от области просмотра, по диагонали — `sqrt((w² + h²) / 2)`; абсолютные единицы — по CSS
/// (96 px на дюйм), `em`/`ex` — от шрифта по умолчанию 16 px.
pub(crate) fn resolve(l: Length, axis: Axis, viewport: (f32, f32)) -> f32 {
    let v = l.value;
    match l.unit {
        Unit::Number | Unit::Px => v,
        Unit::Percent => {
            let base = match axis {
                Axis::X => viewport.0,
                Axis::Y => viewport.1,
                Axis::Other => ((viewport.0 * viewport.0 + viewport.1 * viewport.1) / 2.0).sqrt(),
            };
            v * base / 100.0
        }
        Unit::Em => v * 16.0,
        Unit::Ex => v * 8.0,
        Unit::Cm => v * 96.0 / 2.54,
        Unit::Mm => v * 96.0 / 25.4,
        Unit::In => v * 96.0,
        Unit::Pt => v * 96.0 / 72.0,
        Unit::Pc => v * 16.0,
    }
}

/// Разборщик с позицией: пробелы SVG — `#x20 #x9 #xD #xA`.
pub(crate) struct Scan<'a> {
    s: &'a [u8],
    pub(crate) i: usize,
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'\x0c')
}

impl<'a> Scan<'a> {
    pub(crate) fn new(s: &'a str) -> Scan<'a> {
        Scan { s: s.as_bytes(), i: 0 }
    }
    pub(crate) fn ws(&mut self) {
        while self.i < self.s.len() && is_ws(self.s[self.i]) {
            self.i += 1;
        }
    }
    /// Пробелы, не больше одной запятой, пробелы.
    pub(crate) fn sep(&mut self) {
        self.ws();
        if self.peek() == Some(b',') {
            self.i += 1;
            self.ws();
        }
    }
    pub(crate) fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    pub(crate) fn done(&self) -> bool {
        self.i >= self.s.len()
    }
    pub(crate) fn eat(&mut self, b: u8) -> bool {
        if self.peek() == Some(b) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn eat_word(&mut self, w: &str) -> bool {
        if self.s[self.i..].starts_with(w.as_bytes()) {
            self.i += w.len();
            true
        } else {
            false
        }
    }
    /// Число SVG: `[+-]? (digits ("." digits?)? | "." digits) ([eE] [+-]? digits)?`.
    pub(crate) fn number(&mut self) -> Option<f32> {
        let start = self.i;
        let s = self.s;
        let mut i = self.i;
        if matches!(s.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let int = i;
        while s.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        let mut digits = i > int;
        if s.get(i) == Some(&b'.') && s.get(i + 1).is_some_and(u8::is_ascii_digit) {
            i += 1;
            while s.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            digits = true;
        }
        if !digits {
            self.i = start;
            return None;
        }
        if matches!(s.get(i), Some(b'e' | b'E')) {
            let mut j = i + 1;
            if matches!(s.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            if s.get(j).is_some_and(u8::is_ascii_digit) {
                while s.get(j).is_some_and(u8::is_ascii_digit) {
                    j += 1;
                }
                i = j;
            }
        }
        let v: f64 = std::str::from_utf8(&s[start..i]).ok()?.parse().ok()?;
        self.i = i;
        let v = v as f32;
        v.is_finite().then_some(v)
    }
    /// Флаг дуги: ровно `0` или `1`, без разделителей после.
    fn flag(&mut self) -> Option<bool> {
        match self.peek() {
            Some(b'0') => {
                self.i += 1;
                Some(false)
            }
            Some(b'1') => {
                self.i += 1;
                Some(true)
            }
            _ => None,
        }
    }
    fn length(&mut self) -> Option<Length> {
        let value = self.number()?;
        let units: [(&str, Unit); 9] = [
            ("%", Unit::Percent),
            ("em", Unit::Em),
            ("ex", Unit::Ex),
            ("px", Unit::Px),
            ("cm", Unit::Cm),
            ("mm", Unit::Mm),
            ("in", Unit::In),
            ("pt", Unit::Pt),
            ("pc", Unit::Pc),
        ];
        let unit = units.iter().find(|(w, _)| self.eat_word(w)).map_or(Unit::Number, |&(_, u)| u);
        Some(Length { value, unit })
    }
}

/// Число целиком (пробелы по краям допустимы).
pub(crate) fn number(s: &str) -> Option<f32> {
    let mut p = Scan::new(s);
    p.ws();
    let v = p.number()?;
    p.ws();
    p.done().then_some(v)
}

/// Длина целиком.
pub(crate) fn length(s: &str) -> Option<Length> {
    let mut p = Scan::new(s);
    p.ws();
    let v = p.length()?;
    p.ws();
    p.done().then_some(v)
}

/// Непрозрачность: число или процент, зажатое в `0..=1`.
pub(crate) fn opacity(s: &str) -> Option<f32> {
    let l = length(s)?;
    let v = match l.unit {
        Unit::Number => l.value,
        Unit::Percent => l.value / 100.0,
        _ => return None,
    };
    Some(v.clamp(0.0, 1.0))
}

/// Список длин через пробелы и/или запятые.
pub(crate) fn length_list(s: &str) -> Option<Vec<Length>> {
    let mut p = Scan::new(s);
    let mut out = Vec::new();
    p.ws();
    while !p.done() {
        out.push(p.length()?);
        p.sep();
    }
    Some(out)
}

/// Список чисел (`points`, `viewBox`): при ошибке — разобранное до неё (SVG 1.1, 9.7.1).
pub(crate) fn number_list(s: &str) -> Vec<f32> {
    let mut p = Scan::new(s);
    let mut out = Vec::new();
    p.ws();
    while !p.done() {
        let Some(v) = p.number() else { break };
        out.push(v);
        p.sep();
    }
    out
}

/// `viewBox`: четыре числа; ширина или высота меньше нуля — ошибка (атрибут не действует).
pub(crate) fn view_box(s: &str) -> Option<sk::Rect> {
    let mut p = Scan::new(s);
    p.ws();
    let mut v = [0.0f32; 4];
    for (k, slot) in v.iter_mut().enumerate() {
        if k > 0 {
            p.sep();
        }
        *slot = p.number()?;
    }
    p.ws();
    if !p.done() || v[2] < 0.0 || v[3] < 0.0 {
        return None;
    }
    Some(sk::Rect::from_xywh(v[0], v[1], v[2], v[3]))
}

/// `preserveAspectRatio`: выравнивание по осям (0, ½, 1) или `None` для `none`; `slice`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Aspect {
    pub(crate) align: Option<(f32, f32)>,
    pub(crate) slice: bool,
}

impl Default for Aspect {
    fn default() -> Aspect {
        Aspect { align: Some((0.5, 0.5)), slice: false }
    }
}

pub(crate) fn aspect(s: &str) -> Option<Aspect> {
    let mut words = s.split(|c: char| c.is_ascii_whitespace()).filter(|w| !w.is_empty());
    let mut w = words.next()?;
    if w == "defer" {
        w = words.next()?;
    }
    let align = if w == "none" {
        None
    } else {
        let b = w.as_bytes();
        if b.len() != 8 || &b[0..1] != b"x" || &b[4..5] != b"Y" {
            return None;
        }
        let pos = |t: &[u8]| match t {
            b"Min" => Some(0.0),
            b"Mid" => Some(0.5),
            b"Max" => Some(1.0),
            _ => None,
        };
        Some((pos(&b[1..4])?, pos(&b[5..8])?))
    };
    let slice = match words.next() {
        None | Some("meet") => false,
        Some("slice") => true,
        Some(_) => return None,
    };
    words.next().is_none().then_some(Aspect { align, slice })
}

/// Матрица области просмотра (`SkSVGSVG::ComputeViewboxMatrix`, SVG 2 «viewBox»):
/// `viewBox` переводится в `viewport` с учётом выравнивания и `meet`/`slice`.
pub(crate) fn viewbox_matrix(vb: sk::Rect, viewport: sk::Rect, a: Aspect) -> Matrix {
    if vb.width() <= 0.0 || vb.height() <= 0.0 {
        return Matrix::scale((0.0, 0.0));
    }
    let (mut sx, mut sy) = (viewport.width() / vb.width(), viewport.height() / vb.height());
    let (ax, ay) = match a.align {
        None => (0.0, 0.0),
        Some(al) => {
            let s = if a.slice { sx.max(sy) } else { sx.min(sy) };
            sx = s;
            sy = s;
            al
        }
    };
    let tx = -vb.left * sx + (viewport.width() - vb.width() * sx) * ax;
    let ty = -vb.top * sy + (viewport.height() - vb.height() * sy) * ay;
    let mut m = Matrix::translate((viewport.left + tx, viewport.top + ty));
    m.pre_scale((sx, sy), None);
    m
}

/// Список преобразований `transform` (SVG 1.1, 7.6): ошибка в любом месте — `None`
/// (атрибут не действует).
pub(crate) fn transform(s: &str) -> Option<Matrix> {
    let mut p = Scan::new(s);
    let mut m = Matrix::new_identity();
    p.ws();
    while !p.done() {
        let names: [&str; 6] = ["matrix", "translate", "scale", "rotate", "skewX", "skewY"];
        let k = names.iter().position(|n| p.eat_word(n))?;
        p.ws();
        if !p.eat(b'(') {
            return None;
        }
        p.ws();
        let mut args = Vec::with_capacity(6);
        while let Some(v) = p.number() {
            args.push(v);
            p.sep();
        }
        if !p.eat(b')') {
            return None;
        }
        let t = match (k, args.as_slice()) {
            (0, &[a, b, c, d, e, f]) => Matrix::new_all(a, c, e, b, d, f, 0.0, 0.0, 1.0),
            (1, &[x]) => Matrix::translate((x, 0.0)),
            (1, &[x, y]) => Matrix::translate((x, y)),
            (2, &[x]) => Matrix::scale((x, x)),
            (2, &[x, y]) => Matrix::scale((x, y)),
            (3, &[a]) => Matrix::rotate_deg(a),
            (3, &[a, x, y]) => Matrix::rotate_deg_pivot(a, (x, y)),
            (4, &[a]) => Matrix::skew((a.to_radians().tan(), 0.0)),
            (5, &[a]) => Matrix::skew((0.0, a.to_radians().tan())),
            _ => return None,
        };
        m.pre_concat(&t);
        p.sep();
    }
    Some(m)
}

/// Данные пути `d` (SVG 2, 9.3.9): при ошибке путь рисуется до последнего целого сегмента
/// («error handling in path data»). Дуги — `SkPathBuilder::arcTo` по SVG (F.6), с нулевым
/// радиусом — отрезок.
pub(crate) fn path_data(s: &str) -> Path {
    let mut b = PathBuilder::new();
    let mut p = Scan::new(s);
    let (mut cur, mut start) = ((0.0f32, 0.0f32), (0.0f32, 0.0f32));
    // Последняя контрольная точка кубической (`S`) или квадратичной (`T`) кривой.
    let mut last_c: Option<(f32, f32)> = None;
    let mut last_q: Option<(f32, f32)> = None;
    let mut cmd: Option<u8> = None;
    let mut first = true;
    p.ws();
    loop {
        if p.done() {
            break;
        }
        let c = match p.peek() {
            Some(c) if c.is_ascii_alphabetic() => {
                p.i += 1;
                p.ws();
                c
            }
            _ => match cmd {
                // Неявный повтор: после `M`/`m` — `L`/`l`; после `Z` — ошибка.
                Some(b'M') => b'L',
                Some(b'm') => b'l',
                Some(c) if !matches!(c, b'Z' | b'z') => c,
                _ => break,
            },
        };
        if first && !matches!(c, b'M' | b'm') {
            break;
        }
        first = false;
        let rel = c.is_ascii_lowercase();
        let (ox, oy) = if rel { cur } else { (0.0, 0.0) };
        let nums = |p: &mut Scan<'_>, n: usize| -> Option<Vec<f32>> {
            let mut v = Vec::with_capacity(n);
            for k in 0..n {
                if k > 0 {
                    p.sep();
                }
                v.push(p.number()?);
            }
            Some(v)
        };
        let (mut nc, mut nq) = (None, None);
        match c.to_ascii_uppercase() {
            b'M' => {
                let Some(v) = nums(&mut p, 2) else { break };
                cur = (ox + v[0], oy + v[1]);
                start = cur;
                b.move_to(cur);
            }
            b'L' => {
                let Some(v) = nums(&mut p, 2) else { break };
                cur = (ox + v[0], oy + v[1]);
                b.line_to(cur);
            }
            b'H' => {
                let Some(v) = nums(&mut p, 1) else { break };
                cur.0 = ox + v[0];
                b.line_to(cur);
            }
            b'V' => {
                let Some(v) = nums(&mut p, 1) else { break };
                cur.1 = oy + v[0];
                b.line_to(cur);
            }
            b'C' => {
                let Some(v) = nums(&mut p, 6) else { break };
                let (c1, c2) = ((ox + v[0], oy + v[1]), (ox + v[2], oy + v[3]));
                cur = (ox + v[4], oy + v[5]);
                b.cubic_to(c1, c2, cur);
                nc = Some(c2);
            }
            b'S' => {
                let Some(v) = nums(&mut p, 4) else { break };
                let c1 = last_c.map_or(cur, |l| (2.0 * cur.0 - l.0, 2.0 * cur.1 - l.1));
                let c2 = (ox + v[0], oy + v[1]);
                cur = (ox + v[2], oy + v[3]);
                b.cubic_to(c1, c2, cur);
                nc = Some(c2);
            }
            b'Q' => {
                let Some(v) = nums(&mut p, 4) else { break };
                let c1 = (ox + v[0], oy + v[1]);
                cur = (ox + v[2], oy + v[3]);
                b.quad_to(c1, cur);
                nq = Some(c1);
            }
            b'T' => {
                let Some(v) = nums(&mut p, 2) else { break };
                let c1 = last_q.map_or(cur, |l| (2.0 * cur.0 - l.0, 2.0 * cur.1 - l.1));
                cur = (ox + v[0], oy + v[1]);
                b.quad_to(c1, cur);
                nq = Some(c1);
            }
            b'A' => {
                let arc = (|| {
                    let r = nums(&mut p, 3)?;
                    p.sep();
                    let large = p.flag()?;
                    p.sep();
                    let sweep = p.flag()?;
                    p.sep();
                    let e = nums(&mut p, 2)?;
                    Some((r, large, sweep, e))
                })();
                let Some((r, large, sweep, e)) = arc else { break };
                let end = (ox + e[0], oy + e[1]);
                let size = if large { ArcSize::Large } else { ArcSize::Small };
                let dir = if sweep { PathDirection::CW } else { PathDirection::CCW };
                b.arc_to_radius((r[0].abs(), r[1].abs()), r[2], size, dir, end);
                cur = end;
            }
            b'Z' => {
                b.close();
                cur = start;
            }
            _ => break,
        }
        last_c = nc;
        last_q = nq;
        cmd = Some(c);
        p.sep();
    }
    b.detach()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_lengths() {
        assert_eq!(number(" 1.5e1 "), Some(15.0));
        assert_eq!(number("1."), None);
        assert_eq!(length("50%"), Some(Length::percent(50.0)));
        assert_eq!(resolve(length("1in").unwrap(), Axis::X, (0.0, 0.0)), 96.0);
        assert_eq!(number_list("1,2 3-4.5.5"), vec![1.0, 2.0, 3.0, -4.5, 0.5]);
    }

    #[test]
    fn path_compact_syntax_and_error_prefix() {
        let p = path_data("M4 4h188v188h-188z");
        assert_eq!(p.bounds(), &sk::Rect::from_ltrb(4.0, 4.0, 192.0, 192.0));
        // Флаги дуги без разделителей; ошибка после первого сегмента оставляет его.
        let a = path_data("M0 0a5 5 0 1010 0");
        assert!(a.count_points() > 1);
        let e = path_data("M0 0L10 10L#");
        assert_eq!(e.count_points(), 2);
        assert_eq!(path_data("L10 10").count_points(), 0);
    }

    #[test]
    fn transform_list() {
        let m = transform("translate(10,20) scale(2)").unwrap();
        assert_eq!(m.map_point((1.0, 1.0)), sk::Point::new(12.0, 22.0));
        assert!(transform("translate(10,").is_none());
    }

    #[test]
    fn aspect_matrix() {
        let m = viewbox_matrix(sk::Rect::from_xywh(4.0, 4.0, 188.0, 188.0), sk::Rect::from_wh(18.0, 18.0), Aspect::default());
        let p = m.map_point((192.0, 192.0));
        assert!((p.x - 18.0).abs() < 1e-4 && (p.y - 18.0).abs() < 1e-4);
        assert_eq!(aspect("xMinYMax slice"), Some(Aspect { align: Some((0.0, 1.0)), slice: true }));
    }
}
