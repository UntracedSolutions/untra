//! Вращение вокруг оси и кватернионы для интерполяции `rotate` и функций `rotate*()`.
//!
//! Перенесено из эталонной версии Chromium (`versions.toml`, BSD-3-Clause):
//! `third_party/blink/renderer/platform/transforms/rotation.{h,cc}` и
//! `ui/gfx/geometry/quaternion.{h,cc}`, `vector3d_f.cc` (Copyright 2012-2017 The Chromium
//! Authors). Ось — `float`, угол — `double`, как там.

/// `kAngleEpsilon` (rotation.cc:34).
const ANGLE_EPSILON: f64 = 1e-4;

/// Поворот: ось и угол в градусах (`blink::Rotation`). Значение по умолчанию — нулевая ось и
/// нулевой угол (`Rotation()`).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(super) struct Rotation {
    pub axis: [f32; 3],
    pub angle: f64,
}

/// `Vector3dF::LengthSquared`.
fn length_squared(v: [f32; 3]) -> f64 {
    v.iter().map(|&c| f64::from(c) * f64::from(c)).sum()
}

/// `NormalizeAxis` (rotation.cc:43): у вырожденной оси направление произвольно — `z`.
fn normalize(axis: [f32; 3]) -> [f32; 3] {
    // `Vector3dF::GetNormalized` (vector3d_f.cc:73).
    const EPSILON: f64 = 1.0e-6;
    let squared = length_squared(axis);
    if squared < EPSILON * EPSILON {
        return [0.0, 0.0, 1.0];
    }
    let inverse = squared.sqrt() as f32;
    axis.map(|c| c / inverse)
}

impl Rotation {
    /// `Rotation::GetCommonAxis` (rotation.cc:61-114): общая ось и углы обоих вокруг неё. Нулевая
    /// ось сильнее нулевого угла: ось при нулевом угле видна странице.
    fn common_axis(a: Rotation, b: Rotation) -> Option<([f32; 3], f64, f64)> {
        let no_axis = |r: Rotation| r.axis == [0.0; 3];
        let (zero_a, zero_b) = if no_axis(a) || no_axis(b) {
            (no_axis(a), no_axis(b))
        } else {
            (a.angle.abs() < ANGLE_EPSILON, b.angle.abs() < ANGLE_EPSILON)
        };
        match (zero_a, zero_b) {
            (true, true) => return Some(([0.0, 0.0, 1.0], 0.0, 0.0)),
            (true, false) => return Some((normalize(b.axis), 0.0, b.angle)),
            (false, true) => return Some((normalize(a.axis), a.angle, 0.0)),
            (false, false) => {}
        }
        let dot = f64::from(a.axis[0] * b.axis[0] + a.axis[1] * b.axis[1] + a.axis[2] * b.axis[2]);
        if dot < 0.0 {
            return None;
        }
        let error = (1.0 - (dot * dot) / (length_squared(a.axis) * length_squared(b.axis))).abs();
        (error <= ANGLE_EPSILON).then(|| (normalize(a.axis), a.angle, b.angle))
    }

    /// `Rotation::Slerp` (rotation.cc:116-130).
    pub fn slerp(from: Rotation, to: Rotation, progress: f64) -> Rotation {
        if let Some((axis, a, b)) = Self::common_axis(from, to) {
            return Rotation { axis, angle: a + (b - a) * progress };
        }
        Quaternion::of(from).slerp(Quaternion::of(to), progress).rotation()
    }

    /// `Rotation::Add` (rotation.cc:132-148).
    pub fn add(a: Rotation, b: Rotation) -> Rotation {
        if let Some((axis, a, b)) = Self::common_axis(a, b) {
            return Rotation { axis, angle: a + b };
        }
        let q = Quaternion::of(a).mul(Quaternion::of(b));
        // Из двух равных поворотов — с меньшим углом.
        if q.w < 0.0 { q.flip() } else { q }.rotation()
    }
}

/// `gfx::Quaternion`.
#[derive(Clone, Copy)]
pub(super) struct Quaternion {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub w: f64,
}

impl Quaternion {
    pub const IDENTITY: Quaternion = Quaternion { x: 0.0, y: 0.0, z: 0.0, w: 1.0 };

    /// `kEpsilon` (quaternion.cc).
    const EPSILON: f64 = 1e-5;

    /// `ComputeQuaternion` (rotation.cc:36) и `Quaternion::FromAxisAngle` (quaternion.cc:59).
    fn of(r: Rotation) -> Quaternion {
        let [x, y, z] = r.axis.map(f64::from);
        let angle = r.angle.to_radians();
        let length = (x * x + y * y + z * z).sqrt();
        if length < Self::EPSILON {
            return Self::IDENTITY;
        }
        let scale = (0.5 * angle).sin() / length;
        Quaternion { x: scale * x, y: scale * y, z: scale * z, w: (0.5 * angle).cos() }
    }

    /// `ComputeRotation` (rotation.cc:51).
    fn rotation(self) -> Rotation {
        Rotation {
            axis: normalize([self.x as f32, self.y as f32, self.z as f32]),
            angle: (2.0 * self.w.acos()).to_degrees(),
        }
    }

    fn flip(self) -> Quaternion {
        Quaternion { x: -self.x, y: -self.y, z: -self.z, w: -self.w }
    }

    /// `Quaternion::operator*`.
    pub fn mul(self, q: Quaternion) -> Quaternion {
        let p = self;
        Quaternion {
            x: p.w * q.x + p.x * q.w + p.y * q.z - p.z * q.y,
            y: p.w * q.y - p.x * q.z + p.y * q.w + p.z * q.x,
            z: p.w * q.z + p.x * q.y - p.y * q.x + p.z * q.w,
            w: p.w * q.w - p.x * q.x - p.y * q.y - p.z * q.z,
        }
    }

    /// `Quaternion::Slerp` (quaternion.cc:73): по кратчайшей дуге.
    pub fn slerp(self, to: Quaternion, t: f64) -> Quaternion {
        let mut from = self;
        let mut cos = from.x * to.x + from.y * to.y + from.z * to.z + from.w * to.w;
        if cos < 0.0 {
            from = from.flip();
            cos = -cos;
        }
        let cos = cos.min(1.0);
        let sin = (1.0 - cos * cos).sqrt();
        if sin < Self::EPSILON {
            return self;
        }
        let half = cos.acos();
        let (a, b) = (((1.0 - t) * half).sin() / sin, (t * half).sin() / sin);
        Quaternion {
            x: a * from.x + b * to.x,
            y: a * from.y + b * to.y,
            z: a * from.z + b * to.z,
            w: a * from.w + b * to.w,
        }
    }
}
