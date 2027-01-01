#![forbid(unsafe_code)]
//! Блокировка отрисовки по Blink (`RenderBlockingResourceManager`,
//! `Document::BeginLifecycleUpdatesIfRenderingReady`): пока документ заблокирован, кадр не идёт —
//! ни `requestAnimationFrame`, ни наблюдателей. Блокируют только ресурсы, добавленные до `body`:
//! таблица и скрипт, вставленные разборщиком, и вставленные скриптом с `blocking=render`;
//! предзагрузка шрифта — не дольше 100 мс после `body`. Профиль windows-x64.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Tainting, Url};

/// Сервер: адреса `/held.*` придерживаются до [`release`].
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
        if request.url.path().starts_with("/held.") {
            self.held.lock().unwrap().push((request, reply));
        } else {
            answer(request, reply, b"", "text/plain");
        }
    }
}

fn run(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 2_000, max_time: Duration::from_millis(300) });
}

fn load(html: &str) -> (Page, Arc<Server>) {
    load_with(html, true)
}

/// `virtual_time` — виртуальные часы: они стоят, пока ответ придержан, поэтому проверки сроков
/// при придержанном ответе идут по настоящим часам.
fn load_with(html: &str, virtual_time: bool) -> (Page, Arc<Server>) {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut prof = untra_profile::load(text).expect("пример профиля");
    prof.screen.refresh_rate = Some(60.0);
    let server = Arc::new(Server::default());
    let opts = LoadOptions {
        virtual_time,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        loader: Some(server.clone()),
        profile: Some(Arc::new(prof)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    run(&mut p);
    (p, server)
}

/// Отдаёт придержанный ответ `path` с телом `body`.
fn release(p: &mut Page, server: &Server, path: &str, body: &[u8], ty: &str) {
    let (request, reply) = {
        let mut held = server.held.lock().unwrap();
        let at = held.iter().position(|(r, _)| r.url.path() == path).expect("запрос придержан");
        held.remove(at)
    };
    answer(request, reply, body, ty);
    run(p);
}

fn log(p: &mut Page) -> String {
    p.evaluate("log.join()").unwrap()
}

/// Таблица, вставленная разборщиком до `body`, держит кадр: колбэк кадра — только после неё.
#[test]
fn raf_waits_for_parser_stylesheet() {
    let (mut p, server) = load(
        "<!DOCTYPE html><head><script>var log = []; requestAnimationFrame(() => log.push('raf'))</script>\
         <link rel=stylesheet href=/held.css></head><body>x",
    );
    assert_eq!(log(&mut p), "", "таблица ещё грузится");
    release(&mut p, &server, "/held.css", b"", "text/css");
    assert_eq!(log(&mut p), "raf");
}

/// Таблица в `body` отрисовку не блокирует.
#[test]
fn sheet_in_body_does_not_block() {
    let (mut p, _server) = load(
        "<!DOCTYPE html><body><script>var log = []; requestAnimationFrame(() => log.push('raf'))</script>\
         <link rel=stylesheet href=/held.css>",
    );
    assert_eq!(log(&mut p), "raf");
}

/// Таблица, вставленная скриптом до `body`, не блокирует ни кадр, ни наблюдатель пересечений.
#[test]
fn script_inserted_sheet_does_not_block() {
    let (mut p, _server) = load(
        "<!DOCTYPE html><head><script>var log = [];\
         var l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '/held.css';\
         document.head.appendChild(l); requestAnimationFrame(() => log.push('raf'))</script></head>\
         <body><div id=a style='height:10px'></div><script>\
         new IntersectionObserver(e => e.forEach(x => log.push('io'))).observe(a)</script>",
    );
    assert_eq!(log(&mut p), "raf,io");
}

/// Та же таблица с `blocking=render` блокирует до загрузки.
#[test]
fn blocking_render_on_script_sheet_blocks() {
    let (mut p, server) = load(
        "<!DOCTYPE html><head><script>var log = [];\
         var l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '/held.css';\
         l.setAttribute('blocking', 'render');\
         document.head.appendChild(l); requestAnimationFrame(() => log.push('raf'))</script></head>\
         <body><div id=a style='height:10px'></div><script>\
         new IntersectionObserver(e => e.forEach(x => log.push('io'))).observe(a)</script>",
    );
    assert_eq!(log(&mut p), "", "таблица с blocking=render ещё грузится");
    release(&mut p, &server, "/held.css", b"", "text/css");
    assert_eq!(log(&mut p), "raf,io");
}

/// Снятие `blocking=render` с динамической таблицы снимает блокировку.
#[test]
fn removing_blocking_attribute_unblocks() {
    let (mut p, _server) = load_with(
        "<!DOCTYPE html><head><script>var log = [];\
         var l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '/held.css';\
         l.setAttribute('blocking', 'render');\
         document.head.appendChild(l); requestAnimationFrame(() => log.push('raf'))</script></head><body>",
        false,
    );
    assert_eq!(log(&mut p), "");
    p.evaluate("l.removeAttribute('blocking')").unwrap();
    run(&mut p);
    assert_eq!(log(&mut p), "raf");
}

/// Вставленный разборщиком классический скрипт в `head` держит отрисовку до исполнения.
#[test]
fn parser_script_in_head_blocks() {
    let (mut p, server) = load(
        "<!DOCTYPE html><head><script>var log = []; requestAnimationFrame(() => log.push('raf'))</script>\
         <script src=/held.js></script></head><body>x",
    );
    assert_eq!(log(&mut p), "", "скрипт ещё грузится");
    release(&mut p, &server, "/held.js", b"log.push('js')", "text/javascript");
    assert_eq!(log(&mut p), "js,raf");
}

/// `async` с `blocking=render` блокирует, хотя разбор идёт дальше и `body` уже есть.
#[test]
fn async_script_with_blocking_render_blocks() {
    let (mut p, server) = load(
        "<!DOCTYPE html><head><script async blocking=render src=/held.js></script></head>\
         <body><script>var log = []; requestAnimationFrame(() => log.push('raf'))</script>",
    );
    assert_eq!(log(&mut p), "", "скрипт ещё грузится");
    release(&mut p, &server, "/held.js", b"log.push('js')", "text/javascript");
    assert_eq!(log(&mut p), "js,raf");
}

/// Предзагрузка шрифта блокирует не дольше 100 мс после `body`, если остались только шрифты.
#[test]
fn font_preload_blocks_briefly() {
    let (mut p, _server) = load_with(
        "<!DOCTYPE html><head><link rel=preload as=font href=/held.woff2 crossorigin></head>\
         <body><script>var log = []; requestAnimationFrame(t => log.push(t >= 100))</script>",
        false,
    );
    assert_eq!(log(&mut p), "true");
}
