//! Каналы сообщений (HTML §9.4–9.5): `MessageChannel`, `MessagePort`, перенос
//! портов и потоков в `postMessage`/`structuredClone`, порты кросс-realm потоков
//! (`untra_web::CrossRealmPort`).
//!
//! Порт — обёртка над концом канала ([`End`]: `event_loop::PortEnd`, ADR 043 п. 5): общая для
//! потоков структура держит очереди обоих концов. Перенос порта («disentangle», Blink
//! `MessagePort::Disentangle`) отвязывает конец от порта (порт «neutered»), конец с очередью
//! уходит в сообщение ([`PostedMessage`], `Send`: окно, воркер), на приёме его берёт новый
//! порт realm получателя (Blink `EntanglePorts`). Закрытие (Blink `close()`) бросает конец и
//! берёт висячий: сцеплённый конец получает отметку разрыва после уже посланных ему
//! сообщений и, дойдя до неё, закрывается сам (Blink `OnConnectionError`); закрытый порт
//! остаётся переносимым (не «neutered»). Брошенное сообщение рвёт сцепление концов в нём.
//!
//! Доставка (Blink `MessagePort::Accept`, задача `kPostedMessage`): по задаче на
//! сообщение, пока порт включён (`start()`, сеттер `onmessage`/`onmessageerror`).
//! Порты пары в одном потоке связаны ссылками (`peer`): задачу ставит сам отправитель, в
//! порядке постановки среди задач окна. Пара в пути или в другом потоке — включённый порт
//! открывает уведомитель своего цикла (`waker`), который держит порт, пока тот сцеплён
//! (Blink `HasPendingActivity`). Задачи ставятся в realm порта: из функции, созданной в нём
//! (вызов функции входит в её контекст), — десериализация и событие там же; снятый realm
//! задачи отбрасывает.

use crate::{Dom, Window, address};
use crate::events::{self, Event, Listeners, Target};
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EventTargetMethods, MessageChannelMethods,
    MessagePortMethods,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use untra_js::event_loop::{self, PortEnd, Received, Sender, TaskSource};
use untra_js::{
    Args, Error, Fallible, Gc, GcCell, JsFunction, JsObject, JsValue, Member, MemberVec,
    Root, Scope, Serialized, Trace, TracedRef, Transferable, Wrappable, WrapperSlot,
};
use untra_web::{ReadableStream, TransformStream, WritableStream};

/// Состояние порта: включён (`start`), закрыт (`close`), задач доставки в очереди.
#[derive(Clone, Copy, Default)]
struct PortState {
    started: bool,
    closed: bool,
    scheduled: usize,
}

#[derive(Trace)]
pub struct MessagePort {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    /// Конец канала; пусто — порт перенесён («neutered»).
    #[no_trace]
    end: GcCell<Option<End>>,
    /// Порт другого конца, если он в этом потоке и связь известна ([`link`]).
    peer: Member<MessagePort>,
    /// Уведомитель цикла: порт включён, а пара в пути или в другом потоке.
    #[no_trace]
    waker: GcCell<Option<Sender<()>>>,
    #[no_trace]
    state: GcCell<PortState>,
    /// Функция realm порта: через неё задачи доставки ставятся в его контекст.
    realm: TracedRef,
    /// Обработчики порта кросс-realm потока (`CrossRealmPort::set_handlers`).
    on_data: TracedRef,
    on_error: TracedRef,
}

/// Конец канала вне кучи: сам конец и место в паре (номер пары и сторона) —
/// по нему порты одной пары находят друг друга в потоке ([`link`]).
struct End {
    raw: PortEnd<PostedMessage>,
    pair: u64,
    side: usize,
}

impl End {
    /// Два сцеплённых конца.
    fn pair() -> (End, End) {
        static PAIRS: AtomicU64 = AtomicU64::new(0);
        let pair = PAIRS.fetch_add(1, Ordering::Relaxed);
        let (a, b) = PortEnd::pair();
        (End { raw: a, pair, side: 0 }, End { raw: b, pair, side: 1 })
    }

    /// Конец без пары (Blink `close()`: «dangling message pipe»): в очереди отметка разрыва.
    fn dangling() -> End {
        End::pair().0
    }
}

/// Сообщение в пути (Blink `BlinkTransferableMessage`): сериализованное значение и
/// перенесённые платформенные объекты по порядку списка переноса. `Send` — между окном и
/// воркером ходит оно же. Брошено без доставки — концы внутри рвут сцепление.
pub struct PostedMessage {
    data: Serialized,
    items: Vec<Item>,
}

