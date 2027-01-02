//! Клей для генератора привязок: колбэк с данными, ленивое свойство данных,
//! интринсики, аксессор на готовом объекте, промисы, отметки на контекст,
//! поставщик шаблонов.
#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use untra_js::{Error, Fallible, Gc, Trace, Wrappable, WrapperSlot, testing};
use untra_js_core::glue;
use untra_js_core::v8::{
    self, FunctionCallbackArguments, Local, Name, PinScope, PropertyAttribute as A, Value,
};

thread_local! {
    static LAZY_CALLS: Cell<u32> = const { Cell::new(0) };
}

fn with_scope(f: impl FnOnce(&mut PinScope<'_, '_>)) {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        f(s);
    });
}

fn run<'s>(scope: &mut PinScope<'s, '_>, src: &str) -> Local<'s, Value> {
    let s = v8::String::new(scope, src).unwrap();
    v8::Script::compile(scope, s, None)
        .unwrap()
        .run(scope)
        .unwrap()
}

fn ev(scope: &mut PinScope<'_, '_>, src: &str) -> String {
    let v = run(scope, src);
    v.to_rust_string_lossy(scope)
}

fn name<'s>(scope: &mut PinScope<'s, '_>, n: &str) -> Local<'s, Name> {
    v8::String::new(scope, n).unwrap().into()
}

fn set_global(scope: &mut PinScope<'_, '_>, n: &str, v: Local<'_, Value>) {
    let g = scope.get_current_context().global(scope);
    let k = name(scope, n);
    g.set(scope, k.into(), v);
}

/// Значение — число `data`.
fn lazy_number<'s>(
    scope: &mut PinScope<'s, '_>,
    _name: Local<'s, Name>,
    data: u32,
) -> Fallible<Option<Local<'s, Value>>> {
    LAZY_CALLS.with(|c| c.set(c.get() + 1));
    Ok(Some(v8::Integer::new_from_unsigned(scope, data).into()))
}

/// Объект с полями `name` и `data`.
fn lazy_object<'s>(
    scope: &mut PinScope<'s, '_>,
    name: Local<'s, Name>,
    data: u32,
) -> Fallible<Option<Local<'s, Value>>> {
    LAZY_CALLS.with(|c| c.set(c.get() + 1));
    let o = v8::Object::new(scope);
    let k = self::name(scope, "name");
    o.set(scope, k.into(), name.into());
    let k = self::name(scope, "data");
    let d = v8::Integer::new_from_unsigned(scope, data);
    o.set(scope, k.into(), d.into());
    Ok(Some(o.into()))
}

/// Объект с `first`, затем `k` (ленивое или обычное свойство, значение 10)
/// с атрибутами `attr`, затем `last`.
fn twin<'s>(scope: &mut PinScope<'s, '_>, lazy: bool, attr: A) -> Local<'s, v8::Object> {
    let o = v8::Object::new(scope);
    let one = v8::Integer::new(scope, 1);
    let k = name(scope, "first");
    o.define_own_property(scope, k, one.into(), A::NONE);
    let k = name(scope, "k");
    if lazy {
        assert_eq!(
            glue::lazy_data_property(scope, o, k, lazy_number, 10, attr),
            Some(true)
        );
    } else {
        let ten = v8::Integer::new(scope, 10);
        o.define_own_property(scope, k, ten.into(), attr);
    }
    let two = v8::Integer::new(scope, 2);
    let k = name(scope, "last");
    o.define_own_property(scope, k, two.into(), A::NONE);
    o
}

const SCENARIOS: &[&str] = &[
    "Object.getOwnPropertyNames(o).join() + JSON.stringify(Object.getOwnPropertyDescriptors(o))",
    "Reflect.ownKeys(o).join() + Object.keys(o).join() + JSON.stringify({ ...o })",
    "o.k + ',' + o.k + JSON.stringify(Object.getOwnPropertyDescriptor(o, 'k'))",
    "delete o.k + ',' + ('k' in o) + Object.getOwnPropertyNames(o).join()",
    "(o.k = 5, o.k) + JSON.stringify(Object.getOwnPropertyDescriptor(o, 'k'))",
    "(function () { 'use strict'; try { o.k = 5; return o.k; } catch (e) { return e.name; } })()",
    "(function () { try { Object.defineProperty(o, 'k', { value: 7 }); } catch (e) { return e.name; } \
       return JSON.stringify(Object.getOwnPropertyDescriptor(o, 'k')) + Object.keys(o).join(); })()",
    "(function () { try { Object.defineProperty(o, 'k', { get() { return 3; } }); } catch (e) { return e.name; } \
       return o.k + Object.getOwnPropertyNames(o).join(); })()",
    "Object.freeze(o), JSON.stringify(Object.getOwnPropertyDescriptors(o)) + Object.isFrozen(o)",
    "(function () { const c = Object.create(o); return c.k + ',' + Object.hasOwn(c, 'k') + \
       JSON.stringify(Object.getOwnPropertyDescriptor(o, 'k')); })()",
    "(function () { const r = []; for (const x in o) r.push(x); return r.join() + JSON.stringify(Object.entries(o)) + \
       o.propertyIsEnumerable('k') + o.hasOwnProperty('k'); })()",
    "JSON.stringify(o) + Object.values(o).join() + JSON.stringify(Object.assign({}, o))",
];

#[test]
fn lazy_property_is_a_data_property_for_the_page() {
    with_scope(|s| {
        // `PropertyAttribute` не `Copy`.
        let attr = |i| match i {
            0 => A::NONE,
            1 => A::DONT_ENUM,
            2 => A::READ_ONLY,
            3 => A::DONT_DELETE,
            _ => A::READ_ONLY | A::DONT_ENUM | A::DONT_DELETE,
        };
        for a in 0..5 {
            for (i, sc) in SCENARIOS.iter().enumerate() {
                let f = run(s, &format!("(function (o) {{ return {sc}; }})"));
                let f = Local::<v8::Function>::try_from(f).unwrap();
                let recv = v8::undefined(s).into();
                let mut out = Vec::new();
                for lazy in [false, true] {
                    let o = twin(s, lazy, attr(a));
                    let r = f.call(s, recv, &[o.into()]).expect("без исключения");
                    out.push(r.to_rust_string_lossy(s));
                }
                assert_eq!(out[0], out[1], "сценарий {i}, атрибуты {:?}", attr(a));
            }
        }
    });
}

#[test]
fn lazy_property_on_global_keeps_order_and_descriptor() {
    with_scope(|s| {
        LAZY_CALLS.with(|c| c.set(0));
        ev(s, "globalThis.g_a = 1;");
        let g = s.get_current_context().global(s);
        let k = name(s, "g_l");
        assert_eq!(
            glue::lazy_data_property(s, g, k, lazy_object, 42, A::DONT_ENUM),
            Some(true)
        );
        ev(s, "globalThis.g_z = 2;");
        let names = "Object.getOwnPropertyNames(globalThis).filter(n => n.startsWith('g_')).join()";
        assert_eq!(ev(s, names), "g_a,g_l,g_z");
        let desc = "(function () { const d = Object.getOwnPropertyDescriptor(globalThis, 'g_l'); \
                    return [typeof d.value, d.writable, d.enumerable, d.configurable, 'get' in d].join(); })()";
        assert_eq!(ev(s, desc), "object,true,false,true,false");
        assert_eq!(ev(s, "g_l === globalThis.g_l && g_l === g_l"), "true");
        assert_eq!(ev(s, "g_l.name + ',' + g_l.data"), "g_l,42");
        assert_eq!(ev(s, desc), "object,true,false,true,false");
        assert_eq!(ev(s, names), "g_a,g_l,g_z");
        assert_eq!(LAZY_CALLS.with(Cell::get), 1);
    });
}

