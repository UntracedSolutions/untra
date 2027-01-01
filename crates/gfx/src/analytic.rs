// Copyright 2024 Google LLC (AnalyticBlurMask.cpp, CircularArcRenderStep.cpp)
// Copyright 2023 Google LLC (CoverageMaskRenderStep.cpp)
// Copyright 2022 Google LLC (AnalyticRRectRenderStep.cpp)
// Copyright 2021 Google LLC (Shape.h, Transform.cpp)
// Copyright (c) 2011 Google Inc. All rights reserved. (LICENSE Skia; sksl_graphite_vert.sksl, sksl_graphite_frag.sksl)
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//     * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//     * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//     * Neither the name of Google Inc. nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено из Skia fef60e46: src/gpu/graphite/geom (Shape.h, AnalyticBlurMask.cpp), src/sksl/sksl_graphite_vert.sksl,
// src/gpu/graphite/render (AnalyticRRectRenderStep.cpp, CoverageMaskRenderStep.cpp);
// Skia m157 (skia-bindings 0.157.0): src/gpu/graphite/render/CircularArcRenderStep.cpp,
// src/gpu/graphite/geom/Transform.cpp, circular_arc_* в src/sksl/sksl_graphite_{vert,frag}.sksl.

//! Заливка [r]rect и овала растром Graphite: `AnalyticRRectRenderStep` (src/gpu/graphite/render/
//! AnalyticRRectRenderStep.cpp) — экземпляр из 4×9 вершин, полоса из 69 индексов, вершинный
//! шейдер `analytic_rrect_vertex_fn` (src/sksl/sksl_graphite_vert.sksl) и покрытие
//! `analytic_rrect_coverage_fn` (src/sksl/sksl_graphite_frag.sksl) во float32. Треугольники
//! растеризуются по правилам D3D11: вершины с точностью 1/256 пикселя, выборка в центре пикселя,
//! правило «верх-лево»; варьинги интерполируются линейно (аффинная матрица, w = 1). Пути Skia —
//! от корня `skia/` в `skia-bindings` 0.157.

/// `kRoundScale` = sqrt(2) - 1.
const ROUND_SCALE: f32 = 0.414_213_57;
/// `kMiterScale`.
const MITER_SCALE: f32 = 1.0;
/// `kHR2` = 0.5 * sqrt(2).
const HR2: f32 = 0.5 * std::f32::consts::SQRT_2;
/// Точность вершин растеризатора D3D11: 8 бит дробной части.
const SUBPIXEL: f64 = 256.0;

/// Вершина шаблона угла `get_per_corner_vertex_attrs`: позиция, нормаль, `normalScale`, `centerWeight`.
const CORNER: [([f32; 2], [f32; 2], f32, f32); 9] = [
    ([1.0, 0.0], [1.0, 0.0], 1.0, 0.0),
    ([1.0, 0.0], [HR2, HR2], 1.0, 0.0),
    ([0.0, 1.0], [HR2, HR2], 1.0, 0.0),
    ([0.0, 1.0], [0.0, 1.0], 1.0, 0.0),
    ([1.0, 0.0], [HR2, HR2], 0.0, 0.0),
    ([0.0, 1.0], [HR2, HR2], 0.0, 0.0),
    ([1.0, 0.0], [1.0, 0.0], -1.0, 0.0),
    ([0.0, 1.0], [0.0, 1.0], -1.0, 0.0),
    ([1.0, 0.0], [1.0, 0.0], -1.0, 1.0),
];

/// `write_index_buffer`: полоса треугольников.
const INDICES: [usize; 69] = {
    const TL: usize = 0;
    const TR: usize = 9;
    const BR: usize = 18;
    const BL: usize = 27;
    [
        TL, TL + 4, TL + 1, TL + 5, TL + 2, TL + 3, TL + 5, //
        TR, TR + 4, TR + 1, TR + 5, TR + 2, TR + 3, TR + 5, //
        BR, BR + 4, BR + 1, BR + 5, BR + 2, BR + 3, BR + 5, //
        BL, BL + 4, BL + 1, BL + 5, BL + 2, BL + 3, BL + 5, //
        TL, TL + 4, //
        TL + 4, TL + 6, TL + 5, TL + 7, //
        TR + 4, TR + 6, TR + 5, TR + 7, //
        BR + 4, BR + 6, BR + 5, BR + 7, //
        BL + 4, BL + 6, BL + 5, BL + 7, //
        TL + 4, TL + 6, //
        TL + 6, TL + 8, TL + 7, TL + 7, TR + 8, //
        TR + 6, TR + 8, TR + 7, TR + 7, BR + 8, //
        BR + 6, BR + 8, BR + 7, BR + 7, BL + 8, //
        BL + 6, BL + 8, BL + 7, BL + 7, TL + 8, //
        TL + 6,
    ]
};

/// Залитый скруглённый прямоугольник `SkRRect`: границы и радиусы углов (TL, TR, BR, BL).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RRect {
    pub ltrb: [f32; 4],
    pub xr: [f32; 4],
    pub yr: [f32; 4],
}

impl RRect {
    /// `SkRRect::MakeOval`.
    pub(crate) fn oval(l: f32, t: f32, r: f32, b: f32) -> RRect {
        let (rx, ry) = ((r - l) * 0.5, (b - t) * 0.5);
        RRect { ltrb: [l, t, r, b], xr: [rx; 4], yr: [ry; 4] }
    }
}

/// Аффинная матрица в порядке `SkMatrix`: sx, kx, tx, ky, sy, ty.
pub(crate) type Affine = [f32; 6];

/// Выход вершинного шейдера: позиция устройства и интерполируемые варьинги.
#[derive(Clone, Copy)]
struct Vert {
    p: [f32; 2],
    ed: [f32; 4],
    ppc: [f32; 2],
}

/// Данные экземпляра (`writeVertices`, ветки заливки rrect и прямоугольника).
struct Instance {
    /// Прямоугольник: `writeVertices` пишет его четырёхугольником со сглаживанием всех рёбер
    /// (AnalyticRRectRenderStep.cpp:613-620), шейдеры идут по ветке `deviceSpaceDistances`.
    quad: bool,
    xs: [f32; 4],
    ys: [f32; 4],
    xr: [f32; 4],
    yr: [f32; 4],
    /// center.xy, centerWeight, localAARadius
    center: [f32; 4],
    m: Affine,
    /// Первые два столбца обратной матрицы — якобиан `float2x2(jacobian)` по столбцам.
    j: [[f32; 2]; 2],
}

fn normalize(v: [f32; 2]) -> [f32; 2] {
    let k = 1.0 / (v[0] * v[0] + v[1] * v[1]).sqrt();
    [v[0] * k, v[1] * k]
}

/// `v * J` (строка на матрицу по столбцам).
fn row_mul(v: [f32; 2], j: &[[f32; 2]; 2]) -> [f32; 2] {
    [v[0] * j[0][0] + v[1] * j[0][1], v[0] * j[1][0] + v[1] * j[1][1]]
}

/// Меньшее сингулярное число верхнего блока 2×2 (`Transform::fMinScaleFactor`).
fn min_scale(m: &Affine) -> f32 {
    scale_factors(m).0
}

impl Instance {
    fn new(rr: &RRect, m: Affine) -> Option<Instance> {
        let [l, t, r, b] = rr.ltrb;
        if !(r > l && b > t) {
            return None;
        }
        // `Transform::localAARadius`, затем `opposite_insets_intersect` (rrect, обводки нет).
        let mut aa = 1.0 / min_scale(&m);
        if !aa.is_finite() {
            return None;
        }
        let (w, h) = (r - l, b - t);
        let inset = 2.0 * aa;
        if (0..4).any(|i| inset >= w - rr.xr[i] || inset >= h - rr.yr[i]) {
            aa = -1.0; // kComplexAAInsets
        }
        // Обратная 3×3 как `inverse(float3x3)` SkSL (сопряжённая на 1/det); у аффинной z-строка 0 0 1.
        let (sx, kx, ky, sy) = (m[0], m[1], m[3], m[4]);
        let det = sx * sy - kx * ky;
        let inv = 1.0 / det;
        let j = [[sy * inv, -ky * inv], [-kx * inv, sx * inv]];
        Some(Instance {
            quad: rr.xr.iter().chain(&rr.yr).all(|&v| v <= 0.0),
            xs: [l, r, r, l],
            ys: [t, t, b, b],
            xr: rr.xr,
            yr: rr.yr,
            center: [(l + r) * 0.5, (t + b) * 0.5, 1.0, aa],
            m,
            j,
        })
    }

