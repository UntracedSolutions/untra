//! Постоянное хранилище IndexedDB у брокера (ADR 070, 073): образ базы и журнал изменений
//! зафиксированных транзакций. Значения — непрозрачные байты сериализации (движок их не
//! разбирает), ключи индексов записи хранятся при ней (их вычисляет движок страницы, как у
//! Chrome). Здесь — трейт, образ, кодек изменений и бэкенд в памяти; диск — `untra-storage`.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::{Mutex, PoisonError};

use super::key::{IdbKey, KeyRange, put_len, take_len};
use super::key_path::KeyPath;

/// Запись хранилища объектов: значение и ключи индексов (номер индекса — ключи).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    pub value: Vec<u8>,
    pub index_keys: Vec<(i64, Vec<IdbKey>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexMeta {
    pub name: String,
    pub key_path: KeyPath,
    pub unique: bool,
    pub multi_entry: bool,
}

/// Хранилище объектов в образе.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoreImage {
    pub name: String,
    pub key_path: KeyPath,
    pub auto_increment: bool,
    /// Текущее число генератора ключей (§2.12; начинается с 1).
    pub generator: f64,
    pub indexes: BTreeMap<i64, IndexMeta>,
    pub records: BTreeMap<IdbKey, Record>,
}

/// База в образе: имя, версия, хранилища объектов; номера хранилищ и индексов не повторяются.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DbImage {
    pub name: String,
    pub version: u64,
    pub next_id: i64,
    pub stores: BTreeMap<i64, StoreImage>,
}

/// Изменение зафиксированной транзакции (в порядке исполнения).
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Version(u64),
    CreateStore { id: i64, name: String, key_path: KeyPath, auto_increment: bool },
    DeleteStore(i64),
    RenameStore(i64, String),
    CreateIndex { store: i64, id: i64, meta: IndexMeta },
    DeleteIndex { store: i64, id: i64 },
    RenameIndex { store: i64, id: i64, name: String },
    Put { store: i64, key: IdbKey, record: Record },
    Delete { store: i64, range: KeyRange },
    Clear(i64),
    Generator { store: i64, current: f64 },
    /// Ключи индекса записи (наполнение нового индекса).
    IndexKeys { store: i64, index: i64, key: IdbKey, keys: Vec<IdbKey> },
}

impl DbImage {
    pub fn new(name: &str) -> Self {
        DbImage { name: name.to_owned(), version: 0, next_id: 1, stores: BTreeMap::new() }
    }

    /// Применить изменение (повтор журнала у бэкенда). Ссылка на несуществующее — пропуск.
    pub fn apply(&mut self, c: &Change) {
        match c {
            Change::Version(v) => self.version = *v,
            Change::CreateStore { id, name, key_path, auto_increment } => {
                self.next_id = self.next_id.max(id + 1);
                self.stores.insert(
                    *id,
                    StoreImage { name: name.clone(), key_path: key_path.clone(), auto_increment: *auto_increment, generator: 1.0, ..Default::default() },
                );
            }
            Change::DeleteStore(id) => {
                self.stores.remove(id);
            }
            Change::RenameStore(id, name) => {
                if let Some(s) = self.stores.get_mut(id) {
                    s.name = name.clone();
                }
            }
            Change::CreateIndex { store, id, meta } => {
                self.next_id = self.next_id.max(id + 1);
                if let Some(s) = self.stores.get_mut(store) {
                    s.indexes.insert(*id, meta.clone());
                }
            }
            Change::DeleteIndex { store, id } => {
                if let Some(s) = self.stores.get_mut(store) {
                    s.indexes.remove(id);
                    for r in s.records.values_mut() {
                        r.index_keys.retain(|(i, _)| i != id);
                    }
                }
            }
            Change::RenameIndex { store, id, name } => {
                if let Some(m) = self.stores.get_mut(store).and_then(|s| s.indexes.get_mut(id)) {
                    m.name = name.clone();
                }
            }
            Change::Put { store, key, record } => {
                if let Some(s) = self.stores.get_mut(store) {
                    s.records.insert(key.clone(), record.clone());
                }
            }
            Change::Delete { store, range } => {
                if let Some(s) = self.stores.get_mut(store) {
                    s.records.retain(|k, _| !range.includes(k));
                }
            }
            Change::Clear(store) => {
                if let Some(s) = self.stores.get_mut(store) {
                    s.records.clear();
                }
            }
            Change::Generator { store, current } => {
                if let Some(s) = self.stores.get_mut(store) {
                    s.generator = *current;
                }
            }
            Change::IndexKeys { store, index, key, keys } => {
                if let Some(r) = self.stores.get_mut(store).and_then(|s| s.records.get_mut(key)) {
                    r.index_keys.retain(|(i, _)| i != index);
                    if !keys.is_empty() {
                        r.index_keys.push((*index, keys.clone()));
                    }
                }
            }
        }
    }

