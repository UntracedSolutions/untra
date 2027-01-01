// Copyright (c) 2012, Google Inc. All rights reserved.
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
// Перенесено из Chromium 157.0.8103.78:
//   third_party/blink/renderer/platform/geometry/layout_unit.h (`FixedPoint<6, int32_t>`)

//! `LayoutUnit`: число с фиксированной точкой, 1/64 px в `i32`, арифметика с насыщением.

use std::ops::{Add, AddAssign, Div, Mul, Neg, Rem, Sub, SubAssign};

const FRACTIONAL_BITS: u32 = 6;
const DENOMINATOR: i32 = 1 << FRACTIONAL_BITS;
const INT_MAX: i32 = i32::MAX / DENOMINATOR;
const INT_MIN: i32 = i32::MIN / DENOMINATOR;

/// Длина раскладки в 1/64 CSS px (`blink::LayoutUnit`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Debug)]
pub struct LayoutUnit(i32);

/// `base::saturated_cast<int>`: NaN — 0, дробь отбрасывается к нулю, вне диапазона — граница.
fn saturate(v: f64) -> i32 {
    v as i32
}

impl LayoutUnit {
    pub const ZERO: LayoutUnit = LayoutUnit(0);
    /// `Max()`.
    pub const MAX: LayoutUnit = LayoutUnit(i32::MAX);

    pub const fn from_raw(raw: i32) -> LayoutUnit {
        LayoutUnit(raw)
    }

    pub const fn raw(self) -> i32 {
        self.0
    }

    /// Целое число px (`FixedPoint(int)`, `SaturatedSet`).
    pub const fn from_int(v: i32) -> LayoutUnit {
        if v > INT_MAX {
            LayoutUnit(i32::MAX)
        } else if v < INT_MIN {
            LayoutUnit(i32::MIN)
        } else {
            LayoutUnit(v * DENOMINATOR)
        }
    }

    /// `FixedPoint(float)`: к нулю до кратного 1/64.
    pub fn from_f32(v: f32) -> LayoutUnit {
        LayoutUnit(saturate(f64::from(v * DENOMINATOR as f32)))
    }

    /// `FixedPoint(double)`: к нулю до кратного 1/64.
    pub fn from_f64(v: f64) -> LayoutUnit {
        LayoutUnit(saturate(v * f64::from(DENOMINATOR)))
    }

    /// `FromFloatRound`: к ближайшему кратному 1/64 (половина — от нуля).
    pub fn from_f32_round(v: f32) -> LayoutUnit {
        LayoutUnit(saturate(f64::from((v * DENOMINATOR as f32).round())))
    }

    /// `FromDoubleRound`.
    pub fn from_f64_round(v: f64) -> LayoutUnit {
        LayoutUnit(saturate((v * f64::from(DENOMINATOR)).round()))
    }

    /// `FromRawValueWithClamp`.
    pub fn from_raw_clamped(raw: i64) -> LayoutUnit {
        LayoutUnit(raw.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
    }

    /// `MulDiv`: `self * m / d` в 64 битах с отбрасыванием.
    pub fn mul_div(self, m: LayoutUnit, d: LayoutUnit) -> LayoutUnit {
        LayoutUnit::from_raw_clamped(i64::from(self.0) * i64::from(m.0) / i64::from(d.0))
    }

    /// `FromFloatFloor`.
    pub fn from_f32_floor(v: f32) -> LayoutUnit {
        LayoutUnit(saturate(f64::from((v * DENOMINATOR as f32).floor())))
    }

    /// `FromFloatCeil`.
    pub fn from_f32_ceil(v: f32) -> LayoutUnit {
        LayoutUnit(saturate(f64::from((v * DENOMINATOR as f32).ceil())))
    }

    pub fn to_f32(self) -> f32 {
        self.0 as f32 / DENOMINATOR as f32
    }

    pub fn to_f64(self) -> f64 {
        f64::from(self.0) / f64::from(DENOMINATOR)
    }

    /// `ToInt`: целая часть (к нулю).
    pub const fn to_int(self) -> i32 {
        self.0 / DENOMINATOR
    }

    /// `Fraction`: дробная часть со знаком значения.
    pub const fn fraction(self) -> LayoutUnit {
        LayoutUnit(self.0 % DENOMINATOR)
    }

    /// `Round`: половина — вверх.
    pub const fn round(self) -> i32 {
        self.to_int() + ((self.fraction().0 + DENOMINATOR / 2) >> FRACTIONAL_BITS)
    }

    /// `Floor`.
    pub const fn floor(self) -> i32 {
        if self.0 < i32::MIN + DENOMINATOR {
            return INT_MIN;
        }
        self.0 >> FRACTIONAL_BITS
    }

    /// `Ceil`.
    pub const fn ceil(self) -> i32 {
        if self.0 > i32::MAX - DENOMINATOR {
            return INT_MAX;
        }
        if self.0 >= 0 {
            (self.0 + DENOMINATOR - 1) / DENOMINATOR
        } else {
            self.to_int()
        }
    }

    /// `ClampNegativeToZero`.
    pub fn clamp_negative_to_zero(self) -> LayoutUnit {
        self.max(LayoutUnit::ZERO)
    }

    /// `SnapSizeToPixel`: целый размер отрезка длины `size`, начинающегося в `location`.
    pub fn snap_size_to_pixel(size: LayoutUnit, location: LayoutUnit) -> i32 {
        let fraction = location.fraction();
        let result = (fraction + size).round() - fraction.round();
        if result == 0 && (size.0 > 4 || size.0 < -4) {
            return if size.0 > 0 { 1 } else { -1 };
        }
        result
    }
}

impl Add for LayoutUnit {
    type Output = LayoutUnit;
    fn add(self, o: LayoutUnit) -> LayoutUnit {
        LayoutUnit(self.0.saturating_add(o.0))
    }
}

impl Sub for LayoutUnit {
    type Output = LayoutUnit;
    fn sub(self, o: LayoutUnit) -> LayoutUnit {
        LayoutUnit(self.0.saturating_sub(o.0))
    }
}

/// `BoundedMultiply`: при переполнении — граница со знаком произведения.
impl Mul for LayoutUnit {
    type Output = LayoutUnit;
    fn mul(self, o: LayoutUnit) -> LayoutUnit {
        let r = i64::from(self.0) * i64::from(o.0) / i64::from(DENOMINATOR);
        if r > i64::from(i32::MAX) || r < i64::from(i32::MIN) {
            return LayoutUnit(if (self.0 ^ o.0) < 0 { i32::MIN } else { i32::MAX });
        }
        LayoutUnit(r as i32)
    }
}

/// `LayoutUnit * integral` (`ClampMul`).
impl Mul<i32> for LayoutUnit {
    type Output = LayoutUnit;
    fn mul(self, n: i32) -> LayoutUnit {
        LayoutUnit(self.0.saturating_mul(n))
    }
}

/// `LayoutUnit / LayoutUnit`: с отбрасыванием, насыщение.
impl Div for LayoutUnit {
    type Output = LayoutUnit;
    fn div(self, o: LayoutUnit) -> LayoutUnit {
        LayoutUnit::from_raw_clamped(i64::from(DENOMINATOR) * i64::from(self.0) / i64::from(o.0))
    }
}

/// `LayoutUnit / integral`: деление сырого значения с отбрасыванием.
impl Div<i32> for LayoutUnit {
    type Output = LayoutUnit;
    fn div(self, n: i32) -> LayoutUnit {
        LayoutUnit(self.0 / n)
    }
}

/// `operator%`.
impl Rem for LayoutUnit {
    type Output = LayoutUnit;
    fn rem(self, o: LayoutUnit) -> LayoutUnit {
        LayoutUnit(self.0 % o.0)
    }
}

impl Neg for LayoutUnit {
    type Output = LayoutUnit;
    fn neg(self) -> LayoutUnit {
        LayoutUnit(self.0.saturating_neg())
    }
}

impl AddAssign for LayoutUnit {
    fn add_assign(&mut self, o: LayoutUnit) {
        *self = *self + o;
    }
}

impl SubAssign for LayoutUnit {
    fn sub_assign(&mut self, o: LayoutUnit) {
        *self = *self - o;
    }
}

#[cfg(test)]
mod tests {
    use super::LayoutUnit as L;

