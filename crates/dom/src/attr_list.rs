//! Атрибуты элемента с фильтром Блума по именам атрибутов и словам `class` (Blink
//! `Element::attribute_or_class_bloom_`, `CouldHaveClass`, `CouldHaveAttribute`): промах селектора
//! виден по битам, без чтения строк. Поддеревья (Blink `UpdateSubtreeBloomFilterAfterInsert`)
//! фильтр не описывает — только сам элемент.

use crate::node::Attr;
use html5ever::ns;
use selectors::attr::CaseSensitivity;
use std::cell::Cell;
use std::ops::{Deref, DerefMut};
use untra_js::Trace;

/// Список атрибутов. Изменяемый доступ возможен только через [`DerefMut`], и он сбрасывает фильтр:
/// способа изменить атрибут мимо фильтра нет.
#[derive(Trace, Default)]
pub(crate) struct AttrList {
    list: Vec<Attr>,
    /// 0 — не посчитан; у непустого списка посчитанный фильтр не ноль (имя даёт хотя бы бит).
    #[no_trace]
    filter: u64,
}

impl From<Vec<Attr>> for AttrList {
    fn from(list: Vec<Attr>) -> Self {
        AttrList { list, filter: 0 }
    }
}

impl Deref for AttrList {
    type Target = Vec<Attr>;
    fn deref(&self) -> &Vec<Attr> {
        &self.list
    }
}

impl DerefMut for AttrList {
    fn deref_mut(&mut self) -> &mut Vec<Attr> {
        self.filter = 0;
        &mut self.list
    }
}

/// Счётчики сопоставления классов на потоке ([`class_match_counts_for_testing`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClassMatchCounts {
    /// Проверки класса у элемента с атрибутами.
    pub checks: u64,
    /// Из них прошли фильтр и читали строку `class`.
    pub scans: u64,
    /// Построения фильтра (разбор `class` один раз после смены атрибутов).
    pub builds: u64,
}

thread_local! {
    static COUNTS: Cell<ClassMatchCounts> = const { Cell::new(ClassMatchCounts { checks: 0, scans: 0, builds: 0 }) };
}

fn count(f: impl FnOnce(&mut ClassMatchCounts)) {
    COUNTS.with(|c| {
        let mut v = c.get();
        f(&mut v);
        c.set(v);
    });
}

/// Счётчики сопоставления классов с начала потока; доля промахов фильтра — `1 - scans / checks`.
pub fn class_match_counts_for_testing() -> ClassMatchCounts {
    COUNTS.with(Cell::get)
}

impl AttrList {
    /// Среди слов атрибута `class` есть `name`.
    pub(crate) fn has_class(&mut self, name: &str, case: CaseSensitivity) -> bool {
        if self.list.is_empty() {
            return false;
        }
        count(|c| c.checks += 1);
        if !self.could_match(bits_of(name)) {
            debug_assert!(!has_token(self.class(), name, case), "фильтр отверг класс {name:?} из {:?}", self.class());
            return false;
        }
        count(|c| c.scans += 1);
        has_token(self.class(), name, case)
    }

    /// `false` — атрибута с локальным именем `local` (в любом пространстве) точно нет.
    pub(crate) fn could_have(&mut self, local: &str) -> bool {
        if self.list.is_empty() {
            return false;
        }
        let could = self.could_match(bits_of(local));
        debug_assert!(could || !self.list.iter().any(|a| *a.name.local == *local), "фильтр отверг атрибут {local:?}");
        could
    }

    fn could_match(&mut self, bits: u64) -> bool {
        if self.filter == 0 {
            count(|c| c.builds += 1);
            let names = self.list.iter().fold(0u64, |f, a| f | bits_of(&a.name.local));
            self.filter = self.class().split_ascii_whitespace().fold(names, |f, t| f | bits_of(t));
        }
        self.filter & bits == bits
    }

    fn class(&self) -> &str {
        self.list.iter().find(|a| a.name.ns == ns!() && &*a.name.local == "class").map_or("", |a| a.value.as_str())
    }
}

/// Два бита из 64 на строку (Blink `Element::FilterForString` — два из 32). Регистр ASCII не
/// различается, поэтому фильтр верен и для режима причуд; лишние совпадения отсеивает чтение строки.
fn bits_of(s: &str) -> u64 {
    const LOWER: u64 = 0x2020_2020_2020_2020;
    let mix = |h: u64, w: u64| (h.rotate_left(5) ^ w).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut h = s.len() as u64;
    let mut rest = s.as_bytes();
    while let Some((word, tail)) = rest.split_first_chunk::<8>() {
        h = mix(h, u64::from_le_bytes(*word) | LOWER);
        rest = tail;
    }
    h = mix(h, rest.iter().fold(0u64, |w, &b| (w << 8) | u64::from(b | 0x20)));
    (1u64 << (h >> 58)) | (1u64 << ((h >> 52) & 63))
}

