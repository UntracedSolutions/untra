// Copyright 2012-2014 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78: cc/base/math_util.cc (MapClippedQuad3d :401,
// ComputeClippedCartesianPoint3dForEdge :155), components/viz/service/display/draw_polygon.cc,
// bsp_tree.{h,cc}, direct_renderer.cc:806-850 (отбор плоскостей).

//! Порядок плоскостей 3D-сцены по глубине: двоичное разбиение пространства, пересекающиеся
//! плоскости разрезаются.

use crate::RectF;

/// Плоскость сцены: прямоугольник в её координатах и матрица в координаты сцены.
pub(super) struct Plane {
    pub rect: RectF,
    pub matrix: [[f64; 4]; 4],
    /// Начало области поверхности листа (`content_rect`) в координатах листа; у слоя — нули.
    pub origin: (f32, f32),
}

/// Плоскость `plane` или, у разрезанной, её часть внутри многоугольника в координатах сцены.
#[derive(Debug, PartialEq)]
pub(super) struct Piece {
    pub plane: usize,
    pub part: Option<Box<[(f32, f32)]>>,
}

/// Толщина плоскости: точка не дальше считается лежащей на ней (`split_threshold`).
const THICKNESS: f32 = 0.05;
/// `HomogeneousCoordinate::kInfiniteCoordinate`.
const INFINITE: f32 = 1_000_000.0;
/// `kStationaryPointEpsilon`.
const STATIONARY: f32 = 0.00001;

/// Части плоскостей от дальней к ближней; лежащие в одной плоскости — в порядке `planes`.
/// Видимые с ребра и целиком позади наблюдателя пропущены.
pub(super) fn order(planes: &[Plane]) -> Vec<Piece> {
    enum Task {
        Sort(Vec<Polygon>),
        Draw(Polygon),
    }
    let all = planes.iter().enumerate();
    let mut stack = vec![Task::Sort(all.filter_map(|(i, p)| Polygon::new(i, p)).collect())];
    let mut out = Vec::with_capacity(planes.len());
    while let Some(task) = stack.pop() {
        let list = match task {
            Task::Sort(list) => list,
            Task::Draw(p) => {
                let part = p.split.then(|| visible_part(&planes[p.plane], &p.points));
                out.push(Piece { plane: p.plane, part });
                continue;
            }
        };
        let mut list = list.into_iter();
        let Some(node) = list.next() else { continue };
        let (mut front, mut back) = (Vec::new(), Vec::new());
        let (mut above, mut below) = (Vec::new(), Vec::new());
        for p in list {
            match node.divide(p) {
                Side::Above(p) => above.push(p),
                Side::Below(p) => below.push(p),
                Side::Front(p) => front.push(p),
                Side::Back(p) => back.push(p),
                Side::Both(f, b) => {
                    front.push(f);
                    back.push(b);
                }
            }
        }
        let (far, near) = if node.normal[2] > 0.0 { (back, front) } else { (front, back) };
        stack.push(Task::Sort(near));
        stack.extend(above.into_iter().rev().map(Task::Draw));
        stack.push(Task::Draw(node));
        stack.extend(below.into_iter().rev().map(Task::Draw));
        stack.push(Task::Sort(far));
    }
    out
}

