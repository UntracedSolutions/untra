//! `WritableStream`, `WritableStreamDefaultWriter`,
//! `WritableStreamDefaultController` (Streams §5). Порядок шагов — Blink
//! `writable_stream.cc`, `writable_stream_default_writer.cc`,
//! `writable_stream_default_controller.cc`.

use super::queue::{Peek, Queue, valid_size};
use super::strategy::Strategy;
use super::transfer::CrossRealm;
use super::{
    StreamTypes, call_promise, dictionary_object, exception, method, new_promise, reject,
    resolve_undefined, resolved, type_error,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use untra_bindings::{
    WritableStreamDefaultControllerMethods, WritableStreamDefaultWriterMethods,
    WritableStreamMethods,
};
use untra_js::{
    AnyGc, Args, Error, Fallible, Gc, GcCell, JsFunction, JsObject, JsPromise, JsValue, Member,
    MemberVec, Scope, ScriptPromise, Trace, TracedPromise, TracedRef, Wrappable, WrapperSlot,
    to_js,
};

/// `AbortSignal` живёт в `untra-dom`: сигнал контроллера записи создаёт и срывает
/// верхний уровень. Ставится один раз на поток — [`set_abort_signals`]; без него
/// сигнала у контроллера нет и срыв потока его не трогает.
pub trait AbortSignals {
    /// Новый `AbortSignal` текущего realm (обёртка JS).
    fn create<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<JsValue<'s>>;
    /// DOM «signal abort» сигнала `signal` с причиной `reason`.
    fn abort<'s>(&self, cx: &mut Scope<'s, '_>, signal: JsValue<'s>, reason: JsValue<'s>);
    /// Причина срыва сигнала `signal` (параметр `signal` у `pipeTo`), если он
    /// уже сорван.
    fn aborted<'s>(&self, cx: &mut Scope<'s, '_>, signal: AnyGc<'s>) -> Option<JsValue<'s>>;
    /// DOM «add an abort algorithm» к `signal`: при срыве вызвать `algorithm` с
    /// причиной срыва первым аргументом. Возвращает идентификатор алгоритма для
    /// [`AbortSignals::remove_abort`]; он уникален среди живых алгоритмов связи.
    fn on_abort<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        signal: AnyGc<'s>,
        algorithm: JsFunction<'s>,
    ) -> u64;
    /// DOM «remove an abort algorithm»: снять алгоритм `id`, добавленный
    /// [`AbortSignals::on_abort`]: из списка сигнала он уходит сразу (как `AlgorithmHandle`
    /// в Blink). Неизвестный или уже снятый `id`, прерванный сигнал — не ошибка.
    fn remove_abort<'s>(&self, cx: &mut Scope<'s, '_>, signal: JsValue<'s>, id: u64);
    /// JS-значение сигнала `signal` (его держит перекачка, пока алгоритм не снят).
    fn signal_value<'s>(&self, cx: &mut Scope<'s, '_>, signal: AnyGc<'s>) -> Option<JsValue<'s>>;
    /// DOM «create a dependent abort signal» из `sources` (сигнал `Request`, Fetch): новый
    /// `AbortSignal` текущего realm, следующий за ними (прерванный источник — сразу его причина).
    fn dependent<'s>(&self, cx: &mut Scope<'s, '_>, sources: Vec<AnyGc<'s>>) -> Option<JsValue<'s>>;
}

thread_local! {
    static ABORT_SIGNALS: RefCell<Option<Rc<dyn AbortSignals>>> = const { RefCell::new(None) };
    static SYNC_CALL: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// Метод страницы, внутри которого алгоритмы стока идут синхронно: V8 добавляет к ошибке
/// встроенного преобразователя контекст самого внутреннего вызова API (в `pipeTo` и в
/// отложенных реакциях его нет — сверено с Chrome 157).
struct SyncCall(Option<&'static str>);

impl SyncCall {
    fn enter(context: &'static str) -> Self {
        SyncCall(SYNC_CALL.replace(Some(context)))
    }
}

impl Drop for SyncCall {
    fn drop(&mut self) {
        SYNC_CALL.set(self.0);
    }
}

/// Префикс ошибки от текущего синхронного вызова, если он есть.
pub(super) fn sync_call() -> Option<&'static str> {
    SYNC_CALL.get()
}

/// Связь с `AbortSignal` на этом потоке (поток — один изолят и его страницы).
pub fn set_abort_signals(hook: Rc<dyn AbortSignals>) {
    ABORT_SIGNALS.with(|h| *h.borrow_mut() = Some(hook));
}

pub(crate) fn abort_signals() -> Option<Rc<dyn AbortSignals>> {
    ABORT_SIGNALS.with(|h| h.borrow().clone())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Writable,
    Closed,
    Erroring,
    Errored,
}

#[derive(Trace)]
struct Request {
    promise: TracedPromise,
}

/// Streams «pending abort request».
#[derive(Trace)]
struct AbortRequest {
    promise: TracedPromise,
    reason: TracedRef,
    #[no_trace]
    was_already_erroring: bool,
}

#[derive(Trace)]
pub struct WritableStream {
    wrapper: WrapperSlot,
    #[no_trace]
    state: GcCell<State>,
    #[no_trace]
    backpressure: GcCell<bool>,
    stored_error: TracedRef,
    controller: Member<WritableStreamDefaultController>,
    writer: Member<WritableStreamDefaultWriter>,
    write_requests: MemberVec<Request>,
    in_flight_write: TracedPromise,
    close_request: TracedPromise,
    in_flight_close: TracedPromise,
    pending_abort: Member<AbortRequest>,
    /// Запрос срыва, чей алгоритм `abort` стока уже вызван и ждёт исхода.
    aborting: Member<AbortRequest>,
}

impl Wrappable for WritableStream {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "WritableStream"
    }
}

