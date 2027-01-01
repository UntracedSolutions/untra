//! `pipeTo` (Streams «ReadableStreamPipeTo»). Порт Blink `pipe_to_engine.cc`
//! (тег — `versions.toml`): порядок проверок, микрозадача на кусок и ожидание
//! последней записи перед завершением — как там.

use super::readable::{ReadableStream, ReadableStreamDefaultReader, State, stream_cancel};
use super::writable::{WritableStream, WritableStreamDefaultWriter, abort_signals};
use super::{
    exception, new_promise, parked_data, reject, rejected, resolve_undefined, resolved, type_error,
};
use untra_js::{
    AnyGc, Args, Error, Fallible, Gc, GcCell, JsFunction, JsObject, JsPromise, JsValue, Member,
    Scope, ScriptPromise, Trace, TracedPromise, TracedRef, to_js,
};

/// Действие завершения (Blink `shutdown_action_`).
#[derive(Clone, Copy)]
enum Action {
    /// «WritableStreamAbort(dest, error)».
    Abort,
    /// «ReadableStreamCancel(source, error)».
    Cancel,
    /// «WritableStreamDefaultWriterCloseWithErrorPropagation(writer)».
    Close,
    /// Действия алгоритма срыва по сигналу.
    Signal,
}

#[derive(Clone, Copy)]
pub(crate) struct Options {
    pub(crate) prevent_abort: bool,
    pub(crate) prevent_cancel: bool,
    pub(crate) prevent_close: bool,
}

#[derive(Clone, Copy)]
struct Flags {
    shutting_down: bool,
    reading: bool,
    has_error: bool,
    action: Action,
    /// Сколько действий алгоритма срыва ещё не исполнилось.
    waiting: u32,
    /// `finalize` уже исполнен.
    finalized: bool,
}

/// Одна перекачка; живёт у потока-источника, реакции находят её по номеру.
#[derive(Trace)]
pub(crate) struct Pipe {
    #[no_trace]
    id: u32,
    #[no_trace]
    options: Options,
    #[no_trace]
    flags: GcCell<Flags>,
    /// Алгоритм срыва, добавленный к сигналу, и связь, которая его держит.
    #[no_trace]
    abort_algorithm: GcCell<Option<u64>>,
    /// Сигнал алгоритма срыва (Blink: ручка держит сигнал сильно).
    signal: TracedRef,
    source: Member<ReadableStream>,
    dest: Member<WritableStream>,
    reader: Member<ReadableStreamDefaultReader>,
    writer: Member<WritableStreamDefaultWriter>,
    promise: TracedPromise,
    /// Промис ожидания всех действий алгоритма срыва.
    all: TracedPromise,
    last_write: TracedPromise,
    shutdown_error: TracedRef,
    /// Кусок, ждущий своей микрозадачи.
    chunk: TracedRef,
}

type Reaction<'s> = Fallible<JsValue<'s>>;

fn undefined<'s>(cx: &mut Scope<'s, '_>) -> Reaction<'s> {
    Ok(JsValue::undefined(cx))
}

/// Данные реакций: `[источник, номер перекачки]`.
fn data<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>) -> JsValue<'s> {
    let source: JsValue<'s> = match pipe.source.get(cx) {
        Some(source) => to_js(cx, source).into(),
        None => JsValue::undefined(cx),
    };
    let id = JsValue::number(cx, f64::from(pipe.id));
    JsObject::array(cx, &[source, id]).into()
}

/// Перекачка реакции; завершённая или сменившаяся — `None`.
fn pipe_of<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Option<Gc<'s, Pipe>> {
    let (source, id) = parked_data::<ReadableStream>(cx, a.data())?;
    source.pipe(cx).filter(|pipe| pipe.id == id)
}

/// Исход операции потока как промис: исключение — отклонённый промис.
fn settled<'s>(cx: &mut Scope<'s, '_>, r: Fallible<JsPromise<'s>>) -> Fallible<ScriptPromise<'s>> {
    match r {
        Ok(p) => Ok(p.promise(cx)),
        Err(e) => {
            let e = exception(cx, e);
            rejected(cx, e)
        }
    }
}

