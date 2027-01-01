//! `ReadableStream` с контроллером по умолчанию (байтовый — `byte.rs`), `ReadableStreamDefaultReader`
//! и асинхронная итерация (Streams §4). Порядок шагов — Blink
//! `readable_stream.cc`, `readable_stream_default_controller.cc`,
//! `readable_stream_default_reader.cc`, `readable_stream_generic_reader.cc`.

use super::byte::{self, ReadableByteStreamController, ReadableStreamByobReader};
use super::byte_tee::{self, ByteTee};
use super::bytes_source::BytesSource;
use super::pipe::{self, Pipe};
use super::queue::{Queue, valid_size};
use super::strategy::Strategy;
use super::tee::{self, Tee};
use super::transfer::CrossRealm;
use super::writable::WritableStream;
use super::{
    PromiseTable, StreamTypes, call_promise, dictionary_object, exception, method, new_promise,
    parked_data, read_result, reject, resolve, resolve_undefined, resolved, type_error,
};
use untra_bindings::{
    ReadableStreamBYOBReaderOrReadableStreamDefaultReader, ReadableStreamDefaultControllerMethods,
    ReadableStreamDefaultReaderMethods, ReadableStreamGetReaderOptions,
    ReadableStreamIteratorOptions, ReadableStreamMethods, ReadableWritablePair, StreamPipeOptions,
    async_iter_value,
};
use untra_js::{
    AnyGc, Args, Error, Fallible, Gc, GcCell, JsFunction, JsObject, JsPromise, JsValue, Member,
    MemberVec, Scope, ScriptPromise, Trace, TracedPromise, TracedRef, Wrappable, WrapperSlot,
    to_js,
};

const LOCKED: &str = "ReadableStreamDefaultReader constructor can only accept readable streams that are not yet locked to a reader";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Readable,
    Closed,
    Errored,
}

#[derive(Trace)]
pub struct ReadableStream {
    wrapper: WrapperSlot,
    #[no_trace]
    pub(super) state: GcCell<State>,
    #[no_trace]
    pub(super) disturbed: GcCell<bool>,
    stored_error: TracedRef,
    pub(super) controller: Member<ReadableStreamDefaultController>,
    /// Байтовый контроллер (`type: "bytes"`): у потока ровно один из двух.
    pub(super) byte_controller: Member<ReadableByteStreamController>,
    pub(super) reader: Member<ReadableStreamDefaultReader>,
    pub(super) byob_reader: Member<ReadableStreamByobReader>,
    /// Промисы `cancel()`, которые исполнит реакция на алгоритм отмены.
    parked: PromiseTable,
    /// Текущая перекачка `pipeTo` из этого потока и счётчик её номеров.
    pipe: Member<Pipe>,
    #[no_trace]
    pipe_seq: GcCell<u32>,
    /// Разветвление `tee()` байтового потока.
    pub(super) byte_tee: Member<ByteTee>,
    /// Источник готовых байт (`Blob.stream()`).
    pub(super) bytes_source: Member<BytesSource>,
}

impl Wrappable for ReadableStream {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ReadableStream"
    }
}

impl ReadableStream {
    pub(super) fn create<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, Self> {
        Gc::new(
            cx,
            ReadableStream {
                wrapper: WrapperSlot::new(),
                state: GcCell::new(State::Readable),
                disturbed: GcCell::new(false),
                stored_error: TracedRef::empty(),
                controller: Member::empty(),
                byte_controller: Member::empty(),
                reader: Member::empty(),
                byob_reader: Member::empty(),
                parked: PromiseTable::new(),
                pipe: Member::empty(),
                pipe_seq: GcCell::new(0),
                byte_tee: Member::empty(),
                bytes_source: Member::empty(),
            },
        )
    }

    pub(crate) fn state(&self, cx: &mut Scope<'_, '_>) -> State {
        self.state.get(cx)
    }

    pub(crate) fn set_disturbed(&self, cx: &mut Scope<'_, '_>) {
        self.disturbed.set(cx, true);
    }

    pub(crate) fn pipe<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Pipe>> {
        self.pipe.get(cx)
    }

    pub(crate) fn set_pipe<'s>(&self, cx: &mut Scope<'s, '_>, pipe: Option<Gc<'s, Pipe>>) {
        self.pipe.set(cx, pipe);
    }

    pub(crate) fn next_pipe_id(&self, cx: &mut Scope<'_, '_>) -> u32 {
        self.pipe_seq.with(cx, |n| {
            *n = n.wrapping_add(1);
            *n
        })
    }

    pub(crate) fn default_controller<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
    ) -> Option<Gc<'s, ReadableStreamDefaultController>> {
        self.controller.get(cx)
    }

    /// «IsReadableStreamLocked».
    pub fn is_locked(&self, cx: &Scope<'_, '_>) -> bool {
        self.reader.get(cx).is_some() || self.byob_reader.get(cx).is_some()
    }

    pub(crate) fn error_value<'s>(&self, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        match self.stored_error.get(cx) {
            Some(v) => v,
            None => JsValue::undefined(cx),
        }
    }
}

/// «ReadableStreamClose».
pub(super) fn stream_close<'s>(cx: &mut Scope<'s, '_>, stream: Gc<'s, ReadableStream>) {
    stream.state.set(cx, State::Closed);
    if let Some(reader) = stream.byob_reader.get(cx) {
        reader.on_stream_closed(cx);
        return;
    }
    let Some(reader) = stream.reader.get(cx) else {
        return;
    };
    if let Some(p) = reader.closed.get(cx) {
        resolve_undefined(cx, p);
    }
    reader.drain_requests(cx, |cx, request| request.close_steps(cx));
}

