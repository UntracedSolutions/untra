// Copyright 2013 The Chromium Authors (Blink `idb_factory.cc`, `idb_open_db_request.cc`;
// BSD-3-Clause). Перенос на Rust — Untra (ADR 010 п. 5).
//! `IDBFactory` (`indexedDB`): `open`, `deleteDatabase`, `databases`; клиент брокера и разбор
//! его сообщений (по одному на задачу).

use std::collections::VecDeque;
use std::sync::Arc;

use untra_bindings::IDBFactoryMethods;
use untra_js::event_loop::{TaskSource, channel, post_task};
use untra_js::{
    Fallible, Gc, GcCell, JsObject, JsPromise, JsValue, MemberVec, Root, Scope, Trace, TracedPromise, Wrappable,
    WrapperSlot,
};
use untra_web::idb::{ClientId, Message};

use super::{IdbDatabase, IdbRequest, IdbTransaction, dom_error, err, host};
use crate::Dom;
use crate::events::Event;
use crate::exception::DomException;

/// Ожидающий `databases()`.
#[derive(Trace)]
pub(crate) struct DbsReq {
    promise: TracedPromise,
    #[no_trace]
    id: u64,
}

impl Wrappable for DbsReq {
    fn wrapper_slot(&self) -> &WrapperSlot {
        unreachable!("внутренний объект без обёртки")
    }
    fn interface_name(&self) -> &'static str {
        "Object"
    }
}

pub(crate) struct FactoryState {
    /// Происхождение (`None` — непрозрачное: доступ запрещён).
    origin: Option<String>,
    client: ClientId,
    next: u64,
    queue: VecDeque<Message>,
    /// Задача разбора уже поставлена.
    scheduled: bool,
}

#[derive(Trace)]
pub struct IdbFactory {
    wrapper: WrapperSlot,
    /// Запросы открытия и удаления в работе.
    requests: MemberVec<IdbRequest>,
    /// Соединения клиента.
    dbs: MemberVec<IdbDatabase>,
    /// Транзакции в работе.
    txs: MemberVec<IdbTransaction>,
    databases: MemberVec<DbsReq>,
    #[no_trace]
    state: GcCell<FactoryState>,
}

impl Wrappable for IdbFactory {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "IDBFactory"
    }
}

const DENIED: &str = "access to the Indexed Database API is denied in this context.";