/// «ReadableStreamPipeTo»: `source` и `dest` не заперты.
pub(crate) fn start<'s>(
    cx: &mut Scope<'s, '_>,
    source: Gc<'s, ReadableStream>,
    dest: Gc<'s, WritableStream>,
    options: Options,
    signal: Option<AnyGc<'s>>,
) -> Fallible<JsPromise<'s>> {
    let reader = ReadableStreamDefaultReader::acquire(cx, source)?;
    let writer = WritableStreamDefaultWriter::acquire(cx, dest)?;
    source.set_disturbed(cx);
    let promise = new_promise(cx)?;
    let id = source.next_pipe_id(cx);
    let pipe = Gc::new(
        cx,
        Pipe {
            id,
            options,
            flags: GcCell::new(Flags {
                shutting_down: false,
                reading: false,
                has_error: false,
                action: Action::Close,
                waiting: 0,
                finalized: false,
            }),
            abort_algorithm: GcCell::new(None),
            signal: TracedRef::empty(),
            source: Member::empty(),
            dest: Member::empty(),
            reader: Member::empty(),
            writer: Member::empty(),
            promise: TracedPromise::empty(),
            all: TracedPromise::empty(),
            last_write: TracedPromise::empty(),
            shutdown_error: TracedRef::empty(),
            chunk: TracedRef::empty(),
        },
    );
    pipe.source.set(cx, Some(source));
    pipe.dest.set(cx, Some(dest));
    pipe.reader.set(cx, Some(reader));
    pipe.writer.set(cx, Some(writer));
    pipe.promise.set(cx, Some(promise));
    source.set_pipe(cx, Some(pipe));
    let data = data(cx, pipe);

    if let Some(signal) = signal
        && let Some(hook) = abort_signals()
    {
        if let Some(reason) = hook.aborted(cx, signal) {
            shutdown_with_action(cx, pipe, Action::Signal, Some(reason));
            return Ok(promise);
        }
        if let Some(f) = JsFunction::native_with_data(cx, on_signal_abort, "", 1, data) {
            let id = hook.on_abort(cx, signal, f);
            // Сигнал мог сорваться прямо в `on_abort` и завершить перекачку.
            if let Some(value) = hook.signal_value(cx, signal) {
                if pipe.flags.get(cx).finalized {
                    hook.remove_abort(cx, value, id);
                } else {
                    pipe.signal.set(cx, Some(value));
                    pipe.abort_algorithm.set(cx, Some(id));
                }
            }
        }
    }

    if check_initial_state(cx, pipe) {
        if let Some(closed) = reader.closed_promise(cx) {
            let _ = closed
                .promise(cx)
                .then(cx, on_reader_closed, on_readable_error, data);
        }
        if let Some(closed) = writer.closed_promise(cx) {
            let _ = closed
                .promise(cx)
                .upon_rejection(cx, on_writable_error, data);
        }
        handle_next_event(cx, pipe);
    }
    Ok(promise)
}

/// Blink `CheckInitialState`: `false` — перекачка уже завершается.
fn check_initial_state<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>) -> bool {
    let (Some(source), Some(dest)) = (pipe.source.get(cx), pipe.dest.get(cx)) else {
        return false;
    };
    let state = source.state(cx);
    if state == State::Errored {
        let e = source.error_value(cx);
        readable_error(cx, pipe, e);
        return false;
    }
    if dest.is_errored(cx) {
        let e = dest.error_value(cx);
        writable_error(cx, pipe, e);
        return false;
    }
    if state == State::Closed {
        readable_closed(cx, pipe);
        return false;
    }
    if dest.is_closing_or_closed(cx) {
        let e = type_error(cx, "Destination stream closed");
        if pipe.options.prevent_cancel {
            shutdown(cx, pipe, Some(e));
        } else {
            shutdown_with_action(cx, pipe, Action::Cancel, Some(e));
        }
        return false;
    }
    true
}