/// Видимая часть разрезанной плоскости: по `points`, но сдвинутая в координатах плоскости на
/// `-origin` — отсечение viz вычитает начало `visible_rect` из точек, а содержимое не сдвигает
/// (`SoftwareRenderer::DoDrawQuad`, software_renderer.cc:401).
fn visible_part(plane: &Plane, points: &[Point]) -> Box<[(f32, f32)]> {
    let flat = |points: &[Point]| points.iter().map(|p| (p[0], p[1])).collect();
    if plane.origin == (0.0, 0.0) {
        return flat(points);
    }
    // Строки и столбцы x, y, w; у видимой плоскости матрица обратима.
    let m = [0, 1, 3].map(|r| [0, 1, 3].map(|c| plane.matrix[r][c]));
    let cofactor = |r: usize, c: usize| {
        let (r1, r2, c1, c2) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let local: Vec<(f32, f32)> = points
        .iter()
        .map(|p| {
            let [x, y, w] = [0, 1, 2].map(|c| {
                cofactor(0, c) * f64::from(p[0]) + cofactor(1, c) * f64::from(p[1]) + cofactor(2, c)
            });
            ((x / w) as f32 - plane.origin.0, (y / w) as f32 - plane.origin.1)
        })
        .collect();
    flat(&map_points(&plane.matrix, &local))
}

/// Область прямоугольника `r` под матрицей плоскости `m` (3×3 по строкам).
pub(super) fn map_plane(m: &[f64; 9], r: RectF) -> RectF {
    let row = |i: usize| [m[i], m[i + 1], 0.0, m[i + 2]];
    bounding(map_rect(&[row(0), row(3), [0.0; 4], row(6)], r).iter().map(|p| (p[0], p[1])))
}

/// Прямоугольник вокруг точек; без точек — пустой.
pub(super) fn bounding(points: impl Iterator<Item = (f32, f32)>) -> RectF {
    points
        .map(|(x, y)| [x, y, x, y])
        .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
        .map_or_else(RectF::default, |[x, y, r, b]| RectF { x, y, width: r - x, height: b - y })
}

type Point = [f32; 3];

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add(a: Point, b: Point) -> Point {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: Point, k: f32) -> Point {
    a.map(|v| v * k)
}

/// `gfx::DotProduct`: в `double`.
fn dot(a: Point, b: Point) -> f64 {
    (0..3).map(|i| f64::from(a[i]) * f64::from(b[i])).sum()
}

/// `gfx::CrossProduct`: в `double`.
fn cross(a: Point, b: Point) -> Point {
    let (a, b) = (a.map(f64::from), b.map(f64::from));
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
    .map(|v| v as f32)
}

fn length(a: Point) -> f32 {
    dot(a, a).sqrt() as f32
}

/// Выпуклый многоугольник плоскости в координатах сцены (`DrawPolygon`); место в порядке
/// отрисовки — сам номер `plane`.
struct Polygon {
    plane: usize,
    points: Vec<Point>,
    normal: Point,
    split: bool,
}

/// Место многоугольника относительно делящей плоскости; `Above` и `Below` — лежит на ней и
/// рисуется после или до неё.
enum Side {
    Above(Polygon),
    Below(Polygon),
    Front(Polygon),
    Back(Polygon),
    Both(Polygon, Polygon),
}

impl Polygon {
    /// `None` — у плоскости нет видимой площади (нормаль нулевая).
    fn new(plane: usize, p: &Plane) -> Option<Polygon> {
        let points = map_rect(&p.matrix, p.rect);
        // Направление нормали — образ оси z плоскости.
        let facing: Point = std::array::from_fn(|r| p.matrix[r][2] as f32);
        let normal = normal(&points, facing);
        (dot(normal, normal) > 0.0).then_some(Polygon { plane, points, normal, split: false })
    }

    /// `DrawPolygon::SplitPolygon`.
    fn divide(&self, p: Polygon) -> Side {
        let distance: Vec<f32> = p
            .points
            .iter()
            .map(|&v| {
                let d = dot(sub(v, self.points[0]), self.normal) as f32;
                if d.abs() > THICKNESS { d } else { 0.0 }
            })
            .collect();
        let (ahead, behind) = (distance.iter().any(|&d| d > 0.0), distance.iter().any(|&d| d < 0.0));
        match (ahead, behind) {
            (false, false) if p.plane >= self.plane => Side::Above(p),
            (false, false) => Side::Below(p),
            (true, false) => Side::Front(p),
            (false, true) => Side::Back(p),
            (true, true) => {
                let n = p.points.len();
                // Первая вершина стороны при обходе и точка перехода перед ней. У выпуклого
                // многоугольника вершины стороны идут подряд.
                let first = |inside: &dyn Fn(f32) -> bool| {
                    (0..n)
                        .find(|&i| inside(distance[i]) && !inside(distance[(i + n - 1) % n]))
                        .expect("вершины есть по обе стороны")
                };
                let entry = |i: usize| {
                    let from = (i + n - 1) % n;
                    let (a, b) = (distance[from], distance[i]);
                    let t = f64::from(a / (a - b));
                    let (from, to) = (p.points[from], p.points[i]);
                    let at = |k: usize| f64::from(from[k]) + f64::from(to[k] - from[k]) * t;
                    std::array::from_fn(|k| at(k) as f32)
                };
                let front = first(&|d| d > 0.0);
                let back = first(&|d| d < 0.0);
                let (into_front, into_back) = (entry(front), entry(back));
                let part = |from: usize, to: usize, enter: Point, leave: Point| {
                    let mut points = vec![enter];
                    let mut i = from;
                    while i != to {
                        points.push(p.points[i]);
                        i = (i + 1) % n;
                    }
                    if points.last() != Some(&leave) {
                        points.push(leave);
                    }
                    Polygon { plane: p.plane, points, normal: p.normal, split: true }
                };
                Side::Both(
                    part(front, back, into_front, into_back),
                    part(back, front, into_back, into_front),
                )
            }
        }
    }
}

/// `DrawPolygon::ConstructNormal`: единичная нормаль в сторону `facing`; у вырожденного — нулевая.
fn normal(points: &[Point], facing: Point) -> Point {
    let half = points.len() / 2;
    let mut n = [0.0; 3];
    for i in 1..points.len().saturating_sub(half) {
        n = add(n, cross(sub(points[i], points[0]), sub(points[i + half], points[0])));
    }
    let len = length(n);
    if len == 0.0 {
        return n;
    }
    scale(n, 1.0 / if dot(facing, n) < 0.0 { -len } else { len })
}

fn map_rect(m: &[[f64; 4]; 4], r: RectF) -> Vec<Point> {
    let (x2, y2) = (r.x + r.width, r.y + r.height);
    map_points(m, &[(r.x, r.y), (x2, r.y), (x2, y2), (r.x, y2)])
}

/// Выпуклый многоугольник под матрицей с отсечением позади наблюдателя, `w <= 0`
/// (`MathUtil::MapClippedQuad3d`): у прямоугольника до шести вершин.
fn map_points(m: &[[f64; 4]; 4], corners: &[(f32, f32)]) -> Vec<Point> {
    let corners: Vec<[f32; 4]> = corners
        .iter()
        .map(|&(x, y)| m.map(|r| (r[0] * f64::from(x) + r[1] * f64::from(y) + r[3]) as f32))
        .collect();
    let mut points: Vec<Point> = Vec::with_capacity(corners.len() + 2);
    let mut push = |p: Point| {
        if !points.last().is_some_and(|&l| nearly(l, p)) {
            points.push(p);
        }
    };
    for (i, &h) in corners.iter().enumerate() {
        let next = corners[(i + 1) % corners.len()];
        if h[3] > 0.0 {
            push([h[0] / h[3], h[1] / h[3], h[2] / h[3]]);
        }
        if (h[3] > 0.0) != (next[3] > 0.0) {
            push(clipped_edge(h, next));
        }
    }
    if points.len() > 2 && nearly(points[0], points[points.len() - 1]) {
        points.pop();
    }
    if points.iter().flatten().any(|v| v.abs() > INFINITE) {
        limit(&mut points);
    }
    points
}

/// `IsNearlyTheSame`.
fn nearly(a: Point, b: Point) -> bool {
    const EPSILON: f32 = 0.00001;
    (0..3).all(|i| (a[i] - b[i]).abs() < EPSILON * a[i].abs().max(b[i].abs()).max(EPSILON))
}

/// Точка ребра у самой границы `w = 0` (`ComputeClippedCartesianPoint3dForEdge`).
fn clipped_edge(a: [f32; 4], b: [f32; 4]) -> Point {
    let dw = a[3] - b[3];
    let t = a[3] / dw;
    let at = |i: usize, t: f32| (1.0 - t) * a[i] + t * b[i];
    let largest = (0..3).map(|i| at(i, t).abs()).fold(0.0, f32::max);
    let shift = largest / dw / INFINITE;
    let half = f32::EPSILON / 2.0;
    let t = if dw > 0.0 { (t - (shift + half)).max(0.0) } else { (t - (shift - half)).min(1.0) };
    std::array::from_fn(|i| {
        if (a[i] * b[3] / a[3] / b[i] - 1.0).abs() > STATIONARY {
            at(i, t) / at(3, t)
        } else {
            a[i] / a[3]
        }
    })
}

/// Возвращает вершины в пределы [`INFINITE`], не уводя их из плоскости.
fn limit(points: &mut [Point]) {
    let mut n = [0.0; 3];
    if let (true, Some(&last)) = (points.len() > 2, points.last()) {
        let around = sub(points[0], last);
        let mut prev = around;
        for w in points.windows(2) {
            let cur = sub(w[1], w[0]);
            n = add(n, cross(prev, cur));
            prev = cur;
        }
        n = add(n, cross(prev, around));
    }
    let len = length(n);
    let axis = len.is_normal().then(|| axis_crossing(scale(n, 1.0 / len), points[0])).flatten();
    let Some(mut z0) = axis else {
        for v in points.iter_mut().flatten() {
            *v = v.clamp(-INFINITE, INFINITE);
        }
        return;
    };
    let far = 0.75 * INFINITE;
    if z0.abs() > far {
        let dz = far.copysign(z0) - z0;
        for p in points.iter_mut() {
            p[2] += dz;
        }
        z0 += dz;
    }
    for p in points {
        let mut t = 1.0f32;
        for v in &p[..2] {
            if v.abs() > INFINITE {
                t = t.min(INFINITE / v.abs());
            }
        }
        if p[2].abs() > INFINITE {
            let from = z0.clamp(-INFINITE, INFINITE);
            t = t.min((INFINITE.copysign(p[2]) - from) / (p[2] - from));
        }
        if t != 1.0 {
            *p = [t * p[0], t * p[1], (1.0 - t) * z0 + t * p[2]];
        }
    }
}

/// `z` точки плоскости с единичной нормалью `n` через `p` на оси z; `None` — плоскость вдоль оси.
fn axis_crossing(n: Point, p: Point) -> Option<f32> {
    let nearest = scale(n, dot(n, p) as f32);
    if nearest[0] == 0.0 && nearest[1] == 0.0 {
        return Some(nearest[2]);
    }
    if nearest[2] == 0.0 {
        return None;
    }
    let v = cross(n, cross([0.0, 0.0, 1.0], n));
    let r = if v[0].abs() > v[1].abs() { nearest[0] / v[0] } else { nearest[1] / v[1] };
    Some(nearest[2] - v[2] * r)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: [[f64; 4]; 4] =
        [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

    fn square(matrix: [[f64; 4]; 4]) -> Plane {
        Plane { rect: RectF { x: -50.0, y: -50.0, width: 100.0, height: 100.0 }, matrix, origin: (0.0, 0.0) }
    }

    fn at_z(z: f64) -> Plane {
        let mut m = IDENTITY;
        m[2][3] = z;
        square(m)
    }

    fn turned(deg: f64) -> [[f64; 4]; 4] {
        let (s, c) = deg.to_radians().sin_cos();
        [[c, 0.0, s, 0.0], [0.0, 1.0, 0.0, 0.0], [-s, 0.0, c, 0.0], [0.0, 0.0, 0.0, 1.0]]
    }

    fn indices(planes: &[Plane]) -> Vec<usize> {
        order(planes).iter().map(|p| p.plane).collect()
    }

    fn area(p: &[(f32, f32)]) -> f32 {
        let n = p.len();
        let twice: f32 = (0..n).map(|i| p[i].0 * p[(i + 1) % n].1 - p[(i + 1) % n].0 * p[i].1).sum();
        twice.abs() / 2.0
    }

    #[test]
    fn far_planes_come_first() {
        assert_eq!(indices(&[at_z(10.0), at_z(-10.0), at_z(0.0)]), [1, 2, 0]);
        assert!(order(&[at_z(10.0), at_z(-10.0)]).iter().all(|p| p.part.is_none()));
    }

    #[test]
    fn coplanar_planes_keep_paint_order() {
        assert_eq!(indices(&[at_z(0.0), at_z(0.04), at_z(-0.04), at_z(0.0)]), [0, 1, 2, 3]);
        // Обратная сторона делящей плоскости порядка не меняет.
        assert_eq!(indices(&[square(turned(180.0)), at_z(0.0)]), [0, 1]);
        assert_eq!(indices(&[at_z(0.0), at_z(0.06), at_z(0.0)]), [0, 2, 1]);
    }

    #[test]
    fn flipped_divider_still_orders_by_depth() {
        let mut far = turned(180.0);
        far[2][3] = -20.0;
        assert_eq!(indices(&[square(far), at_z(0.0), at_z(-40.0)]), [2, 0, 1]);
    }

    /// Плоскость, повёрнутая вокруг y на 45°, делится плоскостью `z = 0` по оси: правая
    /// половина (`z < 0`) под ней, левая — над.
    #[test]
    fn crossing_plane_is_split_along_the_line() {
        let got = order(&[at_z(0.0), square(turned(45.0))]);
        assert_eq!(got.iter().map(|p| p.plane).collect::<Vec<_>>(), [1, 0, 1]);
        assert_eq!(got[1].part, None);
        let (under, over) = (got[0].part.as_deref().unwrap(), got[2].part.as_deref().unwrap());
        assert!(under.iter().all(|p| p.0 >= -0.001), "{under:?}");
        assert!(over.iter().all(|p| p.0 <= 0.001), "{over:?}");
        let half = 50.0 * std::f32::consts::FRAC_1_SQRT_2 * 100.0;
        assert!((area(under) - half).abs() < 0.1 && (area(over) - half).abs() < 0.1);
    }

    #[test]
    fn edge_on_plane_is_skipped() {
        let edge = [[0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        assert_eq!(indices(&[square(edge), at_z(0.0)]), [1]);
    }

    /// Часть разрезанной плоскости сдвинута на начало её поверхности (`draw_region -=
    /// visible_rect.OffsetFromOrigin()`, software_renderer.cc:401) — в осях самой плоскости; место в
    /// порядке и линия разреза прежние. Целую плоскость начало не сдвигает.
    #[test]
    fn split_part_moves_by_the_surface_origin() {
        let from = |origin: (f32, f32)| {
            let mut turned = square(turned(45.0));
            turned.origin = origin;
            order(&[at_z(0.0), turned])
        };
        let (plain, moved) = (from((0.0, 0.0)), from((-10.0, 4.0)));
        assert_eq!(moved.iter().map(|p| p.plane).collect::<Vec<_>>(), [1, 0, 1]);
        for (a, b) in plain.iter().zip(&moved) {
            let (Some(a), Some(b)) = (&a.part, &b.part) else { continue };
            assert_eq!(a.len(), b.len());
            for (a, b) in a.iter().zip(b) {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let x = 10.0 * std::f32::consts::FRAC_1_SQRT_2;
                assert!((dx - x).abs() < 0.001 && (dy + 4.0).abs() < 0.001, "{a:?} {b:?}");
            }
        }
        let mut far = at_z(-10.0);
        far.origin = (5.0, 5.0);
        assert!(order(&[at_z(0.0), far]).iter().all(|p| p.part.is_none()));
    }

    /// Куб с ребром 100 и `perspective: 400px`: три дальние грани раньше трёх ближних, разрезов нет.
    #[test]
    fn cube_faces_are_ordered_without_cuts() {
        let mul = |a: [[f64; 4]; 4], b: [[f64; 4]; 4]| -> [[f64; 4]; 4] {
            std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|k| a[r][k] * b[k][c]).sum()))
        };
        let tilt = |deg: f64| {
            let (s, c) = deg.to_radians().sin_cos();
            [[1.0, 0.0, 0.0, 0.0], [0.0, c, -s, 0.0], [0.0, s, c, 0.0], [0.0, 0.0, 0.0, 1.0]]
        };
        let mut out = IDENTITY;
        out[2][3] = 50.0;
        let mut perspective = IDENTITY;
        perspective[3][2] = -1.0 / 400.0;
        let view = mul(perspective, mul(tilt(-25.0), turned(30.0)));
        // Перёд, право, зад, лево, верх, низ.
        let faces = [turned(0.0), turned(90.0), turned(180.0), turned(-90.0), tilt(90.0), tilt(-90.0)]
            .map(|f| square(mul(view, mul(f, out))));
        let got = order(&faces);
        assert!(got.iter().all(|p| p.part.is_none()), "{got:?}");
        let visible = |i: usize| {
            let p = Polygon::new(i, &faces[i]).unwrap();
            let [a, b, c] = [p.points[0], p.points[1], p.points[2]];
            (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]) > 0.0
        };
        let seen: Vec<bool> = got.iter().map(|p| visible(p.plane)).collect();
        assert_eq!(seen, [false, false, false, true, true, true]);
    }

    #[test]
    fn plane_behind_the_viewer_is_clipped() {
        // w = 1 + x / 25: левая половина прямоугольника позади наблюдателя.
        let mut m = IDENTITY;
        m[3][0] = 1.0 / 25.0;
        let points = map_rect(&m, square(m).rect);
        assert_eq!(points.len(), 4);
        assert!(points.iter().flatten().all(|v| v.is_finite() && v.abs() <= INFINITE), "{points:?}");
        // Целиком позади — ничего.
        let mut behind = IDENTITY;
        behind[3][3] = -1.0;
        assert!(order(&[square(behind)]).is_empty());
    }

    /// Глубина рекурсии от числа плоскостей не зависит.
    #[test]
    fn many_parallel_planes_do_not_overflow() {
        let planes: Vec<Plane> = (0..3000).map(|i| at_z(f64::from(i))).collect();
        assert_eq!(indices(&planes), (0..3000).collect::<Vec<_>>());
    }
}