    /// Изменения, которые строят этот образ с пустого (снимок для диска).
    pub fn to_changes(&self) -> Vec<Change> {
        let mut out = vec![Change::Version(self.version)];
        for (&id, s) in &self.stores {
            out.push(Change::CreateStore { id, name: s.name.clone(), key_path: s.key_path.clone(), auto_increment: s.auto_increment });
            if s.generator != 1.0 {
                out.push(Change::Generator { store: id, current: s.generator });
            }
            for (&i, m) in &s.indexes {
                out.push(Change::CreateIndex { store: id, id: i, meta: m.clone() });
            }
            for (k, r) in &s.records {
                out.push(Change::Put { store: id, key: k.clone(), record: r.clone() });
            }
        }
        out
    }
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_len(out, s.len());
    out.extend_from_slice(s.as_bytes());
}

fn take_str(b: &[u8]) -> Option<(String, &[u8])> {
    let (n, rest) = take_len(b)?;
    Some((String::from_utf8(rest.get(..n)?.to_vec()).ok()?, &rest[n..]))
}

fn take_i64(b: &[u8]) -> Option<(i64, &[u8])> {
    let (n, rest) = b.split_first_chunk::<8>()?;
    Some((i64::from_le_bytes(*n), rest))
}

fn put_keys(out: &mut Vec<u8>, keys: &[IdbKey]) {
    put_len(out, keys.len());
    for k in keys {
        k.encode_into(out);
    }
}

fn take_keys(b: &[u8]) -> Option<(Vec<IdbKey>, &[u8])> {
    let (n, mut rest) = take_len(b)?;
    let mut keys = Vec::with_capacity(n.min(rest.len()));
    for _ in 0..n {
        let (k, r) = IdbKey::decode(rest)?;
        keys.push(k);
        rest = r;
    }
    Some((keys, rest))
}

