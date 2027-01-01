//! Операции одной дорожки векторов `rustfft` 6.4.1 (AVX и NEON считают их одинаково):
//! `rotate90`, `mul_complex`, поворот на 45° и 135°, `column_butterfly2/4/8`.

use super::C;

/// `rotate90` (AVX) / `rotate_both` (NEON): умножение на `-i` (прямое) или `i` (обратное) —
/// только перестановка и смена знака.
#[inline(always)]
pub(super) fn rot(x: C, inv: bool) -> C {
    if inv { C::new(-x.im, x.re) } else { C::new(x.im, -x.re) }
}

/// `AvxVector::mul_complex(l, r)`: `fmaddsub(dup(l.re), r, dup(l.im) * swap(r))`.
/// NEON `mul_complex(x, w)` — это `mul(w, x)`: `vfmaq(rev(trn2(w, -w) * x), trn1(w, w), x)`.
#[inline(always)]
pub(super) fn mul(l: C, r: C) -> C {
    C::new(l.re.mul_add(r.re, -(l.im * r.im)), l.re.mul_add(r.im, l.im * r.re))
}

/// `half_root2` / `0.5f32.sqrt()`.
#[inline(always)]
fn half_root2() -> f32 {
    0.5f32.sqrt()
}

/// `apply_butterfly8_twiddle1` / `rotate_both_45`: `(rot(x) + x) * sqrt(0.5)`.
#[inline(always)]
pub(super) fn tw1(x: C, inv: bool) -> C {
    let r = rot(x, inv);
    let h = half_root2();
    C::new((r.re + x.re) * h, (r.im + x.im) * h)
}

/// `apply_butterfly8_twiddle3` / `rotate_both_135`: `(rot(x) - x) * sqrt(0.5)`.
#[inline(always)]
pub(super) fn tw3(x: C, inv: bool) -> C {
    let r = rot(x, inv);
    let h = half_root2();
    C::new((r.re - x.re) * h, (r.im - x.im) * h)
}

#[inline(always)]
pub(super) fn bf2(a: C, b: C) -> (C, C) {
    (a + b, a - b)
}

/// `column_butterfly4` (и NEON `perform_fft_direct`/`perform_parallel_fft_direct`):
/// выход в естественном порядке.
#[inline(always)]
pub(super) fn bf4(r: [C; 4], inv: bool) -> [C; 4] {
    let (m0, m2) = bf2(r[0], r[2]);
    let (m1, m3) = bf2(r[1], r[3]);
    let m3 = rot(m3, inv);
    let (o0, o1) = bf2(m0, m1);
    let (o2, o3) = bf2(m2, m3);
    [o0, o2, o1, o3]
}

/// `column_butterfly8` (и NEON `NeonF32Butterfly8`).
#[inline(always)]
pub(super) fn bf8(r: [C; 8], inv: bool) -> [C; 8] {
    let m0 = bf4([r[0], r[2], r[4], r[6]], inv);
    let mut m1 = bf4([r[1], r[3], r[5], r[7]], inv);
    m1[1] = tw1(m1[1], inv);
    m1[2] = rot(m1[2], inv);
    m1[3] = tw3(m1[3], inv);
    let (o0, o1) = bf2(m0[0], m1[0]);
    let (o2, o3) = bf2(m0[1], m1[1]);
    let (o4, o5) = bf2(m0[2], m1[2]);
    let (o6, o7) = bf2(m0[3], m1[3]);
    [o0, o2, o4, o6, o1, o3, o5, o7]
}

/// БПФ длины 4 или 8 на месте.
#[inline(always)]
pub(super) fn small(x: &mut [C], inv: bool) {
    match x.len() {
        4 => {
            let o = bf4([x[0], x[1], x[2], x[3]], inv);
            x.copy_from_slice(&o);
        }
        8 => {
            let o = bf8([x[0], x[1], x[2], x[3], x[4], x[5], x[6], x[7]], inv);
            x.copy_from_slice(&o);
        }
        n => unreachable!("small fft {n}"),
    }
}
