//! `Storage` (HTML §12.2): область хранения `localStorage`/`sessionStorage`.
//!
//! Порядок ключей (`key(i)`, перечисление именованных свойств) — порядок обхода
//! `WTF::HashMap<String, String>` Blink (`StorageAreaMap`): хеш — rapidhash, 24 бита; таблица
//! с открытой адресацией и треугольным пробированием; расширение, сжатие и надгробия — как в
//! `wtf/hash_table.h`. Квота — `StorageAreaMap`: два байта на единицу UTF-16, 10 МиБ на область.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use untra_bindings::{DomTypes, StorageMethods};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, GcCell, Scope, Trace, Wrappable, WrapperSlot};

use crate::storage_backend::{StorageBackend, decode, encode};

/// `mojom::StorageArea::kPerStorageAreaQuota`, байты.
pub const QUOTA: usize = 10 * 1024 * 1024;

const SEED: u64 = 0xbdd8_9aa9_8270_4029;
const SECRET: [u64; 3] = [0x2d35_8dcc_aa6c_78a5, 0x8bb8_4b93_962e_acc9, 0x4b33_a62e_d433_d4a3];
const MIN_TABLE: usize = 8;

fn mix(a: u64, b: u64) -> u64 {
    let r = u128::from(a) * u128::from(b);
    (r as u64) ^ ((r >> 64) as u64)
}

/// rapidhash (v1) над байтами `data`.
fn rapidhash(data: &[u8]) -> u64 {
    let len = data.len();
    let r64 = |o: usize| u64::from_le_bytes(data[o..o + 8].try_into().expect("8 байт"));
    let r32 = |o: usize| u64::from(u32::from_le_bytes(data[o..o + 4].try_into().expect("4 байта")));
    let mut seed = SEED;
    seed ^= mix(seed ^ SECRET[0], SECRET[1]) ^ len as u64;
    let (mut a, mut b);
    if len <= 16 {
        if len >= 4 {
            let last = len - 4;
            a = (r32(0) << 32) | r32(last);
            let delta = (len & 24) >> (len >> 3);
            b = (r32(delta) << 32) | r32(last - delta);
        } else if len > 0 {
            a = (u64::from(data[0]) << 56) | (u64::from(data[len >> 1]) << 32) | u64::from(data[len - 1]);
            b = 0;
        } else {
            a = 0;
            b = 0;
        }
    } else {
        let mut i = len;
        let mut p = 0;
        if i > 48 {
            let (mut see1, mut see2) = (seed, seed);
            while i >= 48 {
                seed = mix(r64(p) ^ SECRET[0], r64(p + 8) ^ seed);
                see1 = mix(r64(p + 16) ^ SECRET[1], r64(p + 24) ^ see1);
                see2 = mix(r64(p + 32) ^ SECRET[2], r64(p + 40) ^ see2);
                p += 48;
                i -= 48;
            }
            seed ^= see1 ^ see2;
        }
        if i > 16 {
            seed = mix(r64(p) ^ SECRET[2], r64(p + 8) ^ seed ^ SECRET[1]);
            if i > 32 {
                seed = mix(r64(p + 16) ^ SECRET[2], r64(p + 24) ^ seed);
            }
        }
        a = r64(p + i - 16);
        b = r64(p + i - 8);
    }
    a ^= SECRET[1];
    b ^= seed;
    let r = u128::from(a) * u128::from(b);
    let (lo, hi) = (r as u64, (r >> 64) as u64);
    mix(lo ^ SECRET[0] ^ len as u64, hi ^ SECRET[1])
}

/// `blink::HashString24`/`HashWideString24`: строка только из Latin-1 хешируется как 8-битная.
fn hash24(s: &str) -> u32 {
    // ASCII — всегда 8-битная ветка над теми же байтами, без промежуточных копий.
    let units: Vec<u16> = if s.is_ascii() { Vec::new() } else { s.encode_utf16().collect() };
    let h = if s.is_ascii() {
        rapidhash(s.as_bytes())
    } else if units.iter().all(|&u| u <= 0xFF) {
        let bytes: Vec<u8> = units.iter().map(|&u| u as u8).collect();
        rapidhash(&bytes)
    } else {
        let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        rapidhash(&bytes)
    };
    let h = (h & 0x00FF_FFFF) as u32;
    if h == 0 { 0x0080_0000 } else { h }
}

