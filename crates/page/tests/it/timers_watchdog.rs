#![forbid(unsafe_code)]
//! Строковые таймеры, сторож страницы и контрольная точка после `String(value)`
//! в `evaluate` (ADR 022).

use std::time::{Duration, Instant};
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, SCRIPT_TIMEOUT};

const WATCHED: LoadOptions = LoadOptions {
    virtual_time: true,
    script_timeout: Some(Duration::from_millis(300)),
    ..LoadOptions::DEFAULT
};

fn page(body: &str) -> Page {
    Page::load_with(format!("<!DOCTYPE html><body>{body}").as_bytes(), WATCHED).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn idle(p: &mut Page) {
    assert_eq!(p.run_until_idle(RunLimits::default()), RunOutcome::Idle);
}

#[test]
fn defaults() {
    assert_eq!(LoadOptions::default().script_timeout, Some(SCRIPT_TIMEOUT));
    assert!(!LoadOptions::default().virtual_time);
}

/// Строка — скрипт в глобальной области при срабатывании; номера общие с
/// функциями и идут подряд; пустая строка — 0; не-функция приводится к строке
/// (`{}` — "[object Object]", синтаксическая ошибка, номер выдан); отмена.
#[test]
fn string_timers() {
    let mut p = page(
        "<script>globalThis.log = []; var n = 0;\
         var ids = [setTimeout(() => log.push('f')),\
                    setTimeout(\"log.push('s'); var declared = typeof local\"),\
                    setTimeout(''),\
                    setTimeout({}),\
                    setInterval(\"if (++n == 2) clearInterval(ids[4]); log.push('i' + n)\", 5),\
                    setTimeout('globalThis.cancelled = true', 1),\
                    setTimeout(() => log.push('g'), 20)];\
         clearTimeout(ids[5]);\
         (function () { var local = 1; setTimeout('log.push(typeof local)', 1) })();</script>",
    );
    assert_eq!(ev(&mut p, "ids.join()"), "1,2,0,3,4,5,6");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "f,s,undefined,i1,i2,g");
    assert_eq!(
        ev(&mut p, "declared + ' ' + typeof cancelled"),
        "undefined undefined"
    );
    assert_eq!(
        ev(&mut p, "setTimeout('x = 1') + ' ' + setInterval(String)"),
        "8 9"
    );
    assert_eq!(ev(&mut p, "clearInterval(9); 0"), "0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "x"), "1");
}

/// `while(true)` в inline-скрипте, таймере, микрозадаче и `evaluate` прерывается
/// сторожем; страница работает дальше.
#[test]
fn watchdog_interrupts_and_page_lives() {
    let t = Instant::now();
    let mut p = page(
        "<script>globalThis.log = []; while (true) {}</script>\
         <script>log.push('next-script');\
         setTimeout(() => { while (true) {} });\
         setTimeout(() => log.push('next-timer'));\
         setTimeout(() => queueMicrotask(() => { while (true) {} }));\
         setTimeout(() => log.push('after-micro'));</script>",
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join()"),
        "next-script,next-timer,after-micro"
    );
    let e = p.evaluate("while (true) {}").unwrap_err();
    assert!(e.contains("terminated by the watchdog"), "{e}");
    let e = p
        .evaluate("Promise.resolve().then(() => { log.push('lost') }); while (true) {}")
        .unwrap_err();
    assert!(e.contains("terminated by the watchdog"), "{e}");
    assert_eq!(
        ev(&mut p, "log.push('alive'); log.join()"),
        "next-script,next-timer,after-micro,alive"
    );
    // `String(value)` результата — тоже под сторожем.
    let e = p
        .evaluate("({ toString() { while (true) {} } })")
        .unwrap_err();
    assert!(e.contains("terminated by the watchdog"), "{e}");
    assert_eq!(ev(&mut p, "1 + 1"), "2");
    assert!(t.elapsed() < Duration::from_secs(30));
}

/// Микрозадача из `toString` результата исполняется сразу после
/// преобразования, до следующего скрипта.
#[test]
fn microtask_from_result_to_string() {
    let mut p = page("");
    let r = ev(
        &mut p,
        "({ toString() { queueMicrotask(() => globalThis.m = 1); return 'x' } })",
    );
    assert_eq!(r, "x");
    assert_eq!(ev(&mut p, "globalThis.m"), "1");
    let r = ev(
        &mut p,
        "Promise.resolve({ toString() { queueMicrotask(() => globalThis.m2 = 2); return 'y' } })",
    );
    assert_eq!(r, "y");
    assert_eq!(ev(&mut p, "globalThis.m2"), "2");
}
