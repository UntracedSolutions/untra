// Copyright (C) 2011, 2013 Google Inc. All rights reserved.
// Copyright 2019 The Chromium Authors
//
// Use of this source code is governed by the BSD-style license of the Chromium sources
// (third_party/chromium-data/LICENSE).
//
// Перенесено из Chromium 157.0.8103.78,
// third_party/blink/renderer/modules/websockets/{dom_websocket.cc, websocket_common.cc,
// websocket_channel_impl.cc}, third_party/blink/renderer/core/loader/mixed_content_checker.cc
// (`IsWebSocketAllowed`), services/network/public/cpp/ip_address_space_util.cc
// (`GetAddressSpaceFromUrl`).

//! `WebSocket` (HTML §9.3) как Blink `DOMWebSocket`: проверка адреса и подпротоколов
//! (`WebSocketCommon::Connect`), смешанное содержимое, канал (`WebSocketChannelImpl`) через
//! загрузчик страницы ([`WebSocketConnector`], сеть — общий клиент `untra-net`), события
//! `open`/`message`/`error`/`close`, `bufferedAmount`, `close()`. Окно и воркер — через
//! [`Global`]. Задачи цикла — `Networking` (Blink `kNetworking`/`kWebSocket`).

use crate::events::{self, Target};
use crate::global::Global;
use crate::top_navigation::ShownUrl;
use crate::{ConsoleSource, Dom, Event, Window, address};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BinaryType, BooleanOrEventListenerOptions, EventTargetMethods, WebSocketMethods,
};
use untra_js::event_loop::{Remote, Sender, TaskSource, channel, post_task, remote};
use untra_js::{BufferKind, Error, Fallible, Gc, GcCell, JsBuffer, JsObject, JsValue, MemberVec, Root, Scope, Trace, WeakMember, Wrappable, WrapperSlot};
use untra_url::Url;

const CONNECTING: u16 = 0;
const OPEN: u16 = 1;
const CLOSING: u16 = 2;
const CLOSED: u16 = 3;

/// `WebSocketChannel::kCloseEventCode*`.
const CLOSE_NORMAL: u16 = 1000;
const CLOSE_ABNORMAL: u16 = 1006;
const CLOSE_USER_MIN: u16 = 3000;
const CLOSE_USER_MAX: u16 = 4999;
/// `WebSocketCommon::kMaxReasonSizeInBytes`.
const MAX_REASON_BYTES: usize = 123;
/// `WebSocketChannelImpl::kMaxWebSocketsPerRenderProcess`.
const MAX_PER_PROCESS: usize = 255;

/// Blink `g_connection_count`: живые каналы процесса (все потоки).
static CONNECTIONS: AtomicUsize = AtomicUsize::new(0);
static KEYS: AtomicU64 = AtomicU64::new(1);

/// Запрос соединения странице (Blink `WebSocketConnector::Connect`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSocketRequest {
    /// `ws://` или `wss://` без фрагмента (`KURL::GetString`).
    pub url: String,
    /// Происхождение контекста (`Origin`; `null` — непрозрачное).
    pub origin: String,
    /// Происхождение документа верхнего уровня (у воркера — `None`).
    pub top_frame: Option<String>,
    /// Подпротоколы в порядке аргумента конструктора.
    pub protocols: Vec<String>,
    /// Команда `setUserAgentOverride` в рукопожатии; ставит загрузчик отладчика.
    pub agent: Option<Arc<untra_profile::agent::AgentOverride>>,
}

/// Команда объекта соединению.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebSocketCommand {
    Text(String),
    Binary(Vec<u8>),
    /// `close()`: код `None` — Close без тела (Blink `kCloseEventCodeNotSpecified`).
    Close { code: Option<u16>, reason: String },
    /// Страница разобрала столько сообщений (Blink прочёл их из канала данных). Объект её не шлёт: это подтверждение
    /// встраивателя, у которого страница и сеть в разных процессах ([`WebSocketEvents::send_with`]).
    Consumed(u32),
}

/// Событие соединения объекту (Blink `WebSocketHandshakeClient`/`WebSocketClient`).
/// Последнее — `Fail` или `Drop`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebSocketEvent {
    /// Рукопожатие принято (`OnConnectionEstablished`).
    Open { protocol: String, extensions: String },
    Text(String),
    Binary(Vec<u8>),
    /// Столько байт сообщений ушло в сеть (`DidConsumeBufferedAmount`).
    Sent(u64),
    /// Сервер начал закрытие (`OnClosingHandshake`).
    ClosingHandshake,
    /// Соединение сорвано (`OnConnectionError` → `FailAsError`): текст после `failed: `.
    Fail(String),
    /// Соединение закрыто (`OnDropChannel`).
    Drop { was_clean: bool, code: u16, reason: String },
}

