// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (ui/gfx/geometry/):
//   transform.cc, axis_transform2d.h, matrix44.cc, sin_cos_degrees.h

//! `gfx::Transform`: матрица 4x4 двух видов. Масштаб со сдвигом хранится в `f32`, всё прочее —
//! в `f64`; вид виден странице в последних знаках элементов `DOMMatrix`.

use std::f64::consts::{FRAC_1_SQRT_2, PI};

pub(crate) type Col = [f64; 4];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Transform {
    /// `AxisTransform2d`.
    Axis { scale: [f32; 2], translation: [f32; 2] },
    /// `Matrix44` по столбцам.
    Full([Col; 4]),
}

const IDENTITY: [Col; 4] = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

fn add(a: Col, b: Col) -> Col {
    std::array::from_fn(|i| a[i] + b[i])
}

fn sub(a: Col, b: Col) -> Col {
    std::array::from_fn(|i| a[i] - b[i])
}

fn mul(a: Col, b: Col) -> Col {
    std::array::from_fn(|i| a[i] * b[i])
}

fn scaled(a: Col, k: f64) -> Col {
    a.map(|v| v * k)
}

fn swap_high_low(v: Col) -> Col {
    [v[2], v[3], v[0], v[1]]
}

fn swap_in_pairs(v: Col) -> Col {
    [v[1], v[0], v[3], v[2]]
}

/// `std::isnormal(static_cast<float>(determinant))`.
fn invertible(determinant: f64) -> bool {
    (determinant as f32).is_normal()
}

/// `SinCosDegrees`.
fn sin_cos_degrees(mut degrees: f64) -> (f64, f64) {
    if degrees > -90_000_000.0 && degrees < 90_000_000.0 {
        let n45 = degrees / 45.0;
        let mut octant = n45 as i32;
        if f64::from(octant) == n45 {
            const H: f64 = FRAC_1_SQRT_2;
            const TABLE: [(f64, f64); 8] =
                [(0.0, 1.0), (H, H), (1.0, 0.0), (H, -H), (0.0, -1.0), (-H, -H), (-1.0, 0.0), (-H, H)];
            return TABLE[(octant & 7) as usize];
        }
        if degrees < 0.0 {
            octant -= 1;
        }
        // Приведение к [0..45].
        degrees -= f64::from(octant) * 45.0;
        if octant & 1 != 0 {
            degrees = 45.0 - degrees;
        }
        let rad = deg_to_rad(degrees);
        let (mut s, mut c) = (rad.sin(), rad.cos());
        if (octant + 1) & 2 != 0 {
            std::mem::swap(&mut s, &mut c);
        }
        if octant & 4 != 0 {
            s = -s;
        }
        if (octant + 2) & 4 != 0 {
            c = -c;
        }
        return (s, c);
    }
    let rad = deg_to_rad(degrees % 360.0);
    (rad.sin(), rad.cos())
}

/// `base::DegToRad`.
fn deg_to_rad(v: f64) -> f64 {
    v * (PI / 180.0)
}

/// `base::RadToDeg`.
pub fn rad_to_deg(v: f64) -> f64 {
    v * (180.0 / PI)
}

pub(crate) fn is_2d(m: &[Col; 4]) -> bool {
    m[0][2] == 0.0
        && m[0][3] == 0.0
        && m[1][2] == 0.0
        && m[1][3] == 0.0
        && m[2] == IDENTITY[2]
        && m[3][2] == 0.0
        && m[3][3] == 1.0
}

/// `Matrix44::SetConcat`: `x * y`.
fn concat(x: &[Col; 4], y: &[Col; 4]) -> [Col; 4] {
    if is_2d(x) && is_2d(y) {
        let ([a, b, ..], [c, d, ..], [e, f, ..]) = (x[0], x[1], x[3]);
        let ([ya, yb, ..], [yc, yd, ..], [ye, yf, ..]) = (y[0], y[1], y[3]);
        return [
            [a * ya + c * yb, b * ya + d * yb, 0.0, 0.0],
            [a * yc + c * yd, b * yc + d * yd, 0.0, 0.0],
            IDENTITY[2],
            [a * ye + c * yf + e, b * ye + d * yf + f, 0.0, 1.0],
        ];
    }
    y.map(|c| add(add(add(scaled(x[0], c[0]), scaled(x[1], c[1])), scaled(x[2], c[2])), scaled(x[3], c[3])))
}

