#![forbid(unsafe_code)]
//! Кадр после правки документа (ADR 142): заказывает его сама правка, если узел в документе, не внутри
//! `display: none` и правка может сменить стиль или раскладку. Случаи и ответы — съёмка Chrome 157
//! (headless=new, правка из `setTimeout` на спокойной странице, без `requestAnimationFrame` и
//! наблюдателей). Кадр виден по виртуальным часам: без него страница до тика не доживает.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_dom::CaptureLayout;
use untra_page::{DeviceMetrics, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url, Watch};

#[derive(Default)]
struct Server(Mutex<Vec<String>>, Mutex<Vec<Reply>>);

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        self.0.lock().unwrap().push(request.url.path().to_owned());
        if request.url.path() == "/late.svg" {
            return self.1.lock().unwrap().push(reply);
        }
        let page = request.url.path() == "/child.html";
        reply.send(Ok(Response {
            status: 200,
            headers: vec![("content-type".into(), if page { "text/html" } else { "text/plain" }.into())],
            body: if page { CHILD.into() } else { vec![] },
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
            nav: None,
        }));
    }
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 100_000, max_time: Duration::from_secs(30) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

/// Спокойная страница: загружена, все кадры прошли.
fn page(html: &str) -> (Page, Arc<Server>) {
    page_on(html, true)
}

fn page_on(html: &str, virtual_time: bool) -> (Page, Arc<Server>) {
    page_watched(html, virtual_time, None)
}

