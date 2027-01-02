//! Выделенные воркеры страницы (ADR 043 задача 5): поток и изолят на `new Worker`,
//! загрузка скрипта загрузчиком страницы (запрос `worker`, `same-origin`), `blob:` URL,
//! сообщения в обе стороны, `terminate()`, `close()`, ошибки скрипта и загрузки,
//! завершение потоков при уничтожении страницы.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use untra_page::{
    CredentialsMode, Destination, LoadOptions, Page, Reply, Request, RequestMode, ResourceLoader, Response, RunLimits,
    Url,
};

#[derive(Default)]
struct MemLoader {
    routes: HashMap<String, (&'static str, &'static str)>,
    log: Mutex<Vec<Request>>,
    /// Запросы на `…/hold/…` без ответа: проверка отмены.
    held: Mutex<Vec<(Url, Reply)>>,
}

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        self.log.lock().unwrap().push(request.clone());
        if request.url.path().contains("/hold/") {
            self.held.lock().unwrap().push((request.url, reply));
            return;
        }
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
        url: Some(Url::parse("https://a.test/dir/page.html").expect("URL")),
        profile: Some(Arc::new(profile)),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    idle(&mut p);
    (p, loader)
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

#[test]
fn echo_worker_over_loader() {
    let (mut p, loader) = load(&[(
        "https://a.test/dir/w.js",
        "text/javascript",
        "onmessage = e => postMessage([e.data + '!', location.href, navigator.userAgent, self.name].join('|'));",
    )]);
    ev(
        &mut p,
        "window.log = []; const w = new Worker('w.js', {name: 'n'});
         w.onmessage = e => log.push(e.data); w.postMessage('a'); w.postMessage('b');",
    );
    idle(&mut p);
    let ua = ev(&mut p, "navigator.userAgent");
    let want = format!("a!|https://a.test/dir/w.js|{ua}|n,b!|https://a.test/dir/w.js|{ua}|n");
    assert_eq!(ev(&mut p, "log.join()"), want);
    let reqs = loader.log.lock().unwrap();
    let r = reqs.iter().find(|r| r.url.as_str() == "https://a.test/dir/w.js").expect("запрос воркера");
    assert_eq!((r.destination, r.mode, r.credentials), (Destination::Worker, RequestMode::SameOrigin, CredentialsMode::SameOrigin));
    assert_eq!(r.initiator.as_deref(), Some("https://a.test"));
}

#[test]
fn blob_url_worker() {
    let (mut p, _) = load(&[]);
    ev(
        &mut p,
        "window.log = [];
         const u = URL.createObjectURL(new Blob(['postMessage(location.protocol + typeof importScripts); onmessage = e => postMessage(e.data * 2)'], {type: 'text/javascript'}));
         const w = new Worker(u); w.onmessage = e => log.push(e.data); w.onerror = e => log.push('error'); w.postMessage(21);",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "blob:function,42", "{:?}", p.errors().messages);
}

/// Окружение untra-web на потоке воркера: относительный URL разбирается от URL скрипта
/// воркера (`Request.url`), происхождение — из него же (`Request` того же происхождения
/// сохраняет `referrer` как есть).
#[test]
fn worker_relative_url_environment() {
    let (mut p, _) = load(&[(
        "https://a.test/dir/sub/w.js",
        "text/javascript",
        "postMessage([new Request('x').url, new Request('x', {referrer: '/r'}).referrer, self.origin].join('|'));",
    )]);
    ev(&mut p, "window.log = []; new Worker('sub/w.js').onmessage = e => log.push(e.data);");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join()"),
        "https://a.test/dir/sub/x|https://a.test/r|https://a.test",
        "{:?}",
        p.errors().messages
    );
}

