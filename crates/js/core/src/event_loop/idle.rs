// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/platform/scheduler/):
//   common/idle_helper.{h,cc} (константы, EnableLongIdlePeriod, ComputeNewLongIdlePeriodState,
//     StartIdlePeriod, EndIdlePeriod, DidProcessTask, UpdateLongIdlePeriodStateAfterIdleTask,
//     OnIdleTaskPostedOnMainThread, WillProcessIdleTask)
//   main_thread/main_thread_scheduler_impl.cc (WillBeginFrame, DidCommitFrameToCompositor)

//! Периоды простоя цикла (Blink `IdleHelper`): очередь простоя (`TaskSource::Idle`) открыта
//! только в периоде простоя и только для задач, поставленных до его начала (забор
//! `InsertFence(kNow)`); среди задач периода она последняя (`kBestEffortPriority`).
//!
//! Короткий период — от конца кадра до оценки начала следующего (`DidCommitFrameToCompositor`);
//! длинный — когда кадров не ждут (`BeginFrameNotExpectedSoon`): до ближайшего пробуждения
//! цикла (срок таймера или отложенной задачи), не дольше 50 мс. Сигналов компоновщика у
//! цикла нет: «кадров не ждут» — нет заказанного кадра со сроком и кадра в работе; заказанный
//! кадр ограничивает длинный период своим сроком (как `BeginMainFrameNotExpectedUntil`).
//! Время — часы цикла (виртуальные часы — тоже).

use std::time::Duration;

/// Blink `IdleHelper::kMinimumIdlePeriodDuration`.
pub(super) const MIN_PERIOD: Duration = Duration::from_millis(1);
/// Blink `IdleHelper::kMaximumIdlePeriodDuration`.
pub(super) const MAX_PERIOD: Duration = Duration::from_millis(50);
/// Blink `IdleHelper::kRetryEnableLongIdlePeriodDelay`.
pub(super) const RETRY_LONG: Duration = Duration::from_millis(1);

/// Blink `IdleHelper::IdlePeriodState` (без `kInLongIdlePeriodWithMaxDeadline`: его ставит
/// только скрытый процесс).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    NotIn,
    Short,
    Long,
    /// Длинный период, очередь простоя пуста: ждёт новую задачу.
    LongPaused,
}

/// Состояние периодов простоя цикла.
#[derive(Debug)]
pub(super) struct IdleHelper {
    pub(super) state: State,
    /// Срок периода (часы цикла).
    pub(super) deadline: Duration,
    /// Забор: в периоде исполняются задачи простоя с номером постановки не больше этого.
    fence: u64,
    /// Отложенный `EnableLongIdlePeriod` (управляющая задача Blink): срок.
    pub(super) enable_at: Option<Duration>,
    /// Оценка начала следующего кадра (`estimated_next_frame_begin`): тик кадра + период.
    next_frame: Option<Duration>,
}

/// Что видит помощник у цикла в момент решения.
#[derive(Clone, Copy, Debug)]
pub(super) struct Env {
    pub(super) now: Duration,
    /// Ближайшее пробуждение цикла (Blink `GetNextWakeUp`): срок таймера, отложенной задачи
    /// или заказанного кадра.
    pub(super) wake: Option<Duration>,
    /// Очередь простоя не пуста (Blink `HasTaskToRunImmediatelyOrReadyDelayedTask`).
    pub(super) queued: bool,
    /// Номер последней постановки цикла: забор «сейчас».
    pub(super) seq: u64,
}

impl IdleHelper {
    pub(super) fn new() -> Self {
        IdleHelper { state: State::NotIn, deadline: Duration::ZERO, fence: 0, enable_at: None, next_frame: None }
    }

    pub(super) fn in_period(&self) -> bool {
        self.state != State::NotIn
    }

    fn in_long(&self) -> bool {
        matches!(self.state, State::Long | State::LongPaused)
    }

    /// Задача простоя с номером `seq` может исполняться сейчас (период открыт, она до забора).
    pub(super) fn eligible(&self, seq: u64) -> bool {
        matches!(self.state, State::Short | State::Long) && seq <= self.fence
    }

    /// Blink `EndIdlePeriod`: отложенный `EnableLongIdlePeriod` снимается, забор — в начало времён.
    pub(super) fn end(&mut self) {
        self.enable_at = None;
        if !self.in_period() {
            return;
        }
        self.state = State::NotIn;
        self.deadline = Duration::ZERO;
        self.fence = 0;
    }

    /// Blink `StartIdlePeriod`: период короче минимума не начинается.
    fn start(&mut self, state: State, e: &Env, deadline: Duration) {
        if deadline.saturating_sub(e.now) < MIN_PERIOD {
            return;
        }
        self.fence = e.seq;
        self.state = state;
        self.deadline = deadline;
    }

    /// Blink `EnableLongIdlePeriod` с `ComputeNewLongIdlePeriodState` (основной поток ждать
    /// затишья не требует, `CanEnterLongIdlePeriod` — истина вне жеста касания).
    pub(super) fn enable_long(&mut self, e: &Env) {
        self.end();
        let d = e.wake.map_or(MAX_PERIOD, |w| w.saturating_sub(e.now).min(MAX_PERIOD));
        if d >= MIN_PERIOD {
            let state = if e.queued { State::Long } else { State::LongPaused };
            self.start(state, e, e.now + d);
        } else {
            self.enable_at = Some(e.now + RETRY_LONG);
        }
    }

    /// Blink `OnIdleTaskPostedOnMainThread`: приостановленный длинный период — новый сразу.
    pub(super) fn posted(&mut self, now: Duration) {
        if self.state == State::LongPaused {
            self.enable_at = Some(self.enable_at.map_or(now, |t| t.min(now)));
        }
    }

