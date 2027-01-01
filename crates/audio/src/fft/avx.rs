//! План БПФ `FftPlannerAvx` из `rustfft` 6.4.1 (f32, длины — степени двойки)
//! на переносимом Rust: те же алгоритмы, тот же порядок операций в каждой
//! дорожке вектора, FMA — через `f32::mul_add`. Перестановки AVX (транспонирования,
//! `unpack`, `permute`) только переносят значения и сведены к индексам.
//!
//! Источник (`src/avx/`): `avx_planner.rs` (`plan_mixed_radix_base`,
//! `plan_mixed_radix`), `avx32_butterflies.rs` (`Butterfly8Avx` …
//! `Butterfly512Avx`), `avx_vector.rs` (`mul_complex`, `rotate90`,
//! `column_butterfly2/4/8`, `apply_butterfly8_twiddle1/3`,
//! `column_butterfly16_loadfn!`, `column_butterfly32_loadfn!`),
//! `avx_mixed_radix.rs` (`MixedRadix4xnAvx`, `MixedRadix8xnAvx`).

use super::ops::{bf2, bf4, bf8, mul, rot, small, tw1, tw3};
use super::{C, twiddle};
use rustfft::algorithm::Dft;
use rustfft::algorithm::butterflies::{Butterfly2, Butterfly4};
use rustfft::{Fft, FftDirection};

/// `column_butterfly16_loadfn!`; `t` — `[W16^1, W16^3]`.
fn bf16(x: &mut [C], t: &[C; 2], inv: bool) {
    let col = |x: &[C], c: usize| bf4([x[c], x[c + 4], x[c + 8], x[c + 12]], inv);
    let mut m1 = col(x, 1);
    m1[1] = mul(m1[1], t[0]);
    m1[2] = tw1(m1[2], inv);
    m1[3] = mul(m1[3], t[1]);
    let mut m2 = col(x, 2);
    m2[1] = tw1(m2[1], inv);
    m2[2] = rot(m2[2], inv);
    m2[3] = tw3(m2[3], inv);
    let mut m3 = col(x, 3);
    m3[1] = mul(m3[1], t[1]);
    m3[2] = tw3(m3[2], inv);
    m3[3] = mul(m3[3], -t[0]);
    let m0 = col(x, 0);
    for i in 0..4 {
        let o = bf4([m0[i], m1[i], m2[i], m3[i]], inv);
        for (k, v) in o.into_iter().enumerate() {
            x[i + 4 * k] = v;
        }
    }
}

/// `column_butterfly32_loadfn!`; `t` — `W32^{1,2,3,5,6,7}`.
fn bf32(x: &mut [C], t: &[C; 6], inv: bool) {
    let col = |x: &[C], c: usize| bf4([x[c], x[c + 8], x[c + 16], x[c + 24]], inv);
    let mut m = [[C::new(0.0, 0.0); 4]; 8];
    m[1] = col(x, 1);
    m[1][1] = mul(m[1][1], t[0]);
    m[1][2] = mul(m[1][2], t[1]);
    m[1][3] = mul(m[1][3], t[2]);
    m[2] = col(x, 2);
    m[2][1] = mul(m[2][1], t[1]);
    m[2][2] = tw1(m[2][2], inv);
    m[2][3] = mul(m[2][3], t[4]);
    m[3] = col(x, 3);
    m[3][1] = mul(m[3][1], t[2]);
    m[3][2] = mul(m[3][2], t[4]);
    m[3][3] = mul(m[3][3], rot(t[0], inv));
    m[4] = col(x, 4);
    m[4][1] = tw1(m[4][1], inv);
    m[4][2] = rot(m[4][2], inv);
    m[4][3] = tw3(m[4][3], inv);
    m[5] = col(x, 5);
    m[5][1] = mul(m[5][1], t[3]);
    m[5][2] = mul(m[5][2], rot(t[1], inv));
    m[5][3] = mul(m[5][3], rot(t[5], inv));
    m[6] = col(x, 6);
    m[6][1] = mul(m[6][1], t[4]);
    m[6][2] = tw3(m[6][2], inv);
    m[6][3] = mul(m[6][3], -t[1]);
    m[7] = col(x, 7);
    m[7][1] = mul(m[7][1], t[5]);
    m[7][2] = mul(m[7][2], rot(t[4], inv));
    m[7][3] = mul(m[7][3], -t[3]);
    m[0] = col(x, 0);
    for i in 0..4 {
        let o = bf8([m[0][i], m[1][i], m[2][i], m[3][i], m[4][i], m[5][i], m[6][i], m[7][i]], inv);
        for (k, v) in o.into_iter().enumerate() {
            x[i + 4 * k] = v;
        }
    }
}