fn state_error<'s>(cx: &mut Scope<'s, '_>, action: &str, state: &str) -> JsValue<'s> {
    type_error(cx, &format!("Cannot {action} a {state} writable stream"))
}

fn released<'s>(cx: &mut Scope<'s, '_>, verbed: &str) -> JsValue<'s> {
    type_error(
        cx,
        &format!("This writable stream writer has been released and cannot be {verbed}"),
    )
}

impl WritableStream {
    /// «IsWritableStreamLocked».
    pub fn is_locked(&self, cx: &Scope<'_, '_>) -> bool {
        self.writer.get(cx).is_some()
    }

    pub(crate) fn error_value<'s>(&self, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        match self.stored_error.get(cx) {
            Some(v) => v,
            None => JsValue::undefined(cx),
        }
    }

    /// «WritableStreamCloseQueuedOrInFlight».
    pub(crate) fn close_queued_or_in_flight(&self, cx: &Scope<'_, '_>) -> bool {
        self.close_request.get(cx).is_some() || self.in_flight_close.get(cx).is_some()
    }

    /// «WritableStreamHasOperationMarkedInFlight».
    fn has_operation_in_flight(&self, cx: &Scope<'_, '_>) -> bool {
        self.in_flight_write.get(cx).is_some() || self.in_flight_close.get(cx).is_some()
    }

    pub(crate) fn is_writable(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.state.get(cx) == State::Writable
    }

    pub(crate) fn is_erroring(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.state.get(cx) == State::Erroring
    }

    pub(crate) fn is_errored(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.state.get(cx) == State::Errored
    }

    pub(crate) fn is_closing_or_closed(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.close_queued_or_in_flight(cx) || self.state.get(cx) == State::Closed
    }

    pub(super) fn default_controller<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
    ) -> Option<Gc<'s, WritableStreamDefaultController>> {
        self.controller.get(cx)
    }

    /// «WritableStreamDefaultControllerErrorIfNeeded» контроллера потока.
    pub(crate) fn error_if_needed<'s>(&self, cx: &mut Scope<'s, '_>, e: JsValue<'s>) {
        if let Some(controller) = self.controller.get(cx) {
            controller.error_if_needed(cx, e);
        }
    }

    /// «WritableStreamAbort».
    pub(crate) fn abort<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        reason: JsValue<'s>,
    ) -> Fallible<JsPromise<'s>> {
        if matches!(self.state.get(cx), State::Closed | State::Errored) {
            let p = new_promise(cx)?;
            resolve_undefined(cx, p);
            return Ok(p);
        }
        if let Some(controller) = self.controller.get(cx)
            && let Some(signal) = controller.signal.get(cx)
            && let Some(hook) = abort_signals()
        {
            hook.abort(cx, signal, reason);
        }
        let state = self.state.get(cx);
        if matches!(state, State::Closed | State::Errored) {
            let p = new_promise(cx)?;
            resolve_undefined(cx, p);
            return Ok(p);
        }
        if let Some(pending) = self.pending_abort.get(cx)
            && let Some(p) = pending.promise.get(cx)
        {
            return Ok(p);
        }
        let was_already_erroring = state == State::Erroring;
        let reason = if was_already_erroring {
            JsValue::undefined(cx)
        } else {
            reason
        };
        let p = new_promise(cx)?;
        let request = Gc::new(
            cx,
            AbortRequest {
                promise: TracedPromise::empty(),
                reason: TracedRef::empty(),
                was_already_erroring,
            },
        );
        request.promise.set(cx, Some(p));
        request.reason.set(cx, Some(reason));
        self.pending_abort.set(cx, Some(request));
        if !was_already_erroring {
            self.start_erroring(cx, reason);
        }
        Ok(p)
    }

    /// «WritableStreamClose».
    pub(crate) fn close<'s>(&self, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        let state = self.state.get(cx);
        if matches!(state, State::Closed | State::Errored) {
            let name = if state == State::Closed {
                "CLOSED"
            } else {
                "ERRORED"
            };
            let e = state_error(cx, "close", name);
            return Err(Error::value(cx, e));
        }
        let p = new_promise(cx)?;
        self.close_request.set(cx, Some(p));
        if let Some(writer) = self.writer.get(cx)
            && self.backpressure.get(cx)
            && state == State::Writable
        {
            writer.resolve_ready(cx);
        }
        if let Some(controller) = self.controller.get(cx) {
            controller.queue.enqueue_close(cx);
            controller.advance_queue_if_needed(cx);
        }
        Ok(p)
    }

    /// «WritableStreamDealWithRejection».
    fn deal_with_rejection<'s>(&self, cx: &mut Scope<'s, '_>, error: JsValue<'s>) {
        if self.state.get(cx) == State::Writable {
            self.start_erroring(cx, error);
        } else {
            self.finish_erroring(cx);
        }
    }

    /// «WritableStreamStartErroring».
    fn start_erroring<'s>(&self, cx: &mut Scope<'s, '_>, reason: JsValue<'s>) {
        self.state.set(cx, State::Erroring);
        self.stored_error.set(cx, Some(reason));
        if let Some(writer) = self.writer.get(cx) {
            writer.ensure_ready_rejected(cx, reason);
        }
        let started = self.controller.get(cx).is_some_and(|c| c.started.get(cx));
        if !self.has_operation_in_flight(cx) && started {
            self.finish_erroring(cx);
        }
    }

    /// «WritableStreamFinishErroring».
    fn finish_erroring<'s>(&self, cx: &mut Scope<'s, '_>) {
        self.state.set(cx, State::Errored);
        let Some(controller) = self.controller.get(cx) else {
            return;
        };
        controller.queue.reset(cx);
        let stored = self.error_value(cx);
        while let Some(request) = self.write_requests.get(cx, 0) {
            self.write_requests.remove(cx, 0);
            if let Some(p) = request.promise.get(cx) {
                reject(cx, p, stored);
            }
        }
        let Some(request) = self.pending_abort.get(cx) else {
            self.reject_close_and_closed_if_needed(cx);
            return;
        };
        self.pending_abort.set(cx, None);
        if request.was_already_erroring {
            if let Some(p) = request.promise.get(cx) {
                reject(cx, p, stored);
            }
            self.reject_close_and_closed_if_needed(cx);
            return;
        }
        let reason = match request.reason.get(cx) {
            Some(v) => v,
            None => JsValue::undefined(cx),
        };
        self.aborting.set(cx, Some(request));
        if let Ok(p) = controller.abort_steps(cx, reason) {
            let data = to_js(cx, controller).into();
            let _ = p.then(cx, on_abort_fulfilled, on_abort_rejected, data);
        }
    }

    /// Исход алгоритма `abort` стока (реакции шага 13 «WritableStreamFinishErroring»).
    fn finish_abort<'s>(&self, cx: &mut Scope<'s, '_>, outcome: Result<(), JsValue<'s>>) {
        if let Some(request) = self.aborting.get(cx) {
            self.aborting.set(cx, None);
            if let Some(p) = request.promise.get(cx) {
                match outcome {
                    Ok(()) => resolve_undefined(cx, p),
                    Err(e) => reject(cx, p, e),
                }
            }
        }
        self.reject_close_and_closed_if_needed(cx);
    }

    /// «WritableStreamFinishInFlightClose».
    fn finish_in_flight_close<'s>(&self, cx: &mut Scope<'s, '_>) {
        if let Some(p) = self.in_flight_close.get(cx) {
            resolve_undefined(cx, p);
        }
        self.in_flight_close.set(cx, None);
        if self.state.get(cx) == State::Erroring {
            self.stored_error.set(cx, None);
            if let Some(request) = self.pending_abort.get(cx) {
                if let Some(p) = request.promise.get(cx) {
                    resolve_undefined(cx, p);
                }
                self.pending_abort.set(cx, None);
            }
        }
        self.state.set(cx, State::Closed);
        if let Some(writer) = self.writer.get(cx) {
            writer.resolve_closed(cx);
        }
    }

    /// «WritableStreamFinishInFlightCloseWithError».
    fn finish_in_flight_close_with_error<'s>(&self, cx: &mut Scope<'s, '_>, error: JsValue<'s>) {
        if let Some(p) = self.in_flight_close.get(cx) {
            reject(cx, p, error);
        }
        self.in_flight_close.set(cx, None);
        if let Some(request) = self.pending_abort.get(cx) {
            if let Some(p) = request.promise.get(cx) {
                reject(cx, p, error);
            }
            self.pending_abort.set(cx, None);
        }
        self.deal_with_rejection(cx, error);
    }

    /// «WritableStreamRejectCloseAndClosedPromiseIfNeeded».
    fn reject_close_and_closed_if_needed<'s>(&self, cx: &mut Scope<'s, '_>) {
        let stored = self.error_value(cx);
        if let Some(p) = self.close_request.get(cx) {
            reject(cx, p, stored);
            self.close_request.set(cx, None);
        }
        if let Some(writer) = self.writer.get(cx) {
            writer.reject_closed(cx, stored);
        }
    }

    /// «WritableStreamUpdateBackpressure».
    fn update_backpressure(&self, cx: &mut Scope<'_, '_>, backpressure: bool) {
        if let Some(writer) = self.writer.get(cx)
            && backpressure != self.backpressure.get(cx)
        {
            if backpressure {
                writer.reset_ready(cx);
            } else {
                writer.resolve_ready(cx);
            }
        }
        self.backpressure.set(cx, backpressure);
    }
}

