// Copyright 2022 Google LLC (TessellateStrokesRenderStep.cpp, LinearTolerances.h, FixedCountBufferUtils.h)
// Copyright 2021 Google LLC (PatchWriter.h, Tessellation.cpp)
// Copyright 2020 Google LLC (WangsFormula.h)
// Copyright 2006 The Android Open Source Project (SkGeometry.cpp)
// Copyright (c) 2011 Google Inc. All rights reserved. (LICENSE Skia; sksl_graphite_vert.sksl)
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
// Перенесено из Skia m157 (skia-bindings 0.157.0): src/gpu/graphite/render/TessellateStrokesRenderStep.cpp,
// src/gpu/tessellate (PatchWriter.h, WangsFormula.h, LinearTolerances.h, FixedCountBufferUtils.h,
// Tessellation.{h,cpp}), src/core/SkGeometry.cpp, tessellate_stroked_curve в
// src/sksl/sksl_graphite_vert.sksl.

//! Обводка пути Graphite в MSAA 4x: `TessellateStrokesRenderStep` (Device::chooseMSAARenderer —
//! обводка → `tessellatedStrokes`). CPU-часть — `writeVertices` с `PatchWriter` (отложенный первый
//! патч контура, стыки, концы, разрезы по формуле Ванга), вершинный шейдер
//! `tessellate_stroked_curve` во float32 (явные `fma` шейдера — `mul_add`), полоса из
//! `2·min(requiredStrokeEdges, 16383)` вершин на экземпляр. Треугольники растеризуются по правилам
//! D3D11 на четырёх выборках MSAA 4x (вершины с точностью 1/256 пикселя, правило «верх-лево»).
//! Шаг без `kAllowsSelfIntersection` пишет глубину с `LESS` (Renderer.cpp:58-61): выборка
//! закрашивается не больше раза за рисование, покрытие — объединение треугольников.

use skia_safe as sk;
use sk::paint::{Cap, Join};
use sk::PathVerb as Verb;

type P = [f32; 2];

/// `skgpu::tess::kPrecision`.
const PRECISION: f32 = 4.0;
/// `kMaxParametricSegments_p4` = (1 << kMaxResolveLevel)^4, `kMaxResolveLevel` = 5.
const MAX_PARAMETRIC_SEGMENTS_P4: f32 = 32.0 * 32.0 * 32.0 * 32.0;
/// `kMaxSegmentsPerCurve_p4` = 1024^4.
const MAX_SEGMENTS_PER_CURVE_P4: f32 = 1024.0 * 1024.0 * 1024.0 * 1024.0;
/// `FixedCountStrokes::kMaxEdges` = 2^14 − 1 (и `maxEdges` шейдера).
const MAX_EDGES: i32 = (1 << 14) - 1;
const CUBIC: f32 = 0.0;
const CONIC: f32 = 1.0;
/// Выборки D3D11 MSAA 4x в 1/256 пикселя от центра (стандартный шаблон, 1/16 · 16).
const SAMPLES: [(i64, i64); 4] = [(-32, -96), (96, -32), (-96, 32), (32, 96)];

fn add(a: P, b: P) -> P {
    [a[0] + b[0], a[1] + b[1]]
}
fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}
fn scale(a: P, s: f32) -> P {
    [a[0] * s, a[1] * s]
}
fn dot(a: P, b: P) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}
fn cross(a: P, b: P) -> f32 {
    a[0] * b[1] - a[1] * b[0]
}
/// `mix` PatchWriter и `unchecked_mix` SkGeometry: `(b − a)·T + a`.
fn mix(a: P, b: P, t: f32) -> P {
    [(b[0] - a[0]) * t + a[0], (b[1] - a[1]) * t + a[1]]
}
/// `$unchecked_mix` шейдера: `fma(b − a, T, a)`.
fn fmix(a: P, b: P, t: f32) -> P {
    [(b[0] - a[0]).mul_add(t, a[0]), (b[1] - a[1]).mul_add(t, a[1])]
}
/// `sign` GLSL/HLSL: ±0 → 0.
fn sign(x: f32) -> f32 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// Стиль обводки `StrokeStyle` (src/gpu/graphite/DrawParams.h:33-41): половина ширины и `joinLimit`
/// (> 0 — miter, 0 — bevel, < 0 — round).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Style {
    pub half_width: f32,
    pub join_limit: f32,
    pub cap: Cap,
}

impl Style {
    pub fn new(width: f32, miter_limit: f32, join: Join, cap: Cap) -> Style {
        let join_limit = match join {
            Join::Miter => miter_limit.max(0.0),
            Join::Bevel => 0.0,
            Join::Round => -1.0,
        };
        Style { half_width: (0.5 * width).max(0.0), join_limit, cap }
    }
}

/// Преобразование рисования: аффинная матрица `[sx, kx, tx, ky, sy, ty]` и `maxScaleFactor`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Xform {
    pub m: [f32; 6],
    pub max_scale: f32,
}

impl Xform {
    /// `affineMatrix * v` шейдера и `VectorXform` (столбцы `(m00, m10)`, `(m01, m11)`).
    fn vec(&self, v: P) -> P {
        [self.m[0] * v[0] + self.m[1] * v[1], self.m[3] * v[0] + self.m[4] * v[1]]
    }
}

/// Патч: 4 точки (у коники `p3 = {w, ∞}`) и точка стыка `prevPoint`.
#[derive(Clone, Copy, Debug, Default)]
struct Patch {
    p: [P; 4],
    join: P,
}

// ---- WangsFormula.h ----

fn root4(x: f32) -> f32 {
    x.sqrt().sqrt()
}

fn quadratic_p4(p0: P, p1: P, p2: P, xf: &Xform) -> f32 {
    let v = xf.vec([-2.0 * p1[0] + p0[0] + p2[0], -2.0 * p1[1] + p0[1] + p2[1]]);
    // length_term_p2<2>(4) = (4·1/64)·16
    (v[0] * v[0] + v[1] * v[1]) * 1.0
}

fn cubic_p4(p0: P, p1: P, p2: P, p3: P, xf: &Xform) -> f32 {
    let v0 = xf.vec([-2.0 * p1[0] + p0[0] + p2[0], -2.0 * p1[1] + p0[1] + p2[1]]);
    let v1 = xf.vec([-2.0 * p2[0] + p1[0] + p3[0], -2.0 * p2[1] + p1[1] + p3[1]]);
    // length_term_p2<3>(4) = (9·4/64)·16
    (v0[0] * v0[0] + v0[1] * v0[1]).max(v1[0] * v1[0] + v1[1] * v1[1]) * 9.0
}

