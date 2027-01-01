// Copyright 2013 The Chromium Authors (Blink `idb_object_store.cc`, `idb_get_all_options_helper.cc`;
// BSD-3-Clause). Перенос на Rust — Untra (ADR 010 п. 5).
//! `IDBObjectStore`: метаданные хранилища в транзакции, запись (`put`/`add`, Blink `DoPut`),
//! чтение, курсоры, индексы; общие шаги запросов хранилища и индекса.

use untra_bindings::{
    IDBCursorDirection, IDBGetAllOptions, IDBIndexParameters, IDBObjectStoreMethods, SequenceStringOrString,
};
use untra_js::{Fallible, Gc, GcCell, JsValue, Member, MemberVec, Scope, Trace, Wrappable, WrapperSlot};
use untra_web::idb::{
    Direction, Extracted, IdbKey, IndexMeta, KeyPath, KeyRange, Op, Source, StoreMeta, What, can_inject, extract_key, index_keys,
};

use super::database::key_path_of;
use super::request::ReqSource;
use super::value::{any_key, clone_for_storage, key_error, range_from_value, with_kv};
use super::{
    DATABASE_CLOSED, INDEX_NAME_TAKEN, IdbDatabase, IdbIndex, IdbKeyRange, IdbRequest, IdbTransaction, NO_KEY_OR_KEY_RANGE,
    NO_SUCH_INDEX, NOT_VERSION_CHANGE, OBJECT_STORE_DELETED, OBJECT_STORE_NAME_TAKEN, TRANSACTION_FINISHED, 
    TRANSACTION_READ_ONLY, err, host,
};
use crate::{Dom, DomStringList};

pub(crate) struct StoreState {
    /// Метаданные хранилища у этого объекта (Blink `metadata_`; у удалённого — последние).
    pub meta: StoreMeta,
    pub deleted: bool,
    /// Blink `key_path_dirty_` (`[CachedAttribute]`): массив пути не читали.
    pub key_path_dirty: bool,
}

#[derive(Trace)]
pub struct IdbObjectStore {
    wrapper: WrapperSlot,
    pub(crate) tx: Member<IdbTransaction>,
    /// Объекты индексов хранилища (Blink `index_map_`; удалённые — помечены).
    indexes: MemberVec<IdbIndex>,
    #[no_trace]
    pub(crate) state: GcCell<StoreState>,
}

impl Wrappable for IdbObjectStore {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "IDBObjectStore"
    }
}

/// Режим записи (Blink `mojom::IDBPutMode`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PutMode {
    Put,
    Add,
    CursorUpdate,
}

/// Разобранные аргументы `getAll*` (Blink `IDBGetAllOptions`).
pub(crate) struct GetAllArgs<'s> {
    pub query: JsValue<'s>,
    pub count: Option<u32>,
    pub direction: Direction,
}

impl IdbObjectStore {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, tx: Gc<'s, IdbTransaction>, meta: StoreMeta) -> Gc<'s, Self> {
        let s = Gc::new(
            cx,
            IdbObjectStore {
                wrapper: WrapperSlot::new(),
                tx: Member::empty(),
                indexes: MemberVec::new(),
                state: GcCell::new(StoreState { meta, deleted: false, key_path_dirty: true }),
            },
        );
        s.tx.set(cx, Some(tx));
        s
    }

