//! `RealtimeAnalyser` Chromium 157 (`modules/webaudio/realtime_analyser.cc`):
//! кольцевой буфер входа, окно Блэкмана, `FFTFrame`, сглаживание модулей.

use crate::AudioError;
use crate::fft::FftFrame;
use crate::oscillator::Kernel;
use crate::math::linear_to_decibels;

pub(crate) const MIN_FFT_SIZE: u32 = 32;
pub(crate) const MAX_FFT_SIZE: u32 = 32768;
const DEFAULT_FFT_SIZE: usize = 2048;
const INPUT_BUFFER_SIZE: usize = MAX_FFT_SIZE as usize * 2;

/// `ApplyWindow`: окно Блэкмана в двойной точности.
fn apply_window(p: &mut [f32]) {
    const ALPHA: f64 = 0.16;
    const A0: f64 = 0.5 * (1.0 - ALPHA);
    const A1: f64 = 0.5;
    const A2: f64 = 0.5 * ALPHA;
    const TWO_PI: f64 = 2.0 * std::f64::consts::PI;
    let n = p.len() as f64;
    for (i, v) in p.iter_mut().enumerate() {
        let x = i as f64 / n;
        let window = A0 - A1 * (TWO_PI * x).cos() + A2 * (TWO_PI * 2.0 * x).cos();
        *v *= window as f32;
    }
}

pub(crate) struct Analyser {
    input: Vec<f32>,
    write_index: usize,
    frame: FftFrame,
    kernel: Kernel,
    fft_size: usize,
    magnitude: Vec<f32>,
    smoothing_time_constant: f64,
    min_decibels: f64,
    max_decibels: f64,
    last_analysis_time: f64,
}

impl Analyser {
    pub(crate) fn new(kernel: Kernel) -> Self {
        Self {
            input: vec![0.0; INPUT_BUFFER_SIZE],
            write_index: 0,
            frame: FftFrame::new(DEFAULT_FFT_SIZE, kernel),
            kernel,
            fft_size: DEFAULT_FFT_SIZE,
            magnitude: vec![0.0; DEFAULT_FFT_SIZE / 2],
            smoothing_time_constant: 0.8,
            min_decibels: -100.0,
            max_decibels: -30.0,
            last_analysis_time: -1.0,
        }
    }

    pub(crate) fn fft_size(&self) -> u32 {
        self.fft_size as u32
    }

    /// `AnalyserHandler::SetFftSize` + `RealtimeAnalyser::SetFftSize`.
    pub(crate) fn set_fft_size(&mut self, size: u32) -> Result<(), AudioError> {
        if !(MIN_FFT_SIZE..=MAX_FFT_SIZE).contains(&size) {
            return Err(AudioError::IndexSize("FFT size is outside the range [32, 32768]"));
        }
        if !size.is_power_of_two() {
            return Err(AudioError::IndexSize("FFT size is not a power of two"));
        }
        let size = size as usize;
        if self.fft_size != size {
            self.frame = FftFrame::new(size, self.kernel);
            self.magnitude = vec![0.0; size / 2];
            self.fft_size = size;
        }
        Ok(())
    }

    pub(crate) fn min_decibels(&self) -> f64 {
        self.min_decibels
    }
    pub(crate) fn max_decibels(&self) -> f64 {
        self.max_decibels
    }
    pub(crate) fn smoothing_time_constant(&self) -> f64 {
        self.smoothing_time_constant
    }

    pub(crate) fn set_min_decibels(&mut self, k: f64) -> Result<(), AudioError> {
        if k < self.max_decibels {
            self.min_decibels = k;
            Ok(())
        } else {
            Err(AudioError::IndexSize("minDecibels must be less than maxDecibels"))
        }
    }

    pub(crate) fn set_max_decibels(&mut self, k: f64) -> Result<(), AudioError> {
        if k > self.min_decibels {
            self.max_decibels = k;
            Ok(())
        } else {
            Err(AudioError::IndexSize("maxDecibels must be greater than minDecibels"))
        }
    }

    pub(crate) fn set_smoothing_time_constant(&mut self, k: f64) -> Result<(), AudioError> {
        if (0.0..=1.0).contains(&k) {
            self.smoothing_time_constant = k;
            Ok(())
        } else {
            Err(AudioError::IndexSize("smoothing value is outside the range [0, 1]"))
        }
    }

