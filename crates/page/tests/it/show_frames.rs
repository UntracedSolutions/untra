#![forbid(unsafe_code)]
//! Вложенные кадры в кадре окна `--show`: картинка следует за правкой, прокруткой и размером кадра,
//! не мигает, пока его раскладка не готова, не показывает удалённый и прежний документ и ни
//! странице, ни кадру не заметна.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use untra_dom::{CaptureLayout, CapturedFrame, FrameShots};
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, ScreenshotParams, Tainting, Url, Watch};

const RED: [u8; 3] = [200, 0, 0];
const GREEN: [u8; 3] = [0, 160, 0];
const BLUE: [u8; 3] = [0, 0, 220];
const GREY: [u8; 3] = [221, 221, 221];
/// Дорожка полосы прокрутки кадра: документ [`frame`] выше окна.
const TRACK: [u8; 3] = [0xfc; 3];
const FONT: &[u8] = include_bytes!("../../../gfx/tests/data/webfont/KaTeX_Main-Regular.woff2");

struct Server {
    docs: HashMap<&'static str, String>,
    seen: Mutex<Vec<String>>,
}

fn response(url: Url, kind: &str, body: Option<Vec<u8>>) -> Response {
    Response {
        status: if body.is_some() { 200 } else { 404 },
        headers: vec![("content-type".into(), kind.into()), ("access-control-allow-origin".into(), "*".into())],
        body: body.unwrap_or_default(),
        url,
        redirects: vec![],
        status_text: String::new(),
        tainting: Tainting::Basic,
        nav: None,
    }
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push(request.url.to_string());
        let path = request.url.path();
        let (kind, body) = match self.docs.get(path) {
            _ if path == "/font.woff2" => ("font/woff2", Some(FONT.to_vec())),
            doc if path.ends_with(".svg") => ("image/svg+xml", doc.map(|d| d.clone().into_bytes())),
            doc => ("text/html; charset=utf-8", doc.map(|d| d.clone().into_bytes())),
        };
        reply.send(Ok(response(request.url.clone(), kind, body)));
    }
}

/// Страница с фоном `GREY` и кадром `f` 100×80 в точке 20,20.
fn parent(src: &str) -> String {
    format!(
        "<!DOCTYPE html><style>body {{ margin: 0; background: #ddd }} #f {{ position: absolute; left: 20px; top: 20px; width: 100px; height: 80px; border: 0 }}</style>\
         <iframe id=f src='{src}'></iframe>"
    )
}

/// Документ с фоном `color`: синий квадрат 20×20 на 100px ниже начала.
fn frame(color: [u8; 3]) -> String {
    let [r, g, b] = color;
    format!(
        "<!DOCTYPE html><style>html {{ background: rgb({r} {g} {b}) }} body {{ margin: 0; height: 600px }}\
         #b {{ position: absolute; left: 0; top: 100px; width: 20px; height: 20px; background: rgb(0 0 220) }}</style><div id=b></div>"
    )
}

struct Shown {
    p: Page,
    watch: Arc<Watch>,
    server: Arc<Server>,
    shots: FrameShots,
}

