//! Передача потоков (Streams §8.2 «Transferable streams»): кросс-realm перекачка через
//! сцеплённую пару портов. Порт Blink `transferable_streams.cc` и
//! `ReadableStream::Serialize/Deserialize`, `WritableStream::Serialize/Deserialize`,
//! `SerializedScriptValue::TransferTransformStreams` (тег — `versions.toml`).
//!
//! Порт сообщений (`MessagePort`) живёт в платформе: сериализацию сообщения, очередь
//! порта и доставку задачами цикла даёт [`CrossRealmPort`] (ставится [`set_cross_realm_port`]).
//! Сообщение — объект `{t, v}`: `t` — номер вида (`Pull` 0, `Chunk` 1, `Close` 2,
//! `Error` 3, как `MessageType` Blink), `v` — значение. Состояние потока — в его
//! контроллере (`cross_realm`), алгоритмы и обработчики порта — встроенные функции Rust
//! с обёрткой контроллера в данных.

use super::pipe;
use super::readable::{ReadableStream, ReadableStreamDefaultController, create_readable};
use super::transform::TransformStream;
use super::writable::{WritableStream, WritableStreamDefaultController, create_writable};
use super::{exception, new_promise, rejected, resolve_undefined, resolved};
use std::cell::RefCell;
use std::rc::Rc;
use untra_js::{
    Args, Error, Fallible, Gc, JsFunction, JsObject, JsValue, NativeFn, Scope, ScriptPromise,
    Trace, TracedPromise, TracedRef, Transferable, ValueKind, to_js,
};

/// Порт сообщений, через который идёт перекачка переданного потока (HTML `MessagePort`,
/// сцеплённый с портом другого realm). Порт — JS-значение платформы (обёртка её
/// `MessagePort`); его создаёт и сцепляет платформа при передаче, держит — состояние
/// потока. Обработчики зовутся задачами цикла событий порта.
pub trait CrossRealmPort {
    /// HTML «message port post message steps» с пустым списком передачи: `message`
    /// сериализуется («StructuredSerializeWithTransfer») и ставится в очередь сцеплённого
    /// порта. Ошибка сериализации (`DataCloneError` — `Error::Dom`, исключение геттера —
    /// `Error::Thrown`/`Error::Value`) — `Err`; закрытый или несцеплённый порт — `Ok`
    /// (сообщение теряется).
    fn post_message<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        port: JsValue<'s>,
        message: JsValue<'s>,
    ) -> Fallible<()>;
    /// Обработчики `message` и `messageerror` порта (как `setOnmessage`/`setOnmessageerror`
    /// Blink; включает очередь порта). `on_message` зовётся с данными сообщения
    /// (`MessageEvent.data`, десериализованными в realm порта) первым аргументом,
    /// `on_messageerror` — без аргументов (десериализация не удалась). Исключение
    /// обработчика сообщает платформа, как у слушателя.
    fn set_handlers<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        port: JsValue<'s>,
        on_message: JsFunction<'s>,
        on_messageerror: JsFunction<'s>,
    );
    /// «Disentangle» (`MessagePort.close()`): дальнейшие сообщения порта не доставляются.
    fn close<'s>(&self, cx: &mut Scope<'s, '_>, port: JsValue<'s>);
}

thread_local! {
    static CROSS_REALM_PORT: RefCell<Option<Rc<dyn CrossRealmPort>>> = const { RefCell::new(None) };
}

/// Порты для передачи потоков на этом потоке (поток — один изолят и его страницы).
pub fn set_cross_realm_port(hook: Rc<dyn CrossRealmPort>) {
    CROSS_REALM_PORT.with(|h| *h.borrow_mut() = Some(hook));
}

fn port_hook() -> Option<Rc<dyn CrossRealmPort>> {
    CROSS_REALM_PORT.with(|h| h.borrow().clone())
}