    /// `analytic_rrect_vertex_fn` (src/sksl/sksl_graphite_vert.sksl:560-877), ветки заливки
    /// rrect (`xRadiiOrFlags` > 0) и четырёхугольника (`deviceSpaceDistances`).
    fn vertex(&self, corner: usize, v: &([f32; 2], [f32; 2], f32, f32)) -> Vert {
        let (pos, normal, normal_scale, center_weight) = *v;
        let next = (corner + 1) % 4;
        let (xs, ys) = (self.xs, self.ys);
        let mut join = MITER_SCALE;
        let mut radii = [self.xr[corner], self.yr[corner]];
        if !corner.is_multiple_of(2) {
            radii.swap(0, 1);
        }
        let mut aspect = [1.0f32; 2];
        if radii[0] > 0.0 && radii[1] > 0.0 {
            join = ROUND_SCALE;
            aspect = [radii[1], radii[0]];
        }
        let mut dx: [f32; 4] = std::array::from_fn(|i| xs[i] - xs[(i + 3) % 4]);
        let mut dy: [f32; 4] = std::array::from_fn(|i| ys[i] - ys[(i + 3) % 4]);
        for i in 0..4 {
            let inv_mag = 1.0 / dx[i].abs().max(dy[i].abs().max(1.0));
            dx[i] *= inv_mag;
            dy[i] *= inv_mag;
            let inv_len = 1.0 / (dx[i] * dx[i] + dy[i] * dy[i]).sqrt();
            dx[i] *= inv_len;
            dy[i] *= inv_len;
        }
        let x_axis = [-dx[next], -dy[next]];
        let y_axis = [dx[corner], dy[corner]];
        let [cx, cy, cz, aa] = self.center;
        let snap = normal_scale < 0.0 && (aa < 0.0 || center_weight * cz != 0.0);
        let local = if snap {
            [cx, cy]
        } else {
            let lp = if normal_scale < 0.0 {
                let inset = radii;
                if join == MITER_SCALE || inset[0] <= aa || inset[1] <= aa {
                    [inset[0] - aa, inset[1] - aa]
                } else {
                    [inset[0] * pos[0] - aa * normal[0], inset[1] * pos[1] - aa * normal[1]]
                }
            } else {
                [radii[0] * (pos[0] + join * pos[1]), radii[1] * (pos[1] + join * pos[0])]
            };
            let lp = [lp[0] - radii[0], lp[1] - radii[1]];
            [
                xs[corner] + x_axis[0] * lp[0] + y_axis[0] * lp[1],
                ys[corner] + x_axis[1] * lp[0] + y_axis[1] * lp[1],
            ]
        };
        let mut ed: [f32; 4] = std::array::from_fn(|i| dy[i] * (xs[i] - local[0]) - dx[i] * (ys[i] - local[1]));
        let m = &self.m;
        let mut p = [m[0] * local[0] + m[1] * local[1] + m[2], m[3] * local[0] + m[4] * local[1] + m[5]];
        let mut ppc = [if center_weight != 0.0 { 1.0 } else { 0.0 }, 0.0];
        if self.quad {
            // Расстояния до рёбер — в пикселях устройства (w = 1, сглажены все рёбра).
            let j = &self.j;
            for i in 0..4 {
                let gx = -dy[i] * j[0][0] + dx[i] * j[0][1];
                let gy = -dy[i] * j[1][0] + dx[i] * j[1][1];
                ed[i] *= 1.0 / (gx * gx + gy * gy).sqrt();
            }
            let ortho: f32 = (0..4).map(|i| (dx[i] * dx[(i + 1) % 4] + dy[i] * dy[(i + 1) % 4]).abs()).sum();
            // kEpsilon = SK_ScalarNearlyZero (src/sksl/sksl_graphite_vert.sksl:795)
            ppc[1] = if ortho < 0.00024 { 1.0 + (ed[0] + ed[2]).min(ed[1] + ed[3]).min(1.0) } else { 2.0 };
        }
        if normal_scale > 0.0 {
            // perp(v) = (-v.y, v.x)
            let mut nx = row_mul([aspect[0] * normal[0] * y_axis[1], aspect[0] * normal[0] * -y_axis[0]], &self.j);
            let mut ny = row_mul([aspect[1] * normal[1] * -x_axis[1], aspect[1] * normal[1] * x_axis[0]], &self.j);
            if join == MITER_SCALE && normal[0] != 0.0 && normal[1] != 0.0 {
                nx = normalize(nx);
                ny = normalize(ny);
                if nx[0] * ny[0] + nx[1] * ny[1] < -0.8 {
                    let s = (nx[0] * ny[1] - nx[1] * ny[0]).signum();
                    nx = [s * -nx[1], s * nx[0]];
                    ny = [-s * -ny[1], -s * ny[0]];
                }
            }
            let n = normalize([nx[0] + ny[0], nx[1] + ny[1]]);
            p = [p[0] + n[0], p[1] + n[1]];
            if self.quad {
                ed = ed.map(|v| v - 1.0);
            } else {
                ppc[1] = -1.0;
            }
        }
        Vert { p, ed, ppc }
    }

    /// `analytic_rrect_coverage_fn` (src/sksl/sksl_graphite_frag.sksl) для заливки (w = 1).
    fn coverage(&self, ed: [f32; 4], ppc: [f32; 2]) -> f32 {
        if ppc[0] > 0.0 {
            return 1.0;
        }
        if ppc[1] > 1.0 {
            // Прямоугольник: расстояния уже в пикселях устройства.
            let c = ed[0].min(ed[2]).min(ed[1].min(ed[3]));
            let scale = ppc[1] - 1.0;
            let bias = 1.0 - 0.5 * scale; // coverage_bias (sksl_gpu.sksl:383-385)
            return (scale * (c + bias)).clamp(0.0, 1.0);
        }
        let j = &self.j;
        let igl = |g: [f32; 2]| {
            let d = row_mul(g, j);
            1.0 / (d[0] * d[0] + d[1] * d[1]).sqrt()
        };
        let inv_grad = [igl([1.0, 0.0]), igl([0.0, 1.0])];
        let outer = [inv_grad[0] * ed[0].min(ed[2]), inv_grad[1] * ed[1].min(ed[3])];
        let mut d = [outer[0].min(outer[1]), -1.0f32];
        // Заливка: сплошная внутренность (`perPixelControl.x` > -0.95).
        let dim = [inv_grad[0] * (ed[0] + ed[2]), inv_grad[1] * (ed[1] + ed[3])];
        let scale = dim[0].min(dim[1]).min(1.0);
        let bias = 1.0 - 0.5 * scale; // coverage_bias (sksl_gpu.sksl)
        let corners = [(ed[0], ed[1], -1.0, -1.0), (ed[2], ed[1], 1.0, -1.0), (ed[2], ed[3], 1.0, 1.0), (ed[0], ed[3], -1.0, 1.0)];
        for (i, &(ex, ey, fx, fy)) in corners.iter().enumerate() {
            let radii = [self.xr[i], self.yr[i]];
            let uv = [radii[0] - ex, radii[1] - ey];
            if uv[0] > 0.0 && uv[1] > 0.0 && radii[0] > 0.0 && radii[1] > 0.0 {
                // $elliptical_distance при strokeRadius = 0
                let inv_r2 = [1.0 / (radii[0] * radii[0]), 1.0 / (radii[1] * radii[1])];
                let uvf = [uv[0] * fx, uv[1] * fy];
                let norm = [inv_r2[0] * uvf[0], inv_r2[1] * uvf[1]];
                let g = igl(norm);
                let f = 0.5 * g * (uvf[0] * norm[0] + uvf[1] * norm[1] - 1.0);
                // width = 0 без обводки
                let dc = [-f, if radii[0] <= 0.0 { 1.0 } else { -f }];
                d = [d[0].min(dc[0]), d[1].min(dc[1])];
            }
        }
        let outset = ppc[1].min(0.0);
        (scale * ((d[0] + outset).min(-d[1]) + bias)).clamp(0.0, 1.0)
    }
}

/// Фрагменты одного рисования в порядке растеризации: индекс пикселя `y * width + x` и покрытие.
/// Пиксель может встретиться дважды: полоса индексов повторяет треугольник у внешнего якоря угла,
/// а `kNoSelfIntersections` отключает тест глубины — как на GPU, он смешивается дважды.
pub(crate) fn rrect_fill(rr: &RRect, m: Affine, width: i32, height: i32) -> Vec<(usize, f32)> {
    let Some(inst) = Instance::new(rr, m) else { return Vec::new() };
    let verts: Vec<Vert> = (0..36).map(|i| inst.vertex(i / 9, &CORNER[i % 9])).collect();
    let mut out = Vec::new();
    for t in INDICES.windows(3) {
        let (a, b, c) = (verts[t[0]], verts[t[1]], verts[t[2]]);
        triangle([a.p, b.p, c.p], width, height, |i, l| {
            let ed = std::array::from_fn(|j| l[0] * a.ed[j] + l[1] * b.ed[j] + l[2] * c.ed[j]);
            let ppc = std::array::from_fn(|j| l[0] * a.ppc[j] + l[1] * b.ppc[j] + l[2] * c.ppc[j]);
            out.push((i, inst.coverage(ed, ppc)));
        });
    }
    out
}

/// Незамкнутая дуга круга `SkArc` (`kArc`, без центра): овал (отсортированный ltrb) и углы в
/// градусах, как их получает `Device::drawArc`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CircArc {
    pub oval: [f32; 4],
    pub start: f32,
    pub sweep: f32,
}

/// Обводка дуги: половина ширины в локальных координатах и круглые концы (иначе butt).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ArcStroke {
    pub half_width: f32,
    pub round: bool,
}

/// Фрагменты дуги: как у `rrect_fill`, плюс треугольник полосы каждого фрагмента и отображение
/// устройство → локальные координаты этого треугольника (интерполяция варьинга
/// `stepLocalCoords` по вершинам с точностью растеризатора); `None` — вырожденное.
pub(crate) struct ArcCover {
    pub frags: Vec<(usize, f32)>,
    pub tri: Vec<usize>,
    pub to_local: Vec<Option<Affine>>,
}

/// `kOctOffset` = sqrt(2) - 1, `kCosPi8`, `kSinPi8` (CircularArcRenderStep.cpp:93-96, значения как в Skia).
const OCT_OFFSET: f32 = 0.414_213_56;
const COS_PI8: f32 = 0.923_579_5; // 0.923579533f
const SIN_PI8: f32 = 0.382_683_43;