/// `Matrix44::GetInverse`.
fn inverse(m: &[Col; 4]) -> Option<[Col; 4]> {
    if is_2d(m) {
        let ([a, b, ..], [c, d, ..], [e, f, ..]) = (m[0], m[1], m[3]);
        let determinant = a * d - b * c;
        if !invertible(determinant) {
            return None;
        }
        let k = 1.0 / determinant;
        return Some([
            [d * k, -b * k, 0.0, 0.0],
            [-c * k, a * k, 0.0, 0.0],
            IDENTITY[2],
            [(c * f - d * e) * k, (b * e - a * f) * k, 0.0, 1.0],
        ]);
    }
    inverse_4x4(m)
}

/// `InverseWithDouble4Cols`: порядок действий задаёт последние знаки результата.
pub(crate) fn inverse_4x4(m: &[Col; 4]) -> Option<[Col; 4]> {
    // У r1 и r3 половины переставлены.
    let r0 = [m[0][0], m[1][0], m[2][0], m[3][0]];
    let r1 = [m[2][1], m[3][1], m[0][1], m[1][1]];
    let mut r2 = [m[0][2], m[1][2], m[2][2], m[3][2]];
    let r3 = [m[2][3], m[3][3], m[0][3], m[1][3]];

    let mut t = swap_in_pairs(mul(r2, r3));
    let mut c0 = mul(r1, t);
    let mut c1 = mul(r0, t);
    t = swap_high_low(t);
    c0 = sub(mul(r1, t), c0);
    c1 = swap_high_low(sub(mul(r0, t), c1));

    t = swap_in_pairs(mul(r1, r2));
    c0 = add(c0, mul(r3, t));
    let mut c3 = mul(r0, t);
    t = swap_high_low(t);
    c0 = sub(c0, mul(r3, t));
    c3 = swap_high_low(sub(mul(r0, t), c3));

    t = swap_in_pairs(mul(swap_high_low(r1), r3));
    r2 = swap_high_low(r2);
    c0 = add(c0, mul(r2, t));
    let mut c2 = mul(r0, t);
    t = swap_high_low(t);
    c0 = sub(c0, mul(r2, t));

    let d = mul(r0, c0);
    let determinant = d[0] + d[1] + d[2] + d[3];
    if !invertible(determinant) {
        return None;
    }

    c2 = swap_high_low(sub(mul(r0, t), c2));

    t = swap_in_pairs(mul(r0, r1));
    c2 = add(mul(r3, t), c2);
    c3 = sub(mul(r2, t), c3);
    t = swap_high_low(t);
    c2 = sub(mul(r3, t), c2);
    c3 = sub(c3, mul(r2, t));

    t = swap_in_pairs(mul(r0, r3));
    c1 = sub(c1, mul(r2, t));
    c2 = add(mul(r1, t), c2);
    t = swap_high_low(t);
    c1 = add(mul(r2, t), c1);
    c2 = sub(c2, mul(r1, t));

    t = swap_in_pairs(mul(r0, r2));
    c1 = add(mul(r3, t), c1);
    c3 = sub(c3, mul(r1, t));
    t = swap_high_low(t);
    c1 = sub(c1, mul(r3, t));
    c3 = add(mul(r1, t), c3);

    Some([c0, c1, c2, c3].map(|c| scaled(c, 1.0 / determinant)))
}

impl Transform {
    pub const IDENTITY: Transform = Transform::Axis { scale: [1.0; 2], translation: [0.0; 2] };

    /// `Affine`: сразу полный вид.
    pub fn affine([a, b, c, d, e, f]: [f64; 6]) -> Transform {
        Transform::Full([[a, b, 0.0, 0.0], [c, d, 0.0, 0.0], IDENTITY[2], [e, f, 0.0, 1.0]])
    }

    /// `ColMajor`.
    pub fn col_major(v: [f64; 16]) -> Transform {
        Transform::Full(std::array::from_fn(|c| std::array::from_fn(|r| v[c * 4 + r])))
    }

