//! Ядро воркеров (ADR 043 п. 2): изолят и цикл на своём потоке, канал в цикл,
//! группа активности окна и воркеров, остановка, закрытие и принудительное
//! прерывание, перенос `Serialized` и концов портов между потоками,
//! `Atomics.wait` окна и воркера.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use untra_js::event_loop::{
    self, ActivityGroup, PortEnd, Received, RunLimits, RunOutcome, Sender, Stop, TaskSource,
    TerminateHandle, Uncaught,
};
use untra_js::event_loop::Timers;
use untra_js::{Fallible, Gc, JsValue, Root, Runtime, Scope, Serialized, Trace, testing};
use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::v8::{self, FunctionCallbackArguments, Local, PinScope, Value};

type Ret<'s> = Fallible<Option<Local<'s, Value>>>;

thread_local! {
    /// Журнал `note(x)` потока.
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Куда шлёт `post(x)` потока.
    static OUT: RefCell<Option<Sender<String>>> = const { RefCell::new(None) };
    /// Куда шлёт `signal()` потока (вне циклов: поток теста).
    static SIGNAL: RefCell<Option<mpsc::Sender<()>>> = const { RefCell::new(None) };
    /// Ручка `close()` потока.
    static CLOSE: RefCell<Option<TerminateHandle>> = const { RefCell::new(None) };
    /// Неперехваченные ошибки потока.
    static ERRORS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Таймеры глобального объекта потока (`setTimeout`).
    static TIMERS: RefCell<Option<Root<Timers>>> = const { RefCell::new(None) };
}

fn arg(s: &mut PinScope<'_, '_>, args: &FunctionCallbackArguments<'_>) -> String {
    args.get(0).to_rust_string_lossy(s)
}

fn note<'s>(s: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let x = arg(s, &args);
    LOG.with(|l| l.borrow_mut().push(x));
    Ok(None)
}

fn post<'s>(s: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let x = arg(s, &args);
    OUT.with(|o| o.borrow().as_ref().expect("post без адресата").send(x));
    Ok(None)
}

fn signal<'s>(_s: &mut PinScope<'s, '_>, _args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    SIGNAL.with(|o| o.borrow().as_ref().expect("signal без адресата").send(()).unwrap());
    Ok(None)
}

fn close<'s>(_s: &mut PinScope<'s, '_>, _args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    CLOSE.with(|c| c.borrow().as_ref().expect("close без ручки").close());
    Ok(None)
}

fn error_hook(_cx: &mut Scope<'_, '_>, u: &Uncaught<'_>) {
    ERRORS.with(|e| e.borrow_mut().push(u.message.clone()));
}

fn log() -> Vec<String> {
    LOG.with(|l| l.borrow().clone())
}

fn errors() -> Vec<String> {
    ERRORS.with(|e| e.borrow().clone())
}

/// Изолят с одним контекстом и тестовыми функциями (окно или воркер).
struct Page {
    ctx: GlobalRef<v8::Context>,
    rt: Runtime,
}

fn page(worker: bool) -> Page {
    untra_js::init(untra_js::InitOptions { stress_gc: false });
    LOG.with(|l| l.borrow_mut().clear());
    ERRORS.with(|e| e.borrow_mut().clear());
    let mut rt = if worker { Runtime::new_worker() } else { Runtime::new() };
    let ctx = rt.scope(|rs| {
        event_loop::set_error_hook(rs, error_hook);
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        let fs: [(&str, Local<v8::Function>); 5] = [
            ("note", glue::function(s, note, 1).unwrap()),
            ("post", glue::function(s, post, 1).unwrap()),
            ("signal", glue::function(s, signal, 0).unwrap()),
            ("close", glue::function(s, close, 0).unwrap()),
            ("setTimeout", glue::function(s, set_timeout, 2).unwrap()),
        ];
        let g = s.get_current_context().global(s);
        for (n, f) in fs {
            let k = v8::String::new(s, n).unwrap();
            g.set(s, k.into(), f.into());
        }
        let t = Gc::new(glue::cx(s), Timers::new());
        TIMERS.with(|r| *r.borrow_mut() = Some(Root::new(t)));
        GlobalRef::new(s, ctx)
    });
    Page { ctx, rt }
}

impl Drop for Page {
    fn drop(&mut self) {
        TIMERS.with(|r| r.borrow_mut().take());
    }
}

