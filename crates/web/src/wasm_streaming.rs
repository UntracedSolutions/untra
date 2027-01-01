// Copyright 2017 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file of Chromium.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/:
//   bindings/core/v8/v8_wasm_response_extensions.cc (`StreamFromResponseCallback`,
//   `FetchDataLoaderForWasmStreaming::OnStateChange`, `AbortCompilation`, `AbortFromClient`,
//   `PropagateExceptionToWasmStreaming`, проверки `ContextIsValid`), core/fetch/body_stream_buffer.cc (`StartLoading`,
//   `AbortLoader`), core/fetch/readable_stream_bytes_consumer.cc (`GetError`),
//   platform/loader/fetch/data_pipe_bytes_consumer.cc (`Error("error")`).

//! `WebAssembly.compileStreaming`/`instantiateStreaming`: разбор аргумента-`Response` и подача
//! его тела кусками в потоковую компиляцию V8 (Blink `StreamFromResponseCallback`). Сам приёмник
//! байтов (`v8::WasmStreaming`) — у клея ([`WasmSink`]); клей ставит колбэк изолята.

use crate::body::Plan;
use crate::fetcher::FetchBody;
use crate::streams::ReadableStreamDefaultReader;
use crate::Response;
use std::cell::RefCell;
use std::collections::HashMap;
use untra_js::{Args, BufferKind, Error, Fallible, Gc, JsValue, Member, Root, Scope, Trace};

/// Blink `ApplyContextToException(..., "WebAssembly", "compile")` для ошибок разбора аргумента.
const CONTEXT: &str = "Failed to execute 'compile' on 'WebAssembly': ";

/// Приёмник байтов модуля (клей: `v8::WasmStreaming`). Ровно один из `finish`, `abort`
/// завершает компиляцию.
pub trait WasmSink {
    /// URL модуля (`WasmStreaming::SetUrl`).
    fn set_url(&mut self, url: &str);
    /// Очередная порция байтов (`OnBytesReceived`).
    fn push(&mut self, bytes: &[u8]);
    /// Тело дочитано (`Finish`).
    fn finish(self: Box<Self>);
    /// Промис компиляции отклоняется ошибкой `e` (`Abort`).
    fn abort(self: Box<Self>, cx: &mut Scope<'_, '_>, e: Error);
    /// Компиляция снята без отклонения промиса (`Abort` без значения): контекст снят.
    fn cancel(self: Box<Self>);
}

/// Blink `StreamFromResponseCallback`: `value` — аргумент после разрешения промиса V8. Проверки
/// по порядку Blink: `Response`, статус `ok`, `Content-Type` ровно `application/wasm` (без учёта
/// регистра ASCII), тело не занято и не прочитано, тело есть; затем тело читается целиком в `sink`.
pub fn stream_wasm_response<'s>(cx: &mut Scope<'s, '_>, value: JsValue<'s>, mut sink: Box<dyn WasmSink>) {
    // Blink: контекста исполнения нет — компиляция снимается сразу, без ошибки.
    if untra_js::current_context_detached(cx) {
        return sink.cancel();
    }
    let Some(response) = value.downcast::<Response>(cx) else {
        let m = "An argument must be provided, which must be a Response or Promise<Response> object";
        return sink.abort(cx, Error::Type(format!("{CONTEXT}{m}")));
    };
    let s = Response::wasm_state(response, cx);
    let fail = if !s.ok {
        Some("HTTP status code is not ok")
    } else if !s.content_type.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("application/wasm")) {
        Some("Incorrect response MIME type. Expected 'application/wasm'.")
    } else if s.locked || s.used {
        Some("Cannot compile WebAssembly.Module from an already read Response")
    } else {
        None
    };
    if let Some(m) = fail {
        return sink.abort(cx, Error::Type(format!("{CONTEXT}{m}")));
    }
    if s.null_body {
        // Статус 2xx без тела (204, 205 или 200 без тела): `CreateWasmCompileError`, затем
        // `ApplyContextToException` — префикс `CONTEXT` к сообщению.
        let e = Error::wasm_compile(cx, &format!("{CONTEXT}Empty WebAssembly module"));
        return sink.abort(cx, e);
    }
    sink.set_url(&s.url);
    let loading = match Response::start_loading(response, cx) {
        Ok(l) => l,
        Err(true) => return sink.abort(cx, aborted()),
        Err(false) => return sink.abort(cx, network_error(true)),
    };
    match loading.plan {
        Plan::Bytes(data) => {
            if let Some(d) = data {
                sink.push(&d);
            }
            sink.finish();
        }
        Plan::Stream => {
            let reader = match loading.reader {
                Some(r) => r,
                None => return sink.abort(cx, network_error(loading.fetch.is_some())),
            };
            let l = Gc::new(cx, Loader { reader: Member::empty(), fetch: Member::empty() });
            l.reader.set(cx, Some(reader));
            l.fetch.set(cx, loading.fetch);
            let id = NEXT.with(|n| {
                n.set(n.get().wrapping_add(1));
                n.get()
            });
            LOADERS.with(|m| m.borrow_mut().insert(id, (Root::new(l), sink)));
            step(cx, id, l);
        }
    }
}

