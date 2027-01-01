//! Ручки сетевых вызовов в полёте (`fetch` с сигналом, `XMLHttpRequest`) во владении
//! цикла событий страницы.
//!
//! Ручки не `Send` и в GC-объект не кладутся, поэтому реестры — `thread_local`. Сами
//! ручки держат `Root` (промис, объект запроса), а `thread_local` переживает `Runtime`:
//! сильная ссылка в реестре оставила бы при закрытии страницы с запросом в полёте весь
//! изолят. Поэтому сильная ссылка — у канала цикла событий ([`event_loop::channel`]),
//! который `Runtime` сбрасывает до проверки живых корней, а в реестре — слабая.
//!
//! Владение ручкой — не работа цикла: открытый канал без сообщений цикл не держит (как у
//! Blink: алгоритм прерывания на сигнале — не задача). Незавершённую работу держит сам
//! вызов (доставка сети в `untra-web`); вызов `fetch()` с непрочитанным телом и сигналом
//! цикл занятым не оставляет.

use std::rc::{Rc, Weak};
use untra_js::Scope;
use untra_js::event_loop::{self, Sender, TaskSource};

/// Запись реестра: слабая ссылка на ручку. Сброс записи отпускает ручку задачей цикла
/// (`release` исполняется в ней); закрытие страницы — вместе с циклом, без `release`.
pub(crate) struct Held<T> {
    weak: Weak<T>,
    owner: Sender<()>,
}

impl<T: 'static> Held<T> {
    pub(crate) fn new<F>(cx: &mut Scope<'_, '_>, value: T, release: F) -> Self
    where
        F: for<'s, 'i> FnOnce(&mut Scope<'s, 'i>) + 'static,
    {
        let strong = Rc::new(value);
        let weak = Rc::downgrade(&strong);
        let mut slot = Some((strong, release));
        let owner = event_loop::channel(cx, TaskSource::Networking, move |cx, ()| {
            if let Some((strong, release)) = slot.take() {
                release(cx);
                drop(strong);
            }
            Ok(())
        });
        Held { weak, owner }
    }

    /// Ручка, если цикл её ещё держит.
    pub(crate) fn get(&self) -> Option<Rc<T>> {
        self.weak.upgrade()
    }

    /// Цикл ещё держит ручку (записи закрытых страниц — нет).
    pub(crate) fn alive(&self) -> bool {
        self.weak.strong_count() > 0
    }
}

impl<T> Drop for Held<T> {
    fn drop(&mut self) {
        self.owner.send(());
    }
}
