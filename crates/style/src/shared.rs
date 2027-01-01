//! Готовые стили для элементов с теми же входами каскада (Blink `MatchedPropertiesCache`,
//! matched_properties_cache.cc). Правила сопоставляются всегда, пропускается только их применение;
//! попадание — полное: частичного (только ненаследуемые группы) у Blink 157 нет.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use css::PropertyId;

use crate::cascade::{Modal, Place};
use crate::computed::ComputedStyle;

/// Записей с одним хешем: на больших страницах один набор правил встречается под тысячами разных
/// родителей, а перебор — линейный. Вытесняется давно не использованная.
const WAYS: usize = 8;
/// Всего записей; сверх — кэш начинается заново.
const CAPACITY: usize = 4096;

/// Подошедшая запись набора правил с тем, что входит в её приоритет помимо самой записи
/// (`MatchedProperties::Data`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Hit {
    pub entry: u32,
    pub tree_order: u16,
    pub proximity: u16,
}

/// Входы каскада, кроме среды документа: её смена очищает кэш.
#[derive(Clone, Copy)]
pub(crate) struct Key<'a> {
    pub hits: &'a [Hit],
    /// Пусто у псевдоэлемента: его вид задают сами правила, а без правил стили видов равны.
    pub local_name: &'a str,
    pub place: Place,
    pub modal: Modal,
    pub quirks: bool,
    pub parent: &'a Arc<ComputedStyle>,
    pub root: &'a Arc<ComputedStyle>,
}

impl Key<'_> {
    fn hash(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.hits.hash(&mut h);
        self.local_name.hash(&mut h);
        self.parent.font_size.specified.to_bits().hash(&mut h);
        h.finish()
    }
}

/// Запись; `parent` и `root` держатся живыми, поэтому их адреса не переиспользуются.
pub(crate) struct Shared {
    hash: u64,
    hits: Box<[Hit]>,
    local_name: Box<str>,
    place: Place,
    modal: Modal,
    quirks: bool,
    parent: Arc<ComputedStyle>,
    root: Arc<ComputedStyle>,
    /// Ненаследуемые свойства, взятые у родителя явным `inherit`.
    inherits: Vec<PropertyId>,
}

impl Shared {
    pub(crate) fn new(key: &Key<'_>, inherits: Vec<PropertyId>) -> Self {
        Shared {
            hash: key.hash(),
            hits: key.hits.into(),
            local_name: key.local_name.into(),
            place: key.place,
            modal: key.modal,
            quirks: key.quirks,
            parent: key.parent.clone(),
            root: key.root.clone(),
            inherits,
        }
    }

    fn fits(&self, k: &Key<'_>) -> bool {
        *self.hits == *k.hits
            && self.place == k.place
            && self.modal == k.modal
            && self.quirks == k.quirks
            && *self.local_name == *k.local_name
            && Arc::ptr_eq(&self.root, k.root)
            && self.same_parent(k.parent)
    }

    /// Тот же родитель или равный во всём, что от него взято (`InheritedEqual`, а при явном
    /// `inherit` — и взятые ненаследуемые свойства).
    fn same_parent(&self, parent: &Arc<ComputedStyle>) -> bool {
        let old = &self.parent;
        Arc::ptr_eq(old, parent)
            || (old.inherits_equal(parent)
                && (self.inherits.is_empty() || old.margin_quirks == parent.margin_quirks)
                && self.inherits.iter().all(|&p| old.get(p) == parent.get(p)))
    }
}

/// Кэш документа.
#[derive(Default)]
pub(crate) struct SharedStyles {
    buckets: HashMap<u64, Vec<(Shared, Arc<ComputedStyle>)>>,
    len: usize,
}

impl SharedStyles {
    /// Готовый стиль для входов `key`.
    pub(crate) fn get(&mut self, key: &Key<'_>) -> Option<&ComputedStyle> {
        let list = self.buckets.get_mut(&key.hash())?;
        let at = list.iter().rposition(|(e, _)| e.fits(key))?;
        // Последняя — последняя использованная.
        list[at..].rotate_left(1);
        list.last().map(|(_, s)| &**s)
    }

    pub(crate) fn put(&mut self, entry: Shared, style: Arc<ComputedStyle>) {
        if self.len >= CAPACITY {
            self.clear();
        }
        let list = self.buckets.entry(entry.hash).or_default();
        if list.len() >= WAYS {
            list.remove(0);
            self.len -= 1;
        }
        list.push((entry, style));
        self.len += 1;
    }

    /// Сменилась среда: правила, шрифты, цвета, реестр свойств, размеры окна.
    pub(crate) fn clear(&mut self) {
        self.buckets.clear();
        self.len = 0;
    }
}
