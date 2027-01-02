//! Набор цикла событий (ADR 022) для `tests/it/event_loop.rs` и
//! `tests/event_loop_stress.rs` (под `STRESS_GC_FLAGS`): микрозадачи, задачи,
//! таймеры, часы, ошибки, отклонённые промисы, сборка мусора. Таймеры и
//! `queueMicrotask` ставятся в JS тестовыми функциями клея поверх API
//! уровня 3 (`untra_js::event_loop`).

use std::cell::{Cell, RefCell};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use untra_js::event_loop::{
    self, Rejection, RejectionKind, RunLimits, RunOutcome, TaskSource, Timers, Uncaught,
    VirtualClock,
};
use untra_js::{
    Fallible, Gc, JsValue, Member, Root, Runtime, Scope, Trace, Wrappable, WrapperSlot,
};
use untra_js::{nested, testing};
use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::v8::{self, FunctionCallbackArguments, Local, PinScope, Value};

type Ret<'s> = Fallible<Option<Local<'s, Value>>>;

/// Список тестов: `#[test]` на каждый, со стрессом GC или без.
macro_rules! suite {
    ($stress:expr) => {
        el::suite!(@ $stress;
            microtasks_and_tasks_classic_order,
            checkpoint_not_in_nested_call_but_after_outermost,
            timers_same_time_fire_in_order_of_setting,
            nested_timers_clamped_to_4ms_above_level_6,
            timer_nesting_is_per_timers,
            interval_callback_sees_level_before_increment,
            many_timers_and_cancels_stay_cheap,
            clear_inside_callback_and_interval_cancels_itself,
            virtual_clock_drives_timers_without_waiting,
            run_until_idle_limits,
            run_until_idle_or_stops_between_tasks,
            exception_in_task_reported_and_loop_continues,
            tasks_fifo_across_sources_idle_last,
            task_observer_wraps_each_task,
            nested_run_is_rejected,
            nested_run_reason_goes_to_stderr,
            long_microtask_chain_runs_before_next_task,
            unhandled_rejections_notified_as_tasks,
            timer_args_survive_gc,
            timers_and_gc,
            string_timers_run_as_global_scripts,
            lazy_clock_gives_time_limit,
            watchdog_interrupts_task_timer_and_microtasks,
            watchdog_interrupts_nested_call_from_native,
            watchdog_after_deadline_outside_js_leaves_isolate_usable,
            watchdog_ignores_time_off_the_processor,
            watchdog_glue_entry_and_runtime_drop,
            watchdog_nested_entry_belongs_to_outer,
            watchdog_survives_panic_inside_watched,
            watchdog_extreme_timeouts,
            watchdog_drops_queue_from_first_js,
            native_microtasks_in_v8_queue_order,
            native_microtasks_and_gc,
            native_microtasks_dropped_unrun,
            remote_delivery_from_other_thread_wakes_loop,
            remote_wait_interrupted_by_waker,
            remote_virtual_time_waits_for_delivery,
            remote_dropped_handle_and_dead_runtime,
            remote_many_threads,
            remote_handlers_and_gc,
            remote_watchdog_and_limits,
            detached_context_drops_its_work,
            detached_context_drops_rejections,
            detached_context_drops_microtasks,
            detached_window_queue_microtask_follows_blink,
            native_fn_microtasks_with_data,
            host_resolve_reactions_after_task_before_next,
            resolve_inside_callback_reactions_after_return,
            microtasks_scope_defers_until_outermost,
            frames_on_grid_from_clock_zero,
            frame_in_work_and_request_from_frame,
            request_frame_idempotent,
            frames_ordered_with_timers,
            no_frames_without_period,
            starved_frame_runs_before_queued_tasks,
            frame_fifo_below_starvation_threshold,
            v8_foreground_tasks_wasm_async_compile,
            v8_foreground_tasks_finalization_registry,
            v8_foreground_task_interrupted_by_watchdog);
    };
    (@ $stress:expr; $($t:ident),*) => {$(
        #[test]
        fn $t() {
            el::STRESS.with(|s| s.set($stress));
            el::$t();
        }
    )*};
}
pub(crate) use suite;

thread_local! {
    pub static STRESS: Cell<bool> = const { Cell::new(false) };
    static TIMERS: RefCell<Option<Root<Timers>>> = const { RefCell::new(None) };
    /// Таймеры второго окна (`setTimeoutB`).
    static TIMERS_B: RefCell<Option<Root<Timers>>> = const { RefCell::new(None) };
    /// Держит [`leash`], пока идёт тест.
    static LEASH: RefCell<Option<mpsc::Sender<()>>> = const { RefCell::new(None) };
    static ERRORS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static REJECTIONS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Журнал `note(x)` и нативных микрозадач.
    static NOTES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Поставлено и отпущено замыканий нативных микрозадач ([`native`]).
    static NATIVE: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
    /// Часы цикла теста (для `advance(ms)` из JS).
    static CLOCK: RefCell<Option<VirtualClock>> = const { RefCell::new(None) };
    /// Период кадров теста (проверка кратности в теле кадра).
    static FRAME_PERIOD: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

fn timers<'s>(cx: &Scope<'s, '_>) -> Gc<'s, Timers> {
    TIMERS.with(|t| t.borrow().as_ref().expect("Timers").get(cx))
}

fn start<'s>(
    scope: &mut PinScope<'s, '_>,
    args: FunctionCallbackArguments<'s>,
    repeat: bool,
) -> Ret<'s> {
    let ms = args.get(1).int32_value(scope).unwrap_or(0);
    let rest: Vec<JsValue> = (2..args.length())
        .map(|i| glue::js_value(args.get(i)))
        .collect();
    let id = match Local::<v8::Function>::try_from(args.get(0)) {
        Ok(f) => {
            let cx = glue::cx(scope);
            let t = timers(cx);
            event_loop::set_timer(cx, t, glue::js_function(f), &rest, ms, repeat)
        }
        Err(_) => {
            let code = args.get(0).to_rust_string_lossy(scope);
            let cx = glue::cx(scope);
            let t = timers(cx);
            event_loop::set_timer_source(cx, t, &code, ms, repeat)
        }
    };
    Ok(Some(v8::Integer::new(scope, id).into()))
}

fn set_timeout<'s>(scope: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    start(scope, args, false)
}

/// `setTimeoutB(f, ms)` — таймер второго окна (свои `Timers`).
fn set_timeout_b<'s>(scope: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let ms = args.get(1).int32_value(scope).unwrap_or(0);
    let f = Local::<v8::Function>::try_from(args.get(0)).expect("функция");
    let cx = glue::cx(scope);
    let t = TIMERS_B.with(|t| t.borrow().as_ref().expect("Timers B").get(cx));
    let id = event_loop::set_timer(cx, t, glue::js_function(f), &[], ms, false);
    Ok(Some(v8::Integer::new(scope, id).into()))
}

fn set_interval<'s>(scope: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    start(scope, args, true)
}

fn clear_timer<'s>(scope: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let id = args.get(0).int32_value(scope).unwrap_or(0);
    let cx = glue::cx(scope);
    let t = timers(cx);
    event_loop::clear_timer(cx, t, id);
    Ok(None)
}

fn queue_microtask<'s>(
    scope: &mut PinScope<'s, '_>,
    args: FunctionCallbackArguments<'s>,
) -> Ret<'s> {
    let f = Local::<v8::Function>::try_from(args.get(0))
        .map_err(|_| untra_js::Error::Type("не функция".into()))?;
    event_loop::queue_microtask(glue::cx(scope), glue::js_function(f));
    Ok(None)
}

fn note_str(x: String) {
    NOTES.with(|n| n.borrow_mut().push(x));
}

fn notes() -> String {
    NOTES.with(|n| n.borrow().join(","))
}

fn note<'s>(scope: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    note_str(args.get(0).to_rust_string_lossy(scope));
    Ok(None)
}

/// Счётчик отпущенных замыканий: живёт в захвате замыкания.
struct Sentinel;

impl Drop for Sentinel {
    fn drop(&mut self) {
        NATIVE.with(|c| c.set((c.get().0, c.get().1 + 1)));
    }
}

/// Нативная микрозадача `tag`: `ok` — запись в журнал, `throw` — `Err`, `panic` —
/// паника, `again` — запись и постановка `tag2` из микрозадачи, `ctx` — значение
/// `ctxName` глобального объекта контекста исполнения.
fn native(cx: &mut Scope<'_, '_>, tag: String, mode: String) {
    NATIVE.with(|c| c.set((c.get().0 + 1, c.get().1)));
    let sentinel = Sentinel;
    event_loop::queue_native_microtask(cx, move |cx| {
        let _keep = &sentinel;
        match mode.as_str() {
            "throw" => return Err(JsValue::string(cx, &format!("boom-{tag}"))),
            "panic" => panic!("паника {tag}"),
            "again" => native(cx, format!("{tag}2"), "ok".into()),
            "ctx" => {
                let s = glue::pin(cx);
                let g = s.get_current_context().global(s);
                let k = v8::String::new(s, "ctxName").unwrap();
                let v = g.get(s, k.into()).unwrap();
                note_str(v.to_rust_string_lossy(s));
                return Ok(());
            }
            _ => {}
        }
        note_str(tag);
        Ok(())
    });
}

fn queue_native<'s>(scope: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let tag = args.get(0).to_rust_string_lossy(scope);
    let mode = if args.get(1).is_undefined() { "ok".to_string() } else { args.get(1).to_rust_string_lossy(scope) };
    native(glue::cx(scope), tag, mode);
    Ok(None)
}

/// Тело микрозадачи `queue_microtask_fn`: данные — `[tag, mode]`; `ok` — запись
/// `tag` (аргументов нет), `throw` — `Err`, `value` —
/// исключение вызова страницы как `Err`, `panic` — паника, `again` — запись и
/// постановка `tag2` из микрозадачи, `ctx` — значение `ctxName` глобального объекта
/// контекста исполнения.
fn fn_task<'s>(cx: &mut Scope<'s, '_>, a: &untra_js::Args<'s>) -> Fallible<JsValue<'s>> {
    let d = a.data().as_object().expect("данные");
    let tag = d.get(cx, "0").map_err(|e| untra_js::Error::value(cx, e))?.to_string_lossy(cx);
    let mode = d.get(cx, "1").map_err(|e| untra_js::Error::value(cx, e))?.to_string_lossy(cx);
    assert!(a.is_empty());
    match mode.as_str() {
        "throw" => return Err(untra_js::Error::Range(format!("boom-{tag}"))),
        "value" => {
            let f = d.get(cx, "2").map_err(|e| untra_js::Error::value(cx, e))?;
            let f = f.as_function().expect("функция");
            let u = JsValue::undefined(cx);
            f.call(cx, u, &[]).map_err(|e| untra_js::Error::value(cx, e))?;
        }
        "panic" => panic!("паника {tag}"),
        "again" => queue_fn_in(cx, &format!("{tag}2"), "ok"),
        "ctx" => {
            let s = glue::pin(cx);
            let g = s.get_current_context().global(s);
            let k = v8::String::new(s, "ctxName").unwrap();
            let v = g.get(s, k.into()).unwrap();
            note_str(v.to_rust_string_lossy(s));
            return Ok(JsValue::undefined(cx));
        }
        _ => {}
    }
    note_str(tag);
    Ok(JsValue::undefined(cx))
}

fn queue_fn_in<'s>(cx: &mut Scope<'s, '_>, tag: &str, mode: &str) {
    let t = JsValue::string(cx, tag);
    let m = JsValue::string(cx, mode);
    let data = untra_js::JsObject::array(cx, &[t, m]);
    event_loop::queue_microtask_fn(cx, fn_task, data.into());
}

