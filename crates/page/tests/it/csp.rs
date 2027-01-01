#![forbid(unsafe_code)]
//! Content-Security-Policy документа (ADR 106): перенос WPT `content-security-policy/connect-src`
//! (`xmlhttprequest`, `fetch`, `beacon`: `-allowed`, `-blocked`, `-redirect-to-blocked`),
//! `img-src` и `frame-src` с загрузчиком в памяти. Ожидания WPT — исход запроса (`onerror` и
//! `Pass`); дополнительно — запрещённый запрос не доходит до загрузчика (у Chrome его нет в
//! сети), текст консоли — `ReportViolationForCheckSource` Blink 157. Событие
//! `securitypolicyviolation` WPT — часть 2 ADR 106.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

const DOC: &str = "http://example.test/content-security-policy/connect-src/t.html";
const OTHER: &str = "http://www1.example.test/content-security-policy/support/fail.png";

#[derive(Clone)]
struct Route {
    headers: Vec<(&'static str, &'static str)>,
    body: &'static str,
    /// Ответ — после редиректа с этого URL на `to` (загрузчик исполняет редиректы сам).
    redirect_to: Option<&'static str>,
}

fn ok(content_type: &'static str, body: &'static str) -> Route {
    Route { headers: vec![("Content-Type", content_type)], body, redirect_to: None }
}

/// Загрузчик в памяти с журналом запрошенных URL.
struct MemLoader {
    routes: HashMap<String, Route>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push(request.url.to_string());
        let route = self.routes.get(request.url.as_str()).cloned().unwrap_or_else(|| ok("text/plain", "ok"));
        let (url, redirects) = match route.redirect_to {
            Some(to) => (Url::parse(to).unwrap(), vec![request.url.clone()]),
            None => (request.url.clone(), vec![]),
        };
        reply.send(Ok(Response {
            status: 200,
            headers: route.headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(),
            body: route.body.as_bytes().to_vec(),
            url,
            redirects,
            status_text: "OK".into(),
            tainting: Default::default(),
            nav: None,
        }));
    }
}

struct Run {
    page: Page,
    seen: Arc<Mutex<Vec<String>>>,
}

fn routes(doc: Route) -> HashMap<String, Route> {
    let redirect = Route { redirect_to: Some(OTHER), ..ok("text/plain", "FAIL") };
    [
        (DOC.to_string(), doc),
        ("http://example.test/common/redirect".to_string(), redirect),
        ("http://example.test/ok.txt".to_string(), ok("text/plain", "ok")),
        (OTHER.to_string(), ok("text/plain", "FAIL")),
    ]
    .into_iter()
    .collect()
}

fn opts(routes: HashMap<String, Route>, seen: &Arc<Mutex<Vec<String>>>) -> LoadOptions {
    LoadOptions {
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(Arc::new(MemLoader { routes, seen: seen.clone() })),
        // `navigator` — из профиля.
        profile: Some(Arc::new(
            untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля"),
        )),
        ..LoadOptions::DEFAULT
    }
}

/// Документ `html` (политика — в `meta` разметки).
fn load(html: &str) -> Run {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut page = Page::load_with(html.as_bytes(), opts(routes(ok("text/html", "")), &seen)).expect("загрузка");
    idle(&mut page);
    Run { page, seen }
}

/// Документ `html` с ресурсами `extra` (адрес от корня сайта — маршрут).
fn load_routes(html: &str, extra: &[(&str, Route)]) -> Run {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut routes = routes(ok("text/html", ""));
    routes.extend(extra.iter().map(|(path, r)| (format!("http://example.test{path}"), r.clone())));
    let mut page = Page::load_with(html.as_bytes(), opts(routes, &seen)).expect("загрузка");
    idle(&mut page);
    Run { page, seen }
}

