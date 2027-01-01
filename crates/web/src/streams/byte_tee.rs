//! `ReadableStream.prototype.tee()` байтового потока (Streams
//! «ReadableByteStreamTee»). Перенос Blink `byte_stream_tee_engine.cc`
//! (Chromium 157.0.8103.78): порядок шагов — оттуда, включая разбор куска
//! отдельной микрозадачей и смену читателя исходного потока между обычным и
//! BYOB.

use super::byte::{self, ReadableByteStreamController, ReadableStreamByobReader};
use super::readable::{ReadableStream, ReadableStreamDefaultReader, stream_cancel};
use super::{exception, new_promise, reject, resolve, resolve_undefined, resolved};
use untra_js::{
    Args, BufferKind, Error, Fallible, Gc, GcCell, JsBuffer, JsFunction, JsObject, JsPromise,
    JsValue, Member, Scope, Trace, TracedPromise, TracedRef, to_js,
};

type Controller<'s> = Gc<'s, ReadableByteStreamController>;

#[derive(Clone, Copy, Default)]
struct Flags {
    reading: bool,
    read_again: [bool; 2],
    canceled: [bool; 2],
}

/// Состояние разветвления; живёт в исходном потоке.
#[derive(Trace)]
pub(crate) struct ByteTee {
    #[no_trace]
    flags: GcCell<Flags>,
    stream: Member<ReadableStream>,
    reason1: TracedRef,
    reason2: TracedRef,
    controller1: Member<ReadableByteStreamController>,
    controller2: Member<ReadableByteStreamController>,
    cancel_promise: TracedPromise,
}

type Tee<'s> = Gc<'s, ByteTee>;

fn controller<'s>(cx: &mut Scope<'s, '_>, tee: Tee<'s>, branch: usize) -> Option<Controller<'s>> {
    if branch == 0 {
        tee.controller1.get(cx)
    } else {
        tee.controller2.get(cx)
    }
}

fn resolve_cancel(cx: &mut Scope<'_, '_>, tee: Tee<'_>) {
    let canceled = tee.flags.get(cx).canceled;
    if (!canceled[0] || !canceled[1])
        && let Some(p) = tee.cancel_promise.get(cx)
    {
        resolve_undefined(cx, p);
    }
}

/// Срывает контроллер ветви исключением неудавшегося шага; `false` — шаг не удался.
fn checked<'s>(cx: &mut Scope<'s, '_>, c: Controller<'s>, result: Fallible<()>) -> bool {
    match result {
        Ok(()) => true,
        Err(e) => {
            let e = exception(cx, e);
            byte::error(cx, c, e);
            false
        }
    }
}

/// Алгоритм вытягивания ветви `branch`.
fn pull<'s>(cx: &mut Scope<'s, '_>, tee: Tee<'s>, branch: usize) {
    if tee.flags.get(cx).reading {
        tee.flags.with(cx, |f| f.read_again[branch] = true);
        return;
    }
    tee.flags.with(cx, |f| f.reading = true);
    let view = controller(cx, tee, branch)
        .and_then(|c| byte::get_byob_request(cx, c))
        .and_then(|request| byte::request_view(cx, request));
    match view {
        None => pull_with_default_reader(cx, tee),
        Some(view) => pull_with_byob_reader(cx, tee, view, branch),
    }
}

fn pull_with_default_reader<'s>(cx: &mut Scope<'s, '_>, tee: Tee<'s>) {
    let Some(stream) = tee.stream.get(cx) else {
        return;
    };
    if let Some(reader) = stream.byob_reader.get(cx) {
        reader.release(cx);
        let Ok(reader) = ReadableStreamDefaultReader::acquire(cx, stream) else {
            return;
        };
        let closed = reader.closed_promise(cx);
        let reader = to_js(cx, reader).into();
        forward_reader_error(cx, stream, reader, closed);
    }
    if let Some(reader) = stream.reader.get(cx) {
        reader.read_for_byte_tee(cx, tee);
    }
}

fn pull_with_byob_reader<'s>(
    cx: &mut Scope<'s, '_>,
    tee: Tee<'s>,
    view: JsBuffer<'s>,
    branch: usize,
) {
    let Some(stream) = tee.stream.get(cx) else {
        return;
    };
    if let Some(reader) = stream.reader.get(cx) {
        reader.release(cx);
        let Ok(reader) = ReadableStreamByobReader::acquire(cx, stream) else {
            return;
        };
        let closed = reader.closed_promise(cx);
        let reader = to_js(cx, reader).into();
        forward_reader_error(cx, stream, reader, closed);
    }
    if let Some(reader) = stream.byob_reader.get(cx) {
        reader.read_for_tee(cx, view, tee, branch == 1);
    }
}