/// Состояние кросс-realm стороны: порт и (у записываемой) `backpressurePromise`.
#[derive(Trace)]
pub(crate) struct CrossRealm {
    port: TracedRef,
    /// `undefined` стандарта — пусто.
    backpressure: TracedPromise,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MessageType {
    Pull = 0,
    Chunk = 1,
    Close = 2,
    Error = 3,
}

impl MessageType {
    /// Вид сообщения по `t` (Blink `transferable_streams.cc`: `int type_value =
    /// type.As<v8::Number>()->Value()`): конечное число в диапазоне `int` усекается
    /// к нулю, вне 0..=3 — пропуск. NaN, бесконечность и числа вне диапазона `int`
    /// (у C++ это неопределённое поведение) — тоже пропуск, как неизвестный `type`
    /// у Streams.
    fn from_number(n: f64) -> Option<Self> {
        // Усечение попадает в `int` ровно при -2^31 - 1 < n < 2^31; NaN сравнения не проходит.
        if !(n > f64::from(i32::MIN) - 1.0 && n < f64::from(i32::MAX) + 1.0) {
            return None;
        }
        match n as i32 {
            0 => Some(Self::Pull),
            1 => Some(Self::Chunk),
            2 => Some(Self::Close),
            3 => Some(Self::Error),
            _ => None,
        }
    }
}

fn port_of<'s>(cx: &mut Scope<'s, '_>, state: &CrossRealm) -> JsValue<'s> {
    match state.port.get(cx) {
        Some(p) => p,
        None => JsValue::undefined(cx),
    }
}

/// Без порта платформы потоки не передаются (как объект без шагов передачи).
fn no_port(interface: &str) -> Error {
    Error::Dom {
        name: "DataCloneError",
        message: format!("{interface} object could not be cloned."),
    }
}

/// «PackAndPostMessage». Объект сообщения — обычный, а не с прототипом `null`, как в
/// Blink: сериализуются только собственные свойства, `CreateDataProperty` сеттеров
/// прототипа не зовёт, поэтому клон тот же.
fn pack_and_post<'s>(
    cx: &mut Scope<'s, '_>,
    port: JsValue<'s>,
    ty: MessageType,
    value: JsValue<'s>,
) -> Fallible<()> {
    let Some(hook) = port_hook() else {
        return Ok(());
    };
    let message = JsObject::object(cx);
    let t = JsValue::number(cx, f64::from(ty as u8));
    message
        .create_data_property(cx, "t", t)
        .map_err(|e| Error::value(cx, e))?;
    message
        .create_data_property(cx, "v", value)
        .map_err(|e| Error::value(cx, e))?;
    hook.post_message(cx, port, message.into())
}

/// «CrossRealmTransformSendError»: исход отправки отбрасывается.
fn send_error<'s>(cx: &mut Scope<'s, '_>, port: JsValue<'s>, error: JsValue<'s>) {
    if let Err(e) = pack_and_post(cx, port, MessageType::Error, error) {
        let _ = exception(cx, e);
    }
}

/// «PackAndPostMessageHandlingError»: при отказе — сообщение об ошибке другой стороне,
/// `Err` — значение отказа.
fn post_handling_error<'s>(
    cx: &mut Scope<'s, '_>,
    port: JsValue<'s>,
    ty: MessageType,
    value: JsValue<'s>,
) -> Result<(), JsValue<'s>> {
    match pack_and_post(cx, port, ty, value) {
        Ok(()) => Ok(()),
        Err(e) => {
            let error = exception(cx, e);
            send_error(cx, port, error);
            Err(error)
        }
    }
}

fn close_port<'s>(cx: &mut Scope<'s, '_>, port: JsValue<'s>) {
    if let Some(hook) = port_hook() {
        hook.close(cx, port);
    }
}

/// Данные сообщения `{t, v}` (Blink `CrossRealmTransformMessageListener::Invoke`):
/// не объект, отказ чтения, `t` не число — сообщение пропускается.
fn unpack<'s>(cx: &mut Scope<'s, '_>, data: JsValue<'s>) -> Option<(f64, JsValue<'s>)> {
    let data = data.as_object()?;
    let t = data.get(cx, "t").ok()?;
    let v = data.get(cx, "v").ok()?;
    if t.kind(cx) != ValueKind::Number {
        return None;
    }
    Some((t.to_number(cx).ok()?, v))
}

fn native<'s, F: NativeFn>(
    cx: &mut Scope<'s, '_>,
    f: F,
    length: u32,
    data: JsValue<'s>,
) -> Fallible<JsFunction<'s>> {
    JsFunction::native_with_data(cx, f, "", length, data).ok_or(Error::Thrown)
}

fn promise_value<'s>(p: Fallible<ScriptPromise<'s>>) -> Fallible<JsValue<'s>> {
    Ok(p?.object().into())
}

