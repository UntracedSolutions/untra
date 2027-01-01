#![forbid(unsafe_code)]
//! Готовность явного снимка (`Page::capture_screenshot`). Ожидания сняты с Chrome 157 (Windows, `Page.captureScreenshot`
//! с `captureBeyondViewport` и без): ресурс в пути — в снимке его нет и снимок его не ждёт; пришёл в пределах кадра —
//! есть; ленивая вне области не запрошена и снимка не держит. Страница снимков не замечает.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use untra_page::{
    ClipRect, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, ScreenshotParams, Tainting, Url,
};

const WOFF2: &[u8] = include_bytes!("../../../gfx/tests/data/webfont/KaTeX_Main-Regular.woff2");
const SVG: &[u8] = b"<svg xmlns='http://www.w3.org/2000/svg' width='200' height='100'><rect width='200' height='100' fill='#0080ff'/></svg>";

/// Одноцветная картинка BMP `w`x`h` без сжатия.
fn bmp(w: u32, h: u32) -> Vec<u8> {
    let row = (w * 3).next_multiple_of(4);
    let mut b = b"BM".to_vec();
    for v in [54 + row * h, 0, 54, 40, w, h, 1 | 24 << 16, 0, row * h, 0, 0, 0, 0] {
        b.extend(v.to_le_bytes());
    }
    b.resize((54 + row * h) as usize, 0x40);
    b
}

struct Server {
    html: String,
    seen: Mutex<Vec<String>>,
    /// Ответы на всё, кроме документов: отдаются тестом.
    held: Mutex<Vec<(Request, Reply)>>,
}

fn answer(request: &Request, reply: Reply, html: &str) {
    let (ty, body) = match request.url.path() {
        "/page.html" => ("text/html; charset=utf-8", html.as_bytes().to_vec()),
        "/frame.html" => ("text/html", b"<!DOCTYPE html><body style='margin:0'><img src=/small.bmp width=150 height=60>".to_vec()),
        "/font.woff2" => ("font/woff2", WOFF2.to_vec()),
        "/small.bmp" => ("image/bmp", bmp(20, 10)),
        // Больше мегабайта: порог отложенного декодирования Chrome (`tile_manager_settings.h`).
        "/big.bmp" => ("image/bmp", bmp(800, 600)),
        "/pic.svg" => ("image/svg+xml", SVG.to_vec()),
        other => panic!("запрос {other}"),
    };
    reply.send(Ok(Response {
        status: 200,
        headers: vec![("content-type".into(), ty.into())],
        body,
        url: request.url.clone(),
        redirects: vec![],
        status_text: String::new(),
        tainting: Tainting::Basic,
        nav: None,
    }));
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_owned();
        self.seen.lock().unwrap().push(path.clone());
        if path.ends_with(".html") {
            answer(&request, reply, &self.html);
        } else {
            self.held.lock().unwrap().push((request, reply));
        }
    }
}

impl Server {
    /// Отдать удержанное, чей путь начинается с `path`.
    fn give(&self, path: &str) {
        let ready: Vec<_> = {
            let mut held = self.held.lock().unwrap();
            held.extract_if(.., |(r, _)| r.url.path().starts_with(path)).collect()
        };
        for (request, reply) in ready {
            answer(&request, reply, &self.html);
        }
    }
}

struct Shown {
    p: Page,
    server: Arc<Server>,
}