impl Shown {
    fn new(top: String, docs: &[(&'static str, String)]) -> Shown {
        Self::open(top, docs, true)
    }

    fn open(top: String, docs: &[(&'static str, String)], virtual_time: bool) -> Shown {
        let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
        let mut profile = untra_profile::load(text).expect("пример профиля");
        profile.screen.refresh_rate = Some(60.0);
        let docs = docs.iter().cloned().chain([("/", top)]).collect();
        let server = Arc::new(Server { docs, seen: Mutex::default() });
        let watch = Watch::new();
        let opts = LoadOptions {
            virtual_time,
            loader: Some(server.clone()),
            profile: Some(Arc::new(profile)),
            watch: Some(watch.clone()),
            ..LoadOptions::DEFAULT
        };
        let p = Page::load_url(Url::parse("https://a.test/").unwrap(), opts).expect("загрузка");
        let mut s = Shown { p, watch, server, shots: FrameShots::default() };
        s.idle();
        s
    }

    fn idle(&mut self) {
        let done = self.p.run_until_idle(RunLimits { max_tasks: 5_000, max_time: Duration::from_secs(60) });
        assert_eq!(done, RunOutcome::Idle);
    }

    fn ev(&mut self, src: &str) -> String {
        self.p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
    }

    /// Правка без чтения геометрии. Возврат — кадр с раскладок, посчитанных страницей.
    fn step(&mut self, src: &str) -> Picture {
        assert_eq!(self.ev(&format!("{src}; 0")), "0", "{src}");
        self.idle();
        let (p, partial) = self.ready();
        assert!(!partial, "{src}: раскладка кадра не готова");
        p
    }

    fn shoot(&mut self, layout: CaptureLayout) -> Option<CapturedFrame> {
        self.p.capture_frame_for_testing(4000, 4000, layout, &self.shots).expect("съём")
    }

    /// Съём с готовой раскладки и признак его неполноты.
    fn ready(&mut self) -> (Picture, bool) {
        let c = self.shoot(CaptureLayout::Ready).expect("раскладка родителя готова");
        (Picture::of(&c.image), c.partial)
    }
}

struct Picture {
    width: usize,
    bgra: Vec<u8>,
}

impl Picture {
    fn of(r: &untra_gfx::show::Recorded) -> Picture {
        let f = r.raster().expect("растр");
        Picture { width: f.width as usize, bgra: f.bgra }
    }

    fn at(&self, x: usize, y: usize) -> [u8; 3] {
        let i = (y * self.width + x) * 4;
        [self.bgra[i + 2], self.bgra[i + 1], self.bgra[i]]
    }
}

#[test]
fn picture_follows_the_frame() {
    let mut s = Shown::new(parent("/one"), &[("/one", frame(RED)), ("/two", frame(GREEN))]);
    let p = s.step("0");
    assert_eq!([p.at(10, 10), p.at(25, 25), p.at(119, 99), p.at(121, 60)], [GREY, RED, TRACK, GREY]);
    let p = s.step("f.contentDocument.documentElement.style.background = 'rgb(0 160 0)'");
    assert_eq!([p.at(10, 10), p.at(25, 25)], [GREY, GREEN], "правка в кадре");
    let p = s.step("f.contentWindow.scrollTo(0, 90)");
    assert_eq!([p.at(25, 25), p.at(25, 35), p.at(25, 55)], [GREEN, BLUE, GREEN], "прокрутка кадра");
    let p = s.step("f.style.width = '200px'");
    assert_eq!([p.at(210, 60), p.at(221, 60), p.at(25, 35)], [TRACK, GREY, BLUE], "размер кадра");
    let p = s.step("f.style.left = '60px'");
    assert_eq!([p.at(25, 35), p.at(65, 35)], [GREY, BLUE], "место кадра");
    s.ev("f.src = '/two'");
    s.idle();
    let p = s.step("0");
    assert_eq!([p.at(65, 25), p.at(65, 35)], [GREEN, GREEN], "новый документ не прокручен");
    let p = s.step("f.remove()");
    assert_eq!(p.at(65, 25), GREY, "удаление кадра");
}

/// Одна просьба зрителя: кадр появляется в окне, когда раскладывает себя сам, без новой просьбы.
#[test]
fn frame_appears_in_the_window() {
    let own = "<script>addEventListener('message', () => requestAnimationFrame(() => {
        document.documentElement.style.background = 'rgb(0 160 0)'; document.documentElement.offsetWidth }))</script>";
    let mut s = Shown::new(parent("https://other.test/one"), &[("/one", frame(RED) + own)]);
    let served = |s: &mut Shown| {
        s.p.serve_watch();
        s.watch.take_frame().map(|f| Picture::of(&f.image).at(25, 25))
    };
    crate::watch::quiet(&mut s.p);
    s.watch.request_frame(4000, 4000);
    assert_eq!(served(&mut s), Some(RED));
    s.watch.request_frame(4000, 4000);
    assert_eq!(served(&mut s), None, "без правок картинка прежняя");
    s.ev("f.contentWindow.postMessage(0, '*')");
    s.idle();
    // Просьба могла быть отложена по настоящим часам.
    let start = Instant::now();
    let mut last = None;
    while last != Some(GREEN) && start.elapsed() < Duration::from_secs(5) {
        last = served(&mut s).or(last);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(last, Some(GREEN));
}

/// Тихая страница с неготовым кадром: частые просьбы зрителя её не нагружают, а правка кадра страницы
/// ждать не заставляет.
#[test]
fn unready_frame_is_not_captured_on_every_request() {
    let add = "<style>#q::before { content: '*' } #q.on::before { color: #c00 }</style><p id=q></p>\
        <script>onmessage = () => q.className = 'on'</script>";
    let mut s = Shown::new(parent("https://other.test/one"), &[("/one", frame(RED) + add)]);
    untra_dom::refuse_repaint_for_testing(true);
    s.ev("f.contentWindow.postMessage(0, '*')");
    s.idle();
    crate::watch::quiet(&mut s.p);
    let asked = |s: &mut Shown| {
        s.watch.request_frame(4000, 4000);
        s.p.serve_watch();
        s.watch.take_frame().is_some()
    };
    assert_eq!(s.shoot(CaptureLayout::Ready).map(|c| c.partial), Some(true));
    let start = Instant::now();
    let (mut asks, mut shots) = (0, 0);
    while start.elapsed() < Duration::from_millis(350) {
        asks += 1;
        shots += u128::from(asked(&mut s));
        std::thread::sleep(Duration::from_millis(2));
    }
    // Точный счёт — на часах съёма: `untra_page::watch`, `unready_picture_rests_on_a_quiet_page`.
    let most = start.elapsed().as_millis() / 100 + 1;
    assert!((1..=most).contains(&shots), "съёмов {shots} на {asks} просьб, допустимо {most}");
    // Со сменой размера: раскладка новая, отказ её не касается.
    s.ev("document.body.style.background = 'rgb(0 0 220)'; document.body.style.height = '300px'; document.body.offsetWidth");
    s.idle();
    // Отдых по цене прежних съёмов — другое правило.
    s.p.forget_capture_costs_for_testing();
    assert!(asked(&mut s), "правка страницы ждёт кадра");
    untra_dom::refuse_repaint_for_testing(false);
}

/// Картинка, пришедшая в один кадр, раскладок соседнего и родителя не трогает: оба к съёму готовы.
#[test]
fn image_in_one_frame_leaves_others_ready() {
    let top = parent("/one") + "<iframe id=g src='/pic'></iframe>";
    let mut s = Shown::new(top, &[
        ("/one", frame(RED)),
        ("/pic", "<!DOCTYPE html><img id=i src=/pic.svg>".to_owned()),
        ("/pic.svg", PIC.to_owned()),
        ("/2.svg", PIC.to_owned()),
    ]);
    s.ev("[f, g].map(x => x.contentDocument.documentElement.offsetWidth)");
    assert!(!s.ready().1);
    let recorded = s.shots.recorded();
    s.ev("g.contentWindow.i.src = '/2.svg'");
    s.idle();
    assert!(s.server.seen.lock().unwrap().iter().any(|u| u.ends_with("/2.svg")), "картинка не запрошена");
    s.ev("g.contentDocument.documentElement.offsetWidth");
    let (p, partial) = s.ready();
    assert_eq!((p.at(25, 25), partial, s.shots.recorded() - recorded), (RED, false, 1));
}

/// Кадр чужого сайта и вложенный в него виден зрителю так же, как снимку страницы.
#[test]
fn picture_is_the_page_screenshot() {
    let own = "<script>onload = () => document.body.offsetWidth</script>";
    let nested = format!(
        "<!DOCTYPE html><style>body {{ margin: 0; background: rgb(0 160 0) }}</style>\
         <iframe src='https://a.test/one' style='width: 50px; height: 30px; border: 3px solid; border-radius: 9px'></iframe>текст{own}"
    );
    let mut s = Shown::new(parent("https://other.test/nested"), &[("/one", frame(RED) + own), ("/nested", nested)]);
    let (got, partial) = s.ready();
    assert_eq!(([got.at(40, 40), got.at(100, 80)], partial), ([RED, GREEN], false));
    let want = s.p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
    let bgra: Vec<u8> = want.rgba.as_chunks::<4>().0.iter().flat_map(|&[r, g, b, a]| [b, g, r, a]).collect();
    assert_eq!(got.width, want.width as usize);
    assert!(got.bgra == bgra, "кадр зрителя отличается от снимка");
}

/// Полосы окна, бокса и окна вложенного кадра видны зрителю так же, как снимку, и следуют за прокруткой
/// и цветом, сменившимся без раскладки (`scrollbar-color: currentcolor`). Цвета — ответы Chrome.
#[test]
fn scrollbars_follow_scroll_and_color() {
    let style = "html { scrollbar-color: currentcolor rgb(255 255 0); color: rgb(200 0 0) } body { margin: 0; height: 3000px }";
    let at = "position: absolute; top: 200px; width: 100px; height: 100px; border: 0";
    let top = format!(
        "<!DOCTYPE html><style>{style}</style><div id=d style='{at}; left: 0; overflow: scroll'><div style='width: 1000px; height: 1000px'></div></div>\
         <iframe src='/one' style='{at}; left: 200px'></iframe>"
    );
    let own = "<script>onload = () => document.body.offsetWidth</script>";
    let mut s = Shown::new(top, &[("/one", format!("<!DOCTYPE html><style>{style}</style>{own}"))]);
    const YELLOW: [u8; 3] = [255, 255, 0];
    // Ползунок наименьшей длины (17): 18..35 от начала полосы, в конце бокса — 50..67, кадра — 65..82.
    let points = [(921, 100), (92, 232), (92, 252), (292, 232), (292, 267)];
    let steps = [
        ("0", [RED, RED, YELLOW, RED, YELLOW]),
        ("document.documentElement.style.color = 'rgb(0 160 0)'", [GREEN, GREEN, YELLOW, RED, YELLOW]),
        ("frames[0].document.documentElement.style.color = 'rgb(0 0 220)'", [GREEN, GREEN, YELLOW, BLUE, YELLOW]),
        ("d.scrollTop = 5000", [GREEN, YELLOW, GREEN, BLUE, YELLOW]),
        ("frames[0].scrollTo(0, 5000)", [GREEN, YELLOW, GREEN, YELLOW, BLUE]),
    ];
    for (src, chrome) in steps {
        let got = s.step(src);
        assert_eq!(points.map(|(x, y)| got.at(x, y)), chrome, "{src}");
        let shot = s.p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
        let bgra: Vec<u8> = shot.rgba.as_chunks::<4>().0.iter().flat_map(|&[r, g, b, a]| [b, g, r, a]).collect();
        assert!(got.bgra == bgra, "{src}: кадр зрителя отличается от снимка");
    }
}

/// Смена теней внутри кадра и вложенного в него видна зрителю так же, как снимку страницы, за край кадра
/// тень не выходит. Раскладывает только `text-shadow` (в Blink её вид — `layout`), и только свой документ.
/// То же под `filter`, `mix-blend-mode`, маской и `opacity` предка: область правки растёт на вынос группы.
#[test]
fn shadow_edits_in_a_frame() {
    for group in ["", "filter: blur(2px) drop-shadow(9px 7px 3px #808)", "background: #fc8; mix-blend-mode: difference", "mask-image: linear-gradient(90deg, #000, transparent)", "opacity: .5"] {
        shadow_edits(group);
    }
}

fn shadow_edits(group: &str) {
    let nested = "<!DOCTYPE html><style>body { margin: 0; background: #fff } #n { margin: 6px; width: 10px; height: 8px; background: #48c; color: #080 }</style><div id=n></div>";
    let doc = format!("<!DOCTYPE html><style>body {{ margin: 0; background: #fff; font-size: 20px }} #b {{ position: absolute; left: 60px; top: 50px; width: 30px; height: 20px; background: #48c; color: #c00; box-shadow: 0 0 5px 3px }}
        iframe {{ position: absolute; left: 5px; top: 40px; width: 40px; height: 30px; border: 0 }}</style><div style='position: absolute; inset: 0; {group}'><div id=b></div><p id=t style='margin: 5px'>тень</p><iframe src=/nested></iframe></div>");
    let mut s = Shown::new(parent("/doc"), &[("/doc", doc), ("/nested", nested.to_owned())]);
    let mut was = s.step("0").bgra;
    for (what, src) in [
        ("currentcolor", "b.style.color = '#0a0'"),
        ("слои", "b.style.boxShadow = '4px 5px 6px 9px #c00, -6px 0 3px #08f'"),
        ("за край кадра", "b.style.boxShadow = '20px 20px 9px 30px rgb(200 0 0)'"),
        ("внутренняя", "b.style.boxShadow = 'inset 3px 3px 5px 1px #000'"),
        ("тень текста", "t.style.textShadow = '4px 5px 3px #f00, 40px 0 #08f'"),
        ("на вложенном кадре", "frames[0].frameElement.style.boxShadow = '2px 3px 4px 2px #808'"),
        ("во вложенном", "frames[0].n.style.boxShadow = '0 0 9px 30px'"),
        ("currentcolor во вложенном", "frames[0].n.style.color = '#f0f'"),
        ("теней нет", "b.style.boxShadow = t.style.textShadow = frames[0].n.style.boxShadow = 'none'"),
    ] {
        let before = work()[0];
        let p = s.step(&format!("f.contentWindow.eval(`{src}`)"));
        assert_eq!(work()[0] - before, u64::from(src.contains("textShadow")), "{group} {what}: раскладки");
        assert_eq!([p.at(19, 90), p.at(120, 90), p.at(100, 101)], [GREY; 3], "{group} {what}: тень вышла за кадр");
        let want = s.p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
        let bgra: Vec<u8> = want.rgba.as_chunks::<4>().0.iter().flat_map(|&[r, g, b, a]| [b, g, r, a]).collect();
        assert!(p.bgra == bgra, "{group} {what}: кадр зрителя отличается от снимка");
        assert!(p.bgra != was, "{group} {what}: правки не видно");
        was = p.bgra;
    }
}

/// Раскладка кадра отстала: зритель её не считает, даже когда свою раскладку родителя ему можно, —
/// на текущем месте прежняя картинка кадра, без прежней — пусто.
#[test]
fn unready_frame_keeps_its_last_picture() {
    let mut s = Shown::new(parent("/one"), &[("/one", frame(RED)), ("/two", frame(GREEN))]);
    let (p, partial) = s.ready();
    assert_eq!((p.at(25, 25), partial, s.shots.len()), (RED, false, 1));
    for src in ["f.contentDocument.documentElement.style.background = 'rgb(0 160 0)'", "f.style.left = '60px'; f.offsetWidth"] {
        s.ev(src);
        let x = if src.starts_with("f.style") { 65 } else { 25 };
        for layout in [CaptureLayout::Ready, CaptureLayout::Allow] {
            let before = work();
            let c = s.shoot(layout).expect("раскладка родителя готова");
            assert_eq!(work(), before, "{src}, {layout:?}: работа ради съёма");
            assert_eq!((Picture::of(&c.image).at(x, 25), c.partial), (RED, true), "{src}, {layout:?}");
        }
    }
    let c = s.p.capture_frame_for_testing(4000, 4000, CaptureLayout::Ready, &FrameShots::default()).expect("съём").expect("кадр");
    assert_eq!((Picture::of(&c.image).at(65, 25), c.partial), (GREY, true), "готовой записи ещё не было");
    s.ev("f.contentDocument.documentElement.offsetWidth");
    let (p, partial) = s.ready();
    assert_eq!((p.at(65, 25), partial), (GREEN, false));
    // Счётчики видят и раскладку зрителя: родителю `Allow` её считает.
    s.ev("document.body.style.background = 'rgb(0 0 220)'; document.body.style.height = '70px'");
    let before = work();
    s.shoot(CaptureLayout::Allow).expect("кадр");
    assert_ne!(work(), before);
}

/// Кадр, которому нечего показать, скобок групп не нарушает: сосед в группе остаётся под её
/// фильтром, элемент после группы — нет.
#[test]
fn empty_frame_keeps_the_groups_paired() {
    const SHOWN: [u8; 3] = [55, 255, 255];
    let top = format!(
        "{}<style>#g {{ filter: invert(1) }} i, b {{ position: absolute; top: 20px; width: 20px; height: 20px }}</style>\
         <div id=g></div><b style='left: 180px; background: rgb(0 0 220)'></b>\
         <script>g.append(f); g.insertAdjacentHTML('beforeend', '<i style=\"left: 140px; background: rgb(0 160 0)\"></i>')</script>",
        parent("/one")
    );
    let mix = frame(RED).replace("<div id=b>", "<div id=b style='mix-blend-mode: difference'>");
    for own in ["", "f.style.filter = 'opacity(1)'", "f.style.opacity = .999", "f.style.mixBlendMode = 'multiply'"] {
        let mut s = Shown::new(top.clone(), &[("/one", mix.clone())]);
        let check = |s: &mut Shown, step: &str, shots: &FrameShots, frame: Option<[u8; 3]>, partial: bool| {
            let c = s.p.capture_frame_for_testing(4000, 4000, CaptureLayout::Ready, shots).expect("съём").expect("кадр");
            let p = Picture::of(&c.image);
            let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1);
            assert!(near(p.at(25, 25), frame.unwrap_or(GREY)), "{own}, {step}: кадр {:?}", p.at(25, 25));
            assert_eq!((p.at(145, 25), p.at(185, 25), p.at(300, 25), c.partial), ([255, 95, 255], BLUE, GREY, partial), "{own}, {step}");
        };
        let shots = FrameShots::default();
        s.step(own);
        check(&mut s, "готов", &shots, Some(SHOWN), false);
        s.ev("f.contentDocument.documentElement.style.background = 'rgb(0 160 0)'");
        check(&mut s, "не готов, запись есть", &shots, Some(SHOWN), true);
        check(&mut s, "не готов, записи нет", &FrameShots::default(), None, true);
        s.ev("f.style.visibility = 'hidden'; document.body.offsetWidth");
        check(&mut s, "visibility: hidden", &shots, None, false);
        s.ev("f.style.visibility = ''; f.style.display = 'none'; document.body.offsetWidth");
        check(&mut s, "display: none", &shots, None, false);
        s.ev("f.remove(); document.body.offsetWidth");
        check(&mut s, "удалён", &shots, None, false);
    }
}

/// Прежний документ кадра после перехода и удалённый кадр не показываются и в памяти не остаются.
#[test]
fn records_leave_with_their_documents() {
    let mut s = Shown::new(parent("/one"), &[("/one", frame(RED)), ("/two", frame(GREEN))]);
    s.ready();
    assert_eq!(s.shots.len(), 1);
    s.ev("f.src = '/two'");
    let mut new = false;
    for _ in 0..200 {
        let idle = s.p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_secs(60) }) == RunOutcome::Idle;
        let moved = s.ev("f.contentWindow.location.pathname") == "/two";
        if let Some(c) = s.shoot(CaptureLayout::Ready) {
            let color = Picture::of(&c.image).at(25, 25);
            assert!(color == if moved { GREEN } else { RED } || (moved && color == GREY), "переход {moved}: {color:?}");
            new |= color == GREEN;
        }
        if idle {
            break;
        }
    }
    assert!(new, "новый документ не показан");
    assert_eq!(s.shots.len(), 1, "запись прежнего документа");
    s.ev("f.remove(); document.body.offsetWidth");
    assert_eq!(s.ready().0.at(25, 25), GREY);
    assert_eq!(s.shots.len(), 0, "запись удалённого кадра");
}

