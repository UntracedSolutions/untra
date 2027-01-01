// Copyright 2013 The Chromium Authors (Blink `idb_database.cc`; BSD-3-Clause).
// Перенос на Rust — Untra (ADR 010 п. 5).
//! `IDBDatabase`: соединение, метаданные, `transaction()`, схема в `versionchange`, `close()`.

use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EventTargetMethods, IDBDatabaseMethods,
    IDBObjectStoreParameters, IDBTransactionMode, IDBTransactionOptions, SequenceStringOrString,
};
use untra_js::{Fallible, Gc, GcCell, JsObject, MemberVec, Member, Scope, Trace, Wrappable, WrapperSlot};
use untra_web::idb::{ConnId, DbMeta, Durability, KeyPath, Mode};

use super::{
    DATABASE_CLOSED, IdbFactory, IdbObjectStore, IdbTransaction, NO_SUCH_OBJECT_STORE, NOT_VERSION_CHANGE,
    OBJECT_STORE_NAME_TAKEN, err, host,
};
use crate::events::{self, Target};
use crate::{Dom, DomStringList, Event};

pub(crate) struct DbState {
    pub conn: ConnId,
    pub meta: DbMeta,
    /// `close()` вызван (Blink `close_pending_`).
    pub close_pending: bool,
    /// Незавершённые транзакции соединения (Blink `transactions_`).
    pub live_tx: usize,
    /// Соединение не закрыто (Blink `IsConnectionOpen`): после `close()` закрывается, когда
    /// кончилась последняя транзакция (`CloseConnection`).
    pub open: bool,
}

#[derive(Trace)]
pub struct IdbDatabase {
    wrapper: WrapperSlot,
    pub(crate) listeners: crate::events::Listeners,
    pub(crate) factory: Member<IdbFactory>,
    /// Идущая транзакция `versionchange` (Blink `version_change_transaction_`).
    pub(crate) version_change: Member<IdbTransaction>,
    #[no_trace]
    pub(crate) state: GcCell<DbState>,
}

impl Wrappable for IdbDatabase {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "IDBDatabase"
    }
}

impl IdbDatabase {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, factory: Gc<'s, IdbFactory>, conn: ConnId, meta: DbMeta) -> Gc<'s, Self> {
        let db = Gc::new(
            cx,
            IdbDatabase {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                factory: Member::empty(),
                version_change: Member::empty(),
                state: GcCell::new(DbState { conn, meta, close_pending: false, live_tx: 0, open: true }),
            },
        );
        db.factory.set(cx, Some(factory));
        db
    }

    pub(crate) fn conn(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> ConnId {
        this.state.with(cx, |s| s.conn)
    }

    pub(crate) fn store_id(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, name: &str) -> Option<i64> {
        this.state.with(cx, |s| s.meta.stores.iter().find(|m| m.name == name).map(|m| m.id))
    }

    /// Blink `objectStoreNames`: имена по порядку кодовых единиц.
    pub(crate) fn store_names(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> Vec<String> {
        let mut v: Vec<String> = this.state.with(cx, |s| s.meta.stores.iter().map(|m| m.name.clone()).collect());
        v.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        v
    }

    /// Blink `IsConnectionOpen` (idb_database.cc:705).
    pub(crate) fn is_open(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> bool {
        this.state.with(cx, |s| s.open)
    }

    /// Blink `IDBDatabase::close` (idb_database.cc:550) без проверок: соединение закрывается
    /// сразу, если транзакций нет, иначе — по концу последней; у брокера — после своих транзакций.
    pub(crate) fn close_connection(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        let (conn, was) = this.state.with(cx, |s| {
            let was = std::mem::replace(&mut s.close_pending, true);
            if s.live_tx == 0 {
                s.open = false;
            }
            (s.conn, was)
        });
        if !was {
            host().close(conn);
        }
    }

    /// Blink `IDBDatabase::TransactionCreated`.
    pub(crate) fn transaction_created(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        this.state.with(cx, |s| s.live_tx += 1);
    }

    /// Blink `IDBDatabase::TransactionFinished` (idb_database.cc:270): закрытие, отложенное
    /// `close()`, — по концу последней транзакции.
    pub(crate) fn transaction_finished(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        this.state.with(cx, |s| {
            s.live_tx = s.live_tx.saturating_sub(1);
            if s.close_pending && s.live_tx == 0 {
                s.open = false;
            }
        });
    }

    /// Событие `versionchange` (Blink `IDBDatabase::OnVersionChange`): у закрывающегося
    /// соединения — без события.
    pub(crate) fn on_version_change<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, old: u64, new: Option<u64>) {
        if this.state.with(cx, |s| s.close_pending) {
            return;
        }
        let e = Event::idb_version(cx, "versionchange", old, new);
        events::dispatch(cx, Target::IdbDb(this), e, None);
    }
}

impl IDBDatabaseMethods<Dom> for IdbDatabase {
    fn name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.meta.name.clone())
    }

    fn version<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u64 {
        this.state.with(cx, |s| s.meta.version)
    }

    fn object_store_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DomStringList> {
        let names = Self::store_names(this, cx);
        DomStringList::new(cx, names)
    }

