//! Байтовые потоки (Streams §4.7–4.10): `ReadableByteStreamController`,
//! `ReadableStreamBYOBReader`, `ReadableStreamBYOBRequest`. Перенос Blink
//! `readable_byte_stream_controller.cc`, `readable_stream_byob_reader.cc`,
//! `readable_stream_byob_request.cc` (Chromium 157.0.8103.78): порядок шагов и
//! тексты ошибок — оттуда.

use super::byte_tee::{self, ByteTee};
use super::readable::{
    ReadRequest, ReadableStream, ReadableStreamDefaultReader, State, stream_cancel, stream_close,
    stream_error,
};
use super::{
    StreamTypes, call_promise, exception, new_promise, read_result, reject, resolve,
    resolve_undefined, resolved, type_error,
};
use untra_bindings::{
    ReadableByteStreamControllerMethods, ReadableStreamBYOBReaderMethods,
    ReadableStreamBYOBReaderReadOptions, ReadableStreamBYOBRequestMethods,
};
use untra_js::{
    Args, BufferKind, Error, Fallible, Gc, GcCell, JsBuffer, JsFunction, JsObject, JsPromise,
    JsValue, Member, MemberVec, Scope, ScriptPromise, Trace, TracedPromise, TracedRef, Wrappable,
    WrapperSlot, to_js,
};

const RELEASED: &str = "This readable stream reader has been released and cannot be used to monitor the stream's state";

/// Наибольшее целое `[EnforceRange] unsigned long long` (2^53 − 1).
const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

fn shift<'s, T: Trace + 'static>(cx: &mut Scope<'s, '_>, list: &MemberVec<T>) -> Option<Gc<'s, T>> {
    let first = list.get(cx, 0)?;
    list.remove(cx, 0);
    Some(first)
}

fn clear<T: Trace + 'static>(cx: &mut Scope<'_, '_>, list: &MemberVec<T>) {
    for i in (0..list.len(cx)).rev() {
        list.remove(cx, i);
    }
}

fn buffer_of<'s>(cx: &mut Scope<'s, '_>, slot: &TracedRef) -> Option<JsBuffer<'s>> {
    slot.get(cx).and_then(JsValue::as_buffer)
}

/// Байты `[offset, offset + len)` буфера `buffer` копией.
fn bytes_of<'s>(
    cx: &mut Scope<'s, '_>,
    buffer: JsBuffer<'s>,
    offset: usize,
    len: usize,
) -> Vec<u8> {
    match JsBuffer::new_view(cx, BufferKind::Uint8, buffer, offset, len) {
        Some(view) => view.to_vec(cx),
        None => Vec::new(),
    }
}

fn view_value<'s>(
    cx: &mut Scope<'s, '_>,
    kind: BufferKind,
    buffer: JsBuffer<'s>,
    offset: usize,
    length: usize,
) -> JsValue<'s> {
    match JsBuffer::new_view(cx, kind, buffer, offset, length) {
        Some(view) => view.into(),
        None => JsValue::undefined(cx),
    }
}

/// Члены словаря `UnderlyingSource` байтового источника: читаются в порядке
/// преобразования словаря (по алфавиту), тексты — привязок Blink.
pub(super) struct SourceOptions<'s> {
    auto_allocate: Option<usize>,
    cancel: Option<JsFunction<'s>>,
    pull: Option<JsFunction<'s>>,
    start: Option<JsFunction<'s>>,
}

impl<'s> SourceOptions<'s> {
    pub(super) fn read(cx: &mut Scope<'s, '_>, source: JsObject<'s>) -> Fallible<Self> {
        fn failed(member: &str, message: &str) -> Error {
            Error::Type(format!(
                "Failed to read the '{member}' property from 'UnderlyingSource': {message}"
            ))
        }
        fn callback<'s>(
            cx: &mut Scope<'s, '_>,
            source: JsObject<'s>,
            member: &str,
        ) -> Fallible<Option<JsFunction<'s>>> {
            let v = source.get(cx, member).map_err(|e| Error::value(cx, e))?;
            if v.is_undefined() {
                return Ok(None);
            }
            match v.as_function() {
                Some(f) => Ok(Some(f)),
                None => Err(failed(member, "The given value is not a function.")),
            }
        }
        const SIZE: &str = "autoAllocateChunkSize";
        let v = source.get(cx, SIZE).map_err(|e| Error::value(cx, e))?;
        let auto_allocate = if v.is_undefined() {
            None
        } else {
            let n = v.to_number(cx).map_err(|e| Error::value(cx, e))?;
            if n.is_nan() {
                return Err(failed(SIZE, "Value is not of type 'unsigned long long'."));
            }
            if n.is_infinite() {
                return Err(failed(
                    SIZE,
                    "Value is infinite and not of type 'unsigned long long'.",
                ));
            }
            let n = n.trunc();
            if !(0.0..=MAX_SAFE).contains(&n) {
                return Err(failed(
                    SIZE,
                    "Value is outside the 'unsigned long long' value range.",
                ));
            }
            Some(n as usize)
        };
        let cancel = callback(cx, source, "cancel")?;
        let pull = callback(cx, source, "pull")?;
        let start = callback(cx, source, "start")?;
        // Член `type` словаря: значение уже проверено конструктором («bytes»).
        source.get(cx, "type").map_err(|e| Error::value(cx, e))?;
        Ok(SourceOptions {
            auto_allocate,
            cancel,
            pull,
            start,
        })
    }
}

/// «SetUpReadableByteStreamControllerFromUnderlyingSource» для нового потока.
pub(super) fn construct<'s>(
    cx: &mut Scope<'s, '_>,
    source: JsObject<'s>,
    options: SourceOptions<'s>,
    high_water_mark: f64,
) -> Fallible<Gc<'s, ReadableStream>> {
    if options.auto_allocate == Some(0) {
        return Err(Error::Type("autoAllocateChunkSize cannot be 0".into()));
    }
    let (stream, controller) = set_up(
        cx,
        Some(source),
        options.pull,
        options.cancel,
        options.auto_allocate.unwrap_or(0),
        high_water_mark,
    );
    let data: JsValue<'s> = to_js(cx, controller).into();
    let started = match options.start {
        Some(f) => f
            .call(cx, source.into(), &[data])
            .map_err(|e| Error::value(cx, e))?,
        None => JsValue::undefined(cx),
    };
    run_start(cx, controller, started)?;
    Ok(stream)
}

