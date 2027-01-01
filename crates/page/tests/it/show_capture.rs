#![forbid(unsafe_code)]
//! Съём кадра окна `--show` (`untra_dom::capture_frame`) странице не заметен: один и тот же
//! сценарий со съёмом в указанных точках — в том числе при грязных стилях, сразу после правки
//! DOM, — и без него даёт одни события, запросы, сообщения и числа. Картинка — та же, что у
//! снимка страницы.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_dom::CaptureLayout;
use untra_page::{
    DeviceMetrics, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, ScreenshotParams,
    Tainting, Url, Watch,
};

const WOFF2: &[u8] = include_bytes!("../../../gfx/tests/data/webfont/KaTeX_Main-Regular.woff2");
const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='30'><rect width='40' height='30' fill='#0080ff'/></svg>";
/// Тот же рисунок в `data:`.
const DATA: &str = "data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22 width=%2240%22 height=%2230%22%3E%3Crect width=%2240%22 height=%2230%22 fill=%22%230080ff%22/%3E%3C/svg%3E";

struct Server {
    /// Документ и заголовок CSP его ответа.
    html: String,
    csp: Option<(&'static str, &'static str)>,
    /// Пути запросов по порядку.
    seen: Mutex<Vec<String>>,
    /// Ответы на `/hold`: не приходят.
    held: Mutex<Vec<Reply>>,
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_owned();
        let (ty, body) = match path.rsplit('.').next() {
            Some("woff2") => ("font/woff2", WOFF2.to_vec()),
            Some("html") => ("text/html; charset=utf-8", self.html.clone().into_bytes()),
            Some("css") => ("text/css", b"#q { color: red }".to_vec()),
            _ => ("image/svg+xml", SVG.as_bytes().to_vec()),
        };
        self.seen.lock().unwrap().push(path);
        if request.url.path() == "/hold" {
            self.held.lock().unwrap().push(reply);
            return;
        }
        reply.send(Ok(Response {
            status: 200,
            headers: [("content-type", ty)].into_iter().chain(self.csp).map(|(n, v)| (n.into(), v.into())).collect(),
            body,
            url: request.url.clone(),
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
            nav: None,
        }));
    }
}

const LOG: &str = "<script>r = [];
  for (const e of ['transitionrun', 'transitionstart', 'transitionend', 'transitioncancel', 'animationstart', 'animationend',
                   'animationcancel', 'scroll',
                   'scrollend', 'resize', 'load', 'error', 'securitypolicyviolation'])
    for (const to of [window, document]) to.addEventListener(e, x => x.eventPhase == 3 || r.push(e + ':' + (x.target.id || x.target.nodeName || 'window')), true);
  for (const e of ['loading', 'loadingdone']) document.fonts.addEventListener(e, () => r.push('fonts ' + e));
</script>";

struct Shown {
    p: Page,
    watch: Option<Arc<Watch>>,
    server: Arc<Server>,
    frames: usize,
}

impl Shown {
    fn new(html: &str, shown: bool) -> Shown {
        Shown::under(None, html, shown)
    }

    fn under(csp: Option<(&'static str, &'static str)>, html: &str, shown: bool) -> Shown {
        let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
        let mut profile = untra_profile::load(text).expect("пример профиля");
        profile.screen.refresh_rate = Some(60.0);
        let watch = shown.then(Watch::new);
        let server = Arc::new(Server { html: format!("<!DOCTYPE html>{LOG}{html}"), csp, seen: Mutex::default(), held: Mutex::default() });
        let opts = LoadOptions {
            virtual_time: true,
            loader: Some(server.clone()),
            profile: Some(Arc::new(profile)),
            watch: watch.clone(),
            ..LoadOptions::DEFAULT
        };
        let p = Page::load_url(Url::parse("https://a.test/page.html").unwrap(), opts).expect("загрузка");
        Shown { p, watch, server, frames: 0 }
    }

    /// Съём в простое, как его зовёт хозяин потока страницы.
    fn shoot(&mut self) {
        if let Some(w) = &self.watch {
            w.request_frame(640, 480);
        }
        self.p.forget_capture_costs_for_testing();
        self.p.serve_watch();
        self.frames += usize::from(self.watch.as_ref().is_some_and(|w| w.take_frame().is_some()));
    }

