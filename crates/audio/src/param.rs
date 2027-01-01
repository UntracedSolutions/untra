//! `AudioParamHandler` Chromium 157 (`modules/webaudio/audio_param_handler.cc`):
//! внутреннее значение и шкала событий. Из событий пока перенесено только
//! `SetValue` (им же `AudioParam.value = v` планирует `setValueAtTime(v,
//! currentTime)`); рампы, `setTargetAtTime`, кривые и отмена — долг (`SPEC.md`).

use crate::AudioError;

#[derive(Debug, Clone, Copy)]
struct Event {
    time: f64,
    value: f32,
    /// В `new_events_`: время ещё может быть поднято до текущего.
    new: bool,
}

/// Время кванта для расчёта значений.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Clock {
    pub(crate) frame: u64,
    pub(crate) sample_rate: f64,
    pub(crate) quantum: usize,
}

impl Clock {
    fn time(&self) -> f64 {
        self.frame as f64 / self.sample_rate
    }
}

#[derive(Debug, Clone)]
pub(crate) struct AudioParam {
    value: f32,
    min: f32,
    max: f32,
    a_rate: bool,
    events: Vec<Event>,
}

impl AudioParam {
    pub(crate) fn new(value: f32, min: f32, max: f32, a_rate: bool) -> Self {
        Self { value, min, max, a_rate, events: Vec::new() }
    }

    pub(crate) fn intrinsic(&self) -> f32 {
        self.value
    }

    /// `AudioParamHandler::SetValue`: приведение к номинальному диапазону.
    fn set_intrinsic(&mut self, value: f32) {
        self.value = value.clamp(self.min, self.max);
    }

    /// `AudioParam.value = v`: `SetValue`, затем `setValueAtTime(intrinsic,
    /// currentTime)`.
    pub(crate) fn set_value(&mut self, value: f32, now: Clock) -> Result<(), AudioError> {
        self.set_intrinsic(value);
        self.set_value_at_time(self.value, now.time(), now)
    }

    /// `setValueAtTime(value, time)`.
    pub(crate) fn set_value_at_time(&mut self, value: f32, time: f64, now: Clock) -> Result<(), AudioError> {
        if !time.is_finite() || time < 0.0 {
            return Err(AudioError::Range("Time must be a finite non-negative number"));
        }
        let time = time.max(now.time());
        self.insert_event(Event { time, value, new: true }, now);
        Ok(())
    }

    /// `InsertEvent`: сначала убираются прошедшие события, новое встаёт
    /// после событий с тем же временем.
    fn insert_event(&mut self, event: Event, now: Clock) {
        if !self.events.is_empty() {
            let skipped = (0..self.events.len())
                .take_while(|&i| !self.is_event_current(i, now.frame, now.sample_rate))
                .count();
            self.remove_old_events(skipped);
        }
        let idx = self.events.partition_point(|e| e.time <= event.time);
        self.events.insert(idx, event);
    }

    /// `RemoveOldEvents`: одно событие остаётся всегда.
    fn remove_old_events(&mut self, count: usize) {
        if self.events.len() > 1 {
            let n = count.min(self.events.len() - 1);
            self.events.drain(..n);
        }
    }

    /// `IsEventCurrent` (для `SetValue`).
    fn is_event_current(&self, i: usize, current_frame: u64, sample_rate: f64) -> bool {
        let Some(next) = self.events.get(i + 1) else { return true };
        if next.time * sample_rate >= current_frame as f64 {
            return true;
        }
        let event_frame = self.events[i].time * sample_rate;
        let cf = current_frame as f64;
        event_frame <= cf && cf < event_frame + 1.0
    }

    /// `HasSampleAccurateValues` без входов-соединений.
    pub(crate) fn has_sample_accurate_values(&self, now: Clock) -> bool {
        let Some(first) = self.events.first() else { return false };
        let end = (now.frame + now.quantum as u64) as f64 / now.sample_rate;
        if first.time > end {
            return false;
        }
        if self.events.len() >= 2 {
            return true;
        }
        // Время события не NaN (проверено при вставке).
        first.time >= now.time()
    }

    pub(crate) fn is_audio_rate(&self) -> bool {
        self.a_rate
    }

    /// `FinalValue` (k-rate): `Value()` плюс входы-соединения (их пока нет).
    pub(crate) fn final_value(&mut self, now: Clock) -> f32 {
        self.value(now)
    }

    /// `Value`: значение шкалы на начало кванта, без входов-соединений.
    pub(crate) fn value(&mut self, now: Clock) -> f32 {
        let mut value = self.value;
        if let Some(first) = self.events.first()
            && now.time() >= first.time
        {
            let mut v = [0.0_f32];
            value = self.values_for_frame_range(now.frame, now.frame + 1, self.value, &mut v, now);
        }
        self.set_intrinsic(value);
        value
    }