/// Раскладки, пересборки стилей и вычисленные стили потока: и страницы, и зрителя.
fn work() -> [u64; 3] {
    [untra_dom::layout_count_for_testing(), untra_dom::style_rebuild_count_for_testing(), untra_dom::style_recalc_count_for_testing()]
}

const LOG: &str = "<script>r = []; log = x => r.push(x);
  for (const e of ['resize', 'scroll', 'scrollend', 'load', 'visibilitychange']) addEventListener(e, () => log(e), true);
  addEventListener('DOMContentLoaded', () => {
    new ResizeObserver(l => l.forEach(e => log('ro ' + e.target.id + e.contentRect.width))).observe(document.querySelector('#b, #f'));
    new IntersectionObserver(l => l.forEach(e => log('io ' + e.target.id + e.isIntersecting + e.intersectionRatio))).observe(document.querySelector('#b, #f'));
    new PerformanceObserver(l => l.getEntries().forEach(e => log(e.entryType + e.name))).observe({ entryTypes: ['paint', 'layout-shift'] });
    new MutationObserver(l => log('mo ' + l.length)).observe(document, { subtree: true, attributes: true, childList: true });
    for (const t of [0, 4, 16, 50]) setTimeout(() => log('t' + t), t);
    let n = 0; requestAnimationFrame(function f(t) { log('raf ' + t + ' ' + document.documentElement.offsetWidth); if (++n < 5) requestAnimationFrame(f) });
  });</script>";

