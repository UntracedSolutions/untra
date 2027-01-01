//! Окно просмотра кадра (`innerWidth`/`innerHeight`, `visualViewport`, медиа-запросы документа
//! кадра) — блок содержимого элемента-владельца, а не окно вкладки, как в Chrome 157: замещаемый
//! элемент по умолчанию 300×150, атрибуты `width`/`height`, размеры из стиля (с вычетом рамки
//! `2px inset` таблицы агента при `border-box`), ни разу не показанный — 0×0, снятый — 0×0.
//! Размер пишет раскладка родителя: `display: none` у показанного кадра его не меняет, кадр другого
//! сайта видит новый после кадра отрисовки. Верхнее окно — из профиля.
#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};
use untra_profile::Profile;

fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

fn load(body: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(profile())),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><body>{body}");
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const SIZE: &str = "var size = w => [w.innerWidth, w.innerHeight, w.visualViewport.width, w.visualViewport.height].join();";

#[test]
fn frame_viewport_from_owner() {
    let p = profile();
    let top = format!("{},{},{},{}", p.screen.window.inner_width, p.screen.window.inner_height, p.screen.window.inner_width, p.screen.window.inner_height);
    let mut page = load(
        "<iframe id=a></iframe><iframe id=b width=500 height=200></iframe>\
         <iframe id=c style='width:400px;height:100px'></iframe>\
         <iframe id=d width=10 height=10 style='box-sizing:border-box;width:400px;height:100px'></iframe>\
         <iframe id=e style='display:none'></iframe><div style='display:none'><iframe id=f></iframe></div>\
         <iframe id=g width=' 120px' height=50%></iframe>",
    );
    ev(&mut page, SIZE);
    let got = ev(&mut page, "['a','b','c','d','e','f','g'].map(id => size(document.getElementById(id).contentWindow)).join(' ')");
    assert_eq!(got, "300,150,300,150 500,200,500,200 400,100,400,100 396,96,396,96 0,0,0,0 0,0,0,0 120,150,120,150");
    assert_eq!(ev(&mut page, "size(window)"), top);
}

#[test]
fn frame_viewport_follows_owner_and_detach() {
    let mut page = load("");
    ev(&mut page, SIZE);
    assert_eq!(
        ev(
            &mut page,
            "var f = document.createElement('iframe'); document.body.append(f); var w = f.contentWindow;
             var r = [size(w)];
             f.width = 640; f.height = 480; r.push(size(w));
             f.style.display = 'none'; r.push(size(w));
             f.style.display = ''; f.remove(); r.push(size(w));
             r.join(' ')"
        ),
        "300,150,300,150 640,480,640,480 640,480,640,480 0,0,0,0"
    );
}

#[test]
fn frame_media_queries_use_frame_viewport() {
    let mut page = load("<iframe width=380></iframe>");
    let got = ev(
        &mut page,
        "var css = '@media (max-width: 400px) { body { order: 1 } } @media (min-width: 401px) { body { order: 2 } }';
         var d = frames[0].document; d.head.innerHTML = '<style>' + css + '</style>';
         document.head.innerHTML = '<style>' + css + '</style>';
         [frames[0].getComputedStyle(d.body).order, getComputedStyle(document.body).order].join()",
    );
    assert_eq!(got, "1,2");
}

/// Отдаёт `FRAME` любому `/f`, на остальное — 404; пишет запрошенные пути.
struct Net(Arc<Mutex<Vec<String>>>);