/// «CreateReadableByteStream»: алгоритмы — встроенные функции Rust, запуск
/// пустой, отметка 0.
pub(super) fn create_byte_stream<'s>(
    cx: &mut Scope<'s, '_>,
    pull: JsFunction<'s>,
    cancel: JsFunction<'s>,
) -> Fallible<Gc<'s, ReadableStream>> {
    let (stream, controller) = set_up(cx, None, Some(pull), Some(cancel), 0, 0.0);
    let started = JsValue::undefined(cx);
    run_start(cx, controller, started)?;
    Ok(stream)
}

/// «CreateReadableByteStream» с алгоритмами, которым нужен сам поток: `build` получает
/// поток и возвращает вытягивание и отмену.
pub(super) fn create_native_byte_stream<'s>(
    cx: &mut Scope<'s, '_>,
    build: impl FnOnce(
        &mut Scope<'s, '_>,
        Gc<'s, ReadableStream>,
    ) -> Fallible<(JsFunction<'s>, JsFunction<'s>)>,
) -> Fallible<Gc<'s, ReadableStream>> {
    let (stream, controller) = set_up(cx, None, None, None, 0, 0.0);
    let (pull, cancel) = build(cx, stream)?;
    controller.pull.set(cx, Some(pull.into()));
    controller.cancel.set(cx, Some(cancel.into()));
    let started = JsValue::undefined(cx);
    run_start(cx, controller, started)?;
    Ok(stream)
}

fn run_start<'s>(cx: &mut Scope<'s, '_>, c: Controller<'s>, started: JsValue<'s>) -> Fallible<()> {
    let data: JsValue<'s> = to_js(cx, c).into();
    resolved(cx, started)?
        .then(cx, on_start_fulfilled, on_start_rejected, data)
        .map_err(|e| Error::value(cx, e))?;
    Ok(())
}

/// «SetUpReadableByteStreamController» до алгоритма запуска.
fn set_up<'s>(
    cx: &mut Scope<'s, '_>,
    source: Option<JsObject<'s>>,
    pull: Option<JsFunction<'s>>,
    cancel: Option<JsFunction<'s>>,
    auto_allocate: usize,
    high_water_mark: f64,
) -> (Gc<'s, ReadableStream>, Controller<'s>) {
    let stream = ReadableStream::create(cx);
    let controller = Gc::new(
        cx,
        ReadableByteStreamController {
            wrapper: WrapperSlot::new(),
            stream: Member::empty(),
            queue: MemberVec::new(),
            total: GcCell::new(0),
            pending: MemberVec::new(),
            byob_request: Member::empty(),
            flags: GcCell::new(Flags::default()),
            high_water_mark,
            auto_allocate,
            pull: TracedRef::empty(),
            cancel: TracedRef::empty(),
            source: TracedRef::empty(),
        },
    );
    controller.stream.set(cx, Some(stream));
    controller.pull.set(cx, pull.map(Into::into));
    controller.cancel.set(cx, cancel.map(Into::into));
    controller.source.set(cx, source.map(Into::into));
    stream.byte_controller.set(cx, Some(controller));
    (stream, controller)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReaderType {
    Default,
    Byob,
    None,
}

/// Числовая часть «pull-into descriptor».
#[derive(Clone, Copy)]
struct Fill {
    buffer_byte_length: usize,
    byte_offset: usize,
    byte_length: usize,
    bytes_filled: usize,
    minimum_fill: usize,
    element_size: usize,
    /// «view constructor».
    kind: BufferKind,
    reader_type: ReaderType,
}

/// Streams «pull-into descriptor».
#[derive(Trace)]
struct PullInto {
    buffer: TracedRef,
    #[no_trace]
    fill: GcCell<Fill>,
}

impl PullInto {
    fn new<'s>(cx: &mut Scope<'s, '_>, buffer: JsBuffer<'s>, fill: Fill) -> Gc<'s, Self> {
        let descriptor = Gc::new(
            cx,
            PullInto {
                buffer: TracedRef::empty(),
                fill: GcCell::new(fill),
            },
        );
        descriptor.buffer.set(cx, Some(buffer.into()));
        descriptor
    }
}

/// Запись очереди байтового контроллера: буфер и его занятая часть.
#[derive(Trace)]
struct Entry {
    buffer: TracedRef,
    /// Смещение и длина в байтах.
    #[no_trace]
    span: GcCell<(usize, usize)>,
}

#[derive(Clone, Copy, Default)]
struct Flags {
    started: bool,
    close_requested: bool,
    pull_again: bool,
    pulling: bool,
}

#[derive(Trace)]
pub struct ReadableByteStreamController {
    wrapper: WrapperSlot,
    stream: Member<ReadableStream>,
    queue: MemberVec<Entry>,
    /// «[[queueTotalSize]]».
    #[no_trace]
    total: GcCell<usize>,
    /// «[[pendingPullIntos]]».
    pending: MemberVec<PullInto>,
    byob_request: Member<ReadableStreamByobRequest>,
    #[no_trace]
    flags: GcCell<Flags>,
    #[no_trace]
    high_water_mark: f64,
    /// «[[autoAllocateChunkSize]]»; 0 — нет.
    #[no_trace]
    auto_allocate: usize,
    pull: TracedRef,
    cancel: TracedRef,
    /// Объект источника — `this` его методов.
    source: TracedRef,
}

impl Wrappable for ReadableByteStreamController {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ReadableByteStreamController"
    }
}

type Controller<'s> = Gc<'s, ReadableByteStreamController>;

/// Есть ли у контроллера ожидающие описатели «pull-into».
pub(super) fn has_pending_pull_intos(cx: &mut Scope<'_, '_>, c: Controller<'_>) -> bool {
    !c.pending.is_empty(cx)
}

/// Представление запроса `byobRequest` (у действующего запроса оно есть).
pub(super) fn request_view<'s>(
    cx: &mut Scope<'s, '_>,
    request: Gc<'s, ReadableStreamByobRequest>,
) -> Option<JsBuffer<'s>> {
    buffer_of(cx, &request.view)
}

fn state(cx: &mut Scope<'_, '_>, c: Controller<'_>) -> State {
    match c.stream.get(cx) {
        Some(stream) => stream.state.get(cx),
        None => State::Closed,
    }
}

fn source_this<'s>(cx: &mut Scope<'s, '_>, c: Controller<'s>) -> JsValue<'s> {
    match c.source.get(cx) {
        Some(v) => v,
        None => JsValue::undefined(cx),
    }
}