/// Отчёты CSP в консоли страницы.
fn refusals(p: &Page) -> String {
    p.console_log().iter().filter(|m| m.text.contains("Content Security Policy")).map(|m| format!("{} {}", m.seq, m.text)).collect()
}

/// Журнал `log` после шагов `steps`, запросы и счётчики работы без съёма и с ним; сам съём не
/// считает ничего. Второе — сколько съёмов было и сколько из них с неготовым кадром.
fn observed(top: &str, docs: &[(&'static str, String)], steps: &[&str], log: &str, view: bool) -> ((String, Vec<String>, [u64; 3]), [usize; 2]) {
    let start = work();
    let mut s = Shown::new(top.to_owned(), docs);
    let (mut taken, mut partial) = (0, 0);
    for src in steps {
        s.ev(src);
        for _ in 0..40 {
            if view {
                let before = work();
                if let Some(c) = s.shoot(CaptureLayout::Ready) {
                    taken += 1;
                    partial += usize::from(c.partial);
                }
                assert_eq!(work(), before, "{src}: работа ради съёма");
            }
            if s.p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_secs(60) }) == RunOutcome::Idle {
                break;
            }
        }
    }
    let log = s.ev(log) + &refusals(&s.p);
    let seen = s.server.seen.lock().unwrap().clone();
    let end = work();
    ((log, seen, [0, 1, 2].map(|i| end[i] - start[i])), [taken, partial])
}