/// Ручка событий соединения: `Send`, уходит сетевому потоку. До последнего события (`Fail`,
/// `Drop`) или до сброса ручки держит цикл событий, как открытый потоковый ответ (`EventSource`):
/// сообщения сервера будят цикл и в ожидании таймера.
pub struct WebSocketEvents {
    sender: Sender<(WebSocketEvent, Done)>,
    hold: Mutex<Option<Remote<()>>>,
}

impl WebSocketEvents {
    /// Доставить событие (с любого потока, по порядку отправки).
    pub fn send(&self, event: WebSocketEvent) {
        self.post(event, Done(None));
    }

    /// То же; `done` зовётся один раз, когда страница разобрала событие или оно отброшено (контекст снят, цикл
    /// закрыт). На потоке страницы либо на вызвавшем.
    pub fn send_with(&self, event: WebSocketEvent, done: impl FnOnce() + Send + 'static) {
        self.post(event, Done(Some(Box::new(done))));
    }

    fn post(&self, event: WebSocketEvent, done: Done) {
        let last = matches!(event, WebSocketEvent::Fail(_) | WebSocketEvent::Drop { .. });
        self.sender.send((event, done));
        if last {
            let hold = self.hold.lock().map(|mut h| h.take()).unwrap_or_default();
            drop(hold);
        }
    }
}

/// Уведомление о разборе события: сброс зовёт его, где бы событие ни кончилось.
struct Done(Option<Box<dyn FnOnce() + Send>>);

