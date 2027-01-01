//! Перенос `platform/audio/dynamics_compressor.cc` (Chromium 157) по шагам и
//! по типам: f32 там, где f32 у Chromium; приведения к f64 — там же, где у него.

use crate::math;

const METERING_RELEASE_TIME_CONSTANT: f32 = 0.325;
const UNINITIALIZED: f32 = -1.0;
const PRE_DELAY: f32 = 0.006;
const RELEASE_ZONE1: f32 = 0.09;
const RELEASE_ZONE2: f32 = 0.16;
const RELEASE_ZONE3: f32 = 0.42;
const RELEASE_ZONE4: f32 = 0.98;
const SAT_RELEASE_TIME: f32 = 0.0025;
const MAX_PRE_DELAY_FRAMES: usize = 1024;
const MAX_PRE_DELAY_FRAMES_MASK: usize = MAX_PRE_DELAY_FRAMES - 1;
const DEFAULT_PRE_DELAY_FRAMES: usize = 256;
const DIVISION_FRAMES: usize = 32;
const PI_OVER_TWO_FLOAT: f32 = std::f32::consts::PI / 2.0;

// Коэффициенты считаются в f32, как `constexpr float` у Chromium; литералы —
// дословно из исходника, поэтому длиннее точности f32.
#[allow(clippy::excessive_precision)]
fn release_base() -> [f32; 5] {
    let (z1, z2, z3, z4) = (RELEASE_ZONE1, RELEASE_ZONE2, RELEASE_ZONE3, RELEASE_ZONE4);
    [
        0.999_999_999_999_999_8_f32 * z1 + 1.843_221_968_432_392_3e-16_f32 * z2
            - 1.937_339_435_167_642_3e-16_f32 * z3
            + 8.824_516_011_816_245e-18_f32 * z4,
        -1.578_832_035_284_588_8_f32 * z1 + 2.330_583_703_207_428_6_f32 * z2
            - 0.914_119_420_484_042_9_f32 * z3
            + 0.162_367_752_561_203_2_f32 * z4,
        0.533_414_286_910_642_4_f32 * z1 - 1.272_736_789_213_631_f32 * z2
            + 0.925_885_604_220_751_2_f32 * z3
            - 0.186_563_101_917_762_26_f32 * z4,
        0.087_834_631_382_072_34_f32 * z1 - 0.169_416_296_792_562_2_f32 * z2
            + 0.085_880_579_515_952_72_f32 * z3
            - 0.004_298_914_105_462_83_f32 * z4,
        -0.042_416_883_008_123_074_f32 * z1 + 0.111_569_382_798_760_2_f32 * z2
            - 0.097_646_763_252_658_72_f32 * z3
            + 0.028_494_263_462_021_576_f32 * z4,
    ]
}

fn ensure_finite(x: f32, default: f32) -> f32 {
    if x.is_finite() { x } else { default }
}

/// Параметры k-rate, уже приведённые к номинальному диапазону.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CompressorParams {
    pub threshold: f32,
    pub knee: f32,
    pub ratio: f32,
    pub attack: f32,
    pub release: f32,
}

pub(crate) struct DynamicsCompressor {
    sample_rate: f32,
    pre_delay: [Vec<f32>; 2],
    pre_delay_read: usize,
    pre_delay_write: usize,
    last_pre_delay_frames: usize,
    detector_average: f32,
    compressor_gain: f32,
    metering_gain: f32,
    metering_release_k: f32,
    db_max_attack_compression_diff: f32,
    ratio: f32,
    slope: f32,
    linear_threshold: f32,
    db_threshold: f32,
    db_knee: f32,
    knee_threshold: f32,
    db_knee_threshold: f32,
    db_yknee_threshold: f32,
    knee: f32,
    reduction: f32,
}

impl DynamicsCompressor {
    pub(crate) fn new(sample_rate: f32) -> Self {
        let metering_release_k = math::discrete_time_constant_for_sample_rate(
            f64::from(METERING_RELEASE_TIME_CONSTANT),
            f64::from(sample_rate),
        ) as f32;
        Self {
            sample_rate,
            pre_delay: [vec![0.0; MAX_PRE_DELAY_FRAMES], vec![0.0; MAX_PRE_DELAY_FRAMES]],
            pre_delay_read: 0,
            pre_delay_write: DEFAULT_PRE_DELAY_FRAMES,
            last_pre_delay_frames: DEFAULT_PRE_DELAY_FRAMES,
            detector_average: 0.0,
            compressor_gain: 1.0,
            metering_gain: 1.0,
            metering_release_k,
            db_max_attack_compression_diff: -1.0,
            ratio: UNINITIALIZED,
            slope: UNINITIALIZED,
            linear_threshold: UNINITIALIZED,
            db_threshold: UNINITIALIZED,
            db_knee: UNINITIALIZED,
            knee_threshold: UNINITIALIZED,
            db_knee_threshold: UNINITIALIZED,
            db_yknee_threshold: UNINITIALIZED,
            knee: UNINITIALIZED,
            reduction: 0.0,
        }
    }

