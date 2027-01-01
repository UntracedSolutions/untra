#![forbid(unsafe_code)]
//! Запрос описания поиска после `load` главного кадра (ADR 151): Blink
//! `Document::OpenSearchDescriptionURL`, правило браузерной части — по пробе Chrome 157.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{
    CredentialsMode, Destination, LoadOptions, Page, Reply, Request, RequestMode, ResourceLoader, Response, RunLimits, RunOutcome,
    Url,
};

const LINK: &str = r#"<link rel="search" type="application/opensearchdescription+xml" href="/os.xml" title="T">"#;

struct Mem(Mutex<Vec<Request>>);

impl ResourceLoader for Mem {
    fn start(&self, request: Request, reply: Reply) {
        self.0.lock().unwrap().push(request.clone());
        reply.send(Ok(Response {
            status: 200,
            headers: vec![("content-type".into(), "application/opensearchdescription+xml".into())],
            body: b"<OpenSearchDescription/>".to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
            nav: None,
        }));
    }
}

fn run(url: &str, html: &str) -> Vec<Request> {
    let loader = Arc::new(Mem(Mutex::new(Vec::new())));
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
    std::mem::take(&mut *loader.0.lock().unwrap())
}

fn doc(head: &str, body: &str) -> String {
    format!("<!DOCTYPE html><html><head>{head}</head><body>{body}</body></html>")
}

fn paths(rs: &[Request]) -> Vec<&str> {
    rs.iter().map(|r| r.url.path()).collect()
}

fn count(rs: &[Request], path: &str) -> usize {
    rs.iter().filter(|r| r.url.path() == path).count()
}

#[test]
fn after_load_once() {
    // Подресурс страницы держит `load`: описание поиска — после него, один раз.
    let rs = run("https://a.test/", &doc(LINK, "<img src=/x.png>"));
    let p = paths(&rs);
    assert_eq!(count(&rs, "/os.xml"), 1, "{p:?}");
    let at = |s| p.iter().position(|x| *x == s).unwrap();
    assert!(at("/x.png") < at("/os.xml"), "{p:?}");
    let r = &rs[at("/os.xml")];
    assert_eq!((r.method.as_str(), r.destination, r.mode, r.credentials), ("GET", Destination::Empty, RequestMode::NoCors, CredentialsMode::Include));
    assert_eq!(r.referrer, None);
    assert_eq!(r.initiator.as_deref(), Some("https://a.test"));
}

#[test]
fn only_site_root() {
    // Проба Chrome: `/deep/page` и `/index.html` — нет; запрос и без `title` — да.
    for url in ["https://a.test/deep/page", "https://a.test/index.html", "https://a.test/dir/"] {
        assert_eq!(count(&run(url, &doc(LINK, "")), "/os.xml"), 0, "{url}");
    }
    assert_eq!(count(&run("https://a.test/?q=1#h", &doc(LINK, "")), "/os.xml"), 1);
    let no_title = r#"<link rel=search type=application/opensearchdescription+xml href=/os.xml>"#;
    assert_eq!(count(&run("https://a.test/", &doc(no_title, "")), "/os.xml"), 1);
    assert_eq!(count(&run("http://a.test/", &doc(LINK, "")), "/os.xml"), 1);
}

#[test]
fn link_selection() {
    let u = "https://a.test/";
    // Вне `<head>` и потомок head — нет; `rel` и `type` — целиком.
    assert_eq!(count(&run(u, &doc("", LINK)), "/os.xml"), 0);
    assert_eq!(count(&run(u, &doc(&format!("<noscript>{LINK}</noscript>"), "")), "/os.xml"), 0);
    assert_eq!(count(&run(u, &doc(&LINK.replace("\"search\"", "\"search foo\""), "")), "/os.xml"), 0);
    assert_eq!(count(&run(u, &doc(&LINK.replace("opensearchdescription+xml", "xml"), "")), "/os.xml"), 0);
    // Регистр не важен; первая подходящая главнее; пустой `href` пропускается.
    let up = r#"<link rel=SEARCH type="Application/OpenSearchDescription+XML" href=/a.xml>"#;
    assert_eq!(paths(&run(u, &doc(&format!("{up}{LINK}"), ""))).iter().filter(|p| p.ends_with(".xml")).collect::<Vec<_>>(), [&"/a.xml"]);
    let empty = LINK.replace("/os.xml", "");
    assert_eq!(count(&run(u, &doc(&format!("{empty}{LINK}"), "")), "/os.xml"), 1);
    assert_eq!(count(&run(u, &doc(&empty, "")), "/os.xml"), 0);
}

#[test]
fn later_link_and_frames() {
    let u = "https://a.test/";
    // Ссылка, добавленная скриптом после `load`, не запрашивается (проба G).
    let late = "<script>addEventListener('load',()=>setTimeout(()=>{var l=document.createElement('link');l.rel='search';l.type='application/opensearchdescription+xml';l.href='/os.xml';document.head.appendChild(l)},50))</script>";
    assert_eq!(count(&run(u, &doc("", late)), "/os.xml"), 0);
    // Вложенный документ — не главный кадр.
    let frame = format!("<iframe srcdoc='{}'></iframe>", LINK.replace('\'', "&#39;"));
    assert_eq!(count(&run(u, &doc("", &frame)), "/os.xml"), 0);
}

#[test]
fn relative_and_base() {
    let rs = run("https://a.test/", &doc(r#"<base href="https://b.test/d/"><link rel=search type=application/opensearchdescription+xml href=os.xml>"#, ""));
    let r = rs.iter().find(|r| r.url.path().ends_with("os.xml")).expect("запрос");
    assert_eq!(r.url.as_str(), "https://b.test/d/os.xml");
    let rs = run("https://a.test/", &doc(&LINK.replace("/os.xml", "ftp://a.test/os.xml"), ""));
    assert_eq!(count(&rs, "/os.xml"), 0);
}

#[test]
fn csp_does_not_restrict() {
    // Запрос делает браузер: CSP документа (`default-src 'none'`) его не ограничивает.
    let html = doc("<meta http-equiv=Content-Security-Policy content=\"default-src 'none'\">", "").replace("<head>", &format!("<head>{LINK}"));
    assert_eq!(count(&run("https://a.test/", &html), "/os.xml"), 1);
}

#[test]
fn unparsable_first_link_wins() {
    // Первая подходящая ссылка с негодным адресом — запроса нет, следующая не берётся.
    let bad = LINK.replace("/os.xml", "http://[bad");
    assert_eq!(count(&run("https://a.test/", &doc(&format!("{bad}{LINK}"), "")), "/os.xml"), 0);
}