#[test]
fn template_lazy_properties_precede_template_members() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let t = v8::ObjectTemplate::new(hs);
        let m = v8::String::new(hs, "t_m").unwrap();
        let one = v8::Integer::new(hs, 1);
        t.set(m.into(), one.into());
        for (n, d) in [("t_b", 2), ("t_a", 1)] {
            let k = v8::String::new(hs, n).unwrap();
            glue::template_lazy_data_property(hs, t, k.into(), lazy_object, d, A::DONT_ENUM);
        }
        for _ in 0..2 {
            let ctx = glue::new_context(hs, Some(t));
            let s = &mut v8::ContextScope::new(hs, ctx);
            LAZY_CALLS.with(|c| c.set(0));
            let names = "Object.getOwnPropertyNames(globalThis).filter(n => n.startsWith('t_')).join()";
            assert_eq!(ev(s, names), "t_a,t_b,t_m");
            let desc = "(function () { const d = Object.getOwnPropertyDescriptor(globalThis, 't_a'); \
                        return [typeof d.value, d.writable, d.enumerable, d.configurable].join(); })()";
            assert_eq!(LAZY_CALLS.with(Cell::get), 0);
            assert_eq!(ev(s, desc), "object,true,false,true");
            assert_eq!(ev(s, "t_a === t_a && t_a.name + t_a.data + t_b.data"), "t_a12");
            assert_eq!(LAZY_CALLS.with(Cell::get), 2);
        }
    });
}

#[test]
fn renumbered_global_keys_keep_properties() {
    with_scope(|s| {
        LAZY_CALLS.with(|c| c.set(0));
        ev(s, "globalThis.r_a = 1; globalThis.r_b = 2; globalThis.r_c = 3;");
        let g = s.get_current_context().global(s);
        let k = name(s, "r_l");
        assert_eq!(glue::lazy_data_property(s, g, k, lazy_number, 7, A::DONT_ENUM), Some(true));
        ev(s, "globalThis.r_d = 4;");
        let keys: Vec<Local<Name>> = ["r_c", "r_l", "r_a", "r_b"].iter().map(|n| name(s, n)).collect();
        glue::renumber_global_keys(s, &keys);
        assert_eq!(LAZY_CALLS.with(Cell::get), 0);
        let names = "Object.getOwnPropertyNames(globalThis).filter(n => n.startsWith('r_')).join()";
        assert_eq!(ev(s, names), "r_c,r_l,r_a,r_b,r_d");
        let keys = "(function () { const r = []; for (const x in globalThis) if (x.startsWith('r_')) r.push(x); \
                    return r.join() + ';' + Object.keys(globalThis).filter(n => n.startsWith('r_')).join(); })()";
        assert_eq!(ev(s, keys), "r_c,r_a,r_b,r_d;r_c,r_a,r_b,r_d");
        assert_eq!(ev(s, "[r_a, r_b, r_c, r_d, r_l].join()"), "1,2,3,4,7");
        ev(s, "globalThis.r_e = 5; delete globalThis.r_a; globalThis.r_a = 6;");
        assert_eq!(ev(s, names), "r_c,r_l,r_b,r_d,r_e,r_a");
    });
}

#[test]
#[should_panic(expected = "перенумерация ключей глобального объекта (3)")]
fn renumbering_a_missing_global_key_panics() {
    with_scope(|s| {
        ev(s, "globalThis.r_a = 1;");
        let keys: Vec<Local<Name>> = ["r_a", "r_missing"].iter().map(|n| name(s, n)).collect();
        glue::renumber_global_keys(s, &keys);
    });
}

fn which<'s>(
    scope: &mut PinScope<'s, '_>,
    args: FunctionCallbackArguments<'s>,
    data: u32,
) -> Fallible<Option<Local<'s, Value>>> {
    match data {
        0 => Err(Error::Range("ноль".into())),
        _ => {
            let a = args.get(0).uint32_value(scope).unwrap_or(0);
            Ok(Some(
                v8::Integer::new_from_unsigned(scope, data * 1000 + a).into(),
            ))
        }
    }
}

#[test]
fn one_callback_many_functions() {
    with_scope(|s| {
        let arr = v8::Array::new(s, 0);
        for id in 0..5u32 {
            let f = glue::function_with_data(s, which, id, 1).unwrap();
            arr.set_index(s, id, f.into());
        }
        let t = glue::function_template_with_data(s, which, 7, 2, None);
        let f = t.get_function(s).unwrap();
        set_global(s, "fs", arr.into());
        set_global(s, "ft", f.into());
        assert_eq!(
            ev(s, "fs.slice(1).map((f, i) => f(i)).join()"),
            "1000,2001,3002,4003"
        );
        assert_eq!(
            ev(s, "try { fs[0](); } catch (e) { e.name + ':' + e.message }"),
            "RangeError:ноль"
        );
        assert_eq!(
            ev(s, "ft(5) + ',' + ft.length + ',' + fs[3].length"),
            "7005,2,1"
        );
        // Данных у функции странице не видно: свойства — как без данных.
        let plain = glue::function(s, reject, 1).unwrap();
        set_global(s, "plain", plain.into());
        let keys = "(f) => JSON.stringify(Object.getOwnPropertyDescriptors(f))";
        assert_eq!(
            ev(s, &format!("({keys})(fs[1]) === ({keys})(plain)")),
            "true"
        );
    });
}

#[test]
fn intrinsics_are_original() {
    with_scope(|s| {
        ev(
            s,
            "globalThis.orig = Array.prototype.values; Array.prototype.values = function () {};",
        );
        let v = glue::intrinsic(s, v8::Intrinsic::ArrayProtoValues).unwrap();
        set_global(s, "iv", v);
        assert_eq!(
            ev(s, "iv === orig && iv !== Array.prototype.values"),
            "true"
        );
        let p = glue::intrinsic(s, v8::Intrinsic::IteratorPrototype).unwrap();
        set_global(s, "ip", p);
        assert_eq!(
            ev(
                s,
                "ip === Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]()))"
            ),
            "true"
        );
        // Шаблоном: свойство-интринсик экземпляра.
        let t = v8::ObjectTemplate::new(s);
        let k = name(s, "values");
        t.set_intrinsic_data_property(k, v8::Intrinsic::ArrayProtoValues, A::DONT_ENUM);
        let o = t.new_instance(s).unwrap();
        set_global(s, "io", o.into());
        assert_eq!(
            ev(s, "io.values === orig && !Object.keys(io).length"),
            "true"
        );
    });
}

fn get_x<'s>(
    scope: &mut PinScope<'s, '_>,
    _args: FunctionCallbackArguments<'s>,
    data: u32,
) -> Fallible<Option<Local<'s, Value>>> {
    Ok(Some(v8::Integer::new_from_unsigned(scope, data).into()))
}

#[test]
fn accessor_on_existing_object() {
    with_scope(|s| {
        let o = v8::Object::new(s);
        let g = glue::function_with_data(s, get_x, 11, 0).unwrap();
        let st = glue::function_with_data(s, get_x, 12, 1).unwrap();
        let k = name(s, "ro");
        assert_eq!(
            glue::define_accessor(s, o, k, Some(g), None, A::DONT_ENUM),
            Some(true)
        );
        let k = name(s, "rw");
        assert_eq!(
            glue::define_accessor(s, o, k, Some(g), Some(st), A::DONT_DELETE),
            Some(true)
        );
        set_global(s, "acc", o.into());
        let d = "(function (k) { const d = Object.getOwnPropertyDescriptor(acc, k); \
                 return [typeof d.get, typeof d.set, d.enumerable, d.configurable, 'value' in d].join(); })";
        assert_eq!(
            ev(s, &format!("{d}('ro')")),
            "function,undefined,false,true,false"
        );
        assert_eq!(
            ev(s, &format!("{d}('rw')")),
            "function,function,true,false,false"
        );
        assert_eq!(
            ev(s, "acc.ro + ',' + acc.rw + ',' + (acc.rw = 1)"),
            "11,11,1"
        );
        // Неконфигурируемое свойство не переопределяется.
        let k = name(s, "rw");
        assert_eq!(
            glue::define_accessor(s, o, k, None, None, A::NONE),
            Some(false)
        );
    });
}

/// Ключи массива через запятую.
fn joined(scope: &mut PinScope<'_, '_>, a: Local<'_, v8::Array>) -> String {
    (0..a.length())
        .map(|i| a.get_index(scope, i).unwrap().to_rust_string_lossy(scope))
        .collect::<Vec<_>>()
        .join(",")
}

