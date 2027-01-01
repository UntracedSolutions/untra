//! `FFTFrame` Chromium 157 (`platform/audio/fft_frame.cc`) поверх `rustfft`
//! так же, как `platform/audio/rustfft_ffi.rs`: чётный размер — комплексное
//! БПФ половинного размера и восстановление спектра поворотными множителями,
//! нечётный — полное комплексное БПФ. Упаковка: `real[0]` — DC, `imag[0]` —
//! Найквист. Обратное преобразование масштабируется на `1 / half_size`
//! (для нечётного — `1 / size`). Отличие от оригинала — только копирование
//! вместо приведения `&mut [Complex<f32>]` к `&mut [f32]` (без `unsafe`),
//! значения те же.
//!
//! План БПФ выбирается по архитектуре профиля (`Kernel`), а не по процессору:
//! `Sse2` — план `FftPlannerAvx` (так считает Chrome x86-64 на процессорах с
//! AVX и FMA), `Neon` — `FftPlannerNeon` (Chrome arm64), `Scalar` —
//! `FftPlannerScalar`. Где процессор хоста план не исполняет, считает его
//! перенос (`avx.rs`, `neon.rs`) с теми же операциями.

mod avx;
mod neon;
mod ops;

use crate::oscillator::Kernel;
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlannerAvx, FftPlannerNeon, FftPlannerScalar};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

type C = Complex<f32>;

/// `twiddles::compute_twiddle` из `rustfft`: угол в f64, приведение к f32.
fn twiddle(index: usize, len: usize, inverse: bool) -> C {
    let constant = -2f64 * std::f64::consts::PI / len as f64;
    let angle = constant * index as f64;
    let w = C::new(angle.cos() as f32, angle.sin() as f32);
    if inverse { w.conj() } else { w }
}

/// Готовый план одной длины и направления.
#[derive(Clone)]
enum Transform {
    Rust(Arc<dyn Fft<f32>>),
    Avx(Arc<avx::Plan>),
    Neon(Arc<neon::Plan>),
}

impl Transform {
    fn scratch_len(&self) -> usize {
        match self {
            Self::Rust(f) => f.get_inplace_scratch_len(),
            Self::Avx(p) => p.scratch_len(),
            Self::Neon(p) => p.scratch_len(),
        }
    }
    fn process(&self, buf: &mut [C], scratch: &mut [C]) {
        match self {
            Self::Rust(f) => f.process_with_scratch(buf, &mut scratch[..f.get_inplace_scratch_len()]),
            Self::Avx(p) => p.process(buf, scratch),
            Self::Neon(p) => p.process(buf, scratch),
        }
    }
}

type FftPair = (Transform, Transform);

/// План по архитектуре профиля; новый планировщик на каждую длину, как `get_fft`
/// в `rustfft_ffi.rs` (кэш планировщика не меняет план).
fn plan(size: usize, kernel: Kernel) -> FftPair {
    let rust = |f: Arc<dyn Fft<f32>>, i: Arc<dyn Fft<f32>>| (Transform::Rust(f), Transform::Rust(i));
    match kernel {
        Kernel::Sse2 => {
            if let Ok(mut p) = FftPlannerAvx::new() {
                return rust(p.plan_fft_forward(size), p.plan_fft_inverse(size));
            }
            if let (Some(f), Some(i)) = (avx::Plan::new(size, false), avx::Plan::new(size, true)) {
                return (Transform::Avx(Arc::new(f)), Transform::Avx(Arc::new(i)));
            }
        }
        Kernel::Neon => {
            if let Ok(mut p) = FftPlannerNeon::new() {
                return rust(p.plan_fft_forward(size), p.plan_fft_inverse(size));
            }
            if let (Some(f), Some(i)) = (neon::Plan::new(size, false), neon::Plan::new(size, true)) {
                return (Transform::Neon(Arc::new(f)), Transform::Neon(Arc::new(i)));
            }
        }
        Kernel::Scalar => {}
    }
    let mut p = FftPlannerScalar::new();
    rust(p.plan_fft_forward(size), p.plan_fft_inverse(size))
}

/// Кэш планов по длине и архитектуре, как `get_fft` в `rustfft_ffi.rs`.
fn get_fft(size: usize, kernel: Kernel) -> FftPair {
    static CACHE: OnceLock<Mutex<HashMap<(usize, Kernel), FftPair>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    map.entry((size, kernel)).or_insert_with(|| plan(size, kernel)).clone()
}

