//! ES-модули ядра под стрессом GC (ADR 001): сборка между загрузкой и
//! исполнением, сборка realm с картой, незавершёнными загрузками и `import()`
//! (без утечки), брошенная загрузка и снятие контекста. Тесты бинарника —
//! по одному (`crate::serial`): флаги V8 действуют на процесс; сценарии — по очереди в одном тесте
//! (`testing::live_context_states` — на процесс).
#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use untra_js::event_loop::{self, RunLimits};
use untra_js::{Runtime, Scope, testing};
use untra_js_core::glue::module::{self, ModuleFetch, ModuleLoader, ModuleScript, ModuleSource, ModuleType};
use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::v8::{self, PinScope};

const BASE: &str = "https://a.test/";

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Ответ задачей.
    Respond,
    /// Загрузка отложена (`PARKED`).
    Park,
    /// Ручка брошена без `finish`.
    Abandon,
}

thread_local! {
    static MODE: Cell<Mode> = const { Cell::new(Mode::Respond) };
    static PARKED: RefCell<Vec<ModuleFetch>> = const { RefCell::new(Vec::new()) };
    static DONE: RefCell<Vec<Option<ModuleScript>>> = const { RefCell::new(Vec::new()) };
}

struct Loader;

fn source(url: &str) -> Option<String> {
    let name = url.strip_prefix(BASE)?;
    Some(match name {
        "main.js" => "import { a } from './a.js'; globalThis.log.push('main' + a);".into(),
        "a.js" => "globalThis.log.push('a'); export const a = 1; export const big = new Array(1000).fill({});".into(),
        _ => return None,
    })
}

impl ModuleLoader for Loader {
    fn parse_url(&self, input: &str, base: Option<&str>) -> Option<String> {
        if input.contains("://") {
            return Some(input.to_owned());
        }
        Some(format!("{}{}", base?.rsplit_once('/')?.0, input.strip_prefix('.')?))
    }
    fn base_url(&self, _cx: &mut Scope<'_, '_>) -> Option<String> {
        Some(format!("{BASE}page.html"))
    }
    fn fetch(&self, cx: &mut Scope<'_, '_>, url: &str, _ty: ModuleType, done: ModuleFetch) {
        match MODE.with(Cell::get) {
            Mode::Respond => {
                let src = source(url).map(|text| ModuleSource { url: url.to_owned(), text });
                event_loop::post_task(cx, event_loop::TaskSource::Networking, move |cx| {
                    done.finish(cx, src);
                    Ok(())
                });
            }
            Mode::Park => PARKED.with(|p| p.borrow_mut().push(done)),
            Mode::Abandon => drop(done),
        }
    }
}

static LOADER: Loader = Loader;

fn eval(s: &mut PinScope<'_, '_>, src: &str) -> String {
    let r = {
        v8::tc_scope!(let tc, s);
        let code = v8::String::new(tc, src).unwrap();
        let name = v8::String::new(tc, &format!("{BASE}classic.js")).unwrap().into();
        let opts = module::host_options(tc, &format!("{BASE}page.html"), &Default::default());
        let origin = v8::ScriptOrigin::new(tc, name, 0, 0, false, -1, None, false, false, false, Some(opts));
        match v8::Script::compile(tc, code, Some(&origin)).and_then(|x| x.run(tc)) {
            Some(v) => v.to_rust_string_lossy(tc),
            None => format!("throw:{}", tc.exception().unwrap().to_rust_string_lossy(tc)),
        }
    };
    glue::microtask_checkpoint(s);
    r
}

fn graph(s: &mut PinScope<'_, '_>, name: &str) {
    let url = format!("{BASE}{name}");
    module::fetch_graph(glue::cx(s), &url, Default::default(), Box::new(|_, m| DONE.with(|d| d.borrow_mut().push(m))));
}

fn run(rt: &mut Runtime) {
    rt.scope(|rs| event_loop::run_until_idle(rs, RunLimits::default()));
}

fn gc(rt: &mut Runtime) {
    rt.scope(testing::collect_garbage);
}

fn in_ctx<R>(rt: &mut Runtime, ctx: &GlobalRef<v8::Context>, f: impl for<'s, 'i> FnOnce(&mut PinScope<'s, 'i>) -> R) -> R {
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let c = ctx.get(hs);
        let s = &mut v8::ContextScope::new(hs, c);
        f(s)
    })
}

fn runtime() -> Runtime {
    let mut rt = Runtime::new();
    rt.scope(|rs| module::set_loader(glue::runtime_pin(rs), &LOADER));
    rt
}