/// Прокси, ловушка которого оставляет след.
const PROXY: &str =
    "new Proxy({ a: 1 }, { ownKeys: () => { globalThis.__trapped = 1; return ['z', Symbol.iterator] } })";

#[test]
fn own_property_names_matches_get_own_property_names() {
    with_scope(|s| {
        let cases = [
            "Math",
            "DataView.prototype",
            "({ b: 1, [Symbol.iterator]: 2, 2: 3, a: 4, 1: 5 })",
            "Object.defineProperty({ x: 1 }, 'hidden', { value: 2 })",
            "[7, 8]",
        ];
        for src in cases {
            let o = run(s, &format!("globalThis.__o = {src}"))
                .to_object(s)
                .unwrap();
            let got = glue::own_property_names(s, o).unwrap();
            let got = joined(s, got);
            assert_eq!(got, ev(s, "Object.getOwnPropertyNames(__o).join()"), "{src}");
            assert!(!got.is_empty(), "{src}");
        }
        // Неперечислимые ключи Math есть, символов нет.
        let o = run(s, "Math").to_object(s).unwrap();
        let got = glue::own_property_names(s, o).unwrap();
        let got = joined(s, got);
        assert!(got.split(',').any(|k| k == "abs"), "{got}");
        assert!(!got.contains("Symbol"), "{got}");
        // Индексы — строки.
        let o = run(s, "[7, 8]").to_object(s).unwrap();
        let got = glue::own_property_names(s, o).unwrap();
        assert!(got.get_index(s, 0).unwrap().is_string());
        // Прокси отвергается до вызова V8: ловушка `ownKeys` — код страницы.
        let o = run(s, PROXY).to_object(s).unwrap();
        assert!(glue::own_property_names(s, o).is_none());
        assert!(glue::own_property_symbols(s, o).is_none());
        assert_eq!(ev(s, "String(globalThis.__trapped)"), "undefined");
    });
}

#[test]
fn own_property_symbols_matches_get_own_property_symbols() {
    with_scope(|s| {
        let cases = [
            ("Math", 1),
            ("({ b: 1, [Symbol.iterator]: 2, 2: 3, [Symbol('x')]: 4 })", 2),
            (
                "Object.defineProperty({}, Symbol.unscopables, { value: 1 })",
                1,
            ),
            ("[7, 8]", 0),
        ];
        for (src, n) in cases {
            let o = run(s, &format!("globalThis.__o = {src}"))
                .to_object(s)
                .unwrap();
            let got = glue::own_property_symbols(s, o).unwrap();
            assert_eq!(got.length(), n, "{src}");
            set_global(s, "__s", got.into());
            assert_eq!(
                ev(
                    s,
                    "(w => __s.length === w.length && __s.every((x, i) => x === w[i]))\
                     (Object.getOwnPropertySymbols(__o))"
                ),
                "true",
                "{src}"
            );
        }
    });
}

fn reject<'s>(
    scope: &mut PinScope<'s, '_>,
    _args: FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    let r = v8::PromiseResolver::new(scope).unwrap();
    let m = v8::String::new(scope, "нет").unwrap();
    let e = v8::Exception::type_error(scope, m);
    r.reject(scope, e);
    Ok(Some(r.get_promise(scope).into()))
}

#[test]
fn callback_returns_rejected_promise() {
    with_scope(|s| {
        let f = glue::function(s, reject, 0).unwrap();
        set_global(s, "rej", f.into());
        ev(
            s,
            "globalThis.out = ''; rej().catch(e => { out = e.name + ':' + e.message; });",
        );
        let p = run(s, "rej()");
        let p = Local::<v8::Promise>::try_from(p).unwrap();
        assert!(matches!(p.state(), v8::PromiseState::Rejected));
        p.mark_as_handled();
        s.perform_microtask_checkpoint();
        assert_eq!(ev(s, "out"), "TypeError:нет");
    });
}

// --- Отметки на контекст ---

/// `context_mark(data)` в текущем контексте вызова.
fn mark_cb<'s>(
    scope: &mut PinScope<'s, '_>,
    _args: FunctionCallbackArguments<'s>,
    key: u32,
) -> Fallible<Option<Local<'s, Value>>> {
    let had = glue::context_mark(scope, key);
    Ok(Some(v8::Boolean::new(scope, had).into()))
}

#[test]
fn context_marks_are_per_context() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let a = glue::new_context(hs, None);
        let b = glue::new_context(hs, None);
        let fresh = glue::new_context(hs, None);
        {
            let s = &mut v8::ContextScope::new(hs, a);
            assert!(!glue::context_mark(s, 7));
            assert!(glue::context_mark(s, 7));
            assert!(!glue::context_mark(s, u32::MAX));
            assert!(glue::context_mark(s, u32::MAX));
        }
        let f = {
            let s = &mut v8::ContextScope::new(hs, b);
            assert!(!glue::context_mark(s, 7), "отметка a видна в b");
            assert!(glue::context_mark(s, 7));
            assert!(!glue::context_mark(s, 8));
            // Функция контекста b: её колбэк исполняется в b, откуда бы ни звали.
            let f = glue::function_with_data(s, mark_cb, 9, 0).unwrap();
            assert_eq!(ev(s, "Reflect.ownKeys(globalThis).join()"), {
                let s = &mut v8::ContextScope::new(s, fresh);
                ev(s, "Reflect.ownKeys(globalThis).join()")
            });
            f
        };
        let s = &mut v8::ContextScope::new(hs, a);
        assert!(glue::context_mark(s, 7));
        assert!(!glue::context_mark(s, 8), "отметка b видна в a");
        set_global(s, "markB", f.into());
        assert_eq!(ev(s, "[markB(), markB()].join()"), "false,true");
        assert!(!glue::context_mark(s, 9), "колбэк из b отметил a");
        let s = &mut v8::ContextScope::new(s, b);
        assert!(glue::context_mark(s, 9));
    });
}

#[test]
fn dead_context_marks_are_not_inherited() {
    untra_js::init(untra_js::InitOptions::default());
    let base = testing::live_context_states();
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        for round in 0..3 {
            {
                let hs = glue::runtime_pin(rs);
                v8::scope!(let inner, hs);
                let ctx = glue::new_context(inner, None);
                let s = &mut v8::ContextScope::new(inner, ctx);
                assert!(
                    !glue::context_mark(s, 1),
                    "раунд {round}: отметка мёртвого контекста"
                );
                assert!(glue::context_mark(s, 1));
            }
            assert_eq!(testing::live_context_states(), base + 1);
            testing::collect_garbage(rs);
            assert_eq!(
                testing::live_context_states(),
                base,
                "состояние собранного контекста не освобождено"
            );
        }
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        assert!(!glue::context_mark(s, 1));
    });
    drop(rt);
    assert_eq!(
        testing::live_context_states(),
        base,
        "состояние пережило Runtime"
    );
}

// --- Поставщик шаблонов ---

#[derive(Trace)]
struct Item {
    wrapper: WrapperSlot,
    #[no_trace]
    iface: &'static str,
}

impl Wrappable for Item {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        self.iface
    }
}

const IFACES: &[&str] = &[
    "Plain", "Panics", "Fails", "Forgets", "Partial", "Self", "Outer", "Inner", "Twice",
];

thread_local! {
    static ASKED: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    static FLAKY: Cell<bool> = const { Cell::new(false) };
    static PARTIAL: RefCell<Vec<glue::GlobalRef<v8::Object>>> = const { RefCell::new(Vec::new()) };
    /// Объект, который поставщик `Wraps` оборачивает сам.
    static WRAPS: RefCell<Option<untra_js::Root<Item>>> = const { RefCell::new(None) };
}

fn asked(name: &str) -> usize {
    ASKED.with(|a| a.borrow().iter().filter(|n| **n == name).count())
}

fn item<'s>(scope: &mut PinScope<'s, '_>, iface: &'static str) -> Gc<'s, Item> {
    Gc::new(
        glue::cx(scope),
        Item {
            wrapper: WrapperSlot::new(),
            iface,
        },
    )
}

fn noop<'s>(
    _scope: &mut PinScope<'s, '_>,
    _args: FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    Ok(None)
}