impl PostedMessage {
    /// Среди перенесённых портов есть конец пары `pair`.
    fn carries(&self, pair: u64) -> bool {
        self.items.iter().any(|i| matches!(i, Item::Port(Some(e)) if e.pair == pair))
    }
}

/// Перенесённый объект: порт — его конец (`None` — ещё не отвязан, [`disentangle`]);
/// поток — конец канала перекачки (у `TransformStream` — читаемой и записываемой сторон).
enum Item {
    Port(Option<End>),
    Readable(End),
    Writable(End),
    Transform(End, End),
}

/// Принятое сообщение ([`decode`]).
#[derive(Trace)]
pub(crate) struct Message {
    #[no_trace]
    data: Option<Serialized>,
    #[no_trace]
    items: Items,
    /// Порты, созданные приёмом, — для `MessageEvent.ports`.
    ports: MemberVec<MessagePort>,
}

/// Сколько объектов было в списке переноса.
struct Items(usize);

impl Items {
    fn len(&self, _cx: &Scope<'_, '_>) -> usize {
        self.0
    }
}

impl Message {
    /// Ещё одно чтение принятого значения — для другого мира (Blink `MessageEvent::data`:
    /// `UnpackedSerializedScriptValue::Deserialize` при каждом чтении, порты — те же, обёртки —
    /// текущего мира). `None` — повторно не прочитать: перенесены буферы или потоки.
    pub(crate) fn read_again<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<JsValue<'s>> {
        let n = self.ports.len(cx);
        let data = self.data.as_ref().filter(|d| n == self.items.len(cx) && d.to_bytes().is_some())?;
        let mut ports = Vec::with_capacity(n);
        for i in 0..n {
            let p = self.ports.get(cx, i)?;
            ports.push(untra_js::to_js(cx, p));
        }
        Some(data.deserialize_transfer(cx, &ports))
    }
}

fn data_clone_error(message: String) -> Error {
    Error::Dom { name: "DataCloneError", message }
}

/// Новый порт текущего realm на конце `end`.
fn new_port<'s>(cx: &mut Scope<'s, '_>, end: End) -> Fallible<Gc<'s, MessagePort>> {
    let realm = JsFunction::realm_cached(cx, "messagePort.deliver", pump, "", 1).ok_or(Error::Thrown)?;
    let p = Gc::new(
        cx,
        MessagePort {
            wrapper: WrapperSlot::new(),
            listeners: MemberVec::new(),
            end: GcCell::new(Some(end)),
            peer: Member::empty(),
            waker: GcCell::new(None),
            state: GcCell::new(PortState::default()),
            realm: TracedRef::empty(),
            on_data: TracedRef::empty(),
            on_error: TracedRef::empty(),
        },
    );
    p.realm.set(cx, Some(realm.into()));
    Ok(p)
}

/// Обёртка порта в его realm.
fn port_js<'s>(cx: &mut Scope<'s, '_>, port: Gc<'s, MessagePort>) -> JsObject<'s> {
    match port.realm.get(cx).and_then(JsValue::as_object) {
        Some(realm) => untra_js::to_js_in(cx, port, realm),
        None => untra_js::to_js(cx, port),
    }
}

impl MessagePort {
    /// Blink `IsEntangled`: не закрыт и не перенесён.
    fn entangled(&self, cx: &mut Scope<'_, '_>) -> bool {
        !self.state.get(cx).closed && !self.neutered(cx)
    }

    /// Blink `IsNeutered`: перенесён.
    fn neutered(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.end.with(cx, |e| e.is_none())
    }

    /// Сообщений (и отметка разрыва) в очереди порта.
    fn pending(&self, cx: &mut Scope<'_, '_>) -> usize {
        self.end.with(cx, |e| e.as_ref().map_or(0, |e| e.raw.pending()))
    }

