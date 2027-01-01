//! Проверки опор модели владения на настоящем V8.
#![forbid(unsafe_code)]

use untra_js_core::glue::{self, cx};
use untra_js_core::v8::{self, FunctionCallbackArguments, Local, PinScope, Value};
use untra_js::{Fallible, Gc, Member, Trace, Wrappable, WrapperSlot, testing};

#[derive(Trace)]
struct Thing {
    wrapper: WrapperSlot,
    next: Member<Thing>,
    id: u32,
}

impl Wrappable for Thing {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Thing"
    }
}

fn make<'s>(
    scope: &mut PinScope<'s, '_>,
    args: FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    let id = args.get(0).uint32_value(scope).unwrap_or(0);
    let t = Gc::new(
        cx(scope),
        Thing {
            wrapper: WrapperSlot::new(),
            next: Member::empty(),
            id,
        },
    );
    Ok(Some(glue::to_js(scope, t).into()))
}

fn id_getter<'s>(
    scope: &mut PinScope<'s, '_>,
    args: FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    let any = glue::unwrap_any(scope, args.this())
        .ok_or(untra_js::Error::Type("Illegal invocation".into()))?;
    let t = any
        .downcast::<Thing>()
        .ok_or(untra_js::Error::Type("not Thing".into()))?;
    Ok(Some(v8::Integer::new(scope, t.id as i32).into()))
}

fn link<'s>(
    scope: &mut PinScope<'s, '_>,
    args: FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    let a: v8::Local<v8::Object> = args
        .get(0)
        .try_into()
        .map_err(|_| untra_js::Error::Type("obj".into()))?;
    let b: v8::Local<v8::Object> = args
        .get(1)
        .try_into()
        .map_err(|_| untra_js::Error::Type("obj".into()))?;
    let a = glue::unwrap_any(scope, a)
        .and_then(|x| x.downcast::<Thing>())
        .ok_or(untra_js::Error::Type("a".into()))?;
    let b = glue::unwrap_any(scope, b)
        .and_then(|x| x.downcast::<Thing>())
        .ok_or(untra_js::Error::Type("b".into()))?;
    a.next.set(cx(scope), Some(b));
    Ok(None)
}

fn run<'s>(scope: &mut PinScope<'s, '_>, src: &str) -> String {
    let s = v8::String::new(scope, src).unwrap();
    let r = v8::Script::compile(scope, s, None)
        .unwrap()
        .run(scope)
        .unwrap();
    r.to_rust_string_lossy(scope)
}

#[test]
fn wrappers_and_gc() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| body(glue::runtime_pin(rs)));
}

fn body(hs: &mut PinScope<'_, '_, ()>) {
    let context = glue::new_context(hs, None);
    let scope = &mut v8::ContextScope::new(hs, context);

    let templ = glue::function_template(scope, make, 1, None);
    let getter = glue::function_template(scope, id_getter, 0, None);
    let gname = v8::String::new(scope, "get id").unwrap();
    getter.set_class_name(gname);
    let key = v8::String::new(scope, "id").unwrap();
    templ.prototype_template(scope).set_accessor_property(
        key.into(),
        Some(getter),
        None,
        v8::PropertyAttribute::NONE,
    );
    glue::register_interface(scope, "Thing", templ);
    let f = templ.get_function(scope).unwrap();
    let global = context.global(scope);
    let k = v8::String::new(scope, "make").unwrap();
    global.set(scope, k.into(), f.into());
    let lf = glue::function(scope, link, 2).unwrap();
    let k = v8::String::new(scope, "link").unwrap();
    global.set(scope, k.into(), lf.into());

    assert_eq!(run(scope, "make(7).id"), "7");
    let name = run(
        scope,
        "Object.getOwnPropertyDescriptor(make.prototype, 'id').get.name",
    );
    assert_eq!(name, "get id");

    // Цепочка a -> b, обёртка b отпущена: b жив через Member, expando сохраняется.
    run(
        scope,
        "var a = make(1); var b = make(2); b.x = 42; link(a, b); b = null;",
    );
    testing::collect_garbage(cx(scope));
    let before = testing::live_of("Thing").0;
    run(scope, "a = null;");
    testing::collect_garbage(cx(scope));
    let after = testing::live_of("Thing").0;
    assert!(after + 2 <= before, "before={before} after={after}");

    // Gc на стеке переживает сборку.
    let g = Gc::new(
        cx(scope),
        Thing {
            wrapper: WrapperSlot::new(),
            next: Member::empty(),
            id: 99,
        },
    );
    testing::collect_garbage(cx(scope));
    assert_eq!(g.id, 99);
}