enum Strategy {
    Even { twiddles: Vec<Complex<f32>>, half_size: usize, limit: usize, middle_index: Option<usize> },
    Odd,
}

/// `FFTFrame`: спектр в упакованном виде (`(size + 1) / 2` бинов).
pub(crate) struct FftFrame {
    size: usize,
    forward: Transform,
    inverse: Transform,
    strategy: Strategy,
    complex_data: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    scale: f32,
    real: Vec<f32>,
    imag: Vec<f32>,
}

impl FftFrame {
    /// `FFTFrame::MinFFTSize()`/`MaxFFTSize()`.
    pub(crate) const MIN_SIZE: usize = 2;
    pub(crate) const MAX_SIZE: usize = 1 << 30;

    /// `FFTFrame(fft_size)` + `rustfft_new`; план — по архитектуре профиля `kernel`.
    pub(crate) fn new(size: usize, kernel: Kernel) -> Self {
        assert!((Self::MIN_SIZE..=Self::MAX_SIZE).contains(&size));
        let packed = size.div_ceil(2);
        let (n, strategy, scale) = if size.is_multiple_of(2) {
            let half_size = size / 2;
            let twiddles = (0..half_size)
                .map(|k| {
                    let angle = -2.0 * std::f64::consts::PI * (k as f64) / (size as f64);
                    let (sin, cos) = angle.sin_cos();
                    Complex::new((0.5 * cos) as f32, (0.5 * sin) as f32)
                })
                .collect();
            let limit = (half_size - 1) / 2;
            let middle_index = half_size.is_multiple_of(2).then_some(half_size / 2);
            (half_size, Strategy::Even { twiddles, half_size, limit, middle_index }, 1.0 / (half_size as f32))
        } else {
            (size, Strategy::Odd, 1.0 / (size as f32))
        };
        let (forward, inverse) = get_fft(n, kernel);
        let scratch_len = forward.scratch_len().max(inverse.scratch_len());
        Self {
            size,
            forward,
            inverse,
            strategy,
            complex_data: vec![Complex::new(0.0, 0.0); n],
            scratch: vec![Complex::new(0.0, 0.0); scratch_len],
            scale,
            real: vec![0.0; packed],
            imag: vec![0.0; packed],
        }
    }

    pub(crate) fn real(&self) -> &[f32] {
        &self.real
    }
    pub(crate) fn imag(&self) -> &[f32] {
        &self.imag
    }
    pub(crate) fn real_mut(&mut self) -> &mut [f32] {
        &mut self.real
    }
    pub(crate) fn imag_mut(&mut self) -> &mut [f32] {
        &mut self.imag
    }

    /// `FFTFrame::DoFFT`: `data` — не меньше `size` отсчётов.
    pub(crate) fn do_fft(&mut self, data: &[f32]) {
        let data = &data[..self.size];
        match &self.strategy {
            Strategy::Even { twiddles, half_size, limit, middle_index } => {
                for (c, pair) in self.complex_data.iter_mut().zip(data.as_chunks::<2>().0) {
                    *c = Complex::new(pair[0], pair[1]);
                }
                self.forward.process(&mut self.complex_data, &mut self.scratch);
                reconstruct_real_fft_even(
                    &self.complex_data,
                    twiddles,
                    *half_size,
                    *limit,
                    *middle_index,
                    &mut self.real,
                    &mut self.imag,
                );
            }
            Strategy::Odd => {
                for (c, &r) in self.complex_data.iter_mut().zip(data) {
                    *c = Complex::new(r, 0.0);
                }
                self.forward.process(&mut self.complex_data, &mut self.scratch);
                let packed = self.size.div_ceil(2);
                self.real[0] = self.complex_data[0].re;
                self.imag[0] = 0.0;
                for k in 1..packed {
                    self.real[k] = self.complex_data[k].re;
                    self.imag[k] = self.complex_data[k].im;
                }
            }
        }
    }