/// Исход алгоритма: исполненный `undefined` или отклонённый `error`.
fn settled<'s>(cx: &mut Scope<'s, '_>, r: Result<(), JsValue<'s>>) -> Fallible<JsValue<'s>> {
    match r {
        Ok(()) => {
            let u = JsValue::undefined(cx);
            promise_value(resolved(cx, u))
        }
        Err(e) => promise_value(rejected(cx, e)),
    }
}

/// Ошибка `messageerror` (Blink `CrossRealmTransformErrorListener`): `DataCloneError`
/// уходит другой стороне, порт расцепляется.
fn message_error<'s>(cx: &mut Scope<'s, '_>, port: JsValue<'s>) -> JsValue<'s> {
    let error = exception(
        cx,
        Error::Dom {
            name: "DataCloneError",
            message: "chunk could not be cloned".into(),
        },
    );
    send_error(cx, port, error);
    close_port(cx, port);
    error
}

// --- Записываемая сторона («SetUpCrossRealmTransformWritable»). ---

fn writable_of<'s>(
    cx: &mut Scope<'s, '_>,
    data: JsValue<'s>,
) -> Option<(Gc<'s, WritableStreamDefaultController>, Gc<'s, CrossRealm>)> {
    let controller = data.downcast::<WritableStreamDefaultController>(cx)?;
    let state = controller.cross_realm.get(cx)?;
    Some((controller, state))
}

/// Новый поток, чьи куски уходят в `port` (Blink `CreateCrossRealmTransformWritable`).
fn cross_realm_writable<'s>(
    cx: &mut Scope<'s, '_>,
    port: JsValue<'s>,
) -> Fallible<Gc<'s, WritableStream>> {
    let hook = port_hook().ok_or_else(|| no_port("ReadableStream"))?;
    let started = JsValue::undefined(cx);
    let stream = create_writable(cx, started, None, None, None, 1.0, None)?;
    let Some(controller) = stream.default_controller(cx) else {
        return Err(Error::Thrown);
    };
    let state = Gc::new(
        cx,
        CrossRealm {
            port: TracedRef::empty(),
            backpressure: TracedPromise::empty(),
        },
    );
    state.port.set(cx, Some(port));
    let backpressure = new_promise(cx)?;
    state.backpressure.set(cx, Some(backpressure));
    controller.cross_realm.set(cx, Some(state));
    let data: JsValue<'s> = to_js(cx, controller).into();
    let write = native(cx, writable_write, 1, data)?;
    let close = native(cx, writable_close, 0, data)?;
    let abort = native(cx, writable_abort, 1, data)?;
    controller.set_algorithms(cx, write, close, abort);
    let on_message = native(cx, writable_message, 1, data)?;
    let on_messageerror = native(cx, writable_message_error, 0, data)?;
    hook.set_handlers(cx, port, on_message, on_messageerror);
    Ok(stream)
}

/// `backpressurePromise` исполнен и снят.
fn release_backpressure(cx: &mut Scope<'_, '_>, state: &CrossRealm) {
    if let Some(p) = state.backpressure.get(cx) {
        resolve_undefined(cx, p);
        state.backpressure.set(cx, None);
    }
}

/// «writeAlgorithm»: без `backpressurePromise` кусок уходит сразу (Blink: так же,
/// разница не наблюдаема), иначе — после его исполнения.
fn writable_write<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let Some((_, state)) = writable_of(cx, a.data()) else {
        return Ok(JsValue::undefined(cx));
    };
    let chunk = a.get(0);
    let Some(p) = state.backpressure.get(cx) else {
        return do_write(cx, &state, chunk);
    };
    let data: JsValue<'s> = JsObject::array(cx, &[a.data(), chunk]).into();
    let next = p
        .promise(cx)
        .upon_fulfillment(cx, on_backpressure_released, data)
        .map_err(|e| Error::value(cx, e))?;
    Ok(next.object().into())
}

fn on_backpressure_released<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let Some(data) = a.data().as_object() else {
        return Ok(JsValue::undefined(cx));
    };
    let controller = data.get(cx, "0").map_err(|e| Error::value(cx, e))?;
    let chunk = data.get(cx, "1").map_err(|e| Error::value(cx, e))?;
    let Some((_, state)) = writable_of(cx, controller) else {
        return Ok(JsValue::undefined(cx));
    };
    do_write(cx, &state, chunk)
}