/// `name` — одно из слов `value`, разделённых пробельными символами ASCII.
fn has_token(value: &str, name: &str, case: CaseSensitivity) -> bool {
    let (value, name) = (value.as_bytes(), name.as_bytes());
    // Имя с пробелом (`.a\ b`) словом не бывает.
    if name.is_empty() || name.iter().any(u8::is_ascii_whitespace) {
        return false;
    }
    let mut at = 0;
    while at + name.len() <= value.len() {
        if value[at].is_ascii_whitespace() {
            at += 1;
            continue;
        }
        let end = at + name.len();
        if value.get(end).is_none_or(u8::is_ascii_whitespace) && case.eq(&value[at..end], name) {
            return true;
        }
        while value.get(at).is_some_and(|b| !b.is_ascii_whitespace()) {
            at += 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use CaseSensitivity::{AsciiCaseInsensitive, CaseSensitive};
    use html5ever::{LocalName, Namespace, QualName};

    fn attr(ns: &str, local: &str, value: &str) -> Attr {
        Attr { name: QualName::new(None, Namespace::from(ns), LocalName::from(local)), value: value.into() }
    }

    fn naive(list: &[Attr], name: &str, case: CaseSensitivity) -> bool {
        list.iter()
            .find(|a| a.name.ns == ns!() && &*a.name.local == "class")
            .is_some_and(|a| {
                a.value
                    .split(['\t', '\n', '\x0c', '\r', ' '])
                    .any(|t| !t.is_empty() && case.eq(t.as_bytes(), name.as_bytes()))
            })
    }

    #[test]
    fn tokens() {
        let has = |v: &str, n: &str| has_token(v, n, CaseSensitive);
        for v in ["a", " a", "a ", "b a", "a b", "\ta\n", "\x0ca\r", "ab a", "ba  a"] {
            assert!(has(v, "a"), "{v:?}");
        }
        for v in ["", " ", "ab", "ba", "A", "a\u{a0}", "a\x0bb", "bab"] {
            assert!(!has(v, "a"), "{v:?}");
        }
        assert!(!has("a b", "a b") && !has("a", "") && !has("", ""));
        assert!(has("x класс y", "класс") && !has("x классы", "класс"));
        assert!(has_token("x BeTa", "bEtA", AsciiCaseInsensitive));
        assert!(!has_token("x КЛАСС", "класс", AsciiCaseInsensitive));
    }

    /// Равные без учёта регистра ASCII строки дают равные биты при любой длине.
    #[test]
    fn bits_ignore_ascii_case() {
        let s = "Container__Field-Links_LAYOUT класс Ы9";
        for (i, _) in s.char_indices().chain([(s.len(), ' ')]) {
            let t = &s[..i];
            assert_eq!(bits_of(t), bits_of(&t.to_ascii_lowercase()), "{t:?}");
            assert_eq!(bits_of(t), bits_of(&t.to_ascii_uppercase()), "{t:?}");
            assert!((1..=2).contains(&bits_of(t).count_ones()), "{t:?}");
        }
    }

    /// Чтение списка фильтр не сбрасывает, любое изменение — сбрасывает.
    #[test]
    fn only_writes_reset_the_filter() {
        let mut l = AttrList::from(vec![attr("", "class", "a b"), attr("", "id", "x")]);
        assert!(l.has_class("a", CaseSensitive));
        let kept = l.filter;
        assert_ne!(kept, 0);
        assert_eq!((l.len(), l[1].value.as_str(), l.iter().count(), l.clone().len()), (2, "x", 2, 2));
        assert_eq!(l.filter, kept);
        l[0].value = "c".into();
        assert_eq!(l.filter, 0);
        assert!(l.has_class("c", CaseSensitive) && !l.has_class("a", CaseSensitive));
    }

    /// Длинная череда правок: ответ с фильтром равен прямому разбору строки.
    #[test]
    fn agrees_with_plain_parsing_after_edits() {
        const WORDS: [&str; 10] = ["a", "A", "beta", "Beta", "container__field", "container__Field", "x-1", "data-k", "класс", "id"];
        const NAMES: [(&str, &str); 6] = [("", "class"), ("", "id"), ("", "data-k"), ("urn:x", "class"), ("", "CLASS"), ("", "style")];
        let mut seed = 1u64;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % n
        };
        let mut l = AttrList::default();
        for step in 0..5_000 {
            let value = (0..next(4)).map(|_| WORDS[next(10)]).collect::<Vec<_>>().join(["  ", " ", "\n", "\t"][next(4)]);
            let (ns, local) = NAMES[next(6)];
            match (l.iter().position(|a| *a.name.ns == *ns && &*a.name.local == local), next(3)) {
                (Some(i), 0) => drop(l.remove(i)),
                (Some(i), _) => l[i].value = value,
                (None, _) => l.push(attr(ns, local, &value)),
            }
            for name in WORDS {
                for case in [CaseSensitive, AsciiCaseInsensitive] {
                    let want = naive(&l, name, case);
                    assert_eq!(l.has_class(name, case), want, "шаг {step}: {name}");
                }
                assert!(l.could_have(name) || !l.iter().any(|a| &*a.name.local == name), "шаг {step}: {name}");
            }
        }
    }
}
