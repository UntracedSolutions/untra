//! Память ответа «элемент или его предок — контейнер размера» ([`crate::style`], чтение стиля
//! внутри `@container`): наблюдатели пересечений спрашивают его для каждой цели, а цепочка предков у
//! них общая.
//!
//! Ответ — функция вычисленных стилей цепочки. Их входы — ключ [`Key`]: версия стилей и номер их
//! состояния (дерево, атрибуты, таблицы, состояния пользователя), среда медиа-запросов и номер
//! раскладки (она меняет размеры контейнеров, от которых зависят правила `@container`).
//! `container-type` не анимируется (CSS Conditional 5), поэтому время анимаций входом не является.

use std::cell::Cell;

/// Входы стилей: версия, состояние, раскладка; среда сравнивается отдельно.
/// Номер раскладки — [`crate::style::layout_count_for_testing`]: его обязана увеличивать любая
/// раскладка, в том числе частичная, иначе память отдаст ответ по прежним размерам контейнеров.
pub(crate) type Key = (u64, u64, u64);

pub(crate) type Media = Option<(untra_style::Media, untra_css::MediaEnv)>;

#[derive(Default)]
pub(crate) struct Memo {
    key: Key,
    media: Media,
    /// По плотным индексам: сам элемент или предок — контейнер размера.
    inside: Vec<Option<bool>>,
}

thread_local! {
    static CHECKS: Cell<u64> = const { Cell::new(0) };
}

/// Число элементов, чей стиль решён ради поиска контейнера размера, на потоке.
#[doc(hidden)]
pub fn size_container_check_count_for_testing() -> u64 {
    CHECKS.get()
}

impl Memo {
    /// Память годна для входов `key`, `media`; прежняя с другими входами сброшена.
    pub(crate) fn at(&mut self, key: Key, media: &Media, len: usize) {
        if self.key != key || self.media != *media || self.inside.len() != len {
            self.key = key;
            self.media.clone_from(media);
            self.inside.clear();
            self.inside.resize(len, None);
        }
    }

    /// Стили цепочки решены: ленивое состояние сопоставления могло сдвинуть версию, стилей не меняя.
    pub(crate) fn moved(&mut self, version: u64) {
        self.key.0 = version;
    }

    /// Ответ для `first`, чьи предки — `parent`; `check` — сам элемент контейнер размера.
    pub(crate) fn find(&mut self, first: Option<u32>, parent: impl Fn(u32) -> Option<u32>, mut check: impl FnMut(u32) -> bool) -> bool {
        let (mut chain, mut found, mut next) = (Vec::new(), false, first);
        while let Some(i) = next {
            if let Some(known) = self.inside[i as usize] {
                found = known;
                break;
            }
            chain.push(i);
            next = parent(i);
        }
        for i in chain.into_iter().rev() {
            found = found || {
                CHECKS.set(CHECKS.get() + 1);
                check(i)
            };
            self.inside[i as usize] = Some(found);
        }
        found
    }
}