/// «ReadableStreamError».
pub(super) fn stream_error<'s>(
    cx: &mut Scope<'s, '_>,
    stream: Gc<'s, ReadableStream>,
    e: JsValue<'s>,
) {
    stream.state.set(cx, State::Errored);
    stream.stored_error.set(cx, Some(e));
    if let Some(reader) = stream.byob_reader.get(cx) {
        reader.on_stream_errored(cx, e);
        return;
    }
    let Some(reader) = stream.reader.get(cx) else {
        return;
    };
    if let Some(p) = reader.closed.get(cx) {
        p.promise(cx).mark_handled();
        reject(cx, p, e);
    }
    reader.drain_requests(cx, |cx, request| request.error_steps(cx, e));
}

/// «ReadableStreamCancel»: промис исполняется, когда исполнится алгоритм отмены.
pub(crate) fn stream_cancel<'s>(
    cx: &mut Scope<'s, '_>,
    stream: Gc<'s, ReadableStream>,
    reason: JsValue<'s>,
) -> Fallible<JsPromise<'s>> {
    stream.disturbed.set(cx, true);
    let p = new_promise(cx)?;
    match stream.state.get(cx) {
        State::Closed => {
            resolve_undefined(cx, p);
            return Ok(p);
        }
        State::Errored => {
            let e = stream.error_value(cx);
            reject(cx, p, e);
            return Ok(p);
        }
        State::Readable => {}
    }
    stream_close(cx, stream);
    if let Some(reader) = stream.byob_reader.get(cx) {
        reader.close_requests(cx);
    }
    let source = if let Some(controller) = stream.byte_controller.get(cx) {
        byte::cancel_steps(cx, controller, reason)?
    } else if let Some(controller) = stream.controller.get(cx) {
        controller.cancel_steps(cx, reason)?
    } else {
        resolve_undefined(cx, p);
        return Ok(p);
    };
    let owner = to_js(cx, stream);
    let data = stream.parked.park(cx, owner, p);
    source
        .then(cx, on_cancel_fulfilled, on_cancel_rejected, data)
        .map_err(|e| Error::value(cx, e))?;
    Ok(p)
}

fn on_cancel_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((stream, id)) = parked_data::<ReadableStream>(cx, a.data())
        && let Some(p) = stream.parked.take(cx, id)
    {
        resolve_undefined(cx, p);
    }
    Ok(JsValue::undefined(cx))
}

fn on_cancel_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((stream, id)) = parked_data::<ReadableStream>(cx, a.data())
        && let Some(p) = stream.parked.take(cx, id)
    {
        reject(cx, p, a.get(0));
    }
    Ok(JsValue::undefined(cx))
}

/// Поток с контроллером по умолчанию и готовыми алгоритмами
/// («SetUpReadableStreamDefaultController» до алгоритма запуска).
fn set_up<'s>(
    cx: &mut Scope<'s, '_>,
    source: Option<JsObject<'s>>,
    pull: Option<JsFunction<'s>>,
    cancel: Option<JsFunction<'s>>,
    size: Option<JsFunction<'s>>,
    high_water_mark: f64,
) -> (
    Gc<'s, ReadableStream>,
    Gc<'s, ReadableStreamDefaultController>,
) {
    let stream = ReadableStream::create(cx);
    let controller = Gc::new(
        cx,
        ReadableStreamDefaultController {
            wrapper: WrapperSlot::new(),
            stream: Member::empty(),
            queue: Queue::new(),
            flags: GcCell::new(Flags::default()),
            high_water_mark,
            size: TracedRef::empty(),
            pull: TracedRef::empty(),
            cancel: TracedRef::empty(),
            source: TracedRef::empty(),
            cross_realm: Member::empty(),
        },
    );
    controller.stream.set(cx, Some(stream));
    controller.size.set(cx, size.map(Into::into));
    controller.pull.set(cx, pull.map(Into::into));
    controller.cancel.set(cx, cancel.map(Into::into));
    controller.source.set(cx, source.map(Into::into));
    stream.controller.set(cx, Some(controller));
    (stream, controller)
}

/// Реакции на исход алгоритма запуска `started`.
fn run_start<'s>(
    cx: &mut Scope<'s, '_>,
    controller: Gc<'s, ReadableStreamDefaultController>,
    started: JsValue<'s>,
) -> Fallible<()> {
    let data: JsValue<'s> = to_js(cx, controller).into();
    resolved(cx, started)?
        .then(cx, on_start_fulfilled, on_start_rejected, data)
        .map_err(|e| Error::value(cx, e))?;
    Ok(())
}

/// «CreateReadableStream»: алгоритмы — встроенные функции Rust, `started` —
/// исход алгоритма запуска.
pub(crate) fn create_readable<'s>(
    cx: &mut Scope<'s, '_>,
    started: JsValue<'s>,
    pull: Option<JsFunction<'s>>,
    cancel: Option<JsFunction<'s>>,
    high_water_mark: f64,
    size: Option<JsFunction<'s>>,
) -> Fallible<Gc<'s, ReadableStream>> {
    let (stream, controller) = set_up(cx, None, pull, cancel, size, high_water_mark);
    run_start(cx, controller, started)?;
    Ok(stream)
}

