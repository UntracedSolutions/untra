//! Детерминированные элементарные функции (ADR 016 п. 8): только `+ - * /` и приведение
//! степени двойки, поэтому результат побитно одинаков на любой платформе (системная libm
//! у macOS и Linux различается в последнем бите). Точность ~1e-14 на рабочих диапазонах.

const LN2: f64 = std::f64::consts::LN_2;
const PIO2: f64 = std::f64::consts::FRAC_PI_2;

pub fn exp(x: f64) -> f64 {
    let x = x.clamp(-700.0, 700.0);
    let k = (x / LN2).round();
    let r = x - k * LN2;
    let mut term = 1.0;
    let mut sum = 1.0;
    for n in 1..=22 {
        term *= r / f64::from(n);
        sum += term;
    }
    sum * f64::from_bits(((k as i64 + 1023) as u64) << 52)
}

/// Натуральный логарифм, `x > 0` (иначе — `-700`).
pub fn ln(x: f64) -> f64 {
    if x.is_nan() || x <= 0.0 || x < f64::MIN_POSITIVE {
        return -700.0;
    }
    let bits = x.to_bits();
    let mut e = ((bits >> 52) & 0x7FF) as i64 - 1023;
    let mut m = f64::from_bits((bits & 0x000F_FFFF_FFFF_FFFF) | (1023u64 << 52));
    if m > std::f64::consts::SQRT_2 {
        m /= 2.0;
        e += 1;
    }
    let s = (m - 1.0) / (m + 1.0);
    let s2 = s * s;
    let mut term = s;
    let mut sum = 0.0;
    for n in 0..16 {
        sum += term / f64::from(2 * n + 1);
        term *= s2;
    }
    2.0 * sum + e as f64 * LN2
}

pub fn log2(x: f64) -> f64 {
    ln(x) / LN2
}

/// `x^y` для `x > 0`.
pub fn powf(x: f64, y: f64) -> f64 {
    if x <= 0.0 { 0.0 } else { exp(y * ln(x)) }
}

fn reduce(x: f64) -> (f64, i64) {
    let k = (x / PIO2).round();
    (x - k * PIO2, k as i64)
}

fn sin_small(r: f64) -> f64 {
    let r2 = r * r;
    let (mut term, mut sum) = (r, r);
    for n in 1..=10 {
        term *= -r2 / f64::from((2 * n) * (2 * n + 1));
        sum += term;
    }
    sum
}

fn cos_small(r: f64) -> f64 {
    let r2 = r * r;
    let (mut term, mut sum) = (1.0, 1.0);
    for n in 1..=10 {
        term *= -r2 / f64::from((2 * n - 1) * (2 * n));
        sum += term;
    }
    sum
}

pub fn sin(x: f64) -> f64 {
    let (r, k) = reduce(x);
    match k.rem_euclid(4) {
        0 => sin_small(r),
        1 => cos_small(r),
        2 => -sin_small(r),
        _ => -cos_small(r),
    }
}

pub fn cos(x: f64) -> f64 {
    sin(x + PIO2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_to_std() {
        for i in 1..2000 {
            let x = f64::from(i) * 0.013;
            assert!((exp(x - 13.0) / (x - 13.0).exp() - 1.0).abs() < 1e-13);
            assert!((ln(x) - x.ln()).abs() < 1e-13);
            assert!((log2(x) - x.log2()).abs() < 1e-13);
            assert!((powf(x, 0.83) / x.powf(0.83) - 1.0).abs() < 1e-12);
            assert!((sin(x) - x.sin()).abs() < 1e-13);
            assert!((cos(x) - x.cos()).abs() < 1e-13);
        }
    }

    /// Эталонные биты: должны совпасть на любой платформе.
    #[test]
    fn golden_bits() {
        let got = [
            exp(1.5),
            ln(3.7),
            log2(10.0),
            powf(0.4, 0.85),
            sin(2.3),
            cos(5.1),
        ];
        let want: [u64; 6] = GOLDEN;
        for (g, w) in got.iter().zip(want) {
            assert_eq!(g.to_bits(), w, "{g}");
        }
    }
    const GOLDEN: [u64; 6] = [
        4616731951734179137,
        4608571026371700047,
        4614662735865160561,
        4601939054335060865,
        4604891934976651044,
        4600480661602851999,
    ];
}