/// «forwardReaderError»: срыв читателя срывает обе ветви, пока читатель —
/// действующий. Данные реакции — пара «поток, читатель».
fn forward_reader_error<'s>(
    cx: &mut Scope<'s, '_>,
    stream: Gc<'s, ReadableStream>,
    reader: JsValue<'s>,
    closed: Option<JsPromise<'s>>,
) {
    let stream = to_js(cx, stream).into();
    let data = JsObject::array(cx, &[stream, reader]).into();
    if let Some(closed) = closed {
        let _ = closed
            .promise(cx)
            .upon_rejection(cx, on_closed_rejected, data);
    }
}

fn on_closed_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let u = JsValue::undefined(cx);
    let Some(pair) = a.data().as_object() else {
        return Ok(u);
    };
    let stream = pair.get(cx, "0").map_err(|e| Error::value(cx, e))?;
    let reader = pair.get(cx, "1").map_err(|e| Error::value(cx, e))?;
    let Some(stream) = stream.downcast::<ReadableStream>(cx) else {
        return Ok(u);
    };
    let current: Option<JsValue<'s>> = match stream.reader.get(cx) {
        Some(r) => Some(to_js(cx, r).into()),
        None => stream.byob_reader.get(cx).map(|r| to_js(cx, r).into()),
    };
    if current != Some(reader) {
        return Ok(u);
    }
    if let Some(tee) = stream.byte_tee.get(cx) {
        for branch in 0..2 {
            if let Some(c) = controller(cx, tee, branch) {
                byte::error(cx, c, a.get(0));
            }
        }
        resolve_cancel(cx, tee);
    }
    Ok(u)
}

/// Разбор куска — микрозадачей: реакция на исполненный `undefined` промис;
/// кусок едет в данных реакции (значением промиса он был бы проверен на `then`). `body` — ветвь BYOB-чтения
/// (вторая — `true`) либо `None` для обычного.
fn defer<'s>(cx: &mut Scope<'s, '_>, tee: Tee<'s>, chunk: JsValue<'s>, body: Option<bool>) {
    let Some(stream) = tee.stream.get(cx) else {
        return;
    };
    let data: JsValue<'s> = to_js(cx, stream).into();
    let data = JsObject::array(cx, &[data, chunk]).into();
    let u = JsValue::undefined(cx);
    if let Ok(p) = resolved(cx, u) {
        let _ = match body {
            None => p.upon_fulfillment(cx, chunk_body, data),
            Some(false) => p.upon_fulfillment(cx, into_body_1, data),
            Some(true) => p.upon_fulfillment(cx, into_body_2, data),
        };
    }
}

fn tee_of<'s>(cx: &mut Scope<'s, '_>, data: JsValue<'s>) -> Option<Tee<'s>> {
    data.downcast::<ReadableStream>(cx)?.byte_tee.get(cx)
}

/// Кусок и разветвление из аргументов отложенного разбора.
fn deferred<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<Option<(Tee<'s>, JsBuffer<'s>)>> {
    let Some(pair) = a.data().as_object() else {
        return Ok(None);
    };
    let stream = pair.get(cx, "0").map_err(|e| Error::value(cx, e))?;
    let chunk = pair.get(cx, "1").map_err(|e| Error::value(cx, e))?;
    let Some(tee) = tee_of(cx, stream) else {
        return Ok(None);
    };
    Ok(chunk.as_buffer().map(|chunk| (tee, chunk)))
}

/// «CloneAsUint8Array»; при неудаче срывает обе ветви и отменяет исходный поток.
fn clone_chunk<'s>(
    cx: &mut Scope<'s, '_>,
    tee: Tee<'s>,
    chunk: JsBuffer<'s>,
) -> Option<JsBuffer<'s>> {
    let bytes = chunk.to_vec(cx);
    if let Some(clone) = JsBuffer::new(cx, BufferKind::Uint8, bytes) {
        return Some(clone);
    }
    let e = exception(cx, Error::Range("Array buffer allocation failed".into()));
    for branch in 0..2 {
        if let Some(c) = controller(cx, tee, branch) {
            byte::error(cx, c, e);
        }
    }
    if let Some(stream) = tee.stream.get(cx)
        && let Some(promise) = tee.cancel_promise.get(cx)
    {
        settle_cancel(cx, stream, promise, e);
    }
    None
}

fn settle_cancel<'s>(
    cx: &mut Scope<'s, '_>,
    stream: Gc<'s, ReadableStream>,
    promise: JsPromise<'s>,
    reason: JsValue<'s>,
) {
    match stream_cancel(cx, stream, reason) {
        Ok(result) => {
            // Исход отмены переносится реакциями: исполнение промисом читало бы
            // `then`, что видно странице.
            let data: JsValue<'s> = to_js(cx, stream).into();
            let _ = result
                .promise(cx)
                .then(cx, on_cancel_fulfilled, on_cancel_rejected, data);
        }
        Err(e) => {
            let e = exception(cx, e);
            reject(cx, promise, e);
        }
    }
}

