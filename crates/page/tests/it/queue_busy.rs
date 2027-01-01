#![forbid(unsafe_code)]
//! Работа, которой у Chrome нет вне кадра и вне геттера: таблица, пришедшая после разбора, не
//! пересчитывает стиль в задаче загрузки (Blink `StyleEngine::RemovePendingBlockingSheet` →
//! `MarkDocumentDirty`, пересчёт — в кадре); объект именованных свойств окна (`WindowProperties`)
//! не перечисляет имена и не обходит документ на запрос атрибутов (Blink: у геттера
//! `[NotEnumerable]` нет перехватчиков query и enumerator).

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};
use untra_profile::Profile;

const DOC: &str = "https://a.test/dir/page.html";

#[derive(Default)]
struct Server {
    seen: Mutex<Vec<String>>,
    /// Ответ на `/held.css` ждёт [`Server::release`].
    held: Mutex<Option<(Request, Reply)>>,
}

impl Server {
    fn release(&self) {
        let (request, reply) = self.held.lock().unwrap().take().expect("запрос таблицы");
        self.answer(request, reply);
    }

    fn answer(&self, request: Request, reply: Reply) {
        let url = request.url;
        let css = url.path().ends_with(".css");
        let (kind, body) = match url.path() {
            "/anim.css" | "/held.css" => ("text/css", "@keyframes a{to{opacity:0}}.x{background-image:url(/late.png);animation:a 20ms}"),
            _ if css => ("text/css", ".x{background-image:url(/late.png)}"),
            _ => ("text/plain", ""),
        };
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

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push(request.url.path().to_owned());
        if request.url.path() == "/held.css" {
            *self.held.lock().unwrap() = Some((request, reply));
        } else {
            self.answer(request, reply);
        }
    }
}

/// Пример профиля с частотой экрана `hz`: кадры идут только с ней (ADR 042); `None` — режим без кадров.
fn profile(hz: Option<f64>) -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut prof = untra_profile::load(text).expect("пример профиля");
    prof.screen.refresh_rate = hz;
    prof
}

fn page(body: &str) -> (Page, Arc<Server>) {
    page_with(body, Some(60.0))
}

