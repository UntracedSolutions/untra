//! Перенос `pow`, `asin`, `exp` из fdlibm 5.3 (`e_pow.c`, `e_asin.c`,
//! `e_exp.c`, `s_scalbn.c`) — того же кода, что `third_party/fdlibm`
//! Chromium (через `src/base/ieee754.cc` V8). Порядок операций и особые
//! случаи — как в исходнике; платформенной математики нет, поэтому результат
//! одинаков на любой ОС. Происхождение и лицензия — `NOTICE` крейта.
//!
//! ====================================================
//! Copyright (C) 1993-2004 by Sun Microsystems, Inc. All rights reserved.
//!
//! Developed at SunSoft, a Sun Microsystems, Inc. business.
//! Permission to use, copy, modify, and distribute this
//! software is freely granted, provided that this notice
//! is preserved.
//! ====================================================

const HUGE: f64 = 1.0e300;
const TINY: f64 = 1.0e-300;
const TWO54: f64 = f64::from_bits(0x43500000_00000000);
const TWOM54: f64 = f64::from_bits(0x3c900000_00000000);

/// `__HI(x)`.
fn hi(x: f64) -> i32 {
    (x.to_bits() >> 32) as u32 as i32
}

/// `__LO(x)`.
fn lo(x: f64) -> u32 {
    x.to_bits() as u32
}

/// `__HI(x) = h`.
fn with_hi(x: f64, h: i32) -> f64 {
    f64::from_bits((u64::from(h as u32) << 32) | u64::from(lo(x)))
}

/// `__LO(x) = 0`.
fn clear_lo(x: f64) -> f64 {
    f64::from_bits(x.to_bits() & 0xffff_ffff_0000_0000)
}

/// `s_scalbn.c`.
fn scalbn(mut x: f64, n: i32) -> f64 {
    let mut hx = hi(x);
    let lx = lo(x);
    let mut k = (hx & 0x7ff0_0000) >> 20;
    if k == 0 {
        if (lx | (hx & 0x7fff_ffff) as u32) == 0 {
            return x;
        }
        x *= TWO54;
        hx = hi(x);
        k = ((hx & 0x7ff0_0000) >> 20) - 54;
        if n < -50000 {
            return TINY * x;
        }
    }
    if k == 0x7ff {
        return x + x;
    }
    let k = k.saturating_add(n);
    if k > 0x7fe {
        return HUGE * HUGE.copysign(x);
    }
    if k > 0 {
        return with_hi(x, (hx & 0x800f_ffff_u32 as i32) | (k << 20));
    }
    if k <= -54 {
        return if n > 50000 { HUGE * HUGE.copysign(x) } else { TINY * TINY.copysign(x) };
    }
    with_hi(x, (hx & 0x800f_ffff_u32 as i32) | ((k + 54) << 20)) * TWOM54
}

const LN2_HI: [f64; 2] = [f64::from_bits(0x3fe62e42_fee00000), f64::from_bits(0xbfe62e42_fee00000)];
const LN2_LO: [f64; 2] = [f64::from_bits(0x3dea39ef_35793c76), f64::from_bits(0xbdea39ef_35793c76)];
const HALF: [f64; 2] = [0.5, -0.5];
const INVLN2: f64 = f64::from_bits(0x3ff71547_652b82fe);
const O_THRESHOLD: f64 = f64::from_bits(0x40862e42_fefa39ef);
const U_THRESHOLD: f64 = f64::from_bits(0xc0874910_d52d3051);
const TWOM1000: f64 = f64::from_bits(0x01700000_00000000);
const P1: f64 = f64::from_bits(0x3fc55555_5555553e);
const P2: f64 = f64::from_bits(0xbf66c16c_16bebd93);
const P3: f64 = f64::from_bits(0x3f11566a_af25de2c);
const P4: f64 = f64::from_bits(0xbebbbd41_c5d26bf1);
const P5: f64 = f64::from_bits(0x3e663769_72bea4d0);

