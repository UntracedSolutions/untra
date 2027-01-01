//! Счёт кадров документа под `UNTRA_STAGES`: сколько их до `DOMContentLoaded`, до конца `load` и
//! после него, и у скольких из них картинка могла смениться с прошлого кадра. Только строка в stderr
//! ([`stages::report`]) после каждого кадра: `frame page=<n> dcl=<кадров>/<новых> load=<…>
//! after=<…> us=<мкс кадра>`. Без переменной — одна проверка признака на кадр.
//! Кадры, пока отрисовка верхнего документа заблокирована ([`crate::render_blocking`]), не считаются.

use super::WindowBag;
use crate::Window;
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};
use untra_gfx::stages;
use untra_js::{Gc, Scope};

/// Навигация верхнего окна: её начало по часам цикла и настенное (биты).
type Navigation = (Duration, u64);

/// Счёт кадров одной навигации.
#[derive(Default)]
struct Tally {
    navigation: Option<Navigation>,
    /// Номер навигации потока, с 1.
    page: u32,
    /// Картинка прошлого кадра.
    picture: Option<u64>,
    /// Кадров и из них с новой картинкой: до `DOMContentLoaded`, до конца `load`, после.
    frames: [(u32, u32); 3],
}

impl Tally {
    fn add(&mut self, navigation: Navigation, (parsed, loaded): (bool, bool), picture: u64) {
        if self.navigation != Some(navigation) {
            *self = Tally { navigation: Some(navigation), page: self.page + 1, ..Tally::default() };
        }
        let (frames, new) = &mut self.frames[usize::from(parsed) + usize::from(parsed && loaded)];
        *frames += 1;
        *new += u32::from(self.picture != Some(picture));
        self.picture = Some(picture);
    }

    fn line(&self, took: Duration) -> String {
        let [dcl, load, after] = self.frames.map(|(frames, new)| format!("{frames}/{new}"));
        format!("frame page={} dcl={dcl} load={load} after={after} us={}", self.page, took.as_micros())
    }
}

thread_local! {
    static TALLY: RefCell<Tally> = RefCell::default();
}

/// Начало кадра; `None` — счёт выключен.
pub(super) fn begin() -> Option<Instant> {
    stages::enabled().then(Instant::now)
}

/// Конец кадра документов `docs` верхнего окна `top`.
pub(super) fn end<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, docs: Gc<'s, WindowBag>, begun: Option<Instant>) {
    let Some(begun) = begun else { return };
    let took = begun.elapsed();
    let picture = picture(cx, top, docs);
    let navigation = (top.time_origin(cx), top.wall_origin(cx).to_bits());
    let milestones = top.nav_timing().milestones();
    let line = TALLY.with(|t| {
        let mut t = t.borrow_mut();
        t.add(navigation, milestones, picture);
        t.line(took)
    });
    stages::report(&line, took);
}

/// Входы картинки: как у зрителя ([`crate::picture_version`]), а стили и раскладка документов —
/// ещё и с шагами анимаций. Разные — картинка могла смениться, поэтому счёт новых — сверху.
/// Кроме WebGL: смену одного его canvas не видит и зритель, новой она не считается.
fn picture<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, docs: Gc<'s, WindowBag>) -> u64 {
    let mut h = DefaultHasher::new();
    crate::watch::picture_version(cx, top).hash(&mut h);
    for i in 0..docs.v.len(cx) {
        if let Some(w) = docs.v.get(cx, i).filter(|w| !w.is_closed(cx)) {
            let doc = w.document(cx);
            crate::style::picture_revision(cx, doc).hash(&mut h);
        }
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: (bool, bool) = (false, false);

    /// Кадр идёт в счёт своей части загрузки; новая картинка — отличная от прошлого кадра, и первая.
    #[test]
    fn frames_by_part_of_the_load() {
        let mut t = Tally::default();
        let nav = (Duration::from_millis(5), 7);
        for (milestones, picture) in
            [(NONE, 1), (NONE, 1), (NONE, 2), ((true, false), 2), ((true, false), 3), ((true, true), 3), ((true, true), 3), ((true, true), 1)]
        {
            t.add(nav, milestones, picture);
        }
        assert_eq!(t.line(Duration::from_micros(1500)), "frame page=1 dcl=3/2 load=2/1 after=3/1 us=1500");
    }

    /// Другая навигация считается заново, и её первая картинка — новая.
    #[test]
    fn navigation_starts_over() {
        let mut t = Tally::default();
        t.add((Duration::ZERO, 1), (true, true), 4);
        t.add((Duration::ZERO, 2), NONE, 4);
        assert_eq!(t.line(Duration::ZERO), "frame page=2 dcl=1/1 load=0/0 after=0/0 us=0");
    }
}