impl Drop for Done {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

/// Команды соединению; отброшены — соединение разорвано (Blink `Dispose` → сеть шлёт Close
/// 1001 открытому соединению).
pub type WebSocketCommands = Box<dyn Fn(WebSocketCommand)>;

/// Соединения страницы (`untra-page`: загрузчик через общий сетевой клиент).
pub trait WebSocketConnector {
    /// Начать рукопожатие; события — в `events`.
    fn connect(&self, request: WebSocketRequest, events: WebSocketEvents) -> WebSocketCommands;
    /// Сообщение консоли контекста (Blink `AddConsoleMessage`): уровень `error`/`warning`,
    /// источник `Network`/`Security`/`Javascript`.
    fn console(&self, level: &'static str, source: ConsoleSource, text: String);
}

thread_local! {
    static CONNECTOR: RefCell<Option<Rc<dyn WebSocketConnector>>> = const { RefCell::new(None) };
    /// Команды живых каналов потока по ключу (замыкание не кладётся в GC-объект).
    static COMMANDS: RefCell<HashMap<u64, WebSocketCommands>> = RefCell::new(HashMap::new());
    /// Каналы потока, учтённые в [`CONNECTIONS`].
    static COUNTED: Cell<usize> = const { Cell::new(0) };
}

/// Есть ли у потока живые каналы `WebSocket`.
pub fn websockets_open() -> bool {
    COMMANDS.with_borrow(|c| !c.is_empty())
}

/// Соединитель потока (страница или воркер). `None` — контекст потока уничтожен (страница
/// закрыта, воркер кончился): каналы его соединений разорваны (Blink `ContextDestroyed` →
/// `WebSocketChannelImpl::Disconnect`; открытому сеть шлёт Close 1001), соединитель — с
/// журналом консоли страницы — отпущен до изолята.
pub fn set_websocket_connector(connector: Option<Rc<dyn WebSocketConnector>>) {
    if connector.is_none() {
        disconnect_thread();
    }
    let old = CONNECTOR.with_borrow_mut(|c| std::mem::replace(c, connector));
    drop(old);
}

fn count_channel() -> usize {
    COUNTED.set(COUNTED.get() + 1);
    CONNECTIONS.fetch_add(1, Ordering::Relaxed)
}

/// Снятые разрывом потока ([`disconnect_thread`]) каналы уже не учтены.
fn uncount_channel() {
    let n = COUNTED.get();
    if n > 0 {
        COUNTED.set(n - 1);
        CONNECTIONS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Каналы потока разорваны и сняты со счётчика процесса.
fn disconnect_thread() {
    let all: Vec<_> = COMMANDS.with_borrow_mut(|c| c.drain().map(|(_, v)| v).collect());
    CONNECTIONS.fetch_sub(COUNTED.replace(0), Ordering::Relaxed);
    // Чужой код соединителя — без заёма карты.
    drop(all);
}

fn connector() -> Option<Rc<dyn WebSocketConnector>> {
    CONNECTOR.with_borrow(Clone::clone)
}

/// Сообщение в консоль контекста потока: страницы или воркера.
pub(crate) fn console(level: &'static str, source: ConsoleSource, text: String) {
    match connector() {
        Some(c) => c.console(level, source, text),
        None => eprintln!("untra: {text}"),
    }
}

/// [`console`] с адресами в тексте ([`crate::top_navigation::console_error_with`]).
fn console_with(level: &'static str, source: ConsoleSource, text: impl Fn(ShownUrl) -> String) {
    match connector() {
        Some(c) => c.console(level, source, text(|u| Cow::Borrowed(u))),
        None => eprintln!("untra: {}", text(untra_url::without_userinfo)),
    }
}

struct State {
    /// Адрес соединения (`url`).
    url: Url,
    /// `SecurityOrigin::Create(url)` — `origin` у `MessageEvent`.
    origin: String,
    ready: u16,
    protocol: String,
    extensions: String,
    blob: bool,
    buffered: u64,
    consumed: u64,
    after_close: u64,
    update_pending: bool,
    /// Канал жив (Blink `channel_`).
    channel: bool,
    /// Ключ команд в [`COMMANDS`] (соединение начато).
    key: Option<u64>,
    /// Канал учтён в [`CONNECTIONS`].
    counted: bool,
    /// Очередь событий остановлена (`EventQueue::ContextDestroyed`).
    stopped: bool,
}

#[derive(Trace)]
pub struct WebSocket {
    wrapper: WrapperSlot,
    pub(crate) listeners: crate::events::Listeners,
    /// Окно-владелец (`None` у воркера): по нему выгрузка документа рвёт канал.
    owner: WeakMember<Window>,
    #[no_trace]
    state: GcCell<State>,
}

impl Wrappable for WebSocket {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "WebSocket"
    }
}

/// `WebSocketCommon::IsValidSubprotocolCharacter`.
fn subprotocol_char(c: u16) -> bool {
    let separator = matches!(c, 0x22 | 0x28 | 0x29 | 0x2C | 0x2F | 0x3A..=0x40 | 0x5B..=0x5D | 0x7B | 0x7D);
    (0x21..=0x7E).contains(&c) && !separator
}

/// `WebSocketCommon::IsValidSubprotocolString`.
fn valid_subprotocol(p: &str) -> bool {
    !p.is_empty() && p.encode_utf16().all(subprotocol_char)
}

/// `WebSocketCommon::EncodeSubprotocolString`.
fn encode_subprotocol(p: &str) -> String {
    let mut out = String::new();
    for u in p.encode_utf16() {
        match u {
            0x5C => out.push_str("\\\\"),
            0x20..=0x7E => out.push(char::from(u as u8)),
            _ => out.push_str(&format!("\\u{u:04X}")),
        }
    }
    out
}

/// `IsUrlLNARequest` (`GetAddressSpaceFromUrl` — `local` или `loopback`): хост `*.local`,
/// `localhost` или IP-литерал из таблицы `NonPublicAddressSpaceMap`.
fn local_network_url(url: &Url) -> bool {
    let host = url.host().to_ascii_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host);
    let domain_is = |d: &str| host == d || host.ends_with(&format!(".{d}"));
    if domain_is("local") || domain_is("localhost") {
        return true;
    }
    if let Ok(a) = host.parse::<std::net::Ipv4Addr>() {
        return local_v4(a);
    }
    let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) else { return false };
    let Ok(a) = v6.parse::<std::net::Ipv6Addr>() else { return false };
    let s = a.segments();
    a.is_loopback()
        || a.is_unspecified()
        || (s[0] & 0xFE00) == 0xFC00
        || (s[0] & 0xFFC0) == 0xFE80
        || (s[0] & 0xFFC0) == 0xFEC0
        || (s[0] == 0x2001 && s[1] == 0x0DB8)
        || (s[0] == 0x3FFF && (s[1] & 0xF000) == 0)
}

/// IPv4 из `NonPublicAddressSpaceMap`.
fn local_v4(a: std::net::Ipv4Addr) -> bool {
    let o = a.octets();
    o[0] == 127 || o[0] == 10 || o[0] == 0 || (o[0] == 172 && (o[1] & 0xF0) == 16) || (o[0] == 192 && o[1] == 168) || (o[0] == 169 && o[1] == 254) || (o[0] == 100 && (o[1] & 0xC0) == 64)
}

/// `ShouldTreatURLSchemeAsRestrictingMixedContent` происхождения.
fn restricts_mixed(origin: &Url) -> bool {
    origin.protocol() == "https"
}

impl WebSocket {
    fn dispatch<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) {
        if this.state.with(cx, |s| s.stopped) {
            return;
        }
        events::dispatch(cx, Target::Socket(this), event, None);
    }

