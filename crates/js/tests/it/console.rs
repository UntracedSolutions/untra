//! Члены `console` от инспектора V8 в Chrome (`createTask`, `memory`) ставит ядро
//! при создании контекста: порядок ключей, свойства, длины, имена, тексты ошибок
//! и поведение `run` — как у `V8Console`; `memory` — только не у воркера.
#![forbid(unsafe_code)]

use untra_js_core::glue;
use untra_js_core::v8::{self, Local, PinScope};

fn text(scope: &mut PinScope<'_, '_>, src: &str) -> String {
    let s = v8::String::new(scope, src).unwrap();
    let v = v8::Script::compile(scope, s, None).unwrap().run(scope).unwrap();
    v.to_rust_string_lossy(scope)
}

fn in_context(rt: &mut untra_js::Runtime, f: impl for<'s, 'i> FnOnce(&mut PinScope<'s, 'i>)) {
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx: Local<v8::Context> = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        f(s);
    });
}

const KEYS: &str = "Reflect.ownKeys(console).slice(-4).map(String).join()";

#[test]
fn window_console() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    in_context(&mut rt, |s| {
        assert_eq!(text(s, KEYS), "context,createTask,memory,Symbol(Symbol.toStringTag)");
        let d = "JSON.stringify(Object.getOwnPropertyDescriptor(console, 'createTask'), (k, v) => typeof v == 'function' ? [v.name, v.length, 'prototype' in v] : v)";
        assert_eq!(text(s, d), r#"{"value":["createTask",0,false],"writable":true,"enumerable":true,"configurable":true}"#);
        let m = "(d => [typeof d.get, d.get.name, d.get.length, d.set.name, d.set.length, d.enumerable, d.configurable, console.memory, console.memory = 1, console.memory].join())(Object.getOwnPropertyDescriptor(console, 'memory'))";
        assert_eq!(text(s, m), "function,,0,,1,true,true,,1,");
        let err = |e: &str| format!("(() => {{ try {{ {e}; return 'нет'; }} catch (x) {{ return x.constructor.name + ': ' + x.message; }} }})()");
        assert_eq!(text(s, &err("console.createTask()")), "Error: First argument must be a non-empty string.");
        assert_eq!(text(s, &err("console.createTask('')")), "Error: First argument must be a non-empty string.");
        assert_eq!(text(s, &err("console.createTask(1)")), "Error: First argument must be a non-empty string.");
        assert_eq!(text(s, &err("new console.createTask('a')")), "TypeError: console.createTask is not a constructor");
        let t = "const t = console.createTask('a'), u = console.createTask('b');";
        assert_eq!(
            text(s, &format!("{t} [Object.keys(t), (p => p !== Object.prototype && Object.getPrototypeOf(p) === Object.prototype && p === Object.getPrototypeOf(u) && Reflect.ownKeys(p).join() === 'constructor' && p.constructor.name === '' && p.constructor() === undefined)(Object.getPrototypeOf(t)), t.run === u.run, t.run.name, t.run.length, t.run(function () {{ 'use strict'; return [this, arguments.length].join(); }})].join(';')")),
            "run;true;true;run;0;,0"
        );
        assert_eq!(text(s, &err("console.createTask('a').run(1)")), "Error: First argument must be a function.");
        assert_eq!(text(s, &err("console.createTask('a').run.call({}, () => 1)")), "Error: 'run' called with illegal receiver.");
        assert_eq!(text(s, &err("console.createTask('a').run(() => { throw new RangeError('x'); })")), "RangeError: x");
    });
}

#[test]
fn worker_console_has_no_memory() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new_worker();
    in_context(&mut rt, |s| {
        assert_eq!(text(s, KEYS), "timeStamp,context,createTask,Symbol(Symbol.toStringTag)");
    });
}
