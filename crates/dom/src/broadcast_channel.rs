// Перенесено из Chromium 157.0.8103.78: third_party/blink/renderer/modules/broadcastchannel/
// broadcast_channel.cc (Copyright 2016 The Chromium Authors), content/browser/broadcast_channel/
// broadcast_channel_service.cc (Copyright 2016 The Chromium Authors) и
// content/browser/renderer_host/render_frame_host_impl.cc (`CalculateStorageKey`). Use of this
// source code is governed by a BSD-style license that can be found in the LICENSE file
// (third_party/chromium-data/LICENSE).

//! HTML §9.6 `BroadcastChannel`: сообщения между объектами с одним ключом хранения и именем.
//!
//! Шина потока ([`Bus`], браузерная сторона Blink — `BroadcastChannelService`): записи каналов в
//! порядке создания (multimap по ключу хранения и имени). `postMessage` клонирует значение
//! (`SerializedScriptValue::Serialize`, без переноса) и отдаёт копию каждой записи с тем же
//! ключом, кроме своей. Запись доставляет через межпотоковый канал цикла событий
//! ([`event_loop::channel`]): задача источника DOM manipulation в realm конструктора; снятый
//! realm (кадр снят, документ заменён) сообщения отбрасывает. Задача у закрытого канала ничего
//! не делает (Blink: `close()` отвязывает приёмник Mojo, уже пришедшие сообщения пропадают).
//!
//! Ключ — Blink `StorageKey` окна (`CalculateStorageKey`): происхождение, сайт верхнего кадра и
//! бит цепочки предков (есть предок другого сайта); непрозрачное происхождение — только с самим
//! собой. У воркера — его происхождение (шина воркера — своя на поток, см. SPEC).

use crate::Dom;
use crate::Window;
use crate::events::{self, Event, Listeners, Target};
use crate::worker::{self, WorkerScope};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, BroadcastChannelMethods, EventTargetMethods,
};
use untra_js::event_loop::{self, Sender, TaskSource};
use untra_js::{
    Error, Fallible, Gc, GcCell, JsObject, JsValue, Member, MemberVec, Root, Scope, Serialized, Trace, Wrappable,
    WrapperSlot,
};

/// Клон сообщения в пути к одному получателю (Blink `BlinkCloneableMessage`).
struct Envelope {
    data: Serialized,
    /// Поток отправителя — граница кластера агентов (окна и кадры одного потока — один кластер).
    thread: ThreadId,
    /// Blink `IsLockedToAgentCluster`: клон держит модули WebAssembly или общую память.
    locked: bool,
}

/// Запись шины (Blink `BroadcastChannelService::Connection`).
struct Entry {
    id: u64,
    key: String,
    name: String,
    sender: Sender<Envelope>,
}

/// Шина каналов (Blink `BroadcastChannelService::connections_`): записи в порядке создания.
#[derive(Default)]
struct Bus {
    next: u64,
    entries: Vec<Entry>,
}

type SharedBus = Arc<Mutex<Bus>>;

thread_local! {
    /// Шина потока: окно, его кадры и всё, что исполняется на потоке страницы.
    static BUS: SharedBus = SharedBus::default();
}

fn lock(bus: &SharedBus) -> std::sync::MutexGuard<'_, Bus> {
    bus.lock().unwrap_or_else(|e| e.into_inner())
}

/// Подключение канала к шине; снятие (закрытие, сбор объекта) убирает запись
/// (Blink `UnregisterConnection` по разрыву соединения).
struct Connection {
    bus: SharedBus,
    id: u64,
    key: String,
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Запись (с ручкой цикла) освобождается вне блокировки шины.
        let removed = {
            let mut b = lock(&self.bus);
            b.entries.iter().position(|e| e.id == self.id).map(|i| b.entries.remove(i))
        };
        drop(removed);
    }
}

#[derive(Trace)]
pub struct BroadcastChannel {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    #[no_trace]
    name: String,
    /// Сериализация происхождения контекста — `origin` событий (Blink `context->GetSecurityOrigin()`).
    #[no_trace]
    origin: String,
    /// Окно контекста (у воркера — нет): снятый кадр — канал отключён (Blink `ContextDestroyed`).
    owner: Member<Window>,
    /// Blink `explicitly_closed_`.
    #[no_trace]
    closed: GcCell<bool>,
    /// Blink `receiver_.is_bound()`: `None` — не подключён или отключён.
    #[no_trace]
    conn: RefCell<Option<Connection>>,
}

impl BroadcastChannel {
    /// Blink `CloseInternal`.
    fn disconnect(&self) {
        let c = self.conn.borrow_mut().take();
        drop(c);
    }

    /// Окно контекста канала (у воркера — нет): realm обёрток его событий.
    pub(crate) fn owner<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, Window>> {
        self.owner.get(cx)
    }

    /// Подключён: соединение есть, кадр окна не снят (иначе — отключение, как `ContextDestroyed`).
    fn bound(&self, cx: &mut Scope<'_, '_>) -> bool {
        if self.owner.get(cx).is_some_and(|w| w.is_closed(cx)) {
            self.disconnect();
        }
        self.conn.borrow().is_some()
    }
}

/// Сайт окна (`net::SchemefulSite`): схема и регистрируемый домен хоста (у IP-адреса и хоста
/// без реестра — сам хост); непрозрачное происхождение — по номеру.
fn site(cx: &mut Scope<'_, '_>, w: Gc<'_, Window>) -> String {
    if let Some(n) = w.opaque(cx) {
        return format!("opaque {n}");
    }
    let url = w.origin_url(cx);
    let host = url.host().to_ascii_lowercase();
    let registrable = w.cookie_store().and_then(|s| crate::submission::registrable_domain(&**s, &host));
    format!("{}//{}", url.protocol(), registrable.unwrap_or(host))
}

