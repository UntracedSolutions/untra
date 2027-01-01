//! `AudioBufferSourceHandler` Chromium 157
//! (`modules/webaudio/audio_buffer_source_handler.cc`): гранулы
//! (`start(when, offset, duration)`), петля, `playbackRate`/`detune` (k-rate),
//! частота буфера, отличная от частоты контекста, линейная интерполяция.

use crate::param::{AudioParam, Clock};
use crate::{AudioBuffer, AudioError, Schedule};
use std::sync::Arc;

const MAX_RATE: f64 = 1024.0;

/// `TimeToFloatingSampleFrame`: кадр, округлённый, если он в пределах
/// погрешности от целого.
fn time_to_floating_sample_frame(time: f64, sample_rate: f64) -> f64 {
    let frame = time * sample_rate;
    let round_frame = frame.round();
    let tolerance = round_frame.max(1.0) * (10.0 * f64::EPSILON);
    if (frame - round_frame).abs() <= tolerance { round_frame } else { frame }
}

/// `audio_utilities::TimeToSampleFrame(..., kRoundToNearest)`.
fn time_to_sample_frame(time: f64, sample_rate: f64) -> f64 {
    ((time * sample_rate * 1024.0).round() / 1024.0).round()
}

/// `ClampTo<float>(double)`.
fn clamp_to_f32(x: f64) -> f32 {
    if x >= f64::from(f32::MAX) {
        f32::MAX
    } else if x <= f64::from(f32::MIN) {
        f32::MIN
    } else {
        x as f32
    }
}

pub(crate) struct BufferSource {
    pub(crate) schedule: Schedule,
    pub(crate) playback_rate: AudioParam,
    pub(crate) detune: AudioParam,
    buffer: Option<Arc<AudioBuffer>>,
    is_looping: bool,
    loop_start: f64,
    loop_end: f64,
    virtual_loop_start_frame: f64,
    virtual_loop_end_frame: f64,
    virtual_read_index: f64,
    is_grain: bool,
    grain_offset: f64,
    grain_duration: f64,
    is_duration_given: bool,
    buffer_played_frames: f64,
}

impl BufferSource {
    pub(crate) fn new() -> Self {
        Self {
            schedule: Schedule::default(),
            playback_rate: AudioParam::new(1.0, f32::MIN, f32::MAX, false),
            detune: AudioParam::new(0.0, f32::MIN, f32::MAX, false),
            buffer: None,
            is_looping: false,
            loop_start: 0.0,
            loop_end: 0.0,
            virtual_loop_start_frame: 0.0,
            virtual_loop_end_frame: 0.0,
            virtual_read_index: 0.0,
            is_grain: false,
            grain_offset: 0.0,
            // `kDefaultGrainDuration`.
            grain_duration: 0.020,
            is_duration_given: false,
            buffer_played_frames: 0.0,
        }
    }

    /// `SetBuffer` (только ненулевой буфер).
    pub(crate) fn set_buffer(&mut self, buffer: Arc<AudioBuffer>) -> Result<(), AudioError> {
        if self.buffer.is_some() {
            return Err(AudioError::InvalidState(
                "Cannot set buffer to non-null after it has been already been set to a non-null buffer",
            ));
        }
        self.buffer = Some(buffer);
        if self.is_grain {
            self.clamp_grain_parameters();
        }
        self.update_effective_loop_points();
        self.virtual_read_index = 0.0;
        self.buffer_played_frames = 0.0;
        Ok(())
    }

    /// Число каналов выхода: каналы буфера, без буфера — один.
    pub(crate) fn output_channels(&self) -> usize {
        self.buffer.as_ref().map_or(1, |b| b.number_of_channels())
    }

    pub(crate) fn set_loop(&mut self, looping: bool) {
        self.is_looping = looping;
        self.update_effective_loop_points();
    }
    pub(crate) fn set_loop_start(&mut self, value: f64) {
        self.loop_start = value;
        self.update_effective_loop_points();
    }
    pub(crate) fn set_loop_end(&mut self, value: f64) {
        self.loop_end = value;
        self.update_effective_loop_points();
    }

