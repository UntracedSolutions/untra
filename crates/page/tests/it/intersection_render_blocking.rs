#![forbid(unsafe_code)]
//! Пересечения не считаются, пока грузится блокирующая отрисовку таблица стилей (Blink
//! `Document::BeginLifecycleUpdatesIfRenderingReady`, `RenderBlockingResourceManager`): иначе
//! запись строилась бы по раскладке без таблицы (carbon.js на bootstrap брал `ratio < 0.5`).
//! Профиль windows-x64: окно 929×861.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Tainting, Url};

#[derive(Default)]
struct Server {
    held: Mutex<Vec<(Request, Reply)>>,
}

fn answer(request: Request, reply: Reply, body: &[u8], ty: &str) {
    reply.send(Ok(Response {
        nav: None,
        status: 200,
        headers: vec![("content-type".into(), ty.into())],
        body: body.to_vec(),
        url: request.url,
        redirects: vec![],
        status_text: String::new(),
        tainting: Tainting::Basic,
    }));
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        if request.url.path() == "/held.css" {
            self.held.lock().unwrap().push((request, reply));
        } else {
            answer(request, reply, b"", "text/plain");
        }
    }
}

fn run(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 2_000, max_time: Duration::from_millis(300) });
}

#[test]
fn no_intersections_before_stylesheet() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut prof = untra_profile::load(text).expect("пример профиля");
    prof.screen.refresh_rate = Some(60.0);
    let server = Arc::new(Server::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        loader: Some(server.clone()),
        profile: Some(Arc::new(prof)),
        ..LoadOptions::DEFAULT
    };
    let html = "<!DOCTYPE html><html><head><link rel=stylesheet href=/held.css></head><body style=margin:0>\
        <div id=a style='height:10px'></div><script>var log = [];\
        new IntersectionObserver(e => e.forEach(x => log.push(x.isIntersecting))).observe(a)</script>";
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    run(&mut p);
    assert_eq!(p.evaluate("log.join()").unwrap(), "", "таблица ещё грузится");
    let (request, reply) = server.held.lock().unwrap().pop().expect("запрос таблицы");
    answer(request, reply, b"#a { margin-top: 5000px }", "text/css");
    run(&mut p);
    assert_eq!(p.evaluate("log.join()").unwrap(), "false", "запись — по раскладке с таблицей");
}