fn page_with(body: &str, hz: Option<f64>) -> (Page, Arc<Server>) {
    let server = Arc::new(Server::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(server.clone()),
        profile: Some(Arc::new(profile(hz))),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><html><head></head><body>{body}");
    let p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    (p, server)
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

/// Таблица после разбора: изображение её правила запрашивает кадр, а не задача прихода таблицы —
/// задача события `load` у `link` (поставлена приходом) успевает раньше.
#[test]
fn late_sheet_restyles_in_frame_not_in_arrival_task() {
    let (mut p, server) = page("<div class=x></div>");
    idle(&mut p);
    p.evaluate(
        "const l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '/late.css';\
         l.onload = () => fetch('/marker'); document.head.append(l); 0",
    )
    .expect("вставка таблицы");
    idle(&mut p);
    let seen = server.seen.lock().unwrap().clone();
    let at = |u: &str| seen.iter().position(|s| s == u).unwrap_or_else(|| panic!("нет {u}: {seen:?}"));
    assert!(at("/late.css") < at("/marker") && at("/marker") < at("/late.png"), "{seen:?}");
}

/// Запросы страницы по порядку, без значка вкладки.
fn seen(server: &Server) -> Vec<String> {
    server.seen.lock().unwrap().iter().filter(|u| *u != "/favicon.ico").cloned().collect()
}

/// То же у таблицы с `@keyframes`, первыми в документе или нет: её анимацию начинает кадр после
/// события `load`. Во втором случае кадр заказывает уже вставка `link`, поэтому ответ приходит после
/// этого кадра.
#[test]
fn late_keyframes_start_in_frame_after_load() {
    for (first, sheet) in
        [("", "/anim.css"), ("", "/held.css"), ("<style>@keyframes b{to{color:red}}</style>", "/held.css")]
    {
        let (mut p, server) = page(&format!("{first}<div class=x></div>"));
        idle(&mut p);
        p.evaluate(&format!(
            "document.addEventListener('animationstart', () => fetch('/start'));\
             const l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '{sheet}';\
             l.onload = () => fetch('/marker'); document.head.append(l); 0",
        ))
        .expect("вставка таблицы");
        if sheet == "/held.css" {
            // Ответа нет, поэтому простоя не будет: только кадр от вставки.
            let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(100) };
            assert_eq!(p.run_until_idle(lim), RunOutcome::TimeLimit);
            assert_eq!(seen(&server), [sheet], "{first}");
            server.release();
        }
        idle(&mut p);
        assert_eq!(seen(&server), [sheet, "/marker", "/late.png", "/start"], "{first}");
    }
}

/// Полученная таблица с `@keyframes` входит в набор сменой `media` у `link`: анимацию начинает кадр.
#[test]
fn link_media_change_starts_animation_in_frame() {
    let (mut p, server) = page("<div class=x></div>");
    idle(&mut p);
    p.evaluate(
        "document.addEventListener('animationstart', () => fetch('/start'));\
         const l = document.createElement('link'); l.rel = 'stylesheet'; l.media = 'print'; l.href = '/anim.css';\
         document.head.append(l); 0",
    )
    .expect("вставка таблицы");
    idle(&mut p);
    assert_eq!(seen(&server), ["/anim.css"]);
    p.evaluate("l.media = 'all'; 0").expect("смена media");
    idle(&mut p);
    assert_eq!(seen(&server), ["/anim.css", "/late.png", "/start"]);
}

/// Смена таблиц сама стиль не считает: это делает заказанный ею кадр (ADR 142).
#[test]
fn sheets_are_rebuilt_by_frame() {
    let (mut p, _) = page("<div class=x></div><style id=s>.y{color:red}</style>");
    idle(&mut p);
    for change in [
        "const n = document.createElement('style'); n.textContent = '.x{color:red}'; document.head.append(n)",
        "document.getElementById('s').firstChild.data = '.y{color:blue}'",
        "document.styleSheets[0].insertRule('.z{color:red}')",
        "const c = new CSSStyleSheet; c.replaceSync('.x{top:0}'); document.adoptedStyleSheets = [c]",
        "n.media = 'print'",
        "n.remove()",
    ] {
        let before = (p.evaluate("performance.now()"), untra_dom::style_rebuild_count_for_testing());
        p.evaluate(&format!("{change}; 0")).expect("правка");
        assert_eq!(untra_dom::style_rebuild_count_for_testing(), before.1, "{change}");
        idle(&mut p);
        assert_ne!(p.evaluate("performance.now()"), before.0, "{change}");
    }
}

/// Кадров нет (профиль без частоты экрана): таблица после разбора всё равно запрашивает
/// изображение своего правила — стиль обновляется сразу, как сделал бы кадр.
#[test]
fn late_sheet_without_frames_loads_images() {
    let (mut p, server) = page_with("<div class=x></div>", None);
    idle(&mut p);
    p.evaluate(
        "const l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '/late.css';\
         document.head.append(l); 0",
    )
    .expect("вставка таблицы");
    idle(&mut p);
    let seen = server.seen.lock().unwrap().clone();
    assert!(seen.iter().any(|s| s == "/late.css") && seen.iter().any(|s| s == "/late.png"), "{seen:?}");
}

#[test]
fn window_properties_has_no_enumerated_names() {
    let (mut p, _) = page("<div id=foo></div><img name=pic><form name=f></form>");
    idle(&mut p);
    let r = p
        .evaluate(
            "const WP = Object.getPrototypeOf(Window.prototype);\
             [Object.getOwnPropertyNames(WP).length, 'foo' in window, 'pic' in WP, 'nope' in WP,\
              Object.getOwnPropertyDescriptor(WP, 'f').value === document.forms[0],\
              (foo = 5, foo), Object.hasOwn(window, 'foo'), WP.foo === document.getElementById('foo')].join()",
        )
        .expect("eval");
    assert_eq!(r, "0,true,true,false,true,5,true,true");
}