enum Slot {
    Empty,
    Deleted,
    /// `size` — байты квоты (`(units(key) + units(value)) * 2`), посчитанные при записи.
    Full { hash: u32, key: String, value: String, size: usize },
}

/// Содержимое области: хеш-таблица `WTF::HashMap` и учёт квоты.
#[derive(Default)]
struct Area {
    slots: Vec<Slot>,
    keys: usize,
    deleted: usize,
    used: usize,
    /// Дерево Фенвика над слотами (1 — `Full`): `key(i)` — спуск по дереву, O(log n).
    fenwick: Vec<u32>,
}

fn units(s: &str) -> usize {
    s.encode_utf16().count()
}

impl Area {
    fn mask(&self) -> usize {
        self.slots.len() - 1
    }

    fn find(&self, key: &str, hash: u32) -> Option<usize> {
        if self.slots.is_empty() {
            return None;
        }
        let mut i = hash as usize & self.mask();
        let mut probe = 0;
        loop {
            match &self.slots[i] {
                Slot::Empty => return None,
                Slot::Full { key: k, .. } if k == key => return Some(i),
                _ => {}
            }
            probe += 1;
            i = (i + probe) & self.mask();
        }
    }

    fn rehash(&mut self, size: usize) {
        let old = std::mem::take(&mut self.slots);
        self.slots = (0..size).map(|_| Slot::Empty).collect();
        for s in old {
            if let Slot::Full { hash, key, value, size: bytes } = s {
                let mut i = hash as usize & (size - 1);
                let mut probe = 0;
                while !matches!(self.slots[i], Slot::Empty) {
                    probe += 1;
                    i = (i + probe) & (size - 1);
                }
                self.slots[i] = Slot::Full { hash, key, value, size: bytes };
            }
        }
        self.deleted = 0;
        self.build_fenwick();
    }

    /// Построение за O(n): `tree[i] = Σ слотов (i - lowbit(i), i]`.
    fn build_fenwick(&mut self) {
        let n = self.slots.len();
        let mut t = vec![0u32; n + 1];
        for (i, s) in self.slots.iter().enumerate() {
            if matches!(s, Slot::Full { .. }) {
                t[i + 1] += 1;
            }
        }
        for i in 1..=n {
            let j = i + i.isolate_lowest_one();
            if j <= n {
                t[j] += t[i];
            }
        }
        self.fenwick = t;
    }

    fn fenwick_add(&mut self, slot: usize, up: bool) {
        let n = self.fenwick.len() - 1;
        let mut i = slot + 1;
        while i <= n {
            if up {
                self.fenwick[i] += 1;
            } else {
                self.fenwick[i] -= 1;
            }
            i += i.isolate_lowest_one();
        }
    }

    /// Номер слота `k`-го (с нуля) занятого слота в порядке обхода.
    fn select(&self, mut k: u32) -> Option<usize> {
        if k as usize >= self.keys {
            return None;
        }
        let n = self.fenwick.len() - 1;
        let mut pos = 0usize;
        let mut step = n.next_power_of_two();
        while step > 0 {
            let next = pos + step;
            if next <= n && self.fenwick[next] <= k {
                pos = next;
                k -= self.fenwick[next];
            }
            step >>= 1;
        }
        Some(pos)
    }

    fn get(&self, key: &str) -> Option<&str> {
        match self.find(key, hash24(key)).map(|i| &self.slots[i]) {
            Some(Slot::Full { value, .. }) => Some(value),
            _ => None,
        }
    }

