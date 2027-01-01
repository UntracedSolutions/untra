//! Изолированные миры (ADR 060, Blink `DOMWrapperWorld`): свой контекст на тот же
//! DOM, свои обёртки объектов кучи и свои встроенные; главный мир без миров на
//! потоке — как прежде.
#![forbid(unsafe_code)]

use std::panic::{AssertUnwindSafe, catch_unwind};
use untra_js::{Fallible, Gc, Root, Trace, Wrappable, WrapperSlot, testing};
use untra_js_core::glue::{self, GlobalRef, WorldId};
use untra_js_core::v8::{self, FunctionCallbackArguments, Local, PinScope, Value};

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

fn item<'s>(scope: &mut PinScope<'s, '_>, iface: &'static str) -> Gc<'s, Item> {
    Gc::new(glue::cx(scope), Item { wrapper: WrapperSlot::new(), iface })
}

fn noop<'s>(_: &mut PinScope<'s, '_>, _: FunctionCallbackArguments<'s>) -> Fallible<Option<Local<'s, Value>>> {
    Ok(None)
}

fn register(scope: &mut PinScope<'_, '_, ()>, name: &'static str) {
    let t = glue::function_template(scope, noop, 0, None);
    let n = v8::String::new(scope, name).unwrap();
    t.set_class_name(n);
    glue::register_interface(scope, name, t);
}

fn ev(scope: &mut PinScope<'_, '_>, src: &str) -> String {
    let s = v8::String::new(scope, src).unwrap();
    let v = v8::Script::compile(scope, s, None).unwrap().run(scope).unwrap();
    v.to_rust_string_lossy(scope)
}

fn set(scope: &mut PinScope<'_, '_>, name: &str, v: Local<'_, Value>) {
    let k = v8::String::new(scope, name).unwrap();
    let g = scope.get_current_context().global(scope);
    g.set(scope, k.into(), v);
}

fn new_runtime() -> untra_js::Runtime {
    untra_js::init(untra_js::InitOptions::default());
    untra_js::Runtime::new()
}

/// Главный контекст и контекст изолированного мира в одном изоляте.
fn with_worlds(f: impl for<'s, 'i> FnOnce(&mut PinScope<'s, 'i, ()>, Local<'s, v8::Context>, Local<'s, v8::Context>, WorldId)) {
    let mut rt = new_runtime();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        register(hs, "Node");
        let main = glue::new_context(hs, None);
        let world = glue::new_world(hs);
        let iso = glue::new_context_in_world(hs, None, world);
        f(hs, main, iso, world);
    });
}

#[test]
fn one_object_two_wrappers() {
    with_worlds(|hs, main, iso, world| {
        assert_eq!(glue::context_world(hs, main), WorldId::MAIN);
        assert_eq!(glue::context_world(hs, iso), world);
        assert!(!world.is_main());
        let gc = {
            let s = &mut v8::ContextScope::new(hs, main);
            item(s, "Node")
        };
        let a = {
            let s = &mut v8::ContextScope::new(hs, main);
            let a = glue::to_js(s, gc);
            assert!(glue::to_js(s, gc) == a, "обёртка главного мира одна");
            set(s, "n", a.into());
            ev(s, "n.foo = 1; globalThis.mainOnly = 1");
            a
        };
        let b = {
            let s = &mut v8::ContextScope::new(hs, iso);
            let b = glue::to_js(s, gc);
            assert!(glue::to_js(s, gc) == b, "обёртка мира одна");
            set(s, "n", b.into());
            assert_eq!(ev(s, "[typeof n.foo, typeof mainOnly].join()"), "undefined,undefined");
            ev(s, "n.bar = 2");
            b
        };
        assert!(a != b, "в разных мирах — разные обёртки");
        let s = &mut v8::ContextScope::new(hs, main);
        for o in [a, b] {
            let back = glue::unwrap_any(s, o).and_then(|x| x.downcast::<Item>());
            assert!(back.is_some_and(|x| Gc::ptr_eq(x, gc)), "обёртка того же объекта");
        }
        assert_eq!(ev(s, "[n.foo, typeof n.bar].join()"), "1,undefined");
        // Встроенные и прототип обёртки — свои у каждого мира.
        set(s, "b", b.into());
        let iso_array = {
            let s = &mut v8::ContextScope::new(s, iso);
            let k = v8::String::new(s, "Array").unwrap();
            iso.global(s).get(s, k.into()).unwrap()
        };
        set(s, "isoArray", iso_array);
        assert_eq!(
            ev(s, "[isoArray === Array, Object.getPrototypeOf(b) === Object.getPrototypeOf(n), Object.getPrototypeOf(n).constructor.name].join()"),
            "false,false,Node"
        );
    });
}

#[test]
fn script_runs_in_world_and_page_does_not_see_it() {
    with_worlds(|hs, main, iso, _| {
        {
            let s = &mut v8::ContextScope::new(hs, iso);
            assert_eq!(ev(s, "var secret = 7; [secret, typeof window].join()"), "7,undefined");
        }
        let s = &mut v8::ContextScope::new(hs, main);
        assert_eq!(ev(s, "typeof secret"), "undefined");
        assert!(main.global(s) != iso.global(s));
    });
}

