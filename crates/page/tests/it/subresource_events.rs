#![forbid(unsafe_code)]
//! Исходы подресурсов как в Chrome 157: `load`/`error` элемента — отдельной задачей после ответа
//! (Blink `ImageLoader::ImageNotifyFinished`, `HTMLLinkElement::ScheduleEvent`); ORB сетевого
//! сервиса для непрозрачных ответов всех назначений — блок как сетевая ошибка
//! (`OpaqueResponseBlockingAnalyzer::ShouldHandleBlockedResponseAs`); статус изображения не важен.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::thread::JoinHandle;
use std::time::Instant;
use untra_page::{
    BODY_BUFFER, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url,
};
use untra_profile::Profile;

/// PNG 1×1 с полным IHDR: у обрезанного заголовка без размера Blink (`ImageDecoder::SetSize` не
/// вызван, декодирование не удалось) даёт `error`.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";
const DOC: &str = "https://a.test/page.html";

/// Ответы по пути; другой хост — непрозрачный ответ (`no-cors`); `/held*` — ответ за тестом;
/// `/endless<статус>` — бесконечный поток ([`endless`]).
#[derive(Default)]
struct Server {
    held: Mutex<Vec<(Request, Reply)>>,
    endless: Mutex<Vec<JoinHandle<(usize, bool)>>>,
}

const CHUNK: usize = 64 * 1024;