    /// `StorageAreaMap::SetItem` (`check_quota`) или `SetItemIgnoringQuota` (загрузка из
    /// бэкенда); `None` — квота превышена, иначе прежнее значение.
    fn set(&mut self, key: &str, value: &str, check_quota: bool) -> Option<Option<String>> {
        let new_size = (units(key) + units(value)) * 2;
        if check_quota && new_size > QUOTA {
            return None;
        }
        let hash = hash24(key);
        let found = self.find(key, hash);
        let old_size = match found.map(|i| &self.slots[i]) {
            Some(Slot::Full { size, .. }) => *size,
            _ => 0,
        };
        let used = self.used - old_size + new_size;
        if check_quota && new_size > old_size && used > QUOTA {
            return None;
        }
        self.used = used;
        if let Some(i) = found
            && let Slot::Full { value: v, size, .. } = &mut self.slots[i]
        {
            *size = new_size;
            return Some(Some(std::mem::replace(v, value.to_owned())));
        }
        if self.slots.is_empty() {
            self.rehash(MIN_TABLE);
        }
        let mut i = hash as usize & self.mask();
        let mut probe = 0;
        let mut deleted = None;
        loop {
            match self.slots[i] {
                Slot::Empty => break,
                Slot::Deleted => deleted = Some(i),
                Slot::Full { .. } => {}
            }
            probe += 1;
            i = (i + probe) & self.mask();
        }
        if let Some(d) = deleted {
            i = d;
            self.deleted -= 1;
        }
        self.slots[i] = Slot::Full { hash, key: key.to_owned(), value: value.to_owned(), size: new_size };
        self.fenwick_add(i, true);
        self.keys += 1;
        if (self.keys + self.deleted) * 2 >= self.slots.len() {
            let size = self.slots.len();
            self.rehash(if self.keys * 6 < size * 2 { size } else { size * 2 });
        }
        Some(None)
    }

    /// Прежнее значение; `None` — ключа не было.
    fn remove(&mut self, key: &str) -> Option<String> {
        let i = self.find(key, hash24(key))?;
        let Slot::Full { size, value, .. } = std::mem::replace(&mut self.slots[i], Slot::Deleted) else { return None };
        self.used -= size;
        self.fenwick_add(i, false);
        self.deleted += 1;
        self.keys -= 1;
        if self.keys * 6 < self.slots.len() && self.slots.len() > MIN_TABLE {
            self.rehash(self.slots.len() / 2);
        }
        Some(value)
    }

    fn names(&self) -> Vec<String> {
        self.slots
            .iter()
            .filter_map(|s| match s {
                Slot::Full { key, .. } => Some(key.clone()),
                _ => None,
            })
            .collect()
    }
}

/// Изменение ключа, ещё не подтверждённое брокером (`PendingMutation` `CachedStorageArea`).
struct Mutation {
    key: String,
    /// Значение для отката; `None` — ключа не было.
    old: Option<String>,
    /// Брокер отказал (`KeyChangeFailed`).
    failed: bool,
}

/// Изменения ключей с первого необработанного отказа брокера, по порядку.
#[derive(Default)]
struct Pending {
    queue: VecDeque<Mutation>,
    /// Задача отката уже поставлена.
    scheduled: bool,
}

/// Связь области с бэкендом: изменения уходят в него по порядку (ADR 070).
struct Link {
    backend: Arc<dyn StorageBackend>,
    origin: String,
    pending: Mutex<Pending>,
}

impl Link {
    fn pending(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Изменения до первого отказа на откат не влияют (их подтверждения приходят раньше отказа);
    /// после отказа копятся все изменения ключей — `pending_mutations_by_key_`.
    fn record(&self, key: &str, old: Option<String>, failed: bool) {
        let mut p = self.pending();
        if failed || !p.queue.is_empty() {
            p.queue.push_back(Mutation { key: key.to_owned(), old, failed });
        }
    }
}

/// Область хранения: разделяется всеми `Storage` одного источника.
#[derive(Clone, Default)]
pub struct StorageArea {
    area: Arc<Mutex<Area>>,
    link: Option<Arc<Link>>,
}

impl StorageArea {
    pub fn new() -> Self {
        Self::default()
    }

    /// `CachedStorageArea::EnsureLoaded`: таблица строится вставкой записей бэкенда в его
    /// порядке без проверки квоты; дальше изменения уходят в бэкенд.
    fn load(backend: Arc<dyn StorageBackend>, origin: &str) -> Self {
        let mut area = Area::default();
        for (k, v) in backend.get_all(origin) {
            area.set(&decode(&k), &decode(&v), false);
        }
        let link = Link { backend, origin: origin.to_owned(), pending: Mutex::default() };
        Self { area: Arc::new(Mutex::new(area)), link: Some(Arc::new(link)) }
    }

    fn lock(&self) -> MutexGuard<'_, Area> {
        self.area.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn length(&self) -> u32 {
        self.lock().keys as u32
    }

    /// `key(index)`: ключ по порядку обхода таблицы; вне диапазона — `None`.
    pub fn key(&self, index: u32) -> Option<String> {
        let a = self.lock();
        match a.select(index).map(|i| &a.slots[i]) {
            Some(Slot::Full { key, .. }) => Some(key.clone()),
            _ => None,
        }
    }