    /// До простоя; `each` — со съёмом после каждой задачи.
    fn idle(&mut self, each: bool) {
        for _ in 0..5_000 {
            self.p.forget_capture_costs_for_testing();
            let done = self.p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_secs(60) }) == RunOutcome::Idle;
            if each {
                self.shoot();
            }
            if done {
                return;
            }
        }
        panic!("нет простоя");
    }

    fn ev(&mut self, src: &str) -> String {
        self.p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
    }

    /// Правка и съём сразу за ней, до кадра страницы.
    fn step(&mut self, src: &str) {
        let r = self.ev(&format!("{src}; 0"));
        assert_eq!(r, "0", "{src}");
        self.shoot();
    }

    /// Всё, что видно странице и серверу.
    fn seen(&mut self, tail: &str) -> String {
        let tail = self.ev(&format!("JSON.stringify([r, performance.now(), scrollX, scrollY, {tail}])"));
        let console: Vec<_> = self.p.console_log().into_iter().map(|m| (m.level, m.text)).collect();
        format!("{tail}\n{:?}\n{console:?}", self.server.seen.lock().unwrap())
    }
}

/// Сценарий без съёма и со съёмом: одинаковый исход, он и возвращается.
fn unseen(html: &str, script: impl Fn(&mut Shown) -> String) -> String {
    // На потоке — одна страница.
    let want = script(&mut Shown::new(html, false));
    let mut shown = Shown::new(html, true);
    let got = script(&mut shown);
    assert!(shown.frames > 0, "кадров нет");
    assert_eq!(want, got);
    want
}

/// CSS-переходов в движке нет; их правила в сценарии — чтобы тест поймал след, когда появятся.
#[test]
fn animations_start_only_from_page_styles() {
    let html = "<style>@keyframes k { from { width: 10px } to { width: 210px } } #t { width: 10px; transition: height 100ms linear; height: 5px }
        #t.on { animation: k 100ms linear; height: 25px }</style><div id=t></div>";
    let seen = unseen(html, |s| {
        s.idle(true);
        // Смена и возврат между кадрами страницы: анимации нет.
        s.step("t.offsetWidth; t.className = 'on'");
        s.step("t.className = ''");
        // Кадра страница не заказала: виртуальные часы стоят.
        s.idle(true);
        s.step("t0 = performance.now()");
        s.step("n = 0; (function f() { if (++n < 20) requestAnimationFrame(f) })()");
        s.idle(true);
        s.step("quiet = r.filter(x => /^(anim|trans)/.test(x)).length; n = 0; t.className = 'on'");
        s.step("m = getComputedStyle(t).width + getComputedStyle(t).height");
        s.step("(function f() { m += ' ' + getComputedStyle(t).width; if (++n < 20) requestAnimationFrame(f) })()");
        s.idle(true);
        s.seen("m, t0, t.offsetWidth, 'quiet' + quiet")
    });
    assert!(seen.contains("animationstart:t") && seen.contains("animationend:t") && seen.contains("quiet0"), "{seen}");
}

#[test]
fn scroll_and_anchor_stay_with_the_page() {
    let html = "<div id=top></div><div id=tall style='height:4000px'></div><p id=x>x</p><div id=low style='height:3000px'></div>";
    let seen = unseen(html, |s| {
        s.idle(true);
        s.step("location.hash = '#x'; top.id");
        s.step("document.getElementById('top').style.height = '500px'");
        s.step("y1 = scrollY");
        s.idle(true);
        // Документ укоротился и вырос между кадрами: прокрутка прежняя.
        s.step("scrollTo(0, 3000)");
        s.idle(false);
        s.step("tall.style.height = low.style.height = '0'");
        s.step("tall.style.height = '4000px'");
        s.step("y2 = scrollY");
        s.idle(true);
        s.step("tall.style.height = low.style.height = '0'");
        s.idle(true);
        s.seen("y1, y2")
    });
    assert!(seen.contains("scroll:"), "{seen}");
}

#[test]
fn fonts_load_only_for_the_page() {
    let html = "<style>@font-face { font-family: F; src: url(/f.woff2) } @font-face { font-family: G; src: url(/g.woff2) }
        .f { font-family: F } .g { font-family: G }</style><p id=e>text</p>";
    let seen = unseen(html, |s| {
        s.idle(true);
        s.step("e.className = 'f'");
        s.step("st = document.fonts.status; e.className = ''");
        s.idle(true);
        s.step("e.className = 'g'");
        s.step("e.offsetWidth");
        s.idle(true);
        s.seen("st, document.fonts.status, [...document.fonts].map(f => f.status)")
    });
    assert!(seen.contains("/g.woff2") && !seen.contains("/f.woff2") && seen.contains("fonts loadingdone"), "{seen}");
}

