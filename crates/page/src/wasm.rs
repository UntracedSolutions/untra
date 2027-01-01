//! Колбэк потоковой компиляции WebAssembly изолята (Blink `WasmResponseExtensions::Initialize`):
//! без него V8 не ставит `WebAssembly.compileStreaming`/`instantiateStreaming`. Разбор `Response`
//! и чтение тела — `untra_web::stream_wasm_response`; здесь — приёмник байтов V8.

use untra_js::{Error, Scope};
use untra_js_core::glue::{self, WasmStream};
use untra_js_core::v8::{self, Local, PinScope};

/// Ставит колбэк изоляту: до первого контекста (V8 ставит функции при создании контекста).
pub(crate) fn install(scope: &mut PinScope<'_, '_, ()>) {
    glue::set_wasm_streaming_hook(scope, on_streaming);
}

fn on_streaming<'s>(scope: &mut PinScope<'s, '_>, value: Local<'s, v8::Value>, stream: WasmStream) {
    untra_web::stream_wasm_response(glue::cx(scope), glue::js_value(value), Box::new(Sink(stream)));
}

struct Sink(WasmStream);

impl untra_web::WasmSink for Sink {
    fn set_url(&mut self, url: &str) {
        self.0.set_url(url);
    }

    fn push(&mut self, bytes: &[u8]) {
        self.0.push(bytes);
    }

    fn finish(self: Box<Self>) {
        self.0.finish();
    }

    fn abort(self: Box<Self>, cx: &mut Scope<'_, '_>, e: Error) {
        self.0.abort(glue::pin(cx), e);
    }

    fn cancel(self: Box<Self>) {
        self.0.cancel();
    }
}