    /// `FFTFrame::DoInverseFFT`: в `data` пишутся `size` отсчётов.
    pub(crate) fn do_inverse_fft(&mut self, data: &mut [f32]) {
        let data = &mut data[..self.size];
        match &self.strategy {
            Strategy::Even { twiddles, half_size, limit, middle_index } => {
                prepare_inverse_fft_even(
                    &self.real,
                    &self.imag,
                    twiddles,
                    *half_size,
                    *limit,
                    *middle_index,
                    &mut self.complex_data,
                );
                self.inverse.process(&mut self.complex_data, &mut self.scratch);
                for (pair, z) in data.as_chunks_mut::<2>().0.iter_mut().zip(&self.complex_data) {
                    pair[0] = z.re * self.scale;
                    pair[1] = z.im * self.scale;
                }
            }
            Strategy::Odd => {
                let packed = self.size.div_ceil(2);
                self.complex_data[0] = Complex::new(self.real[0], 0.0);
                let (first, second) = self.complex_data.split_at_mut(packed);
                for (((c_first, c_second), &r), &im) in first[1..]
                    .iter_mut()
                    .zip(second.iter_mut().rev())
                    .zip(&self.real[1..packed])
                    .zip(&self.imag[1..packed])
                {
                    *c_first = Complex::new(r, im);
                    *c_second = Complex::new(r, -im);
                }
                self.inverse.process(&mut self.complex_data, &mut self.scratch);
                for (d, c) in data.iter_mut().zip(&self.complex_data) {
                    *d = c.re * self.scale;
                }
            }
        }
    }
}

/// `reconstruct_real_fft_even` из `rustfft_ffi.rs`.
fn reconstruct_real_fft_even(
    z: &[Complex<f32>],
    twiddles: &[Complex<f32>],
    half_size: usize,
    limit: usize,
    middle_index: Option<usize>,
    real_data: &mut [f32],
    imag_data: &mut [f32],
) {
    real_data[0] = z[0].re + z[0].im;
    imag_data[0] = z[0].re - z[0].im;
    for k in 1..=limit {
        let z_k = z[k];
        let z_mk = z[half_size - k];
        let f_even = Complex::new(0.5 * (z_k.re + z_mk.re), 0.5 * (z_k.im - z_mk.im));
        let f_odd_unscaled = Complex::new(z_k.im + z_mk.im, -(z_k.re - z_mk.re));
        let w_f_odd = twiddles[k] * f_odd_unscaled;
        let x_k = f_even + w_f_odd;
        let x_mk_conj = f_even - w_f_odd;
        real_data[k] = x_k.re;
        imag_data[k] = x_k.im;
        real_data[half_size - k] = x_mk_conj.re;
        imag_data[half_size - k] = -x_mk_conj.im;
    }
    if let Some(k) = middle_index {
        real_data[k] = z[k].re;
        imag_data[k] = -z[k].im;
    }
}