fn page_watched(html: &str, virtual_time: bool, watch: Option<Arc<Watch>>) -> (Page, Arc<Server>) {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    profile.screen.refresh_rate = Some(60.0);
    let server = Arc::new(Server::default());
    let opts = LoadOptions {
        virtual_time,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        loader: Some(server.clone()),
        profile: Some(Arc::new(profile)),
        watch,
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(format!("<!DOCTYPE html><meta charset=utf-8>{html}").as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    (p, server)
}

/// Документ кадра: правка по сообщению; `size` — чтение геометрии без правки.
const CHILD: &str = "<!DOCTYPE html><body><div id=a>текст</div><script>onmessage=({data})=>{\
    if(data=='color')a.style.color='red';if(data=='text')a.firstChild.data='другой';if(data=='size')a.offsetWidth}</script>";

/// Запросы страницы, без значка вкладки.
fn seen(server: &Server) -> Vec<String> {
    server.0.lock().unwrap().iter().filter(|u| *u != "/favicon.ico").cloned().collect()
}

fn ev(p: &mut Page, js: &str) -> String {
    p.evaluate(js).unwrap_or_else(|e| panic!("{js}: {e}"))
}

/// Правка `js` и простой: был ли кадр и сколько в нём раскладок.
fn frame(p: &mut Page, js: &str) -> (bool, u64) {
    let before = ev(p, "performance.now()");
    let layouts = untra_dom::layout_count_for_testing();
    ev(p, &format!("{js};0"));
    idle(p);
    let layouts = untra_dom::layout_count_for_testing() - layouts;
    (ev(p, "performance.now()") != before, layouts)
}

const DOC: &str = "<style>.hit{color:rgb(1,2,3)}[data-hit]{color:red}#byid{color:red}#n:has(.deep){color:red}i::before{content:attr(data-text)}</style>\
    <body><div id=a>текст</div><div id=n style='display:none'><b id=in>x</b></div><svg id=s width=10 height=10><rect id=r width=5 height=5 /></svg><i id=i></i>\
    <script>const $=i=>document.getElementById(i),off=document.createElement('div')</script>";

/// Каждый случай — на своей спокойной странице.
fn frames(cases: &[(&str, bool)]) {
    let got: Vec<(&str, bool)> = cases.iter().map(|&(js, _)| (js, frame(&mut page(DOC).0, js).0)).collect();
    assert_eq!(got, cases);
}

/// Случаи съёмки.
#[test]
fn frame_like_chrome() {
    frames(&[
        ("0", false),
        ("$('a').style.backgroundImage='url(/a.png)'", true),
        ("$('a').firstChild.data='другой'", true),
        ("$('a').textContent='другой'", true),
        ("$('a').style.color='red'", true),
        ("$('a').className='hit'", true),
        ("$('a').className='miss'", false),
        ("$('a').setAttribute('data-miss','1')", false),
        ("off.className='hit'", false),
        ("off.append('x')", false),
        ("$('in').className='hit'", false),
        ("$('in').firstChild.data='y'", false),
        ("$('in').style.color='red'", false),
        ("$('n').append(document.createElement('p'))", false),
        ("document.body.append(document.createComment('x'))", false),
        ("document.body.append(document.createElement('p'))", true),
        ("const d=document.createElement('p');d.style.display='none';document.body.append(d)", true),
    ]);
}

/// Прежнее значение `style` ничего не меняет.
#[test]
fn same_style_value_requests_no_frame() {
    let (mut p, _) = page(DOC);
    assert!(frame(&mut p, "$('a').setAttribute('style','color:red')").0);
    assert!(!frame(&mut p, "$('a').setAttribute('style','color:red')").0);
}

/// То же правило для прочих источников стиля и раскладки.
#[test]
fn frame_when_edit_can_matter() {
    frames(&[
        ("$('a').setAttribute('data-hit','1')", true),
        ("$('a').id='byid'", true),
        ("$('a').id='miss'", false),
        ("$('i').setAttribute('data-text','y')", true),
        ("$('a').hidden=true", true),
        // `abbr[title]` таблицы агента: Blink помечает элемент по имени атрибута, тега не проверяя.
        ("$('a').title='x'", true),
        ("location.hash='#a'", true),
        ("location.hash='#none'", false),
        ("$('a').setAttribute('aria-label','x')", false),
        ("$('r').setAttribute('width','7')", true),
        ("$('a').attachShadow({mode:'open'})", true),
        ("$('n').style.display='block'", true),
        ("$('n').remove()", true),
        ("document.title='x'", false),
        ("document.head.append(document.createElement('meta'))", false),
        ("const t=document.createElement('style');t.textContent='p{top:0}';document.head.append(t)", true),
        ("document.styleSheets[0].insertRule('p{top:0}')", true),
        ("document.styleSheets[0].cssRules[0].style.color='red'", true),
        ("const c=new CSSStyleSheet;c.replaceSync('p{top:0}');document.adoptedStyleSheets=[c]", true),
        ("new CSSStyleSheet().replaceSync('p{top:0}')", false),
        ("CSS.registerProperty({name:'--q',syntax:'*',inherits:false})", true),
    ]);
}

/// Невидимость узла берётся из последнего кадра: показанное поддерево снова заказывает.
#[test]
fn shown_again_requests_frames() {
    let (mut p, _) = page(DOC);
    assert!(!frame(&mut p, "$('in').className='hit'").0);
    assert!(frame(&mut p, "$('n').style.display='block'").0);
    assert!(frame(&mut p, "$('in').className=''").0);
    assert!(frame(&mut p, "$('n').style.display='none'").0);
    assert!(!frame(&mut p, "$('in').className='hit'").0);
}

/// Плоское дерево: ребёнок хозяина виден через свой слот, без слота его нет.
#[test]
fn frame_through_slots() {
    let host = "<div id=h><p id=x slot=x>x</p><p id=y slot=y>y</p><p id=z slot=z>z</p></div>\
        <script>const $=i=>document.getElementById(i),r=$('h').attachShadow({mode:'open'});\
        r.innerHTML='<slot name=x></slot><div style=\"display:none\"><slot name=y></slot></div><u>u</u>'</script>";
    let cases = [
        ("$('x').style.color='red'", true),
        ("$('y').style.color='red'", false),
        ("$('z').style.color='red'", false),
        ("$('z').slot='x'", true),
        ("r.querySelector('u').style.color='red'", true),
        ("r.querySelector('u').firstChild.data='v'", true),
    ];
    let got = cases.map(|(js, _)| (js, frame(&mut page(host).0, js).0));
    assert_eq!(got, cases);
}

/// Фоновую картинку, поставленную из таймера, запрашивает кадр этой правки.
#[test]
fn background_image_from_timeout_is_requested() {
    let (mut p, server) = page(DOC);
    ev(&mut p, "setTimeout(()=>{$('a').style.backgroundImage='url(/a.png)'},50);0");
    idle(&mut p);
    assert_eq!(seen(&server), ["/a.png"]);
}

/// Кадр считает раскладку, только если она отстала.
#[test]
fn frame_lays_out_only_stale_layout() {
    let cases = [
        ("$('a').style.color='red'", 0),
        ("$('a').className='hit'", 0),
        ("$('a').firstChild.data='другой'", 1),
        ("document.body.append(document.createElement('p'))", 1),
        ("$('in').className='hit'", 0),
    ];
    let got = cases.map(|(js, _)| (js, frame(&mut page(DOC).0, js).1));
    assert_eq!(got, cases);
}

/// Правка в колбэке кадра попадает в этот же кадр: второго он не заказывает.
#[test]
fn edit_inside_frame_is_served_by_it() {
    {
        let (mut p, _) = page(DOC);
        ev(&mut p, "var t0=0;requestAnimationFrame(t=>{t0=t;$('a').style.color='red'});0");
        idle(&mut p);
        assert_eq!(ev(&mut p, "performance.now()-t0<16"), "true");
    }
    // Наблюдатель размеров меняет документ после раскладки: стиль и раскладка — ещё раз в этом кадре.
    let ro = "new ResizeObserver(()=>{$('a').style.backgroundImage='url(/ro.png)'}).observe($('a'))";
    let (mut p, server) = page(DOC);
    ev(&mut p, &format!("{ro};0"));
    idle(&mut p);
    assert_eq!(seen(&server), ["/ro.png"]);
    drop(p);
    // Второго кадра правка наблюдателя не заказывает: времени уходит столько же, сколько без неё.
    let [without, with] = ["", "$('a').style.color='red'"].map(|edit| {
        let (mut p, _) = page(DOC);
        let start = ev(&mut p, "performance.now()");
        ev(&mut p, &format!("new ResizeObserver(()=>{{{edit}}}).observe($('a'));0"));
        idle(&mut p);
        ev(&mut p, &format!("Math.round(performance.now()-{start})"))
    });
    assert_ne!(without, "0");
    assert_eq!(with, without);
}

/// Документ, начавший отрисовку внутри кадра, показывает следующий кадр.
#[test]
fn frame_inserted_inside_frame_is_rendered() {
    let (mut p, server) = page(DOC);
    ev(&mut p, "requestAnimationFrame(()=>{const f=document.createElement('iframe');document.body.append(f);\
        f.contentDocument.body.innerHTML='<p style=\"background-image:url(/child.png)\">x</p>'});0");
    idle(&mut p);
    assert_eq!(seen(&server), ["/child.png"]);
}

const BOX: &str = "<style>body{margin:0}#a{background:rgb(255,0,0);height:20px;width:50vw}</style><body><div id=a></div><p id=t></p>";

/// Цвет точки (x, y) кадра зрителя из готовой раскладки страницы, RGB.
fn shot(p: &mut Page, x: usize, y: usize) -> [u8; 3] {
    let shot = p.capture_frame_for_testing(4000, 4000, CaptureLayout::Ready, &untra_dom::FrameShots::default()).expect("съём");
    let f = shot.expect("готовой раскладки нет").image.raster().expect("растр");
    let i = (y * f.width as usize + x) * 4;
    [f.bgra[i + 2], f.bgra[i + 1], f.bgra[i]]
}

const RED: [u8; 3] = [255, 0, 0];
const WHITE: [u8; 3] = [255, 255, 255];

/// После кадра готовая раскладка — с новым цветом, хотя сама не пересчитывалась.
#[test]
fn capture_after_color_only_frame() {
    let (mut p, _) = page(BOX);
    assert_eq!(shot(&mut p, 5, 5), RED);
    assert_eq!(frame(&mut p, "document.getElementById('a').style.backgroundColor='rgb(0,0,255)'"), (true, 0));
    assert_eq!(shot(&mut p, 5, 5), [0, 0, 255]);
    // И то же из интервала: каждая правка — кадр.
    ev(&mut p, "let n=0;const h=setInterval(()=>{document.getElementById('a').style.backgroundColor=`rgb(0,${++n},0)`;if(n===3)clearInterval(h)},50);0");
    idle(&mut p);
    assert_eq!(shot(&mut p, 5, 5), [0, 3, 0]);
}

/// После правки текста без чтения геометрии кадр оставляет готовую раскладку.
#[test]
fn capture_after_text_frame() {
    let (mut p, _) = page(&BOX.replace("height:20px", "min-height:20px;font:20px/40px Arial"));
    assert_eq!(shot(&mut p, 5, 70), WHITE);
    assert_eq!(frame(&mut p, "document.getElementById('a').innerHTML='<br><br>'"), (true, 1));
    assert_eq!(shot(&mut p, 5, 70), RED);
}

/// Смена окна просмотра: кадр и раскладка в нём.
#[test]
fn capture_after_viewport_frame() {
    let (mut p, _) = page(BOX);
    assert_eq!(shot(&mut p, 150, 5), RED);
    let before = ev(&mut p, "performance.now()");
    let layouts = untra_dom::layout_count_for_testing();
    let metrics = DeviceMetrics { width: 200, height: 300, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    p.set_device_metrics_override(metrics).expect("окно");
    idle(&mut p);
    assert_ne!(ev(&mut p, "performance.now()"), before);
    assert_eq!(untra_dom::layout_count_for_testing() - layouts, 1);
    assert_eq!(shot(&mut p, 50, 5), RED);
    assert_eq!(shot(&mut p, 150, 5), WHITE);
}

/// Показанное сменой медиа-среды показано и для условия кадра: правка внутри него кадр заказывает,
/// а внутри скрытого — нет.
#[test]
fn media_emulation_updates_what_is_shown() {
    let (mut p, _) = page("<style>.d{display:none}@media (prefers-color-scheme:dark){.d{display:block}}</style><p class=d id=d>т</p>");
    let edit = "document.getElementById('d').firstChild.data += '!'";
    for (scheme, want) in [("light", false), ("dark", true), ("light", false)] {
        p.set_emulated_media("", vec![("prefers-color-scheme".into(), scheme.into())]);
        idle(&mut p);
        assert_eq!(frame(&mut p, edit).0, want, "{scheme}");
    }
}

/// Картинка вне документа кадра не заказывает, и готовая раскладка остаётся годной для съёма.
#[test]
fn capture_after_detached_image() {
    let (mut p, server) = page(BOX);
    assert_eq!(shot(&mut p, 50, 5), RED);
    assert_eq!(frame(&mut p, "i=new Image;i.src='/i.png'"), (false, 0));
    assert_eq!(seen(&server), ["/i.png"]);
    assert_eq!(shot(&mut p, 50, 5), RED);
}

/// Кадр после правки прошёл; `/late.svg` ещё ждёт ответа.
fn drawn(p: &mut Page, what: &str) {
    ev(p, "drawn=0;requestAnimationFrame(()=>drawn=1);0");
    let end = std::time::Instant::now() + Duration::from_secs(20);
    while ev(p, "drawn") != "1" {
        assert!(std::time::Instant::now() < end, "{what}: кадра вставки нет");
        p.run_until_idle(RunLimits { max_tasks: 1_000, max_time: Duration::from_millis(50) });
    }
}

/// Отвечает на ждущий запрос `/late.svg`: синий квадрат 20×20.
fn answer(server: &Server) {
    let reply = server.1.lock().unwrap().pop().expect("запрос картинки");
    reply.send(Ok(Response {
        status: 200,
        headers: vec![("content-type".into(), "image/svg+xml".into())],
        body: b"<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'><rect width='20' height='20' fill='#00f'/></svg>".to_vec(),
        url: Url::parse("https://a.test/late.svg").unwrap(),
        redirects: vec![],
        status_text: String::new(),
        tainting: Tainting::Basic,
        nav: None,
    }));
}

/// Картинка, пришедшая после кадра своей вставки, заказывает ещё один: съём видит её. Часы настоящие:
/// виртуальные до ответа сети стоят, и кадр вставки достался бы картинке.
#[test]
fn late_image_is_captured() {
    let cases = [
        ("document.body.prepend(i)", true),
        ("i.width=i.height=20;document.body.prepend(i)", true),
        ("i.style.display='none';document.body.prepend(i)", false),
        ("", false),
    ];
    for (place, want) in cases {
        let (mut p, server) = page_on(BOX, false);
        ev(&mut p, &format!("i=new Image;i.src='/late.svg';{place};0"));
        drawn(&mut p, place);
        assert_ne!(shot(&mut p, 5, 5), [0, 0, 255], "{place}");
        answer(&server);
        idle(&mut p);
        assert_eq!(shot(&mut p, 5, 5), if want { [0, 0, 255] } else { RED }, "{place}");
    }
}

/// Картинка стиля раскладку негодной не делает: маска, как и фон, видна съёму сразу после прихода —
/// и в самом документе, и во вложенном кадре, прежняя запись которого остаётся у зрителя.
#[test]
fn late_style_image_is_captured() {
    let cases = [
        ("background-image:url(/late.svg)", RED, [0, 0, 255]),
        ("mask-image:url(/late.svg)", WHITE, RED),
        ("mask-image:url(/late.svg);filter:invert(1)", WHITE, [0, 255, 255]),
    ];
    for (style, before, after) in cases {
        for (html, doc) in [("<div id=a></div>", "document"), ("<iframe src=/child.html style='position:absolute;left:0;top:0;border:0'></iframe>", "frames[0].document")] {
            let what = format!("{style}, {doc}");
            let (mut p, server) = page_on(html, false);
            let shots = untra_dom::FrameShots::default();
            let at = |p: &mut Page| {
                let c = p.capture_frame_for_testing(4000, 4000, CaptureLayout::Ready, &shots).expect("съём").expect("готовой раскладки нет");
                let f = c.image.raster().expect("растр");
                let i = (5 * f.width as usize + 5) * 4;
                ([f.bgra[i + 2], f.bgra[i + 1], f.bgra[i]], c.partial)
            };
            ev(&mut p, &format!("{doc}.getElementById('a').style='position:absolute;left:0;top:0;width:20px;height:20px;background-color:#f00;{style}';0"));
            drawn(&mut p, &what);
            assert_eq!(at(&mut p), (before, false), "{what}: до ответа");
            answer(&server);
            idle(&mut p);
            assert_eq!(at(&mut p), (after, false), "{what}: после ответа");
        }
    }
}

/// Фон `::backdrop` из сети запрашивается, как только элемент встал в верхний слой, и не раньше
/// (Blink `Element::CanGeneratePseudoElement`); его приход виден съёму.
#[test]
fn late_backdrop_image_is_captured() {
    let css = "<style>::backdrop{background:#0f0 url(/late.svg) no-repeat}</style>";
    for (html, open) in [("<dialog id=t></dialog>", "showModal"), ("<div id=t popover>", "showPopover")] {
        let (mut p, server) = page_on(&format!("{css}{html}"), false);
        drawn(&mut p, open);
        assert!(!seen(&server).iter().any(|u| u.contains("late.svg")), "{open}: до показа");
        ev(&mut p, &format!("document.getElementById('t').{open}();0"));
        drawn(&mut p, open);
        assert_eq!(shot(&mut p, 5, 5), [0, 255, 0], "{open}: до ответа");
        answer(&server);
        idle(&mut p);
        assert_eq!(shot(&mut p, 5, 5), [0, 0, 255], "{open}: после ответа");
        assert_eq!(shot(&mut p, 25, 5), [0, 255, 0], "{open}: рядом");
    }
}

/// Картинка, размер которой берёт раскладка — `content: url()`, — заказывает кадр (Blink
/// `LayoutObject::ImageNotifyFinished`): на тихой странице её видит съём с готовой раскладки. Элементы,
/// вставленные до ответа в `display: none`, кадра не заказывают, а номера хозяина сдвигают; `select` вдобавок
/// пересобирает стили документа.
#[test]
fn late_layout_image_orders_a_frame() {
    const BLUE: [u8; 3] = [0, 0, 255];
    let cases = [
        ("content", "<style>#q::before{content:url(/late.svg)}</style><p id=q style='margin:0'></p>", BLUE),
    ];
    let mut wrong = Vec::new();
    for (name, body, want) in cases {
        for doc in ["document", "frames[0].document"] {
            for hidden in ["", "<b></b>", "<select></select>"] {
                let what = format!("{name}, {doc}, скрыто «{hidden}»");
                let html = "<style>body{margin:0}</style><iframe src=/child.html style='position:absolute;left:0;top:0;border:0;background:#fff'></iframe>";
                let (mut p, server) = page_on(if doc == "document" { "" } else { html }, false);
                let shots = untra_dom::FrameShots::default();
                let at = |p: &mut Page| {
                    let c = p.capture_frame_for_testing(4000, 4000, CaptureLayout::Ready, &shots).expect("съём")?;
                    let f = c.image.raster().expect("растр");
                    let i = (5 * f.width as usize + 15) * 4;
                    (!c.partial).then(|| [f.bgra[i + 2], f.bgra[i + 1], f.bgra[i]])
                };
                ev(&mut p, &format!("d={doc};d.body.style.margin=0;d.body.innerHTML=`<div id=h style='display:none'></div>{body}`;0"));
                drawn(&mut p, &what);
                assert_eq!(at(&mut p), Some(WHITE), "{what}: до ответа");
                let rebuilds = untra_dom::style_rebuild_count_for_testing();
                ev(&mut p, &format!("d.getElementById('h').innerHTML='{hidden}';d.defaultView.getComputedStyle(d.body).color"));
                assert_eq!(untra_dom::style_rebuild_count_for_testing() - rebuilds, u64::from(hidden.contains("select")), "{what}");
                answer(&server);
                idle(&mut p);
                let got = at(&mut p);
                if got != Some(want) {
                    wrong.push(format!("{what}: {got:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Правка, не заказавшая кадра, картинки у зрителя (`--show`) не отнимает и её номеров не путает, а ответ
/// после неё — картинка `content: url()` — заказывает новый кадр: его видят и съём с готовой раскладки, и
/// зритель, и прежнего больше нет. Цвет сменён до правки: отрисовка раскладки уже со свежими частями.
#[test]
fn late_layout_image_reaches_the_viewer_after_a_silent_edit() {
    const BLUE: [u8; 3] = [0, 0, 255];
    let at = |r: untra_gfx::show::Recorded| {
        let f = r.raster().expect("растр");
        let i = (5 * f.width as usize + 15) * 4;
        [f.bgra[i + 2], f.bgra[i + 1], f.bgra[i]]
    };
    let ready = |p: &mut Page| {
        let c = p.capture_frame_for_testing(4000, 4000, CaptureLayout::Ready, &untra_dom::FrameShots::default()).expect("съём")?;
        (!c.partial).then(|| at(c.image))
    };
    for silent in ["d.body.dataset.n=1", "h.innerHTML='<b></b>'", "h.innerHTML='<select></select>'"] {
        for read in ["", "getComputedStyle(d.body).color"] {
            let what = format!("{silent}; {read}");
            let w = Watch::new();
            let html = "<style>body{margin:0}.w::before{content:url(/late.svg)}</style><div id=h style='display:none'></div><p id=q style='margin:0'></p><p id=c>c</p>";
            let (mut p, server) = page_watched(html, false, Some(w.clone()));
            let show = |p: &mut Page| {
                w.request_frame(4000, 4000);
                p.forget_capture_costs_for_testing();
                p.serve_watch();
                w.take_frame().map(|f| at(f.image))
            };
            ev(&mut p, "d=document;h=d.getElementById('h');d.getElementById('q').className='w';0");
            drawn(&mut p, &what);
            assert!(seen(&server).iter().any(|u| u == "/late.svg"), "{what}: картинку не просили");
            ev(&mut p, "d.getElementById('c').style.color='red';0");
            drawn(&mut p, &what);
            ev(&mut p, &format!("{silent};{read};0"));
            // Ответ удержан, простоя не будет; `drawn` заказал бы кадр сам и скрыл пропущенный.
            p.run_until_idle(RunLimits { max_tasks: 1_000, max_time: Duration::from_millis(50) });
            assert_eq!((ready(&mut p), show(&mut p)), (Some(WHITE), Some(WHITE)), "{what}: до ответа");
            answer(&server);
            idle(&mut p);
            assert_eq!((ready(&mut p), show(&mut p)), (Some(BLUE), Some(BLUE)), "{what}: после ответа");
        }
    }
}

/// Правка или чтение внутри кадра страницы ([`CHILD`]).
fn child(p: &mut Page, what: &str) -> (bool, u64) {
    frame(p, &format!("frames[0].postMessage('{what}','*')"))
}

/// Кадр раскладывает и вложенные документы, статичные тоже: чтение внутри них раскладки не считает.
/// Правка внутри — тоже кадр.
#[test]
fn child_frames_are_laid_out() {
    for origin in ["https://a.test", "https://b.test"] {
        let (mut p, _) = page(&format!("<iframe src={origin}/child.html></iframe>"));
        let got = ["size", "color", "size", "text", "size"].map(|what| child(&mut p, what));
        assert_eq!(got, [(false, 0), (true, 0), (false, 0), (true, 1), (false, 0)], "{origin}");
    }
}

/// Невидимый кадр чужого происхождения Chrome не считает и по его правкам кадра не заказывает; того же
/// происхождения и нулевого размера — считает (Blink `LocalFrameView::CanThrottleRendering`,
/// `FrameView::UpdateViewportIntersection`). Раз он разложен и невидимым: видимость известна в конце кадра.
#[test]
fn hidden_cross_origin_frame_is_skipped() {
    let cases = [
        ("https://b.test", "", true),
        ("https://b.test", "position:absolute;top:9000px", false),
        ("https://b.test", "display:none", false),
        ("https://b.test", "position:absolute;top:9000px;width:0;height:0", true),
        ("https://a.test", "position:absolute;top:9000px", true),
        ("https://a.test", "display:none", true),
    ];
    let got = cases.map(|(origin, style, _)| {
        let (mut p, _) = page(&format!("<iframe src={origin}/child.html style='border:0;{style}'></iframe>"));
        let (first, edit) = (child(&mut p, "size"), child(&mut p, "text"));
        assert_eq!((first, edit.1), ((false, 0), u64::from(edit.0)), "{origin} {style}");
        (origin, style, edit.0)
    });
    assert_eq!(got, cases);
}

/// Пропускавшийся кадр догоняет правки, когда становится виден, и снова заказывает кадры сам.
#[test]
fn skipped_frame_catches_up_when_seen() {
    let (mut p, _) = page("<style>body{margin:0;height:20000px}iframe{position:absolute;left:0;top:9000px}</style><iframe src=https://b.test/child.html></iframe>");
    assert_eq!(child(&mut p, "text"), (false, 0));
    assert_eq!(frame(&mut p, "scrollTo(0,9000)"), (true, 1));
    assert_eq!([child(&mut p, "size"), child(&mut p, "color")], [(false, 0), (true, 0)]);
}
