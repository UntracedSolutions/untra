// Copyright 2013 The Chromium Authors (Blink `idb_cursor.cc`; BSD-3-Clause).
// Перенос на Rust — Untra (ADR 010 п. 5).
//! `IDBCursor` и `IDBCursorWithValue` (один тип; курсор значений — `key_only == false`).

use untra_bindings::{IDBCursorDirection, IDBCursorMethods, IDBCursorWithValueMethods, IDBIndexOrIDBObjectStore};
use untra_js::{Fallible, Gc, GcCell, JsValue, Member, Scope, Trace, Wrappable, WrapperSlot};
use untra_web::idb::{CursorId, CursorPos, Direction, IdbKey, KeyRange, Op, Value};

use super::object_store::PutMode;
use super::request::ReqSource;
use super::value::{any_key, key_to_js, value_to_js};
use super::{
    DATABASE_CLOSED, IS_KEY_CURSOR, IdbIndex, IdbObjectStore, IdbRequest, IdbTransaction, NO_VALUE, SOURCE_DELETED, err,
};
use crate::Dom;

struct CursorState {
    id: CursorId,
    direction: Direction,
    key: Option<IdbKey>,
    primary_key: Option<IdbKey>,
    value: Option<Value>,
    /// Blink `got_value_`: курсор стоит на записи и не ждёт шага.
    got_value: bool,
    key_dirty: bool,
    primary_key_dirty: bool,
    value_dirty: bool,
}

#[derive(Trace)]
pub struct IdbCursor {
    wrapper: WrapperSlot,
    request: Member<IdbRequest>,
    tx: Member<IdbTransaction>,
    source_store: Member<IdbObjectStore>,
    source_index: Member<IdbIndex>,
    /// Курсор ключей (`IDBCursor`), иначе `IDBCursorWithValue`.
    #[no_trace]
    key_only: bool,
    #[no_trace]
    state: GcCell<CursorState>,
}

impl Wrappable for IdbCursor {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        if self.key_only { "IDBCursor" } else { "IDBCursorWithValue" }
    }
}