/// `e_exp.c`.
pub(crate) fn exp(mut x: f64) -> f64 {
    let mut hx = hi(x) as u32;
    let xsb = ((hx >> 31) & 1) as usize;
    hx &= 0x7fff_ffff;
    if hx >= 0x4086_2e42 {
        if hx >= 0x7ff0_0000 {
            if ((hx & 0xf_ffff) | lo(x)) != 0 {
                return x + x;
            }
            return if xsb == 0 { x } else { 0.0 };
        }
        if x > O_THRESHOLD {
            return HUGE * HUGE;
        }
        if x < U_THRESHOLD {
            return TWOM1000 * TWOM1000;
        }
    }
    let (k, hi_part, lo_part);
    if hx > 0x3fd6_2e42 {
        if hx < 0x3ff0_a2b2 {
            hi_part = x - LN2_HI[xsb];
            lo_part = LN2_LO[xsb];
            k = 1 - 2 * xsb as i32;
        } else {
            k = (INVLN2 * x + HALF[xsb]) as i32;
            let t = f64::from(k);
            hi_part = x - t * LN2_HI[0];
            lo_part = t * LN2_LO[0];
        }
        x = hi_part - lo_part;
    } else if hx < 0x3e30_0000 {
        // `if (huge + x > one) return one + x;` — условие всегда истинно.
        return 1.0 + x;
    } else {
        k = 0;
        hi_part = 0.0;
        lo_part = 0.0;
    }
    let t = x * x;
    let c = x - t * (P1 + t * (P2 + t * (P3 + t * (P4 + t * P5))));
    if k == 0 {
        return 1.0 - ((x * c) / (c - 2.0) - x);
    }
    let y = 1.0 - ((lo_part - (x * c) / (2.0 - c)) - hi_part);
    if k >= -1021 {
        with_hi(y, hi(y).wrapping_add(k << 20))
    } else {
        with_hi(y, hi(y).wrapping_add((k + 1000) << 20)) * TWOM1000
    }
}

const PIO2_HI: f64 = f64::from_bits(0x3ff921fb_54442d18);
const PIO2_LO: f64 = f64::from_bits(0x3c91a626_33145c07);
const PIO4_HI: f64 = f64::from_bits(0x3fe921fb_54442d18);
const PS0: f64 = f64::from_bits(0x3fc55555_55555555);
const PS1: f64 = f64::from_bits(0xbfd4d612_03eb6f7d);
const PS2: f64 = f64::from_bits(0x3fc9c155_0e884455);
const PS3: f64 = f64::from_bits(0xbfa48228_b5688f3b);
const PS4: f64 = f64::from_bits(0x3f49efe0_7501b288);
const PS5: f64 = f64::from_bits(0x3f023de1_0dfdf709);
const QS1: f64 = f64::from_bits(0xc0033a27_1c8a2d4b);
const QS2: f64 = f64::from_bits(0x40002ae5_9c598ac8);
const QS3: f64 = f64::from_bits(0xbfe6066c_1b8d0159);
const QS4: f64 = f64::from_bits(0x3fb3b8c5_b12e9282);

/// `e_asin.c`.
pub(crate) fn asin(x: f64) -> f64 {
    let hx = hi(x);
    let ix = hx & 0x7fff_ffff;
    if ix >= 0x3ff0_0000 {
        if ((ix - 0x3ff0_0000) as u32 | lo(x)) == 0 {
            return x * PIO2_HI + x * PIO2_LO;
        }
        return f64::NAN;
    }
    if ix < 0x3fe0_0000 {
        if ix < 0x3e40_0000 {
            // `if (huge + x > one) return x;` — условие всегда истинно.
            return x;
        }
        let t = x * x;
        let p = t * (PS0 + t * (PS1 + t * (PS2 + t * (PS3 + t * (PS4 + t * PS5)))));
        let q = 1.0 + t * (QS1 + t * (QS2 + t * (QS3 + t * QS4)));
        let w = p / q;
        return x + x * w;
    }
    let w = 1.0 - x.abs();
    let mut t = w * 0.5;
    let mut p = t * (PS0 + t * (PS1 + t * (PS2 + t * (PS3 + t * (PS4 + t * PS5)))));
    let mut q = 1.0 + t * (QS1 + t * (QS2 + t * (QS3 + t * QS4)));
    let s = t.sqrt();
    if ix >= 0x3fef_3333 {
        let w = p / q;
        t = PIO2_HI - (2.0 * (s + s * w) - PIO2_LO);
    } else {
        let w = clear_lo(s);
        let c = (t - w * w) / (s + w);
        let r = p / q;
        p = 2.0 * s * r - (PIO2_LO - 2.0 * c);
        q = PIO4_HI - 2.0 * w;
        t = PIO4_HI - (p - q);
    }
    if hx > 0 { t } else { -t }
}

