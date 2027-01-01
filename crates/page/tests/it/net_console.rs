//! Сетевые сообщения консоли (Blink `FrameConsole::ReportResourceResponseReceived` и
//! `FrameConsole::DidFailLoading`): ответ от 400 и сетевой отказ запроса кадра — сообщение
//! браузера источника `network` уровня `error` с URL и номером запроса; 2xx/3xx, отмена, отказ без
//! имени ошибки Chrome, запросы воркера и описания поиска — без сообщения; странице как
//! `console.*` не видно.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{ConsoleMessage, LoadError, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

struct Site;

fn ok(request: &Request, status: u16, text: &str, ct: &str, body: &str) -> Response {
    Response {
        status,
        status_text: text.into(),
        headers: vec![("content-type".into(), ct.into())],
        body: body.as_bytes().to_vec(),
        url: request.url.clone(),
        redirects: vec![],
        tainting: Default::default(),
        nav: None,
    }
}

const PAGE: &str = "<!DOCTYPE html><html><head>
<link rel=search type='application/opensearchdescription+xml' href=/os.xml>
<script>window.calls = 0; console.error = console.warn = console.log = () => { calls++ };</script>
</head><body>
<img src=/missing.png>
<img src=/ok.png>
<img src=/moved.png>
<script src=/down.js></script>
<script src=/aborted.js></script>
<script src=/local.js></script>
<script>fetch('/err').then(r => { window.fetched = r.status })</script>
<script>new Worker('/w.js').onmessage = e => { window.worker = e.data }</script>
</body></html>";

impl ResourceLoader for Site {
    fn start(&self, request: Request, reply: Reply) {
        let r = &request;
        let res = match r.url.path() {
            "/" => Ok(ok(r, 200, "OK", "text/html", PAGE)),
            "/ok.png" => Ok(ok(r, 200, "OK", "image/png", "")),
            // Перенаправление проходит загрузчик: сообщения нет и по 301, и по итоговому 200.
            "/moved.png" => {
                let mut res = ok(r, 200, "OK", "image/png", "");
                res.redirects = vec![r.url.clone()];
                res.url = r.url.join("/new.png").unwrap();
                Ok(res)
            }
            "/missing.png" => Ok(ok(r, 404, "Not Found", "text/html", "")),
            "/err" => Ok(ok(r, 500, "", "text/plain", "")),
            "/down.js" => Err(LoadError("net::ERR_CONNECTION_REFUSED".into())),
            "/aborted.js" => Err(LoadError("net::ERR_ABORTED".into())),
            "/local.js" => Err(LoadError("соединение: свой текст".into())),
            "/w.js" => Ok(ok(r, 200, "OK", "text/javascript", "fetch('/w-missing').then(r => postMessage(r.status))")),
            // Описание поиска и всё прочее (в том числе `/favicon.ico` и запрос воркера) — 404.
            _ => Ok(ok(r, 404, "Not Found", "text/html", "")),
        };
        reply.send(res);
    }
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

fn load(url: &str, wait: bool) -> Page {
    let opts = LoadOptions { virtual_time: true, loader: Some(Arc::new(Site)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_url(Url::parse(url).unwrap(), opts).expect("загрузка");
    for _ in 0..if wait { 100 } else { 0 } {
        idle(&mut p);
        if p.evaluate("String(window.worker)").unwrap() != "undefined" && p.evaluate("String(window.fetched)").unwrap() != "undefined" {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    idle(&mut p);
    p
}

fn browser(p: &Page) -> Vec<ConsoleMessage> {
    p.console_log().into_iter().filter(|m| m.kind.is_none()).collect()
}

/// Номер запроса журнала сети по URL.
fn seq(p: &Page, path: &str) -> u64 {
    p.network_log().iter().find(|e| Url::parse(&e.url).unwrap().path() == path).expect(path).seq
}

#[test]
fn failed_resources_reported_like_blink() {
    let mut p = load("https://a.test/", true);
    assert_eq!(p.evaluate("window.worker").unwrap(), "404");
    assert_eq!(p.evaluate("window.fetched").unwrap(), "500");
    let want = [
        ("/missing.png", "Failed to load resource: the server responded with a status of 404 (Not Found)"),
        ("/down.js", "Failed to load resource: net::ERR_CONNECTION_REFUSED"),
        ("/err", "Failed to load resource: the server responded with a status of 500 ()"),
        ("/favicon.ico", "Failed to load resource: the server responded with a status of 404 (Not Found)"),
    ];
    let mut want: Vec<(u64, String, &str)> = want.iter().map(|(path, text)| (seq(&p, path), format!("https://a.test{path}"), *text)).collect();
    // Порядок — по ответам (загрузчик теста отвечает сразу: порядок начала запросов).
    want.sort();
    let got = browser(&p);
    let got: Vec<(u64, String, &str)> = got.iter().map(|m| (m.request.unwrap(), m.url.clone().unwrap(), m.text.as_str())).collect();
    assert_eq!(got, want);
    for m in browser(&p) {
        assert_eq!((m.level, m.source, m.context, m.worker), ("error", Some("network"), None, None));
    }
    // Странице сообщения не видны: подмена `console.*` не вызывалась.
    assert_eq!(p.evaluate("calls").unwrap(), "0");
    // Запросы воркера и описания поиска (браузер) прошли журнал сети, но без сообщений.
    for path in ["/w-missing", "/os.xml"] {
        let s = seq(&p, path);
        assert!(browser(&p).iter().all(|m| m.request != Some(s)), "{path}");
    }
}

#[test]
fn document_status_reported() {
    let p = load("https://a.test/gone", false);
    let got = browser(&p);
    let first = got.first().expect("сообщение о документе");
    assert_eq!(first.text, "Failed to load resource: the server responded with a status of 404 (Not Found)");
    assert_eq!((first.url.as_deref(), first.request), (Some("https://a.test/gone"), Some(0)));
}

struct Mixed;

impl ResourceLoader for Mixed {
    fn start(&self, request: Request, reply: Reply) {
        let r = &request;
        let res = match (r.url.scheme(), r.url.path()) {
            ("https", "/") => Ok(ok(r, 200, "OK", "text/html", "<!DOCTYPE html><script src='http://b.test/s.js'></script><link rel=stylesheet href='http://b.test/c.css'>")),
            // Отказ сети по смешанному содержимому (`NetError::Blocked`).
            ("http", _) => Err(LoadError(format!("request blocked: mixed content: {}", r.url))),
            _ => Ok(ok(r, 404, "Not Found", "text/html", "")),
        };
        reply.send(res);
    }
}

#[test]
fn mixed_content_blocked_reported_like_blink() {
    let opts = LoadOptions { virtual_time: true, loader: Some(Arc::new(Mixed)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_url(Url::parse("https://a.test/").unwrap(), opts).expect("загрузка");
    idle(&mut p);
    let got: Vec<_> = p.console_log().into_iter().filter(|m| m.source == Some("security")).map(|m| (m.level, m.kind, m.text, m.url, m.request)).collect();
    let tail = "This request has been blocked; the content must be served over HTTPS.";
    let want: Vec<_> = [("script", "s.js"), ("stylesheet", "c.css")]
        .iter()
        .map(|(ctx, f)| ("error", None, format!("Mixed Content: The page at 'https://a.test/' was loaded over HTTPS, but requested an insecure {ctx} 'http://b.test/{f}'. {tail}"), None, None))
        .collect();
    assert_eq!(got, want);
    // Сообщения «Failed to load resource» по этим запросам нет: отказ без имени ошибки Chrome.
    assert!(p.console_log().iter().all(|m| !m.text.starts_with("Failed to load resource: request")));
}
