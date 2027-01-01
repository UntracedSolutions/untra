#![forbid(unsafe_code)]
//! Изображения стилей `::before`/`::after` (Blink `LoadPendingResources` для стиля псевдоэлемента):
//! грузятся, если у псевдоэлемента есть бокс; при `content: none` и `display: none` хозяина — нет.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};
use untra_profile::Profile;

const DOC: &str = "https://a.test/dir/page.html";

#[derive(Default)]
struct Server {
    seen: Mutex<Vec<Request>>,
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push(request.clone());
        let url = request.url.clone();
        let css = url.path().ends_with(".css");
        let (kind, body) = if css { ("text/css", ".x::before{content:'';background-image:url(/ext.png)}") } else { ("image/png", "") };
        reply.send(Ok(Response {
            status: 200,
            headers: vec![("content-type".into(), kind.into())],
            body: body.as_bytes().to_vec(),
            url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
            nav: None,
        }));
    }
}

fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

fn page(head: &str, body: &str) -> (Page, Arc<Server>) {
    let server = Arc::new(Server::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(server.clone()),
        profile: Some(Arc::new(profile())),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><html><head>{head}</head><body>{body}");
    let p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    (p, server)
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn urls(server: &Server) -> Vec<String> {
    server.seen.lock().unwrap().iter().map(|r| r.url.to_string()).collect()
}

fn count(server: &Server, u: &str) -> usize {
    urls(server).iter().filter(|s| s.as_str() == u).count()
}

#[test]
fn before_content_url_and_after_background_are_requested() {
    let (mut p, server) = page(
        "<style>.a::before{content:url(c.png)} .b::after{content:'';background-image:url(/bg.png)}\
         .m::before{content:'';mask-image:url(m.svg)}</style>",
        "<div class=a></div><div class=b></div><div class=m></div>",
    );
    idle(&mut p);
    let seen = urls(&server);
    assert_eq!(count(&server, "https://a.test/dir/c.png"), 1, "{seen:?}");
    assert_eq!(count(&server, "https://a.test/bg.png"), 1, "{seen:?}");
    assert_eq!(count(&server, "https://a.test/dir/m.svg"), 1, "{seen:?}");
}

#[test]
fn request_is_made_without_box_but_not_when_style_is_off() {
    let (mut p, server) = page(
        "<style>.n{display:none} .n::before{content:'';background-image:url(n.png)}\
         .c::before{content:none;background-image:url(c.png)}\
         .k::before{background-image:url(k.png)}\
         .d::after{content:url(d2.png);background-image:url(d.png);display:none}</style>",
        "<div class=n></div><div class=c></div><div class=k></div><div class=d></div><div class=z></div>",
    );
    idle(&mut p);
    let seen = urls(&server);
    let n = |u: &str| count(&server, &format!("https://a.test/dir/{u}"));
    // `content: none`: бокса нет, но стиль вычислен и ресурсы запрошены. Ни в одном правиле нет
    // `content` — нет и псевдоэлемента (`ElementRuleCollector::DidMatchRule`). Снято в Chrome 157.
    assert_eq!((n("c.png"), n("k.png")), (1, 0), "{seen:?}");
    // Хозяин `display: none`, псевдоэлемент `display: none`: стиль не строится или без ресурсов.
    assert_eq!((n("n.png"), n("d.png"), n("d2.png")), (0, 0, 0), "{seen:?}");
}

#[test]
fn same_image_on_two_pseudo_elements_is_one_request() {
    let (mut p, server) = page(
        "<style>.a::before,.a::after{content:'';background-image:url(s.png)}</style>",
        "<div class=a></div>",
    );
    idle(&mut p);
    assert_eq!(count(&server, "https://a.test/dir/s.png"), 1, "{:?}", urls(&server));
}

/// Элемент, `::before`, потомки, `::after` (Blink `Element::RecalcStyle`).
#[test]
fn request_order_is_element_before_children_after() {
    let (mut p, server) = page(
        "<style>.h{background-image:url(h.png)} .h::before{content:'';background-image:url(b.png)}\
         .h::after{content:'';background-image:url(a.png)} .c{background-image:url(c.png)}\
         .g{background-image:url(g.png)}</style>",
        "<div class=h><p class=c><i class=g></i></p></div>",
    );
    idle(&mut p);
    let order: Vec<String> = urls(&server).iter().filter_map(|u| u.rsplit('/').next().map(str::to_owned)).filter(|n| n.ends_with(".png")).collect();
    assert_eq!(order, ["h.png", "b.png", "c.png", "g.png", "a.png"], "{order:?}");
}

/// Правило из внешней таблицы: реферер — таблица, как у обычной картинки стиля.
#[test]
fn external_sheet_pseudo_image_referrer_is_the_sheet() {
    let (mut p, server) = page("<link rel=stylesheet href=/ext.css>", "<div class=x></div>");
    idle(&mut p);
    let seen = server.seen.lock().unwrap().clone();
    let r = seen.iter().find(|r| r.url.path() == "/ext.png").unwrap_or_else(|| panic!("{seen:?}"));
    assert_eq!(r.referrer.as_deref(), Some("https://a.test/ext.css"));
}

#[test]
fn request_headers_match_element_image() {
    let (mut p, server) = page(
        "<style>.a{background-image:url(e.png)} .b::before{content:'';background-image:url(p.png)}</style>",
        "<div class=a></div><div class=b></div>",
    );
    idle(&mut p);
    let seen = server.seen.lock().unwrap().clone();
    let find = |n: &str| seen.iter().find(|r| r.url.path().ends_with(n)).unwrap_or_else(|| panic!("{n}: {seen:?}")).clone();
    let (e, ps) = (find("e.png"), find("p.png"));
    assert_eq!(format!("{:?}", e.destination), format!("{:?}", ps.destination));
    assert_eq!(e.referrer, ps.referrer);
    assert_eq!(e.referrer.as_deref(), Some(DOC));
    assert_eq!(e.headers, ps.headers);
    assert_eq!(format!("{:?}", e.mode), format!("{:?}", ps.mode));
}