/// Бесконечное тело потоком: куски по [`CHUNK`], пока есть место, до отмены страницей (не
/// дольше 10 с). Итог — отдано байт и была ли отмена.
fn endless(request: Request, reply: Reply, status: u16) -> JoinHandle<(usize, bool)> {
    std::thread::spawn(move || {
        let mut sink = reply.stream(Response {
            nav: None,
            status,
            headers: vec![("content-type".into(), "video/webm".into())],
            body: b"\x1a\x45\xdf\xa3\x01\0\0\0".to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
        });
        let (mut sent, deadline) = (0, Instant::now() + Duration::from_secs(10));
        while !sink.is_cancelled() && Instant::now() < deadline {
            if sink.has_room() {
                sink.push(vec![0; CHUNK]);
                sent += CHUNK;
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        (sent, sink.is_cancelled())
    })
}

fn respond(request: Request, reply: Reply) {
    let (status, ty, body): (u16, &str, &[u8]) = match request.url.path() {
        "/404.png" => (404, "image/png", PNG),
        "/html.png" => (200, "text/html", b"<!DOCTYPE html><p>"),
        "/sheet.css" => (200, "text/html", b"<!DOCTYPE html><p>"),
        "/ok.css" => (200, "text/css", b"p {}"),
        "/s.js" => (200, "text/html", b"<!DOCTYPE html><p>"),
        "/v.webm" => (206, "video/webm", b"\x1a\x45\xdf\xa3\x01\0\0\0"),
        "/404.webm" => (404, "text/html", b"<!DOCTYPE html><p>"),
        _ => (200, "image/png", PNG),
    };
    let tainting = if request.url.host_str() == Some("a.test") { Tainting::Basic } else { Tainting::Opaque };
    reply.send(Ok(Response {
        nav: None,
        status,
        headers: vec![("content-type".into(), ty.into())],
        body: body.to_vec(),
        url: request.url,
        redirects: vec![],
        status_text: String::new(),
        tainting,
    }));
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        if let Some(status) = request.url.path().strip_prefix("/endless") {
            let status = status.parse().unwrap();
            self.endless.lock().unwrap().push(endless(request, reply, status));
        } else if request.url.path().starts_with("/held") {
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

fn page(body: &str) -> (Page, Arc<Server>) {
    let server = Arc::new(Server::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(server.clone()),
        profile: Some(Arc::new(profile())),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><html><head><script>var log = [];</script></head><body>{body}");
    let p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    (p, server)
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn log(p: &mut Page) -> String {
    p.evaluate("log.join()").unwrap()
}

/// Ответ разбирается задачей `Networking`, событие элемента — следующей задачей, а `load` окна
/// ждёт его.
#[test]
fn event_is_separate_task() {
    let (mut p, server) = page(
        "<img src='/held.png' onload=\"log.push('img')\">\
         <script>addEventListener('load', () => log.push('window'))</script>",
    );
    // Ответа нет — задач нет, но загрузка не закончена.
    let wait = RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(50) };
    assert_ne!(p.run_until_idle(wait), RunOutcome::Idle);
    assert_eq!(log(&mut p), "");
    let (request, reply) = server.held.lock().unwrap().pop().expect("запрос изображения");
    respond(request, reply);
    p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_secs(10) });
    assert_eq!(log(&mut p), "", "событие не в задаче ответа");
    idle(&mut p);
    assert_eq!(log(&mut p), "img,window");
}

/// Статус изображения не важен; непрозрачный HTML вместо изображения, таблица стилей и скрипт —
/// блок ORB, то есть `error`; тот же ответ своего происхождения ORB не проверяет.
#[test]
fn orb_and_status() {
    let (mut p, _) = page(
        "<img src='https://b.test/404.png' onload=\"log.push('404:load')\" onerror=\"log.push('404:error')\">\
         <img src='https://b.test/html.png' onload=\"log.push('html:load')\" onerror=\"log.push('html:error')\">\
         <link rel=stylesheet href='https://b.test/sheet.css' onload=\"log.push('css:load')\" onerror=\"log.push('css:error')\">\
         <link rel=stylesheet href='/sheet.css' onload=\"log.push('same:load')\" onerror=\"log.push('same:error')\">\
         <link rel=stylesheet href='https://b.test/ok.css' onload=\"log.push('ok:load')\" onerror=\"log.push('ok:error')\">\
         <script src='https://b.test/s.js' onload=\"log.push('js:load')\" onerror=\"log.push('js:error')\"></script>",
    );
    idle(&mut p);
    let got = log(&mut p);
    let mut got: Vec<&str> = got.split(',').collect();
    got.sort_unstable();
    assert_eq!(got, ["404:load", "css:error", "html:error", "js:error", "ok:load", "same:load"]);
}

/// Исход предзагрузки `link`: скрипт — ошибка при статусе от 400 и при блоке ORB; сырой ресурс
/// (`as=fetch`) статус не проверяет, а блок ORB у назначения `empty` — пустой ответ, то есть `load`.
#[test]
fn link_preload_outcome() {
    let (mut p, _) = page(
        "<link rel=preload as=script href=/ok.js onload=\"log.push('js:load')\" onerror=\"log.push('js:error')\">\
         <link rel=preload as=script href=/404.png onload=\"log.push('js404:load')\" onerror=\"log.push('js404:error')\">\
         <link rel=preload as=script href='https://b.test/s.js' onload=\"log.push('orb:load')\" onerror=\"log.push('orb:error')\">\
         <link rel=preload as=fetch href=/404.png onload=\"log.push('raw404:load')\" onerror=\"log.push('raw404:error')\">\
         <link rel=preload as=fetch href='https://b.test/s.js' onload=\"log.push('raworb:load')\" onerror=\"log.push('raworb:error')\">",
    );
    idle(&mut p);
    let got = log(&mut p);
    let mut got: Vec<&str> = got.split(',').collect();
    got.sort_unstable();
    assert_eq!(got, ["js404:error", "js:load", "orb:error", "raw404:load", "raworb:load"]);
}

/// Исход предзагрузки шрифта и `prefetch`: ошибка при статусе от 400 и при сетевой ошибке ORB (у
/// шрифта; `prefetch` — назначение `empty`: блок ORB — пустой ответ, то есть `load`); дорожка
/// статус не проверяет, а блок ORB — ошибка.
#[test]
fn link_font_track_prefetch_outcome() {
    let (mut p, _) = page(
        "<link rel=preload as=font href=/f.woff2 onload=\"log.push('font:load')\" onerror=\"log.push('font:error')\">\
         <link rel=preload as=font href=/404.png onload=\"log.push('font404:load')\" onerror=\"log.push('font404:error')\">\
         <link rel=preload as=font href='https://b.test/s.js' onload=\"log.push('fontorb:load')\" onerror=\"log.push('fontorb:error')\">\
         <link rel=preload as=track href=/404.png onload=\"log.push('track404:load')\" onerror=\"log.push('track404:error')\">\
         <link rel=preload as=track href='https://b.test/s.js' onload=\"log.push('trackorb:load')\" onerror=\"log.push('trackorb:error')\">\
         <link rel=prefetch href=/p onload=\"log.push('pf:load')\" onerror=\"log.push('pf:error')\">\
         <link rel=prefetch href=/404.png onload=\"log.push('pf404:load')\" onerror=\"log.push('pf404:error')\">\
         <link rel=prefetch href='https://b.test/s.js' onload=\"log.push('pforb:load')\" onerror=\"log.push('pforb:error')\">",
    );
    idle(&mut p);
    let got = log(&mut p);
    let mut got: Vec<&str> = got.split(',').collect();
    got.sort_unstable();
    assert_eq!(
        got,
        [
            "font404:error",
            "font:load",
            "fontorb:error",
            "pf404:error",
            "pf:load",
            "pforb:load",
            "track404:load",
            "trackorb:error"
        ]
    );
}

const MEDIA_LOG: &str = "for (const t of ['loadstart', 'progress', 'error', 'suspend', 'stalled'])\
     document.querySelector('video, audio').addEventListener(t, e => log.push(e.type));\
     addEventListener('load', () => log.push('window'));";

/// Ресурс медиа: `loadstart` до ответа, ответ из сети с контейнером — без ошибки; `load` окна
/// ждёт исхода.
#[test]
fn media_loads() {
    let (mut p, server) = page(&format!("<video src=/held.webm></video><script>{MEDIA_LOG}</script>"));
    let wait = RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(50) };
    assert_ne!(p.run_until_idle(wait), RunOutcome::Idle);
    assert_eq!(log(&mut p), "loadstart");
    let (mut request, reply) = server.held.lock().unwrap().pop().expect("запрос видео");
    request.url.set_path("/v.webm");
    respond(request, reply);
    idle(&mut p);
    let got = log(&mut p);
    assert!(got.starts_with("loadstart,"), "{got}");
    assert!(!got.contains("error"), "{got}");
    assert!(got.contains("window"), "{got}");
    assert_eq!(p.evaluate("String(document.querySelector('video').error)").unwrap(), "null");
}

/// Статус 404 у ресурса медиа — `error` элемента (`MEDIA_ERR_SRC_NOT_SUPPORTED`), затем `load`
/// окна.
#[test]
fn media_error_on_404() {
    let (mut p, _) = page(&format!("<audio src=/404.webm></audio><script>{MEDIA_LOG}</script>"));
    idle(&mut p);
    assert_eq!(log(&mut p), "loadstart,error,window");
    assert_eq!(p.evaluate("String(document.querySelector('audio').error.code)").unwrap(), "4");
}

/// Бесконечный ответ медиа: документу — начало тела, `load` окна приходит, загрузка отменена, а
/// отданное ограничено буфером тела (память не растёт).
#[test]
fn media_endless_is_cancelled() {
    let (mut p, server) = page(&format!("<video src=/endless200></video><script>{MEDIA_LOG}</script>"));
    idle(&mut p);
    let got = log(&mut p);
    assert!(got.starts_with("loadstart,") && got.ends_with(",window") && !got.contains("error"), "{got}");
    let (sent, cancelled) = server.endless.lock().unwrap().pop().expect("запрос видео").join().unwrap();
    assert!(cancelled, "загрузка не отменена");
    assert!(sent <= BODY_BUFFER + CHUNK, "отдано {sent} байт");
}

/// Статус 404 у бесконечного ответа — `error` без чтения тела, загрузка отменена.
#[test]
fn media_endless_404_is_error() {
    let (mut p, server) = page(&format!("<audio src=/endless404></audio><script>{MEDIA_LOG}</script>"));
    idle(&mut p);
    assert_eq!(log(&mut p), "loadstart,error,window");
    let (sent, cancelled) = server.endless.lock().unwrap().pop().expect("запрос аудио").join().unwrap();
    assert!(cancelled, "загрузка не отменена");
    assert!(sent <= BODY_BUFFER + CHUNK, "отдано {sent} байт");
}