/// Объект только теста `collect_garbage_*`: счёт `live_of` — на процесс.
#[derive(Trace)]
struct StaleOwn {
    id: u32,
}

/// Адрес внутри объекта: ссылка из стека корней ушла с выходом из `nested`.
#[inline(never)]
fn stale_address(s: &mut untra_js::Scope<'_, '_>) -> [usize; 1] {
    untra_js::nested(s, |s| [std::ptr::from_ref(&Gc::new(s, StaleOwn { id: 5 }).id) as usize])
}

/// `F` — тело нативной функции: сборка из колбэка (стек JS не пуст).
fn collect_in_callback<'s>(s: &mut untra_js::Scope<'s, '_>, _: &untra_js::Args<'s>) -> Fallible<untra_js::JsValue<'s>> {
    let addr = std::hint::black_box(stale_address(s));
    testing::collect_garbage_precise(s);
    let live = testing::live_of("StaleOwn").0;
    std::hint::black_box(&addr);
    Ok(untra_js::JsValue::number(s, live as f64))
}

#[test]
fn collect_garbage_precise_ignores_stale_stack_addresses() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let scope = &mut v8::ContextScope::new(hs, context);
        let s = cx(scope);
        // Рабочая сборка консервативна: адрес мусора в живом кадре его держит;
        // тестовая точная вне JS — не держит.
        let addr = std::hint::black_box(stale_address(s));
        assert_eq!(testing::live_of("StaleOwn").0, 1);
        testing::collect_garbage(s);
        assert_eq!(testing::live_of("StaleOwn").0, 1, "рабочая сборка без обхода стека");
        testing::collect_garbage_precise(s);
        assert_eq!(testing::live_of("StaleOwn").0, 0, "мусор удержан старым адресом на стеке");
        std::hint::black_box(&addr);
        // Из колбэка точная — с консервативным обходом стека: тот же адрес
        // удерживает объект.
        let f = untra_js::JsFunction::native(s, collect_in_callback, "collect", 0).expect("функция");
        let this = untra_js::JsValue::undefined(s);
        let Ok(r) = f.call(s, this, &[]) else { panic!("вызов") };
        assert_eq!(r.to_number(s).ok(), Some(1.0));
        testing::collect_garbage_precise(s);
        assert_eq!(testing::live_of("StaleOwn").0, 0);
    });
}

/// `glue::mark_as_undetectable`: экземпляр — \[\[IsHTMLDDA\]\] (`document.all`).
#[test]
fn undetectable_template() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        let t = v8::ObjectTemplate::new(s);
        let k = v8::String::new(s, "length").unwrap();
        let n = v8::Integer::new(s, 3);
        t.set(k.into(), n.into());
        glue::mark_as_undetectable(s, t, legacy_call);
        let o = t.new_instance(s).unwrap();
        let g = s.get_current_context().global(s);
        let x = v8::String::new(s, "x").unwrap();
        g.set(s, x.into(), o.into());
        assert_eq!(
            run(s, "[typeof x, x === undefined, x == null, x == undefined, !x, x ? 1 : 2, x ?? 'n', x.length, x(7), typeof {}].join()"),
            "undefined,false,true,true,true,2,[object Object],3,7,object"
        );
    });
}

fn legacy_call<'s>(_: &mut PinScope<'s, '_>, a: FunctionCallbackArguments<'s>) -> Fallible<Option<Local<'s, Value>>> {
    Ok(Some(a.get(0)))
}
