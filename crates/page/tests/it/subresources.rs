#![forbid(unsafe_code)]
//! Подресурсы элементов и сканера предзагрузки (Blink `HTMLPreloadScanner`, `LinkStyle`,
//! `ImageLoader`): порядок запросов, `srcset`/`sizes`/`picture` по профилю, `loading=lazy`,
//! `crossorigin` и `referrerpolicy`, вставка из скрипта и отсечка повторов.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{
    CredentialsMode, Destination, LoadOptions, Page, Reply, Request, RequestMode, ResourceLoader, Response, RunLimits,
    RunOutcome, Url,
};
use untra_profile::Profile;

/// Загрузчик в памяти: скрипты — пустые, прочее — пустой ответ 200.
#[derive(Default)]
struct Log(Mutex<Vec<Request>>);

impl ResourceLoader for Log {
    fn start(&self, request: Request, reply: Reply) {
        self.0.lock().unwrap().push(request.clone());
        let ty = if request.destination == Destination::Script { "text/javascript" } else { "text/plain" };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![("content-type".into(), ty.into())],
            body: vec![],
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
        }));
    }
}

const DOC: &str = "https://a.test/dir/page.html";

fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

fn page(body: &str) -> (Page, Arc<Log>) {
    page_on(profile(), body)
}