fn handle_next_event<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>) {
    if pipe.flags.get(cx).shutting_down {
        return;
    }
    let (Some(reader), Some(writer)) = (pipe.reader.get(cx), pipe.writer.get(cx)) else {
        return;
    };
    let Some(desired_size) = writer.desired_size_internal(cx) else {
        return;
    };
    if desired_size <= 0.0 {
        if let Some(ready) = writer.ready_promise(cx) {
            let data = data(cx, pipe);
            let _ = ready
                .promise(cx)
                .then(cx, on_writer_ready, on_writable_error, data);
        }
        return;
    }
    pipe.flags.with(cx, |f| f.reading = true);
    reader.read_for_pipe(cx, pipe);
}

/// Шаги куска запроса чтения: запись — в своей микрозадаче.
pub(crate) fn chunk_steps<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>, chunk: JsValue<'s>) {
    pipe.chunk.set(cx, Some(chunk));
    let data = data(cx, pipe);
    let u = JsValue::undefined(cx);
    if let Ok(p) = resolved(cx, u) {
        let _ = p.upon_fulfillment(cx, on_chunk, data);
    }
}

/// Шаги закрытия запроса чтения.
pub(crate) fn close_steps<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>) {
    readable_closed(cx, pipe);
}

/// Шаги ошибки запроса чтения.
pub(crate) fn error_steps<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>, e: JsValue<'s>) {
    pipe.flags.with(cx, |f| f.reading = false);
    if pipe.flags.get(cx).shutting_down {
        return;
    }
    readable_error(cx, pipe, e);
}

fn on_chunk<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Reaction<'s> {
    let Some(pipe) = pipe_of(cx, a) else {
        return undefined(cx);
    };
    pipe.flags.with(cx, |f| f.reading = false);
    if pipe.flags.get(cx).shutting_down {
        return undefined(cx);
    }
    let chunk = match pipe.chunk.get(cx) {
        Some(chunk) => chunk,
        None => JsValue::undefined(cx),
    };
    pipe.chunk.set(cx, None);
    if let Some(writer) = pipe.writer.get(cx) {
        let written = writer.write(cx, chunk);
        let write = match written {
            Ok(p) => Some(p),
            Err(e) => {
                // Отказ записи — отклонённый промис, как у `writer.write()`.
                let e = exception(cx, e);
                let p = JsPromise::new(cx);
                if let Some(p) = p {
                    reject(cx, p, e);
                }
                p
            }
        };
        if let Some(write) = write {
            let data = data(cx, pipe);
            let _ = write
                .promise(cx)
                .upon_rejection(cx, on_writable_error, data);
            pipe.last_write.set(cx, Some(write));
        }
    }
    handle_next_event(cx, pipe);
    undefined(cx)
}

fn on_reader_closed<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Reaction<'s> {
    if let Some(pipe) = pipe_of(cx, a)
        && !pipe.flags.get(cx).reading
    {
        readable_closed(cx, pipe);
    }
    undefined(cx)
}

fn on_readable_error<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Reaction<'s> {
    if let Some(pipe) = pipe_of(cx, a) {
        readable_error(cx, pipe, a.get(0));
    }
    undefined(cx)
}

fn on_writable_error<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Reaction<'s> {
    if let Some(pipe) = pipe_of(cx, a) {
        writable_error(cx, pipe, a.get(0));
    }
    undefined(cx)
}

fn on_writer_ready<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Reaction<'s> {
    if let Some(pipe) = pipe_of(cx, a) {
        handle_next_event(cx, pipe);
    }
    undefined(cx)
}

/// Алгоритм срыва по сигналу; причина — первый аргумент.
fn on_signal_abort<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Reaction<'s> {
    if let Some(pipe) = pipe_of(cx, a) {
        shutdown_with_action(cx, pipe, Action::Signal, Some(a.get(0)));
    }
    undefined(cx)
}

fn readable_error<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>, e: JsValue<'s>) {
    if pipe.flags.get(cx).shutting_down {
        return;
    }
    if pipe.options.prevent_abort {
        shutdown(cx, pipe, Some(e));
    } else {
        shutdown_with_action(cx, pipe, Action::Abort, Some(e));
    }
}

fn writable_error<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>, e: JsValue<'s>) {
    if pipe.flags.get(cx).shutting_down {
        return;
    }
    if pipe.options.prevent_cancel {
        shutdown(cx, pipe, Some(e));
    } else {
        shutdown_with_action(cx, pipe, Action::Cancel, Some(e));
    }
}

