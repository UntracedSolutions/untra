#![forbid(unsafe_code)]
//! `untra_dom::capture_frame` прямо между правкой DOM и раскладкой страницы, в обход правил
//! `Page::serve_watch`: сценарий без съёма, со съёмом `Ready` и со съёмом `Allow` даёт одни события,
//! запросы, сообщения, числа и счётчики. Что раскладка перед съёмом негодна, а кадр снят,
//! проверяется на каждом шаге.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_dom::{CaptureLayout, FrameShots};
use untra_page::{LoadOptions, MouseAction, MouseButton, MouseInput, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, ScreenshotParams, Tainting, Url, Watch};

const WOFF2: &[u8] = include_bytes!("../../../gfx/tests/data/webfont/KaTeX_Main-Regular.woff2");
const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='30'><rect width='40' height='30' fill='#0080ff'/></svg>";
const DATA: &str = "data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22 width=%2240%22 height=%2230%22/%3E";

const LOG: &str = "<script>r = [];
  for (const e of ['transitionrun', 'transitionstart', 'transitionend', 'transitioncancel', 'animationstart', 'animationend',
                   'animationcancel', 'scroll', 'scrollend', 'resize', 'load', 'error', 'securitypolicyviolation'])
    for (const to of [window, document]) to.addEventListener(e, x => x.eventPhase == 3 || r.push(e + ':' + (x.target.id || x.target.nodeName || 'window')), true);
  for (const e of ['loading', 'loadingdone', 'loadingerror']) document.fonts.addEventListener(e, () => r.push('fonts ' + e));
</script>";

struct Server {
    html: String,
    csp: Option<(&'static str, &'static str)>,
    seen: Mutex<Vec<String>>,
    /// Ответы на `/late.woff2`: ждут [`Run::arrive`].
    late: Mutex<Vec<(Url, Reply)>>,
}

