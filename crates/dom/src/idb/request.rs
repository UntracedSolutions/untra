// Copyright 2013 The Chromium Authors (Blink `idb_request.cc`, `idb_open_db_request.cc`;
// BSD-3-Clause). Перенос на Rust — Untra (ADR 010 п. 5).
//! `IDBRequest` и `IDBOpenDBRequest` (один тип Rust): `readyState`, `result`/`error`
//! (`InvalidStateError` до конца), путь события запрос → транзакция → база, ответы брокера
//! и прерывание (Blink `IDBRequest::Abort`).

use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EventTargetMethods, IDBOpenDBRequestMethods,
    IDBCursorOrIDBIndexOrIDBObjectStore, IDBRequestMethods, IDBRequestReadyState,
};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Fallible, Gc, GcCell, JsObject, JsValue, Member, MemberVec, Root, Scope, Trace, TracedRef, Wrappable, WrapperSlot};
use untra_web::idb::{Direction, DomError, Response};

use super::value::{key_to_js, value_to_js};
use super::{IdbCursor, IdbIndex, IdbObjectStore, IdbRecord, IdbTransaction, dom_error, err};
use crate::events::{self, Target};
use crate::exception::DomException;
use crate::{Dom, Event};

/// Источник запроса (Blink `IDBRequest::Source`).
#[derive(Clone, Copy)]
pub(crate) enum ReqSource<'s> {
    Store(Gc<'s, IdbObjectStore>),
    Index(Gc<'s, IdbIndex>),
    Cursor(Gc<'s, IdbCursor>),
}

pub(crate) struct ReqState {
    /// Номер запроса клиента у брокера.
    pub id: u64,
    pub done: bool,
    /// Blink `result_dirty_`: `result` изменился после последнего чтения (`[CachedAttribute]`).
    pub result_dirty: bool,
    /// Blink `request_aborted_`: транзакция прервана до ответа.
    pub aborted: bool,
    /// Запрос открытия курсора (Blink `SetCursorDetails`): направление и «только ключи».
    pub cursor_details: Option<(Direction, bool)>,
}

#[derive(Trace)]
pub struct IdbRequest {
    wrapper: WrapperSlot,
    pub(crate) listeners: crate::events::Listeners,
    source_store: Member<IdbObjectStore>,
    source_index: Member<IdbIndex>,
    source_cursor: Member<IdbCursor>,
    pub(crate) tx: Member<IdbTransaction>,
    /// Курсор запроса (Blink `pending_cursor_` и курсор результата).
    cursor: Member<IdbCursor>,
    result: TracedRef,
    error: Member<DomException>,
    #[no_trace]
    pub(crate) state: GcCell<ReqState>,
    #[no_trace]
    open: bool,
}

impl Wrappable for IdbRequest {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        if self.open { "IDBOpenDBRequest" } else { "IDBRequest" }
    }
}

const ABORTED: &str = "The transaction was aborted, so the request cannot be fulfilled.";

impl IdbRequest {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, id: u64, open: bool) -> Gc<'s, Self> {
        Gc::new(
            cx,
            IdbRequest {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                source_store: Member::empty(),
                source_index: Member::empty(),
                source_cursor: Member::empty(),
                tx: Member::empty(),
                cursor: Member::empty(),
                result: TracedRef::empty(),
                error: Member::empty(),
                state: GcCell::new(ReqState { id, done: false, result_dirty: true, aborted: false, cursor_details: None }),
                open,
            },
        )
    }

    pub(crate) fn set_source<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, source: ReqSource<'s>) {
        match source {
            ReqSource::Store(s) => this.source_store.set(cx, Some(s)),
            ReqSource::Index(i) => this.source_index.set(cx, Some(i)),
            ReqSource::Cursor(c) => this.source_cursor.set(cx, Some(c)),
        }
    }

    pub(crate) fn source<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<ReqSource<'s>> {
        if let Some(s) = this.source_store.get(cx) {
            return Some(ReqSource::Store(s));
        }
        if let Some(i) = this.source_index.get(cx) {
            return Some(ReqSource::Index(i));
        }
        this.source_cursor.get(cx).map(ReqSource::Cursor)
    }

    pub(crate) fn id(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> u64 {
        this.state.with(cx, |s| s.id)
    }

    /// Родитель в пути события — транзакция запроса.
    pub(crate) fn parent<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, IdbTransaction>> {
        self.tx.get(cx)
    }

    pub(crate) fn set_cursor_details(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, direction: Direction, key_only: bool) {
        this.state.with(cx, |s| s.cursor_details = Some((direction, key_only)));
    }

    /// Успех: результат, `done`.
    pub(crate) fn set_result<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: Option<JsValue<'s>>) {
        this.result.set(cx, v);
        this.error.set(cx, None);
        this.state.with(cx, |s| {
            s.done = true;
            s.result_dirty = true;
        });
    }

    /// Ошибка: `result` — `undefined`, `error`, `done`.
    pub(crate) fn set_error<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, e: Gc<'s, DomException>) {
        this.result.set(cx, None);
        this.error.set(cx, Some(e));
        this.state.with(cx, |s| {
            s.done = true;
            s.result_dirty = true;
        });
    }

    /// Blink `IDBRequest::SetPendingCursor`: запрос курсора снова ждёт ответа.
    pub(crate) fn set_pending_cursor(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        this.result.set(cx, None);
        this.error.set(cx, None);
        this.state.with(cx, |s| {
            s.done = false;
            s.result_dirty = true;
        });
    }

    /// Blink `TransactionDidFinishAndDispatch`: после апгрейда запрос снова ждёт `success`.
    pub(crate) fn upgrade_finished(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        this.tx.set(cx, None);
        this.state.with(cx, |s| s.done = false);
    }

    pub(crate) fn dispatch<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, e: Gc<'s, Event>) -> bool {
        events::dispatch(cx, Target::IdbReq(this), e, None)
    }

    /// Ответ брокера (Blink `IDBRequest::HandleResponse`/`HandleError` → `SendResult`/`SendError`).
    pub(crate) fn on_response<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, result: Result<Response, DomError>) {
        if this.state.with(cx, |s| s.aborted) {
            return;
        }
        match result {
            Err(e) => {
                let ex = dom_error(cx, &e);
                Self::send_error(this, cx, ex);
            }
            Ok(r) => {
                let v = Self::response_value(this, cx, r);
                Self::set_result(this, cx, Some(v));
                let e = crate::events::simple_event(cx, "success", false, false);
                Self::dispatch_result(this, cx, e);
            }
        }
    }

    /// Blink `IDBRequest::SendError`.
    fn send_error<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, ex: Gc<'s, DomException>) {
        Self::set_error(this, cx, ex);
        let e = crate::events::simple_event(cx, "error", true, true);
        Self::dispatch_result(this, cx, e);
    }

    /// Значение ответа для `result` (Blink `IDBAny::ToV8`).
    fn response_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, r: Response) -> JsValue<'s> {
        match r {
            Response::Undefined | Response::Value(None) | Response::PrimaryKey(None) => JsValue::undefined(cx),
            Response::Key(k) | Response::PrimaryKey(Some(k)) => key_to_js(cx, &k),
            Response::Value(Some(v)) => value_to_js(cx, &v),
            Response::Values(vs) => {
                let items: Vec<JsValue<'s>> = vs.iter().map(|v| value_to_js(cx, v)).collect();
                JsObject::array(cx, &items).into()
            }
            Response::Keys(ks) => {
                let items: Vec<JsValue<'s>> = ks.iter().map(|k| key_to_js(cx, k)).collect();
                JsObject::array(cx, &items).into()
            }
            Response::Records(rs) => {
                let items: Vec<JsValue<'s>> = rs
                    .into_iter()
                    .map(|(k, pk, v)| {
                        let r = IdbRecord::new(cx, k, pk, v);
                        untra_js::to_js(cx, r).into()
                    })
                    .collect();
                JsObject::array(cx, &items).into()
            }
            Response::Count(n) => JsValue::number(cx, n as f64),
            Response::Cursor(None) => JsValue::null(cx),
            Response::Cursor(Some(pos)) => {
                let c = match this.cursor.get(cx) {
                    Some(c) => c,
                    None => {
                        let (direction, key_only) = this.state.with(cx, |s| s.cursor_details).unwrap_or_default();
                        let c = IdbCursor::new(cx, this, pos.cursor, direction, key_only);
                        this.cursor.set(cx, Some(c));
                        c
                    }
                };
                IdbCursor::set_value_ready(c, cx, pos);
                untra_js::to_js(cx, c).into()
            }
        }
    }

    /// Blink `IDBRequest::Abort`: `AbortError` — задачей (прерывание движком страницы) или сразу
    /// (прерывание брокером).
    pub(crate) fn abort<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, queue: bool) {
        if this.state.with(cx, |s| s.done) {
            return;
        }
        this.state.with(cx, |s| s.aborted = true);
        if queue {
            let root = Root::new(this);
            post_task(cx, TaskSource::Networking, move |cx| {
                let r = root.get(cx);
                let ex = DomException::new(cx, "AbortError".into(), ABORTED.into(), None);
                Self::send_error(r, cx, ex);
                Ok(())
            });
        } else {
            let ex = DomException::new(cx, "AbortError".into(), ABORTED.into(), None);
            Self::send_error(this, cx, ex);
        }
    }

    /// Доверенное событие ответа (Blink `IDBRequest::DispatchEventInternal`, idb_request.cc:809-910):
    /// транзакция активна на время `success`, `upgradeneeded` и `error` не прерванного запроса;
    /// исключение слушателя — прерывание с `AbortError`, не отменённый `error` — с ошибкой запроса.
    pub(crate) fn dispatch_result<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, e: Gc<'s, Event>) -> bool {
        let tx = this.tx.get(cx);
        let aborted = this.state.with(cx, |s| s.aborted);
        let is_error = e.is_type(cx, "error");
        let activate = tx.is_some() && (e.is_type(cx, "success") || e.is_type(cx, "upgradeneeded") || (is_error && !aborted));
        if let (Some(t), true) = (tx, activate) {
            IdbTransaction::set_active(t, cx, true);
        }
        let ok = Self::dispatch(this, cx, e);
        if let Some(t) = tx {
            if !aborted {
                if e.listeners_threw(cx) {
                    let ex = DomException::new(cx, "AbortError".into(), "Uncaught exception in event handler.".into(), None);
                    IdbTransaction::start_aborting(t, cx, Some(ex));
                } else if is_error && ok {
                    let ex = this.error.get(cx);
                    IdbTransaction::start_aborting(t, cx, ex);
                }
            }
            if activate {
                IdbTransaction::set_active(t, cx, false);
            }
        }
        ok
    }
}