    #[test]
    fn conversions() {
        assert_eq!(L::from_int(3).raw(), 192);
        assert_eq!(L::from_f32(1.999).raw(), 127);
        assert_eq!(L::from_f32(-1.999).raw(), -127);
        assert_eq!(L::from_f32_round(1.999).raw(), 128);
        assert_eq!(L::from_f32(f32::NAN).raw(), 0);
        assert_eq!(L::from_f32(1e30).raw(), i32::MAX);
        assert_eq!(L::from_int(i32::MAX).raw(), i32::MAX);
        assert_eq!(L::from_raw(96).to_f64(), 1.5);
    }

    #[test]
    fn rounding() {
        assert_eq!(L::from_raw(96).round(), 2);
        assert_eq!(L::from_raw(-96).round(), -1);
        assert_eq!(L::from_raw(95).round(), 1);
        assert_eq!(L::from_raw(-97).round(), -2);
        assert_eq!(L::from_raw(-1).floor(), -1);
        assert_eq!(L::from_raw(-1).ceil(), 0);
        assert_eq!(L::from_raw(65).ceil(), 2);
        assert_eq!(L::from_raw(i32::MAX).ceil(), i32::MAX / 64);
    }

    #[test]
    fn arithmetic() {
        // 1.5 × 2.25 = 3.375; −1.5 × 2.25 = −3.375.
        assert_eq!((L::from_raw(96) * L::from_raw(144)).raw(), 216);
        assert_eq!((L::from_raw(-96) * L::from_raw(144)).raw(), -216);
        assert_eq!((L::from_raw(i32::MAX) * L::from_int(2)).raw(), i32::MAX);
        assert_eq!((L::from_raw(i32::MAX) * L::from_int(-2)).raw(), i32::MIN);
        // 10 / 3 = 3.328125 (213/64), отбрасывание.
        assert_eq!((L::from_int(10) / L::from_int(3)).raw(), 213);
        assert_eq!((L::from_raw(-3) / 2).raw(), -1);
        assert_eq!(L::from_int(100).mul_div(L::from_int(9), L::from_int(16)).raw(), 3600);
        assert_eq!(L::from_raw(1).mul_div(L::from_raw(1), L::from_raw(3)).raw(), 0);
        assert_eq!(L::from_f64_round(0.0078125).raw(), 1);
        assert_eq!((L::from_raw(-7) % L::from_raw(4)).raw(), -3);
    }

    #[test]
    fn saturation_and_snap() {
        assert_eq!((L::from_raw(i32::MAX) + L::from_int(1)).raw(), i32::MAX);
        assert_eq!((L::from_raw(i32::MIN) - L::from_int(1)).raw(), i32::MIN);
        // 10.5 px от 0.5 px: края 0.5 → 1 и 11 → 11, размер 10.
        assert_eq!(L::snap_size_to_pixel(L::from_raw(672), L::from_raw(32)), 10);
        assert_eq!(L::snap_size_to_pixel(L::from_raw(5), L::ZERO), 1);
        assert_eq!(L::snap_size_to_pixel(L::from_raw(4), L::ZERO), 0);
    }
}