/// Шаги реакции «writeAlgorithm»: новый `backpressurePromise`, кусок — другой стороне;
/// отказ сериализации расцепляет порт и отклоняет запись.
fn do_write<'s>(
    cx: &mut Scope<'s, '_>,
    state: &CrossRealm,
    chunk: JsValue<'s>,
) -> Fallible<JsValue<'s>> {
    let backpressure = new_promise(cx)?;
    state.backpressure.set(cx, Some(backpressure));
    let port = port_of(cx, state);
    let r = post_handling_error(cx, port, MessageType::Chunk, chunk);
    if r.is_err() {
        close_port(cx, port);
    }
    settled(cx, r)
}

/// «closeAlgorithm».
fn writable_close<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let Some((_, state)) = writable_of(cx, a.data()) else {
        return Ok(JsValue::undefined(cx));
    };
    let port = port_of(cx, &state);
    let u = JsValue::undefined(cx);
    let r = post_handling_error(cx, port, MessageType::Close, u);
    close_port(cx, port);
    settled(cx, r)
}

/// «abortAlgorithm».
fn writable_abort<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let Some((_, state)) = writable_of(cx, a.data()) else {
        return Ok(JsValue::undefined(cx));
    };
    let port = port_of(cx, &state);
    let r = post_handling_error(cx, port, MessageType::Error, a.get(0));
    close_port(cx, port);
    settled(cx, r)
}

/// Обработчик `message` записываемой стороны: `pull` снимает противодавление,
/// `error` — ошибка потока.
fn writable_message<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let undefined = JsValue::undefined(cx);
    let Some((controller, state)) = writable_of(cx, a.data()) else {
        return Ok(undefined);
    };
    let Some((ty, value)) = unpack(cx, a.get(0)) else {
        return Ok(undefined);
    };
    match MessageType::from_number(ty) {
        Some(MessageType::Pull) => release_backpressure(cx, &state),
        Some(MessageType::Error) => {
            controller.error_if_needed(cx, value);
            release_backpressure(cx, &state);
        }
        _ => {}
    }
    Ok(undefined)
}

fn writable_message_error<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((controller, state)) = writable_of(cx, a.data()) {
        let port = port_of(cx, &state);
        let error = message_error(cx, port);
        controller.error_if_needed(cx, error);
    }
    Ok(JsValue::undefined(cx))
}

// --- Читаемая сторона («SetUpCrossRealmTransformReadable»). ---

fn readable_of<'s>(
    cx: &mut Scope<'s, '_>,
    data: JsValue<'s>,
) -> Option<(Gc<'s, ReadableStreamDefaultController>, Gc<'s, CrossRealm>)> {
    let controller = data.downcast::<ReadableStreamDefaultController>(cx)?;
    let state = controller.cross_realm.get(cx)?;
    Some((controller, state))
}

/// Новый поток, чьи куски приходят из `port` (Blink `CreateCrossRealmTransformReadable`).
fn cross_realm_readable<'s>(
    cx: &mut Scope<'s, '_>,
    port: JsValue<'s>,
) -> Fallible<Gc<'s, ReadableStream>> {
    let hook = port_hook().ok_or_else(|| no_port("WritableStream"))?;
    let started = JsValue::undefined(cx);
    let stream = create_readable(cx, started, None, None, 0.0, None)?;
    let Some(controller) = stream.default_controller(cx) else {
        return Err(Error::Thrown);
    };
    let state = Gc::new(
        cx,
        CrossRealm {
            port: TracedRef::empty(),
            backpressure: TracedPromise::empty(),
        },
    );
    state.port.set(cx, Some(port));
    controller.cross_realm.set(cx, Some(state));
    let data: JsValue<'s> = to_js(cx, controller).into();
    let pull = native(cx, readable_pull, 0, data)?;
    let cancel = native(cx, readable_cancel, 1, data)?;
    controller.set_algorithms(cx, pull, cancel);
    let on_message = native(cx, readable_message, 1, data)?;
    let on_messageerror = native(cx, readable_message_error, 0, data)?;
    hook.set_handlers(cx, port, on_message, on_messageerror);
    Ok(stream)
}

/// «pullAlgorithm»: просьба о куске; следующий `pull` — только после `enqueue`.
fn readable_pull<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let Some((_, state)) = readable_of(cx, a.data()) else {
        return Ok(JsValue::undefined(cx));
    };
    let port = port_of(cx, &state);
    let u = JsValue::undefined(cx);
    let r = post_handling_error(cx, port, MessageType::Pull, u);
    if r.is_err() {
        close_port(cx, port);
    }
    settled(cx, r)
}