/// Поток с контроллером и готовыми алгоритмами («SetUpWritableStreamDefaultController»
/// до алгоритма запуска).
fn set_up<'s>(
    cx: &mut Scope<'s, '_>,
    sink: Option<JsObject<'s>>,
    write: Option<JsFunction<'s>>,
    close: Option<JsFunction<'s>>,
    abort: Option<JsFunction<'s>>,
    size: Option<JsFunction<'s>>,
    high_water_mark: f64,
) -> (
    Gc<'s, WritableStream>,
    Gc<'s, WritableStreamDefaultController>,
) {
    let stream = Gc::new(
        cx,
        WritableStream {
            wrapper: WrapperSlot::new(),
            state: GcCell::new(State::Writable),
            backpressure: GcCell::new(false),
            stored_error: TracedRef::empty(),
            controller: Member::empty(),
            writer: Member::empty(),
            write_requests: MemberVec::new(),
            in_flight_write: TracedPromise::empty(),
            close_request: TracedPromise::empty(),
            in_flight_close: TracedPromise::empty(),
            pending_abort: Member::empty(),
            aborting: Member::empty(),
        },
    );

    // «SetUpWritableStreamDefaultControllerFromUnderlyingSink».
    let controller = Gc::new(
        cx,
        WritableStreamDefaultController {
            wrapper: WrapperSlot::new(),
            stream: Member::empty(),
            queue: Queue::new(),
            started: GcCell::new(false),
            high_water_mark,
            size: TracedRef::empty(),
            write: TracedRef::empty(),
            close: TracedRef::empty(),
            abort: TracedRef::empty(),
            sink: TracedRef::empty(),
            signal: TracedRef::empty(),
            cross_realm: Member::empty(),
        },
    );
    controller.stream.set(cx, Some(stream));
    controller.size.set(cx, size.map(Into::into));
    controller.write.set(cx, write.map(Into::into));
    controller.close.set(cx, close.map(Into::into));
    controller.abort.set(cx, abort.map(Into::into));
    controller.sink.set(cx, sink.map(Into::into));
    if let Some(hook) = abort_signals() {
        let signal = hook.create(cx);
        controller.signal.set(cx, signal);
    }
    stream.controller.set(cx, Some(controller));

    // «SetUpWritableStreamDefaultController».
    let backpressure = controller.backpressure(cx);
    stream.update_backpressure(cx, backpressure);
    (stream, controller)
}