impl IdbCursor {
    /// Курсор запроса `openCursor`/`openKeyCursor` (источник и транзакция — запроса).
    pub(crate) fn new<'s>(
        cx: &mut Scope<'s, '_>,
        request: Gc<'s, IdbRequest>,
        id: CursorId,
        direction: Direction,
        key_only: bool,
    ) -> Gc<'s, Self> {
        let c = Gc::new(
            cx,
            IdbCursor {
                wrapper: WrapperSlot::new(),
                request: Member::empty(),
                tx: Member::empty(),
                source_store: Member::empty(),
                source_index: Member::empty(),
                key_only,
                state: GcCell::new(CursorState {
                    id,
                    direction,
                    key: None,
                    primary_key: None,
                    value: None,
                    got_value: false,
                    key_dirty: true,
                    primary_key_dirty: true,
                    value_dirty: true,
                }),
            },
        );
        c.request.set(cx, Some(request));
        let tx = request.tx.get(cx);
        c.tx.set(cx, tx);
        match IdbRequest::source(request, cx) {
            Some(ReqSource::Store(s)) => c.source_store.set(cx, Some(s)),
            Some(ReqSource::Index(i)) => c.source_index.set(cx, Some(i)),
            _ => {}
        }
        c
    }

    /// Blink `IDBCursor::SetValueReady`.
    pub(crate) fn set_value_ready(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, pos: CursorPos) {
        this.state.with(cx, |s| {
            s.id = pos.cursor;
            s.key = Some(pos.key);
            s.primary_key = Some(pos.primary_key);
            s.value = pos.value;
            s.got_value = true;
            s.key_dirty = true;
            s.primary_key_dirty = true;
            s.value_dirty = true;
        });
    }

    fn transaction_of<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, IdbTransaction> {
        this.tx.get(cx).expect("у курсора есть транзакция")
    }

    /// Blink `EffectiveObjectStore`.
    fn effective_store<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, IdbObjectStore> {
        match this.source_index.get(cx) {
            Some(i) => IdbIndex::store_of(i, cx),
            None => this.source_store.get(cx).expect("у курсора есть источник"),
        }
    }

    /// Blink `IDBCursor::IsDeleted`: удалён источник.
    fn is_deleted<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        match this.source_index.get(cx) {
            Some(i) => IdbIndex::is_deleted(i, cx),
            None => this.source_store.get(cx).is_some_and(|s| IdbObjectStore::is_deleted(s, cx)),
        }
    }

    /// Blink `IDBCursor::CheckForCommonExceptions` (idb_cursor.cc:692-729); `read_only` —
    /// текст ошибки записи в транзакции только для чтения.
    fn check_common<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, read_only: Option<&'static str>) -> Fallible<()> {
        let tx = Self::transaction_of(this, cx);
        IdbTransaction::check_active(tx, cx)?;
        if let Some(m) = read_only
            && IdbTransaction::is_read_only(tx, cx)
        {
            return Err(err("ReadOnlyError", m));
        }
        if Self::is_deleted(this, cx) {
            return Err(err("InvalidStateError", SOURCE_DELETED));
        }
        if !this.state.with(cx, |s| s.got_value) {
            return Err(err("InvalidStateError", NO_VALUE));
        }
        if read_only.is_some() && this.key_only {
            return Err(err("InvalidStateError", IS_KEY_CURSOR));
        }
        if this.request.get(cx).is_none() {
            return Err(err("InvalidStateError", DATABASE_CLOSED));
        }
        Ok(())
    }

    fn primary_key_of(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> IdbKey {
        this.state.with(cx, |s| s.primary_key.clone()).expect("курсор стоит на записи")
    }

    /// Шаг курсора тем же запросом (Blink `SetPendingCursor` и вызов брокера).
    fn step<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, op: impl FnOnce(CursorId) -> Op) {
        let r = this.request.get(cx).expect("у курсора есть запрос");
        IdbRequest::set_pending_cursor(r, cx);
        let id = this.state.with(cx, |s| {
            s.got_value = false;
            s.id
        });
        let tx = Self::transaction_of(this, cx);
        IdbTransaction::issue(tx, cx, r, op(id));
    }

    /// Blink `IDBCursor::Continue(key, primary_key)` (idb_cursor.cc:248-300): проверка позиции.
    fn continue_to<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: Option<IdbKey>, primary_key: Option<IdbKey>) -> Fallible<()> {
        if let Some(k) = &key {
            let (cur, cur_pk, dir) = this.state.with(cx, |s| (s.key.clone(), s.primary_key.clone(), s.direction));
            let cur = cur.expect("курсор стоит на записи");
            let cur_pk = cur_pk.expect("курсор стоит на записи");
            let forward = matches!(dir, Direction::Next | Direction::NextUnique);
            let ok = if forward {
                cur < *k || primary_key.as_ref().is_some_and(|p| cur == *k && cur_pk < *p)
            } else {
                *k < cur || primary_key.as_ref().is_some_and(|p| cur == *k && *p < cur_pk)
            };
            if !ok {
                let m = if forward {
                    "The parameter is less than or equal to this cursor's position."
                } else {
                    "The parameter is greater than or equal to this cursor's position."
                };
                return Err(err("DataError", m));
            }
        }
        Self::step(this, cx, |cursor| Op::Continue { cursor, key, primary_key });
        Ok(())
    }

    fn valid_or_data_error(k: Option<IdbKey>) -> Fallible<IdbKey> {
        k.ok_or_else(|| err("DataError", untra_web::idb::NOT_VALID_KEY))
    }
}