impl IdbFactory {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, origin: Option<String>) -> Gc<'s, Self> {
        let f = Gc::new(
            cx,
            IdbFactory {
                wrapper: WrapperSlot::new(),
                requests: MemberVec::new(),
                dbs: MemberVec::new(),
                txs: MemberVec::new(),
                databases: MemberVec::new(),
                state: GcCell::new(FactoryState { origin, client: 0, next: 1, queue: VecDeque::new(), scheduled: false }),
            },
        );
        let root = Root::new(f);
        let sender = channel(cx, TaskSource::Networking, move |cx, ()| {
            let f = root.get(cx);
            Self::arrived(f, cx);
            Ok(())
        });
        let client = super::connect(Arc::new(move || sender.send(())));
        f.state.with(cx, |s| s.client = client);
        f
    }

    fn origin(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> Fallible<(ClientId, String)> {
        this.state.with(cx, |s| s.origin.clone().map(|o| (s.client, o))).ok_or_else(|| err("SecurityError", DENIED))
    }

    pub(crate) fn next_id(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> u64 {
        this.state.with(cx, |s| {
            let id = s.next;
            s.next += 1;
            id
        })
    }

    pub(crate) fn track_tx<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, t: Gc<'s, IdbTransaction>) {
        this.txs.push(cx, t);
    }

    /// Транзакции прерванных входов заканчивают активность и не держат очередь базы
    /// ([`IdbTransaction::st`]).
    pub(crate) fn end_interrupted(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        for i in 0..this.txs.len(cx) {
            if let Some(t) = this.txs.get(cx, i) {
                IdbTransaction::st(t, cx);
            }
        }
    }

    pub(crate) fn untrack_tx<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, t: Gc<'s, IdbTransaction>) {
        if let Some(i) = (0..this.txs.len(cx)).find(|&i| this.txs.get(cx, i).is_some_and(|x| Gc::ptr_eq(x, t))) {
            this.txs.remove(cx, i);
        }
    }

    fn find_tx<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, id: u64) -> Option<Gc<'s, IdbTransaction>> {
        (0..this.txs.len(cx)).filter_map(|i| this.txs.get(cx, i)).collect::<Vec<_>>().into_iter().find(|t| IdbTransaction::id(*t, cx) == id)
    }

    fn find_db<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, conn: u64) -> Option<Gc<'s, IdbDatabase>> {
        (0..this.dbs.len(cx)).filter_map(|i| this.dbs.get(cx, i)).collect::<Vec<_>>().into_iter().find(|d| IdbDatabase::conn(*d, cx) == conn)
    }

    /// Запрос открытия/удаления; `done` — снять из списка.
    fn find_request<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, id: u64, done: bool) -> Option<Gc<'s, IdbRequest>> {
        let i = (0..this.requests.len(cx)).find(|&i| this.requests.get(cx, i).is_some_and(|r| IdbRequest::id(r, cx) == id))?;
        let r = this.requests.get(cx, i);
        if done {
            this.requests.remove(cx, i);
        }
        r
    }

    /// Сообщения брокера в очередь; разбор — по одному на задачу.
    fn arrived(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        let client = this.state.with(cx, |s| s.client);
        let msgs = host().take_messages(client);
        this.state.with(cx, |s| s.queue.extend(msgs));
        Self::end_interrupted(this, cx);
        Self::schedule(this, cx);
    }

    fn schedule(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        let go = this.state.with(cx, |s| !s.scheduled && !s.queue.is_empty() && !std::mem::replace(&mut s.scheduled, true));
        if !go {
            return;
        }
        let root = Root::new(this);
        post_task(cx, TaskSource::Networking, move |cx| {
            let f = root.get(cx);
            let m = f.state.with(cx, |s| {
                s.scheduled = false;
                s.queue.pop_front()
            });
            if let Some(m) = m {
                Self::handle(f, cx, m);
            }
            Self::schedule(f, cx);
            Ok(())
        });
    }

    fn handle<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, m: Message) {
        match m {
            Message::VersionChange { conn, old, new } => {
                if let Some(db) = Self::find_db(this, cx, conn) {
                    IdbDatabase::on_version_change(db, cx, old, new);
                }
                host().version_change_handled(conn);
            }
            Message::Blocked { req, old, new } => {
                if let Some(r) = Self::find_request(this, cx, req, false) {
                    let e = Event::idb_version(cx, "blocked", old, new);
                    IdbRequest::dispatch(r, cx, e);
                }
            }
            Message::UpgradeNeeded { req, conn, tx, old, new, meta } => {
                let Some(r) = Self::find_request(this, cx, req, false) else {
                    host().abort(tx);
                    return;
                };
                // Blink `IDBOpenDBRequest::OnUpgradeNeeded`: метаданные до апгрейда — для отката.
                let mut old_meta = meta.clone();
                old_meta.version = old;
                let mut meta = meta;
                meta.version = new;
                let db = IdbDatabase::new(cx, this, conn, meta);
                this.dbs.push(cx, db);
                let t = IdbTransaction::new_version_change(cx, db, tx, r, old_meta);
                r.tx.set(cx, Some(t));
                let v: JsValue<'s> = untra_js::to_js(cx, db).into();
                IdbRequest::set_result(r, cx, Some(v));
                let e = Event::idb_version(cx, "upgradeneeded", old, Some(new));
                IdbRequest::dispatch_result(r, cx, e);
            }
            Message::Opened { req, conn, meta } => {
                let Some(r) = Self::find_request(this, cx, req, true) else {
                    host().close(conn);
                    return;
                };
                let db = match Self::find_db(this, cx, conn) {
                    Some(db) => db,
                    None => {
                        let db = IdbDatabase::new(cx, this, conn, meta);
                        this.dbs.push(cx, db);
                        db
                    }
                };
                // Blink `IDBOpenDBRequest::DispatchEventInternal`: соединение закрыто в апгрейде.
                if db.state.with(cx, |s| s.close_pending) {
                    let ex = DomException::new(cx, "AbortError".into(), "The connection was closed.".into(), None);
                    IdbRequest::set_error(r, cx, ex);
                    let e = crate::events::simple_event(cx, "error", true, true);
                    IdbRequest::dispatch_result(r, cx, e);
                    return;
                }
                let v: JsValue<'s> = untra_js::to_js(cx, db).into();
                IdbRequest::set_result(r, cx, Some(v));
                let e = crate::events::simple_event(cx, "success", false, false);
                IdbRequest::dispatch_result(r, cx, e);
            }
            Message::OpenFailed { req, error } => {
                if let Some(r) = Self::find_request(this, cx, req, true) {
                    r.tx.set(cx, None);
                    let ex = dom_error(cx, &error);
                    IdbRequest::set_error(r, cx, ex);
                    let e = crate::events::simple_event(cx, "error", true, true);
                    IdbRequest::dispatch_result(r, cx, e);
                }
            }
            Message::Deleted { req, old } => {
                if let Some(r) = Self::find_request(this, cx, req, true) {
                    IdbRequest::set_result(r, cx, None);
                    let e = Event::idb_version(cx, "success", old, None);
                    IdbRequest::dispatch(r, cx, e);
                }
            }
            Message::Databases { req, list } => {
                let Some(i) = (0..this.databases.len(cx)).find(|&i| this.databases.get(cx, i).is_some_and(|d| d.id == req)) else {
                    return;
                };
                let d = this.databases.get(cx, i).expect("найден");
                this.databases.remove(cx, i);
                let mut items = Vec::with_capacity(list.len());
                for (name, version) in list {
                    let o = JsObject::object(cx);
                    let n = JsValue::string(cx, &name);
                    let _ = o.create_data_property(cx, "name", n);
                    let v = JsValue::number(cx, version as f64);
                    let _ = o.create_data_property(cx, "version", v);
                    items.push(o.into());
                }
                let arr: JsValue<'s> = JsObject::array(cx, &items).into();
                if let Some(p) = d.promise.get(cx) {
                    let _ = p.resolve(cx, arr);
                }
            }
            Message::Result { tx, req, result } => {
                if let Some(t) = Self::find_tx(this, cx, tx) {
                    IdbTransaction::on_result(t, cx, req, result);
                }
            }
            Message::Complete { tx } => {
                if let Some(t) = Self::find_tx(this, cx, tx) {
                    IdbTransaction::on_complete(t, cx);
                }
            }
            Message::Abort { tx, error } => {
                if let Some(t) = Self::find_tx(this, cx, tx) {
                    let ex = error.map(|e| dom_error(cx, &e));
                    IdbTransaction::on_abort(t, cx, ex);
                }
            }
        }
    }

    fn new_request<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, IdbRequest> {
        Self::end_interrupted(this, cx);
        let id = Self::next_id(this, cx);
        let r = IdbRequest::new(cx, id, true);
        this.requests.push(cx, r);
        r
    }
}