    /// `StartSource`: `start(when, offset[, duration])`.
    pub(crate) fn start_grain(
        &mut self,
        when: f64,
        offset: f64,
        duration: Option<f64>,
        now: f64,
    ) -> Result<(), AudioError> {
        if self.schedule.start_time.is_some() {
            return Err(AudioError::InvalidState("cannot call start more than once."));
        }
        if when < 0.0 {
            return Err(AudioError::Range("start time"));
        }
        if offset < 0.0 {
            return Err(AudioError::Range("offset"));
        }
        if duration.is_some_and(|d| d < 0.0) {
            return Err(AudioError::Range("duration"));
        }
        self.is_duration_given = duration.is_some();
        self.is_grain = true;
        self.grain_offset = offset;
        self.grain_duration = duration.unwrap_or_else(|| self.buffer.as_ref().map_or(0.0, |b| b.duration()));
        self.schedule.start(when, now)?;
        if self.buffer.is_some() {
            self.clamp_grain_parameters();
        }
        Ok(())
    }

    /// `ClampGrainParameters`.
    fn clamp_grain_parameters(&mut self) {
        let Some(buffer) = self.buffer.as_ref() else { return };
        let buffer_duration = buffer.duration();
        let sr = f64::from(buffer.sample_rate());
        self.grain_offset = clamp_f64(self.grain_offset, 0.0, buffer_duration);
        self.grain_duration = if self.is_duration_given {
            clamp_f64(self.grain_duration, 0.0, f64::INFINITY)
        } else {
            f64::INFINITY
        };
        self.virtual_read_index = if self.playback_rate.intrinsic() == 1.0 && self.detune.intrinsic() == 0.0 {
            time_to_sample_frame(self.grain_offset, sr)
        } else {
            self.grain_offset * sr
        };
    }

    /// `UpdateEffectiveLoopPoints`.
    fn update_effective_loop_points(&mut self) {
        let Some(buffer) = self.buffer.as_ref() else {
            self.virtual_loop_start_frame = 0.0;
            self.virtual_loop_end_frame = 0.0;
            return;
        };
        let buffer_duration = buffer.duration();
        let sr = f64::from(buffer.sample_rate());
        let buffer_length = buffer.length() as f64;
        self.virtual_loop_start_frame = 0.0;
        self.virtual_loop_end_frame = buffer_length;
        if !self.is_looping {
            return;
        }
        let start = self.loop_start.clamp(0.0, buffer_duration);
        let end = if self.loop_end == 0.0 { buffer_duration } else { self.loop_end.clamp(0.0, buffer_duration) };
        if start < end {
            if start > 0.0 {
                self.virtual_loop_start_frame = time_to_floating_sample_frame(start, sr);
            }
            if end < buffer_duration {
                self.virtual_loop_end_frame = time_to_floating_sample_frame(end, sr);
            }
        }
        if self.virtual_loop_start_frame >= self.virtual_loop_end_frame {
            self.virtual_loop_start_frame = 0.0;
            self.virtual_loop_end_frame = buffer_length;
        }
    }

    /// `ComputePlaybackRate`.
    fn compute_playback_rate(&mut self, context_rate: f64, now: Clock) -> f64 {
        let sample_rate_factor = self.buffer.as_ref().map_or(1.0, |b| f64::from(b.sample_rate()) / context_rate);
        let base = f64::from(self.playback_rate.final_value(now));
        let mut rate = sample_rate_factor * base;
        // `fdlibm::pow(2, detune / 1200)`: деление во float.
        rate *= crate::math::fdlibm_pow(2.0, f64::from(self.detune.final_value(now) / 1200.0));
        clamp_f64(rate, -MAX_RATE, MAX_RATE)
    }

    /// `Process`: выход на один квант.
    pub(crate) fn process(&mut self, now: Clock, frames: usize) -> Vec<Vec<f32>> {
        let mut out = vec![vec![0.0_f32; frames]; self.output_channels()];
        let Some(buffer) = self.buffer.clone() else {
            if self.schedule.start_time.is_some() {
                self.schedule.finished = true;
            }
            return out;
        };
        let Some(s) = self.schedule.update(now.sample_rate, now.frame, frames) else { return out };
        if !self.render_from_buffer(&buffer, &mut out, s.offset, s.frames, s.start_frame_offset, now) {
            out.iter_mut().for_each(|c| c.fill(0.0));
        }
        out
    }

