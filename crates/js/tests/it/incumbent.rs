//! `incumbent_global`: глобальный объект incumbent realm (HTML «incumbent settings
//! object», Blink `IncumbentDOMWindow` — `v8::Isolate::GetIncumbentContext`):
//! realm последней по стеку функции автора, без кадров JS — входной контекст.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use untra_js::event_loop::{self, RunLimits, RunOutcome, TaskSource, Timers};
use untra_js::{
    AnyGc, Fallible, Gc, Root, Scope, Trace, Wrappable, WrapperSlot, current_global,
    incumbent_global,
};
use untra_js_core::glue::{self, cx};
use untra_js_core::v8::{self, FunctionCallbackArguments, Local, PinScope, Value};

#[derive(Trace)]
struct Win {
    wrapper: WrapperSlot,
    id: u32,
}

impl Wrappable for Win {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Win"
    }
}

thread_local! {
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static TIMERS: RefCell<Option<Root<Timers>>> = const { RefCell::new(None) };
}

type Ret<'s> = Fallible<Option<Local<'s, Value>>>;

fn id(g: Option<AnyGc<'_>>) -> u32 {
    g.and_then(|a| a.downcast::<Win>()).map_or(0, |w| w.id)
}

/// «incumbent/current» по id окон (0 — без привязки).
fn realms(cx: &mut Scope<'_, '_>) -> String {
    let inc = id(incumbent_global(cx));
    let cur = id(current_global(cx));
    format!("{inc}/{cur}")
}

/// Нативная функция: пишет «incumbent/current» в журнал и возвращает его.
fn probe<'s>(scope: &mut PinScope<'s, '_>, _args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let r = realms(cx(scope));
    LOG.with(|l| l.borrow_mut().push(r.clone()));
    Ok(Some(v8::String::new(scope, &r).unwrap().into()))
}

fn set_timeout<'s>(scope: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let f = Local::<v8::Function>::try_from(args.get(0)).expect("функция");
    let c = cx(scope);
    let t = TIMERS.with(|t| t.borrow().as_ref().expect("Timers").get(c));
    let id = event_loop::set_timer(c, t, glue::js_function(f), &[], 0, false);
    Ok(Some(v8::Integer::new(scope, id).into()))
}

fn eval<'s>(scope: &mut PinScope<'s, '_>, src: &str) -> String {
    let s = v8::String::new(scope, src).unwrap();
    let v = v8::Script::compile(scope, s, None).unwrap().run(scope).unwrap();
    v.to_rust_string_lossy(scope)
}

fn set(scope: &mut PinScope<'_, '_>, ctx: Local<'_, v8::Context>, n: &str, v: Local<'_, Value>) {
    let k = v8::String::new(scope, n).unwrap();
    ctx.global(scope).set(scope, k.into(), v);
}

fn log() -> Vec<String> {
    LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))
}

