//! `PeriodicWave` и `OscillatorNode` Chromium 157: `modules/webaudio/
//! periodic_wave_handler.cc`, `oscillator_handler.cc` и векторные ядра
//! `cpu/x86/oscillator_kernel_sse2.cc`, `cpu/arm/oscillator_kernel_neon.cc`.
//! Векторные ядра повторены поэлементно в тех же типах и том же порядке
//! операций (f32/f64), ядро выбирается по архитектуре, как при сборке Chrome.

use crate::AudioError;
use crate::fft::FftFrame;

/// `OscillatorNode.type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OscillatorType {
    Sine,
    Square,
    Sawtooth,
    Triangle,
    Custom,
}

const NUMBER_OF_OCTAVE_BANDS: u32 = 3;
const MAX_PERIODIC_WAVE_SIZE: usize = 16384;
const CENTS_PER_OCTAVE: f32 = 1200.0;
const CENTS_PER_RANGE: f32 = CENTS_PER_OCTAVE / NUMBER_OF_OCTAVE_BANDS as f32;

/// `OscillatorHandler::kInterpolate2Point`/`kInterpolate3Point`.
const INTERPOLATE_2_POINT: f32 = 0.3;
const INTERPOLATE_3_POINT: f32 = 0.16;

/// `GetPeriodicWaveSize`.
fn periodic_wave_size(sample_rate: f32) -> usize {
    if sample_rate <= 24000.0 {
        2048
    } else if sample_rate <= 88200.0 {
        4096
    } else {
        MAX_PERIODIC_WAVE_SIZE
    }
}

/// Архитектура профиля: векторное ядро осциллятора и план БПФ, с которыми собран Chrome
/// под неё; без явного выбора — архитектура хоста (`KERNEL`). Ядра осциллятора — переносимый Rust
/// и считают одинаково на любом хосте; план БПФ — см. `fft.rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kernel {
    /// Chrome x86-64.
    Sse2,
    /// Chrome arm64.
    Neon,
    Scalar,
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const KERNEL: Kernel = Kernel::Sse2;
#[cfg(target_arch = "aarch64")]
pub const KERNEL: Kernel = Kernel::Neon;
#[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")))]
pub const KERNEL: Kernel = Kernel::Scalar;

/// Таблицы волны, ограниченные по полосе (`PeriodicWaveHandler`).
#[derive(Debug, Clone, PartialEq)]
pub struct PeriodicWave {
    size: usize,
    number_of_ranges: usize,
    lowest_fundamental_frequency: f32,
    rate_scale: f32,
    tables: Vec<Vec<f32>>,
}

/// Таблицы для одной частоты: индексы «нижней» и «верхней» таблиц и
/// коэффициент интерполяции между ними.
#[derive(Debug, Clone, Copy)]
struct WaveData {
    lower: usize,
    higher: usize,
    factor: f32,
}

impl PeriodicWave {
    fn empty(sample_rate: f32) -> Self {
        let size = periodic_wave_size(sample_rate);
        Self {
            size,
            number_of_ranges: (NUMBER_OF_OCTAVE_BANDS as f32 * (size as f32).log2()).round() as usize,
            lowest_fundamental_frequency: sample_rate / size as f32,
            rate_scale: size as f32 / sample_rate,
            tables: Vec::new(),
        }
    }

    /// `PeriodicWave::Create`: длины `real` и `imag` равны и не меньше 2
    /// (иначе `IndexSizeError`); `kernel` — архитектура профиля (план БПФ).
    pub fn new(
        sample_rate: f32,
        real: &[f32],
        imag: &[f32],
        disable_normalization: bool,
        kernel: Kernel,
    ) -> Result<Self, AudioError> {
        if real.len() != imag.len() {
            return Err(AudioError::IndexSize("length of real array and imag array must match"));
        }
        if real.len() < 2 {
            return Err(AudioError::IndexSize("length of the real array"));
        }
        let mut wave = Self::empty(sample_rate);
        wave.create_band_limited_tables(real, imag, disable_normalization, kernel);
        Ok(wave)
    }