/// `setTimeout(f, ms)` над таймерами потока.
fn set_timeout<'s>(s: &mut PinScope<'s, '_>, args: FunctionCallbackArguments<'s>) -> Ret<'s> {
    let ms = args.get(1).int32_value(s).unwrap_or(0);
    let f = Local::<v8::Function>::try_from(args.get(0))
        .map_err(|_| untra_js::Error::Type("не функция".into()))?;
    let cx = glue::cx(s);
    let t = TIMERS.with(|t| t.borrow().as_ref().expect("Timers").get(cx));
    let id = event_loop::set_timer(cx, t, glue::js_function(f), &[], ms, false);
    Ok(Some(v8::Integer::new(s, id).into()))
}

fn eval_in(s: &mut PinScope<'_, '_>, src: &str) -> String {
    v8::tc_scope!(let tc, s);
    let code = v8::String::new(tc, src).unwrap();
    match v8::Script::compile(tc, code, None).and_then(|x| x.run(tc)) {
        Some(v) => v.to_rust_string_lossy(tc),
        None if tc.has_terminated() => "terminated".into(),
        None => format!("throw:{}", tc.exception().unwrap().to_rust_string_lossy(tc)),
    }
}

/// `onmessage(data)` глобального объекта контекста задачи.
fn on_message<'s>(cx: &mut Scope<'s, '_>, data: JsValue<'s>) -> Result<(), JsValue<'s>> {
    let s = glue::pin(cx);
    let g = s.get_current_context().global(s);
    let k = v8::String::new(s, "onmessage").unwrap();
    let f = g.get(s, k.into()).unwrap();
    let f = Local::<v8::Function>::try_from(f).expect("onmessage не функция");
    let undefined = glue::js_value(v8::undefined(s).into());
    glue::js_function(f).call(cx, undefined, &[data]).map(drop)
}

impl Page {
    fn with<R>(&mut self, f: impl for<'s, 'i> FnOnce(&mut PinScope<'s, 'i>) -> R) -> R {
        let ctx = &self.ctx;
        self.rt.scope(|rs| {
            let hs = glue::runtime_pin(rs);
            let c = ctx.get(hs);
            let s = &mut v8::ContextScope::new(hs, c);
            f(s)
        })
    }

    fn eval(&mut self, src: &str) -> String {
        self.with(|s| {
            let r = eval_in(s, src);
            glue::microtask_checkpoint(s);
            r
        })
    }

    /// Канал в цикл: каждая строка — `onmessage(строка)` задачей.
    fn inbox(&mut self) -> Sender<String> {
        self.with(|s| {
            event_loop::channel(glue::cx(s), TaskSource::DomManipulation, |cx, text: String| {
                let v = glue::js_value(v8::String::new(glue::pin(cx), &text).unwrap().into());
                on_message(cx, v)
            })
        })
    }

    fn run(&mut self, limits: RunLimits) -> RunOutcome {
        self.rt.scope(|rs| event_loop::run_until_idle(rs, limits))
    }

    fn worker_loop(&mut self, stop: &Stop) {
        self.rt.scope(|rs| event_loop::run_worker(rs, stop));
    }

    fn pending(&mut self) -> bool {
        self.rt.scope(event_loop::has_pending)
    }

    fn terminate_handle(&mut self) -> TerminateHandle {
        self.rt.scope(event_loop::terminate_handle)
    }
}

fn limits(ms: u64) -> RunLimits {
    RunLimits {
        max_time: Duration::from_millis(ms),
        ..RunLimits::default()
    }
}

/// Цикл воркера ждёт таймеры и сигналы, возвращается по `Stop` после текущей
/// задачи; остановка до запуска — цикл не начинается.
#[test]
fn worker_starts_runs_timers_and_stops() {
    let stop = Stop::new();
    let (tx, rx) = mpsc::channel();
    let st = stop.clone();
    let th = std::thread::spawn(move || {
        let mut w = page(true);
        SIGNAL.with(|s| *s.borrow_mut() = Some(tx));
        w.eval("setTimeout(() => { note('t1'); signal(); }, 30); setTimeout(() => note('late'), 60000)");
        w.worker_loop(&st);
        // Остановленный цикл ничего не отбрасывает: поздний таймер ждёт.
        let pending = w.pending();
        // Повторный вход в остановленный — сразу выход.
        w.worker_loop(&st);
        (log(), pending)
    });
    rx.recv_timeout(Duration::from_secs(10)).expect("таймер воркера не сработал");
    let t = Instant::now();
    stop.stop();
    let (log, pending) = th.join().unwrap();
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    assert_eq!(log, ["t1"]);
    assert!(pending);
}