    /// `RenderFromBuffer`.
    fn render_from_buffer(
        &mut self,
        buffer: &AudioBuffer,
        out: &mut [Vec<f32>],
        destination_frame_offset: usize,
        number_of_frames: usize,
        start_time_offset: f64,
        now: Clock,
    ) -> bool {
        let mut write_index = destination_frame_offset;
        let buffer_length = buffer.length();
        let virtual_start_frame = self.virtual_loop_start_frame;
        let virtual_end_frame = self.virtual_loop_end_frame;
        let virtual_delta_frames = virtual_end_frame - virtual_start_frame;
        let rate = self.compute_playback_rate(now.sample_rate, now);
        if rate.abs() > virtual_delta_frames {
            return false;
        }
        let mut virtual_read_index = self.virtual_read_index;
        let mut frames_to_process = number_of_frames as i64;
        if rate >= 0.0 {
            if self.is_looping && virtual_read_index >= virtual_end_frame {
                virtual_read_index = virtual_start_frame.min((buffer_length - 1) as f64);
                self.virtual_read_index = virtual_read_index;
            }
            if start_time_offset < 0.0 && rate != 0.0 {
                let skipped = (start_time_offset * rate).abs();
                virtual_read_index += skipped;
                self.buffer_played_frames += skipped;
            }
        } else {
            if self.is_looping && virtual_read_index < virtual_start_frame {
                virtual_read_index = virtual_start_frame;
                self.virtual_read_index = virtual_read_index;
            }
            if start_time_offset < 0.0 {
                let skipped = (start_time_offset * rate).abs();
                virtual_read_index -= skipped;
                self.buffer_played_frames += skipped;
            }
            while frames_to_process > 0 && virtual_read_index >= buffer_length as f64 {
                for c in out.iter_mut() {
                    c[write_index] = 0.0;
                }
                write_index += 1;
                virtual_read_index += rate;
                frames_to_process -= 1;
            }
        }
        let mut stopping = false;
        if self.is_duration_given {
            let max_source_frames = self.grain_duration * f64::from(buffer.sample_rate());
            let left = max_source_frames - self.buffer_played_frames;
            if left <= 0.0 {
                frames_to_process = 0;
                stopping = true;
            } else if rate != 0.0 {
                let until_limit = (left / rate.abs()).ceil();
                if until_limit < frames_to_process as f64 {
                    frames_to_process = until_limit as i64;
                    stopping = true;
                }
            }
        }
        if !self.is_looping
            && ((rate >= 0.0 && virtual_read_index >= buffer_length as f64) || (rate < 0.0 && virtual_read_index < 0.0))
        {
            virtual_read_index = virtual_read_index.clamp(0.0, buffer_length as f64);
            frames_to_process = 0;
            stopping = true;
        }
        let ctx = Paths { buffer, out, looping: self.is_looping, virtual_start_frame, virtual_delta_frames, virtual_end_frame };
        let (wi, vri, finished) = if rate == 1.0
            && virtual_read_index == virtual_read_index.floor()
            && virtual_delta_frames == virtual_delta_frames.floor()
            && virtual_end_frame == virtual_end_frame.floor()
        {
            ctx.fast(frames_to_process, write_index, virtual_read_index)
        } else {
            ctx.interpolated(rate, frames_to_process, write_index, virtual_read_index)
        };
        write_index = wi;
        virtual_read_index = vri;
        if finished {
            self.schedule.finished = true;
        }
        if rate != 0.0 {
            self.buffer_played_frames += (write_index - destination_frame_offset) as f64 * rate.abs();
        }
        if stopping {
            for c in out.iter_mut() {
                c[write_index..destination_frame_offset + number_of_frames].fill(0.0);
            }
            self.schedule.finished = true;
        }
        self.virtual_read_index = virtual_read_index;
        true
    }
}

/// `ClampTo(double, min, max)` с той же проверкой границ, что в WTF.
fn clamp_f64(x: f64, min: f64, max: f64) -> f64 {
    if x >= max {
        max
    } else if x <= min {
        min
    } else {
        x
    }
}

struct Paths<'a> {
    buffer: &'a AudioBuffer,
    out: &'a mut [Vec<f32>],
    looping: bool,
    virtual_start_frame: f64,
    virtual_delta_frames: f64,
    virtual_end_frame: f64,
}