    /// `WriteInput`: `mono` — вход, уже сведённый в один канал.
    pub(crate) fn write_input(&mut self, mono: &[f32]) {
        let src = &mono[mono.len().saturating_sub(INPUT_BUFFER_SIZE)..];
        let to_end = INPUT_BUFFER_SIZE - self.write_index;
        if src.len() <= to_end {
            self.input[self.write_index..self.write_index + src.len()].copy_from_slice(src);
        } else {
            self.input[self.write_index..].copy_from_slice(&src[..to_end]);
            self.input[..src.len() - to_end].copy_from_slice(&src[to_end..]);
        }
        self.write_index = (self.write_index + src.len()) % INPUT_BUFFER_SIZE;
    }

    fn update(&mut self, current_time: f64) {
        if current_time > self.last_analysis_time {
            self.last_analysis_time = current_time;
            self.do_fft_analysis();
        }
    }

    /// `DoFFTAnalysis`.
    fn do_fft_analysis(&mut self) {
        let n = self.fft_size;
        let w = self.write_index;
        let mut temp = vec![0.0_f32; n];
        if w < n {
            temp[..n - w].copy_from_slice(&self.input[w + INPUT_BUFFER_SIZE - n..]);
            temp[n - w..].copy_from_slice(&self.input[..w]);
        } else {
            temp.copy_from_slice(&self.input[w - n..w]);
        }
        apply_window(&mut temp);
        self.frame.do_fft(&temp);
        self.frame.imag_mut()[0] = 0.0;
        let magnitude_scale = 1.0 / n as f64;
        let k = self.smoothing_time_constant.clamp(0.0, 1.0);
        let (real, imag) = (self.frame.real(), self.frame.imag());
        for (i, d) in self.magnitude.iter_mut().enumerate() {
            // `std::abs(std::complex<double>)` — `hypot`.
            let scalar_magnitude = f64::from(real[i]).hypot(f64::from(imag[i])) * magnitude_scale;
            let v = (k * f64::from(*d) + (1.0 - k) * scalar_magnitude) as f32;
            *d = if v.is_finite() { v } else { 0.0 };
        }
    }

    pub(crate) fn get_float_frequency_data(&mut self, dest: &mut [f32], current_time: f64) {
        self.update(current_time);
        for (d, &m) in dest.iter_mut().zip(&self.magnitude) {
            *d = linear_to_decibels(m);
        }
    }

    pub(crate) fn get_byte_frequency_data(&mut self, dest: &mut [u8], current_time: f64) {
        self.update(current_time);
        let range_scale_factor = if self.max_decibels == self.min_decibels {
            1.0
        } else {
            1.0 / (self.max_decibels - self.min_decibels)
        };
        for (d, &m) in dest.iter_mut().zip(&self.magnitude) {
            let db = f64::from(linear_to_decibels(m));
            *d = clamp_to_byte(255.0 * (db - self.min_decibels) * range_scale_factor);
        }
    }

    fn time_domain(&self) -> impl Iterator<Item = f32> + '_ {
        let start = self.write_index + INPUT_BUFFER_SIZE - self.fft_size;
        (0..self.fft_size).map(move |i| self.input[(start + i) % INPUT_BUFFER_SIZE])
    }

    pub(crate) fn get_float_time_domain_data(&self, dest: &mut [f32]) {
        for (d, v) in dest.iter_mut().zip(self.time_domain()) {
            *d = v;
        }
    }

    pub(crate) fn get_byte_time_domain_data(&self, dest: &mut [u8]) {
        for (d, v) in dest.iter_mut().zip(self.time_domain()) {
            // `128 * (value + 1)`: сложение и умножение в float.
            *d = clamp_to_byte(f64::from(128.0 * (v + 1.0)));
        }
    }
}

/// `static_cast<unsigned char>(ClampTo(x, 0, UCHAR_MAX))`: отсечение по
/// границам, внутри — усечение к целому.
fn clamp_to_byte(x: f64) -> u8 {
    if x >= 255.0 {
        255
    } else if x <= 0.0 {
        0
    } else {
        x as u8
    }
}