/// Реакции на исход алгоритма запуска `started`.
fn run_start<'s>(
    cx: &mut Scope<'s, '_>,
    controller: Gc<'s, WritableStreamDefaultController>,
    started: JsValue<'s>,
) -> Fallible<()> {
    let data: JsValue<'s> = to_js(cx, controller).into();
    resolved(cx, started)?
        .then(cx, on_start_fulfilled, on_start_rejected, data)
        .map_err(|e| Error::value(cx, e))?;
    Ok(())
}

/// «CreateWritableStream»: алгоритмы — встроенные функции Rust, `started` —
/// исход алгоритма запуска.
pub(crate) fn create_writable<'s>(
    cx: &mut Scope<'s, '_>,
    started: JsValue<'s>,
    write: Option<JsFunction<'s>>,
    close: Option<JsFunction<'s>>,
    abort: Option<JsFunction<'s>>,
    high_water_mark: f64,
    size: Option<JsFunction<'s>>,
) -> Fallible<Gc<'s, WritableStream>> {
    let (stream, controller) = set_up(cx, None, write, close, abort, size, high_water_mark);
    run_start(cx, controller, started)?;
    Ok(stream)
}

impl<D: StreamTypes> WritableStreamMethods<D> for WritableStream {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        underlying_sink: Option<JsValue<'s>>,
        strategy: Option<JsValue<'s>>,
    ) -> Fallible<Gc<'s, Self>> {
        let sink = dictionary_object(underlying_sink, "The underlying sink")?;
        let strategy = Strategy::unpack(cx, strategy)?;
        if let Some(sink) = sink {
            let ty = sink.get(cx, "type").map_err(|e| Error::value(cx, e))?;
            if !ty.is_undefined() {
                return Err(Error::Range("Invalid type is specified".into()));
            }
        }
        let size = strategy.size_algorithm()?;
        let high_water_mark = strategy.high_water_mark(cx, 1.0)?;
        let write = method(cx, sink, "write", "underlyingSink.write")?;
        let close = method(cx, sink, "close", "underlyingSink.close")?;
        let abort = method(cx, sink, "abort", "underlyingSink.abort")?;
        let (stream, controller) = set_up(cx, sink, write, close, abort, size, high_water_mark);
        let controller_value: JsValue<'s> = to_js(cx, controller).into();
        let start = method(cx, sink, "start", "underlyingSink.start")?;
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

    fn abort<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        reason: Option<JsValue<'s>>,
    ) -> Fallible<JsPromise<'s>> {
        if this.is_locked(cx) {
            return Err(Error::Type("Cannot abort a locked stream".into()));
        }
        let reason = reason.unwrap_or_else(|| JsValue::undefined(cx));
        WritableStream::abort(&this, cx, reason)
    }

    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        if this.is_locked(cx) {
            return Err(Error::Type("Cannot close a locked stream".into()));
        }
        if this.close_queued_or_in_flight(cx) {
            return Err(Error::Type(
                "Cannot close a closed or closing stream".into(),
            ));
        }
        let _call = SyncCall::enter("Failed to execute 'close' on 'WritableStream': ");
        WritableStream::close(&this, cx)
    }

    fn get_writer<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
    ) -> Fallible<Gc<'s, WritableStreamDefaultWriter>> {
        WritableStreamDefaultWriter::acquire(cx, this)
    }
}