fn page_on(profile: Profile, body: &str) -> (Page, Arc<Log>) {
    let log = Arc::new(Log::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(log.clone()),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><html><head></head><body>{body}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    (p, log)
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

/// Пути запросов (с назначением) по порядку и очистка журнала.
fn take(log: &Log) -> Vec<(String, Destination)> {
    std::mem::take(&mut *log.0.lock().unwrap()).into_iter().map(|r| (r.url.path().to_string(), r.destination)).collect()
}

fn paths(log: &Log) -> Vec<String> {
    take(log).into_iter().map(|(p, _)| p).collect()
}

/// Блокирующие таблица стилей, скрипт и изображение — по порядку документа, затем `async` и
/// `defer`; элементы ресурс сканера не запрашивают повторно. Последним — `/favicon.ico`: его
/// запрашивает браузер после `load` (ADR 102; Blink `ProgressTracker::ProgressCompleted` →
/// `LocalFrame::UpdateFaviconURL`, `Document::IconURLs` — значок по умолчанию у `http(s)`).
#[test]
fn preload_order() {
    let (_p, log) = page(
        "<link rel=stylesheet href=/c.css><script src=/s.js></script><img src=/i.png>\
         <script async src=/a.js></script><script defer src=/d.js></script>",
    );
    let (s, i, sc) = (Destination::Style, Destination::Image, Destination::Script);
    assert_eq!(
        take(&log),
        vec![
            ("/c.css".into(), s),
            ("/s.js".into(), sc),
            ("/i.png".into(), i),
            ("/a.js".into(), sc),
            ("/d.js".into(), sc),
            ("/favicon.ico".into(), Destination::Favicon),
        ]
    );
}

/// Чего сканер не берёт, а элемент берёт или нет: `media=print` и `alternate` грузит элемент,
/// `disabled`, чужой `type`, `data:`, `template` и `loading=lazy` — никто. Профиль — без частоты
/// экрана: с кадрами видимое `loading=lazy` грузит наблюдатель пересечений (`lazy_scroll.rs`).
#[test]
fn what_loads() {
    let mut frameless = profile();
    frameless.screen.refresh_rate = None;
    let (mut p, log) = page_on(
        frameless,
        "<link rel=stylesheet href=/a.css media=print><link rel='alternate stylesheet' href=/b.css>\
         <link rel=stylesheet href=/c.css disabled><link rel=stylesheet href=/d.css type=text/plain>\
         <link rel=icon href=/e.css><img src='data:image/png,x'><template><img src=/t.png></template>\
         <img src=/l.png loading=lazy><img src='/f.png#x'><img src=/f.png>",
    );
    // Последним — значок вкладки после `load` (ADR 102).
    assert_eq!(paths(&log), ["/f.png", "/a.css", "/b.css", "/favicon.ico"]);
    // Снятие `lazy` грузит отложенное.
    p.evaluate("document.querySelector('[loading]').setAttribute('loading', 'eager')").unwrap();
    idle(&mut p);
    assert_eq!(paths(&log), ["/l.png"]);
    // Снятие `disabled` и смена `type` — загрузка.
    p.evaluate("document.querySelector('[disabled]').removeAttribute('disabled'); \
                document.querySelector('[type]').setAttribute('type', 'text/css'); 1")
        .unwrap();
    idle(&mut p);
    assert_eq!(paths(&log), ["/c.css", "/d.css"]);
}

/// `srcset` с плотностью и шириной, `sizes`, `picture` с `media` и `type` — по профилю. Плотность 2
/// задана явно: при 1 подходил бы первый кандидат и без её учёта.
#[test]
fn srcset_sizes_picture() {
    let mut hidpi = profile();
    hidpi.screen.device_pixel_ratio = 2.0;
    let (mut p, log) = page_on(
        hidpi,
        "<img srcset='/x1.png 1x, /x2.png 2x, /x3.png 3x'>\
         <img sizes='(max-width: 1px) 1000px, 100px' srcset='/w100.png 100w, /w400.png 400w' src=/w.png>\
         <picture><source media=print srcset=/p.png><source type=image/foo srcset=/f.png>\
         <source srcset=/ok.png><img src=/fallback.png></picture>",
    );
    // Последним — значок вкладки после `load` (ADR 102).
    assert_eq!(paths(&log), ["/x2.png", "/w400.png", "/ok.png", "/favicon.ico"]);
    // Новый `source` впереди — `img` выбирает заново.
    p.evaluate("let s = document.createElement('source'); s.setAttribute('srcset', '/new.png'); \
                document.querySelector('picture').prepend(s); 1")
        .unwrap();
    idle(&mut p);
    assert_eq!(paths(&log), ["/new.png"]);
}

/// `crossorigin` — режим и учётные данные; `referrerpolicy` (у `img` — с устаревшими словами).
#[test]
fn cross_origin_and_referrer() {
    let (_p, log) = page(
        "<img src=/a.png crossorigin referrerpolicy=never>\
         <link rel=stylesheet href=/b.css crossorigin=use-credentials referrerpolicy=origin>\
         <img src='https://b.test/c.png'>",
    );
    let got: Vec<_> = std::mem::take(&mut *log.0.lock().unwrap())
        .into_iter()
        .map(|r| (r.url.to_string(), r.mode, r.credentials, r.referrer))
        .collect();
    let s = |x: &str| Some(x.to_string());
    assert_eq!(
        got,
        vec![
            ("https://a.test/a.png".into(), RequestMode::Cors, CredentialsMode::SameOrigin, None),
            ("https://a.test/b.css".into(), RequestMode::Cors, CredentialsMode::Include, s("https://a.test/")),
            ("https://b.test/c.png".into(), RequestMode::NoCors, CredentialsMode::Include, s("https://a.test/")),
            // Значок вкладки после `load` (ADR 102): реферер — по политике документа.
            ("https://a.test/favicon.ico".into(), RequestMode::NoCors, CredentialsMode::Include, s(DOC)),
        ]
    );
}

/// Вставка из скрипта: `link` — при подключении, `img` — без подключения; повтор того же
/// ресурса не запрашивается, смена режима `crossorigin` — запрашивается.
#[test]
fn from_script() {
    let (mut p, log) = page("");
    // Значок вкладки — после `load`, до вставок скрипта (ADR 102).
    assert_eq!(paths(&log), ["/favicon.ico"]);
    p.evaluate(
        "let img = src => { let i = document.createElement('img'); i.setAttribute('src', src); return i; }; \
         let l = document.createElement('link'); l.setAttribute('rel', 'stylesheet'); l.setAttribute('href', '/s.css'); \
         let detached = l.cloneNode(); detached.setAttribute('href', '/no.css'); \
         document.head.append(l); \
         img('/i.png'); img('/i.png#frag'); \
         let c = document.createElement('img'); c.setAttribute('crossorigin', ''); c.setAttribute('src', '/i.png'); 1",
    )
    .unwrap();
    idle(&mut p);
    assert_eq!(paths(&log), ["/s.css", "/i.png", "/i.png"]);
    p.evaluate("document.body.append(document.createElement('link')); \
                document.querySelector('link').setAttribute('href', '/s.css?2'); 1")
        .unwrap();
    idle(&mut p);
    assert_eq!(paths(&log), ["/s.css"]);
}

/// Предзагрузка `link`: `as=script` — назначение `script`, `as=fetch` — `empty`, `as=font` —
/// `font`, `as=track` — `track`, `rel=prefetch` — `prefetch`; режим и учётные данные по
/// `crossorigin`.
#[test]
fn link_preload() {
    let (_p, log) = page(
        "<link rel=preload as=script href=/a.js>\
         <link rel=preload as=fetch href=/b crossorigin>\
         <link rel=preload as=script href='https://b.test/c.js' crossorigin=use-credentials referrerpolicy=no-referrer>\
         <link rel=preload as=fetch href=/d>\
         <link rel=preload as=font href=/e.woff2 crossorigin>\
         <link rel=preload as=track href=/f.vtt>\
         <link rel=prefetch href=/g>\
         <link rel=prefetch href=/h crossorigin=use-credentials>",
    );
    let got: Vec<_> = std::mem::take(&mut *log.0.lock().unwrap())
        .into_iter()
        .map(|r| (r.url.path().to_string(), r.destination, r.mode, r.credentials, r.referrer.is_some()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("/a.js".into(), Destination::Script, RequestMode::NoCors, CredentialsMode::Include, true),
            ("/b".into(), Destination::Empty, RequestMode::Cors, CredentialsMode::SameOrigin, true),
            ("/c.js".into(), Destination::Script, RequestMode::Cors, CredentialsMode::Include, false),
            ("/d".into(), Destination::Empty, RequestMode::NoCors, CredentialsMode::Include, true),
            ("/e.woff2".into(), Destination::Font, RequestMode::Cors, CredentialsMode::SameOrigin, true),
            ("/f.vtt".into(), Destination::Track, RequestMode::NoCors, CredentialsMode::Include, true),
            ("/g".into(), Destination::Prefetch, RequestMode::NoCors, CredentialsMode::Include, true),
            ("/h".into(), Destination::Prefetch, RequestMode::Cors, CredentialsMode::Include, true),
            // Значок вкладки браузера после `load` (ADR 102).
            ("/favicon.ico".into(), Destination::Favicon, RequestMode::NoCors, CredentialsMode::Include, true),
        ]
    );
}

/// Ресурс `<audio>`/`<video>`: назначение `audio`/`video`, режим и учётные данные по
/// `crossorigin`, реферер документа; `preload=none` — без запроса.
#[test]
fn media_request() {
    let (_p, log) = page(
        "<video src=/v.webm></video><audio src='https://b.test/a.ogg' crossorigin></audio>\
         <video src=/n.webm preload=none></video>",
    );
    let mut got: Vec<_> = std::mem::take(&mut *log.0.lock().unwrap())
        .into_iter()
        .map(|r| (r.url.path().to_string(), r.destination, r.mode, r.credentials, r.referrer, r.initiator))
        .collect();
    got.sort_by(|a, b| a.0.cmp(&b.0));
    let origin = Some("https://a.test".to_string());
    assert_eq!(
        got,
        vec![
            ("/a.ogg".into(), Destination::Audio, RequestMode::Cors, CredentialsMode::SameOrigin, Some("https://a.test/".into()), origin.clone()),
            // Значок вкладки после `load` (ADR 102).
            ("/favicon.ico".into(), Destination::Favicon, RequestMode::NoCors, CredentialsMode::Include, Some(DOC.into()), origin.clone()),
            ("/v.webm".into(), Destination::Video, RequestMode::NoCors, CredentialsMode::Include, Some(DOC.into()), origin),
        ]
    );
}

/// `video poster` (Blink `HTMLVideoElement::ParseAttribute` → `HTMLImageLoader`): постер грузится
/// как изображение без бокса, из разбора, из скрипта и при смене атрибута; пустой, из пробелов и
/// `data:` — нет; у `video` без `poster` запроса изображения нет.
#[test]
fn video_poster() {
    let (mut p, log) = page(
        "<video poster=/p1.jpg preload=none></video><video poster='  /p2.jpg ' style='display:none' preload=none></video>\
         <video poster='' preload=none></video><video poster='data:image/gif;base64,R0lGODlhAQABAAAAACw=' preload=none></video>\
         <video preload=none></video>",
    );
    // Последним — значок вкладки после `load` (ADR 102); смена постера его не повторяет.
    assert_eq!(
        take(&log),
        [("/p1.jpg".into(), Destination::Image), ("/p2.jpg".into(), Destination::Image), ("/favicon.ico".into(), Destination::Favicon)]
    );
    p.evaluate("document.querySelector('video:last-of-type').setAttribute('poster', '/p3.jpg'); 1").unwrap();
    p.evaluate("const v = document.createElement('video'); v.preload = 'none'; v.poster = '/p4.jpg'; 1").unwrap();
    idle(&mut p);
    assert_eq!(take(&log), [("/p3.jpg".into(), Destination::Image), ("/p4.jpg".into(), Destination::Image)]);
}