    pub(crate) fn id(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> i64 {
        this.state.with(cx, |s| s.meta.id)
    }

    pub(crate) fn is_deleted(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> bool {
        this.state.with(cx, |s| s.deleted)
    }

    pub(crate) fn key_path_of(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> KeyPath {
        this.state.with(cx, |s| s.meta.key_path.clone())
    }

    pub(crate) fn auto_increment_of(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> bool {
        this.state.with(cx, |s| s.meta.auto_increment)
    }

    /// Объекты индексов по порядку создания (`None` — дальше конца списка).
    fn index_at<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, i: usize) -> Option<Gc<'s, IdbIndex>> {
        if i < this.indexes.len(cx) { this.indexes.get(cx, i) } else { None }
    }

    /// Blink `IDBObjectStore::MarkDeleted`: индексы тоже удалены.
    pub(crate) fn mark_deleted<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.state.with(cx, |s| {
            s.deleted = true;
            s.meta.indexes.clear();
        });
        for i in 0..this.indexes.len(cx) {
            if let Some(ix) = Self::index_at(this, cx, i) {
                IdbIndex::mark_deleted(ix, cx);
            }
        }
    }

    /// Blink `RevertMetadata` (хранилище было до апгрейда) или `MarkDeleted` (создано в нём).
    pub(crate) fn revert<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, old: Option<StoreMeta>) {
        let Some(old) = old else {
            Self::mark_deleted(this, cx);
            return;
        };
        for i in 0..this.indexes.len(cx) {
            let Some(ix) = Self::index_at(this, cx, i) else { continue };
            let id = IdbIndex::id(ix, cx);
            IdbIndex::revert(ix, cx, old.indexes.iter().find(|(i, _)| *i == id).map(|(_, m)| m.clone()));
        }
        this.state.with(cx, |s| {
            s.meta = old;
            s.deleted = false;
        });
    }

    pub(crate) fn transaction_of<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, IdbTransaction> {
        this.tx.get(cx).expect("у хранилища есть транзакция")
    }

    /// Изменение метаданных хранилища у объекта и у соединения.
    fn update_meta<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, f: impl Fn(&mut StoreMeta)) {
        let id = Self::id(this, cx);
        this.state.with(cx, |s| f(&mut s.meta));
        let db = Self::transaction_of(this, cx).parent(cx);
        db.state.with(cx, |s| {
            if let Some(m) = s.meta.stores.iter_mut().find(|m| m.id == id) {
                f(m);
            }
        });
    }

    /// Проверки Blink в начале запроса: удалено, неактивна, (запись) только чтение.
    fn check<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, write: bool) -> Fallible<Gc<'s, IdbTransaction>> {
        if Self::is_deleted(this, cx) {
            return Err(err("InvalidStateError", OBJECT_STORE_DELETED));
        }
        let tx = Self::transaction_of(this, cx);
        IdbTransaction::check_active(tx, cx)?;
        if write && IdbTransaction::is_read_only(tx, cx) {
            return Err(err("ReadOnlyError", TRANSACTION_READ_ONLY));
        }
        Ok(tx)
    }

    /// Blink `IDBObjectStore::DoPut` (idb_object_store.cc:377-580). `key` — ключ параметра:
    /// `Some(None)` — значение не ключ.
    pub(crate) fn do_put<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        mode: PutMode,
        source: ReqSource<'s>,
        value: JsValue<'s>,
        key: Option<Option<IdbKey>>,
    ) -> Fallible<Gc<'s, IdbRequest>> {
        let tx = Self::check(this, cx, true)?;
        IdbTransaction::set_serializing(tx, cx, true);
        let cloned = clone_for_storage(cx, value);
        IdbTransaction::set_serializing(tx, cx, false);
        let (bytes, clone) = cloned?;
        let (key_path, has_gen, indexes, store) =
            this.state.with(cx, |s| (s.meta.key_path.clone(), s.meta.auto_increment, s.meta.indexes.clone(), s.meta.id));
        let in_line = !key_path.is_none();
        let mut key = key;
        if mode != PutMode::CursorUpdate && in_line && key.is_some() {
            return Err(err("DataError", "The object store uses in-line keys and the key parameter was provided."));
        }
        if mode == PutMode::CursorUpdate && in_line {
            let got = with_kv(cx, clone, |kv| extract_key(kv, &key_path)).map_err(|e| key_error(cx, e))?;
            let same = matches!((&got, &key), (Extracted::Key(k), Some(Some(c))) if k == c);
            if !same {
                return Err(err(
                    "DataError",
                    "The effective object store of this cursor uses in-line keys and evaluating the key path of the value \
                     parameter results in a different value than the cursor's effective key.",
                ));
            }
        }
        if !in_line && !has_gen && key.is_none() {
            return Err(err(
                "DataError",
                "The object store uses out-of-line keys and has no key generator and the key parameter was not provided.",
            ));
        }
        if in_line && mode != PutMode::CursorUpdate {
            match with_kv(cx, clone, |kv| extract_key(kv, &key_path)).map_err(|e| key_error(cx, e))? {
                Extracted::Invalid => {
                    return Err(err(
                        "DataError",
                        "Evaluating the object store's key path yielded a value that is not a valid key.",
                    ));
                }
                Extracted::NoValue => {
                    if !has_gen {
                        return Err(err("DataError", "Evaluating the object store's key path did not yield a value."));
                    }
                    let KeyPath::String(path) = &key_path else {
                        return Err(err("DataError", "A generated key could not be inserted into the value."));
                    };
                    let ok = with_kv(cx, clone, |kv| can_inject(kv, path)).map_err(|v| untra_js::Error::value(cx, v))?;
                    if !ok {
                        return Err(err("DataError", "A generated key could not be inserted into the value."));
                    }
                }
                Extracted::Key(k) => key = Some(Some(k)),
            }
        }
        if matches!(key, Some(None)) {
            return Err(err("DataError", untra_web::idb::NOT_VALID_KEY));
        }
        Self::check_open(tx, cx)?;
        let mut keys = Vec::with_capacity(indexes.len());
        for (id, ix) in &indexes {
            let k = with_kv(cx, clone, |kv| index_keys(kv, &key_path, &ix.key_path, ix.multi_entry)).unwrap_or_default();
            keys.push((*id, k));
        }
        let r = IdbTransaction::new_request(tx, cx, source);
        let op = Op::Put { store, value: bytes, key: key.flatten(), index_keys: keys, add: mode == PutMode::Add };
        IdbTransaction::issue(tx, cx, r, op);
        Ok(r)
    }

    /// Blink `IsConnectionOpen`: закрытое соединение — `InvalidStateError`.
    pub(crate) fn check_open(tx: Gc<'_, IdbTransaction>, cx: &mut Scope<'_, '_>) -> Fallible<()> {
        if IdbDatabase::is_open(tx.parent(cx), cx) { Ok(()) } else { Err(err("InvalidStateError", DATABASE_CLOSED)) }
    }

    /// Ключ параметра `put`/`add` (Blink `CreateIDBKeyFromValue`; `undefined` — нет ключа).
    fn key_param<'s>(cx: &mut Scope<'s, '_>, key: Option<JsValue<'s>>) -> Fallible<Option<Option<IdbKey>>> {
        let Some(k) = key.filter(|k| !k.is_undefined()) else { return Ok(None) };
        Ok(Some(any_key(cx, k)?))
    }

    fn source<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Source {
        Source::Store(Self::id(this, cx))
    }
}

