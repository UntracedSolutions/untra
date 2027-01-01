//! `URL`, `URLSearchParams`, `Headers`, `TextDecoder` при сборке мусора: пустая
//! страница их не создаёт; `searchParams` и `URL` держат друг друга, пока достижим
//! любой из них; недостижимые собираются. Идёт под `serial()`:
//! счётчик живых объектов общий на процесс.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_js::testing::live_of;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("http://127.0.0.1:1/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_secs(5) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn live(n: &str) -> usize {
    live_of(n).0
}

#[test]
fn web_objects_follow_gc() {
    let _serial = crate::serial();
    let mut p = load();
    p.collect_garbage_precise();
    for n in ["Url", "UrlSearchParams", "Headers", "TextDecoder", "TextEncoder"] {
        assert_eq!(live(n), 0, "пустая страница не создаёт {n}");
    }

    // Только `searchParams` достижим: он держит свой URL и обновляет его.
    ev(&mut p, "globalThis.keep = new URL('http://a.test/?a=1').searchParams; 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!((live("Url"), live("UrlSearchParams")), (1, 1));
    assert_eq!(
        ev(&mut p, "keep.append('b', '2 3'); keep.sort(); [typeof keep.append, keep.size, [...keep].join('|')].join()"),
        "function,2,a,1|b,2 3"
    );
    // Тот же объект после сборок; связь с URL цела.
    ev(&mut p, "globalThis.u = new URL('http://b.test/?x=1'); globalThis.sp = u.searchParams; 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!(
        ev(&mut p, "sp.append('y', '2'); [u.searchParams === sp, u.search, u.href].join()"),
        "true,?x=1&y=2,http://b.test/?x=1&y=2"
    );
    ev(&mut p, "u.search = '?z=9'; 0");
    assert_eq!(ev(&mut p, "[sp.get('z'), sp.get('x'), sp.size].join()"), "9,,1");

    // Достижим только URL: `searchParams` он держит сам и отдаёт тот же.
    ev(&mut p, "globalThis.sp = null; 0");
    p.collect_garbage_precise();
    assert_eq!(ev(&mut p, "u.searchParams.get('z')"), "9");

    // Недостижимое собирается.
    ev(&mut p, "globalThis.keep = null; globalThis.u = null; globalThis.sp = null; 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!((live("Url"), live("UrlSearchParams")), (0, 0));

    // Много объектов: ни утечки, ни порчи.
    ev(
        &mut p,
        "for (let i = 0; i < 300; i++) { const u = new URL('http://c.test/?i=' + i); u.searchParams.append('k', 'v' + i); new Headers().append('a', String(i)); new TextDecoder('utf-16le').decode(new Uint8Array([65, 0])); } 0",
    );
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    for n in ["Url", "UrlSearchParams", "Headers", "TextDecoder"] {
        assert_eq!(live(n), 0, "{n} собран");
    }
}
