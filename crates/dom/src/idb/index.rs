// Copyright 2013 The Chromium Authors (Blink `idb_index.cc`; BSD-3-Clause).
// Перенос на Rust — Untra (ADR 010 п. 5).
//! `IDBIndex`: метаданные индекса в транзакции и запросы по индексу.

use untra_bindings::{IDBCursorDirection, IDBGetAllOptions, IDBIndexMethods};
use untra_js::{Fallible, Gc, GcCell, JsValue, Member, Scope, Trace, Wrappable, WrapperSlot};
use untra_web::idb::{IndexMeta, Source, What};

use super::object_store::{Issuer, get_all_args, get_all_dict, key_path_value};
use super::request::ReqSource;
use super::{
    DATABASE_CLOSED, INDEX_DELETED, INDEX_NAME_TAKEN, IdbDatabase, IdbObjectStore, IdbRequest, IdbTransaction, NOT_VERSION_CHANGE,
     err,
};
use crate::Dom;

pub(crate) struct IndexState {
    pub id: i64,
    pub meta: IndexMeta,
    /// Blink `deleted_`: индекс удалён (`deleteIndex` или откат апгрейда).
    pub deleted: bool,
    pub key_path_dirty: bool,
}

#[derive(Trace)]
pub struct IdbIndex {
    wrapper: WrapperSlot,
    store: Member<IdbObjectStore>,
    #[no_trace]
    state: GcCell<IndexState>,
}

impl Wrappable for IdbIndex {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "IDBIndex"
    }
}

impl IdbIndex {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, store: Gc<'s, IdbObjectStore>, id: i64, meta: IndexMeta) -> Gc<'s, Self> {
        let ix = Gc::new(
            cx,
            IdbIndex {
                wrapper: WrapperSlot::new(),
                store: Member::empty(),
                state: GcCell::new(IndexState { id, meta, deleted: false, key_path_dirty: true }),
            },
        );
        ix.store.set(cx, Some(store));
        ix
    }

    pub(crate) fn id(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> i64 {
        this.state.with(cx, |s| s.id)
    }

    pub(crate) fn store_of<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, IdbObjectStore> {
        this.store.get(cx).expect("у индекса есть хранилище")
    }

    pub(crate) fn is_marked_deleted(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> bool {
        this.state.with(cx, |s| s.deleted)
    }

    /// Blink `IDBIndex::IsDeleted`: удалён индекс или его хранилище.
    pub(crate) fn is_deleted<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        let store = Self::store_of(this, cx);
        Self::is_marked_deleted(this, cx) || IdbObjectStore::is_deleted(store, cx)
    }

    pub(crate) fn mark_deleted(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        this.state.with(cx, |s| s.deleted = true);
    }

    /// Blink `IDBIndex::RevertMetadata`; `None` — индекс создан в откаченном апгрейде.
    pub(crate) fn revert(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, old: Option<IndexMeta>) {
        this.state.with(cx, |s| match old {
            Some(m) => {
                s.meta = m;
                s.deleted = false;
            }
            None => s.deleted = true,
        });
    }

    /// Blink: удалён → `InvalidStateError`, неактивна → `TransactionInactiveError`.
    fn issuer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Issuer<'s>> {
        if Self::is_deleted(this, cx) {
            return Err(err("InvalidStateError", INDEX_DELETED));
        }
        let store = Self::store_of(this, cx);
        let tx = IdbObjectStore::transaction_of(store, cx);
        IdbTransaction::check_active(tx, cx)?;
        let source = Source::Index(IdbObjectStore::id(store, cx), Self::id(this, cx));
        Ok(Issuer { tx, source, req: ReqSource::Index(this) })
    }
}

impl IDBIndexMethods<Dom> for IdbIndex {
    fn name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.meta.name.clone())
    }

    /// Blink `IDBIndex::setName`.
    fn set_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Fallible<()> {
        let store = Self::store_of(this, cx);
        let tx = IdbObjectStore::transaction_of(store, cx);
        if !IdbTransaction::is_version_change(tx, cx) {
            return Err(err("InvalidStateError", NOT_VERSION_CHANGE));
        }
        if Self::is_deleted(this, cx) {
            return Err(err("InvalidStateError", INDEX_DELETED));
        }
        IdbTransaction::check_active(tx, cx)?;
        if this.state.with(cx, |s| s.meta.name == name) {
            return Ok(());
        }
        if IdbObjectStore::index_id(store, cx, &name).is_some() {
            return Err(err("ConstraintError", INDEX_NAME_TAKEN));
        }
        if !IdbDatabase::is_open(tx.parent(cx), cx) {
            return Err(err("InvalidStateError", DATABASE_CLOSED));
        }
        let id = Self::id(this, cx);
        IdbObjectStore::rename_index(store, cx, id, &name)?;
        this.state.with(cx, |s| s.meta.name = name);
        Ok(())
    }

    fn object_store<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, IdbObjectStore> {
        Self::store_of(this, cx)
    }

    fn key_path<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        let p = this.state.with(cx, |s| {
            s.key_path_dirty = false;
            s.meta.key_path.clone()
        });
        key_path_value(cx, &p)
    }

    fn is_key_path_dirty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.key_path_dirty)
    }

    fn multi_entry<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.meta.multi_entry)
    }

    fn unique<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.meta.unique)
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
}