fn conic_p2(p0: P, p1: P, p2: P, w: f32, xf: &Xform) -> f32 {
    let (p0, p1, p2) = (xf.vec(p0), xf.vec(p1), xf.vec(p2));
    let c = [
        0.5 * (p0[0].min(p1[0]).min(p2[0]) + p0[0].max(p1[0]).max(p2[0])),
        0.5 * (p0[1].min(p1[1]).min(p2[1]) + p0[1].max(p1[1]).max(p2[1])),
    ];
    let (p0, p1, p2) = (sub(p0, c), sub(p1, c), sub(p2, c));
    let max_len = dot(p0, p0).max(dot(p1, p1).max(dot(p2, p2))).sqrt();
    let k = -2.0 * w;
    let dp = [k * p1[0] + p0[0] + p2[0], k * p1[1] + p0[1] + p2[1]];
    let dw = (-2.0 * w + 2.0).abs();
    let rp_minus_1 = (max_len * PRECISION - 1.0).max(0.0);
    let numer = dot(dp, dp).sqrt() * PRECISION + rp_minus_1 * dw;
    let denom = 4.0 * w.min(1.0);
    numer / denom
}

// ---- LinearTolerances.h / Tessellation.h ----

/// `CalcNumRadialSegmentsPerRadian`.
fn radial_segments_per_radian(r: f32) -> f32 {
    let cos_theta = 1.0 - (1.0 / PRECISION) / r;
    0.5 / cos_theta.max(-1.0).acos()
}

/// `LinearTolerances::setStroke` (радиальные сегменты на радиан, рёбра стыка) для стиля и масштаба.
fn stroke_tolerances(style: &Style, max_scale: f32) -> (f32, i32) {
    let r = if style.half_width == 0.0 { 0.5 } else { style.half_width * max_scale };
    let per_rad = radial_segments_per_radian(r);
    let mut joins = if style.join_limit > 0.0 { 4 } else { 3 };
    if style.join_limit < 0.0 && per_rad > 0.0 {
        joins += (per_rad * std::f32::consts::PI).ceil() as i32 - 1;
    }
    (per_rad, joins)
}

/// `LinearTolerances::requiredStrokeEdges`.
fn required_stroke_edges(n4: f32, per_rad: f32, joins: i32) -> i32 {
    let radial = ((per_rad * std::f32::consts::PI).ceil() as i32).max(1);
    let parametric = root4(n4).ceil() as i32;
    joins + radial + parametric
}

// ---- SkGeometry.cpp ----

/// `SkFindBisector`.
fn find_bisector(a: P, b: P) -> P {
    let v = if dot(a, b) >= 0.0 {
        [a, b]
    } else if cross(a, b) >= 0.0 {
        [[-a[1], a[0]], [b[1], -b[0]]]
    } else {
        [[a[1], -a[0]], [-b[1], b[0]]]
    };
    let inv = v.map(|v| 1.0 / (v[0] * v[0] + v[1] * v[1]).sqrt());
    [v[0][0] * inv[0] + v[1][0] * inv[1], v[0][1] * inv[0] + v[1][1] * inv[1]]
}

/// `SkFindQuadMidTangent`.
fn quad_mid_tangent(p: &[P; 3]) -> f32 {
    let tan0 = sub(p[1], p[0]);
    let tan1 = sub(p[2], p[1]);
    let bisector = find_bisector(tan0, [-tan1[0], -tan1[1]]);
    let t = dot(tan0, bisector) / dot(sub(tan0, tan1), bisector);
    if t > 0.0 && t < 1.0 { t } else { 0.5 }
}

/// `SkEvalQuadAt` через `SkQuadCoeff`.
fn eval_quad(p: &[P; 3], t: f32) -> P {
    let f = |i: usize| {
        let a = p[2][i] - (p[1][i] + p[1][i]) + p[0][i];
        let b = (p[1][i] - p[0][i]) + (p[1][i] - p[0][i]);
        (a * t + b) * t + p[0][i]
    };
    [f(0), f(1)]
}

/// `solve_quadratic_equation_for_midtangent`.
fn solve_midtangent(a: f32, b: f32, c: f32) -> f32 {
    let discr = b * b - 4.0 * a * c;
    let q = -0.5 * (b + discr.sqrt().copysign(b));
    let qa5 = -0.5 * q * a;
    let t = if (q * q + qa5).abs() < (a * c + qa5).abs() { q / a } else { c / q };
    if t > 0.0 && t < 1.0 { t } else { 0.5 }
}

/// `SkConic::findMidTangent`.
fn conic_mid_tangent(p: &[P; 3], w: f32) -> f32 {
    let tan0 = sub(p[1], p[0]);
    let tan1 = sub(p[2], p[1]);
    let bisector = find_bisector(tan0, [-tan1[0], -tan1[1]]);
    let p20 = sub(p[2], p[0]);
    let p10 = sub(p[1], p[0]);
    let a = scale(p20, w - 1.0);
    let b = sub(p20, scale(p10, w * 2.0));
    let c = scale(p10, w);
    solve_midtangent(dot(bisector, a), dot(bisector, b), dot(bisector, c))
}

/// `SkConic::evalAt` через `SkConicCoeff`.
fn eval_conic(p: &[P; 3], w: f32, t: f32) -> P {
    let p1w = scale(p[1], w);
    let db = (w - 1.0) + (w - 1.0);
    let da = 0.0 - db;
    let denom = (da * t + db) * t + 1.0;
    let f = |i: usize| {
        let a = p[2][i] - (p1w[i] + p1w[i]) + p[0][i];
        let b = (p1w[i] - p[0][i]) + (p1w[i] - p[0][i]);
        ((a * t + b) * t + p[0][i]) / denom
    };
    [f(0), f(1)]
}

/// `ConicHasCusp` (Tessellation.h:131).
fn conic_has_cusp(p: &[P; 3]) -> bool {
    let a = sub(p[1], p[0]);
    let b = sub(p[2], p[1]);
    cross(a, b) == 0.0 && dot(a, b) < 0.0
}

