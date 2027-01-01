//! Разложение матрицы на перенос, масштаб, наклон, перспективу и поворот; смешение и сложение
//! разложений.
//!
//! Перенесено из эталонной версии Chromium (`versions.toml`, BSD-3-Clause), каталог
//! `ui/gfx/geometry/` (Copyright 2012-2022 The Chromium Authors): `matrix44.cc` (`Decompose`,
//! `Decompose2d`), `axis_transform2d.cc`, `transform.cc` (`Compose`, `Blend`, `Accumulate`),
//! `transform_util.cc`.

use super::rotation::Quaternion;
use crate::matrix::{Col, Transform, inverse_4x4, is_2d};

/// `gfx::DecomposedTransform`.
struct Decomposed {
    translate: [f64; 3],
    scale: [f64; 3],
    skew: [f64; 3],
    perspective: [f64; 4],
    quaternion: Quaternion,
}

impl Default for Decomposed {
    fn default() -> Self {
        Decomposed {
            translate: [0.0; 3],
            scale: [1.0; 3],
            skew: [0.0; 3],
            perspective: [0.0, 0.0, 0.0, 1.0],
            quaternion: Quaternion::IDENTITY,
        }
    }
}

/// `Transform::Blend`: от `from` к `to`; `None` — матрица вырождена.
pub(super) fn blend(from: &Transform, to: &Transform, progress: f64) -> Option<Transform> {
    let (to, from) = (decompose(to)?, decompose(from)?);
    let mix = |to: f64, from: f64| to * progress + from * (1.0 - progress);
    Some(compose(&Decomposed {
        translate: std::array::from_fn(|i| mix(to.translate[i], from.translate[i])),
        scale: std::array::from_fn(|i| mix(to.scale[i], from.scale[i])),
        skew: std::array::from_fn(|i| mix(to.skew[i], from.skew[i])),
        perspective: std::array::from_fn(|i| mix(to.perspective[i], from.perspective[i])),
        quaternion: from.quaternion.slerp(to.quaternion, progress),
    }))
}

/// `Transform::Accumulate`: масштаб и `w` перспективы складываются от единицы.
pub(super) fn accumulate(a: &Transform, b: &Transform) -> Option<Transform> {
    let (a, b) = (decompose(a)?, decompose(b)?);
    let mut perspective: [f64; 4] = std::array::from_fn(|i| a.perspective[i] + b.perspective[i]);
    perspective[3] -= 1.0;
    Some(compose(&Decomposed {
        translate: std::array::from_fn(|i| a.translate[i] + b.translate[i]),
        scale: std::array::from_fn(|i| a.scale[i] + b.scale[i] - 1.0),
        skew: std::array::from_fn(|i| a.skew[i] + b.skew[i]),
        perspective,
        quaternion: a.quaternion.mul(b.quaternion),
    }))
}

/// `Transform::Compose`.
fn compose(d: &Decomposed) -> Transform {
    let mut t = Transform::IDENTITY;
    for (i, &p) in d.perspective.iter().enumerate() {
        if p != if i == 3 { 1.0 } else { 0.0 } {
            t.set(i * 4 + 3, p);
        }
    }
    let [x, y, z] = d.translate.map(|v| v as f32);
    t.translate_3d(x, y, z);
    t.pre_concat(&rotation(d.quaternion));
    if d.skew != [0.0; 3] {
        t.apply_decomposed_skews(d.skew);
    }
    let [x, y, z] = d.scale.map(|v| v as f32);
    t.scale_3d(x, y, z);
    t
}

/// `Transform(const Quaternion&)`.
fn rotation(Quaternion { x, y, z, w }: Quaternion) -> Transform {
    Transform::Full([
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w), 0.0],
        [2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w), 0.0],
        [2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y), 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
}

/// `Transform::Decompose`.
fn decompose(t: &Transform) -> Option<Decomposed> {
    match t {
        Transform::Axis { .. } if !t.is_invertible() => None,
        Transform::Axis { scale: [sx, sy], translation: [tx, ty] } => {
            let translate = [f64::from(*tx), f64::from(*ty), 0.0];
            let (sx, sy) = (f64::from(*sx), f64::from(*sy));
            // Два отрицательных масштаба — поворот на 180°.
            Some(if sx >= 0.0 || sy >= 0.0 {
                Decomposed { translate, scale: [sx, sy, 1.0], ..Default::default() }
            } else {
                Decomposed {
                    translate,
                    scale: [-sx, -sy, 1.0],
                    quaternion: Quaternion { x: 0.0, y: 0.0, z: 1.0, w: 0.0 },
                    ..Default::default()
                }
            })
        }
        Transform::Full(m) if is_2d(m) => decompose_2d(m),
        Transform::Full(m) => decompose_3d(m),
    }
}