    /// `reduction` после последнего кванта (дБ).
    pub(crate) fn reduction(&self) -> f32 {
        self.reduction
    }

    /// Вход — 1 или 2 канала; выход — всегда 2 канала (как у Chromium).
    pub(crate) fn process(&mut self, source: &[Vec<f32>], dest: &mut [Vec<f32>], p: CompressorParams) {
        let frames = dest[0].len();
        let k = self.update_static_curve_parameters(p.threshold, p.knee, p.ratio);
        let linear_post_gain = math::fdlibm_powf(1.0 / self.saturate(1.0, k), 0.6);
        let attack_frames = 0.001_f32.max(p.attack) * self.sample_rate;
        let release_frames = self.sample_rate * p.release;
        let sat_release_frames = SAT_RELEASE_TIME * self.sample_rate;
        let base = release_base();
        let (a, b, c, d, e) = (
            release_frames * base[0],
            release_frames * base[1],
            release_frames * base[2],
            release_frames * base[3],
            release_frames * base[4],
        );
        self.set_pre_delay_time(PRE_DELAY);

        let mut frame_index = 0;
        while frame_index < frames {
            self.detector_average = ensure_finite(self.detector_average, 1.0);
            let desired_gain = self.detector_average;
            let scaled_desired_gain = math::fdlibm_asinf(desired_gain) / PI_OVER_TWO_FLOAT;
            let is_releasing = scaled_desired_gain > self.compressor_gain;
            let mut db_compression_diff = if scaled_desired_gain == 0.0 {
                if is_releasing { -1.0 } else { 1.0 }
            } else {
                math::linear_to_decibels(self.compressor_gain / scaled_desired_gain)
            };
            let envelope_rate = if is_releasing {
                self.db_max_attack_compression_diff = -1.0;
                db_compression_diff = ensure_finite(db_compression_diff, -1.0);
                let mut x = db_compression_diff.clamp(-12.0, 0.0);
                x = 0.25 * (x + 12.0);
                let x2 = x * x;
                let x3 = x2 * x;
                let x4 = x2 * x2;
                let calc_release_frames = a + b * x + c * x2 + d * x3 + e * x4;
                let db_per_frame = 5.0 / calc_release_frames;
                math::decibels_to_linear(db_per_frame)
            } else {
                db_compression_diff = ensure_finite(db_compression_diff, 1.0);
                if self.db_max_attack_compression_diff == -1.0
                    || self.db_max_attack_compression_diff < db_compression_diff
                {
                    self.db_max_attack_compression_diff = db_compression_diff;
                }
                let db_eff_atten_diff = 0.5_f32.max(self.db_max_attack_compression_diff);
                let x = 0.25 / db_eff_atten_diff;
                1.0 - math::fdlibm_powf(x, 1.0 / attack_frames)
            };

            let mut read = self.pre_delay_read;
            let mut write = self.pre_delay_write;
            let mut detector_average = self.detector_average;
            let mut compressor_gain = self.compressor_gain;
            let loop_frames = DIVISION_FRAMES.min(frames - frame_index);
            for _ in 0..loop_frames {
                let mut compressor_input = 0.0_f32;
                for (j, buf) in self.pre_delay.iter_mut().enumerate() {
                    let ch = if source.len() > j { &source[j] } else { &source[0] };
                    let undelayed = ch[frame_index];
                    buf[write] = undelayed;
                    let abs_undelayed = if undelayed > 0.0 { undelayed } else { -undelayed };
                    if compressor_input < abs_undelayed {
                        compressor_input = abs_undelayed;
                    }
                }
                let abs_input = if compressor_input > 0.0 { compressor_input } else { -compressor_input };
                let shaped_input = self.saturate(abs_input, k);
                let attenuation = if abs_input <= 0.0001 { 1.0 } else { shaped_input / abs_input };
                let db_attenuation = 2.0_f32.max(-math::linear_to_decibels(attenuation));
                let db_per_frame = db_attenuation / sat_release_frames;
                let sat_release_rate = math::decibels_to_linear(db_per_frame) - 1.0;
                let rate = if attenuation > detector_average { sat_release_rate } else { 1.0 };
                detector_average += (attenuation - detector_average) * rate;
                detector_average = detector_average.min(1.0);
                detector_average = ensure_finite(detector_average, 1.0);
                if envelope_rate < 1.0 {
                    compressor_gain += (scaled_desired_gain - compressor_gain) * envelope_rate;
                } else {
                    compressor_gain *= envelope_rate;
                    compressor_gain = compressor_gain.min(1.0);
                }
                let post_warp = f64::from(PI_OVER_TWO_FLOAT * compressor_gain).sin() as f32;
                let total_gain = linear_post_gain * post_warp;
                let db_real_gain = math::linear_to_decibels(post_warp);
                if db_real_gain < self.metering_gain {
                    self.metering_gain = db_real_gain;
                } else {
                    self.metering_gain += (db_real_gain - self.metering_gain) * self.metering_release_k;
                }
                for (j, out) in dest.iter_mut().enumerate() {
                    out[frame_index] = self.pre_delay[j][read] * total_gain;
                }
                frame_index += 1;
                read = (read + 1) & MAX_PRE_DELAY_FRAMES_MASK;
                write = (write + 1) & MAX_PRE_DELAY_FRAMES_MASK;
            }
            self.pre_delay_read = read;
            self.pre_delay_write = write;
            self.detector_average = flush_denormal(detector_average);
            self.compressor_gain = flush_denormal(compressor_gain);
        }
        self.reduction = self.metering_gain;
    }