/// «ReadableByteStreamControllerGetBYOBRequest».
pub(super) fn get_byob_request<'s>(
    cx: &mut Scope<'s, '_>,
    c: Controller<'s>,
) -> Option<Gc<'s, ReadableStreamByobRequest>> {
    if c.byob_request.get(cx).is_none()
        && let Some(first) = c.pending.get(cx, 0)
    {
        let fill = first.fill.get(cx);
        let buffer = buffer_of(cx, &first.buffer)?;
        let view = JsBuffer::new_view(
            cx,
            BufferKind::Uint8,
            buffer,
            fill.byte_offset + fill.bytes_filled,
            fill.byte_length - fill.bytes_filled,
        )?;
        let request = Gc::new(
            cx,
            ReadableStreamByobRequest {
                wrapper: WrapperSlot::new(),
                controller: Member::empty(),
                view: TracedRef::empty(),
            },
        );
        request.controller.set(cx, Some(c));
        request.view.set(cx, Some(view.into()));
        c.byob_request.set(cx, Some(request));
    }
    c.byob_request.get(cx)
}

/// «ReadableByteStreamControllerGetDesiredSize».
fn get_desired_size(cx: &mut Scope<'_, '_>, c: Controller<'_>) -> Option<f64> {
    match state(cx, c) {
        State::Errored => None,
        State::Closed => Some(0.0),
        State::Readable => Some(c.high_water_mark - c.total.get(cx) as f64),
    }
}

/// «ReadableByteStreamControllerClose».
pub(super) fn close<'s>(cx: &mut Scope<'s, '_>, c: Controller<'s>) -> Fallible<()> {
    let Some(stream) = c.stream.get(cx) else {
        return Ok(());
    };
    if c.flags.get(cx).close_requested || stream.state.get(cx) != State::Readable {
        return Ok(());
    }
    if c.total.get(cx) > 0 {
        c.flags.with(cx, |f| f.close_requested = true);
        return Ok(());
    }
    if let Some(first) = c.pending.get(cx, 0) {
        let fill = first.fill.get(cx);
        if fill.bytes_filled % fill.element_size != 0 {
            let e = type_error(cx, "Cannot close while responding");
            error(cx, c, e);
            return Err(Error::value(cx, e));
        }
    }
    clear_algorithms(cx, c);
    stream_close(cx, stream);
    Ok(())
}

/// «ReadableByteStreamControllerError».
pub(super) fn error<'s>(cx: &mut Scope<'s, '_>, c: Controller<'s>, e: JsValue<'s>) {
    let Some(stream) = c.stream.get(cx) else {
        return;
    };
    if stream.state.get(cx) != State::Readable {
        return;
    }
    clear_pending_pull_intos(cx, c);
    reset_queue(cx, c);
    clear_algorithms(cx, c);
    stream_error(cx, stream, e);
}

/// «ReadableByteStreamControllerEnqueue».
pub(super) fn enqueue<'s>(
    cx: &mut Scope<'s, '_>,
    c: Controller<'s>,
    chunk: JsBuffer<'s>,
) -> Fallible<()> {
    let Some(stream) = c.stream.get(cx) else {
        return Ok(());
    };
    if c.flags.get(cx).close_requested || stream.state.get(cx) != State::Readable {
        return Ok(());
    }
    let Some(buffer) = chunk.buffer(cx) else {
        return Err(Error::Type("Could not transfer ArrayBuffer".into()));
    };
    let byte_offset = chunk.byte_offset();
    let byte_length = chunk.byte_length(cx);
    if buffer.is_detached(cx) {
        return Err(Error::Type("buffer is detached".into()));
    }
    let transferred = buffer.transfer(cx)?;
    if let Some(first) = c.pending.get(cx, 0) {
        let Some(first_buffer) = buffer_of(cx, &first.buffer) else {
            return Ok(());
        };
        if first_buffer.is_detached(cx) {
            return Err(Error::Type(
                "first pending read's buffer is detached".into(),
            ));
        }
        invalidate_byob_request(cx, c);
        let moved = first_buffer.transfer(cx)?;
        first.buffer.set(cx, Some(moved.into()));
        if first.fill.get(cx).reader_type == ReaderType::None {
            enqueue_detached_pull_into_to_queue(cx, c, first);
        }
    }
    if let Some(reader) = stream.reader.get(cx) {
        process_read_requests_using_queue(cx, c, reader);
        if reader.requests.is_empty(cx) {
            enqueue_chunk_to_queue(cx, c, transferred, byte_offset, byte_length);
        } else {
            if !c.pending.is_empty(cx) {
                shift(cx, &c.pending);
            }
            let view = view_value(cx, BufferKind::Uint8, transferred, byte_offset, byte_length);
            fulfill_read_request(cx, stream, view, false);
        }
    } else if stream.byob_reader.get(cx).is_some() {
        enqueue_chunk_to_queue(cx, c, transferred, byte_offset, byte_length);
        process_pull_into_descriptors_using_queue(cx, c);
    } else {
        enqueue_chunk_to_queue(cx, c, transferred, byte_offset, byte_length);
    }
    call_pull_if_needed(cx, c);
    Ok(())
}

/// «ReadableByteStreamControllerEnqueueChunkToQueue».
fn enqueue_chunk_to_queue<'s>(
    cx: &mut Scope<'s, '_>,
    c: Controller<'s>,
    buffer: JsBuffer<'s>,
    byte_offset: usize,
    byte_length: usize,
) {
    let entry = Gc::new(
        cx,
        Entry {
            buffer: TracedRef::empty(),
            span: GcCell::new((byte_offset, byte_length)),
        },
    );
    entry.buffer.set(cx, Some(buffer.into()));
    c.queue.push(cx, entry);
    c.total.with(cx, |t| *t += byte_length);
}

/// «ReadableByteStreamControllerEnqueueClonedChunkToQueue».
fn enqueue_cloned_chunk_to_queue<'s>(
    cx: &mut Scope<'s, '_>,
    c: Controller<'s>,
    buffer: JsBuffer<'s>,
    byte_offset: usize,
    byte_length: usize,
) {
    let bytes = bytes_of(cx, buffer, byte_offset, byte_length);
    if let Some(clone) = JsBuffer::new(cx, BufferKind::ArrayBuffer, bytes) {
        enqueue_chunk_to_queue(cx, c, clone, 0, byte_length);
    }
}