    fn fire<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, type_: &str) {
        if this.state.with(cx, |s| s.stopped) {
            return;
        }
        events::fire(cx, Target::Socket(this), type_, false);
    }

    /// Blink `ReflectBufferedAmountConsumption`.
    fn reflect_consumption(&self, cx: &mut Scope<'_, '_>) {
        self.state.with(cx, |s| {
            s.buffered -= s.consumed.min(s.buffered);
            s.consumed = 0;
        });
    }

    /// Blink `ReleaseChannel` (`Disconnect` → `Dispose`): команды отброшены — соединение
    /// разорвано; счётчик процесса уменьшен; окно больше не держит объект.
    fn release_channel<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let (key, counted) = this.state.with(cx, |s| {
            s.channel = false;
            (s.key.take(), std::mem::take(&mut s.counted))
        });
        if let Some(key) = key {
            let commands = COMMANDS.with_borrow_mut(|c| c.remove(&key));
            drop(commands);
        }
        if counted {
            uncount_channel();
        }
        let Some(held) = this.owner.get(cx).and_then(|w| w.activity(cx)) else { return };
        let mut i = 0;
        while let Some(e) = held.websockets.get(cx, i) {
            if Gc::ptr_eq(e, this) {
                held.websockets.remove(cx, i);
                return;
            }
            i += 1;
        }
    }

    fn command(&self, cx: &mut Scope<'_, '_>, command: WebSocketCommand) {
        let Some(key) = self.state.with(cx, |s| s.key) else { return };
        // Чужой код соединителя — без заёма карты.
        let f = COMMANDS.with_borrow_mut(|c| c.remove(&key));
        if let Some(f) = f {
            f(command);
            COMMANDS.with_borrow_mut(|c| c.insert(key, f));
        }
    }

    /// Blink `WebSocketChannelImpl::Fail`: сообщение консоли, затем задачей
    /// `TearDownFailedConnection`.
    fn fail<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, reason: &str, level: &'static str) {
        let url = this.state.with(cx, |s| s.url.as_str().to_owned());
        console_with(level, ConsoleSource::Network, |shown| {
            format!("WebSocket connection to '{}' failed: {reason}", crate::top_navigation::elided(&shown(&url)))
        });
        Self::post_tear_down(this, cx);
    }

    fn post_tear_down<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let me = Root::new(this);
        post_task(cx, TaskSource::Networking, move |cx| {
            let this = me.get(cx);
            Self::tear_down(this, cx);
            Ok(())
        });
    }

    /// Blink `TearDownFailedConnection`: `error`, затем `close` (1006, нечисто).
    fn tear_down<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if !this.state.with(cx, |s| s.channel) {
            return;
        }
        Self::did_error(this, cx);
        if !this.state.with(cx, |s| s.channel) {
            return;
        }
        Self::did_close(this, cx, false, CLOSE_ABNORMAL, String::new());
    }

    /// Blink `DidError`.
    fn did_error<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.reflect_consumption(cx);
        this.state.with(cx, |s| s.ready = CLOSED);
        Self::fire(this, cx, "error");
    }

    /// Blink `DidClose`.
    fn did_close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, complete: bool, code: u16, reason: String) {
        this.reflect_consumption(cx);
        let Some(was_clean) = this.state.with(cx, |s| {
            s.channel.then(|| {
                let consumed = s.buffered == s.consumed;
                let clean = s.ready == CLOSING && consumed && complete && code != CLOSE_ABNORMAL;
                s.ready = CLOSED;
                clean
            })
        }) else {
            return;
        };
        Self::release_channel(this, cx);
        let e = Event::close(cx, was_clean, code, reason);
        Self::dispatch(this, cx, e);
    }

    /// Событие соединения (задача канала).
    fn on_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: WebSocketEvent) {
        if !this.state.with(cx, |s| s.channel) {
            return;
        }
        match event {
            WebSocketEvent::Open { protocol, extensions } => {
                let opened = this.state.with(cx, |s| {
                    let connecting = s.ready == CONNECTING;
                    if connecting {
                        s.ready = OPEN;
                        s.protocol = protocol;
                        s.extensions = extensions;
                    }
                    connecting
                });
                if opened {
                    Self::fire(this, cx, "open");
                }
            }
            WebSocketEvent::Text(text) => {
                this.reflect_consumption(cx);
                if this.state.with(cx, |s| s.ready != OPEN) {
                    return;
                }
                let data = JsValue::string(cx, &text);
                Self::message(this, cx, data);
            }
            WebSocketEvent::Binary(bytes) => {
                this.reflect_consumption(cx);
                let Some(blob) = this.state.with(cx, |s| (s.ready == OPEN).then_some(s.blob)) else { return };
                let data = if blob {
                    let b = untra_web::Blob::new(cx, bytes, "");
                    untra_js::to_js(cx, b).into()
                } else {
                    match JsBuffer::new(cx, BufferKind::ArrayBuffer, bytes) {
                        Some(b) => b.into(),
                        None => JsValue::null(cx),
                    }
                };
                Self::message(this, cx, data);
            }
            WebSocketEvent::Sent(n) => {
                let post = this.state.with(cx, |s| {
                    if s.ready == CLOSED {
                        return false;
                    }
                    s.consumed += n;
                    !std::mem::replace(&mut s.update_pending, true)
                });
                if post {
                    let me = Root::new(this);
                    post_task(cx, TaskSource::Networking, move |cx| {
                        let this = me.get(cx);
                        this.state.with(cx, |s| s.update_pending = false);
                        this.reflect_consumption(cx);
                        Ok(())
                    });
                }
            }
            WebSocketEvent::ClosingHandshake => {
                this.reflect_consumption(cx);
                this.state.with(cx, |s| s.ready = CLOSING);
            }
            WebSocketEvent::Fail(reason) => Self::fail(this, cx, &reason, "error"),
            WebSocketEvent::Drop { was_clean, code, reason } => Self::did_close(this, cx, was_clean, code, reason),
        }
    }

    fn message<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: JsValue<'s>) {
        let origin = this.state.with(cx, |s| s.origin.clone());
        let e = Event::message(cx, "message", data, origin, None, None);
        Self::dispatch(this, cx, e);
    }

    /// Blink `send`: в `CONNECTING` — `InvalidStateError`; закрыт или закрывается — объём
    /// копится в `bufferedAmount` с сообщением консоли; иначе — в канал.
    fn send_message<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, len: usize, message: impl FnOnce() -> WebSocketCommand) -> Fallible<()> {
        if Self::accepts(this, cx, len as u64)? {
            this.command(cx, message());
        }
        Ok(())
    }

    /// Проверки `send` и учёт объёма; `true` — сообщение идёт в канал.
    fn accepts<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, len: u64) -> Fallible<bool> {
        let ready = this.state.with(cx, |s| s.ready);
        if ready == CONNECTING {
            return Err(Error::Dom { name: "InvalidStateError", message: "Still in CONNECTING state.".into() });
        }
        if ready == CLOSING || ready == CLOSED {
            this.state.with(cx, |s| s.after_close += len);
            console("error", ConsoleSource::Javascript, "WebSocket is already in CLOSING or CLOSED state.".into());
            return Ok(false);
        }
        this.state.with(cx, |s| s.buffered += len);
        Ok(true)
    }

    /// Blink `WebSocketChannelImpl::DidFailLoadingBlob`: канал срывается, сообщения после `Blob` не уходят.
    fn blob_failed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, error: untra_web::BlobReadError) {
        let reason = format!("Failed to load Blob: error code = {}", error.code());
        Self::fail(this, cx, &reason, "error");
        if let Some(key) = this.state.with(cx, |s| s.key.take()) {
            let commands = COMMANDS.with_borrow_mut(|c| c.remove(&key));
            drop(commands);
        }
    }

    /// Blink `WebSocketCommon::Connect` после проверок адреса и `WebSocketChannelImpl::Connect`.
    fn connect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, global: Option<Global<'s>>, protocols: Vec<String>) -> Fallible<()> {
        let url = this.state.with(cx, |s| s.url.clone());
        let (origin, top_frame) = match global {
            Some(Global::Window(w)) => {
                if !Self::mixed_content_allowed(cx, w, &url) {
                    return Err(Self::insecure());
                }
                let top = top_window(cx, w);
                (w.origin_text(cx), Some(top.origin_text(cx)))
            }
            Some(Global::Worker(s)) => {
                let origin = s.origin();
                if origin.starts_with("https://") && !address::trustworthy(&url) {
                    let allowed = local_network_url(&url);
                    console_with(if allowed { "warning" } else { "error" }, ConsoleSource::Security, |shown| mixed_text(&shown(s.url().as_str()), &shown(url.as_str()), allowed));
                    if !allowed {
                        return Err(Self::insecure());
                    }
                }
                (origin, None)
            }
            None => ("null".to_owned(), None),
        };
        // Своё происхождение — защищённое, адрес — нет (`IsMixedContent(GetSecurityOrigin())`).
        if origin.starts_with("https://") && !address::trustworthy(&url) {
            console(
                "warning",
                ConsoleSource::Javascript,
                "Connecting to a non-secure WebSocket server from a secure origin is deprecated.".into(),
            );
        }
        this.state.with(cx, |s| s.channel = true);
        if count_channel() >= MAX_PER_PROCESS {
            this.state.with(cx, |s| s.counted = true);
            console_with("error", ConsoleSource::Network, |shown| format!("WebSocket connection to '{}' failed: Insufficient resources", shown(url.as_str())));
            Self::post_tear_down(this, cx);
            return Ok(());
        }
        this.state.with(cx, |s| s.counted = true);
        if let Some(Global::Window(w)) = global {
            this.owner.set(cx, Some(w));
            Window::ensure_activity(w, cx).websockets.push(cx, this);
        }
        let Some(connector) = connector() else {
            Self::fail(this, cx, "Error in connection establishment: net::ERR_FAILED", "error");
            return Ok(());
        };
        let me = Root::new(this);
        let sender = channel(cx, TaskSource::Networking, move |cx, (event, done): (WebSocketEvent, Done)| {
            let this = me.get(cx);
            Self::on_event(this, cx, event);
            drop(done);
            Ok(())
        });
        let hold = remote(cx, TaskSource::Networking, |_cx, _: Option<()>| Ok(()));
        let events = WebSocketEvents { sender, hold: Mutex::new(Some(hold)) };
        let request = WebSocketRequest { url: url.as_str().to_owned(), origin, top_frame, protocols, agent: None };
        let commands = connector.connect(request, events);
        let key = KEYS.fetch_add(1, Ordering::Relaxed);
        COMMANDS.with_borrow_mut(|c| c.insert(key, commands));
        this.state.with(cx, |s| s.key = Some(key));
        Ok(())
    }

    fn insecure() -> Error {
        Error::Dom {
            name: "SecurityError",
            message: "An insecure WebSocket connection may not be initiated from a page loaded over HTTPS.".into(),
        }
    }

    /// `MixedContentChecker::IsWebSocketAllowed` кадра: смешанный — верхний кадр или свой
    /// (`InWhichFrameIsContentMixed`); разрешён только адрес локальной сети (LNA включена,
    /// небезопасное содержимое по умолчанию запрещено). Сообщение консоли — в обоих случаях.
    fn mixed_content_allowed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, url: &Url) -> bool {
        if address::trustworthy(url) {
            return true;
        }
        let top = top_window(cx, w);
        let mixed = if restricts_mixed(&top.origin_url(cx)) {
            top
        } else if restricts_mixed(&w.origin_url(cx)) {
            w
        } else {
            return true;
        };
        let allowed = local_network_url(url);
        let page = mixed.kurl(cx);
        console_with(if allowed { "warning" } else { "error" }, ConsoleSource::Security, |shown| mixed_text(&shown(page.as_str()), &shown(url.as_str()), allowed));
        allowed
    }
}