    pub(crate) fn full(&self) -> [Col; 4] {
        match *self {
            Transform::Axis { scale: [sx, sy], translation: [tx, ty] } => [
                [f64::from(sx), 0.0, 0.0, 0.0],
                [0.0, f64::from(sy), 0.0, 0.0],
                IDENTITY[2],
                [f64::from(tx), f64::from(ty), 0.0, 1.0],
            ],
            Transform::Full(m) => m,
        }
    }

    fn ensure_full(&mut self) -> &mut [Col; 4] {
        if let Transform::Axis { .. } = self {
            *self = Transform::Full(self.full());
        }
        match self {
            Transform::Full(m) => m,
            Transform::Axis { .. } => unreachable!("вид только что заменён"),
        }
    }

    /// `GetColMajor`.
    pub fn elements(&self) -> [f64; 16] {
        let m = self.full();
        std::array::from_fn(|i| m[i / 4][i % 4])
    }

    /// `set_rc`: элемент с номером `i` по столбцам; вид становится полным.
    pub fn set(&mut self, i: usize, v: f64) {
        self.ensure_full()[i / 4][i % 4] = v;
    }

    /// `Is2dTransform`.
    pub(crate) fn is_2d(&self) -> bool {
        is_2d(&self.full())
    }

    /// `IsInvertible`.
    pub(crate) fn is_invertible(&self) -> bool {
        self.inverse().is_some()
    }

    /// `Matrix44::ApplyDecomposedSkews`.
    pub(crate) fn apply_decomposed_skews(&mut self, [xy, xz, yz]: [f64; 3]) {
        let m = self.ensure_full();
        let [c0, c1, c2, _] = *m;
        m[1] = add(c1, scaled(c0, xy));
        m[2] = add(add(scaled(c0, xz), scaled(c1, yz)), c2);
    }

    pub fn is_identity(&self) -> bool {
        self.full() == IDENTITY
    }

    pub fn translate(&mut self, x: f32, y: f32) {
        match self {
            Transform::Axis { scale, translation } => {
                translation[0] += x * scale[0];
                translation[1] += y * scale[1];
            }
            Transform::Full(m) => {
                m[3] = add(add(scaled(m[0], f64::from(x)), scaled(m[1], f64::from(y))), m[3]);
            }
        }
    }

    pub fn translate_3d(&mut self, x: f32, y: f32, z: f32) {
        if z == 0.0 {
            return self.translate(x, y);
        }
        let m = self.ensure_full();
        let plane = add(scaled(m[0], f64::from(x)), scaled(m[1], f64::from(y)));
        m[3] = add(add(plane, scaled(m[2], f64::from(z))), m[3]);
    }

    pub fn scale(&mut self, x: f32, y: f32) {
        match self {
            Transform::Axis { scale, .. } => {
                scale[0] *= x;
                scale[1] *= y;
            }
            Transform::Full(m) => {
                m[0] = scaled(m[0], f64::from(x));
                m[1] = scaled(m[1], f64::from(y));
            }
        }
    }

    pub fn scale_3d(&mut self, x: f32, y: f32, z: f32) {
        if z == 1.0 {
            return self.scale(x, y);
        }
        let m = self.ensure_full();
        m[0] = scaled(m[0], f64::from(x));
        m[1] = scaled(m[1], f64::from(y));
        m[2] = scaled(m[2], f64::from(z));
    }

    /// Поворот столбцов `i` и `j` (`RotateAbout…AxisSinCos`).
    fn rotate_cols(&mut self, i: usize, j: usize, sin: f64, cos: f64) {
        let m = self.ensure_full();
        let (a, b) = (m[i], m[j]);
        m[i] = add(scaled(a, cos), scaled(b, sin));
        m[j] = sub(scaled(b, cos), scaled(a, sin));
    }

    pub fn rotate_about_x(&mut self, degrees: f64) {
        self.rotate_unit([1.0, 0.0, 0.0], sin_cos_degrees(degrees));
    }

    pub fn rotate_about_y(&mut self, degrees: f64) {
        self.rotate_unit([0.0, 1.0, 0.0], sin_cos_degrees(degrees));
    }

    pub fn rotate_about_z(&mut self, degrees: f64) {
        self.rotate_unit([0.0, 0.0, 1.0], sin_cos_degrees(degrees));
    }

