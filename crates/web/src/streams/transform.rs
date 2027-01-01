//! `TransformStream` и `TransformStreamDefaultController` (Streams §6). Порт Blink
//! `transform_stream.cc`, `transform_stream_default_controller.cc` (тег —
//! `versions.toml`): у Chrome 157 нет `transformer.cancel`, шаги — прежней редакции
//! стандарта. Алгоритмы читаемой и записываемой сторон — встроенные функции Rust
//! с контроллером преобразователя в данных (сам поток внутри своего конструктора
//! обёртки ещё не имеет).

use super::readable::{ReadableStream, State, create_readable};
use super::strategy::Strategy;
use super::text_stream::{self, TextState};
use super::writable::{WritableStream, create_writable};
use super::{
    StreamTypes, call_promise, dictionary_object, exception, method, new_promise, rejected,
    resolve, resolve_undefined, resolved,
};
use untra_bindings::{TransformStreamDefaultControllerMethods, TransformStreamMethods};
use untra_js::{
    Args, Error, Fallible, Gc, GcCell, JsFunction, JsObject, JsValue, Member, NativeFn, Scope,
    ScriptPromise, Trace, TracedPromise, TracedRef, Wrappable, WrapperSlot, to_js,
};

#[derive(Trace)]
pub struct TransformStream {
    wrapper: WrapperSlot,
    #[no_trace]
    backpressure: GcCell<bool>,
    backpressure_change: TracedPromise,
    pub(super) readable: Member<ReadableStream>,
    pub(super) writable: Member<WritableStream>,
    controller: Member<TransformStreamDefaultController>,
    /// Состояние встроенного преобразователя (`TextEncoderStream`/`TextDecoderStream`).
    text: Member<TextState>,
}

impl Wrappable for TransformStream {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TransformStream"
    }
}

#[derive(Trace)]
pub struct TransformStreamDefaultController {
    wrapper: WrapperSlot,
    stream: Member<TransformStream>,
    /// Алгоритмы преобразователя; «ClearAlgorithms» их снимает.
    transform: TracedRef,
    flush: TracedRef,
    /// Объект преобразователя — `this` его методов.
    transformer: TracedRef,
    #[no_trace]
    cleared: GcCell<bool>,
}

impl Wrappable for TransformStreamDefaultController {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TransformStreamDefaultController"
    }
}

fn undefined<'s>(cx: &mut Scope<'s, '_>) -> Fallible<JsValue<'s>> {
    Ok(JsValue::undefined(cx))
}

fn promise_value<'s>(p: Fallible<ScriptPromise<'s>>) -> Fallible<JsValue<'s>> {
    Ok(p?.object().into())
}

fn algorithm<'s, F: NativeFn>(
    cx: &mut Scope<'s, '_>,
    f: F,
    length: u32,
    data: JsValue<'s>,
) -> Fallible<Option<JsFunction<'s>>> {
    JsFunction::native_with_data(cx, f, "", length, data)
        .map(Some)
        .ok_or(Error::Thrown)
}

fn stream_of<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Option<Gc<'s, TransformStream>> {
    let controller = a.data().downcast::<TransformStreamDefaultController>(cx)?;
    controller.stream.get(cx)
}

/// Данные реакций и алгоритмов потока: обёртка его контроллера.
fn stream_data<'s>(cx: &mut Scope<'s, '_>, stream: Gc<'s, TransformStream>) -> JsValue<'s> {
    match stream.controller.get(cx) {
        Some(controller) => to_js(cx, controller).into(),
        None => JsValue::undefined(cx),
    }
}

impl TransformStream {
    /// «TransformStreamSetBackpressure».
    fn set_backpressure(&self, cx: &mut Scope<'_, '_>, backpressure: bool) {
        if let Some(p) = self.backpressure_change.get(cx) {
            resolve_undefined(cx, p);
        }
        let p = untra_js::JsPromise::new(cx);
        self.backpressure_change.set(cx, p);
        self.backpressure.set(cx, backpressure);
    }