/// «ReadableByteStreamControllerEnqueueDetachedPullIntoToQueue».
fn enqueue_detached_pull_into_to_queue<'s>(
    cx: &mut Scope<'s, '_>,
    c: Controller<'s>,
    descriptor: Gc<'s, PullInto>,
) {
    let fill = descriptor.fill.get(cx);
    if fill.bytes_filled > 0
        && let Some(buffer) = buffer_of(cx, &descriptor.buffer)
    {
        enqueue_cloned_chunk_to_queue(cx, c, buffer, fill.byte_offset, fill.bytes_filled);
    }
    shift(cx, &c.pending);
}

/// «ReadableByteStreamControllerProcessPullIntoDescriptorsUsingQueue».
fn process_pull_into_descriptors_using_queue<'s>(cx: &mut Scope<'s, '_>, c: Controller<'s>) {
    while let Some(descriptor) = c.pending.get(cx, 0) {
        if c.total.get(cx) == 0 {
            return;
        }
        match fill_pull_into_descriptor_from_queue(cx, c, descriptor) {
            Ok(true) => {
                shift(cx, &c.pending);
                if let Some(stream) = c.stream.get(cx) {
                    commit_pull_into_descriptor(cx, stream, descriptor);
                }
            }
            Ok(false) => {}
            Err(e) => {
                error(cx, c, e);
                return;
            }
        }
    }
}

/// «ReadableByteStreamControllerProcessReadRequestsUsingQueue».
fn process_read_requests_using_queue<'s>(
    cx: &mut Scope<'s, '_>,
    c: Controller<'s>,
    reader: Gc<'s, ReadableStreamDefaultReader>,
) {
    while !reader.requests.is_empty(cx) {
        if c.total.get(cx) == 0 {
            return;
        }
        if let Some(request) = shift(cx, &reader.requests) {
            fill_read_request_from_queue(cx, c, request);
        }
    }
}

/// «ReadableByteStreamControllerCallPullIfNeeded».
fn call_pull_if_needed<'s>(cx: &mut Scope<'s, '_>, c: Controller<'s>) {
    if !should_call_pull(cx, c) {
        return;
    }
    if c.flags.get(cx).pulling {
        c.flags.with(cx, |f| f.pull_again = true);
        return;
    }
    c.flags.with(cx, |f| f.pulling = true);
    let controller: JsValue<'s> = to_js(cx, c).into();
    let pull = c.pull.get(cx).and_then(JsValue::as_function);
    let result = match pull {
        Some(f) => {
            let source = source_this(cx, c);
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

/// «ReadableByteStreamControllerShouldCallPull».
fn should_call_pull(cx: &mut Scope<'_, '_>, c: Controller<'_>) -> bool {
    let Some(stream) = c.stream.get(cx) else {
        return false;
    };
    let flags = c.flags.get(cx);
    if stream.state.get(cx) != State::Readable || flags.close_requested || !flags.started {
        return false;
    }
    if stream
        .reader
        .get(cx)
        .is_some_and(|reader| !reader.requests.is_empty(cx))
    {
        return true;
    }
    if stream
        .byob_reader
        .get(cx)
        .is_some_and(|reader| !reader.requests.is_empty(cx))
    {
        return true;
    }
    get_desired_size(cx, c).is_some_and(|size| size > 0.0)
}

/// «ReadableByteStreamControllerCommitPullIntoDescriptor».
fn commit_pull_into_descriptor<'s>(
    cx: &mut Scope<'s, '_>,
    stream: Gc<'s, ReadableStream>,
    descriptor: Gc<'s, PullInto>,
) {
    let done = stream.state.get(cx) == State::Closed;
    let view = convert_pull_into_descriptor(cx, descriptor);
    match descriptor.fill.get(cx).reader_type {
        ReaderType::Default => fulfill_read_request(cx, stream, view, done),
        _ => fulfill_read_into_request(cx, stream, view, done),
    }
}

/// «ReadableByteStreamControllerConvertPullIntoDescriptor».
fn convert_pull_into_descriptor<'s>(
    cx: &mut Scope<'s, '_>,
    descriptor: Gc<'s, PullInto>,
) -> JsValue<'s> {
    let fill = descriptor.fill.get(cx);
    let buffer = buffer_of(cx, &descriptor.buffer).and_then(|b| b.transfer(cx).ok());
    match buffer {
        Some(buffer) => view_value(
            cx,
            fill.kind,
            buffer,
            fill.byte_offset,
            fill.bytes_filled / fill.element_size,
        ),
        None => JsValue::undefined(cx),
    }
}

/// «ReadableByteStreamControllerClearPendingPullIntos».
fn clear_pending_pull_intos<'s>(cx: &mut Scope<'s, '_>, c: Controller<'s>) {
    invalidate_byob_request(cx, c);
    clear(cx, &c.pending);
}

/// «ReadableByteStreamControllerClearAlgorithms».
fn clear_algorithms(cx: &mut Scope<'_, '_>, c: Controller<'_>) {
    c.pull.set(cx, None);
    c.cancel.set(cx, None);
}

/// «ReadableByteStreamControllerInvalidateBYOBRequest».
fn invalidate_byob_request<'s>(cx: &mut Scope<'s, '_>, c: Controller<'s>) {
    let Some(request) = c.byob_request.get(cx) else {
        return;
    };
    request.controller.set(cx, None);
    request.view.set(cx, None);
    c.byob_request.set(cx, None);
}

/// «ReadableByteStreamControllerFillPullIntoDescriptorFromQueue»; `Err` —
/// значение исключения (буфер описателя отсоединён).
fn fill_pull_into_descriptor_from_queue<'s>(
    cx: &mut Scope<'s, '_>,
    c: Controller<'s>,
    descriptor: Gc<'s, PullInto>,
) -> Result<bool, JsValue<'s>> {
    let target = match buffer_of(cx, &descriptor.buffer) {
        Some(b) if !b.is_detached(cx) => b,
        _ => return Err(type_error(cx, "buffer is detached")),
    };
    let fill = descriptor.fill.get(cx);
    let max_bytes_to_copy = c.total.get(cx).min(fill.byte_length - fill.bytes_filled);
    let max_bytes_filled = fill.bytes_filled + max_bytes_to_copy;
    let mut remaining = max_bytes_to_copy;
    let mut ready = false;
    let max_aligned_bytes = max_bytes_filled - max_bytes_filled % fill.element_size;
    if max_aligned_bytes >= fill.minimum_fill {
        remaining = max_aligned_bytes - fill.bytes_filled;
        ready = true;
    }
    while remaining > 0 {
        let Some(head) = c.queue.get(cx, 0) else {
            break;
        };
        let (head_offset, head_length) = head.span.get(cx);
        let bytes_to_copy = remaining.min(head_length);
        let dest_start = fill.byte_offset + descriptor.fill.get(cx).bytes_filled;
        if let Some(source) = buffer_of(cx, &head.buffer) {
            let bytes = bytes_of(cx, source, head_offset, bytes_to_copy);
            if let Some(dest) =
                JsBuffer::new_view(cx, BufferKind::Uint8, target, dest_start, bytes_to_copy)
            {
                dest.write(cx, &bytes);
            }
        }
        if head_length == bytes_to_copy {
            c.queue.remove(cx, 0);
        } else {
            head.span.set(
                cx,
                (head_offset + bytes_to_copy, head_length - bytes_to_copy),
            );
        }
        c.total.with(cx, |t| *t -= bytes_to_copy);
        // «ReadableByteStreamControllerFillHeadPullIntoDescriptor».
        descriptor
            .fill
            .with(cx, |f| f.bytes_filled += bytes_to_copy);
        remaining -= bytes_to_copy;
    }
    Ok(ready)
}

