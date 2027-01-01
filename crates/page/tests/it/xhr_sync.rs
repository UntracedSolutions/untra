#![forbid(unsafe_code)]
//! Синхронный `XMLHttpRequest` (Blink `kRequestSynchronously`, xml_http_request.cc `CreateRequest`,
//! `DispatchReadyStateChangeEvent`, `HandleRequestError`, `ThrowForLoadFailureIfNeeded`).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadError, LoadOptions, Page, Reply, Request, ResourceLoader, Response, ResponseTiming, RunLimits, Url};

/// `/slow` отвечает с другого потока через 100 мс, `/fail` — ошибка сети, прочее — `ok`;
/// `/gzip` и `/foo` — сжатый ответ: распакованный сетью и с неизвестной кодировкой (тело как есть).
struct Loader;

impl ResourceLoader for Loader {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_string();
        let slow = path == "/slow";
        let send = move || {
            if path == "/fail" {
                reply.send(Err(LoadError("отказ".into())));
                return;
            }
            let body = match path.as_str() {
                _ if request.method == "HEAD" => Vec::new(),
                "/slow" => b"slow".to_vec(),
                _ => b"ok".to_vec(),
            };
            let (encoding, length) = match path.as_str() {
                "/hundred" => (None, 100),
                "/gzip" => (Some("gzip"), 54),
                "/foo" => (Some("foo"), body.len()),
                _ => (None, body.len()),
            };
            let nav = encoding.map(|e| Box::new(ResponseTiming { decoded: e == "gzip", ..Default::default() }));
            reply.send(Ok(Response {
                nav,
                status: 200,
                status_text: "OK".into(),
                headers: vec![
                    ("Content-Type".into(), "text/plain".into()),
                    ("Content-Length".into(), length.to_string()),
                ]
                .into_iter()
                .chain(encoding.map(|e| ("Content-Encoding".into(), e.into())))
                .collect(),
                body,
                url: request.url,
                redirects: vec![],
                tainting: Default::default(),
            }));
        };
        if slow {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                send();
            });
        } else {
            send();
        }
    }
}

fn page() -> Page {
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/p.html").unwrap()),
        loader: Some(Arc::new(Loader)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    p
}

#[test]
fn sync_success_events_and_response() {
    let mut p = page();
    let r = p
        .evaluate(
            "const log = []; const x = new XMLHttpRequest(); x.open('GET', '/ok', false); \
             for (const t of ['readystatechange', 'loadstart', 'progress', 'load', 'loadend']) \
               x.addEventListener(t, () => log.push(t + ':' + x.readyState)); \
             x.send(); log.push('after:' + x.status + ':' + x.responseText); log.join(',')",
        )
        .expect("запрос");
    assert_eq!(r, "readystatechange:4,load:4,loadend:4,after:200:ok");
}

#[test]
fn sync_blocks_without_running_tasks() {
    let mut p = page();
    let r = p
        .evaluate(
            "const log = []; setTimeout(() => log.push('timer'), 0); Promise.resolve().then(() => log.push('micro')); \
             const x = new XMLHttpRequest(); x.open('GET', '/slow', false); x.send(); \
             log.push(x.responseText); log.join(',')",
        )
        .expect("запрос");
    assert_eq!(r, "slow");
}

#[test]
fn sync_network_error_throws_without_events() {
    let mut p = page();
    let r = p
        .evaluate(
            "const log = []; const x = new XMLHttpRequest(); x.open('GET', '/fail', false); \
             for (const t of ['readystatechange', 'error', 'loadend']) x.addEventListener(t, () => log.push(t)); \
             try { x.send(); log.push('no throw'); } catch (e) { log.push(e.name + ':' + e.message); } \
             log.push(x.readyState); log.join(',')",
        )
        .expect("запрос");
    assert_eq!(r, "NetworkError:Failed to execute 'send' on 'XMLHttpRequest': Failed to load 'https://a.test/fail'.,4");
}

#[test]
fn sync_blob_url_only_get() {
    let mut p = page();
    let r = p
        .evaluate(
            "const u = URL.createObjectURL(new Blob(['b'])); const x = new XMLHttpRequest(); x.open('POST', u, false); \
             try { x.send('a'); 'no throw' } catch (e) { e.name + ':' + e.message.endsWith(\"'GET' is the only method allowed for 'blob:' URLs.\") }",
        )
        .expect("запрос");
    assert_eq!(r, "NetworkError:true");
    let r = p
        .evaluate("const y = new XMLHttpRequest(); y.open('GET', u, false); y.send(); y.status + ':' + y.responseText")
        .expect("запрос");
    assert_eq!(r, "200:b");
}

/// Сверено с Chrome 157: у распакованного ответа длина неизвестна, при неизвестной кодировке
/// действует `Content-Length` (url_request_job.cc:516-533); заголовки видны в обоих случаях.
#[test]
fn total_of_encoded_response() {
    for (path, wire, total) in [("gzip", 54, "0/false"), ("foo", 2, "2/true")] {
        for (is_async, progress) in [(false, String::new()), (true, format!("progress:2/{total},"))] {
            let mut p = page();
            p.evaluate(&format!(
                "globalThis.log = []; const x = new XMLHttpRequest(); x.open('GET', '/{path}', {is_async}); \
                 for (const t of ['progress', 'load', 'loadend']) \
                   x.addEventListener(t, e => log.push(t + ':' + e.loaded + '/' + e.total + '/' + e.lengthComputable)); \
                 x.addEventListener('loadend', () => log.push(x.getResponseHeader('content-length'), x.getResponseHeader('content-encoding'))); \
                 x.send()"
            ))
            .expect("запрос");
            p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
            let r = p.evaluate("log.join(',')").expect("журнал");
            assert_eq!(r, format!("{progress}load:2/{total},loadend:2/{total},{wire},{path}"), "{path}, async {is_async}");
        }
    }
}

/// Сверено с Chrome 157: `total` берётся из ответа и без единого байта тела (xml_http_request.cc:1298
/// `DispatchProgressEventFromSnapshot`, `ResourceResponse::ExpectedContentLength`); распакованный
/// ответ длины не имеет и у `HEAD`.
#[test]
fn total_of_head_response() {
    for (path, total) in [("hundred", "100/true"), ("gzip", "0/false")] {
        for is_async in [false, true] {
            let mut p = page();
            p.evaluate(&format!(
                "globalThis.log = []; const x = new XMLHttpRequest(); x.open('HEAD', '/{path}', {is_async}); \
                 for (const t of ['progress', 'load', 'loadend']) \
                   x.addEventListener(t, e => log.push(t + ':' + e.loaded + '/' + e.total + '/' + e.lengthComputable)); \
                 x.send()"
            ))
            .expect("запрос");
            p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
            let r = p.evaluate("log.join(',')").expect("журнал");
            assert_eq!(r, format!("load:0/{total},loadend:0/{total}"), "{path}, async {is_async}");
        }
    }
}