impl<D: StreamTypes> ReadableStreamMethods<D> for ReadableStream {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        underlying_source: Option<JsValue<'s>>,
        strategy: Option<JsValue<'s>>,
    ) -> Fallible<Gc<'s, Self>> {
        let source = dictionary_object(underlying_source, "The underlying source")?;
        let strategy = Strategy::unpack(cx, strategy)?;
        if let Some(source) = source {
            let ty = source.get(cx, "type").map_err(|e| Error::value(cx, e))?;
            if !ty.is_undefined() {
                let ty = ty.to_string(cx).map_err(|e| Error::value(cx, e))?;
                if ty != "bytes" {
                    return Err(Error::Range("Invalid type is specified".into()));
                }
                let options = byte::SourceOptions::read(cx, source)?;
                if strategy.has_size() {
                    return Err(Error::Range(
                        "Cannot create byte stream with size() defined on the strategy".into(),
                    ));
                }
                let high_water_mark = strategy.high_water_mark(cx, 0.0)?;
                return byte::construct(cx, source, options, high_water_mark);
            }
        }
        let size = strategy.size_algorithm()?;
        let high_water_mark = strategy.high_water_mark(cx, 1.0)?;
        let pull = method(cx, source, "pull", "underlyingSource.pull")?;
        let cancel = method(cx, source, "cancel", "underlyingSource.cancel")?;
        let (stream, controller) = set_up(cx, source, pull, cancel, size, high_water_mark);

        // «SetUpReadableStreamDefaultController»: алгоритм запуска.
        let controller_value: JsValue<'s> = to_js(cx, controller).into();
        let start = method(cx, source, "start", "underlyingSource.start")?;
        let started = match start {
            Some(f) => {
                let this = controller.this(cx);
                f.call(cx, this, &[controller_value])
                    .map_err(|e| Error::value(cx, e))?
            }
            None => JsValue::undefined(cx),
        };
        run_start(cx, controller, started)?;
        Ok(stream)
    }

    fn locked<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.is_locked(cx)
    }

    fn cancel<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        reason: Option<JsValue<'s>>,
    ) -> Fallible<JsPromise<'s>> {
        if this.is_locked(cx) {
            return Err(Error::Type("Cannot cancel a locked stream".into()));
        }
        let reason = reason.unwrap_or_else(|| JsValue::undefined(cx));
        stream_cancel(cx, this, reason)
    }

    fn get_reader<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        options: Option<ReadableStreamGetReaderOptions>,
    ) -> Fallible<ReadableStreamBYOBReaderOrReadableStreamDefaultReader<'s, D>> {
        if options.is_some_and(|o| o.mode.is_some()) {
            let reader = ReadableStreamByobReader::acquire(cx, this)?;
            return Ok(
                ReadableStreamBYOBReaderOrReadableStreamDefaultReader::ReadableStreamBYOBReader(
                    reader,
                ),
            );
        }
        let reader = ReadableStreamDefaultReader::acquire(cx, this)?;
        Ok(
            ReadableStreamBYOBReaderOrReadableStreamDefaultReader::ReadableStreamDefaultReader(
                reader,
            ),
        )
    }

    fn pipe_through<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        transform: ReadableWritablePair<'s, D>,
        options: Option<StreamPipeOptions<'s>>,
    ) -> Fallible<Gc<'s, ReadableStream>> {
        if this.is_locked(cx) {
            return Err(Error::Type("Cannot pipe a locked stream".into()));
        }
        if transform.writable.is_locked(cx) {
            return Err(Error::Type("parameter 1's 'writable' is locked".into()));
        }
        let (options, signal) = pipe_options(options);
        let promise = pipe::start(cx, this, transform.writable, options, signal)?;
        promise.promise(cx).mark_handled();
        Ok(transform.readable)
    }

    fn pipe_to<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        destination: Gc<'s, WritableStream>,
        options: Option<StreamPipeOptions<'s>>,
    ) -> Fallible<JsPromise<'s>> {
        if this.is_locked(cx) {
            return Err(Error::Type("Cannot pipe a locked stream".into()));
        }
        if destination.is_locked(cx) {
            return Err(Error::Type("Cannot pipe to a locked stream".into()));
        }
        let (options, signal) = pipe_options(options);
        pipe::start(cx, this, destination, options, signal)
    }

    fn tee<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Vec<AnyGc<'s>>> {
        let branches = if this.byte_controller.get(cx).is_some() {
            byte_tee::start(cx, this)?
        } else {
            tee::start(cx, this, false)?
        };
        Ok(branches.into_iter().map(AnyGc::from).collect())
    }

    fn async_iter_init<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        options: ReadableStreamIteratorOptions,
    ) -> Fallible<JsValue<'s>> {
        let reader = ReadableStreamDefaultReader::acquire(cx, this)?;
        let reader = to_js(cx, reader).into();
        let prevent_cancel = JsValue::boolean(cx, options.prevent_cancel);
        Ok(JsObject::array(cx, &[reader, prevent_cancel]).into())
    }

    fn async_iter_next<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        source: JsValue<'s>,
    ) -> Fallible<JsPromise<'s>> {
        let (reader, _) = iteration(cx, source)?;
        let p = new_promise(cx)?;
        let request = ReadRequest::new(cx, ReadKind::Iterate, p, reader);
        reader.read(cx, request);
        Ok(p)
    }

    fn async_iter_return<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        source: JsValue<'s>,
        value: JsValue<'s>,
    ) -> Fallible<JsPromise<'s>> {
        let (reader, prevent_cancel) = iteration(cx, source)?;
        let stream = reader.stream.get(cx);
        let result = match stream {
            Some(stream) if !prevent_cancel => stream_cancel(cx, stream, value)?,
            _ => {
                let p = new_promise(cx)?;
                resolve_undefined(cx, p);
                p
            }
        };
        reader.release(cx);
        Ok(result)
    }
}