/// Ни страница, ни кадр съёма не видят: журналы событий обоих, запросы и счётчики совпадают.
#[test]
fn frames_do_not_notice_the_viewer() {
    let run = |view| {
        let steps = [
            "f.style.width = '140px'",
            "f.contentDocument.getElementById('b').style.width = '44px'",
            "f.contentWindow.scrollTo(0, 110)",
            "f.style.display = 'none'",
            "f.style.display = ''",
            "f.style.top = '9000px'",
            "f.style.top = '30px'",
            "log(f.contentWindow.innerWidth)",
            "f.contentWindow.requestAnimationFrame(() => log('raf'))",
            "f.contentWindow.setTimeout(() => log('timer ' + f.contentDocument.body.offsetWidth), 20)",
        ];
        let log = "JSON.stringify([r, f.contentWindow.r, performance.now(), f.contentWindow.performance.now(), f.contentWindow.scrollY])";
        observed(&(parent("/one") + LOG), &[("/one", frame(RED) + LOG)], &steps, log, view)
    };
    let (want, _) = run(false);
    assert!(["resize", "ro b44", "io b", "scroll", "raf", "mo ", "t50", "timer "].iter().all(|e| want.0.contains(e)), "{}", want.0);
    let (got, [taken, partial]) = run(true);
    assert!(taken > 0 && partial > 0, "съёмов {taken}, с неготовым кадром {partial}");
    assert_eq!(got, want);
}

const PIC: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'><rect width='20' height='20' fill='rgb(0 0 220)'/></svg>";

