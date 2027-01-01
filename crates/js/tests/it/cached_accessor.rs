//! `[CachedAccessor]` (`glue::function_template_with_cache`): геттер на шаблоне
//! глобального объекта с ключом `CACHED_WINDOW_PROXY` (пишет ядро при создании
//! контекста), и с ключом клея, который клей обновляет сам (как Blink
//! `UpdateDocumentProperty`). Значение — то же, что у тела, и в горячем цикле
//! (оптимизирующий компилятор читает кэш), и после смены.
#![forbid(unsafe_code)]

use untra_js::{Fallible, Gc, Trace, Wrappable, WrapperSlot};
use untra_js_core::glue::{self, cx};
use untra_js_core::v8::{self, FunctionCallbackArguments, Local, PinScope, Value};

#[derive(Trace)]
struct Win {
    wrapper: WrapperSlot,
}

impl Wrappable for Win {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Win"
    }
}

const DOC_KEY: &str = "test.cached.doc";

/// Тело геттера: 0 — `window` (глобальный прокси), 1 — `doc` (значение `globalThis.__doc`).
fn getter<'s>(s: &mut PinScope<'s, '_>, _: FunctionCallbackArguments<'s>, id: u32) -> Fallible<Option<Local<'s, Value>>> {
    let g = s.get_current_context().global(s);
    if id == 0 {
        return Ok(Some(g.into()));
    }
    let k = v8::String::new(s, "__doc").unwrap();
    Ok(g.get(s, k.into()))
}

fn eval(scope: &mut PinScope<'_, '_>, src: &str) -> String {
    let s = v8::String::new(scope, src).unwrap();
    let v = v8::Script::compile(scope, s, None).unwrap().run(scope).unwrap();
    v.to_rust_string_lossy(scope)
}

/// Документ клея: `__doc` и кэш под `DOC_KEY` — одно значение.
fn set_doc(s: &mut PinScope<'_, '_>, src: &str) {
    let k = v8::String::new(s, src).unwrap();
    let v = v8::Script::compile(s, k, None).unwrap().run(s).unwrap();
    let ctx = s.get_current_context();
    let g = ctx.global(s);
    let n = v8::String::new(s, "__doc").unwrap();
    g.set(s, n.into(), v);
    let key = glue::cached_accessor_key(s, DOC_KEY);
    glue::set_cached_value(s, ctx, key, v);
}

#[test]
fn cached_accessors_match_getter() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let t = v8::ObjectTemplate::new(hs);
        let wp = glue::cached_accessor_key(hs, glue::CACHED_WINDOW_PROXY);
        let dk = glue::cached_accessor_key(hs, DOC_KEY);
        for (i, (name, key)) in [("window", wp), ("doc", dk)].into_iter().enumerate() {
            let f = glue::function_template_with_cache(hs, getter, i as u32, 0, None, key);
            let n = v8::String::new(hs, name).unwrap();
            t.set_accessor_property(n.into(), Some(f), None, v8::PropertyAttribute::READ_ONLY);
        }
        let ctx = glue::new_context(hs, Some(t));
        let s = &mut v8::ContextScope::new(hs, ctx);
        // До записи клея — значение по умолчанию ядра, без аварии V8.
        assert_eq!(eval(s, "(() => { let r; for (let i = 0; i < 1000; i++) r = [window === globalThis, doc]; return r.join(); })()"), "true,");
        let w = Gc::new(cx(s), Win { wrapper: WrapperSlot::new() });
        glue::bind_global(s, ctx, w);
        set_doc(s, "({ n: 1 })");
        let hot = "(() => { let ok = 0; for (let i = 0; i < 200000; i++) { if (window === globalThis && doc === __doc) ok++; } return ok + ':' + doc.n; })()";
        assert_eq!(eval(s, hot), "200000:1");
        set_doc(s, "({ n: 2 })");
        assert_eq!(eval(s, hot), "200000:2");
        assert_eq!(eval(s, "Object.getOwnPropertySymbols(globalThis).length + ':' + Object.getOwnPropertyNames(globalThis).includes('window')"), "0:true");
    });
}

#[test]
fn new_key_after_context_panics() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        glue::new_context(hs, None);
        let _ = glue::cached_accessor_key(hs, glue::CACHED_WINDOW_PROXY);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            glue::cached_accessor_key(hs, "test.cached.late");
        }));
        assert!(r.is_err());
    });
}