/// `kOctagonVertices` (CircularArcRenderStep.cpp:103-122): позиция на единичной окружности и
/// смещение AA (+½ — внешняя вершина, −½ — внутренняя).
const OCTAGON: [[f32; 3]; 18] = [
    [-OCT_OFFSET, -1.0, 0.5],
    [-SIN_PI8, -COS_PI8, -0.5],
    [OCT_OFFSET, -1.0, 0.5],
    [SIN_PI8, -COS_PI8, -0.5],
    [1.0, -OCT_OFFSET, 0.5],
    [COS_PI8, -SIN_PI8, -0.5],
    [1.0, OCT_OFFSET, 0.5],
    [COS_PI8, SIN_PI8, -0.5],
    [OCT_OFFSET, 1.0, 0.5],
    [SIN_PI8, COS_PI8, -0.5],
    [-OCT_OFFSET, 1.0, 0.5],
    [-SIN_PI8, COS_PI8, -0.5],
    [-1.0, OCT_OFFSET, 0.5],
    [-COS_PI8, SIN_PI8, -0.5],
    [-1.0, -OCT_OFFSET, 0.5],
    [-COS_PI8, -SIN_PI8, -0.5],
    [-OCT_OFFSET, -1.0, 0.5],
    [-SIN_PI8, -COS_PI8, -0.5],
];

/// `compute_svd` (geom/Transform.cpp:80-92) для общего аффинного случая и `sort_scale` для
/// диагональной/антидиагональной матрицы: {min, max}.
pub(crate) fn scale_factors(m: &Affine) -> (f32, f32) {
    let (m00, m01, m10, m11) = (m[0], m[1], m[3], m[4]);
    let sort = |a: f32, b: f32| if a.abs() > b.abs() { (b.abs(), a.abs()) } else { (a.abs(), b.abs()) };
    if m01 == 0.0 && m10 == 0.0 {
        return sort(m00, m11);
    }
    if m00 == 0.0 && m11 == 0.0 {
        return sort(m01, m10);
    }
    let s1 = m00 * m00 + m01 * m01 + m10 * m10 + m11 * m11;
    let e = m00 * m00 + m01 * m01 - m10 * m10 - m11 * m11;
    let f = m00 * m10 + m01 * m11;
    let s2 = (e * e + 4.0 * f * f).sqrt();
    ((0.5 * (s1 - s2)).sqrt(), (0.5 * (s1 + s2)).sqrt())
}

/// Данные экземпляра `CircularArcRenderStep::writeVertices` (CircularArcRenderStep.cpp:214-395).
struct ArcInstance {
    /// center.xy, внешний и внутренний локальные радиусы
    center_scales: [f32; 4],
    /// внешний радиус устройства (+½), внутренний в нормированном пространстве, флаги
    radii_flags: [f32; 3],
    geo_clip: [f32; 3],
    clip0: [f32; 3],
    clip1: [f32; 3],
    cap_pos: [f32; 4],
    cap_radius: f32,
    m: Affine,
}

/// Выход `circular_arc_vertex_fn`: позиция устройства, `circleEdge.xy` и `stepLocalCoords`.
#[derive(Clone, Copy)]
struct ArcVert {
    p: [f32; 2],
    edge: [f32; 2],
    local: [f32; 2],
}

fn map(m: &Affine, p: [f32; 2]) -> [f32; 2] {
    [m[0] * p[0] + m[1] * p[1] + m[2], m[3] * p[0] + m[4] * p[1] + m[5]]
}

