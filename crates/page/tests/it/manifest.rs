#![forbid(unsafe_code)]
//! Запрос веб-манифеста и его значка после `load` (ADR 107): Blink `ManifestFetcher`,
//! `InstallableManager`, `ManifestIconDownloader`.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{
    CredentialsMode, Destination, LoadOptions, Page, Reply, Request, RequestMode, ResourceLoader, Response, RunLimits, RunOutcome,
    Url,
};

const GOOD: &str = r#"{"name":"A","start_url":"/","display":"standalone",
    "icons":[{"src":"/i/small.png","sizes":"48x48"},{"src":"/i/big.png","sizes":"192x192","type":"image/png"}]}"#;

struct Mem {
    manifest: &'static str,
    log: Mutex<Vec<Request>>,
    /// Документ для `Page::load_url`: заголовки ответа и разметка.
    doc: Option<(Vec<(&'static str, &'static str)>, String)>,
}

impl ResourceLoader for Mem {
    fn start(&self, request: Request, reply: Reply) {
        if request.destination == Destination::Document
            && let Some((headers, html)) = &self.doc
        {
            let mut headers: Vec<(String, String)> = headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
            headers.push(("content-type".into(), "text/html".into()));
            return reply.send(Ok(Response {
                status: 200,
                headers,
                body: html.as_bytes().to_vec(),
                url: request.url,
                redirects: vec![],
                status_text: String::new(),
                tainting: Default::default(),
                nav: None,
            }));
        }
        self.log.lock().unwrap().push(request.clone());
        let (status, body) = if request.url.path() == "/m.json" { (200, self.manifest) } else { (404, "") };
        reply.send(Ok(Response {
            status,
            headers: vec![("content-type".into(), "application/manifest+json".into())],
            body: body.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
            nav: None,
        }));
    }
}

fn run(url: &str, manifest: &'static str, html: &str) -> Vec<Request> {
    let loader = Arc::new(Mem { manifest, log: Mutex::new(Vec::new()), doc: None });
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).unwrap()),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    drop(p);
    std::mem::take(&mut *loader.log.lock().unwrap())
}

fn page(head: &str, manifest: &'static str) -> Vec<Request> {
    run("https://a.test/dir/p.html", manifest, &format!("<!DOCTYPE html><html><head>{head}</head><body></body></html>"))
}

fn paths(rs: &[Request]) -> Vec<&str> {
    rs.iter().map(|r| r.url.path()).collect()
}

#[test]
fn manifest_then_icon_then_favicon() {
    let rs = page("<link rel=manifest href=/m.json>", GOOD);
    // Значок вкладки уходит сразу на `load`, значок манифеста — после ответа с манифестом.
    assert_eq!(paths(&rs), vec!["/m.json", "/favicon.ico", "/i/big.png"]);
    let m = &rs[0];
    assert_eq!((m.destination, m.mode, m.credentials), (Destination::Manifest, RequestMode::Cors, CredentialsMode::Omit));
    assert_eq!(m.method, "GET");
    assert_eq!(m.initiator.as_deref(), Some("https://a.test"));
    assert_eq!(m.referrer.as_deref(), Some("https://a.test/dir/p.html"));
    let i = &rs[2];
    assert_eq!((i.destination, i.mode, i.credentials), (Destination::Image, RequestMode::NoCors, CredentialsMode::Include));
}

#[test]
fn use_credentials() {
    let rs = page("<link rel=manifest crossorigin=use-credentials href=/m.json>", GOOD);
    assert_eq!(rs[0].credentials, CredentialsMode::Include);
    let rs = page("<link rel=manifest crossorigin href=/m.json>", GOOD);
    assert_eq!(rs[0].credentials, CredentialsMode::Omit);
}

#[test]
fn no_request() {
    // Нет ссылки, пустой `href`, небезопасный контекст: манифест не запрашивается.
    assert_eq!(paths(&page("", GOOD)), vec!["/favicon.ico"]);
    assert_eq!(paths(&page("<link rel=manifest href=''>", GOOD)), vec!["/favicon.ico"]);
    let rs = run("http://a.test/", GOOD, "<link rel=manifest href=/m.json>");
    assert_eq!(paths(&rs), vec!["/favicon.ico"]);
    // Не главный кадр: ссылка во вложенном документе не учитывается.
    let rs = page("<iframe srcdoc='<link rel=manifest href=/m.json>'></iframe>", GOOD);
    assert!(!paths(&rs).contains(&"/m.json"), "{:?}", paths(&rs));
    // Первая ссылка главнее.
    let rs = page("<link rel=manifest href=/m.json><link rel=manifest href=/other.json>", GOOD);
    assert_eq!(paths(&rs)[0], "/m.json");
    assert!(!paths(&rs).contains(&"/other.json"));
}