    /// Blink `start()`.
    fn enable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if !this.entangled(cx) || this.state.get(cx).started {
            return;
        }
        this.state.with(cx, |s| s.started = true);
        link(cx, this);
        attend(cx, this);
    }

    /// Blink `close()`: незакрытый порт меняет конец на висячий (закрытый порт не
    /// «neutered»: его можно перенести, новый порт закроется сам). Прежний конец брошен:
    /// его очередь уничтожена, сцеплённый получает отметку разрыва.
    fn shut<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let closed = this.state.with(cx, |s| std::mem::replace(&mut s.closed, true));
        if closed || this.neutered(cx) {
            return;
        }
        let peer = unlink(cx, this);
        this.end.set(cx, Some(End::dangling()));
        if let Some(p) = peer {
            attend(cx, p);
        }
    }

    /// HTML «message port post message steps» (Blink `MessagePort::postMessage`).
    pub(crate) fn post<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        message: JsValue<'s>,
        transfer: &[JsObject<'s>],
    ) -> Fallible<()> {
        if !this.entangled(cx) {
            return Ok(());
        }
        let msg = serialize(cx, message, transfer, Some(this))?;
        link(cx, this);
        // Пары нет (разрыв ещё не дошёл; геттер при записи закрыл или перенёс порт):
        // сообщение уничтожено, пары его портов узнают о разрыве.
        let lost = this.end.with(cx, |e| match e {
            // Парный порт в списке переноса своего же порта (HTML «doomed»): сообщение не
            // доставляется — его очередь держала бы сама себя.
            Some(e) if !msg.carries(e.pair) => {
                e.raw.post(msg);
                None
            }
            _ => Some(msg),
        });
        drop(lost);
        if let Some(peer) = this.peer.get(cx) {
            attend(cx, peer);
        }
        Ok(())
    }
}

/// Включённые порты потока с открытым уведомителем: место конца в паре → порт.
type OpenPorts = HashMap<(u64, usize), Weak<Root<MessagePort>>>;

thread_local! {
    /// Включённые порты потока с открытым уведомителем — по месту конца в паре. Порт держит
    /// обработчик канала цикла, здесь — слабая ссылка.
    static OPEN: RefCell<OpenPorts> = RefCell::default();
}

/// Место конца порта в паре.
fn place(cx: &mut Scope<'_, '_>, port: &MessagePort) -> Option<(u64, usize)> {
    port.end.with(cx, |e| e.as_ref().map(|e| (e.pair, e.side)))
}

/// Связывает порт с портом другого конца, если тот включён и ждёт уведомлений в этом же
/// потоке (пара вернулась: перенос внутри окна, в кадр и обратно): дальше задачи ставит
/// отправитель. Выключенному порту задачи не нужны, он свяжется при `start()`.
fn link<'s>(cx: &mut Scope<'s, '_>, port: Gc<'s, MessagePort>) {
    if port.peer.get(cx).is_some() {
        return;
    }
    let Some((pair, side)) = place(cx, &port) else {
        return;
    };
    let Some(open) = OPEN.with_borrow(|m| m.get(&(pair, 1 - side)).and_then(Weak::upgrade)) else {
        return;
    };
    let other = open.get(cx);
    port.peer.set(cx, Some(other));
    other.peer.set(cx, Some(port));
    close_waker(cx, port);
    close_waker(cx, other);
    // Сообщения, уведомления о которых ещё в ящике закрытого канала.
    attend(cx, other);
}

/// Разрывает связь портов пары в потоке: конец порта уходит или закрывается. Бывшая пара —
/// вызывающему.
fn unlink<'s>(cx: &mut Scope<'s, '_>, port: Gc<'s, MessagePort>) -> Option<Gc<'s, MessagePort>> {
    close_waker(cx, port);
    let other = port.peer.get(cx)?;
    port.peer.set(cx, None);
    other.peer.set(cx, None);
    Some(other)
}

fn close_waker<'s>(cx: &mut Scope<'s, '_>, port: Gc<'s, MessagePort>) {
    let Some(waker) = port.waker.with(cx, Option::take) else {
        return;
    };
    if let Some(at) = place(cx, &port) {
        OPEN.with_borrow_mut(|m| m.remove(&at));
    }
    port.end.with(cx, |e| {
        if let Some(e) = e {
            e.raw.set_waker(None);
        }
    });
    drop(waker);
}

/// Порт в обработчике своего канала; обработчик снят (порт закрыт, контекст снят, цикл
/// уничтожен) — запись [`OPEN`] убрана.
struct Open {
    at: (u64, usize),
    port: Rc<Root<MessagePort>>,
}

impl Drop for Open {
    fn drop(&mut self) {
        let _ = OPEN.try_with(|m| {
            let mut m = m.borrow_mut();
            if m.get(&self.at).is_some_and(|w| std::ptr::eq(w.as_ptr(), Rc::as_ptr(&self.port))) {
                m.remove(&self.at);
            }
        });
    }
}