/// БПФ столбца или строки внутри бабочек 16…512.
#[derive(Clone, Copy)]
enum Small {
    B4,
    B8,
    B16([C; 2]),
    B32([C; 6]),
}

impl Small {
    fn b16(inv: bool) -> Self {
        Self::B16([twiddle(1, 16, inv), twiddle(3, 16, inv)])
    }
    fn b32(inv: bool) -> Self {
        Self::B32([1, 2, 3, 5, 6, 7].map(|i| twiddle(i, 32, inv)))
    }
    fn len(self) -> usize {
        match self {
            Self::B4 => 4,
            Self::B8 => 8,
            Self::B16(_) => 16,
            Self::B32(_) => 32,
        }
    }
    /// На месте, `x.len() == self.len()`.
    fn run(&self, x: &mut [C], inv: bool) {
        match self {
            Self::B4 | Self::B8 => small(x, inv),
            Self::B16(t) => bf16(x, t, inv),
            Self::B32(t) => bf32(x, t, inv),
        }
    }
}

enum Node {
    /// Длины 1, 2, 4: скалярные `Dft`, `Butterfly2`, `Butterfly4` (план AVX берёт их же).
    Scalar(Box<dyn Fft<f32>>),
    /// `Butterfly8Avx`; `tw[c] = W8^c`.
    B8([C; 4]),
    /// `Butterfly16Avx` … `Butterfly512Avx`: `down.len()` строк × `across.len()` столбцов: БПФ столбцов — `down`, строк — `across`,
    /// `tw[(r - 1) * across.len() + c] = W^(r*c)` (`mul_complex(mid, tw)`).
    Grid { down: Small, across: Small, tw: Vec<C> },
    /// `MixedRadix{4,8}xnAvx`: `tw[(r - 1) * n + c] = W^(r*c)` (`mul_complex(tw, x)`).
    Mixed { radix: Small, inner: Box<Node>, tw: Vec<C> },
}

/// План для одной длины и направления.
pub(crate) struct Plan {
    len: usize,
    inv: bool,
    node: Node,
}

impl Plan {
    /// `None` — длина не степень двойки (такие план AVX строит иначе; движок их не запрашивает).
    pub(crate) fn new(len: usize, inverse: bool) -> Option<Self> {
        if !len.is_power_of_two() {
            return None;
        }
        Some(Self { len, inv: inverse, node: node(len, inverse) })
    }

    pub(crate) fn scratch_len(&self) -> usize {
        self.len
    }

    /// БПФ на месте; `scratch.len() >= scratch_len()`.
    pub(crate) fn process(&self, buf: &mut [C], scratch: &mut [C]) {
        debug_assert_eq!(buf.len(), self.len);
        run(&self.node, buf, &mut scratch[..self.len], self.inv);
    }
}