fn on_cancel_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(tee) = tee_of(cx, a.data())
        && let Some(p) = tee.cancel_promise.get(cx)
    {
        resolve(cx, p, a.get(0));
    }
    Ok(JsValue::undefined(cx))
}

fn on_cancel_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(tee) = tee_of(cx, a.data())
        && let Some(p) = tee.cancel_promise.get(cx)
    {
        reject(cx, p, a.get(0));
    }
    Ok(JsValue::undefined(cx))
}

/// Завершение разбора куска: повторное вытягивание, если его просили.
fn finish_chunk<'s>(cx: &mut Scope<'s, '_>, tee: Tee<'s>) {
    tee.flags.with(cx, |f| f.reading = false);
    let read_again = tee.flags.get(cx).read_again;
    if read_again[0] {
        pull(cx, tee, 0);
    } else if read_again[1] {
        pull(cx, tee, 1);
    }
}

/// «chunk steps» запроса обычного читателя.
pub(super) fn chunk_steps<'s>(cx: &mut Scope<'s, '_>, tee: Tee<'s>, chunk: JsValue<'s>) {
    defer(cx, tee, chunk, None);
}

fn chunk_body<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let u = JsValue::undefined(cx);
    let Some((tee, chunk1)) = deferred(cx, a)? else {
        return Ok(u);
    };
    tee.flags.with(cx, |f| f.read_again = [false; 2]);
    let canceled = tee.flags.get(cx).canceled;
    let mut chunk2 = chunk1;
    if !canceled[0] && !canceled[1] {
        let Some(clone) = clone_chunk(cx, tee, chunk1) else {
            return Ok(u);
        };
        chunk2 = clone;
    }
    for (branch, chunk) in [chunk1, chunk2].into_iter().enumerate() {
        if !canceled[branch]
            && let Some(c) = controller(cx, tee, branch)
        {
            let result = byte::enqueue(cx, c, chunk);
            if !checked(cx, c, result) {
                return Ok(u);
            }
        }
    }
    finish_chunk(cx, tee);
    Ok(u)
}

/// «close steps» запроса обычного читателя.
pub(super) fn close_steps<'s>(cx: &mut Scope<'s, '_>, tee: Tee<'s>) {
    tee.flags.with(cx, |f| f.reading = false);
    let canceled = tee.flags.get(cx).canceled;
    for (branch, canceled) in canceled.into_iter().enumerate() {
        if !canceled && let Some(c) = controller(cx, tee, branch) {
            let result = byte::close(cx, c);
            if !checked(cx, c, result) {
                return;
            }
        }
    }
    for branch in 0..2 {
        if let Some(c) = controller(cx, tee, branch)
            && byte::has_pending_pull_intos(cx, c)
        {
            let result = byte::respond(cx, c, 0);
            if !checked(cx, c, result) {
                return;
            }
        }
    }
    resolve_cancel(cx, tee);
}

/// «error steps» обоих видов запросов.
pub(super) fn error_steps(cx: &mut Scope<'_, '_>, tee: Tee<'_>) {
    tee.flags.with(cx, |f| f.reading = false);
}

/// «chunk steps» запроса BYOB-читателя для ветви `for_branch_2`.
pub(super) fn read_into_chunk_steps<'s>(
    cx: &mut Scope<'s, '_>,
    tee: Tee<'s>,
    chunk: JsValue<'s>,
    for_branch_2: bool,
) {
    defer(cx, tee, chunk, Some(for_branch_2));
}

fn into_body_1<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    into_body(cx, a, 0)
}

fn into_body_2<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    into_body(cx, a, 1)
}

fn into_body<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>, byob: usize) -> Fallible<JsValue<'s>> {
    let u = JsValue::undefined(cx);
    let Some((tee, chunk)) = deferred(cx, a)? else {
        return Ok(u);
    };
    let other = 1 - byob;
    tee.flags.with(cx, |f| f.read_again = [false; 2]);
    let canceled = tee.flags.get(cx).canceled;
    let clone = if canceled[other] {
        None
    } else {
        match clone_chunk(cx, tee, chunk) {
            Some(clone) => Some(clone),
            None => return Ok(u),
        }
    };
    if !canceled[byob]
        && let Some(c) = controller(cx, tee, byob)
    {
        let result = byte::respond_with_new_view(cx, c, chunk);
        if !checked(cx, c, result) {
            return Ok(u);
        }
    }
    if let Some(clone) = clone
        && let Some(c) = controller(cx, tee, other)
    {
        let result = byte::enqueue(cx, c, clone);
        if !checked(cx, c, result) {
            return Ok(u);
        }
    }
    finish_chunk(cx, tee);
    Ok(u)
}