/// То же у кадра чужого сайта с картинкой, веб-шрифтом, CSP и своим вложенным кадром: ни загрузок,
/// ни отчётов CSP, ни событий изображений и шрифтов съём не добавляет.
#[test]
fn cross_site_frame_does_not_notice_the_viewer() {
    let rich = "<!DOCTYPE html><meta http-equiv=content-security-policy content=\"img-src 'self'\">\
        <style>@font-face { font-family: W; src: url(/font.woff2) } @font-face { font-family: V; src: url(/font.woff2?2) }\
        body { margin: 0; height: 600px; background: rgb(200 0 0) } p { margin: 0 }</style>\
        <script>r = []; log = x => r.push(x); addEventListener('securitypolicyviolation', e => log('csp ' + e.blockedURI + e.effectiveDirective));\
        addEventListener('message', e => e.data == 'log' ? parent.postMessage(JSON.stringify(\
          [r, performance.now(), performance.getEntriesByType('resource').map(e => e.name), [...document.fonts].map(f => f.status)]), '*') : eval(e.data));\
        document.fonts.onloadingdone = e => log('fonts ' + e.fontfaces.length)</script>\
        <div id=b><img id=i src=/pic.svg onload=\"log('img ' + this.width)\" onerror=\"log('error')\"><p id=t style='font: 20px W'>Rag</p></div>\
        <iframe id=f src=/inner width=50 height=30></iframe>";
    let docs = [("/rich", rich.to_owned() + &LOG.replace("r = []; log = x => r.push(x);", "")), ("/inner", frame(GREEN)), ("/pic.svg", PIC.to_owned())];
    let post = |src: &str| format!("f.contentWindow.postMessage({src:?}, '*')");
    let steps = [
        "f.style.width = '140px'".to_owned(),
        // Отчёта об этой картинке движок не даёт и сам (долг: Chrome 157 даёт при расчёте стиля).
        post("b.style.background = 'url(data:image/png;base64,iVBORw0KGgo=)'"),
        post("b.style.backgroundImage = 'url(https://a.test/pic.svg)'"),
        post("b.style.backgroundImage = 'url(/pic.svg?2)'"),
        post("t.style.fontFamily = 'V'"),
        post("i.src = 'data:image/png;base64,iVBORw0KGgo='"),
        post("i.src = '/pic.svg?3'"),
        post("scrollTo(0, 40)"),
        post("log('width ' + t.offsetWidth)"),
        post("log"),
    ];
    let steps: Vec<_> = steps.iter().map(String::as_str).collect();
    let top = parent("https://other.test/rich") + "<script>onmessage = e => got = e.data</script>";
    let run = |view| observed(&top, &docs, &steps, "got", view);
    let (want, _) = run(false);
    assert!(["Content Security Policy", "error", "img 20", "fonts 1", "scroll", "raf", "width ", "pic.svg?3"].iter().all(|e| want.0.contains(e)), "{}", want.0);
    let (got, [taken, _]) = run(true);
    assert!(taken > 0);
    assert_eq!(got, want);
}

/// Запись переписывается, только когда меняется сам документ кадра или вложенный в него.
#[test]
fn record_changes_only_with_its_own_documents() {
    let outer = "<!DOCTYPE html><style>body { margin: 0; height: 300px; background: rgb(200 0 0) } #g { position: absolute; left: 50px; top: 0; width: 40px; height: 40px; border: 0 }</style>\
        <img id=i src=/pic.svg style='position: absolute; left: 0; top: 0'><svg style='position: absolute; left: 25px; top: 0' width=20 height=20><rect id=q width=20 height=20 fill='rgb(0 0 220)' /></svg><iframe id=g src=/one></iframe>";
    let top = parent("/outer") + "<iframe id=h src=/one style='position: absolute; left: 200px; top: 20px; border: 0; width: 50px; height: 50px'></iframe><p id=t>текст</p>";
    let docs = [("/outer", outer.to_owned()), ("/one", frame(RED)), ("/pic.svg", PIC.to_owned()), ("/2.svg", PIC.replace("0 0 220", "0 160 0"))];
    let mut s = Shown::new(top, &docs);
    let read = "document.body.offsetWidth; for (const w of [f.contentWindow, f.contentWindow.g.contentWindow, h.contentWindow]) w.document.documentElement.offsetWidth; 0";
    let mut step = |src: &str| {
        s.ev(src);
        s.idle();
        assert_eq!(s.ev(read), "0", "{src}");
        let before = s.shots.recorded();
        let (p, partial) = s.ready();
        assert!(!partial, "{src}");
        ([p.at(25, 25), p.at(50, 25), p.at(75, 25), p.at(210, 25)], s.shots.recorded() - before)
    };
    assert_eq!(step("0"), ([BLUE, BLUE, RED, RED], 3));
    for src in [
        "0",
        "document.body.style.background = 'rgb(0 160 0)'",
        "t.textContent = 'другой'",
        "t.after(document.createElement('div'))",
        "document.head.append(Object.assign(document.createElement('style'), { textContent: 'p { color: red }' }))",
        "document.body.append(Object.assign(new Image, { src: '/pic.svg' }))",
        "scrollTo(0, 0); t.className = 'a'",
    ] {
        assert_eq!(step(src), ([BLUE, BLUE, RED, RED], 0), "{src}");
    }
    assert_eq!(step("h.contentDocument.documentElement.style.background = 'rgb(0 160 0)'"), ([BLUE, BLUE, RED, GREEN], 1), "соседний кадр");
    assert_eq!(step("f.contentWindow.g.contentDocument.documentElement.style.background = 'rgb(0 160 0)'"), ([BLUE, BLUE, GREEN, GREEN], 2), "вложенный и внешний");
    assert_eq!(step("f.contentWindow.i.src = '/2.svg'"), ([GREEN, BLUE, GREEN, GREEN], 1), "картинка того же размера");
    assert_eq!(step("f.contentWindow.q.setAttribute('fill', 'rgb(200 0 0)')"), ([GREEN, RED, GREEN, GREEN], 1), "SVG в документе");
    assert_eq!(step("f.contentWindow.scrollTo(0, 30)"), ([RED, RED, GREEN, GREEN], 1), "прокрутка");
}

