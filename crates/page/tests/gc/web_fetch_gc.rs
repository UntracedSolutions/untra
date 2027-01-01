//! `fetch` с сигналом при сборке мусора: завершённый вызов не держит ответ, пока жив
//! его `AbortController`. Идёт под `serial()`: счётчик живых объектов общий
//! на процесс.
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

fn responses(p: &mut Page) -> usize {
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    live_of("Response").0
}

#[test]
fn finished_fetch_releases_response() {
    let _serial = crate::serial();
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        loader: Some(Arc::new(Hi)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    idle(&mut p);
    assert_eq!(responses(&mut p), 0);

    // Ответ достижим из страницы — жив.
    ev(&mut p, "globalThis.c = new AbortController(); fetch('/a', {signal: c.signal}).then(r => globalThis.r = r); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "String(r.status)"), "200");
    assert_eq!(responses(&mut p), 1);
    // Ссылки страницы нет, сигнал жив и не прерван: ответ собирается.
    ev(&mut p, "globalThis.r = null; 0");
    assert_eq!(responses(&mut p), 0);
    assert_eq!(ev(&mut p, "c.abort(); String(c.signal.aborted)"), "true");
}