/// Страница в покое: всё удерживаемое запрошено. Кадр длится `1 / hz` с.
fn open(html: &str, hz: f64) -> Shown {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    profile.screen.refresh_rate = Some(hz);
    let html = format!("<!DOCTYPE html><link rel=icon href='data:,'><body style='margin:0'>{html}");
    let server = Arc::new(Server { html, seen: Mutex::default(), held: Mutex::default() });
    let opts = LoadOptions { virtual_time: true, loader: Some(server.clone()), profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let p = Page::load_url(Url::parse("https://a.test/page.html").unwrap(), opts).expect("загрузка");
    let mut s = Shown { p, server };
    s.run(100);
    s
}

impl Shown {
    fn run(&mut self, ms: u64) -> RunOutcome {
        self.p.run_until_idle(RunLimits { max_tasks: 100_000, max_time: Duration::from_millis(ms) })
    }

    fn shot(&mut self, beyond: bool) -> Vec<u8> {
        // Область — рамка случая, как в замере.
        let clip = Some(ClipRect { x: 0.0, y: 0.0, width: 300.0, height: 200.0 });
        self.p.capture_screenshot(ScreenshotParams { clip, capture_beyond_viewport: beyond, ..ScreenshotParams::default() }).expect("снимок")
    }

    fn unloaded(&self) -> Vec<(&'static str, String)> {
        self.p.screenshot_unloaded().iter().map(|u| (u.kind, u.url.clone())).collect()
    }
}

fn font(display: &str) -> String {
    format!(
        "<style>@font-face {{ font-family: W; src: url(/font.woff2); font-display: {display} }}</style>\
         <p style='font: 40px W, sans-serif; margin: 0'>Rag & 123</p>"
    )
}

/// Случаи замера: имя, страница, вид ресурса. `font-display: optional` тут нет: опоздавший шрифт Chrome не применяет
/// вовсе, это не путь снимка.
fn cases() -> Vec<(String, String, &'static str)> {
    let mut all: Vec<_> = ["auto", "block", "swap", "fallback"].map(|d| (format!("font-{d}"), font(d), "font")).into();
    for (name, html) in [
        ("img", "<img src=/small.bmp width=200 height=100>"),
        ("bg", "<div style='width:200px;height:100px;background:url(/small.bmp)'></div>"),
        ("svg", "<img src=/pic.svg width=200 height=100>"),
        ("async-small", "<img decoding=async src=/small.bmp width=200 height=100>"),
        ("async-big", "<img decoding=async src=/big.bmp width=200 height=100>"),
        ("sync-big", "<img decoding=sync src=/big.bmp width=200 height=100>"),
        ("bg-big", "<div style='width:200px;height:100px;background:url(/big.bmp)'></div>"),
        ("iframe", "<iframe src=/frame.html width=200 height=100 style='border:0'></iframe>"),
        ("lazy-in", "<img loading=lazy src=/small.bmp width=200 height=100>"),
    ] {
        all.push((name.into(), html.into(), "image"));
    }
    all
}

#[test]
fn pending_is_named_and_not_awaited() {
    for (name, html, kind) in cases() {
        for beyond in [false, true] {
            let mut s = open(&html, 60.0);
            let held: Vec<_> = s.server.held.lock().unwrap().iter().map(|(r, _)| (kind, r.url.to_string())).collect();
            assert_eq!(held.len(), 1, "{name}: запрос");
            let before = s.shot(beyond);
            assert_eq!(s.unloaded(), held, "{name} {beyond}: не пришедшее названо");
            s.server.give("/");
            s.run(1_000);
            let after = s.shot(beyond);
            assert!(before != after, "{name} {beyond}: ресурс виден только после прихода");
            assert_eq!(s.unloaded(), [], "{name} {beyond}: всё пришло");
        }
    }
}

/// Кадр здесь 2 с, чтобы приход через 30 мс попал в него и на занятой машине.
#[test]
fn arrival_within_the_frame_is_in_the_shot() {
    for (name, html, _) in cases() {
        for beyond in [false, true] {
            let mut s = open(&html, 0.5);
            assert_eq!(s.server.held.lock().unwrap().len(), 1, "{name}: запрос");
            let server = s.server.clone();
            let late = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                server.give("/");
            });
            let caught = s.shot(beyond);
            assert_eq!(s.unloaded(), [], "{name} {beyond}: пришло в пределах кадра");
            late.join().unwrap();
            s.run(10_000);
            assert!(caught == s.shot(beyond), "{name} {beyond}: снимок как у загруженной страницы");
        }
    }
}

/// Ответ уже доставлен, но задача его ещё не исполнена: команда снимка обгоняет её в очереди потока.
#[test]
fn delivered_is_in_the_shot() {
    for (name, html, _) in cases() {
        let mut s = open(&html, 60.0);
        s.server.give("/");
        let caught = s.shot(false);
        s.run(1_000);
        assert!(caught == s.shot(false), "{name}");
    }
}