#[test]
fn script_error_reaches_worker_and_owner() {
    let (mut p, _) = load(&[(
        "https://a.test/dir/e.js",
        "text/javascript",
        "self.onerror = (m, f, l) => { postMessage('self:' + m + ':' + l); };\nthrow new Error('boom');",
    )]);
    ev(
        &mut p,
        "window.log = []; const w = new Worker('e.js');
         w.onmessage = e => log.push(e.data);
         w.onerror = e => { log.push([e.constructor.name, e.message, e.filename, e.lineno, e.error, e.cancelable].join(':')); e.preventDefault(); };",
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join()"),
        "self:Uncaught Error: boom:2,ErrorEvent:Uncaught Error: boom:https://a.test/dir/e.js:2::true"
    );
}

#[test]
fn fetch_failure_is_plain_error() {
    let (mut p, _) = load(&[("https://a.test/dir/img.js", "image/png", "1")]);
    ev(
        &mut p,
        "window.log = []; for (const u of ['missing.js', 'img.js']) {
           new Worker(u).onerror = e => log.push(e.constructor.name + ':' + e.cancelable);
         }",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "Event:true,Event:true");
}

#[test]
fn terminate_stops_busy_worker() {
    let (mut p, _) = load(&[(
        "https://a.test/dir/busy.js",
        "text/javascript",
        "postMessage('start'); for (;;) {}",
    )]);
    ev(&mut p, "window.log = []; window.w = new Worker('busy.js'); w.onmessage = e => { log.push(e.data); w.terminate(); };");
    let t = Instant::now();
    while ev(&mut p, "log.join()") != "start" {
        assert!(t.elapsed() < Duration::from_secs(10), "нет сообщения воркера");
        idle(&mut p);
    }
    idle(&mut p);
    let t = Instant::now();
    drop(p);
    // Прерывание — через `FORCIBLE_TERMINATION_DELAY` (2 с), не раньше.
    assert!(t.elapsed() < Duration::from_secs(5), "поток воркера не вышел: {:?}", t.elapsed());
}

#[test]
fn close_inside_and_drop_with_live_workers() {
    let (mut p, _) = load(&[(
        "https://a.test/dir/c.js",
        "text/javascript",
        "onmessage = e => { postMessage(e.data); if (e.data === 'stop') { close(); postMessage('after'); } };",
    )]);
    ev(
        &mut p,
        "window.log = []; const w = new Worker('c.js'); w.onmessage = e => log.push(e.data);
         w.postMessage('a'); w.postMessage('stop'); w.postMessage('lost');
         window.idleWorker = new Worker('c.js');",
    );
    idle(&mut p);
    // `close()`: текущая задача доигрывает (её `postMessage` доходит), следующие — нет.
    assert_eq!(ev(&mut p, "log.join()"), "a,stop,after");
    let t = Instant::now();
    drop(p);
    assert!(t.elapsed() < Duration::from_secs(2), "простаивающий воркер не вышел сразу");
}