    /// Blink `IDBDatabase::transaction` (idb_database.cc:420-525).
    fn transaction<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        store_names: SequenceStringOrString,
        mode: IDBTransactionMode,
        options: IDBTransactionOptions,
    ) -> Fallible<Gc<'s, IdbTransaction>> {
        let mut scope: Vec<String> = match store_names {
            SequenceStringOrString::String(s) => vec![s],
            SequenceStringOrString::SequenceString(v) => v,
        };
        scope.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        scope.dedup();
        if this.version_change.get(cx).is_some() {
            return Err(err("InvalidStateError", "A version change transaction is running."));
        }
        if this.state.with(cx, |s| s.close_pending) {
            return Err(err("InvalidStateError", "The database connection is closing."));
        }
        if !Self::is_open(this, cx) {
            return Err(err("InvalidStateError", DATABASE_CLOSED));
        }
        if scope.is_empty() {
            return Err(err("InvalidAccessError", "The storeNames parameter was empty."));
        }
        let mut ids = Vec::with_capacity(scope.len());
        for name in &scope {
            match Self::store_id(this, cx, name) {
                Some(id) => ids.push(id),
                None => return Err(err("NotFoundError", "One of the specified object stores was not found.")),
            }
        }
        let mode = match mode {
            IDBTransactionMode::Readonly => Mode::ReadOnly,
            IDBTransactionMode::Readwrite => Mode::ReadWrite,
            IDBTransactionMode::Versionchange => {
                return Err(untra_js::Error::Type(
                    "The mode provided ('versionchange') is not one of 'readonly' or 'readwrite'.".into(),
                ));
            }
        };
        let durability = match options.durability {
            untra_bindings::IDBTransactionDurability::Strict => Durability::Strict,
            untra_bindings::IDBTransactionDurability::Relaxed => Durability::Relaxed,
            untra_bindings::IDBTransactionDurability::Default => Durability::Default,
        };
        if let Some(f) = this.factory.get(cx) {
            super::IdbFactory::end_interrupted(f, cx);
        }
        let conn = Self::conn(this, cx);
        let id = host().transaction(conn, ids, mode, durability).map_err(untra_js::Error::from)?;
        Ok(IdbTransaction::new_normal(cx, this, id, scope, mode, durability))
    }

    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        Self::close_connection(this, cx);
    }

    /// Blink `IDBDatabase::createObjectStore` (idb_database.cc:346-410).
    fn create_object_store<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: String,
        options: IDBObjectStoreParameters,
    ) -> Fallible<Gc<'s, IdbObjectStore>> {
        let Some(tx) = this.version_change.get(cx) else {
            return Err(err("InvalidStateError", NOT_VERSION_CHANGE));
        };
        IdbTransaction::check_active(tx, cx)?;
        let (key_path, auto_increment) = (key_path_of(options.key_path), options.auto_increment);
        if let Some(p) = &key_path
            && !p.is_valid()
        {
            return Err(err("SyntaxError", "The keyPath option is not a valid key path."));
        }
        if Self::store_id(this, cx, &name).is_some() {
            return Err(err("ConstraintError", OBJECT_STORE_NAME_TAKEN));
        }
        let key_path = key_path.unwrap_or(KeyPath::None);
        if auto_increment && (matches!(&key_path, KeyPath::String(s) if s.is_empty()) || matches!(key_path, KeyPath::Array(_))) {
            return Err(err(
                "InvalidAccessError",
                "The autoIncrement option was set but the keyPath option was empty or an array.",
            ));
        }
        if !Self::is_open(this, cx) {
            return Err(err("InvalidStateError", DATABASE_CLOSED));
        }
        let tx_id = IdbTransaction::id(tx, cx);
        let id = host().create_store(tx_id, &name, key_path.clone(), auto_increment).map_err(untra_js::Error::from)?;
        this.state.with(cx, |s| {
            s.meta.stores.push(untra_web::idb::StoreMeta { id, name: name.clone(), key_path, auto_increment, indexes: Vec::new() })
        });
        Ok(IdbTransaction::object_store_for(tx, cx, id))
    }

    /// Blink `IDBDatabase::deleteObjectStore`.
    fn delete_object_store<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Fallible<()> {
        let Some(tx) = this.version_change.get(cx) else {
            return Err(err("InvalidStateError", NOT_VERSION_CHANGE));
        };
        IdbTransaction::check_active(tx, cx)?;
        let Some(id) = Self::store_id(this, cx, &name) else {
            return Err(err("NotFoundError", NO_SUCH_OBJECT_STORE));
        };
        if !Self::is_open(this, cx) {
            return Err(err("InvalidStateError", DATABASE_CLOSED));
        }
        let tx_id = IdbTransaction::id(tx, cx);
        host().delete_store(tx_id, id).map_err(untra_js::Error::from)?;
        this.state.with(cx, |s| s.meta.stores.retain(|m| m.id != id));
        IdbTransaction::store_deleted(tx, cx, id);
        Ok(())
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

/// `keyPath` словаря: `null` — нет пути.
pub(crate) fn key_path_of(p: Option<SequenceStringOrString>) -> Option<KeyPath> {
    p.map(|p| match p {
        SequenceStringOrString::String(s) => KeyPath::String(s),
        SequenceStringOrString::SequenceString(v) => KeyPath::Array(v),
    })
}

impl EventTargetMethods<Dom> for IdbDatabase {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::IdbDb(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::IdbDb(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::IdbDb(this), event)
    }
}