/// `CreateConsoleMessageAboutWebSocket`.
fn mixed_text(page: &str, url: &str, allowed: bool) -> String {
    use crate::top_navigation::elided;
    format!(
        "Mixed Content: The page at '{}' was loaded over HTTPS, but attempted to connect to the insecure WebSocket endpoint '{}'. {}",
        elided(page),
        elided(url),
        if allowed {
            "This endpoint should be available via WSS. Insecure access is deprecated."
        } else {
            "This request has been blocked; this endpoint must be available over WSS."
        }
    )
}

fn top_window<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, Window> {
    let mut top = w;
    while let Some(p) = top.parent_window(cx) {
        top = p;
    }
    top
}

/// Аргумент `protocolsOrOptions` (`(DOMString or sequence<DOMString>)`, Blink
/// `ParseGenericConstructorOptions`): объект с `@@iterator` — последовательность, иначе строка.
fn protocols<'s>(cx: &mut Scope<'s, '_>, value: Option<JsValue<'s>>) -> Fallible<Vec<String>> {
    let Some(v) = value else { return Ok(Vec::new()) };
    if v.as_object().is_none() {
        return v.to_string(cx).map(|s| vec![s]).map_err(|e| Error::value(cx, e));
    }
    match untra_bindings::string_sequence(cx, v, "WebSocket", "constructor") {
        // WebIDL §3.2.24 шаг 9: у объекта нет `@@iterator` — не последовательность, строка.
        Err(Error::Type(m)) if m.ends_with("The object must have a callable @@iterator property.") => {
            v.to_string(cx).map(|s| vec![s]).map_err(|e| Error::value(cx, e))
        }
        r => r,
    }
}

