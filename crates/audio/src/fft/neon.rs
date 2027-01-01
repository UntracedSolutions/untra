//! План БПФ `FftPlannerNeon` из `rustfft` 6.4.1 (f32, длины — степени двойки)
//! на переносимом Rust: те же алгоритмы и порядок операций в каждой дорожке,
//! `vfmaq_f32` — через `f32::mul_add`, перестановки сведены к индексам.
//!
//! Источник (`src/neon/`): `neon_planner.rs` (`design_fft_with_factors`,
//! `design_radix4`), `neon_butterflies.rs` (`NeonF32Butterfly1/2/4/8/16/32`:
//! одиночный путь `perform_fft_contiguous` и парный `perform_parallel_fft_contiguous`
//! считают по-разному), `neon_radix4.rs`, `neon_vector.rs` (`mul_complex`),
//! `neon_utils.rs` (`rotate_both`, `rotate_both_45`, `rotate_both_135`),
//! `array_utils.rs` (`bitreversed_transpose`, `validate_and_iter_unroll2x`).

use super::ops::{bf2, bf4, mul, rot, small, tw1, tw3};
use super::{C, twiddle};

/// Множитель строки `r >= 1` столбца `c` после БПФ-4 по столбцам.
#[derive(Clone, Copy)]
enum Op {
    Keep,
    /// `NeonVector::mul_complex(x, w)`.
    Mul(C),
    /// `rotate_both_45`.
    Tw1,
    /// `rotate_both`.
    Rot,
    /// `rotate_both_135`.
    Tw3,
}

impl Op {
    #[inline(always)]
    fn apply(self, x: C, inv: bool) -> C {
        match self {
            Self::Keep => x,
            Self::Mul(w) => mul(w, x),
            Self::Tw1 => tw1(x, inv),
            Self::Rot => rot(x, inv),
            Self::Tw3 => tw3(x, inv),
        }
    }
}

/// `NeonF32Butterfly16/32`: 4 строки × `cols` столбцов (16 — 4, 32 — 8): БПФ-4 по столбцам,
/// `ops[(r - 1) * cols + c]`, БПФ-`cols` по строкам, `out[k * 4 + r]`.
struct Grid {
    cols: usize,
    ops: Vec<Op>,
}

impl Grid {
    /// Одиночный путь (`perform_fft_contiguous`): `twiddles_packed` — `W^(r*c)`, для `c = 0` —
    /// литерал `1 + 0i`.
    fn single(cols: usize, inv: bool) -> Self {
        let n = 4 * cols;
        let ops = (1..4)
            .flat_map(|r| {
                (0..cols).map(move |c| Op::Mul(if c == 0 { C::new(1.0, 0.0) } else { twiddle(r * c, n, inv) }))
            })
            .collect();
        Self { cols, ops }
    }

    /// Парный путь (`perform_parallel_fft_contiguous`): по столбцам — множители строк 1…3.
    fn parallel(cols: usize, inv: bool) -> Self {
        let n = 4 * cols;
        let w = |i: usize| Op::Mul(twiddle(i, n, inv));
        let columns: Vec<[Op; 3]> = if cols == 4 {
            vec![[Op::Keep; 3], [w(1), Op::Tw1, w(3)], [Op::Tw1, Op::Rot, Op::Tw3], [w(3), Op::Tw3, w(9)]]
        } else {
            vec![
                [Op::Keep; 3],
                [w(1), w(2), w(3)],
                [w(2), Op::Tw1, w(6)],
                [w(3), w(6), w(9)],
                [Op::Tw1, Op::Rot, Op::Tw3],
                [w(5), w(10), w(15)],
                [w(6), Op::Tw3, w(18)],
                [w(7), w(14), w(21)],
            ]
        };
        let ops = (0..3).flat_map(|r| columns.iter().map(move |col| col[r])).collect();
        Self { cols, ops }
    }

    fn run(&self, buf: &mut [C], inv: bool) {
        let c = self.cols;
        let mut mid = [C::new(0.0, 0.0); 32];
        for x in 0..c {
            let v = bf4([buf[x], buf[x + c], buf[x + 2 * c], buf[x + 3 * c]], inv);
            mid[x] = v[0];
            for r in 1..4 {
                mid[r * c + x] = self.ops[(r - 1) * c + x].apply(v[r], inv);
            }
        }
        for (r, row) in mid[..4 * c].chunks_exact_mut(c).enumerate() {
            small(row, inv);
            for (k, v) in row.iter().enumerate() {
                buf[k * 4 + r] = *v;
            }
        }
    }
}