/// Ключ хранения окна (Blink `RenderFrameHostImpl::CalculateStorageKey` без nonce): непрозрачное
/// происхождение — только оно само; иначе происхождение, сайт верхнего кадра и бит цепочки
/// предков (`kCrossSite`, если кадр или кто-то из предков другого сайта, чем верхний).
pub(crate) fn window_key<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> String {
    if let Some(n) = w.opaque(cx) {
        return format!("opaque {n}");
    }
    let origin = w.origin_text(cx);
    let top = crate::submission::top(cx, w);
    let top_site = site(cx, top);
    let mut cross = top.opaque(cx).is_some();
    let mut cur = Some(w);
    while let Some(x) = cur
        && !cross
    {
        cross = site(cx, x) != top_site;
        cur = x.parent_window(cx);
    }
    format!("{origin} {top_site} {}", if cross { "cross-site" } else { "same-site" })
}

/// Ключ воркера: его происхождение (непрозрачное — своё на глобальный объект).
fn worker_key(scope: Gc<'_, WorkerScope>) -> String {
    match scope.origin() {
        o if o == "null" => format!("opaque worker {:p}", &*scope),
        o => o,
    }
}

/// Задача доставки (Blink `BroadcastChannel::OnMessage`): закрытому или отключённому — ничего;
/// клон, запертый в чужом кластере агентов, — `messageerror`.
fn deliver<'s>(cx: &mut Scope<'s, '_>, ch: Gc<'s, BroadcastChannel>, env: Envelope) {
    if !ch.bound(cx) {
        return;
    }
    let origin = ch.origin.clone();
    let event = if env.locked && env.thread != thread::current().id() {
        let null = JsValue::null(cx);
        Event::message(cx, "messageerror", null, origin, None, None)
    } else {
        let data = env.data.deserialize(cx);
        Event::message(cx, "message", data, origin, None, None)
    };
    events::dispatch(cx, Target::Broadcast(ch), event, None);
}

impl Wrappable for BroadcastChannel {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "BroadcastChannel"
    }
}

impl BroadcastChannelMethods<Dom> for BroadcastChannel {
    /// Blink `BroadcastChannel::Create` и конструктор: кадр снят или воркер закрывается —
    /// канал без подключения (`postMessage` молча ничего не делает).
    fn constructor<'s>(cx: &mut Scope<'s, '_>, name: String) -> Fallible<Gc<'s, Self>> {
        let (owner, origin, key, live) = if let Some(scope) = worker::current_scope(cx) {
            (None, scope.origin(), worker_key(scope), !scope.is_closing())
        } else {
            let w = crate::node::current_window(cx).ok_or(Error::Thrown)?;
            let live = !w.is_closed(cx);
            (Some(w), w.origin_text(cx), window_key(cx, w), live)
        };
        let ch = Gc::new(
            cx,
            BroadcastChannel {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                name,
                origin,
                owner: Member::empty(),
                closed: GcCell::new(false),
                conn: RefCell::new(None),
            },
        );
        ch.owner.set(cx, owner);
        if !live {
            return Ok(ch);
        }
        let root = Root::new(ch);
        let sender = event_loop::channel(cx, TaskSource::DomManipulation, move |cx, env: Envelope| {
            let ch = root.get(cx);
            deliver(cx, ch, env);
            Ok(())
        });
        let bus = BUS.with(Arc::clone);
        let id = {
            let mut b = lock(&bus);
            b.next += 1;
            let id = b.next;
            b.entries.push(Entry { id, key: key.clone(), name: ch.name.clone(), sender });
            id
        };
        *ch.conn.borrow_mut() = Some(Connection { bus, id, key });
        Ok(ch)
    }

    fn name<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.name.clone()
    }

    /// Blink `postMessage` → `PostMessageInternal`; шина — `ReceivedMessageOnConnection`.
    fn post_message<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, message: JsValue<'s>) -> Fallible<()> {
        if !this.bound(cx) {
            if this.closed.get(cx) {
                return Err(Error::Dom { name: "InvalidStateError", message: "Channel is closed".into() });
            }
            return Ok(());
        }
        if worker::current_scope(cx).is_some_and(|s| s.is_closing()) {
            return Ok(());
        }
        let data = Serialized::serialize(cx, message, false)?;
        // Геттер значения мог закрыть канал или снять кадр (Blink `ContextDestroyed` отвязывает приёмник).
        if !this.bound(cx) {
            return Ok(());
        }
        let targets: Vec<Sender<Envelope>> = {
            let conn = this.conn.borrow();
            let Some(conn) = conn.as_ref() else {
                return Ok(());
            };
            let b = lock(&conn.bus);
            b.entries
                .iter()
                .filter(|e| e.id != conn.id && e.key == conn.key && e.name == this.name)
                .map(|e| e.sender.clone())
                .collect()
        };
        let locked = data.to_bytes().is_none();
        let thread = thread::current().id();
        for s in targets {
            s.send(Envelope { data: data.clone(), thread, locked });
        }
        Ok(())
    }

    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.closed.set(cx, true);
        this.disconnect();
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: &'static str,
        value: Option<JsObject<'s>>,
    ) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl EventTargetMethods<Dom> for BroadcastChannel {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Broadcast(this), type_, listener, options);
    }
    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Broadcast(this), &type_, listener, options);
    }
    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, crate::Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Broadcast(this), event)
    }
}