const BP: [f64; 2] = [1.0, 1.5];
const DP_H: [f64; 2] = [0.0, f64::from_bits(0x3fe2b803_40000000)];
const DP_L: [f64; 2] = [0.0, f64::from_bits(0x3e4cfdeb_43cfd006)];
const TWO53: f64 = 9_007_199_254_740_992.0;
const L1: f64 = f64::from_bits(0x3fe33333_33333303);
const L2: f64 = f64::from_bits(0x3fdb6db6_db6fabff);
const L3: f64 = f64::from_bits(0x3fd55555_518f264d);
const L4: f64 = f64::from_bits(0x3fd17460_a91d4101);
const L5: f64 = f64::from_bits(0x3fcd864a_93c9db65);
const L6: f64 = f64::from_bits(0x3fca7e28_4a454eef);
const LG2: f64 = f64::from_bits(0x3fe62e42_fefa39ef);
const LG2_H: f64 = f64::from_bits(0x3fe62e43_00000000);
const LG2_L: f64 = f64::from_bits(0xbe205c61_0ca86c39);
const OVT: f64 = f64::from_bits(0x3c971547_652b82fe);
const CP: f64 = f64::from_bits(0x3feec709_dc3a03fd);
const CP_H: f64 = f64::from_bits(0x3feec709_e0000000);
const CP_L: f64 = f64::from_bits(0xbe3e2fe0_145b01f5);
const IVLN2: f64 = f64::from_bits(0x3ff71547_652b82fe);
const IVLN2_H: f64 = f64::from_bits(0x3ff71547_60000000);
const IVLN2_L: f64 = f64::from_bits(0x3e54ae0b_f85ddf44);