impl WebSocketMethods<Dom> for WebSocket {
    /// Blink `DOMWebSocket::Create` и `WebSocketCommon::Connect`.
    fn constructor<'s>(cx: &mut Scope<'s, '_>, url: String, protocols_or_options: Option<JsValue<'s>>) -> Fallible<Gc<'s, Self>> {
        let protocols = protocols(cx, protocols_or_options)?;
        let global = Global::current(cx);
        // `KURL(BaseURL(), url)`: всегда UTF-8, не кодировка документа.
        let mut full = match global {
            Some(g) => {
                let base = g.base_url(cx);
                Url::join(&base, &url)
            }
            None => Url::parse(&url),
        };
        if full.is_valid() {
            if full.protocol_is("http") {
                full.set_protocol("ws");
            } else if full.protocol_is("https") {
                full.set_protocol("wss");
            }
        }
        let syntax = |message: String| Err(Error::Dom { name: "SyntaxError", message });
        if !full.is_valid() {
            return syntax(format!("The URL '{url}' is invalid."));
        }
        if !full.protocol_is("ws") && !full.protocol_is("wss") {
            return syntax(format!(
                "The URL's scheme must be either 'http', 'https', 'ws', or 'wss'. '{}' is not allowed.",
                full.protocol()
            ));
        }
        if full.has_fragment_identifier() {
            return syntax(format!(
                "The URL contains a fragment identifier ('{}'). Fragment identifiers are not allowed in WebSocket URLs.",
                full.fragment_identifier().unwrap_or_default()
            ));
        }
        if let Some(p) = protocols.iter().find(|p| !valid_subprotocol(p)) {
            return syntax(format!("The subprotocol '{}' is invalid.", encode_subprotocol(p)));
        }
        let mut seen = std::collections::HashSet::new();
        if let Some(p) = protocols.iter().find(|p| !seen.insert(p.as_str())) {
            return syntax(format!("The subprotocol '{}' is duplicated.", encode_subprotocol(p)));
        }
        let origin = address::url_origin(&full);
        let this = Gc::new(
            cx,
            WebSocket {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                owner: WeakMember::empty(),
                state: GcCell::new(State {
                    url: full,
                    origin,
                    ready: CONNECTING,
                    protocol: String::new(),
                    extensions: String::new(),
                    blob: true,
                    buffered: 0,
                    consumed: 0,
                    after_close: 0,
                    update_pending: false,
                    channel: false,
                    key: None,
                    counted: false,
                    stopped: false,
                }),
            },
        );
        if let Err(e) = Self::connect(this, cx, global, protocols) {
            this.state.with(cx, |s| s.ready = CLOSED);
            return Err(e);
        }
        Ok(this)
    }

    fn url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.url.as_str().to_owned())
    }

    fn ready_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        this.state.with(cx, |s| s.ready)
    }

    fn buffered_amount<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u64 {
        this.state.with(cx, |s| s.after_close + s.buffered)
    }

    fn extensions<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.extensions.clone())
    }

    fn protocol<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.protocol.clone())
    }

    /// Blink `WebSocketCommon::CloseInternal`.
    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, code: Option<u16>, reason: Option<String>) -> Fallible<()> {
        let reason = reason.unwrap_or_default();
        let mut code = code;
        match code {
            Some(c) if !(c == CLOSE_NORMAL || (CLOSE_USER_MIN..=CLOSE_USER_MAX).contains(&c)) => {
                return Err(Error::Dom {
                    name: "InvalidAccessError",
                    message: format!("The close code must be either 1000, or between 3000 and 4999. {c} is neither."),
                });
            }
            None if !reason.is_empty() => code = Some(CLOSE_NORMAL),
            _ => {}
        }
        if reason.len() > MAX_REASON_BYTES {
            return Err(Error::Dom {
                name: "SyntaxError",
                message: format!("The close reason must not be greater than {MAX_REASON_BYTES} UTF-8 bytes."),
            });
        }
        let ready = this.state.with(cx, |s| s.ready);
        if ready == CLOSING || ready == CLOSED {
            return Ok(());
        }
        this.state.with(cx, |s| s.ready = CLOSING);
        if ready == CONNECTING {
            if this.state.with(cx, |s| s.channel) {
                Self::fail(this, cx, "WebSocket is closed before the connection is established.", "warning");
            }
            return Ok(());
        }
        this.command(cx, WebSocketCommand::Close { code, reason });
        Ok(())
    }

    fn binary_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> BinaryType {
        if this.state.with(cx, |s| s.blob) { BinaryType::Blob } else { BinaryType::Arraybuffer }
    }

    fn set_binary_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: BinaryType) {
        let blob = matches!(value, BinaryType::Blob);
        this.state.with(cx, |s| s.blob = blob);
    }

    fn send<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: String) -> Fallible<()> {
        Self::send_message(this, cx, data.len(), || WebSocketCommand::Text(data))
    }

    fn send_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: Gc<'s, untra_web::Blob>) -> Fallible<()> {
        let len = data.byte_len();
        let read = data.read().map(|b| b.into_owned());
        if Self::accepts(this, cx, len)? {
            match read {
                Ok(bytes) => this.command(cx, WebSocketCommand::Binary(bytes)),
                Err(e) => Self::blob_failed(this, cx, e),
            }
        }
        Ok(())
    }

    fn send_3<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: JsBuffer<'s>) -> Fallible<()> {
        let bytes = data.to_vec(cx);
        Self::send_message(this, cx, bytes.len(), || WebSocketCommand::Binary(bytes))
    }

    fn send_4<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: JsBuffer<'s>) -> Fallible<()> {
        let bytes = data.to_vec(cx);
        Self::send_message(this, cx, bytes.len(), || WebSocketCommand::Binary(bytes))
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl EventTargetMethods<Dom> for WebSocket {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Socket(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Socket(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Socket(this), event)
    }
}