#[test]
fn images_are_requested_only_by_the_page() {
    let html = "<style>.b { background: url(/bg1.svg) } .c { background: url(/bg2.svg) } .d::before { content: url(/ct.svg) }</style>
        <div id=b style='height:50px'></div><img src=/i.svg id=i>
        <div id=tall style='height:9000px'></div><img src=/lazy.svg loading=lazy id=lazy>";
    let seen = unseen(html, |s| {
        s.idle(true);
        s.step("b.className = 'b'");
        s.step("b.className = 'd'");
        s.step("b.className = 'c'");
        s.step("j = new Image; j.id = 'j'; j.src = '/j.svg'; b.after(j)");
        s.step("j.src = '/k.svg'");
        // Ленивое на миг у окна, между кадрами страницы.
        s.step("tall.style.height = '0'");
        s.step("tall.style.height = '9000px'");
        s.idle(true);
        s.step("scrollTo(0, 9000)");
        s.idle(true);
        s.seen("i.width, j.width, lazy.width")
    });
    assert!(seen.contains("/bg2.svg") && !seen.contains("/bg1.svg") && seen.contains("load:lazy"), "{seen}");
}

#[test]
fn style_sheets_and_imports_stay_with_the_page() {
    let seen = unseen("<p id=q>q</p>", |s| {
        s.idle(true);
        s.step("z = document.createElement('style'); z.textContent = '@import \"/one.css\";'; document.head.append(z)");
        s.step("z.textContent = '@import \"/two.css\";'");
        s.idle(true);
        s.seen("getComputedStyle(q).color, document.styleSheets.length")
    });
    assert!(seen.contains("/two.css") && seen.contains("rgb(255, 0, 0)"), "{seen}");
}

/// Нарушение `img-src` фоном `data:` — от страницы, один раз и в её время: и когда съём был до
/// первой отрисовки, и когда после.
#[test]
fn csp_reports_only_page_images() {
    let mut said = 0;
    for policy in ["Content-Security-Policy", "Content-Security-Policy-Report-Only"] {
        for early in [true, false] {
            let run = |shown: bool| {
                let html = format!("<style>.b {{ background: url(\"{DATA}\") }}</style><div id=b>b</div>");
                let mut s = Shown::under(Some((policy, "img-src 'none'")), &html, shown);
                s.idle(early);
                s.ev("b.className = 'b'");
                let mut counts = Vec::new();
                if early {
                    s.shoot();
                    s.shoot();
                    counts.push(s.p.console_log().len());
                }
                s.p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
                counts.push(s.p.console_log().len());
                s.step("b.style.height = '80px'");
                counts.push(s.p.console_log().len());
                crate::watch::quiet(&mut s.p);
                // Без раскладки страницы снимать нечего.
                s.ev("b.offsetWidth");
                s.idle(true);
                assert!(!shown || s.frames > 0);
                (counts, s.seen("0"))
            };
            let plain = run(false);
            assert_eq!(plain, run(true), "{policy} {early}");
            said += plain.0.last().copied().unwrap_or(0);
        }
    }
    assert!(said > 0, "страница нарушений не нашла");
}

/// Счётчики, из которых складывается версия картинки, и раскладки страницы съём не двигает.
#[test]
fn versions_do_not_move() {
    let html = "<style title=A>#t { width: 10px } #t.on { width: 90px }</style><style title=B>#t { height: 5px }</style><div id=t>t</div>";
    let mut s = Shown::new(html, true);
    s.idle(true);
    crate::watch::quiet(&mut s.p);
    let counts = || (untra_dom::layout_count_for_testing(), untra_dom::style_rebuild_count_for_testing());
    let steps = [
        "t.className = 'on'",
        "t.append('ещё')",
        "u = document.createElement('style'); u.title = 'C'; u.textContent = '#t { color: red }'; document.head.append(u)",
    ];
    for src in steps {
        s.ev(src);
        // До кадра страницы: его заказала правка (ADR 142), раскладка ещё прежняя.
        let before = counts();
        let w = s.watch.clone().unwrap();
        let frames = s.frames;
        s.shoot();
        assert_eq!((s.frames, counts()), (frames, before), "{src}: съём с неготовой раскладки");
        s.idle(false);
        let before = counts();
        s.shoot();
        assert_eq!(s.frames, frames + 1, "{src}: кадра нет");
        let generation = w.state(0).generation;
        s.shoot();
        assert_eq!(w.state(0).generation, generation, "{src}: съём сменил версию картинки");
        assert_eq!(counts(), before, "{src}: съём разложил страницу");
    }
}