/// «ReadableByteStreamControllerFillReadRequestFromQueue».
fn fill_read_request_from_queue<'s>(
    cx: &mut Scope<'s, '_>,
    c: Controller<'s>,
    request: Gc<'s, ReadRequest>,
) {
    let Some(entry) = shift(cx, &c.queue) else {
        return;
    };
    let (offset, length) = entry.span.get(cx);
    c.total.with(cx, |t| *t -= length);
    handle_queue_drain(cx, c);
    let view = match buffer_of(cx, &entry.buffer) {
        Some(buffer) => view_value(cx, BufferKind::Uint8, buffer, offset, length),
        None => JsValue::undefined(cx),
    };
    request.chunk_steps(cx, view);
}

/// «ReadableByteStreamControllerPullInto».
fn pull_into<'s>(
    cx: &mut Scope<'s, '_>,
    c: Controller<'s>,
    view: JsBuffer<'s>,
    min: usize,
    request: Gc<'s, ReadInto>,
) {
    let Some(stream) = c.stream.get(cx) else {
        return;
    };
    let kind = view.kind();
    let element_size = kind.element_size();
    let byte_offset = view.byte_offset();
    let byte_length = view.byte_length(cx);
    let transferred = match view.buffer(cx) {
        Some(buffer) => buffer.transfer(cx),
        None => Err(Error::Type("Could not transfer ArrayBuffer".into())),
    };
    let buffer = match transferred {
        Ok(buffer) => buffer,
        Err(e) => {
            let e = exception(cx, e);
            request.error_steps(cx, e);
            return;
        }
    };
    let fill = Fill {
        buffer_byte_length: buffer.byte_length(cx),
        byte_offset,
        byte_length,
        bytes_filled: 0,
        minimum_fill: min.saturating_mul(element_size),
        element_size,
        kind,
        reader_type: ReaderType::Byob,
    };
    let descriptor = PullInto::new(cx, buffer, fill);
    let Some(reader) = stream.byob_reader.get(cx) else {
        return;
    };
    if !c.pending.is_empty(cx) {
        c.pending.push(cx, descriptor);
        reader.requests.push(cx, request);
        return;
    }
    if stream.state.get(cx) == State::Closed {
        let empty = view_value(cx, kind, buffer, byte_offset, 0);
        request.settle(cx, empty, true);
        return;
    }
    if c.total.get(cx) > 0 {
        match fill_pull_into_descriptor_from_queue(cx, c, descriptor) {
            Ok(true) => {
                let filled = convert_pull_into_descriptor(cx, descriptor);
                handle_queue_drain(cx, c);
                request.settle(cx, filled, false);
                return;
            }
            Ok(false) => {}
            Err(e) => {
                error(cx, c, e);
                return;
            }
        }
        if c.flags.get(cx).close_requested {
            let e = type_error(cx, "close requested");
            error(cx, c, e);
            request.error_steps(cx, e);
            return;
        }
    }
    c.pending.push(cx, descriptor);
    reader.requests.push(cx, request);
    call_pull_if_needed(cx, c);
}

/// «ReadableByteStreamControllerHandleQueueDrain».
fn handle_queue_drain<'s>(cx: &mut Scope<'s, '_>, c: Controller<'s>) {
    if c.total.get(cx) == 0 && c.flags.get(cx).close_requested {
        clear_algorithms(cx, c);
        if let Some(stream) = c.stream.get(cx) {
            stream_close(cx, stream);
        }
    } else {
        call_pull_if_needed(cx, c);
    }
}

fn reset_queue(cx: &mut Scope<'_, '_>, c: Controller<'_>) {
    clear(cx, &c.queue);
    c.total.set(cx, 0);
}

/// «ReadableByteStreamControllerRespond».
pub(super) fn respond<'s>(
    cx: &mut Scope<'s, '_>,
    c: Controller<'s>,
    bytes_written: usize,
) -> Fallible<()> {
    let Some(first) = c.pending.get(cx, 0) else {
        return Ok(());
    };
    let fill = first.fill.get(cx);
    if state(cx, c) == State::Closed {
        if bytes_written != 0 {
            return Err(Error::Type("bytes written is not 0".into()));
        }
    } else {
        if bytes_written == 0 {
            return Err(Error::Type("bytes written is 0".into()));
        }
        if fill.bytes_filled.saturating_add(bytes_written) > fill.byte_length {
            return Err(Error::Range(
                "available read buffer is too small for specified number of bytes".into(),
            ));
        }
    }
    let Some(buffer) = buffer_of(cx, &first.buffer) else {
        return Ok(());
    };
    let moved = buffer.transfer(cx)?;
    first.buffer.set(cx, Some(moved.into()));
    respond_internal(cx, c, bytes_written);
    Ok(())
}

/// «ReadableByteStreamControllerRespondInClosedState».
fn respond_in_closed_state<'s>(cx: &mut Scope<'s, '_>, c: Controller<'s>, first: Gc<'s, PullInto>) {
    if first.fill.get(cx).reader_type == ReaderType::None {
        shift(cx, &c.pending);
    }
    let Some(stream) = c.stream.get(cx) else {
        return;
    };
    if let Some(reader) = stream.byob_reader.get(cx) {
        while !reader.requests.is_empty(cx) {
            let Some(descriptor) = shift(cx, &c.pending) else {
                break;
            };
            commit_pull_into_descriptor(cx, stream, descriptor);
        }
    }
}