    /// `PeriodicWaveHandler::CreateBasicWaveform`.
    pub(crate) fn basic(sample_rate: f32, shape: OscillatorType, kernel: Kernel) -> Self {
        let mut wave = Self::empty(sample_rate);
        let half_size = wave.size / 2;
        let real = vec![0.0_f32; half_size];
        let mut imag = vec![0.0_f32; half_size];
        for (n, b) in imag.iter_mut().enumerate().skip(1) {
            let pi_factor = 2.0 / (n as f32 * std::f32::consts::PI);
            *b = match shape {
                OscillatorType::Sine => {
                    if n == 1 {
                        1.0
                    } else {
                        0.0
                    }
                }
                OscillatorType::Square => {
                    if n & 1 == 1 {
                        2.0 * pi_factor
                    } else {
                        0.0
                    }
                }
                OscillatorType::Sawtooth => pi_factor * if n & 1 == 1 { 1.0 } else { -1.0 },
                OscillatorType::Triangle => {
                    if n & 1 == 1 {
                        2.0 * (pi_factor * pi_factor) * if ((n - 1) >> 1) & 1 == 1 { -1.0 } else { 1.0 }
                    } else {
                        0.0
                    }
                }
                OscillatorType::Custom => unreachable!("basic waveform"),
            };
        }
        wave.create_band_limited_tables(&real, &imag, false, kernel);
        wave
    }

    /// `PeriodicWaveHandler::CreateBandLimitedTables`.
    fn create_band_limited_tables(
        &mut self,
        real_data: &[f32],
        imag_data: &[f32],
        disable_normalization: bool,
        kernel: Kernel,
    ) {
        let mut normalization_scale = 0.5_f32;
        let fft_size = self.size;
        let half_size = fft_size / 2;
        let max_number_of_partials = half_size as u32;
        let number_of_components = real_data.len().min(half_size);
        let mut frame = FftFrame::new(fft_size, kernel);
        for range_index in 0..self.number_of_ranges {
            let scale = fft_size as f32;
            for (o, x) in frame.real_mut().iter_mut().zip(&real_data[..number_of_components]) {
                *o = x * scale;
            }
            for (o, x) in frame.imag_mut().iter_mut().zip(&imag_data[..number_of_components]) {
                *o = x * -scale;
            }
            let cents_to_cull = range_index as f32 * CENTS_PER_RANGE;
            // `pow(2, float)` — перегрузка double.
            let culling_scale = 2.0_f64.powf(f64::from(-cents_to_cull / CENTS_PER_OCTAVE)) as f32;
            let number_of_partials = (culling_scale * max_number_of_partials as f32) as u32 as usize;
            let from = number_of_components.min(number_of_partials + 1);
            for i in from..half_size {
                frame.real_mut()[i] = 0.0;
                frame.imag_mut()[i] = 0.0;
            }
            frame.real_mut()[0] = 0.0;
            frame.imag_mut()[0] = 0.0;
            let mut table = vec![0.0_f32; fft_size];
            frame.do_inverse_fft(&mut table);
            if !disable_normalization && range_index == 0 {
                // `Vmaxmgv`.
                let max_value = table.iter().fold(0.0_f32, |m, x| m.max(x.abs()));
                if max_value != 0.0 {
                    normalization_scale = 1.0 / max_value;
                }
            }
            table.iter_mut().for_each(|x| *x *= normalization_scale);
            self.tables.push(table);
        }
    }

    /// `WaveDataForFundamentalFrequency` (скалярный вариант).
    fn wave_data(&self, fundamental_frequency: f32) -> WaveData {
        let f = fundamental_frequency.abs();
        let ratio = if f > 0.0 { f / self.lowest_fundamental_frequency } else { 0.5 };
        let cents = f64::from(ratio).log2() as f32 * CENTS_PER_OCTAVE;
        let last = (self.number_of_ranges - 1) as f32;
        let pitch_range = (1.0 + cents / CENTS_PER_RANGE).clamp(0.0, last);
        self.ranges(pitch_range, pitch_range as u32 as usize)
    }

    fn ranges(&self, pitch_range: f32, index1: usize) -> WaveData {
        let index2 = if index1 < self.number_of_ranges - 1 { index1 + 1 } else { index1 };
        WaveData { lower: index2, higher: index1, factor: pitch_range - index1 as f32 }
    }

