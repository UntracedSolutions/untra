//! `ReadableStream.prototype.tee()` для потока с контроллером по умолчанию
//! (Streams «ReadableStreamDefaultTee»). Перенос Blink `tee_engine.cc`
//! (Chromium 157.0.8103.78): порядок шагов — оттуда, включая разбор куска
//! отдельной микрозадачей.

use super::readable::{
    ReadableStream, ReadableStreamDefaultController, ReadableStreamDefaultReader, create_readable,
    stream_cancel,
};
use super::{exception, new_promise, reject, resolve, resolve_undefined, resolved};
use untra_js::{
    Args, Error, Fallible, Gc, GcCell, JsFunction, JsObject, JsPromise, JsValue, Member, Scope,
    Serialized, Trace, TracedPromise, TracedRef, to_js,
};

#[derive(Clone, Copy, Default)]
struct Flags {
    reading: bool,
    read_again: bool,
    canceled: [bool; 2],
}

/// Состояние разветвления; живёт в читателе исходного потока.
#[derive(Trace)]
pub(crate) struct Tee {
    #[no_trace]
    flags: GcCell<Flags>,
    /// Вторая ветвь получает структурный клон куска (`cloneForBranch2`: тело Fetch).
    #[no_trace]
    clone_for_branch2: bool,
    stream: Member<ReadableStream>,
    reader: Member<ReadableStreamDefaultReader>,
    reason1: TracedRef,
    reason2: TracedRef,
    controller1: Member<ReadableStreamDefaultController>,
    controller2: Member<ReadableStreamDefaultController>,
    cancel_promise: TracedPromise,
}

impl Tee {
    fn controllers<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
    ) -> [Option<Gc<'s, ReadableStreamDefaultController>>; 2] {
        [self.controller1.get(cx), self.controller2.get(cx)]
    }

    fn resolve_cancel(&self, cx: &mut Scope<'_, '_>) {
        let canceled = self.flags.get(cx).canceled;
        if (!canceled[0] || !canceled[1])
            && let Some(p) = self.cancel_promise.get(cx)
        {
            resolve_undefined(cx, p);
        }
    }

    /// Алгоритм вытягивания обеих ветвей.
    fn pull<'s>(&self, cx: &mut Scope<'s, '_>, this: Gc<'s, Self>) {
        if self.flags.get(cx).reading {
            self.flags.with(cx, |f| f.read_again = true);
            return;
        }
        self.flags.with(cx, |f| f.reading = true);
        if let Some(reader) = self.reader.get(cx) {
            reader.read_for_tee(cx, this);
        }
    }

    /// «chunk steps»: разбор куска — микрозадачей.
    pub(super) fn chunk_steps<'s>(&self, cx: &mut Scope<'s, '_>, chunk: JsValue<'s>) {
        let Some(reader) = self.reader.get(cx) else {
            return;
        };
        // Микрозадача — реакция на исполненный `undefined` промис; кусок едет в
        // данных реакции: значением промиса он был бы проверен на `then`.
        let reader: JsValue<'s> = to_js(cx, reader).into();
        let data = JsObject::array(cx, &[reader, chunk]).into();
        let u = JsValue::undefined(cx);
        if let Ok(p) = resolved(cx, u) {
            let _ = p.upon_fulfillment(cx, chunk_body, data);
        }
    }

    pub(super) fn close_steps(&self, cx: &mut Scope<'_, '_>) {
        self.flags.with(cx, |f| f.reading = false);
        let canceled = self.flags.get(cx).canceled;
        for (branch, controller) in self.controllers(cx).into_iter().enumerate() {
            if let Some(controller) = controller
                && !canceled[branch]
                && controller.can_close_or_enqueue(cx)
            {
                controller.close(cx);
            }
        }
        self.resolve_cancel(cx);
    }

    pub(super) fn error_steps(&self, cx: &mut Scope<'_, '_>) {
        self.flags.with(cx, |f| f.reading = false);
    }
}

fn tee_of<'s>(cx: &mut Scope<'s, '_>, data: JsValue<'s>) -> Option<Gc<'s, Tee>> {
    data.downcast::<ReadableStreamDefaultReader>(cx)?
        .tee
        .get(cx)
}

/// Blink `TeeEngine::StructuredClone`: любой отказ записи — `DataCloneError` с этим текстом
/// (исключение геттера страницы и текст V8 им заменяются).
fn structured_clone<'s>(cx: &mut Scope<'s, '_>, chunk: JsValue<'s>) -> Fallible<JsValue<'s>> {
    match Serialized::serialize_swallow(cx, chunk) {
        Some(data) => Ok(data.deserialize(cx)),
        None => Err(Error::Dom {
            name: "DataCloneError",
            message: "chunk could not be cloned.".into(),
        }),
    }
}