/// `Matrix44::Decompose2d`.
fn decompose_2d(m: &[Col; 4]) -> Option<Decomposed> {
    let ([mut m11, mut m12, ..], [mut m21, mut m22, ..]) = (m[0], m[1]);
    let determinant = m11 * m22 - m12 * m21;
    if determinant == 0.0 {
        return None;
    }
    let mut d = Decomposed { translate: [m[3][0], m[3][1], 0.0], ..Default::default() };
    if determinant < 0.0 {
        d.scale[if m11 < m22 { 0 } else { 1 }] = -1.0;
    }
    d.scale[0] *= (m11 * m11 + m12 * m12).sqrt();
    m11 /= d.scale[0];
    m12 /= d.scale[0];

    let scaled_shear = m11 * m21 + m12 * m22;
    m21 -= m11 * scaled_shear;
    m22 -= m12 * scaled_shear;

    d.scale[1] *= (m21 * m21 + m22 * m22).sqrt();
    d.skew[0] = scaled_shear / d.scale[1];

    let half = 0.5 * m12.atan2(m11);
    d.quaternion = Quaternion { x: 0.0, y: 0.0, z: half.sin(), w: half.cos() };
    Some(d)
}

/// `Matrix44::Decompose` объёмной матрицы.
fn decompose_3d(m: &[Col; 4]) -> Option<Decomposed> {
    if !m[3][3].is_normal() {
        return None;
    }
    let inverse_w = 1.0 / m[3][3];
    let mut c = m.map(|col| col.map(|v| v * inverse_w));
    let perspective = [c[0][3], c[1][3], c[2][3], 1.0];
    for (i, col) in c.iter_mut().enumerate() {
        col[3] = if i == 3 { 1.0 } else { 0.0 };
    }
    let inverse = inverse_4x4(&c)?;

    let mut d = Decomposed { translate: [c[3][0], c[3][1], c[3][2]], ..Default::default() };
    if perspective != [0.0, 0.0, 0.0, 1.0] {
        d.perspective = inverse.map(|col| (0..4).map(|i| perspective[i] * col[i]).sum());
    }

    let [mut c0, mut c1, mut c2] = [c[0], c[1], c[2]].map(|[x, y, z, _]| [x, y, z]);
    let epsilon_to_zero = |v: f64| if v.abs() < f64::from(f32::EPSILON) { 0.0 } else { v };

    d.scale[0] = extract_scale(&mut c0)?;
    d.skew[0] = epsilon_to_zero(dot(c0, c1));
    c1 = minus(c1, c0, d.skew[0]);

    d.scale[1] = extract_scale(&mut c1)?;
    d.skew[0] /= d.scale[1];

    d.skew[1] = epsilon_to_zero(dot(c0, c2));
    c2 = minus(c2, c0, d.skew[1]);
    d.skew[2] = epsilon_to_zero(dot(c1, c2));
    c2 = minus(c2, c1, d.skew[2]);

    d.scale[2] = extract_scale(&mut c2)?;
    d.skew[1] /= d.scale[2];
    d.skew[2] /= d.scale[2];

    // Зеркальная система координат: меняются знаки всех трёх масштабов.
    let cross = [
        c1[1] * c2[2] - c1[2] * c2[1],
        c1[2] * c2[0] - c1[0] * c2[2],
        c1[0] * c2[1] - c1[1] * c2[0],
    ];
    if dot(c0, cross) < 0.0 {
        d.scale = d.scale.map(|v| -v);
        [c0, c1, c2] = [c0, c1, c2].map(|col| col.map(|v| -v));
    }

    let trace = c0[0] + c1[1] + c2[2];
    let parts = |square: f64| {
        let r = square.sqrt();
        (0.5 * r, 0.5 / r)
    };
    d.quaternion = if 1.0 + trace > 0.001 {
        let (w, s) = parts(1.0 + trace);
        Quaternion { x: (c1[2] - c2[1]) * s, y: (c2[0] - c0[2]) * s, z: (c0[1] - c1[0]) * s, w }
    } else if c0[0] > c1[1] && c0[0] > c2[2] {
        let (x, s) = parts(1.0 + c0[0] - c1[1] - c2[2]);
        Quaternion { x, y: (c1[0] + c0[1]) * s, z: (c2[0] + c0[2]) * s, w: (c1[2] - c2[1]) * s }
    } else if c1[1] > c2[2] {
        let (y, s) = parts(1.0 - c0[0] + c1[1] - c2[2]);
        Quaternion { x: (c1[0] + c0[1]) * s, y, z: (c2[1] + c1[2]) * s, w: (c2[0] - c0[2]) * s }
    } else {
        let (z, s) = parts(1.0 - c0[0] - c1[1] + c2[2]);
        Quaternion { x: (c2[0] + c0[2]) * s, y: (c2[1] + c1[2]) * s, z, w: (c0[1] - c1[0]) * s }
    };
    Some(d)
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `a - b * k`.
fn minus(a: [f64; 3], b: [f64; 3], k: f64) -> [f64; 3] {
    std::array::from_fn(|i| a[i] - b[i] * k)
}

/// Длина столбца; сам он становится единичным. `None` — длина не нормальное число.
fn extract_scale(c: &mut [f64; 3]) -> Option<f64> {
    let scale = dot(*c, *c).sqrt();
    if !scale.is_normal() {
        return None;
    }
    let k = 1.0 / scale;
    *c = c.map(|v| v * k);
    Some(scale)
}