/// Окно и воркер в одной группе: сообщения ходят в обе стороны по порядку, а
/// `run_until_idle` окна — `Idle` только после ответа воркера.
#[test]
fn messages_both_ways_and_group_waits_for_reply() {
    let group = ActivityGroup::new();
    let mut win = page(false);
    let win_in = win.inbox();
    win.rt.scope(|rs| event_loop::join_group(rs, group.activity()));
    win.eval("var onmessage = d => note(d)");
    let activity = group.activity();
    let stop = Stop::new();
    let st = stop.clone();
    let (tx, rx) = mpsc::channel();
    let th = std::thread::spawn(move || {
        let mut w = page(true);
        OUT.with(|o| *o.borrow_mut() = Some(win_in));
        w.rt.scope(|rs| event_loop::join_group(rs, activity));
        w.eval("var onmessage = d => setTimeout(() => post('echo ' + d), 20)");
        tx.send(w.inbox()).unwrap();
        w.worker_loop(&st);
        log()
    });
    let to_worker = rx.recv().unwrap();
    OUT.with(|o| *o.borrow_mut() = Some(to_worker));
    win.eval("post('a'); post('b'); post('c')");
    let t = Instant::now();
    assert_eq!(win.run(limits(10_000)), RunOutcome::Idle);
    assert!(t.elapsed() >= Duration::from_millis(20), "{:?}", t.elapsed());
    assert_eq!(log(), ["echo a", "echo b", "echo c"]);
    // Второй круг тем же каналом.
    win.eval("post('d')");
    assert_eq!(win.run(limits(10_000)), RunOutcome::Idle);
    assert_eq!(log(), ["echo a", "echo b", "echo c", "echo d"]);
    stop.stop();
    assert!(th.join().unwrap().is_empty());
    OUT.with(|o| o.borrow_mut().take());
    // Воркер вышел из группы: окно простаивает сразу.
    assert_eq!(win.run(limits(10_000)), RunOutcome::Idle);
    assert!(errors().is_empty(), "{:?}", errors());
}

/// Член группы без цикла (воркер ещё стартует) держит группу; вечно занятый
/// воркер — `TimeLimit` окна; выход воркера освобождает группу.
#[test]
fn group_busy_until_members_idle() {
    let group = ActivityGroup::new();
    let mut win = page(false);
    win.rt.scope(|rs| event_loop::join_group(rs, group.activity()));
    // Без членов, кроме окна, — простой.
    assert_eq!(win.run(limits(1000)), RunOutcome::Idle);
    let starting = group.activity();
    assert_eq!(win.run(limits(50)), RunOutcome::TimeLimit);
    drop(starting);
    assert_eq!(win.run(limits(1000)), RunOutcome::Idle);

    let activity = group.activity();
    let stop = Stop::new();
    let st = stop.clone();
    let (tx, rx) = mpsc::channel();
    let th = std::thread::spawn(move || {
        let mut w = page(true);
        SIGNAL.with(|s| *s.borrow_mut() = Some(tx));
        w.rt.scope(|rs| event_loop::join_group(rs, activity));
        // Занят без конца: таймер за таймером.
        w.eval("signal(); (function tick() { setTimeout(tick, 1) })()");
        w.worker_loop(&st);
    });
    rx.recv().unwrap();
    let t = Instant::now();
    assert_eq!(win.run(limits(100)), RunOutcome::TimeLimit);
    assert!(t.elapsed() >= Duration::from_millis(100), "{:?}", t.elapsed());
    stop.stop();
    th.join().unwrap();
    assert_eq!(win.run(limits(1000)), RunOutcome::Idle);
}