    /// `WaveDataForFundamentalFrequency` для четырёх частот: SSE2 считает как
    /// скалярный вариант; NEON делит умножением на обратное.
    fn wave_data4(&self, frequency: [f32; 4], kernel: Kernel) -> [WaveData; 4] {
        match kernel {
            Kernel::Sse2 | Kernel::Scalar => frequency.map(|f| self.wave_data(f)),
            Kernel::Neon => {
                let inv_lowest = 1.0 / self.lowest_fundamental_frequency;
                let last = (self.number_of_ranges - 1) as f32;
                frequency.map(|f| {
                    let f = f.abs();
                    let ratio = if f > 0.0 { f * inv_lowest } else { 0.5 };
                    let cents = f64::from(ratio).log2() as f32 * CENTS_PER_OCTAVE;
                    let pitch_range = (1.0 + cents * (1.0 / CENTS_PER_RANGE)).max(0.0).min(last);
                    self.ranges(pitch_range, pitch_range as u32 as usize)
                })
            }
        }
    }
}

/// `std::exp2(detune / 1200)`.
fn detune_to_frequency_multiplier(detune: f32) -> f32 {
    f64::from(detune / 1200.0).exp2() as f32
}

/// `ClampFrequency`: NaN — в Найквист.
fn clamp_frequency(f: f32, nyquist: f32) -> f32 {
    if f.is_nan() { nyquist } else { f.clamp(-nyquist, nyquist) }
}

/// `x - floor(x / size) * size` в double.
fn wrap(x: f64, size: usize) -> f64 {
    x - (x * (1.0 / size as f64)).floor() * size as f64
}

/// `WrapVirtualIndexVector` (SSE2 и NEON одинаково): усечение к нулю и
/// поправка до floor.
fn wrap_f32(x: f32, size: f32, inv: f32) -> f32 {
    let r = x * inv;
    let mut f = r as i32;
    if r < f as f32 {
        f -= 1;
    }
    x - f as f32 * size
}

/// `WrapVirtualIndexVectorPd` (SSE2).
fn wrap_f64_sse(x: f64, size: f64, inv: f64) -> f64 {
    let r = x * inv;
    let mut f = r as i32;
    if r < f64::from(f) {
        f -= 1;
    }
    x - f64::from(f) * size
}

/// `DoInterpolation`.
fn do_interpolation(vri: f64, incr: f32, mask: usize, tif: f32, lower: &[f32], higher: &[f32]) -> f32 {
    let mut sample_lower = 0.0_f64;
    let mut sample_higher = 0.0_f64;
    let read_index_0 = vri as u32 as usize;
    if incr >= INTERPOLATE_2_POINT {
        let i2 = (read_index_0 + 1) & mask;
        let i0 = read_index_0 & mask;
        let f = f64::from(vri as f32 - i0 as f32);
        sample_higher = (1.0 - f) * f64::from(higher[i0]) + f * f64::from(higher[i2]);
        sample_lower = (1.0 - f) * f64::from(lower[i0]) + f * f64::from(lower[i2]);
    } else if incr >= INTERPOLATE_3_POINT {
        let idx = [-1_isize, 0, 1].map(|k| (read_index_0 as isize + k) as usize & mask);
        let t = vri - read_index_0 as f64;
        let a = [0.5 * t * (t - 1.0), 1.0 - t * t, 0.5 * t * (t + 1.0)];
        for k in 0..3 {
            sample_lower += a[k] * f64::from(lower[idx[k]]);
            sample_higher += a[k] * f64::from(higher[idx[k]]);
        }
    } else {
        let idx = [-2_isize, -1, 0, 1, 2].map(|k| (read_index_0 as isize + k) as usize & mask);
        let t = vri - read_index_0 as f64;
        let t2 = t * t;
        let a = [
            t * (t2 - 1.0) * (t - 2.0) / 24.0,
            -t * (t - 1.0) * (t2 - 4.0) / 6.0,
            (t2 - 1.0) * (t2 - 4.0) / 4.0,
            -t * (t + 1.0) * (t2 - 4.0) / 6.0,
            t * (t2 - 1.0) * (t + 2.0) / 24.0,
        ];
        for k in 0..5 {
            sample_lower += a[k] * f64::from(lower[idx[k]]);
            sample_higher += a[k] * f64::from(higher[idx[k]]);
        }
    }
    (f64::from(1.0 - tif) * sample_higher + f64::from(tif) * sample_lower) as f32
}

/// Линейная интерполяция в f32 внутри таблиц и между ними (ядра K-rate и
/// A-rate всех вариантов).
fn lerp_sample(s1l: f32, s2l: f32, s1h: f32, s2h: f32, f: f32, tif: f32) -> f32 {
    let high = s1h + f * (s2h - s1h);
    let low = s1l + f * (s2l - s1l);
    high + tif * (low - high)
}