    /// «TransformStreamErrorWritableAndUnblockWrite».
    fn error_writable_and_unblock_write<'s>(&self, cx: &mut Scope<'s, '_>, e: JsValue<'s>) {
        if let Some(controller) = self.controller.get(cx) {
            controller.clear_algorithms(cx);
        }
        if let Some(writable) = self.writable.get(cx) {
            writable.error_if_needed(cx, e);
        }
        if self.backpressure.get(cx) {
            self.set_backpressure(cx, false);
        }
    }

    /// «TransformStreamError».
    fn error<'s>(&self, cx: &mut Scope<'s, '_>, e: JsValue<'s>) {
        if let Some(controller) = self
            .readable
            .get(cx)
            .and_then(|readable| readable.default_controller(cx))
        {
            controller.error(cx, e);
        }
        self.error_writable_and_unblock_write(cx, e);
    }

    fn readable_error<'s>(&self, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        match self.readable.get(cx) {
            Some(readable) => readable.error_value(cx),
            None => JsValue::undefined(cx),
        }
    }
}

impl TransformStreamDefaultController {
    /// «TransformStreamDefaultControllerClearAlgorithms».
    fn clear_algorithms(&self, cx: &mut Scope<'_, '_>) {
        self.transform.set(cx, None);
        self.flush.set(cx, None);
        self.cleared.set(cx, true);
    }

    /// «TransformStreamDefaultControllerEnqueue».
    pub(super) fn enqueue<'s>(&self, cx: &mut Scope<'s, '_>, chunk: JsValue<'s>) -> Fallible<()> {
        let Some(stream) = self.stream.get(cx) else {
            return Ok(());
        };
        let Some(readable) = stream
            .readable
            .get(cx)
            .and_then(|readable| readable.default_controller(cx))
        else {
            return Ok(());
        };
        if !readable.can_close_or_enqueue(cx) {
            return Err(Error::Type(readable.enqueue_error_message(cx).into()));
        }
        if let Err(e) = readable.enqueue(cx, chunk) {
            let e = exception(cx, e);
            stream.error_writable_and_unblock_write(cx, e);
            let stored = stream.readable_error(cx);
            return Err(Error::value(cx, stored));
        }
        let backpressure = readable.has_backpressure(cx);
        if backpressure != stream.backpressure.get(cx) {
            stream.set_backpressure(cx, true);
        }
        Ok(())
    }

    /// «TransformStreamDefaultControllerPerformTransform».
    fn perform_transform<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        stream: Gc<'s, TransformStream>,
        chunk: JsValue<'s>,
    ) -> Fallible<ScriptPromise<'s>> {
        let transformed = match self.transform.get(cx).and_then(JsValue::as_function) {
            Some(f) => {
                let this = match self.transformer.get(cx) {
                    Some(v) => v,
                    None => JsValue::undefined(cx),
                };
                let controller: JsValue<'s> = match stream.controller.get(cx) {
                    Some(c) => to_js(cx, c).into(),
                    None => JsValue::undefined(cx),
                };
                call_promise(cx, f, this, &[chunk, controller])?
            }
            // Преобразование по умолчанию: кусок — в читаемую сторону как есть.
            None if !self.cleared.get(cx) => match self.enqueue(cx, chunk) {
                Ok(()) => {
                    let u = JsValue::undefined(cx);
                    resolved(cx, u)?
                }
                Err(e) => {
                    let e = exception(cx, e);
                    rejected(cx, e)?
                }
            },
            None => {
                let u = JsValue::undefined(cx);
                resolved(cx, u)?
            }
        };
        let data = stream_data(cx, stream);
        transformed
            .upon_rejection(cx, on_transform_rejected, data)
            .map_err(|e| Error::value(cx, e))
    }
}

fn on_transform_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let r = a.get(0);
    if let Some(stream) = stream_of(cx, a) {
        stream.error(cx, r);
    }
    Err(Error::value(cx, r))
}

/// Алгоритм записи записываемой стороны (Blink `DefaultSinkWriteAlgorithm`).
fn sink_write<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let Some(stream) = stream_of(cx, a) else {
        return undefined(cx);
    };
    let chunk = a.get(0);
    if stream.backpressure.get(cx)
        && let Some(change) = stream.backpressure_change.get(cx)
    {
        let owner = stream_data(cx, stream);
        let data = JsObject::array(cx, &[owner, chunk]).into();
        let p = change
            .promise(cx)
            .upon_fulfillment(cx, on_backpressure_released, data)
            .map_err(|e| Error::value(cx, e));
        return promise_value(p);
    }
    let Some(controller) = stream.controller.get(cx) else {
        return undefined(cx);
    };
    promise_value(controller.perform_transform(cx, stream, chunk))
}