    /// `RotateAbout(x, y, z, degrees)`.
    pub fn rotate_about(&mut self, axis: [f64; 3], degrees: f64) {
        let [x, y, z] = axis;
        let square_length = x * x + y * y + z * z;
        if square_length == 0.0 {
            return;
        }
        let axis = if square_length == 1.0 {
            axis
        } else {
            let k = 1.0 / square_length.sqrt();
            axis.map(|v| v * k)
        };
        self.rotate_unit(axis, sin_cos_degrees(degrees));
    }

    /// `Matrix44::RotateUnitSinCos`; нулевой угол вида не меняет.
    fn rotate_unit(&mut self, [x, y, z]: [f64; 3], (s, c): (f64, f64)) {
        if s == 0.0 && c == 1.0 {
            return;
        }
        if z == 1.0 {
            return self.rotate_cols(0, 1, s, c);
        }
        if y == 1.0 {
            return self.rotate_cols(2, 0, s, c);
        }
        if x == 1.0 {
            return self.rotate_cols(1, 2, s, c);
        }
        let k = 1.0 - c;
        let (xs, ys, zs) = (x * s, y * s, z * s);
        let (xk, yk, zk) = (x * k, y * k, z * k);
        let (xyk, yzk, zxk) = (x * yk, y * zk, z * xk);
        let r = [
            [x * xk + c, xyk + zs, zxk - ys, 0.0],
            [xyk - zs, y * yk + c, yzk + xs, 0.0],
            [zxk + ys, yzk - xs, z * zk + c, 0.0],
            IDENTITY[3],
        ];
        let m = self.ensure_full();
        *m = concat(m, &r);
    }

    /// `Skew`: углы в градусах.
    pub fn skew(&mut self, x: f64, y: f64) {
        if x == 0.0 && y == 0.0 {
            return;
        }
        let (tx, ty) = (deg_to_rad(x).tan(), deg_to_rad(y).tan());
        let m = self.ensure_full();
        let (c0, c1) = (m[0], m[1]);
        m[0] = add(c0, scaled(c1, ty));
        m[1] = add(c1, scaled(c0, tx));
    }

    /// `ApplyPerspectiveDepth`.
    pub fn perspective(&mut self, depth: f64) {
        if depth != 0.0 {
            let m = self.ensure_full();
            m[2] = add(m[2], scaled(m[3], -1.0 / depth));
        }
    }

    /// `PreConcat` и `operator*`: `self * other`.
    pub fn pre_concat(&mut self, other: &Transform) {
        match (*self, *other) {
            (_, Transform::Axis { scale, translation }) => {
                self.translate(translation[0], translation[1]);
                self.scale(scale[0], scale[1]);
            }
            (Transform::Axis { scale, translation }, Transform::Full(mut m)) => {
                post_scale(&mut m, scale.map(f64::from));
                post_translate(&mut m, translation.map(f64::from));
                *self = Transform::Full(m);
            }
            (Transform::Full(x), Transform::Full(y)) => *self = Transform::Full(concat(&x, &y)),
        }
    }

    /// `GetInverse`.
    pub fn inverse(&self) -> Option<Transform> {
        match self {
            Transform::Axis { scale: [sx, sy], translation: [tx, ty] } => {
                if !(sx * sy).is_normal() {
                    return None;
                }
                let scale = [1.0 / sx, 1.0 / sy];
                Some(Transform::Axis { scale, translation: [tx * -scale[0], ty * -scale[1]] })
            }
            Transform::Full(m) => inverse(m).map(Transform::Full),
        }
    }
}

/// `Matrix44::PostScale`.
fn post_scale(m: &mut [Col; 4], s: [f64; 2]) {
    for (r, s) in s.into_iter().enumerate() {
        if s != 1.0 {
            for c in m.iter_mut() {
                c[r] *= s;
            }
        }
    }
}

/// `Matrix44::PostTranslate`.
fn post_translate(m: &mut [Col; 4], d: [f64; 2]) {
    let perspective = m[0][3] != 0.0 || m[1][3] != 0.0 || m[2][3] != 0.0 || m[3][3] != 1.0;
    for (r, d) in d.into_iter().enumerate() {
        if !perspective {
            m[3][r] += d;
        } else if d != 0.0 {
            for c in m.iter_mut() {
                c[r] += c[3] * d;
            }
        }
    }
}