/// `terminate()` бесконечного цикла: флаг «закрывается» сразу, через
/// `FORCIBLE_TERMINATION_DELAY` — `TerminateExecution`; прерывание в
/// обработчик ошибок не идёт, после выхода изолят снова исполняет JS.
#[test]
fn terminate_interrupts_infinite_loop_after_delay() {
    let stop = Stop::new();
    let (tx, rx) = mpsc::channel();
    let (htx, hrx) = mpsc::channel();
    let th = std::thread::spawn(move || {
        let mut w = page(true);
        SIGNAL.with(|s| *s.borrow_mut() = Some(tx));
        htx.send(w.terminate_handle()).unwrap();
        w.eval("setTimeout(() => { signal(); for (;;) {} }, 0); setTimeout(() => note('dropped'), 0)");
        w.worker_loop(&stop);
        let pending = w.pending();
        let after = w.eval("6 * 7");
        (log(), errors(), pending, after)
    });
    let handle = hrx.recv().unwrap();
    rx.recv_timeout(Duration::from_secs(10)).expect("цикл воркера не начался");
    let t = Instant::now();
    handle.terminate();
    assert!(handle.is_closing());
    // Повтор срок не продлевает.
    handle.terminate();
    let (log, errors, pending, after) = th.join().unwrap();
    let took = t.elapsed();
    assert!(took >= event_loop::FORCIBLE_TERMINATION_DELAY, "{took:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert!(log.is_empty(), "{log:?}");
    assert!(errors.is_empty(), "{errors:?}");
    assert!(!pending);
    assert_eq!(after, "42");
}

/// `terminate()` во время первого скрипта воркера, до входа в цикл (поток ещё
/// не отдан): через `FORCIBLE_TERMINATION_DELAY` скрипт прерван, цикл сразу
/// выходит (флаг «закрывается») и снимает прерывание — изолят снова исполняет JS.
#[test]
fn terminate_during_first_script_before_loop() {
    let stop = Stop::new();
    let (tx, rx) = mpsc::channel();
    let (htx, hrx) = mpsc::channel();
    let th = std::thread::spawn(move || {
        let mut w = page(true);
        SIGNAL.with(|s| *s.borrow_mut() = Some(tx));
        htx.send(w.terminate_handle()).unwrap();
        let first = w.eval("signal(); for (;;) {}");
        w.eval("setTimeout(() => note('dropped'), 0)");
        let t = Instant::now();
        w.worker_loop(&stop);
        let quick = t.elapsed();
        let pending = w.pending();
        let after = w.eval("6 * 7");
        (first, quick, log(), errors(), pending, after)
    });
    let handle = hrx.recv().unwrap();
    rx.recv_timeout(Duration::from_secs(10)).expect("скрипт воркера не начался");
    let t = Instant::now();
    handle.terminate();
    let (first, quick, log, errors, pending, after) = th.join().unwrap();
    let took = t.elapsed();
    assert_eq!(first, "terminated");
    assert!(took >= event_loop::FORCIBLE_TERMINATION_DELAY, "{took:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert!(quick < Duration::from_secs(1), "{quick:?}");
    assert!(log.is_empty(), "{log:?}");
    assert!(errors.is_empty(), "{errors:?}");
    assert!(!pending);
    assert_eq!(after, "42");
}

/// Снятие взвода (свой короткий срок скриптов воркера) отменяет прерывание изолята
/// целиком, но заказ `terminate()` повторяет своё; после цикла опоздавших нет.
#[test]
fn terminate_worker_with_short_script_timeout() {
    let stop = Stop::new();
    let (htx, hrx) = mpsc::channel();
    let th = std::thread::spawn(move || {
        let mut w = page(true);
        w.rt.scope(|rs| event_loop::set_watchdog(rs, Some(Duration::from_millis(30))));
        htx.send(w.terminate_handle()).unwrap();
        let t = Instant::now();
        while t.elapsed() < event_loop::FORCIBLE_TERMINATION_DELAY + Duration::from_millis(300) {
            let (r, _) = w.with(|s| glue::watched(s, |s| eval_in(s, "for (;;) {}")));
            assert_eq!(r, "terminated");
        }
        // Без срока прервать может только заказ.
        w.rt.scope(|rs| event_loop::set_watchdog(rs, None));
        let forced = w.eval("for (;;) {}");
        w.worker_loop(&stop);
        let after = w.eval("6 * 7");
        std::thread::sleep(Duration::from_millis(50));
        (forced, after, w.eval("7 * 6"), errors())
    });
    hrx.recv().unwrap().terminate();
    let (forced, after, later, errors) = th.join().unwrap();
    assert_eq!((forced.as_str(), after.as_str(), later.as_str()), ("terminated", "42", "42"));
    assert!(errors.is_empty(), "{errors:?}");
}

/// Объект только теста `channel_handler_root_…` (счёт `live_of` — на процесс).
#[derive(Trace)]
struct ChannelHeld {
    tag: u32,
}

/// Обработчик канала держит `Root`, пока жива хоть одна копия `Sender`;
/// последняя отброшена — обработчик (и корень) освобождается после уже
/// отправленных сообщений.
#[test]
fn channel_handler_root_released_with_last_sender() {
    let mut win = page(false);
    win.eval("var onmessage = d => note(d)");
    let tx = win.with(|s| {
        let cx = glue::cx(s);
        let held = Root::new(Gc::new(cx, ChannelHeld { tag: 7 }));
        event_loop::channel(cx, TaskSource::DomManipulation, move |cx, text: String| {
            let tag = held.get(cx).tag;
            let v = format!("{text} {tag}");
            let v = glue::js_value(v8::String::new(glue::pin(cx), &v).unwrap().into());
            on_message(cx, v)
        })
    });
    let live = |win: &mut Page| {
        win.rt.scope(testing::collect_garbage_precise);
        testing::live_of("ChannelHeld").0
    };
    let copy = tx.clone();
    std::thread::spawn(move || tx.send("a".into())).join().unwrap();
    assert_eq!(win.run(limits(10_000)), RunOutcome::Idle);
    assert_eq!(live(&mut win), 1);
    // Отброшены обе копии; сообщение, отправленное до этого, ещё исполнится.
    std::thread::spawn(move || {
        copy.send("b".into());
        drop(copy);
    })
    .join()
    .unwrap();
    assert_eq!(win.run(limits(10_000)), RunOutcome::Idle);
    assert_eq!(log(), ["a 7", "b 7"]);
    assert_eq!(live(&mut win), 0);
    assert!(!win.pending());
}

/// Доставка `Remote` члену группы: пока ожидание не завершено, член занят; сама
/// доставка числится «в пути» до разбора циклом. Окно простаивает только после
/// ответа воркера на обе доставки (значение и отброшенную ручку).
#[test]
fn remote_delivery_to_group_member_counted_in_flight() {
    let group = ActivityGroup::new();
    let mut win = page(false);
    let win_in = win.inbox();
    win.rt.scope(|rs| event_loop::join_group(rs, group.activity()));
    win.eval("var onmessage = d => note(d)");
    let activity = group.activity();
    let stop = Stop::new();
    let st = stop.clone();
    let (tx, rx) = mpsc::channel();
    let th = std::thread::spawn(move || {
        let mut w = page(true);
        OUT.with(|o| *o.borrow_mut() = Some(win_in));
        w.rt.scope(|rs| event_loop::join_group(rs, activity));
        w.eval("var onmessage = d => post('got ' + d)");
        let remotes = w.with(|s| {
            let cx = glue::cx(s);
            let mut one = || {
                event_loop::remote(cx, TaskSource::Networking, |cx, v: Option<String>| {
                    let v = v.unwrap_or_else(|| "none".into());
                    let v = glue::js_value(v8::String::new(glue::pin(cx), &v).unwrap().into());
                    on_message(cx, v)
                })
            };
            (one(), one())
        });
        tx.send(remotes).unwrap();
        w.worker_loop(&st);
        errors()
    });
    let (r1, r2) = rx.recv().unwrap();
    // Воркер ждёт доставки — окно не простаивает.
    assert_eq!(win.run(limits(50)), RunOutcome::TimeLimit);
    let t = Instant::now();
    let deliverer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        r1.deliver("x".into());
        drop(r2);
    });
    assert_eq!(win.run(limits(10_000)), RunOutcome::Idle);
    assert!(t.elapsed() >= Duration::from_millis(30), "{:?}", t.elapsed());
    assert_eq!(log(), ["got x", "got none"]);
    deliverer.join().unwrap();
    stop.stop();
    assert!(th.join().unwrap().is_empty());
    OUT.with(|o| o.borrow_mut().take());
    assert_eq!(win.run(limits(1000)), RunOutcome::Idle);
    assert!(errors().is_empty(), "{:?}", errors());
}