    fn set_pre_delay_time(&mut self, time: f32) {
        // `unsigned pre_delay_frames = pre_delay_time * SampleRate();` — усечение.
        let frames = ((time * self.sample_rate) as usize).min(MAX_PRE_DELAY_FRAMES - 1);
        if self.last_pre_delay_frames != frames {
            self.last_pre_delay_frames = frames;
            for b in &mut self.pre_delay {
                b.fill(0.0);
            }
            self.pre_delay_read = 0;
            self.pre_delay_write = frames;
        }
    }

    fn knee_curve(&self, x: f32, k: f32) -> f32 {
        if x < self.linear_threshold {
            return x;
        }
        self.linear_threshold + (1.0 - f64::from(-k * (x - self.linear_threshold)).exp() as f32) / k
    }

    fn saturate(&self, x: f32, k: f32) -> f32 {
        if x < self.knee_threshold {
            return self.knee_curve(x, k);
        }
        let db_x = math::linear_to_decibels(x);
        let db_y = self.db_yknee_threshold + self.slope * (db_x - self.db_knee_threshold);
        math::decibels_to_linear(db_y)
    }

    fn k_at_slope(&self, desired_slope: f32) -> f32 {
        let db_x = self.db_threshold + self.db_knee;
        let x = math::decibels_to_linear(db_x);
        let mut x2 = 1.0_f32;
        let mut db_x2 = 0.0_f32;
        if x >= self.linear_threshold {
            x2 = (f64::from(x) * 1.001) as f32;
            db_x2 = math::linear_to_decibels(x2);
        }
        let mut min_k = 0.1_f32;
        let mut max_k = 10000.0_f32;
        let mut k = 5.0_f32;
        let mut slope = 1.0_f32;
        for _ in 0..15 {
            if x >= self.linear_threshold {
                let db_y = math::linear_to_decibels(self.knee_curve(x, k));
                let db_y2 = math::linear_to_decibels(self.knee_curve(x2, k));
                slope = (db_y2 - db_y) / (db_x2 - db_x);
            }
            if slope < desired_slope {
                max_k = k;
            } else {
                min_k = k;
            }
            k = (min_k * max_k).sqrt();
        }
        k
    }

    fn update_static_curve_parameters(&mut self, db_threshold: f32, db_knee: f32, ratio: f32) -> f32 {
        if db_threshold != self.db_threshold || db_knee != self.db_knee || ratio != self.ratio {
            self.db_threshold = db_threshold;
            self.linear_threshold = math::decibels_to_linear(db_threshold);
            self.db_knee = db_knee;
            self.ratio = ratio;
            self.slope = 1.0 / ratio;
            let k = self.k_at_slope(1.0 / ratio);
            self.db_knee_threshold = db_threshold + db_knee;
            self.knee_threshold = math::decibels_to_linear(self.db_knee_threshold);
            self.db_yknee_threshold = math::linear_to_decibels(self.knee_curve(self.knee_threshold, k));
            self.knee = k;
        }
        self.knee
    }
}

/// `DenormalDisabler::FlushDenormalFloatToZero`.
fn flush_denormal(x: f32) -> f32 {
    if x.abs() < f32::MIN_POSITIVE { 0.0 } else { x }
}