/// `SkChopCubicAt(src, dst[7], t)`.
fn chop_cubic_at(src: &[P; 4], t: f32) -> [P; 7] {
    if t == 1.0 {
        return [src[0], src[1], src[2], src[3], src[3], src[3], src[3]];
    }
    let ab = mix(src[0], src[1], t);
    let bc = mix(src[1], src[2], t);
    let cd = mix(src[2], src[3], t);
    let abc = mix(ab, bc, t);
    let bcd = mix(bc, cd, t);
    let abcd = mix(abc, bcd, t);
    [src[0], ab, abc, abcd, bcd, cd, src[3]]
}

/// `SkChopCubicAt(src, dst[10], t0, t1)`.
fn chop_cubic_at2(src: &[P; 4], t0: f32, t1: f32) -> [P; 10] {
    if t1 == 1.0 {
        let d = chop_cubic_at(src, t0);
        return [d[0], d[1], d[2], d[3], d[4], d[5], d[6], src[3], src[3], src[3]];
    }
    let lane = |t: f32| {
        let ab = mix(src[0], src[1], t);
        let bc = mix(src[1], src[2], t);
        let cd = mix(src[2], src[3], t);
        let abc = mix(ab, bc, t);
        let bcd = mix(bc, cd, t);
        (ab, bc, cd, abc, bcd, mix(abc, bcd, t))
    };
    let lo = lane(t0);
    let hi = lane(t1);
    let middle = [mix(lo.3, lo.4, t1), mix(hi.3, hi.4, t0)];
    [src[0], lo.0, lo.3, lo.5, middle[0], middle[1], hi.5, hi.4, hi.2, src[3]]
}

/// `FindCubicConvex180Chops` (Tessellation.cpp:207-350): точки разреза и признак острия.
fn find_cubic_convex_180_chops(pts: &[P; 4]) -> (Vec<f32>, bool) {
    const EPS: f32 = 1.0 / 2048.0;
    const ONE_MINUS_2_EPS: u32 = (127 << 23) - 2 * (1 << (24 - 11));
    let inside = |root: f32| (root - EPS).to_bits() < ONE_MINUS_2_EPS;
    let [p0, p1, p2, p3] = *pts;
    let c = sub(p1, p0);
    let d = sub(p2, p1);
    let e = sub(p3, p0);
    let b = sub(d, c);
    let a = [-3.0 * d[0] + e[0], -3.0 * d[1] + e[1]];
    let mut a_ = cross(a, b);
    let b_ = cross(a, c);
    let mut c_ = cross(b, c);
    let mut b_over_minus_2 = -0.5 * b_;
    let mut discr_over_4 = b_over_minus_2 * b_over_minus_2 - a_ * c_;
    let mut cusp_threshold = a_ * (EPS / 2.0);
    cusp_threshold *= cusp_threshold;
    if discr_over_4 < -cusp_threshold {
        let root = c_ / b_over_minus_2;
        return if inside(root) { (vec![root], false) } else { (Vec::new(), false) };
    }
    let are_cusps = discr_over_4 <= cusp_threshold;
    if are_cusps {
        if a_ != 0.0 || b_over_minus_2 != 0.0 || c_ != 0.0 {
            let root = b_over_minus_2 / a_;
            return if inside(root) { (vec![root], true) } else { (Vec::new(), true) };
        }
        let p20 = sub(p2, p0);
        let tan0 = [if c[0] != 0.0 { c[0] } else { p20[0] }, if c[1] != 0.0 { c[1] } else { p20[1] }];
        a_ = dot(tan0, a);
        b_over_minus_2 = -dot(tan0, b);
        c_ = dot(tan0, c);
        discr_over_4 = b_over_minus_2 * b_over_minus_2 - a_ * c_;
        if discr_over_4 < -cusp_threshold {
            return (Vec::new(), true);
        }
        discr_over_4 = discr_over_4.max(0.0);
    }
    let q = discr_over_4.sqrt().copysign(b_over_minus_2) + b_over_minus_2;
    let roots = [q / a_, c_ / q];
    let ok = roots.map(|r| r > EPS && r < 1.0 - EPS);
    if ok[0] {
        if ok[1] && roots[0] != roots[1] {
            let (x, y) = if roots[0] > roots[1] { (roots[1], roots[0]) } else { (roots[0], roots[1]) };
            return (vec![x, y], are_cusps);
        }
        return (vec![roots[0]], are_cusps);
    }
    if ok[1] {
        return (vec![roots[1]], are_cusps);
    }
    (Vec::new(), are_cusps)
}

// ---- PatchWriter.h (TrackJoinControlPoints, ReplicateLineEndPoints) ----

fn tangent_point(p0: P, p1: P, p2: P, p3: P) -> P {
    if p0 != p1 {
        p1
    } else if p2 != p1 {
        p2
    } else {
        p3
    }
}

struct Writer {
    xf: Xform,
    /// `fTolerances.numParametricSegments_p4()`.
    n4: f32,
    /// Накопленное `DynamicInstancesPatchAllocator` (максимум по записанным патчам).
    max_n4: f32,
    patches: Vec<Patch>,
    /// `fJoin`.
    join: P,
    /// `DeferredPatch`.
    d_curve: f32,
    d_n4: f32,
    d_data: Patch,
    first: P,
    last: P,
}

impl Writer {
    fn new(xf: Xform) -> Writer {
        Writer {
            xf,
            n4: 1.0,
            max_n4: 1.0,
            patches: Vec::new(),
            join: [0.0; 2],
            d_curve: -1.0,
            d_n4: -1.0,
            d_data: Patch::default(),
            first: [0.0; 2],
            last: [0.0; 2],
        }
    }

    /// `fPatchAllocator.append(fTolerances)`.
    fn append(&mut self, p: Patch) {
        if self.n4 > self.max_n4 {
            self.max_n4 = self.n4;
        }
        self.patches.push(p);
    }

    fn write_patch(&mut self, p0: P, p1: P, p2: P, p3: P, curve: f32) {
        self.d_curve = curve;
        let last = if curve == CUBIC { p3 } else { p2 };
        if p0 == p1 && p1 == p2 && p2 == last {
            return;
        }
        let patch = Patch { p: [p0, p1, p2, p3], join: self.join };
        if self.d_n4 < 0.0 {
            self.d_curve = curve;
            self.d_n4 = self.n4;
            self.d_data = patch;
        } else {
            self.append(patch);
        }
        self.last = last;
        self.join = tangent_point(last, p2, p1, p0);
    }

    fn cubic_patch(&mut self, p0: P, p1: P, p2: P, p3: P) {
        self.write_patch(p0, p1, p2, p3, CUBIC);
    }

