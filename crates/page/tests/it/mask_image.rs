#![forbid(unsafe_code)]
//! `mask-image` и `-webkit-mask-image`: вычисленное значение — `url("…")` с абсолютным адресом,
//! изображение маски запрашивается (`IMAGE_PROPERTIES`), в `display: none` — нет.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};
use untra_profile::Profile;

const DOC: &str = "https://a.test/dir/page.html";

#[derive(Default)]
struct Server {
    seen: Mutex<Vec<String>>,
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push(request.url.to_string());
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![("content-type".into(), "image/png".into())],
            body: Vec::new(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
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

fn eval(p: &mut Page, js: &str) -> String {
    p.evaluate(js).unwrap()
}

#[test]
fn computed_value_is_absolute_url() {
    let (mut p, _) = page(
        "<style>#a{mask-image:url(m/a.svg)} #b{-webkit-mask-image:url(/b.png),none} #c{mask:url(c.png) luminance}</style>",
        "<div id=a></div><div id=b></div><div id=c></div>",
    );
    idle(&mut p);
    let mut cs = |id: &str, prop: &str| eval(&mut p, &format!("getComputedStyle(document.getElementById('{id}')).{prop}"));
    assert_eq!(cs("a", "maskImage"), "url(\"https://a.test/dir/m/a.svg\")");
    assert_eq!(cs("a", "webkitMaskImage"), "url(\"https://a.test/dir/m/a.svg\")");
    assert_eq!(cs("b", "maskImage"), "url(\"https://a.test/b.png\"), none");
    assert_eq!(cs("c", "maskImage"), "url(\"https://a.test/dir/c.png\")");
    assert_eq!(cs("c", "maskMode"), "luminance");
    assert_eq!(cs("a", "maskRepeat"), "repeat");
}

#[test]
fn mask_images_are_requested() {
    let (mut p, server) = page(
        "<style>.a{mask-image:url(m/a.png)} .n{display:none;mask-image:url(n.png)} .w{-webkit-mask-image:url(w.png)}\
         .s{mask:url(s.png) no-repeat center / contain}</style>",
        "<div class=a></div><div class=a></div><div class=n></div><i class=w></i><b class=s></b>",
    );
    idle(&mut p);
    let seen = server.seen.lock().unwrap().clone();
    let count = |u: &str| seen.iter().filter(|s| s.as_str() == u).count();
    assert_eq!(count("https://a.test/dir/m/a.png"), 1, "{seen:?}");
    assert_eq!(count("https://a.test/dir/w.png"), 1, "{seen:?}");
    assert_eq!(count("https://a.test/dir/s.png"), 1, "{seen:?}");
    assert_eq!(count("https://a.test/dir/n.png"), 0, "{seen:?}");
}