impl IDBFactoryMethods<Dom> for IdbFactory {
    /// Blink `IDBFactory::open` и `OpenInternal` (idb_factory.cc:256-330).
    fn open<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, version: Option<u64>) -> Fallible<Gc<'s, IdbRequest>> {
        if version == Some(0) {
            return Err(untra_js::Error::Type("The version provided must not be 0.".into()));
        }
        let (client, origin) = Self::origin(this, cx)?;
        let r = Self::new_request(this, cx);
        host().open(client, &origin, &name, version, IdbRequest::id(r, cx));
        Ok(r)
    }

    /// Blink `IDBFactory::deleteDatabase`.
    fn delete_database<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Fallible<Gc<'s, IdbRequest>> {
        let (client, origin) = Self::origin(this, cx)?;
        let r = Self::new_request(this, cx);
        host().delete_database(client, &origin, &name, IdbRequest::id(r, cx));
        Ok(r)
    }

    /// Blink `IDBFactory::GetDatabaseInfo`: непрозрачное происхождение — отклонённый промис.
    fn databases<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        let (client, origin) = Self::origin(this, cx)?;
        let p = JsPromise::new(cx).ok_or_else(|| untra_js::Error::Type("promise".into()))?;
        let id = Self::next_id(this, cx);
        let d = Gc::new(cx, DbsReq { promise: TracedPromise::empty(), id });
        d.promise.set(cx, Some(p));
        this.databases.push(cx, d);
        host().databases(client, &origin, id);
        Ok(p)
    }

    /// Blink `IDBFactory::cmp` (idb_factory.cc:507): оба значения — допустимые ключи, иначе
    /// `DataError`; происхождение не проверяется.
    fn cmp<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, first: JsValue<'s>, second: JsValue<'s>) -> Fallible<i16> {
        let a = super::value::valid_key(cx, first)?;
        let b = super::value::valid_key(cx, second)?;
        Ok(match a.cmp(&b) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        })
    }
}