/// Задачи доставки для сообщений очереди без задачи — в realm порта
/// (и уведомитель, если пара не в этом потоке).
fn attend<'s>(cx: &mut Scope<'s, '_>, port: Gc<'s, MessagePort>) {
    let st = port.state.get(cx);
    if !st.started || st.closed || port.neutered(cx) {
        return;
    }
    let alone = port.peer.get(cx).is_none() && port.waker.with(cx, |w| w.is_none());
    if !alone && port.pending(cx) <= st.scheduled {
        return;
    }
    let Some(f) = port.realm.get(cx).and_then(JsValue::as_function) else {
        return;
    };
    let target = port_js(cx, port);
    let undefined = JsValue::undefined(cx);
    // Исключения у функции нет: она только ставит задачи.
    let _ = f.call(cx, undefined, &[target.into()]);
}

/// Функция realm порта (ключ `messagePort.deliver`): задачи доставки и уведомитель в
/// текущем контексте — контексте функции.
fn pump<'s>(cx: &mut Scope<'s, '_>, args: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(port) = args.get(0).downcast::<MessagePort>(cx)
        && let Some(at) = place(cx, &port)
    {
        let pending = port.pending(cx);
        let scheduled = port.state.get(cx).scheduled;
        for _ in scheduled..pending {
            let root = Root::new(port);
            event_loop::post_task(cx, TaskSource::DomManipulation, move |cx| {
                let port = root.get(cx);
                port.state.with(cx, |s| s.scheduled = s.scheduled.saturating_sub(1));
                deliver(cx, port);
                Ok(())
            });
        }
        port.state.with(cx, |s| s.scheduled = s.scheduled.max(pending));
        if port.peer.get(cx).is_none() && port.waker.with(cx, |w| w.is_none()) {
            let open = Open { at, port: Rc::new(Root::new(port)) };
            OPEN.with_borrow_mut(|m| m.insert(at, Rc::downgrade(&open.port)));
            let waker = event_loop::channel(cx, TaskSource::DomManipulation, move |cx, ()| {
                let port = open.port.get(cx);
                // Сообщение со своей задачей доставит она.
                if port.pending(cx) > port.state.get(cx).scheduled {
                    deliver(cx, port);
                }
                Ok(())
            });
            port.waker.set(cx, Some(waker.clone()));
            port.end.with(cx, |e| {
                if let Some(e) = e {
                    e.raw.set_waker(Some(waker));
                }
            });
        }
    }
    Ok(JsValue::undefined(cx))
}

/// Первое сообщение очереди — событием или обработчику потока.
fn deliver<'s>(cx: &mut Scope<'s, '_>, port: Gc<'s, MessagePort>) {
    if port.state.get(cx).closed {
        return;
    }
    let posted = match port.end.with(cx, |e| e.as_ref().and_then(|e| e.raw.recv())) {
        None => return,
        Some(Received::Disconnected) => {
            // Разрыв сцепления (Blink `OnConnectionError` → `close()`).
            MessagePort::shut(port, cx);
            return;
        }
        Some(Received::Message(m)) => m,
    };
    let decoded = decode(cx, posted);
    if let (Some(on_data), Some(on_error)) = (
        port.on_data.get(cx).and_then(JsValue::as_function),
        port.on_error.get(cx).and_then(JsValue::as_function),
    ) {
        let undefined = JsValue::undefined(cx);
        let r = match decoded {
            Ok((data, _)) => on_data.call_caught(cx, undefined, &[data]),
            Err(_) => on_error.call_caught(cx, undefined, &[]),
        };
        if let Err(c) = r {
            event_loop::report_caught(cx, c);
        }
        return;
    }
    let event = received_event(cx, decoded, String::new(), None);
    events::dispatch(cx, Target::Port(port), event, None);
}

/// Событие доставки: `message` с принятым значением и портами, отказ приёма — `messageerror`
/// с теми же `origin` и `source`.
pub(crate) fn received_event<'s>(
    cx: &mut Scope<'s, '_>,
    decoded: Fallible<(JsValue<'s>, Gc<'s, Message>)>,
    origin: String,
    source: Option<Target<'s>>,
) -> Gc<'s, Event> {
    match decoded {
        Ok((data, msg)) => {
            let e = Event::message(cx, "message", data, origin, source, Some(&msg.ports));
            e.set_received(cx, msg);
            e
        }
        Err(_) => {
            let null = JsValue::null(cx);
            Event::message(cx, "messageerror", null, origin, source, None)
        }
    }
}

/// Канал перекачки потока: порт этого realm (JS-значение) и конец, уходящий в клон.
fn stream_pipe<'s>(cx: &mut Scope<'s, '_>) -> Fallible<(JsValue<'s>, End)> {
    let (local, remote) = End::pair();
    let port = new_port(cx, local)?;
    Ok((port_js(cx, port).into(), remote))
}