fn on_backpressure_released<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let Some(data) = a.data().as_object() else {
        return undefined(cx);
    };
    let owner = data.get(cx, "0").map_err(|e| Error::value(cx, e))?;
    let chunk = data.get(cx, "1").map_err(|e| Error::value(cx, e))?;
    let Some(stream) = owner
        .downcast::<TransformStreamDefaultController>(cx)
        .and_then(|controller| controller.stream.get(cx))
    else {
        return undefined(cx);
    };
    if let Some(writable) = stream.writable.get(cx)
        && writable.is_erroring(cx)
    {
        let e = writable.error_value(cx);
        return promise_value(rejected(cx, e));
    }
    let Some(controller) = stream.controller.get(cx) else {
        return undefined(cx);
    };
    promise_value(controller.perform_transform(cx, stream, chunk))
}

/// Алгоритм срыва записываемой стороны (Blink `DefaultSinkAbortAlgorithm`).
fn sink_abort<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(stream) = stream_of(cx, a) {
        stream.error(cx, a.get(0));
    }
    let u = JsValue::undefined(cx);
    promise_value(resolved(cx, u))
}

/// Алгоритм закрытия записываемой стороны (Blink `DefaultSinkCloseAlgorithm`).
fn sink_close<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let Some(stream) = stream_of(cx, a) else {
        return undefined(cx);
    };
    let Some(controller) = stream.controller.get(cx) else {
        return undefined(cx);
    };
    let flushed = match controller.flush.get(cx).and_then(JsValue::as_function) {
        Some(f) => {
            let this = match controller.transformer.get(cx) {
                Some(v) => v,
                None => JsValue::undefined(cx),
            };
            let controller_value: JsValue<'s> = to_js(cx, controller).into();
            call_promise(cx, f, this, &[controller_value])?
        }
        None => {
            let u = JsValue::undefined(cx);
            resolved(cx, u)?
        }
    };
    controller.clear_algorithms(cx);
    let data = stream_data(cx, stream);
    let p = flushed
        .then(cx, on_flush_fulfilled, on_flush_rejected, data)
        .map_err(|e| Error::value(cx, e));
    promise_value(p)
}

fn on_flush_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let Some(stream) = stream_of(cx, a) else {
        return undefined(cx);
    };
    let Some(readable) = stream.readable.get(cx) else {
        return undefined(cx);
    };
    if readable.state(cx) == State::Errored {
        let e = readable.error_value(cx);
        return Err(Error::value(cx, e));
    }
    if let Some(controller) = readable.default_controller(cx)
        && controller.can_close_or_enqueue(cx)
    {
        controller.close(cx);
    }
    undefined(cx)
}

fn on_flush_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let Some(stream) = stream_of(cx, a) else {
        return undefined(cx);
    };
    stream.error(cx, a.get(0));
    let e = stream.readable_error(cx);
    Err(Error::value(cx, e))
}

/// Алгоритм вытягивания читаемой стороны (Blink `DefaultSourcePullAlgorithm`).
fn source_pull<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let Some(stream) = stream_of(cx, a) else {
        return undefined(cx);
    };
    stream.set_backpressure(cx, false);
    match stream.backpressure_change.get(cx) {
        Some(p) => Ok(p.promise(cx).object().into()),
        None => undefined(cx),
    }
}

/// Алгоритм отмены читаемой стороны (Blink `DefaultSourceCancelAlgorithm`).
fn source_cancel<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(stream) = stream_of(cx, a) {
        stream.error_writable_and_unblock_write(cx, a.get(0));
    }
    let u = JsValue::undefined(cx);
    promise_value(resolved(cx, u))
}