/// Направление IDL → брокер.
pub(crate) fn direction_of(d: IDBCursorDirection) -> Direction {
    match d {
        IDBCursorDirection::Next => Direction::Next,
        IDBCursorDirection::Nextunique => Direction::NextUnique,
        IDBCursorDirection::Prev => Direction::Prev,
        IDBCursorDirection::Prevunique => Direction::PrevUnique,
    }
}

/// Blink `IDBGetAllOptionsHelper::CreateFromArgumentsOrDictionary`: объект, кроме
/// `IDBKeyRange`, `Date`, массива, `ArrayBuffer` и представления, — словарь `IDBGetAllOptions`.
pub(crate) fn get_all_args<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>, count: Option<u32>) -> Fallible<GetAllArgs<'s>> {
    let plain = GetAllArgs { query: v, count, direction: Direction::Next };
    let Some(o) = v.as_object() else { return Ok(plain) };
    if v.downcast::<IdbKeyRange>(cx).is_some() || o.date_value().is_some() || o.array_length().is_some() {
        return Ok(plain);
    }
    if let Some(b) = v.as_buffer()
        && !(b.kind() == untra_js::BufferKind::ArrayBuffer && b.is_shared(cx))
    {
        return Ok(plain);
    }
    const PREFIX: &str = "Failed to read the '";
    const DICT: &str = "' property from 'IDBGetAllOptions': ";
    let thrown = |cx: &mut Scope<'s, '_>, e: JsValue<'s>| untra_js::Error::value(cx, e);
    // Члены словаря — по алфавиту (WebIDL §3.2.17).
    let c = o.get(cx, "count").map_err(|e| thrown(cx, e))?;
    let count = if c.is_undefined() {
        None
    } else {
        let x = c.to_number(cx).map_err(|e| thrown(cx, e))?;
        let msg = if x.is_nan() {
            Some("Value is not of type 'unsigned long'.")
        } else if x.is_infinite() {
            Some("Value is infinite and not of type 'unsigned long'.")
        } else if x.trunc() < 0.0 || x.trunc() > u32::MAX as f64 {
            Some("Value is outside the 'unsigned long' value range.")
        } else {
            None
        };
        if let Some(m) = msg {
            return Err(untra_js::Error::Type(format!("{PREFIX}count{DICT}{m}")));
        }
        Some(x.trunc() as u32)
    };
    let d = o.get(cx, "direction").map_err(|e| thrown(cx, e))?;
    let direction = if d.is_undefined() {
        Direction::Next
    } else {
        let s = d.to_string(cx).map_err(|e| thrown(cx, e))?;
        match s.as_str() {
            "next" => Direction::Next,
            "nextunique" => Direction::NextUnique,
            "prev" => Direction::Prev,
            "prevunique" => Direction::PrevUnique,
            _ => {
                return Err(untra_js::Error::Type(format!(
                    "{PREFIX}direction{DICT}The provided value '{s}' is not a valid enum value of type IDBCursorDirection."
                )));
            }
        }
    };
    let q = o.get(cx, "query").map_err(|e| thrown(cx, e))?;
    let query = if q.is_undefined() { JsValue::null(cx) } else { q };
    Ok(GetAllArgs { query, count, direction })
}

