//! Проверка доступа другого происхождения (`glue::set_cross_origin`, ADR 058): из
//! контекста с другим маркером безопасности видны только члены таблицы (функции —
//! своего realm, по одной на контекст), `then` и известные символы — `undefined`,
//! прочее — `SecurityError` с текстом хука и местом отказа.
#![forbid(unsafe_code)]

use untra_js::{AnyGc, Fallible, Scope};
use untra_js_core::glue::{self, Access};
use untra_js_core::v8::{self, FunctionCallbackArguments, Local, PinScope};

fn eval<'s>(scope: &mut PinScope<'s, '_>, src: &str) -> String {
    let s = v8::String::new(scope, src).unwrap();
    let r = v8::Script::compile(scope, s, None).unwrap().run(scope).unwrap();
    r.to_rust_string_lossy(scope)
}

fn answer<'s>(scope: &mut PinScope<'s, '_>, _args: FunctionCallbackArguments<'s>) -> Fallible<Option<Local<'s, v8::Value>>> {
    Ok(Some(v8::Integer::new(scope, 42).into()))
}

fn allow<'s>(_cx: &mut Scope<'s, '_>, _accessing: Option<AnyGc<'s>>, _target: AnyGc<'s>) -> bool {
    false
}

fn denied<'s>(_cx: &mut Scope<'s, '_>, _a: Option<AnyGc<'s>>, _t: Option<AnyGc<'s>>, iface: &'static str, at: Access<'_>) -> String {
    format!("{iface} {at:?}")
}

#[test]
fn only_cross_origin_members_are_visible() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        glue::set_access_hooks(hs, allow, denied);
        let t = glue::function_template(hs, answer, 0, None);
        let inst = t.instance_template(hs);
        let get = glue::function_template(hs, answer, 0, None);
        let op = glue::function_template(hs, answer, 2, None);
        op.set_class_name(v8::String::new(hs, "f").unwrap());
        let spec = glue::CrossOrigin { interface: "W", attributes: vec![("x", Some(get), None)], operations: vec![("f", op)], indexed: None };
        glue::set_cross_origin(hs, inst, spec);
        let a = glue::new_context(hs, None);
        let b = glue::new_context(hs, Some(inst));
        let s = &mut v8::ContextScope::new(hs, a);
        let k = v8::String::new(s, "b").unwrap();
        let g = b.global(s);
        a.global(s).set(s, k.into(), g.into());
        let r = eval(
            s,
            "var t = g => { try { return String(g()) } catch (e) { return e.name + ': ' + e.message } };
             [t(() => b.x), t(() => b.f === b.f), t(() => b.f.length), t(() => b.f.name), t(() => b.f()),
              t(() => b.then), t(() => b[Symbol.toStringTag]), t(() => b.y), t(() => { b.x = 1 }),
              t(() => b[Symbol.iterator]), t(() => b[0]), t(() => { b[0] = 1 }), t(() => Object.getPrototypeOf(b)),
              t(() => JSON.stringify(Object.getOwnPropertyNames(b))), t(() => Object.keys(b).length),
              t(() => JSON.stringify(Object.getOwnPropertyDescriptor(b, 'f'))),
              t(() => typeof Object.getOwnPropertyDescriptor(b, 'x').get)].join('\\n')",
        );
        assert_eq!(
            r,
            "42\ntrue\n2\nf\n42\nundefined\nundefined\n\
             SecurityError: W NamedGet(\"y\")\nSecurityError: W NamedSet(\"x\")\n\
             SecurityError: W NamedGet(\"[Symbol.iterator]\")\nSecurityError: W IndexedGet(0)\n\
             SecurityError: W IndexedSet(0)\nnull\n[\"x\",\"f\",\"then\"]\n0\n\
             {\"writable\":false,\"enumerable\":false,\"configurable\":true}\nfunction"
        );
    });
}