/// «ReadableByteStreamControllerRespondInReadableState».
fn respond_in_readable_state<'s>(
    cx: &mut Scope<'s, '_>,
    c: Controller<'s>,
    bytes_written: usize,
    descriptor: Gc<'s, PullInto>,
) {
    descriptor
        .fill
        .with(cx, |f| f.bytes_filled += bytes_written);
    let fill = descriptor.fill.get(cx);
    if fill.reader_type == ReaderType::None {
        enqueue_detached_pull_into_to_queue(cx, c, descriptor);
        process_pull_into_descriptors_using_queue(cx, c);
        return;
    }
    if fill.bytes_filled < fill.minimum_fill {
        return;
    }
    shift(cx, &c.pending);
    let remainder_size = fill.bytes_filled % fill.element_size;
    if remainder_size > 0
        && let Some(buffer) = buffer_of(cx, &descriptor.buffer)
    {
        let end = fill.byte_offset + fill.bytes_filled;
        enqueue_cloned_chunk_to_queue(cx, c, buffer, end - remainder_size, remainder_size);
    }
    descriptor
        .fill
        .with(cx, |f| f.bytes_filled -= remainder_size);
    if let Some(stream) = c.stream.get(cx) {
        commit_pull_into_descriptor(cx, stream, descriptor);
    }
    process_pull_into_descriptors_using_queue(cx, c);
}

/// «ReadableByteStreamControllerRespondInternal».
fn respond_internal<'s>(cx: &mut Scope<'s, '_>, c: Controller<'s>, bytes_written: usize) {
    let Some(first) = c.pending.get(cx, 0) else {
        return;
    };
    invalidate_byob_request(cx, c);
    if state(cx, c) == State::Closed {
        respond_in_closed_state(cx, c, first);
    } else {
        respond_in_readable_state(cx, c, bytes_written, first);
    }
    call_pull_if_needed(cx, c);
}

/// «ReadableByteStreamControllerRespondWithNewView».
pub(super) fn respond_with_new_view<'s>(
    cx: &mut Scope<'s, '_>,
    c: Controller<'s>,
    view: JsBuffer<'s>,
) -> Fallible<()> {
    let Some(first) = c.pending.get(cx, 0) else {
        return Ok(());
    };
    let fill = first.fill.get(cx);
    let view_byte_length = view.byte_length(cx);
    if state(cx, c) == State::Closed {
        if view_byte_length != 0 {
            return Err(Error::Type("view's byte length is not 0".into()));
        }
    } else if view_byte_length == 0 {
        return Err(Error::Type("view's byte length is 0".into()));
    }
    if fill.byte_offset + fill.bytes_filled != view.byte_offset() {
        return Err(Error::Range(
            "supplied view's byte offset doesn't match the expected value".into(),
        ));
    }
    let Some(buffer) = view.buffer(cx) else {
        return Err(Error::Type("Could not transfer ArrayBuffer".into()));
    };
    if fill.buffer_byte_length != buffer.byte_length(cx) {
        return Err(Error::Range("buffer byte lengths are not equal".into()));
    }
    if fill.bytes_filled.saturating_add(view_byte_length) > fill.byte_length {
        return Err(Error::Range(
            "supplied view is too large for the read buffer".into(),
        ));
    }
    let moved = buffer.transfer(cx)?;
    first.buffer.set(cx, Some(moved.into()));
    respond_internal(cx, c, view_byte_length);
    Ok(())
}

/// «[[CancelSteps]]».
pub(super) fn cancel_steps<'s>(
    cx: &mut Scope<'s, '_>,
    c: Controller<'s>,
    reason: JsValue<'s>,
) -> Fallible<ScriptPromise<'s>> {
    clear_pending_pull_intos(cx, c);
    reset_queue(cx, c);
    let cancel = c.cancel.get(cx).and_then(JsValue::as_function);
    let result = match cancel {
        Some(f) => {
            let source = source_this(cx, c);
            call_promise(cx, f, source, &[reason])
        }
        None => {
            let u = JsValue::undefined(cx);
            resolved(cx, u)
        }
    };
    clear_algorithms(cx, c);
    result
}

/// «[[PullSteps]]».
pub(super) fn pull_steps<'s>(
    cx: &mut Scope<'s, '_>,
    c: Controller<'s>,
    reader: &ReadableStreamDefaultReader,
    request: Gc<'s, ReadRequest>,
) {
    if c.total.get(cx) > 0 {
        fill_read_request_from_queue(cx, c, request);
        return;
    }
    let size = c.auto_allocate;
    if size > 0 {
        let mut bytes = Vec::new();
        let buffer = match bytes.try_reserve_exact(size) {
            Ok(()) => {
                bytes.resize(size, 0);
                JsBuffer::new(cx, BufferKind::ArrayBuffer, bytes)
            }
            Err(_) => None,
        };
        let Some(buffer) = buffer else {
            let e = exception(cx, Error::Range("Array buffer allocation failed".into()));
            request.error_steps(cx, e);
            return;
        };
        let fill = Fill {
            buffer_byte_length: size,
            byte_offset: 0,
            byte_length: size,
            bytes_filled: 0,
            minimum_fill: 1,
            element_size: 1,
            kind: BufferKind::Uint8,
            reader_type: ReaderType::Default,
        };
        let descriptor = PullInto::new(cx, buffer, fill);
        c.pending.push(cx, descriptor);
    }
    reader.requests.push(cx, request);
    call_pull_if_needed(cx, c);
}

/// «[[ReleaseSteps]]».
pub(super) fn release_steps<'s>(cx: &mut Scope<'s, '_>, c: Controller<'s>) {
    if let Some(first) = c.pending.get(cx, 0) {
        first.fill.with(cx, |f| f.reader_type = ReaderType::None);
        for i in (1..c.pending.len(cx)).rev() {
            c.pending.remove(cx, i);
        }
    }
}

/// «ReadableStreamFulfillReadRequest».
fn fulfill_read_request<'s>(
    cx: &mut Scope<'s, '_>,
    stream: Gc<'s, ReadableStream>,
    chunk: JsValue<'s>,
    done: bool,
) {
    let Some(reader) = stream.reader.get(cx) else {
        return;
    };
    let Some(request) = shift(cx, &reader.requests) else {
        return;
    };
    if done {
        request.close_steps(cx);
    } else {
        request.chunk_steps(cx, chunk);
    }
}