/// Статичный кадр, где геометрию никто не читает, виден: его раскладывает кадр отрисовки страницы
/// (ADR 142), и после смены размера тоже.
#[test]
fn static_frame_is_shown() {
    let mut s = Shown::new(parent("https://other.test/one"), &[("/one", frame(RED))]);
    let (p, partial) = s.ready();
    assert_eq!((p.at(25, 25), p.at(210, 60), partial), (RED, GREY, false));
    s.ev("f.style.width = '200px'");
    s.idle();
    let (p, partial) = s.ready();
    assert_eq!((p.at(25, 25), p.at(210, 60), partial), (RED, TRACK, false));
}

/// Незаметность съёма, каким его ведёт хозяин потока: часы страницы настоящие, просьба зрителя стоит
/// всегда, [`Page::serve_watch`] — после каждой задачи. Сами времена у двух прогонов разные, поэтому
/// в журнале их нет, а сверяется состав событий каждого шага: порядок внутри шага зависит от того,
/// какой ответ сети и какой кадр пришли раньше, и без зрителя.
#[test]
fn served_frames_are_not_noticed_on_the_real_clock() {
    let rich = "<!DOCTYPE html><meta http-equiv=content-security-policy content=\"img-src 'self'\">\
        <style>@font-face { font-family: W; src: url(/font.woff2) } body { margin: 0; height: 600px; background: rgb(200 0 0) } p { margin: 0 }</style>\
        <script>r = []; log = x => r.push(x);\
        for (const e of ['resize', 'scroll', 'scrollend', 'visibilitychange']) addEventListener(e, () => log(e), true);\
        addEventListener('securitypolicyviolation', e => log('csp ' + e.blockedURI));\
        document.fonts.onloadingdone = e => log('fonts ' + e.fontfaces.length);\
        addEventListener('message', e => e.data == 'log' ? parent.postMessage([...r, '--', performance.getEntriesByType('resource').map(e => e.name), [...document.fonts].map(f => f.status)].join('|'), '*') : eval(e.data));\
        addEventListener('load', () => { new ResizeObserver(l => log('ro ' + l[0].contentRect.width)).observe(b); new IntersectionObserver(l => log('io ' + l[0].isIntersecting)).observe(b);\
          new MutationObserver(l => log('mo ' + l.length)).observe(document, { subtree: true, attributes: true, childList: true }) })</script>\
        <div id=b><img id=i src=/pic.svg onload=\"log('img ' + this.width)\" onerror=\"log('error')\"><p id=t>Rag</p></div>";
    let docs = [("/rich", rich.to_owned()), ("/pic.svg", PIC.to_owned())];
    let post = |src: &str| format!("f.contentWindow.postMessage({src:?}, '*')");
    let mut steps = vec![
        "0".to_owned(),
        "f.style.width = '140px'".to_owned(),
        post("t.style.font = '20px W'"),
        // Новый `src` меняет размер картинки дважды: сразу и по ответу. Правка из rAF ставит кадр
        // страницы между ними всегда, иначе число `ro` решает случай, и без зрителя.
        post("requestAnimationFrame(() => i.src = '/pic.svg?2')"),
        post("requestAnimationFrame(() => i.src = 'https://a.test/pic.svg')"),
        post("b.style.background = 'url(data:image/png;base64,iVBORw0KGgo=)'"),
        post("scrollTo(0, 40)"),
        post("requestAnimationFrame(() => log('raf ' + t.offsetWidth))"),
        post("setTimeout(() => log('timer'), 30)"),
    ];
    // Съём сразу за правкой, до её раскладки, пропускается, если близок срок кадра: шагов несколько.
    steps.extend((21..27).map(|x| format!("f.style.left = '{x}px'")));
    // Отдых после съёма кончается до следующего шага, иначе правку зритель увидел бы уже разложенной;
    // без зрителя — те же паузы.
    let run = |view: bool, pauses: &mut Vec<Duration>| {
        let mut s = Shown::open(parent("https://other.test/rich") + "<script>onmessage = e => got = e.data</script>", &docs, false);
        let (mut taken, mut red, mut rested) = (0, false, Instant::now());
        let mut replay = std::mem::take(pauses).into_iter();
        for src in &steps {
            for src in [src, &post("log('--')")] {
                s.ev(src);
                let start = Instant::now();
                // Отложенный съём идёт на тихой странице, поэтому шаг кончается тишиной, а не сроком, и
                // взгляд зрителя — последнее в нём. Ждут оба прогона: разница между ними — только съём.
                loop {
                    assert!(start.elapsed() < Duration::from_secs(30), "{src}: тишины нет");
                    if view {
                        s.watch.request_frame(4000, 4000);
                        let before = work();
                        s.p.serve_watch();
                        assert_eq!(work(), before, "{src}: работа ради съёма");
                        if let Some(f) = s.watch.take_frame() {
                            taken += 1;
                            rested = Instant::now() + f.cost * 50;
                            red |= Picture::of(&f.image).at(90, 90) == RED;
                        }
                    }
                    let Some(work) = s.p.next_work() else { break };
                    std::thread::sleep(work.min(Duration::from_millis(5)));
                    s.p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_millis(20) });
                }
                let pause = if view { rested.saturating_duration_since(Instant::now()) } else { replay.next().expect("пауза шага") };
                std::thread::sleep(pause);
                if view {
                    pauses.push(pause);
                }
            }
        }
        s.ev(&post("log"));
        s.idle();
        let log: Vec<Vec<String>> = s.ev("got").split("|--|").map(|step| {
            let mut events: Vec<_> = step.split('|').map(str::to_owned).collect();
            events.sort();
            events
        }).collect();
        let mut seen = s.server.seen.lock().unwrap().clone();
        seen.sort();
        ((log, seen, refusals(&s.p).matches("Content Security Policy").count()), taken, red)
    };
    let mut pauses = Vec::new();
    let (got, taken, red) = run(true, &mut pauses);
    let (want, ..) = run(false, &mut pauses);
    let all = want.0.concat();
    for e in ["img 20", "fonts 1", "error", "resize", "scroll", "ro 125", "io true", "timer"] {
        assert!(all.iter().any(|x| x == e), "{e}: {:?}", want.0);
    }
    assert!(want.2 > 0, "отчёта CSP нет");
    assert!(taken >= 4 && red, "съёмов {taken}, кадр показан: {red}");
    assert_eq!(got, want);
}