    pub fn get_item(&self, key: &str) -> Option<String> {
        self.lock().get(key).map(str::to_owned)
    }

    /// `setItem`: `QuotaExceededError` при превышении квоты (текст Blink без префикса:
    /// `Failed to execute 'setItem' …` или `Failed to set a named property …` — генератор).
    pub fn set_item(&self, key: &str, value: &str) -> Fallible<()> {
        // Под замком области: порядок изменений в бэкенде — порядок в таблице.
        let mut area = self.lock();
        let Some(old) = area.set(key, value, true) else {
            return Err(Error::Dom { name: "QuotaExceededError", message: format!("Setting the value of '{key}' exceeded the quota.") });
        };
        if let Some(l) = &self.link {
            let accepted = l.backend.put(&l.origin, encode(key), encode(value));
            l.record(key, old, !accepted);
        }
        Ok(())
    }

    pub fn remove_item(&self, key: &str) {
        let mut area = self.lock();
        if let Some(old) = area.remove(key)
            && let Some(l) = &self.link
        {
            l.backend.delete(&l.origin, &encode(key));
            l.record(key, Some(old), false);
        }
    }

    /// `true` — брокер отказал в записи и задача отката ещё не поставлена: вызывающий ставит
    /// задачу с [`Self::apply_broker_failures`] (отказ приходит движку следующим сообщением).
    fn take_rollback(&self) -> bool {
        let Some(l) = &self.link else { return false };
        let mut p = l.pending();
        let take = !p.queue.is_empty() && !p.scheduled;
        p.scheduled |= take;
        take
    }

    /// `CachedStorageArea::KeyChangeFailed` по порядку изменений: отказ, за которым изменений
    /// ключа нет, возвращает таблице прежнее значение без проверки квоты (или удаляет ключ),
    /// иначе прежнее значение переходит к следующему изменению ключа. В бэкенд откат не идёт.
    fn apply_broker_failures(&self) {
        let mut area = self.lock();
        let Some(l) = &self.link else { return };
        let mut p = l.pending();
        p.scheduled = false;
        while let Some(m) = p.queue.pop_front() {
            if !m.failed {
                continue;
            }
            match p.queue.iter_mut().find(|n| n.key == m.key) {
                Some(next) => next.old = m.old,
                None => match m.old {
                    Some(v) => {
                        area.set(&m.key, &v, false);
                    }
                    None => {
                        area.remove(&m.key);
                    }
                },
            }
        }
    }

    /// `clear`: новая пустая таблица.
    pub fn clear(&self) {
        let mut area = self.lock();
        *area = Area::default();
        if let Some(l) = &self.link {
            l.backend.delete_all(&l.origin);
        }
    }

    /// Ключи по порядку обхода таблицы (`supported_names` именованных свойств).
    pub fn names(&self) -> Vec<String> {
        self.lock().names()
    }
}

/// Области по источникам (сериализация источника; непрозрачный — `"null"` — доступа не имеет).
/// `Clone` делит пространство имён: владелец — сессия (`localStorage` профиля) или вкладка
/// (`sessionStorage`), окна получают копию. Без бэкенда — только память процесса
/// (`sessionStorage`); с бэкендом области загружаются из него и пишут в него (`localStorage`).
#[derive(Default, Clone)]
pub struct StorageNamespace {
    areas: Arc<Mutex<HashMap<String, StorageArea>>>,
    backend: Option<Arc<dyn StorageBackend>>,
}

impl StorageNamespace {
    pub fn new() -> Self {
        Self::default()
    }

    /// Пространство имён над бэкендом брокера (ADR 070).
    pub fn with_backend(backend: Arc<dyn StorageBackend>) -> Self {
        Self { areas: Arc::default(), backend: Some(backend) }
    }

    /// Область источника `origin`; непрозрачный источник (`"null"`, в том числе `data:`) — `None`.
    pub fn area_for(&self, origin: &str) -> Option<StorageArea> {
        if origin == "null" {
            return None;
        }
        let mut areas = self.areas.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let area = areas.entry(origin.to_owned()).or_insert_with(|| match &self.backend {
            Some(b) => StorageArea::load(b.clone(), origin),
            None => StorageArea::new(),
        });
        Some(area.clone())
    }