/// Простаивающий воркер по `terminate()` выходит сразу; `close()` изнутри —
/// текущая задача доигрывает, остальное отбрасывается.
#[test]
fn terminate_idle_worker_and_close_from_inside() {
    let st = Stop::new();
    let (htx, hrx) = mpsc::channel();
    let (tx, rx) = mpsc::channel();
    let th = std::thread::spawn(move || {
        let mut w = page(true);
        SIGNAL.with(|s| *s.borrow_mut() = Some(tx));
        htx.send((w.terminate_handle(), w.inbox())).unwrap();
        w.eval("var onmessage = d => note(d); setTimeout(() => note('timer'), 60000); signal()");
        w.worker_loop(&st);
        (log(), w.pending())
    });
    let (handle, to_worker) = hrx.recv().unwrap();
    rx.recv().unwrap();
    let t = Instant::now();
    handle.terminate();
    let (got, pending) = th.join().unwrap();
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    assert!(got.is_empty(), "{got:?}");
    assert!(!pending);
    // Цикл уничтожен: доставка тихо отбрасывается.
    to_worker.send("late".into());

    let th = std::thread::spawn(move || {
        let mut w = page(true);
        let h = w.terminate_handle();
        CLOSE.with(|c| *c.borrow_mut() = Some(h.clone()));
        let own = w.inbox();
        OUT.with(|o| *o.borrow_mut() = Some(own));
        w.eval(
            "var onmessage = d => note(d);
             setTimeout(() => {
               note('first'); close(); note('still'); post('message');
               setTimeout(() => note('after'), 0); Promise.resolve().then(() => note('micro'));
             }, 0);
             setTimeout(() => note('queued'), 0);",
        );
        w.worker_loop(&Stop::new());
        (log(), w.pending(), h.is_closing(), w.eval("1 + 1"))
    });
    let (log, pending, closing, after) = th.join().unwrap();
    assert_eq!(log, ["first", "still", "micro"]);
    assert!(!pending);
    assert!(closing);
    // Флаг — для цикла; JS вне цикла исполняется.
    assert_eq!(after, "2");
}

