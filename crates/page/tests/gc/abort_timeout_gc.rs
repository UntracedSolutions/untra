//! Сигнал, зависимый от `AbortSignal.timeout`, прерывается по сроку и после сборки мусора,
//! прошедшей до первого слушателя: на источник по сроку со страницы ссылок нет.
//! Сборки — точные (без стека), поэтому исход не зависит от уровня оптимизации.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_js::testing::live_of;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn gc(p: &mut Page) {
    p.collect_garbage_precise();
    p.collect_garbage_precise();
}

#[test]
fn dependent_keeps_its_timeout_sources() {
    let _serial = crate::serial();
    let mut p = load();
    gc(&mut p);
    let base = live_of("AbortSignal").0;
    ev(
        &mut p,
        "globalThis.log = [];
         globalThis.polled = AbortSignal.any([new AbortController().signal, AbortSignal.timeout(10)]);
         globalThis.late = AbortSignal.any([AbortSignal.timeout(20)]);
         globalThis.nested = AbortSignal.any([AbortSignal.any([AbortSignal.timeout(30)])]);
         globalThis.quiet = AbortSignal.any([AbortSignal.any([AbortSignal.timeout(35)])]);
         globalThis.req = new Request('/r', { signal: AbortSignal.timeout(40) }); 0",
    );
    gc(&mut p);
    ev(
        &mut p,
        "late.onabort = () => log.push('late');
         document.addEventListener('x', () => log.push('x'), { signal: nested }); 0",
    );
    gc(&mut p);
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(100) });
    assert_eq!(
        ev(
            &mut p,
            "document.dispatchEvent(new Event('x'));
             [polled, late, nested, quiet, req.signal].map(s => s.aborted && s.reason.name).concat(log).join()"
        ),
        "TimeoutError,TimeoutError,TimeoutError,TimeoutError,TimeoutError,late"
    );

    // Сработавшие сигналы, на которые ссылок нет, собираются все: и без слушателя, и с ним.
    ev(
        &mut p,
        "log.length = 0; polled = late = nested = quiet = req = null;
         for (let i = 0; i < 10; i++) {
           AbortSignal.timeout(10);
           AbortSignal.any([AbortSignal.timeout(10)]);
           AbortSignal.any([AbortSignal.timeout(10)]).onabort = () => log.push(i);
         } 0",
    );
    assert!(live_of("AbortSignal").0 > base, "сигналы до срока");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(100) });
    assert_eq!(ev(&mut p, "log.join()"), "0,1,2,3,4,5,6,7,8,9");
    gc(&mut p);
    assert_eq!(live_of("AbortSignal").0, base, "сработавшие сигналы удержаны");

    // Прерванный зависимый источники больше не держит, хотя сам удержан страницей.
    ev(&mut p, "globalThis.d = AbortSignal.any([AbortSignal.timeout(10), AbortSignal.timeout(20)]); 0");
    gc(&mut p);
    assert_eq!(live_of("AbortSignal").0, base + 3, "зависимый и два источника до срока");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(100) });
    gc(&mut p);
    assert_eq!(ev(&mut p, "d.reason.name"), "TimeoutError");
    assert_eq!(live_of("AbortSignal").0, base + 1, "источники прерванного зависимого удержаны");
}