/// «ReadableStreamFulfillReadIntoRequest».
fn fulfill_read_into_request<'s>(
    cx: &mut Scope<'s, '_>,
    stream: Gc<'s, ReadableStream>,
    chunk: JsValue<'s>,
    done: bool,
) {
    let Some(reader) = stream.byob_reader.get(cx) else {
        return;
    };
    if let Some(request) = shift(cx, &reader.requests) {
        request.settle(cx, chunk, done);
    }
}

fn controller_of<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Option<Controller<'s>> {
    a.data().downcast::<ReadableByteStreamController>(cx)
}

fn on_start_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(c) = controller_of(cx, a) {
        c.flags.with(cx, |f| f.started = true);
        call_pull_if_needed(cx, c);
    }
    Ok(JsValue::undefined(cx))
}

fn on_start_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(c) = controller_of(cx, a) {
        error(cx, c, a.get(0));
    }
    Ok(JsValue::undefined(cx))
}

fn on_pull_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(c) = controller_of(cx, a) {
        let again = c.flags.with(cx, |f| {
            f.pulling = false;
            std::mem::take(&mut f.pull_again)
        });
        if again {
            call_pull_if_needed(cx, c);
        }
    }
    Ok(JsValue::undefined(cx))
}

fn on_pull_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(c) = controller_of(cx, a) {
        error(cx, c, a.get(0));
    }
    Ok(JsValue::undefined(cx))
}

impl<D: StreamTypes> ReadableByteStreamControllerMethods<D> for ReadableByteStreamController {
    fn byob_request<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
    ) -> Option<Gc<'s, ReadableStreamByobRequest>> {
        get_byob_request(cx, this)
    }

    fn desired_size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<f64> {
        get_desired_size(cx, this)
    }

    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        if this.flags.get(cx).close_requested {
            return Err(Error::Type(
                "Cannot close a readable stream that has already been requested to be closed"
                    .into(),
            ));
        }
        if state(cx, this) != State::Readable {
            return Err(Error::Type(
                "Cannot close a readable stream that is not readable".into(),
            ));
        }
        close(cx, this)
    }

    fn enqueue<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        chunk: JsBuffer<'s>,
    ) -> Fallible<()> {
        if chunk.byte_length(cx) == 0 {
            return Err(Error::Type("chunk is empty".into()));
        }
        if chunk.buffer(cx).is_none_or(|b| b.byte_length(cx) == 0) {
            return Err(Error::Type("chunk's buffer is empty".into()));
        }
        if this.flags.get(cx).close_requested {
            return Err(Error::Type("close requested already".into()));
        }
        if state(cx, this) != State::Readable {
            return Err(Error::Type("stream is not readable".into()));
        }
        enqueue(cx, this, chunk)
    }

    fn error<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, e: Option<JsValue<'s>>) {
        let e = e.unwrap_or_else(|| JsValue::undefined(cx));
        error(cx, this, e);
    }
}

#[derive(Trace)]
pub struct ReadableStreamByobRequest {
    wrapper: WrapperSlot,
    /// Контроллер; снят — запрос недействителен.
    controller: Member<ReadableByteStreamController>,
    view: TracedRef,
}

impl Wrappable for ReadableStreamByobRequest {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ReadableStreamBYOBRequest"
    }
}

const INVALIDATED: &str = "Cannot respond to an invalidated ReadableStreamBYOBRequest";

impl<D: StreamTypes> ReadableStreamBYOBRequestMethods<D> for ReadableStreamByobRequest {
    fn view<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<JsBuffer<'s>> {
        buffer_of(cx, &this.view)
    }

    fn respond<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, bytes_written: u64) -> Fallible<()> {
        let Some(controller) = this.controller.get(cx) else {
            return Err(Error::Type(INVALIDATED.into()));
        };
        if buffer_of(cx, &this.view).is_none_or(|view| view.is_detached(cx)) {
            return Err(Error::Type("ArrayBufferView is detached".into()));
        }
        let bytes_written = usize::try_from(bytes_written).unwrap_or(usize::MAX);
        respond(cx, controller, bytes_written)
    }

    fn respond_with_new_view<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        view: JsBuffer<'s>,
    ) -> Fallible<()> {
        let Some(controller) = this.controller.get(cx) else {
            return Err(Error::Type(INVALIDATED.into()));
        };
        if view.is_detached(cx) {
            return Err(Error::Type("ViewedArrayBuffer is detached".into()));
        }
        respond_with_new_view(cx, controller, view)
    }
}

/// Streams «read-into request»: промис `read(view)` или чтение разветвления.
#[derive(Trace)]
struct ReadInto {
    promise: TracedPromise,
    /// Разветвление `tee()` байтового потока и ветвь, для которой читают.
    tee: Member<ByteTee>,
    #[no_trace]
    for_branch_2: bool,
}

impl ReadInto {
    /// «chunk steps» (`done` — нет) и «close steps» (`done`; `chunk` может быть
    /// `undefined`).
    fn settle<'s>(&self, cx: &mut Scope<'s, '_>, chunk: JsValue<'s>, done: bool) {
        if let Some(tee) = self.tee.get(cx) {
            if done {
                byte_tee::read_into_close_steps(cx, tee, chunk.as_buffer(), self.for_branch_2);
            } else {
                byte_tee::read_into_chunk_steps(cx, tee, chunk, self.for_branch_2);
            }
            return;
        }
        if let Some(p) = self.promise.get(cx) {
            let value = read_result(cx, chunk, done);
            resolve(cx, p, value);
        }
    }

    fn error_steps<'s>(&self, cx: &mut Scope<'s, '_>, e: JsValue<'s>) {
        if let Some(tee) = self.tee.get(cx) {
            byte_tee::error_steps(cx, tee);
            return;
        }
        if let Some(p) = self.promise.get(cx) {
            reject(cx, p, e);
        }
    }
}

#[derive(Trace)]
pub struct ReadableStreamByobReader {
    wrapper: WrapperSlot,
    stream: Member<ReadableStream>,
    closed: TracedPromise,
    /// «[[readIntoRequests]]».
    requests: MemberVec<ReadInto>,
    /// Запросы, снятые целиком и ждущие своих шагов.
    taken: MemberVec<ReadInto>,
}

impl Wrappable for ReadableStreamByobReader {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ReadableStreamBYOBReader"
    }
}

