// Copyright 2009, 2012 Ericsson AB. All rights reserved.
// Copyright 2010 Apple Inc. All rights reserved.
// Copyright 2011, Code Aurora Forum. All rights reserved.
//
// Use of this source code is governed by the BSD-style license of the Chromium sources
// (third_party/chromium-data/LICENSE).
//
// Перенесено из Chromium 157.0.8103.78,
// third_party/blink/renderer/modules/eventsource/event_source.cc.

//! `EventSource` (HTML §9.2) как Blink `event_source.cc`: запрос `text/event-stream` потоком
//! через сетевую часть страницы ([`untra_web::start_stream`]), проверка статуса и типа ответа,
//! разбор потока ([`crate::event_source_parser`]), повторное подключение с `Last-Event-ID`,
//! `close()`. Окно и воркер — через [`Global`]. Задачи цикла — `Networking` (Blink
//! `kRemoteEvent` для таймера и `kNetworking` у загрузчика в `untra-js` — один источник).

use crate::events::{self, Target};
use crate::event_source_parser::{DEFAULT_RECONNECT_DELAY, Item, Parser};
use crate::global::Global;
use crate::{Dom, Event, Window};
use std::time::Duration;
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EventSourceInit, EventSourceMethods, EventTargetMethods,
    RequestCredentials, RequestMode, RequestRedirect,
};
use untra_js::event_loop::{TaskHandle, TaskSource, cancel_task, post_cancelable_delayed_task};
use untra_js::{Error, Fallible, Gc, GcCell, JsObject, JsValue, MemberVec, Root, Scope, Trace, WeakMember, Wrappable, WrapperSlot};
use untra_web::{BodyEvent, Drain, Failure, Head, NetRequest, NetResponse, OnBody, Referrer, RequestSource};

thread_local! {
    static CANCELS: std::cell::RefCell<std::collections::HashMap<u64, untra_web::Cancel>> = std::cell::RefCell::new(std::collections::HashMap::new());
}
static KEYS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Отмена по ключу (если ещё не сработала).
fn take_cancel(key: Option<u64>) -> Option<untra_web::Cancel> {
    CANCELS.with(|c| c.borrow_mut().remove(&key?))
}

const CONNECTING: u16 = 0;
const OPEN: u16 = 1;
const CLOSED: u16 = 2;

struct State {
    /// `url` (`KURL::GetString` разобранного адреса).
    url: String,
    /// Адрес очередного подключения: после ответа — последний URL цепочки.
    current_url: untra_url::Url,
    with_credentials: bool,
    ready: u16,
    /// `Origin` потока для `MessageEvent` (после ответа).
    stream_origin: String,
    reconnect_delay: u64,
    parser: Option<Parser>,
    /// Номер попытки подключения: события чужой попытки отброшены.
    attempt: u64,
    /// Загрузчик попытки жив (Blink `loader_`).
    loading: bool,
    /// Ключ отмены текущей попытки в [`CANCELS`] (`Cancel` не `Send` — в GC-объект не кладётся).
    cancel: Option<u64>,
    /// Таймер подключения (Blink `connect_timer_`).
    timer: Option<TaskHandle>,
}

#[derive(Trace)]
pub struct EventSource {
    wrapper: WrapperSlot,
    pub(crate) listeners: crate::events::Listeners,
    /// Окно-владелец (`None` у воркера): по нему выгрузка документа закрывает объект.
    owner: WeakMember<Window>,
    #[no_trace]
    state: GcCell<State>,
}

impl Wrappable for EventSource {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "EventSource"
    }
}

impl EventSource {
    /// Попытка `attempt` ещё идёт: объект не закрыт и загрузчик не брошен.
    fn current(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, attempt: u64) -> bool {
        this.state.with(cx, |s| s.attempt == attempt && s.loading && s.ready != CLOSED)
    }