/// Объекты списка переноса — платформенные (не `ArrayBuffer`), по порядку.
fn hosts<'s>(cx: &mut Scope<'s, '_>, transfer: &[JsObject<'s>]) -> Vec<untra_js::AnyGc<'s>> {
    transfer.iter().filter_map(|o| JsValue::from(*o).as_any_gc(cx)).collect()
}

/// HTML «StructuredSerializeWithTransfer» с шагами переноса платформенных объектов
/// (Blink `SerializeMessageByMove`, затем `DisentanglePorts`): `ArrayBuffer`
/// отсоединяются, потоки перекачиваются через новые каналы, порты отвязываются.
/// `source` — порт-отправитель (его в списке быть не может).
pub(crate) fn serialize<'s>(
    cx: &mut Scope<'s, '_>,
    value: JsValue<'s>,
    transfer: &[JsObject<'s>],
    source: Option<Gc<'s, MessagePort>>,
) -> Fallible<PostedMessage> {
    let mut msg = serialize_value(cx, value, transfer)?;
    disentangle(cx, &mut msg, transfer, source)?;
    Ok(msg)
}

/// Первая часть [`serialize`] (Blink `SerializeMessageByMove`): значение, `ArrayBuffer`
/// отсоединены, потоки перекачиваются; места портов — записи без конца до [`disentangle`].
fn serialize_value<'s>(
    cx: &mut Scope<'s, '_>,
    value: JsValue<'s>,
    transfer: &[JsObject<'s>],
) -> Fallible<PostedMessage> {
    let data = Serialized::serialize_transfer(cx, value, transfer)?;
    let hosts = hosts(cx, transfer);
    let mut msg = PostedMessage { data, items: Vec::new() };
    // Потоки — при записи значения (Blink `WriteDOMObject`), до проверок портов;
    // место порта — запись без конца до отвязки.
    transfer_streams(cx, &mut msg, &hosts)?;
    Ok(msg)
}

/// Вторая часть [`serialize`] (Blink `DisentanglePorts`): проверки портов списка и их
/// отвязка в записи сообщения. Отказ — сообщение уничтожено.
fn disentangle<'s>(
    cx: &mut Scope<'s, '_>,
    msg: &mut PostedMessage,
    transfer: &[JsObject<'s>],
    source: Option<Gc<'s, MessagePort>>,
) -> Fallible<()> {
    let hosts = hosts(cx, transfer);
    // Порты списка — по порядку среди портов (Blink `transferables.message_ports`).
    let ports = || hosts.iter().filter_map(|h| h.downcast::<MessagePort>());
    let fail = if let Some(i) = ports().position(|p| source.is_some_and(|s| Gc::ptr_eq(s, p))) {
        Some(format!("Port at index {i} contains the source port."))
    } else {
        ports().position(|p| p.neutered(cx)).map(|i| format!("Port at index {i} is already neutered."))
    };
    if let Some(text) = fail {
        return Err(data_clone_error(text));
    }
    // Blink `DisentanglePorts`: конец уходит в запись порта. Пара в этом потоке остаётся
    // одна: включённая — ждёт уведомлений.
    let slots = msg.items.iter_mut().filter_map(|i| match i {
        Item::Port(end) => Some(end),
        _ => None,
    });
    for (p, slot) in ports().zip(slots) {
        let peer = unlink(cx, p);
        *slot = p.end.with(cx, Option::take);
        if let Some(peer) = peer {
            attend(cx, peer);
        }
    }
    Ok(())
}

/// Записи списка переноса по порядку: потоки перекачиваются через новые каналы
/// (запись — до переноса: при отказе её конец разрывается вместе с сообщением).
fn transfer_streams<'s>(cx: &mut Scope<'s, '_>, msg: &mut PostedMessage, hosts: &[untra_js::AnyGc<'s>]) -> Fallible<()> {
    for h in hosts {
        if let Some(s) = h.downcast::<ReadableStream>() {
            let (lp, remote) = stream_pipe(cx)?;
            msg.items.push(Item::Readable(remote));
            untra_web::transfer_readable(cx, s, lp)?;
        } else if let Some(s) = h.downcast::<WritableStream>() {
            let (lp, remote) = stream_pipe(cx)?;
            msg.items.push(Item::Writable(remote));
            untra_web::transfer_writable(cx, s, lp)?;
        } else if let Some(s) = h.downcast::<TransformStream>() {
            let (rp, r_remote) = stream_pipe(cx)?;
            let (wp, w_remote) = stream_pipe(cx)?;
            msg.items.push(Item::Transform(r_remote, w_remote));
            untra_web::transfer_transform(cx, s, rp, wp)?;
        } else if h.downcast::<MessagePort>().is_some() {
            msg.items.push(Item::Port(None));
        }
    }
    Ok(())
}