#[test]
fn import_scripts_errors_muted_cross_origin() {
    let (mut p, _) = load(&[
        (
            "https://a.test/dir/i.js",
            "text/javascript",
            "self.onerror = m => { postMessage(m); return true; };\nonmessage = e => importScripts(e.data);",
        ),
        ("https://a.test/dir/same.js", "text/javascript", "throw new Error('same');"),
        ("https://b.test/other.js", "text/javascript", "throw new Error('other');"),
    ]);
    ev(
        &mut p,
        "window.log = []; const w = new Worker('i.js'); w.onmessage = e => log.push(e.data);
         w.postMessage('same.js'); w.postMessage('https://b.test/other.js');",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "Uncaught Error: same,Script error.");
}

#[test]
fn data_url_worker_skips_mime_check_and_keeps_early_messages() {
    let (mut p, _) = load(&[]);
    ev(
        &mut p,
        "window.log = [];
         const w = new Worker('data:image/png,onmessage = e => postMessage(e.data + 1)');
         w.onmessage = e => log.push(e.data); w.onerror = () => log.push('error');
         w.postMessage(1); w.postMessage(2);",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "2,3");
}

/// `fetch()` воркера (ADR 043, `WindowOrWorkerGlobalScope`): относительный URL — от URL скрипта
/// воркера, запрос без назначения (`Sec-Fetch-Dest: empty`), режим `cors`, `Referer` — URL
/// скрипта (клиент запроса — воркер, не окно).
#[test]
fn worker_fetch_relative_url_and_request() {
    let (mut p, loader) = load(&[
        (
            "https://a.test/dir/sub/f.js",
            "text/javascript",
            "fetch('d.txt').then(r => r.text().then(t => postMessage([r.url, r.status, t].join('|'))), e => postMessage('ошибка ' + e));",
        ),
        ("https://a.test/dir/sub/d.txt", "text/plain", "данные"),
    ]);
    ev(&mut p, "window.log = []; new Worker('sub/f.js').onmessage = e => log.push(e.data);");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "https://a.test/dir/sub/d.txt|200|данные", "{:?}", p.errors().messages);
    let reqs = loader.log.lock().unwrap();
    let r = reqs.iter().find(|r| r.url.as_str() == "https://a.test/dir/sub/d.txt").expect("запрос fetch");
    assert_eq!((r.destination, r.mode, r.credentials), (Destination::Empty, RequestMode::Cors, CredentialsMode::SameOrigin));
    assert_eq!(r.referrer.as_deref(), Some("https://a.test/dir/sub/f.js"));
    assert_eq!(r.initiator.as_deref(), Some("https://a.test"));
}

/// `fetch()` воркера с сигналом: прерывание после вызова отклоняет промис причиной сигнала,
/// уже прерванный сигнал — отклонённый промис без запроса в сеть.
#[test]
fn worker_fetch_abort() {
    let (mut p, loader) = load(&[
        (
            "https://a.test/dir/a.js",
            "text/javascript",
            "const c = new AbortController();
             const a = fetch('late.txt', {signal: c.signal}); c.abort();
             const b = fetch('never.txt', {signal: AbortSignal.abort('stop')});
             Promise.allSettled([a, b]).then(r => postMessage(r.map(x => x.status + ':' + (x.reason?.name ?? x.reason)).join('|')));",
        ),
        ("https://a.test/dir/late.txt", "text/plain", "x"),
        ("https://a.test/dir/never.txt", "text/plain", "x"),
    ]);
    ev(&mut p, "window.log = []; new Worker('a.js').onmessage = e => log.push(e.data);");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "rejected:AbortError|rejected:stop", "{:?}", p.errors().messages);
    let reqs = loader.log.lock().unwrap();
    assert!(reqs.iter().all(|r| r.url.as_str() != "https://a.test/dir/never.txt"), "прерванный сигнал ушёл в сеть");
}

