#![forbid(unsafe_code)]
//! Загрузка по ссылке с атрибутом `download`. Ожидания — по исходникам Chrome 157 (сверены со съёмкой):
//! `html_anchor_element.cc` (`HandleClick`), `anchor_element_utils.cc` (`HandleDownloadAttribute`),
//! `local_frame.cc` (`DownloadURL`, `ShouldThrottleDownload`), `security_origin.cc` (`CanReadContent`).

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{
    DownloadBody, DownloadSource, FrameId, LoadOptions, MOD_CTRL, MOD_SHIFT, MouseAction, MouseButton, MouseInput, Page, Reply, Request,
    RequestedDownload, ResourceLoader, Response, RunLimits, Tainting, Url, data_url,
};

const TOP: &str = "https://a.test/dir/top.html";

/// Ссылка во весь угол окна: щелчок мышью в (20, 20) попадает в неё.
const STYLE: &str = "<style>body{margin:0}#a{position:fixed;left:0;top:0;width:60px;height:60px;display:block}</style>";

#[derive(Default)]
struct Server {
    routes: Vec<(&'static str, String)>,
    /// Ответы-загрузки (`application/octet-stream`) с кодом; прочие адреса — HTML, 200.
    files: Vec<(&'static str, u16)>,
    seen: Mutex<Vec<String>>,
    /// `Request::downloads_sandboxed` запросов к [`FILE`] по порядку.
    banned: Mutex<Vec<bool>>,
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push(request.url.to_string());
        if request.url.as_str() == FILE {
            self.banned.lock().unwrap().push(request.downloads_sandboxed);
        }
        let body = self.routes.iter().find(|r| r.0 == request.url.as_str()).map_or("", |r| &r.1);
        let file = self.files.iter().find(|f| f.0 == request.url.as_str());
        reply.send(Ok(Response {
            nav: None,
            status: file.map_or(200, |f| f.1),
            headers: vec![("content-type".into(), if file.is_some() { "application/octet-stream" } else { "text/html; charset=utf-8" }.into())],
            body: body.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
        }));
    }
}

fn load_routes(html: &str, routes: &[(&'static str, String)]) -> (Page, Arc<Server>) {
    load_files(html, routes, &[])
}

fn load_files(html: &str, routes: &[(&'static str, String)], files: &[(&'static str, u16)]) -> (Page, Arc<Server>) {
    let mut routes = routes.to_vec();
    routes.push((TOP, format!("<!DOCTYPE html>{STYLE}<body>{html}")));
    let server = Arc::new(Server { routes, files: files.to_vec(), ..Default::default() });
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        loader: Some(server.clone()),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_url(Url::parse(TOP).unwrap(), opts).expect("загрузка");
    idle(&mut p);
    (p, server)
}

fn load(html: &str) -> Page {
    load_routes(html, &[]).0
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn click(p: &mut Page, modifiers: u16) {
    for (action, buttons) in [(MouseAction::Down, 1), (MouseAction::Up, 0)] {
        let input = MouseInput { action, x: 20.0, y: 20.0, button: MouseButton::Left, buttons, click_count: 1, modifiers, force: None };
        p.dispatch_mouse(&input);
    }
    idle(p);
}

fn one(p: &mut Page) -> RequestedDownload {
    let mut all = p.take_requested_downloads();
    assert_eq!(all.len(), 1, "{all:?}");
    all.remove(0)
}

fn text(mut b: DownloadBody) -> (String, u64, String) {
    let (kind, size, mut out) = (b.content_type().to_owned(), b.size().expect("размер"), Vec::new());
    while !b.fill(&mut out, 3).expect("чтение") {}
    (kind, size, String::from_utf8(out).expect("текст"))
}

/// Ссылка на `blob:`, как её делает страница, скачивающая собранный ею файл.
const BLOB: &str = "const a = document.createElement('a'); a.download = 'report.txt';
    a.href = URL.createObjectURL(new Blob(['hello ', 'blob'], { type: 'text/plain' }));";

#[test]
fn blob() {
    let mut p = load("");
    ev(&mut p, &format!("{BLOB} a.click(); 0"));
    let d = one(&mut p);
    assert_eq!((d.url.scheme(), d.suggested_name.as_deref(), d.frame), ("blob", Some("report.txt"), FrameId::MAIN));
    assert_eq!((d.initiator_url.as_str(), d.user_activation), (TOP, false));
    let DownloadSource::Blob(Some(b)) = d.source else { panic!("{:?}", d.source) };
    assert_eq!(text(b), ("text/plain".into(), 10, "hello blob".into()));
    assert!(p.take_requested_downloads().is_empty());
}

/// Адрес, отозванный после щелчка, тела не отнимает; отозванный до щелчка — загрузка без тела.
#[test]
fn revoked_blob() {
    let mut p = load("");
    ev(&mut p, &format!("{BLOB} a.click(); URL.revokeObjectURL(a.href); a.click(); 0"));
    let [first, second] = <[_; 2]>::try_from(p.take_requested_downloads()).expect("две загрузки");
    let DownloadSource::Blob(Some(b)) = first.source else { panic!("{:?}", first.source) };
    assert_eq!(text(b).2, "hello blob");
    assert!(matches!(second.source, DownloadSource::Blob(None)), "{:?}", second.source);
}

#[test]
fn data() {
    let mut p = load("<a id=a href='data:text/csv,x%2Cy' download>x</a>");
    ev(&mut p, "a.click()");
    let d = one(&mut p);
    assert!(matches!(d.source, DownloadSource::Data));
    assert_eq!((d.suggested_name, d.referrer), (None, None));
    assert_eq!(data_url(&d.url), Some(("text/csv".into(), b"x,y".to_vec())));
}

/// Свой источник: запрос хозяину, сама страница сеть не трогает и никуда не уходит; активация
/// пользователя видна и не израсходована.
#[test]
fn network() {
    let (mut p, server) = load_routes("<a id=a href=file.bin download='имя.bin'>x</a>", &[]);
    // Документ и иконка вкладки запрошены загрузкой страницы, до щелчка.
    let loaded = server.seen.lock().unwrap().clone();
    assert_eq!(loaded, [TOP, "https://a.test/favicon.ico"]);
    let before = p.activity();
    click(&mut p, 0);
    assert!(p.activity() > before);
    assert!(!p.has_requested_navigation());
    let d = one(&mut p);
    assert!(matches!(d.source, DownloadSource::Network));
    assert_eq!((d.url.as_str(), d.suggested_name.as_deref()), ("https://a.test/dir/file.bin", Some("имя.bin")));
    assert_eq!((d.referrer.as_deref(), d.user_activation), (Some(TOP), true));
    assert_eq!(ev(&mut p, "navigator.userActivation.isActive"), "true");
    assert_eq!(*server.seen.lock().unwrap(), loaded);
}

/// Чужой источник: атрибут не действует — обычный переход.
#[test]
fn cross_origin_is_navigation() {
    let mut p = load("<a id=a href=https://b.test/file.bin download>x</a>");
    ev(&mut p, "a.click()");
    assert!(p.take_requested_downloads().is_empty());
    assert_eq!(p.take_requested_navigation().expect("переход").url.as_str(), "https://b.test/file.bin");
}

/// `target` и модификаторы загрузку не меняют; у `area` атрибут действует так же.
#[test]
fn target_modifiers_and_area() {
    let mut p = load("<a id=a href=file.bin download target=_blank>x</a><map><area id=r href=area.bin download></map>");
    for m in [0, MOD_CTRL, MOD_SHIFT] {
        click(&mut p, m);
        assert_eq!(one(&mut p).url.path(), "/dir/file.bin");
    }
    ev(&mut p, "r.click()");
    assert_eq!(one(&mut p).url.path(), "/dir/area.bin");
    assert!(!p.has_requested_navigation());
}

#[test]
fn referrer_policy() {
    let link = |id: &str, attrs: &str| format!("<a id={id} href=file.bin download {attrs}>x</a>");
    let html = [link("a", "rel=noreferrer"), link("b", "referrerpolicy=origin"), link("c", "")].concat();
    let mut p = load(&format!("<meta name=referrer content=no-referrer>{html}"));
    ev(&mut p, "a.click(); b.click(); c.click()");
    let got: Vec<_> = p.take_requested_downloads().into_iter().map(|d| d.referrer).collect();
    assert_eq!(got, [None, Some("https://a.test/".to_string()), None]);
}

/// `navigate` перед загрузкой: `downloadRequest` — значение атрибута, у обычного перехода — `null`;
/// отмена и перехват загрузку снимают.
#[test]
fn navigate_event() {
    let mut p = load("<a id=a href=file.bin download=n.bin>x</a><a id=e href=file.bin download>x</a><a id=o href=other>x</a>");
    ev(
        &mut p,
        "globalThis.log = []; navigation.onnavigate = e => {
            log.push([e.downloadRequest === null ? 'null' : `'${e.downloadRequest}'`, e.navigationType, e.userInitiated, e.sourceElement.id,
              e.canIntercept, new URL(e.destination.url).pathname].join());
            if (globalThis.act) act(e); }; 0",
    );
    click(&mut p, 0);
    ev(&mut p, "e.click()");
    assert_eq!(p.take_requested_downloads().len(), 2);
    ev(&mut p, "act = e => e.preventDefault(); a.click(); o.click()");
    ev(&mut p, "act = e => e.intercept(); a.click()");
    idle(&mut p);
    assert!(p.take_requested_downloads().is_empty());
    assert_eq!(
        ev(&mut p, "log.join('|')"),
        "'n.bin',push,true,a,true,/dir/file.bin|'',push,false,e,true,/dir/file.bin|'n.bin',push,false,a,true,/dir/file.bin|\
         null,push,false,o,true,/dir/other|'n.bin',push,false,a,true,/dir/file.bin"
    );
}

/// `kMaxDownloadAttrLength`: длиннее — ошибка консоли, ни `navigate`, ни загрузки.
#[test]
fn name_too_long() {
    let mut p = load("<a id=a href=file.bin>x</a>");
    ev(&mut p, "globalThis.n = 0; navigation.onnavigate = () => { n++ }; a.download = 'я'.repeat(1000001); a.click()");
    assert!(p.take_requested_downloads().is_empty());
    assert_eq!(ev(&mut p, "n"), "0");
    let log: Vec<_> = p.console_log().into_iter().map(|m| (m.source, m.level, m.text)).collect();
    let want = "Download attribute for anchor element is too long. Max: 1000000, given: 1000001";
    assert_eq!(log, [(Some("rendering"), "error", want.to_string())]);
    ev(&mut p, "a.download = 'я'.repeat(1000000); a.click()");
    assert_eq!(one(&mut p).suggested_name.map(|n| n.chars().count()), Some(1_000_000));
}

const SANDBOXED: &str = "Download is disallowed. The frame initiating or instantiating the download is sandboxed, but the flag \
    ‘allow-downloads’ is not set. See https://www.chromestatus.com/feature/5706745674465280 for more details.";

/// Предупреждение — после остатка сценария, микрозадач и `setTimeout(0)`, но раньше таймера 200 мс (снято в Chrome 157
/// у щелчка при загрузке и после неё).
#[test]
fn sandbox_warning_comes_after_the_script() {
    let body = "<a id=a href=file.bin download>x</a><script>Promise.resolve().then(() => console.log('micro')); a.click(); \
        console.log('sync'); setTimeout(() => console.log('t0'), 0); setTimeout(() => console.log('t200'), 200)</script>";
    let html = "<iframe src=one.html sandbox='allow-scripts allow-same-origin'></iframe>";
    let (p, _) = load_routes(html, &[("https://a.test/dir/one.html", body.to_string())]);
    let log: Vec<_> = p.console_log().into_iter().map(|m| m.text).collect();
    assert_eq!(log, ["sync", "micro", "t0", SANDBOXED, "t200"]);
}

/// Песочница без `allow-downloads`: ни `navigate`, ни загрузки, ни запроса; предупреждение — одно на страницу,
/// сколько бы ни было щелчков и кадров; у следующей страницы той же вкладки (переход, перезагрузка) — снова одно.
/// Снято в Chrome 157. Новый документ того же кадра счёта не сбрасывает: снято на `location.reload()` кадра; он ещё не
/// поддержан, здесь документ меняет переход — счётчик `kDownloadInSandbox` у Chrome общий на страницу.
#[test]
fn sandbox_warns_once_per_page() {
    let body = "<a id=a href=file.bin download>x</a><script>navigation.onnavigate = () => { parent.n++ }; a.click(); a.click()</script>";
    let routes = [("https://a.test/dir/one.html", body.to_string()), ("https://a.test/dir/two.html", body.to_string())];
    let frame = |url: &str| format!("<iframe src={url} sandbox='allow-scripts allow-same-origin'></iframe>");
    let html = format!("<script>globalThis.n = 0</script>{}{}", frame("one.html"), frame("two.html"));
    for round in 0..2 {
        let (mut p, server) = load_routes(&html, &routes);
        ev(&mut p, "for (const f of document.querySelectorAll('iframe')) f.contentDocument.links[0].click()");
        idle(&mut p);
        let log = |p: &Page| p.console_log().into_iter().map(|m| (m.source, m.level, m.text)).collect::<Vec<_>>();
        assert_eq!(log(&p), [(Some("other"), "warning", SANDBOXED.to_string())], "страница {round}");
        assert!(p.take_requested_downloads().is_empty());
        assert_eq!(ev(&mut p, "n"), "0");
        ev(&mut p, "globalThis.old = frames[0].document; frames[0].location.href = 'two.html'; 0");
        idle(&mut p);
        assert_eq!(ev(&mut p, "old !== frames[0].document && frames[0].document.links.length"), "1");
        let loads = server.seen.lock().unwrap().iter().filter(|u| u.ends_with("/two.html")).count();
        assert_eq!(loads, 2, "страница {round}: сценарий кадра исполнен заново");
        assert_eq!(log(&p).len(), 1, "страница {round}: новый документ кадра");
        assert!(server.seen.lock().unwrap().iter().all(|u| !u.ends_with("/file.bin")));
    }
}

/// Файл другого источника: щелчок по ссылке с `download` на него — обычный переход.
const FILE: &str = "https://b.test/file.bin";

fn messages(p: &Page) -> Vec<String> {
    p.console_log().into_iter().map(|m| m.text).collect()
}

fn asked(server: &Server) -> usize {
    server.seen.lock().unwrap().iter().filter(|u| *u == FILE).count()
}

/// Обычный переход кадра песочницы без `allow-downloads` к ответу-загрузке: запрос уходит, загрузки нет, документ
/// прежний, после ответа — предупреждение. Снято в Chrome 157.
#[test]
fn sandboxed_navigation_is_not_a_download() {
    let body = format!("<a id=a href={FILE} download>x</a><script>a.click(); console.log('after')</script>");
    let html = "<iframe src=one.html sandbox='allow-scripts allow-same-origin'></iframe>";
    let (mut p, server) = load_files(html, &[("https://a.test/dir/one.html", body)], &[(FILE, 200)]);
    assert_eq!(asked(&server), 1);
    let log: Vec<_> = p.console_log().into_iter().map(|m| (m.source, m.level, m.text)).collect();
    assert_eq!(log.len(), 2, "{log:?}");
    assert_eq!(log[0].2, "after");
    assert_eq!(log[1], (Some("other"), "warning", SANDBOXED.to_string()));
    assert!(p.take_requested_downloads().is_empty());
    assert_eq!(ev(&mut p, "frames[0].document.links.length"), "1");
}

/// Чьи флаги запрещают: атрибута владельца на начало навигации и документа-инициатора. По исходнику
/// (`RenderFrameImpl::OpenURL`, `FrameLoader::PendingEffectiveSandboxFlags`), в Chrome не снято.
#[test]
fn sandboxed_navigation_flags() {
    let go = format!("<script>function go() {{ setTimeout(() => {{ location.href = '{FILE}' }}) }}</script>");
    let routes = [("https://a.test/dir/one.html", go)];
    let count = |html: &str| {
        let (p, server) = load_files(html, &[], &[(FILE, 200)]);
        assert_eq!(asked(&server), 1, "{html}");
        let warnings = messages(&p).iter().filter(|m| *m == SANDBOXED).count();
        // Сетевому слою уходит тот же запрет.
        assert_eq!(*server.banned.lock().unwrap(), [warnings == 1], "{html}");
        warnings
    };
    assert_eq!(count(&format!("<iframe src={FILE}></iframe>")), 0);
    assert_eq!(count(&format!("<iframe src={FILE} sandbox='allow-downloads'></iframe>")), 0);
    assert_eq!(count(&format!("<iframe src={FILE} sandbox></iframe>")), 1);
    let own = format!("<iframe sandbox='allow-scripts' srcdoc=\"<script>location.href = '{FILE}'</script>\"></iframe>");
    assert_eq!(count(&own), 1);

    // Атрибут снят после загрузки документа: переход от родителя разрешён, от самого документа — нет.
    let html = "<iframe src=one.html sandbox='allow-scripts allow-same-origin'></iframe>";
    let (mut p, server) = load_files(html, &routes, &[(FILE, 200)]);
    ev(&mut p, &format!("const f = document.querySelector('iframe'); f.removeAttribute('sandbox'); f.contentWindow.location.href = '{FILE}'; 0"));
    idle(&mut p);
    assert_eq!((asked(&server), messages(&p)), (1, vec![]));
    ev(&mut p, "frames[0].go()");
    idle(&mut p);
    assert_eq!((asked(&server), messages(&p)), (2, vec![SANDBOXED.to_string()]));
    assert_eq!(*server.banned.lock().unwrap(), [false, true]);
}

/// Счёт предупреждений у перехода и щелчка один; неуспешный ответ-загрузка тоже предупреждает. По исходнику
/// (`RecordDownloadUseCountersPrePolicyCheck` — тот же `kDownloadInSandbox`, до проверки кода), в Chrome не снято.
#[test]
fn sandboxed_navigation_shares_the_warning() {
    let body = format!("<a id=a href=own.bin download>x</a><a id=b href={FILE} download>y</a>");
    let routes = [("https://a.test/dir/one.html", body)];
    let html = "<iframe src=one.html sandbox='allow-scripts allow-same-origin'></iframe>";
    for (first, second) in [("a", "b"), ("b", "a")] {
        let (mut p, server) = load_files(html, &routes, &[(FILE, 200)]);
        for id in [first, second] {
            ev(&mut p, &format!("frames[0].document.getElementById('{id}').click()"));
            idle(&mut p);
            assert_eq!(messages(&p), [SANDBOXED], "{first}, {second}: {id}");
        }
        assert_eq!(asked(&server), 1);
    }
    let (p, _) = load_files(&format!("<iframe src={FILE} sandbox></iframe>"), &[], &[(FILE, 404)]);
    assert_eq!(messages(&p).iter().filter(|m| *m == SANDBOXED).count(), 1);
}

/// Кадры: песочница без `allow-downloads` запрещает; кадр и URL документа — свои; у
/// непрозрачного источника свой `blob:` читаем, `http(s)` — нет.
#[test]
fn frames() {
    let frame = |url: &str, sandbox: &str| format!("<iframe src={url} {sandbox}></iframe>");
    let body = "<a id=a href=file.bin download>x</a><script>a.click()</script>".to_string();
    let blob = "<a id=a download>x</a><script>a.href = URL.createObjectURL(new Blob(['z'])); a.click()</script>".to_string();
    let html = [
        frame("plain.html", ""),
        frame("denied.html", "sandbox='allow-scripts allow-same-origin'"),
        frame("allowed.html", "sandbox='allow-scripts allow-same-origin allow-downloads'"),
        frame("opaque.html", "sandbox='allow-scripts allow-downloads'"),
        frame("opaque-blob.html", "sandbox='allow-scripts allow-downloads'"),
    ];
    let routes = [
        ("https://a.test/dir/plain.html", body.clone()),
        ("https://a.test/dir/denied.html", body.clone()),
        ("https://a.test/dir/allowed.html", body.clone()),
        ("https://a.test/dir/opaque.html", body),
        ("https://a.test/dir/opaque-blob.html", blob),
    ];
    let (mut p, server) = load_routes(&html.concat(), &routes);
    let mut got: Vec<_> = p.take_requested_downloads();
    got.sort_by_key(|d| d.initiator_url.to_string());
    let paths: Vec<_> = got.iter().map(|d| d.initiator_url.path()).collect();
    assert_eq!(paths, ["/dir/allowed.html", "/dir/opaque-blob.html", "/dir/plain.html"]);
    assert!(got.iter().all(|d| d.frame != FrameId::MAIN), "{got:?}");
    assert_ne!(got[0].frame, got[2].frame);
    assert!(matches!(got[1].source, DownloadSource::Blob(Some(_))), "{:?}", got[1]);
    assert_eq!(got[1].referrer, None);
    // Обычный переход непрозрачного кадра — единственный запрос файла.
    let files = server.seen.lock().unwrap().iter().filter(|u| u.ends_with("/file.bin")).count();
    assert_eq!(files, 1);
}

/// `initiator_origin`: `about:blank` и `srcdoc` наследуют происхождение создателя, у песочницы без
/// `allow-same-origin` — `null`; снято при запросе, до снятия кадра.
#[test]
fn initiator_origin() {
    let mut p = load("<iframe id=f></iframe>");
    ev(&mut p, &format!("{BLOB} a.click(); 0"));
    let d = one(&mut p);
    assert_eq!((d.initiator_url.as_str(), d.initiator_origin.as_str()), (TOP, "https://a.test"));
    ev(&mut p, "f.contentWindow.eval(\"const a = document.createElement('a'); a.download = ''; a.href = 'data:,x'; a.click()\"); f.remove(); 0");
    let d = one(&mut p);
    assert_eq!((d.initiator_url.as_str(), d.initiator_origin.as_str()), ("about:blank", "https://a.test"));
    drop(p);
    let script = "<script>const a = document.createElement(`a`); a.download = ``; a.href = URL.createObjectURL(new Blob([`z`])); a.click()</script>";
    for (sandbox, want) in [
        ("", "https://a.test"),
        ("sandbox='allow-scripts allow-downloads allow-same-origin'", "https://a.test"),
        ("sandbox='allow-scripts allow-downloads'", "null"),
    ] {
        let mut p = load(&format!("<iframe {sandbox} srcdoc='{script}'></iframe>"));
        let d = one(&mut p);
        assert_eq!((d.initiator_url.as_str(), d.initiator_origin.as_str()), ("about:srcdoc", want), "{sandbox}");
    }
}

/// `ShouldThrottleDownload`: десять подряд, дальше молча ничего, пока с первой не прошло больше секунды.
#[test]
fn burst_limit() {
    let mut p = load("<a id=a href=file.bin download>x</a>");
    ev(&mut p, "for (let i = 0; i < 12; i++) a.click(); 0");
    assert_eq!(p.take_requested_downloads().len(), 10);
    ev(&mut p, "setTimeout(() => a.click(), 900); 0");
    idle(&mut p);
    assert!(p.take_requested_downloads().is_empty());
    ev(&mut p, "setTimeout(() => { for (let i = 0; i < 12; i++) a.click() }, 200); 0");
    idle(&mut p);
    assert_eq!(p.take_requested_downloads().len(), 10);
}