#[derive(Trace)]
pub struct WritableStreamDefaultWriter {
    wrapper: WrapperSlot,
    stream: Member<WritableStream>,
    closed: TracedPromise,
    ready: TracedPromise,
    #[no_trace]
    closed_pending: GcCell<bool>,
    #[no_trace]
    ready_pending: GcCell<bool>,
}

impl Wrappable for WritableStreamDefaultWriter {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "WritableStreamDefaultWriter"
    }
}

impl WritableStreamDefaultWriter {
    /// «SetUpWritableStreamDefaultWriter».
    pub(crate) fn acquire<'s>(
        cx: &mut Scope<'s, '_>,
        stream: Gc<'s, WritableStream>,
    ) -> Fallible<Gc<'s, Self>> {
        if stream.is_locked(cx) {
            return Err(Error::Type(
                "Cannot create writer when WritableStream is locked".into(),
            ));
        }
        let ready = new_promise(cx)?;
        let closed = new_promise(cx)?;
        let writer = Gc::new(
            cx,
            WritableStreamDefaultWriter {
                wrapper: WrapperSlot::new(),
                stream: Member::empty(),
                closed: TracedPromise::empty(),
                ready: TracedPromise::empty(),
                closed_pending: GcCell::new(true),
                ready_pending: GcCell::new(true),
            },
        );
        writer.stream.set(cx, Some(stream));
        writer.ready.set(cx, Some(ready));
        writer.closed.set(cx, Some(closed));
        stream.writer.set(cx, Some(writer));
        match stream.state.get(cx) {
            State::Writable => {
                if stream.close_queued_or_in_flight(cx) || !stream.backpressure.get(cx) {
                    writer.resolve_ready(cx);
                }
            }
            State::Erroring => {
                let e = stream.error_value(cx);
                writer.ensure_ready_rejected(cx, e);
            }
            State::Closed => {
                writer.resolve_ready(cx);
                writer.resolve_closed(cx);
            }
            State::Errored => {
                let e = stream.error_value(cx);
                writer.ensure_ready_rejected(cx, e);
                writer.reject_closed(cx, e);
            }
        }
        Ok(writer)
    }

    fn resolve_ready(&self, cx: &mut Scope<'_, '_>) {
        if self.ready_pending.get(cx)
            && let Some(p) = self.ready.get(cx)
        {
            self.ready_pending.set(cx, false);
            resolve_undefined(cx, p);
        }
    }

    /// Новый ожидающий `ready` (появилось обратное давление).
    fn reset_ready(&self, cx: &mut Scope<'_, '_>) {
        let p = JsPromise::new(cx);
        self.ready.set(cx, p);
        self.ready_pending.set(cx, true);
    }

    fn resolve_closed(&self, cx: &mut Scope<'_, '_>) {
        if self.closed_pending.get(cx)
            && let Some(p) = self.closed.get(cx)
        {
            self.closed_pending.set(cx, false);
            resolve_undefined(cx, p);
        }
    }

    /// Отклонение ожидающего `closed` с пометкой «обработан».
    fn reject_closed<'s>(&self, cx: &mut Scope<'s, '_>, e: JsValue<'s>) {
        if self.closed_pending.get(cx)
            && let Some(p) = self.closed.get(cx)
        {
            self.closed_pending.set(cx, false);
            p.promise(cx).mark_handled();
            reject(cx, p, e);
        }
    }

    /// «WritableStreamDefaultWriterEnsureClosedPromiseRejected».
    fn ensure_closed_rejected<'s>(&self, cx: &mut Scope<'s, '_>, e: JsValue<'s>) {
        if !self.closed_pending.get(cx) {
            let p = JsPromise::new(cx);
            self.closed.set(cx, p);
            self.closed_pending.set(cx, true);
        }
        self.reject_closed(cx, e);
    }

    /// «WritableStreamDefaultWriterEnsureReadyPromiseRejected».
    fn ensure_ready_rejected<'s>(&self, cx: &mut Scope<'s, '_>, e: JsValue<'s>) {
        if !self.ready_pending.get(cx) {
            self.reset_ready(cx);
        }
        if let Some(p) = self.ready.get(cx) {
            self.ready_pending.set(cx, false);
            p.promise(cx).mark_handled();
            reject(cx, p, e);
        }
    }

    /// Промис `closed` писателя.
    pub(crate) fn closed_promise<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<JsPromise<'s>> {
        self.closed.get(cx)
    }

    /// Промис `ready` писателя.
    pub(crate) fn ready_promise<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<JsPromise<'s>> {
        self.ready.get(cx)
    }

    /// «WritableStreamDefaultWriterGetDesiredSize»: `None` — `null`.
    pub(crate) fn desired_size_internal(&self, cx: &mut Scope<'_, '_>) -> Option<f64> {
        let stream = self.stream.get(cx)?;
        match stream.state.get(cx) {
            State::Errored | State::Erroring => None,
            State::Closed => Some(0.0),
            State::Writable => Some(
                stream
                    .controller
                    .get(cx)
                    .map_or(0.0, |c| c.desired_size(cx)),
            ),
        }
    }

    /// «WritableStreamDefaultWriterCloseWithErrorPropagation».
    pub(crate) fn close_with_error_propagation<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
    ) -> Fallible<ScriptPromise<'s>> {
        let Some(stream) = self.stream.get(cx) else {
            return Err(Error::Thrown);
        };
        let state = stream.state.get(cx);
        if stream.close_queued_or_in_flight(cx) || state == State::Closed {
            let u = JsValue::undefined(cx);
            return resolved(cx, u);
        }
        if state == State::Errored {
            let e = stream.error_value(cx);
            return super::rejected(cx, e);
        }
        Ok(stream.close(cx)?.promise(cx))
    }

    /// «WritableStreamDefaultWriterRelease».
    pub(crate) fn release(&self, cx: &mut Scope<'_, '_>) {
        let Some(stream) = self.stream.get(cx) else {
            return;
        };
        let e = released(cx, "used to monitor the stream's state");
        self.ensure_ready_rejected(cx, e);
        self.ensure_closed_rejected(cx, e);
        stream.writer.set(cx, None);
        self.stream.set(cx, None);
    }

    /// «WritableStreamDefaultWriterWrite».
    pub(crate) fn write<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        chunk: JsValue<'s>,
    ) -> Fallible<JsPromise<'s>> {
        let Some(stream) = self.stream.get(cx) else {
            let e = released(cx, "written to");
            return Err(Error::value(cx, e));
        };
        let Some(controller) = stream.controller.get(cx) else {
            return Err(Error::Thrown);
        };
        let size = controller.chunk_size(cx, chunk);
        // Алгоритм размера — код страницы: мог отпустить писателя.
        let same = self.stream.get(cx).is_some_and(|s| Gc::ptr_eq(s, stream));
        if !same {
            let e = released(cx, "written to");
            return Err(Error::value(cx, e));
        }
        let state = stream.state.get(cx);
        if state == State::Errored {
            let e = stream.error_value(cx);
            return Err(Error::value(cx, e));
        }
        if stream.close_queued_or_in_flight(cx) {
            let e = state_error(cx, "write to", "closing");
            return Err(Error::value(cx, e));
        }
        if state == State::Closed {
            let e = state_error(cx, "write to", "CLOSED");
            return Err(Error::value(cx, e));
        }
        if state == State::Erroring {
            let e = stream.error_value(cx);
            return Err(Error::value(cx, e));
        }
        // «WritableStreamAddWriteRequest».
        let p = new_promise(cx)?;
        let request = Gc::new(
            cx,
            Request {
                promise: TracedPromise::empty(),
            },
        );
        request.promise.set(cx, Some(p));
        stream.write_requests.push(cx, request);
        controller.write(cx, chunk, size);
        Ok(p)
    }
}