/// HTML «StructuredDeserializeWithTransfer» в текущем realm (Blink `EntanglePorts`,
/// `ReadableStream::Deserialize`): значение и принятое сообщение с новыми портами списка
/// переноса. Отказ — сообщение уничтожено, уже созданные порты закрыты.
pub(crate) fn decode<'s>(cx: &mut Scope<'s, '_>, posted: PostedMessage) -> Fallible<(JsValue<'s>, Gc<'s, Message>)> {
    let made = Gc::new(cx, Made { ports: MemberVec::new() });
    let r = receive(cx, posted, made);
    if r.is_err() {
        for i in 0..made.ports.len(cx) {
            if let Some(p) = made.ports.get(cx, i) {
                MessagePort::shut(p, cx);
            }
        }
    }
    r
}

/// Порты, созданные одним приёмом, с портами перекачки потоков: при отказе [`decode`] их
/// закрывает.
#[derive(Trace)]
struct Made {
    ports: MemberVec<MessagePort>,
}

/// Тело [`decode`]; `made` — все созданные порты.
fn receive<'s>(
    cx: &mut Scope<'s, '_>,
    posted: PostedMessage,
    made: Gc<'s, Made>,
) -> Fallible<(JsValue<'s>, Gc<'s, Message>)> {
    let msg = Gc::new(cx, Message { data: Some(posted.data), items: Items(posted.items.len()), ports: MemberVec::new() });
    let mut received = Vec::with_capacity(posted.items.len());
    let port = |cx: &mut Scope<'s, '_>, end: End| -> Fallible<Gc<'s, MessagePort>> {
        let p = new_port(cx, end)?;
        made.ports.push(cx, p);
        Ok(p)
    };
    for item in posted.items {
        let obj = match item {
            // Запись без конца — объект не прочитать (Blink `ReadDOMObject` без объекта).
            Item::Port(None) => return Err(data_clone_error("Unable to deserialize cloned data.".into())),
            Item::Port(Some(end)) => {
                let p = port(cx, end)?;
                msg.ports.push(cx, p);
                port_js(cx, p)
            }
            Item::Readable(end) => {
                let p = port(cx, end)?;
                let pj = port_js(cx, p);
                let s = untra_web::receive_readable(cx, pj.into())?;
                untra_js::to_js(cx, s)
            }
            Item::Writable(end) => {
                let p = port(cx, end)?;
                let pj = port_js(cx, p);
                let s = untra_web::receive_writable(cx, pj.into())?;
                untra_js::to_js(cx, s)
            }
            Item::Transform(readable, writable) => {
                let r = port(cx, readable)?;
                let rj = port_js(cx, r);
                let w = port(cx, writable)?;
                let wj = port_js(cx, w);
                let s = untra_web::receive_transform(cx, rj.into(), wj.into())?;
                untra_js::to_js(cx, s)
            }
        };
        received.push(obj);
    }
    let value = match &msg.data {
        Some(data) => data.deserialize_transfer(cx, &received),
        None => JsValue::null(cx),
    };
    Ok((value, msg))
}

/// HTML `structuredClone(value, { transfer })` (Blink `UniversalGlobalScope::structuredClone`).
pub(crate) fn structured_clone<'s>(
    cx: &mut Scope<'s, '_>,
    value: JsValue<'s>,
    transfer: &[JsObject<'s>],
) -> Fallible<JsValue<'s>> {
    let msg = serialize(cx, value, transfer, None)?;
    Ok(decode(cx, msg)?.0)
}

/// Происхождение для проверки `targetOrigin` (HTML «same origin»): непрозрачное — по
/// тождеству, кортеж — по сериализации, как [`Window::same_origin`].
#[derive(Clone, PartialEq, Eq)]
enum OriginKey {
    Opaque(u64),
    Tuple(String),
}

impl OriginKey {
    fn of(cx: &mut Scope<'_, '_>, w: &Window) -> OriginKey {
        match w.opaque(cx) {
            Some(n) => OriginKey::Opaque(n),
            None => OriginKey::Tuple(address::document_origin(&w.origin_url(cx))),
        }
    }
}