fn readable_closed<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>) {
    if pipe.options.prevent_close {
        shutdown(cx, pipe, None);
    } else {
        shutdown_with_action(cx, pipe, Action::Close, None);
    }
}

fn set_shutdown_error<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>, e: Option<JsValue<'s>>) {
    if let Some(e) = e {
        pipe.shutdown_error.set(cx, Some(e));
        pipe.flags.with(cx, |f| f.has_error = true);
    }
}

fn shutdown_error<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>) -> Option<JsValue<'s>> {
    if !pipe.flags.get(cx).has_error {
        return None;
    }
    Some(match pipe.shutdown_error.get(cx) {
        Some(e) => e,
        None => JsValue::undefined(cx),
    })
}

/// «Shutdown with an action».
fn shutdown_with_action<'s>(
    cx: &mut Scope<'s, '_>,
    pipe: Gc<'s, Pipe>,
    action: Action,
    error: Option<JsValue<'s>>,
) {
    if pipe.flags.get(cx).shutting_down {
        return;
    }
    pipe.flags.with(cx, |f| {
        f.shutting_down = true;
        f.action = action;
    });
    set_shutdown_error(cx, pipe, error);
    let data = data(cx, pipe);
    let p = if should_write_queued_chunks(cx, pipe) {
        write_queued_chunks(cx, pipe).and_then(|p| {
            p.upon_fulfillment(cx, on_invoke_action, data)
                .map_err(|e| Error::value(cx, e))
        })
    } else {
        invoke_shutdown_action(cx, pipe)
    };
    if let Ok(p) = p {
        let _ = p.then(cx, on_finalize_original, on_finalize_new, data);
    }
}

/// «Shutdown».
fn shutdown<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>, error: Option<JsValue<'s>>) {
    if pipe.flags.get(cx).shutting_down {
        return;
    }
    pipe.flags.with(cx, |f| f.shutting_down = true);
    if should_write_queued_chunks(cx, pipe) {
        set_shutdown_error(cx, pipe, error);
        if let Ok(p) = write_queued_chunks(cx, pipe) {
            let data = data(cx, pipe);
            let _ = p.upon_fulfillment(cx, on_finalize_original, data);
        }
    } else {
        finalize(cx, pipe, error);
    }
}

fn should_write_queued_chunks<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>) -> bool {
    pipe.dest
        .get(cx)
        .is_some_and(|dest| dest.is_writable(cx) && !dest.close_queued_or_in_flight(cx))
}

/// Промис последней записи без её ошибки.
fn write_queued_chunks<'s>(
    cx: &mut Scope<'s, '_>,
    pipe: Gc<'s, Pipe>,
) -> Fallible<ScriptPromise<'s>> {
    match pipe.last_write.get(cx) {
        Some(write) => {
            let u = JsValue::undefined(cx);
            write
                .promise(cx)
                .upon_rejection(cx, on_ignore, u)
                .map_err(|e| Error::value(cx, e))
        }
        None => {
            let u = JsValue::undefined(cx);
            resolved(cx, u)
        }
    }
}

fn on_ignore<'s>(cx: &mut Scope<'s, '_>, _: &Args<'s>) -> Reaction<'s> {
    undefined(cx)
}

fn invoke_shutdown_action<'s>(
    cx: &mut Scope<'s, '_>,
    pipe: Gc<'s, Pipe>,
) -> Fallible<ScriptPromise<'s>> {
    let error = match shutdown_error(cx, pipe) {
        Some(e) => e,
        None => JsValue::undefined(cx),
    };
    match pipe.flags.get(cx).action {
        Action::Abort => {
            let dest = pipe.dest.get(cx).ok_or(Error::Thrown)?;
            let r = dest.abort(cx, error);
            settled(cx, r)
        }
        Action::Cancel => {
            let source = pipe.source.get(cx).ok_or(Error::Thrown)?;
            let r = stream_cancel(cx, source, error);
            settled(cx, r)
        }
        Action::Close => {
            let writer = pipe.writer.get(cx).ok_or(Error::Thrown)?;
            match writer.close_with_error_propagation(cx) {
                Ok(p) => Ok(p),
                Err(e) => {
                    let e = exception(cx, e);
                    rejected(cx, e)
                }
            }
        }
        Action::Signal => signal_actions(cx, pipe, error),
    }
}

