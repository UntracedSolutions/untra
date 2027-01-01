#![forbid(unsafe_code)]
//! Переход по ссылке на другой источник (сценарий `example` харнесса: `a.click()` из скрипта):
//! запрос документа `iana.org`, ответ с перенаправлением на `www.iana.org`, подресурсы нового
//! документа берутся уже с конечного адреса. Страница лишь запрашивает навигацию
//! (`take_requested_navigation`); исполняет её вызывающий (`Page::load_request`).

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{
    Automation, Destination, LoadOptions, NavigationDisposition, Page, ReferrerPolicy, Reply, Request, RequestMode,
    ResourceLoader, Response, RunLimits, RunOutcome, Url,
};

const DOC: &str = "<!DOCTYPE html><a id=a href='https://iana.org/help/example-domains'>More</a>";
const NEXT: &str = "<!DOCTYPE html><title>iana</title><link rel=stylesheet href='/static/s.css'><p>x</p>";

/// Документы `iana.org` отвечают перенаправлением на `www.iana.org`; запоминает все запросы.
#[derive(Default)]
struct Site(Mutex<Vec<Request>>);

impl ResourceLoader for Site {
    fn start(&self, request: Request, reply: Reply) {
        self.0.lock().unwrap().push(request.clone());
        let (url, redirects, ctype, body) = match (request.url.host_str(), request.destination) {
            (Some("iana.org"), Destination::Document) => {
                let to = Url::parse("https://www.iana.org/help/example-domains").unwrap();
                (to, vec![request.url.clone()], "text/html", NEXT)
            }
            (_, Destination::Document) => (request.url.clone(), vec![], "text/html", NEXT),
            _ => (request.url.clone(), vec![], "text/css", "p{color:red}"),
        };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), ctype.into())],
            body: body.as_bytes().to_vec(),
            url,
            redirects,
            tainting: Default::default(),
        }));
    }
}

fn opts(loader: &Arc<Site>) -> LoadOptions {
    LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.com/").unwrap()),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    }
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn urls(loader: &Site) -> Vec<String> {
    loader.0.lock().unwrap().iter().map(|r| r.url.as_str().to_owned()).collect()
}

#[test]
fn script_click_on_cross_site_link_loads_redirected_document_and_subresources() {
    let loader = Arc::new(Site::default());
    let mut p = Page::load_with(DOC.as_bytes(), opts(&loader)).unwrap();
    idle(&mut p);
    p.evaluate("a.click(); 0").unwrap();
    assert!(p.has_requested_navigation());
    let nav = p.take_requested_navigation().expect("запрос навигации");
    assert_eq!(nav.url.as_str(), "https://iana.org/help/example-domains");
    assert_eq!(nav.disposition, NavigationDisposition::CurrentTab);
    // Щелчок из скрипта — не жест пользователя.
    assert!(!nav.user_activation);
    p.dispatch_unload();
    drop(p);

    let mut next = Page::load_request(&nav, opts(&loader), Automation::default()).unwrap();
    idle(&mut next);
    assert_eq!(next.url().as_str(), "https://www.iana.org/help/example-domains");
    assert_eq!(next.evaluate("document.title").unwrap(), "iana");
    let reqs = loader.0.lock().unwrap();
    let doc = reqs.iter().find(|r| r.url.host_str() == Some("iana.org")).expect("запрос документа iana.org");
    assert_eq!((doc.method.as_str(), doc.mode, doc.destination), ("GET", RequestMode::Navigate, Destination::Document));
    assert_eq!(doc.initiator.as_deref(), Some("https://example.com"));
    // `strict-origin-when-cross-origin`: между источниками — только источник.
    assert_eq!((doc.referrer.as_deref(), doc.referrer_policy), (Some("https://example.com/"), ReferrerPolicy::default()));
    let css = reqs.iter().find(|r| r.url.path() == "/static/s.css").expect("таблица стилей нового документа");
    assert_eq!(css.url.as_str(), "https://www.iana.org/static/s.css");
    drop(reqs);
    assert_eq!(urls(&loader).iter().filter(|u| u.contains("iana.org/help")).count(), 1);
}

#[test]
fn prevented_and_hrefless_links_request_nothing() {
    let loader = Arc::new(Site::default());
    let html = "<!DOCTYPE html><a id=p href='https://iana.org/p'>p</a><a id=n>n</a>\
                <a id=b href='https://iana.org/b' target=_blank>b</a>";
    let mut p = Page::load_with(html.as_bytes(), opts(&loader)).unwrap();
    idle(&mut p);
    p.evaluate("p.addEventListener('click', e => e.preventDefault()); p.click(); n.click(); 0").unwrap();
    assert!(!p.has_requested_navigation());
    // `target=_blank`: запрос нового окна, текущая вкладка не уходит.
    p.evaluate("b.click(); 0").unwrap();
    let nav = p.take_requested_navigation().expect("новое окно");
    assert_eq!(nav.disposition, NavigationDisposition::NewForegroundTab);
    assert!(urls(&loader).is_empty() || urls(&loader).iter().all(|u| !u.contains("iana.org")));
}