/// Контроллер и состояние встроенного преобразователя по данным алгоритма.
pub(super) fn native_parts<'s>(
    cx: &mut Scope<'s, '_>,
    a: &Args<'s>,
) -> Option<(Gc<'s, TransformStreamDefaultController>, Gc<'s, TextState>)> {
    let controller = a.data().downcast::<TransformStreamDefaultController>(cx)?;
    let state = controller.stream.get(cx)?.text.get(cx)?;
    Some((controller, state))
}

impl TransformStream {
    /// Поток из готовых сторон без контроллера (Streams «TransformStream transfer-receiving
    /// steps», Blink `TransformStream(readable, writable)`).
    pub(super) fn from_sides<'s>(
        cx: &mut Scope<'s, '_>,
        readable: Gc<'s, ReadableStream>,
        writable: Gc<'s, WritableStream>,
    ) -> Gc<'s, Self> {
        let stream = Gc::new(
            cx,
            TransformStream {
                wrapper: WrapperSlot::new(),
                backpressure: GcCell::new(false),
                backpressure_change: TracedPromise::empty(),
                readable: Member::empty(),
                writable: Member::empty(),
                controller: Member::empty(),
                text: Member::empty(),
            },
        );
        stream.readable.set(cx, Some(readable));
        stream.writable.set(cx, Some(writable));
        stream
    }

    /// Стороны потока (есть всегда после конструктора и [`Self::from_sides`]).
    pub(super) fn sides<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
    ) -> Option<(Gc<'s, ReadableStream>, Gc<'s, WritableStream>)> {
        Some((self.readable.get(cx)?, self.writable.get(cx)?))
    }

    /// Заперта ли любая из сторон (Streams «TransformStream transfer steps», шаги 3–4).
    pub(super) fn is_locked(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.readable.get(cx).is_some_and(|r| r.is_locked(cx))
            || self.writable.get(cx).is_some_and(|w| w.is_locked(cx))
    }

    /// «Construct TransformStream»; `text` — встроенный преобразователь вместо словаря
    /// `transformer` (Blink `TransformStream::Create` с `TransformStreamTransformer`).
    pub(super) fn construct<'s>(
        cx: &mut Scope<'s, '_>,
        transformer: Option<JsValue<'s>>,
        writable_strategy: Option<JsValue<'s>>,
        readable_strategy: Option<JsValue<'s>>,
        text: Option<Gc<'s, TextState>>,
    ) -> Fallible<Gc<'s, Self>> {
        let transformer = dictionary_object(transformer, "The transformer")?;
        let writable_strategy = Strategy::unpack(cx, writable_strategy)?;
        let readable_strategy = Strategy::unpack(cx, readable_strategy)?;
        if let Some(transformer) = transformer {
            let ty = transformer
                .get(cx, "writableType")
                .map_err(|e| Error::value(cx, e))?;
            if !ty.is_undefined() {
                return Err(Error::Range("Invalid writableType was specified".into()));
            }
        }
        let writable_size = writable_strategy.size_algorithm()?;
        let writable_high_water_mark = writable_strategy.high_water_mark(cx, 1.0)?;
        if let Some(transformer) = transformer {
            let ty = transformer
                .get(cx, "readableType")
                .map_err(|e| Error::value(cx, e))?;
            if !ty.is_undefined() {
                return Err(Error::Range("Invalid readableType was specified".into()));
            }
        }
        let readable_size = readable_strategy.size_algorithm()?;
        let readable_high_water_mark = readable_strategy.high_water_mark(cx, 0.0)?;
        let start_promise = new_promise(cx)?;
        let started: JsValue<'s> = start_promise.promise(cx).object().into();

        // «InitializeTransformStream».
        let stream = Gc::new(
            cx,
            TransformStream {
                wrapper: WrapperSlot::new(),
                backpressure: GcCell::new(false),
                backpressure_change: TracedPromise::empty(),
                readable: Member::empty(),
                writable: Member::empty(),
                controller: Member::empty(),
                text: Member::empty(),
            },
        );
        stream.text.set(cx, text);
        let controller = Gc::new(
            cx,
            TransformStreamDefaultController {
                wrapper: WrapperSlot::new(),
                stream: Member::empty(),
                transform: TracedRef::empty(),
                flush: TracedRef::empty(),
                transformer: TracedRef::empty(),
                cleared: GcCell::new(false),
            },
        );
        controller.stream.set(cx, Some(stream));
        stream.controller.set(cx, Some(controller));
        let data: JsValue<'s> = to_js(cx, controller).into();
        let write = algorithm(cx, sink_write, 1, data)?;
        let close = algorithm(cx, sink_close, 0, data)?;
        let abort = algorithm(cx, sink_abort, 1, data)?;
        let writable = create_writable(
            cx,
            started,
            write,
            close,
            abort,
            writable_high_water_mark,
            writable_size,
        )?;
        stream.writable.set(cx, Some(writable));
        let pull = algorithm(cx, source_pull, 0, data)?;
        let cancel = algorithm(cx, source_cancel, 1, data)?;
        let readable = create_readable(
            cx,
            started,
            pull,
            cancel,
            readable_high_water_mark,
            readable_size,
        )?;
        stream.readable.set(cx, Some(readable));
        stream.set_backpressure(cx, true);

        // «SetUpTransformStreamDefaultControllerFromTransformer».
        controller.transformer.set(cx, transformer.map(Into::into));
        if text.is_some() {
            let transform = algorithm(cx, text_stream::transform, 2, data)?;
            controller.transform.set(cx, transform.map(Into::into));
            let flush = algorithm(cx, text_stream::flush, 0, data)?;
            controller.flush.set(cx, flush.map(Into::into));
            let started = JsValue::undefined(cx);
            resolve(cx, start_promise, started);
            return Ok(stream);
        }
        let transform = method(cx, transformer, "transform", "transformer.transform")?;
        controller.transform.set(cx, transform.map(Into::into));
        let flush = method(cx, transformer, "flush", "transformer.flush")?;
        controller.flush.set(cx, flush.map(Into::into));

        let start = method(cx, transformer, "start", "transformer.start")?;
        let start_result = match (start, transformer) {
            (Some(f), Some(transformer)) => f
                .call(cx, transformer.into(), &[data])
                .map_err(|e| Error::value(cx, e))?,
            _ => JsValue::undefined(cx),
        };
        resolve(cx, start_promise, start_result);
        Ok(stream)
    }
}