    fn quad_patch(&mut self, p0: P, p1: P, p2: P) {
        let k = 2.0 / 3.0;
        self.cubic_patch(p0, mix(p0, p1, k), mix(p2, p1, k), p2);
    }

    fn conic_patch(&mut self, p0: P, p1: P, p2: P, w: f32) {
        self.write_patch(p0, p1, p2, [w, f32::INFINITY], CONIC);
    }

    fn account_for_curve(&mut self, n4: f32) -> i32 {
        if n4 <= MAX_PARAMETRIC_SEGMENTS_P4 {
            self.n4 = if 1.0 < n4 { n4 } else { 1.0 };
            0
        } else {
            self.n4 = MAX_PARAMETRIC_SEGMENTS_P4;
            let n = if MAX_SEGMENTS_PER_CURVE_P4 < n4 { MAX_SEGMENTS_PER_CURVE_P4 } else { n4 };
            root4(n / MAX_PARAMETRIC_SEGMENTS_P4).ceil() as i32
        }
    }

    fn write_cubic(&mut self, p: &[P]) {
        let (p0, p1, p2, p3) = (p[0], p[1], p[2], p[3]);
        let n4 = cubic_p4(p0, p1, p2, p3, &self.xf);
        let n = self.account_for_curve(n4);
        if n != 0 {
            self.chop_cubics(p0, p1, p2, p3, n);
        } else {
            self.cubic_patch(p0, p1, p2, p3);
        }
    }

    fn write_quadratic(&mut self, p: &[P; 3]) {
        let n4 = quadratic_p4(p[0], p[1], p[2], &self.xf);
        let n = self.account_for_curve(n4);
        if n != 0 {
            self.chop_quads(p[0], p[1], p[2], n);
        } else {
            self.quad_patch(p[0], p[1], p[2]);
        }
    }

    fn write_conic(&mut self, p: &[P; 3], w: f32) {
        let n2 = conic_p2(p[0], p[1], p[2], w, &self.xf);
        let n = self.account_for_curve(n2 * n2);
        if n != 0 {
            self.chop_conics(p[0], p[1], p[2], w, n);
        } else {
            self.conic_patch(p[0], p[1], p[2], w);
        }
    }

    fn write_line(&mut self, p0: P, p1: P) {
        self.n4 = 1.0;
        self.cubic_patch(p0, p0, p1, p1);
    }

    fn write_circle(&mut self, p: P) {
        self.n4 = 1.0;
        self.append(Patch { p: [p; 4], join: p });
    }

    fn write_square(&mut self, p: P, join_to: Option<P>) {
        self.n4 = 1.0;
        self.append(Patch { p: [p, p, p, [1.0, f32::INFINITY]], join: join_to.unwrap_or(p) });
    }

    fn chop_quads(&mut self, mut p0: P, mut p1: P, p2: P, mut n: i32) {
        while n >= 3 {
            let (t1, t2) = (1.0 / n as f32, 2.0 / n as f32);
            let ab = [mix(p0, p1, t1), mix(p0, p1, t2)];
            let bc = [mix(p1, p2, t1), mix(p1, p2, t2)];
            let abc = [mix(ab[0], bc[0], t1), mix(ab[1], bc[1], t2)];
            let k = 2.0 / 3.0;
            let u = [(t2 - t1) * k + t1, (t1 - t2) * k + t2];
            let middle = [mix(ab[0], bc[0], u[0]), mix(ab[1], bc[1], u[1])];
            self.quad_patch(p0, ab[0], abc[0]);
            self.cubic_patch(abc[0], middle[0], middle[1], abc[1]);
            (p0, p1) = (abc[1], bc[1]);
            n -= 2;
        }
        if n == 2 {
            let ab = scale(add(p0, p1), 0.5);
            let bc = scale(add(p1, p2), 0.5);
            let abc = scale(add(ab, bc), 0.5);
            self.quad_patch(p0, ab, abc);
            self.quad_patch(abc, bc, p2);
        } else {
            self.quad_patch(p0, p1, p2);
        }
    }

    fn chop_conics(&mut self, p0: P, p1: P, p2: P, w: f32, mut n: i32) {
        type H = [f32; 3];
        let hmix = |a: H, b: H, t: f32| [(b[0] - a[0]) * t + a[0], (b[1] - a[1]) * t + a[1], (b[2] - a[2]) * t + a[2]];
        let proj = |h: H| [h[0] / h[2], h[1] / h[2]];
        let mut h0: H = [p0[0], p0[1], 1.0];
        let mut h1: H = [p1[0] * w, p1[1] * w, w];
        let h2: H = [p2[0], p2[1], 1.0];
        while n >= 2 {
            let t = 1.0 / n as f32;
            let ab = hmix(h0, h1, t);
            let bc = hmix(h1, h2, t);
            let abc = hmix(ab, bc, t);
            self.conic_patch(proj(h0), proj(ab), proj(abc), ab[2] / (h0[2] * abc[2]).sqrt());
            (h0, h1) = (abc, bc);
            n -= 1;
        }
        self.conic_patch(proj(h0), proj(h1), [h2[0], h2[1]], h1[2] / h0[2].sqrt());
    }

    fn chop_cubics(&mut self, mut p0: P, mut p1: P, mut p2: P, p3: P, mut n: i32) {
        while n >= 3 {
            let (t1, t2) = (1.0 / n as f32, 2.0 / n as f32);
            let ab = [mix(p0, p1, t1), mix(p0, p1, t2)];
            let bc = [mix(p1, p2, t1), mix(p1, p2, t2)];
            let cd = [mix(p2, p3, t1), mix(p2, p3, t2)];
            let abc = [mix(ab[0], bc[0], t1), mix(ab[1], bc[1], t2)];
            let bcd = [mix(bc[0], cd[0], t1), mix(bc[1], cd[1], t2)];
            let abcd = [mix(abc[0], bcd[0], t1), mix(abc[1], bcd[1], t2)];
            let middle = [mix(abc[0], bcd[0], t2), mix(abc[1], bcd[1], t1)];
            self.cubic_patch(p0, ab[0], abc[0], abcd[0]);
            self.cubic_patch(abcd[0], middle[0], middle[1], abcd[1]);
            (p0, p1, p2) = (abcd[1], bcd[1], cd[1]);
            n -= 2;
        }
        if n == 2 {
            let ab = scale(add(p0, p1), 0.5);
            let bc = scale(add(p1, p2), 0.5);
            let cd = scale(add(p2, p3), 0.5);
            let abc = scale(add(ab, bc), 0.5);
            let bcd = scale(add(bc, cd), 0.5);
            let abcd = scale(add(abc, bcd), 0.5);
            self.cubic_patch(p0, ab, abc, abcd);
            self.cubic_patch(abcd, bcd, cd, p3);
        } else {
            self.cubic_patch(p0, p1, p2, p3);
        }
    }