impl<D: StreamTypes> WritableStreamDefaultWriterMethods<D> for WritableStreamDefaultWriter {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        stream: Gc<'s, WritableStream>,
    ) -> Fallible<Gc<'s, Self>> {
        WritableStreamDefaultWriter::acquire(cx, stream)
    }

    fn closed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        this.closed.get(cx).ok_or(Error::Thrown)
    }

    fn ready<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        this.ready.get(cx).ok_or(Error::Thrown)
    }

    fn desired_size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsValue<'s>> {
        let Some(stream) = this.stream.get(cx) else {
            return Err(Error::Type(
                "This writable stream writer has been released and cannot be used to get the desiredSize".into(),
            ));
        };
        // «WritableStreamDefaultWriterGetDesiredSize».
        Ok(match stream.state.get(cx) {
            State::Errored | State::Erroring => JsValue::null(cx),
            State::Closed => JsValue::number(cx, 0.0),
            State::Writable => {
                let size = stream
                    .controller
                    .get(cx)
                    .map_or(0.0, |c| c.desired_size(cx));
                JsValue::number(cx, size)
            }
        })
    }

    fn abort<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        reason: Option<JsValue<'s>>,
    ) -> Fallible<JsPromise<'s>> {
        let Some(stream) = this.stream.get(cx) else {
            return Err(Error::Type(
                "This writable stream writer has been released and cannot be aborted".into(),
            ));
        };
        let reason = reason.unwrap_or_else(|| JsValue::undefined(cx));
        stream.abort(cx, reason)
    }

    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        let Some(stream) = this.stream.get(cx) else {
            return Err(Error::Type(
                "This writable stream writer has been released and cannot be closed".into(),
            ));
        };
        if stream.close_queued_or_in_flight(cx) {
            return Err(Error::Type(
                "Cannot close a writable stream that has already been requested to be closed"
                    .into(),
            ));
        }
        let _call = SyncCall::enter("Failed to execute 'close' on 'WritableStreamDefaultWriter': ");
        stream.close(cx)
    }

    fn release_lock<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.release(cx);
    }

    fn write<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        chunk: Option<JsValue<'s>>,
    ) -> Fallible<JsPromise<'s>> {
        let chunk = chunk.unwrap_or_else(|| JsValue::undefined(cx));
        let _call = SyncCall::enter("Failed to execute 'write' on 'WritableStreamDefaultWriter': ");
        WritableStreamDefaultWriter::write(&this, cx, chunk)
    }
}

