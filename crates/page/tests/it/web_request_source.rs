#![forbid(unsafe_code)]
//! Источник запроса и флаг «use-CORS-preflight» доходят от `fetch()`/`XMLHttpRequest` до
//! загрузчика страницы (ADR 033): `fetch()` — `Fetch`, XHR — `Xhr`; флаг — у XHR со слушателями
//! `upload` и телом (Chrome 157, `./x chrome`: у `send(null)` и `GET` предварительного запроса
//! нет, у `send("")` — есть).

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, RequestSource, ResourceLoader, Response, RunLimits, Url};

#[derive(Default)]
struct Recorder {
    log: Mutex<Vec<Request>>,
}

impl ResourceLoader for Recorder {
    fn start(&self, request: Request, reply: Reply) {
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: "OK".into(),
            headers: vec![("Content-Length".into(), "0".into())],
            body: Vec::new(),
            url: request.url.clone(),
            redirects: vec![],
            tainting: Default::default(),
        }));
        self.log.lock().unwrap().push(request);
    }
}

const DOC: &str = "https://a.test/page.html";

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

/// Запросы, которые загрузчик получил от выражения `expr`.
fn requests(expr: &str) -> Vec<Request> {
    run(expr).0
}

/// Запросы от выражения `expr` и `String(globalThis.r)` после простоя страницы.
fn run(expr: &str) -> (Vec<Request>, String) {
    let rec = Arc::new(Recorder::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(rec.clone()),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    idle(&mut p);
    rec.log.lock().unwrap().clear();
    p.evaluate(expr).expect("выражение");
    idle(&mut p);
    let r = p.evaluate("String(globalThis.r)").expect("итог");
    (rec.log.lock().unwrap().clone(), r)
}

fn summary(r: &Request) -> (String, RequestSource, bool) {
    (r.url.path().to_string(), r.source, r.use_cors_preflight)
}

#[test]
fn fetch_is_fetch_with_author_headers() {
    let got = requests(
        "fetch('https://b.test/f', {headers: [['X-CSRF-Token', '1'], ['Authorization', 'x']]}); 0",
    );
    assert_eq!(got.len(), 1);
    assert_eq!(summary(&got[0]), ("/f".into(), RequestSource::Fetch, false));
    let names: Vec<&str> = got[0].headers.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["x-csrf-token", "authorization"]);
}

#[test]
fn xhr_source_and_upload_preflight_flag() {
    let expr = r#"
        const go = (m, path, body, up) => {
            const x = new XMLHttpRequest();
            x.open(m, 'https://b.test/' + path);
            if (up) x.upload.onprogress = () => {};
            x.setRequestHeader('X-CSRF-Token', '1');
            x.send(body);
        };
        go('POST', 'up', 'a', true);
        go('POST', 'no-listener', 'a', false);
        go('POST', 'null-body', null, true);
        go('POST', 'empty-body', '', true);
        go('GET', 'get', 'a', true);
        0"#;
    let got: Vec<_> = requests(expr).iter().map(summary).collect();
    let want = [("/up", true), ("/no-listener", false), ("/null-body", false), ("/empty-body", true), ("/get", false)];
    let want: Vec<_> = want.iter().map(|(p, f)| (p.to_string(), RequestSource::Xhr, *f)).collect();
    assert_eq!(got, want);
}

/// Blink `CreateRequest` (xml_http_request.cc:1022 → :1029): слушатели `upload` смотрятся после
/// `loadstart` у XHR. Chrome 157 (`./x chrome`): добавленный в `onloadstart` слушатель даёт
/// OPTIONS и события `upload`, снятый там — нет.
#[test]
fn upload_listeners_checked_after_loadstart() {
    let expr = r#"
        globalThis.r = [];
        const added = new XMLHttpRequest();
        added.open('POST', 'https://b.test/added');
        added.onloadstart = () => {
            added.upload.onloadstart = () => r.push('added:loadstart');
            added.upload.onload = () => r.push('added:load');
        };
        added.send('a');
        const removed = new XMLHttpRequest();
        removed.open('POST', 'https://b.test/removed');
        const f = () => r.push('removed:progress');
        removed.upload.addEventListener('progress', f);
        removed.onloadstart = () => removed.upload.removeEventListener('progress', f);
        removed.send('a');
        0"#;
    let (got, events) = run(expr);
    let got: Vec<_> = got.iter().map(summary).collect();
    let want = [("/added", true), ("/removed", false)];
    let want: Vec<_> = want.iter().map(|(p, f)| (p.to_string(), RequestSource::Xhr, *f)).collect();
    assert_eq!(got, want);
    assert_eq!(events, "added:loadstart,added:load");
}

/// Blink `upload_events_allowed_` (xml_http_request.cc:1040-1045): события `upload` идут и
/// слушателям, добавленным после `send()`, если запрос того же происхождения или с методом
/// либо заголовками не из CORS-safelist; ход отправки — только если `upload` был к `send()`.
/// Chrome 157 (`./x chrome`): `same`, `hdr`, `put` — `p+l+e`, `cross` и `lazy` — пусто.
#[test]
fn upload_events_allowed_for_late_listeners() {
    let expr = r#"
        globalThis.r = [];
        const go = (name, m, url, hdr, touch) => {
            const ev = [];
            const x = new XMLHttpRequest();
            x.open(m, url);
            if (hdr) x.setRequestHeader(hdr, '1');
            if (touch) x.upload;
            x.onloadend = () => r.push(name + ':' + ev.join('+'));
            x.send('a');
            x.upload.onprogress = () => ev.push('p');
            x.upload.onload = () => ev.push('l');
            x.upload.onloadend = () => ev.push('e');
        };
        go('same', 'POST', '/x', null, true);
        go('cross', 'POST', 'https://b.test/x', null, true);
        go('hdr', 'POST', 'https://b.test/x', 'X-Foo', true);
        go('put', 'PUT', 'https://b.test/x', null, true);
        go('lazy', 'POST', '/x', null, false);
        0"#;
    let (got, events) = run(expr);
    assert!(got.iter().all(|r| !r.use_cors_preflight));
    assert_eq!(events, "same:p+l+e,cross:,hdr:p+l+e,put:p+l+e,lazy:");
}