fn build(scope: &mut PinScope<'_, '_>, name: &'static str) {
    let t = glue::function_template(scope, noop, 0, None);
    let n = v8::String::new(scope, name).unwrap();
    t.set_class_name(n);
    glue::register_interface(scope, name, t);
}

fn provider<'s>(scope: &mut PinScope<'s, '_>, name: &'static str) -> Fallible<()> {
    ASKED.with(|a| a.borrow_mut().push(name));
    match name {
        "Panics" => panic!("поставщик упал"),
        "Fails" => Err(Error::Range("нет шаблона".into())),
        "Forgets" => Ok(()),
        "Partial" => {
            // Шаблон зарегистрирован и объект по нему создан, затем ошибка.
            if glue::interface_template(scope, name).is_none() {
                build(scope, name);
            }
            let t = glue::interface_template(scope, name).unwrap();
            let o = t.instance_template(scope).new_instance(scope).unwrap();
            PARTIAL.with(|p| p.borrow_mut().push(glue::GlobalRef::new(scope, o)));
            Err(Error::Type("недостроен".into()))
        }
        "Twice" => {
            // Нарушает идемпотентность: строит второй шаблон, если первый уже есть.
            build(scope, name);
            Ok(())
        }
        "Self" => {
            let gc = item(scope, "Self");
            glue::try_to_js(scope, gc).map(drop)
        }
        "Wraps" => {
            // Строит шаблон и сам оборачивает объект, за обёрткой которого его позвали.
            build(scope, name);
            let gc = WRAPS.with(|w| w.borrow().as_ref().map(|r| r.get(glue::cx(scope))));
            glue::try_to_js(scope, gc.expect("объект Wraps")).map(drop)
        }
        "Flaky" if FLAKY.with(Cell::get) => {
            if glue::interface_template(scope, name).is_none() {
                build(scope, name);
            }
            Err(Error::Type("доводка".into()))
        }
        "Outer" => {
            // Вложенный промах за другим интерфейсом и сборка внутри поставщика.
            let gc = item(scope, "Inner");
            glue::to_js(scope, gc);
            testing::collect_garbage(glue::cx(scope));
            build(scope, name);
            Ok(())
        }
        _ => {
            // Идемпотентен по шаблону: зовётся раз на (контекст, интерфейс).
            if glue::interface_template(scope, name).is_none() {
                build(scope, name);
            }
            Ok(())
        }
    }
}

/// Обёртка нового `Item` интерфейса `IFACES[i]` через `try_to_js`.
fn wrap_cb<'s>(
    scope: &mut PinScope<'s, '_>,
    _args: FunctionCallbackArguments<'s>,
    i: u32,
) -> Fallible<Option<Local<'s, Value>>> {
    let gc = item(scope, IFACES[i as usize]);
    let o = glue::try_to_js(scope, gc)?;
    let back = glue::unwrap_any(scope, o).and_then(|a| a.downcast::<Item>());
    assert!(
        back.is_some_and(|b| Gc::ptr_eq(b, gc)),
        "обёртка не того объекта"
    );
    Ok(Some(o.into()))
}

/// То же через паникующий `to_js`.
fn wrap_panicky<'s>(
    scope: &mut PinScope<'s, '_>,
    _args: FunctionCallbackArguments<'s>,
    i: u32,
) -> Fallible<Option<Local<'s, Value>>> {
    let gc = item(scope, IFACES[i as usize]);
    Ok(Some(glue::to_js(scope, gc).into()))
}

/// Исход `f()` для страницы: `ok` или `Имя:сообщение` исключения.
fn outcome(s: &mut PinScope<'_, '_>, call: &str) -> String {
    ev(
        s,
        &format!("try {{ {call}; 'ok' }} catch (e) {{ e.constructor.name + ':' + e.message }}"),
    )
}

#[test]
fn provider_builds_template_on_first_wrap() {
    with_scope(|s| {
        for (i, name) in IFACES.iter().enumerate() {
            let w = glue::function_with_data(s, wrap_cb, i as u32, 0).unwrap();
            set_global(s, &format!("w{name}"), w.into());
            let p = glue::function_with_data(s, wrap_panicky, i as u32, 0).unwrap();
            set_global(s, &format!("p{name}"), p.into());
        }
        // Без поставщика: промах реестра — ошибка, не авария.
        assert_eq!(
            outcome(s, "wPlain()"),
            "Error:Internal error."
        );
        assert_eq!(outcome(s, "pPlain()"), "Error:Internal error.");
        assert_eq!(asked("Plain"), 0);

        glue::set_interface_provider(s, provider);
        // Шаблон ещё не построен: строится при первой обёртке, один раз.
        assert!(glue::interface_template(s, "Plain").is_none());
        assert_eq!(
            outcome(s, "globalThis.a = wPlain(); globalThis.b = pPlain()"),
            "ok"
        );
        assert_eq!(ev(s, "a !== b && typeof a"), "object");
        assert_eq!(asked("Plain"), 1);
        assert!(glue::interface_template(s, "Plain").is_some());
        let lvl3 = item(s, "Plain");
        untra_js::to_js(glue::cx(s), lvl3);
        assert_eq!(asked("Plain"), 1);

        // Паника и `Err` поставщика — по правилам `guard`; повтор снова зовёт
        // поставщика. Шаблон, который он успел зарегистрировать, остаётся: по
        // нему уже созданы объекты, второго шаблона интерфейса нет.
        let mut partial = None;
        for _ in 0..2 {
            assert_eq!(
                outcome(s, "wPanics()"),
                "Error:Internal error."
            );
            assert_eq!(outcome(s, "wFails()"), "RangeError:нет шаблона");
            assert_eq!(
                outcome(s, "wForgets()"),
                "Error:Internal error."
            );
            assert_eq!(outcome(s, "wPartial()"), "TypeError:недостроен");
            assert_eq!(outcome(s, "pFails()"), "Error:Internal error.");
            let t = glue::interface_template(s, "Partial").expect("шаблон Partial снят");
            assert!(partial.is_none_or(|p| p == t), "второй шаблон Partial");
            partial = Some(t);
        }
        assert_eq!(asked("Panics"), 2);
        assert_eq!(asked("Fails"), 4);
        assert_eq!(asked("Partial"), 2);
        for n in ["Panics", "Fails", "Forgets"] {
            assert!(glue::interface_template(s, n).is_none(), "{n} в реестре");
        }
        // Объекты по шаблону Partial узнаются им.
        let p = partial.unwrap().get_function(s).unwrap();
        set_global(s, "Partial", p.into());
        PARTIAL.with(|v| {
            for g in v.borrow().iter() {
                let o = g.get(s);
                set_global(s, "__p", o.into());
                assert_eq!(ev(s, "__p instanceof Partial"), "true");
            }
        });
        PARTIAL.with(|v| v.borrow_mut().clear());

        // Повторная регистрация интерфейса — ошибка, первый шаблон остаётся.
        assert_eq!(outcome(s, "wTwice()"), "ok");
        let t = glue::interface_template(s, "Twice").unwrap();
        let c = glue::new_context(s, None);
        {
            let s = &mut v8::ContextScope::new(s, c);
            let gc = item(s, "Twice");
            match glue::try_to_js(s, gc) {
                Err(Error::Error(m)) => assert_eq!(m, "Internal error."),
                r => panic!("ожидалась ошибка регистрации: {r:?}"),
            }
        }
        assert!(glue::interface_template(s, "Twice").unwrap() == t, "шаблон заменён");

        // Поставщик сам оборачивает объект своего интерфейса: ошибка, не цикл.
        assert_eq!(
            outcome(s, "wSelf()"),
            "Error:Internal error."
        );
        assert_eq!(asked("Self"), 1);
        assert!(glue::interface_template(s, "Self").is_none());
        assert_eq!(outcome(s, "wSelf()"), outcome(s, "wSelf()"));
        assert_eq!(asked("Self"), 3);

        // Вложенный промах за другим интерфейсом — можно.
        assert_eq!(outcome(s, "wOuter()"), "ok");
        assert_eq!((asked("Outer"), asked("Inner")), (1, 1));
        assert!(glue::interface_template(s, "Inner").is_some());
        assert_eq!(outcome(s, "wInner(); wOuter(); wPlain()"), "ok");
        assert_eq!((asked("Outer"), asked("Inner"), asked("Plain")), (1, 1, 1));
    });
}