    /// `CalculateSampleAccurateValues` (a-rate) или `FinalValue` на весь квант.
    pub(crate) fn sample_accurate_values(&mut self, values: &mut [f32], now: Clock) {
        if self.a_rate {
            let v = self.values_for_frame_range(
                now.frame,
                now.frame + values.len() as u64,
                self.value,
                values,
                now,
            );
            self.set_intrinsic(v);
        } else {
            let v = self.final_value(now);
            values.fill(v);
        }
    }

    /// `ValuesForFrameRange`: значения шкалы и `Vclip` к диапазону.
    fn values_for_frame_range(
        &mut self,
        start_frame: u64,
        end_frame: u64,
        default_value: f32,
        values: &mut [f32],
        now: Clock,
    ) -> f32 {
        self.values_for_frame_range_impl(start_frame, end_frame, default_value, values, now);
        for v in values.iter_mut() {
            *v = v.max(self.min).min(self.max);
        }
        values[values.len() - 1]
    }

    fn values_for_frame_range_impl(
        &mut self,
        start_frame: u64,
        end_frame: u64,
        default_value: f32,
        values: &mut [f32],
        now: Clock,
    ) {
        let sample_rate = now.sample_rate;
        if self.events.is_empty() || end_frame as f64 / sample_rate <= self.events[0].time {
            values.fill(default_value);
            return;
        }
        // `ClampNewEventsToCurrentTime`.
        let current_time = start_frame as f64 / sample_rate;
        let mut clamped = false;
        for e in self.events.iter_mut().filter(|e| e.new) {
            if e.time < current_time {
                e.time = current_time;
                clamped = true;
            }
            e.new = false;
        }
        if clamped {
            self.events.sort_by(|a, b| a.time.total_cmp(&b.time));
        }
        // `HandleAllEventsInThePast`.
        let last_time = self.events[self.events.len() - 1].time;
        if last_time + 1.5 * now.quantum as f64 / sample_rate < current_time {
            values.fill(default_value);
            self.remove_old_events(self.events.len());
            return;
        }
        // `HandleFirstEvent`.
        let mut current_frame = start_frame;
        let mut write_index = 0usize;
        let first_time = self.events[0].time;
        if first_time > start_frame as f64 / sample_rate {
            let first_event_frame = (first_time * sample_rate).ceil();
            let fill_to_end = if end_frame as f64 > first_event_frame { first_event_frame as u64 } else { end_frame };
            let fill_to = ((fill_to_end - start_frame) as usize).min(values.len());
            values[write_index..fill_to].fill(default_value);
            write_index = fill_to;
            current_frame += fill_to as u64;
        }
        let mut value = default_value;
        let mut skipped = 0;
        let n = self.events.len();
        for i in 0..n {
            if write_index >= values.len() {
                break;
            }
            if !self.is_event_current(i, current_frame, sample_rate) {
                skipped += 1;
                continue;
            }
            let event = self.events[i];
            let time2 = self.events.get(i + 1).map_or(end_frame as f64 / sample_rate + 1.0, |e| e.time);
            let fill_to_end =
                if end_frame as f64 > time2 * sample_rate { (time2 * sample_rate).ceil() as u64 } else { end_frame };
            let fill_to = ((fill_to_end - start_frame) as usize).min(values.len());
            // `SetValue`: заполнение значением события.
            current_frame = fill_to_end;
            value = event.value;
            values[write_index..fill_to].fill(value);
            write_index = fill_to;
        }
        if skipped > 0 {
            self.remove_old_events(skipped);
        }
        values[write_index..].fill(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const Q: Clock = Clock { frame: 0, sample_rate: 44100.0, quantum: 128 };

    #[test]
    fn value_setter_schedules_event() {
        let mut p = AudioParam::new(440.0, -22050.0, 22050.0, true);
        p.set_value(10000.0, Q).unwrap();
        assert!(p.has_sample_accurate_values(Q));
        let mut v = [0.0; 128];
        p.sample_accurate_values(&mut v, Q);
        assert!(v.iter().all(|&x| x == 10000.0));
        let next = Clock { frame: 128, ..Q };
        assert!(!p.has_sample_accurate_values(next));
        assert_eq!(p.final_value(next), 10000.0);
    }

    #[test]
    fn set_value_at_time_mid_quantum() {
        let mut p = AudioParam::new(1.0, 0.0, 10.0, true);
        p.set_value_at_time(2.0, 10.0 / 44100.0, Q).unwrap();
        let mut v = [0.0; 128];
        p.sample_accurate_values(&mut v, Q);
        assert_eq!(v[9], 1.0);
        assert_eq!(v[10], 2.0);
        assert!(p.set_value_at_time(1.0, -1.0, Q).is_err());
    }
}