/// keepalive воркера обрывается с ним, как обычный запрос: браузерная фабрика keepalive
/// (`KeepAliveURLLoaderService::BindFactory`) есть только у кадра (crbug.com/1356128).
#[test]
fn worker_keepalive_ends_with_worker() {
    let (mut p, loader) = load(&[(
        "https://a.test/dir/k.js",
        "text/javascript",
        "fetch('hold/plain'); fetch('hold/kept', {method: 'POST', body: 'k', keepalive: true}); postMessage('started'); close();",
    )]);
    ev(&mut p, "window.log = []; new Worker('k.js').onmessage = e => log.push(e.data);");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "started");
    let t = Instant::now();
    loop {
        let held = loader.held.lock().unwrap();
        if held.len() == 2 && held.iter().all(|(_, r)| r.is_cancelled()) {
            break;
        }
        let state: Vec<_> = held.iter().map(|(u, r)| (u.path().to_string(), r.is_cancelled())).collect();
        drop(held);
        assert!(t.elapsed() < Duration::from_secs(5), "запросы воркера не отменены: {state:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Консоль воркера — делегат V8 как у страницы (`ToString` метки `count` исполняется, как в
/// Chrome), записи — в журнал страницы с номером воркера, без контекста страницы и аргументов.
#[test]
fn worker_console_in_page_log() {
    let (mut p, _) = load(&[(
        "https://a.test/dir/w.js",
        "text/javascript",
        "console.count({ toString() { postMessage('toString'); return 'L'; } }); console.log('w', 1); \
         console.clear(); console.warn('после');",
    )]);
    ev(&mut p, "window.log = []; console.log('страница'); new Worker('w.js').onmessage = e => log.push(e.data);");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "toString");
    // Сетевое сообщение о значке (`/favicon.ico` — 404) — не запись консоли воркера.
    let got: Vec<_> = p.console_log().into_iter().filter(|m| m.source != Some("network")).map(|m| (m.worker, m.kind, m.text, m.context.is_some())).collect();
    assert_eq!(
        got,
        [
            (None, Some("log"), "страница".to_string(), true),
            (Some(1), Some("clear"), "console.clear".to_string(), false),
            (Some(1), Some("warning"), "после".to_string(), false),
        ]
    );
    let last = p.console_log().last().unwrap().seq;
    assert_eq!(last, 6, "записи воркера до clear получили номера (1 — сообщение о значке)");
    assert_eq!(
        p.console_args(last).unwrap(),
        [untra_page::Remote::Value { kind: "string", json: "\"после\"".into() }]
    );
}

/// Хранилища консоли раздельны, как у Chrome (группа контекстов V8 у страницы и у каждого
/// воркера): тысяча записей страницы не вытесняют запись воркера.
#[test]
fn worker_console_own_storage() {
    let (mut p, _) = load(&[("https://a.test/dir/w.js", "text/javascript", "console.log('w')")]);
    ev(&mut p, "new Worker('w.js'); 0");
    idle(&mut p);
    ev(&mut p, "for (let i = 0; i < 1005; i++) console.log(i); 0");
    let log: Vec<_> = p.console_log().into_iter().filter(|m| m.source != Some("network")).collect();
    assert_eq!(log.len(), untra_page::CONSOLE_LOG_ENTRIES + 1);
    assert_eq!((log[0].worker, log[0].text.as_str()), (Some(1), "w"));
    assert_eq!(log[1].text, "5");
}

/// `self.trustedTypes` в выделенном воркере: настоящая фабрика (Blink `WorkerGlobalScope::GetTrustedTypes`),
/// один объект на глобал, `importScripts` принимает `TrustedScriptURL` и строку.
#[test]
fn worker_trusted_types() {
    let (mut p, _) = load(&[("https://a.test/i7.js", "text/javascript", "self.imp=7"), ("https://a.test/i8.js", "text/javascript", "self.imp2=8")]);
    ev(
        &mut p,
        r#"window.log = [];
         const src = `
          const log = [];
          log.push(typeof self.trustedTypes, self.trustedTypes === self.trustedTypes, String(self.trustedTypes));
          const p = self.trustedTypes.createPolicy('wp', {createScriptURL: s => s});
          const u = p.createScriptURL('https://a.test/i7.js');
          log.push(self.trustedTypes.isScriptURL(u), self.trustedTypes.isScriptURL('a'), self.trustedTypes.isHTML(u), String(u), u instanceof TrustedScriptURL);
          try { self.trustedTypes.createPolicy('default'); self.trustedTypes.createPolicy('default'); } catch (e) { log.push(e.name); }
          try { importScripts(u); log.push(self.imp); } catch (e) { log.push('E:' + e.name); }
          try { importScripts('https://a.test/i8.js'); log.push(self.imp2); } catch (e) { log.push('E2:' + e.name); }
          log.push(self.trustedTypes.emptyHTML === self.trustedTypes.emptyHTML, self.trustedTypes.defaultPolicy !== null);
          postMessage(log.join('|'));`;
         const w = new Worker(URL.createObjectURL(new Blob([src])));
         w.onmessage = e => log.push(e.data); w.onerror = e => log.push('error ' + e.message);"#,
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join()"),
        "object|true|[object TrustedTypePolicyFactory]|true|false|false|https://a.test/i7.js|true|TypeError|7|8|true|true",
        "{:?}",
        p.errors().messages
    );
}

/// `createPolicy` после `self.close()` в той же задаче не бросает (Blink проверяет только наличие
/// `GetExecutionContext()`); `postMessage` после `close()` не доставляется, поэтому исход — в консоли воркера.
#[test]
fn worker_trusted_types_create_policy_after_close() {
    let (mut p, _) = load(&[(
        "https://a.test/dir/w.js",
        "text/javascript",
        "self.close(); try { console.warn('ok:' + self.trustedTypes.createPolicy('x', {}).name); } catch (e) { console.warn('err:' + e.name); }",
    )]);
    ev(&mut p, "new Worker('w.js');");
    idle(&mut p);
    let got: Vec<_> = p.console_log().into_iter().filter(|m| m.worker.is_some()).map(|m| m.text).collect();
    assert_eq!(got, ["ok:x"]);
}

/// Политика подсказок запросов воркера: только `save-data`, а верхний уровень — инициатор (по нему сеть берёт раздел cookies
/// и кэша, и непрозрачным он стать не должен).
#[test]
fn worker_requests_allow_only_save_data() {
    let (mut p, loader) = load(&[
        (
            "https://a.test/c.js",
            "text/javascript",
            "importScripts('/i.js'); const x = new XMLHttpRequest(); x.open('GET', '/sync', false); x.send();
             fetch('/f'); import('/d.js'); new Worker('/n.js');",
        ),
        ("https://a.test/m.js", "text/javascript", "import '/s.js'; new EventSource('/e');"),
        ("https://a.test/i.js", "text/javascript", ""),
        ("https://a.test/d.js", "text/javascript", ""),
        ("https://a.test/s.js", "text/javascript", ""),
        ("https://a.test/n.js", "text/javascript", ""),
    ]);
    ev(&mut p, "new Worker('/c.js'); new Worker('/m.js', {type: 'module'}); fetch('/window');");
    idle(&mut p);
    let reqs = loader.log.lock().unwrap();
    let hints = |path: &str| {
        let r = reqs.iter().find(|r| r.url.path() == path).unwrap_or_else(|| panic!("нет запроса {path}"));
        r.client_hints.clone().unwrap_or_else(|| panic!("{path}: политики нет"))
    };
    for path in ["/c.js", "/i.js", "/sync", "/f", "/d.js", "/n.js", "/m.js", "/s.js", "/e"] {
        let h = hints(path);
        let allow: Vec<_> = h.allow.iter().map(|a| (a.name.as_str(), a.all)).collect();
        assert_eq!((h.top.as_str(), allow, h.enabled.len()), ("https://a.test", vec![("save-data", true)], 0), "{path}");
    }
    assert!(hints("/window").allow.iter().any(|a| a.name == "sec-ch-ua" && a.all));
}

/// Поток держат только синхронный XHR и `importScripts`; главный скрипт воркера грузит браузер, хотя поток его и ждёт.
#[test]
fn only_blocking_loads_are_synchronous() {
    let (mut p, loader) = load(&[
        (
            "https://a.test/c.js",
            "text/javascript",
            "importScripts('/i.js'); for (const a of [false, true]) { const x = new XMLHttpRequest(); x.open('GET', '/w-' + a, a); x.send(); }
             fetch('/f'); import('/d.js');",
        ),
        ("https://a.test/i.js", "text/javascript", ""),
        ("https://a.test/d.js", "text/javascript", ""),
    ]);
    ev(&mut p, "for (const a of [false, true]) { const x = new XMLHttpRequest(); x.open('GET', '/p-' + a, a); x.send(); } new Worker('/c.js');");
    idle(&mut p);
    let reqs = loader.log.lock().unwrap();
    let got: Vec<_> = ["/p-false", "/w-false", "/i.js", "/p-true", "/w-true", "/c.js", "/f", "/d.js"]
        .map(|path| (path, reqs.iter().find(|r| r.url.path() == path).unwrap_or_else(|| panic!("нет запроса {path}")).synchronous))
        .into_iter()
        .filter_map(|(path, s)| s.then_some(path))
        .collect();
    assert_eq!(got, ["/p-false", "/w-false", "/i.js"]);
}