fn pipe_options<'s>(options: Option<StreamPipeOptions<'s>>) -> (pipe::Options, Option<AnyGc<'s>>) {
    match options {
        Some(o) => (
            pipe::Options {
                prevent_abort: o.prevent_abort,
                prevent_cancel: o.prevent_cancel,
                prevent_close: o.prevent_close,
            },
            o.signal,
        ),
        None => (
            pipe::Options {
                prevent_abort: false,
                prevent_cancel: false,
                prevent_close: false,
            },
            None,
        ),
    }
}

/// Состояние итерации из `async_iter_init`: читатель и `preventCancel`.
fn iteration<'s>(
    cx: &mut Scope<'s, '_>,
    source: JsValue<'s>,
) -> Fallible<(Gc<'s, ReadableStreamDefaultReader>, bool)> {
    let state = source.as_object().ok_or(Error::Thrown)?;
    let reader = state.get(cx, "0").map_err(|e| Error::value(cx, e))?;
    let reader = reader
        .downcast::<ReadableStreamDefaultReader>(cx)
        .ok_or(Error::Thrown)?;
    let prevent_cancel = state.get(cx, "1").map_err(|e| Error::value(cx, e))?;
    Ok((reader, prevent_cancel.as_bool() == Some(true)))
}

#[derive(Clone, Copy)]
enum ReadKind {
    /// `reader.read()`: `{value, done}`.
    Read,
    /// Шаг асинхронного итератора (Streams §4.2.5): конец и ошибка отпускают читателя.
    Iterate,
    /// Чтение перекачки `pipeTo`: шаги — у [`Pipe`].
    Pipe,
}

/// Streams «read request».
#[derive(Trace)]
pub(crate) struct ReadRequest {
    #[no_trace]
    kind: ReadKind,
    promise: TracedPromise,
    reader: Member<ReadableStreamDefaultReader>,
    pipe: Member<Pipe>,
    tee: Member<Tee>,
    byte_tee: Member<ByteTee>,
}

impl ReadRequest {
    fn new<'s>(
        cx: &mut Scope<'s, '_>,
        kind: ReadKind,
        promise: JsPromise<'s>,
        reader: Gc<'s, ReadableStreamDefaultReader>,
    ) -> Gc<'s, Self> {
        let request = Gc::new(
            cx,
            ReadRequest {
                kind,
                promise: TracedPromise::empty(),
                reader: Member::empty(),
                pipe: Member::empty(),
                tee: Member::empty(),
                byte_tee: Member::empty(),
            },
        );
        request.promise.set(cx, Some(promise));
        request.reader.set(cx, Some(reader));
        request
    }

    fn for_pipe<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>) -> Gc<'s, Self> {
        let request = Gc::new(
            cx,
            ReadRequest {
                kind: ReadKind::Pipe,
                promise: TracedPromise::empty(),
                reader: Member::empty(),
                pipe: Member::empty(),
                tee: Member::empty(),
                byte_tee: Member::empty(),
            },
        );
        request.pipe.set(cx, Some(pipe));
        request
    }

    fn for_tee<'s>(cx: &mut Scope<'s, '_>, tee: Gc<'s, Tee>) -> Gc<'s, Self> {
        let request = Gc::new(
            cx,
            ReadRequest {
                kind: ReadKind::Pipe,
                promise: TracedPromise::empty(),
                reader: Member::empty(),
                pipe: Member::empty(),
                tee: Member::empty(),
                byte_tee: Member::empty(),
            },
        );
        request.tee.set(cx, Some(tee));
        request
    }

    fn for_byte_tee<'s>(cx: &mut Scope<'s, '_>, tee: Gc<'s, ByteTee>) -> Gc<'s, Self> {
        let request = Gc::new(
            cx,
            ReadRequest {
                kind: ReadKind::Pipe,
                promise: TracedPromise::empty(),
                reader: Member::empty(),
                pipe: Member::empty(),
                tee: Member::empty(),
                byte_tee: Member::empty(),
            },
        );
        request.byte_tee.set(cx, Some(tee));
        request
    }

    pub(super) fn chunk_steps<'s>(&self, cx: &mut Scope<'s, '_>, chunk: JsValue<'s>) {
        if let Some(tee) = self.byte_tee.get(cx) {
            byte_tee::chunk_steps(cx, tee, chunk);
            return;
        }
        if let Some(tee) = self.tee.get(cx) {
            tee.chunk_steps(cx, chunk);
            return;
        }
        if let Some(pipe) = self.pipe.get(cx) {
            pipe::chunk_steps(cx, pipe, chunk);
            return;
        }
        let Some(p) = self.promise.get(cx) else {
            return;
        };
        let value = match self.kind {
            ReadKind::Read => read_result(cx, chunk, false),
            ReadKind::Iterate => match async_iter_value(cx, chunk) {
                Ok(v) => v,
                Err(_) => return,
            },
            ReadKind::Pipe => return,
        };
        resolve(cx, p, value);
    }

    pub(super) fn close_steps<'s>(&self, cx: &mut Scope<'s, '_>) {
        if let Some(tee) = self.byte_tee.get(cx) {
            byte_tee::close_steps(cx, tee);
            return;
        }
        if let Some(tee) = self.tee.get(cx) {
            tee.close_steps(cx);
            return;
        }
        if let Some(pipe) = self.pipe.get(cx) {
            pipe::close_steps(cx, pipe);
            return;
        }
        let Some(p) = self.promise.get(cx) else {
            return;
        };
        match self.kind {
            ReadKind::Read => {
                let u = JsValue::undefined(cx);
                let value = read_result(cx, u, true);
                resolve(cx, p, value);
            }
            ReadKind::Iterate => {
                if let Some(reader) = self.reader.get(cx) {
                    reader.release(cx);
                }
                resolve_undefined(cx, p);
            }
            ReadKind::Pipe => {}
        }
    }

    pub(super) fn error_steps<'s>(&self, cx: &mut Scope<'s, '_>, e: JsValue<'s>) {
        if let Some(tee) = self.byte_tee.get(cx) {
            byte_tee::error_steps(cx, tee);
            return;
        }
        if let Some(tee) = self.tee.get(cx) {
            tee.error_steps(cx);
            return;
        }
        if let Some(pipe) = self.pipe.get(cx) {
            pipe::error_steps(cx, pipe, e);
            return;
        }
        let Some(p) = self.promise.get(cx) else {
            return;
        };
        if let ReadKind::Iterate = self.kind
            && let Some(reader) = self.reader.get(cx)
        {
            reader.release(cx);
        }
        reject(cx, p, e);
    }
}

