//! Решения о кадре по правкам: чего не показать зрителю последней раскладкой (`style::window_view`).
//! Другого списка правок, меняющих картинку, нет: решает только [`super`], когда заказывает кадр или
//! не заказывает.

use crate::Window;
use std::cell::Cell;
use untra_js::Gc;

/// Сдвиг версии стилей или таблиц, о кадре по которому ещё не решено. Решает та функция [`super`], которой
/// правку отдали, или само место правки ([`Edit::silent`]); правку без решения не пропускает сборка.
#[must_use = "о кадре по правке не решено: отдайте её rendering::*_changed или Edit::silent"]
#[derive(Clone)]
pub(crate) struct Edit(());

impl Edit {
    /// Версия сдвинута (`node::bumped`, `style::sheets_changed`).
    pub(crate) fn recorded() -> Self {
        Edit(())
    }

    /// Решено функцией, заказывающей кадр.
    pub(super) fn decided(self) {}

    /// Правка картинки не меняет: `_why` — почему.
    pub(crate) fn silent(self, _why: &'static str) {}
}

thread_local! {
    /// На потоке есть зритель.
    static VIEWED: Cell<bool> = const { Cell::new(false) };
}

/// Картинка документа окна `w` меняется: последняя раскладка его больше не показывает.
pub(crate) fn visible(w: Gc<'_, Window>) {
    let n = w.visible_edits();
    n.set(n.get().wrapping_add(1));
}

/// Правки, меняющие картинку, о которых знает раскладка документа окна `w`: то же число сейчас —
/// с неё таких не было.
pub(crate) fn known(w: Option<Gc<'_, Window>>) -> u64 {
    w.map_or(0, |w| w.visible_edits().get())
}

pub(crate) fn set_viewer(on: bool) {
    VIEWED.with(|v| v.set(on));
}

pub(crate) fn has_viewer() -> bool {
    VIEWED.with(Cell::get)
}