/// `plan_mixed_radix_base` + `plan_mixed_radix` для `len = 2^p`: до 512 — бабочка,
/// дальше база 512 (p кратно 3) или 256 и цепочка: 4 (остаток 2^2), 8…, в конце 4 при `r % 3 == 2`.
fn node(len: usize, inv: bool) -> Node {
    let dir = if inv { FftDirection::Inverse } else { FftDirection::Forward };
    let grid = |down: Small, across: Small| {
        let (r, c) = (down.len(), across.len());
        let tw = (1..r).flat_map(|y| (0..c).map(move |x| twiddle(y * x, r * c, inv))).collect();
        Node::Grid { down, across, tw }
    };
    match len {
        1 => Node::Scalar(Box::new(Dft::new(1, dir))),
        2 => Node::Scalar(Box::new(Butterfly2::new(dir))),
        4 => Node::Scalar(Box::new(Butterfly4::new(dir))),
        8 => Node::B8([0, 1, 2, 3].map(|c| twiddle(c, 8, inv))),
        16 => grid(Small::B4, Small::B4),
        32 => grid(Small::B4, Small::B8),
        64 => grid(Small::B8, Small::B8),
        128 => grid(Small::B8, Small::b16(inv)),
        256 => grid(Small::B8, Small::b32(inv)),
        512 => grid(Small::b16(inv), Small::b32(inv)),
        _ => {
            let p = len.trailing_zeros();
            let base = if p.is_multiple_of(3) { 9 } else { 8 };
            let r = p - base;
            // Для чистой степени двойки `plan_power12_power6` даёт (0, 0), а `r % 3 == 1`
            // при такой базе не встречается: остаются только 4xn и 8xn.
            let mut radixes = Vec::new();
            if r == 2 || r == 3 {
                radixes.push(1usize << r);
            } else {
                radixes.extend(std::iter::repeat_n(8, (r / 3) as usize));
                if r % 3 == 2 {
                    radixes.push(4);
                }
            }
            debug_assert!(r % 3 != 1);
            let mut n = 1usize << base;
            let mut plan = node(n, inv);
            for radix in radixes {
                let tw = (1..radix).flat_map(|y| (0..n).map(move |x| twiddle(y * x, radix * n, inv))).collect();
                let radix = if radix == 4 { Small::B4 } else { Small::B8 };
                plan = Node::Mixed { radix, inner: Box::new(plan), tw };
                n *= radix.len();
            }
            plan
        }
    }
}

fn run(node: &Node, buf: &mut [C], scratch: &mut [C], inv: bool) {
    match node {
        Node::Scalar(f) => f.process_with_scratch(buf, &mut scratch[..f.get_inplace_scratch_len()]),
        Node::B8(tw) => {
            let mut i0 = [C::new(0.0, 0.0); 4];
            let mut i1 = [C::new(0.0, 0.0); 4];
            for c in 0..4 {
                let (a, b) = bf2(buf[c], buf[c + 4]);
                i0[c] = a;
                i1[c] = mul(b, tw[c]);
            }
            let (p00, p10) = bf2(i0[0], i0[2]);
            let (p01, p11) = bf2(i0[1], i0[3]);
            let (p02, p12) = bf2(i1[0], i1[2]);
            let (p03, p13) = bf2(i1[1], i1[3]);
            let (p11, p13) = (rot(p11, inv), rot(p13, inv));
            let lo = [p00, p02, p10, p12];
            let hi = [p01, p03, p11, p13];
            for c in 0..4 {
                let (a, b) = bf2(lo[c], hi[c]);
                buf[c] = a;
                buf[c + 4] = b;
            }
        }
        Node::Grid { down, across, tw } => {
            let (r, c) = (down.len(), across.len());
            let mut col = [C::new(0.0, 0.0); 32];
            let col = &mut col[..r];
            for x in 0..c {
                for (y, v) in col.iter_mut().enumerate() {
                    *v = buf[x + c * y];
                }
                down.run(col, inv);
                scratch[x] = col[0];
                for y in 1..r {
                    scratch[y * c + x] = mul(col[y], tw[(y - 1) * c + x]);
                }
            }
            for (y, row) in scratch.chunks_exact_mut(c).enumerate() {
                across.run(row, inv);
                for (k, v) in row.iter().enumerate() {
                    buf[k * r + y] = *v;
                }
            }
        }
        Node::Mixed { radix, inner, tw } => {
            let r = radix.len();
            let n = buf.len() / r;
            let mut col = [C::new(0.0, 0.0); 8];
            let col = &mut col[..r];
            for x in 0..n {
                for (y, v) in col.iter_mut().enumerate() {
                    *v = buf[x + n * y];
                }
                radix.run(col, inv);
                buf[x] = col[0];
                for y in 1..r {
                    buf[x + n * y] = mul(tw[(y - 1) * n + x], col[y]);
                }
            }
            for row in buf.chunks_exact_mut(n) {
                run(inner, row, &mut scratch[..n], inv);
            }
            for y in 0..r {
                for x in 0..n {
                    scratch[x * r + y] = buf[x + n * y];
                }
            }
            buf.copy_from_slice(scratch);
        }
    }
}