/// Причины внутренних ошибок [`provider_builds_template_on_first_wrap`] — в stderr:
/// каждая столько раз, сколько отказов с ней получила страница.
#[test]
fn provider_failure_reasons_go_to_stderr() {
    let err = crate::el::child_stderr("glue::provider_builds_template_on_first_wrap");
    for (reason, n) in [
        ("интерфейс Plain не зарегистрирован", 2),
        ("обёртка Plain", 1),
        ("поставщик упал", 2),
        ("поставщик не построил Forgets", 2),
        ("обёртка Fails", 2),
        ("интерфейс Twice уже зарегистрирован", 1),
        ("повторный вход поставщика: Self", 3),
    ] {
        assert_eq!(err.matches(&format!("untra internal error: {reason}")).count(), n, "{reason}: {err}");
    }
}

/// Новая обёртка `iface` через `to_js` уровня 3 в текущем контексте.
fn wrap_new(s: &mut PinScope<'_, '_>, iface: &'static str) {
    let gc = item(s, iface);
    untra_js::to_js(glue::cx(s), gc);
}

#[test]
fn provider_runs_once_per_context() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        glue::set_interface_provider(hs, provider);
        let a = glue::new_context(hs, None);
        let b = glue::new_context(hs, None);
        let t = {
            let s = &mut v8::ContextScope::new(hs, a);
            wrap_new(s, "Plain");
            wrap_new(s, "Plain");
            glue::interface_template(s, "Plain").unwrap()
        };
        assert_eq!(asked("Plain"), 1);
        {
            // Шаблон построен в a: в b поставщик зовётся для доводки, один раз.
            let s = &mut v8::ContextScope::new(hs, b);
            wrap_new(s, "Plain");
            wrap_new(s, "Plain");
            assert_eq!(asked("Plain"), 2);
            assert!(glue::interface_template(s, "Plain").unwrap() == t, "шаблон перестроен");
        }
        {
            let s = &mut v8::ContextScope::new(hs, a);
            wrap_new(s, "Plain");
        }
        assert_eq!(asked("Plain"), 2);

        // Ошибка поставщика в другом контексте: пара не отмечена, шаблон цел.
        let f = {
            let s = &mut v8::ContextScope::new(hs, a);
            wrap_new(s, "Flaky");
            glue::interface_template(s, "Flaky").unwrap()
        };
        {
            let s = &mut v8::ContextScope::new(hs, b);
            FLAKY.with(|x| x.set(true));
            for _ in 0..2 {
                let gc = item(s, "Flaky");
                assert!(matches!(glue::try_to_js(s, gc), Err(Error::Type(_))));
                assert!(glue::interface_template(s, "Flaky").unwrap() == f, "шаблон снят");
            }
            FLAKY.with(|x| x.set(false));
            wrap_new(s, "Flaky");
            wrap_new(s, "Flaky");
        }
        assert_eq!(asked("Flaky"), 4);

        // Новый контекст после смерти прежних — своя пара.
        let c = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, c);
        wrap_new(s, "Plain");
        assert_eq!(asked("Plain"), 3);
    });
}

/// Построитель `DOMException`, который бросает (сбой построения обёртки).
fn failing_hook<'s>(
    scope: &mut PinScope<'s, '_>,
    _name: &'static str,
    _message: String,
) -> Fallible<Local<'s, v8::Object>> {
    let m = v8::String::new(scope, "сбой построителя").unwrap();
    let e = v8::Exception::error(scope, m);
    scope.throw_exception(e);
    Err(Error::Thrown)
}

/// `Error::into_value` при сбое построителя: значение — исключение построителя
/// (его бросил бы колбэк), с изолята оно снято; `Thrown` — `None`.
#[test]
fn into_value_takes_builder_exception() {
    with_scope(|s| {
        glue::set_exception_hook(s, failing_hook);
        v8::tc_scope!(let tc, s);
        let e = Error::Dom { name: "AbortError", message: "x".into() };
        let v = e.into_value(glue::cx(tc)).expect("значение исключения построителя");
        assert!(!tc.has_caught(), "исключение построителя осталось в изоляте");
        assert_eq!(glue::value_local(v).to_rust_string_lossy(tc), "Error: сбой построителя");
        assert!(Error::Thrown.into_value(glue::cx(tc)).is_none());
        assert_eq!(ev(tc, "1 + 1"), "2");
    });
}

/// `own_keys` — `Reflect.ownKeys` (строки, индексы строками, символы), у прокси —
/// с ловушкой; `own_enumerable` — `[[GetOwnProperty]]` перечислимо; исключение
/// ловушки — `None`.
#[test]
fn own_keys_and_enumerable_follow_reflect() {
    with_scope(|s| {
        let src = "({ b: 1, [Symbol.iterator]: 2, 2: 3, a: 4, 1: 5 })";
        let o = run(s, &format!("globalThis.__o = Object.defineProperty({src}, 'h', {{ value: 0 }})"))
            .to_object(s)
            .unwrap();
        let got = glue::own_keys(s, o).unwrap();
        let want = ev(s, "Reflect.ownKeys(__o).map(String).join()");
        assert_eq!(joined_any(s, got), want);
        assert!(got.get_index(s, 0).unwrap().is_string());
        let mut en = Vec::new();
        for i in 0..got.length() {
            let k = got.get_index(s, i).unwrap();
            en.push(glue::own_enumerable(s, o, k).unwrap());
        }
        assert_eq!(en, [true, true, true, true, false, true]);
        let missing = v8::String::new(s, "zz").unwrap();
        assert_eq!(glue::own_enumerable(s, o, missing.into()), Some(false));
        // Прокси: ловушки исполняются.
        let o = run(s, PROXY).to_object(s).unwrap();
        let keys = glue::own_keys(s, o).unwrap();
        assert_eq!(joined_any(s, keys), "z,Symbol(Symbol.iterator)");
        assert_eq!(ev(s, "String(globalThis.__trapped)"), "1");
        let o = run(s, "new Proxy({}, { ownKeys() { throw 1 }, getOwnPropertyDescriptor() { throw 2 } })")
            .to_object(s)
            .unwrap();
        v8::tc_scope!(let tc, s);
        assert!(glue::own_keys(tc, o).is_none());
        assert!(tc.has_caught());
        tc.reset();
        let k = v8::String::new(tc, "a").unwrap();
        assert!(glue::own_enumerable(tc, o, k.into()).is_none());
        assert!(tc.has_caught());
    });
}