/// «close steps» запроса BYOB-читателя.
pub(super) fn read_into_close_steps<'s>(
    cx: &mut Scope<'s, '_>,
    tee: Tee<'s>,
    chunk: Option<JsBuffer<'s>>,
    for_branch_2: bool,
) {
    let byob = usize::from(for_branch_2);
    let other = 1 - byob;
    tee.flags.with(cx, |f| f.reading = false);
    let canceled = tee.flags.get(cx).canceled;
    for branch in [byob, other] {
        if !canceled[branch]
            && let Some(c) = controller(cx, tee, branch)
        {
            let result = byte::close(cx, c);
            if !checked(cx, c, result) {
                return;
            }
        }
    }
    if let Some(chunk) = chunk {
        if !canceled[byob]
            && let Some(c) = controller(cx, tee, byob)
        {
            let result = byte::respond_with_new_view(cx, c, chunk);
            if !checked(cx, c, result) {
                return;
            }
        }
        if !canceled[other]
            && let Some(c) = controller(cx, tee, other)
            && byte::has_pending_pull_intos(cx, c)
        {
            let result = byte::respond(cx, c, 0);
            if !checked(cx, c, result) {
                return;
            }
        }
    }
    resolve_cancel(cx, tee);
}

fn pull1_algorithm<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(tee) = tee_of(cx, a.data()) {
        pull(cx, tee, 0);
    }
    Ok(JsValue::undefined(cx))
}

fn pull2_algorithm<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(tee) = tee_of(cx, a.data()) {
        pull(cx, tee, 1);
    }
    Ok(JsValue::undefined(cx))
}

fn cancel<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>, branch: usize) -> Fallible<JsValue<'s>> {
    let Some(tee) = tee_of(cx, a.data()) else {
        return Ok(JsValue::undefined(cx));
    };
    tee.flags.with(cx, |f| f.canceled[branch] = true);
    let slot = if branch == 0 {
        &tee.reason1
    } else {
        &tee.reason2
    };
    slot.set(cx, Some(a.get(0)));
    let Some(promise) = tee.cancel_promise.get(cx) else {
        return Ok(JsValue::undefined(cx));
    };
    if tee.flags.get(cx).canceled[1 - branch]
        && let Some(stream) = tee.stream.get(cx)
    {
        let u = JsValue::undefined(cx);
        let reasons = [
            tee.reason1.get(cx).unwrap_or(u),
            tee.reason2.get(cx).unwrap_or(u),
        ];
        let composite = JsObject::array(cx, &reasons).into();
        settle_cancel(cx, stream, promise, composite);
    }
    Ok(promise.promise(cx).object().into())
}

fn cancel1_algorithm<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    cancel(cx, a, 0)
}

fn cancel2_algorithm<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    cancel(cx, a, 1)
}

/// «ReadableByteStreamTee».
pub(super) fn start<'s>(
    cx: &mut Scope<'s, '_>,
    stream: Gc<'s, ReadableStream>,
) -> Fallible<[Gc<'s, ReadableStream>; 2]> {
    let reader = ReadableStreamDefaultReader::acquire(cx, stream)?;
    let cancel_promise = new_promise(cx)?;
    let tee = Gc::new(
        cx,
        ByteTee {
            flags: GcCell::new(Flags::default()),
            stream: Member::empty(),
            reason1: TracedRef::empty(),
            reason2: TracedRef::empty(),
            controller1: Member::empty(),
            controller2: Member::empty(),
            cancel_promise: TracedPromise::empty(),
        },
    );
    tee.stream.set(cx, Some(stream));
    tee.cancel_promise.set(cx, Some(cancel_promise));
    stream.byte_tee.set(cx, Some(tee));

    let data: JsValue<'s> = to_js(cx, stream).into();
    let pull1 =
        JsFunction::native_with_data(cx, pull1_algorithm, "", 0, data).ok_or(Error::Thrown)?;
    let pull2 =
        JsFunction::native_with_data(cx, pull2_algorithm, "", 0, data).ok_or(Error::Thrown)?;
    let cancel1 =
        JsFunction::native_with_data(cx, cancel1_algorithm, "", 1, data).ok_or(Error::Thrown)?;
    let cancel2 =
        JsFunction::native_with_data(cx, cancel2_algorithm, "", 1, data).ok_or(Error::Thrown)?;
    let branch1 = byte::create_byte_stream(cx, pull1, cancel1)?;
    let branch2 = byte::create_byte_stream(cx, pull2, cancel2)?;
    let controller1 = branch1.byte_controller.get(cx);
    tee.controller1.set(cx, controller1);
    let controller2 = branch2.byte_controller.get(cx);
    tee.controller2.set(cx, controller2);
    let closed = reader.closed_promise(cx);
    let reader = to_js(cx, reader).into();
    forward_reader_error(cx, stream, reader, closed);
    Ok([branch1, branch2])
}
