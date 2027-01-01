//! Воркер, созданный в кадре, запрашивается от имени этого кадра: источник, `Referer` и
//! инициатор запроса скрипта берутся у вызвавшего окна, а не у страницы верхнего уровня
//! (Blink: клиент выборки скрипта воркера — контекст исполнения создателя).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

#[derive(Default)]
struct MemLoader {
    routes: HashMap<String, (&'static str, &'static str)>,
    log: Mutex<Vec<Request>>,
}

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        self.log.lock().unwrap().push(request.clone());
        let (status, ct, body) = match self.routes.get(request.url.as_str()) {
            Some((ct, body)) => (200, *ct, *body),
            None => (404, "text/html", ""),
        };
        reply.send(Ok(Response {
            nav: None,
            status,
            headers: vec![("Content-Type".into(), ct.into())],
            body: body.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
        }));
    }
}

fn load(routes: &[(&str, &'static str, &'static str)]) -> (Page, Arc<MemLoader>) {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let loader = Arc::new(MemLoader {
        routes: routes.iter().map(|(u, ct, b)| (u.to_string(), (*ct, *b))).collect(),
        ..Default::default()
    });
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/top/page.html").expect("URL")),
        profile: Some(Arc::new(profile)),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    idle(&mut p);
    (p, loader)
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const FRAME: &str = "https://b.test/f/frame.html";
const SCRIPT: &str = "https://b.test/f/w.js";

fn worker_request(loader: &MemLoader, url: &str) -> Vec<Request> {
    loader.log.lock().unwrap().iter().filter(|r| r.url.as_str() == url).cloned().collect()
}

fn embed(p: &mut Page) {
    ev(p, &format!("window.log = []; addEventListener('message', e => log.push(e.data)); const f = document.createElement('iframe'); f.src = '{FRAME}'; document.body.append(f);"));
    idle(p);
}

/// Кадр другого источника создаёт воркер со своего источника: создаётся, запрос — от кадра.
#[test]
fn frame_worker_requested_as_frame() {
    let (mut p, loader) = load(&[
        (FRAME, "text/html", "<!DOCTYPE html><script>const w = new Worker('w.js'); w.onmessage = e => parent.postMessage(e.data, '*'); w.onerror = () => parent.postMessage('error', '*');</script>"),
        (SCRIPT, "text/javascript", "postMessage(location.href + '|' + self.origin);"),
    ]);
    embed(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), format!("{SCRIPT}|https://b.test"), "{:?}", p.errors().messages);
    let reqs = worker_request(&loader, SCRIPT);
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].referrer.as_deref(), Some(FRAME));
    assert_eq!(reqs[0].initiator.as_deref(), Some("https://b.test"));
}

/// Кадр `srcdoc` наследует источник родителя: воркер от адреса родителя, реферер — адрес родителя.
#[test]
fn srcdoc_worker_requested_as_parent() {
    let (mut p, loader) = load(&[
        (
            FRAME,
            "text/html",
            "<!DOCTYPE html><iframe srcdoc=\"&lt;script&gt;const w = new Worker('w.js'); w.onmessage = e => top.postMessage(e.data, '*'); w.onerror = () => top.postMessage('error', '*');&lt;/script&gt;\"></iframe>",
        ),
        (SCRIPT, "text/javascript", "postMessage(self.origin);"),
    ]);
    embed(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "https://b.test", "{:?}", p.errors().messages);
    let reqs = worker_request(&loader, SCRIPT);
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].referrer.as_deref(), Some(FRAME));
    assert_eq!(reqs[0].initiator.as_deref(), Some("https://b.test"));
}

/// Вложенный воркер запрашивается от адреса воркера-создателя.
#[test]
fn nested_worker_requested_as_worker() {
    let (mut p, loader) = load(&[
        (FRAME, "text/html", "<!DOCTYPE html><script>const w = new Worker('w.js'); w.onmessage = e => parent.postMessage(e.data, '*');</script>"),
        (SCRIPT, "text/javascript", "const n = new Worker('n.js'); n.onmessage = e => postMessage(e.data);"),
        ("https://b.test/f/n.js", "text/javascript", "postMessage('nested');"),
    ]);
    embed(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "nested", "{:?}", p.errors().messages);
    let reqs = worker_request(&loader, "https://b.test/f/n.js");
    assert_eq!(reqs[0].referrer.as_deref(), Some(SCRIPT));
    assert_eq!(reqs[0].initiator.as_deref(), Some("https://b.test"));
}

/// Источник по-прежнему проверяется: кадр b.test не может создать воркер со скрипта a.test.
#[test]
fn frame_cross_origin_worker_still_blocked() {
    let (mut p, loader) = load(&[
        (FRAME, "text/html", "<!DOCTYPE html><script>try { new Worker('https://a.test/top/w.js'); parent.postMessage('создан', '*'); } catch (e) { parent.postMessage(e.name, '*'); }</script>"),
        ("https://a.test/top/w.js", "text/javascript", ""),
    ]);
    embed(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "SecurityError");
    assert!(worker_request(&loader, "https://a.test/top/w.js").is_empty());
}
