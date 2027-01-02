//! `EventSource` (HTML §9.2, Blink `event_source.cc`): `open`/`message`/именованные события,
//! повторное подключение с `Last-Event-ID`, `close()`, ошибки статуса и типа ответа, адрес.
//! Сеть — локальный загрузчик, который держит потоки ответов.
#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{BodySink, CacheMode, LoadError, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

/// `/ok*` — `200 text/event-stream`; `/plain` — `200 text/plain`; `/nocontent` — `204`;
/// `/latin` — `text/event-stream; charset=latin1`; тело держится (`sinks`), пока тест его не кончит.
#[derive(Default)]
struct Sse {
    log: Mutex<Vec<Request>>,
    sinks: Mutex<Vec<(String, BodySink)>>,
}

impl Sse {
    /// Заголовки запросов к `path` по порядку.
    fn headers(&self, path: &str) -> Vec<Vec<(String, String)>> {
        let log = self.log.lock().unwrap();
        log.iter().filter(|r| r.url.path() == path).map(|r| r.headers.clone()).collect()
    }

    fn requests(&self, path: &str) -> Vec<Request> {
        self.log.lock().unwrap().iter().filter(|r| r.url.path() == path).cloned().collect()
    }

    fn count(&self, path: &str) -> usize {
        self.log.lock().unwrap().iter().filter(|r| r.url.path() == path).count()
    }

    /// Последнее тело запроса к `path`.
    fn sink(&self, path: &str) -> BodySink {
        let mut sinks = self.sinks.lock().unwrap();
        let i = sinks.iter().rposition(|(p, _)| p == path).expect("запрос есть");
        sinks.remove(i).1
    }
}

impl ResourceLoader for Sse {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_owned();
        self.log.lock().unwrap().push(request.clone());
        if path == "/favicon.ico" {
            return;
        }
        if path == "/cors" {
            reply.send(Err(LoadError("request blocked: CORS check: no single Access-Control-Allow-Origin".into())));
            return;
        }
        let (status, content_type) = match path.as_str() {
            "/plain" => (200, "text/plain"),
            "/nocontent" => (204, "text/event-stream"),
            "/latin" => (200, "text/event-stream; charset=latin1"),
            "/utf8" => (200, "text/event-stream; charset=UTF-8"),
            _ => (200, "text/event-stream"),
        };
        let sink = reply.stream(Response {
            nav: None,
            status,
            status_text: String::new(),
            headers: vec![("Content-Type".into(), content_type.into())],
            body: Vec::new(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        });
        self.sinks.lock().unwrap().push((path, sink));
    }
}