fn chunk_body<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let u = JsValue::undefined(cx);
    let Some(pair) = a.data().as_object() else {
        return Ok(u);
    };
    let reader = pair.get(cx, "0").map_err(|e| Error::value(cx, e))?;
    let chunk = pair.get(cx, "1").map_err(|e| Error::value(cx, e))?;
    let Some(tee) = tee_of(cx, reader) else {
        return Ok(u);
    };
    tee.flags.with(cx, |f| f.read_again = false);
    let mut chunks = [chunk, chunk];
    if tee.clone_for_branch2 && !tee.flags.get(cx).canceled[1] {
        match structured_clone(cx, chunk) {
            Ok(clone) => chunks[1] = clone,
            Err(e) => {
                let e = exception(cx, e);
                for controller in tee.controllers(cx).into_iter().flatten() {
                    controller.error(cx, e);
                }
                if let Some(stream) = tee.stream.get(cx)
                    && let Some(promise) = tee.cancel_promise.get(cx)
                {
                    settle_cancel(cx, stream, promise, e, reader);
                }
                return Ok(u);
            }
        }
    }
    for (branch, controller) in tee.controllers(cx).into_iter().enumerate() {
        // Отмена читается перед каждой ветвью: клонирование и `size()` исполняют код страницы.
        if let Some(controller) = controller
            && !tee.flags.get(cx).canceled[branch]
            && controller.can_close_or_enqueue(cx)
            && let Err(e) = controller.enqueue(cx, chunks[branch])
        {
            let e = exception(cx, e);
            controller.error(cx, e);
            return Ok(u);
        }
    }
    tee.flags.with(cx, |f| f.reading = false);
    if tee.flags.get(cx).read_again {
        tee.pull(cx, tee);
    }
    Ok(u)
}

fn pull_algorithm<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(tee) = tee_of(cx, a.data()) {
        tee.pull(cx, tee);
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
        settle_cancel(cx, stream, promise, composite, a.data());
    }
    Ok(promise.promise(cx).object().into())
}

/// Отмена исходного потока; её исход — исход `promise`. `data` — читатель (данные реакций).
fn settle_cancel<'s>(
    cx: &mut Scope<'s, '_>,
    stream: Gc<'s, ReadableStream>,
    promise: JsPromise<'s>,
    reason: JsValue<'s>,
    data: JsValue<'s>,
) {
    match stream_cancel(cx, stream, reason) {
        Ok(result) => {
            // Исход отмены переносится реакциями: исполнение промисом читало
            // бы `then`, что видно странице.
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

fn cancel1_algorithm<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    cancel(cx, a, 0)
}

fn cancel2_algorithm<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    cancel(cx, a, 1)
}

fn on_closed_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(tee) = tee_of(cx, a.data()) {
        for controller in tee.controllers(cx).into_iter().flatten() {
            controller.error(cx, a.get(0));
        }
        tee.resolve_cancel(cx);
    }
    Ok(JsValue::undefined(cx))
}

/// «ReadableStreamDefaultTee»; `clone_for_branch2` — кусок второй ветви клонируется
/// (Fetch «clone a body»), иначе обе ветви получают один объект (`ReadableStream.tee()`).
pub(super) fn start<'s>(
    cx: &mut Scope<'s, '_>,
    stream: Gc<'s, ReadableStream>,
    clone_for_branch2: bool,
) -> Fallible<[Gc<'s, ReadableStream>; 2]> {
    let reader = ReadableStreamDefaultReader::acquire(cx, stream)?;
    let cancel_promise = new_promise(cx)?;
    let tee = Gc::new(
        cx,
        Tee {
            flags: GcCell::new(Flags::default()),
            clone_for_branch2,
            stream: Member::empty(),
            reader: Member::empty(),
            reason1: TracedRef::empty(),
            reason2: TracedRef::empty(),
            controller1: Member::empty(),
            controller2: Member::empty(),
            cancel_promise: TracedPromise::empty(),
        },
    );
    tee.stream.set(cx, Some(stream));
    tee.reader.set(cx, Some(reader));
    tee.cancel_promise.set(cx, Some(cancel_promise));
    reader.tee.set(cx, Some(tee));

    let data: JsValue<'s> = to_js(cx, reader).into();
    let pull =
        JsFunction::native_with_data(cx, pull_algorithm, "", 0, data).ok_or(Error::Thrown)?;
    let cancel1 =
        JsFunction::native_with_data(cx, cancel1_algorithm, "", 1, data).ok_or(Error::Thrown)?;
    let cancel2 =
        JsFunction::native_with_data(cx, cancel2_algorithm, "", 1, data).ok_or(Error::Thrown)?;
    let u = JsValue::undefined(cx);
    let branch1 = create_readable(cx, u, Some(pull), Some(cancel1), 1.0, None)?;
    let branch2 = create_readable(cx, u, Some(pull), Some(cancel2), 1.0, None)?;
    let controller1 = branch1.controller.get(cx);
    tee.controller1.set(cx, controller1);
    let controller2 = branch2.controller.get(cx);
    tee.controller2.set(cx, controller2);
    if let Some(closed) = reader.closed_promise(cx) {
        let _ = closed
            .promise(cx)
            .upon_rejection(cx, on_closed_rejected, data);
    }
    Ok([branch1, branch2])
}