/// Действия алгоритма срыва и ожидание их всех (Blink `AbortAlgorithmAction`).
fn signal_actions<'s>(
    cx: &mut Scope<'s, '_>,
    pipe: Gc<'s, Pipe>,
    error: JsValue<'s>,
) -> Fallible<ScriptPromise<'s>> {
    let mut actions = [None, None];
    if !pipe.options.prevent_abort
        && let Some(dest) = pipe.dest.get(cx)
        && dest.is_writable(cx)
    {
        let r = dest.abort(cx, error);
        actions[0] = Some(settled(cx, r)?);
    }
    if !pipe.options.prevent_cancel
        && let Some(source) = pipe.source.get(cx)
        && source.state(cx) == State::Readable
    {
        let r = stream_cancel(cx, source, error);
        actions[1] = Some(settled(cx, r)?);
    }
    let count = actions.iter().flatten().count() as u32;
    if count == 0 {
        let u = JsValue::undefined(cx);
        return resolved(cx, u);
    }
    let all = new_promise(cx)?;
    pipe.all.set(cx, Some(all));
    pipe.flags.with(cx, |f| f.waiting = count);
    let data = data(cx, pipe);
    for action in actions.into_iter().flatten() {
        let _ = action.then(cx, on_action_fulfilled, on_action_rejected, data);
    }
    Ok(all.promise(cx))
}

fn on_action_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Reaction<'s> {
    if let Some(pipe) = pipe_of(cx, a) {
        let left = pipe.flags.with(cx, |f| {
            f.waiting = f.waiting.saturating_sub(1);
            f.waiting
        });
        if left == 0
            && let Some(all) = pipe.all.get(cx)
        {
            resolve_undefined(cx, all);
        }
    }
    undefined(cx)
}

fn on_action_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Reaction<'s> {
    if let Some(pipe) = pipe_of(cx, a)
        && let Some(all) = pipe.all.get(cx)
    {
        reject(cx, all, a.get(0));
    }
    undefined(cx)
}

fn on_invoke_action<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Reaction<'s> {
    let Some(pipe) = pipe_of(cx, a) else {
        return undefined(cx);
    };
    Ok(invoke_shutdown_action(cx, pipe)?.object().into())
}

fn on_finalize_original<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Reaction<'s> {
    if let Some(pipe) = pipe_of(cx, a) {
        let error = shutdown_error(cx, pipe);
        finalize(cx, pipe, error);
    }
    undefined(cx)
}

fn on_finalize_new<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Reaction<'s> {
    if let Some(pipe) = pipe_of(cx, a) {
        finalize(cx, pipe, Some(a.get(0)));
    }
    undefined(cx)
}

/// «Finalize»: отпускает писателя и читателя, исполняет промис перекачки.
fn finalize<'s>(cx: &mut Scope<'s, '_>, pipe: Gc<'s, Pipe>, error: Option<JsValue<'s>>) {
    if let Some(writer) = pipe.writer.get(cx) {
        writer.release(cx);
    }
    if let Some(reader) = pipe.reader.get(cx) {
        reader.release(cx);
    }
    pipe.flags.with(cx, |f| f.finalized = true);
    // Blink `Finalize`: `RemoveAlgorithm` у сигнала.
    if let Some(id) = pipe.abort_algorithm.with(cx, Option::take)
        && let Some(hook) = abort_signals()
    {
        if let Some(signal) = pipe.signal.get(cx) {
            hook.remove_abort(cx, signal, id);
        }
        pipe.signal.set(cx, None);
    }
    if let Some(source) = pipe.source.get(cx) {
        source.set_pipe(cx, None);
    }
    let Some(promise) = pipe.promise.get(cx) else {
        return;
    };
    match error {
        Some(e) => reject(cx, promise, e),
        None => resolve_undefined(cx, promise),
    }
}