#[derive(Trace)]
pub struct ReadableStreamDefaultReader {
    wrapper: WrapperSlot,
    stream: Member<ReadableStream>,
    closed: TracedPromise,
    pub(super) requests: MemberVec<ReadRequest>,
    /// Запросы, снятые «закрытием»/«срывом»/«освобождением» и ждущие своих шагов.
    taken: MemberVec<ReadRequest>,
    /// Разветвление `tee()`, которое читает этим читателем.
    pub(super) tee: Member<Tee>,
}

impl Wrappable for ReadableStreamDefaultReader {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ReadableStreamDefaultReader"
    }
}

impl ReadableStreamDefaultReader {
    /// «AcquireReadableStreamDefaultReader» с «ReadableStreamReaderGenericInitialize».
    pub(crate) fn acquire<'s>(
        cx: &mut Scope<'s, '_>,
        stream: Gc<'s, ReadableStream>,
    ) -> Fallible<Gc<'s, Self>> {
        if stream.is_locked(cx) {
            return Err(Error::Type(LOCKED.into()));
        }
        let closed = new_promise(cx)?;
        let reader = Gc::new(
            cx,
            ReadableStreamDefaultReader {
                wrapper: WrapperSlot::new(),
                stream: Member::empty(),
                closed: TracedPromise::empty(),
                tee: Member::empty(),
                requests: MemberVec::new(),
                taken: MemberVec::new(),
            },
        );
        reader.stream.set(cx, Some(stream));
        reader.closed.set(cx, Some(closed));
        stream.reader.set(cx, Some(reader));
        match stream.state.get(cx) {
            State::Readable => {}
            State::Closed => resolve_undefined(cx, closed),
            State::Errored => {
                let e = stream.error_value(cx);
                closed.promise(cx).mark_handled();
                reject(cx, closed, e);
            }
        }
        Ok(reader)
    }

    /// Промис `closed` читателя.
    pub(crate) fn closed_promise<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<JsPromise<'s>> {
        self.closed.get(cx)
    }

    /// Чтение очередного куска для разветвления `tee`.
    pub(super) fn read_for_tee<'s>(&self, cx: &mut Scope<'s, '_>, tee: Gc<'s, Tee>) {
        let request = ReadRequest::for_tee(cx, tee);
        self.read(cx, request);
    }

    /// Чтение очередного куска для разветвления `tee` байтового потока.
    pub(super) fn read_for_byte_tee<'s>(&self, cx: &mut Scope<'s, '_>, tee: Gc<'s, ByteTee>) {
        let request = ReadRequest::for_byte_tee(cx, tee);
        self.read(cx, request);
    }

    /// Чтение очередного куска для перекачки `pipe`.
    pub(crate) fn read_for_pipe<'s>(&self, cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>) {
        let request = ReadRequest::for_pipe(cx, pipe);
        self.read(cx, request);
    }

    /// Снимает все запросы чтения и выполняет над каждым `steps`: список снят
    /// целиком до первого шага, как требует стандарт.
    fn drain_requests<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        steps: impl Fn(&mut Scope<'s, '_>, Gc<'s, ReadRequest>),
    ) {
        let count = self.requests.len(cx);
        for _ in 0..count {
            if let Some(request) = self.requests.get(cx, 0) {
                self.requests.remove(cx, 0);
                self.taken.push(cx, request);
            }
        }
        for _ in 0..count {
            if let Some(request) = self.taken.get(cx, 0) {
                self.taken.remove(cx, 0);
                steps(cx, request);
            }
        }
    }

    /// «ReadableStreamDefaultReaderRead».
    fn read<'s>(&self, cx: &mut Scope<'s, '_>, request: Gc<'s, ReadRequest>) {
        let Some(stream) = self.stream.get(cx) else {
            return;
        };
        stream.disturbed.set(cx, true);
        match stream.state.get(cx) {
            State::Closed => request.close_steps(cx),
            State::Errored => {
                let e = stream.error_value(cx);
                request.error_steps(cx, e);
            }
            State::Readable => {
                if let Some(controller) = stream.byte_controller.get(cx) {
                    byte::pull_steps(cx, controller, self, request);
                } else if let Some(controller) = stream.controller.get(cx) {
                    controller.pull_steps(cx, self, request);
                }
            }
        }
    }

    /// «ReadableStreamDefaultReaderRelease».
    pub(crate) fn release<'s>(&self, cx: &mut Scope<'s, '_>) {
        let Some(stream) = self.stream.get(cx) else {
            return;
        };
        let e = type_error(
            cx,
            "This readable stream reader has been released and cannot be used to monitor the stream's state",
        );
        let closed = match stream.state.get(cx) {
            State::Readable => self.closed.get(cx),
            _ => {
                let p = JsPromise::new(cx);
                self.closed.set(cx, p);
                p
            }
        };
        if let Some(p) = closed {
            p.promise(cx).mark_handled();
            reject(cx, p, e);
        }
        if let Some(controller) = stream.byte_controller.get(cx) {
            byte::release_steps(cx, controller);
        }
        stream.reader.set(cx, None);
        self.stream.set(cx, None);
        let e = type_error(cx, "Releasing Default reader");
        self.drain_requests(cx, |cx, request| request.error_steps(cx, e));
    }
}