fn dot(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

fn length(v: [f32; 2]) -> f32 {
    dot(v, v).sqrt()
}

impl ArcInstance {
    fn new(arc: &CircArc, stroke: Option<ArcStroke>, m: Affine) -> Option<ArcInstance> {
        // `SK_ScalarNearlyZero`
        let near_zero = |v: f32| v.abs() <= 1.0 / 4096.0;
        let [l, t, r, b] = arc.oval;
        let mid = |a: f32, b: f32| (0.5 * (f64::from(a) + f64::from(b))) as f32; // sk_float_midpoint
        let center = [mid(l, r), mid(t, b)];
        let mut local_outer = (r - l) / 2.0;
        let mut local_inner = 0.0f32;
        let max = scale_factors(&m).1;
        if !(max > 0.0 && max.is_finite()) {
            return None;
        }
        let radius = local_outer * max;
        let mut inner = -0.5f32;
        let mut outer = radius;
        if let Some(s) = stroke {
            let mut local_half = s.half_width;
            let mut half = local_half * max;
            if near_zero(half) {
                half = 0.5;
                local_half = half / max;
            }
            outer += half;
            inner = radius - half;
            local_inner = local_outer - local_half;
            local_outer += local_half;
        }
        outer += 0.5;
        inner -= 0.5;
        // `SkDegreesToRadians`: degrees * (SK_ScalarPI / 180)
        const DEG: f32 = std::f32::consts::PI / 180.0;
        let start_rad = arc.start * DEG;
        let sweep_rad = arc.sweep * DEG;
        let end_rad = start_rad + sweep_rad;
        let lp = [[start_rad.cos(), start_rad.sin()], [end_rad.cos(), end_rad.sin()], [0.0, 0.0]];
        let dev = lp.map(|p| map(&m, p));
        let norm = |v: [f32; 2]| {
            let k = 1.0 / length(v);
            [v[0] * k, v[1] * k]
        };
        let mut start = norm([dev[0][0] - dev[2][0], dev[0][1] - dev[2][1]]);
        let mut stop = norm([dev[1][0] - dev[2][0], dev[1][1] - dev[2][1]]);
        if m[0] * m[4] - m[1] * m[3] < 0.0 {
            std::mem::swap(&mut start, &mut stop);
        }
        let is_stroke = stroke.is_some();
        let abs_sweep = sweep_rad.abs();
        let use_center = is_stroke && !near_zero(abs_sweep - std::f32::consts::PI);
        let mut geo_clip = [0.0, 0.0, 1.0];
        let (clip0, clip1);
        let mut cap_pos = [0.0f32; 4];
        let mut cap_radius = 0.0;
        // kIntersection_NoRoundCaps = 1, kIntersection_RoundCaps = 2
        let mut flags = 1.0f32;
        if stroke.is_some_and(|s| s.half_width > 0.0 && s.round) {
            let mid_radius = (inner + outer) / (2.0 * outer);
            cap_pos = [start[0] * mid_radius, start[1] * mid_radius, stop[0] * mid_radius, stop[1] * mid_radius];
            flags = 2.0;
            cap_radius = (outer - inner) / (2.0 * outer);
        }
        if use_center {
            let mut n0 = [start[1], -start[0]];
            let mut n1 = [stop[1], -stop[0]];
            if sweep_rad < 0.0 {
                std::mem::swap(&mut n0, &mut n1);
            }
            clip0 = [-n0[0], -n0[1], 0.5];
            clip1 = [n1[0], n1[1], 0.5];
            if abs_sweep > std::f32::consts::PI {
                flags = -flags;
            } else if !is_stroke && abs_sweep < 0.5 * std::f32::consts::PI {
                let mut ln0 = [lp[0][1], -lp[0][0]];
                let mut ln1 = [lp[1][1], -lp[1][0]];
                if sweep_rad < 0.0 {
                    std::mem::swap(&mut ln0, &mut ln1);
                }
                let n = norm([-ln0[1] - ln1[1], ln1[0] + ln0[0]]);
                let dist = 0.5 / radius / max;
                geo_clip = [n[0], n[1], dist];
            }
        } else {
            // Секущая исходной окружности — одна плоскость.
            let s = [start[0] * radius, start[1] * radius];
            let e = [stop[0] * radius, stop[1] * radius];
            let mut n = norm([s[1] - e[1], e[0] - s[0]]);
            if sweep_rad > 0.0 {
                n = [-n[0], -n[1]];
            }
            let d = -dot(n, s) + 0.5;
            clip0 = [n[0], n[1], d];
            clip1 = [0.0, 0.0, 1.0];
        }
        if is_stroke && inner < -0.5 {
            inner = -0.5;
            local_inner = 0.0;
        }
        let inner = inner / outer;
        Some(ArcInstance {
            center_scales: [center[0], center[1], local_outer, local_inner],
            radii_flags: [outer, inner, flags],
            geo_clip,
            clip0,
            clip1,
            cap_pos,
            cap_radius,
            m,
        })
    }

    /// `circular_arc_vertex_fn` (src/sksl/sksl_graphite_vert.sksl:1019-1088).
    fn vertex(&self, v: [f32; 3]) -> ArcVert {
        let [cx, cy, outer, inner] = self.center_scales;
        let g = self.geo_clip;
        let dist = (dot([v[0], v[1]], [g[0], g[1]]) + g[2]).min(0.0);
        let pos = [v[0] - g[0] * dist, v[1] - g[1] * dist];
        let offset_scale = length(pos);
        let k = if v[2] > 0.0 { outer } else { inner };
        let local = [cx + pos[0] * k, cy + pos[1] * k];
        let mut p = map(&self.m, local);
        let c = map(&self.m, [cx, cy]);
        let mut offset = [p[0] - c[0], p[1] - c[1]];
        if offset != [0.0, 0.0] {
            offset = normalize(offset);
            p = [p[0] + v[2] * offset[0], p[1] + v[2] * offset[1]];
            let s = if v[2] > 0.0 { offset_scale } else { offset_scale * self.radii_flags[1] };
            offset = [offset[0] * s, offset[1] * s];
        }
        ArcVert { p, edge: offset, local }
    }

    /// `circular_arc_coverage_fn` (src/sksl/sksl_graphite_frag.sksl:1786-1811); half у Dawn/D3D11 — f32.
    fn coverage(&self, xy: [f32; 2]) -> f32 {
        let [z, w, flags] = self.radii_flags;
        let (isect, union) = if flags > 0.0 { (self.clip1, [0.0; 3]) } else { ([0.0, 0.0, 1.0], self.clip1) };
        let sat = |v: f32| v.clamp(0.0, 1.0);
        let d = length(xy);
        let mut edge = sat(z * (1.0 - d));
        edge *= sat(z * (d - w));
        let plane = |p: [f32; 3]| sat(z * dot(xy, [p[0], p[1]]) + p[2]);
        let mut clip = plane(self.clip0);
        clip *= plane(isect);
        clip += plane(union);
        let cp = self.cap_pos;
        let r = self.cap_radius;
        let dcap1 = z * (r - length([xy[0] - cp[0], xy[1] - cp[1]]));
        let dcap2 = z * (r - length([xy[0] - cp[2], xy[1] - cp[3]]));
        let cap = dcap1.max(0.0) + dcap2.max(0.0);
        clip = sat(clip + cap);
        clip * edge
    }
}

/// Отображение устройство → локальные координаты, линейное по вершинам треугольника с позициями,
/// округлёнными до точности растеризатора (как интерполяция варьинга).
fn tri_to_local(v: [ArcVert; 3]) -> Option<Affine> {
    let snap = |x: f32| (f64::from(x) * SUBPIXEL).round() / SUBPIXEL;
    let p = v.map(|v| [snap(v.p[0]), snap(v.p[1])]);
    let d1 = [p[1][0] - p[0][0], p[1][1] - p[0][1]];
    let d2 = [p[2][0] - p[0][0], p[2][1] - p[0][1]];
    let det = d1[0] * d2[1] - d1[1] * d2[0];
    if det == 0.0 {
        return None;
    }
    let mut out = [0.0f32; 6];
    for k in 0..2 {
        let f0 = f64::from(v[0].local[k]);
        let (f1, f2) = (f64::from(v[1].local[k]) - f0, f64::from(v[2].local[k]) - f0);
        let a = (f1 * d2[1] - f2 * d1[1]) / det;
        let b = (f2 * d1[0] - f1 * d2[0]) / det;
        out[k * 3] = a as f32;
        out[k * 3 + 1] = b as f32;
        out[k * 3 + 2] = (f0 - a * p[0][0] - b * p[0][1]) as f32;
    }
    Some(out)
}

/// Незамкнутая круговая дуга растром Graphite `CircularArcRenderStep`: экземпляр из 18 вершин
/// (полоса треугольников вокруг восьмиугольников), вершинный шейдер `circular_arc_vertex_fn` и
/// покрытие `circular_arc_coverage_fn` во float32. Матрица — подобие (`Device::chooseRenderer`).
pub(crate) fn circular_arc(arc: &CircArc, stroke: Option<ArcStroke>, m: Affine, width: i32, height: i32) -> ArcCover {
    let mut out = ArcCover { frags: Vec::new(), tri: Vec::new(), to_local: Vec::new() };
    let Some(inst) = ArcInstance::new(arc, stroke, m) else { return out };
    let verts: Vec<ArcVert> = OCTAGON.iter().map(|&v| inst.vertex(v)).collect();
    for (n, t) in verts.windows(3).enumerate() {
        let (a, b, c) = (t[0], t[1], t[2]);
        out.to_local.push(tri_to_local([a, b, c]));
        triangle([a.p, b.p, c.p], width, height, |i, l| {
            let xy = std::array::from_fn(|j| l[0] * a.edge[j] + l[1] * b.edge[j] + l[2] * c.edge[j]);
            out.frags.push((i, inst.coverage(xy)));
            out.tri.push(n);
        });
    }
    out
}

/// Растеризация треугольника по правилам D3D11 (вершины с точностью 1/256, центр пикселя,
/// «верх-лево»): для каждого пикселя — индекс `y * width + x` и барицентрические веса вершин.
fn triangle(p: [[f32; 2]; 3], width: i32, height: i32, mut frag: impl FnMut(usize, [f32; 3])) {
    let fix = |v: f32| (f64::from(v) * SUBPIXEL).round() as i64;
    let (mut ia, mut ib) = (0, 1);
    let mut pa = [fix(p[0][0]), fix(p[0][1])];
    let mut pb = [fix(p[1][0]), fix(p[1][1])];
    let pc = [fix(p[2][0]), fix(p[2][1])];
    let mut area = (pb[0] - pa[0]) * (pc[1] - pa[1]) - (pb[1] - pa[1]) * (pc[0] - pa[0]);
    if area == 0 {
        return;
    }
    if area < 0 {
        std::mem::swap(&mut ia, &mut ib);
        std::mem::swap(&mut pa, &mut pb);
        area = -area;
    }
    // Рёбра против часовой (y вниз): E(p) >= 0 внутри; «верх-лево» — по знаку коэффициентов.
    let edges = [(pb, pc), (pc, pa), (pa, pb)];
    let coef = edges.map(|(p, q)| {
        let (ea, eb) = (p[1] - q[1], q[0] - p[0]);
        let ec = p[0] * q[1] - p[1] * q[0];
        (ea, eb, ec, ea > 0 || (ea == 0 && eb > 0))
    });
    let lo = |i: usize| pa[i].min(pb[i]).min(pc[i]);
    let hi = |i: usize| pa[i].max(pb[i]).max(pc[i]);
    let x0 = (lo(0) - 128 + 255).div_euclid(256).max(0);
    let x1 = ((hi(0) - 128).div_euclid(256)).min(i64::from(width) - 1);
    let y0 = (lo(1) - 128 + 255).div_euclid(256).max(0);
    let y1 = ((hi(1) - 128).div_euclid(256)).min(i64::from(height) - 1);
    for py in y0..=y1 {
        for px in x0..=x1 {
            let s = [px * 256 + 128, py * 256 + 128];
            let mut e = [0i64; 3];
            let mut inside = true;
            for (k, &(ea, eb, ec, tl)) in coef.iter().enumerate() {
                e[k] = ea * s[0] + eb * s[1] + ec;
                if e[k] < 0 || (e[k] == 0 && !tl) {
                    inside = false;
                    break;
                }
            }
            if !inside {
                continue;
            }
            let l = e.map(|v| (v as f64 / area as f64) as f32);
            let mut w = [0.0; 3];
            w[ia] = l[0];
            w[ib] = l[1];
            w[2] = l[2];
            frag((py * i64::from(width) + px) as usize, w);
        }
    }
}

/// Размытый прямоугольник: `AnalyticBlurMask::MakeRect` (src/gpu/graphite/geom/AnalyticBlurMask.cpp)
/// и `AnalyticBlurRenderStep` с `$rect_blur_coverage_fn` (src/sksl/sksl_graphite_frag.sksl).
pub(crate) struct BlurRect {
    /// Четырёхугольник `drawBounds` в устройстве: LT, RT, LB, RB.
    pub quad: [[f32; 2]; 4],
    /// `deviceToScaledShape`.
    pub to_shape: Affine,
    /// Прямоугольник в пространстве формы, сжатый на 3σ (`shapeData`).
    pub shape: [f32; 4],
    /// Девиация в устройстве.
    pub sigma: f32,
}

/// `ComputeIntegralTableWidth` (src/gpu/BlurUtils.cpp).
fn integral_table_width(six_sigma: f32) -> usize {
    let min = 2 * six_sigma.ceil() as usize;
    min.next_power_of_two().max(32)
}

/// `CreateIntegralTable` (src/gpu/BlurUtils.cpp): A8, интеграл нормального распределения от 3σ к −3σ.
fn integral_table(width: usize) -> Vec<u8> {
    let inv = 1.0 / width as f32;
    (0..width)
        .map(|i| match i {
            0 => 255,
            _ if i == width - 1 => 0,
            _ => {
                let x = (i as f32 + 0.5) * inv;
                let x = (-6.0 * x + 3.0) * std::f32::consts::FRAC_1_SQRT_2;
                let integral = 0.5 * (erf(x) + 1.0);
                (255.0 * integral + 0.5).floor() as u8
            }
        })
        .collect()
}

/// Функция ошибок во float32 (`std::erf(float)`): ряд Тейлора в f64 на |x| <= 3, иначе ±1.
fn erf(x: f32) -> f32 {
    let x = f64::from(x);
    if x.abs() > 3.0 {
        return x.signum() as f32;
    }
    let (x2, mut term, mut sum) = (x * x, x, x);
    for n in 1..200 {
        term *= -x2 / f64::from(n);
        let add = term / f64::from(2 * n + 1);
        sum += add;
        if add.abs() < 1e-17 {
            break;
        }
    }
    (sum * std::f64::consts::FRAC_2_SQRT_PI) as f32
}

/// Линейная выборка из A8-текстуры по `u` с повтором края (`SkTileMode::kClamp`): адрес текселя
/// в фиксированной точке с 8 битами дробной части (`filter_fraction_8bit`, как у фильтрации NVIDIA)
/// или во float.
fn sample_linear(table: &[u8], u: f32, fraction_8bit: bool) -> f32 {
    let w = table.len() as i64;
    let t = |i: i64| f32::from(table[i.clamp(0, w - 1) as usize]) / 255.0;
    if !fraction_8bit {
        let x = u * w as f32 - 0.5;
        let i = x.floor();
        let f = x - i;
        return t(i as i64) * (1.0 - f) + t(i as i64 + 1) * f;
    }
    let x = ((u * w as f32 - 0.5) * 256.0).floor() as i64;
    let (i, f) = (x.div_euclid(256), x.rem_euclid(256) as f32 / 256.0);
    t(i) * (1.0 - f) + t(i + 1) * f
}

/// Фрагменты размытого прямоугольника: индекс пикселя и покрытие (`half4(xCoverage * yCoverage)`).
pub(crate) fn blur_rect_fill(b: &BlurRect, width: i32, height: i32, rules: crate::gpu::GraphiteRules) -> Vec<(usize, f32)> {
    let six = 6.0 * b.sigma;
    let table = integral_table(integral_table_width(six));
    let inv_six = 1.0 / six;
    let [l, t, r, bo] = b.shape;
    let fast = l <= r && t <= bo;
    let m = &b.to_shape;
    let shape_at = |p: [f32; 2]| [m[0] * p[0] + m[1] * p[1] + m[2], m[3] * p[0] + m[4] * p[1] + m[5]];
    let coverage = |c: [f32; 2]| {
        let (lt, rb) = ([l - c[0], t - c[1]], [c[0] - r, c[1] - bo]);
        let s = |v: f32| sample_linear(&table, inv_six * v, rules.filter_fraction_8bit);
        let (x, y) = if fast {
            (s(lt[0].max(rb[0])), s(lt[1].max(rb[1])))
        } else {
            (1.0 - s(lt[0]) - s(rb[0]), 1.0 - s(lt[1]) - s(rb[1]))
        };
        x * y
    };
    let q = b.quad;
    let sc = q.map(shape_at);
    let mut out = Vec::new();
    for tri in [[0, 1, 2], [1, 3, 2]] {
        triangle(tri.map(|i| q[i]), width, height, |i, w| {
            let c = std::array::from_fn(|j| w[0] * sc[tri[0]][j] + w[1] * sc[tri[1]][j] + w[2] * sc[tri[2]][j]);
            out.push((i, coverage(c)));
        });
    }
    out
}

/// `SkBlurEngine::IsEffectivelyIdentity` (src/core/SkBlurEngine.h:65) и `SigmaToRadius` (:69).
fn sigma_radius(sigma: f32) -> i32 {
    if sigma <= 0.03 { 0 } else { (3.0 * sigma).ceil() as i32 }
}

/// `SkShaderBlurAlgorithm::Compute2DBlurKernel` (src/core/SkBlurEngine.cpp:1324): веса по `x`, затем
/// по `y`, нормировка суммой; индекс `y * width + x`.
fn blur_kernel_2d(sigma: [f32; 2], radius: [i32; 2]) -> Vec<f32> {
    let (w, h) = (2 * radius[0] + 1, 2 * radius[1] + 1);
    let denom = |i: usize| if radius[i] > 0 { 1.0 / (2.0 * sigma[i] * sigma[i]) } else { 1.0 };
    let (dx, dy) = (denom(0), denom(1));
    let mut k = vec![0.0f32; (w * h) as usize];
    let mut sum = 0.0f32;
    for x in 0..w {
        let xt = (x - radius[0]) as f32;
        let xt = xt * xt * dx;
        for y in 0..h {
            let yt = (y - radius[1]) as f32;
            let v = (-(xt + yt * yt * dy)).exp();
            k[(y * w + x) as usize] = v;
            sum += v;
        }
    }
    let scale = 1.0 / sum;
    k.iter_mut().for_each(|v| *v *= scale);
    k
}

/// `Compute1DBlurLinearKernel` (src/core/SkBlurEngine.cpp:1405): пары соседних весов одной линейной
/// выборкой (`W' = Wi + Wj`, смещение `Wj / W'`), при нечётном радиусе центр делится пополам между
/// двумя выборками. Порядок — от самого отрицательного смещения, как в униформе `offsetsAndKernel`.
fn blur_kernel_linear(sigma: f32, radius: i32) -> Vec<(f32, f32)> {
    let full = blur_kernel_2d([sigma, 0.0], [radius, 0]);
    let half_size = (radius + 1) as usize;
    let half_radius = half_size / 2;
    let mut k = vec![0.0f32; half_size];
    let mut o = vec![0.0f32; half_size];
    let pair = |wi: f32, wj: f32| (wi + wj, wj / (wi + wj));
    let mut low = half_radius as i32 - 1;
    let mut index = radius as usize;
    if radius & 1 == 1 {
        (k[half_radius], o[half_radius]) = pair(full[index] * 0.5, full[index + 1]);
        k[low as usize] = k[half_radius];
        o[low as usize] = -o[half_radius];
        index += 1;
        low -= 1;
    } else {
        k[half_radius] = full[index];
    }
    index += 1;
    for i in half_radius + 1..half_size {
        let (w, off) = pair(full[index], full[index + 1]);
        k[i] = w;
        o[i] = off + (index as i32 - radius) as f32;
        k[low as usize] = k[i];
        o[low as usize] = -o[i];
        index += 2;
        low -= 1;
    }
    o.into_iter().zip(k).collect()
}

/// Изображение A8 в слое: значения UNORM8, вне границ — 0 (`SkTileMode::kDecal`; у слоя с
/// прозрачной рамкой это то же, что `kClamp` после `makePixelOutset`).
struct Plane {
    w: i32,
    h: i32,
    px: Vec<u8>,
}

impl Plane {
    fn at(&self, x: i32, y: i32) -> f32 {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return 0.0;
        }
        crate::gpu::unorm_to_f(self.px[(y * self.w + x) as usize])
    }

    /// Линейная выборка в координатах текселей (`u` — центр выборки минус 0.5).
    fn linear(&self, u: [f32; 2], fraction_8bit: bool) -> f32 {
        let split = |v: f32| {
            if fraction_8bit {
                let q = (v * 256.0).floor() as i64;
                (q.div_euclid(256) as i32, q.rem_euclid(256) as f32 / 256.0)
            } else {
                let i = v.floor();
                (i as i32, v - i)
            }
        };
        let ((x, fx), (y, fy)) = (split(u[0]), split(u[1]));
        let row = |y: i32| self.at(x, y) * (1.0 - fx) + self.at(x + 1, y) * fx;
        row(y) * (1.0 - fy) + row(y + 1) * fy
    }
}