#[test]
fn icon_not_fetched() {
    let cases = [
        // нет `start_url`, имени, режима показа, годного значка; чужой `start_url`; не JSON
        r#"{"name":"A","display":"standalone","icons":[{"src":"/i.png","sizes":"192x192"}]}"#,
        r#"{"start_url":"/","display":"standalone","icons":[{"src":"/i.png","sizes":"192x192"}]}"#,
        r#"{"name":"A","start_url":"/","icons":[{"src":"/i.png","sizes":"192x192"}]}"#,
        r#"{"name":"A","start_url":"/","display":"standalone","icons":[{"src":"/i.png","sizes":"96x96"}]}"#,
        r#"{"name":"A","start_url":"https://b.test/","display":"standalone","icons":[{"src":"/i.png","sizes":"192x192"}]}"#,
        "not json",
    ];
    for m in cases {
        assert_eq!(paths(&page("<link rel=manifest href=/m.json>", m)), vec!["/m.json", "/favicon.ico"], "{m}");
    }
}

/// Значок манифеста — обычное изображение (`DownloadImage(is_favicon=false)`), не значок вкладки.
#[test]
fn icon_is_plain_image() {
    let rs = page("<link rel=manifest href=/m.json>", GOOD);
    let dests: Vec<_> = rs.iter().map(|r| (r.url.path().to_owned(), r.destination)).collect();
    assert_eq!(
        dests,
        vec![
            ("/m.json".to_owned(), Destination::Manifest),
            ("/favicon.ico".to_owned(), Destination::Favicon),
            ("/i/big.png".to_owned(), Destination::Image),
        ]
    );
}

/// Политика реферера документа действует на манифест и значок.
#[test]
fn referrer_policy() {
    let rs = page("<meta name=referrer content=no-referrer><link rel=manifest href=/m.json>", GOOD);
    for r in rs.iter().filter(|r| r.url.path() != "/favicon.ico") {
        assert_eq!((r.referrer.as_deref(), r.referrer_policy), (None, untra_page::ReferrerPolicy::NoReferrer), "{}", r.url);
    }
    let rs = page("<meta name=referrer content=origin><link rel=manifest href=/m.json>", GOOD);
    assert_eq!(rs[0].referrer.as_deref(), Some("https://a.test/"));
    assert_eq!(rs[0].referrer_policy, untra_page::ReferrerPolicy::Origin);
}

/// `data:` в `href`: манифест без запроса в сеть, значок качается; база адресов — документ.
#[test]
fn data_manifest() {
    let body = "%7B%22name%22%3A%22A%22%2C%22start_url%22%3A%22%2F%22%2C%22display%22%3A%22standalone%22%2C%22icons%22%3A%5B%7B%22src%22%3A%22i%2Fbig.png%22%2C%22sizes%22%3A%22192x192%22%7D%5D%7D";
    let rs = page(&format!("<link rel=manifest href=\"data:application/json,{body}\">"), "");
    assert_eq!(paths(&rs), vec!["/dir/i/big.png", "/favicon.ico"]);
}

/// Страница закрыта до ответа — запрос манифеста отменён.
#[test]
fn cancelled_on_close() {
    struct Hold(Mutex<Vec<Reply>>);
    impl ResourceLoader for Hold {
        fn start(&self, request: Request, reply: Reply) {
            if request.url.path() == "/m.json" {
                self.0.lock().unwrap().push(reply);
            } else {
                reply.send(Err(untra_page::LoadError("нет".into())));
            }
        }
    }
    let loader = Arc::new(Hold(Mutex::new(Vec::new())));
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").unwrap()),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    };
    let html = "<!DOCTYPE html><html><head><link rel=manifest href=/m.json></head><body></body></html>";
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    let _ = p.run_until_idle(lim);
    assert!(loader.0.lock().unwrap().iter().all(|r| !r.is_cancelled()));
    assert_eq!(loader.0.lock().unwrap().len(), 1);
    drop(p);
    assert!(loader.0.lock().unwrap().iter().all(Reply::is_cancelled));
}

const DOC: &str = "https://a.test/dir/p.html";

