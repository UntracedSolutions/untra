//! `with_context_of`: исполнение в realm создания объекта (Blink `ScriptState::Scope`
//! по контексту создания, как `JSEventHandlerForContentAttribute::GetCompiledHandler`):
//! функция, скомпилированная во втором контексте, — его (`Function.prototype`,
//! глобальная); снятый или отсоединённый контекст — `None` без паники.
#![forbid(unsafe_code)]

use std::panic::{AssertUnwindSafe, catch_unwind};
use untra_js::{JsFunction, JsObject, JsValue, Scope, SourceOrigin, compile_function, with_context_of};
use untra_js_core::glue::{self, cx};
use untra_js_core::v8::{self, Local, PinScope};

const AT: SourceOrigin<'static> = SourceOrigin { url: "https://b.test/", line: 0, column: 0 };

fn eval<'s>(scope: &mut PinScope<'s, '_>, src: &str) -> Local<'s, v8::Value> {
    let s = v8::String::new(scope, src).unwrap();
    v8::Script::compile(scope, s, None).unwrap().run(scope).unwrap()
}

fn text(scope: &mut PinScope<'_, '_>, src: &str) -> String {
    eval(scope, src).to_rust_string_lossy(scope)
}

fn set(scope: &mut PinScope<'_, '_>, name: &str, v: Local<'_, v8::Value>) {
    let k = v8::String::new(scope, name).unwrap();
    let g = scope.get_current_context().global(scope);
    g.set(scope, k.into(), v);
}

fn compile<'s>(cx: &mut Scope<'s, '_>, body: &str) -> JsFunction<'s> {
    compile_function(cx, "onclick", body, &["event"], &[], AT).unwrap_or_else(|_| panic!("ошибка компиляции"))
}

/// Контекст `a` (текущий) и `b` с общим маркером безопасности; `b` виден в `a` как `b`.
fn with_two(f: impl for<'s, 'i> FnOnce(&mut PinScope<'s, 'i>, Local<'s, v8::Context>, Local<'s, v8::Context>)) {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let a = glue::new_context(hs, None);
        let b = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, a);
        b.set_security_token(a.get_security_token(s));
        let g = b.global(s);
        set(s, "b", g.into());
        f(s, a, b);
    });
}

#[test]
fn function_compiled_in_other_realm_is_its() {
    with_two(|s, a, b| {
        let bg = glue::js_object(b.global(s));
        let f = with_context_of(cx(s), bg, |cx| compile(cx, "return globalThis")).expect("контекст b жив");
        assert!(s.get_current_context() == a, "на выходе — прежний контекст");
        let own = compile(cx(s), "return globalThis");
        set(s, "f", glue::value_local(f.into()));
        set(s, "own", glue::value_local(own.into()));
        assert_eq!(
            text(s, "[Object.getPrototypeOf(f) === b.Function.prototype, Object.getPrototypeOf(f) === Function.prototype, f() === b, f.name].join()"),
            "true,false,true,onclick"
        );
        assert_eq!(text(s, "[Object.getPrototypeOf(own) === Function.prototype, own() === globalThis].join()"), "true,true");
        // Значение из `b` годно в `a` после выхода: вызов из Rust.
        let undef = JsValue::undefined(cx(s));
        let r = f.call(cx(s), undef, &[]).unwrap_or_else(|_| panic!("исключение"));
        assert!(glue::value_local(r).strict_equals(b.global(s).into()));
    });
}

#[test]
fn realm_of_plain_object_and_same_context() {
    with_two(|s, a, b| {
        let obj: JsObject<'_> = {
            let s = &mut v8::ContextScope::new(s, b);
            glue::js_object(eval(s, "({})").try_into().unwrap())
        };
        // Объект `b`: realm — `b`, хотя прототип подменён на объект `a`.
        set(s, "o", glue::object_local(obj).into());
        text(s, "Object.setPrototypeOf(o, {}); o.constructor = Function");
        let f = with_context_of(cx(s), obj, |cx| compile(cx, "return 1")).unwrap();
        set(s, "f", glue::value_local(f.into()));
        assert_eq!(text(s, "Object.getPrototypeOf(f) === b.Function.prototype"), "true");
        // Объект текущего realm — без смены контекста.
        let ag = glue::js_object(a.global(s));
        let g = with_context_of(cx(s), ag, |cx| compile(cx, "return 2")).unwrap();
        set(s, "g", glue::value_local(g.into()));
        assert_eq!(text(s, "Object.getPrototypeOf(g) === Function.prototype"), "true");
        assert!(s.get_current_context() == a);
    });
}

#[test]
fn panic_in_closure_restores_context() {
    with_two(|s, a, b| {
        let bg = glue::js_object(b.global(s));
        let r = catch_unwind(AssertUnwindSafe(|| with_context_of(cx(s), bg, |_| panic!("внутри"))));
        assert!(r.is_err());
        assert!(s.get_current_context() == a);
        assert_eq!(text(s, "typeof b"), "object");
    });
}

#[test]
fn detached_context_is_none() {
    with_two(|s, _a, b| {
        let bg = glue::js_object(b.global(s));
        glue::detach_context(s, b);
        let mut called = false;
        assert!(with_context_of(cx(s), bg, |_| called = true).is_none());
        assert!(!called);
    });
}

#[test]
fn detached_and_reused_global_is_none() {
    with_two(|s, a, b| {
        let obj: JsObject<'_> = {
            let s = &mut v8::ContextScope::new(s, b);
            glue::js_object(eval(s, "({})").try_into().unwrap())
        };
        let bg = glue::js_object(b.global(s));
        glue::detach_global(s, b);
        let mut called = 0;
        assert!(with_context_of(cx(s), bg, |_| called += 1).is_none(), "у прокси нет контекста");
        assert!(with_context_of(cx(s), obj, |_| called += 1).is_none(), "realm объекта без своего прокси");
        // Прокси у нового контекста: вход по прокси — в новый, по объекту старого — нет.
        let new = glue::new_context_reusing(s, None, b);
        new.set_security_token(a.get_security_token(s));
        let f = with_context_of(cx(s), bg, |cx| compile(cx, "return globalThis")).expect("новый контекст");
        assert!(with_context_of(cx(s), obj, |_| called += 1).is_none());
        assert_eq!(called, 0);
        let undef = JsValue::undefined(cx(s));
        let r = f.call(cx(s), undef, &[]).unwrap_or_else(|_| panic!("исключение"));
        assert!(glue::value_local(r).strict_equals(new.global(s).into()));
    });
}