fn queue_fn<'s>(scope: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let tag = args.get(0).to_rust_string_lossy(scope);
    let mode = if args.get(1).is_undefined() { "ok".to_string() } else { args.get(1).to_rust_string_lossy(scope) };
    if mode == "value" {
        let cx = glue::cx(scope);
        let t = JsValue::string(cx, &tag);
        let m = JsValue::string(cx, &mode);
        let f = glue::js_value(args.get(2));
        let data = untra_js::JsObject::array(cx, &[t, m, f]);
        event_loop::queue_microtask_fn(cx, fn_task, data.into());
    } else {
        queue_fn_in(glue::cx(scope), &tag, &mode);
    }
    Ok(None)
}

/// Время часов цикла, мс.
fn now<'s>(scope: &mut PinScope<'s, '_>, _args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let t = event_loop::now(glue::cx(scope));
    Ok(Some(
        v8::Number::new(scope, t.as_secs_f64() * 1000.0).into(),
    ))
}

/// Заказ кадра.
fn request_frame<'s>(scope: &mut PinScope<'s, '_>, _args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    event_loop::request_frame(glue::cx(scope));
    Ok(None)
}

/// Перевод часов цикла на `ms` (долгая работа внутри задачи).
fn advance<'s>(scope: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let ms = args.get(0).int32_value(scope).unwrap_or(0).max(0) as u64;
    CLOCK.with(|c| c.borrow().as_ref().expect("часы").advance(Duration::from_millis(ms)));
    Ok(None)
}

/// Тело кадра: отметка кратна периоду и не позже `now`; журнал
/// `frame:<тик>@<now>`, затем `onFrame()` страницы, если есть.
fn frame_hook(cx: &mut Scope<'_, '_>, t: Duration) {
    let now = event_loop::now(cx);
    let p = FRAME_PERIOD.with(Cell::get);
    assert!(t <= now, "тик {t:?} позже now {now:?}");
    assert_eq!(t.as_nanos() % p.as_nanos(), 0, "тик {t:?} не кратен {p:?}");
    note_str(format!("frame:{}@{}", t.as_millis(), now.as_millis()));
    eval_in(glue::pin(cx), "typeof onFrame === 'function' && onFrame()");
}

/// Вызов функции-аргумента из нативного кода (стек JS не пуст).
fn call_native<'s>(scope: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let f = Local::<v8::Function>::try_from(args.get(0))
        .map_err(|_| untra_js::Error::Type("не функция".into()))?;
    let cx = glue::cx(scope);
    let undefined = glue::js_value(v8::undefined(glue::pin(cx)).into());
    let _ = glue::js_function(f).call(cx, undefined, &[]);
    Ok(None)
}

/// `ownPromise()` — промис агента (`JsPromise::new`).
fn own_promise<'s>(scope: &mut PinScope<'s, '_>, _args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let cx = glue::cx(scope);
    let p = untra_js::JsPromise::new(cx).expect("резолвер");
    let v = JsValue::from(p);
    Ok(Some(glue::value_local(v)))
}

/// Исполняет свой промис `p` значением `v` из нативного кода.
fn settle_own<'s>(cx: &mut Scope<'s, '_>, p: JsValue<'s>, v: JsValue<'s>) {
    p.as_own_promise(cx).expect("свой промис").resolve(cx, v).expect("исполнен");
}

/// `resolveOwn(p, v)` — исполнение своего промиса внутри колбэка из JS.
fn resolve_own<'s>(scope: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let (p, v) = (glue::js_value(args.get(0)), glue::js_value(args.get(1)));
    settle_own(glue::cx(scope), p, v);
    note_str("resolved".into());
    Ok(None)
}

/// Свойство `name` глобального объекта текущего контекста (без кода страницы).
fn global_value<'s>(cx: &mut Scope<'s, '_>, name: &str) -> JsValue<'s> {
    let s = glue::pin(cx);
    let g = s.get_current_context().global(s);
    let k = v8::String::new(s, name).unwrap();
    glue::js_value(g.get(s, k.into()).unwrap())
}

/// `postResolve(v)` — задача хоста: исполняет `globalThis.own` значением `v`, затем запись
/// `resolved` (реакции — не раньше конца задачи).
fn post_resolve<'s>(scope: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let v = args.get(0).to_rust_string_lossy(scope);
    event_loop::post_task(glue::cx(scope), TaskSource::Networking, move |cx| {
        let p = global_value(cx, "own");
        let v = JsValue::string(cx, &v);
        settle_own(cx, p, v);
        note_str("resolved".into());
        Ok(())
    });
    Ok(None)
}

/// `postNote(x)` — задача с записью `x`.
fn post_note<'s>(scope: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let x = args.get(0).to_rust_string_lossy(scope);
    event_loop::post_task(glue::cx(scope), TaskSource::Networking, move |_| {
        note_str(x);
        Ok(())
    });
    Ok(None)
}

/// Вложенный цикл из колбэка — паника, в JS исключение.
fn run_nested<'s>(scope: &mut PinScope<'s, '_>, _args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    event_loop::run_one(glue::cx(scope));
    Ok(None)
}

fn error_hook(_cx: &mut Scope<'_, '_>, u: &Uncaught<'_>) {
    let m = if u.interrupted {
        assert!(u.message.starts_with("terminated by the watchdog"), "{}", u.message);
        assert!(u.exception.is_undefined());
        "INTERRUPTED".to_string()
    } else {
        u.message.clone()
    };
    ERRORS.with(|e| e.borrow_mut().push(m));
}

fn rejection_hook<'s>(cx: &mut Scope<'s, '_>, r: &Rejection<'s>) {
    let kind = match r.kind {
        RejectionKind::Unhandled => "unhandled",
        RejectionKind::Handled => "handled",
    };
    let reason = r.reason.to_string_lossy(cx);
    REJECTIONS.with(|e| e.borrow_mut().push(format!("{kind}:{reason}")));
}

struct Env {
    ctx: GlobalRef<v8::Context>,
    clock: VirtualClock,
    rt: Runtime,
}

fn install<'s>(s: &mut PinScope<'s, '_>, name: &str, f: Local<'s, v8::Function>) {
    let k = v8::String::new(s, name).unwrap();
    let g = s.get_current_context().global(s);
    g.set(s, k.into(), f.into());
}

fn env() -> Env {
    let stress = STRESS.with(Cell::get);
    untra_js::init(untra_js::InitOptions { stress_gc: stress });
    if stress {
        testing::set_gc_stress(1);
    }
    env_inner()
}

fn env_inner() -> Env {
    ERRORS.with(|e| e.borrow_mut().clear());
    REJECTIONS.with(|e| e.borrow_mut().clear());
    NOTES.with(|n| n.borrow_mut().clear());
    NATIVE.with(|c| c.set((0, 0)));
    let mut rt = Runtime::new();
    let clock = VirtualClock::new();
    CLOCK.with(|c| *c.borrow_mut() = Some(clock.clone()));
    let c = clock.clone();
    let ctx = rt.scope(|rs| {
        event_loop::set_clock(rs, c);
        event_loop::set_error_hook(rs, error_hook);
        event_loop::set_rejection_hook(rs, rejection_hook);
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        let fs: [(&str, Local<v8::Function>); 17] = [
            ("ownPromise", glue::function(s, own_promise, 0).unwrap()),
            ("resolveOwn", glue::function(s, resolve_own, 2).unwrap()),
            ("postResolve", glue::function(s, post_resolve, 1).unwrap()),
            ("postNote", glue::function(s, post_note, 1).unwrap()),
            ("note", glue::function(s, note, 1).unwrap()),
            ("queueFn", glue::function(s, queue_fn, 2).unwrap()),
            ("queueNative", glue::function(s, queue_native, 1).unwrap()),
            ("setTimeout", glue::function(s, set_timeout, 2).unwrap()),
            ("setInterval", glue::function(s, set_interval, 2).unwrap()),
            ("setTimeoutB", glue::function(s, set_timeout_b, 2).unwrap()),
            ("clearTimeout", glue::function(s, clear_timer, 1).unwrap()),
            (
                "queueMicrotask",
                glue::function(s, queue_microtask, 1).unwrap(),
            ),
            ("now", glue::function(s, now, 0).unwrap()),
            ("callNative", glue::function(s, call_native, 1).unwrap()),
            ("runNested", glue::function(s, run_nested, 0).unwrap()),
            ("requestFrame", glue::function(s, request_frame, 0).unwrap()),
            ("advance", glue::function(s, advance, 1).unwrap()),
        ];
        for (n, f) in fs {
            install(s, n, f);
        }
        let t = Gc::new(glue::cx(s), Timers::new());
        TIMERS.with(|r| *r.borrow_mut() = Some(Root::new(t)));
        let t = Gc::new(glue::cx(s), Timers::new());
        TIMERS_B.with(|r| *r.borrow_mut() = Some(Root::new(t)));
        GlobalRef::new(s, ctx)
    });
    Env { ctx, clock, rt }
}

impl Drop for Env {
    fn drop(&mut self) {
        TIMERS.with(|r| r.borrow_mut().take());
        TIMERS_B.with(|r| r.borrow_mut().take());
        CLOCK.with(|c| c.borrow_mut().take());
    }
}

impl Env {
    fn with<R>(&mut self, f: impl for<'s, 'i> FnOnce(&mut PinScope<'s, 'i>) -> R) -> R {
        let ctx = &self.ctx;
        self.rt.scope(|rs| {
            let hs = glue::runtime_pin(rs);
            let c = ctx.get(hs);
            let s = &mut v8::ContextScope::new(hs, c);
            f(s)
        })
    }

    /// Скрипт и контрольная точка после него (как у страницы).
    fn eval(&mut self, src: &str) -> String {
        self.with(|s| {
            let r = eval_in(s, src);
            glue::microtask_checkpoint(s);
            r
        })
    }

    fn run(&mut self, limits: RunLimits) -> RunOutcome {
        self.rt.scope(|rs| event_loop::run_until_idle(rs, limits))
    }

    fn run_one(&mut self) -> bool {
        self.rt.scope(event_loop::run_one)
    }

    fn pending(&mut self) -> bool {
        self.rt.scope(event_loop::has_pending)
    }

    /// Тело кадра в главном контексте и период кадров (мс; `None` — кадров нет).
    fn frames(&mut self, period_ms: Option<u64>) {
        let p = period_ms.map(Duration::from_millis);
        if let Some(p) = p {
            FRAME_PERIOD.with(|c| c.set(p));
        }
        self.with(|s| {
            let ctx = s.get_current_context();
            glue::set_frame_hook(s, ctx, frame_hook);
            glue::set_frame_period(s, p);
        });
    }
}

fn eval_in(s: &mut PinScope<'_, '_>, src: &str) -> String {
    v8::tc_scope!(let tc, s);
    let code = v8::String::new(tc, src).unwrap();
    match v8::Script::compile(tc, code, None).and_then(|x| x.run(tc)) {
        Some(v) => v.to_rust_string_lossy(tc),
        None => format!("throw:{}", tc.exception().unwrap().to_rust_string_lossy(tc)),
    }
}

fn errors() -> Vec<String> {
    ERRORS.with(|e| e.borrow().clone())
}

fn rejections() -> Vec<String> {
    REJECTIONS.with(|e| e.borrow().clone())
}

/// stderr теста `name` этого же бинарника в отдельном процессе: подробности
/// внутренних ошибок и паник, которых страница не видит.
pub fn child_stderr(name: &str) -> String {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{err}");
    err
}

