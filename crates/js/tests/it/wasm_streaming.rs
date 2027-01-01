//! `WebAssembly.compileStreaming`/`instantiateStreaming`: V8 ставит их, только
//! если до создания контекста задано тело колбэка (`set_wasm_streaming_hook`);
//! тело получает аргумент после разрешения промиса, отказ — отклонение промиса
//! значением ошибки в текущем контексте.
#![forbid(unsafe_code)]

use untra_js_core::glue::{self, WasmStream};
use untra_js_core::v8::{self, Local, PinScope};
use untra_js_core::Error;

fn text(scope: &mut PinScope<'_, '_>, src: &str) -> String {
    let s = v8::String::new(scope, src).unwrap();
    let v = v8::Script::compile(scope, s, None).unwrap().run(scope).unwrap();
    v.to_rust_string_lossy(scope)
}

/// Тело теста: строки — как значение, иное — отказ текстом Blink.
fn hook<'s>(s: &mut PinScope<'s, '_>, v: Local<'s, v8::Value>, w: WasmStream) {
    let m = if v.is_string() {
        format!("строка {}", v.to_rust_string_lossy(s))
    } else {
        "Failed to execute 'compile' on 'WebAssembly': An argument must be provided, which must be a Response or Promise<Response> object".into()
    };
    w.abort(s, Error::Type(m));
}

fn with_runtime(set_hook: bool, f: impl for<'s, 'i> FnOnce(&mut PinScope<'s, 'i>)) {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        if set_hook {
            glue::set_wasm_streaming_hook(hs, hook);
        }
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        f(s);
    });
}

#[test]
fn absent_without_hook() {
    with_runtime(false, |s| {
        assert_eq!(text(s, "['compileStreaming' in WebAssembly, 'instantiateStreaming' in WebAssembly].join()"), "false,false");
    });
}

#[test]
fn installed_and_rejected_by_hook() {
    with_runtime(true, |s| {
        let keys = "(k => k.slice(k.indexOf('RuntimeError'), k.indexOf('RuntimeError') + 4).join())(Reflect.ownKeys(WebAssembly).map(String))";
        assert_eq!(text(s, keys), "RuntimeError,compileStreaming,instantiateStreaming,Suspending");
        let d = "['compileStreaming', 'instantiateStreaming'].map(n => (d => [d.value.name, d.value.length, d.writable, d.enumerable, d.configurable].join())(Object.getOwnPropertyDescriptor(WebAssembly, n))).join(';')";
        assert_eq!(text(s, d), "compileStreaming,1,true,true,true;instantiateStreaming,1,true,true,true");
        text(
            s,
            "globalThis.out = []; \
             WebAssembly.compileStreaming().catch(e => out.push(e.constructor.name + ': ' + e.message)); \
             WebAssembly.instantiateStreaming(Promise.resolve('a')).catch(e => out.push(e.message)); 0",
        );
        glue::microtask_checkpoint(s);
        assert_eq!(
            text(s, "out.join('|')"),
            "TypeError: Failed to execute 'compile' on 'WebAssembly': An argument must be provided, which must be a Response or Promise<Response> object|строка a"
        );
    });
}
