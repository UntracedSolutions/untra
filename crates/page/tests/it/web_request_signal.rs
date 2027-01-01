//! `Request.signal` (Fetch, Blink `request.cc`): свой `AbortSignal` у каждого запроса, зависимый от
//! `init.signal` или сигнала входного `Request`; `clone()` — новый, зависимый от исходного;
//! `fetch(request)` прерывается сигналом запроса. Ожидания — WPT `fetch/api/abort/general.any.js`
//! (Chrome 157 проходит).
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Url};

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

fn page() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        loader: Some(Arc::new(Hi)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    idle(&mut p);
    p
}

#[test]
fn request_signal_follows_source() {
    let mut p = page();
    let cases = [
        ("r=new Request('/a'); [r.signal instanceof AbortSignal, r.signal===r.signal, r.signal.aborted].join()", "true,true,false"),
        ("c=new AbortController(); r=new Request('/a',{signal:c.signal}); [r.signal===c.signal, r.signal.aborted].join()", "false,false"),
        ("c.abort(new Error('e1')); [r.signal.aborted, r.signal.reason===c.signal.reason].join()", "true,true"),
        ("c=new AbortController(); r2=new Request(new Request('/a',{signal:c.signal})); c.abort(); r2.signal.aborted", "true"),
        ("a=new AbortController(); b=new AbortController(); r=new Request(new Request('/a',{signal:a.signal}),{signal:b.signal}); a.abort(); x=r.signal.aborted; b.abort(); [x, r.signal.aborted].join()", "false,true"),
        ("a=new AbortController(); a.abort(); r=new Request(new Request('/a',{signal:a.signal}),{signal:null}); r.signal.aborted", "false"),
        ("a=new AbortController(); r=new Request('/a',{signal:a.signal}); k=r.clone(); x=k.signal===r.signal; a.abort(); [x, k.signal.aborted, k.signal.reason===a.signal.reason].join()", "false,true,true"),
        ("a=new AbortController(); a.abort(); new Request('/a',{signal:a.signal}).clone().signal.aborted", "true"),
        ("r=new Request('/a',{signal:AbortSignal.abort()}); new Request(r,{method:'POST'}).signal.aborted", "true"),
    ];
    for (src, want) in cases {
        assert_eq!(ev(&mut p, src), want, "{src}");
    }
}

#[test]
fn fetch_follows_request_signal() {
    let mut p = page();
    ev(&mut p, "globalThis.out=[]; c=new AbortController(); fetch(new Request('/a',{signal:c.signal})).then(()=>out.push('ok'),e=>out.push(e.name)); c.abort(); 0");
    ev(&mut p, "c=new AbortController(); fetch(new Request('/a',{signal:c.signal}).clone()).then(()=>out.push('ok'),e=>out.push(e.name)); c.abort(); 0");
    ev(&mut p, "fetch(new Request('/a',{signal:AbortSignal.abort()}),{signal:null}).then(r=>r.text()).then(t=>out.push(t),e=>out.push(e.name)); 0");
    ev(&mut p, "r=new Request('/a',{method:'POST',body:'x',signal:AbortSignal.abort()}); fetch(r).catch(e=>out.push(e.name+':'+r.bodyUsed)); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "out.join()"), "AbortError,AbortError,AbortError:true,hi");
}

/// Сигнал запроса без источников прерван быть не может: непрочитанное тело ответа не держит
/// вызов незавершённым и цикл — занятым (агентский журнал сети ждёт простоя).
#[test]
fn unread_body_without_source_signal_is_idle() {
    let mut p = page();
    ev(&mut p, "fetch('/a'); fetch(new Request('/b')).then(r => r.clone()); 0");
    let lim = RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

/// Наблюдатель прерывания на настоящем сигнале — не работа цикла (Blink: алгоритм на сигнале —
/// не задача): непрочитанное тело не держит цикл занятым, а прерывание после этого всё так же
/// ошибкой отменяет тело.
#[test]
fn unread_body_with_signal_is_idle_and_abortable() {
    let mut p = page();
    ev(
        &mut p,
        "window.ac = new AbortController(); window.out = [];
         fetch('/a', {signal: ac.signal}).then(r => { window.r = r; out.push(r.status); }); 0",
    );
    let lim = RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    ev(&mut p, "ac.abort(); r.text().then(t => out.push(t), e => out.push(e.name)); 0");
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    assert_eq!(ev(&mut p, "out.join()"), "200,AbortError");
}