/// Ключи массива через запятую (символы — `String(symbol)`).
fn joined_any(scope: &mut PinScope<'_, '_>, a: Local<'_, v8::Array>) -> String {
    (0..a.length())
        .map(|i| {
            let v = a.get_index(scope, i).unwrap();
            match Local::<v8::Symbol>::try_from(v) {
                Ok(sym) => format!("Symbol({})", sym.description(scope).to_rust_string_lossy(scope)),
                Err(_) => v.to_rust_string_lossy(scope),
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Тело ленивого свойства исполняется в контексте создания держателя (как Blink):
/// свойство на глобальном объекте второго контекста, впервые прочитанное кодом первого,
/// создаёт значение в realm второго (ADR 036 п. 6).
#[test]
fn lazy_property_runs_in_holder_context() {
    with_scope(|s| {
        let outer = s.get_current_context();
        let inner = glue::new_context(s, None);
        inner.set_security_token(outer.get_security_token(s));
        {
            let s = &mut v8::ContextScope::new(s, inner);
            let g = inner.global(s);
            let k = name(s, "lz");
            assert_eq!(
                glue::lazy_data_property(s, g, k, lazy_object, 7, A::NONE),
                Some(true)
            );
        }
        let g = inner.global(s);
        set_global(s, "inner", g.into());
        assert_eq!(
            ev(
                s,
                "var v = inner.lz;
                 [v.data, Object.getPrototypeOf(v) === inner.Object.prototype,
                  Object.getPrototypeOf(v) === Object.prototype, inner.lz === v].join()"
            ),
            "7,true,false,true"
        );
    });
}

// --- Realm обёртки и привязка глобального объекта (ADR 039) ---

/// Функция интерфейса `iface` контекста `ctx` — глобальное `iface` этого контекста.
fn expose_in(s: &mut PinScope<'_, '_>, ctx: Local<'_, v8::Context>, iface: &'static str) {
    let s = &mut v8::ContextScope::new(s, ctx);
    let f = glue::interface_template(s, iface).unwrap().get_function(s).unwrap();
    set_global(s, iface, f.into());
}

/// Новая обёртка строится в контексте создания получателя, а не в текущем (Blink
/// `V8SetReturnValue(info, value, receiver)`); готовая не меняет realm.
#[test]
fn wrapper_is_built_in_receiver_realm() {
    with_scope(|s| {
        glue::set_interface_provider(s, provider);
        let outer = s.get_current_context();
        let inner = glue::new_context(s, None);
        inner.set_security_token(outer.get_security_token(s));
        // Шаблон строится в текущем контексте, обёртка — в контексте `inner`.
        let gc = item(s, "Plain");
        let realm = inner.global(s);
        let o = glue::try_to_js_in(s, gc, realm).unwrap();
        assert!(o.get_creation_context(s).is_some_and(|c| c == inner));
        expose_in(s, outer, "Plain");
        expose_in(s, inner, "Plain");
        set_global(s, "inner", realm.into());
        set_global(s, "o", o.into());
        assert_eq!(
            ev(s, "[o instanceof inner.Plain, o instanceof Plain, inner.Plain === Plain].join()"),
            "true,false,false"
        );
        // Готовая обёртка: realm другого получателя не действует.
        let own = outer.global(s);
        let again = glue::try_to_js_in(s, gc, own).unwrap();
        assert!(again == o);
        // Уровень 3 и получатель текущего контекста.
        let gc = item(s, "Plain");
        let r = untra_js::to_js_in(glue::cx(s), gc, glue::js_object(own));
        set_global(s, "r", glue::object_local(r).into());
        assert_eq!(ev(s, "[r instanceof Plain, r instanceof inner.Plain].join()"), "true,false");
        let gc = item(s, "Plain");
        let r = untra_js::to_js_in(glue::cx(s), gc, glue::js_object(realm));
        set_global(s, "r", glue::object_local(r).into());
        assert_eq!(ev(s, "[r instanceof Plain, r instanceof inner.Plain].join()"), "false,true");
    });
}

/// Окно — только у этого теста: счёт `live_of` общий на процесс.
#[derive(Trace)]
struct BoundWin {
    wrapper: WrapperSlot,
    id: u32,
}

impl Wrappable for BoundWin {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "BoundWin"
    }
}

fn bound_win<'s>(s: &mut PinScope<'s, '_>, id: u32) -> Gc<'s, BoundWin> {
    Gc::new(glue::cx(s), BoundWin { wrapper: WrapperSlot::new(), id })
}

/// Объект за глобальным объектом `o` (`unwrap_any`), его `id`.
fn bound_id<'s>(s: &mut PinScope<'s, '_>, o: Local<'s, v8::Object>) -> Option<u32> {
    glue::unwrap_any(s, o).and_then(|a| a.downcast::<BoundWin>()).map(|w| w.id)
}

/// Тело `f` в новом контексте: ссылки `Gc` и хендлы тела освобождаются на выходе.
fn in_new_context<R>(
    rs: &mut untra_js::RuntimeScope<'_, '_>,
    f: impl for<'s, 'i> FnOnce(&mut PinScope<'s, 'i>, Local<'s, v8::Context>) -> R,
) -> R {
    let hs = glue::runtime_pin(rs);
    v8::scope!(let inner, hs);
    let ctx = glue::new_context(inner, None);
    let s = &mut v8::ContextScope::new(inner, ctx);
    untra_js::nested(glue::cx(s), |s| {
        let s = glue::pin(s);
        let ctx = s.get_current_context();
        f(s, ctx)
    })
}

/// Окно `id` за глобальным объектом `ctx` (со своим состоянием контекста).
fn bind_new<'s>(s: &mut PinScope<'s, '_>, ctx: Local<'s, v8::Context>, id: u32) -> Gc<'s, BoundWin> {
    assert!(!glue::context_mark(s, 1));
    let w = bound_win(s, id);
    glue::bind_global(s, ctx, w);
    let g = ctx.global(s);
    assert_eq!(bound_id(s, g), Some(id));
    w
}

/// `bind_global` без корней: окно живёт, пока достижим глобальный прокси (из JS)
/// или само окно (из кучи), и собирается вместе с контекстом, когда не нужно никому.
#[test]
fn bound_global_lives_with_its_proxy() {
    untra_js::init(untra_js::InitOptions::default());
    let base = testing::live_context_states();
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        // Контекст без ссылок: окно и состояние контекста собираются.
        in_new_context(rs, |s, ctx| {
            bind_new(s, ctx, 1);
        });
        testing::collect_garbage_precise(rs);
        assert_eq!(testing::live_context_states(), base, "контекст удержан");
        assert_eq!(testing::live_of("BoundWin").0, 0, "окно удержано");

        // Держим только прокси: окно живо и узнаётся из другого контекста.
        let keep = in_new_context(rs, |s, ctx| {
            bind_new(s, ctx, 2);
            let g = ctx.global(s);
            glue::GlobalRef::new(s, g)
        });
        testing::collect_garbage_precise(rs);
        assert_eq!(testing::live_of("BoundWin").0, 1, "окно за живым прокси собрано");
        in_new_context(rs, |s, _| {
            let g = keep.get(s);
            assert_eq!(bound_id(s, g), Some(2));
            // Ни ключа, ни свойства у страницы.
            set_global(s, "w", g.into());
            assert_eq!(
                ev(s, "Reflect.ownKeys(w).length === Object.getOwnPropertyNames(w).length + Object.getOwnPropertySymbols(w).length"),
                "true"
            );
        });
        drop(keep);
        testing::collect_garbage_precise(rs);
        assert_eq!(testing::live_of("BoundWin").0, 0);
        assert_eq!(testing::live_context_states(), base);

        // Держим только окно: прокси и контекст живы через его слот.
        let win = in_new_context(rs, |s, ctx| untra_js::Root::new(bind_new(s, ctx, 3)));
        testing::collect_garbage_precise(rs);
        assert_eq!(testing::live_context_states(), base + 1, "контекст за живым окном собран");
        in_new_context(rs, |s, _| {
            let w = win.get(glue::cx(s));
            let g = glue::to_js(s, w);
            assert_eq!(bound_id(s, g), Some(3));
            // Снятие привязки: прокси больше не ведёт к окну, слот пуст.
            let ctx = g.get_creation_context(s).unwrap();
            glue::unbind_global(s, ctx, w);
            assert_eq!(bound_id(s, g), None);
        });
        drop(win);
        testing::collect_garbage_precise(rs);
        assert_eq!(testing::live_of("BoundWin").0, 0);
        assert_eq!(testing::live_context_states(), base);
    });
}