/// `IDBGetAllOptions` из привязок.
pub(crate) fn get_all_dict<'s>(o: IDBGetAllOptions<'s>) -> GetAllArgs<'s> {
    GetAllArgs { query: o.query, count: o.count, direction: direction_of(o.direction) }
}

/// Общие шаги запросов хранилища и индекса после проверок источника.
pub(crate) struct Issuer<'s> {
    pub tx: Gc<'s, IdbTransaction>,
    pub source: Source,
    pub req: ReqSource<'s>,
}

impl<'s> Issuer<'s> {
    fn request(&self, cx: &mut Scope<'s, '_>, op: Op) -> Gc<'s, IdbRequest> {
        let r = IdbTransaction::new_request(self.tx, cx, self.req);
        IdbTransaction::issue(self.tx, cx, r, op);
        r
    }

    /// `get`/`getKey` (Blink `GetInternal`).
    pub(crate) fn get(&self, cx: &mut Scope<'s, '_>, key: JsValue<'s>, what: What) -> Fallible<Gc<'s, IdbRequest>> {
        let Some(range) = range_from_value(cx, key)? else {
            return Err(err("DataError", NO_KEY_OR_KEY_RANGE));
        };
        IdbObjectStore::check_open(self.tx, cx)?;
        Ok(self.request(cx, Op::Get { source: self.source, range, what }))
    }

    /// `getAll`/`getAllKeys`/`getAllRecords` (Blink `CreateGetAllRequest`): `count` 0 — все.
    pub(crate) fn get_all(&self, cx: &mut Scope<'s, '_>, args: GetAllArgs<'s>, what: What) -> Fallible<Gc<'s, IdbRequest>> {
        let range = range_from_value(cx, args.query)?.unwrap_or_else(KeyRange::all);
        IdbObjectStore::check_open(self.tx, cx)?;
        let count = args.count.filter(|&c| c > 0);
        Ok(self.request(cx, Op::GetAll { source: self.source, range, count, what, direction: args.direction }))
    }

    pub(crate) fn count(&self, cx: &mut Scope<'s, '_>, key: JsValue<'s>) -> Fallible<Gc<'s, IdbRequest>> {
        let range = range_from_value(cx, key)?.unwrap_or_else(KeyRange::all);
        IdbObjectStore::check_open(self.tx, cx)?;
        Ok(self.request(cx, Op::Count { source: self.source, range }))
    }

    pub(crate) fn open_cursor(
        &self,
        cx: &mut Scope<'s, '_>,
        range: JsValue<'s>,
        direction: IDBCursorDirection,
        key_only: bool,
    ) -> Fallible<Gc<'s, IdbRequest>> {
        let direction = direction_of(direction);
        let range = range_from_value(cx, range)?.unwrap_or_else(KeyRange::all);
        IdbObjectStore::check_open(self.tx, cx)?;
        let r = IdbTransaction::new_request(self.tx, cx, self.req);
        IdbRequest::set_cursor_details(r, cx, direction, key_only);
        IdbTransaction::issue(self.tx, cx, r, Op::OpenCursor { source: self.source, range, direction, key_only });
        Ok(r)
    }
}

impl IdbObjectStore {
    fn issuer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Issuer<'s>> {
        let tx = Self::check(this, cx, false)?;
        let source = Self::source(this, cx);
        Ok(Issuer { tx, source, req: ReqSource::Store(this) })
    }

    fn sorted_index_names(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> Vec<String> {
        let mut v: Vec<String> = this.state.with(cx, |s| s.meta.indexes.iter().map(|(_, m)| m.name.clone()).collect());
        v.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        v
    }

    fn index_object<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, id: i64) -> Option<Gc<'s, IdbIndex>> {
        for i in 0..this.indexes.len(cx) {
            let Some(ix) = Self::index_at(this, cx, i) else { continue };
            if IdbIndex::id(ix, cx) == id && !IdbIndex::is_marked_deleted(ix, cx) {
                return Some(ix);
            }
        }
        None
    }

    pub(crate) fn index_id(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, name: &str) -> Option<i64> {
        this.state.with(cx, |s| s.meta.indexes.iter().find(|(_, m)| m.name == name).map(|(id, _)| *id))
    }

    /// Переименование индекса (Blink `IDBObjectStore::RenameIndex`).
    pub(crate) fn rename_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: i64, name: &str) -> Fallible<()> {
        let tx = Self::transaction_of(this, cx);
        let store = Self::id(this, cx);
        host().rename_index(IdbTransaction::id(tx, cx), store, index, name).map_err(untra_js::Error::from)?;
        Self::update_meta(this, cx, |m| {
            if let Some((_, ix)) = m.indexes.iter_mut().find(|(i, _)| *i == index) {
                ix.name = name.to_owned();
            }
        });
        Ok(())
    }
}