    /// `writeDeferredStrokePatch(moveTo, cap)`.
    fn deferred_stroke_patch(&mut self, move_to: P, cap: Option<Cap>) {
        if self.d_n4 > 0.0 {
            let join = match cap {
                None => self.join,
                Some(cap) => {
                    match cap {
                        Cap::Round => {
                            self.write_circle(self.last);
                            self.write_circle(self.first);
                        }
                        Cap::Square => {
                            self.write_square(self.last, Some(self.join));
                            let d = self.d_data.p;
                            let last = if self.d_curve == CUBIC { d[3] } else { d[2] };
                            let cap_pt = tangent_point(d[0], d[1], d[2], last);
                            self.write_square(d[0], Some(cap_pt));
                        }
                        Cap::Butt => {}
                    }
                    self.first
                }
            };
            let mut patch = self.d_data;
            patch.join = join;
            self.n4 = self.d_n4;
            self.append(patch);
        } else if self.d_curve >= 0.0 {
            match cap {
                Some(Cap::Round) => self.write_circle(self.first),
                Some(Cap::Square) => self.write_square(self.first, None),
                _ => {}
            }
        }
        self.d_curve = -1.0;
        self.d_n4 = -1.0;
        self.first = move_to;
        self.last = move_to;
    }

    /// `closeDeferredStrokePatch(cap)`.
    fn close_deferred_stroke_patch(&mut self, cap: Cap) {
        self.write_line(self.last, self.first);
        if self.d_n4 > 0.0 {
            self.deferred_stroke_patch(self.first, None);
        } else {
            self.deferred_stroke_patch(self.first, Some(cap));
        }
    }
}

/// `TessellateStrokesRenderStep::writeVertices`: патчи пути и число рёбер на экземпляр.
fn write_vertices(path: &sk::Path, style: &Style, xf: Xform) -> (Vec<Patch>, i32) {
    let mut w = Writer::new(xf);
    let pts: Vec<P> = path.points().iter().map(|p| [p.x, p.y]).collect();
    let weights = path.conic_weights();
    let (mut i, mut k) = (0usize, 0usize);
    let cap = style.cap;
    for verb in path.verbs() {
        match verb {
            Verb::Move => {
                w.deferred_stroke_patch(pts[i], Some(cap));
                i += 1;
            }
            Verb::Close => w.close_deferred_stroke_patch(cap),
            Verb::Line => {
                w.write_line(pts[i - 1], pts[i]);
                i += 1;
            }
            Verb::Quad | Verb::Conic => {
                let p = [pts[i - 1], pts[i], pts[i + 1]];
                let weight = if *verb == Verb::Conic {
                    k += 1;
                    Some(weights[k - 1])
                } else {
                    None
                };
                if conic_has_cusp(&p) {
                    let cusp = match weight {
                        None => eval_quad(&p, quad_mid_tangent(&p)),
                        Some(cw) => eval_conic(&p, cw, conic_mid_tangent(&p, cw)),
                    };
                    w.write_circle(cusp);
                    w.write_line(p[0], cusp);
                    w.write_line(cusp, p[2]);
                } else {
                    match weight {
                        None => w.write_quadratic(&p),
                        Some(cw) => w.write_conic(&p, cw),
                    }
                }
                i += 2;
            }
            Verb::Cubic => {
                let p = [pts[i - 1], pts[i], pts[i + 1], pts[i + 2]];
                let (t, cusps) = find_cubic_convex_180_chops(&p);
                match t.len() {
                    0 => w.write_cubic(&p),
                    1 => {
                        let mut c = chop_cubic_at(&p, t[0]);
                        if cusps {
                            w.write_circle(c[3]);
                            c[2] = c[3];
                            c[4] = c[3];
                        }
                        w.write_cubic(&c[0..4]);
                        w.write_cubic(&c[3..7]);
                    }
                    _ => {
                        let c = chop_cubic_at2(&p, t[0], t[1]);
                        if cusps {
                            w.write_circle(c[3]);
                            w.write_circle(c[6]);
                            w.write_line(c[0], c[3]);
                            w.write_line(c[3], c[6]);
                            w.write_line(c[6], c[9]);
                        } else {
                            w.write_cubic(&c[0..4]);
                            w.write_cubic(&c[3..7]);
                            w.write_cubic(&c[6..10]);
                        }
                    }
                }
                i += 3;
            }
        }
    }
    w.deferred_stroke_patch([0.0; 2], Some(cap));
    let (per_rad, joins) = stroke_tolerances(style, xf.max_scale);
    let edges = required_stroke_edges(w.max_n4, per_rad, joins).min(MAX_EDGES);
    (w.patches, edges)
}

// ---- sksl_graphite_vert.sksl ----

fn wangs_formula_cubic(p0: P, p1: P, p2: P, p3: P, xf: &Xform) -> f32 {
    let fd = |a: P, b: P, c: P| {
        xf.vec([(-2.0f32).mul_add(b[0], c[0]) + a[0], (-2.0f32).mul_add(b[1], c[1]) + a[1]])
    };
    let d0 = fd(p0, p1, p2);
    let d1 = fd(p1, p2, p3);
    let m = dot(d0, d0).max(dot(d1, d1));
    // kLengthTerm = (3·2/8)·4
    (3.0 * m.sqrt()).sqrt().ceil().max(1.0)
}

fn wangs_formula_conic(p0: P, p1: P, p2: P, w: f32) -> f32 {
    let c = [
        (p0[0].min(p1[0]).min(p2[0]) + p0[0].max(p1[0]).max(p2[0])) * 0.5,
        (p0[1].min(p1[1]).min(p2[1]) + p0[1].max(p1[1]).max(p2[1])) * 0.5,
    ];
    let (p0, p1, p2) = (sub(p0, c), sub(p1, c), sub(p2, c));
    let m = dot(p0, p0).max(dot(p1, p1)).max(dot(p2, p2)).sqrt();
    let k = -2.0 * w;
    let dp = [k.mul_add(p1[0], p0[0]) + p2[0], k.mul_add(p1[1], p0[1]) + p2[1]];
    let dw = (-2.0f32).mul_add(w, 2.0).abs();
    let rp_minus_1 = m.mul_add(PRECISION, -1.0).max(0.0);
    let numer = dot(dp, dp).sqrt() * PRECISION + rp_minus_1 * dw;
    let denom = 4.0 * w.min(1.0);
    (numer / denom).sqrt().ceil().max(1.0)
}