#[derive(Trace)]
pub struct WritableStreamDefaultController {
    wrapper: WrapperSlot,
    stream: Member<WritableStream>,
    queue: Queue,
    #[no_trace]
    started: GcCell<bool>,
    #[no_trace]
    high_water_mark: f64,
    /// Алгоритмы стока и стратегии; «ClearAlgorithms» их снимает.
    size: TracedRef,
    write: TracedRef,
    close: TracedRef,
    abort: TracedRef,
    /// Объект стока — `this` его методов.
    sink: TracedRef,
    /// `AbortSignal` контроллера (обёртка JS от [`AbortSignals::create`]).
    signal: TracedRef,
    /// Порт кросс-realm потока (`transfer.rs`): поток получен передачей.
    pub(super) cross_realm: Member<CrossRealm>,
}

impl Wrappable for WritableStreamDefaultController {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "WritableStreamDefaultController"
    }
}

impl WritableStreamDefaultController {
    fn this<'s>(&self, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        match self.sink.get(cx) {
            Some(v) => v,
            None => JsValue::undefined(cx),
        }
    }

    /// Алгоритмы стока — встроенные функции Rust, которым нужна обёртка этого
    /// контроллера (`transfer.rs`); ставятся сразу после создания потока, до исхода запуска.
    pub(super) fn set_algorithms<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        write: JsFunction<'s>,
        close: JsFunction<'s>,
        abort: JsFunction<'s>,
    ) {
        self.write.set(cx, Some(write.into()));
        self.close.set(cx, Some(close.into()));
        self.abort.set(cx, Some(abort.into()));
    }

    /// «WritableStreamDefaultControllerClearAlgorithms».
    fn clear_algorithms(&self, cx: &mut Scope<'_, '_>) {
        self.write.set(cx, None);
        self.close.set(cx, None);
        self.abort.set(cx, None);
        self.size.set(cx, None);
    }

    /// «WritableStreamDefaultControllerGetDesiredSize».
    fn desired_size(&self, cx: &mut Scope<'_, '_>) -> f64 {
        self.high_water_mark - self.queue.total(cx)
    }

    /// «WritableStreamDefaultControllerGetBackpressure».
    fn backpressure(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.desired_size(cx) <= 0.0
    }

    /// Алгоритм стока `slot` с аргументами `args`; нет алгоритма — исполненный промис.
    fn run<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        slot: &TracedRef,
        args: &[JsValue<'s>],
    ) -> Fallible<ScriptPromise<'s>> {
        match slot.get(cx).and_then(JsValue::as_function) {
            Some(f) => {
                let sink = self.this(cx);
                call_promise(cx, f, sink, args)
            }
            None => {
                let u = JsValue::undefined(cx);
                resolved(cx, u)
            }
        }
    }

    fn data<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<JsValue<'s>> {
        let this = self.stream.get(cx)?.controller.get(cx)?;
        Some(to_js(cx, this).into())
    }

    /// «[[AbortSteps]]».
    fn abort_steps<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        reason: JsValue<'s>,
    ) -> Fallible<ScriptPromise<'s>> {
        let result = self.run(cx, &self.abort, &[reason]);
        self.clear_algorithms(cx);
        result
    }

    /// «WritableStreamDefaultControllerAdvanceQueueIfNeeded».
    fn advance_queue_if_needed<'s>(&self, cx: &mut Scope<'s, '_>) {
        let Some(stream) = self.stream.get(cx) else {
            return;
        };
        if !self.started.get(cx) || stream.in_flight_write.get(cx).is_some() {
            return;
        }
        if stream.state.get(cx) == State::Erroring {
            stream.finish_erroring(cx);
            return;
        }
        let Some(data) = self.data(cx) else { return };
        match self.queue.peek(cx) {
            None => {}
            Some(Peek::Close) => {
                // «WritableStreamDefaultControllerProcessClose».
                let request = stream.close_request.get(cx);
                stream.in_flight_close.set(cx, request);
                stream.close_request.set(cx, None);
                self.queue.dequeue(cx);
                let result = self.run(cx, &self.close, &[]);
                self.clear_algorithms(cx);
                if let Ok(p) = result {
                    let _ = p.then(cx, on_close_fulfilled, on_close_rejected, data);
                }
            }
            Some(Peek::Value(chunk)) => {
                // «WritableStreamDefaultControllerProcessWrite».
                if let Some(request) = stream.write_requests.get(cx, 0) {
                    stream.write_requests.remove(cx, 0);
                    let p = request.promise.get(cx);
                    stream.in_flight_write.set(cx, p);
                }
                if let Ok(p) = self.run(cx, &self.write, &[chunk, data]) {
                    let _ = p.then(cx, on_write_fulfilled, on_write_rejected, data);
                }
            }
        }
    }

    /// «WritableStreamDefaultControllerError».
    fn error<'s>(&self, cx: &mut Scope<'s, '_>, e: JsValue<'s>) {
        let Some(stream) = self.stream.get(cx) else {
            return;
        };
        self.clear_algorithms(cx);
        stream.start_erroring(cx, e);
    }

    /// «WritableStreamDefaultControllerErrorIfNeeded».
    pub(super) fn error_if_needed<'s>(&self, cx: &mut Scope<'s, '_>, e: JsValue<'s>) {
        if self
            .stream
            .get(cx)
            .is_some_and(|s| s.state.get(cx) == State::Writable)
        {
            self.error(cx, e);
        }
    }

    /// «WritableStreamDefaultControllerGetChunkSize».
    fn chunk_size<'s>(&self, cx: &mut Scope<'s, '_>, chunk: JsValue<'s>) -> f64 {
        let Some(f) = self.size.get(cx).and_then(JsValue::as_function) else {
            return 1.0;
        };
        let u = JsValue::undefined(cx);
        let size = match f.call(cx, u, &[chunk]) {
            Ok(v) => v.to_number(cx),
            Err(e) => Err(e),
        };
        match size {
            Ok(size) => size,
            Err(e) => {
                self.error_if_needed(cx, e);
                1.0
            }
        }
    }

    /// «WritableStreamDefaultControllerWrite».
    fn write<'s>(&self, cx: &mut Scope<'s, '_>, chunk: JsValue<'s>, size: f64) {
        let Some(stream) = self.stream.get(cx) else {
            return;
        };
        if !valid_size(size) {
            let e = exception(
                cx,
                Error::Range(
                    "The return value of a queuing strategy's size function must be a finite, non-NaN, non-negative number"
                        .into(),
                ),
            );
            self.error_if_needed(cx, e);
            return;
        }
        self.queue.enqueue(cx, chunk, size);
        if !stream.close_queued_or_in_flight(cx) && stream.state.get(cx) == State::Writable {
            let backpressure = self.backpressure(cx);
            stream.update_backpressure(cx, backpressure);
        }
        self.advance_queue_if_needed(cx);
    }
}