/// Blink `DOMWebSocket::ContextDestroyed`: очередь событий остановлена, канал разорван
/// (открытому сеть шлёт Close 1001), `CLOSED` без событий.
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let Some(held) = w.activity(cx) else { return };
    while let Some(ws) = held.websockets.get(cx, 0) {
        ws.state.with(cx, |s| {
            s.stopped = true;
            s.ready = CLOSED;
        });
        let before = held.websockets.len(cx);
        WebSocket::release_channel(ws, cx);
        if held.websockets.len(cx) == before {
            held.websockets.remove(cx, 0);
        }
    }
}

/// Конец потока воркера: каналы его соединений разорваны, соединитель снят.
pub(crate) fn context_destroyed_worker() {
    set_websocket_connector(None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subprotocol_rules() {
        assert!(valid_subprotocol("chat.v1"));
        assert!(valid_subprotocol("a~!#$%&'*+-.^_`|"));
        for bad in ["", "a b", "a,b", "a/b", "a;b", "a[b", "a{b", "a\"b", "é", "a\u{7f}"] {
            assert!(!valid_subprotocol(bad), "{bad:?}");
        }
        assert_eq!(encode_subprotocol("a b\\\u{1}é\u{1F600}"), "a b\\\\\\u0001\\u00E9\\uD83D\\uDE00");
    }

    #[test]
    fn done_is_called_once() {
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let done = Done(Some(Box::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        })));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        drop(done);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn local_network_hosts() {
        for local in ["ws://10.1.2.3/", "ws://172.31.0.1/", "ws://192.168.1.1/", "ws://169.254.0.1/", "ws://100.64.0.1/", "ws://0.0.0.0/", "ws://printer.local/", "ws://[fd00::1]/", "ws://[fe80::1]/"] {
            assert!(local_network_url(&Url::parse(local)), "{local}");
        }
        for public in ["ws://8.8.8.8/", "ws://172.32.0.1/", "ws://100.128.0.1/", "ws://example.com/", "ws://[2001:4860::1]/", "ws://localx/"] {
            assert!(!local_network_url(&Url::parse(public)), "{public}");
        }
    }

    #[test]
    fn mixed_text_matches_chrome() {
        let url = Url::parse("ws://a.test/s");
        assert_eq!(
            mixed_text("https://p.test/", url.as_str(), false),
            "Mixed Content: The page at 'https://p.test/' was loaded over HTTPS, but attempted to connect to the insecure WebSocket endpoint 'ws://a.test/s'. This request has been blocked; this endpoint must be available over WSS."
        );
    }
}
