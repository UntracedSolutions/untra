//! Точное ожидание срока на Windows (Chromium 157).
//!
//! Системный таймер Windows по умолчанию идёт шагом 15,6 мс: ожидание с таким шагом
//! опаздывает на него же. Chromium перед простоем потока включает шаг 1 мс, если ближайшее
//! пробуждение точное, и выключает его, проснувшись
//! (`thread_controller_with_message_pump_impl.cc`, `DoIdleWork` и `DoWork`; `time_win.cc`,
//! `Time::ActivateHighResolutionTimer`). Здесь так же: `timeBeginPeriod(1)` держится только
//! на время ожидания, а точный срок не дальше [`MAX_DELAY`], поэтому простой без близких
//! таймеров систему не будит. Ожидающий таймер высокой точности дал бы другое распределение
//! опозданий: Chromium ждёт с округлением до миллисекунды вверх.
//!
//! Шаг 8 мс, который Chromium берёт при питании от батареи, не воспроизводится: он зависел
//! бы от машины, где запущен движок, а не от профиля.

use std::time::Duration;

/// Таймер окна с номинальным сроком короче этого — точный (Blink `dom_timer.cc`).
pub(super) const MAX_TIMEOUT: Duration = Duration::from_millis(32);
/// Отложенная задача с задержкой от этой — всегда гибкая (`task_features.h`,
/// `delay_policy.h`).
pub(super) const MAX_DELAY: Duration = Duration::from_millis(36);
/// Допуск гибкого срока на Windows (`task_features.h`).
pub(super) const LEEWAY: Duration = Duration::from_millis(16);

/// Шаг системного таймера 1 мс, пока значение живо.
pub(super) struct Wait(bool);

impl Wait {
    pub(super) fn begin(needed: bool) -> Self {
        Wait(needed && sys::begin())
    }
}

impl Drop for Wait {
    fn drop(&mut self) {
        if self.0 {
            sys::end();
        }
    }
}

#[cfg(windows)]
mod sys {
    const PERIOD_MS: u32 = 1;

    #[link(name = "winmm", kind = "raw-dylib")]
    unsafe extern "system" {
        fn timeBeginPeriod(period: u32) -> u32;
        fn timeEndPeriod(period: u32) -> u32;
    }

    /// `false` — система отказала (`TIMERR_NOCANDO`): снимать нечего.
    pub(super) fn begin() -> bool {
        // SAFETY: функция без указателей, вызывается с любого потока.
        unsafe { timeBeginPeriod(PERIOD_MS) == 0 }
    }

    pub(super) fn end() {
        // SAFETY: см. выше; парный вызов к удачному `begin`.
        unsafe { timeEndPeriod(PERIOD_MS) };
    }
}

/// Linux и macOS: ожидание точное и без этого.
#[cfg(not(windows))]
mod sys {
    pub(super) fn begin() -> bool {
        false
    }
    pub(super) fn end() {}
}
