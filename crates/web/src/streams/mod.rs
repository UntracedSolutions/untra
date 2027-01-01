//! Streams Standard (<https://streams.spec.whatwg.org/>), поведение — Chrome 157.
//! Алгоритмы — на Rust; промисы и реакции — нативные (`untra_js::ScriptPromise`,
//! `JsFunction::native`). Порядок шагов и тексты ошибок сверены с Blink
//! (`third_party/blink/renderer/core/streams`, тег — `versions.toml`).

mod byte;
mod fifo;
mod byte_tee;
mod bytes_source;
mod pipe;
mod queue;
mod readable;
mod strategy;
mod tee;
mod compression;
pub use compression::OsFamily;
mod text_stream;
mod transfer;
pub use transfer::{
    CrossRealmPort, receive_readable, receive_transform, receive_writable, set_cross_realm_port,
    transfer_readable, transfer_transform, transfer_writable,
};
mod transform;
mod writable;

pub(crate) use bytes_source::{BytesSource, stream_from_bytes, stream_from_network};
pub(crate) use bytes_source::{failed_stream, stream_from_content};
pub(crate) use bytes_source::{fail as body_fail, finish as body_finish, push as body_push};
pub(crate) use text_stream::{closed_stream, decode_utf8};
pub(crate) use writable::abort_signals;
pub use byte::{ReadableByteStreamController, ReadableStreamByobReader, ReadableStreamByobRequest};
pub use readable::{ReadableStream, ReadableStreamDefaultController, ReadableStreamDefaultReader};
pub use strategy::{ByteLengthQueuingStrategy, CountQueuingStrategy};
pub use text_stream::{CompressionStream, DecompressionStream, TextDecoderStream, TextEncoderStream};
pub use transform::{TransformStream, TransformStreamDefaultController};
pub use writable::{
    AbortSignals, WritableStream, WritableStreamDefaultController, WritableStreamDefaultWriter,
    set_abort_signals,
};

use untra_bindings::DomTypes;
use untra_js::{
    Error, Fallible, Gc, GcCell, JsFunction, JsObject, JsPromise, JsValue, MemberVec, Scope,
    ScriptPromise, Trace, TracedPromise, Wrappable,
};

/// `DomTypes`, у которого интерфейсы Streams — типы этого модуля.
pub trait StreamTypes:
    DomTypes<
        ReadableStream = ReadableStream,
        ReadableStreamDefaultReader = ReadableStreamDefaultReader,
        ReadableStreamDefaultController = ReadableStreamDefaultController,
        ReadableStreamBYOBReader = ReadableStreamByobReader,
        ReadableByteStreamController = ReadableByteStreamController,
        ReadableStreamBYOBRequest = ReadableStreamByobRequest,
        WritableStream = WritableStream,
        WritableStreamDefaultWriter = WritableStreamDefaultWriter,
        WritableStreamDefaultController = WritableStreamDefaultController,
        TransformStream = TransformStream,
        TransformStreamDefaultController = TransformStreamDefaultController,
        ByteLengthQueuingStrategy = ByteLengthQueuingStrategy,
        CountQueuingStrategy = CountQueuingStrategy,
    >
{
}

impl<D> StreamTypes for D where
    D: DomTypes<
            ReadableStream = ReadableStream,
            ReadableStreamDefaultReader = ReadableStreamDefaultReader,
            ReadableStreamDefaultController = ReadableStreamDefaultController,
            ReadableStreamBYOBReader = ReadableStreamByobReader,
            ReadableByteStreamController = ReadableByteStreamController,
            ReadableStreamBYOBRequest = ReadableStreamByobRequest,
            WritableStream = WritableStream,
            WritableStreamDefaultWriter = WritableStreamDefaultWriter,
            WritableStreamDefaultController = WritableStreamDefaultController,
            TransformStream = TransformStream,
            TransformStreamDefaultController = TransformStreamDefaultController,
            ByteLengthQueuingStrategy = ByteLengthQueuingStrategy,
            CountQueuingStrategy = CountQueuingStrategy,
        >
{
}

/// Значение исключения `e` без броска (прервано исполнение — `undefined`).
pub(crate) fn exception<'s>(cx: &mut Scope<'s, '_>, e: Error) -> JsValue<'s> {
    match e.into_value(cx) {
        Some(v) => v,
        None => JsValue::undefined(cx),
    }
}

pub(crate) fn type_error<'s>(cx: &mut Scope<'s, '_>, message: &str) -> JsValue<'s> {
    exception(cx, Error::Type(message.into()))
}

/// Итог чтения `{value, done}` (порядок свойств — как у Chrome).
pub(crate) fn read_result<'s>(
    cx: &mut Scope<'s, '_>,
    value: JsValue<'s>,
    done: bool,
) -> JsValue<'s> {
    let o = JsObject::object(cx);
    let done = JsValue::boolean(cx, done);
    let _ = o.create_data_property(cx, "value", value);
    let _ = o.create_data_property(cx, "done", done);
    o.into()
}

pub(crate) fn new_promise<'s>(cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
    JsPromise::new(cx).ok_or(Error::Thrown)
}