impl IDBCursorMethods<Dom> for IdbCursor {
    fn source<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> IDBIndexOrIDBObjectStore<'s, Dom> {
        match this.source_index.get(cx) {
            Some(i) => IDBIndexOrIDBObjectStore::IDBIndex(i),
            None => IDBIndexOrIDBObjectStore::IDBObjectStore(this.source_store.get(cx).expect("у курсора есть источник")),
        }
    }

    fn direction<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> IDBCursorDirection {
        match this.state.with(cx, |s| s.direction) {
            Direction::Next => IDBCursorDirection::Next,
            Direction::NextUnique => IDBCursorDirection::Nextunique,
            Direction::Prev => IDBCursorDirection::Prev,
            Direction::PrevUnique => IDBCursorDirection::Prevunique,
        }
    }

    fn key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        let k = this.state.with(cx, |s| {
            s.key_dirty = false;
            s.key.clone()
        });
        match k {
            Some(k) => key_to_js(cx, &k),
            None => JsValue::undefined(cx),
        }
    }

    fn is_key_dirty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.key_dirty)
    }

    fn primary_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        let k = this.state.with(cx, |s| {
            s.primary_key_dirty = false;
            s.primary_key.clone()
        });
        match k {
            Some(k) => key_to_js(cx, &k),
            None => JsValue::undefined(cx),
        }
    }

    fn is_primary_key_dirty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.primary_key_dirty)
    }

    fn request<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, IdbRequest> {
        this.request.get(cx).expect("у курсора есть запрос")
    }

    /// Blink `IDBCursor::advance`.
    fn advance<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, count: u32) -> Fallible<()> {
        if count == 0 {
            return Err(untra_js::Error::Type(
                "A count argument with value 0 (zero) was supplied, must be greater than 0.".into(),
            ));
        }
        Self::check_common(this, cx, None)?;
        Self::step(this, cx, |cursor| Op::Advance { cursor, count });
        Ok(())
    }

    /// Blink `IDBCursor::Continue(ScriptState*, ...)`.
    fn continue_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: JsValue<'s>) -> Fallible<()> {
        Self::check_common(this, cx, None)?;
        let key = if key.is_undefined() || key.is_null() { None } else { Some(Self::valid_or_data_error(any_key(cx, key)?)?) };
        Self::continue_to(this, cx, key, None)
    }

    /// Blink `IDBCursor::continuePrimaryKey` (idb_cursor.cc:181-246).
    fn continue_primary_key<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        key: JsValue<'s>,
        primary_key: JsValue<'s>,
    ) -> Fallible<()> {
        let tx = Self::transaction_of(this, cx);
        IdbTransaction::check_active(tx, cx)?;
        if Self::is_deleted(this, cx) {
            return Err(err("InvalidStateError", SOURCE_DELETED));
        }
        if this.source_index.get(cx).is_none() {
            return Err(err("InvalidAccessError", "The cursor's source is not an index."));
        }
        if !matches!(this.state.with(cx, |s| s.direction), Direction::Next | Direction::Prev) {
            return Err(err("InvalidAccessError", "The cursor's direction is not 'next' or 'prev'."));
        }
        Self::check_common(this, cx, None)?;
        let key = Self::valid_or_data_error(any_key(cx, key)?)?;
        let primary_key = Self::valid_or_data_error(any_key(cx, primary_key)?)?;
        Self::continue_to(this, cx, Some(key), Some(primary_key))
    }

    /// Blink `IDBCursor::update`: `DoPut` с ключом записи курсора.
    fn update<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: JsValue<'s>) -> Fallible<Gc<'s, IdbRequest>> {
        Self::check_common(this, cx, Some("The record may not be updated inside a read-only transaction."))?;
        let store = Self::effective_store(this, cx);
        let pk = Self::primary_key_of(this, cx);
        IdbObjectStore::do_put(store, cx, PutMode::CursorUpdate, ReqSource::Cursor(this), value, Some(Some(pk)))
    }

    /// Blink `IDBCursor::Delete`.
    fn delete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, IdbRequest>> {
        Self::check_common(this, cx, Some("The record may not be deleted inside a read-only transaction."))?;
        let store = Self::effective_store(this, cx);
        let id = IdbObjectStore::id(store, cx);
        let pk = Self::primary_key_of(this, cx);
        let tx = Self::transaction_of(this, cx);
        let r = IdbTransaction::new_request(tx, cx, ReqSource::Cursor(this));
        IdbTransaction::issue(tx, cx, r, Op::Delete { store: id, range: KeyRange::only(pk) });
        Ok(r)
    }
}

impl IDBCursorWithValueMethods<Dom> for IdbCursor {
    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        let v = this.state.with(cx, |s| {
            s.value_dirty = false;
            s.value.clone()
        });
        match v {
            Some(v) => value_to_js(cx, &v),
            None => JsValue::undefined(cx),
        }
    }

    fn is_value_dirty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.value_dirty)
    }
}