    /// Blink `MainThreadSchedulerImpl::WillBeginFrame`: кадр с тиком `tick` и периодом `period`.
    pub(super) fn will_begin_frame(&mut self, tick: Duration, period: Option<Duration>) {
        self.end();
        self.next_frame = period.map(|p| tick + p);
    }

    /// Blink `DidCommitFrameToCompositor`: короткий период до оценки начала следующего кадра.
    pub(super) fn did_commit_frame(&mut self, e: &Env) {
        if let Some(next) = self.next_frame
            && e.now < next
        {
            self.start(State::Short, e, next);
        }
    }

    /// Blink `DidProcessIdleTask` → `UpdateLongIdlePeriodStateAfterIdleTask`. `front` — номер
    /// первой задачи очереди простоя.
    pub(super) fn after_idle_task(&mut self, e: &Env, front: Option<u64>) {
        if !self.in_long() {
            return;
        }
        match front {
            None => self.state = State::LongPaused,
            Some(seq) if seq > self.fence => {
                if self.deadline <= e.now {
                    self.enable_long(e);
                } else {
                    self.enable_at = Some(self.deadline);
                }
            }
            Some(_) => {}
        }
    }

    /// Blink `DidProcessTask` (наблюдатель задач в периоде): срок вышел — длинный период
    /// сменяется новым, короткий кончается.
    pub(super) fn after_task(&mut self, e: &Env) {
        if matches!(self.state, State::NotIn | State::LongPaused) || e.now < self.deadline {
            return;
        }
        if self.in_long() {
            self.enable_long(e);
        } else {
            self.end();
        }
    }

    /// Перед выбором задачи простоя (очередь простоя не пуста, других готовых задач нет):
    /// отложенный `EnableLongIdlePeriod` со сроком; сигналы компоновщика, которых у цикла нет —
    /// вышедший срок короткого периода без задач (`DidProcessTask` не было) и «кадров не
    /// ждут» (`frames` — ложь) вне периода.
    pub(super) fn before_idle(&mut self, e: &Env, frames: bool) {
        if self.enable_at.is_some_and(|t| t <= e.now) {
            self.enable_long(e);
        }
        match self.state {
            State::Short if e.now >= self.deadline => self.end(),
            State::Long if e.now >= self.deadline => self.enable_long(e),
            _ => {}
        }
        if self.state == State::NotIn && self.enable_at.is_none() && !frames {
            self.enable_long(e);
        }
    }

    /// Срок, к которому цикл должен проснуться ради очереди простоя (`queued` — она не пуста):
    /// отложенный `EnableLongIdlePeriod` или конец периода (задачи за забором ждут следующий).
    pub(super) fn due(&self, queued: bool) -> Option<Duration> {
        if !queued {
            return None;
        }
        match (self.enable_at, self.state) {
            (Some(t), _) => Some(t),
            (None, State::Short | State::Long) => Some(self.deadline),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn env(now: u64, wake: Option<u64>, queued: bool, seq: u64) -> Env {
        Env { now: ms(now), wake: wake.map(ms), queued, seq }
    }

    #[test]
    fn long_period_is_capped_by_max_and_wake_up() {
        let mut h = IdleHelper::new();
        h.enable_long(&env(0, None, true, 3));
        assert_eq!((h.state, h.deadline), (State::Long, ms(50)));
        assert!(h.eligible(3) && !h.eligible(4));
        h.enable_long(&env(100, Some(110), true, 5));
        assert_eq!((h.state, h.deadline), (State::Long, ms(110)));
        h.enable_long(&env(100, None, false, 5));
        assert_eq!(h.state, State::LongPaused);
        assert!(!h.eligible(1));
    }

    #[test]
    fn too_close_wake_up_retries_later() {
        let mut h = IdleHelper::new();
        h.enable_long(&env(10, Some(10), true, 1));
        assert_eq!((h.state, h.enable_at), (State::NotIn, Some(ms(11))));
    }

    #[test]
    fn task_posted_in_period_waits_for_next_one() {
        let mut h = IdleHelper::new();
        h.enable_long(&env(0, None, true, 1));
        // Задача 1 исполнилась и поставила задачу 2: следующий период — со сроком текущего.
        h.after_idle_task(&env(5, None, true, 2), Some(2));
        assert_eq!(h.enable_at, Some(ms(50)));
        assert!(!h.eligible(2));
        h.before_idle(&env(50, None, true, 2), false);
        assert_eq!((h.state, h.deadline), (State::Long, ms(100)));
        assert!(h.eligible(2));
        h.after_idle_task(&env(51, None, false, 2), None);
        assert_eq!(h.state, State::LongPaused);
        h.posted(ms(60));
        assert_eq!(h.enable_at, Some(ms(60)));
    }

    #[test]
    fn frame_gives_short_period_until_next_frame() {
        let mut h = IdleHelper::new();
        h.enable_long(&env(0, None, true, 1));
        h.will_begin_frame(ms(16), Some(ms(16)));
        assert_eq!(h.state, State::NotIn);
        h.did_commit_frame(&env(20, None, true, 4));
        assert_eq!((h.state, h.deadline), (State::Short, ms(32)));
        h.after_task(&env(33, None, true, 4));
        assert_eq!(h.state, State::NotIn);
        // Кадр кончился за оценкой начала следующего — периода нет.
        h.will_begin_frame(ms(48), Some(ms(16)));
        h.did_commit_frame(&env(70, None, true, 4));
        assert_eq!(h.state, State::NotIn);
    }
}