impl<D: StreamTypes> TransformStreamMethods<D> for TransformStream {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        transformer: Option<JsValue<'s>>,
        writable_strategy: Option<JsValue<'s>>,
        readable_strategy: Option<JsValue<'s>>,
    ) -> Fallible<Gc<'s, Self>> {
        Self::construct(cx, transformer, writable_strategy, readable_strategy, None)
    }

    fn readable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, ReadableStream> {
        match this.readable.get(cx) {
            Some(readable) => readable,
            None => unreachable!("читаемая сторона создана конструктором"),
        }
    }

    fn writable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, WritableStream> {
        match this.writable.get(cx) {
            Some(writable) => writable,
            None => unreachable!("записываемая сторона создана конструктором"),
        }
    }
}

impl<D: StreamTypes> TransformStreamDefaultControllerMethods<D>
    for TransformStreamDefaultController
{
    fn desired_size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<f64> {
        this.stream
            .get(cx)?
            .readable
            .get(cx)?
            .default_controller(cx)?
            .get_desired_size(cx)
    }

    fn enqueue<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        chunk: Option<JsValue<'s>>,
    ) -> Fallible<()> {
        let chunk = chunk.unwrap_or_else(|| JsValue::undefined(cx));
        TransformStreamDefaultController::enqueue(&this, cx, chunk)
    }

    fn error<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, reason: Option<JsValue<'s>>) {
        let reason = reason.unwrap_or_else(|| JsValue::undefined(cx));
        if let Some(stream) = this.stream.get(cx) {
            stream.error(cx, reason);
        }
    }

    fn terminate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let Some(stream) = this.stream.get(cx) else {
            return;
        };
        if let Some(controller) = stream
            .readable
            .get(cx)
            .and_then(|readable| readable.default_controller(cx))
            && controller.can_close_or_enqueue(cx)
        {
            controller.close(cx);
        }
        let e = super::type_error(cx, "The transform stream has been terminated");
        stream.error_writable_and_unblock_write(cx, e);
    }
}