/// Blink `PostMessageHelper::GetTargetOrigin`: `"/"` — происхождение `source`, `"*"` —
/// любое (`None`), иначе — происхождение разобранного URL; ошибка разбора или
/// непрозрачное происхождение (`SecurityOrigin::CreateFromString`) — `SyntaxError`.
fn target_origin(cx: &mut Scope<'_, '_>, source: &Window, s: &str) -> Fallible<Option<OriginKey>> {
    match s {
        "/" => return Ok(Some(OriginKey::of(cx, source))),
        "*" => return Ok(None),
        _ => {}
    }
    let u = untra_url::Url::parse(s);
    match u {
        // `file:` у Blink — кортеж, а не непрозрачное (`Origin::from_url`).
        u if u.is_valid() && !untra_url::Origin::from_url(&u).is_opaque() => {
            Ok(Some(OriginKey::Tuple(address::url_origin(&u))))
        }
        _ => Err(Error::Dom {
            name: "SyntaxError",
            message: format!("Invalid target origin '{s}' in a call to 'postMessage'."),
        }),
    }
}

/// Blink `PostMessageHelper::MapStringToDelegatedCapability` (окно, не service worker) и
/// проверки `DOMWindow::DoPostMessage` для `delegate`: поддержаны `payment`, `fullscreen`,
/// `display-capture` (делегирование `digital-credentials-*` и `popup` в Chrome 157
/// выключено); цель `"*"` — отказ; иначе — отказ, как без временной активации пользователя
/// (`LocalFrame::HasTransientUserActivation` здесь не проверяется).
fn check_delegate(delegate: &str, any_origin: bool) -> Fallible<()> {
    let supported = delegate
        .split(' ')
        .any(|c| matches!(c, "payment" | "fullscreen" | "display-capture"));
    if !supported {
        return Err(Error::Dom {
            name: "NotSupportedError",
            message: format!("Delegation of '{delegate}' is not supported."),
        });
    }
    let message = if any_origin {
        "Delegation to target origin '*' is not allowed."
    } else {
        "Delegation is not allowed without transient user activation."
    };
    Err(Error::Dom { name: "NotAllowedError", message: message.into() })
}

/// HTML § 9.3.3 «window post message steps» (Blink `DOMWindow::postMessage` →
/// `DoPostMessage` → `LocalDOMWindow::SchedulePostMessage`) для окна `target`.
/// Отправитель — окно incumbent realm (`origin` события — сериализация его
/// происхождения, `source` — оно). Порядок Blink: сериализация с переносом, окно не
/// показано в кадре — сообщение уничтожено без ошибки, `targetOrigin`, отвязка портов,
/// `delegate`. Задача доставки — в текущем realm (realm метода — realm `target`).
pub(crate) fn window_post<'s>(
    cx: &mut Scope<'s, '_>,
    target: Gc<'s, Window>,
    message: JsValue<'s>,
    target_origin_text: &str,
    transfer: &[JsObject<'s>],
    delegate: Option<&str>,
) -> Fallible<()> {
    let incumbent = untra_js::incumbent_global(cx).and_then(|g| g.downcast::<Window>());
    let mut msg = serialize_value(cx, message, transfer)?;
    // Blink `IsCurrentlyDisplayedInFrame`: кадр снят или окно заменено навигацией.
    // Без incumbent-окна (его прокси отсоединён или переиспользован, SPEC `untra-js`)
    // отправителя нет: сообщение уничтожено.
    let Some(source) = incumbent.filter(|_| !target.is_closed(cx)) else {
        return Ok(());
    };
    let intended = target_origin(cx, &source, target_origin_text)?;
    disentangle(cx, &mut msg, transfer, None)?;
    if let Some(d) = delegate {
        check_delegate(d, intended.is_none())?;
    }
    let origin = source.origin_text(cx);
    let (target, source) = (Root::new(target), Root::new(source));
    event_loop::post_task(cx, TaskSource::DomManipulation, move |cx| {
        let (target, source) = (target.get(cx), source.get(cx));
        deliver_to_window(cx, target, source, msg, origin, intended);
        Ok(())
    });
    Ok(())
}