pub fn microtasks_and_tasks_classic_order() {
    let mut e = env();
    let r = e.eval(
        "var log = [];
         setTimeout(() => {
           log.push('t1');
           Promise.resolve().then(() => log.push('p3'));
           setTimeout(() => log.push('t3'), 0);
         }, 0);
         setTimeout(() => log.push('t2'), 0);
         Promise.resolve().then(() => {
           log.push('p1');
           Promise.resolve().then(() => log.push('p2'));
         });
         queueMicrotask(() => log.push('q'));
         log.push('sync');
         log.join()",
    );
    assert_eq!(r, "sync");
    assert_eq!(e.eval("log.join()"), "sync,p1,q,p2");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.join()"), "sync,p1,q,p2,t1,p3,t2,t3");
}

pub fn checkpoint_not_in_nested_call_but_after_outermost() {
    let mut e = env();
    let r = e.eval(
        "var log = [];
         function inner() { Promise.resolve().then(() => log.push('micro')); }
         callNative(inner);
         log.push('after');
         log.join()",
    );
    assert_eq!(r, "after");
    assert_eq!(e.eval("log.join()"), "after,micro");
    // Вызов из нативного кода при пустом стеке JS: микрозадачи — до возврата.
    let r = e.with(|s| {
        let k = v8::String::new(s, "inner").unwrap();
        let g = s.get_current_context().global(s);
        let f = g.get(s, k.into()).unwrap();
        let f = Local::<v8::Function>::try_from(f).unwrap();
        let cx = glue::cx(s);
        let undefined = glue::js_value(v8::undefined(glue::pin(cx)).into());
        glue::js_function(f).call(cx, undefined, &[]).unwrap();
        eval_in(glue::pin(cx), "log.join()")
    });
    assert_eq!(r, "after,micro,micro");
}

pub fn timers_same_time_fire_in_order_of_setting() {
    let mut e = env();
    e.eval(
        "var log = [];
         var ids = [setTimeout(() => log.push('a'), 10), setTimeout(() => log.push('b'), 5),
                    setInterval(() => { log.push('c'); clearTimeout(ids[2]); }, 10),
                    setTimeout(() => log.push('d'), 5)];",
    );
    assert_eq!(e.eval("ids.join()"), "1,2,3,4");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.join()"), "b,d,a,c");
    assert_eq!(e.eval("now()"), "10");
}

/// Chrome `dom_timer.cc`: зажим 4 мс при уровне > 6 (`dom_timer_test.cc`
/// `setTimeout_ClampsAfter6Nestings`), у интервала — с уровня 7.
pub fn nested_timers_clamped_to_4ms_above_level_6() {
    let mut e = env();
    e.eval(
        "var times = [], n = 0;
         function f() { times.push(now()); if (++n < 8) setTimeout(f, 0); }
         setTimeout(f, 0);",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("times.join()"), "0,0,0,0,0,0,4,8");
    // Интервал 0: повторы тоже растят уровень.
    e.eval(
        "var it = [], k = 0;
         var iv = setInterval(() => { it.push(now()); if (++k == 8) clearTimeout(iv); }, 0);",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("it.join()"), "8,8,8,8,8,8,12,16");
}

/// Колбэк интервала видит уровень повтора до увеличения (Chrome `DOMTimer::Fired`:
/// `SetTimerNestingLevel(nesting_level_)`, затем рост уровня повтора):
/// `setTimeout(g, 0)` из k-го срабатывания получает уровень k + 1 и зажим 4 мс
/// только с шестого срабатывания.
pub fn interval_callback_sees_level_before_increment() {
    let mut e = env();
    e.eval(
        "var d = [], k = 0;
         var iv = setInterval(() => {
             const t = now();
             setTimeout(() => d.push(now() - t), 0);
             if (++k == 7) clearTimeout(iv);
         }, 10);",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("d.join()"), "0,0,0,0,0,4,4");
}

/// Номер, срабатывание и отмена таймера — не обход всех таймеров:
/// `n` таймеров с нулевым сроком, `n` отменённых длинных и отмена каждого
/// третьего из первых — порядок и номера прежние, отменённые срока не держат
/// (часы стоят). Цена — по счёту, не по времени: записей кучи сроков, пройденных
/// обходами и снятием мёртвых (`testing::timer_heap_steps`), не больше `4n`
/// (квадратичный обход дал бы порядка `n²`).
pub fn many_timers_and_cancels_stay_cheap() {
    let n = if STRESS.with(Cell::get) { 300 } else { 20_000 };
    let before = testing::timer_heap_steps();
    timers_and_cancels(n);
    let steps = testing::timer_heap_steps() - before;
    assert!(steps <= 4 * n, "n = {n}, шагов {steps}");
}

/// Один прогон [`many_timers_and_cancels_stay_cheap`] на `n` таймерах.
fn timers_and_cancels(n: usize) {
    let mut e = env();
    e.eval(&format!(
        "var fired = [], ids = [], bad = 0;
         for (let i = 0; i < {n}; i++) ids.push(setTimeout(() => fired.push(i), 0));
         for (let i = 0; i < {n}; i++) {{
             const id = setTimeout(() => bad++, 1e6);
             if (id != {n} + i + 1) bad++;
             clearTimeout(id);
         }}
         for (let i = 0; i < {n}; i += 3) clearTimeout(ids[i]);
         if (ids.some((id, i) => id != i + 1)) bad++;
         var last = setTimeout(() => fired.push('last'), 0);"
    ));
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("bad + ':' + last + ':' + now()"), format!("0:{}:0", 2 * n + 1));
    let want: Vec<String> = (0..n).filter(|i| i % 3 != 0).map(|i| i.to_string()).chain(["last".into()]).collect();
    assert_eq!(e.eval("fired.join()"), want.join(","));
    assert!(!e.pending());
}

/// Уровень вложенности свой у каждого `Timers` (окна): цепочка, чередующая
/// таймеры двух окон, зажима не получает; цепочка внутри окна — получает.
pub fn timer_nesting_is_per_timers() {
    let mut e = env();
    e.eval(
        "var times = [], n = 0;
         function a() { times.push(now()); if (++n < 40) setTimeoutB(b, 0); }
         function b() { times.push(now()); if (++n < 40) setTimeout(a, 0); }
         setTimeout(a, 0);",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("times.length + ':' + times[39]"), "40:0");
    e.eval(
        "var t2 = [], m = 0;
         function c() { t2.push(now()); if (++m < 8) setTimeoutB(c, 0); }
         setTimeoutB(c, 0);",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("t2.join()"), "0,0,0,0,0,0,4,8");
}

pub fn clear_inside_callback_and_interval_cancels_itself() {
    let mut e = env();
    e.eval(
        "var log = [];
         setTimeout(() => { log.push('a'); clearTimeout(b); }, 5);
         var b = setTimeout(() => log.push('b'), 5);
         var k = 0;
         var iv = setInterval((x, y) => { log.push(x + y + now()); if (++k == 3) clearTimeout(iv); }, 10, 'i', ':');
         clearTimeout(12345); clearTimeout(0); clearTimeout(-1);",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.join()"), "a,i:10,i:20,i:30");
    assert!(!e.pending());
}

pub fn virtual_clock_drives_timers_without_waiting() {
    let mut e = env();
    e.eval("var fired = false; setTimeout(() => fired = true, 10000);");
    assert!(!e.run_one());
    e.clock.advance(Duration::from_millis(9999));
    assert!(!e.run_one());
    e.clock.advance(Duration::from_millis(1));
    assert!(e.run_one());
    assert_eq!(e.eval("fired"), "true");
    let t = Instant::now();
    e.eval("setTimeout(() => fired = 'late', 3600000);");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert!(t.elapsed() < Duration::from_secs(5));
    assert_eq!(e.eval("fired + ' ' + now()"), "late 3610000");
}

pub fn run_until_idle_limits() {
    let mut e = env();
    e.eval("var n = 0; setInterval(() => n++, 1);");
    let lim = RunLimits {
        max_tasks: 5,
        ..RunLimits::default()
    };
    assert_eq!(e.run(lim), RunOutcome::TaskLimit);
    assert_eq!(e.eval("n"), "5");
    let lim = RunLimits {
        max_time: Duration::from_millis(50),
        ..RunLimits::default()
    };
    let t0 = e.eval("now()");
    assert_eq!(e.run(lim), RunOutcome::TimeLimit);
    let t1: f64 = e.eval("now()").parse().unwrap();
    let t0: f64 = t0.parse().unwrap();
    assert_eq!(t1 - t0, 50.0);
    // Пустой цикл — простой сразу.
    drop(e);
    let mut e = env();
    assert_eq!(e.run(lim), RunOutcome::Idle);
    assert_eq!(e.eval("now()"), "0");
}

/// Условие остановки проверяется между задачами: `None`, следующая задача не исполнена; без условия и с
/// ложным условием поведение прежнее (в том числе предел задач и простой).
pub fn run_until_idle_or_stops_between_tasks() {
    let mut e = env();
    e.eval("var n = 0; setInterval(() => n++, 1);");
    let lim = RunLimits { max_tasks: 1000, ..RunLimits::default() };
    let r = e.rt.scope(|rs| event_loop::run_until_idle_or(rs, lim, &|| false));
    assert_eq!(r, Some(RunOutcome::TaskLimit));
    assert_eq!(e.eval("n"), "1000");
    let r = e.rt.scope(|rs| event_loop::run_until_idle_or(rs, lim, &|| true));
    assert_eq!(r, None);
    assert_eq!(e.eval("n"), "1000");
    // Условие, ставшее истинным на третьей проверке (все задачи готовы сразу): исполнены ровно две.
    drop(e); // на потоке живёт один `Runtime`
    let mut e = env();
    e.eval("var n = 0; for (let i = 0; i < 5; i++) setTimeout(() => n++, 0);");
    let checks = std::cell::Cell::new(0);
    let r = e.rt.scope(|rs| {
        event_loop::run_until_idle_or(rs, lim, &|| {
            checks.set(checks.get() + 1);
            checks.get() >= 3
        })
    });
    assert_eq!(r, None);
    assert_eq!(e.eval("n"), "2");
}

pub fn exception_in_task_reported_and_loop_continues() {
    let mut e = env();
    e.eval(
        "var log = [];
         setTimeout(() => { throw new Error('boom'); }, 0);
         setTimeout(() => log.push('next'), 0);
         queueMicrotask(() => { throw new TypeError('micro'); });
         queueMicrotask(() => log.push('after-micro'));",
    );
    assert_eq!(errors(), ["Uncaught TypeError: micro"]);
    e.with(|s| {
        let cx = glue::cx(s);
        event_loop::post_task(cx, TaskSource::Networking, |cx| {
            let v = glue::js_value(v8::Integer::new(glue::pin(cx), 7).into());
            Err(v)
        });
        event_loop::post_task(cx, TaskSource::DomManipulation, |_cx| {
            panic!("сломано");
        });
    });
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.join()"), "after-micro,next");
    assert_eq!(
        errors(),
        [
            "Uncaught TypeError: micro",
            // Таймер без задержки встаёт в очередь при постановке — раньше
            // задач, поставленных после него.
            "Uncaught Error: boom",
            "Uncaught 7",
            "Uncaught Error: Internal error.",
        ]
    );
}

pub fn tasks_fifo_across_sources_idle_last() {
    let mut e = env();
    e.eval("var log = [];");
    e.with(|s| {
        let cx = glue::cx(s);
        let push = |cx: &mut Scope<'_, '_>, src: TaskSource, name: &'static str| {
            event_loop::post_task(cx, src, move |cx| {
                let code = format!("log.push('{name}')");
                eval_in(glue::pin(cx), &code);
                Ok(())
            });
        };
        push(cx, TaskSource::Idle, "idle");
        push(cx, TaskSource::Networking, "net1");
        push(cx, TaskSource::UserInteraction, "input");
        push(cx, TaskSource::Networking, "net2");
        push(cx, TaskSource::DomManipulation, "dom");
    });
    e.eval("setTimeout(() => log.push('timer'), 0)");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.join()"), "net1,input,net2,dom,timer,idle");
}

/// Наблюдатель видит каждую задачу и таймер парой `will`/`did`; снятый — ничего. Служебные задачи
/// V8 приходят из платформы когда угодно и обёрнуты своими парами, поэтому пары задач страницы
/// находятся по отметкам самих задач в том же журнале.
pub fn task_observer_wraps_each_task() {
    struct Log(std::rc::Rc<RefCell<Vec<Duration>>>);
    impl event_loop::TaskObserver for Log {
        fn will_process(&self, _: Instant) {
            note_str("will".into());
        }
        fn did_process(&self, start: Instant, end: Instant) {
            note_str("did".into());
            self.0.borrow_mut().push(end - start);
        }
    }
    let take_notes = || NOTES.with(|n| std::mem::take(&mut *n.borrow_mut()));
    let mut e = env();
    let spent = std::rc::Rc::new(RefCell::new(Vec::new()));
    let observer: std::rc::Rc<dyn event_loop::TaskObserver> = std::rc::Rc::new(Log(spent.clone()));
    e.with(|s| {
        let cx = glue::cx(s);
        event_loop::set_task_observer(cx, Some(observer));
        event_loop::post_task(cx, TaskSource::Networking, |_| {
            std::thread::sleep(Duration::from_millis(20));
            note_str("task".into());
            Ok(())
        });
    });
    e.eval("setTimeout(() => note('timer'), 0)");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    let log = take_notes();
    let spent = spent.take();
    let mut pairs = Vec::new();
    let mut rest = log.iter().map(String::as_str);
    while let Some(first) = rest.next() {
        assert_eq!(first, "will", "{log:?}");
        let inside: Vec<&str> = rest.by_ref().take_while(|x| *x != "did").collect();
        assert!(!inside.contains(&"will"), "{log:?}");
        pairs.push(inside);
    }
    assert_eq!(log.iter().filter(|x| *x == "did").count(), pairs.len(), "{log:?}");
    assert_eq!(spent.len(), pairs.len(), "{log:?}");
    let own: Vec<_> = pairs.iter().zip(&spent).filter(|(inside, _)| !inside.is_empty()).collect();
    assert_eq!(own.len(), 2, "{log:?}");
    assert_eq!((own[0].0.as_slice(), own[1].0.as_slice()), (&["task"][..], &["timer"][..]), "{log:?}");
    assert!(*own[0].1 >= Duration::from_millis(20), "{log:?} {spent:?}");
    e.with(|s| event_loop::set_task_observer(glue::cx(s), None));
    e.eval("postNote('after')");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(take_notes(), ["after"]);
}

pub fn nested_run_is_rejected() {
    let mut e = env();
    let r = e.eval("try { runNested(); 'no' } catch (x) { String(x) }");
    assert_eq!(r, "Error: Internal error.");
    e.with(|s| {
        event_loop::post_task(glue::cx(s), TaskSource::Networking, |cx| {
            event_loop::run_one(cx);
            Ok(())
        });
    });
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(errors(), ["Uncaught Error: Internal error."]);
}

/// Причина обоих отказов [`nested_run_is_rejected`] (колбэк и задача) — в stderr.
pub fn nested_run_reason_goes_to_stderr() {
    // Стресс — отдельный бинарник, где набор лежит в корне.
    let stress = STRESS.with(Cell::get);
    let err = child_stderr(if stress { "nested_run_is_rejected" } else { "event_loop::nested_run_is_rejected" });
    assert_eq!(err.matches("untra internal error: untra-js: вложенный цикл событий").count(), 2, "{err}");
}

pub fn long_microtask_chain_runs_before_next_task() {
    let mut e = env();
    e.eval(
        "var c = 0, seen = -1;
         function m() { if (++c < 100000) queueMicrotask(m); }
         setTimeout(() => queueMicrotask(m), 0);
         setTimeout(() => seen = c, 0);",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("seen"), "100000");
}

pub fn unhandled_rejections_notified_as_tasks() {
    let mut e = env();
    e.eval(
        "var late = Promise.reject(new Error('late'));
         var handled = Promise.reject(2); handled.catch(() => {});
         Promise.resolve().then(() => { throw 3; });",
    );
    assert!(
        rejections().is_empty(),
        "уведомление — задачей, не в контрольной точке"
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(rejections(), ["unhandled:Error: late", "unhandled:3"]);
    e.eval("late.catch(() => {});");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(
        rejections(),
        [
            "unhandled:Error: late",
            "unhandled:3",
            "handled:Error: late"
        ]
    );
    // Обработчик добавлен до задачи уведомления — уведомления нет.
    e.eval("var p = Promise.reject(4); setTimeout(() => {}, 0);");
    e.eval("p.catch(() => {});");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(rejections().len(), 3);
}

// ---------- сборка мусора ----------

#[derive(Trace)]
struct TimerWin {
    wrapper: WrapperSlot,
    timers: Member<Timers>,
}

impl Wrappable for TimerWin {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TimerWin"
    }
}

/// Окно с таймерами; таймер держит замыкание, которое держит обёртку окна:
/// цикл «окно ↔ замыкание таймера». Ссылок извне нет.
fn window_with_timer(s: &mut PinScope<'_, '_>, ms: i32) -> i32 {
    if glue::interface_template(s, "TimerWin").is_none() {
        let t = glue::function_template(s, noop, 0, None);
        glue::register_interface(s, "TimerWin", t);
    }
    nested(glue::cx(s), |cx| {
        let w = Gc::new(
            cx,
            TimerWin {
                wrapper: WrapperSlot::new(),
                timers: Member::empty(),
            },
        );
        let t = Gc::new(cx, Timers::new());
        w.timers.set(cx, Some(t));
        let obj = untra_js::to_js(cx, w);
        let mk = eval_fn(glue::pin(cx), "(w) => () => w.x");
        let undefined = glue::js_value(v8::undefined(glue::pin(cx)).into());
        let cb = mk
            .call(cx, undefined, &[obj.into()])
            .unwrap()
            .as_function()
            .unwrap();
        event_loop::set_timer(cx, t, cb, &[], ms, false)
    })
}

fn eval_fn<'s>(s: &mut PinScope<'s, '_>, src: &str) -> untra_js::JsFunction<'s> {
    let code = v8::String::new(s, src).unwrap();
    let v = v8::Script::compile(s, code, None).unwrap().run(s).unwrap();
    glue::js_function(v.try_into().unwrap())
}

fn noop<'s>(_: &mut PinScope<'s, '_>, _: FunctionCallbackArguments<'s>) -> Ret<'s> {
    Ok(None)
}

fn live_wins() -> usize {
    testing::live_of("TimerWin").0
}

/// Оба сценария в одном тесте: `live_of("TimerWin")` — на процесс.
pub fn timers_and_gc() {
    window_timer_cycle_is_collected();
    cleared_and_fired_timers_release_callback();
}

fn window_timer_cycle_is_collected() {
    let mut e = env();
    let id = e.with(|s| window_with_timer(s, 1000));
    assert_eq!(id, 1);
    assert_eq!(live_wins(), 1);
    e.rt.scope(testing::collect_garbage_precise);
    assert_eq!(live_wins(), 0, "окно с живым таймером собрано вместе с ним");
    assert!(!e.pending(), "запись цикла о таймере собранного окна снята");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
}

/// `Timers` живо (корень), окно — только за колбэком таймера: отмена
/// отпускает колбэк, срабатывание одноразового — тоже.
fn cleared_and_fired_timers_release_callback() {
    let mut e = env();
    for clear in [true, false] {
        e.with(|s| {
            nested(glue::cx(s), |cx| {
                let w = Gc::new(
                    cx,
                    TimerWin {
                        wrapper: WrapperSlot::new(),
                        timers: Member::empty(),
                    },
                );
                if glue::interface_template(glue::pin(cx), "TimerWin").is_none() {
                    let t = glue::function_template(glue::pin(cx), noop, 0, None);
                    glue::register_interface(glue::pin(cx), "TimerWin", t);
                }
                let obj = untra_js::to_js(cx, w);
                let mk = eval_fn(glue::pin(cx), "(w) => () => w.x");
                let undefined = glue::js_value(v8::undefined(glue::pin(cx)).into());
                let cb = mk
                    .call(cx, undefined, &[obj.into()])
                    .unwrap()
                    .as_function()
                    .unwrap();
                let t = timers(cx);
                event_loop::set_timer(cx, t, cb, &[], 5, false);
            });
        });
        e.rt.scope(testing::collect_garbage_precise);
        assert_eq!(live_wins(), 1, "живой таймер держит колбэк");
        if clear {
            e.eval("clearTimeout(1)");
        } else {
            assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
        }
        e.rt.scope(testing::collect_garbage_precise);
        assert_eq!(live_wins(), 0, "clear={clear}");
    }
}

/// Аргументы и колбэки живых таймеров переживают сборки.
pub fn timer_args_survive_gc() {
    let mut e = env();
    e.eval(
        "var sum = 0;
         for (let i = 1; i <= 50; i++)
           setTimeout((o, a) => { sum += o.v + a[0]; }, i % 7, {v: i}, [i * 2]);
         var k = 0;
         var iv = setInterval((o) => { sum += o.w; if (++k == 5) clearTimeout(iv); }, 3, {w: 1000});",
    );
    for _ in 0..20 {
        e.rt.scope(testing::collect_garbage);
        e.clock.advance(Duration::from_millis(1));
        while e.run_one() {}
    }
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("sum"), (5000 + 3 * 1275).to_string());
}