fn controller<'s>(
    cx: &mut Scope<'s, '_>,
    a: &Args<'s>,
) -> Option<(
    Gc<'s, WritableStreamDefaultController>,
    Gc<'s, WritableStream>,
)> {
    let controller = a.data().downcast::<WritableStreamDefaultController>(cx)?;
    let stream = controller.stream.get(cx)?;
    Some((controller, stream))
}

fn on_start_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((c, _)) = controller(cx, a) {
        c.started.set(cx, true);
        c.advance_queue_if_needed(cx);
    }
    Ok(JsValue::undefined(cx))
}

fn on_start_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((c, stream)) = controller(cx, a) {
        c.started.set(cx, true);
        stream.deal_with_rejection(cx, a.get(0));
    }
    Ok(JsValue::undefined(cx))
}

fn on_write_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((c, stream)) = controller(cx, a) {
        // «WritableStreamFinishInFlightWrite».
        if let Some(p) = stream.in_flight_write.get(cx) {
            resolve_undefined(cx, p);
        }
        stream.in_flight_write.set(cx, None);
        let state = stream.state.get(cx);
        c.queue.dequeue(cx);
        if !stream.close_queued_or_in_flight(cx) && state == State::Writable {
            let backpressure = c.backpressure(cx);
            stream.update_backpressure(cx, backpressure);
        }
        c.advance_queue_if_needed(cx);
    }
    Ok(JsValue::undefined(cx))
}

fn on_write_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((c, stream)) = controller(cx, a) {
        if stream.state.get(cx) == State::Writable {
            c.clear_algorithms(cx);
        }
        // «WritableStreamFinishInFlightWriteWithError».
        if let Some(p) = stream.in_flight_write.get(cx) {
            reject(cx, p, a.get(0));
        }
        stream.in_flight_write.set(cx, None);
        stream.deal_with_rejection(cx, a.get(0));
    }
    Ok(JsValue::undefined(cx))
}

fn on_close_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((_, stream)) = controller(cx, a) {
        stream.finish_in_flight_close(cx);
    }
    Ok(JsValue::undefined(cx))
}

fn on_close_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((_, stream)) = controller(cx, a) {
        stream.finish_in_flight_close_with_error(cx, a.get(0));
    }
    Ok(JsValue::undefined(cx))
}

fn on_abort_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((_, stream)) = controller(cx, a) {
        stream.finish_abort(cx, Ok(()));
    }
    Ok(JsValue::undefined(cx))
}

fn on_abort_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((_, stream)) = controller(cx, a) {
        stream.finish_abort(cx, Err(a.get(0)));
    }
    Ok(JsValue::undefined(cx))
}

impl<D: StreamTypes> WritableStreamDefaultControllerMethods<D> for WritableStreamDefaultController {
    fn signal<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<AnyGc<'s>> {
        this.signal
            .get(cx)?
            .downcast::<D::AbortSignal>(cx)
            .map(AnyGc::from)
    }

    fn error<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, e: Option<JsValue<'s>>) {
        if this
            .stream
            .get(cx)
            .is_some_and(|s| s.state.get(cx) == State::Writable)
        {
            let e = e.unwrap_or_else(|| JsValue::undefined(cx));
            WritableStreamDefaultController::error(&this, cx, e);
        }
    }
}