/// Blink `LocalDOMWindow::DispatchPostMessage` + `DispatchMessageEventWithOriginCheck`:
/// окно не показано в кадре или происхождение не то, что задал `targetOrigin`, —
/// сообщение уничтожено (пары его портов узнают о разрыве); иначе приём в текущем realm
/// и `message` (отказ приёма — `messageerror` с тем же `origin` и `source`).
fn deliver_to_window<'s>(
    cx: &mut Scope<'s, '_>,
    target: Gc<'s, Window>,
    source: Gc<'s, Window>,
    msg: PostedMessage,
    origin: String,
    intended: Option<OriginKey>,
) {
    let mismatch = intended.is_some_and(|o| o != OriginKey::of(cx, &target));
    if target.is_closed(cx) || mismatch {
        return;
    }
    let decoded = decode(cx, msg);
    let event = received_event(cx, decoded, origin, Some(Target::Window(source)));
    events::dispatch(cx, Target::Window(target), event, None);
}

impl Wrappable for MessagePort {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "MessagePort"
    }
}

impl Transferable for MessagePort {
    /// Blink `ExtractTransferable`: текст повтора порта.
    fn duplicate_message(&self, index: usize) -> String {
        format!("Message port at index {index} is a duplicate of an earlier port.")
    }
}

impl MessagePortMethods<Dom> for MessagePort {
    /// `postMessage(message, transfer)`.
    fn post_message<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        message: JsValue<'s>,
        transfer: Vec<JsObject<'s>>,
    ) -> Fallible<()> {
        MessagePort::post(this, cx, message, &transfer)
    }
    /// `postMessage(message, options)`.
    fn post_message_2<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        message: JsValue<'s>,
        options: untra_bindings::PostMessageOptions<'s>,
    ) -> Fallible<()> {
        MessagePort::post(this, cx, message, &options.base.transfer)
    }
    fn start<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        MessagePort::enable(this, cx);
    }
    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        MessagePort::shut(this, cx);
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    /// Blink `setOnmessage`/`setOnmessageerror`: обработчик, затем `start()` (и для `null`).
    fn set_event_handler<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: &'static str,
        value: Option<JsObject<'s>>,
    ) {
        events::set_event_handler(cx, &this.listeners, name, value);
        if matches!(name, "onmessage" | "onmessageerror") {
            MessagePort::enable(this, cx);
        }
    }
}

impl EventTargetMethods<Dom> for MessagePort {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Port(this), type_, listener, options);
    }
    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Port(this), &type_, listener, options);
    }
    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, crate::Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Port(this), event)
    }
}

/// HTML §9.4.3 `MessageChannel`: два сцеплённых порта текущего realm.
#[derive(Trace)]
pub struct MessageChannel {
    wrapper: WrapperSlot,
    port1: Member<MessagePort>,
    port2: Member<MessagePort>,
}

impl Wrappable for MessageChannel {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "MessageChannel"
    }
}

impl MessageChannelMethods<Dom> for MessageChannel {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        let (a, b) = End::pair();
        let port1 = new_port(cx, a)?;
        let port2 = new_port(cx, b)?;
        port1.peer.set(cx, Some(port2));
        port2.peer.set(cx, Some(port1));
        let c = Gc::new(cx, MessageChannel { wrapper: WrapperSlot::new(), port1: Member::empty(), port2: Member::empty() });
        c.port1.set(cx, Some(port1));
        c.port2.set(cx, Some(port2));
        Ok(c)
    }
    fn port1<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, MessagePort> {
        this.port1.get(cx).expect("порт канала")
    }
    fn port2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, MessagePort> {
        this.port2.get(cx).expect("порт канала")
    }
}

/// Порты кросс-realm потоков (`untra_web::set_cross_realm_port`): тот же
/// `MessagePort`, обработчики потока зовутся с данными сообщения.
pub(crate) struct StreamPorts;

impl untra_web::CrossRealmPort for StreamPorts {
    fn post_message<'s>(&self, cx: &mut Scope<'s, '_>, port: JsValue<'s>, message: JsValue<'s>) -> Fallible<()> {
        match port.downcast::<MessagePort>(cx) {
            Some(p) => MessagePort::post(p, cx, message, &[]),
            None => Ok(()),
        }
    }
    fn set_handlers<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        port: JsValue<'s>,
        on_message: JsFunction<'s>,
        on_messageerror: JsFunction<'s>,
    ) {
        let Some(p) = port.downcast::<MessagePort>(cx) else {
            return;
        };
        p.on_data.set(cx, Some(on_message.into()));
        p.on_error.set(cx, Some(on_messageerror.into()));
        MessagePort::enable(p, cx);
    }
    fn close<'s>(&self, cx: &mut Scope<'s, '_>, port: JsValue<'s>) {
        if let Some(p) = port.downcast::<MessagePort>(cx) {
            MessagePort::shut(p, cx);
        }
    }
}