// ---------- строковые таймеры ----------

pub fn string_timers_run_as_global_scripts() {
    let mut e = env();
    let r = e.eval(
        "var log = [];
         var ids = [setTimeout(() => log.push('f'), 0),
                    setTimeout('log.push(\"s\"); var declared = 1; self = this', 0),
                    (function () { var local = 5;
                       return setTimeout('log.push(typeof local)', 0); })(),
                    setTimeout('log.push(', 0),
                    setTimeout('cancelled = true', 0)];
         clearTimeout(ids[4]);
         var k = 0;
         ids.push(setInterval('if (++k == 3) clearTimeout(ids[5]); log.push(\"i\" + k)', 1));
         ids.join()",
    );
    assert_eq!(r, "1,2,3,4,5,6", "номера общие с функциями, подряд");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.join()"), "f,s,undefined,i1,i2,i3");
    assert_eq!(
        e.eval("typeof declared + ' ' + (self === globalThis) + ' ' + typeof cancelled"),
        "number true undefined",
        "глобальная область, this — глобальный объект, отменённый не исполнен"
    );
    let errs = errors();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].starts_with("Uncaught SyntaxError"), "{errs:?}");
    // Микрозадачи строкового обработчика — до следующей задачи.
    e.eval("setTimeout('Promise.resolve().then(() => log.push(\"m\"))', 0); setTimeout(() => log.push('t'), 0)");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.slice(-2).join()"), "m,t");
}

// ---------- часы ----------

/// Часы, которые не идут и не ждут.
struct LazyClock;

impl event_loop::Clock for LazyClock {
    fn now(&self) -> Duration {
        Duration::ZERO
    }
    fn wait_until(&self, _t: Duration) {}
}

pub fn lazy_clock_gives_time_limit() {
    let mut e = env();
    e.rt.scope(|rs| event_loop::set_clock(rs, LazyClock));
    e.eval("var fired = false; setTimeout(() => fired = true, 10);");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::TimeLimit);
    assert_eq!(e.eval("fired"), "false");
    assert!(e.pending());
}

// ---------- сторож ----------

const WATCHDOG: Duration = Duration::from_millis(300);