impl<D: StreamTypes> ReadableStreamDefaultReaderMethods<D> for ReadableStreamDefaultReader {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        stream: Gc<'s, ReadableStream>,
    ) -> Fallible<Gc<'s, Self>> {
        ReadableStreamDefaultReader::acquire(cx, stream)
    }

    fn closed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        this.closed.get(cx).ok_or(Error::Thrown)
    }

    fn read<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        if this.stream.get(cx).is_none() {
            return Err(Error::Type(
                "This readable stream reader has been released and cannot be used to read from its previous owner stream"
                    .into(),
            ));
        }
        let p = new_promise(cx)?;
        let request = ReadRequest::new(cx, ReadKind::Read, p, this);
        ReadableStreamDefaultReader::read(&this, cx, request);
        Ok(p)
    }

    fn release_lock<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        this.release(cx);
        Ok(())
    }

    fn cancel<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        reason: Option<JsValue<'s>>,
    ) -> Fallible<JsPromise<'s>> {
        let Some(stream) = this.stream.get(cx) else {
            return Err(Error::Type(
                "This readable stream reader has been released and cannot be used to cancel its previous owner stream"
                    .into(),
            ));
        };
        let reason = reason.unwrap_or_else(|| JsValue::undefined(cx));
        stream_cancel(cx, stream, reason)
    }
}

#[derive(Clone, Copy, Default)]
struct Flags {
    started: bool,
    close_requested: bool,
    pull_again: bool,
    pulling: bool,
}

#[derive(Trace)]
pub struct ReadableStreamDefaultController {
    wrapper: WrapperSlot,
    stream: Member<ReadableStream>,
    queue: Queue,
    #[no_trace]
    flags: GcCell<Flags>,
    #[no_trace]
    high_water_mark: f64,
    /// Алгоритмы источника и стратегии; «ClearAlgorithms» их снимает.
    size: TracedRef,
    pull: TracedRef,
    cancel: TracedRef,
    /// Объект источника — `this` его методов.
    source: TracedRef,
    /// Порт кросс-realm потока (`transfer.rs`): поток получен передачей.
    pub(super) cross_realm: Member<CrossRealm>,
}

impl Wrappable for ReadableStreamDefaultController {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ReadableStreamDefaultController"
    }
}