/// «cancelAlgorithm».
fn readable_cancel<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let Some((_, state)) = readable_of(cx, a.data()) else {
        return Ok(JsValue::undefined(cx));
    };
    let port = port_of(cx, &state);
    let r = post_handling_error(cx, port, MessageType::Error, a.get(0));
    close_port(cx, port);
    settled(cx, r)
}

/// Обработчик `message` читаемой стороны: `chunk` — в очередь, `close` и `error`
/// закрывают поток и расцепляют порт.
fn readable_message<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let undefined = JsValue::undefined(cx);
    let Some((controller, state)) = readable_of(cx, a.data()) else {
        return Ok(undefined);
    };
    let Some((ty, value)) = unpack(cx, a.get(0)) else {
        return Ok(undefined);
    };
    match MessageType::from_number(ty) {
        Some(MessageType::Chunk) => {
            if controller.can_close_or_enqueue(cx) {
                // Размер по умолчанию — 1, `enqueue` не отказывает.
                let _ = controller.enqueue(cx, value);
            }
        }
        Some(MessageType::Close) => {
            if controller.can_close_or_enqueue(cx) {
                controller.close(cx);
            }
            let port = port_of(cx, &state);
            close_port(cx, port);
        }
        Some(MessageType::Error) => {
            controller.error(cx, value);
            let port = port_of(cx, &state);
            close_port(cx, port);
        }
        _ => {}
    }
    Ok(undefined)
}

fn readable_message_error<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((controller, state)) = readable_of(cx, a.data()) {
        let port = port_of(cx, &state);
        let error = message_error(cx, port);
        controller.error(cx, error);
    }
    Ok(JsValue::undefined(cx))
}

// --- Проверка сериализатора. ---

/// Текст `DataCloneError` запертого потока из списка переноса (Blink
/// `V8ScriptValueSerializer::WriteReadableStream`/`WriteWritableStream`/
/// `WriteDOMObject`; без точки, как у Blink).
fn locked_message(interface: &str) -> String {
    format!("A {interface} could not be cloned because it was locked")
}

/// Streams «ReadableStream transfer steps», шаг 1: «IsReadableStreamLocked» —
/// `DataCloneError` сериализатора.
impl Transferable for ReadableStream {
    fn transfer_check(&self, cx: &mut Scope<'_, '_>) -> Result<(), String> {
        if self.is_locked(cx) {
            return Err(locked_message("ReadableStream"));
        }
        Ok(())
    }
}

/// «WritableStream transfer steps», шаг 1: «IsWritableStreamLocked».
impl Transferable for WritableStream {
    fn transfer_check(&self, cx: &mut Scope<'_, '_>) -> Result<(), String> {
        if self.is_locked(cx) {
            return Err(locked_message("WritableStream"));
        }
        Ok(())
    }
}

/// «TransformStream transfer steps», шаги 3–4: заперта любая из сторон.
impl Transferable for TransformStream {
    fn transfer_check(&self, cx: &mut Scope<'_, '_>) -> Result<(), String> {
        if self.is_locked(cx) {
            return Err(locked_message("TransformStream"));
        }
        Ok(())
    }
}

// --- Шаги передачи и приёма. ---

const LOCKED: &str = "Cannot transfer a locked stream";

/// `ReadableStreamPipeTo` без флагов (Blink — `StreamPipeOptions` по умолчанию).
const PIPE_ALL: pipe::Options = pipe::Options {
    prevent_abort: false,
    prevent_cancel: false,
    prevent_close: false,
};

/// Шаги передачи `ReadableStream` (Streams «ReadableStream transfer steps», Blink
/// `ReadableStream::Serialize`): `port` — порт этого realm, сцеплённый с портом,
/// который уходит в клон. Запертый поток — `TypeError`; иначе поток перекачивается в
/// кросс-realm записываемую сторону и остаётся запертым.
pub fn transfer_readable<'s>(
    cx: &mut Scope<'s, '_>,
    stream: Gc<'s, ReadableStream>,
    port: JsValue<'s>,
) -> Fallible<()> {
    if stream.is_locked(cx) {
        return Err(Error::Type(LOCKED.into()));
    }
    let writable = cross_realm_writable(cx, port)?;
    let promise = pipe::start(cx, stream, writable, PIPE_ALL, None)?;
    promise.promise(cx).mark_handled();
    Ok(())
}