fn watchdog(e: &mut Env, t: Option<Duration>) {
    e.rt.scope(|rs| event_loop::set_watchdog(rs, t));
    leash(e);
}

/// Снимает JS теста, который сторож не снял за две минуты: иначе неисправный сторож вешал бы
/// прогон. Тест после этого падает на своих проверках.
fn leash(e: &mut Env) {
    let isolate = e.with(|s| s.thread_safe_handle());
    let (stop, stopped) = mpsc::channel();
    LEASH.with(|l| *l.borrow_mut() = Some(stop));
    std::thread::spawn(move || {
        let (limit, repeat) = (Duration::from_secs(120), Duration::from_millis(5));
        let mut wait = limit;
        while stopped.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Timeout) {
            if wait == limit {
                eprintln!("сторож не снял JS теста за {limit:?}");
                wait = repeat;
            }
            isolate.terminate_execution();
        }
    });
}

/// Занимает поток без JS, пока сторож не прервёт вход.
fn burn_until_interrupted() {
    let t = Instant::now();
    while !testing::watchdog_fired() {
        assert!(t.elapsed() < Duration::from_secs(60), "сторож не сработал");
        std::hint::spin_loop();
    }
}

pub fn watchdog_interrupts_task_timer_and_microtasks() {
    let mut e = env();
    watchdog(&mut e, Some(WATCHDOG));
    e.eval(
        "var log = [];
         setTimeout(function () { Promise.resolve().then(() => log.push('lost')); while (true) {} }, 0);
         setTimeout(() => log.push('a'), 0);
         setTimeout(() => queueMicrotask(function () { while (true) {} }), 0);
         setTimeout(() => log.push('b'), 0);
         setTimeout(() => { function m() { queueMicrotask(m); } m(); }, 0);
         setTimeout(() => log.push('c'), 0);
         setTimeout(() => { function p() { return Promise.resolve().then(p); } p(); }, 0);
         var n = 0;
         var iv = setInterval(() => { if (++n == 2) { clearTimeout(iv); while (true) {} } }, 1);
         setTimeout(() => log.push('d'), 50);",
    );
    e.with(|s| {
        event_loop::post_task(glue::cx(s), TaskSource::Networking, |cx| {
            eval_in(glue::pin(cx), "while (true) {}");
            // Повтор прерывания: второй бесконечный скрипт той же задачи
            // (клей мимо ядра) прерывается тоже.
            eval_in(glue::pin(cx), "while (true) {}");
            Ok(())
        });
    });
    let t = Instant::now();
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert!(t.elapsed() < Duration::from_secs(30));
    assert_eq!(
        e.eval("log.join()"),
        "a,b,c,d",
        "микрозадачи прерванной задачи отброшены"
    );
    assert_eq!(errors(), vec!["INTERRUPTED"; 6]);
    // Цикл работает дальше, без срока — тоже.
    watchdog(&mut e, None);
    e.eval("setTimeout(() => log.push('e'), 0)");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.join()"), "a,b,c,d,e");
}

pub fn watchdog_interrupts_nested_call_from_native() {
    let mut e = env();
    watchdog(&mut e, Some(WATCHDOG));
    e.eval(
        "var log = [], caught = 0;
         setTimeout(() => {
           while (true) {
             try { callNative(() => { while (true) {} }); } catch (x) { caught++; }
             log.push('swallowed');
           }
         }, 0);
         setTimeout(() => log.push('next:' + caught), 0);",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(
        e.eval("log.join()"),
        "next:0",
        "прерывание не перехватывается JS"
    );
    assert_eq!(errors(), ["INTERRUPTED"]);
}

pub fn watchdog_after_deadline_outside_js_leaves_isolate_usable() {
    let mut e = env();
    watchdog(&mut e, Some(Duration::from_millis(20)));
    e.eval("var log = [];");
    e.with(|s| {
        event_loop::post_task(glue::cx(s), TaskSource::Networking, |_cx| {
            // Срок истёк в нативном коде, JS не исполнялся.
            burn_until_interrupted();
            Ok(())
        });
    });
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(errors(), ["INTERRUPTED"]);
    // Срок с запасом на стресс GC: короткие задачи не прерываются.
    watchdog(&mut e, Some(Duration::from_secs(5)));
    e.eval("setTimeout(() => log.push('js'), 0)");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(
        e.eval("log.join()"),
        "js",
        "прерывание не перешло на следующую задачу"
    );
    // Много коротких задач под сторожем: ни одна не прервана.
    e.eval("for (var i = 0; i < 2000; i++) setTimeout(() => log.push(1), 0);");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.length"), "2001");
    assert_eq!(errors(), ["INTERRUPTED"]);
}

/// Поток простоял внутри задачи дольше срока: колбэк и продолжение `await` идут до конца.
/// Бесконечный цикл после простоя прерывается.
pub fn watchdog_ignores_time_off_the_processor() {
    fn sleep<'s>(_s: &mut PinScope<'s, '_>, _args: FunctionCallbackArguments<'s>) -> Ret<'s> {
        std::thread::sleep(WATCHDOG * 3);
        Ok(None)
    }
    let mut e = env();
    watchdog(&mut e, Some(WATCHDOG));
    e.with(|s| {
        let f = glue::function(s, sleep, 0).unwrap();
        install(s, "sleepNative", f);
    });
    e.eval(
        "var log = [];
         setTimeout(async () => { sleepNative(); log.push('callback'); await 0; log.push('awaited'); }, 0);
         setTimeout(async () => { await 0; sleepNative(); log.push('microtask'); await 0; log.push('next'); }, 0);
         setTimeout(() => { sleepNative(); while (true) {} }, 0);
         setTimeout(() => log.push('end'), 0);",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.join()"), "callback,awaited,microtask,next,end");
    assert_eq!(errors(), ["INTERRUPTED"]);
}

pub fn watchdog_glue_entry_and_runtime_drop() {
    let mut e = env();
    watchdog(&mut e, Some(WATCHDOG));
    let (r, fired) = e.with(|s| {
        let (r, fired) = glue::watched(s, |s| {
            let r = eval_in(
                s,
                "var log = []; Promise.resolve().then(() => log.push('lost')); while (true) {}",
            );
            glue::microtask_checkpoint(s);
            r
        });
        (r, fired)
    });
    assert!(fired, "{r}");
    let (r, fired) = e.with(|s| glue::watched(s, |s| eval_in(s, "log.push('ok'); log.join()")));
    assert!(!fired);
    assert_eq!(r, "ok");
    assert!(errors().is_empty(), "о прерывании входа клея сообщает клей");
    // `Runtime` уничтожается со взведённым сторожем и задачами в очереди.
    e.eval("setTimeout(function () { while (true) {} }, 0)");
    drop(e);
    let mut e = env();
    watchdog(&mut e, Some(WATCHDOG));
    e.eval("var log = []; setTimeout(() => log.push('fresh'), 0)");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.join()"), "fresh");
    assert!(errors().is_empty());
}

/// Вложенный `watched` о прерывании не сообщает: срок и исход — у внешнего.
pub fn watchdog_nested_entry_belongs_to_outer() {
    let mut e = env();
    watchdog(&mut e, Some(WATCHDOG));
    let (inner, outer) = e.with(|s| {
        glue::watched(s, |s| glue::watched(s, |s| eval_in(s, "while (true) {}")).1)
    });
    assert_eq!((inner, outer), (false, true));
    let (r, fired) = e.with(|s| glue::watched(s, |s| eval_in(s, "6 * 7")));
    assert_eq!((r.as_str(), fired), ("42", false));
}

/// Паника внутри `watched` после срока: прерывание снято, сторож работает дальше.
pub fn watchdog_survives_panic_inside_watched() {
    let mut e = env();
    watchdog(&mut e, Some(Duration::from_millis(20)));
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        e.with(|s| {
            glue::watched(s, |_| {
                burn_until_interrupted();
                panic!("паника клея");
            })
        })
    }));
    assert!(r.is_err());
    assert_eq!(e.eval("6 * 7"), "42");
    watchdog(&mut e, Some(WATCHDOG));
    assert!(e.with(|s| glue::watched(s, |s| eval_in(s, "while (true) {}"))).1);
    assert_eq!(e.eval("6 * 7"), "42");
}

pub fn watchdog_extreme_timeouts() {
    let mut e = env();
    watchdog(&mut e, Some(Duration::MAX));
    e.eval("var log = []; setTimeout(() => log.push('a'), 0)");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.join()"), "a");
    assert!(errors().is_empty());
    watchdog(&mut e, Some(Duration::ZERO));
    e.eval("setTimeout(() => { while (true) {} }, 0)");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(errors(), ["INTERRUPTED"]);
    assert_eq!(e.eval("log.join()"), "a");
}

/// Очередь прерванного входа: нативные микрозадачи до первого JS исполняются, начиная с
/// него отброшено всё, в том числе поставленное ими; замыкания отпущены.
pub fn watchdog_drops_queue_from_first_js() {
    let mut e = env();
    watchdog(&mut e, Some(WATCHDOG));
    for (queue, ran, closures) in [
        ("queueNative('n1'); queueNative('n2');", "n1,n2", 2),
        (
            "queueNative('n3', 'again'); Promise.resolve().then(() => note('js')); queueNative('n4');",
            "n1,n2,n3",
            5,
        ),
    ] {
        let (_, fired) = e.with(|s| {
            glue::watched(s, |s| {
                let r = eval_in(s, &format!("{queue} while (true) {{}}"));
                glue::microtask_checkpoint(s);
                r
            })
        });
        assert!(fired);
        assert_eq!(notes(), ran);
        assert_eq!(NATIVE.with(Cell::get), (closures, closures), "замыкания отпущены");
    }
    e.eval("queueNative('n5'); Promise.resolve('p').then(note)");
    assert_eq!(notes(), "n1,n2,n3,n5,p");
}

// ---------- нативные микрозадачи ----------

/// Очередь V8 общая с реакциями промисов и `queueMicrotask`, порядок постановки;
/// постановка из микрозадачи; `Err` и паника — в обработчик ошибок, очередь идёт
/// дальше; исполнение — в контексте постановки.
pub fn native_microtasks_in_v8_queue_order() {
    let mut e = env();
    e.eval(
        "Promise.resolve().then(() => note('p1'));
         queueNative('n1');
         queueMicrotask(() => note('q'));
         queueNative('a', 'again');
         Promise.resolve().then(() => { note('p2'); queueNative('n3'); });
         note('sync');",
    );
    assert_eq!(notes(), "sync,p1,n1,q,a,p2,a2,n3");
    e.eval("queueNative('x', 'throw'); queueNative('y', 'panic'); queueNative('z'); Promise.resolve().then(() => note('p'));");
    assert_eq!(notes(), "sync,p1,n1,q,a,p2,a2,n3,z,p");
    let errs = errors();
    assert_eq!(errs.len(), 2, "{errs:?}");
    assert_eq!(errs[0], "Uncaught boom-x");
    // Контекст постановки, а не контекст контрольной точки.
    let Env { ctx, rt, .. } = &mut e;
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let main = ctx.get(hs);
        let second = glue::new_context(hs, None);
        {
            let s = &mut v8::ContextScope::new(hs, second);
            eval_in(s, "var ctxName = 'second'");
            native(glue::cx(s), "c".into(), "ctx".into());
        }
        let s = &mut v8::ContextScope::new(hs, main);
        eval_in(s, "var ctxName = 'main'");
        glue::microtask_checkpoint(s);
    });
    assert!(notes().ends_with(",p,second"), "{}", notes());
    assert_eq!(NATIVE.with(Cell::get), (8, 8), "все замыкания отпущены");
}

#[derive(Trace)]
struct Held {
    #[no_trace]
    v: u32,
}

fn live_held() -> usize {
    testing::live_of("Held").0
}