/// Признак новой обёртки (`try_to_js_created`, `try_to_js_in_created`): готовая —
/// `false` (контекст создания получателя не ищется, realm не меняется), новая —
/// `true` и строится, как у `try_to_js`/`try_to_js_in`; ошибка поставщика — `Err`.
#[test]
fn wrapper_created_flag() {
    with_scope(|s| {
        glue::set_interface_provider(s, provider);
        let outer = s.get_current_context();
        let inner = glue::new_context(s, None);
        inner.set_security_token(outer.get_security_token(s));
        let realm = inner.global(s);

        let gc = item(s, "Plain");
        let (o, created) = glue::try_to_js_created(s, gc).unwrap();
        assert!(created && o.get_creation_context(s).is_some_and(|c| c == outer));
        let (again, created) = glue::try_to_js_created(s, gc).unwrap();
        assert!(!created && again == o);
        let (again, created) = glue::try_to_js_in_created(s, gc, realm).unwrap();
        assert!(!created && again == o, "готовая обёртка не меняет realm");
        assert!(glue::try_to_js(s, gc).unwrap() == o);

        let gc = item(s, "Plain");
        let (o, created) = glue::try_to_js_in_created(s, gc, realm).unwrap();
        assert!(created && o.get_creation_context(s).is_some_and(|c| c == inner));
        let back = glue::unwrap_any(s, o).and_then(|a| a.downcast::<Item>());
        assert!(back.is_some_and(|b| Gc::ptr_eq(b, gc)));
        let (again, created) = glue::try_to_js_in_created(s, gc, realm).unwrap();
        assert!(!created && again == o);
        assert!(glue::try_to_js_in(s, gc, realm).unwrap() == o);

        let gc = item(s, "Fails");
        assert!(glue::try_to_js_created(s, gc).is_err());
        let gc = item(s, "Fails");
        assert!(glue::try_to_js_in_created(s, gc, realm).is_err());

        // Поставщик сам обернул объект: обёртки до вызова не было — `true`, та же обёртка.
        let gc = item(s, "Wraps");
        WRAPS.with(|w| *w.borrow_mut() = Some(untra_js::Root::new(gc)));
        let (o, created) = glue::try_to_js_created(s, gc).unwrap();
        WRAPS.with(|w| w.borrow_mut().take());
        assert!(created);
        assert!(glue::try_to_js(s, gc).unwrap() == o);
        assert_eq!(ASKED.with(|a| a.borrow().iter().filter(|n| **n == "Wraps").count()), 1);
    });
}

/// Окно и узел теста навигации — свои типы: счёт `live_of` общий на процесс.
#[derive(Trace)]
struct NavWin {
    wrapper: WrapperSlot,
    id: u32,
}

impl Wrappable for NavWin {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "NavWin"
    }
}

#[derive(Trace)]
struct NavNode {
    wrapper: WrapperSlot,
    id: u32,
}

impl Wrappable for NavNode {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Plain"
    }
}

fn nav_id<'s>(s: &mut PinScope<'s, '_>, o: Local<'s, v8::Object>) -> Option<u32> {
    glue::unwrap_any(s, o).and_then(|a| a.downcast::<NavWin>()).map(|w| w.id)
}

/// Тело `f` в готовом контексте `ctx`.
fn in_context<R>(
    rs: &mut untra_js::RuntimeScope<'_, '_>,
    ctx: &glue::GlobalRef<v8::Context>,
    f: impl for<'s, 'i> FnOnce(&mut PinScope<'s, 'i>) -> R,
) -> R {
    let hs = glue::runtime_pin(rs);
    v8::scope!(let inner, hs);
    let c = ctx.get(inner);
    let s = &mut v8::ContextScope::new(inner, c);
    untra_js::nested(glue::cx(s), |s| f(glue::pin(s)))
}

/// Объект глобального интерфейса без кадра: после `unbind_global` (навигация) значение для
/// страницы — `null` (Blink `DOMWindow::Wrap`), обычного экземпляра из шаблона нет; после
/// `detach_context` (кадр удалён) — прежний прокси.
#[test]
fn frameless_global_value() {
    with_scope(|s| {
        untra_js::nested(glue::cx(s), |cx| {
            let s = glue::pin(cx);
            let (a, b) = (glue::new_context(s, None), glue::new_context(s, None));
            let w1 = Gc::new(glue::cx(s), ProxyWin { wrapper: WrapperSlot::new(), id: 1 });
            let w2 = Gc::new(glue::cx(s), ProxyWin { wrapper: WrapperSlot::new(), id: 2 });
            glue::bind_global(s, a, w1);
            glue::bind_global(s, b, w2);
            let (pa, pb) = (a.global(s), b.global(s));
            assert!(glue::try_to_js_value(s, w1, None).unwrap() == pa);
            assert!(glue::try_to_js_value(s, w2, Some(pa)).unwrap() == pb);

            glue::unbind_global(s, a, w1);
            assert!(glue::try_to_js_value(s, w1, None).unwrap().is_null());
            assert!(glue::try_to_js_value(s, w1, Some(pb)).unwrap().is_null());
            assert!(glue::try_to_js(s, w1).is_err(), "экземпляр из шаблона");

            glue::detach_context(s, b);
            assert!(glue::try_to_js_value(s, w2, None).unwrap() == pb);
            assert_eq!(proxy_id(s, pb), Some(2));
        });
    });
}

/// Навигация кадра (Blink `LocalWindowProxy::DisposeContext` до нового контекста:
/// `ClearNativeInfo` глобального объекта и `ClearIfEqualTo` слота окна):
/// `unbind_global` снимает окно со старого контекста, затем то же окно (повторное
/// использование окна начального документа) или новое привязывается к новому
/// контексту. Старый глобальный объект к окну больше не ведёт; обёртки старого
/// документа живы, пока достижимы, и остаются в своём realm.
#[test]
fn unbind_global_for_navigation() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        glue::set_interface_provider(glue::runtime_pin(rs), provider);
        // Старый документ: окно 1 за глобальным объектом `c1`, узел с обёрткой в `c1`.
        let (c1, win) = in_new_context(rs, |s, ctx| {
            let w = Gc::new(glue::cx(s), NavWin { wrapper: WrapperSlot::new(), id: 1 });
            glue::bind_global(s, ctx, w);
            let node = Gc::new(glue::cx(s), NavNode { wrapper: WrapperSlot::new(), id: 10 });
            let o = glue::try_to_js(s, node).unwrap();
            expose_in(s, ctx, "Plain");
            set_global(s, "doc", o.into());
            (glue::GlobalRef::new(s, ctx), untra_js::Root::new(w))
        });

        // Навигация с тем же окном: снять с `c1`, привязать к `c2`.
        let c2 = in_new_context(rs, |s, ctx| {
            let old = c1.get(s);
            let w = win.get(glue::cx(s));
            glue::unbind_global(s, old, w);
            let g1 = old.global(s);
            assert_eq!(nav_id(s, g1), None);
            // Повторное снятие — ничего.
            glue::unbind_global(s, old, w);
            glue::bind_global(s, ctx, w);
            let g2 = ctx.global(s);
            assert_eq!(nav_id(s, g2), Some(1));
            assert!(glue::to_js(s, w) == g2, "слот окна — новый глобальный прокси");
            assert_eq!(nav_id(s, g1), None, "старый глобальный объект не привязан снова");
            glue::GlobalRef::new(s, ctx)
        });

        // Навигация с новым окном: окно 1 снято с `c2`, его слот пуст.
        let (c3, win2) = in_new_context(rs, |s, ctx| {
            let old = c2.get(s);
            let w = win.get(glue::cx(s));
            glue::unbind_global(s, old, w);
            let g2 = old.global(s);
            assert_eq!(nav_id(s, g2), None);
            let w2 = Gc::new(glue::cx(s), NavWin { wrapper: WrapperSlot::new(), id: 2 });
            glue::bind_global(s, ctx, w2);
            let g3 = ctx.global(s);
            assert_eq!(nav_id(s, g3), Some(2));
            (glue::GlobalRef::new(s, ctx), untra_js::Root::new(w2))
        });

        // Окно 1 никому не нужно; узел старого документа держит его обёртка в `c1`.
        drop(win);
        drop(c2);
        testing::collect_garbage_precise(rs);
        assert_eq!(testing::live_of("NavWin").0, 1, "окно 1 удержано или окно 2 собрано");
        assert_eq!(testing::live_of("NavNode").0, 1, "узел старого документа собран");
        in_context(rs, &c1, |s| {
            let doc: Local<v8::Object> = run(s, "doc").try_into().unwrap();
            let node = glue::unwrap_any(s, doc).and_then(|a| a.downcast::<NavNode>()).expect("узел");
            assert_eq!(node.id, 10);
            assert!(glue::try_to_js(s, node).unwrap() == doc, "обёртка узла та же");
            let c = s.get_current_context();
            assert!(doc.get_creation_context(s).is_some_and(|x| x == c));
            assert_eq!(ev(s, "doc instanceof Plain"), "true");
            let g = c.global(s);
            assert_eq!(nav_id(s, g), None);
        });
        in_context(rs, &c3, |s| {
            let g = s.get_current_context().global(s);
            assert_eq!(nav_id(s, g), Some(2));
            let w2 = win2.get(glue::cx(s));
            assert!(glue::to_js(s, w2) == g);
        });

        drop(c1);
        drop(c3);
        drop(win2);
        testing::collect_garbage_precise(rs);
        assert_eq!(testing::live_of("NavNode").0, 0);
        assert_eq!(testing::live_of("NavWin").0, 0);
    });
}