fn page(loader: &Arc<Sse>) -> Page {
    let opts = LoadOptions {
        url: Some(Url::parse("http://a.test/").expect("URL теста")),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка")
}

fn run(p: &mut Page, ms: u64) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(ms) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const LOG: &str = "globalThis.log = []; const note = (e) => log.push(e.type + (e.data !== undefined ? ':' + e.data : '') + (e.lastEventId ? '#' + e.lastEventId : '') + (e.origin ? '@' + e.origin : ''));";

#[test]
fn open_message_and_named_events() {
    let loader = Arc::new(Sse::default());
    let mut p = page(&loader);
    ev(&mut p, &format!("{LOG} globalThis.es = new EventSource('/ok'); es.onopen = note; es.onmessage = note; es.onerror = note; es.addEventListener('foo', note); 0"));
    assert_eq!(ev(&mut p, "es.readyState"), "0");
    run(&mut p, 100);
    assert_eq!(ev(&mut p, "es.readyState"), "1");
    let mut sink = loader.sink("/ok");
    sink.push(b"data: a\n\nevent: foo\nid: 7\ndata: b\ndata: c\n\n".to_vec());
    run(&mut p, 100);
    assert_eq!(ev(&mut p, "log.join('|')"), "open|message:a@http://a.test|foo:b\nc#7@http://a.test");
    assert_eq!(ev(&mut p, "[es.url, es.withCredentials, EventSource.CONNECTING, EventSource.OPEN, EventSource.CLOSED].join()"), "http://a.test/ok,false,0,1,2");
    // Запрос: из заголовков автора только `Accept` (иначе preflight); режим кэша `no-store` (сеть ставит
    // `Cache-Control`/`Pragma`); `Last-Event-ID` при первом подключении нет.
    let h = &loader.headers("/ok")[0];
    assert_eq!(h, &[("Accept".to_string(), "text/event-stream".to_string())]);
    assert_eq!(loader.requests("/ok")[0].cache, CacheMode::NoStore);
    assert!(loader.requests("/ok")[0].exempt_headers.is_empty());
    ev(&mut p, "es.close()");
    assert!(sink.is_cancelled());
    assert_eq!(ev(&mut p, "es.readyState"), "2");
}

#[test]
fn reconnects_with_last_event_id_and_retry() {
    let loader = Arc::new(Sse::default());
    let mut p = page(&loader);
    ev(&mut p, &format!("{LOG} globalThis.es = new EventSource('/ok'); es.onopen = note; es.onmessage = note; es.onerror = note; 0"));
    run(&mut p, 100);
    let sink = loader.sink("/ok");
    let mut s = sink;
    s.push(b"retry: 10\nid: 5\ndata: x\n\n".to_vec());
    run(&mut p, 100);
    // Поток кончился: `error`, снова `CONNECTING`.
    s.finish(Ok(()));
    run(&mut p, 5);
    assert_eq!(ev(&mut p, "log.join('|')"), "open|message:x#5@http://a.test|error");
    assert_eq!(ev(&mut p, "es.readyState"), "0");
    run(&mut p, 300);
    assert_eq!(loader.count("/ok"), 2);
    // `Last-Event-ID` — cors-exempt: не в заголовках автора (не вызывает preflight), режим кэша тот же.
    let r = &loader.requests("/ok")[1];
    assert_eq!(r.exempt_headers, [("Last-Event-ID".to_string(), "5".to_string())]);
    assert_eq!(r.headers, [("Accept".to_string(), "text/event-stream".to_string())]);
    assert_eq!(r.cache, CacheMode::NoStore);
    assert_eq!(ev(&mut p, "es.readyState"), "1");
    // `close()` в `error` не даёт подключиться снова.
    let mut s2 = loader.sink("/ok");
    ev(&mut p, "es.onerror = () => es.close()");
    s2.push(b"data: y\n\n".to_vec());
    s2.finish(Ok(()));
    run(&mut p, 300);
    assert_eq!(ev(&mut p, "es.readyState"), "2");
    assert_eq!(loader.count("/ok"), 2);
}

#[test]
fn wrong_mime_status_or_charset_fails_without_reconnect() {
    for path in ["/plain", "/nocontent", "/latin"] {
        let loader = Arc::new(Sse::default());
        let mut p = page(&loader);
        ev(&mut p, &format!("{LOG} globalThis.es = new EventSource('{path}'); es.onopen = note; es.onerror = note; 0"));
        run(&mut p, 200);
        assert_eq!(ev(&mut p, "log.join('|')"), "error", "{path}");
        assert_eq!(ev(&mut p, "es.readyState"), "2", "{path}");
        assert!(loader.sink(path).is_cancelled(), "{path}");
        run(&mut p, 200);
        assert_eq!(loader.count(path), 1, "{path}");
    }
    // `charset=UTF-8` допустим.
    let loader = Arc::new(Sse::default());
    let mut p = page(&loader);
    ev(&mut p, "globalThis.es = new EventSource('/utf8'); 0");
    run(&mut p, 100);
    assert_eq!(ev(&mut p, "es.readyState"), "1");
}

#[test]
fn constructor_resolves_url_and_with_credentials() {
    let loader = Arc::new(Sse::default());
    let mut p = page(&loader);
    assert_eq!(
        ev(&mut p, "const e = new EventSource('x/y?q=1', {withCredentials: true}); const r = [e.url, e.withCredentials, e.readyState].join(); e.close(); r"),
        "http://a.test/x/y?q=1,true,0"
    );
    assert_eq!(
        ev(&mut p, "try { new EventSource('http://'); 'no' } catch (e) { e.name + ': ' + e.message }"),
        "SyntaxError: Failed to construct 'EventSource': Cannot open an EventSource to 'http://'. The URL is invalid."
    );
    assert_eq!(ev(&mut p, "try { EventSource(''); } catch (e) { e.name }"), "TypeError");
    // Закрытый до подключения объект запроса не делает.
    run(&mut p, 100);
    assert_eq!(loader.count("/x/y"), 0);
}

#[test]
fn cors_denial_closes_without_reconnect() {
    let loader = Arc::new(Sse::default());
    let mut p = page(&loader);
    ev(&mut p, &format!("{LOG} globalThis.es = new EventSource('/cors'); es.onopen = note; es.onerror = note; 0"));
    run(&mut p, 400);
    assert_eq!(ev(&mut p, "log.join('|')"), "error");
    assert_eq!(ev(&mut p, "es.readyState"), "2");
    assert_eq!(loader.count("/cors"), 1);
}

#[test]
fn csp_denial_closes_without_reconnect() {
    let loader = Arc::new(Sse::default());
    let mut p = page(&loader);
    ev(
        &mut p,
        &format!(
            "{LOG} const m = document.createElement('meta'); m.httpEquiv = 'Content-Security-Policy'; m.content = \"connect-src 'none'\";
             document.head.append(m);
             globalThis.es = new EventSource('/ok'); es.onopen = note; es.onerror = note; 0"
        ),
    );
    run(&mut p, 400);
    assert_eq!(ev(&mut p, "log.join('|')"), "error");
    assert_eq!(ev(&mut p, "es.readyState"), "2");
    assert_eq!(loader.count("/ok"), 0);
    assert_eq!(ev(&mut p, "performance.getEntriesByType('resource').filter(e => e.name.endsWith('/ok')).length"), "1");
}

#[test]
fn document_unload_closes_the_stream() {
    let loader = Arc::new(Sse::default());
    let mut p = page(&loader);
    ev(
        &mut p,
        "globalThis.f = document.createElement('iframe'); document.body.appendChild(f); \
         globalThis.es = new f.contentWindow.EventSource('/ok'); 0",
    );
    run(&mut p, 100);
    assert_eq!(ev(&mut p, "es.readyState"), "1");
    let sink = loader.sink("/ok");
    ev(&mut p, "f.remove()");
    run(&mut p, 100);
    assert!(sink.is_cancelled());
    assert_eq!(ev(&mut p, "es.readyState"), "2");
    run(&mut p, 400);
    assert_eq!(loader.count("/ok"), 1);
}