impl Paths<'_> {
    /// `ProcessFastPath`: целые индексы, скорость 1. Возвращает
    /// `(write_index, virtual_read_index, finished)`.
    fn fast(self, mut frames_to_process: i64, mut write_index: usize, virtual_read_index: f64) -> (usize, f64, bool) {
        let buffer_length = self.buffer.length() as u32;
        let mut read_index = virtual_read_index as u32;
        let delta_frames = self.virtual_delta_frames as u32;
        let end_frame = self.virtual_end_frame as u32;
        let mut finished = false;
        while frames_to_process > 0 {
            let frames_to_end = i64::from(end_frame.wrapping_sub(read_index) as i32);
            let n = frames_to_end.clamp(0, frames_to_process) as usize;
            for (dst, src) in self.out.iter_mut().zip(&self.buffer.channels) {
                let r = read_index as usize;
                dst[write_index..write_index + n].copy_from_slice(&src[r..r + n]);
            }
            write_index += n;
            read_index += n as u32;
            frames_to_process -= n as i64;
            let mut temp_read_index = f64::from(read_index);
            if delta_frames == 0 {
                finished = true;
                break;
            }
            if temp_read_index >= f64::from(end_frame) {
                if !self.looping {
                    // `RenderSilenceAndFinish`: выход уже нулевой.
                    finished = true;
                    read_index = read_index.min(buffer_length);
                    break;
                }
                let overflow = temp_read_index - f64::from(end_frame);
                temp_read_index = f64::from(end_frame - delta_frames) + overflow % f64::from(delta_frames);
            }
            read_index = temp_read_index as u32;
        }
        (write_index, f64::from(read_index), finished)
    }

    /// `ProcessInterpolatedPath`: линейная интерполяция в double.
    fn interpolated(
        self,
        rate: f64,
        frames_to_process: i64,
        mut write_index: usize,
        mut virtual_read_index: f64,
    ) -> (usize, f64, bool) {
        let buffer_length = self.buffer.length() as u32;
        let max_index = buffer_length - 1;
        let (start, delta, end) = (self.virtual_start_frame, self.virtual_delta_frames, self.virtual_end_frame);
        for _ in 0..frames_to_process.max(0) {
            let mut read_index = virtual_read_index as u32;
            let interpolation_factor = virtual_read_index - f64::from(read_index);
            let mut read_index2 = read_index + 1;
            if self.looping && f64::from(read_index) < end && f64::from(read_index2) >= end {
                let wrapped = if delta >= 1.0 {
                    virtual_read_index + 1.0 - delta
                } else if delta > 0.0 {
                    start + (virtual_read_index + 1.0 - start) % delta
                } else {
                    start
                };
                read_index2 = if wrapped >= 0.0 { wrapped as u32 } else { 0 };
            } else if read_index2 >= buffer_length {
                read_index2 = read_index;
            }
            read_index = read_index.min(max_index);
            read_index2 = read_index2.min(max_index);
            for (dst, src) in self.out.iter_mut().zip(&self.buffer.channels) {
                let sample = if read_index == read_index2 && read_index >= 1 {
                    let s1 = f64::from(src[read_index as usize - 1]);
                    let s2 = f64::from(src[read_index as usize]);
                    s2 + (s2 - s1) * interpolation_factor
                } else {
                    let s1 = f64::from(src[read_index as usize]);
                    let s2 = f64::from(src[read_index2 as usize]);
                    (1.0 - interpolation_factor) * s1 + interpolation_factor * s2
                };
                dst[write_index] = clamp_to_f32(sample);
            }
            write_index += 1;
            virtual_read_index += rate;
            if delta <= 0.0 {
                return (write_index, virtual_read_index, true);
            }
            if rate >= 0.0 && virtual_read_index >= end {
                if !self.looping {
                    return (write_index, virtual_read_index.min(f64::from(buffer_length)), true);
                }
                let overflow = virtual_read_index - end;
                virtual_read_index = end - delta + overflow % delta;
            } else if rate < 0.0 && virtual_read_index < start {
                if !self.looping {
                    return (write_index, virtual_read_index.max(0.0), true);
                }
                let overflow = start - virtual_read_index;
                virtual_read_index = start + delta - overflow % delta;
            }
        }
        (write_index, virtual_read_index, false)
    }
}