/// Навигация кадра с тем же WindowProxy (Blink `LocalWindowProxy::DisposeContext`
/// с `kGlobalObjectIsDetached`, затем `CreateContext` на прежнем `global_proxy_`):
/// `detach_global` отсоединяет прокси от старого глобального объекта,
/// `new_context_reusing` строит на нём новый контекст. Тождество прокси то же,
/// свойства старого глобального объекта через него не видны, новые — видны; функции
/// старого контекста исполняются в нём (V8 «detached global»).
#[test]
fn reused_global_proxy_keeps_identity() {
    with_scope(|s| {
        let outer = s.get_current_context();
        let token = outer.get_security_token(s);
        let old = glue::new_context(s, None);
        old.set_security_token(token);
        {
            let s = &mut v8::ContextScope::new(s, old);
            run(
                s,
                "var oldVar = 1;
                 function f() { return typeof oldVar + ':' + oldVar + ':' + typeof newVar }
                 function self() { return this }
                 function viaGlobal() { return globalThis.newVar }",
            );
        }
        let proxy = old.global(s);
        set_global(s, "w", proxy.into());
        assert_eq!(ev(s, "oldF = w.f; oldSelf = w.self; oldVia = w.viaGlobal; w.oldVar"), "1");

        // Отсоединён: у прокси нет контекста и глобального объекта за ним; доступ —
        // проверка доступа V8 (без обратного вызова — `TypeError`).
        glue::detach_global(s, old);
        glue::detach_global(s, old);
        assert!(proxy.get_creation_context(s).is_none());
        assert!(old.global(s) == proxy);
        assert_eq!(ev(s, "try { w.oldVar; 'read' } catch (e) { e.constructor === TypeError }"), "true");
        assert_eq!(ev(s, "oldF()"), "number:1:undefined");

        let new = glue::new_context_reusing(s, None, old);
        new.set_security_token(token);
        assert!(new.global(s) == proxy, "прокси тот же");
        assert!(proxy.get_creation_context(s).is_some_and(|c| c == new));
        assert!(old.global(s) == proxy);
        {
            let s = &mut v8::ContextScope::new(s, new);
            run(s, "var newVar = 2;");
            assert_eq!(ev(s, "typeof oldVar + ':' + typeof f"), "undefined:undefined");
            let g = run(s, "globalThis");
            set_global(s, "self2", g);
        }
        assert_eq!(ev(s, "w === w.self2"), "true", "globalThis нового контекста — прежний прокси");
        assert_eq!(
            ev(s, "[w.newVar, 'oldVar' in w, typeof w.oldVar, typeof w.f, Object.keys(w).join()].join()"),
            "2,false,undefined,undefined,newVar,self2"
        );
        // Старая функция: имена — на старом глобальном объекте, `this` — прокси.
        assert_eq!(ev(s, "oldF()"), "number:1:undefined");
        assert_eq!(ev(s, "oldSelf() === w"), "true");
        // Доступ старого кода к прокси: маркер безопасности старого контекста после
        // отсоединения уникален (V8) — проверка доступа без обратного вызова отказывает;
        // с маркером нового (правило «своё происхождение» клея) — доступ есть.
        assert_eq!(ev(s, "try { oldVia() } catch (e) { e.name }"), "TypeError");
        old.set_security_token(token);
        assert_eq!(ev(s, "oldVia()"), "2");

        // Повторная навигация — от последнего контекста; прокси у другого контекста —
        // паника; размер прокси не как у шаблона — паника (до V8).
        let stale = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            glue::new_context_reusing(s, None, old);
        }));
        assert!(stale.is_err(), "прокси у нового контекста отнят старым");
        let t = v8::ObjectTemplate::new(s);
        t.set_internal_field_count(1);
        let sized = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            glue::new_context_reusing(s, Some(t), new);
        }));
        assert!(sized.is_err(), "размер прокси не сверен");
        assert!(proxy.get_creation_context(s).is_some_and(|c| c == new), "паника после отсоединения");
        let third = glue::new_context_reusing(s, None, new);
        third.set_security_token(token);
        assert!(third.global(s) == proxy);
        assert_eq!(ev(s, "[typeof w.newVar, w.self2 === undefined].join()"), "undefined,true");
    });
}

/// Окно теста переиспользованного прокси — свой тип (шаблон — `NavWin`): счёт
/// `live_of` общий на процесс, а тест навигации считает `NavWin` параллельно.
#[derive(Trace)]
struct ProxyWin {
    wrapper: WrapperSlot,
    id: u32,
}

impl Wrappable for ProxyWin {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "NavWin"
    }
}

fn proxy_id<'s>(s: &mut PinScope<'s, '_>, o: Local<'s, v8::Object>) -> Option<u32> {
    glue::unwrap_any(s, o).and_then(|a| a.downcast::<ProxyWin>()).map(|w| w.id)
}

/// Окно за переиспользованным прокси (порядок Blink: `ClearNativeInfo`, затем
/// `DetachGlobal`, `CreateContext`, `SetNativeInfoForGlobal`): прокси ведёт к окну
/// нового контекста; код старого контекста своего окна через прокси не находит
/// (`current_global`, `creation_global` — `None`), снятие и привязка к старому
/// контексту — не трогают новую привязку.
#[test]
fn reused_global_proxy_rebinds_window() {
    with_scope(|s| {
        untra_js::nested(glue::cx(s), |cx| {
            let s = glue::pin(cx);
            let old = glue::new_context(s, None);
            let w = Gc::new(glue::cx(s), ProxyWin { wrapper: WrapperSlot::new(), id: 1 });
            glue::bind_global(s, old, w);
            let proxy = old.global(s);
            let old_fn = {
                let s = &mut v8::ContextScope::new(s, old);
                let cur = untra_js::current_global(glue::cx(s)).and_then(|a| a.downcast::<ProxyWin>());
                assert_eq!(cur.map(|w| w.id), Some(1));
                let f: Local<v8::Object> = run(s, "(function () {})").try_into().unwrap();
                f
            };
            let cg = untra_js::creation_global(glue::cx(s), glue::js_object(old_fn));
            assert_eq!(cg.and_then(|a| a.downcast::<ProxyWin>()).map(|w| w.id), Some(1));

            glue::unbind_global(s, old, w);
            glue::detach_global(s, old);
            let new = glue::new_context_reusing(s, None, old);
            let w2 = Gc::new(glue::cx(s), ProxyWin { wrapper: WrapperSlot::new(), id: 2 });
            glue::bind_global(s, new, w2);
            assert_eq!(proxy_id(s, proxy), Some(2));
            assert!(glue::to_js(s, w2) == proxy, "слот окна — прежний прокси");

            {
                let s = &mut v8::ContextScope::new(s, old);
                assert!(untra_js::current_global(glue::cx(s)).is_none(), "старый код видит новое окно");
            }
            {
                let s = &mut v8::ContextScope::new(s, new);
                let cur = untra_js::current_global(glue::cx(s)).and_then(|a| a.downcast::<ProxyWin>());
                assert_eq!(cur.map(|w| w.id), Some(2));
                let o: Local<v8::Object> = run(s, "({})").try_into().unwrap();
                let cg = untra_js::creation_global(glue::cx(s), glue::js_object(o));
                assert_eq!(cg.and_then(|a| a.downcast::<ProxyWin>()).map(|w| w.id), Some(2));
            }
            assert!(untra_js::creation_global(glue::cx(s), glue::js_object(old_fn)).is_none());

            // Старый контекст: снятие — ничего, привязка — паника.
            glue::unbind_global(s, old, w2);
            assert_eq!(proxy_id(s, proxy), Some(2));
            assert!(glue::to_js(s, w2) == proxy);
            let bind_old = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| glue::bind_global(s, old, w)));
            assert!(bind_old.is_err());
            assert_eq!(proxy_id(s, proxy), Some(2));
        });
    });
}
