//! `EventSource` (HTML §9.2, Blink `event_source.cc`): `open`/`message`/именованные события,
//! повторное подключение с `Last-Event-ID`, `close()`, ошибки статуса и типа ответа, адрес.
//! Сеть — локальный загрузчик, который держит потоки ответов.
#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{BodySink, CacheMode, LoadError, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

/// `/ok*` — `200 text/event-stream`; `/plain` — `200 text/plain`; `/nocontent` — `204`;
/// `/latin` — `text/event-stream; charset=latin1`; `/glued*` — начало тела пришло с заголовками; тело держится (`sinks`), пока тест его не кончит.
#[derive(Default)]
struct Sse {
    /// Чем сразу кончается каждое тело.
    end: Option<Result<(), LoadError>>,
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
            "/plain" | "/gluedplain" => (200, "text/plain"),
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
            body: if path.starts_with("/glued") { b"data: a\n\ndata: b\n\n".to_vec() } else { Vec::new() },
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        });
        match &self.end {
            Some(end) => sink.finish(end.clone()),
            None => self.sinks.lock().unwrap().push((path, sink)),
        }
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

/// Прокачка до `done` или до простоя; срок — только предохранитель.
fn run_until(p: &mut Page, done: impl Fn() -> bool) {
    p.run_until_idle_or(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(30) }, &done);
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

/// Журнал страницы: тип `eventsource`, выдача куска и за ней его события — каждое своим изменением и до исхода, даже если сеть кончилась раньше
/// их разбора; без хранения тел событий нет.
#[test]
fn journal_keeps_events_before_the_outcome() {
    let loader = Arc::new(Sse::default());
    let mut p = page(&loader);
    p.set_keep_response_bodies(true);
    let watch = p.network_watch();
    let entry = |since: u64| watch.changes_since(since).1.into_iter().rfind(|e| e.url.ends_with("/ok"));
    let told = |since: u64| entry(since).map_or(vec![], |e| e.events.iter().map(|m| (m.event.clone(), m.id.clone(), m.data.clone(), m.received)).collect());
    let event = |e: &str, id: &str, data: &str, received: u64| (Some(e.to_string()), id.to_string(), data.to_string(), received);
    let chunk = |received: u64| (None, String::new(), String::new(), received);
    ev(&mut p, "globalThis.es = new EventSource('/ok'); es.addEventListener('foo', () => es.close()); 0");
    run_until(&mut p, || loader.count("/ok") == 1);
    let mut sink = loader.sink("/ok");
    sink.push(b"data: a\n\n".to_vec());
    run_until(&mut p, || told(0).len() == 2);
    assert_eq!(entry(0).unwrap().resource_type, "eventsource");
    assert_eq!(told(0), [chunk(9), event("message", "", "a", 9)]);
    let seen = watch.revision();
    sink.push(b"id: 7\ndata: b\n\n".to_vec());
    sink.finish(Ok(()));
    // Страница куска ещё не разобрала: исхода нет.
    assert_eq!(entry(0).unwrap().duration_ms, None);
    run_until(&mut p, || entry(seen).is_some_and(|e| e.duration_ms.is_some()));
    let end = entry(seen).unwrap();
    assert_eq!(told(seen), [chunk(24), event("message", "7", "b", 24)]);
    assert!(end.duration_ms.is_some() && end.failed.is_none(), "{end:?}");
    assert!(end.events[0].revision < watch.revision());

    // Тела не хранятся — событий в журнале нет.
    p.set_keep_response_bodies(false);
    assert!(told(0).is_empty());
    ev(&mut p, "es.close(); es = new EventSource('/ok'); es.onmessage = () => fetch('/seen'); 0");
    run_until(&mut p, || loader.count("/ok") == 2);
    loader.sink("/ok").push(b"data: c\n\n".to_vec());
    run_until(&mut p, || loader.count("/seen") == 1);
    assert_eq!(loader.count("/seen"), 1);
    assert!(told(0).is_empty());
}

/// Тело, пришедшее с заголовками, — в журнале один раз и раньше своих событий, даже если страница закрыла поток или ответ
/// отвергнут: Chrome отменяет загрузку отдельной задачей (`resource_loader.cc:478`, съёмка 157).
#[test]
fn journal_has_the_body_that_came_with_the_head() {
    for (path, script, want) in [
        ("/glued", "", &[None, Some("message"), Some("message")][..]),
        ("/glued", "es.onmessage = () => es.close();", &[None, Some("message")][..]),
        ("/glued", "es.onopen = () => es.close();", &[None][..]),
        ("/gluedplain", "", &[None][..]),
    ] {
        let loader = Arc::new(Sse::default());
        let mut p = page(&loader);
        p.set_keep_response_bodies(true);
        ev(&mut p, &format!("globalThis.es = new EventSource('{path}'); {script} 0"));
        let watch = p.network_watch();
        let entry = || watch.changes_since(0).1.into_iter().rfind(|e| e.url.ends_with(path));
        // Поток без `close()` открыт: простоя не будет.
        run_until(&mut p, || script.is_empty() && entry().is_some_and(|e| e.events.len() == want.len()));
        let entry = entry().unwrap();
        let events: Vec<_> = entry.events.iter().map(|m| (m.event.as_deref(), m.received)).collect();
        assert_eq!(events, want.iter().map(|e| (*e, 18)).collect::<Vec<_>>(), "{path} {script}");
    }
}

/// Страница бросила ответ: сеть кончилась раньше — исход её (тело целиком или обрыв), и после событий; иначе отмена
/// (съёмка 157: `close()` занятой страницы после обрыва — код обрыва без `canceled`).
#[test]
fn journal_outcome_of_a_dropped_response_follows_the_body() {
    for (path, script, events) in [
        ("/glued", "es.onopen = () => es.close();", 1),
        ("/glued", "es.onmessage = () => es.close();", 2),
        ("/gluedplain", "", 1),
    ] {
        for (end, failed) in [(Some(Ok(())), None), (Some(Err(LoadError("обрыв".into()))), Some("обрыв")), (None, Some("loader dropped the request"))] {
            let case = format!("{path} {script} {end:?}");
            let loader = Arc::new(Sse { end, ..Sse::default() });
            let mut p = page(&loader);
            p.set_keep_response_bodies(true);
            ev(&mut p, &format!("globalThis.es = new EventSource('{path}'); {script} 0"));
            run_until(&mut p, || false);
            // Загрузчик бросает отменённое тело.
            for (_, sink) in loader.sinks.lock().unwrap().drain(..).filter(|(p, _)| p == path) {
                assert!(sink.is_cancelled(), "{case}");
            }
            let e = p.network_log().into_iter().rfind(|e| e.url.ends_with(path)).unwrap();
            assert_eq!((e.events.len(), e.duration_ms.is_some()), (events, true), "{case}");
            assert_eq!(e.failed.as_deref(), failed, "{case}");
        }
    }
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