/// Проход размытия `SkShaderBlurAlgorithm::renderBlur` (src/core/SkBlurEngine.cpp:1541): выход
/// расширен на радиус, запись в A8. Одномерный — линейные выборки `coord + s.x * dir`
/// (`make_linear_blur_1d`, src/core/SkKnownRuntimeEffects.cpp:52-59), двумерный — ближайший тексель.
fn blur_pass(src: &Plane, radius: [i32; 2], taps: &[([f32; 2], f32)], linear: bool, rules: crate::gpu::GraphiteRules) -> Plane {
    let (w, h) = (src.w + 2 * radius[0], src.h + 2 * radius[1]);
    let mut px = vec![0u8; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let (cx, cy) = ((x - radius[0]) as f32 + 0.5, (y - radius[1]) as f32 + 0.5);
            let mut sum = 0.0f32;
            for &(o, k) in taps {
                let (sx, sy) = (cx + o[0], cy + o[1]);
                let v = if linear {
                    src.linear([sx - 0.5, sy - 0.5], rules.filter_fraction_8bit)
                } else {
                    src.at(sx.floor() as i32, sy.floor() as i32)
                };
                sum += k * v;
            }
            px[(y * w + x) as usize] = crate::gpu::f_to_unorm(sum, rules);
        }
    }
    Plane { w, h, px }
}

/// `SkShaderBlurAlgorithm::blur` (src/core/SkBlurEngine.cpp:1671): двумерное ядро, если в нём
/// не больше `kMaxSamples` (28) выборок, иначе проходы по `x` и `y`. Результат расширен на радиус.
fn shader_blur(src: &Plane, sigma: [f32; 2], rules: crate::gpu::GraphiteRules) -> (Plane, [i32; 2]) {
    let radius = sigma.map(sigma_radius);
    if (2 * radius[0] + 1) * (2 * radius[1] + 1) <= 28 && radius[0] > 0 && radius[1] > 0 {
        let k = blur_kernel_2d(sigma, radius);
        let mut taps = Vec::with_capacity(k.len());
        for y in -radius[1]..=radius[1] {
            for x in -radius[0]..=radius[0] {
                taps.push(([x as f32, y as f32], k[((y + radius[1]) * (2 * radius[0] + 1) + x + radius[0]) as usize]));
            }
        }
        return (blur_pass(src, radius, &taps, false, rules), radius);
    }
    let mut out = Plane { w: src.w, h: src.h, px: src.px.clone() };
    for (axis, dir) in [(0, [1.0, 0.0]), (1, [0.0, 1.0])] {
        if radius[axis] == 0 {
            continue;
        }
        let taps: Vec<([f32; 2], f32)> =
            blur_kernel_linear(sigma[axis], radius[axis]).into_iter().map(|(o, k)| ([o * dir[0], o * dir[1]], k)).collect();
        let r = if axis == 0 { [radius[0], 0] } else { [0, radius[1]] };
        out = blur_pass(&out, r, &taps, true, rules);
    }
    (out, radius)
}

/// `downscale_step_count` (src/core/SkImageFilterTypes.cpp:1479).
fn downscale_step_count(scale: f32) -> u32 {
    let n = (1.0 / scale).ceil() as u32;
    // `SkNextLog2`
    let mut steps = if n <= 1 { 0 } else { 32 - (n - 1).leading_zeros() };
    if steps > 0 {
        let last = scale * (1u32 << (steps - 1)) as f32;
        if last >= if steps == 1 { 1.0 - 1e-3 } else { 0.9 } {
            steps -= 1;
        }
    }
    steps
}

