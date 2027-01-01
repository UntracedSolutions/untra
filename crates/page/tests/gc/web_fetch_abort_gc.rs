//! Алгоритм прерывания `fetch` при сборке мусора: завершённый вызов снимает его с сигнала.
//! Идёт под `serial()`: счётчик живых объектов общий на процесс.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_js::testing::live_of;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

/// Любой URL — 200 с телом `hi`.
struct Hi;

impl ResourceLoader for Hi {
    fn start(&self, request: Request, reply: Reply) {
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![("Content-Type".into(), "text/plain".into())],
            body: b"hi".to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: "OK".into(),
            tainting: Default::default(),
        }));
    }
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

/// Сборка, затем цикл: брошенное тело завершает вызов задачей цикла (финализация, не сама сборка).
fn collect(p: &mut Page) {
    for _ in 0..3 {
        p.collect_garbage_precise();
        p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(50) });
    }
}

/// Завершённый `fetch` снимает свой алгоритм прерывания: у долгоживущего сигнала они не копятся,
/// а зависимый сигнал (`AbortSignal.any`) и сигнал по сроку после вызова собираются.
#[test]
fn finished_fetch_removes_abort_algorithm() {
    let _serial = crate::serial();
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        loader: Some(Arc::new(Hi)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    idle(&mut p);
    ev(&mut p, "globalThis.c = new AbortController(); globalThis.n = 0; for (let i = 0; i < 100; i++) fetch('/a', {signal: c.signal}).then(() => n++); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "String(n)"), "100");
    collect(&mut p);
    assert_eq!(live_of("AbortAlgorithm").0, 0, "алгоритмы завершённых вызовов сняты");

    ev(&mut p, "fetch('/a', {signal: AbortSignal.any([c.signal])}).then(() => n++); fetch('/a', {signal: AbortSignal.timeout(1e9)}).then(() => n++); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "String(n)"), "102");
    collect(&mut p);
    assert_eq!(live_of("AbortSignal").0, 1, "остался только сигнал контроллера");
    assert_eq!(ev(&mut p, "c.abort(); String(c.signal.aborted)"), "true");
}