/// `prepare_inverse_fft_even` из `rustfft_ffi.rs`.
fn prepare_inverse_fft_even(
    real_data: &[f32],
    imag_data: &[f32],
    twiddles: &[Complex<f32>],
    half_size: usize,
    limit: usize,
    middle_index: Option<usize>,
    z: &mut [Complex<f32>],
) {
    z[0] = Complex::new(0.5 * (real_data[0] + imag_data[0]), 0.5 * (real_data[0] - imag_data[0]));
    for k in 1..=limit {
        let x_k = Complex::new(real_data[k], imag_data[k]);
        let x_mk_conj = Complex::new(real_data[half_size - k], -imag_data[half_size - k]);
        let f_even = (x_k + x_mk_conj) * 0.5;
        let x_diff = x_k - x_mk_conj;
        let f_odd = twiddles[k].conj() * x_diff;
        let i_f_odd = Complex::new(-f_odd.im, f_odd.re);
        z[k] = f_even + i_f_odd;
        z[half_size - k] = (f_even - i_f_odd).conj();
    }
    if let Some(k) = middle_index {
        z[k] = Complex::new(real_data[k], -imag_data[k]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Как `test_forward_inverse_even/odd` в `rustfft_ffi_unittest.rs`:
    /// прямое и обратное БПФ возвращают сигнал.
    #[test]
    fn round_trip() {
        for size in [2usize, 4, 5, 7, 16, 128, 2048] {
            let data: Vec<f32> = (0..size).map(|i| ((i * 37 % 11) as f32) - 5.0).collect();
            let mut f = FftFrame::new(size, crate::KERNEL);
            f.do_fft(&data);
            let mut back = vec![0.0; size];
            f.do_inverse_fft(&mut back);
            for (a, b) in data.iter().zip(&back) {
                assert!((a - b).abs() < 1e-4, "size {size}: {a} vs {b}");
            }
        }
    }

    /// DC и Найквист упакованы в `real[0]` и `imag[0]`.
    #[test]
    fn packing() {
        let mut f = FftFrame::new(8, crate::KERNEL);
        f.do_fft(&[1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0]);
        assert_eq!(f.real()[0], 0.0);
        assert_eq!(f.imag()[0], 8.0);
    }

    /// Длины комплексного БПФ, которые запрашивает движок: анализатор (fftSize 32…32768 →
    /// 16…16384) и таблицы волн (2048, 4096, 16384 → 1024, 2048, 8192); плюс малые.
    const POW2: std::ops::RangeInclusive<u32> = 0..=14;

    /// Детерминированный сигнал с разными порядками величин.
    fn signal(n: usize) -> Vec<C> {
        let mut s = 0x1234_5678u32;
        let mut next = || {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (s >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
        };
        (0..n).map(|i| C::new(next() * (1 + i % 7) as f32, next() / (1 + i % 3) as f32)).collect()
    }

    type Run = Box<dyn Fn(&mut [C])>;
    type Port = fn(usize, bool) -> Run;

    fn avx_port(n: usize, inverse: bool) -> Run {
        let plan = avx::Plan::new(n, inverse).unwrap();
        Box::new(move |x| plan.process(x, &mut vec![C::new(0.0, 0.0); plan.scratch_len()]))
    }
    fn neon_port(n: usize, inverse: bool) -> Run {
        let plan = neon::Plan::new(n, inverse).unwrap();
        Box::new(move |x| plan.process(x, &mut vec![C::new(0.0, 0.0); plan.scratch_len()]))
    }

    /// Переносы планов — это БПФ: сверка с прямым ДПФ в f64 на любом хосте.
    #[test]
    fn ports_are_dft() {
        for (name, port) in [("avx", avx_port as Port), ("neon", neon_port as Port)] {
            for p in POW2 {
                let n = 1usize << p;
                let x = signal(n);
                for inverse in [false, true] {
                    let mut y = x.clone();
                    port(n, inverse)(&mut y);
                    let sign = if inverse { 1.0 } else { -1.0 };
                    for k in (0..n).step_by((n / 61).max(1)) {
                        let (mut re, mut im) = (0f64, 0f64);
                        for (j, v) in x.iter().enumerate() {
                            let a = sign * 2.0 * std::f64::consts::PI * ((j * k) % n) as f64 / n as f64;
                            re += f64::from(v.re) * a.cos() - f64::from(v.im) * a.sin();
                            im += f64::from(v.re) * a.sin() + f64::from(v.im) * a.cos();
                        }
                        let tol = 1e-4 * (n as f64).sqrt() * (p as f64 + 1.0);
                        assert!(
                            (f64::from(y[k].re) - re).abs() < tol && (f64::from(y[k].im) - im).abs() < tol,
                            "{name} n {n} inverse {inverse} k {k}: {:?} vs ({re}, {im})",
                            y[k]
                        );
                    }
                }
            }
        }
    }

    /// Перенос побитно совпадает с родным планом `rustfft` для всех длин и обоих направлений.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn assert_port_matches(name: &str, port: Port, native: &mut dyn FnMut(usize, bool) -> Arc<dyn Fft<f32>>) {
        for p in POW2 {
            let n = 1usize << p;
            let x = signal(n);
            for inverse in [false, true] {
                let mut want = x.clone();
                native(n, inverse).process(&mut want);
                let mut got = x.clone();
                port(n, inverse)(&mut got);
                for (k, (a, b)) in got.iter().zip(&want).enumerate() {
                    assert!(
                        a.re.to_bits() == b.re.to_bits() && a.im.to_bits() == b.im.to_bits(),
                        "{name} n {n} inverse {inverse} k {k}: {a:?} vs {b:?}"
                    );
                }
            }
        }
    }

    /// `avx.rs` против `FftPlannerAvx` — на x86-64 с AVX и FMA (на ПК); без них сверять не с чем.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn avx_port_matches_rustfft_avx() {
        let Ok(mut planner) = FftPlannerAvx::<f32>::new() else {
            eprintln!("avx_port_matches_rustfft_avx: нет AVX/FMA, сверка пропущена");
            return;
        };
        assert_port_matches("avx", avx_port, &mut |n, inv| {
            if inv { planner.plan_fft_inverse(n) } else { planner.plan_fft_forward(n) }
        });
    }

    /// `neon.rs` против `FftPlannerNeon` — на aarch64.
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn neon_port_matches_rustfft_neon() {
        let mut planner = FftPlannerNeon::<f32>::new().expect("NEON на aarch64");
        assert_port_matches("neon", neon_port, &mut |n, inv| {
            if inv { planner.plan_fft_inverse(n) } else { planner.plan_fft_forward(n) }
        });
    }
}
