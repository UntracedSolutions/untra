#![forbid(unsafe_code)]
//! Обновление документа по `<meta http-equiv=refresh>` и заголовку ответа `Refresh` как в Chrome
//! 157 (Blink `HttpRefreshScheduler`, `Document::MaybeHandleHttpRefresh`): отсчёт с конца `load`,
//! реферер — URL обновляемого документа, вставленный позже `meta` и снятый после разбора,
//! песочница без `allow-scripts` (только `meta`), `javascript:`, меньшая задержка побеждает,
//! URL от базового; верхний уровень — замена записи при задержке до 1 с, тот же URL —
//! перезагрузка. Ожидания — из WPT html/semantics/document-metadata/the-meta-element/
//! pragma-directives/attr-meta-http-equiv-refresh.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, NavigationKind, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

const DOC: &str = "https://a.test/dir/page.html";

/// Ответ: заголовок `Refresh` (если есть) и тело.
type Route = (Option<&'static str>, String);

#[derive(Default)]
struct Server {
    routes: HashMap<String, Route>,
    /// URL и реферер запросов по порядку.
    seen: Mutex<Vec<(String, Option<String>)>>,
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push((request.url.to_string(), request.referrer.clone()));
        let (refresh, body) = self.routes.get(request.url.as_str()).cloned().unwrap_or((None, String::new()));
        let mut headers = vec![("content-type".to_owned(), "text/html".to_owned())];
        headers.extend(refresh.map(|r| ("refresh".to_owned(), r.to_owned())));
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers,
            body: body.into_bytes(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
        }));
    }
}

impl Server {
    /// Рефереры запросов к `url`.
    fn referrers(&self, url: &str) -> Vec<Option<String>> {
        self.seen.lock().unwrap().iter().filter(|(u, _)| u == url).map(|(_, r)| r.clone()).collect()
    }
}

fn abs(path: &str) -> String {
    Url::parse(DOC).unwrap().join(path).unwrap().to_string()
}