/// `Serialized` окна с перенесённым `ArrayBuffer` и модулем WebAssembly
/// десериализуется в изоляте воркера на другом потоке (ADR 043 п. 2е).
#[test]
fn serialized_with_transfer_crosses_threads() {
    let mut win = page(false);
    let data = win.with(|s| {
        let src = "var buf = new Uint8Array([7, 8, 9]).buffer;
                   var mod = new WebAssembly.Module(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]));
                   ({ buf, mod, text: 'привет' })";
        let code = v8::String::new(s, src).unwrap();
        let v = v8::Script::compile(s, code, None).unwrap().run(s).unwrap();
        let g = s.get_current_context().global(s);
        let k = v8::String::new(s, "buf").unwrap();
        let buf = g.get(s, k.into()).unwrap();
        let buf = glue::js_object(buf.try_into().unwrap());
        Serialized::serialize_transfer(glue::cx(s), glue::js_value(v), &[buf]).unwrap()
    });
    assert_eq!(win.eval("buf.byteLength"), "0");
    let got = std::thread::spawn(move || {
        let mut w = page(true);
        w.eval(
            "var onmessage = v => note([v.text, Array.from(new Uint8Array(v.buf)).join(),
               v.mod instanceof WebAssembly.Module,
               new WebAssembly.Instance(v.mod) instanceof WebAssembly.Instance].join('|'))",
        );
        let r = w.with(|s| {
            let cx = glue::cx(s);
            let v = data.deserialize(cx);
            on_message(cx, v).is_ok()
        });
        assert!(r);
        log()
    })
    .join()
    .unwrap();
    assert_eq!(got, ["привет|7,8,9|true|true"]);
}

/// Сообщение порта: текст или перенесённый конец.
enum PortMsg {
    Text(String),
    End(PortEnd<PortMsg>),
}

/// Концы сцеплённой пары между потоками: очередь до запуска очереди порта
/// доставляется, конец переносится внутри сообщения и работает на другом
/// потоке, отброшенный конец даёт соседу `Disconnected` после посланного.
#[test]
fn port_ends_cross_threads() {
    let (a, b) = PortEnd::<PortMsg>::pair();
    assert!(a.post(PortMsg::Text("queued".into())));
    assert_eq!(b.pending(), 1);
    let st = Stop::new();
    let (ready_tx, ready_rx) = mpsc::channel();
    let th = std::thread::spawn(move || {
        let mut w = page(true);
        let st2 = st.clone();
        let b = std::rc::Rc::new(b);
        let port = b.clone();
        let wake = w.with(move |s| {
            event_loop::channel(glue::cx(s), TaskSource::DomManipulation, move |_cx, (): ()| {
                match port.recv() {
                    Some(Received::Message(PortMsg::Text(t))) => LOG.with(|l| l.borrow_mut().push(t)),
                    Some(Received::Message(PortMsg::End(e))) => {
                        LOG.with(|l| l.borrow_mut().push("end".into()));
                        assert!(e.post(PortMsg::Text("from worker".into())));
                    }
                    Some(Received::Disconnected) => {
                        LOG.with(|l| l.borrow_mut().push("disconnected".into()));
                        st2.stop();
                    }
                    None => panic!("уведомление без сообщения"),
                }
                Ok(())
            })
        });
        b.set_waker(Some(wake));
        ready_tx.send(()).unwrap();
        w.worker_loop(&st);
        b.set_waker(None);
        assert!(!b.is_entangled());
        log()
    });
    ready_rx.recv().unwrap();
    let (c, d) = PortEnd::pair();
    assert!(a.post(PortMsg::Text("live".into())));
    assert!(a.post(PortMsg::End(d)));
    drop(a);
    let log = th.join().unwrap();
    assert_eq!(log, ["queued", "live", "end", "disconnected"]);
    assert!(matches!(c.recv(), Some(Received::Message(PortMsg::Text(t))) if t == "from worker"));
    // Перенесённый конец отброшен воркером после ответа.
    assert!(matches!(c.recv(), Some(Received::Disconnected)));
    assert!(c.recv().is_none());
    assert!(!c.post(PortMsg::Text("lost".into())));
    // Явный разрыв: обоим концам по отметке, дальше `post` отбрасывает.
    let (x, y) = PortEnd::<u8>::pair();
    assert!(x.post(1));
    x.disentangle();
    assert!(!y.post(2));
    assert_eq!(y.recv(), Some(Received::Message(1)));
    assert_eq!(y.recv(), Some(Received::Disconnected));
    assert_eq!(x.recv(), Some(Received::Disconnected));
    assert!(!x.is_entangled());
}

