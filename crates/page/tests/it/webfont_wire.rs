#![forbid(unsafe_code)]
//! Грани веб-шрифтов в раскладке как в Chrome 157 (Blink `FontFallbackIterator::Next` →
//! `BeginLoadIfNeeded`, `CSSSegmentedFontFace::GetFontData`, `FontFaceCache`): шейпинг текста
//! семейством документа грузит грани, чей `unicode-range` содержит его символы (не только первый);
//! пока грань грузится, текст меряет запасной шрифт; пришедшая грань — перемер.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{Destination, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};
use untra_profile::Profile;

const DOC: &str = "https://a.test/page.html";
const WOFF2: &[u8] = include_bytes!("../../../gfx/tests/data/webfont/KaTeX_Main-Regular.woff2");

/// Шрифты по пути; `/held*` — ответ за тестом. Запросы — в журнал.
#[derive(Default)]
struct Server {
    held: Mutex<Vec<(Request, Reply)>>,
    seen: Mutex<Vec<Request>>,
}

fn respond(request: Request, reply: Reply) {
    let (status, ty, body): (u16, &str, Vec<u8>) = match request.url.path() {
        "/missing.woff2" => (404, "text/html", b"no".to_vec()),
        p if p.ends_with(".woff2") => (200, "font/woff2", WOFF2.to_vec()),
        _ => (404, "text/plain", Vec::new()),
    };
    reply.send(Ok(Response {
        nav: None,
        status,
        headers: vec![("content-type".into(), ty.into())],
        body,
        url: request.url,
        redirects: vec![],
        status_text: String::new(),
        tainting: Tainting::Basic,
    }));
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push(request.clone());
        if request.url.path().starts_with("/held") {
            self.held.lock().unwrap().push((request, reply));
        } else {
            respond(request, reply);
        }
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

/// Адреса запросов шрифтов (назначение `font`), по алфавиту.
fn fonts(server: &Server) -> Vec<String> {
    let mut v: Vec<String> =
        server.seen.lock().unwrap().iter().filter(|r| r.destination == Destination::Font).map(|r| r.url.to_string()).collect();
    v.sort();
    v
}

fn width(p: &mut Page, id: &str) -> String {
    p.evaluate(&format!("document.getElementById('{id}').getBoundingClientRect().width")).unwrap()
}

/// Сегменты `unicode-range` (как `inter-roman-cyrillic`/`latin` у vuejs.org): кириллица не
/// первым символом текста — грань кириллицы грузится шейпингом; греческая не нужна никому.
#[test]
fn later_chars_load_their_range() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: R; src: url(cyr.woff2); unicode-range: U+0400-045F }\
         @font-face { font-family: R; src: url(greek.woff2); unicode-range: U+0370-03FF }\
         @font-face { font-family: R; src: url(lat.woff2); unicode-range: U+0000-00FF }\
         body { font-family: R }</style>",
        "<p>latin текст</p>",
    );
    idle(&mut p);
    assert_eq!(fonts(&server), ["https://a.test/cyr.woff2", "https://a.test/lat.woff2"]);
}

/// Семейство не первое в `font-family`, но до него доходит шейпинг: символ, которого нет у
/// шрифтов раньше по списку, грузит грань с его диапазоном.
#[test]
fn fallback_family_range_loaded() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: Lat; src: url(lat.woff2); unicode-range: U+0000-00FF }\
         @font-face { font-family: Cjk; src: url(cjk.woff2); unicode-range: U+4E00-9FFF }</style>",
        "<p style='font-family: Lat, Cjk'>abc 水</p><p style='font-family: Lat, Cjk'>abc</p>",
    );
    idle(&mut p);
    assert_eq!(fonts(&server), ["https://a.test/cjk.woff2", "https://a.test/lat.woff2"]);
}

/// Пока грань грузится, текст меряет запасной шрифт (как без `@font-face`); пришла — перемер
/// гранью без запроса геометрии скриптом в промежутке.
#[test]
fn text_remeasured_after_font_arrives() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: A; src: url(held.woff2) } span { white-space: pre }</style>",
        "<span id=a style='font-family: A'>Mmmmm iiiii</span><br><span id=b>Mmmmm iiiii</span>",
    );
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(50) });
    assert_eq!(fonts(&server), ["https://a.test/held.woff2"]);
    let fallback = width(&mut p, "b");
    assert_eq!(width(&mut p, "a"), fallback);
    let held: Vec<_> = server.held.lock().unwrap().drain(..).collect();
    for (r, reply) in held {
        respond(r, reply);
    }
    idle(&mut p);
    assert_ne!(width(&mut p, "a"), fallback);
    assert_eq!(width(&mut p, "b"), fallback);
}

/// Все грани семейства в ошибке — семейство не из документа: шрифт профиля или следующее.
#[test]
fn failed_family_falls_back() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: A; src: url(missing.woff2) } span { white-space: pre }</style>",
        "<span id=a style='font-family: A'>Mmmmm iiiii</span><br><span id=b>Mmmmm iiiii</span>",
    );
    idle(&mut p);
    assert_eq!(fonts(&server), ["https://a.test/missing.woff2"]);
    assert_eq!(width(&mut p, "a"), width(&mut p, "b"));
}