    /// Сбросить бэкенд на постоянный носитель (перед сном движка); без бэкенда — `Ok`.
    pub fn flush(&self) -> std::io::Result<()> {
        self.backend.as_ref().map_or(Ok(()), |b| b.flush())
    }
}

/// Причина отказа в доступе (тексты — Chrome 157).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Denial {
    /// Непрозрачный источник.
    Opaque,
    /// Документ `data:`.
    DataUrl,
    /// Песочница без `allow-same-origin`.
    Sandboxed,
}

/// `SecurityError` геттера `Window.localStorage`/`sessionStorage` (`kind` — имя свойства).
pub fn access_denied(kind: &str, why: Denial) -> Error {
    let reason = match why {
        Denial::Opaque => "Access is denied for this document.",
        Denial::DataUrl => "Storage is disabled inside 'data:' URLs.",
        Denial::Sandboxed => "The document is sandboxed and lacks the 'allow-same-origin' flag.",
    };
    Error::Dom { name: "SecurityError", message: format!("Failed to read the '{kind}' property from 'Window': {reason}") }
}

/// `Storage`: объект JS над областью.
#[derive(Trace)]
pub struct Storage {
    wrapper: WrapperSlot,
    #[no_trace]
    area: GcCell<StorageArea>,
}

impl Wrappable for Storage {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Storage"
    }
}

impl Storage {
    pub fn new<'s>(cx: &mut Scope<'s, '_>, area: StorageArea) -> Gc<'s, Storage> {
        Gc::new(cx, Storage { wrapper: WrapperSlot::new(), area: GcCell::new(area) })
    }