/// Цепочка концов, вложенных в очереди друг друга, уничтожается без рекурсии: такую может
/// построить страница, и глубина не должна стоить стека.
#[test]
fn nested_port_ends_drop_without_recursion() {
    let mut inner: Option<PortEnd<PortMsg>> = None;
    for _ in 0..200_000 {
        let (x, y) = PortEnd::pair();
        if let Some(e) = inner.take() {
            assert!(x.post(PortMsg::End(e)));
        }
        inner = Some(y);
    }
    drop(inner);
    // Отсрочка снята: следующая очередь уничтожается сразу.
    let (x, y) = PortEnd::<PortMsg>::pair();
    let (c, d) = PortEnd::pair();
    assert!(x.post(PortMsg::End(d)));
    drop(y);
    assert!(!c.is_entangled());
}

/// `Atomics.wait`: в окне запрещён, как на главном потоке Chrome; в воркере —
/// разрешён.
#[test]
fn atomics_wait_window_forbidden_worker_allowed() {
    const SRC: &str = "Atomics.wait(new Int32Array(new WebAssembly.Memory(
        { initial: 1, maximum: 1, shared: true }).buffer), 0, 0, 1)";
    let mut win = page(false);
    assert_eq!(win.eval(SRC), "throw:TypeError: Atomics.wait cannot be called in this context");
    let got = std::thread::spawn(|| page(true).eval(SRC)).join().unwrap();
    assert_eq!(got, "timed-out");
}

/// `Atomics.wait` ячейки своей памяти без будящих; `args` — срок ожидания.
fn atomics_wait(args: &str) -> String {
    format!(
        "Atomics.wait(new Int32Array(new WebAssembly.Memory(
            {{ initial: 1, maximum: 1, shared: true }}).buffer), 0, 0{args})"
    )
}

/// Сторож в цикле воркера: бесконечная задача снята, `Atomics.wait` дольше срока — нет
/// (Chrome ожидание воркера не прерывает).
#[test]
fn watchdog_spares_atomics_wait_in_worker() {
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || {
        let mut w = page(true);
        w.rt.scope(|rs| event_loop::set_watchdog(rs, Some(Duration::from_millis(100))));
        let handle = w.terminate_handle();
        CLOSE.with(|c| *c.borrow_mut() = Some(handle));
        w.eval(&format!(
            "setTimeout(() => {{ note({}); Promise.resolve().then(() => note('microtask')); }}, 0);
             setTimeout(() => {{ for (;;) {{}} }}, 0);
             setTimeout(() => {{ note('end'); close(); }}, 0);",
            atomics_wait(", 600")
        ));
        w.worker_loop(&Stop::new());
        done.send((log(), errors())).unwrap();
    });
    let (log, errors) = result.recv_timeout(Duration::from_secs(60)).expect("сторож не снял бесконечную задачу");
    assert_eq!(log, ["timed-out", "microtask", "end"]);
    assert_eq!(errors, ["terminated by the watchdog: task ran longer than 100 ms"]);
}

/// `terminate()` прерывает и ожидание без процессора, на котором сторож молчит.
#[test]
fn terminate_interrupts_atomics_wait() {
    let (tx, rx) = mpsc::channel();
    let (htx, hrx) = mpsc::channel();
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || {
        let mut w = page(true);
        SIGNAL.with(|s| *s.borrow_mut() = Some(tx));
        w.rt.scope(|rs| event_loop::set_watchdog(rs, Some(Duration::from_millis(100))));
        htx.send(w.terminate_handle()).unwrap();
        w.eval(&format!("setTimeout(() => {{ signal(); note({}); }}, 0)", atomics_wait("")));
        w.worker_loop(&Stop::new());
        done.send((log(), errors(), w.eval("6 * 7"))).unwrap();
    });
    let handle = hrx.recv().unwrap();
    rx.recv_timeout(Duration::from_secs(60)).expect("цикл воркера не начался");
    let t = Instant::now();
    handle.terminate();
    let (log, errors, after) = result.recv_timeout(Duration::from_secs(60)).expect("ожидание не прервано");
    assert!(t.elapsed() >= event_loop::FORCIBLE_TERMINATION_DELAY, "{:?}", t.elapsed());
    assert!(log.is_empty(), "{log:?}");
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(after, "42");
}

