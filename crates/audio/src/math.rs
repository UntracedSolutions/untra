//! Математика так, как её вызывает Chromium: `powf`/`log10f` — из libm
//! платформы (на Linux — glibc, как у Chrome), `fdlibm::*` — перенос
//! `third_party/fdlibm` (`fdlibm.rs`). Float-варианты `fdlibm` — обёртки над
//! двойной точностью с округлением к f32.

use crate::fdlibm;

/// `audio_utilities::DecibelsToLinear`: `powf(10, 0.05f * decibels)`.
/// glibc считает `powf` в double и округляет к f32; libm macOS даёт на 1 ulp
/// иной результат, поэтому считаем так же — независимо от libm платформы.
pub(crate) fn decibels_to_linear(decibels: f32) -> f32 {
    10.0_f64.powf(f64::from(0.05_f32 * decibels)) as f32
}

/// `audio_utilities::LinearToDecibels`: `20 * log10f(linear)`.
pub(crate) fn linear_to_decibels(linear: f32) -> f32 {
    20.0 * f64::from(linear).log10() as f32
}

/// `audio_utilities::DiscreteTimeConstantForSampleRate`: `1 - fdlibm::exp(...)`.
pub(crate) fn discrete_time_constant_for_sample_rate(time_constant: f64, sample_rate: f64) -> f64 {
    1.0 - fdlibm::exp(-1.0 / (sample_rate * time_constant))
}

/// `fdlibm::powf`.
pub(crate) fn fdlibm_powf(x: f32, y: f32) -> f32 {
    fdlibm_pow(f64::from(x), f64::from(y)) as f32
}

/// `fdlibm::pow`.
pub(crate) fn fdlibm_pow(x: f64, y: f64) -> f64 {
    fdlibm::pow(x, y)
}

/// `fdlibm::asinf`.
pub(crate) fn fdlibm_asinf(x: f32) -> f32 {
    fdlibm::asin(f64::from(x)) as f32
}