fn normalize(v: P) -> P {
    scale(v, 1.0 / dot(v, v).sqrt())
}

fn robust_normalize_diff(a: P, b: P) -> P {
    let diff = sub(a, b);
    if diff == [0.0, 0.0] {
        [0.0, 0.0]
    } else {
        let inv_mag = 1.0 / diff[0].abs().max(diff[1].abs());
        normalize(scale(diff, inv_mag))
    }
}

fn cosine_between_unit_vectors(a: P, b: P) -> f32 {
    dot(a, b).clamp(-1.0, 1.0)
}

fn miter_extent(cos_theta: f32, miter_limit: f32) -> f32 {
    let x = cos_theta.mul_add(0.5, 0.5);
    if x * miter_limit * miter_limit >= 1.0 { 1.0 / x.sqrt() } else { x.sqrt() }
}

/// `tessellate_stroked_curve`: позиция вершины `edgeID` в устройстве.
fn tessellate_stroked_curve(edge_id: f32, max_edges: f32, xf: &Xform, patch: &Patch, style: &Style) -> P {
    let [mut p0, mut p1, mut p2, mut p3] = patch.p;
    let mut last_cp = patch.join;
    let mut w = -1.0f32;
    // curve_type_using_inf_support (sksl_graphite_vert.sksl:15-19): p23 = (p2, p3), z = p3.x, w = p3.y
    if p3[0].is_infinite() || p3[1].is_infinite() {
        w = p3[0];
        p3 = p2;
    }
    let mut n_param = if w < 0.0 {
        if p0 == p1 && p2 == p3 { 1.0 } else { wangs_formula_cubic(p0, p1, p2, p3, xf) }
    } else if p0 == p1 || p1 == p2 {
        1.0
    } else {
        wangs_formula_conic(xf.vec(p0), xf.vec(p1), xf.vec(p2), w)
    };
    let mut radius = style.half_width;
    let mut join_type = style.join_limit;
    let hairline = style.half_width == 0.0;
    let per_rad;
    if hairline {
        per_rad = radial_segments_per_radian(0.5);
        radius = 0.5;
    } else {
        per_rad = radial_segments_per_radian(xf.max_scale * style.half_width);
    }
    if hairline {
        p0 = xf.vec(p0);
        p1 = xf.vec(p1);
        p2 = xf.vec(p2);
        p3 = xf.vec(p3);
        last_cp = xf.vec(last_cp);
    }
    let mut tan0 = robust_normalize_diff(if p0 == p1 { if p1 == p2 { p3 } else { p2 } } else { p1 }, p0);
    let mut tan1 = robust_normalize_diff(p3, if p3 == p2 { if p2 == p1 { p0 } else { p1 } } else { p2 });
    let mut prev_tan = robust_normalize_diff(p0, last_cp);
    if tan0 == [0.0, 0.0] {
        join_type = 0.0;
        if w < 0.0 {
            tan0 = [1.0, 0.0];
            tan1 = [-1.0, 0.0];
        } else {
            w = -1.0;
            tan0 = prev_tan;
            tan1 = prev_tan;
            if prev_tan == [0.0, 0.0] {
                p2 = add(p0, scale([1.0, 0.0], radius));
                p3 = p2;
                p0 = sub(p0, scale([1.0, 0.0], radius));
                p1 = p0;
                prev_tan = [1.0, 0.0];
                tan0 = prev_tan;
                tan1 = prev_tan;
            } else {
                p2 = add(p0, scale(prev_tan, radius));
                p3 = p2;
            }
        }
    }
    let n_edges_join = if join_type >= 0.0 {
        sign(join_type) + (1.0 + 2.0)
    } else {
        let join_rads = cosine_between_unit_vectors(prev_tan, tan0).acos();
        let n = (join_rads * per_rad).ceil().max(1.0);
        (n + 2.0).min(max_edges - 2.0)
    };
    let mut turn = cross(sub(p2, p0), sub(p3, p1));
    let mut combined = edge_id.abs() - n_edges_join;
    if combined < 0.0 {
        tan1 = tan0;
        if last_cp != p0 {
            tan0 = prev_tan;
        }
        turn = cross(tan0, tan1);
    }
    let cos_theta = cosine_between_unit_vectors(tan0, tan1);
    let mut rotation = cos_theta.acos();
    if turn < 0.0 {
        rotation = -rotation;
    }
    let n_radial;
    let mut outset = sign(edge_id);
    if combined < 0.0 {
        n_radial = n_edges_join - 2.0;
        n_param = 1.0;
        p1 = p0;
        p2 = p0;
        p3 = p0;
        combined += n_radial + 1.0;
        if combined < 0.0 {
            combined = 0.0;
        } else {
            let sin_epsilon = 1e-2;
            let nearly_parallel = turn.abs() * (1.0 / (dot(tan0, tan0) * dot(tan1, tan1)).sqrt()) < sin_epsilon;
            if !nearly_parallel || dot(tan0, tan1) < 0.0 {
                outset = if turn < 0.0 { outset.min(0.0) } else { outset.max(0.0) };
            }
        }
    } else {
        let max_combined = max_edges - n_edges_join - 1.0;
        n_radial = (rotation.abs() * per_rad).ceil().max(1.0).min(max_combined);
        n_param = n_param.min(max_combined - n_radial + 1.0);
    }
    let rads_per_segment = rotation / n_radial;
    let n_combined = n_param + n_radial - 1.0;
    let is_final = combined >= n_combined;
    if combined > n_combined {
        outset = 0.0;
    }
    if edge_id.abs() == 2.0 && join_type > 0.0 {
        outset *= miter_extent(cos_theta, join_type);
    }
    let (tangent, mut coord);
    if combined != 0.0 && !is_final {
        let (a, b);
        let mut c = sub(p1, p0);
        let d = sub(p3, p0);
        if w >= 0.0 {
            c = scale(c, w);
            b = sub(scale(d, 0.5), c);
            a = scale(d, w - 1.0);
            p1 = scale(p1, w);
        } else {
            let e = sub(p2, p1);
            b = sub(e, c);
            a = [(-3.0f32).mul_add(e[0], d[0]), (-3.0f32).mul_add(e[1], d[1])];
        }
        let b_ = scale(b, n_param * 2.0);
        let c_ = scale(c, n_param * n_param);
        let mut last_param = 0.0f32;
        let max_param = (n_param - 1.0).min(combined);
        let neg_abs_rads = -rads_per_segment.abs();
        let max_rotation0 = (1.0 + combined) * rads_per_segment.abs();
        let mut exp = 32.0f32;
        while exp >= 1.0 {
            let test = last_param + exp;
            if test <= max_param {
                let mut tt = [test.mul_add(a[0], b_[0]), test.mul_add(a[1], b_[1])];
                tt = [test.mul_add(tt[0], c_[0]), test.mul_add(tt[1], c_[1])];
                let cos_rotation = dot(normalize(tt), tan0);
                let max_rotation = test.mul_add(neg_abs_rads, max_rotation0).min(std::f32::consts::PI);
                if cos_rotation >= max_rotation.cos() {
                    last_param = test;
                }
            }
            exp *= 0.5;
        }
        let parametric_t = last_param / n_param;
        let last_radial = combined - last_param;
        let angle0 = tan0[0].clamp(-1.0, 1.0).acos();
        let angle0 = if tan0[1] >= 0.0 { angle0 } else { -angle0 };
        let radial_angle = last_radial.mul_add(rads_per_segment, angle0);
        let mut tg = [radial_angle.cos(), radial_angle.sin()];
        let norm = [-tg[1], tg[0]];
        let (qa, b_over_2, qc) = (dot(norm, a), dot(norm, b), dot(norm, c));
        let discr_over_4 = (b_over_2 * b_over_2 - qa * qc).max(0.0);
        let mut q = discr_over_4.sqrt();
        if b_over_2 > 0.0 {
            q = -q;
        }
        q -= b_over_2;
        let qa5 = -0.5 * q * qa;
        let root = if q.mul_add(q, qa5).abs() < qa.mul_add(qc, qa5).abs() { (q, qa) } else { (qc, q) };
        let radial_t = if last_radial != 0.0 && root.1 != 0.0 { (root.0 / root.1).clamp(0.0, 1.0) } else { 0.0 };
        let t = parametric_t.max(radial_t);
        let ab = fmix(p0, p1, t);
        let bc = fmix(p1, p2, t);
        let cd = fmix(p2, p3, t);
        let abc = fmix(ab, bc, t);
        let bcd = fmix(bc, cd, t);
        let abcd = fmix(abc, bcd, t);
        let u = (w - 1.0).mul_add(t, 1.0);
        let v = w + 1.0 - u;
        let uv = (v - u).mul_add(t, u);
        if t != radial_t {
            tg = if w >= 0.0 {
                robust_normalize_diff(scale(bc, u), scale(ab, v))
            } else {
                robust_normalize_diff(bcd, abc)
            };
        }
        tangent = tg;
        coord = if w >= 0.0 { [abc[0] / uv, abc[1] / uv] } else { abcd };
    } else {
        tangent = if combined == 0.0 { tan0 } else { tan1 };
        coord = if combined == 0.0 { p0 } else { p3 };
    }
    let ortho = [tangent[1], -tangent[0]];
    coord = add(coord, scale(ortho, radius * outset));
    let t = [xf.m[2], xf.m[5]];
    if hairline { add(coord, t) } else { add(xf.vec(coord), t) }
}