    /// Blink `ScheduleInitialConnect` и `ScheduleReconnect` (таймер без события): `connect` через `delay`.
    fn schedule_connect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, delay: Duration) {
        let me = Root::new(this);
        let handle = post_cancelable_delayed_task(cx, TaskSource::Networking, delay, move |cx| {
            let this = me.get(cx);
            this.state.with(cx, |s| s.timer = None);
            Self::connect(this, cx);
            Ok(())
        });
        this.state.with(cx, |s| s.timer = Some(handle));
    }

    /// Blink `EventSource::Connect`.
    fn connect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if this.state.with(cx, |s| s.ready != CONNECTING) {
            return;
        }
        // Контекст исполнения уничтожен (Blink `ContextDestroyed` → `close()`).
        if matches!(Global::current(cx), Some(Global::Window(w)) if w.is_closed(cx))
            || matches!(Global::current(cx), Some(Global::Worker(s)) if s.is_closing())
        {
            Self::close_impl(this, cx);
            return;
        }
        let (url, credentials, last_id, attempt) = this.state.with(cx, |s| {
            s.attempt += 1;
            s.loading = true;
            let last = s.parser.as_ref().map(|p| p.last_event_id().to_string()).filter(|i| !i.is_empty());
            (s.current_url.clone(), s.with_credentials, last, s.attempt)
        });
        let Some(url) = crate::address::to_boundary(&url) else {
            Self::abort_connection_attempt(this, cx);
            return;
        };
        // Автор-заголовок только `Accept`; режим кэша `kNoStore` (сеть ставит `Cache-Control`/`Pragma`);
        // `Last-Event-ID` (`SetEventSourceLastEventId`) — cors-exempt: вне решения о preflight.
        let headers = vec![("Accept".to_string(), "text/event-stream".to_string())];
        let exempt_headers: Vec<(String, String)> = last_id.map(|id| ("Last-Event-ID".to_string(), id)).into_iter().collect();
        let request = NetRequest {
            url,
            method: "GET".into(),
            headers,
            body: None,
            mode: RequestMode::Cors,
            credentials: if credentials { RequestCredentials::Include } else { RequestCredentials::SameOrigin },
            redirect: RequestRedirect::Follow,
            referrer: Referrer::Client,
            referrer_policy: untra_bindings::ReferrerPolicy::Empty,
            source: RequestSource::EventSource,
            use_cors_preflight: false,
            cache: untra_bindings::RequestCache::NoStore,
            exempt_headers,
        };
        let me = Root::new(this);
        let head: Head = Box::new(move |cx, result, drain| {
            let this = me.get(cx);
            if !Self::current(this, cx, attempt) {
                return Ok(None);
            }
            Self::did_receive_response(this, cx, attempt, result, drain)
        });
        let cancel = untra_web::start_stream(cx, request, head);
        let key = KEYS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let fresh = this.state.with(cx, |s| {
            if s.attempt == attempt && s.loading {
                s.cancel = Some(key);
                true
            } else {
                false
            }
        });
        if fresh {
            CANCELS.with(|c| c.borrow_mut().insert(key, cancel));
        } else {
            cancel();
        }
    }

    /// Blink `NetworkRequestEnded`: загрузчик кончил; не закрыт — `ScheduleReconnect`.
    fn network_request_ended<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let reconnect = this.state.with(cx, |s| {
            s.loading = false;
            if let Some(cancel) = take_cancel(s.cancel.take()) {
                drop(cancel);
            }
            if s.ready == CLOSED {
                return None;
            }
            s.ready = CONNECTING;
            Some(s.reconnect_delay)
        });
        if let Some(delay) = reconnect {
            Self::schedule_connect(this, cx, Duration::from_millis(delay));
            events::fire(cx, Target::Source(this), "error", false);
        }
    }

    /// Blink `AbortConnectionAttempt`: закрыт, `error`, повторного подключения нет.
    fn abort_connection_attempt<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let cancel = this.state.with(cx, |s| {
            s.ready = CLOSED;
            s.loading = false;
            s.cancel.take()
        });
        Self::unregister(this, cx);
        if let Some(cancel) = take_cancel(cancel) {
            cancel();
        }
        events::fire(cx, Target::Source(this), "error", false);
    }

    /// Объект больше не держится окном-владельцем.
    fn unregister<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let Some(held) = this.owner.get(cx).and_then(|w| w.activity(cx)) else { return };
        let mut i = 0;
        while let Some(e) = held.event_sources.get(cx, i) {
            if Gc::ptr_eq(e, this) {
                held.event_sources.remove(cx, i);
                return;
            }
            i += 1;
        }
    }

    /// Blink `EventSource::close`.
    fn close_impl<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let (timer, cancel) = this.state.with(cx, |s| {
            if s.ready == CLOSED {
                return (None, None);
            }
            if let Some(p) = &mut s.parser {
                p.stop();
            }
            s.ready = CLOSED;
            s.loading = false;
            (s.timer.take(), s.cancel.take())
        });
        if let Some(t) = timer {
            cancel_task(cx, t);
        }
        Self::unregister(this, cx);
        if let Some(cancel) = take_cancel(cancel) {
            cancel();
        }
    }

    /// Blink `DidReceiveResponse` (и `DidFail`/`DidFinishLoading` при сорвавшейся загрузке).
    fn did_receive_response<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        attempt: u64,
        result: Result<NetResponse, Failure>,
        drain: Drain,
    ) -> Result<Option<OnBody>, JsValue<'s>> {
        let response = match result {
            Ok(r) => r,
            // `DidFail` с `IsAccessCheck` (CORS, переадресация, CSP): без повторного подключения.
            Err(Failure::Access(_)) => {
                Self::abort_connection_attempt(this, cx);
                return Ok(None);
            }
            Err(_) => {
                Self::network_request_ended(this, cx);
                return Ok(None);
            }
        };
        let current = untra_url::Url::parse(response.url.as_str());
        // Несколько `Content-Type` — как у `XMLHttpRequest` (склейка через `, `, разбор по очереди).
        let content_type = response
            .headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let mime = crate::xhr::essence_of(&content_type);
        let mime_ok = mime == "text/event-stream";
        let mut valid = response.status == 200 && mime_ok;
        if valid {
            // Метка кодировки, если есть, — только UTF-8 (без учёта регистра).
            valid = crate::xhr::charset_of(&content_type).is_none_or(|c| c.is_empty() || c.eq_ignore_ascii_case("utf-8"));
            if !valid {
                crate::top_navigation::console_error(crate::ConsoleSource::Javascript, format!(
                    "EventSource's response has a charset (\"{}\") that is not UTF-8. Aborting the connection.",
                    crate::xhr::charset_of(&content_type).unwrap_or_default()
                ));
            }
        } else if response.status == 200 && !mime_ok {
            crate::top_navigation::console_error(crate::ConsoleSource::Javascript, format!(
                "EventSource's response has a MIME type (\"{mime}\") that is not \"text/event-stream\". Aborting the connection."
            ));
        }
        let origin = crate::address::document_origin(&current);
        this.state.with(cx, |s| {
            s.current_url = current;
            s.stream_origin = origin;
        });
        if !valid {
            Self::abort_connection_attempt(this, cx);
            return Ok(None);
        }
        this.state.with(cx, |s| {
            s.ready = OPEN;
            // Новый разборщик берёт идентификатор прежнего.
            let last = s.parser.as_ref().map(|p| p.last_event_id().to_string()).unwrap_or_default();
            s.parser = Some(Parser::new(&last));
        });
        events::fire(cx, Target::Source(this), "open", false);
        if !Self::current(this, cx, attempt) {
            return Ok(None);
        }
        // Начало тела, пришедшее с заголовками.
        let n = response.body.len();
        Self::add_bytes(this, cx, attempt, &response.body, &drain);
        drain.bytes(n);
        if !Self::current(this, cx, attempt) {
            return Ok(None);
        }
        let me = Root::new(this);
        Ok(Some(Box::new(move |cx, event| {
            let this = me.get(cx);
            if !Self::current(this, cx, attempt) {
                return Ok(());
            }
            match event {
                BodyEvent::Data(bytes) => {
                    Self::add_bytes(this, cx, attempt, &bytes, &drain);
                    drain.bytes(bytes.len());
                }
                // `DidFinishLoading` и `DidFail` без отмены: загрузчик кончил.
                BodyEvent::Failed(Failure::Access(_)) => Self::abort_connection_attempt(this, cx),
                BodyEvent::End | BodyEvent::Failed(_) => Self::network_request_ended(this, cx),
            }
            Ok(())
        })))
    }

    /// Blink `DidReceiveData` → `EventSourceParser::AddBytes`: события — обработчикам; разборщик
    /// на время доставки у вызывающего (обработчик может вызвать `close()`).
    fn add_bytes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, attempt: u64, bytes: &[u8], drain: &Drain) {
        let Some(mut parser) = this.state.with(cx, |s| s.parser.take()) else { return };
        parser.add_bytes(bytes, &mut |item| {
            match item {
                Item::Retry(t) => this.state.with(cx, |s| s.reconnect_delay = t),
                Item::Message { event, data, id } => {
                    drain.event(&event, &id, &data);
                    let origin = this.state.with(cx, |s| s.stream_origin.clone());
                    let data = JsValue::string(cx, &data);
                    let e = Event::event_source_message(cx, &event, data, origin, id);
                    events::dispatch(cx, Target::Source(this), e, None);
                }
            }
            Self::current(this, cx, attempt)
        });
        if Self::current(this, cx, attempt) {
            this.state.with(cx, |s| s.parser = Some(parser));
        }
    }
}

