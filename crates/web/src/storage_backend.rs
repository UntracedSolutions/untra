//! Бэкенд `localStorage` — сторона брокера (ADR 070): упорядоченная по байтам ключа карта на
//! источник (как `std::map` `StorageAreaImpl` Chrome). Здесь — трейт и бэкенд в памяти; диск
//! сессии — крейт `untra-storage` (движок по ADR 008 диска не имеет).
//!
//! Ключи и значения — байты формата Blink `kLocalStorageDetectFormat` (`cached_storage_area.cc`):
//! строка только из Latin-1 — байт `1` и символы по байту, иначе байт `0` и UTF-16LE.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::storage::QUOTA;

/// `kPerStorageAreaOverQuotaAllowance`: надбавка к квоте в байтах брокера (защитный предел).
pub const OVER_QUOTA_ALLOWANCE: usize = 100 * 1024;

/// Хранилище областей `localStorage` у брокера; сообщения — как у `blink.mojom.StorageArea`.
/// Изменения без ответа, порядок вызовов — порядок изменений.
pub trait StorageBackend: Send + Sync {
    /// Все записи источника по возрастанию байтов ключа (`GetAll`).
    fn get_all(&self, origin: &str) -> Vec<(Vec<u8>, Vec<u8>)>;
    /// `Put`; `false` — отброшено защитным пределом (`QUOTA + OVER_QUOTA_ALLOWANCE` байт), движок
    /// откатывает запись в следующей задаче, как по `KeyChangeFailed` наблюдателя Blink.
    fn put(&self, origin: &str, key: Vec<u8>, value: Vec<u8>) -> bool;
    fn delete(&self, origin: &str, key: &[u8]);
    fn delete_all(&self, origin: &str);
    /// Сбросить накопленное на постоянный носитель (перед сном движка и при закрытии).
    fn flush(&self) -> io::Result<()> {
        Ok(())
    }
}

/// Строка в байты формата `kLocalStorageDetectFormat`.
pub fn encode(s: &str) -> Vec<u8> {
    if s.chars().all(|c| u32::from(c) <= 0xFF) {
        let mut out = Vec::with_capacity(s.len() + 1);
        out.push(1);
        out.extend(s.chars().map(|c| u32::from(c) as u8));
        return out;
    }
    let mut out = vec![0];
    out.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
    out
}

/// `Uint8VectorToString(…, kLocalStorageDetectFormat)`: пусто и порча — пустая строка.
pub fn decode(b: &[u8]) -> String {
    match b.split_first() {
        Some((1, rest)) => rest.iter().map(|&c| char::from(c)).collect(),
        Some((0, rest)) if rest.len() % 2 == 0 => {
            char::decode_utf16(rest.as_chunks::<2>().0.iter().map(|&p| u16::from_le_bytes(p)))
                .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect()
        }
        _ => String::new(),
    }
}

/// Записи одного источника у брокера по возрастанию байтов ключа и их объём (`storage_used_`).
#[derive(Default)]
pub struct OriginMap {
    map: BTreeMap<Vec<u8>, Vec<u8>>,
    used: usize,
}

impl OriginMap {
    /// Загрузка без проверки предела (как чтение базы `StorageAreaImpl`).
    pub fn from_entries(entries: Vec<(Vec<u8>, Vec<u8>)>) -> Self {
        let mut m = Self::default();
        for (k, v) in entries {
            m.used += k.len() + v.len();
            if let Some(old) = m.map.insert(k, v) {
                m.used -= old.len();
            }
        }
        m
    }

    /// `false` — запись отброшена защитным пределом (только при росте записи).
    pub fn put(&mut self, key: Vec<u8>, value: Vec<u8>) -> bool {
        let new_item = key.len() + value.len();
        let old_item = self.map.get(&key).map_or(0, |v| key.len() + v.len());
        let used = self.used - old_item + new_item;
        if new_item > old_item && used > QUOTA + OVER_QUOTA_ALLOWANCE {
            return false;
        }
        self.used = used;
        self.map.insert(key, value);
        true
    }

    /// `false` — ключа не было.
    pub fn delete(&mut self, key: &[u8]) -> bool {
        match self.map.remove(key) {
            Some(v) => {
                self.used -= key.len() + v.len();
                true
            }
            None => false,
        }
    }

    pub fn entries(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        self.iter().map(|(k, v)| (k.to_vec(), v.to_vec())).collect()
    }

    /// Записи по возрастанию байтов ключа.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&[u8], &[u8])> {
        self.map.iter().map(|(k, v)| (k.as_slice(), v.as_slice()))
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Байты ключей и значений.
    pub fn used(&self) -> usize {
        self.used
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Бэкенд в памяти брокера: переживает пересоздание движка, но не брокера.
#[derive(Default)]
pub struct MemoryBackend(Mutex<HashMap<String, OriginMap>>);

impl MemoryBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

impl StorageBackend for MemoryBackend {
    fn get_all(&self, origin: &str) -> Vec<(Vec<u8>, Vec<u8>)> {
        lock(&self.0).get(origin).map(OriginMap::entries).unwrap_or_default()
    }
    fn put(&self, origin: &str, key: Vec<u8>, value: Vec<u8>) -> bool {
        lock(&self.0).entry(origin.to_owned()).or_default().put(key, value)
    }
    fn delete(&self, origin: &str, key: &[u8]) {
        if let Some(m) = lock(&self.0).get_mut(origin) {
            m.delete(key);
        }
    }
    fn delete_all(&self, origin: &str) {
        lock(&self.0).remove(origin);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const O: &str = "https://a.test";

    #[test]
    fn encode_decode_blink_format() {
        assert_eq!(encode(""), [1]);
        assert_eq!(encode("ab"), [1, b'a', b'b']);
        assert_eq!(encode("é"), [1, 0xE9]);
        assert_eq!(encode("я"), [0, 0x4F, 0x04]);
        assert_eq!(encode("a😀"), [0, b'a', 0, 0x3D, 0xD8, 0x00, 0xDE]);
        for s in ["", "ab", "é", "я", "a😀", "\u{ff}x"] {
            assert_eq!(decode(&encode(s)), s);
        }
        // Порча — пустая строка, как `Uint8VectorToString`.
        for bad in [&[][..], &[2, b'a'], &[0, 1]] {
            assert_eq!(decode(bad), "");
        }
    }

    #[test]
    fn broker_keeps_byte_order_and_protective_limit() {
        let b = MemoryBackend::new();
        for k in ["b", "a", "я", "ab"] {
            b.put(O, encode(k), encode("v"));
        }
        let keys: Vec<String> = b.get_all(O).iter().map(|(k, _)| decode(k)).collect();
        assert_eq!(keys, ["я", "a", "ab", "b"]);
        b.delete(O, &encode("a"));
        assert_eq!(b.get_all(O).len(), 3);
        b.delete_all(O);
        assert!(b.get_all(O).is_empty());
        // Предел брокера: `QUOTA + OVER_QUOTA_ALLOWANCE` байт ключей и значений.
        let limit = QUOTA + OVER_QUOTA_ALLOWANCE;
        assert!(b.put(O, vec![1, b'a'], vec![1; limit - 2]));
        assert!(!b.put(O, vec![1, b'b'], vec![]));
        assert_eq!(b.get_all(O).len(), 1);
        // Уменьшение записи сверх предела не запрещено.
        assert!(b.put(O, vec![1, b'a'], vec![1]));
        assert!(b.put(O, vec![1, b'b'], vec![1]));
        assert_eq!(b.get_all(O).len(), 2);
    }
}
