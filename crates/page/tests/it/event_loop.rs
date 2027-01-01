#![forbid(unsafe_code)]
//! Цикл событий страницы (ADR 022): таймеры, микрозадачи, события загрузки,
//! ожидание промиса в `evaluate`.

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

const VIRTUAL: LoadOptions = LoadOptions {
    virtual_time: true,
    ..LoadOptions::DEFAULT
};

fn page(body: &str) -> Page {
    Page::load_with(format!("<!DOCTYPE html><body>{body}").as_bytes(), VIRTUAL).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn idle(p: &mut Page) {
    assert_eq!(p.run_until_idle(RunLimits::default()), RunOutcome::Idle);
}

/// Синхронный код, затем микрозадачи (`Promise.then`, `queueMicrotask` — по
/// постановке) в контрольной точке после скрипта, затем задача таймера.
#[test]
fn classic_order() {
    let mut p = page(
        "<script>globalThis.log = [];\
         setTimeout(() => log.push('timeout'), 0);\
         Promise.resolve().then(() => log.push('promise'));\
         queueMicrotask(() => log.push('micro'));\
         log.push('sync');</script>",
    );
    assert_eq!(ev(&mut p, "log.join()"), "sync,promise,micro");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "sync,promise,micro,timeout");
    // Микрозадача из колбэка таймера — до следующего таймера.
    ev(
        &mut p,
        "log = []; setTimeout(() => { log.push('t1'); queueMicrotask(() => log.push('m1')) });\
         setTimeout(() => log.push('t2')); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "t1,m1,t2");
}

/// Вложенные таймеры, порядок по сроку (при равных — по постановке),
/// `clearTimeout` из колбэка, `setInterval` с остановкой из себя.
#[test]
fn timers() {
    let mut p = page(
        "<script>globalThis.log = [];\
         setTimeout(() => { log.push(1); setTimeout(() => { log.push(2); setTimeout(() => log.push(3)) }) });\
         setTimeout(() => log.push('a20'), 20); setTimeout(() => log.push('b10'), 10); setTimeout(() => log.push('c10'), 10);\
         const t = setTimeout(() => log.push('never'), 5); setTimeout(() => { log.push('clear'); clearTimeout(t) }, 1);\
         let n = 0; const iv = setInterval(() => { log.push('i' + ++n); if (n === 3) clearInterval(iv) }, 7);</script>",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "1,2,3,clear,i1,b10,c10,i2,a20,i3");
    // Номера — с 1, общие для обоих видов; неизвестный и чужой номер — ничего.
    assert_eq!(
        ev(&mut p, "(() => { const a = setTimeout(() => {}), b = setInterval(() => {}); clearInterval(b); clearTimeout(a); clearTimeout(1e9); clearTimeout(); return b - a })()"),
        "1"
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "typeof setTimeout(() => {}) + (setTimeout(() => {}) > 0)"), "numbertrue");
    idle(&mut p);
}

/// Аргументы и `this` колбэка, отвязанный вызов, исключение колбэка не
/// останавливает остальные, строковый обработчик — скрипт, номер подряд.
#[test]
fn callbacks() {
    let mut p = page(
        "<script>globalThis.log = [];\
         setTimeout(function (a, b) { log.push(this === window, a, b, arguments.length) }, 0, 'x', 2);\
         const st = setTimeout; st(() => log.push('detached'));\
         setTimeout(() => { throw new Error('boom') });\
         queueMicrotask(() => { throw new Error('micro') });\
         setTimeout(() => log.push('after'));\
         setInterval(function () { log.push('iv', this === window); clearInterval(1 + 4) }, 1, 'ignored');</script>",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "true,x,2,2,detached,after,iv,true");
    assert_eq!(ev(&mut p, "setTimeout('log.push(1)', 0)"), "6");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.length"), "9");
    assert_eq!(
        ev(&mut p, "try { setTimeout() } catch (e) { e.message }"),
        "Failed to execute 'setTimeout' on 'Window': 1 argument required, but only 0 present."
    );
    assert_eq!(
        ev(&mut p, "try { queueMicrotask({}) } catch (e) { e.message }"),
        "Failed to execute 'queueMicrotask' on 'Window': parameter 1 is not of type 'Function'."
    );
    assert_eq!(
        ev(&mut p, "try { setTimeout.call({}, () => {}) } catch (e) { e.message }"),
        "Illegal invocation"
    );
}