/// Что `UpdateSchedulingInfo` отдал узлу на квант.
pub(crate) struct Scheduled {
    pub(crate) offset: usize,
    pub(crate) frames: usize,
    pub(crate) start_frame_offset: f64,
}

/// Значения `frequency`/`detune` на квант: k-rate (`FinalValue`) или
/// посэмпловые (`CalculateSampleAccurateValues`).
pub(crate) enum ParamValues<'a> {
    KRate(f32),
    Sampled(&'a [f32]),
}

/// Состояние `OscillatorHandler`.
pub(crate) struct Oscillator {
    pub(crate) wave: std::sync::Arc<PeriodicWave>,
    pub(crate) kind: OscillatorType,
    virtual_read_index: f64,
    phase_increments: Vec<f32>,
    detune_values: Vec<f32>,
}

impl Oscillator {
    pub(crate) fn new(wave: std::sync::Arc<PeriodicWave>, kind: OscillatorType, quantum: usize) -> Self {
        Self { wave, kind, virtual_read_index: 0.0, phase_increments: vec![0.0; quantum], detune_values: vec![0.0; quantum] }
    }

    /// `CalculateSampleAccuratePhaseIncrements`.
    fn phase_increments(&mut self, frequency: &ParamValues, detune: &ParamValues, nyquist: f32) -> bool {
        let mut has_sample_accurate = false;
        let mut has_frequency_changes = false;
        let mut final_scale = self.wave.rate_scale;
        match frequency {
            ParamValues::Sampled(v) => {
                has_sample_accurate = true;
                has_frequency_changes = true;
                self.phase_increments[..v.len()].copy_from_slice(v);
            }
            ParamValues::KRate(f) => final_scale *= f,
        }
        match detune {
            ParamValues::Sampled(v) => {
                has_sample_accurate = true;
                let k = (1.0_f64 / 1200.0) as f32;
                let values = if has_frequency_changes { &mut self.detune_values } else { &mut self.phase_increments };
                for (o, d) in values.iter_mut().zip(v.iter()) {
                    *o = f64::from(d * k).exp2() as f32;
                }
                if has_frequency_changes {
                    for (p, d) in self.phase_increments.iter_mut().zip(&self.detune_values).take(v.len()) {
                        *p *= d;
                    }
                }
            }
            ParamValues::KRate(d) => final_scale *= detune_to_frequency_multiplier(*d),
        }
        if has_sample_accurate {
            for p in &mut self.phase_increments {
                *p = clamp_frequency(*p, nyquist) * final_scale;
            }
        }
        has_sample_accurate
    }

    /// `OscillatorHandler::Process` после `UpdateSchedulingInfo`: `out` —
    /// канал кванта, кадры вне `[offset, offset + frames)` уже нули.
    pub(crate) fn process(
        &mut self,
        out: &mut [f32],
        s: &Scheduled,
        frequency: ParamValues,
        detune: ParamValues,
        nyquist: f32,
        kernel: Kernel,
    ) {
        let size = self.wave.size;
        let mut vri = self.virtual_read_index;
        let rate_scale = self.wave.rate_scale;
        let sample_accurate = self.phase_increments(&frequency, &detune, nyquist);
        let mut freq = 0.0_f32;
        if !sample_accurate {
            let (ParamValues::KRate(f), ParamValues::KRate(d)) = (&frequency, &detune) else { unreachable!() };
            freq = clamp_frequency(f * detune_to_frequency_multiplier(*d), nyquist);
        }
        let mut dest = s.offset;
        let mut n = s.frames;
        if s.start_frame_offset > 0.0 {
            dest += 1;
            n -= 1;
            vri += (1.0 - s.start_frame_offset) * f64::from(freq) * f64::from(rate_scale);
            debug_assert!(vri < size as f64);
        } else if s.start_frame_offset < 0.0 {
            vri = -s.start_frame_offset * f64::from(freq) * f64::from(rate_scale);
        }
        let out = &mut out[dest..dest + n];
        self.virtual_read_index =
            if sample_accurate { self.process_a_rate(out, vri, kernel) } else { self.process_k_rate(out, vri, freq, kernel) };
    }

