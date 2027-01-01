//! `WebAssembly.compileStreaming`/`instantiateStreaming`: V8 ставит их в
//! контекст, только если у изолята есть колбэк потоковой компиляции
//! (`Isolate::SetWasmStreamingCallback`; в Chrome — Blink
//! `WasmResponseExtensions::Initialize`). Сам колбэк разбирает `Response` —
//! объект уровня 2, поэтому тело задаёт клей, определивший `Response`
//! ([`set_wasm_streaming_hook`]); ядро держит колбэк изолята и границу паники.

use crate::callback::{exception_value, protect};
use crate::Error;
use std::marker::PhantomData;
use v8::{Local, PinScope};

/// Тело колбэка потоковой компиляции (Blink `StreamFromResponseCallback`):
/// значение — аргумент `compileStreaming` после разрешения промиса (V8), поток —
/// приёмник байтов модуля. Поток можно унести из тела (тело ответа читается
/// асинхронно); до [`WasmStream::finish`] или [`WasmStream::abort`] промис V8
/// не разрешён.
pub type WasmStreamingHook = for<'s, 'i> fn(&mut PinScope<'s, 'i>, Local<'s, v8::Value>, WasmStream);

/// Задаёт тело колбэка потоковой компиляции изолята (последний вызов
/// действует). V8 ставит `compileStreaming`/`instantiateStreaming` при
/// создании контекста, если колбэк уже есть: вызов — до первого контекста;
/// без вызова этих функций нет.
pub fn set_wasm_streaming_hook(scope: &mut PinScope<'_, '_, ()>, f: WasmStreamingHook) {
    crate::wrap::registry(scope).wasm_streaming = Some(f);
    scope.set_wasm_streaming_callback(on_streaming);
}

/// Приёмник байтов потоковой компиляции (`v8::WasmStreaming`). Живёт на потоке
/// изолята (не `Send`).
pub struct WasmStream {
    inner: v8::WasmStreaming<false>,
    _thread: PhantomData<*const ()>,
}

impl WasmStream {
    /// URL модуля для стека и отладки (`WasmStreaming::SetUrl`).
    pub fn set_url(&mut self, url: &str) {
        self.inner.set_url(url);
    }

    /// Очередная порция байтов модуля.
    pub fn push(&mut self, bytes: &[u8]) {
        self.inner.on_bytes_received(bytes);
    }

    /// Байтов больше нет: V8 доводит компиляцию и разрешает промис.
    pub fn finish(self) {
        self.inner.finish();
    }

    /// Промис V8 отклоняется ошибкой `e` (значение — в текущем контексте);
    /// `Error::Thrown` — без значения (`Abort({})`: контекст снят).
    pub fn abort(self, scope: &mut PinScope<'_, '_>, e: Error) {
        let v = exception_value(scope, e);
        self.inner.abort(v);
    }

    /// Компиляция снята без отклонения промиса (`Abort({})`, Blink
    /// `AbortCompilation` при `!ContextIsValid`): контекст снят или изолят
    /// уходит; области не нужно.
    pub fn cancel(self) {
        self.inner.abort(None);
    }
}

unsafe extern "C" {
    /// `v8::Exception::WasmCompileError` (`wasm_limits.cc`): крейт `v8` его не связывает.
    fn untra_wasm_compile_error(message: *const v8::String) -> *const v8::Value;
}

/// Объект `WebAssembly.CompileError` текущего контекста с сообщением `message`
/// (Blink `V8ThrowException::CreateWasmCompileError`); без броска.
pub(crate) fn compile_error<'s>(scope: &mut PinScope<'s, '_>, message: &str) -> Local<'s, v8::Value> {
    let m = v8::String::new(scope, message).unwrap_or_else(|| v8::String::empty(scope));
    let p: *const v8::String = &*m;
    // SAFETY: контекст введён, область хендлов `scope` открыта: хендл ответа — в ней;
    // `m` в ней же жив. `Local` — указатель на слот хендла (`ptr_to_local` крейта).
    let raw = unsafe { untra_wasm_compile_error(p) };
    // SAFETY: хендл живёт в области `scope`; V8 не возвращает пустой хендл.
    unsafe { crate::console_sink::local(raw) }.expect("WasmCompileError")
}

fn on_streaming<'s>(scope: &mut PinScope<'s, '_>, value: Local<'s, v8::Value>, ws: v8::WasmStreaming<false>) {
    let stream = WasmStream {
        inner: ws,
        _thread: PhantomData,
    };
    let Some(hook) = crate::wrap::registry(scope).wasm_streaming else {
        stream.inner.abort(None);
        return;
    };
    protect(scope, |s| hook(s, value, stream));
}
