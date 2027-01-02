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
    assert_eq!(names, ["X-CSRF-Token", "Authorization"]);
}

/// Заголовки первого запроса выражения: `Имя: значение`.
fn sent(expr: &str) -> Vec<String> {
    requests(expr).first().map(|r| r.headers.iter().map(|(n, v)| format!("{n}: {v}")).collect()).unwrap_or_default()
}

/// Написание имён страницы доходит до загрузчика, у одноимённых — первое (`FetchHeaderList::Append` и `Set`,
/// `fetch_header_list.cc:26-59`); объект `Headers` в `init` читается перебором, то есть строчными. Съёмка Chrome for
/// Testing 157 `ncx/fhc`: `f-uu`, `h-app-ul`, `arr`, `req`, `req-hdr`, `post-body`, `post-CT`, `xhr-ul`, `xhr-post`,
/// `xhr-post-ct`; `clone()`, `set` и `delete` — по исходникам.
#[test]
fn author_names_keep_page_spelling() {
    let cases: &[(&str, &[&str])] = &[
        ("fetch('/f', {headers: {'X-B': '1'}})", &["X-B: 1"]),
        ("(h => (h.append('X-B', '1'), h.append('x-b', '2'), fetch('/f', {headers: h})))(new Headers())", &["x-b: 1, 2"]),
        ("fetch('/f', {headers: [['X-B', '1'], ['x-b', '2'], ['X-C', '3']]})", &["X-B: 1", "X-B: 2", "X-C: 3"]),
        ("fetch(new Request(new Request('/f', {headers: {'X-B': '1'}})))", &["X-B: 1"]),
        ("fetch(new Request('/f', {headers: {'X-B': '1'}}).clone())", &["X-B: 1"]),
        ("(r => (r.headers.append('X-B', '1'), r.headers.append('x-b', '2'), fetch(r)))(new Request('/f'))", &["X-B: 1", "X-B: 2"]),
        ("(r => (r.headers.append('X-B', '1'), r.headers.set('x-b', '2'), fetch(r)))(new Request('/f'))", &["X-B: 2"]),
        ("(r => (r.headers.append('X-B', '1'), r.headers.delete('x-B'), r.headers.append('x-b', '2'), fetch(r)))(new Request('/f'))", &["x-b: 2"]),
        ("fetch('/f', {method: 'POST', body: 'a'})", &["Content-Type: text/plain;charset=UTF-8"]),
        ("fetch('/f', {method: 'POST', body: 'a', headers: {'CONTENT-TYPE': 'text/plain'}})", &["CONTENT-TYPE: text/plain"]),
        ("(x => (x.open('GET', '/f'), x.setRequestHeader('X-B', '1'), x.setRequestHeader('x-b', '2'), x.send()))(new XMLHttpRequest())", &["X-B: 1, 2"]),
        ("(x => (x.open('POST', '/f'), x.send('a')))(new XMLHttpRequest())", &["Content-Type: text/plain;charset=UTF-8"]),
        (
            "(x => (x.open('POST', '/f'), x.setRequestHeader('CONTENT-type', 'text/plain'), x.send('a')))(new XMLHttpRequest())",
            &["CONTENT-type: text/plain"],
        ),
    ];
    for (expr, want) in cases {
        assert_eq!(sent(&format!("{expr}; 0")), *want, "{expr}");
    }
}

/// `Content-Type` страницы в любом написании — один в запросе, имя её, `charset` у тела-строки исправлен на UTF-8:
/// `UpdateContentTypeAndCharset` берёт и ставит значение без учёта регистра имени (`xml_http_request.cc:1603-1616`).
/// Написание — съёмка `ncx/fhc`, `post-CT`; замена `charset` — по исходнику.
#[test]
fn xhr_content_type_is_single_in_any_case() {
    for name in ["content-type", "Content-Type", "CONTENT-type"] {
        let expr = format!(
            "(x => (x.open('POST', '/f'), x.setRequestHeader('{name}', 'text/plain;charset=windows-1251'), x.send('a')))(new XMLHttpRequest()); 0"
        );
        assert_eq!(sent(&expr), [format!("{name}: text/plain;charset=UTF-8")]);
    }
}

/// Охранники сравнивают имя без учёта регистра: запрещённые имена страницы не доходят до сети в любом написании.
#[test]
fn guards_ignore_name_case() {
    let names = "[['CoOkIe', 'a=1'], ['Set-Cookie', 'b=1'], ['X-HTTP-Method-Override', 'TRACE'], ['Sec-Foo', '1'], ['PROXY-X', '1'], ['X-Ok', '1']]";
    assert_eq!(sent(&format!("fetch('/f', {{headers: {names}}}); 0")), ["X-Ok: 1"]);
    assert_eq!(sent(&format!("(r => {{ for (const [n, v] of {names}) {{ r.headers.append(n, v); r.headers.set(n, v); }} fetch(r); }})(new Request('/f')); 0")), ["X-Ok: 1"]);
    assert_eq!(
        sent(&format!("(x => {{ x.open('GET', '/f'); for (const [n, v] of {names}) x.setRequestHeader(n, v); x.send(); }})(new XMLHttpRequest()); 0")),
        ["X-Ok: 1"]
    );
    assert_eq!(sent("fetch('/f', {mode: 'no-cors', headers: [['ACCEPT', 'a/b'], ['X-A', '1']]}); 0"), ["ACCEPT: a/b"]);
    let (_, r) = run(
        "const h = new Response(null, {headers: [['Set-Cookie', 'a'], ['SET-COOKIE2', 'b'], ['X-A', '1']]}).headers;
         h.append('sEt-cookie', 'c'); globalThis.r = JSON.stringify([...h]) + h.has('x-A') + h.get('X-a'); 0",
    );
    assert_eq!(r, "[[\"x-a\",\"1\"]]true1");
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