    /// `ProcessKRate`.
    fn process_k_rate(&self, out: &mut [f32], vri: f64, frequency: f32, kernel: Kernel) -> f64 {
        let w = &self.wave;
        let mask = w.size - 1;
        let n = out.len();
        let wd = w.wave_data(frequency);
        let rate_scale = w.rate_scale;
        let incr = frequency * rate_scale;
        let mut vri = vri;
        if incr >= INTERPOLATE_2_POINT {
            let (k, v_index) = self.k_rate_vector(out, vri, frequency, kernel);
            if k < n {
                self.k_rate_scalar(&mut out[k..], v_index, frequency);
            }
            vri += f64::from(n as f32 * incr);
            wrap(vri, w.size)
        } else {
            let (lower, higher) = (&w.tables[wd.lower], &w.tables[wd.higher]);
            for o in out.iter_mut() {
                *o = do_interpolation(vri, incr.abs(), mask, wd.factor, lower, higher);
                vri += f64::from(incr);
                vri = wrap(vri, w.size);
            }
            vri
        }
    }

    /// `ProcessKRateScalar`.
    fn k_rate_scalar(&self, out: &mut [f32], vri: f64, frequency: f32) -> f64 {
        let w = &self.wave;
        let mask = w.size - 1;
        let wd = w.wave_data(frequency);
        let (lower, higher) = (&w.tables[wd.lower], &w.tables[wd.higher]);
        let incr = frequency * w.rate_scale;
        let mut vri = vri;
        for o in out.iter_mut() {
            let i0 = vri as u32 as usize & mask;
            let i1 = (i0 + 1) & mask;
            let f = vri as f32 - i0 as f32;
            *o = lerp_sample(lower[i0], lower[i1], higher[i0], higher[i1], f, wd.factor);
            vri += f64::from(incr);
            vri = wrap(vri, w.size);
        }
        vri
    }

    /// `ProcessKRateVector`: индекс чтения — четыре f32, как в регистре.
    fn k_rate_vector(&self, out: &mut [f32], vri: f64, frequency: f32, kernel: Kernel) -> (usize, f64) {
        if kernel == Kernel::Scalar {
            return (0, vri);
        }
        let w = &self.wave;
        let mask = w.size - 1;
        let incr = frequency * w.rate_scale;
        let wd = w.wave_data(frequency);
        let (lower, higher) = (&w.tables[wd.lower], &w.tables[wd.higher]);
        let wave_size = w.size as f32;
        let inv_wave_size = 1.0_f32 / w.size as f32;
        let v_incr = 4.0 * incr;
        let mut v: [f32; 4] = match kernel {
            Kernel::Sse2 => [0, 1, 2, 3].map(|m| (vri + f64::from(m as f32 * incr)) as f32),
            _ => {
                let flt = vri as f32;
                [0, 1, 2, 3].map(|m| flt + m as f32 * incr)
            }
        };
        v = v.map(|x| wrap_f32(x, wave_size, inv_wave_size));
        let mut k = 0;
        for chunk in out.as_chunks_mut::<4>().0 {
            for (m, o) in chunk.iter_mut().enumerate() {
                // SSE2: `cvttps_epi32`, NEON: `vcvtq_u32_f32`; для индексов в
                // [0, size) одинаково.
                let i0 = match kernel {
                    Kernel::Sse2 => v[m] as i32 as u32 as usize,
                    _ => v[m] as u32 as usize,
                } & mask;
                let i1 = (i0 + 1) & mask;
                let f = v[m] - i0 as f32;
                *o = lerp_sample(lower[i0], lower[i1], higher[i0], higher[i1], f, wd.factor);
            }
            v = v.map(|x| wrap_f32(x + v_incr, wave_size, inv_wave_size));
            k += 4;
        }
        let vri = wrap(vri + f64::from(k as f32 * incr), w.size);
        (k, vri)
    }

    /// `ProcessARate`: вектор по четыре кадра, остаток — скалярно.
    fn process_a_rate(&self, out: &mut [f32], vri: f64, kernel: Kernel) -> f64 {
        let w = &self.wave;
        let mask = w.size - 1;
        let inv_rate_scale = 1.0 / w.rate_scale;
        let incs = &self.phase_increments;
        let mut vri = vri;
        let n = out.len();
        let mut k = 0;
        // На платформах без векторного ядра Chromium всё равно идёт группами
        // по четыре (скалярное `ProcessARateVectorKernel`).
        while k + 4 <= n {
            let pi: [f32; 4] = [incs[k], incs[k + 1], incs[k + 2], incs[k + 3]];
            let is_big = pi.iter().all(|p| p.abs() >= INTERPOLATE_2_POINT);
            let wd = w.wave_data4(pi.map(|p| inv_rate_scale * p), kernel);
            if is_big {
                vri = self.a_rate_kernel(&mut out[k..k + 4], vri, pi, &wd, kernel);
            } else {
                for m in 0..4 {
                    let (lower, higher) = (&w.tables[wd[m].lower], &w.tables[wd[m].higher]);
                    out[k + m] = do_interpolation(vri, pi[m].abs(), mask, wd[m].factor, lower, higher);
                    vri += f64::from(pi[m]);
                    vri = wrap(vri, w.size);
                }
            }
            k += 4;
        }
        for m in k..n {
            let incr = incs[m];
            let wd = w.wave_data(inv_rate_scale * incr);
            let (lower, higher) = (&w.tables[wd.lower], &w.tables[wd.higher]);
            out[m] = do_interpolation(vri, incr.abs(), mask, wd.factor, lower, higher);
            vri += f64::from(incr);
            vri = wrap(vri, w.size);
        }
        vri
    }