/// Документ по сети с заголовками ответа `headers`.
fn load_with_headers(headers: Vec<(&'static str, &'static str)>, body: &'static str) -> Run {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let doc = Route { headers, body, redirect_to: None };
    let mut page = Page::load_url(Url::parse(DOC).unwrap(), opts(routes(doc), &seen)).expect("загрузка");
    idle(&mut page);
    Run { page, seen }
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

impl Run {
    /// Журнал `log(…)` страницы (как `logTest.sub.js` WPT).
    fn logs(&mut self) -> String {
        idle(&mut self.page);
        self.page.evaluate("String(globalThis.__log || [])").unwrap()
    }

    fn requested(&self, url: &str) -> bool {
        self.seen.lock().unwrap().iter().any(|u| u == url)
    }

    fn console(&self, level: &str) -> Vec<String> {
        self.page.console_log().into_iter().filter(|m| m.level == level).map(|m| m.text).collect()
    }
}

const LOG: &str = "<script>function log(m){(globalThis.__log=globalThis.__log||[]).push(m)}</script>";

fn doc(policy: &str, body: &str) -> String {
    format!(
        "<!DOCTYPE html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"{policy}\">{LOG}</head><body><script>{body}</script></body></html>"
    )
}

const CONNECT: &str = "connect-src 'self'; script-src 'self' 'unsafe-inline';";

/// `connect-src-xmlhttprequest-blocked.sub.html`.
#[test]
fn xhr_blocked() {
    let mut r = load(&doc(
        CONNECT,
        &format!(
            "try {{ var xhr = new XMLHttpRequest; xhr.open('GET', '{OTHER}', true); xhr.send(); \
             xhr.onload = function() {{ log('Fail') }}; xhr.onerror = function() {{ log('Pass') }}; }} catch (e) {{ log('Pass') }}"
        ),
    ));
    assert_eq!(r.logs(), "Pass");
    assert!(!r.requested(OTHER));
    assert_eq!(
        r.console("error"),
        [format!(
            "Connecting to '{OTHER}' violates the following Content Security Policy directive: \"connect-src 'self'\". The \
             action has been blocked."
        )]
    );
}

/// `connect-src-xmlhttprequest-allowed.sub.html`.
#[test]
fn xhr_allowed() {
    let mut r = load(&doc(
        CONNECT,
        "var xhr = new XMLHttpRequest; xhr.open('GET', '/ok.txt', true); xhr.onload = function() { log('Pass') }; \
         xhr.onerror = function() { log('Fail') }; xhr.send();",
    ));
    assert_eq!(r.logs(), "Pass");
    assert!(r.requested("http://example.test/ok.txt"));
    assert!(r.console("error").is_empty());
}

/// Запрет шага редиректа — отказ доступа, а не отмена (Blink `XMLHttpRequest::DidFail`:
/// `IsCancellation() && !IsAccessCheck()`): `error` и `status` 0, без `abort`; у синхронного —
/// `NetworkError` (съёмка Chrome 157).
#[test]
fn xhr_redirect_to_blocked_is_error_not_abort() {
    let mut r = load(&doc(
        CONNECT,
        "var x = new XMLHttpRequest; x.open('GET', '/common/redirect'); \
         for (const t of ['abort', 'error', 'load']) { x.addEventListener(t, () => log(t + ':' + x.status)); \
           x.upload.addEventListener(t, () => log('up.' + t)); } \
         x.onloadend = () => { const s = new XMLHttpRequest; s.open('GET', '/common/redirect', false); \
           try { s.send(); log('sent') } catch (e) { log(e.name + ':' + s.status) } }; x.send();",
    ));
    assert_eq!(r.logs(), "up.error,error:0,NetworkError:0");
}

/// `connect-src-xmlhttprequest-redirect-to-blocked.sub.html`: шаг редиректа на запрещённый
/// адрес — ошибка сети.
#[test]
fn xhr_redirect_to_blocked() {
    let mut r = load(&doc(
        CONNECT,
        "var xhr = new XMLHttpRequest; xhr.open('GET', '/common/redirect', true); \
         xhr.onload = function() { log(xhr.responseText == 'FAIL' ? 'FAIL' : 'PASS') }; \
         xhr.onerror = function() { log('PASS') }; xhr.send();",
    ));
    assert_eq!(r.logs(), "PASS");
    assert_eq!(r.console("error").len(), 1);
}

/// `connect-src-fetch-keepalive-blocked.sub.html` (без `keepalive` — тот же путь `fetch`).
#[test]
fn fetch_blocked() {
    let mut r = load(&doc(
        CONNECT,
        &format!("fetch('{OTHER}').then(() => log('FAIL'), e => log('PASS ' + e.name + ': ' + e.message));"),
    ));
    assert_eq!(r.logs(), "PASS TypeError: Failed to fetch");
    assert!(!r.requested(OTHER));
    // Сообщение CSP, затем `FetchLoaderBase::PerformNetworkError` (`fetch_manager.cc:1146`):
    // источник `javascript`.
    let log: Vec<_> = r.page.console_log().into_iter().map(|m| (m.source, m.level, m.text)).collect();
    assert_eq!(
        log,
        [
            (
                Some("security"),
                "error",
                format!(
                    "Connecting to '{OTHER}' violates the following Content Security Policy directive: \"connect-src \
                     'self'\". The action has been blocked."
                )
            ),
            (
                Some("javascript"),
                "error",
                format!(
                    "Fetch API cannot load {OTHER}. Refused to connect because it violates the document's Content \
                     Security Policy."
                )
            ),
        ]
    );
}

/// `connect-src-beacon-blocked.sub.html`: запрос не уходит.
#[test]
fn beacon_blocked() {
    let mut r = load(&doc(CONNECT, &format!("log(String(navigator.sendBeacon('{OTHER}', 'x')));")));
    assert_eq!(r.logs(), "true");
    assert!(!r.requested(OTHER));
    assert_eq!(r.console("error").len(), 1);
}

/// `img-src-none-blocks.html`: `img-src 'none'` — событие `error`, запроса нет.
#[test]
fn img_src_none_blocks() {
    let mut r = load(&doc(
        "img-src 'none'; script-src 'unsafe-inline'",
        "var i = new Image(); i.onload = function() { log('FAIL') }; i.onerror = function() { log('PASS') }; \
         i.src = '/ok.png'; document.body.appendChild(i);",
    ));
    assert_eq!(r.logs(), "PASS");
    assert!(!r.requested("http://example.test/ok.png"));
    // Значок вкладки после `load` — тоже `img-src` (контекст FAVICON, `content_security_policy.cc:839`).
    assert_eq!(
        r.console("error"),
        [
            "Loading the image 'http://example.test/ok.png' violates the following Content Security Policy directive: \
             \"img-src 'none'\". The action has been blocked.",
            "Loading the image 'http://example.test/favicon.ico' violates the following Content Security Policy directive: \
             \"img-src 'none'\". The action has been blocked."
        ]
    );
    assert!(!r.requested("http://example.test/favicon.ico"));
}

/// Заголовок ответа: `default-src` — fallback `connect-src` с заметкой в тексте; report-only
/// — только сообщение уровня `info`.
#[test]
fn header_policies() {
    let mut r = load_with_headers(
        vec![
            ("Content-Type", "text/html"),
            ("Content-Security-Policy", "default-src 'self' 'unsafe-inline'"),
            ("Content-Security-Policy-Report-Only", "img-src 'none'"),
        ],
        "<!DOCTYPE html><script>function log(m){(globalThis.__log=globalThis.__log||[]).push(m)}\
         fetch('http://www1.example.test/content-security-policy/support/fail.png').catch(() => log('blocked'));\
         var i = new Image(); i.src = '/ok.txt';</script>",
    );
    assert_eq!(r.logs(), "blocked");
    assert!(r.requested("http://example.test/ok.txt"));
    assert_eq!(
        r.console("error"),
        [
            format!(
                "Connecting to '{OTHER}' violates the following Content Security Policy directive: \"default-src 'self' \
                 'unsafe-inline'\". Note that 'connect-src' was not explicitly set, so 'default-src' is used as a \
                 fallback. The action has been blocked."
            ),
            format!(
                "Fetch API cannot load {OTHER}. Refused to connect because it violates the document's Content Security \
                 Policy."
            )
        ]
    );
    let report_only = |u: &str| {
        format!(
            "Loading the image '{u}' violates the following Content Security Policy directive: \"img-src 'none'\". The \
             policy is report-only, so the violation has been logged but no further action has been taken."
        )
    };
    assert_eq!(
        r.console("info"),
        [report_only("http://example.test/ok.txt"), report_only("http://example.test/favicon.ico")]
    );
    assert!(r.requested("http://example.test/favicon.ico"));
}

/// `meta` вне `head` и report-only в `meta` — политика не действует, сообщение консоли
/// (Blink `HttpEquiv::ProcessHttpEquivContentSecurityPolicy`).
#[test]
fn meta_ignored_outside_head() {
    let mut r = load(&format!(
        "<!DOCTYPE html><html><head><meta http-equiv=\"Content-Security-Policy-Report-Only\" content=\"img-src 'none'\">\
         {LOG}</head><body><meta http-equiv=\"Content-Security-Policy\" content=\"connect-src 'none'\">\
         <script>fetch('/ok.txt').then(() => log('PASS'));</script></body></html>"
    ));
    assert_eq!(r.logs(), "PASS");
    assert_eq!(
        r.console("error"),
        [
            "The report-only Content Security Policy 'img-src 'none'' was delivered via a <meta> element, which is \
             disallowed. The policy has been ignored.",
            "The Content Security Policy 'connect-src 'none'' was delivered via a <meta> element outside the document's \
             <head>, which is disallowed. The policy has been ignored.",
        ]
    );
}

/// `frame-src`: навигация кадра не уходит в сеть, текст — сетевой (`network::ErrorMessage`).
#[test]
fn frame_src_blocked() {
    let mut r = load(&doc(
        "frame-src 'self'; script-src 'unsafe-inline'",
        &format!("var f = document.createElement('iframe'); f.src = '{OTHER}'; document.body.appendChild(f);"),
    ));
    r.logs();
    assert!(!r.requested(OTHER));
    assert_eq!(
        r.console("error"),
        [format!(
            "Framing '{OTHER}' violates the following Content Security Policy directive: \"frame-src 'self'\". The \
             request has been blocked.\n"
        )]
    );
}

const JS: &str = "text/javascript";

fn head(policy: &str, rest: &str) -> String {
    format!("<!DOCTYPE html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"{policy}\">{LOG}{rest}</head><body></body></html>")
}

/// `script-src 'nonce-x' 'strict-dynamic'`: модуль с `nonce` и его статический импорт (потомок
/// наследует `nonce` корня, Blink `ModuleTreeLinker::FetchDescendants`) и `modulepreload` с
/// `nonce` загружены; модуль от разборщика без `nonce` — запрещён.
#[test]
fn module_nonce_strict_dynamic() {
    let mut r = load_routes(
        &head(
            "script-src 'nonce-x' 'strict-dynamic' 'unsafe-inline'",
            "<link rel=modulepreload nonce=x href=/c.js><script type=module nonce=x src=/a.js></script>\
             <script type=module src=/d.js></script>",
        ),
        &[
            ("/a.js", ok(JS, "import './b.js'; log('a');")),
            ("/b.js", ok(JS, "log('b');")),
            ("/c.js", ok(JS, "")),
            ("/d.js", ok(JS, "log('d');")),
        ],
    );
    assert_eq!(r.logs(), "b,a");
    for u in ["a", "b", "c"] {
        assert!(r.requested(&format!("http://example.test/{u}.js")), "{u}.js");
    }
    assert!(!r.requested("http://example.test/d.js"));
    assert_eq!(
        r.console("error"),
        [
            "Loading the script 'http://example.test/d.js' violates the following Content Security Policy directive: \
             \"script-src 'nonce-x' 'strict-dynamic' 'unsafe-inline'\". Note that 'script-src-elem' was not explicitly \
             set, so 'script-src' is used as a fallback. The action has been blocked."
        ]
    );
}

/// Потомок модуля проверяется с `nonce` корня (HTML «descendant script fetch options»): чужой
/// источник при `script-src 'self' 'nonce-x'` — разрешён под корнем с `nonce`, запрещён под
/// корнем без него (корень пропущен по `'self'`).
#[test]
fn module_descendant_inherits_nonce() {
    let mut r = load_routes(
        &head(
            "script-src 'self' 'nonce-x' 'unsafe-inline'",
            "<script type=module nonce=x src=/a.js></script><script type=module src=/e.js></script>",
        ),
        &[
            ("/a.js", ok(JS, "import 'http://www1.example.test/b.js';")),
            ("/e.js", ok(JS, "import 'http://www1.example.test/f.js';")),
        ],
    );
    r.logs();
    assert!(r.requested("http://www1.example.test/b.js"));
    assert!(r.requested("http://example.test/e.js"));
    assert!(!r.requested("http://www1.example.test/f.js"));
    assert_eq!(r.console("error").len(), 1);
}

/// `style-src 'nonce-x'`: `link rel=stylesheet` с `nonce` загружен (Blink `LinkLoader::LoadStylesheet`:
/// `nonce` элемента), без `nonce` — запрещён.
#[test]
fn stylesheet_nonce() {
    let css = "text/css";
    let mut r = load_routes(
        &head("style-src 'nonce-x'", "<link rel=stylesheet nonce=x href=/s.css><link rel=stylesheet href=/t.css>"),
        &[("/s.css", ok(css, "")), ("/t.css", ok(css, ""))],
    );
    r.logs();
    assert!(r.requested("http://example.test/s.css"));
    assert!(!r.requested("http://example.test/t.css"));
    assert_eq!(
        r.console("error"),
        [
            "Loading the stylesheet 'http://example.test/t.css' violates the following Content Security Policy directive: \
             \"style-src 'nonce-x'\". Note that 'style-src-elem' was not explicitly set, so 'style-src' is used as a \
             fallback. The action has been blocked."
        ]
    );
}

/// `nonce` действует и на шаге редиректа (Blink `ResourceLoader::WillFollowRedirect` проверяет с
/// теми же `ResourceLoaderOptions`): перенаправленная таблица с `nonce` применена.
#[test]
fn stylesheet_nonce_redirect() {
    let moved = Route { redirect_to: Some("http://example.test/moved.css"), ..ok("text/css", "p{}") };
    let link = "<link rel=stylesheet nonce=x href=/r.css onload=log('load') onerror=log('error')>";
    let mut r = load_routes(&head("style-src 'nonce-x'", link), &[("/r.css", moved)]);
    assert_eq!(r.logs(), "load");
    assert!(r.console("error").is_empty());
}

/// Консоль CSP — у окна страницы (на потоке одна среда — страницы по очереди): сообщения кадра
/// — в консоль страницы, закрытая страница не уносит приёмник следующей.
#[test]
fn console_per_page() {
    let fetch = format!("fetch('{OTHER}').catch(() => log('blocked'));");
    let mut a = load(&doc(CONNECT, &fetch));
    assert_eq!(a.logs(), "blocked");
    assert_eq!(a.console("error").len(), 2);
    drop(a);
    let mut b = load(&format!(
        "{LOG}<iframe srcdoc=\"<head><meta http-equiv=Content-Security-Policy content=&quot;connect-src 'none'&quot;>\
         </head><script>fetch('/ok.txt').catch(() => parent.log('frame'))</script>\"></iframe>"
    ));
    assert_eq!(b.logs(), "frame");
    assert_eq!(
        b.console("error"),
        [
            "Connecting to 'http://example.test/ok.txt' violates the following Content Security Policy directive: \
             \"connect-src 'none'\". The action has been blocked.",
            "Fetch API cannot load http://example.test/ok.txt. Refused to connect because it violates the document's \
             Content Security Policy."
        ]
    );
    b.page.evaluate("fetch('/ok.txt').then(() => log('top'))").unwrap();
    assert_eq!(b.logs(), "frame,top");
}

/// Память пустой страницы: без политик CSP кадровое состояние окна (`WindowFrames`) не
/// создаётся; политика в `meta` — создаёт.
#[test]
fn empty_page_no_frames_state() {
    let before = untra_dom::window_frames_for_testing();
    let r = load("<!DOCTYPE html><html><head></head><body></body></html>");
    assert_eq!(untra_dom::window_frames_for_testing(), before);
    drop(r);
    let r = load(&doc(CONNECT, ""));
    assert_eq!(untra_dom::window_frames_for_testing(), before + 1);
    drop(r);
}

/// Источник записи консоли: блокировка CSP — сообщение браузера `Security`/`error` (Blink
/// `LogToConsole`, `kSecurity`; CDP `Log.entryAdded`), `console.error` страницы — `ConsoleApi`;
/// порядок записей сохраняется, обёртка `console.error` страницы сообщение CSP не видит.
#[test]
fn console_source_security() {
    use untra_page::ConsoleSource;
    let mut r = load(&doc(
        CONNECT,
        &format!(
            "var real = console.error; console.error('a'); console.error = function() {{ log('wrapped') }}; \
             fetch('{OTHER}').catch(() => {{}}); console.error = real; console.error('b');"
        ),
    ));
    assert_eq!(r.logs(), "");
    let log: Vec<_> = r.page.console_log().into_iter().map(|m| (m.source, m.level, m.kind, m.text, m.url, m.request)).collect();
    let blocked = format!(
        "Connecting to '{OTHER}' violates the following Content Security Policy directive: \"connect-src 'self'\". The \
         action has been blocked."
    );
    let fetch = format!(
        "Fetch API cannot load {OTHER}. Refused to connect because it violates the document's Content Security Policy."
    );
    assert_eq!(
        log,
        [
            (None, "error", Some("error"), "a".to_string(), None, None),
            (Some("security"), "error", None, blocked, None, None),
            (Some("javascript"), "error", None, fetch, None, None),
            (None, "error", Some("error"), "b".to_string(), None, None),
        ]
    );
    assert_eq!(ConsoleSource::Security.log_name(), Some("security"));
    assert_eq!(ConsoleSource::ConsoleApi.log_name(), None);
}

/// `data:` подресурсы проверяются CSP до разбора (Blink `BaseFetchContext::CheckCSPForRequest`
/// раньше короткого пути `data:`, `base_fetch_context.cc:280`/`:322`): изображение, таблица
/// стилей и шрифт без схемы `data:` в списке источников запрещены, с ней — разрешены.
#[test]
fn data_subresources_csp() {
    const LOADS: &str = "<style>@font-face { font-family: f; src: url(data:font/woff2;base64,AAAA) }</style>\
         <script>function log(m){(globalThis.__log=globalThis.__log||[]).push(m)}\
         var i = new Image(); i.onerror = function() { log('img error') }; \
         i.src = 'data:image/gif;base64,R0lGODlhAQABAAAAACH5BAEKAAEALAAAAAABAAEAAAICTAEAOw=='; \
         var l = document.createElement('link'); l.rel = 'stylesheet'; l.href = 'data:text/css,p{}'; \
         l.onload = function() { log('css load') }; l.onerror = function() { log('css error') }; \
         document.head.appendChild(l);</script>";
    let page = |policy: &str| {
        format!("<!DOCTYPE html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"{policy}\">{LOADS}</head><body><p style='font-family: f'>x</p></body></html>")
    };
    let mut r = load(&page("img-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self'; script-src 'unsafe-inline'"));
    let mut logs: Vec<String> = r.logs().split(',').map(str::to_owned).collect();
    logs.sort();
    assert_eq!(logs, ["css error", "img error"]);
    let mut errors = r.console("error");
    errors.sort();
    let kinds = ["font", "image", "stylesheet"];
    assert_eq!(errors.len(), kinds.len(), "{errors:?}");
    for (e, kind) in errors.iter().zip(kinds) {
        assert!(e.starts_with(&format!("Loading the {kind} 'data:")), "{e}");
        assert!(e.ends_with("The action has been blocked."), "{e}");
    }
    drop(r);
    let mut r = load(&page(
        "img-src 'self' data:; style-src 'self' 'unsafe-inline' data:; font-src data:; script-src 'unsafe-inline'",
    ));
    assert!(r.logs().contains("css load"));
    assert_eq!(r.console("error"), Vec::<String>::new());
}

/// `worker-src` (Blink `AbstractWorker::CheckAllowedByCSPForNoThrow`, `abstract_worker.cc:98`,
/// `kNoThrowForCSPBlockedWorker` включён): запрет — без исключения, событие `error` задачей,
/// запроса скрипта нет.
#[test]
fn worker_src_blocked() {
    let body = "try { var w = new Worker('/w.js'); w.onerror = function() { log('error') }; log('created') } \
                catch (e) { log('threw') }";
    let mut r = load_routes(&doc("worker-src 'none'; script-src 'unsafe-inline'", body), &[("/w.js", ok(JS, ""))]);
    assert_eq!(r.logs(), "created,error");
    assert!(!r.requested("http://example.test/w.js"));
    assert_eq!(
        r.console("error"),
        [
            "Creating a worker from 'http://example.test/w.js' violates the following Content Security Policy directive: \
             \"worker-src 'none'\". The action has been blocked."
        ]
    );
    drop(r);
    let mut r = load_routes(&doc("worker-src 'self'; script-src 'unsafe-inline'", body), &[("/w.js", ok(JS, ""))]);
    assert_eq!(r.logs(), "created");
    assert!(r.requested("http://example.test/w.js"));
}

/// `'strict-dynamic'`: `link rel=preload` от разборщика — `kParserInserted` (`link_loader.cc:136`),
/// запрещён; вставленный скриптом с `nonce` — разрешён.
#[test]
fn preload_parser_inserted_strict_dynamic() {
    let mut r = load_routes(
        "<!DOCTYPE html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'nonce-x' \
         'strict-dynamic'\"><link rel=preload as=script href=/p.js><script nonce=x>var l = document.createElement('link'); \
         l.rel = 'preload'; l.as = 'script'; l.href = '/q.js'; document.head.appendChild(l);</script></head></html>",
        &[("/p.js", ok(JS, "")), ("/q.js", ok(JS, ""))],
    );
    r.logs();
    assert!(!r.requested("http://example.test/p.js"));
    assert!(r.requested("http://example.test/q.js"));
    assert_eq!(
        r.console("error"),
        [
            "Loading the script 'http://example.test/p.js' violates the following Content Security Policy directive: \
             \"script-src 'nonce-x' 'strict-dynamic'\". Note that 'script-src-elem' was not explicitly set, so \
             'script-src' is used as a fallback. The action has been blocked."
        ]
    );
}

/// Report-only в двух заголовках — две политики, каждая сообщает о своём (`info`), запросы не
/// запрещены.
#[test]
fn report_only_multiple_headers() {
    let mut r = load_with_headers(
        vec![
            ("Content-Type", "text/html"),
            ("Content-Security-Policy-Report-Only", "connect-src 'none'"),
            ("Content-Security-Policy-Report-Only", "img-src 'none'"),
        ],
        "<!DOCTYPE html><script>fetch('/ok.txt'); var i = new Image(); i.src = '/i.png';</script>",
    );
    r.logs();
    assert!(r.requested("http://example.test/ok.txt"));
    assert!(r.requested("http://example.test/i.png"));
    assert_eq!(r.console("error"), Vec::<String>::new());
    let info = r.console("info");
    let tail = "The policy is report-only, so the violation has been logged but no further action has been taken.";
    assert_eq!(
        info[..2],
        [
            format!(
                "Connecting to 'http://example.test/ok.txt' violates the following Content Security Policy directive: \
                 \"connect-src 'none'\". {tail}"
            ),
            format!(
                "Loading the image 'http://example.test/i.png' violates the following Content Security Policy directive: \
                 \"img-src 'none'\". {tail}"
            ),
        ]
    );
}

/// `<style>` документа из XHR (`responseType = 'document'`): политика — окна, чей
/// `XMLHttpRequest` его создал. Ожидания сняты с Chrome 157.
#[test]
fn xhr_document_inline_style() {
    const BODY: &str = "<!DOCTYPE html><html><head></head><body><style>b{}</style><style nonce=ok>b{}</style></body></html>";
    let run = |policy: &str| {
        let html = doc(
            policy,
            "const v=x=>x.sheet?'S':String(x.sheet),get=(w,k)=>{const x=new w.XMLHttpRequest;x.open('GET','http://example.test/x.html');\
             x.responseType='document';x.onload=()=>{const d=x.response,s=d.createElement('style');s.textContent='q{}';d.head.append(s);\
             log(k+[...d.querySelectorAll('style')].map(v)+' '+d.styleSheets.length)};x.send()};\
             get(window,'main ');const i=document.body.appendChild(document.createElement('iframe')),m=i.contentDocument.createElement('meta');\
             m.httpEquiv='Content-Security-Policy';m.content=\"style-src 'nonce-ok'\";i.contentDocument.head.append(m);get(i.contentWindow,'frame ')",
        );
        let mut r = load_routes(&html, &[("/x.html", ok("text/html", BODY))]);
        r.page.evaluate("__log.sort().reverse().join('|')").unwrap()
    };
    // Кадр `about:blank` у Chrome берёт и политику родителя — наследование за нами (долг ADR 106).
    assert!(run("style-src 'self'").starts_with("main null,null,null 0|"));
    assert_eq!(run("img-src 'self'"), "main S,S,S 3|frame null,null,S 1");
}