/// WebIDL «a promise resolved with».
pub(crate) fn resolved<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>) -> Fallible<ScriptPromise<'s>> {
    ScriptPromise::resolved(cx, v).ok_or(Error::Thrown)
}

/// WebIDL «a promise rejected with».
pub(crate) fn rejected<'s>(
    cx: &mut Scope<'s, '_>,
    reason: JsValue<'s>,
) -> Fallible<ScriptPromise<'s>> {
    ScriptPromise::rejected(cx, reason).ok_or(Error::Thrown)
}

pub(crate) fn resolve<'s>(cx: &mut Scope<'s, '_>, p: JsPromise<'s>, v: JsValue<'s>) {
    let _ = p.resolve(cx, v);
}

pub(crate) fn resolve_undefined<'s>(cx: &mut Scope<'s, '_>, p: JsPromise<'s>) {
    let u = JsValue::undefined(cx);
    let _ = p.resolve(cx, u);
}

pub(crate) fn reject<'s>(cx: &mut Scope<'s, '_>, p: JsPromise<'s>, reason: JsValue<'s>) {
    let _ = p.reject(cx, reason);
}

/// Объект-источник аргумента конструктора (Blink `ScriptValueToObject`):
/// `undefined` — нет объекта, `null` — `TypeError`. Примитив — как объект без
/// собственных свойств (см. SPEC, долги).
pub(crate) fn dictionary_object<'s>(
    v: Option<JsValue<'s>>,
    what: &str,
) -> Fallible<Option<JsObject<'s>>> {
    match v {
        None => Ok(None),
        Some(v) if v.is_undefined() => Ok(None),
        Some(v) if v.is_null() => Err(Error::Type(format!("{what} cannot be null"))),
        Some(v) => Ok(v.as_object()),
    }
}

/// Метод `name` объекта (Blink `ResolveMethod`): `undefined` — нет; не функция —
/// `TypeError` «`what` must be a function or undefined».
pub(crate) fn method<'s>(
    cx: &mut Scope<'s, '_>,
    object: Option<JsObject<'s>>,
    name: &str,
    what: &str,
) -> Fallible<Option<JsFunction<'s>>> {
    let Some(object) = object else {
        return Ok(None);
    };
    let v = object.get(cx, name).map_err(|e| Error::value(cx, e))?;
    if v.is_undefined() {
        return Ok(None);
    }
    match v.as_function() {
        Some(f) => Ok(Some(f)),
        None => Err(Error::Type(format!(
            "{what} must be a function or undefined"
        ))),
    }
}

/// Вызов алгоритма страницы с исходом-промисом (WebIDL «invoke a callback
/// function» с типом исхода `Promise<undefined>`): исключение — отклонённый промис.
pub(crate) fn call_promise<'s>(
    cx: &mut Scope<'s, '_>,
    f: JsFunction<'s>,
    this: JsValue<'s>,
    args: &[JsValue<'s>],
) -> Fallible<ScriptPromise<'s>> {
    match f.call(cx, this, args) {
        Ok(v) => resolved(cx, v),
        Err(e) => rejected(cx, e),
    }
}

#[derive(Trace)]
struct Parked {
    #[no_trace]
    id: u32,
    promise: TracedPromise,
}

/// Промисы операций, которые исполняет реакция Rust: данные реакции — значение
/// JS, резолвер в них не положить, поэтому он ждёт здесь под номером.
#[derive(Trace)]
pub(crate) struct PromiseTable {
    items: MemberVec<Parked>,
    #[no_trace]
    next: GcCell<u32>,
}

impl PromiseTable {
    pub(crate) fn new() -> Self {
        PromiseTable {
            items: MemberVec::new(),
            next: GcCell::new(0),
        }
    }

    /// Запоминает `p`; исход — данные реакции `[owner, номер]`.
    pub(crate) fn park<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        owner: JsObject<'s>,
        p: JsPromise<'s>,
    ) -> JsValue<'s> {
        let id = self.next.with(cx, |n| {
            *n = n.wrapping_add(1);
            *n
        });
        let slot = Gc::new(
            cx,
            Parked {
                id,
                promise: TracedPromise::empty(),
            },
        );
        slot.promise.set(cx, Some(p));
        self.items.push(cx, slot);
        let n = JsValue::number(cx, f64::from(id));
        JsObject::array(cx, &[owner.into(), n]).into()
    }

    pub(crate) fn take<'s>(&self, cx: &mut Scope<'s, '_>, id: u32) -> Option<JsPromise<'s>> {
        for i in 0..self.items.len(cx) {
            if let Some(slot) = self.items.get(cx, i)
                && slot.id == id
            {
                self.items.remove(cx, i);
                return slot.promise.get(cx);
            }
        }
        None
    }
}

/// Разбор данных реакции `[owner, номер]` от [`PromiseTable::park`].
pub(crate) fn parked_data<'s, T: Wrappable>(
    cx: &mut Scope<'s, '_>,
    data: JsValue<'s>,
) -> Option<(Gc<'s, T>, u32)> {
    let o = data.as_object()?;
    let owner = o.get(cx, "0").ok()?.downcast::<T>(cx)?;
    let id = o.get(cx, "1").ok()?.to_number(cx).ok()?;
    Some((owner, id as u32))
}