// ---- растеризация ----

/// Треугольник по правилам D3D11 на выборках MSAA 4x: бит `j` пикселя — выборка `SAMPLES[j]`.
fn raster_triangle(t: [P; 3], width: usize, height: usize, bits: &mut [u8]) {
    if t.iter().any(|p| !p[0].is_finite() || !p[1].is_finite()) {
        return;
    }
    let fix = |v: f32| (f64::from(v) * 256.0).round() as i128;
    let mut pa = [fix(t[0][0]), fix(t[0][1])];
    let mut pb = [fix(t[1][0]), fix(t[1][1])];
    let pc = [fix(t[2][0]), fix(t[2][1])];
    let area = (pb[0] - pa[0]) * (pc[1] - pa[1]) - (pb[1] - pa[1]) * (pc[0] - pa[0]);
    if area == 0 {
        return;
    }
    if area < 0 {
        std::mem::swap(&mut pa, &mut pb);
    }
    // Рёбра против часовой (y вниз): E(s) >= 0 внутри; «верх-лево» — по знаку коэффициентов.
    let coef = [(pb, pc), (pc, pa), (pa, pb)].map(|(p, q)| {
        let (ea, eb) = (p[1] - q[1], q[0] - p[0]);
        (ea, eb, p[0] * q[1] - p[1] * q[0], ea > 0 || (ea == 0 && eb > 0))
    });
    let lo = |i: usize| pa[i].min(pb[i]).min(pc[i]);
    let hi = |i: usize| pa[i].max(pb[i]).max(pc[i]);
    // Выборка пикселя `x`: `256·x + 128 + o`, |o| <= 96.
    let range = |i: usize, n: usize| {
        let a = (lo(i) - 224).div_euclid(256).max(0);
        let b = (hi(i) - 32).div_euclid(256).min(n as i128 - 1);
        (a, b)
    };
    let (x0, x1) = range(0, width);
    let (y0, y1) = range(1, height);
    for py in y0..=y1 {
        for px in x0..=x1 {
            let mut m = 0u8;
            for (j, &(ox, oy)) in SAMPLES.iter().enumerate() {
                let s = [px * 256 + 128 + i128::from(ox), py * 256 + 128 + i128::from(oy)];
                let inside = coef.iter().all(|&(ea, eb, ec, tl)| {
                    let e = ea * s[0] + eb * s[1] + ec;
                    e > 0 || (e == 0 && tl)
                });
                if inside {
                    m |= 1 << j;
                }
            }
            if m != 0 {
                bits[py as usize * width + px as usize] |= m;
            }
        }
    }
}