/// Сборка между загрузкой графа и исполнением; `import()` со сборкой в ожидании.
fn gc_between_fetch_and_run() {
    MODE.with(|m| m.set(Mode::Respond));
    let mut rt = runtime();
    let ctx = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let c = glue::new_context(hs, None);
        GlobalRef::new(hs, c)
    });
    in_ctx(&mut rt, &ctx, |s| {
        eval(s, "globalThis.log = []");
        graph(s, "main.js");
    });
    gc(&mut rt);
    run(&mut rt);
    gc(&mut rt);
    let script = DONE.with(|d| d.borrow_mut().pop()).flatten().expect("граф загружен");
    gc(&mut rt);
    in_ctx(&mut rt, &ctx, |s| {
        script.run(glue::cx(s));
    });
    drop(script);
    gc(&mut rt);
    in_ctx(&mut rt, &ctx, |s| {
        eval(s, "import('./a.js').then(m => globalThis.got = m.a + m.big.length)");
    });
    gc(&mut rt);
    run(&mut rt);
    gc(&mut rt);
    let r = in_ctx(&mut rt, &ctx, |s| eval(s, "log.join() + ':' + got"));
    assert_eq!(r, "a,main1:1001");
}

/// Realm с картой, отложенными загрузками, ждущим графом и промисом `import()`
/// собирается; поздний `finish` и брошенная ручка — без последствий.
fn realm_with_pending_loads_is_collected() {
    MODE.with(|m| m.set(Mode::Park));
    let base = testing::live_context_states();
    let mut rt = runtime();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        v8::scope!(let inner, &mut *hs);
        let c = glue::new_context(inner, None);
        let s = &mut v8::ContextScope::new(inner, c);
        assert!(!glue::context_mark(s, 1));
        eval(s, "globalThis.log = []; globalThis.p = import('./a.js')");
        graph(s, "main.js");
    });
    assert_eq!(PARKED.with(|p| p.borrow().len()), 2, "a.js из import() и main.js");
    assert_eq!(testing::live_context_states(), base + 1);
    gc(&mut rt);
    gc(&mut rt);
    assert_eq!(testing::live_context_states(), base, "realm удержан незавершённой загрузкой");
    let mut parked = PARKED.with(|p| std::mem::take(&mut *p.borrow_mut()));
    let late = parked.pop().expect("ручка");
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let c = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, c);
        late.finish(glue::cx(s), Some(ModuleSource { url: format!("{BASE}main.js"), text: "1".into() }));
    });
    drop(parked);
    run(&mut rt);
    gc(&mut rt);
    assert!(DONE.with(|d| d.borrow().is_empty()), "граф собранного realm не завершается");
}

/// Брошенная без `finish` загрузка — неудача задачей; снятие контекста
/// завершает загрузки без уведомления.
fn abandoned_and_detached() {
    MODE.with(|m| m.set(Mode::Abandon));
    let mut rt = runtime();
    let ctx = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let c = glue::new_context(hs, None);
        GlobalRef::new(hs, c)
    });
    in_ctx(&mut rt, &ctx, |s| {
        eval(s, "import('./a.js').catch(e => globalThis.err = e.constructor.name + ': ' + e.message)");
        graph(s, "main.js");
    });
    assert!(DONE.with(|d| d.borrow().is_empty()), "итог — задачей");
    gc(&mut rt);
    run(&mut rt);
    assert!(DONE.with(|d| d.borrow_mut().pop()).is_some_and(|m| m.is_none()), "граф не загружен");
    let r = in_ctx(&mut rt, &ctx, |s| eval(s, "err"));
    assert_eq!(r, format!("TypeError: Failed to fetch dynamically imported module: {BASE}a.js"));

    MODE.with(|m| m.set(Mode::Park));
    let other = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let c = glue::new_context(hs, None);
        GlobalRef::new(hs, c)
    });
    in_ctx(&mut rt, &other, |s| {
        eval(s, "globalThis.log = []");
        graph(s, "main.js");
        let c = s.get_current_context();
        glue::detach_context(s, c);
    });
    let parked = PARKED.with(|p| std::mem::take(&mut *p.borrow_mut()));
    assert_eq!(parked.len(), 1);
    in_ctx(&mut rt, &other, |s| {
        for f in parked {
            f.finish(glue::cx(s), source(&format!("{BASE}main.js")).map(|text| ModuleSource { url: format!("{BASE}main.js"), text }));
        }
    });
    gc(&mut rt);
    run(&mut rt);
    assert!(DONE.with(|d| d.borrow().is_empty()), "снятый контекст не уведомляется");
    drop(ctx);
    drop(other);
}

#[test]
fn modules_under_gc_stress() {
    let _serial = crate::serial();
    glue::init_with_flags(glue::STRESS_GC_FLAGS);
    testing::set_gc_stress(1);
    gc_between_fetch_and_run();
    realm_with_pending_loads_is_collected();
    abandoned_and_detached();
    testing::set_gc_stress(0);
}
