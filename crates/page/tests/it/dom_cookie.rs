//! `document.cookie`, `characterSet`, `contentType` (ADR 029): хранилище подключено
//! к документу, правила записи — у хранилища.
#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};
use untra_page::{CookieStore, LoadOptions, Page, Url};

#[derive(Default)]
struct Store(Mutex<Vec<(String, String)>>);

impl CookieStore for Store {
    fn cookies_for_document(&self, url: &Url) -> String {
        let g = self.0.lock().unwrap();
        g.iter().filter(|(u, _)| u == url.as_str()).map(|(_, c)| c.clone()).collect::<Vec<_>>().join("; ")
    }
    fn set_from_document(&self, url: &Url, cookie: &str) {
        self.0.lock().unwrap().push((url.to_string(), cookie.to_string()));
    }
}

fn page(url: &str, store: Option<Arc<dyn CookieStore>>) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).unwrap()),
        cookies: store,
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html><html><body></body></html>", opts).expect("загрузка")
}

#[test]
fn cookie_goes_through_store() {
    let store = Arc::new(Store::default());
    let mut p = page("http://example.test/a", Some(store.clone()));
    let out = p
        .evaluate("document.cookie = 'a=1'; document.cookie = 'b=2'; document.cookie")
        .expect("сценарий");
    assert_eq!(out, "a=1; b=2");
    assert_eq!(store.0.lock().unwrap().len(), 2);
}

/// Хранилище с правилом пути: `path` или каталог URL; запоминает URL обращений.
#[derive(Default)]
struct Paths {
    cookies: Mutex<Vec<(String, String)>>,
    urls: Mutex<Vec<String>>,
}

impl CookieStore for Paths {
    fn cookies_for_document(&self, url: &Url) -> String {
        self.urls.lock().unwrap().push(url.to_string());
        let g = self.cookies.lock().unwrap();
        let seen = |p: &str| url.path().strip_prefix(p).is_some_and(|r| r.is_empty() || r.starts_with('/'));
        g.iter().filter(|(p, _)| seen(p)).map(|(_, c)| c.clone()).collect::<Vec<_>>().join("; ")
    }
    fn set_from_document(&self, url: &Url, cookie: &str) {
        self.urls.lock().unwrap().push(url.to_string());
        let (pair, path) = match cookie.split_once("; path=") {
            Some((pair, path)) => (pair, path),
            None => (cookie, url.path().rsplit_once('/').unwrap().0),
        };
        self.cookies.lock().unwrap().push((path.to_string(), pair.to_string()));
    }
}

/// Чтение и запись — по URL создания документа (Blink `Document::CookieURL`), смена URL без
/// нового документа его не меняет.
#[test]
fn cookie_uses_the_creation_url() {
    let store = Arc::new(Paths::default());
    let created = "http://example.test/dir/page";
    let mut p = page(created, Some(store.clone()));
    let mut step = |src: &str| p.evaluate(&format!("{src}; location.pathname + location.hash + ' ' + document.cookie")).expect("сценарий");
    assert_eq!(step("document.cookie = 'a=1; path=/dir'"), "/dir/page a=1");
    assert_eq!(step("history.pushState(0, '', '/other/page')"), "/other/page a=1");
    assert_eq!(step("document.cookie = 'b=2'; document.cookie = 'c=3; path=/other'"), "/other/page a=1; b=2");
    assert_eq!(step("history.replaceState(0, '', '/third/page'); document.cookie = 'd=4'"), "/third/page a=1; b=2; d=4");
    assert_eq!(step("location.hash = 'x'; document.cookie = 'e=5'"), "/third/page#x a=1; b=2; d=4; e=5");
    let frame = "window.d = document.body.appendChild(document.createElement('iframe')).contentDocument; d.cookie = 'f=6'";
    assert_eq!(step(&format!("{frame}; if (d.cookie !== document.cookie) throw d.cookie")), "/third/page#x a=1; b=2; d=4; e=5; f=6");
    assert!(store.urls.lock().unwrap().iter().all(|u| u == created));
}

#[test]
fn cookie_without_store_is_empty() {
    let mut p = page("http://example.test/a", None);
    assert_eq!(p.evaluate("document.cookie = 'a=1'; document.cookie").expect("сценарий"), "");
}

#[test]
fn cookie_opaque_origin_throws() {
    let mut p = page("data:text/html,x", Some(Arc::new(Store::default())));
    let out = p
        .evaluate("try { document.cookie; 'no' } catch (e) { e.name + '|' + e.message }")
        .expect("сценарий");
    assert_eq!(out, "SecurityError|Failed to read the 'cookie' property from 'Document': Cookies are disabled inside 'data:' URLs.");
}

#[test]
fn encoding_and_type_from_load() {
    let mut p = Page::load_with(b"<meta charset=windows-1251><p>x", LoadOptions::DEFAULT).expect("загрузка");
    let out = p
        .evaluate("[document.characterSet, document.charset, document.inputEncoding, document.contentType, new DOMParser().parseFromString('<p>', 'text/html').characterSet].join('|')")
        .expect("сценарий");
    assert_eq!(out, "windows-1251|windows-1251|windows-1251|text/html|UTF-8");
}