/// HTML «the end»: `readyState` и `readystatechange` после inline-скриптов,
/// `DOMContentLoaded` и `load` — задачи цикла; таймер 0 мс из скрипта — между
/// ними. `window.event` — рассылаемое событие.
#[test]
fn load_events_order() {
    // Порядок Chrome 157 (`./x chrome`) для документа без подресурсов:
    // `script:loading, m0, rsc:interactive, DCL, microDCL, rsc:complete, load, t0,
    // t-in-DCL` — конец разбора не уступает очереди таймеров.
    let mut p = page(
        "<script>globalThis.log = [document.readyState];\
         document.addEventListener('readystatechange', () => log.push('rsc:' + document.readyState));\
         document.onreadystatechange = (e) => log.push('on:' + (window.event === e));\
         document.addEventListener('DOMContentLoaded', (e) => { log.push('dcl:' + document.readyState + ':' + (window.event === e)); \
           Promise.resolve().then(() => log.push('microDCL')); setTimeout(() => log.push('t-in-DCL'), 0); });\
         window.addEventListener('load', () => log.push('load:' + document.readyState));\
         window.onload = () => log.push('onload');\
         setTimeout(() => log.push('timeout:' + document.readyState + ':' + typeof window.event), 0);\
         Promise.resolve().then(() => log.push('micro:' + document.readyState));\
         </script><script>log.push('script2:' + document.readyState)</script>",
    );
    assert_eq!(
        ev(&mut p, "log.join() + '|' + document.readyState"),
        "loading,micro:loading,script2:loading,rsc:interactive,on:true,dcl:interactive:true,microDCL,\
rsc:complete,on:true,load:complete,onload|complete"
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.slice(11).join() + '|' + document.readyState + '|' + typeof event"),
        "timeout:complete:undefined,t-in-DCL|complete|undefined"
    );
    // Вложенная рассылка восстанавливает прежнее событие.
    assert_eq!(
        ev(
            &mut p,
            "(() => { const a = document.createElement('a'), b = document.createElement('b'), r = [];\
             a.addEventListener('x', (e) => { b.dispatchEvent(new Event('y')); r.push(window.event === e) });\
             b.addEventListener('y', (e) => r.push(window.event === e));\
             a.dispatchEvent(new Event('x')); return r.join() + ',' + (window.event === undefined) })()"
        ),
        "true,true,true"
    );
}

/// `window.opener`: `null`; не-`null` — собственное свойство данных окна.
#[test]
fn opener() {
    let mut p = page("");
    assert_eq!(ev(&mut p, "opener"), "null");
    assert_eq!(ev(&mut p, "(opener = null, opener === null && typeof Object.getOwnPropertyDescriptor(window, 'opener').get)"), "function");
    assert_eq!(
        ev(&mut p, "opener = 5; JSON.stringify(Object.getOwnPropertyDescriptor(window, 'opener'))"),
        "{\"value\":5,\"writable\":true,\"enumerable\":true,\"configurable\":true}"
    );
    assert_eq!(
        ev(&mut p, "try { Object.getOwnPropertyDescriptor(Window.prototype, 'opener') } catch (e) { 'x' }"),
        "undefined"
    );
}

/// `evaluate` ждёт промис: исполнен, отклонён, не завершится (задач нет,
/// предел времени, предел задач).
#[test]
fn evaluate_awaits_promise() {
    let mut p = page("");
    assert_eq!(ev(&mut p, "new Promise(r => setTimeout(() => r(42), 10))"), "42");
    assert_eq!(ev(&mut p, "Promise.resolve().then(() => 'micro')"), "micro");
    assert_eq!(
        p.evaluate("Promise.reject(new TypeError('no'))"),
        Err("Uncaught (in promise) TypeError: no".into())
    );
    assert_eq!(
        p.evaluate("new Promise((_, j) => setTimeout(() => j(7), 5))"),
        Err("Uncaught (in promise) 7".into())
    );
    assert_eq!(
        p.evaluate("(async () => { await null; throw new Error('late') })()"),
        Err("Uncaught (in promise) Error: late".into())
    );
    assert_eq!(
        p.evaluate("new Promise(() => {})"),
        Err("Promise was not settled: no tasks or timers left".into())
    );
    let iv = "globalThis.iv = setInterval(() => {}, 1); new Promise(() => {})";
    let limits = RunLimits {
        max_tasks: usize::MAX,
        max_time: Duration::from_millis(50),
    };
    assert_eq!(
        p.evaluate_with(iv, limits),
        Err("Promise was not settled within 50 ms".into())
    );
    let limits = RunLimits {
        max_tasks: 5,
        max_time: Duration::from_secs(60),
    };
    assert_eq!(
        p.evaluate_with("new Promise(() => {})", limits),
        Err("Promise was not settled within 5 event loop tasks".into())
    );
    assert_eq!(ev(&mut p, "clearInterval(iv); 1"), "1");
    idle(&mut p);
    // Синхронное исключение — как раньше.
    assert_eq!(p.evaluate("throw new Error('sync')"), Err("Uncaught Error: sync".into()));
}

/// Часы хоста: срок таймера ждётся по-настоящему.
#[test]
fn host_clock() {
    let t = std::time::Instant::now();
    let mut p = Page::load(
        b"<!DOCTYPE html><script>globalThis.t0 = Date.now(); globalThis.dt = -1;\
          setTimeout(() => dt = Date.now() - t0, 30)</script>",
    );
    idle(&mut p);
    assert!(t.elapsed() >= Duration::from_millis(25), "{:?}", t.elapsed());
    let dt: i64 = ev(&mut p, "dt").parse().unwrap();
    assert!(dt >= 25, "dt={dt}");
    assert_eq!(ev(&mut p, "document.readyState"), "complete");
}