/// Съём у хозяина потока ([`Page::serve_watch`]) — ровно один съём и ничего сверх: каждый документ взят
/// по разу, как у прямого съёма той же картинки, без раскладок и пересчёта стилей, а запись
/// вложенного кадра служит всем шагам. Задержку без работы счёт не видит, её ловит разность
/// наименьших времён: груз машины есть не в каждом из вызовов, задержка в самом `serve` — в каждом.
/// Не отношение: постоянная цена вызова (0,1 мс) сравнима со съёмом маленькой страницы. Видна задержка
/// только больше запаса в 5 мс: без неё наименьшие времена — 197 мкс против 83.
#[test]
fn served_frames_cost_no_more_than_the_capture() {
    let counts = || (untra_dom::capture_counts_for_testing(), work());
    let mut s = Shown::new(parent("https://other.test/one"), &[("/one", frame(RED))]);
    let (mut held, mut bare, mut taken) = (Duration::MAX, Duration::MAX, 0);
    // Записей вложенного кадра: прямым съёмом и у хозяина потока.
    let mut records = [0, 0];
    for i in 0..40 {
        s.ev(&format!("f.style.left = '{}px'", 20 + i % 2));
        s.idle();
        s.p.forget_capture_costs_for_testing();
        // Просьбу, отложенную прошлым шагом, мог исполнить конец кадра страницы.
        s.watch.take_frame();
        s.watch.request_frame(4000, 4000);
        // Очередь меняется: второй съём идёт по прогретым кэшам.
        for serve in [i % 2 == 0, i % 2 != 0] {
            let ([captures, documents, recorded], before) = counts();
            let begun = Instant::now();
            if serve {
                s.p.serve_watch();
            } else {
                s.shoot(CaptureLayout::Ready).expect("раскладка родителя готова");
            }
            let spent = begun.elapsed();
            let ([captures_after, documents_after, recorded_after], after) = counts();
            let done = [captures_after - captures, documents_after - documents];
            records[usize::from(serve)] += recorded_after - recorded;
            assert_eq!(after, before, "шаг {i}: работа ради съёма");
            // Отказ законен: рядом срок тишины сети, а он по настоящим часам. Тогда не снято ничего.
            let shown = !serve || s.watch.take_frame().is_some();
            if !serve {
                bare = bare.min(spent);
            } else if shown {
                taken += 1;
                held = held.min(spent);
            }
            // Документов два: родителя и вложенного кадра.
            assert_eq!(done, if shown { [1, 2] } else { [0, 0] }, "шаг {i}, хозяин потока: {serve}");
        }
    }
    assert!(taken >= 20, "съёмов {taken}");
    assert!(records[0] == 1 && records[1] <= 1, "записей кадра: {records:?}");
    assert!(held < bare + Duration::from_millis(5), "съём у хозяина потока {held:?}, сам съём {bare:?}");
}

/// Пиксели чужого кадра — только у зрителя и снимка: странице кадр картинкой не отдаётся.
#[test]
fn page_cannot_read_frame_pixels() {
    let mut s = Shown::new(parent("https://other.test/one"), &[("/one", frame(RED))]);
    assert_eq!(s.ready().0.at(25, 25), RED);
    s.ev("out = []; c = document.createElement('canvas').getContext('2d');
          for (const x of [f, f.contentWindow]) { try { c.drawImage(x, 0, 0); out.push('нарисован') } catch (e) { out.push(e.name) } }
          try { c.fillStyle = c.createPattern(f, ''); c.fillRect(0, 0, 100, 80) } catch (e) {}
          createImageBitmap(f).then(() => out.push('bitmap'), e => out.push(e.name));
          i = new Image; i.src = 'data:image/svg+xml,' + encodeURIComponent('<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"80\"><foreignObject width=\"100\" height=\"80\"><iframe xmlns=\"http://www.w3.org/1999/xhtml\" src=\"https://other.test/one\" style=\"border:0\"/></foreignObject></svg>');
          i.onload = i.onerror = () => { try { c.drawImage(i, 0, 0) } catch (e) {} };");
    s.idle();
    s.ready();
    assert_eq!(s.ev("out.join()"), "TypeError,TypeError,TypeError");
    // Чёрная заливка узором-неудачей допустима, цвет кадра — нет.
    assert_eq!(s.ev("c.getImageData(0, 0, 300, 150).data.some((x, i) => i % 4 < 3 && x)"), "false");
    assert_eq!(s.server.seen.lock().unwrap().iter().filter(|u| u.starts_with("https://other.test/")).count(), 1);
}