impl ReadableStreamByobReader {
    /// «SetUpReadableStreamBYOBReader» с «ReadableStreamReaderGenericInitialize».
    pub(super) fn acquire<'s>(
        cx: &mut Scope<'s, '_>,
        stream: Gc<'s, ReadableStream>,
    ) -> Fallible<Gc<'s, Self>> {
        if stream.is_locked(cx) {
            return Err(Error::Type(
                "ReadableStreamBYOBReader constructor can only accept readable streams that are not yet locked to a reader"
                    .into(),
            ));
        }
        if stream.byte_controller.get(cx).is_none() {
            return Err(Error::Type(
                "Cannot use a BYOB reader with a non-byte stream".into(),
            ));
        }
        let closed = new_promise(cx)?;
        let reader = Gc::new(
            cx,
            ReadableStreamByobReader {
                wrapper: WrapperSlot::new(),
                stream: Member::empty(),
                closed: TracedPromise::empty(),
                requests: MemberVec::new(),
                taken: MemberVec::new(),
            },
        );
        reader.stream.set(cx, Some(stream));
        reader.closed.set(cx, Some(closed));
        stream.byob_reader.set(cx, Some(reader));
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

    /// Снимает все запросы и выполняет над каждым `steps`.
    fn drain_requests<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        steps: impl Fn(&mut Scope<'s, '_>, Gc<'s, ReadInto>),
    ) {
        let count = self.requests.len(cx);
        for _ in 0..count {
            if let Some(request) = shift(cx, &self.requests) {
                self.taken.push(cx, request);
            }
        }
        for _ in 0..count {
            if let Some(request) = shift(cx, &self.taken) {
                steps(cx, request);
            }
        }
    }

    /// «ReadableStreamClose», шаг читателя: `closed` исполняется, запросы ждут
    /// ответа источника.
    pub(super) fn on_stream_closed<'s>(&self, cx: &mut Scope<'s, '_>) {
        if let Some(p) = self.closed.get(cx) {
            resolve_undefined(cx, p);
        }
    }

    /// «ReadableStreamError», шаги читателя.
    pub(super) fn on_stream_errored<'s>(&self, cx: &mut Scope<'s, '_>, e: JsValue<'s>) {
        if let Some(p) = self.closed.get(cx) {
            p.promise(cx).mark_handled();
            reject(cx, p, e);
        }
        self.drain_requests(cx, |cx, request| request.error_steps(cx, e));
    }

    /// «ReadableStreamCancel», шаг 6: «close steps» с `undefined`.
    pub(super) fn close_requests<'s>(&self, cx: &mut Scope<'s, '_>) {
        self.drain_requests(cx, |cx, request| {
            let u = JsValue::undefined(cx);
            request.settle(cx, u, true);
        });
    }

    pub(super) fn closed_promise<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<JsPromise<'s>> {
        self.closed.get(cx)
    }

    /// «ReadableStreamBYOBReaderRead» для разветвления `tee` (наименьшее
    /// чтение — 1).
    pub(super) fn read_for_tee<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        view: JsBuffer<'s>,
        tee: Gc<'s, ByteTee>,
        for_branch_2: bool,
    ) {
        let Some(stream) = self.stream.get(cx) else {
            return;
        };
        let request = Gc::new(
            cx,
            ReadInto {
                promise: TracedPromise::empty(),
                tee: Member::empty(),
                for_branch_2,
            },
        );
        request.tee.set(cx, Some(tee));
        stream.disturbed.set(cx, true);
        if stream.state.get(cx) == State::Errored {
            let e = stream.error_value(cx);
            request.error_steps(cx, e);
        } else if let Some(controller) = stream.byte_controller.get(cx) {
            pull_into(cx, controller, view, 1, request);
        }
    }

    /// «ReadableStreamBYOBReaderRelease».
    pub(super) fn release<'s>(&self, cx: &mut Scope<'s, '_>) {
        let Some(stream) = self.stream.get(cx) else {
            return;
        };
        let e = type_error(cx, RELEASED);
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
            release_steps(cx, controller);
        }
        stream.byob_reader.set(cx, None);
        self.stream.set(cx, None);
        let e = type_error(cx, "Releasing BYOB reader");
        self.drain_requests(cx, |cx, request| request.error_steps(cx, e));
    }
}

impl<D: StreamTypes> ReadableStreamBYOBReaderMethods<D> for ReadableStreamByobReader {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        stream: Gc<'s, ReadableStream>,
    ) -> Fallible<Gc<'s, Self>> {
        ReadableStreamByobReader::acquire(cx, stream)
    }

    fn closed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        this.closed.get(cx).ok_or(Error::Thrown)
    }

    fn read<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        view: JsBuffer<'s>,
        options: ReadableStreamBYOBReaderReadOptions,
    ) -> Fallible<JsPromise<'s>> {
        const PREFIX: &str = "This readable stream reader cannot be used to read as the";
        let byte_length = view.byte_length(cx);
        if byte_length == 0 {
            return Err(Error::Type(format!(
                "{PREFIX} view has byte length equal to 0"
            )));
        }
        let buffer = view.buffer(cx);
        if buffer.is_none_or(|b| b.byte_length(cx) == 0) {
            return Err(Error::Type(format!(
                "{PREFIX} viewed array buffer has 0 byte length"
            )));
        }
        if buffer.is_none_or(|b| b.is_detached(cx)) {
            return Err(Error::Type(format!(
                "{PREFIX} viewed array buffer is detached"
            )));
        }
        let min = options.min;
        if min == 0 {
            return Err(Error::Type("min cannot be 0".into()));
        }
        let kind = view.kind();
        if kind == BufferKind::DataView {
            if min > byte_length as u64 {
                return Err(Error::Range(
                    "min cannot be larger than view's byteLength".into(),
                ));
            }
        } else if min > (byte_length / kind.element_size()) as u64 {
            return Err(Error::Range(
                "min cannot be larger than view's length".into(),
            ));
        }
        let Some(stream) = this.stream.get(cx) else {
            return Err(Error::Type(
                "This readable stream reader has been released and cannot be used to read from its previous owner stream"
                    .into(),
            ));
        };
        let p = new_promise(cx)?;
        let request = Gc::new(
            cx,
            ReadInto {
                promise: TracedPromise::empty(),
                tee: Member::empty(),
                for_branch_2: false,
            },
        );
        request.promise.set(cx, Some(p));
        // «ReadableStreamBYOBReaderRead».
        stream.disturbed.set(cx, true);
        if stream.state.get(cx) == State::Errored {
            let e = stream.error_value(cx);
            request.error_steps(cx, e);
        } else if let Some(controller) = stream.byte_controller.get(cx) {
            pull_into(cx, controller, view, min as usize, request);
        }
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
