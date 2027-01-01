#![forbid(unsafe_code)]
//! Транспорт запросов аналитики (gtag, Vercel insights, MDN): проверки возможностей скрипта
//! (`'keepalive' in Request.prototype`) проходят, `fetch()` с `keepalive`, `no-cors` и телом доходит до
//! загрузчика как `Fetch`, `sendBeacon` остаётся своим источником (Blink `FetchManager`, `PingLoader`).

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{CredentialsMode, LoadOptions, Page, Reply, Request, RequestMode, RequestSource, ResourceLoader, Response, RunLimits, Tainting, Url};

#[derive(Default)]
struct Recorder {
    log: Mutex<Vec<Request>>,
}

impl ResourceLoader for Recorder {
    fn start(&self, request: Request, reply: Reply) {
        reply.send(Ok(Response {
            nav: None,
            status: 204,
            status_text: "No Content".into(),
            headers: vec![("Content-Length".into(), "0".into())],
            body: Vec::new(),
            url: request.url.clone(),
            redirects: vec![],
            tainting: if request.mode == RequestMode::NoCors { Tainting::Opaque } else { Tainting::Basic },
        }));
        self.log.lock().unwrap().push(request);
    }
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

/// Запросы к `/collect` от выражения и `String(globalThis.r)` после простоя страницы.
fn run(expr: &str) -> (Vec<Request>, String) {
    let rec = Arc::new(Recorder::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        loader: Some(rec.clone()),
        profile: Some(Arc::new(untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    idle(&mut p);
    p.evaluate(expr).expect("выражение");
    idle(&mut p);
    let r = p.evaluate("String(globalThis.r)").expect("итог");
    let log = rec.log.lock().unwrap().iter().filter(|r| r.url.path() == "/collect").cloned().collect();
    (log, r)
}

#[test]
fn keepalive_capability_checks_pass() {
    let (_, r) = run(
        "globalThis.r = ['keepalive' in Request.prototype, 'keepalive' in new Request('https://a.test/'), \
         typeof navigator.sendBeacon, typeof fetch, new Request('https://a.test/', {keepalive: true}).keepalive].join(); 0",
    );
    assert_eq!(r, "true,true,function,function,true");
}

#[test]
fn fetch_keepalive_no_cors_post_reaches_loader_as_fetch() {
    let (got, r) = run(
        "globalThis.r = 'pending'; fetch('https://b.test/collect?v=2', {method: 'POST', keepalive: true, mode: 'no-cors', \
         credentials: 'include', body: 'en=page_view'}).then(x => { globalThis.r = x.type + ':' + x.status; }, e => { globalThis.r = String(e); }); 0",
    );
    assert_eq!(got.len(), 1);
    let q = &got[0];
    assert_eq!((q.method.as_str(), q.source, q.mode, q.credentials), ("POST", RequestSource::Fetch, RequestMode::NoCors, CredentialsMode::Include));
    assert_eq!(q.body.as_deref(), Some(&b"en=page_view"[..]));
    assert_eq!(r, "opaque:0");
}

#[test]
fn send_beacon_keeps_its_own_source() {
    let (got, r) = run("globalThis.r = navigator.sendBeacon('https://b.test/collect', 'a=1'); 0");
    assert_eq!(r, "true");
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].method.as_str(), got[0].source, got[0].credentials), ("POST", RequestSource::Beacon, CredentialsMode::Include));
}