impl ReadableStreamDefaultController {
    fn this<'s>(&self, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        match self.source.get(cx) {
            Some(v) => v,
            None => JsValue::undefined(cx),
        }
    }

    fn state(&self, cx: &mut Scope<'_, '_>) -> State {
        match self.stream.get(cx) {
            Some(stream) => stream.state.get(cx),
            None => State::Closed,
        }
    }

    /// Алгоритмы источника — встроенные функции Rust, которым нужна обёртка этого
    /// контроллера (`transfer.rs`); ставятся сразу после создания потока, до исхода запуска.
    pub(super) fn set_algorithms<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        pull: JsFunction<'s>,
        cancel: JsFunction<'s>,
    ) {
        self.pull.set(cx, Some(pull.into()));
        self.cancel.set(cx, Some(cancel.into()));
    }

    /// «ReadableStreamDefaultControllerClearAlgorithms».
    fn clear_algorithms(&self, cx: &mut Scope<'_, '_>) {
        self.pull.set(cx, None);
        self.cancel.set(cx, None);
        self.size.set(cx, None);
    }

    /// «ReadableStreamDefaultControllerCanCloseOrEnqueue».
    pub(crate) fn can_close_or_enqueue(&self, cx: &mut Scope<'_, '_>) -> bool {
        !self.flags.get(cx).close_requested && self.state(cx) == State::Readable
    }

    /// Текст отказа `enqueue` (Blink `EnqueueExceptionMessage`).
    pub(crate) fn enqueue_error_message(&self, cx: &mut Scope<'_, '_>) -> &'static str {
        if self.flags.get(cx).close_requested {
            "Cannot enqueue a chunk into a readable stream that is closed or has been requested to be closed"
        } else if self.state(cx) == State::Errored {
            "Cannot enqueue a chunk into an errored readable stream"
        } else {
            "Cannot enqueue a chunk into a closed readable stream"
        }
    }

    /// «ReadableStreamDefaultControllerHasBackpressure».
    pub(crate) fn has_backpressure(&self, cx: &mut Scope<'_, '_>) -> bool {
        !self.should_call_pull(cx)
    }

    /// «ReadableStreamDefaultControllerGetDesiredSize».
    pub(crate) fn get_desired_size(&self, cx: &mut Scope<'_, '_>) -> Option<f64> {
        match self.state(cx) {
            State::Errored => None,
            State::Closed => Some(0.0),
            State::Readable => Some(self.high_water_mark - self.queue.total(cx)),
        }
    }

    /// «ReadableStreamDefaultControllerShouldCallPull».
    fn should_call_pull(&self, cx: &mut Scope<'_, '_>) -> bool {
        if !self.can_close_or_enqueue(cx) || !self.flags.get(cx).started {
            return false;
        }
        let waiting = self
            .stream
            .get(cx)
            .and_then(|stream| stream.reader.get(cx))
            .is_some_and(|reader| !reader.requests.is_empty(cx));
        waiting || self.get_desired_size(cx).is_some_and(|size| size > 0.0)
    }

    /// «ReadableStreamDefaultControllerCallPullIfNeeded».
    fn call_pull_if_needed<'s>(&self, cx: &mut Scope<'s, '_>, this: Gc<'s, Self>) {
        if !self.should_call_pull(cx) {
            return;
        }
        if self.flags.get(cx).pulling {
            self.flags.with(cx, |f| f.pull_again = true);
            return;
        }
        self.flags.with(cx, |f| f.pulling = true);
        let controller: JsValue<'s> = to_js(cx, this).into();
        let pull = self.pull.get(cx).and_then(JsValue::as_function);
        let result = match pull {
            Some(f) => {
                let source = self.this(cx);
                call_promise(cx, f, source, &[controller])
            }
            None => {
                let u = JsValue::undefined(cx);
                resolved(cx, u)
            }
        };
        if let Ok(p) = result {
            let _ = p.then(cx, on_pull_fulfilled, on_pull_rejected, controller);
        }
    }

    /// «[[PullSteps]]».
    fn pull_steps<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        reader: &ReadableStreamDefaultReader,
        request: Gc<'s, ReadRequest>,
    ) {
        let Some(stream) = self.stream.get(cx) else {
            return;
        };
        let Some(this) = stream.controller.get(cx) else {
            return;
        };
        if let Some(chunk) = self.dequeue(cx) {
            if self.flags.get(cx).close_requested && self.queue.is_empty(cx) {
                self.clear_algorithms(cx);
                stream_close(cx, stream);
            } else {
                self.call_pull_if_needed(cx, this);
            }
            request.chunk_steps(cx, chunk);
        } else {
            reader.requests.push(cx, request);
            self.call_pull_if_needed(cx, this);
        }
    }

    fn dequeue<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<JsValue<'s>> {
        if self.queue.is_empty(cx) {
            return None;
        }
        Some(match self.queue.dequeue(cx) {
            Some(v) => v,
            None => JsValue::undefined(cx),
        })
    }

    /// «[[CancelSteps]]».
    fn cancel_steps<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        reason: JsValue<'s>,
    ) -> Fallible<ScriptPromise<'s>> {
        self.queue.reset(cx);
        let cancel = self.cancel.get(cx).and_then(JsValue::as_function);
        let result = match cancel {
            Some(f) => {
                let source = self.this(cx);
                call_promise(cx, f, source, &[reason])
            }
            None => {
                let u = JsValue::undefined(cx);
                resolved(cx, u)
            }
        };
        self.clear_algorithms(cx);
        result
    }

    /// «ReadableStreamDefaultControllerClose».
    pub(crate) fn close(&self, cx: &mut Scope<'_, '_>) {
        self.flags.with(cx, |f| f.close_requested = true);
        if self.queue.is_empty(cx) {
            self.clear_algorithms(cx);
            if let Some(stream) = self.stream.get(cx) {
                stream_close(cx, stream);
            }
        }
    }

    /// «ReadableStreamDefaultControllerEnqueue».
    pub(crate) fn enqueue<'s>(&self, cx: &mut Scope<'s, '_>, chunk: JsValue<'s>) -> Fallible<()> {
        let Some(stream) = self.stream.get(cx) else {
            return Ok(());
        };
        let Some(this) = stream.controller.get(cx) else {
            return Ok(());
        };
        let waiting = stream.reader.get(cx).and_then(|reader| {
            let request = reader.requests.get(cx, 0)?;
            reader.requests.remove(cx, 0);
            Some(request)
        });
        if let Some(request) = waiting {
            request.chunk_steps(cx, chunk);
        } else {
            let size = match self.chunk_size(cx, chunk) {
                Ok(size) => size,
                Err(e) => {
                    self.error(cx, e);
                    return Err(Error::value(cx, e));
                }
            };
            self.queue.enqueue(cx, chunk, size);
        }
        self.call_pull_if_needed(cx, this);
        Ok(())
    }

    /// Размер куска по алгоритму стратегии; `Err` — значение исключения.
    fn chunk_size<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        chunk: JsValue<'s>,
    ) -> Result<f64, JsValue<'s>> {
        let Some(f) = self.size.get(cx).and_then(JsValue::as_function) else {
            return Ok(1.0);
        };
        let u = JsValue::undefined(cx);
        let size = f.call(cx, u, &[chunk])?.to_number(cx)?;
        if !valid_size(size) {
            return Err(exception(
                cx,
                Error::Range(
                    "The return value of a queuing strategy's size function must be a finite, non-NaN, non-negative number"
                        .into(),
                ),
            ));
        }
        Ok(size)
    }

    /// «ReadableStreamDefaultControllerError».
    pub(crate) fn error<'s>(&self, cx: &mut Scope<'s, '_>, e: JsValue<'s>) {
        let Some(stream) = self.stream.get(cx) else {
            return;
        };
        if stream.state.get(cx) != State::Readable {
            return;
        }
        self.queue.reset(cx);
        self.clear_algorithms(cx);
        stream_error(cx, stream, e);
    }
}