/// Blink `IDBDatabase::kRequestNotFinishedErrorMessage`.
const NOT_FINISHED: &str = "The request has not finished.";

impl IDBRequestMethods<Dom> for IdbRequest {
    fn result<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsValue<'s>> {
        if !this.state.with(cx, |s| s.done) {
            return Err(err("InvalidStateError", NOT_FINISHED));
        }
        this.state.with(cx, |s| s.result_dirty = false);
        Ok(this.result.get(cx).unwrap_or_else(|| JsValue::undefined(cx)))
    }

    fn is_result_dirty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.result_dirty)
    }

    fn error<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<Gc<'s, DomException>>> {
        if !this.state.with(cx, |s| s.done) {
            return Err(err("InvalidStateError", NOT_FINISHED));
        }
        Ok(this.error.get(cx))
    }

    fn transaction<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, IdbTransaction>> {
        this.tx.get(cx)
    }

    fn source<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<IDBCursorOrIDBIndexOrIDBObjectStore<'s, Dom>> {
        Some(match Self::source(this, cx)? {
            ReqSource::Store(s) => IDBCursorOrIDBIndexOrIDBObjectStore::IDBObjectStore(s),
            ReqSource::Index(i) => IDBCursorOrIDBIndexOrIDBObjectStore::IDBIndex(i),
            ReqSource::Cursor(c) => IDBCursorOrIDBIndexOrIDBObjectStore::IDBCursor(c),
        })
    }

    fn ready_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> IDBRequestReadyState {
        if this.state.with(cx, |s| s.done) { IDBRequestReadyState::Done } else { IDBRequestReadyState::Pending }
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl IDBOpenDBRequestMethods<Dom> for IdbRequest {
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl EventTargetMethods<Dom> for IdbRequest {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::IdbReq(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::IdbReq(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::IdbReq(this), event)
    }
}