/// Предел стека JS воркера — 500 КБ ниже начала потока (Blink
/// `kWorkerMaxStackSize`), у окна — предел V8 по умолчанию (984 КБ): наибольшая
/// глубина вложенного массива, которую `String` (`Array.prototype.join` —
/// рекурсия встроенных функций с проверкой стека, без JIT) приводит к строке
/// без `RangeError`, у воркера — около половины оконной.
#[test]
fn worker_stack_limit_smaller_than_window() {
    const SRC: &str = "const levels = [];
        let a = [];
        for (let i = 0; i < 300000; i++) { levels.push(a); a = [a]; }
        const fits = k => { try { String(levels[k]); return true; }
                            catch (e) { if (!(e instanceof RangeError)) throw e; return false; } };
        let lo = 0, hi = levels.length - 1;
        if (fits(hi)) throw new Error('предел не достигнут');
        while (hi - lo > 1) { const m = (lo + hi) >> 1; if (fits(m)) lo = m; else hi = m; }
        lo";
    let depth = |worker: bool| {
        let r = std::thread::Builder::new()
            .stack_size(8 << 20)
            .spawn(move || page(worker).eval(SRC))
            .unwrap()
            .join()
            .unwrap();
        r.parse::<f64>().unwrap_or_else(|_| panic!("{r}"))
    };
    let (win, worker) = (depth(false), depth(true));
    let ratio = worker / win;
    assert!((0.4..0.6).contains(&ratio), "воркер {worker}, окно {win}");
}

/// Синхронная компиляция WebAssembly в окне — не больше 8 МБ (Blink
/// `WasmModuleOverride`/`WasmInstanceOverride`, `kWasmWireBytesLimit`): больше —
/// `RangeError`, ровно 8 МБ и воркер — обычная проверка байтов (`CompileError`);
/// `new WebAssembly.Instance` над модулем больше 8 МБ (собран асинхронно) —
/// `RangeError`, в воркере — экземпляр.
#[test]
fn sync_wasm_module_limit_window() {
    // Модуль из заголовка и пользовательского раздела длиной `n` байт всего.
    const SRC: &str = "
        function sized(n) {
            const head = [0, 0x61, 0x73, 0x6d, 1, 0, 0, 0];
            const body = n - head.length - 1 - 5;
            const b = new Uint8Array(n);
            b.set(head);
            const len = [];
            let v = body;
            for (let i = 0; i < 5; i++) { len.push((v & 0x7f) | (i < 4 ? 0x80 : 0)); v >>>= 7; }
            b.set([0, ...len, 1, 0x78], head.length);
            return b;
        }
        function sync(x) {
            try { new WebAssembly.Module(x); return 'ok'; } catch (e) { return e.name + ': ' + e.message; }
        }
        var inst = 'none';
        WebAssembly.compile(sized((1 << 23) + 1)).then(m => {
            try { new WebAssembly.Instance(m); inst = 'ok'; } catch (e) { inst = e.name + ': ' + e.message; }
        }, e => { inst = 'compile ' + e; });
        [sync(sized((1 << 23) + 1)), sync(new Uint8Array((1 << 23) + 1).buffer),
         sync(new Uint8Array(1 << 23)), sync(sized(1 << 23))].join('|')";
    const MODULE: &str = "RangeError: WebAssembly.Compile is disallowed on the main thread, \
        if the buffer size is larger than 8MB. Use WebAssembly.compile, compile on a worker \
        thread, or use the flag `--enable-features=WebAssemblyUnlimitedSyncCompilation`.";
    const INSTANCE: &str = "RangeError: WebAssembly.Instance is disallowed on the main thread, \
        if the buffer size is larger than 8MB. Use WebAssembly.instantiate, or use the flag \
        `--enable-features=WebAssemblyUnlimitedSyncCompilation`.";
    let run = |worker: bool| {
        let mut p = page(worker);
        let sync = p.eval(SRC);
        assert_eq!(p.run(limits(30_000)), RunOutcome::Idle);
        (sync, p.eval("inst"))
    };
    let (sync, inst) = run(false);
    let parts: Vec<&str> = sync.split('|').collect();
    assert_eq!(parts[..2], [MODULE, MODULE]);
    assert!(parts[2].starts_with("CompileError: "), "{}", parts[2]);
    assert_eq!(parts[3], "ok");
    assert_eq!(inst, INSTANCE);
    let (sync, inst) = std::thread::spawn(move || run(true)).join().unwrap();
    let parts: Vec<&str> = sync.split('|').collect();
    assert!(parts[1].starts_with("CompileError: "), "{}", parts[1]);
    assert_eq!([parts[0], parts[3], inst.as_str()], ["ok", "ok", "ok"]);
}