/// Объект держится только через `Root` в замыкании: живёт до исполнения,
/// переживает сборки (в том числе посреди очереди), затем отпускается.
pub fn native_microtasks_and_gc() {
    let mut e = env();
    e.with(|s| {
        for i in 0..50 {
            nested(glue::cx(s), |cx| {
                let h = Root::new(Gc::new(cx, Held { v: i }));
                let _garbage = Gc::new(cx, Held { v: 1000 });
                event_loop::queue_native_microtask(cx, move |cx| {
                    let _more = Gc::new(cx, Held { v: 2000 });
                    let h = h.get(cx);
                    note_str(h.v.to_string());
                    Ok(())
                });
            });
        }
    });
    e.rt.scope(testing::collect_garbage);
    assert_eq!(live_held(), 50, "держат только замыкания");
    e.eval("0");
    let sum: u32 = NOTES.with(|n| n.borrow().iter().map(|x| x.parse::<u32>().unwrap()).sum());
    assert_eq!(sum, 49 * 50 / 2);
    e.rt.scope(testing::collect_garbage);
    assert_eq!(live_held(), 0, "исполненные замыкания отпущены");
}

/// Очередь отброшена сторожем или изолят уничтожен до контрольной точки:
/// замыкание не исполняется и отпускается.
pub fn native_microtasks_dropped_unrun() {
    let mut e = env();
    watchdog(&mut e, Some(WATCHDOG));
    e.eval(
        "setTimeout(() => { queueMicrotask(function () { while (true) {} }); queueNative('lost'); }, 0);
         setTimeout(() => note('after'), 0);",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "after");
    assert_eq!(errors(), vec!["INTERRUPTED"]);
    assert_eq!(NATIVE.with(Cell::get), (1, 1));
    watchdog(&mut e, None);
    e.with(|s| native(glue::cx(s), "unrun".into(), "ok".into()));
    drop(e);
    assert_eq!(NATIVE.with(Cell::get), (2, 2), "изолят уничтожен — замыкание отпущено");
    assert_eq!(notes(), "after");
}

// ---------- доставка из другого потока ----------

/// Объект, который держат обработчики доставок (свой тип: счёт `live_of` — на процесс,
/// а тесты идут параллельно).
#[derive(Trace)]
struct Kept {
    #[no_trace]
    v: u32,
}

fn live_kept() -> usize {
    testing::live_of("Kept").0
}

/// Объект обработчика, не дождавшегося доставки до уничтожения `Runtime` (свой тип:
/// счёт `live_of` — на процесс, `Kept` считает параллельный `remote_handlers_and_gc`).
#[derive(Trace)]
struct Orphan {
    #[no_trace]
    v: u32,
}

fn live_orphan() -> usize {
    testing::live_of("Orphan").0
}

/// Значение доставки, которое считает свои освобождения.
struct Parcel(String);

static PARCELS_DROPPED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

impl Drop for Parcel {
    fn drop(&mut self) {
        PARCELS_DROPPED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Ожидание доставки строки: обработчик пишет `tag:значение` (или `tag:none`) в журнал.
fn expect_note(e: &mut Env, tag: &str) -> event_loop::Remote<String> {
    let tag = tag.to_string();
    e.with(|s| {
        event_loop::remote(glue::cx(s), TaskSource::Networking, move |_cx, v: Option<String>| {
            note_str(format!("{tag}:{}", v.as_deref().unwrap_or("none")));
            Ok(())
        })
    })
}

/// Доставка с другого потока будит ожидание цикла (часы хоста): задача —
/// источника `Networking`, в контексте постановки; таймер раньше доставки
/// срабатывает раньше; пока доставки нет, цикл не простаивает.
pub fn remote_delivery_from_other_thread_wakes_loop() {
    let mut e = env();
    e.rt.scope(|rs| event_loop::set_clock(rs, event_loop::HostClock::new()));
    e.eval("var ctxName = 'main'; setTimeout(() => note('timer'), 20)");
    let r = expect_note(&mut e, "net");
    assert!(e.pending());
    let t = Instant::now();
    let th = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        r.deliver("body".to_string());
    });
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    let waited = t.elapsed();
    th.join().unwrap();
    assert!(waited >= Duration::from_millis(120), "{waited:?}");
    assert!(waited < Duration::from_secs(5), "{waited:?}");
    assert_eq!(notes(), "timer,net:body");
    assert!(!e.pending());
    // Доставка с потока цикла (до прогона) — тоже задача, не синхронный вызов.
    let r = expect_note(&mut e, "same");
    r.deliver("x".into());
    assert_eq!(notes(), "timer,net:body");
    assert!(e.run_one());
    assert_eq!(notes(), "timer,net:body,same:x");
    // Микрозадачи обработчика — до следующей задачи; исполнение — в контексте постановки.
    let r = e.with(|s| {
        event_loop::remote(glue::cx(s), TaskSource::Networking, |cx, _v: Option<u8>| {
            let s = glue::pin(cx);
            eval_in(s, "Promise.resolve().then(() => note('micro ' + ctxName))");
            Ok(())
        })
    });
    e.eval("setTimeout(() => note('after'), 0)");
    r.deliver(1);
    e.eval("setTimeout(() => note('last'), 0)");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    // Номер доставки — при приходе: между таймерами, поставленными до и после неё.
    assert!(notes().ends_with(",after,micro main,last"), "{}", notes());
}

/// Ожидание доставки кончает пробуждение с другого потока, если условие остановки истинно; иначе
/// цикл ждёт дальше. Доставка после этого не теряется.
pub fn remote_wait_interrupted_by_waker() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    let mut e = env();
    e.rt.scope(|rs| event_loop::set_clock(rs, event_loop::HostClock::new()));
    let r = expect_note(&mut e, "net");
    let waker = e.rt.scope(event_loop::waker);
    let asked = std::sync::Arc::new(AtomicBool::new(false));
    let ask = asked.clone();
    let t = Instant::now();
    let th = std::thread::spawn(move || {
        waker.wake();
        std::thread::sleep(Duration::from_millis(120));
        ask.store(true, SeqCst);
        waker.wake();
    });
    let limits = RunLimits { max_time: Duration::from_secs(30), ..RunLimits::default() };
    let out = e.rt.scope(|rs| event_loop::run_until_idle_or(rs, limits, &|| asked.load(SeqCst)));
    let waited = t.elapsed();
    th.join().unwrap();
    assert_eq!(out, None);
    assert!(waited >= Duration::from_millis(120), "{waited:?}");
    assert!(waited < Duration::from_secs(15), "{waited:?}");
    assert!(e.pending());
    assert_eq!(notes(), "");
    r.deliver("body".into());
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "net:body");
}

/// Виртуальные часы стоят, пока ждётся доставка: таймер с меньшим сроком
/// срабатывает после неё (как `pauseIfNetworkFetchesPending` Chrome).
pub fn remote_virtual_time_waits_for_delivery() {
    let mut e = env();
    e.eval("setTimeout(() => note('timer ' + now()), 5)");
    let r = expect_note(&mut e, "net");
    let th = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        r.deliver("late".into());
    });
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    th.join().unwrap();
    assert_eq!(notes(), "net:late,timer 5");
}

/// Ручка отброшена без доставки — обработчик с `None`; `Runtime` уничтожен до
/// доставки — доставка тихо отбрасывается, значение освобождается, обработчик
/// (с его `Root`) освобождён вместе с циклом.
pub fn remote_dropped_handle_and_dead_runtime() {
    let mut e = env();
    let r = expect_note(&mut e, "dropped");
    std::thread::spawn(move || drop(r)).join().unwrap();
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "dropped:none");

    let before = PARCELS_DROPPED.load(std::sync::atomic::Ordering::SeqCst);
    let (r, r2) = e.with(|s| {
        let cx = glue::cx(s);
        let held = Root::new(Gc::new(cx, Orphan { v: 7 }));
        let r = event_loop::remote(cx, TaskSource::Networking, move |cx, v: Option<Parcel>| {
            let _ = held.get(cx).v;
            note_str(format!("never:{}", v.map(|p| p.0.clone()).unwrap_or_default()));
            Ok(())
        });
        let r2 = event_loop::remote(cx, TaskSource::Networking, |_cx, _v: Option<Parcel>| Ok(()));
        (r, r2)
    });
    // Доставлено до уничтожения, но не разобрано циклом.
    r2.deliver(Parcel("queued".into()));
    assert_eq!(live_orphan(), 1);
    drop(e);
    assert_eq!(live_orphan(), 0, "обработчик отпущен вместе с циклом");
    assert_eq!(PARCELS_DROPPED.load(std::sync::atomic::Ordering::SeqCst), before + 1);
    std::thread::spawn(move || r.deliver(Parcel("late".into()))).join().unwrap();
    assert_eq!(PARCELS_DROPPED.load(std::sync::atomic::Ordering::SeqCst), before + 2);
    assert_eq!(notes(), "dropped:none");
    // Новый `Runtime` на том же потоке работает.
    let mut e = env();
    let r = expect_note(&mut e, "fresh");
    r.deliver("ok".into());
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "fresh:ok");
}

/// 8 потоков по 50 доставок: все приходят, порядок внутри потока сохранён.
pub fn remote_many_threads() {
    let mut e = env();
    let mut handles = Vec::new();
    for t in 0..8 {
        let mut list = Vec::new();
        for i in 0..50 {
            let r = e.with(|s| {
                event_loop::remote(glue::cx(s), TaskSource::Networking, move |_cx, v: Option<(u32, u32)>| {
                    let (t, i) = v.expect("доставлено");
                    note_str(format!("{t}.{i}"));
                    Ok(())
                })
            });
            list.push((i, r));
        }
        handles.push(std::thread::spawn(move || {
            for (i, r) in list {
                r.deliver((t, i));
                if i % 10 == 0 {
                    std::thread::yield_now();
                }
            }
        }));
    }
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    for h in handles {
        h.join().unwrap();
    }
    let notes = NOTES.with(|n| n.borrow().clone());
    assert_eq!(notes.len(), 400);
    for t in 0..8 {
        let seq: Vec<u32> = notes
            .iter()
            .filter_map(|n| n.strip_prefix(&format!("{t}.")).map(|i| i.parse().unwrap()))
            .collect();
        assert_eq!(seq, (0..50).collect::<Vec<_>>(), "поток {t}");
    }
    assert!(!e.pending());
}

/// Обработчик держит объект через `Root`: он живёт под сборками до доставки, затем
/// отпускается; мусор между доставками собирается.
pub fn remote_handlers_and_gc() {
    let mut e = env();
    let mut list = Vec::new();
    for i in 0..30u32 {
        list.push(e.with(|s| {
            nested(glue::cx(s), |cx| {
                let h = Root::new(Gc::new(cx, Kept { v: i }));
                let _garbage = Gc::new(cx, Kept { v: 1000 });
                event_loop::remote(cx, TaskSource::Networking, move |cx, v: Option<u32>| {
                    let _more = Gc::new(cx, Kept { v: 2000 });
                    let h = h.get(cx);
                    note_str((h.v + v.unwrap_or(0)).to_string());
                    Ok(())
                })
            })
        }));
    }
    e.rt.scope(testing::collect_garbage);
    assert_eq!(live_kept(), 30, "держат только обработчики");
    let th = std::thread::spawn(move || {
        for r in list {
            r.deliver(100);
        }
    });
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    th.join().unwrap();
    let sum: u32 = NOTES.with(|n| n.borrow().iter().map(|x| x.parse::<u32>().unwrap()).sum());
    assert_eq!(sum, 30 * 100 + 29 * 30 / 2);
    e.rt.scope(testing::collect_garbage);
    assert_eq!(live_kept(), 0, "исполненные обработчики отпущены");
}