/// Blink `AbortFromClient`: тело сорвано сигналом — `DOMException` `AbortError` с сообщением по
/// умолчанию (причина сигнала не передаётся).
fn aborted() -> Error {
    Error::Dom { name: "AbortError", message: "The user aborted a request.".into() }
}

/// Blink `AbortCompilation("Network error: " + GetError())`: ошибка потребителя тела — у ответа
/// из сети (`DataPipeBytesConsumer`) «error», у потока страницы (`ReadableStreamBytesConsumer`)
/// — своя.
fn network_error(from_network: bool) -> Error {
    let reason = if from_network { "error" } else { "Failed to read from a ReadableStream." };
    Error::Type(format!("WebAssembly compilation aborted: Network error: {reason}"))
}

/// Чтение тела-потока для компиляции (Blink `FetchDataLoaderForWasmStreaming`).
#[derive(Trace)]
struct Loader {
    reader: Member<ReadableStreamDefaultReader>,
    /// Тело ответа `fetch()`: срыв сигналом и ошибка сети.
    fetch: Member<FetchBody>,
}

/// Читающий загрузчик и его приёмник; корень держит загрузчик до конца чтения.
type Reading = (Root<Loader>, Box<dyn WasmSink>);

thread_local! {
    /// Читающие загрузчики: номер — в данных реакций.
    static LOADERS: RefCell<HashMap<u32, Reading>> = RefCell::default();
    static NEXT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn step<'s>(cx: &mut Scope<'s, '_>, id: u32, l: Gc<'s, Loader>) {
    let read = l.reader.get(cx).ok_or(Error::Thrown).and_then(|r| ReadableStreamDefaultReader::body_read(r, cx));
    let read = match read {
        Ok(p) => p,
        Err(_) => {
            let from_network = l.fetch.get(cx).is_some();
            return end(cx, id, Err(network_error(from_network)));
        }
    };
    let data = JsValue::string(cx, &id.to_string());
    let _ = read.promise(cx).then(cx, on_chunk, on_error, data);
}

/// Снимает загрузчик и завершает компиляцию: `Ok` — `Finish`, `Err` — `Abort` (Blink
/// `AbortCompilation`: у снятого контекста — без значения, промис не отклоняется).
fn end(cx: &mut Scope<'_, '_>, id: u32, r: Result<(), Error>) {
    let Some((_, sink)) = LOADERS.with(|m| m.borrow_mut().remove(&id)) else { return };
    match r {
        Ok(()) => sink.finish(),
        Err(_) if untra_js::current_context_detached(cx) => sink.cancel(),
        Err(e) => sink.abort(cx, e),
    }
}

/// Снимает все незавершённые чтения потока (страница или воркер закрывается, изолят ещё
/// жив): Blink `FetchDataLoaderForWasmStreaming::Cancel` при уничтожении контекста —
/// `AbortCompilation` без значения. Чтение тела бросается вместе с корнем загрузчика.
pub fn cancel_wasm_streams() {
    let all: Vec<Reading> = LOADERS.with(|m| m.borrow_mut().drain().map(|(_, r)| r).collect());
    for (_, sink) in all {
        sink.cancel();
    }
}

fn loader_of<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Option<(u32, Gc<'s, Loader>)> {
    let id: u32 = a.data().to_string_lossy(cx).parse().ok()?;
    let root = LOADERS.with(|m| m.borrow().get(&id).map(|(r, _)| r.clone()))?;
    Some((id, root.get(cx)))
}

fn on_chunk<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let u = JsValue::undefined(cx);
    let Some((id, l)) = loader_of(cx, a) else { return Ok(u) };
    let Some(result) = a.get(0).as_object() else { return Ok(u) };
    let done = result.get(cx, "done").map(|d| d.as_bool() == Some(true)).unwrap_or(true);
    if done {
        end(cx, id, Ok(()));
        return Ok(u);
    }
    let value = result.get(cx, "value").unwrap_or(u);
    match value.as_buffer().filter(|b| b.kind() == BufferKind::Uint8 && !b.is_shared(cx)) {
        Some(b) => {
            let bytes = b.to_vec(cx);
            LOADERS.with(|m| {
                if let Some((_, sink)) = m.borrow_mut().get_mut(&id) {
                    sink.push(&bytes);
                }
            });
            step(cx, id, l);
        }
        // Blink `ReadableStreamBytesConsumer::OnRead`: кусок не `Uint8Array` — ошибка потребителя.
        None => end(cx, id, Err(network_error(false))),
    }
    Ok(u)
}

fn on_error<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let u = JsValue::undefined(cx);
    if let Some((id, l)) = loader_of(cx, a) {
        let fetch = l.fetch.get(cx);
        let e = match fetch {
            Some(f) if FetchBody::reason(f, cx).is_some() => aborted(),
            _ => network_error(fetch.is_some()),
        };
        end(cx, id, Err(e));
    }
    Ok(u)
}