/// Документ по сети с заголовками ответа `headers` (CSP, ADR 106).
fn served(headers: Vec<(&'static str, &'static str)>, head: &str, manifest: &'static str) -> Vec<Request> {
    let html = format!("<!DOCTYPE html><html><head>{head}</head><body></body></html>");
    let loader = Arc::new(Mem { manifest, log: Mutex::new(Vec::new()), doc: Some((headers, html)) });
    let opts = LoadOptions { virtual_time: true, loader: Some(loader.clone()), ..LoadOptions::DEFAULT };
    let mut p = Page::load_url(Url::parse(DOC).unwrap(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    drop(p);
    std::mem::take(&mut *loader.log.lock().unwrap())
}

fn csp(policy: &'static str) -> Vec<(&'static str, &'static str)> {
    vec![("content-security-policy", policy)]
}

const LINK: &str = "<link rel=manifest href=/m.json>";

/// CSP `default-src 'none'` без `manifest-src` (`content_security_policy.cc:858`, откат на
/// `default-src`): ни манифеста, ни его значка. Значок вкладки — по `img-src` (контекст FAVICON).
#[test]
fn csp_blocks_manifest() {
    let rs = served(csp("default-src 'none'; img-src 'self' data:; style-src 'self'"), LINK, GOOD);
    assert_eq!(paths(&rs), vec!["/favicon.ico"]);
    // Без `img-src` откат на `default-src 'none'` запрещает и значок вкладки.
    assert_eq!(paths(&served(csp("default-src 'none'"), LINK, GOOD)), Vec::<&str>::new());
    // Та же политика в `<meta>` в `head`.
    let meta = format!("<meta http-equiv=Content-Security-Policy content=\"default-src 'none'; img-src 'self'\">{LINK}");
    assert_eq!(paths(&page(&meta, GOOD)), vec!["/favicon.ico"]);
}

/// `default-src 'self'`: манифест того же источника есть, чужого — нет.
#[test]
fn csp_self() {
    let rs = served(csp("default-src 'self'"), LINK, GOOD);
    assert_eq!(paths(&rs), vec!["/m.json", "/favicon.ico", "/i/big.png"]);
    let rs = served(csp("default-src 'self'"), "<link rel=manifest href=https://b.test/m.json>", GOOD);
    assert_eq!(paths(&rs), vec!["/favicon.ico"]);
    assert!(rs.iter().all(|r| r.url.host_str() == Some("a.test")));
}

/// `manifest-src` главнее `default-src` в обе стороны.
#[test]
fn csp_manifest_src_overrides_default() {
    let rs = served(csp("default-src 'none'; manifest-src 'self'; img-src 'self'"), LINK, GOOD);
    assert_eq!(paths(&rs), vec!["/m.json", "/favicon.ico", "/i/big.png"]);
    let rs = served(csp("default-src 'self'; manifest-src 'none'"), LINK, GOOD);
    assert_eq!(paths(&rs), vec!["/favicon.ico"]);
}

/// Несколько политик (заголовки и запятая): запрет любой — запрет.
#[test]
fn csp_all_policies() {
    let two = vec![("content-security-policy", "default-src 'self'"), ("content-security-policy", "manifest-src 'none'")];
    assert_eq!(paths(&served(two, LINK, GOOD)), vec!["/favicon.ico"]);
    assert_eq!(paths(&served(csp("default-src 'self', manifest-src 'none'"), LINK, GOOD)), vec!["/favicon.ico"]);
}

/// `Content-Security-Policy-Report-Only` не блокирует.
#[test]
fn csp_report_only() {
    let rs = served(vec![("content-security-policy-report-only", "default-src 'none'")], LINK, GOOD);
    assert_eq!(paths(&rs), vec!["/m.json", "/favicon.ico", "/i/big.png"]);
}

/// `data:`-манифест проверяется (грузится через `ResourceFetcher` окна): `'self'` его не
/// покрывает, явная схема `data:` — да.
#[test]
fn csp_data_manifest() {
    let body = "%7B%22name%22%3A%22A%22%2C%22start_url%22%3A%22%2F%22%2C%22display%22%3A%22standalone%22%2C%22icons%22%3A%5B%7B%22src%22%3A%22i%2Fbig.png%22%2C%22sizes%22%3A%22192x192%22%7D%5D%7D";
    let link = format!("<link rel=manifest href=\"data:application/json,{body}\">");
    assert_eq!(paths(&served(csp("default-src 'self'"), &link, "")), vec!["/favicon.ico"]);
    let rs = served(csp("default-src 'self'; manifest-src data:"), &link, "");
    assert_eq!(paths(&rs), vec!["/dir/i/big.png", "/favicon.ico"]);
}

/// Значок манифеста — `img-src` (контекст IMAGE, `MultiResolutionImageResourceFetcher`).
#[test]
fn csp_manifest_icon_img_src() {
    let rs = served(csp("img-src https://a.test/favicon.ico"), LINK, GOOD);
    assert_eq!(paths(&rs), vec!["/m.json", "/favicon.ico"]);
}