    pub fn area(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> StorageArea {
        this.area.get(cx)
    }
}

/// Все члены в IDL Blink — `[RaisesException]`; бросает только `setItem` (квота).
impl<D: DomTypes> StorageMethods<D> for Storage {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<u32> {
        Ok(Self::area(this, cx).length())
    }
    fn key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Fallible<Option<String>> {
        Ok(Self::area(this, cx).key(index))
    }
    fn get_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String) -> Fallible<Option<String>> {
        Ok(Self::area(this, cx).get_item(&key))
    }
    fn set_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String, value: String) -> Fallible<()> {
        let area = Self::area(this, cx);
        area.set_item(&key, &value)?;
        if area.take_rollback() {
            // Наблюдатель области в Blink получает `KeyChangeFailed` отдельной задачей.
            post_task(cx, TaskSource::DomManipulation, move |_| {
                area.apply_broker_failures();
                Ok(())
            });
        }
        Ok(())
    }
    fn remove_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String) -> Fallible<()> {
        Self::area(this, cx).remove_item(&key);
        Ok(())
    }
    fn clear<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        Self::area(this, cx).clear();
        Ok(())
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        Self::area(this, cx).names()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ASCII-быстрый путь `hash24` даёт тот же хеш, что 8-битная ветка через UTF-16.
    #[test]
    fn hash24_ascii_fast_path_same() {
        for s in ["", "a", "key-42", "The quick brown fox jumps over the lazy dog 0123456789"] {
            let bytes: Vec<u8> = s.encode_utf16().map(|u| u as u8).collect();
            let h = (rapidhash(&bytes) & 0x00FF_FFFF) as u32;
            assert_eq!(hash24(s), if h == 0 { 0x0080_0000 } else { h });
        }
    }

    /// `key(i)` совпадает с `names()[i]` после роста, удалений и перезаписей.
    #[test]
    fn key_index_matches_names() {
        let a = StorageArea::new();
        for round in 0..6 {
            for i in 0..(round * 37 + 5) {
                a.set_item(&format!("k{round}-{i}"), "v").unwrap();
            }
            for i in (0..round * 37).step_by(2) {
                a.remove_item(&format!("k{round}-{i}"));
            }
            a.set_item("k0-1", "w").unwrap();
            let names = a.names();
            assert_eq!(names.len(), a.length() as usize);
            for (i, n) in names.iter().enumerate() {
                assert_eq!(a.key(i as u32).as_ref(), Some(n));
            }
            assert_eq!(a.key(names.len() as u32), None);
            assert_eq!(a.key(u32::MAX), None);
        }
        a.clear();
        assert_eq!(a.key(0), None);
    }

    fn order(keys: &[&str]) -> Vec<String> {
        let a = StorageArea::new();
        for k in keys {
            a.set_item(k, "1").expect("квота");
        }
        a.names()
    }

    /// Ожидания — Chrome 157 (`./x chrome`: `Object.keys(localStorage)` после `setItem` в этом порядке).
    /// Микротест `key(i)` (2000 ключей, полный обход, 50 кругов); запуск:
    /// `cargo test -p untra-web --release key_bench -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn key_bench() {
        let a = StorageArea::new();
        for i in 0..2000 {
            a.set_item(&format!("key{i}"), "v").unwrap();
        }
        let t = std::time::Instant::now();
        let mut n = 0usize;
        for _ in 0..50 {
            for i in 0..2000 {
                n += a.key(i).map_or(0, |k| k.len());
            }
        }
        let e = t.elapsed();
        println!("key_bench: {:?} на 100000 вызовов, {:?} на вызов (сумма {n})", e, e / 100_000);
    }

    #[test]
    fn key_order_matches_chrome() {
        assert_eq!(
            order(&["b", "a", "zz", "c", "10", "2", "apple", "x1", "x2", "foo", "bar"]),
            ["2", "bar", "foo", "a", "10", "c", "x1", "apple", "zz", "x2", "b"]
        );
    }

    #[test]
    fn order_after_growth_removal_and_wide_keys_matches_chrome() {
        let a = StorageArea::new();
        for i in 0..40 {
            a.set_item(&format!("key{i}"), "v").unwrap();
        }
        for i in (0..40).step_by(3) {
            a.remove_item(&format!("key{i}"));
        }
        a.set_item("я", "1").unwrap();
        a.set_item("€x", "1").unwrap();
        a.set_item(&format!("{}q", "a".repeat(60)), "1").unwrap();
        a.set_item("key0", "1").unwrap();
        let want = "key11 key31 key38 key14 key7 key19 key0 key2 key16 key26 key23 key35 key17 key10 key22 key8 key32 key34 key5 key25 key20 key28 я AQ key4 key1 key29 key13 €x key37"
            .replace("AQ", &format!("{}q", "a".repeat(60)));
        assert_eq!(a.names(), want.split(' ').collect::<Vec<_>>());
    }

    /// Chrome 157: `a`+`x`×5242879 проходит (ровно 10 МиБ), следом `b`/`''` — QuotaExceededError.
    #[test]
    fn quota_boundary_and_message_match_chrome() {
        let a = StorageArea::new();
        a.set_item("a", &"x".repeat(5_242_879)).unwrap();
        let Err(Error::Dom { name, message }) = a.set_item("b", "") else { panic!("нет ошибки") };
        assert_eq!(name, "QuotaExceededError");
        assert_eq!(message, "Setting the value of 'b' exceeded the quota.");
        a.clear();
        assert!(a.set_item("a", &"x".repeat(5_242_880)).is_err());
    }

    /// Chrome 157: sandbox и `data:` iframe, `localStorage`.
    #[test]
    fn access_denied_messages_match_chrome() {
        let msg = |w| match access_denied("localStorage", w) {
            Error::Dom { name: "SecurityError", message } => message,
            _ => panic!("не SecurityError"),
        };
        assert_eq!(msg(Denial::DataUrl), "Failed to read the 'localStorage' property from 'Window': Storage is disabled inside 'data:' URLs.");
        assert_eq!(msg(Denial::Sandboxed), "Failed to read the 'localStorage' property from 'Window': The document is sandboxed and lacks the 'allow-same-origin' flag.");
        assert!(msg(Denial::Opaque).ends_with("Access is denied for this document."));
        assert!(StorageNamespace::new().area_for("null").is_none());
    }

    const O: &str = "https://a.test";

    /// После загрузки порядок `key(i)` — таблица, построенная вставкой записей бэкенда в порядке
    /// байтов ключа (UTF-16 с байтом `0` раньше Latin-1 с байтом `1`), как после `GetAll` Chrome.
    #[test]
    fn key_order_after_reload_is_backend_order() {
        let backend: Arc<dyn StorageBackend> = Arc::new(crate::MemoryBackend::new());
        let keys = ["b", "a", "zz", "c", "10", "2", "apple", "x1", "x2", "foo", "bar", "я", "€x"];
        {
            let a = StorageNamespace::with_backend(backend.clone()).area_for(O).unwrap();
            for k in keys {
                a.set_item(k, "1").unwrap();
            }
            assert_eq!(a.names(), order(&keys));
        }
        let a = StorageNamespace::with_backend(backend).area_for(O).unwrap();
        let mut sorted = keys;
        sorted.sort_by_key(|k| encode(k));
        assert_eq!(&sorted[..3], ["я", "€x", "10"]);
        let names = a.names();
        assert_eq!(names, order(&sorted));
        assert_ne!(names, order(&keys));
        for (i, n) in names.iter().enumerate() {
            assert_eq!(a.key(i as u32).as_ref(), Some(n));
        }
    }

    /// Загрузка из бэкенда квоту не проверяет (`SetItemIgnoringQuota`); дальше — проверка только
    /// при росте записи.
    #[test]
    fn quota_after_reload() {
        let backend: Arc<dyn StorageBackend> = Arc::new(crate::MemoryBackend::new());
        // Латиница в бэкенде занимает байт на символ, в квоте движка — два: 6 МиБ байтов — 12 МиБ квоты.
        backend.put(O, encode("a"), encode(&"x".repeat(6 * 1024 * 1024)));
        let a = StorageNamespace::with_backend(backend.clone()).area_for(O).unwrap();
        assert_eq!(a.get_item("a").map(|v| v.len()), Some(6 * 1024 * 1024));
        assert!(a.set_item("b", "").is_err());
        a.set_item("a", "short").unwrap();
        a.set_item("b", "").unwrap();
        assert_eq!(backend.get_all(O).len(), 2);
        assert_eq!(decode(&backend.get_all(O)[0].1), "short");
    }

    /// Отказ брокера (защитный предел) откатывает запись движка задачей позже, как
    /// `KeyChangeFailed`: до задачи видно новое значение; отказ, за которым ключ менялся,
    /// передаёт прежнее значение следующему изменению.
    #[test]
    fn broker_failure_rolls_back_in_next_task() {
        let backend: Arc<dyn StorageBackend> = Arc::new(crate::MemoryBackend::new());
        let a = StorageNamespace::with_backend(backend.clone()).area_for(O).unwrap();
        a.set_item("k", "old").unwrap();
        a.set_item("r", "1").unwrap();
        a.set_item("s", "1").unwrap();
        assert!(!a.take_rollback());
        // Брокер заполнен мимо этой области (другой движок сессии).
        let used: usize = backend.get_all(O).iter().map(|(k, v)| k.len() + v.len()).sum();
        assert!(backend.put(O, encode("z"), vec![1; QUOTA + crate::OVER_QUOTA_ALLOWANCE - used - 2]));
        a.set_item("k", "new!").unwrap();
        a.set_item("n", "1").unwrap();
        a.set_item("r", "22").unwrap();
        a.set_item("r", "333").unwrap();
        a.set_item("s", "22").unwrap();
        a.remove_item("s");
        assert_eq!(["k", "n", "r", "s"].map(|k| a.get_item(k)), [Some("new!".into()), Some("1".into()), Some("333".into()), None]);
        assert!(a.take_rollback());
        assert!(!a.take_rollback(), "одна задача на пачку отказов");
        a.apply_broker_failures();
        assert_eq!(["k", "n", "r", "s"].map(|k| a.get_item(k)), [Some("old".into()), None, Some("1".into()), None]);
        assert_eq!(decode(&backend.get_all(O)[0].1), "old");
        // Очередь обработана: следующий отказ снова ставит задачу. Удаление `s` освободило у
        // брокера 4 байта — запись должна вырасти больше.
        assert!(!a.take_rollback());
        a.set_item("k", &"n".repeat(16)).unwrap();
        assert!(a.take_rollback());
    }

    #[test]
    fn basic_ops_and_quota() {
        let a = StorageArea::new();
        assert_eq!(a.get_item("k"), None);
        a.set_item("k", "v").unwrap();
        a.set_item("k", "w").unwrap();
        assert_eq!((a.length(), a.get_item("k").as_deref(), a.key(0).as_deref(), a.key(1)), (1, Some("w"), Some("k"), None));
        a.remove_item("k");
        a.remove_item("k");
        assert_eq!(a.length(), 0);
        let half = QUOTA / 2;
        a.set_item("a", &"x".repeat(half - 1)).unwrap();
        let e = a.set_item("b", "").unwrap_err();
        assert!(matches!(e, Error::Dom { name: "QuotaExceededError", .. }));
        a.set_item("a", "y").unwrap();
        a.clear();
        assert!(a.set_item("a", &"x".repeat(half)).is_err());
    }
}