impl Server {
    fn send(&self, url: Url, reply: Reply) {
        let (ty, body) = match url.path().rsplit('.').next() {
            Some("woff2") => ("font/woff2", WOFF2.to_vec()),
            Some("html") => ("text/html; charset=utf-8", self.html.clone().into_bytes()),
            _ => ("image/svg+xml", SVG.as_bytes().to_vec()),
        };
        reply.send(Ok(Response {
            status: 200,
            headers: [("content-type", ty)].into_iter().chain(self.csp).map(|(n, v)| (n.into(), v.into())).collect(),
            body,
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
        if request.url.path() == "/late.woff2" {
            self.late.lock().unwrap().push((request.url.clone(), reply));
        } else {
            self.send(request.url.clone(), reply);
        }
    }
}

struct Run {
    p: Page,
    server: Arc<Server>,
    watch: Arc<Watch>,
    layout: Option<CaptureLayout>,
    base: [u64; 5],
    /// Съёмов на негодной раскладке; из них с кадром.
    stale: usize,
    taken: usize,
}

/// Работа стилей и раскладки, начатая страницей.
fn work() -> [u64; 5] {
    [
        untra_dom::layout_count_for_testing(),
        untra_dom::style_rebuild_count_for_testing(),
        untra_dom::animation_visit_count_for_testing(),
        untra_dom::sheet_scan_count_for_testing(),
        untra_dom::faces_for_testing() as u64,
    ]
}

impl Run {
    fn new(csp: Option<(&'static str, &'static str)>, html: &str, layout: Option<CaptureLayout>) -> Run {
        let mut profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
        profile.screen.refresh_rate = Some(60.0);
        let server = Arc::new(Server { html: format!("<!DOCTYPE html>{LOG}{html}"), csp, seen: Mutex::default(), late: Mutex::default() });
        let watch = Watch::new();
        let opts = LoadOptions {
            virtual_time: true,
            loader: Some(server.clone()),
            profile: Some(Arc::new(profile)),
            watch: Some(watch.clone()),
            ..LoadOptions::DEFAULT
        };
        let base = work();
        let p = Page::load_url(Url::parse("https://a.test/page.html").unwrap(), opts).expect("загрузка");
        Run { p, server, watch, layout, base, stale: 0, taken: 0 }
    }

    fn shoot(&mut self) -> bool {
        let Some(layout) = self.layout else { return false };
        self.p.capture_frame_for_testing(640, 480, layout, &FrameShots::default()).expect("съём").is_some()
    }

    fn ev(&mut self, src: &str) {
        let r = self.p.evaluate(&format!("{src}; 0")).unwrap_or_else(|e| format!("ошибка: {e}"));
        assert_eq!(r, "0", "{src}");
    }

    /// Правка, после которой раскладка страницы негодна, и два съёма до того, как страница её посчитает.
    fn stale(&mut self, src: &str) {
        self.ev(src);
        for _ in 0..2 {
            self.stale += usize::from(self.layout.is_some());
            self.taken += usize::from(self.shoot());
        }
    }

    /// `n` задач страницы; `RunOutcome::Idle` — работы больше нет.
    fn tasks(&mut self, n: usize) -> bool {
        self.p.run_until_idle(RunLimits { max_tasks: n, max_time: Duration::from_millis(200) }) == RunOutcome::Idle
    }

    /// До простоя, со съёмом после каждой задачи.
    fn idle(&mut self) {
        for _ in 0..5_000 {
            if self.tasks(1) {
                return;
            }
            self.shoot();
        }
        panic!("нет простоя");
    }

    /// Приходят задержанные ответы.
    fn arrive(&mut self) {
        let late = std::mem::take(&mut *self.server.late.lock().unwrap());
        assert!(!late.is_empty(), "ждать нечего");
        for (url, reply) in late {
            self.server.send(url, reply);
        }
    }

    /// Всё, что видно странице, серверу и консоли, версия картинки и работа, начатая страницей.
    fn seen(&mut self, tail: &str) -> String {
        let work: Vec<u64> = work().iter().zip(self.base).map(|(now, was)| now.wrapping_sub(was)).collect();
        let tail = self.p.evaluate(&format!("JSON.stringify([r, performance.now(), scrollX, scrollY, {tail}])")).expect("итог");
        let console: Vec<_> = self.p.console_log().into_iter().map(|m| (m.level, m.text)).collect();
        let generation = self.watch.state(0).generation;
        format!("{tail}\n{:?}\n{console:?}\n{work:?} {generation}", self.server.seen.lock().unwrap())
    }
}

/// Сценарий без съёма, с `Ready` и с `Allow`: одинаковый исход, он и возвращается.
fn unseen(csp: Option<(&'static str, &'static str)>, html: &str, script: impl Fn(&mut Run) -> String) -> String {
    // На потоке — одна страница.
    let want = script(&mut Run::new(csp, html, None));
    for layout in [CaptureLayout::Ready, CaptureLayout::Allow] {
        let mut run = Run::new(csp, html, Some(layout));
        let got = script(&mut run);
        assert_eq!(want, got, "{layout:?}");
        assert!(run.stale > 0, "{layout:?}: съёмов на негодной раскладке нет");
        let expected = if layout == CaptureLayout::Allow { run.stale } else { 0 };
        assert_eq!(run.taken, expected, "{layout:?}: кадры на негодной раскладке, всего {}", run.stale);
    }
    want
}

/// CSS-переходов в движке нет; их правила — чтобы тест поймал след, когда появятся.
#[test]
fn animations_and_transitions() {
    let html = "<style>@keyframes k { from { width: 10px } to { width: 210px } } #t { width: 10px; transition: height 100ms linear; height: 5px }
        #t.on { animation: k 100ms linear; height: 25px }</style><div id=t></div>";
    let seen = unseen(None, html, |s| {
        s.idle();
        // Смена и возврат до кадра страницы: анимации не было.
        s.ev("t.offsetWidth");
        s.stale("t.className = 'on'");
        s.stale("t.className = ''; t.title = 'x'; t.append('1')");
        s.ev("quiet = document.getAnimations().length");
        s.idle();
        s.ev("quiet += r.filter(x => /^(anim|trans)/.test(x)).length");
        // Начало анимации — от стилей страницы, а не от съёма.
        s.stale("t.className = 'on'");
        s.ev("m = []; n = 0; (function f() { m.push(getComputedStyle(t).width, getComputedStyle(t).height); if (++n < 20) requestAnimationFrame(f) })()");
        s.stale("t.append('2')");
        s.idle();
        s.seen("m, 'quiet' + quiet")
    });
    assert!(seen.contains("animationstart:t") && seen.contains("animationend:t") && seen.contains("quiet0"), "{seen}");
}

#[test]
fn scroll_and_anchor() {
    let html = "<div id=head></div><div id=tall style='height:4000px'></div><p id=x>x</p><div id=low style='height:3000px'></div>";
    let seen = unseen(None, html, |s| {
        s.idle();
        s.stale("location.hash = '#x'; head.style.height = '10px'");
        s.stale("head.style.height = '500px'");
        s.ev("y1 = scrollY");
        s.idle();
        // Документ укоротился и вырос до раскладки страницы: прокрутка прежняя.
        s.ev("scrollTo(0, 3000)");
        s.idle();
        s.stale("tall.style.height = low.style.height = '0'");
        s.stale("tall.style.height = '4000px'");
        s.ev("y2 = scrollY");
        s.idle();
        s.stale("tall.style.height = low.style.height = '0'");
        s.idle();
        s.seen("y1, y2")
    });
    assert!(seen.contains("scroll:") && seen.contains("3000"), "{seen}");
}

/// Грань, которая нужна только кадру, не грузится; пришедшая между правкой и раскладкой — страницы.
#[test]
fn late_font() {
    let html = "<style>@font-face { font-family: F; src: url(/never.woff2) } @font-face { font-family: L; src: url(/late.woff2) }
        .f { font-family: F } .l { font-family: L }</style><p><span id=e>text</span>";
    let seen = unseen(None, html, |s| {
        s.idle();
        s.stale("e.className = 'f'");
        s.stale("w = []; st = [document.fonts.status]; e.className = ''; e.append('1')");
        s.ev("w.push(e.offsetWidth)");
        s.idle();
        s.stale("e.className = 'l'");
        s.ev("w.push(e.offsetWidth); st.push(document.fonts.status)");
        s.tasks(3);
        s.stale("e.append('2')");
        s.arrive();
        s.stale("e.append('3')");
        s.tasks(1);
        s.stale("e.append('4'); st.push(document.fonts.status)");
        s.ev("w.push(e.offsetWidth)");
        s.idle();
        s.ev("w.push(e.offsetWidth)");
        s.seen("w, st, [...document.fonts].map(f => f.status)")
    });
    assert!(seen.contains("/late.woff2") && !seen.contains("/never.woff2") && seen.contains("fonts loadingdone"), "{seen}");
}

/// Нарушение `img-src` фоном `data:` — от отрисовки страницы, один раз и в её время.
#[test]
fn csp_enforced_and_report_only() {
    for policy in ["Content-Security-Policy", "Content-Security-Policy-Report-Only"] {
        let html = format!("<style>.b {{ background: url(\"{DATA}\") }} .c {{ background: url(/c.svg) }}</style><div id=b>b</div>");
        let seen = unseen(Some((policy, "img-src 'none'")), &html, |s| {
            s.idle();
            let mut counts = vec![s.p.console_log().len()];
            for src in ["b.className = 'b'", "b.append('1')", "b.className = 'c'; b.append('2')", "b.className = 'b'; b.append('3')"] {
                s.stale(src);
                counts.push(s.p.console_log().len());
            }
            s.p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
            counts.push(s.p.console_log().len());
            s.stale("b.style.height = '80px'");
            s.idle();
            counts.push(s.p.console_log().len());
            assert!(counts.last() > counts.first(), "{policy}: страница нарушений не нашла");
            s.seen("0") + &format!("{counts:?}")
        });
        assert!(seen.contains("img-src"), "{seen}");
    }
}

/// Наблюдатели, ленивые и обычные изображения: доставка и запросы — от раскладки страницы.
#[test]
fn observers_and_images() {
    let html = "<style>.b { background: url(/never.svg) } .c { background: url(/bg.svg) }</style><div id=b style='width:50px;height:50px'></div>
        <div id=tall style='height:9000px'></div><img src=/lazy.svg loading=lazy id=lazy>
        <script>new ResizeObserver(l => r.push('ro ' + l.map(e => e.contentRect.width))).observe(b);
        new IntersectionObserver(l => r.push('io ' + l.map(e => e.isIntersecting))).observe(lazy)</script>";
    let seen = unseen(None, html, |s| {
        s.idle();
        s.stale("b.className = 'b'; b.style.width = '70px'");
        s.stale("b.className = 'c'; b.style.width = '60px'");
        // Ленивое на миг у окна.
        s.stale("tall.style.height = '0'");
        s.stale("tall.style.height = '9000px'; b.append('1')");
        s.idle();
        s.stale("tall.style.height = '0'");
        s.idle();
        s.seen("lazy.width")
    });
    let ok = seen.contains("/bg.svg") && !seen.contains("/never.svg") && seen.contains("load:lazy") && seen.contains("ro 60") && !seen.contains("ro 70");
    assert!(ok, "{seen}");
}

/// Версии: таблицы, набор таблиц, псевдоклассы, геометрия, вложенный документ.
#[test]
fn versions_and_work() {
    let html = "<style title=A>#t { width: 10px } #t.on { width: 90px } #t:hover { height: 9px }</style><style title=B>#t { height: 5px }</style>
        <div id=t>t</div><input id=i><iframe id=f srcdoc='<p id=q>q</p>' style='width:200px'></iframe>";
    let seen = unseen(None, html, |s| {
        s.idle();
        s.stale("t.className = 'on'");
        s.stale("u = document.createElement('style'); u.title = 'C'; u.textContent = '#t { color: red }'; document.head.append(u)");
        s.stale("document.styleSheets[0].insertRule('#t { padding: 3px }')");
        s.stale("i.focus(); i.value = 'поле'; T = t; T.remove()");
        s.stale("document.body.append(T); f.style.width = '300px'");
        s.ev("w = [t.offsetWidth, f.contentWindow.innerWidth]");
        s.idle();
        s.stale("t.attachShadow({ mode: 'open' }).innerHTML = '<style>:host { margin: 4px }</style><slot></slot>'");
        s.idle();
        s.seen("w, t.offsetWidth, f.contentWindow.innerWidth, document.activeElement.id")
    });
    assert!(seen.contains("[96,300]"), "{seen}");
}

/// Кадр `Ready` после правки, раскладку которой страница уже прочла: кадр есть, пиксели — снимка.
fn painted(s: &mut Run, what: &str) {
    let frame = s.layout.map(|layout| s.p.capture_frame_for_testing(4000, 4000, layout, &FrameShots::default()).expect("съём").unwrap_or_else(|| panic!("{layout:?} {what}: кадра нет")));
    // Снимок — во всех трёх прогонах: он раскладывает страницу сам.
    let want = s.p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
    let Some(f) = frame.map(|f| f.image.raster().expect("растр")) else { return };
    assert_eq!((f.width, f.height), (want.width, want.height), "{what}");
    let wrong = f.bgra.as_chunks::<4>().0.iter().zip(want.rgba.as_chunks::<4>().0).filter(|(a, b)| [a[2], a[1], a[0]] != b[..3]).count();
    assert_eq!(wrong, 0, "{:?} {what}: пикселей не как у снимка", s.layout);
}

/// Правки только отрисовки: геометрия годна, и готовая раскладка даёт кадр с новыми стилями.
#[test]
fn paint_only_edits() {
    let html = "<style>body { margin: 0 } #t { margin: 20px; width: 120px; height: 60px; border: 4px solid #333; color: #123456; background: #eee }
        #t:hover { background: #fc0; color: #f00 } #t.on { color: #080 } #t::before { content: 'до '; }
        #in { border-bottom: 2px dashed currentColor }</style>
        <div id=t>текст <span id=in>внутри</span> <svg id=v width=20 height=20><rect width=20 height=20 fill=currentColor /></svg></div>
        <p id=under>ниже</p>";
    let seen = unseen(None, html, |s| {
        s.idle();
        let read = "; document.body.offsetWidth";
        for (what, src) in [
            ("цвет", "t.className = 'on'"),
            ("фон", "t.style.background = 'linear-gradient(90deg, #00f, #0ff)'"),
            ("рамка", "t.style.borderColor = '#e0e'; t.style.borderStyle = 'dotted'"),
            ("цвет и фон соседа", "t.className = ''; under.style.color = '#a50'; under.style.background = '#dfd'"),
            ("контур и тень", "t.style.outline = '3px solid #0a0'; t.style.boxShadow = '5px 5px 4px #0008'"),
            ("возврат", "t.removeAttribute('style'); under.removeAttribute('style')"),
        ] {
            s.ev(&format!("{src}{read}"));
            painted(s, what);
        }
        for (what, x, y) in [(":hover", 60.0, 50.0), ("без :hover", 500.0, 400.0)] {
            s.p.dispatch_mouse(&MouseInput { action: MouseAction::Move, x, y, button: MouseButton::None, buttons: 0, click_count: 0, modifiers: 0, force: None });
            s.ev("document.body.offsetWidth");
            painted(s, what);
        }
        // Две правки отрисовки подряд, между ними раскладки страницы нет.
        s.ev(&format!("t.style.color = '#00f'{read}; t.style.color = '#0a0'{read}"));
        painted(s, "две подряд");
        // Геометрия негодна: `Ready` — отказ, и отрисовка вместе с ней его не отменяет.
        s.stale("t.style.width = '200px'");
        s.stale("t.style.color = '#808'; t.style.height = '90px'");
        s.idle();
        s.seen("t.offsetWidth, getComputedStyle(t).color, t.matches(':hover')")
    });
    assert!(seen.contains("208,\"rgb(136, 0, 136)\",false"), "{seen}");
}

/// Градиенты и `transform` в кадре по готовой раскладке: `currentColor` градиента и маски — из
/// свежего стиля, смена самого градиента и матрицы видна. Матрицу хранит раскладка: её правка —
/// `StyleDifference::Layout`, и до раскладки `Ready` отказывает.
#[test]
fn gradient_and_transform_edits() {
    let html = "<style>body { margin: 0; background: linear-gradient(currentColor, #fff) fixed }
        #g { margin: 20px; width: 120px; height: 60px; color: #c00; background: radial-gradient(circle, currentColor, #0000 40px), linear-gradient(90deg, #eee, #aaa) }
        #g.on { color: #0a0 }
        #m { width: 80px; height: 40px; background: #06c; mask-image: linear-gradient(90deg, currentColor, #0000) }
        #t { position: fixed; top: 200px; width: 150px; height: 60px; overflow: hidden; background: linear-gradient(#f80, currentColor); transform: scaleY(-1) }</style>
        <div id=g>фон</div><div id=m></div><div id=t>переворот</div>";
    unseen(None, html, |s| {
        s.idle();
        let read = "; document.body.offsetWidth";
        for (what, src) in [
            ("currentColor градиента", "g.className = 'on'"),
            ("currentColor с альфой в маске", "m.style.color = '#0008'"),
            ("currentColor под матрицей", "t.style.color = '#808'"),
            ("currentColor холста", "document.body.style.color = '#068'"),
            ("другой градиент", "g.style.backgroundImage = 'linear-gradient(45deg, #ff0, currentColor)'"),
            ("градиент вместо цвета", "m.style.background = 'repeating-linear-gradient(#000 0 4px, #0ff 4px 8px)'"),
            ("место слоя", "g.style.backgroundPosition = '10px 5px'"),
            ("матрица", "t.style.transform = 'rotate(20deg)'"),
            ("матрица появилась", "g.style.transform = 'translateX(30px) scale(.5)'"),
            ("матрицы нет", "t.style.transform = 'none'"),
        ] {
            s.ev(&format!("{src}{read}"));
            painted(s, what);
        }
        s.stale("t.style.transform = 'scaleY(-1)'");
        s.ev("document.body.offsetWidth");
        painted(s, "матрица после раскладки");
        s.seen("getComputedStyle(t).transform, getComputedStyle(g).backgroundImage")
    });
}

/// Тени в кадре по готовой раскладке: сами слои и их `currentcolor` — из свежего стиля, в том числе
/// под матрицей, `opacity` и клипом. Каждая правка обязана быть видна.
#[test]
fn shadow_edits() {
    let html = "<style>body { margin: 0 } div { box-sizing: border-box; width: 90px; height: 50px; background: #48c; color: #c00; box-shadow: 4px 5px 6px 2px }
        #n { margin: 20px } #i { margin: 20px; border-radius: 12px; box-shadow: inset 3px 3px 5px 1px } #q { margin: 30px; transform: rotate(20deg) }
        #o { margin: 20px; opacity: .5; border-radius: 9px } #c { margin: 20px; width: 120px; height: 80px; overflow: hidden; border-radius: 20px; box-shadow: none }
        #k { margin: 15px } p { margin: 20px; font-size: 30px; color: #000; text-shadow: 3px 4px 2px } #l { border-radius: 0 12px }</style>
        <div id=n></div><div id=i></div><div id=q></div><div id=o></div><div id=c><div id=k></div></div>
        <p id=t>тень <span id=s>внутри</span></p><section style='transform: rotate(7deg)'><span id=l style='background: #ff0; box-shadow: 0 0 0 3px #080'>строчный</span></section>";
    unseen(None, html, |s| {
        s.idle();
        let mut was = s.p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок").rgba;
        for (what, src) in [
            ("currentcolor", "n.style.color = '#0a0'"),
            ("currentcolor внутренней", "i.style.color = '#0a0'"),
            ("currentcolor под матрицей", "q.style.color = '#0a0'"),
            ("currentcolor под opacity", "o.style.color = '#0a0'"),
            ("currentcolor под клипом", "k.style.color = '#0a0'"),
            ("currentcolor тени текста", "s.style.color = '#0a0'"),
            ("слои", "n.style.boxShadow = '0 0 0 5px #808, -6px 8px 3px #08f'"),
            ("внутренняя", "i.style.boxShadow = 'inset 0 0 9px 4px #808'"),
            ("под матрицей", "q.style.boxShadow = '0 0 0 12px #808'"),
            ("под opacity", "o.style.boxShadow = '9px 9px 3px #000'"),
            ("под клипом", "k.style.boxShadow = '0 0 0 40px #808'"),
            ("контейнер с клипом", "c.style.boxShadow = '0 0 12px 3px #000'"),
            ("системный цвет", "n.style.boxShadow = '0 0 0 5px buttonface, 9px 9px canvastext'"),
            ("строчный бокс", "l.style.boxShadow = '0 0 4px 6px #f0f'"),
            ("тень текста", "t.style.textShadow = '5px 5px 0 #f80, 0 0 8px #00f'"),
            ("внутренняя стала внешней", "i.style.boxShadow = '0 0 9px 4px #808'"),
            ("теней нет", "document.querySelectorAll('div').forEach(e => e.style.boxShadow = 'none')"),
        ] {
            s.ev(&format!("{src}; document.body.offsetWidth"));
            painted(s, what);
            let now = s.p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок").rgba;
            assert!(now != was, "{what}: правки не видно");
            was = now;
        }
        s.stale("t.style.textShadow = 'none'; t.style.width = '200px'");
        s.idle();
        s.seen("getComputedStyle(n).boxShadow, getComputedStyle(t).textShadow")
    });
}

/// Прочие носители стиля: псевдоэлементы, маркер, поля формы, прозрачность, фон `body` на холсте,
/// `currentColor` в SVG, запасной текст изображения.
#[test]
fn paint_only_carriers() {
    let html = "<style>body { margin: 0; background: #fff } #li { margin-left: 40px } #li.on { color: #c00 }
        #q::before, #q::after { content: '*' } #q.on::before, #q.on::after { color: #00c } #q.one::after { color: #0a0 }
        #i::placeholder { color: #999 } #i.on::placeholder { color: #e0e } #o { opacity: .5; background: #06c; height: 20px }
        #e::before { content: ''; display: inline-block; width: 9px; height: 9px } #e::after { content: 'x' } #e.on { color: #a0a }</style>
        <ul><li id=li>пункт</ul><p id=q>цитата</p><p id=e>пусто</p><input id=i placeholder=подсказка><input id=v value=значение>
        <textarea id=a>много
строк</textarea><select id=c><option>выбор</select><button id=b>кнопка</button>
        <div id=o>прозрачный</div><svg id=g width=30 height=30><circle cx=15 cy=15 r=12 fill=currentColor stroke=currentColor /></svg>
        <img id=m alt='нет картинки' width=120 height=40>";
    unseen(None, html, |s| {
        s.idle();
        for (what, src) in [
            ("маркер", "li.className = 'on'"),
            ("::before и ::after одного цвета", "q.className = 'on'"),
            ("::before и ::after снова как у абзаца", "q.className = ''"),
            ("одному ::after — свой цвет", "q.className = 'one'"),
            ("пустой ::before", "e.className = 'on'"),
            ("placeholder", "i.className = 'on'"),
            ("цвет поля с подсказкой", "i.style.color = '#0aa'"),
            ("значение поля", "v.style.color = '#a00'; v.style.background = '#ffd'"),
            ("textarea", "a.style.color = '#070'"),
            ("select", "c.style.color = '#707'"),
            ("кнопка", "b.style.color = '#fff'; b.style.background = '#333'"),
            ("opacity", "o.style.opacity = '.8'"),
            ("фон body на холсте", "document.body.style.background = '#def'"),
            ("фон html на холсте", "document.documentElement.style.background = '#fed'"),
            ("currentColor в SVG", "g.style.color = '#0b0'"),
            ("запасной текст", "m.style.color = '#b00'"),
            ("всё наследует цвет", "document.body.style.color = '#246'"),
        ] {
            s.ev(&format!("{src}; document.body.offsetWidth"));
            painted(s, what);
        }
        s.stale("o.style.height = '30px'");
        s.idle();
        s.seen("getComputedStyle(q, '::after').color")
    });
}

/// `::marker`, `::before` и `::after` одного элемента сменили цвет каждый на свой, затем обменялись
/// ими: у каждого текста и бокса — свой свежий стиль, а не соседа.
#[test]
fn generated_parts_of_one_element_keep_their_own_colors() {
    let html = "<style>#q { margin-left: 40px } #q::before, #q::after { content: '*'; border: 2px solid }
        #q.a::marker, #q.b::before { color: #c00 } #q.a::before, #q.b::after { color: #00c } #q.a::after, #q.b::marker { color: #0a0 }</style>
        <ul><li id=q>цитата</ul>";
    unseen(None, html, |s| {
        s.idle();
        for class in ["a", "b", ""] {
            s.ev(&format!("q.className = '{class}'; q.offsetWidth"));
            painted(s, class);
        }
        s.stale("q.style.height = '50px'");
        s.idle();
        s.seen("getComputedStyle(q, '::before').color")
    });
}

/// Кадр `Ready` на правке из задачи страницы есть всегда: правка заказывает кадр, и тот считает
/// отставшую раскладку без наблюдателя размеров и чтения геометрии (ADR 142).
#[test]
fn ready_follows_the_layout_of_the_page() {
    for edit in ["t.style.color = '#c00'", "t.textContent = 'другой текст'"] {
        for (observed, task) in [
            (false, "setTimeout(() => { E }, 5)"),
            (false, "requestAnimationFrame(() => { E })"),
            (false, "requestAnimationFrame(() => { E; t.offsetWidth })"),
            (true, "setTimeout(() => { E }, 5)"),
            (true, "requestAnimationFrame(() => { E })"),
        ] {
            let observer = if observed { "<script>new ResizeObserver(() => {}).observe(t)</script>" } else { "" };
            let mut s = Run::new(None, &format!("<p id=t>текст</p>{observer}"), Some(CaptureLayout::Ready));
            s.idle();
            s.ev("t.offsetWidth");
            s.ev(&task.replace('E', edit));
            while !s.tasks(1) {}
            painted(&mut s, &format!("{edit}, {task}, наблюдатель: {observed}"));
        }
    }
}

/// Паника декодирования внутри съёма (её ловит `Page::serve_watch`): изображение остаётся у
/// страницы, её состояние и снимок — как без съёма, на готовой раскладке и на своей у зрителя.
#[cfg(debug_assertions)]
#[test]
fn panic_in_capture_leaves_the_page() {
    let html = "<style>#b { width: 60px; height: 40px; background: url(/b.svg) } #b.on { width: 90px }</style><img id=i src=/i.svg><div id=b>фон</div>";
    for edit in ["0", "b.className = 'on'"] {
        let run = |shot: bool| {
            let mut s = Run::new(None, html, None);
            s.idle();
            s.ev("document.body.offsetWidth");
            s.ev(edit);
            if shot {
                untra_dom::panic_in_viewed_image_for_testing();
                s.watch.request_frame(640, 480);
                // Со своей раскладкой снимает только тест, и панику ловит он.
                if edit != "0" {
                    let shoot = || s.p.capture_frame_for_testing(640, 480, CaptureLayout::Allow, &FrameShots::default());
                    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(shoot));
                    assert!(caught.is_err(), "{edit}: паники не было");
                }
            }
            s.p.serve_watch();
            assert!(s.watch.take_frame().is_none(), "{edit}: паники не было");
            let seen = s.seen("i.naturalWidth, i.complete, b.offsetWidth, getComputedStyle(b).width");
            (seen, s.p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок").rgba)
        };
        let (plain, shot) = (run(false), run(true));
        assert_eq!(plain.0, shot.0, "{edit}");
        assert!(plain.1 == shot.1, "{edit}: снимок страницы другой");
        assert!(plain.1.as_chunks::<4>().0.contains(&[0, 0x80, 0xff, 0xff]), "изображения на снимке нет");
    }
}