enum Node {
    /// `NeonF32Butterfly1`.
    One,
    /// `NeonF32Butterfly2`: `solo_fft2_f32`.
    Two,
    /// `NeonF32Butterfly4`, `NeonF32Butterfly8`: одиночный путь совпадает с `column_butterfly4/8`.
    Small,
    Grid(Grid),
    /// `NeonRadix4`: база 16 или 32 (парный путь — баз всегда чётное число), `k` слоёв БПФ-4;
    /// `tw` — по слоям, `[idx * 3 + j - 1] = W_cross^(j*idx)`.
    Radix4 { base: Grid, base_len: usize, k: u32, tw: Vec<C> },
}

/// План для одной длины и направления.
pub(crate) struct Plan {
    len: usize,
    inv: bool,
    node: Node,
}

impl Plan {
    /// `None` — длина не степень двойки (движок такие не запрашивает).
    pub(crate) fn new(len: usize, inverse: bool) -> Option<Self> {
        if !len.is_power_of_two() {
            return None;
        }
        let inv = inverse;
        let node = match len {
            1 => Node::One,
            2 => Node::Two,
            4 | 8 => Node::Small,
            16 => Node::Grid(Grid::single(4, inv)),
            32 => Node::Grid(Grid::single(8, inv)),
            _ => {
                let p = len.trailing_zeros();
                let base_len: usize = if p % 2 == 1 { 32 } else { 16 };
                let k = (p - base_len.trailing_zeros()) / 2;
                let mut tw = Vec::new();
                let mut cross = base_len * 4;
                while cross <= len {
                    for idx in 0..cross / 4 {
                        tw.extend((1..4).map(|j| twiddle(j * idx, cross, inv)));
                    }
                    cross *= 4;
                }
                Node::Radix4 { base: Grid::parallel(base_len / 4, inv), base_len, k, tw }
            }
        };
        Some(Self { len, inv, node })
    }

    pub(crate) fn scratch_len(&self) -> usize {
        self.len
    }

    /// БПФ на месте; `scratch.len() >= scratch_len()`.
    pub(crate) fn process(&self, buf: &mut [C], scratch: &mut [C]) {
        debug_assert_eq!(buf.len(), self.len);
        let inv = self.inv;
        match &self.node {
            Node::One => {}
            Node::Two => {
                let (a, b) = bf2(buf[0], buf[1]);
                buf[0] = a;
                buf[1] = b;
            }
            Node::Small => small(buf, inv),
            Node::Grid(g) => g.run(buf, inv),
            Node::Radix4 { base, base_len, k, tw } => {
                let n = self.len;
                let out = &mut scratch[..n];
                // `bitreversed_transpose::<_, 4>(base_len, input, output)`.
                let width = n / base_len;
                for fwd in 0..width {
                    let mut rev = 0;
                    let mut v = fwd;
                    for _ in 0..*k {
                        rev = rev * 4 + v % 4;
                        v /= 4;
                    }
                    for y in 0..*base_len {
                        out[y + rev * base_len] = buf[fwd + y * width];
                    }
                }
                for chunk in out.chunks_exact_mut(*base_len) {
                    base.run(chunk, inv);
                }
                let mut cross = base_len * 4;
                let mut layer = &tw[..];
                while cross <= n {
                    let q = cross / 4;
                    for block in out.chunks_exact_mut(cross) {
                        for idx in 0..q {
                            let mut v = [block[idx], block[idx + q], block[idx + 2 * q], block[idx + 3 * q]];
                            for j in 1..4 {
                                v[j] = mul(layer[idx * 3 + j - 1], v[j]);
                            }
                            let o = bf4(v, inv);
                            for (j, x) in o.into_iter().enumerate() {
                                block[idx + j * q] = x;
                            }
                        }
                    }
                    layer = &layer[q * 3..];
                    cross *= 4;
                }
                buf.copy_from_slice(out);
            }
        }
    }
}
