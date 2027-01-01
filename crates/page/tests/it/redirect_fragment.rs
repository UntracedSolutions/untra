#![forbid(unsafe_code)]
//! Фрагмент навигации через редиректы (Fetch «HTTP-redirect fetch» шаг 18, Chromium
//! `RedirectInfo::ComputeRedirectInfo`): URL без фрагмента в `Location` наследует фрагмент
//! предыдущего шага, свой фрагмент `Location` его заменяет. Кадр (`src`) и верхний уровень
//! (`Page::load_url`); загрузчик — с переносом фрагментов (как `untra-net`) и без него.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{
    Destination, LoadOptions, Page, Reply, Request, RequestMode, ResourceLoader, Response, RunLimits, RunOutcome, Url,
};

const DOC: &str = "https://a.test/dir/page.html";
const CODES: [u16; 5] = [301, 302, 303, 307, 308];

/// Загрузчик со следованием редиректам: маршрут — URL без фрагмента → (статус, `Location`
/// или тело). `inherit` — фрагмент шага переносится загрузчиком (как `untra-net`); иначе
/// `Location` берётся как есть.
struct Redirector {
    routes: HashMap<String, (u16, String)>,
    inherit: bool,
    log: Mutex<Vec<Request>>,
}

impl ResourceLoader for Redirector {
    fn start(&self, request: Request, reply: Reply) {
        self.log.lock().unwrap().push(request.clone());
        let mut url = request.url.clone();
        let mut redirects = Vec::new();
        loop {
            let mut key = url.clone();
            key.set_fragment(None);
            let (status, value) = self.routes.get(key.as_str()).cloned().unwrap_or((404, String::new()));
            if !(300..400).contains(&status) {
                reply.send(Ok(Response {
                    nav: None,
                    status,
                    status_text: String::new(),
                    headers: vec![("content-type".into(), "text/html".into())],
                    body: value.into_bytes(),
                    url,
                    redirects,
                    tainting: Default::default(),
                }));
                return;
            }
            let mut next = url.join(&value).unwrap();
            if self.inherit && next.fragment().is_none() {
                next.set_fragment(url.fragment());
            }
            redirects.push(std::mem::replace(&mut url, next));
        }
    }
}

fn loader(routes: &[(&str, u16, &str)], inherit: bool) -> Arc<Redirector> {
    let base = Url::parse(DOC).unwrap();
    Arc::new(Redirector {
        routes: routes.iter().map(|(u, s, v)| (base.join(u).unwrap().to_string(), (*s, v.to_string()))).collect(),
        inherit,
        log: Mutex::new(Vec::new()),
    })
}

fn idle(p: &mut Page) {
    let lim = RunLimits {
        max_tasks: 10_000,
        max_time: Duration::from_secs(10),
    };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

/// URL документа кадра `src` после цепочки `routes`.
fn frame_url(routes: &[(&str, u16, &str)], src: &str, inherit: bool) -> String {
    let l = loader(routes, inherit);
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(l.clone()),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><iframe id=f src='{src}'></iframe>");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    let log = l.log.lock().unwrap();
    // Навигация кадра — один запрос; второй — значок вкладки главного кадра после `load`
    // (ADR 102; у дочернего кадра значка нет: `LocalFrame::UpdateFaviconURL` — только главный).
    assert_eq!(log.len(), 2, "навигация кадра и значок главного кадра");
    let r = &log[0];
    assert_eq!((r.method.as_str(), r.mode, r.destination), ("GET", RequestMode::Navigate, Destination::Iframe));
    assert_eq!(r.url.fragment(), None, "фрагмент в запрос не идёт");
    let icon = &log[1];
    assert_eq!((icon.url.as_str(), icon.destination), ("https://a.test/favicon.ico", Destination::Favicon));
    drop(log);
    p.evaluate("document.getElementById('f').contentWindow.location.href").unwrap()
}

fn both(routes: &[(&str, u16, &str)], src: &str, want: &str) {
    for inherit in [false, true] {
        assert_eq!(frame_url(routes, src, inherit), want, "{src}, перенос загрузчиком: {inherit}");
    }
}

const DEST: (&str, u16, &str) = ("dest.html", 200, "<!doctype html><title>D</title>");

#[test]
fn fragment_of_navigation_survives_redirect() {
    for code in CODES {
        both(&[("a", code, "dest.html"), DEST], "a#target", "https://a.test/dir/dest.html#target");
    }
}

#[test]
fn location_fragment_replaces_navigation_fragment() {
    for code in CODES {
        both(
            &[("a", code, "dest.html#fromRedirect"), DEST],
            "a#target",
            "https://a.test/dir/dest.html#fromRedirect",
        );
        both(&[("a", code, "dest.html#fromRedirect"), DEST], "a", "https://a.test/dir/dest.html#fromRedirect");
    }
}

#[test]
fn no_fragment_anywhere() {
    for code in CODES {
        both(&[("a", code, "dest.html"), DEST], "a", "https://a.test/dir/dest.html");
    }
}

/// Цепочка: фрагмент переходит по шагам, последний заданный побеждает.
#[test]
fn chain() {
    for code in CODES {
        let plain = [("a", code, "b"), ("b", code, "dest.html"), DEST];
        both(&plain, "a#target", "https://a.test/dir/dest.html#target");
        let mid = [("a", code, "b#fromRedirect"), ("b", code, "dest.html"), DEST];
        both(&mid, "a#target", "https://a.test/dir/dest.html#fromRedirect");
        both(&mid, "a", "https://a.test/dir/dest.html#fromRedirect");
        let last = [("a", code, "b#mid"), ("b", code, "dest.html#last"), DEST];
        both(&last, "a#target", "https://a.test/dir/dest.html#last");
    }
}

/// Пустой фрагмент — тоже фрагмент: `Location` с `#` его не наследует.
#[test]
fn empty_fragment() {
    both(&[("a", 302, "dest.html#"), DEST], "a#target", "https://a.test/dir/dest.html#");
    both(&[("a", 302, "dest.html"), DEST], "a#", "https://a.test/dir/dest.html#");
}

#[test]
fn top_level_navigation() {
    for code in CODES {
        for inherit in [false, true] {
            let l = loader(&[("a", code, "b"), ("b", code, "dest.html"), DEST], inherit);
            let opts = LoadOptions {
                virtual_time: true,
                loader: Some(l),
                ..LoadOptions::DEFAULT
            };
            let mut p = Page::load_url(Url::parse("https://a.test/dir/a#target").unwrap(), opts).unwrap();
            assert_eq!(p.url().as_str(), "https://a.test/dir/dest.html#target");
            assert_eq!(p.evaluate("location.href").unwrap(), "https://a.test/dir/dest.html#target");
        }
    }
}