impl Change {
    /// Байты изменения (журнал и снимок диска).
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        match self {
            Change::Version(v) => {
                out.push(0);
                out.extend(v.to_le_bytes());
            }
            Change::CreateStore { id, name, key_path, auto_increment } => {
                out.push(1);
                out.extend(id.to_le_bytes());
                put_str(out, name);
                key_path.encode_into(out);
                out.push(u8::from(*auto_increment));
            }
            Change::DeleteStore(id) => {
                out.push(2);
                out.extend(id.to_le_bytes());
            }
            Change::RenameStore(id, name) => {
                out.push(3);
                out.extend(id.to_le_bytes());
                put_str(out, name);
            }
            Change::CreateIndex { store, id, meta } => {
                out.push(4);
                out.extend(store.to_le_bytes());
                out.extend(id.to_le_bytes());
                put_str(out, &meta.name);
                meta.key_path.encode_into(out);
                out.push(u8::from(meta.unique) | (u8::from(meta.multi_entry) << 1));
            }
            Change::DeleteIndex { store, id } => {
                out.push(5);
                out.extend(store.to_le_bytes());
                out.extend(id.to_le_bytes());
            }
            Change::RenameIndex { store, id, name } => {
                out.push(6);
                out.extend(store.to_le_bytes());
                out.extend(id.to_le_bytes());
                put_str(out, name);
            }
            Change::Put { store, key, record } => {
                out.push(7);
                out.extend(store.to_le_bytes());
                key.encode_into(out);
                put_len(out, record.value.len());
                out.extend_from_slice(&record.value);
                put_len(out, record.index_keys.len());
                for (i, keys) in &record.index_keys {
                    out.extend(i.to_le_bytes());
                    put_keys(out, keys);
                }
            }
            Change::Delete { store, range } => {
                out.push(8);
                out.extend(store.to_le_bytes());
                range.encode_into(out);
            }
            Change::Clear(store) => {
                out.push(9);
                out.extend(store.to_le_bytes());
            }
            Change::Generator { store, current } => {
                out.push(10);
                out.extend(store.to_le_bytes());
                out.extend(current.to_bits().to_le_bytes());
            }
            Change::IndexKeys { store, index, key, keys } => {
                out.push(11);
                out.extend(store.to_le_bytes());
                out.extend(index.to_le_bytes());
                key.encode_into(out);
                put_keys(out, keys);
            }
        }
    }

    /// Обратное [`Change::encode_into`]; порча — `None`.
    pub fn decode(b: &[u8]) -> Option<(Change, &[u8])> {
        let (&tag, rest) = b.split_first()?;
        Some(match tag {
            0 => {
                let (v, rest) = rest.split_first_chunk::<8>()?;
                (Change::Version(u64::from_le_bytes(*v)), rest)
            }
            1 => {
                let (id, rest) = take_i64(rest)?;
                let (name, rest) = take_str(rest)?;
                let (key_path, rest) = KeyPath::decode(rest)?;
                let (&a, rest) = rest.split_first()?;
                (Change::CreateStore { id, name, key_path, auto_increment: a != 0 }, rest)
            }
            2 => {
                let (id, rest) = take_i64(rest)?;
                (Change::DeleteStore(id), rest)
            }
            3 => {
                let (id, rest) = take_i64(rest)?;
                let (name, rest) = take_str(rest)?;
                (Change::RenameStore(id, name), rest)
            }
            4 => {
                let (store, rest) = take_i64(rest)?;
                let (id, rest) = take_i64(rest)?;
                let (name, rest) = take_str(rest)?;
                let (key_path, rest) = KeyPath::decode(rest)?;
                let (&f, rest) = rest.split_first()?;
                (Change::CreateIndex { store, id, meta: IndexMeta { name, key_path, unique: f & 1 != 0, multi_entry: f & 2 != 0 } }, rest)
            }
            5 => {
                let (store, rest) = take_i64(rest)?;
                let (id, rest) = take_i64(rest)?;
                (Change::DeleteIndex { store, id }, rest)
            }
            6 => {
                let (store, rest) = take_i64(rest)?;
                let (id, rest) = take_i64(rest)?;
                let (name, rest) = take_str(rest)?;
                (Change::RenameIndex { store, id, name }, rest)
            }
            7 => {
                let (store, rest) = take_i64(rest)?;
                let (key, rest) = IdbKey::decode(rest)?;
                let (n, rest) = take_len(rest)?;
                let value = rest.get(..n)?.to_vec();
                let (m, mut rest) = take_len(&rest[n..])?;
                let mut index_keys = Vec::with_capacity(m.min(rest.len()));
                for _ in 0..m {
                    let (i, r) = take_i64(rest)?;
                    let (keys, r) = take_keys(r)?;
                    index_keys.push((i, keys));
                    rest = r;
                }
                (Change::Put { store, key, record: Record { value, index_keys } }, rest)
            }
            8 => {
                let (store, rest) = take_i64(rest)?;
                let (range, rest) = KeyRange::decode(rest)?;
                (Change::Delete { store, range }, rest)
            }
            9 => {
                let (store, rest) = take_i64(rest)?;
                (Change::Clear(store), rest)
            }
            10 => {
                let (store, rest) = take_i64(rest)?;
                let (c, rest) = rest.split_first_chunk::<8>()?;
                (Change::Generator { store, current: f64::from_bits(u64::from_le_bytes(*c)) }, rest)
            }
            11 => {
                let (store, rest) = take_i64(rest)?;
                let (index, rest) = take_i64(rest)?;
                let (key, rest) = IdbKey::decode(rest)?;
                let (keys, rest) = take_keys(rest)?;
                (Change::IndexKeys { store, index, key, keys }, rest)
            }
            _ => return None,
        })
    }
}

/// Хранилище баз IndexedDB у брокера (сообщения — как у `blink.mojom.IDBFactory`/`IDBTransaction`
/// по стороне хранения). Имя базы — строка (`DOMString`).
pub trait IdbBackend: Send + Sync {
    /// Все базы источника (`databases()` и первое открытие).
    fn load(&self, origin: &str) -> Vec<DbImage>;
    /// Фиксация транзакции: изменения по порядку, атомарно (новая база — с `Version`).
    /// `strict` — долговечность `strict` (сброс на носитель до ответа). Ошибка — транзакция
    /// прерывается (`UnknownError`), образ бэкенда не меняется.
    fn commit(&self, origin: &str, db: &str, changes: &[Change], strict: bool) -> io::Result<()>;
    fn delete_database(&self, origin: &str, name: &str);
    /// Сбросить накопленное на носитель (перед сном движка и при закрытии).
    fn flush(&self) -> io::Result<()> {
        Ok(())
    }
}