/// Девиация слоя больше `kMaxLinearSigma`: `FilterResult::rescale` (src/core/SkImageFilterTypes.cpp)
/// без пересэмплирования сверх нужного (`allowOverscaling` снят при `kDecal`) — шаги ½ и последний
/// до `4/σ` относительно центра (`scale_about_center`), линейная выборка в A8 с прозрачной рамкой;
/// размытие с `σ / масштаб` и `resolve` обратно в слой линейной выборкой. Маска и её начало в слое.
fn rescaled_blur(layer: &Plane, org: [i32; 2], lsig: [f32; 2], rules: crate::gpu::GraphiteRules) -> (Plane, [i32; 2]) {
    let scale = lsig.map(|s| if s > 4.0 { 4.0 / s } else { 1.0 });
    let mut steps = scale.map(downscale_step_count);
    // `srcRect` — границы слоя без рамки (`insetForSaveLayer`).
    let src = [org[0] + 1, org[1] + 1, org[0] + layer.w - 1, org[1] + layer.h - 1].map(|v| v as f32);
    let size = |r: &[f32; 4], a: usize| r[a + 2] - r[a];
    let mut step = src;
    let mut img = Plane { w: layer.w, h: layer.h, px: layer.px.clone() };
    let mut img_org = org;
    // Без шагов (масштаб у единицы) — изображение как есть, девиация зажата до 4.
    while steps[0] > 0 || steps[1] > 0 {
        let mut k = [1.0f32; 2];
        for a in 0..2 {
            if steps[a] > 0 {
                k[a] = if steps[a] > 1 { 0.5 } else { size(&src, a) * scale[a] / size(&step, a) };
                steps[a] -= 1;
            }
        }
        let c = [0, 1].map(|a| if k[a] == 1.0 { 0.0 } else { 0.5 * step[a] + 0.5 * step[a + 2] });
        let dst = [(step[0] - c[0]) * k[0], (step[1] - c[1]) * k[1], (step[2] - c[0]) * k[0], (step[3] - c[1]) * k[1]];
        let e = 1e-3;
        let px = [(dst[0] + e).floor() as i32, (dst[1] + e).floor() as i32, (dst[2] - e).ceil() as i32, (dst[3] - e).ceil() as i32];
        // `RectToRect(step, dst)` и обратная ей (`SkMatrix::invert` масштаба со сдвигом).
        let m = [0, 1].map(|a| size(&dst, a) / size(&step, a));
        let t = [0, 1].map(|a| dst[a] - step[a] * m[a]);
        let im = m.map(|v| 1.0 / v);
        let it = [-t[0] * im[0], -t[1] * im[1]];
        let (w, h) = (px[2] - px[0] + 2, px[3] - px[1] + 2);
        let mut out = Plane { w, h, px: vec![0; (w * h) as usize] };
        for y in px[1]..px[3] {
            for x in px[0]..px[2] {
                let p = [(x as f32 + 0.5) * im[0] + it[0], (y as f32 + 0.5) * im[1] + it[1]];
                let v = img.linear([p[0] - img_org[0] as f32 - 0.5, p[1] - img_org[1] as f32 - 0.5], rules.filter_fraction_8bit);
                out.px[((y - px[1] + 1) * w + x - px[0] + 1) as usize] = crate::gpu::f_to_unorm(v, rules);
            }
        }
        img = out;
        img_org = [px[0] - 1, px[1] - 1];
        step = dst;
    }
    // Обратно в слой: `RectToRect(step, src)`; девиация в низком разрешении не больше 4.
    let tr = [0, 1].map(|a| size(&src, a) / size(&step, a));
    let tt = [0, 1].map(|a| src[a] - step[a] * tr[a]);
    let low = [0, 1].map(|a| (lsig[a] * (1.0 / tr[a])).min(4.0));
    let (blurred, r) = shader_blur(&img, low, rules);
    let borg = [img_org[0] - r[0], img_org[1] - r[1]];
    // `FilterResult::resolve` на границы размытия в слое (ядро полного разрешения).
    let big = lsig.map(sigma_radius);
    let fo = [src[0] as i32 - big[0], src[1] as i32 - big[1]];
    let (w, h) = (size(&src, 0) as i32 + 2 * big[0], size(&src, 1) as i32 + 2 * big[1]);
    let ik = tr.map(|v| 1.0 / v);
    let it = [-tt[0] * ik[0], -tt[1] * ik[1]];
    let mut out = Plane { w, h, px: vec![0; (w * h) as usize] };
    for y in 0..h {
        for x in 0..w {
            let p = [((x + fo[0]) as f32 + 0.5) * ik[0] + it[0], ((y + fo[1]) as f32 + 0.5) * ik[1] + it[1]];
            let v = blurred.linear([p[0] - borg[0] as f32 - 0.5, p[1] - borg[1] as f32 - 0.5], rules.filter_fraction_8bit);
            out.px[(y * w + x) as usize] = crate::gpu::f_to_unorm(v, rules);
        }
    }
    (out, fo)
}

/// Тень прямоугольника под матрицей, не сохраняющей подобие: `SkCanvas::attemptBlurredRRectDraw`
/// не удаётся и рисование идёт слоем маски (`AutoLayerForImageFilter::addMaskFilterLayer`,
/// src/core/SkCanvasPriv.cpp:254): покрытие белой кистью в слое A8 с матрицей `Scale(|col0|, |col1|)`
/// (`Mapping::decomposeCTM`, src/core/SkImageFilterTypes.cpp:259), размытие
/// `FilterResult::Builder::blur` и вывод `Device::drawCoverageMask` (src/gpu/graphite/Device.cpp:2467)
/// через остаток матрицы с линейной выборкой. `None` — нет разложения или слой больше предела
/// `maxLayerDim` (Skia тогда уменьшает слой `adjustLayerSpace` — не перенесено) либо `MAX_PIXELS`.
/// Вторым — границы рисования: AABB четырёхугольника маски в устройстве (`CoverageMaskShape::bounds`
/// через `maskToDevice`, src/gpu/graphite/geom/CoverageMaskShape.h:80; `DrawShape`,
/// src/gpu/graphite/ClipStack.cpp:1249-1263), `None` — слой пуст и рисования нет.
pub(crate) fn mask_blur_fill(
    rect: [f32; 4],
    m: Affine,
    sigma: f32,
    width: i32,
    height: i32,
    rules: crate::gpu::GraphiteRules,
) -> Option<(Frags, Option<Ltrb>)> {
    let len = |x: f32, y: f32| (x * x + y * y).sqrt();
    // `SkMatrix::decomposeScale`
    let (sx, sy) = (len(m[0], m[3]), len(m[1], m[4]));
    if !(sx.is_finite() && sy.is_finite()) || sx <= 1.0 / 4096.0 || sy <= 1.0 / 4096.0 {
        return None;
    }
    // Остаток `ctm * Scale(1/sx, 1/sy)`.
    let (ix, iy) = (1.0 / sx, 1.0 / sy);
    let rem = [m[0] * ix, m[1] * iy, m[2], m[3] * ix, m[4] * iy, m[5]];
    // `SkBlurMaskFilterImpl::asImageFilter` (src/core/SkBlurMaskFilterImpl.cpp:77) без учёта матрицы,
    // затем `mapSigma` в слой (src/effects/imagefilters/SkBlurImageFilter.cpp:198).
    let param = |a: f32, b: f32| sigma * (sigma / len(a * sigma, b * sigma));
    let ls = |v: f32| if v.is_finite() && v > 0.03 { v.min(532.0) } else { 0.0 };
    let lsig = [ls((param(m[0], m[3]) * sx).abs()), ls((param(m[1], m[4]) * sy).abs())];
    let radius = lsig.map(sigma_radius);
    // Границы слоя (`get_layer_mapping_and_bounds`, src/core/SkCanvas.cpp): содержимое `RoundOut`
    // ∩ (устройство в слое, расширенное ядром), плюс рамка 1px.
    let round_out = |r: [f64; 4]| {
        let e = 1e-3;
        [(r[0] + e).floor() as i32, (r[1] + e).floor() as i32, (r[2] - e).ceil() as i32, (r[3] - e).ceil() as i32]
    };
    let content = round_out([rect[0] * sx, rect[1] * sy, rect[2] * sx, rect[3] * sy].map(f64::from));
    let r64 = rem.map(f64::from);
    let det = r64[0] * r64[4] - r64[1] * r64[3];
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = |p: [f64; 2]| {
        let (x, y) = (p[0] - r64[2], p[1] - r64[5]);
        [(r64[4] * x - r64[1] * y) / det, (-r64[3] * x + r64[0] * y) / det]
    };
    let corners = [[0.0, 0.0], [f64::from(width), 0.0], [0.0, f64::from(height)], [f64::from(width), f64::from(height)]].map(inv);
    let ext = |i: usize, f: fn(f64, f64) -> f64| corners.iter().map(|c| c[i]).fold(corners[0][i], f);
    let dev = round_out([ext(0, f64::min), ext(1, f64::min), ext(0, f64::max), ext(1, f64::max)]);
    let lb = [
        content[0].max(dev[0].saturating_sub(radius[0])),
        content[1].max(dev[1].saturating_sub(radius[1])),
        content[2].min(dev[2].saturating_add(radius[0])),
        content[3].min(dev[3].saturating_add(radius[1])),
    ];
    if lb[0] >= lb[2] || lb[1] >= lb[3] {
        return Some((Vec::new(), None));
    }
    // Предел стороны слоя `maxLayerDim = max(2·max(w, h), 2048)` (src/core/SkCanvas.cpp:609-612):
    // почти вырожденная матрица раздувает границы устройства в слое.
    let max_dim = (2 * i64::from(width.max(height))).max(2048);
    let (bw, bh) = (i64::from(lb[2]) - i64::from(lb[0]), i64::from(lb[3]) - i64::from(lb[1]));
    if bw > max_dim || bh > max_dim {
        return None;
    }
    // Слой с рамкой и выход размытия (ядро с обеих сторон) — в пределах площади холста.
    let blur_area = (bw + 2 + 2 * i64::from(radius[0])) * (bh + 2 + 2 * i64::from(radius[1]));
    if blur_area > crate::MAX_PIXELS as i64 {
        return None;
    }
    let org = [lb[0] - 1, lb[1] - 1];
    let (lw, lh) = (bw as i32 + 2, bh as i32 + 2);
    // Покрытие в слое: `drawRect` белой кистью source-over; рамка 1px отсечена.
    let mut layer = Plane { w: lw, h: lh, px: vec![0; (lw * lh) as usize] };
    let shape = RRect { ltrb: rect, xr: [0.0; 4], yr: [0.0; 4] };
    let aff = [sx, 0.0, -org[0] as f32, 0.0, sy, -org[1] as f32];
    let dl = [rect[0] * sx - org[0] as f32, rect[1] * sy - org[1] as f32, rect[2] * sx - org[0] as f32, rect[3] * sy - org[1] as f32];
    // `is_pixel_aligned` (src/gpu/graphite/Device.cpp:302-309): без AA, пиксели с центром внутри.
    let near = |v: f32| (v - v.round()).abs() <= 0.0039;
    let frags: Vec<(usize, f32)> = if dl.iter().all(|&v| near(v)) {
        let d = dl.map(|v| v.round() as i32);
        (d[1].max(0)..d[3].min(lh)).flat_map(|y| (d[0].max(0)..d[2].min(lw)).map(move |x| ((y * lw + x) as usize, 1.0))).collect()
    } else {
        rrect_fill(&shape, aff, lw, lh)
    };
    for (i, c) in frags {
        let (x, y) = ((i as i32) % lw, (i as i32) / lw);
        if x < 1 || y < 1 || x >= lw - 1 || y >= lh - 1 {
            continue;
        }
        let d = crate::gpu::unorm_to_f(layer.px[i]);
        layer.px[i] = crate::gpu::f_to_unorm(c + d * (1.0 - c), rules);
    }
    // Девиация больше `kMaxLinearSigma` — сначала уменьшение (`FilterResult::Builder::blur`).
    let (mask, morg) = if lsig[0] <= 4.0 && lsig[1] <= 4.0 {
        let (mask, r) = shader_blur(&layer, lsig, rules);
        (mask, [org[0] - r[0], org[1] - r[1]])
    } else {
        rescaled_blur(&layer, org, lsig, rules)
    };
    // `drawCoverageMask`: четырёхугольник маски через `layerToDevice * Translate(origin)`, координаты
    // текселей интерполируются, выборка линейная с `clamp` к границам, сжатым на 0.5
    // (src/gpu/graphite/render/CoverageMaskRenderStep.cpp:119, :185).
    let to_dev = |t: [f32; 2]| {
        let (x, y) = (t[0] + morg[0] as f32, t[1] + morg[1] as f32);
        [rem[0] * x + rem[1] * y + rem[2], rem[3] * x + rem[4] * y + rem[5]]
    };
    let (mw, mh) = (mask.w as f32, mask.h as f32);
    let tc = [[0.0, 0.0], [mw, 0.0], [0.0, mh], [mw, mh]];
    let q = tc.map(to_dev);
    let mut out = Vec::new();
    for tri in [[0, 1, 2], [1, 3, 2]] {
        triangle(tri.map(|i| q[i]), width, height, |i, w| {
            let t: [f32; 2] = std::array::from_fn(|j| w[0] * tc[tri[0]][j] + w[1] * tc[tri[1]][j] + w[2] * tc[tri[2]][j]);
            let t = [t[0].clamp(0.5, mw - 0.5), t[1].clamp(0.5, mh - 0.5)];
            out.push((i, mask.linear([t[0] - 0.5, t[1] - 0.5], rules.filter_fraction_8bit)));
        });
    }
    Some((out, Some(quad_bounds(&q))))
}