/// Покрытие выборок MSAA 4x обводкой пути (`bits`: `width × height`, бит `j` — выборка `j`).
pub(crate) fn coverage(path: &sk::Path, style: &Style, xf: Xform, width: usize, height: usize, bits: &mut [u8]) {
    let (patches, edges) = write_vertices(path, style, xf);
    let mut strip = Vec::with_capacity(2 * edges.max(0) as usize);
    for patch in &patches {
        strip.clear();
        for vid in 0..2 * edges {
            let e = (vid >> 1) as f32;
            let edge_id = if vid & 1 != 0 { -e } else { e };
            strip.push(tessellate_stroked_curve(edge_id, MAX_EDGES as f32, &xf, patch, style));
        }
        for t in strip.windows(3) {
            raster_triangle([t[0], t[1], t[2]], width, height, bits);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> Xform {
        Xform { m: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0], max_scale: 1.0 }
    }

    fn count(bits: &[u8]) -> u32 {
        bits.iter().map(|b| b.count_ones()).sum()
    }

    /// Ванг: квадратичная разность кубики (0,0),(0,10),(10,10),(10,0): |p0 − 2p1 + p2|² = 200, ×9;
    /// рёбра по `requiredStrokeEdges` для r = 2, miter: 4 + ceil(π·per_rad) + ceil(1800^¼).
    #[test]
    fn wang_edges() {
        let p = [[0.0, 0.0], [0.0, 10.0], [10.0, 10.0], [10.0, 0.0]];
        let n4 = cubic_p4(p[0], p[1], p[2], p[3], &identity());
        assert_eq!(n4, 1800.0);
        let style = Style::new(4.0, 10.0, Join::Miter, Cap::Butt);
        let (per_rad, joins) = stroke_tolerances(&style, 1.0);
        assert_eq!(joins, 4);
        let expect_rad = (std::f32::consts::PI * 0.5 / (1.0f32 - 0.125).acos()).ceil() as i32;
        assert_eq!(required_stroke_edges(n4, per_rad, joins), 4 + expect_rad + 7);
        // Шейдер: ceil(sqrt(3·sqrt(200))) = 7 (= ceil(1800^¼)).
        assert_eq!(wangs_formula_cubic(p[0], p[1], p[2], p[3], &identity()), 7.0);
    }

    /// Miter-стык под прямым углом: ребро 2 полосы второго отрезка уходит на r·√2 по биссектрисе.
    #[test]
    fn miter_point() {
        let style = Style::new(4.0, 10.0, Join::Miter, Cap::Butt);
        // Отрезок (10,0) → (10,10), предыдущий шёл вдоль +x из (0,0).
        let patch = Patch { p: [[10.0, 0.0], [10.0, 0.0], [10.0, 10.0], [10.0, 10.0]], join: [0.0, 0.0] };
        let outer = tessellate_stroked_curve(2.0, MAX_EDGES as f32, &identity(), &patch, &style);
        assert!((outer[0] - 12.0).abs() < 1e-5 && (outer[1] + 2.0).abs() < 1e-5, "{outer:?}");
        let inner = tessellate_stroked_curve(-2.0, MAX_EDGES as f32, &identity(), &patch, &style);
        assert!((inner[0] - 10.0).abs() < 1e-6 && (inner[1] - 0.0).abs() < 1e-6, "{inner:?}");
    }

    /// «Верх-лево»: выборка на левом ребре закрашивается, на правом — нет.
    #[test]
    fn top_left_samples() {
        // Прямоугольник x ∈ [0.375, 0.875], по y — оба ряда пикселей.
        let (l, r) = (0.375f32, 0.875f32);
        let mut bits = vec![0u8; 4];
        let q = [[l, -1.0], [r, -1.0], [r, 2.0], [l, 2.0]];
        raster_triangle([q[0], q[1], q[2]], 2, 2, &mut bits);
        raster_triangle([q[0], q[2], q[3]], 2, 2, &mut bits);
        // Выборки пикселя 0 по x: 0.375 (j=0), 0.875 (j=1), 0.125 (j=2), 0.625 (j=3).
        // Левое ребро x = 0.375 — включено; правое x = 0.875 — исключено.
        assert_eq!(bits[0], 0b1001);
        assert_eq!(bits[2], 0b1001);
        assert_eq!(bits[1], 0);
    }

    /// Круглый конец точки: `writeCircle` — круг радиуса r из радиальных сегментов.
    #[test]
    fn round_cap_dot() {
        let style = Style::new(20.0, 10.0, Join::Miter, Cap::Round);
        let mut b = sk::PathBuilder::new();
        b.move_to((32.0, 32.0));
        b.line_to((32.0, 32.0));
        let path = b.detach();
        let mut bits = vec![0u8; 64 * 64];
        coverage(&path, &style, identity(), 64, 64, &mut bits);
        // Вписанный n-угольник: n = 2·ceil(π·per_rad), площадь n/2 · r² · sin(2π/n).
        let (per_rad, _) = stroke_tolerances(&style, 1.0);
        let n = 2.0 * (std::f32::consts::PI * per_rad).ceil();
        let expect = n / 2.0 * 100.0 * (std::f32::consts::TAU / n).sin();
        let area = count(&bits) as f32 / 4.0;
        assert!((area - expect).abs() < expect * 0.015, "{area} vs {expect}");
    }

    /// Обводка отрезка butt-концом: прямоугольник 20×4 — ровно 80 пикселей по 4 выборки.
    #[test]
    fn butt_line_rect() {
        let style = Style::new(4.0, 10.0, Join::Miter, Cap::Butt);
        let mut b = sk::PathBuilder::new();
        b.move_to((10.0, 10.0));
        b.line_to((30.0, 10.0));
        let path = b.detach();
        let mut bits = vec![0u8; 40 * 20];
        coverage(&path, &style, identity(), 40, 20, &mut bits);
        assert_eq!(count(&bits), 80 * 4);
        assert!(bits[10 * 40 + 10] == 0b1111 && bits[11 * 40 + 29] == 0b1111 && bits[12 * 40 + 20] == 0);
    }

    /// Разрезы кубики с петлёй/перегибом: корни в (ε, 1 − ε), по возрастанию.
    #[test]
    fn convex_180_chops() {
        // Симметричная кубика с остриём в t = 0.5.
        let (t, cusps) = find_cubic_convex_180_chops(&[[0.0, 0.0], [10.0, 10.0], [0.0, 10.0], [10.0, 0.0]]);
        assert!(cusps && t.len() == 1 && (t[0] - 0.5).abs() < 1e-6, "{t:?} {cusps}");
        // Дуга меньше 180° — без разрезов.
        let (t, _) = find_cubic_convex_180_chops(&[[0.0, 0.0], [0.0, 10.0], [10.0, 10.0], [10.0, 0.0]]);
        assert!(t.is_empty());
    }
}