/// Задача доставки — под сторожем; ожидание без доставки ограничено пределом
/// (реальное время, виртуальные часы стоят), ожидание остаётся.
pub fn remote_watchdog_and_limits() {
    let mut e = env();
    watchdog(&mut e, Some(WATCHDOG));
    let r = e.with(|s| {
        event_loop::remote(glue::cx(s), TaskSource::Networking, |cx, _v: Option<()>| {
            let s = glue::pin(cx);
            eval_in(s, "while (true) {}");
            Ok(())
        })
    });
    e.eval("setTimeout(() => note('after'), 0)");
    std::thread::spawn(move || r.deliver(())).join().unwrap();
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(errors(), vec!["INTERRUPTED"]);
    assert_eq!(notes(), "after");

    let hold = expect_note(&mut e, "slow");
    let t = Instant::now();
    let lim = RunLimits {
        max_time: Duration::from_millis(80),
        ..RunLimits::default()
    };
    assert_eq!(e.run(lim), RunOutcome::TimeLimit);
    assert!(t.elapsed() >= Duration::from_millis(80) && t.elapsed() < Duration::from_secs(5));
    assert!(e.pending());
    assert_eq!(e.eval("now()"), "0", "виртуальное время стояло");
    hold.deliver("done".into());
    assert_eq!(e.run(lim), RunOutcome::Idle);
    assert_eq!(notes(), "after,slow:done");
}

/// Задачи, отложенные задачи, таймер и ожидание доставки контекста `tag`
/// (текущего): каждая пишет `tag:вид` в журнал.
fn schedule_all(s: &mut PinScope<'_, '_>, tag: &'static str) -> event_loop::Remote<String> {
    let f = glue::function(s, note, 1).unwrap();
    install(s, "note", f);
    eval_in(s, &format!("var ctxName = '{tag}'"));
    let cx = glue::cx(s);
    event_loop::post_task(cx, TaskSource::Networking, move |_cx| {
        note_str(format!("{tag}:task"));
        Ok(())
    });
    event_loop::post_delayed_task(cx, TaskSource::Networking, Duration::from_millis(1), move |_cx| {
        note_str(format!("{tag}:delayed"));
        Ok(())
    });
    let t = timers(cx);
    event_loop::set_timer_source(cx, t, "note(ctxName + ':timer')", 2, false);
    event_loop::remote(cx, TaskSource::Networking, move |_cx, v: Option<String>| {
        note_str(format!("{tag}:{}", v.as_deref().unwrap_or("none")));
        Ok(())
    })
}

/// Снятый контекст (`glue::detach_context`): его стоящие задачи, таймеры и
/// ожидания доставок снимаются, новые не ставятся, поздняя доставка
/// отбрасывается; задачи другого контекста исполняются; объекты снятого
/// контекста узнаются по контексту создания.
pub fn detached_context_drops_its_work() {
    let mut e = env();
    let Env { ctx, rt, .. } = &mut e;
    let (kept, gone, late) = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let main = ctx.get(hs);
        let second = glue::new_context(hs, None);
        let (gone, other) = {
            let s = &mut v8::ContextScope::new(hs, second);
            let r = schedule_all(s, "second");
            (r, GlobalRef::new(s, v8::Object::new(s)))
        };
        let s = &mut v8::ContextScope::new(hs, main);
        let kept = schedule_all(s, "main");
        let own = v8::Object::new(s);
        let other = other.get(s);
        assert!(!glue::js_object(other).creation_context_detached(glue::cx(s)));
        glue::detach_context(s, second);
        glue::detach_context(s, second);
        assert!(glue::js_object(other).creation_context_detached(glue::cx(s)));
        assert!(!glue::js_object(own).creation_context_detached(glue::cx(s)));
        // Новая работа снятого контекста не ставится.
        let late = {
            let s = &mut v8::ContextScope::new(s, second);
            schedule_all(s, "late")
        };
        (kept, gone, late)
    });
    gone.deliver("x".into());
    late.deliver("y".into());
    kept.deliver("body".into());
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "main:task,main:body,main:delayed,main:timer");
    assert!(!e.pending());
    assert!(errors().is_empty(), "{:?}", errors());
}

/// Отклонения промисов снятого контекста — ни «unhandled», ни «handled» (Blink
/// `RejectedPromises::Message::Report`: `!ContextIsValid` — ни события, ни сообщения
/// консоли), в том числе отклонённых из живого контекста конструктором снятого.
pub fn detached_context_drops_rejections() {
    let mut e = env();
    let second = e.with(|s| {
        let second = glue::new_context(s, None);
        // Тот же маркер безопасности — доступ к глобальному объекту другого контекста.
        let token = s.get_current_context().get_security_token(s);
        second.set_security_token(token);
        let k = v8::String::new(s, "other").unwrap();
        let g2 = second.global(s);
        s.get_current_context().global(s).set(s, k.into(), g2.into());
        GlobalRef::new(s, second)
    });
    assert_eq!(
        e.eval("var early = other.Promise.reject('early'); var mine = Promise.reject('mine'); typeof early"),
        "object"
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(rejections(), ["unhandled:early", "unhandled:mine"]);
    e.with(|s| {
        let c = second.get(s);
        glue::detach_context(s, c);
    });
    e.eval("other.Promise.reject('late'); early.catch(() => {}); mine.catch(() => {});");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(rejections(), ["unhandled:early", "unhandled:mine", "handled:mine"]);
    assert!(errors().is_empty(), "{:?}", errors());
}

/// `queue_microtask` снятого контекста не исполняется (Blink `IsCallbackFunctionRunnable`:
/// снят контекст функции или incumbent постановки — без JS в стеке это входной контекст),
/// до снятия и после; функция из снятого контекста, поставленная живым, тоже не
/// вызывается. `queue_microtask_fn` контекст не смотрит (Blink `EventLoop::EnqueueMicrotask`).
pub fn detached_context_drops_microtasks() {
    fn func<'s>(s: &mut PinScope<'s, '_>, src: &str) -> Local<'s, v8::Function> {
        let code = v8::String::new(s, src).unwrap();
        let v = v8::Script::compile(s, code, None).and_then(|x| x.run(s)).unwrap();
        v.try_into().unwrap()
    }
    let mut e = env();
    let Env { ctx, rt, .. } = &mut e;
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let main = ctx.get(hs);
        let second = glue::new_context(hs, None);
        let note = {
            let s = &mut v8::ContextScope::new(hs, main);
            let k = v8::String::new(s, "note").unwrap();
            let g = main.global(s);
            g.get(s, k.into()).unwrap()
        };
        let foreign = {
            let s = &mut v8::ContextScope::new(hs, second);
            let k = v8::String::new(s, "note").unwrap();
            let g = second.global(s);
            g.set(s, k.into(), note);
            queue_fn_in(glue::cx(s), "s-fn", "ok");
            let f = func(s, "() => note('s-js')");
            event_loop::queue_microtask(glue::cx(s), glue::js_function(f));
            func(s, "() => note('s-foreign')")
        };
        let s = &mut v8::ContextScope::new(hs, main);
        queue_fn_in(glue::cx(s), "m-fn", "ok");
        let f = func(s, "() => note('m-js')");
        event_loop::queue_microtask(glue::cx(s), glue::js_function(f));
        event_loop::queue_microtask(glue::cx(s), glue::js_function(foreign));
        glue::detach_context(s, second);
        {
            let s = &mut v8::ContextScope::new(s, second);
            queue_fn_in(glue::cx(s), "s-late-fn", "ok");
            let f = func(s, "() => note('s-late-js')");
            event_loop::queue_microtask(glue::cx(s), glue::js_function(f));
        }
        glue::microtask_checkpoint(s);
    });
    assert_eq!(notes(), "s-fn,m-fn,m-js,s-late-fn");
    assert!(errors().is_empty(), "{:?}", errors());
}

/// `queueMicrotask` снятого окна, вызванный живой страницей: решают контекст функции и
/// incumbent (верхний кадр JS), а не контекст самой `queueMicrotask` (Blink
/// `UniversalGlobalScope::queueMicrotask` при постановке ничего не проверяет).
pub fn detached_window_queue_microtask_follows_blink() {
    let mut e = env();
    let second = e.with(|s| {
        let main = s.get_current_context();
        let second = glue::new_context(s, None);
        let token = main.get_security_token(s);
        second.set_security_token(token);
        let k = v8::String::new(s, "note").unwrap();
        let note = main.global(s).get(s, k.into()).unwrap();
        {
            let s = &mut v8::ContextScope::new(s, second);
            second.global(s).set(s, k.into(), note);
            let q = glue::function(s, queue_microtask, 1).unwrap();
            install(s, "queueMicrotask", q);
            eval_in(s, "var relay = (q, f) => q(f); var own = () => note('own');");
        }
        let k = v8::String::new(s, "w").unwrap();
        let g2 = second.global(s);
        main.global(s).set(s, k.into(), g2.into());
        GlobalRef::new(s, second)
    });
    e.with(|s| {
        let c = second.get(s);
        glue::detach_context(s, c);
    });
    e.eval(
        "w.queueMicrotask(() => note('live'));
         w.queueMicrotask(w.own);
         w.relay(queueMicrotask, () => note('via-detached'));
         w.relay(w.queueMicrotask, () => note('via-detached-2'));
         queueMicrotask(() => note('main'));",
    );
    assert_eq!(notes(), "live,main");
    assert!(errors().is_empty(), "{:?}", errors());
}

/// Нативная микрозадача с данными (`queue_microtask_fn`): общая очередь V8 в порядке
/// постановки, данные переживают сборку до исполнения, ошибки и паника — в
/// обработчик ошибок, очередь идёт дальше; контекст — постановки.
pub fn native_fn_microtasks_with_data() {
    let mut e = env();
    e.eval(
        "Promise.resolve().then(() => note('p1'));
         queueFn('f1');
         queueMicrotask(() => note('q'));
         queueFn('a', 'again');
         Promise.resolve().then(() => { note('p2'); queueFn('f3'); });
         note('sync');",
    );
    assert_eq!(notes(), "sync,p1,f1,q,a,p2,a2,f3");
    e.with(|s| {
        for i in 0..20 {
            queue_fn_in(glue::cx(s), &format!("g{i}"), "ok");
        }
        testing::collect_garbage(glue::cx(s));
        glue::microtask_checkpoint(s);
    });
    let want: Vec<String> = (0..20).map(|i| format!("g{i}")).collect();
    assert!(notes().ends_with(&want.join(",")), "{}", notes());
    NOTES.with(|n| n.borrow_mut().clear());
    e.eval("queueFn('x', 'throw'); queueFn('y', 'panic'); queueFn('v', 'value', () => { throw new TypeError('из страницы') }); queueFn('z');");
    assert_eq!(notes(), "z");
    let errs = errors();
    assert_eq!(errs.len(), 3, "{errs:?}");
    assert_eq!(errs[0], "Uncaught RangeError: boom-x");
    assert_eq!(errs[1], "Uncaught Error: Internal error.");
    assert_eq!(errs[2], "Uncaught TypeError: из страницы");
    // Контекст постановки, а не контекст контрольной точки.
    NOTES.with(|n| n.borrow_mut().clear());
    let Env { ctx, rt, .. } = &mut e;
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let main = ctx.get(hs);
        let second = glue::new_context(hs, None);
        {
            let s = &mut v8::ContextScope::new(hs, second);
            eval_in(s, "var ctxName = 'second'");
            queue_fn_in(glue::cx(s), "c", "ctx");
        }
        let s = &mut v8::ContextScope::new(hs, main);
        eval_in(s, "var ctxName = 'main'");
        glue::microtask_checkpoint(s);
    });
    assert_eq!(notes(), "second");
}