impl IDBObjectStoreMethods<Dom> for IdbObjectStore {
    fn name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.meta.name.clone())
    }

    /// Blink `IDBObjectStore::setName` (idb_object_store.cc).
    fn set_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Fallible<()> {
        let tx = Self::transaction_of(this, cx);
        if !IdbTransaction::is_version_change(tx, cx) {
            return Err(err("InvalidStateError", NOT_VERSION_CHANGE));
        }
        if Self::is_deleted(this, cx) {
            return Err(err("InvalidStateError", OBJECT_STORE_DELETED));
        }
        IdbTransaction::check_active(tx, cx)?;
        if this.state.with(cx, |s| s.meta.name == name) {
            return Ok(());
        }
        let db = tx.parent(cx);
        if IdbDatabase::store_id(db, cx, &name).is_some() {
            return Err(err("ConstraintError", OBJECT_STORE_NAME_TAKEN));
        }
        if !IdbDatabase::is_open(db, cx) {
            return Err(err("InvalidStateError", DATABASE_CLOSED));
        }
        let id = Self::id(this, cx);
        host().rename_store(IdbTransaction::id(tx, cx), id, &name).map_err(untra_js::Error::from)?;
        Self::update_meta(this, cx, |m| m.name = name.clone());
        IdbTransaction::store_renamed(tx, cx);
        Ok(())
    }

    fn key_path<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        this.state.with(cx, |s| s.key_path_dirty = false);
        let p = Self::key_path_of(this, cx);
        key_path_value(cx, &p)
    }

    fn is_key_path_dirty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.key_path_dirty)
    }

    fn index_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DomStringList> {
        let names = Self::sorted_index_names(this, cx);
        DomStringList::new(cx, names)
    }

    fn transaction<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, IdbTransaction> {
        Self::transaction_of(this, cx)
    }

    fn auto_increment<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        Self::auto_increment_of(this, cx)
    }

    fn put<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: JsValue<'s>, key: Option<JsValue<'s>>) -> Fallible<Gc<'s, IdbRequest>> {
        let key = Self::key_param(cx, key)?;
        Self::do_put(this, cx, PutMode::Put, ReqSource::Store(this), value, key)
    }

    fn add<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: JsValue<'s>, key: Option<JsValue<'s>>) -> Fallible<Gc<'s, IdbRequest>> {
        let key = Self::key_param(cx, key)?;
        Self::do_put(this, cx, PutMode::Add, ReqSource::Store(this), value, key)
    }

    /// Blink `IDBObjectStore::Delete`.
    fn delete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: JsValue<'s>) -> Fallible<Gc<'s, IdbRequest>> {
        let tx = Self::check(this, cx, true)?;
        let Some(range) = range_from_value(cx, key)? else {
            return Err(err("DataError", NO_KEY_OR_KEY_RANGE));
        };
        Self::check_open(tx, cx)?;
        let store = Self::id(this, cx);
        let r = IdbTransaction::new_request(tx, cx, ReqSource::Store(this));
        IdbTransaction::issue(tx, cx, r, Op::Delete { store, range });
        Ok(r)
    }

    fn clear<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, IdbRequest>> {
        let tx = Self::check(this, cx, true)?;
        Self::check_open(tx, cx)?;
        let store = Self::id(this, cx);
        let r = IdbTransaction::new_request(tx, cx, ReqSource::Store(this));
        IdbTransaction::issue(tx, cx, r, Op::Clear { store });
        Ok(r)
    }

    fn get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: JsValue<'s>) -> Fallible<Gc<'s, IdbRequest>> {
        Self::issuer(this, cx)?.get(cx, key, What::Values)
    }

    fn get_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: JsValue<'s>) -> Fallible<Gc<'s, IdbRequest>> {
        Self::issuer(this, cx)?.get(cx, key, What::Keys)
    }

    fn get_all<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        query: JsValue<'s>,
        count: Option<u32>,
    ) -> Fallible<Gc<'s, IdbRequest>> {
        let args = get_all_args(cx, query, count)?;
        Self::issuer(this, cx)?.get_all(cx, args, What::Values)
    }

    fn get_all_keys<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        query: JsValue<'s>,
        count: Option<u32>,
    ) -> Fallible<Gc<'s, IdbRequest>> {
        let args = get_all_args(cx, query, count)?;
        Self::issuer(this, cx)?.get_all(cx, args, What::Keys)
    }

    fn get_all_records<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: IDBGetAllOptions<'s>) -> Fallible<Gc<'s, IdbRequest>> {
        Self::issuer(this, cx)?.get_all(cx, get_all_dict(options), What::Records)
    }

    fn count<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: JsValue<'s>) -> Fallible<Gc<'s, IdbRequest>> {
        Self::issuer(this, cx)?.count(cx, key)
    }

    fn open_cursor<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        range: JsValue<'s>,
        direction: IDBCursorDirection,
    ) -> Fallible<Gc<'s, IdbRequest>> {
        Self::issuer(this, cx)?.open_cursor(cx, range, direction, false)
    }

    fn open_key_cursor<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        range: JsValue<'s>,
        direction: IDBCursorDirection,
    ) -> Fallible<Gc<'s, IdbRequest>> {
        Self::issuer(this, cx)?.open_cursor(cx, range, direction, true)
    }

    /// Blink `IDBObjectStore::index`.
    fn index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Fallible<Gc<'s, IdbIndex>> {
        if Self::is_deleted(this, cx) {
            return Err(err("InvalidStateError", OBJECT_STORE_DELETED));
        }
        if IdbTransaction::is_finishing(Self::transaction_of(this, cx), cx) {
            return Err(err("InvalidStateError", TRANSACTION_FINISHED));
        }
        let Some(id) = Self::index_id(this, cx, &name) else {
            return Err(err("NotFoundError", NO_SUCH_INDEX));
        };
        if let Some(ix) = Self::index_object(this, cx, id) {
            return Ok(ix);
        }
        let meta = this.state.with(cx, |s| s.meta.indexes.iter().find(|(i, _)| *i == id).map(|(_, m)| m.clone()));
        let meta = meta.expect("индекс есть");
        let ix = IdbIndex::new(cx, this, id, meta);
        this.indexes.push(cx, ix);
        Ok(ix)
    }

    /// Blink `IDBObjectStore::createIndex`: индекс наполняется записями хранилища.
    fn create_index<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: String,
        key_path: SequenceStringOrString,
        options: IDBIndexParameters,
    ) -> Fallible<Gc<'s, IdbIndex>> {
        let tx = Self::transaction_of(this, cx);
        if !IdbTransaction::is_version_change(tx, cx) {
            return Err(err("InvalidStateError", NOT_VERSION_CHANGE));
        }
        if Self::is_deleted(this, cx) {
            return Err(err("InvalidStateError", OBJECT_STORE_DELETED));
        }
        IdbTransaction::check_active(tx, cx)?;
        if Self::index_id(this, cx, &name).is_some() {
            return Err(err("ConstraintError", INDEX_NAME_TAKEN));
        }
        let key_path = key_path_of(Some(key_path)).unwrap_or(KeyPath::None);
        if !key_path.is_valid() {
            return Err(err("SyntaxError", "The keyPath argument contains an invalid key path."));
        }
        if matches!(key_path, KeyPath::Array(_)) && options.multi_entry {
            return Err(err("InvalidAccessError", "The keyPath argument was an array and the multiEntry option is true."));
        }
        Self::check_open(tx, cx)?;
        let meta = IndexMeta { name, key_path, unique: options.unique, multi_entry: options.multi_entry };
        let store = Self::id(this, cx);
        let id = host().create_index(IdbTransaction::id(tx, cx), store, meta.clone()).map_err(untra_js::Error::from)?;
        Self::update_meta(this, cx, |m| m.indexes.push((id, meta.clone())));
        let ix = IdbIndex::new(cx, this, id, meta);
        this.indexes.push(cx, ix);
        IdbTransaction::populate_index(tx, cx, store, id);
        Ok(ix)
    }

    /// Blink `IDBObjectStore::deleteIndex`.
    fn delete_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Fallible<()> {
        let tx = Self::transaction_of(this, cx);
        if !IdbTransaction::is_version_change(tx, cx) {
            return Err(err("InvalidStateError", NOT_VERSION_CHANGE));
        }
        if Self::is_deleted(this, cx) {
            return Err(err("InvalidStateError", OBJECT_STORE_DELETED));
        }
        IdbTransaction::check_active(tx, cx)?;
        let Some(id) = Self::index_id(this, cx, &name) else {
            return Err(err("NotFoundError", NO_SUCH_INDEX));
        };
        Self::check_open(tx, cx)?;
        let store = Self::id(this, cx);
        host().delete_index(IdbTransaction::id(tx, cx), store, id).map_err(untra_js::Error::from)?;
        Self::update_meta(this, cx, |m| m.indexes.retain(|(i, _)| *i != id));
        if let Some(ix) = Self::index_object(this, cx, id) {
            IdbIndex::mark_deleted(ix, cx);
        }
        Ok(())
    }
}

/// Значение пути ключа для JS (Blink `IDBKeyPath` → `ScriptValue`): `null`, строка или массив.
pub(crate) fn key_path_value<'s>(cx: &mut Scope<'s, '_>, p: &KeyPath) -> JsValue<'s> {
    match p {
        KeyPath::None => JsValue::null(cx),
        KeyPath::String(s) => JsValue::string(cx, s),
        KeyPath::Array(v) => {
            let items: Vec<JsValue<'s>> = v.iter().map(|s| JsValue::string(cx, s)).collect();
            untra_js::JsObject::array(cx, &items).into()
        }
    }
}