/// Маршруты `support/`: документ `foo` с текстом `foo`, `ufoo` — без обновления.
fn routes(extra: &[(&str, Option<&'static str>, &str)]) -> HashMap<String, Route> {
    let mut all: HashMap<String, Route> = HashMap::new();
    all.insert(abs("support/foo"), (None, "foo".into()));
    all.insert(abs("support/ufoo"), (None, "ufoo".into()));
    for (path, refresh, body) in extra {
        all.insert(abs(path), (*refresh, (*body).into()));
    }
    all
}

/// Страница с журналом `log` загрузок кадров: текст тела, реферер документа и время.
fn page(extra: &[(&str, Option<&'static str>, &str)], body: &str) -> (Page, Arc<Server>) {
    let server = Arc::new(Server { routes: routes(extra), ..Default::default() });
    let opts = LoadOptions { virtual_time: true, url: Some(Url::parse(DOC).unwrap()), loader: Some(server.clone()), ..LoadOptions::DEFAULT };
    let html = format!(
        "<!DOCTYPE html><body><script>globalThis.log = []; globalThis.frame = (src, id, sandbox) => {{ \
         const f = document.createElement('iframe'); f.id = id || 'f'; if (sandbox !== undefined) f.setAttribute('sandbox', sandbox); \
         f.onload = () => log.push([f.id, f.contentDocument.body.textContent.trim(), f.contentDocument.referrer, \
         Math.round(performance.now())]); f.src = src; document.body.append(f); return f; }};</script>{body}"
    );
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    (p, server)
}

fn idle(p: &mut Page) {
    let _ = p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(30) });
}

fn ev(p: &mut Page, src: &str) -> String {
    let r = p.evaluate(src).unwrap_or_else(|e| panic!("{src}: {e}"));
    idle(p);
    r
}

/// Загрузки кадра `id`: текст и реферер.
fn loads(p: &mut Page, id: &str) -> Vec<(String, String)> {
    let s = p.evaluate(&format!("log.filter(e => e[0] == '{id}').map(e => e[1] + '|' + e[2]).join('\\n')")).unwrap();
    s.lines().map(|l| l.split_once('|').map(|(a, b)| (a.to_owned(), b.to_owned())).unwrap()).collect()
}

/// Время (мс) загрузок кадра `id`.
fn times(p: &mut Page, id: &str) -> Vec<u64> {
    let s = p.evaluate(&format!("log.filter(e => e[0] == '{id}').map(e => e[3]).join(' ')")).unwrap();
    s.split_whitespace().map(|t| t.parse().unwrap()).collect()
}

fn errors(p: &Page) -> Vec<String> {
    p.console_log().into_iter().filter(|m| m.level == "error").map(|m| m.text).collect()
}

/// parsing.html `<meta>: "1; url=foo"`: вторая загрузка — `foo` через 1 с после `load`, реферер —
/// URL обновлённого документа.
#[test]
fn meta_navigates_frame_after_load() {
    let doc = "<!doctype html><meta http-equiv=refresh content='1; url=foo'>refresh.sub.html";
    let (mut p, server) = page(&[("support/r.html", None, doc)], "<script>frame('support/r.html')</script>");
    let r = abs("support/r.html");
    assert_eq!(loads(&mut p, "f"), [("refresh.sub.html".into(), DOC.into()), ("foo".into(), r.clone())]);
    let t = times(&mut p, "f");
    assert!(t[1] - t[0] >= 1000 && t[1] - t[0] < 1100, "{t:?}");
    assert_eq!(server.referrers(&abs("support/foo")), [Some(r)]);
}

/// parsing.html: заголовок `Refresh` кадра (`Refresh header: "1, url=foo"`), разделители заголовка —
/// только пробел и табуляция (`"1\furl=foo"` не разбирается).
#[test]
fn header_navigates_frame() {
    let (mut p, _) = page(
        &[("support/h.html", Some("1, url=foo"), "refresh.py"), ("support/bad.html", Some("1\x0curl=foo"), "refresh.py")],
        "<script>frame('support/h.html', 'h'); frame('support/bad.html', 'b')</script>",
    );
    assert_eq!(loads(&mut p, "h").iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["refresh.py", "foo"]);
    assert_eq!(loads(&mut p, "b").iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["refresh.py"]);
}

/// parsing.html `"1"`: тот же URL — перезагрузка документа (реферер — он сам); вторая загрузка
/// снимает кадр, как `add_cleanup` теста.
#[test]
fn same_url_reloads() {
    let doc = "<!doctype html><meta http-equiv=refresh content='1'>refresh.sub.html";
    let (mut p, _) = page(
        &[("support/same.html", None, doc)],
        "<script>const f = frame('support/same.html'); let n = 0; f.addEventListener('load', () => { if (++n == 2) f.remove(); });</script>",
    );
    let r = abs("support/same.html");
    assert_eq!(loads(&mut p, "f"), [("refresh.sub.html".into(), DOC.into()), ("refresh.sub.html".into(), r)]);
}

/// Отказ разбора (`"1x;url=foo"`, `"+1; url=foo"`) — одна загрузка.
#[test]
fn unparsable_does_not_navigate() {
    let (mut p, _) = page(
        &[
            ("support/x.html", None, "<meta http-equiv=refresh content='1x;url=foo'>x"),
            ("support/plus.html", None, "<meta http-equiv=refresh content='+1; url=foo'>plus"),
        ],
        "<script>frame('support/x.html', 'x'); frame('support/plus.html', 'plus')</script>",
    );
    assert_eq!(loads(&mut p, "x").len(), 1);
    assert_eq!(loads(&mut p, "plus").len(), 1);
}

/// dynamic-append.html: `meta`, вставленный после `load`, — обновление.
#[test]
fn dynamic_append() {
    let (mut p, _) = page(&[], "<script>frame('support/ufoo')</script>");
    ev(&mut p, "f.contentDocument.body.innerHTML = '<meta http-equiv=\"refresh\" content=\"1; url=foo\">'; 0");
    assert_eq!(loads(&mut p, "f").iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["ufoo", "foo"]);
}

/// remove-from-document.html: снятие `meta` запланированное обновление не отменяет.
#[test]
fn remove_from_document() {
    let doc = "<!doctype html><meta http-equiv=refresh content='1; url=foo'>refresh.sub.html";
    let (mut p, _) = page(
        &[("support/r.html", None, doc)],
        "<script>const f = frame('support/r.html'); f.addEventListener('load', () => f.contentDocument.querySelector('meta')?.remove());</script>",
    );
    assert_eq!(loads(&mut p, "f").iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["refresh.sub.html", "foo"]);
}

const SANDBOX_ERROR: &str = "Refused to execute the redirect specified via '<meta http-equiv='refresh' content='...'>'. \
    The document is sandboxed, and the 'allow-scripts' keyword is not set.";

/// allow-scripts-flag-changing-1/-2: флаг песочницы — у документа, где `meta` сейчас; у заголовка
/// песочница не проверяется.
#[test]
fn sandbox_without_allow_scripts() {
    let doc = "<!doctype html><meta http-equiv=refresh content='1; url=foo'>refresh.sub.html";
    let (mut p, _) = page(
        &[("support/r.html", None, doc), ("support/h.html", Some("1; url=foo"), "refresh.py")],
        "<script>frame('support/r.html', 'src', 'allow-same-origin'); frame('support/ufoo', 'dst'); \
         frame('support/r.html', 'scripts', 'allow-same-origin allow-scripts'); frame('support/h.html', 'hdr', 'allow-same-origin');</script>",
    );
    assert_eq!(loads(&mut p, "src").len(), 1);
    assert_eq!(loads(&mut p, "scripts").iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["refresh.sub.html", "foo"]);
    assert_eq!(loads(&mut p, "hdr").iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["refresh.py", "foo"]);
    assert_eq!(errors(&p), [SANDBOX_ERROR]);
    // `meta` из песочницы — в кадр без неё: обновляется принявший.
    ev(&mut p, "dst.contentDocument.body.append(src.contentDocument.querySelector('meta')); 0");
    assert_eq!(loads(&mut p, "dst").iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["ufoo", "foo"]);
    assert_eq!(loads(&mut p, "src").len(), 1);
}

/// `javascript:` — сообщение консоли, без навигации.
#[test]
fn javascript_url_refused() {
    let (mut p, _) = page(&[("support/js.html", None, "<meta http-equiv=refresh content='0; url=javascript:parent.hit=1'>js")], "");
    ev(&mut p, "frame('support/js.html'); 0");
    assert_eq!(loads(&mut p, "f").len(), 1);
    assert_eq!(ev(&mut p, "String(globalThis.hit)"), "undefined");
    assert_eq!(errors(&p), [format!("Refused to refresh {} to a javascript: URL", abs("support/js.html"))]);
}

/// Из двух `meta` побеждает меньшая задержка; при равной — поздний; URL — от базового.
#[test]
fn shorter_delay_wins_and_base_url() {
    let (mut p, _) = page(
        &[
            ("support/a.html", None, "<meta http-equiv=refresh content='5; url=ufoo'><meta http-equiv=refresh content='1; url=foo'>a"),
            ("support/b.html", None, "<meta http-equiv=refresh content='1; url=foo'><meta http-equiv=refresh content='5; url=ufoo'>b"),
            ("base.html", None, "<base href=support/><meta http-equiv=refresh content='0; url=foo'>base"),
        ],
        "<script>frame('support/a.html', 'a'); frame('support/b.html', 'b'); frame('base.html', 'base')</script>",
    );
    for id in ["a", "b", "base"] {
        assert_eq!(loads(&mut p, id).last().map(|l| l.0.clone()), Some("foo".into()), "{id}");
    }
}

/// Верхний уровень: задержка до 1 с — замена записи, больше — новая запись, тот же URL —
/// перезагрузка.
#[test]
fn top_level_kinds() {
    for (content, url, kind) in [
        ("1; url=next", "https://a.test/dir/next", NavigationKind::Replace),
        ("2; url=next", "https://a.test/dir/next", NavigationKind::Push),
        ("0", DOC, NavigationKind::Reload),
    ] {
        let server = Arc::new(Server::default());
        let opts = LoadOptions { virtual_time: true, url: Some(Url::parse(DOC).unwrap()), loader: Some(server), ..LoadOptions::DEFAULT };
        let html = format!("<meta http-equiv=refresh content='{content}'>");
        let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
        idle(&mut p);
        let n = p.take_requested_navigation().expect("навигация");
        assert_eq!((n.url.as_str(), n.kind), (url, kind), "{content}");
    }
}

/// Верхний уровень по заголовку `Refresh` ответа документа.
#[test]
fn top_level_header() {
    let mut routes = HashMap::new();
    routes.insert(DOC.to_owned(), (Some("0;url=/x"), String::from("doc")));
    let server = Arc::new(Server { routes, ..Default::default() });
    let opts = LoadOptions { virtual_time: true, loader: Some(server), ..LoadOptions::DEFAULT };
    let mut p = Page::load_url(Url::parse(DOC).unwrap(), opts).expect("загрузка");
    idle(&mut p);
    let n = p.take_requested_navigation().expect("навигация");
    assert_eq!((n.url.as_str(), n.kind), ("https://a.test/x", NavigationKind::Replace));
}
