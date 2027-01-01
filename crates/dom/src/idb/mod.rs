// Copyright 2013 The Chromium Authors (Blink `modules/indexeddb`; BSD-3-Clause, см. LICENSE
// Chromium). Перенос на Rust — Untra (ADR 010 п. 5).
//! IndexedDB страницы (Blink `modules/indexeddb`): фабрика, запросы, соединения, транзакции и
//! хранилища объектов над брокером `untra_web::idb::IdbHost` (ADR 073). Сообщения брокера
//! приходят каналом цикла событий и разбираются по одному на задачу (как задачи
//! `kDatabaseAccess` Blink).

mod cursor;
mod database;
mod factory;
mod index;
mod key_range;
mod object_store;
mod request;
mod transaction;
mod value;

use std::cell::RefCell;
use std::sync::Arc;

use untra_js::{Gc, Member, Scope};
use untra_web::idb::{ClientId, IdbHost, MemoryIdbBackend};

pub use cursor::IdbCursor;
pub use database::IdbDatabase;
pub use factory::IdbFactory;
pub use index::IdbIndex;
pub use key_range::{IdbKeyRange, IdbRecord};
pub use object_store::IdbObjectStore;
pub use request::IdbRequest;
pub use transaction::IdbTransaction;

use crate::Window;
use crate::exception::DomException;

thread_local! {
    /// Брокер баз потока (страница и её кадры; воркер получает узел создателя).
    static HOST: RefCell<Option<IdbHost>> = const { RefCell::new(None) };
    /// Клиенты фабрик потока: при его завершении (воркер) отключаются.
    static CLIENTS: Clients = const { Clients(RefCell::new(Vec::new())) };
}

/// Клиенты брокера, заведённые фабриками потока. Конец потока — конец контекста: соединения
/// закрываются, транзакции прерываются сразу (Blink `IDBDatabase::ContextDestroyed`,
/// idb_database.cc:672).
struct Clients(RefCell<Vec<(IdbHost, ClientId)>>);

impl Drop for Clients {
    fn drop(&mut self) {
        for (host, client) in self.0.take() {
            host.disconnect_client(client);
        }
    }
}

/// Новый клиент брокера потока (будит `notify`).
pub(crate) fn connect(notify: Arc<dyn Fn() + Send + Sync>) -> ClientId {
    let h = host();
    let client = h.connect_client(Some(notify));
    // Поток уже завершается — отключать некому: клиент уйдёт вместе с брокером.
    let _ = CLIENTS.try_with(|c| c.0.borrow_mut().push((h, client)));
    client
}

/// Узел страницы: `None` — свой в памяти.
pub(crate) fn set_host(host: Option<IdbHost>) {
    let h = host.unwrap_or_else(|| IdbHost::new(Arc::new(MemoryIdbBackend::new())));
    HOST.with(|c| *c.borrow_mut() = Some(h));
}

pub(crate) fn host() -> IdbHost {
    HOST.with(|c| c.borrow_mut().get_or_insert_with(|| IdbHost::new(Arc::new(MemoryIdbBackend::new()))).clone())
}

/// `indexedDB` окна (один объект на окно).
pub(crate) fn factory<'s>(cx: &mut Scope<'s, '_>, slot: &Member<IdbFactory>, window: Gc<'s, Window>) -> Gc<'s, IdbFactory> {
    if let Some(f) = slot.get(cx) {
        return f;
    }
    let origin = window.origin_text(cx);
    factory_for(cx, slot, origin)
}

/// `indexedDB` глобального объекта с происхождением `origin` (непрозрачное — `SecurityError`
/// у операций, Blink `IDBFactory::AllowIndexedDB`).
pub(crate) fn factory_for<'s>(cx: &mut Scope<'s, '_>, slot: &Member<IdbFactory>, origin: String) -> Gc<'s, IdbFactory> {
    if let Some(f) = slot.get(cx) {
        return f;
    }
    let f = IdbFactory::new(cx, (origin != "null").then_some(origin));
    slot.set(cx, Some(f));
    f
}

/// `DOMException` с именем и текстом.
pub(crate) fn dom_error<'s>(cx: &mut Scope<'s, '_>, e: &untra_web::idb::DomError) -> Gc<'s, DomException> {
    DomException::new(cx, e.name.into(), e.message.clone(), None)
}

pub(crate) fn err(name: &'static str, message: &str) -> untra_js::Error {
    untra_js::Error::Dom { name, message: message.into() }
}

// Тексты Blink `IDBDatabase::k…ErrorMessage` (idb_database.cc:101-134).
pub(crate) const OBJECT_STORE_DELETED: &str = "The object store has been deleted.";
pub(crate) const NO_SUCH_OBJECT_STORE: &str = "The specified object store was not found.";
pub(crate) const NOT_VERSION_CHANGE: &str = "The database is not running a version change transaction.";
pub(crate) const OBJECT_STORE_NAME_TAKEN: &str = "An object store with the specified name already exists.";
pub(crate) const TRANSACTION_INACTIVE: &str = "The transaction is not active.";
pub(crate) const TRANSACTION_FINISHED: &str = "The transaction has finished.";
pub(crate) const DATABASE_CLOSED: &str = "The database connection is closed.";
pub(crate) const INDEX_DELETED: &str = "The index or its object store has been deleted.";
pub(crate) const INDEX_NAME_TAKEN: &str = "An index with the specified name already exists.";
pub(crate) const IS_KEY_CURSOR: &str = "The cursor is a key cursor.";
pub(crate) const NO_KEY_OR_KEY_RANGE: &str = "No key or key range specified.";
pub(crate) const NO_SUCH_INDEX: &str = "The specified index was not found.";
pub(crate) const NO_VALUE: &str = "The cursor is being iterated or has iterated past its end.";
pub(crate) const SOURCE_DELETED: &str = "The cursor's source or effective object store has been deleted.";
pub(crate) const TRANSACTION_READ_ONLY: &str = "The transaction is read-only.";