#[test]
fn lazy_outside_the_shot_is_neither_requested_nor_awaited() {
    for beyond in [false, true] {
        let mut s = open("<div style='height:20000px'>верх</div><img loading=lazy src=/small.bmp width=200 height=100>", 0.1);
        let start = Instant::now();
        s.shot(beyond);
        let took = start.elapsed();
        s.run(100);
        assert_eq!(*s.server.seen.lock().unwrap(), ["/page.html"], "{beyond}");
        assert_eq!(s.unloaded(), [], "{beyond}");
        assert!(took < Duration::from_secs(5), "{beyond}: снимок ждал кадр ({took:?})");
    }
}

/// Запрос, который картинкой или шрифтом не станет, снимок не держит.
#[test]
fn other_requests_do_not_hold_the_shot() {
    let mut s = open("<p>текст</p><script>fetch('/small.bmp')</script>", 0.1);
    assert_eq!(s.server.held.lock().unwrap().len(), 1);
    let start = Instant::now();
    s.shot(false);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(s.unloaded(), []);
}

/// Пиксели и сразу за ними снимок с теми же параметрами (`Page.startScreencast`) — один кадр, цикл между ними не идёт.
#[test]
fn encoding_after_pixels_is_the_same_frame() {
    let mut s = open("<img src=/small.bmp width=200 height=100>", 0.1);
    let params = ScreenshotParams::default();
    s.p.capture_screenshot_pixels(params).expect("пиксели");
    s.server.give("/");
    let frame = s.p.capture_screenshot(params).expect("кадр");
    let shot = s.p.capture_screenshot(params).expect("снимок");
    assert!(frame != shot, "кадр потока — до прихода, явный снимок — после");
}

const LOG: &str = "<script>r = []; const n = x => r.push(x);
  for (const e of ['load', 'error', 'resize', 'scroll', 'visibilitychange', 'focus', 'blur'])
    for (const to of [window, document]) to.addEventListener(e, x => x.eventPhase == 3 || n(e + ':' + (x.target.id || x.target.nodeName || 'window')), true);
  for (const e of ['loading', 'loadingdone', 'loadingerror']) document.fonts.addEventListener(e, () => n('fonts ' + e));
  document.addEventListener('readystatechange', () => n(document.readyState));
  document.fonts.ready.then(() => n('fonts.ready'));
  setTimeout(() => n('t0')); setTimeout(() => n('t40'), 40);
  requestAnimationFrame(() => { n('raf'); requestAnimationFrame(() => n('raf2')); });
  new ResizeObserver(() => n('ro')).observe(document.documentElement);
  addEventListener('DOMContentLoaded', () => {
    for (const i of document.images) i.decode().then(() => n('decode ' + i.id), () => n('no decode ' + i.id));
    new IntersectionObserver(es => es.forEach(e => n('io ' + e.target.id + e.isIntersecting))).observe(document.images[0]);
  });
</script>";

/// Регистратор событий: один сценарий без снимков и с `shots` снимками в каждой точке.
fn recorded(shots: usize) -> (String, Vec<String>) {
    let mut s = open(
        &format!(
            "{LOG}{}<img id=a src=/small.bmp width=20 height=10><img id=b decoding=async src=/big.bmp width=20 height=10>\
             <div style='height:20000px'></div><img id=z loading=lazy src=/pic.svg width=20 height=10>",
            font("swap")
        ),
        60.0,
    );
    let shoot = |s: &mut Shown| {
        for i in 0..shots {
            s.shot(i % 2 == 1);
        }
    };
    shoot(&mut s);
    for path in ["/font", "/small", "/big"] {
        s.server.give(path);
        shoot(&mut s);
        s.run(30);
        shoot(&mut s);
    }
    s.p.evaluate("setTimeout(() => n('late')); requestAnimationFrame(() => n('late raf')); 0").unwrap();
    shoot(&mut s);
    s.run(1_000);
    shoot(&mut s);
    let log = s.p.evaluate("r.join()").unwrap();
    let seen = s.server.seen.lock().unwrap().clone();
    (log, seen)
}

#[test]
fn page_does_not_notice_shots() {
    let want = recorded(0);
    for part in ["fonts loadingdone", "fonts.ready", "decode a", "decode b", "load:a", "load:b", "late raf"] {
        assert!(want.0.split(',').any(|x| x == part), "{part}: {}", want.0);
    }
    assert!(!want.1.iter().any(|p| p == "/pic.svg"), "ленивая вне области");
    for shots in [1, 3] {
        assert_eq!(recorded(shots), want, "снимков в точке: {shots}");
    }
}
