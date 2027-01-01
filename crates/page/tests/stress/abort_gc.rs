//! Сборка мусора `AbortSignal` (DOM §3.2.1): зависимый сигнал и сигнал по сроку
//! не собираются, пока могут сработать и у них есть слушатели `abort`; без
//! слушателей, после срабатывания и без живых источников — собираются.
//! Тесты бинарника — по одному (`crate::serial`): счётчик живых объектов не видит чужих тестов.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_js::testing::{live_of, set_gc_stress};
use untra_page::{InitOptions, LoadOptions, Page, RunLimits, Url};

/// Время только виртуальное: сроки `AbortSignal.timeout` — по часам цикла, сторож
/// (реальное время) выключен — под `set_gc_stress` и нагрузкой машины скрипт
/// идёт секунды, и прерванный сторожем цикл оставил бы меньше сигналов.
fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        script_timeout: None,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    run(&mut p, 0);
    p
}

fn run(p: &mut Page, ms: u64) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(ms) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| panic!("{src}: {e}"))
}

fn gc(p: &mut Page) {
    p.collect_garbage_precise();
    p.collect_garbage_precise();
}

fn signals() -> usize {
    live_of("AbortSignal").0
}

/// Один тест: счётчик живых объектов общий на процесс.
#[test]
fn abort_signals_and_gc() {
    let _serial = crate::serial();
    untra_page::init(InitOptions { stress_gc: true });
    let p = &mut load();
    gc(p);
    assert_eq!(signals(), 0, "пустая страница сигналов не создаёт");

    // Зависимый со слушателем держится живым источником; без слушателя — собирается.
    ev(
        p,
        "globalThis.log = []; globalThis.c = new AbortController();
         (() => { AbortSignal.any([c.signal]).addEventListener('abort', e => log.push('dep:' + e.target.reason));
                  AbortSignal.any([c.signal]); })(); 0",
    );
    gc(p);
    assert_eq!(signals(), 2, "сигнал контроллера и зависимый со слушателем");
    ev(p, "c.abort('R'); 0");
    assert_eq!(ev(p, "log.join()"), "dep:R");
    gc(p);
    assert_eq!(signals(), 1, "сработавший зависимый собран");

    // Источник собран — зависимый со слушателем тоже (сработать он уже не может).
    ev(
        p,
        "(() => { const c2 = new AbortController();
                  AbortSignal.any([c2.signal]).onabort = () => log.push('никогда'); })(); 0",
    );
    gc(p);
    assert_eq!(signals(), 1, "без живого источника");

    // Сигнал по сроку со слушателем живёт до срабатывания; без слушателя — собирается.
    ev(
        p,
        "(() => { AbortSignal.timeout(50).onabort = e => log.push('timeout:' + e.target.reason.name);
                  AbortSignal.timeout(50); })(); 0",
    );
    gc(p);
    assert_eq!(signals(), 2, "сигнал по сроку со слушателем");
    run(p, 100);
    assert_eq!(ev(p, "log.join()"), "dep:R,timeout:TimeoutError");
    gc(p);
    assert_eq!(signals(), 1, "сработавший сигнал по сроку собран");

    // Снятый слушатель — сигнал снова не держится.
    ev(
        p,
        "globalThis.h = () => log.push('h'); AbortSignal.timeout(1000).addEventListener('abort', h);
         globalThis.c3 = new AbortController();
         (() => { const d = AbortSignal.any([c3.signal]); d.addEventListener('abort', h); globalThis.dref = new WeakRef(d);
                  globalThis.drop = () => d.removeEventListener('abort', h); })(); 0",
    );
    gc(p);
    assert_eq!(signals(), 4);
    ev(p, "drop(); globalThis.drop = null; 0");
    gc(p);
    assert_eq!(signals(), 3, "без слушателя зависимый собран");

    // Слушатель с `signal`: алгоритм держит цель, сигнал контроллера — цепочку;
    // тысяча `any` на одном источнике не копит хранителей собранных зависимых.
    ev(p, "for (let i = 0; i < 1000; i++) AbortSignal.any([c3.signal]); 0");
    gc(p);
    ev(p, "AbortSignal.any([c3.signal]); 0");
    gc(p);
    assert!(live_of("Keep").0 < 10, "хранители собранных зависимых сняты: {}", live_of("Keep").0);
    ev(p, "c3.abort(); 0");
    assert_eq!(ev(p, "log.join()"), "dep:R,timeout:TimeoutError");
    stress(p);
}

/// Под сборками: зависимые от контроллера и от срока (у сигнала срока слушателей
/// нет — его держит активный зависимый); слушатели с `signal` сняты все.
fn stress(p: &mut Page) {
    // Под стрессом: полная сборка перед каждым выделением `Gc::new`.
    set_gc_stress(1);
    ev(
        p,
        "globalThis.n = 0; globalThis.cs = [];
         for (let i = 0; i < 40; i++) {
           const c = new AbortController(); cs.push(c);
           const d = AbortSignal.any([c.signal, AbortSignal.timeout(10 + i)]);
           d.addEventListener('abort', () => n++);
           document.addEventListener('x' + i, () => n += 1000, {signal: d});
         } 0",
    );
    gc(p);
    ev(p, "for (let i = 0; i < 20; i++) cs[i].abort(); 0");
    run(p, 1000);
    let n = ev(p, "for (let i = 0; i < 40; i++) document.dispatchEvent(new Event('x' + i)); n");
    set_gc_stress(0);
    assert_eq!(n, "40");
}