impl ResourceLoader for Net {
    fn start(&self, request: Request, reply: Reply) {
        let frame = request.url.path() == "/f";
        self.0.lock().unwrap().push(request.url.path().to_owned());
        reply.send(Ok(Response {
            nav: None,
            status: if frame { 200 } else { 404 },
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: if frame { FRAME.into() } else { Vec::new() },
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

/// Документ кадра шлёт родителю размер при запуске, по сообщению и на `resize`.
const FRAME: &str = "<!DOCTYPE html><style>p { font-size: 10vw }</style><p>x</p>\
    <img sizes=100vw srcset='/s 400w, /m 800w, /l 1600w'><script>
    var say = k => parent.postMessage(k + innerWidth + 'x' + innerHeight, '*');
    say('run:'); onmessage = () => say('ask:'); onresize = () => say('resize:');
    visualViewport.onresize = () => say('visual:');
    matchMedia('(min-width: 350px)').onchange = e => say('media:');
    </script>";

fn with_frame(host: &str, style: &str) -> (Page, Arc<Mutex<Vec<String>>>) {
    with_frame_on(profile(), host, style)
}

fn with_frame_on(mut p: Profile, host: &str, style: &str) -> (Page, Arc<Mutex<Vec<String>>>) {
    p.screen.refresh_rate = Some(60.0);
    let paths = Arc::new(Mutex::new(Vec::new()));
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(p)),
        loader: Some(Arc::new(Net(paths.clone()))),
        ..LoadOptions::DEFAULT
    };
    let html = format!(
        "<!DOCTYPE html><style>iframe {{ border: 0; width: 300px; height: 100px }}</style><script>var log = []; onmessage = e => log.push(e.data)</script>\
         <iframe id=f style='{style}' src='https://{host}/f'></iframe>"
    );
    crate::testfonts::setup();
    let mut page = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut page);
    (page, paths)
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

/// Сценарий `src` и опрос кадра в той же задаче; журнал сообщений после кадров отрисовки.
fn step(p: &mut Page, src: &str) -> String {
    ev(p, &format!("log = []; {src}; f.contentWindow.postMessage('', '*'); 0"));
    idle(p);
    ev(p, "log.join(' ')")
}

/// Chrome 157: родитель в том же процессе раскладывается по чтению, другой сайт видит новый размер
/// после кадра отрисовки; порядок событий — `resize`, `resize` у `visualViewport`, `change`.
#[test]
fn frame_resize_same_and_cross_site() {
    for (host, first) in [("a.test", "ask:400x100"), ("b.other", "ask:300x100")] {
        let (mut p, _) = with_frame(host, "");
        assert_eq!(ev(&mut p, "log.join(' ')"), "run:300x100", "{host}: новый кадр без resize");
        assert_eq!(step(&mut p, "f.style.width = '400px'"), format!("{first} resize:400x100 visual:400x100 media:400x100"), "{host}");
    }
}

/// Скрытый показанный кадр размер хранит; показ с тем же размером событий не даёт, с другим — даёт.
#[test]
fn frame_hide_and_show() {
    for host in ["a.test", "b.other"] {
        let (mut p, _) = with_frame(host, "");
        assert_eq!(step(&mut p, "f.style.display = 'none'"), "ask:300x100", "{host}");
        assert_eq!(step(&mut p, "f.style.display = ''"), "ask:300x100", "{host}");
        step(&mut p, "f.style.display = 'none'");
        let shown = step(&mut p, "f.style.cssText = 'width: 320px'");
        assert!(shown.ends_with("resize:320x100 visual:320x100"), "{host}: {shown}");
    }
}

/// Документ, фиксируемый в скрытом кадре: тот же сайт — 0×0, другой сайт — прежний размер вида.
#[test]
fn commit_in_hidden_frame() {
    for (host, want) in [("a.test", "run:0x0"), ("b.other", "run:300x100")] {
        let (mut p, _) = with_frame(host, "");
        ev(&mut p, &format!("log = []; f.style.display = 'none'; f.offsetWidth; f.src = 'https://{host}/f?2'; 0"));
        idle(&mut p);
        assert_eq!(ev(&mut p, "log.join(' ')"), want, "{host}");
    }
    let (mut p, _) = with_frame("a.test", "display: none");
    assert_eq!(ev(&mut p, "log.join(' ')"), "run:0x0", "ни разу не показанный");
}

/// Смена размера вида выбирает источник `srcset` заново, тот же источник заново не грузится. Плотность
/// 2 задана явно: ширины 300, 390 и 700 при ней — источники `/m`, `/m` и `/l`.
#[test]
fn frame_resize_reselects_images() {
    let mut hidpi = profile();
    hidpi.screen.device_pixel_ratio = 2.0;
    let (mut p, paths) = with_frame_on(hidpi, "b.other", "");
    let images = || paths.lock().unwrap().iter().filter(|p| p.len() == 2 && *p != "/f").cloned().collect::<Vec<_>>().join(" ");
    let before = images();
    assert_eq!(before, "/s /m", "до первой раскладки родителя и после");
    step(&mut p, "f.style.width = '390px'");
    assert_eq!(images(), before);
    step(&mut p, "f.style.width = '700px'");
    assert_eq!(images(), format!("{before} /l"));
}

/// Вычисленный стиль кадра без `@media` от размера окна берёт готовый размер вида, а значение,
/// которому нужна раскладка, — новый. Кадр выше содержимого: полоса прокрутки ширину не меняет.
#[test]
fn computed_style_viewport_units() {
    let (mut p, _) = with_frame("a.test", "height: 400px");
    let got = ev(
        &mut p,
        "var d = f.contentDocument, q = d.querySelector('p'), s = f.contentWindow.getComputedStyle(q);
         f.style.width = '416px'; var r = [s.fontSize, s.width, s.fontSize]; r.join()",
    );
    assert_eq!(got, "30px,400px,41.6px");
}

/// Реестр суффиксов на две метки: `x.a.test` и `a.test` — один сайт.
struct TwoLabels;

impl untra_page::CookieStore for TwoLabels {
    fn cookies_for_document(&self, _: &Url) -> String {
        String::new()
    }
    fn set_from_document(&self, _: &Url, _: &str) {}
    fn registrable_domain(&self, host: &str) -> Option<String> {
        let l: Vec<&str> = host.split('.').collect();
        (l.len() >= 2).then(|| l[l.len() - 2..].join("."))
    }
}

/// Главная `https://a.test/` с телом `html`; `routes` — путь и документ на любом хосте.
fn site(html: &str, routes: &[(&str, &str)], frames: bool) -> Page {
    struct Routes(Vec<(String, String)>);
    impl ResourceLoader for Routes {
        fn start(&self, request: Request, reply: Reply) {
            let body = self.0.iter().find(|(p, _)| p == request.url.path()).map(|(_, b)| b.clone());
            let kind = if request.url.path().ends_with(".css") { "text/css" } else { "text/html" };
            reply.send(Ok(Response {
                nav: None,
                status: if body.is_some() { 200 } else { 404 },
                status_text: String::new(),
                headers: vec![("content-type".into(), kind.into())],
                body: body.unwrap_or_default().into_bytes(),
                url: request.url,
                redirects: vec![],
                tainting: Default::default(),
            }));
        }
    }
    let mut p = profile();
    p.screen.refresh_rate = frames.then_some(60.0);
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(p)),
        loader: Some(Arc::new(Routes(routes.iter().map(|(p, b)| ((*p).into(), (*b).into())).collect()))),
        cookies: Some(Arc::new(TwoLabels)),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut page = Page::load_with(format!("<!DOCTYPE html>{html}").as_bytes(), opts).expect("загрузка");
    idle(&mut page);
    page
}

/// Когда чтение стиля кадра раскладывает родителя (Blink `ParentLayoutUpgrade`): окно кадра 400→200,
/// `font-size: 10vw` сразу после правки. Снято в Chrome 157; `calc()` в начальном значении — по
/// `PropertyRegistration::GetViewportUnitFlags`.
#[test]
fn style_read_lays_out_parent() {
    let prop = |syntax: &str, initial: &str| {
        format!("@property --x {{ syntax: '{syntax}'; inherits: false; initial-value: {initial} }}")
    };
    let media = |q: &str| format!("@media ({q}) {{ i {{ order: 1 }} }}");
    let plain = "#w { width: 400px }";
    let inside = "#w { width: 400px; container-type: inline-size }";
    for (top, frame, want) in [
        (plain, String::new(), "40px"),
        (inside, String::new(), "20px"),
        ("#w { width: 400px } #o { container-type: inline-size }", String::new(), "40px"),
        (plain, prop("<length>", "10vw"), "20px"),
        (plain, prop("<length>", "calc(1px + 10dvh)"), "20px"),
        (plain, prop("<length>", "10px"), "40px"),
        (plain, prop("*", "10vw"), "40px"),
        (plain, prop("<length>", "1px") + "p { --x: 10vw }", "40px"),
        (plain, media("-webkit-device-pixel-ratio: 1"), "20px"),
        (plain, media("-webkit-min-device-pixel-ratio: 1"), "20px"),
        (plain, media("-webkit-max-device-pixel-ratio: 1"), "20px"),
        (plain, media("resolution: 1dppx"), "20px"),
        (plain, media("resolution > 1dppx"), "20px"),
        (plain, media("min-resolution: 1dppx"), "40px"),
        (plain, media("max-resolution: 1dppx"), "40px"),
        (plain, media("orientation: landscape"), "20px"),
        (plain, media("min-aspect-ratio: 1/1"), "20px"),
        (plain, media("device-width: 1px"), "40px"),
        (plain, media("color"), "40px"),
    ] {
        let html = format!(
            "<style>iframe {{ border: 0; width: 100%; height: 100px }} {top} @container (min-width: 1px) {{ b {{ order: 1 }} }}</style>\
             <div id=o><b>x</b></div><div id=w><b>x</b><iframe id=f src=/f></iframe></div>"
        );
        let body = format!("<!DOCTYPE html><style>p {{ font-size: 10vw }} {frame}</style><p>x</p>");
        let mut p = site(&html, &[("/f", &body)], true);
        let got = ev(
            &mut p,
            "var s = f.contentWindow.getComputedStyle(f.contentDocument.querySelector('p')); var r = [s.fontSize];
             w.style.width = '200px'; r.push(s.fontSize); r.join()",
        );
        assert_eq!(got, format!("40px,{want}"), "{top} | {frame}");
        idle(&mut p);
        assert_eq!(ev(&mut p, "s.fontSize"), "20px", "после кадра отрисовки: {top} | {frame}");
    }
}

/// Смена набора таблиц кадра меняет и ответ «таблицы зависят от размера окна»: чтение до смены
/// ответ запоминает, после неё родитель раскладывается (`20px`) или перестаёт (`40px`).
#[test]
fn style_read_follows_sheet_set() {
    const DEP: &str = "@media (max-width: 1000px) { i { order: 1 } }";
    let style = |css: &str| format!("<style id=t>{css}</style>");
    let add = |css: &str| format!("var n = d.createElement('style'); n.textContent = '{css}'; d.head.append(n)");
    let sheet = "var c = new v.CSSStyleSheet(); d.adoptedStyleSheets = [c];";
    let host = "var h = d.body.appendChild(d.createElement('div')).attachShadow({ mode: 'open' });";
    let link = "<link id=t rel=stylesheet href=/plain.css>".to_owned();
    let dep_link = "<link id=t rel=stylesheet href=/dep.css>".to_owned();
    let (on, off) = ("20px", "40px");
    for (head, change, want) in [
        // Набор таблиц.
        (String::new(), add(DEP), on),
        (style(DEP), "t.remove()".into(), off),
        (style("i { order: 1 }"), format!("t.textContent = '{DEP}'"), on),
        (String::new(), "d.head.insertAdjacentHTML('beforeend', '<link rel=stylesheet href=/dep.css>')".into(), on),
        (link.clone(), "t.href = '/dep.css'".into(), on),
        (String::new(), format!("{host} h.innerHTML = '<style>{DEP}</style>'"), on),
        // `media` элемента.
        (style("i { order: 1 }"), "t.media = '(max-width: 1000px)'".into(), on),
        (link.clone(), "t.media = '(max-width: 1000px)'".into(), on),
        ("<style id=t media='(max-width: 1000px)'>i { order: 1 }</style>".into(), "t.removeAttribute('media')".into(), off),
        // `disabled`.
        (style(DEP), "t.sheet.disabled = true".into(), off),
        (style(DEP), "t.disabled = true; s.fontSize; t.disabled = false".into(), on),
        (dep_link.clone(), "t.disabled = true".into(), off),
        (dep_link, "t.disabled = true; s.fontSize; t.disabled = false".into(), on),
        // `@import`: сам `media` правила и таблица, пришедшая после чтения.
        (String::new(), add("@import url(/plain.css) (max-width: 1000px);"), on),
        (String::new(), add("@import url(/dep.css);"), on),
        (String::new(), add("@import url(/nested.css);"), on),
        // CSSOM.
        (style("i { order: 1 }"), format!("t.sheet.insertRule('{DEP}', 0)"), on),
        (style(DEP), "t.sheet.deleteRule(0)".into(), off),
        // `adoptedStyleSheets`.
        (String::new(), format!("{sheet} c.replaceSync('{DEP}')"), on),
        (String::new(), format!("{sheet} s.fontSize; c.insertRule('{DEP}')"), on),
        (String::new(), format!("{sheet} c.replaceSync('{DEP}'); s.fontSize; d.adoptedStyleSheets = []"), off),
        (String::new(), format!("{sheet} c.replaceSync('{DEP}'); s.fontSize; c.disabled = true"), off),
        (String::new(), format!("{host} var c = new v.CSSStyleSheet(); c.replaceSync('{DEP}'); h.adoptedStyleSheets.push(c)"), on),
    ] {
        let body = format!("<!DOCTYPE html><style>p {{ font-size: 10vw }}</style>{head}<p>x</p>");
        let routes = [
            ("/f", body.as_str()),
            ("/plain.css", "i { order: 1 }"),
            ("/dep.css", DEP),
            ("/nested.css", "@import url(/dep.css);"),
        ];
        let mut p = site("<style>iframe { border: 0; width: 400px }</style><iframe id=f src=/f></iframe>", &routes, true);
        let first = ev(
            &mut p,
            &format!(
                "var v = f.contentWindow, d = f.contentDocument, t = d.getElementById('t'), s = v.getComputedStyle(d.querySelector('p')), r = [s.fontSize];
                 {change}; r.push(s.fontSize); r.join()"
            ),
        );
        assert_eq!(first, "40px,40px", "{head} | {change}");
        idle(&mut p);
        assert_eq!(ev(&mut p, "s.fontSize; f.style.width = '200px'; s.fontSize"), want, "{head} | {change}");
    }
}

/// То же для регистрации сценарием (`registered_viewport_unit_flags_`).
#[test]
fn style_read_lays_out_parent_for_registered_property() {
    for (initial, want) in [("10vw", "40px,20px"), ("10px", "40px,40px")] {
        let mut p = site(
            "<style>iframe { border: 0; width: 400px }</style><iframe id=f src=/f></iframe>",
            &[("/f", "<!DOCTYPE html><style>p { font-size: 10vw }</style><p>x</p>")],
            true,
        );
        let got = ev(
            &mut p,
            &format!(
                "f.contentWindow.CSS.registerProperty({{ name: '--x', syntax: '<length>', inherits: false, initialValue: '{initial}' }});
                 var s = f.contentWindow.getComputedStyle(f.contentDocument.querySelector('p')); var r = [s.fontSize];
                 f.style.width = '200px'; r.push(s.fontSize); r.join()"
            ),
        );
        assert_eq!(got, want, "{initial}");
    }
}

/// Какие кадры делят процесс с родителем: такой по чтению раскладывает родителя (400), остальные до
/// кадра отрисовки видят прежний размер (300). Снято в Chrome 157 пробой без гонки: кадр сам пишет
/// `innerWidth`, пока родитель занят. Строки — верх без песочницы, документ `data:` в нём, документ с
/// `sandbox="allow-scripts"`; столбцы — `sandbox` кадра: нет, `allow-scripts`, с `allow-same-origin`.
#[test]
fn frame_process_by_site_and_sandbox() {
    const KID: &str = "<!DOCTYPE html><script>onmessage = () => parent.postMessage('w' + innerWidth, '*')</script>";
    // Сценарий документа с кадром: по сообщению `go` меняет ширину и сразу спрашивает кадр.
    const HOLDER: &str = "<!DOCTYPE html><body><script>
        var KID = K, f, up = m => parent.postMessage(m, '*');
        onmessage = e => {
            if (e.data[0] === 'w') return up(e.data);
            var [kind, sandbox] = e.data.split('|');
            if (f) f.remove();
            f = document.createElement('iframe'); f.style = 'border: 0; width: 300px';
            if (sandbox !== '-') f.setAttribute('sandbox', sandbox);
            if (kind === 'srcdoc') f.srcdoc = KID;
            else if (kind === 'data') f.src = 'data:text/html,' + encodeURIComponent(KID);
            else if (kind === 'blob') f.src = URL.createObjectURL(new Blob([KID], { type: 'text/html' }));
            else f.src = kind;
            f.onload = () => requestAnimationFrame(() => setTimeout(() => {
                f.style.width = '400px'; f.contentWindow.postMessage('', '*') }));
            document.body.append(f);
        };
        </script>";
    let holder = HOLDER.replace("K,", &format!("{:?}.replace('<\\\\/', '</'),", KID.replace("</", "<\\/")));
    let html = "<style>iframe { border: 0; width: 600px; height: 300px }</style><script>var log = []; onmessage = e => log.push(e.data)</script>";
    let kinds = ["srcdoc", "data", "blob", "https://a.test/k", "https://x.a.test/k", "https://b.other/k"];
    let (shared, own) = ("w400", "w300");
    let same_site = [shared, own, shared];
    let foreign = [own; 3];
    for (outer, want) in [
        ("f.src = '/h'", [same_site, same_site, same_site, same_site, same_site, foreign]),
        ("f.src = 'data:text/html,' + encodeURIComponent(H)", [same_site, same_site, foreign, same_site, same_site, foreign]),
        ("f.sandbox = 'allow-scripts'; f.src = '/h'", [[shared; 3], [shared; 3], foreign, [shared; 3], foreign, foreign]),
    ] {
        let mut p = site(html, &[("/h", &holder), ("/k", KID)], true);
        ev(&mut p, &format!("var H, f = document.createElement('iframe'); fetch('/h').then(r => r.text()).then(t => {{ H = t; {outer}; document.body.append(f) }}); 0"));
        idle(&mut p);
        for (kind, want) in kinds.iter().zip(want) {
            for (sandbox, want) in ["-", "allow-scripts", "allow-scripts allow-same-origin"].iter().zip(want) {
                ev(&mut p, &format!("log = []; f.contentWindow.postMessage('{kind}|{sandbox}', '*'); 0"));
                idle(&mut p);
                assert_eq!(ev(&mut p, "log.join()"), want, "{outer} | {kind} | {sandbox}");
            }
        }
    }
}

/// Условия владельца (контейнер, процесс) дают один ответ, собраны ли уже стили родителя после правки
/// (`settled`) или нет: по чтению своего стиля родителя раскладывает только кадр того же процесса
/// внутри контейнера размера. Без кадров отрисовки процесс решает только эта проверка: сам размер вида
/// обновляет любое активное чтение.
#[test]
fn style_read_owner_conditions() {
    const KID: &str = "<!DOCTYPE html><style>p { font-size: 10vw }</style><p>x</p><script>
        onmessage = () => parent.postMessage(getComputedStyle(document.querySelector('p')).fontSize, '*')</script>";
    let rule = "@container (min-width: 1px) { b { order: 1 } }";
    let inside = format!("#o {{ container-type: inline-size }} {rule}");
    for (css, host, want) in [
        ("", "https://a.test/k", "30px"),
        (rule, "https://a.test/k", "30px"),
        (inside.as_str(), "https://a.test/k", "40px"),
        ("", "https://b.other/k", "30px"),
        (rule, "https://b.other/k", "30px"),
        (inside.as_str(), "https://b.other/k", "30px"),
    ] {
        for (settled, frames) in [("", true), ("getComputedStyle(q).order;", true), ("", false), ("getComputedStyle(q).order;", false)] {
            let html = format!(
                "<style>iframe {{ border: 0; width: 300px }} {css}</style><b id=q>x</b><div id=o><iframe id=f src={host}></iframe></div>
                 <script>var log = []; onmessage = e => log.push(e.data)</script>"
            );
            let mut p = site(&html, &[("/k", KID)], frames);
            ev(&mut p, &format!("f.style.width = '400px'; {settled} f.contentWindow.postMessage('', '*'); 0"));
            idle(&mut p);
            assert_eq!(ev(&mut p, "log.join()"), want, "{css} | {host} | {settled} | {frames}");
        }
    }
}

/// Без кадров отрисовки размер вида кадра в обработчике `loadingdone` обновляет активное чтение:
/// готовым он остаётся только на время раскладки перед событием.
#[test]
fn frame_viewport_read_in_font_event() {
    let mut p = site(
        "<style>iframe { border: 0; width: 300px }</style><iframe id=f src=/f></iframe>",
        &[("/f", "<!DOCTYPE html><p>x</p>")],
        false,
    );
    ev(
        &mut p,
        "var got = []; document.fonts.onloadingdone = () => {
             var w = f.contentWindow; got.push(w.innerWidth); f.style.width = '400px'; got.push(w.innerWidth) };
         var face = new FontFace('x', 'url(/none)'); document.fonts.add(face); face.load().catch(() => 0); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "got.join()"), "300,400");
}