    /// `ProcessARateVectorKernel` для четырёх кадров.
    fn a_rate_kernel(&self, out: &mut [f32], vri: f64, pi: [f32; 4], wd: &[WaveData; 4], kernel: Kernel) -> f64 {
        let w = &self.wave;
        let size = w.size;
        let mask = size - 1;
        let table = |m: usize| (&w.tables[wd[m].lower], &w.tables[wd[m].higher]);
        match kernel {
            Kernel::Scalar => {
                let mut vri = vri;
                for m in 0..4 {
                    let i0 = vri as u32 as usize & mask;
                    let i1 = (i0 + 1) & mask;
                    let f = f64::from(vri as f32 - i0 as f32);
                    let (lower, higher) = table(m);
                    let high = (f64::from(higher[i0]) + f * f64::from(higher[i1] - higher[i0])) as f32;
                    let low = (f64::from(lower[i0]) + f * f64::from(lower[i1] - lower[i0])) as f32;
                    out[m] = high + wd[m].factor * (low - high);
                    vri += f64::from(pi[m]);
                    vri = wrap(vri, size);
                }
                vri
            }
            Kernel::Sse2 | Kernel::Neon => {
                let mut incr_sum = [0.0_f64; 4];
                incr_sum[0] = f64::from(pi[0]);
                for m in 1..4 {
                    incr_sum[m] = incr_sum[m - 1] + f64::from(pi[m]);
                }
                let x = [vri, vri + incr_sum[0], vri + incr_sum[1], vri + incr_sum[2]];
                let inv = 1.0 / size as f64;
                // Индекс чтения (целое) и его значение в f32.
                let idx: [(usize, f32); 4] = match kernel {
                    Kernel::Sse2 => x.map(|x| {
                        let x = wrap_f64_sse(x, size as f64, inv);
                        (x as i32 as u32 as usize & mask, x as f32)
                    }),
                    _ => x.map(|x| {
                        let v = wrap_f32(wrap(x, size) as f32, size as f32, inv as f32);
                        (v as u32 as usize & mask, v)
                    }),
                };
                for m in 0..4 {
                    let (i0, v) = idx[m];
                    let i1 = (i0 + 1) & mask;
                    let f = v - i0 as f32;
                    let (lower, higher) = table(m);
                    out[m] = lerp_sample(lower[i0], lower[i1], higher[i0], higher[i1], f, wd[m].factor);
                }
                wrap(vri + incr_sum[3], size)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_layout() {
        let w = PeriodicWave::basic(44100.0, OscillatorType::Sine, KERNEL);
        assert_eq!(w.size, 4096);
        assert_eq!(w.number_of_ranges, 36);
        assert_eq!(w.tables.len(), 36);
        // Нормировка: пик первой таблицы — 1.
        let peak = w.tables[0].iter().fold(0.0_f32, |m, x| m.max(x.abs()));
        assert!((peak - 1.0).abs() < 1e-6);
        assert_eq!(PeriodicWave::basic(22050.0, OscillatorType::Sine, KERNEL).size, 2048);
        assert_eq!(PeriodicWave::basic(96000.0, OscillatorType::Sine, KERNEL).size, 16384);
    }

    #[test]
    fn custom_wave_errors() {
        assert!(PeriodicWave::new(44100.0, &[0.0], &[0.0], false, KERNEL).is_err());
        assert!(PeriodicWave::new(44100.0, &[0.0, 0.0], &[0.0], false, KERNEL).is_err());
        assert!(PeriodicWave::new(44100.0, &[0.0, 0.0], &[0.0, 1.0], false, KERNEL).is_ok());
    }
}