/// Сетка тиков `k · period` от нуля часов цикла: первый тик не раньше `now` и
/// позже прошлого кадра.
pub fn frames_on_grid_from_clock_zero() {
    let mut e = env();
    e.frames(Some(16));
    e.eval("requestFrame()");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "frame:0@0");
    e.clock.advance(Duration::from_millis(5));
    e.eval("requestFrame()");
    assert!(e.pending());
    assert!(!e.run_one());
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "frame:0@0,frame:16@16");
    // Заказ в момент прошлого кадра — следующий тик.
    e.eval("requestFrame()");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    e.clock.advance(Duration::from_millis(30));
    e.eval("requestFrame()");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "frame:0@0,frame:16@16,frame:32@32,frame:64@64");
    assert!(!e.pending());
    assert!(errors().is_empty(), "{:?}", errors());
}

/// Один кадр в работе: заказ из кадра — на первый тик после его конца,
/// пропущенные тики не догоняются.
pub fn frame_in_work_and_request_from_frame() {
    let mut e = env();
    e.frames(Some(16));
    e.clock.advance(Duration::from_millis(1));
    e.eval(
        "var n = 0;
         function onFrame() { n++; if (n < 3) { requestFrame(); requestFrame(); advance(20); } }
         requestFrame();",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "frame:16@16,frame:48@48,frame:80@80");
    assert_eq!(e.eval("n + ' ' + now()"), "3 80");
    assert!(!e.pending());
    assert!(errors().is_empty(), "{:?}", errors());
}

/// Повторный заказ — тот же кадр; заказ, пока кадр в очереди, исполняет он.
pub fn request_frame_idempotent() {
    let mut e = env();
    e.frames(Some(16));
    e.clock.advance(Duration::from_millis(1));
    e.eval("requestFrame(); requestFrame(); requestFrame();");
    assert!(e.pending());
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "frame:16@16");
    // Таймер того же срока поставлен раньше кадра: его заказ застаёт кадр в очереди.
    e.eval("setTimeout(() => { note('t'); requestFrame(); }, 16); requestFrame();");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "frame:16@16,t,frame:32@32");
    assert!(!e.pending());
    assert!(errors().is_empty(), "{:?}", errors());
}

/// Задача кадра — в общем порядке с таймерами: по сроку, затем по постановке.
pub fn frames_ordered_with_timers() {
    let mut e = env();
    e.frames(Some(16));
    e.clock.advance(Duration::from_millis(1));
    e.eval(
        "setTimeout(() => note('a'), 10);
         setTimeout(() => note('b'), 15);
         requestFrame();
         setTimeout(() => note('c'), 15);
         setTimeout(() => note('d'), 20);",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "a,b,frame:16@16,c,d");
    // Часы ушли за оба срока: таймер с ранним сроком — первым, отметка кадра — тик.
    e.eval("requestFrame(); setTimeout(() => note('e'), 5);");
    e.clock.advance(Duration::from_millis(20));
    assert!(e.run_one());
    assert!(e.run_one());
    assert!(!e.run_one());
    assert_eq!(notes(), "a,b,frame:16@16,c,d,e,frame:32@41");
    assert!(errors().is_empty(), "{:?}", errors());
}

/// Период `None` — кадров нет, заказ ждёт; смена периода пересчитывает срок.
pub fn no_frames_without_period() {
    let mut e = env();
    e.frames(None);
    e.eval("requestFrame(); requestFrame();");
    assert!(!e.pending());
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("now()"), "0");
    assert_eq!(notes(), "");
    e.clock.advance(Duration::from_millis(3));
    e.frames(Some(16));
    assert!(e.pending());
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "frame:16@16");
    e.eval("requestFrame()");
    assert!(e.pending());
    e.frames(None);
    assert!(!e.pending());
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "frame:16@16");
    e.frames(Some(10));
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "frame:16@16,frame:20@20");
    assert!(!e.pending());
    assert!(errors().is_empty(), "{:?}", errors());
}

/// Голодание кадра (ADR 125, Blink `kDefaultRenderingStarvationThreshold` 100 мс): 30 задач по
/// 10 мс и заказ кадра — кадр исполняется сразу после задачи, на конце которой с начала часов
/// (конца прошлого кадра) набралось 100 мс, а не после всех 30. Голодание держится до кадра.
pub fn starved_frame_runs_before_queued_tasks() {
    let mut e = env();
    e.frames(Some(16));
    e.clock.advance(Duration::from_millis(1));
    e.eval(
        "var n = 0;
         function onFrame() { note('n' + n); }
         function work() { n++; advance(10); }
         for (let i = 0; i < 30; i++) setTimeout(work, 0);
         requestFrame();",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    // Задача 10 кончилась в 101 мс: 101 − 0 ≥ 100.
    assert_eq!(notes(), "frame:16@101,n10");
    assert_eq!(e.eval("n + ' ' + now()"), "30 301");
    // После кадра задачи шли ещё 200 мс — голодание уже есть: новый кадр — после первой
    // задачи, на конце которой наступил его срок (304), а не после трёх.
    e.eval("for (let i = 0; i < 3; i++) setTimeout(work, 0); requestFrame();");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "frame:16@101,n10,frame:304@311,n31");
    assert_eq!(e.eval("n + ' ' + now()"), "33 331");
    assert!(!e.pending());
    assert!(errors().is_empty(), "{:?}", errors());
}

/// Ниже порога голодания порядок прежний (ADR 042 п. 1): 30 задач по 3 мс кончаются в 91 мс,
/// кадр — после всех задач, поставленных до его срока.
pub fn frame_fifo_below_starvation_threshold() {
    let mut e = env();
    e.frames(Some(16));
    e.clock.advance(Duration::from_millis(1));
    e.eval(
        "var n = 0;
         function onFrame() { note('n' + n); }
         for (let i = 0; i < 30; i++) setTimeout(() => { n++; advance(3); }, 0);
         requestFrame();",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "frame:16@91,n30");
    assert!(!e.pending());
    assert!(errors().is_empty(), "{:?}", errors());
}

/// Задачи переднего плана V8 исполняются циклом: асинхронная компиляция
/// WebAssembly (фоновая работа V8 держит цикл, `HasPendingBackgroundTasks`)
/// разрешает промисы, как в Chrome.
pub fn v8_foreground_tasks_wasm_async_compile() {
    let mut e = env();
    e.eval(
        "var log = [];
         const bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
         WebAssembly.compile(bytes).then(m => log.push('compile:' + (m instanceof WebAssembly.Module)));
         WebAssembly.instantiate(bytes).then(r => log.push('instantiate:' + (r.instance instanceof WebAssembly.Instance)));
         WebAssembly.compile(new Uint8Array([0, 97, 115, 109, 2, 0, 0, 0])).catch(err => log.push(err.constructor.name));",
    );
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.sort().join()"), "CompileError,compile:true,instantiate:true");
    assert_eq!(e.eval("now()"), "0");
    assert!(errors().is_empty(), "{:?}", errors());
}

/// Очистка `FinalizationRegistry` — задача переднего плана V8: колбэк приходит
/// после сборки, за ним — контрольная точка микрозадач. В счёт задач цикла она не входит.
pub fn v8_foreground_tasks_finalization_registry() {
    let mut e = env();
    e.eval(
        "var log = [];
         var reg = new FinalizationRegistry(h => { log.push(h); queueMicrotask(() => log.push('micro')); });
         var bad = new FinalizationRegistry(() => { throw new Error('fr'); });
         (() => { reg.register({}, 'held'); bad.register({}, 0); })();",
    );
    e.rt.scope(testing::collect_garbage);
    let tasks = event_loop::task_count_for_testing();
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.join()"), "held,micro");
    assert_eq!(event_loop::task_count_for_testing(), tasks, "задачи V8 — не задачи цикла");
    // Исключение колбэка очистки — в обработчик неперехваченных ошибок.
    assert_eq!(errors(), ["Uncaught Error: fr"]);
}

/// Прерванная сторожем задача V8 видна обработчику ошибок: контекст — тела кадра.
pub fn v8_foreground_task_interrupted_by_watchdog() {
    let mut e = env();
    e.frames(Some(16));
    watchdog(&mut e, Some(WATCHDOG));
    e.eval(
        "var log = [];
         var reg = new FinalizationRegistry(() => { log.push('cleanup'); while (true) {} });
         (() => { reg.register({}, 0); })();",
    );
    e.rt.scope(testing::collect_garbage);
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(e.eval("log.join()"), "cleanup");
    assert_eq!(errors(), ["INTERRUPTED"]);
}

/// Blink `ScriptPromiseResolver::Resolve` точки микрозадач не ставит (политика V8 `kScoped`):
/// исполнение хостом в задаче — реакции после конца этой задачи, до следующей, в порядке
/// очереди V8 вместе с `queueMicrotask`; вне задачи при пустом стеке JS — тоже не сразу.
pub fn host_resolve_reactions_after_task_before_next() {
    let mut e = env();
    e.eval(
        "var own = ownPromise();
         own.then(v => { note('then:' + v); queueMicrotask(() => note('qm')); });
         postResolve('a'); postNote('next'); 0",
    );
    assert_eq!(notes(), "");
    assert_eq!(e.run(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(notes(), "resolved,then:a,qm,next");
    e.eval("own = ownPromise(); own.then(v => note('then:' + v)); 0");
    e.with(|s| {
        let cx = glue::cx(s);
        let p = global_value(cx, "own");
        let v = JsValue::string(cx, "b");
        settle_own(cx, p, v);
        note_str("host".into());
    });
    assert_eq!(notes(), "resolved,then:a,qm,next,host");
    e.with(glue::microtask_checkpoint);
    assert_eq!(notes(), "resolved,then:a,qm,next,host,then:b");
}

/// Исполнение внутри колбэка из JS: реакции — после возврата верхнего вызова, за
/// микрозадачами, поставленными раньше.
pub fn resolve_inside_callback_reactions_after_return() {
    let mut e = env();
    e.eval(
        "var own = ownPromise(); own.then(v => note('then:' + v));
         queueMicrotask(() => note('qm'));
         resolveOwn(own, 'x'); note('after');
         var own2 = ownPromise(); own2.then(v => note('then:' + v));
         callNative(() => { resolveOwn(own2, 'y'); note('inner'); }); note('outer'); 0",
    );
    assert_eq!(notes(), "resolved,after,resolved,inner,outer,qm,then:x,then:y");
}

/// `microtasks_scope` (Blink `V8RunMicrotasksScope`): точки после колбэков и вложенных
/// областей отложены, при выходе верхней — одна точка в порядке очереди.
pub fn microtasks_scope_defers_until_outermost() {
    let mut e = env();
    e.eval(
        "var own = ownPromise(); own.then(v => note('then:' + v));
         function f(t) { note(t); queueMicrotask(() => note('qm:' + t)); } 0",
    );
    e.with(|s| {
        let cx = glue::cx(s);
        let f = global_value(cx, "f").as_function().expect("f");
        event_loop::microtasks_scope(cx, |cx| {
            call_with(cx, f, "a");
            event_loop::microtasks_scope(cx, |cx| {
                let p = global_value(cx, "own");
                let v = JsValue::string(cx, "v");
                settle_own(cx, p, v);
                call_with(cx, f, "b");
            });
            note_str("inner-end".into());
        });
        note_str("outer-end".into());
    });
    assert_eq!(notes(), "a,b,inner-end,qm:a,then:v,qm:b,outer-end");
}

fn call_with<'s>(cx: &mut Scope<'s, '_>, f: untra_js::JsFunction<'s>, t: &str) {
    let u = JsValue::undefined(cx);
    let t = JsValue::string(cx, t);
    f.call(cx, u, &[t]).expect("вызов");
}