fn controller<'s>(
    cx: &mut Scope<'s, '_>,
    a: &Args<'s>,
) -> Option<Gc<'s, ReadableStreamDefaultController>> {
    a.data().downcast::<ReadableStreamDefaultController>(cx)
}

fn on_start_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(c) = controller(cx, a) {
        c.flags.with(cx, |f| f.started = true);
        c.call_pull_if_needed(cx, c);
    }
    Ok(JsValue::undefined(cx))
}

fn on_start_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(c) = controller(cx, a) {
        c.error(cx, a.get(0));
    }
    Ok(JsValue::undefined(cx))
}

fn on_pull_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(c) = controller(cx, a) {
        let again = c.flags.with(cx, |f| {
            f.pulling = false;
            std::mem::take(&mut f.pull_again)
        });
        if again {
            c.call_pull_if_needed(cx, c);
        }
    }
    Ok(JsValue::undefined(cx))
}

fn on_pull_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(c) = controller(cx, a) {
        c.error(cx, a.get(0));
    }
    Ok(JsValue::undefined(cx))
}

impl<D: StreamTypes> ReadableStreamDefaultControllerMethods<D> for ReadableStreamDefaultController {
    fn desired_size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<f64> {
        this.get_desired_size(cx)
    }

    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        if !this.can_close_or_enqueue(cx) {
            // Текст для закрытого потока у Chrome тот же, что для сорванного.
            let message = if this.flags.get(cx).close_requested {
                "Cannot close a readable stream that has already been requested to be closed"
            } else {
                "Cannot close an errored readable stream"
            };
            return Err(Error::Type(message.into()));
        }
        ReadableStreamDefaultController::close(&this, cx);
        Ok(())
    }

    fn enqueue<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        chunk: Option<JsValue<'s>>,
    ) -> Fallible<()> {
        if !this.can_close_or_enqueue(cx) {
            let message = this.enqueue_error_message(cx);
            return Err(Error::Type(message.into()));
        }
        let chunk = chunk.unwrap_or_else(|| JsValue::undefined(cx));
        ReadableStreamDefaultController::enqueue(&this, cx, chunk)
    }

    fn error<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, e: Option<JsValue<'s>>) {
        let e = e.unwrap_or_else(|| JsValue::undefined(cx));
        ReadableStreamDefaultController::error(&this, cx, e);
    }
}

/// Поток как тело Fetch (Blink `BodyStreamBuffer`): состояние и операции, нужные `Request`/`Response`.
impl ReadableStream {
    /// `(locked, disturbed)`.
    pub(crate) fn body_flags(&self, cx: &mut Scope<'_, '_>) -> (bool, bool) {
        (self.is_locked(cx), self.disturbed.get(cx))
    }

    /// Fetch «clone a body»: две ветви (байтовый поток — байтовым `tee`), куски второй —
    /// структурные клоны (Blink `BodyStreamBuffer::Tee`: `clone_for_branch2 = true`).
    pub(crate) fn body_tee<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<[Gc<'s, ReadableStream>; 2]> {
        let branches = if this.byte_controller.get(cx).is_some() { super::byte_tee::start(cx, this) } else { super::tee::start(cx, this, true) }?;
        if let Some(source) = this.bytes_source.get(cx) {
            super::bytes_source::read_ahead(cx, source);
        }
        Ok(branches)
    }

    /// Blink `CloseAndLockAndDisturb`: поток занят читателем и отменён (закрыт, «потревожен»).
    pub(crate) fn body_close_lock_disturb<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if ReadableStreamDefaultReader::acquire(cx, this).is_ok() {
            let u = JsValue::undefined(cx);
            let _ = stream_cancel(cx, this, u).map(|p| p.promise(cx).mark_handled());
        }
    }

    /// Читатель и один запрос чтения (`{value, done}`): для сбора тела.
    pub(crate) fn body_reader<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, ReadableStreamDefaultReader>> {
        ReadableStreamDefaultReader::acquire(cx, this)
    }
}

impl ReadableStreamDefaultReader {
    pub(crate) fn body_read<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        let p = new_promise(cx)?;
        let request = ReadRequest::new(cx, ReadKind::Read, p, this);
        ReadableStreamDefaultReader::read(&this, cx, request);
        Ok(p)
    }
}