/// Шаги передачи `WritableStream` (Blink `WritableStream::Serialize`): кросс-realm
/// читаемая сторона перекачивается в `stream`, он остаётся запертым.
pub fn transfer_writable<'s>(
    cx: &mut Scope<'s, '_>,
    stream: Gc<'s, WritableStream>,
    port: JsValue<'s>,
) -> Fallible<()> {
    if stream.is_locked(cx) {
        return Err(Error::Type(LOCKED.into()));
    }
    let readable = cross_realm_readable(cx, port)?;
    let promise = pipe::start(cx, readable, stream, PIPE_ALL, None)?;
    promise.promise(cx).mark_handled();
    Ok(())
}

/// Шаги передачи `TransformStream` (Blink `TransferTransformStreams`): читаемая сторона
/// через `readable_port`, затем записываемая через `writable_port`.
pub fn transfer_transform<'s>(
    cx: &mut Scope<'s, '_>,
    stream: Gc<'s, TransformStream>,
    readable_port: JsValue<'s>,
    writable_port: JsValue<'s>,
) -> Fallible<()> {
    let Some((readable, writable)) = stream.sides(cx) else {
        return Err(no_port("TransformStream"));
    };
    transfer_readable(cx, readable, readable_port)?;
    transfer_writable(cx, writable, writable_port)
}

/// Шаги приёма `ReadableStream` (Blink `ReadableStream::Deserialize`): новый поток
/// текущего realm, чьи куски приходят из `port`.
pub fn receive_readable<'s>(
    cx: &mut Scope<'s, '_>,
    port: JsValue<'s>,
) -> Fallible<Gc<'s, ReadableStream>> {
    cross_realm_readable(cx, port)
}

/// Шаги приёма `WritableStream` (Blink `WritableStream::Deserialize`).
pub fn receive_writable<'s>(
    cx: &mut Scope<'s, '_>,
    port: JsValue<'s>,
) -> Fallible<Gc<'s, WritableStream>> {
    cross_realm_writable(cx, port)
}

/// Шаги приёма `TransformStream`: стороны из своих портов, контроллера нет (Blink
/// `TransformStream(readable, writable)`).
pub fn receive_transform<'s>(
    cx: &mut Scope<'s, '_>,
    readable_port: JsValue<'s>,
    writable_port: JsValue<'s>,
) -> Fallible<Gc<'s, TransformStream>> {
    let readable = cross_realm_readable(cx, readable_port)?;
    let writable = cross_realm_writable(cx, writable_port)?;
    Ok(TransformStream::from_sides(cx, readable, writable))
}

#[cfg(test)]
mod tests {
    use super::{MessageType, locked_message};

    #[test]
    fn locked_messages_match_blink() {
        assert_eq!(
            locked_message("ReadableStream"),
            "A ReadableStream could not be cloned because it was locked"
        );
        assert_eq!(
            locked_message("WritableStream"),
            "A WritableStream could not be cloned because it was locked"
        );
        assert_eq!(
            locked_message("TransformStream"),
            "A TransformStream could not be cloned because it was locked"
        );
    }

    #[test]
    fn message_type_truncates_like_blink() {
        // `int type_value = t`: дробная часть отбрасывается, вне 0..=3 — пропуск;
        // NaN, бесконечность и вне диапазона `int` — пропуск.
        let decode = |n: f64| MessageType::from_number(n).map(|t| t as u8);
        assert_eq!(decode(0.0), Some(0));
        assert_eq!(decode(-0.0), Some(0));
        assert_eq!(decode(-0.5), Some(0));
        assert_eq!(decode(1.0), Some(1));
        assert_eq!(decode(1.9), Some(1));
        assert_eq!(decode(2.0), Some(2));
        assert_eq!(decode(3.0), Some(3));
        assert_eq!(decode(3.99), Some(3));
        assert_eq!(decode(4.0), None);
        assert_eq!(decode(-1.0), None);
        assert_eq!(decode(f64::NAN), None);
        assert_eq!(decode(f64::INFINITY), None);
        assert_eq!(decode(f64::NEG_INFINITY), None);
        assert_eq!(decode(2_147_483_648.0), None);
        assert_eq!(decode(-2_147_483_649.0), None);
        assert_eq!(decode(4_294_967_296.0), None);
        assert_eq!(decode(4_294_967_297.0), None);
    }
}