/// Бэкенд в памяти брокера (сессия без диска).
#[derive(Default)]
pub struct MemoryIdbBackend {
    origins: Mutex<HashMap<String, BTreeMap<String, DbImage>>>,
}

impl MemoryIdbBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

impl IdbBackend for MemoryIdbBackend {
    fn load(&self, origin: &str) -> Vec<DbImage> {
        let o = self.origins.lock().unwrap_or_else(PoisonError::into_inner);
        o.get(origin).map(|m| m.values().cloned().collect()).unwrap_or_default()
    }

    fn commit(&self, origin: &str, db: &str, changes: &[Change], _strict: bool) -> io::Result<()> {
        let mut o = self.origins.lock().unwrap_or_else(PoisonError::into_inner);
        let img = o.entry(origin.to_owned()).or_default().entry(db.to_owned()).or_insert_with(|| DbImage::new(db));
        for c in changes {
            img.apply(c);
        }
        Ok(())
    }

    fn delete_database(&self, origin: &str, name: &str) {
        let mut o = self.origins.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(m) = o.get_mut(origin) {
            m.remove(name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_roundtrip_and_snapshot() {
        let mut img = DbImage::new("db");
        let changes = vec![
            Change::Version(3),
            Change::CreateStore { id: 1, name: "s".into(), key_path: KeyPath::String("id".into()), auto_increment: true },
            Change::CreateIndex { store: 1, id: 2, meta: IndexMeta { name: "i".into(), key_path: KeyPath::Array(vec!["a".into()]), unique: true, multi_entry: false } },
            Change::Put { store: 1, key: IdbKey::Number(1.0), record: Record { value: vec![1, 2], index_keys: vec![(2, vec![IdbKey::string("x")])] } },
            Change::Put { store: 1, key: IdbKey::Number(2.0), record: Record { value: vec![], index_keys: vec![] } },
            Change::Generator { store: 1, current: 3.0 },
            Change::IndexKeys { store: 1, index: 2, key: IdbKey::Number(2.0), keys: vec![IdbKey::Number(9.0)] },
            Change::RenameIndex { store: 1, id: 2, name: "j".into() },
            Change::Delete { store: 1, range: KeyRange::only(IdbKey::Number(1.0)) },
            Change::RenameStore(1, "t".into()),
            Change::CreateStore { id: 3, name: "u".into(), key_path: KeyPath::None, auto_increment: false },
            Change::Clear(3),
            Change::DeleteStore(3),
            Change::DeleteIndex { store: 1, id: 7 },
        ];
        let mut bytes = Vec::new();
        for c in &changes {
            c.encode_into(&mut bytes);
        }
        let mut rest = bytes.as_slice();
        let mut decoded = Vec::new();
        while !rest.is_empty() {
            let (c, r) = Change::decode(rest).unwrap();
            decoded.push(c);
            rest = r;
        }
        assert_eq!(decoded, changes);
        for c in &changes {
            img.apply(c);
        }
        assert_eq!(img.version, 3);
        assert_eq!(img.next_id, 4);
        let s = &img.stores[&1];
        assert_eq!((s.name.as_str(), s.generator, s.indexes[&2].name.as_str()), ("t", 3.0, "j"));
        assert_eq!(s.records.len(), 1);
        assert_eq!(s.records[&IdbKey::Number(2.0)].index_keys, vec![(2, vec![IdbKey::Number(9.0)])]);
        let mut again = DbImage::new("db");
        for c in img.to_changes() {
            again.apply(&c);
        }
        assert_eq!(again.stores, img.stores);
        assert!(Change::decode(&[7, 1]).is_none());
    }

    #[test]
    fn memory_backend() {
        let b = MemoryIdbBackend::new();
        b.commit("o", "a", &[Change::Version(1)], false).unwrap();
        b.commit("o", "b", &[Change::Version(2)], true).unwrap();
        assert_eq!(b.load("o").iter().map(|d| (d.name.as_str(), d.version)).collect::<Vec<_>>(), [("a", 1), ("b", 2)]);
        b.delete_database("o", "a");
        assert_eq!(b.load("o").len(), 1);
        assert!(b.load("p").is_empty());
    }
}