#[test]
fn window_per_world() {
    with_worlds(|hs, main, iso, _| {
        register(hs, "Window");
        let win = {
            let s = &mut v8::ContextScope::new(hs, main);
            item(s, "Window")
        };
        let s = &mut v8::ContextScope::new(hs, main);
        glue::bind_global(s, main, win);
        glue::bind_global(s, iso, win);
        let mg = main.global(s);
        let ig = iso.global(s);
        assert!(glue::to_js(s, win) == mg, "окно главного мира — его прокси");
        {
            let s = &mut v8::ContextScope::new(s, iso);
            assert!(glue::to_js(s, win) == ig, "окно мира — прокси мира");
            let cur = untra_js::current_global(glue::cx(s)).and_then(|g| g.downcast::<Item>());
            assert!(cur.is_some_and(|g| Gc::ptr_eq(g, win)), "окно за глобальным объектом мира — то же");
        }
        // Снятие в мире не трогает главный.
        glue::unbind_global(s, iso, win);
        assert!(glue::to_js(s, win) == mg);
        assert_eq!(testing::world_wrapped_objects(), 0);
    });
}

#[test]
fn realm_of_receiver_decides_world() {
    with_worlds(|hs, main, iso, _| {
        let s = &mut v8::ContextScope::new(hs, main);
        let gc = item(s, "Node");
        let ig = iso.global(s);
        // Из главного контекста с получателем из мира — обёртка мира.
        let (b, new) = glue::try_to_js_in_created(s, gc, ig).ok().unwrap();
        assert!(new);
        assert!(b.get_creation_context(s).is_some_and(|c| c == iso));
        let (b2, new) = glue::try_to_js_in_created(s, gc, ig).ok().unwrap();
        assert!(!new && b2 == b);
        let a = glue::to_js(s, gc);
        assert!(a != b && a.get_creation_context(s).is_some_and(|c| c == main));
    });
}

#[test]
fn wrap_this_per_world() {
    with_worlds(|hs, main, iso, _| {
        let s = &mut v8::ContextScope::new(hs, iso);
        let gc = item(s, "Node");
        let t = glue::interface_template(s, "Node").unwrap();
        let this = t.instance_template(s).new_instance(s).unwrap();
        assert!(glue::wrap_this(s, this, gc).is_ok());
        assert!(glue::to_js(s, gc) == this);
        let other = t.instance_template(s).new_instance(s).unwrap();
        assert!(glue::wrap_this(s, other, gc).is_err(), "у объекта уже есть обёртка мира");
        let s = &mut v8::ContextScope::new(s, main);
        let a = glue::to_js(s, gc);
        assert!(a != this);
    });
}

#[test]
fn reusing_proxy_keeps_world() {
    with_worlds(|hs, _, iso, world| {
        let next = glue::new_context_reusing(hs, None, iso);
        assert_eq!(glue::context_world(hs, next), world);
        assert!(next.global(hs) == iso.global(hs));
    });
}

#[test]
fn world_wrapper_lives_with_object() {
    let mut rt = new_runtime();
    let (ctx, root) = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        register(hs, "Node");
        let world = glue::new_world(hs);
        let iso = glue::new_context_in_world(hs, None, world);
        let s = &mut v8::ContextScope::new(hs, iso);
        let gc = item(s, "Node");
        let b = glue::to_js(s, gc);
        set(s, "n", b.into());
        // В JS обёртки не остаётся: её держит только объект.
        ev(s, "n.foo = 42; delete globalThis.n");
        (GlobalRef::new(s, iso), Root::new(gc))
    });
    rt.scope(testing::collect_garbage_precise);
    assert_eq!(testing::world_wrapped_objects(), 1);
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let iso = ctx.get(hs);
        let s = &mut v8::ContextScope::new(hs, iso);
        let gc = root.get(glue::cx(s));
        let b = glue::to_js(s, gc);
        let k = v8::String::new(s, "foo").unwrap();
        assert_eq!(b.get(s, k.into()).unwrap().to_rust_string_lossy(s), "42");
    });
    drop(root);
    rt.scope(testing::collect_garbage_precise);
    assert_eq!(testing::world_wrapped_objects(), 0, "запись мира снята с объектом");
    drop(ctx);
}

#[test]
fn foreign_world_panics() {
    let world = {
        let mut rt = new_runtime();
        rt.scope(|rs| glue::new_world(glue::runtime_pin(rs)))
    };
    let mut rt = new_runtime();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let r = catch_unwind(AssertUnwindSafe(|| {
            glue::new_context_in_world(hs, None, world);
        }));
        assert!(r.is_err(), "мир чужого изолята");
        // Без миров у этого `Runtime` главный мир — без поиска.
        let main = glue::new_context(hs, None);
        assert_eq!(glue::context_world(hs, main), WorldId::MAIN);
    });
}