#[test]
fn incumbent_is_last_author_function_realm() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    let (main, b) = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        // main — 1, a — 2, b — 3, bare — без привязки.
        let ctxs: Vec<_> = (0..4).map(|_| glue::new_context(hs, None)).collect();
        let (main, a, b, bare) = (ctxs[0], ctxs[1], ctxs[2], ctxs[3]);
        let s = &mut v8::ContextScope::new(hs, main);
        let token = main.get_security_token(s);
        for (i, &ctx) in ctxs.iter().enumerate() {
            ctx.set_security_token(token);
            if i < 3 {
                let w = Gc::new(cx(s), Win { wrapper: WrapperSlot::new(), id: i as u32 + 1 });
                glue::bind_global(s, ctx, w);
            }
            // У каждого realm своя `probe`: её realm — текущий при вызове.
            let p = {
                let s = &mut v8::ContextScope::new(s, ctx);
                glue::function(s, probe, 0).unwrap()
            };
            set(s, ctx, "probe", p.into());
            for (n, other) in [("main", main), ("a", a), ("b", b), ("bare", bare)] {
                let g = other.global(s);
                set(s, ctx, n, g.into());
            }
        }
        let st = glue::function(s, set_timeout, 1).unwrap();
        set(s, main, "setTimeout", st.into());
        let t = Gc::new(cx(s), Timers::new());
        TIMERS.with(|r| *r.borrow_mut() = Some(Root::new(t)));

        // Без кадров JS — входной контекст.
        assert_eq!(realms(cx(s)), "1/1");
        {
            let s = &mut v8::ContextScope::new(s, a);
            assert_eq!(realms(cx(s)), "2/2");
        }

        {
            let s = &mut v8::ContextScope::new(s, a);
            eval(
                s,
                "function viaA() { return probe() }
                 function callMain() { return main.probe() }
                 function callB(f) { return f() }",
            );
        }
        {
            let s = &mut v8::ContextScope::new(s, bare);
            eval(s, "function viaBare() { return main.probe() }");
        }
        let s = &mut v8::ContextScope::new(s, b);
        // Свой код: incumbent — realm вызывающего, current — realm `probe`.
        assert_eq!(eval(s, "probe()"), "3/3");
        assert_eq!(eval(s, "a.probe()"), "3/2");
        assert_eq!(eval(s, "main.probe()"), "3/1");
        // Функция realm A, вызванная кодом realm B: incumbent — A (последний автор).
        assert_eq!(eval(s, "a.viaA()"), "2/2");
        assert_eq!(eval(s, "a.callMain()"), "2/1");
        // A вызывает нативную функцию B: последний кадр JS — `callB` из A.
        assert_eq!(eval(s, "a.callB(probe)"), "2/3");
        assert_eq!(eval(s, "a.callB(a.probe)"), "2/2");
        // A вызывает функцию автора B: последний — B.
        assert_eq!(eval(s, "a.callB(() => main.probe())"), "3/1");
        assert_eq!(eval(s, "a.callB(() => a.viaA())"), "2/2");
        // Встроенная функция V8 с JS-связкой (`map` из A, вызванный B) — кадр JS
        // своего realm, как в Chrome на том же V8: incumbent A.
        assert_eq!(eval(s, "a.eval('[0]').map(main.probe)[0]"), "2/1");
        // Realm без привязки `bind_global` — `None`.
        assert_eq!(eval(s, "bare.viaBare()"), "0/1");
        assert_eq!(eval(s, "bare.probe()"), "3/0");
        // Снятый контекст окно отдаёт (как `ScriptState` Blink после
        // `DisposePerContextData`).
        glue::detach_context(s, a);
        assert_eq!(eval(s, "a.callMain()"), "2/1");
        log();
        (glue::GlobalRef::new(s, main), glue::GlobalRef::new(s, b))
    });

    // Колбэки задач: колбэк таймера (функция автора) — incumbent его realm.
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let main = main.get(hs);
        let s = &mut v8::ContextScope::new(hs, main);
        eval(
            s,
            "setTimeout(() => probe());
             setTimeout(b.eval('(function () { return main.probe() })'));
             setTimeout(() => b.eval('(function () { return main.probe() })')());",
        );
    });
    let idle = |rt: &mut untra_js::Runtime| rt.scope(|rs| event_loop::run_until_idle(rs, RunLimits::default()));
    assert_eq!(idle(&mut rt), RunOutcome::Idle);
    assert_eq!(log(), ["1/1", "3/1", "3/1"]);
    // Нативная задача контекста b: без кадров JS — контекст задачи.
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let b = b.get(hs);
        let s = &mut v8::ContextScope::new(hs, b);
        event_loop::post_task(cx(s), TaskSource::DomManipulation, |cx| {
            let r = realms(cx);
            LOG.with(|l| l.borrow_mut().push(r));
            Ok(())
        });
    });
    assert_eq!(idle(&mut rt), RunOutcome::Idle);
    assert_eq!(log(), ["3/3"]);
    TIMERS.with(|r| r.borrow_mut().take());
}