/// Кадр зрителя — снимок страницы: на годной раскладке и на отставшей от документа.
#[test]
fn picture_is_the_page_screenshot() {
    let html = format!(
        "<style>body {{ margin: 0 }} #t {{ width: 60px; height: 40px; background: #c04 }} #t.on {{ width: 150px; background: rgb(3 120 40 / .6) }}
         #d {{ background: url(\"{DATA}\"); height: 30px }} #s {{ height: 40px; overflow: auto }}</style>
         <div id=t>Текст</div><div id=d></div><img src=/i.svg><div id=s><p>раз<p>два<p>три<p>четыре</div>
         <input value=поле><div style='height:900px;background:linear-gradient(red, blue)'></div>"
    );
    let mut s = Shown::new(&html, true);
    s.idle(false);
    let m = DeviceMetrics { width: 300, height: 200, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    s.p.set_device_metrics_override(m).expect("метрики");
    s.idle(false);
    crate::watch::quiet(&mut s.p);
    let mut same = |what: &str, src: &str, stale: bool| {
        s.ev(src);
        // Раскладка зрителя (в продукте её нет) — до того, как разложит страница.
        let own = s.p.capture_frame_for_testing(640, 480, CaptureLayout::Allow, &untra_dom::FrameShots::default()).expect("съём").expect("кадр").image;
        let w = s.watch.clone().unwrap();
        w.request_frame(640, 480);
        if stale {
            s.p.serve_watch();
            assert!(w.take_frame().is_none(), "{what}: кадр с неготовой раскладки");
        }
        let want = s.p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
        // Работа, заведённая правкой (кадр, событие прокрутки), съём не пускает.
        s.idle(false);
        s.p.forget_capture_costs_for_testing();
        s.p.serve_watch();
        let ready = w.take_frame().expect("кадр").image;
        for (how, image) in [("своя", own), ("готовая", ready)] {
            let f = image.raster().expect("растр");
            assert_eq!((f.width, f.height), (want.width, want.height), "{what}, {how}");
            let off = f.bgra.as_chunks::<4>().0.iter().zip(want.rgba.as_chunks::<4>().0);
            let off = off.map(|(a, b)| a[2].abs_diff(b[0]).max(a[1].abs_diff(b[1])).max(a[0].abs_diff(b[2]))).max();
            assert_eq!(off, Some(0), "{what}, {how}");
        }
    };
    same("годная", "t.title = '1'; t.style.color = 'blue'; t.offsetWidth", false);
    same("отставшая", "t.className = 'on'", true);
    same("узлы", "t.after(document.createElement('hr'), 'ещё текст')", true);
    same("прокрутка", "s.scrollTop = 30; scrollTo(0, 150)", false);
    same("прокрутка и правка", "scrollTo(0, 60); t.className = ''", true);
}

/// Висящий запрос (долгий опрос, `EventSource`): с готовой раскладки страницы кадр по просьбе
/// снимается.
#[test]
fn pending_request_leaves_ready_frames() {
    let mut s = Shown::new("<div id=b>b</div>", true);
    crate::watch::quiet(&mut s.p);
    s.shoot();
    s.ev("fetch('/hold').catch(() => {}); 0");
    s.p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(50) });
    assert_eq!(s.server.held.lock().unwrap().len(), 1);
    // Другой предел — новая картинка без правок и кадров страницы.
    let w = s.watch.clone().unwrap();
    w.request_frame(320, 240);
    s.p.forget_capture_costs_for_testing();
    s.p.serve_watch();
    assert!(w.take_frame().is_some(), "готовая раскладка");
    s.ev("b.textContent = 'правка'");
    w.request_frame(320, 240);
    s.p.forget_capture_costs_for_testing();
    s.p.serve_watch();
    assert!(w.take_frame().is_none(), "раскладки страницы ещё нет");
}