/// Прямоугольник `[l, t, r, b]`.
pub(crate) type Ltrb = [f32; 4];

/// Фрагменты рисования: индекс пикселя холста и покрытие.
pub(crate) type Frags = Vec<(usize, f32)>;

/// AABB четырёхугольника `[l, t, r, b]` — границы геометрии в устройстве (`Transform::mapRect`).
pub(crate) fn quad_bounds(q: &[[f32; 2]; 4]) -> Ltrb {
    let ext = |i: usize, f: fn(f32, f32) -> f32| q.iter().map(|p| p[i]).fold(q[0][i], f);
    [ext(0, f32::min), ext(1, f32::min), ext(0, f32::max), ext(1, f32::max)]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ядро линейных выборок: сумма весов 1, смещения симметричны, центр при нечётном радиусе
    /// поделён между двумя выборками (`Compute1DBlurLinearKernel`).
    #[test]
    fn linear_blur_kernel() {
        for (sigma, radius) in [(2.0, 6), (1.2, 4), (0.9, 3)] {
            assert_eq!(sigma_radius(sigma), radius);
            let k = blur_kernel_linear(sigma, radius);
            assert_eq!(k.len(), radius as usize + 1);
            let sum: f32 = k.iter().map(|e| e.1).sum();
            assert!((sum - 1.0).abs() < 1e-5, "{sigma}: {sum}");
            for (a, b) in k.iter().zip(k.iter().rev()) {
                assert_eq!(a.0, -b.0);
                assert_eq!(a.1, b.1);
            }
        }
    }

    /// `downscale_step_count`: один шаг между ½ и 1, ни одного у единицы, два ниже ½.
    #[test]
    fn rescale_steps() {
        assert_eq!(downscale_step_count(4.0 / 4.6), 1);
        assert_eq!(downscale_step_count(0.9995), 0);
        assert_eq!(downscale_step_count(1.0), 0);
        assert_eq!(downscale_step_count(0.3), 2);
    }

    /// Верхняя строка круга fpjs (центр 40,40, r 40) на NVIDIA: 255, 248, 235, 216, 190 от центра.
    #[test]
    fn circle_top_row() {
        let frags = rrect_fill(&RRect::oval(0.0, 0.0, 80.0, 80.0), [1.0, 0.0, 0.0, 0.0, 1.0, 0.0], 122, 110);
        let at = |x: usize| {
            let v: Vec<f32> = frags.iter().filter(|f| f.0 == x).map(|f| f.1).collect();
            assert_eq!(v.len(), 1, "x={x}");
            (v[0] * 255.0 + 0.5) as u8
        };
        assert_eq!([at(40), at(41), at(42), at(43), at(44)], [255, 248, 235, 216, 190]);
    }

    /// Покрытие дуги по пикселям холста `w×w` (первый фрагмент пикселя).
    fn arc_map(arc: CircArc, stroke: Option<ArcStroke>, w: i32) -> Vec<Option<f32>> {
        arc_map_m(arc, stroke, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0], w)
    }

    /// То же под матрицей `m`.
    fn arc_map_m(arc: CircArc, stroke: Option<ArcStroke>, m: Affine, w: i32) -> Vec<Option<f32>> {
        let c = circular_arc(&arc, stroke, m, w, w);
        let mut out = vec![None; (w * w) as usize];
        for (i, v) in c.frags {
            out[i].get_or_insert(v);
        }
        out
    }

    /// Заливка четверти круга (центр 50,50, r 30, 0°..90°): внутри сегмента — 1, у окружности —
    /// r + ½ − d, на хорде — ½, между хордой и центром и вне сектора — 0; симметрия относительно 45°.
    #[test]
    fn arc_fill_coverage() {
        let arc = CircArc { oval: [20.0, 20.0, 80.0, 80.0], start: 0.0, sweep: 90.0 };
        let map = arc_map(arc, None, 100);
        let at = |x: usize, y: usize| map[y * 100 + x].unwrap_or(0.0);
        assert!((at(67, 67) - 1.0).abs() < 1e-6, "{}", at(67, 67));
        // центр (65.5, 64.5) на хорде x + y = 130
        // (нормированные координаты линейны по треугольнику: внешняя вершина сдвинута на ½ px
        // без изменения своей точки на окружности — отсюда допуск 0.05)
        assert!((at(65, 64) - 0.5).abs() < 0.05, "{}", at(65, 64));
        assert_eq!(at(55, 55), 0.0);
        assert_eq!(at(40, 40), 0.0);
        assert_eq!(at(60, 30), 0.0);
        // у окружности на 45°: покрытие r + ½ − d
        let d = 21.5f32 * std::f32::consts::SQRT_2;
        assert!((at(71, 71) - (30.5 - d)).abs() < 0.05, "{}", at(71, 71));
        for y in 0..100 {
            for x in 0..100 {
                assert!((at(x, y) - at(y, x)).abs() < 1e-3, "({x},{y}): {} {}", at(x, y), at(y, x));
            }
        }
    }

    /// Обводка полуокружности (r 30, ширина 10, butt): кольцо 25..35 только в нижней половине,
    /// у внешнего края — r + w/2 + ½ − d, центр и верх — 0; симметрия относительно вертикали через центр.
    #[test]
    fn arc_stroke_coverage() {
        let arc = CircArc { oval: [20.0, 20.0, 80.0, 80.0], start: 0.0, sweep: 180.0 };
        let map = arc_map(arc, Some(ArcStroke { half_width: 5.0, round: false }), 100);
        let at = |x: usize, y: usize| map[y * 100 + x].unwrap_or(0.0);
        assert!((at(50, 80) - 1.0).abs() < 1e-6);
        // внешний край кольца: r + w/2 + ½ − d
        let d = (0.25f32 + 34.5 * 34.5).sqrt();
        assert!((at(50, 84) - (35.5 - d)).abs() < 0.05, "{}", at(50, 84));
        assert_eq!(at(50, 50), 0.0);
        assert_eq!(at(50, 19), 0.0);
        for y in 0..100 {
            for x in 0..99 {
                // диагонали полосы зеркально не симметричны, а `circleEdge` внешних и внутренних
                // вершин масштабирован по-разному — отсюда допуск
                assert!((at(x, y) - at(99 - x, y)).abs() < 0.01, "({x},{y}): {} {}", at(x, y), at(99 - x, y));
            }
        }
    }

    /// Круглые концы обводки: покрытие за концом дуги в пределах полуширины.
    #[test]
    fn arc_round_cap() {
        let arc = CircArc { oval: [20.0, 20.0, 80.0, 80.0], start: 0.0, sweep: 90.0 };
        let butt = arc_map(arc, Some(ArcStroke { half_width: 5.0, round: false }), 100);
        let round = arc_map(arc, Some(ArcStroke { half_width: 5.0, round: true }), 100);
        // (80.5, 47.5): над началом дуги (80, 50), в 2.5 px от центра конца
        let i = 47 * 100 + 80;
        assert_eq!(butt[i].unwrap_or(0.0), 0.0);
        assert!((round[i].unwrap_or(0.0) - 1.0).abs() < 1e-6, "{:?}", round[i]);
    }

    /// Ожидания ниже — из формул `circular_arc_coverage_fn` в пикселях устройства: внутри — 1,
    /// у окружности — `R + ½ − d`, на секущей и на радиальной плоскости — расстояние + ½.
    fn near(got: f32, want: f32, tol: f32, what: &str) {
        assert!((got - want).abs() <= tol, "{what}: {got} != {want}");
    }

    /// Четверть круга (локально центр 0,0, r 30, 0°..90°) под зеркальной матрицей и под поворотом.
    /// Зеркало `(x, y) → (50 − y, 50 − x)` (det < 0, у Skia — обмен start/stop) переводит сегмент
    /// в верхний левый угол за хорду x + y = 70; поворот на 90° `(x, y) → (50 − y, 50 + x)` — в
    /// нижний левый за хорду x − y = −30. Без обмена у зеркала плоскость хорды смотрит к центру.
    #[test]
    fn arc_mirror_and_rotation() {
        let arc = CircArc { oval: [-30.0, -30.0, 30.0, 30.0], start: 0.0, sweep: 90.0 };
        let mirror = arc_map_m(arc, None, [0.0, -1.0, 50.0, -1.0, 0.0, 50.0], 100);
        let at = |x: usize, y: usize| mirror[y * 100 + x].unwrap_or(0.0);
        near(at(30, 30), 1.0, 1e-6, "mirror inside");
        near(at(40, 40), 0.0, 0.0, "mirror between chord and centre");
        near(at(60, 60), 0.0, 0.0, "mirror opposite");
        // центр (34.5, 35.5) на хорде
        near(at(34, 35), 0.5, 0.05, "mirror chord");
        // (28.5, 28.5) на 45°: d = 21.5·√2
        near(at(28, 28), 30.5 - 21.5 * std::f32::consts::SQRT_2, 0.05, "mirror circle");
        let rot = arc_map_m(arc, None, [0.0, -1.0, 50.0, 1.0, 0.0, 50.0], 100);
        let at = |x: usize, y: usize| rot[y * 100 + x].unwrap_or(0.0);
        near(at(30, 69), 1.0, 1e-6, "rotation inside");
        near(at(69, 30), 0.0, 0.0, "rotation opposite");
        near(at(40, 60), 0.0, 0.0, "rotation between chord and centre");
        near(at(34, 64), 0.5, 0.05, "rotation chord");
    }

    /// Отрицательный sweep (0°..−90°, центр 50,50, r 30): заливка — сегмент за хордой x − y = 30
    /// в верхнем правом углу; обводка butt (useCenter, обмен нормалей при sweep < 0) — кольцо
    /// 25..35 только между лучом +x и лучом вверх.
    #[test]
    fn arc_negative_sweep() {
        let arc = CircArc { oval: [20.0, 20.0, 80.0, 80.0], start: 0.0, sweep: -90.0 };
        let fill = arc_map(arc, None, 100);
        let at = |x: usize, y: usize| fill[y * 100 + x].unwrap_or(0.0);
        near(at(68, 31), 1.0, 1e-6, "fill inside");
        near(at(68, 68), 0.0, 0.0, "fill positive side");
        near(at(65, 35), 0.5, 0.05, "fill chord");
        let stroke = arc_map(arc, Some(ArcStroke { half_width: 5.0, round: false }), 100);
        let at = |x: usize, y: usize| stroke[y * 100 + x].unwrap_or(0.0);
        near(at(71, 28), 1.0, 1e-6, "ring at -45°");
        near(at(71, 71), 0.0, 0.0, "ring at 45°");
        near(at(28, 28), 0.0, 0.0, "ring at 225°");
        // по 2.5 px по обе стороны радиальных плоскостей начала (+x) и конца (вверх)
        near(at(82, 47), 1.0, 1e-6, "start plane inside");
        near(at(82, 52), 0.0, 0.0, "start plane outside");
        near(at(52, 18), 1.0, 1e-6, "end plane inside");
        near(at(47, 18), 0.0, 0.0, "end plane outside");
    }

    /// Обводка дуги больше 180°: объединение радиальных плоскостей (flags < 0). 0°..270° — нет
    /// только верхней правой четверти; 0°..−270° — нет только нижней правой.
    #[test]
    fn arc_union_over_180() {
        let stroke = Some(ArcStroke { half_width: 5.0, round: false });
        let ccw = arc_map(CircArc { oval: [20.0, 20.0, 80.0, 80.0], start: 0.0, sweep: 270.0 }, stroke, 100);
        let at = |x: usize, y: usize| ccw[y * 100 + x].unwrap_or(0.0);
        near(at(71, 71), 1.0, 1e-6, "45°");
        near(at(28, 71), 1.0, 1e-6, "135°");
        near(at(28, 28), 1.0, 1e-6, "225°");
        near(at(71, 28), 0.0, 0.0, "315°");
        near(at(82, 52), 1.0, 1e-6, "start plane inside");
        near(at(82, 47), 0.0, 0.0, "start plane outside");
        near(at(47, 18), 1.0, 1e-6, "end plane inside");
        near(at(52, 18), 0.0, 0.0, "end plane outside");
        let cw = arc_map(CircArc { oval: [20.0, 20.0, 80.0, 80.0], start: 0.0, sweep: -270.0 }, stroke, 100);
        let at = |x: usize, y: usize| cw[y * 100 + x].unwrap_or(0.0);
        near(at(71, 71), 0.0, 0.0, "cw 45°");
        near(at(71, 28), 1.0, 1e-6, "cw 315°");
        near(at(28, 71), 1.0, 1e-6, "cw 135°");
        near(at(28, 28), 1.0, 1e-6, "cw 225°");
    }

    /// Волосяная обводка (полуширина в устройстве ≈ 0 → ½): кольцо R ± ½ при любом масштабе,
    /// покрытие `sat(R + 1 − d) · sat(d − (R − 1))`; круглых концов нет (`halfWidth() > 0` ложно).
    #[test]
    fn arc_hairline() {
        let sat = |v: f32| v.clamp(0.0, 1.0);
        let want = |x: f32, y: f32| {
            let d = ((x + 0.5 - 50.0).powi(2) + (y + 0.5 - 50.0).powi(2)).sqrt();
            sat(31.0 - d) * sat(d - 29.0)
        };
        let hair = Some(ArcStroke { half_width: 0.0, round: true });
        for (oval, m) in [
            ([20.0, 20.0, 80.0, 80.0], [1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            ([10.0, 10.0, 40.0, 40.0], [2.0, 0.0, 0.0, 0.0, 2.0, 0.0]),
        ] {
            let map = arc_map_m(CircArc { oval, start: 0.0, sweep: 90.0 }, hair, m, 100);
            let at = |x: usize, y: usize| map[y * 100 + x].unwrap_or(0.0);
            for (x, y) in [(69, 69), (70, 71), (71, 71), (72, 72), (71, 70)] {
                near(at(x, y), want(x as f32, y as f32), 0.06, &format!("({x},{y}) m={m:?}"));
            }
            // ½ px над лучом начала, у конца дуги: без круглого конца — 0 (с ним было бы
            // ≈ 0.29 · ½: конец радиусом 1 px с центром (80, 50))
            near(at(79, 49), 0.0, 0.02, "no round cap");
            near(at(80, 49), 0.0, 0.02, "no round cap");
        }
    }

    /// Прямоугольник ветки четырёхугольника: покрытие края = расстояние до края + 0.5.
    #[test]
    fn rect_edge_coverage() {
        let rr = RRect { ltrb: [10.25, 10.0, 20.75, 20.0], xr: [0.0; 4], yr: [0.0; 4] };
        let frags = rrect_fill(&rr, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0], 32, 32);
        let at = |x: usize| {
            let v: Vec<f32> = frags.iter().filter(|f| f.0 == 15 * 32 + x).map(|f| f.1).collect();
            assert_eq!(v.len(), 1, "x={x}");
            v[0]
        };
        for (x, want) in [(9, 0.0), (10, 0.75), (15, 1.0), (20, 0.75)] {
            assert!((at(x) - want).abs() < 1e-5, "x={x}: {}", at(x));
        }
    }
}
