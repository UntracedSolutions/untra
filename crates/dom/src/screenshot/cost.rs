//! Цена кадра зрителя ([`super::capture_frame`]) под `UNTRA_STAGES`, строкой в stderr:
//! `capture list=<мкс> record=<мкс>`. Список — всё до записи команд: проверка готовности и части
//! отрисовки, список отображения, то же у вложенных кадров, хотя их просит уже запись. Запись — остальное.

use std::cell::Cell;
use std::time::{Duration, Instant};
use untra_gfx::stages;

thread_local! {
    /// Время списков потока.
    static LISTS: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

/// Замер списка одного документа до сброса; замеры не вкладываются.
#[must_use = "список замеряется до сброса значения"]
pub(super) struct Listing(Option<Instant>);

pub(super) fn listing() -> Listing {
    Listing(stages::enabled().then(Instant::now))
}

impl Drop for Listing {
    fn drop(&mut self) {
        if let Some(begun) = self.0 {
            LISTS.set(LISTS.get() + begun.elapsed());
        }
    }
}

/// Замер съёма: начало и время списков потока к нему.
pub(super) struct Capture(Option<(Instant, Duration)>);

impl Capture {
    pub(super) fn start() -> Capture {
        Capture(stages::enabled().then(|| (Instant::now(), LISTS.get())))
    }

    /// Съём удался. Отказ строки не даёт.
    pub(super) fn finish(self) {
        let Some((begun, before)) = self.0 else { return };
        let took = begun.elapsed();
        stages::report(&line(took, LISTS.get() - before), took);
    }
}

fn line(took: Duration, lists: Duration) -> String {
    format!("capture list={} record={}", lists.as_micros(), took.saturating_sub(lists).as_micros())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Списки вложенных кадров строятся внутри записи, но в её время не входят.
    #[test]
    fn lists_inside_the_record_are_lists() {
        let ms = Duration::from_millis;
        let before = LISTS.get();
        for ago in [5, 20] {
            drop(Listing(Some(Instant::now().checked_sub(ms(ago)).expect("часы"))));
        }
        let lists = LISTS.get() - before;
        assert!(lists >= ms(25), "{lists:?}");
        // Съём длиннее своих списков на 10 мс, сколько бы те ни шли: поток могли вытеснить.
        assert_eq!(line(lists + ms(10), lists), format!("capture list={} record=10000", lists.as_micros()));
        assert_eq!(line(ms(7), ms(2)), "capture list=2000 record=5000");
    }

    #[test]
    fn disabled_timers_are_empty() {
        if !stages::enabled() {
            assert!(listing().0.is_none() && Capture::start().0.is_none());
        }
    }
}