impl EventSourceMethods<Dom> for EventSource {
    /// Blink `EventSource::Create`: адрес — `CompleteURL` контекста (неверный — `SyntaxError`).
    fn constructor<'s>(cx: &mut Scope<'s, '_>, url: String, init: EventSourceInit) -> Fallible<Gc<'s, Self>> {
        let global = Global::current(cx);
        let parsed = match global {
            Some(Global::Window(w)) => crate::Window::encoding_parse(w, cx, &url).ok(),
            Some(g @ Global::Worker(_)) => {
                let base = g.base_url(cx);
                Some(untra_url::Url::join(&base, &url)).filter(untra_url::Url::is_valid)
            }
            None => Some(untra_url::Url::parse(&url)).filter(untra_url::Url::is_valid),
        };
        let Some(full) = parsed else {
            return Err(Error::Dom {
                name: "SyntaxError",
                message: format!("Cannot open an EventSource to '{url}'. The URL is invalid."),
            });
        };
        let this = Gc::new(
            cx,
            EventSource {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                owner: WeakMember::empty(),
                state: GcCell::new(State {
                    url: full.as_str().to_string(),
                    current_url: full,
                    with_credentials: init.with_credentials,
                    ready: CONNECTING,
                    stream_origin: String::new(),
                    reconnect_delay: DEFAULT_RECONNECT_DELAY,
                    parser: None,
                    attempt: 0,
                    loading: false,
                    cancel: None,
                    timer: None,
                }),
            },
        );
        if let Some(Global::Window(w)) = global {
            this.owner.set(cx, Some(w));
            Window::ensure_activity(w, cx).event_sources.push(cx, this);
        }
        Self::schedule_connect(this, cx, Duration::ZERO);
        Ok(this)
    }

    fn url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.url.clone())
    }

    fn with_credentials<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.with_credentials)
    }

    fn ready_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        this.state.with(cx, |s| s.ready)
    }

    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        Self::close_impl(this, cx);
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl EventTargetMethods<Dom> for EventSource {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Source(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Source(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Source(this), event)
    }
}

/// Контекст окна уничтожен (Blink `EventSource::ContextDestroyed` → `close()`): открытые потоки
/// окна закрыты, их отмены сняты.
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let Some(held) = w.activity(cx) else { return };
    while let Some(e) = held.event_sources.get(cx, 0) {
        // `close_impl` снимает объект со списка; на случай чужого окна-владельца — снять и здесь.
        let before = held.event_sources.len(cx);
        EventSource::close_impl(e, cx);
        if held.event_sources.len(cx) == before {
            held.event_sources.remove(cx, 0);
        }
    }
}

/// Конец потока воркера: отмены его соединений вызваны и сняты.
pub(crate) fn context_destroyed_worker() {
    let all: Vec<_> = CANCELS.with(|c| c.borrow_mut().drain().map(|(_, v)| v).collect());
    for cancel in all {
        cancel();
    }
}