/// `e_pow.c`.
pub(crate) fn pow(x: f64, y: f64) -> f64 {
    let (hx, lx) = (hi(x), lo(x));
    let (hy, ly) = (hi(y), lo(y));
    let mut ix = hx & 0x7fff_ffff;
    let iy = hy & 0x7fff_ffff;

    // y == 0: x**0 = 1.
    if (iy as u32 | ly) == 0 {
        return 1.0;
    }
    // NaN в аргументах.
    if ix > 0x7ff0_0000 || (ix == 0x7ff0_0000 && lx != 0) || iy > 0x7ff0_0000 || (iy == 0x7ff0_0000 && ly != 0) {
        return x + y;
    }

    // yisint: 0 — не целое, 1 — нечётное, 2 — чётное (при x < 0).
    let mut yisint = 0;
    if hx < 0 {
        if iy >= 0x4340_0000 {
            yisint = 2;
        } else if iy >= 0x3ff0_0000 {
            let k = (iy >> 20) - 0x3ff;
            if k > 20 {
                let j = ly >> (52 - k);
                if (j << (52 - k)) == ly {
                    yisint = 2 - (j & 1) as i32;
                }
            } else if ly == 0 {
                let j = iy >> (20 - k);
                if (j << (20 - k)) == iy {
                    yisint = 2 - (j & 1);
                }
            }
        }
    }

    // Особые y.
    if ly == 0 {
        if iy == 0x7ff0_0000 {
            // y = ±inf.
            if ((ix - 0x3ff0_0000) as u32 | lx) == 0 {
                return f64::NAN; // (±1)**±inf
            } else if ix >= 0x3ff0_0000 {
                return if hy >= 0 { y } else { 0.0 };
            } else {
                return if hy < 0 { -y } else { 0.0 };
            }
        }
        if iy == 0x3ff0_0000 {
            return if hy < 0 { 1.0 / x } else { x };
        }
        if hy == 0x4000_0000 {
            return x * x;
        }
        if hy == 0x3fe0_0000 && hx >= 0 {
            return x.sqrt();
        }
    }

    let mut ax = x.abs();
    // Особые x: ±0, ±inf, ±1.
    if lx == 0 && (ix == 0x7ff0_0000 || ix == 0 || ix == 0x3ff0_0000) {
        let mut z = ax;
        if hy < 0 {
            z = 1.0 / z;
        }
        if hx < 0 {
            if ((ix - 0x3ff0_0000) | yisint) == 0 {
                z = f64::NAN; // (-1)**нецелое
            } else if yisint == 1 {
                z = -z;
            }
        }
        return z;
    }

    // (x < 0)**нецелое — NaN.
    if (((hx >> 31) + 1) | yisint) == 0 {
        return f64::NAN;
    }

    let (t1, t2);
    if iy > 0x41e0_0000 {
        // |y| > 2**31.
        if iy > 0x43f0_0000 {
            if ix <= 0x3fef_ffff {
                return if hy < 0 { HUGE * HUGE } else { TINY * TINY };
            }
            if ix >= 0x3ff0_0000 {
                return if hy > 0 { HUGE * HUGE } else { TINY * TINY };
            }
        }
        if ix < 0x3fef_ffff {
            return if hy < 0 { HUGE * HUGE } else { TINY * TINY };
        }
        if ix > 0x3ff0_0000 {
            return if hy > 0 { HUGE * HUGE } else { TINY * TINY };
        }
        // |1 - x| <= 2**-20: log(x) рядом x - x^2/2 + x^3/3 - x^4/4.
        let t = ax - 1.0;
        let w = (t * t) * (0.5 - t * (0.333_333_333_333_333_3 - t * 0.25));
        let u = IVLN2_H * t;
        let v = t * IVLN2_L - w * IVLN2;
        t1 = clear_lo(u + v);
        t2 = v - (t1 - u);
    } else {
        let mut n = 0;
        if ix < 0x0010_0000 {
            ax *= TWO53;
            n -= 53;
            ix = hi(ax);
        }
        n += (ix >> 20) - 0x3ff;
        let j = ix & 0x000f_ffff;
        ix = j | 0x3ff0_0000;
        let k = if j <= 0x3988e {
            0
        } else if j < 0xbb67a {
            1
        } else {
            n += 1;
            ix -= 0x0010_0000;
            0
        };
        ax = with_hi(ax, ix);

        // ss = s_h + s_l = (x - 1)/(x + 1) или (x - 1.5)/(x + 1.5).
        let u = ax - BP[k];
        let v = 1.0 / (ax + BP[k]);
        let ss = u * v;
        let s_h = clear_lo(ss);
        let t_h = with_hi(0.0, ((ix >> 1) | 0x2000_0000) + 0x0008_0000 + ((k as i32) << 18));
        let t_l = ax - (t_h - BP[k]);
        let s_l = v * ((u - s_h * t_h) - s_h * t_l);
        // log(ax).
        let s2 = ss * ss;
        let mut r = s2 * s2 * (L1 + s2 * (L2 + s2 * (L3 + s2 * (L4 + s2 * (L5 + s2 * L6)))));
        r += s_l * (s_h + ss);
        let s2 = s_h * s_h;
        let t_h = clear_lo(3.0 + s2 + r);
        let t_l = r - ((t_h - 3.0) - s2);
        let u = s_h * t_h;
        let v = s_l * t_h + t_l * ss;
        let p_h = clear_lo(u + v);
        let p_l = v - (p_h - u);
        let z_h = CP_H * p_h;
        let z_l = CP_L * p_h + p_l * CP + DP_L[k];
        let t = f64::from(n);
        t1 = clear_lo(((z_h + z_l) + DP_H[k]) + t);
        t2 = z_l - (((t1 - t) - DP_H[k]) - z_h);
    }

    let s = if (((hx >> 31) + 1) | (yisint - 1)) == 0 { -1.0 } else { 1.0 };

    // (y1 + y2) * (t1 + t2).
    let y1 = clear_lo(y);
    let p_l = (y - y1) * t1 + y * t2;
    let mut p_h = y1 * t1;
    let z = p_l + p_h;
    let j = hi(z);
    let i = lo(z);
    if j >= 0x4090_0000 {
        if ((j - 0x4090_0000) as u32 | i) != 0 || p_l + OVT > z - p_h {
            return s * HUGE * HUGE;
        }
    } else if (j & 0x7fff_ffff) >= 0x4090_cc00
        && ((j as u32).wrapping_sub(0xc090_cc00) | i != 0 || p_l <= z - p_h)
    {
        return s * TINY * TINY;
    }

    // 2**(p_h + p_l).
    let i = j & 0x7fff_ffff;
    let mut k = (i >> 20) - 0x3ff;
    let mut n = 0;
    if i > 0x3fe0_0000 {
        n = j + (0x0010_0000 >> (k + 1));
        k = ((n & 0x7fff_ffff) >> 20) - 0x3ff;
        let t = with_hi(0.0, n & !(0x000f_ffff >> k));
        n = ((n & 0x000f_ffff) | 0x0010_0000) >> (20 - k);
        if j < 0 {
            n = -n;
        }
        p_h -= t;
    }
    let t = clear_lo(p_l + p_h);
    let u = t * LG2_H;
    let v = (p_l - (t - p_h)) * LG2 + t * LG2_L;
    let mut z = u + v;
    let w = v - (z - u);
    let t = z * z;
    let t1 = z - t * (P1 + t * (P2 + t * (P3 + t * (P4 + t * P5))));
    let r = (z * t1) / (t1 - 2.0) - (w + z * w);
    z = 1.0 - (r - z);
    let j = hi(z).wrapping_add(n << 20);
    if (j >> 20) <= 0 {
        z = scalbn(z, n);
    } else {
        z = with_hi(z, j);
    }
    s * z
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_cases() {
        assert_eq!(pow(3.0, 0.0), 1.0);
        assert!(pow(1.0, f64::INFINITY).is_nan());
        assert!(pow(-2.0, 0.5).is_nan());
        assert_eq!(pow(-2.0, 3.0), -8.0);
        assert_eq!(pow(2.0, -1.0), 0.5);
        assert_eq!(pow(0.0, -1.0), f64::INFINITY);
        assert_eq!(pow(2.0, 1100.0), f64::INFINITY);
        assert_eq!(pow(2.0, -1074.0), f64::from_bits(1));
        assert_eq!(exp(0.0), 1.0);
        assert_eq!(exp(f64::NEG_INFINITY), 0.0);
        assert_eq!(exp(1000.0), f64::INFINITY);
        assert_eq!(asin(1.0), PIO2_HI);
        assert!(asin(1.5).is_nan());
        assert_eq!(asin(-0.0).to_bits(), (-0.0_f64).to_bits());
    }

    /// Точные степени двойки и в пределах ulp от платформенной libm.
    #[test]
    fn close_to_platform_libm() {
        for e in -1074..1024_i32 {
            let exact = if e >= -1022 { f64::from_bits(((e + 1023) as u64) << 52) } else { f64::from_bits(1 << (e + 1074)) };
            assert_eq!(pow(2.0, f64::from(e)), exact, "2**{e}");
        }
        let ulps = |a: f64, b: f64| (a.to_bits() as i64 - b.to_bits() as i64).unsigned_abs();
        for i in 1..20000 {
            let a = f64::from(i) / 20000.0;
            assert!(ulps(asin(a), a.asin()) <= 1, "asin({a})");
            assert!(ulps(exp(-a * 30.0), (-a * 30.0).exp()) <= 1, "exp({})", -a * 30.0);
            assert!(ulps(pow(a, 0.6), a.powf(0.6)) <= 1, "pow({a}, 0.6)");
            assert!(ulps(pow(2.0, a * 100.0 - 50.0), (a * 100.0 - 50.0).exp2()) <= 1, "pow(2, {})", a * 100.0 - 50.0);
        }
    }
}
