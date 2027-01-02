#![forbid(unsafe_code)]
//! Навигация окна верхнего уровня, начатая страницей (`Page::take_requested_navigation`,
//! `untra_dom::TopNavigationHost`): `Location` из скрипта и таймера, `reload`/`history.go(0)`,
//! переход по ссылке доверенным щелчком и из скрипта, модификаторы, `target`/`rel`, отправка формы
//! `GET`/`POST`, песочница кадров и `allow-popups`, `data:`, выгрузка (`Page::dispatch_unload`).
//! Профиль windows-x64 (модификатор новой вкладки — Ctrl).

use std::sync::Arc;
use std::time::Duration;
use untra_dom::{MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT, MouseAction, MouseButton, MouseInput};
use untra_page::{
    LoadOptions, NavigationDisposition, NavigationKind, NavigationPost, NavigationReason, Page, RequestedNavigation,
    RunLimits, RunOutcome, Url,
};

const URL: &str = "https://a.test/dir/page";

fn profile() -> untra_profile::Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

fn load_raw(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile())),
        url: Some(Url::parse(URL).expect("URL")),
        ..LoadOptions::DEFAULT
    };
    let doc = format!("<!DOCTYPE html><style>body {{ margin: 0 }} a {{ display: block; height: 20px }}</style>{html}");
    Page::load_with(doc.as_bytes(), opts).expect("загрузка")
}

fn load(html: &str) -> Page {
    let mut p = load_raw(html);
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn url(s: &str) -> Url {
    Url::parse(s).expect("URL")
}

fn take(p: &mut Page) -> RequestedNavigation {
    let n = p.take_requested_navigation().expect("запрос навигации");
    assert!(p.take_requested_navigation().is_none(), "после take запроса нет");
    assert!(!p.has_requested_navigation());
    n
}

fn none(p: &mut Page) {
    assert_eq!(p.take_requested_navigation(), None);
}

fn mouse(action: MouseAction, x: f64, y: f64, button: MouseButton, buttons: u16, modifiers: u16) -> MouseInput {
    let click_count = if action == MouseAction::Move { 0 } else { 1 };
    MouseInput { action, x, y, button, buttons, click_count, modifiers, force: None }
}

/// Щелчок как Playwright `click` в точке (`modifiers` — у всех трёх событий).
fn click_at(p: &mut Page, x: f64, y: f64, button: MouseButton, modifiers: u16) {
    let bit = match button {
        MouseButton::Middle => 4,
        _ => 1,
    };
    p.dispatch_mouse(&mouse(MouseAction::Move, x, y, MouseButton::None, 0, modifiers));
    p.dispatch_mouse(&mouse(MouseAction::Down, x, y, button, bit, modifiers));
    p.dispatch_mouse(&mouse(MouseAction::Up, x, y, button, 0, modifiers));
}

fn console_errors(p: &Page) -> Vec<String> {
    // Без сетевых сообщений (значок `/favicon.ico` — 404).
    p.console_log().into_iter().filter(|m| m.level == "error" && m.source != Some("network")).map(|m| m.text).collect()
}

/// Скрипт разбора до `load`: `location.href` — замена записи (Blink
/// `NavigationShouldReplaceCurrentHistoryEntry`); после `load` в таймере — новая запись;
/// URL документа не меняется, скрипт после запроса продолжает работать.
#[test]
fn location_from_script_and_timer() {
    let mut p = load_raw("<script>location.href = 'b?x=1'; var after = location.href;</script>");
    let n = take(&mut p);
    assert_eq!(n.url, url("https://a.test/dir/b?x=1"));
    assert_eq!(n.kind, NavigationKind::Replace);
    assert_eq!(n.reason, NavigationReason::ScriptInitiated);
    assert_eq!(n.reason.cdp_name(), "scriptInitiated");
    assert_eq!(n.initiator_url, url(URL));
    assert_eq!(n.disposition, NavigationDisposition::CurrentTab);
    assert_eq!(n.disposition.cdp_name(), "currentTab");
    assert_eq!((n.post, n.no_referrer, n.user_activation, n.opener), (None, false, false, false));
    idle(&mut p);
    assert_eq!(ev(&mut p, "after + ' ' + location.href + ' ' + history.length"), format!("{URL} {URL} 1"));
    none(&mut p);
    ev(&mut p, "setTimeout(() => location.assign('/t'), 10); 0");
    none(&mut p);
    idle(&mut p);
    let n = take(&mut p);
    assert_eq!((n.url, n.kind), (url("https://a.test/t"), NavigationKind::Push));
}

/// `replace` — замена; тот же URL — замена; два запроса подряд — последний; сеттер части URL.
#[test]
fn replace_same_url_and_last_wins() {
    let mut p = load("<p>x</p>");
    ev(&mut p, "location.replace('/r'); 0");
    assert_eq!(take(&mut p).kind, NavigationKind::Replace);
    ev(&mut p, "location.href = location.href; 0");
    let n = take(&mut p);
    assert_eq!((n.url, n.kind), (url(URL), NavigationKind::Replace));
    ev(&mut p, "location.href = '/one'; location.assign('/two'); location.search = '?s'; 0");
    let n = take(&mut p);
    assert_eq!((n.url, n.kind), (url("https://a.test/dir/page?s"), NavigationKind::Push));
    ev(&mut p, "window.open('/w', '_self'); 0");
    assert_eq!(take(&mut p).url, url("https://a.test/w"));
}

/// Навигация к фрагменту — через историю, запроса нет; `javascript:` — нет запроса.
#[test]
fn fragment_and_javascript_make_no_request() {
    let mut p = load("<a id=f href='#sec'>f</a>");
    ev(&mut p, "location.hash = 'h'; location.href = '#k'; f.click(); 0");
    none(&mut p);
    assert_eq!(ev(&mut p, "history.length + location.hash"), "4#sec");
    ev(&mut p, "location.href = 'javascript:void 0'; 0");
    none(&mut p);
}

/// `location.reload()` и `history.go(0)` — перезагрузка: URL документа (с фрагментом).
#[test]
fn reload_requests() {
    let mut p = load("<p>x</p>");
    ev(&mut p, "location.hash = 'z'; location.reload(); 0");
    let n = take(&mut p);
    assert_eq!(n.url, url("https://a.test/dir/page#z"));
    assert_eq!((n.kind, n.reason), (NavigationKind::Reload, NavigationReason::Reload));
    assert_eq!(n.reason.cdp_name(), "reload");
    ev(&mut p, "history.go(0); 0");
    assert_eq!(take(&mut p).kind, NavigationKind::Reload);
}

/// Доверенный щелчок по ссылке: `anchorClick`, новая запись, активация пользователя; новое окно
/// по `target`: `_blank` — без `opener` (кроме `rel=opener`), имя — с `opener`; `rel=noreferrer`.
#[test]
fn link_click_targets() {
    let mut p = load(
        "<a id=s href='/s'>s</a><a href='/blank' target=_blank>b</a><a href='/op' target=_blank rel=opener>o</a>\
         <a href='/named' target=win>n</a><a href='/nr' rel='NoReferrer'>r</a><a href='/top' target=_top>t</a>",
    );
    click_at(&mut p, 5.0, 5.0, MouseButton::Left, 0);
    let n = take(&mut p);
    assert_eq!((n.url, n.kind, n.reason), (url("https://a.test/s"), NavigationKind::Push, NavigationReason::AnchorClick));
    assert!(n.user_activation);
    assert_eq!(n.reason.cdp_name(), "anchorClick");
    click_at(&mut p, 5.0, 25.0, MouseButton::Left, 0);
    let n = take(&mut p);
    assert_eq!(n.url, url("https://a.test/blank"));
    assert_eq!((n.disposition, n.window_name.as_str(), n.opener), (NavigationDisposition::NewForegroundTab, "", false));
    assert_eq!(n.disposition.cdp_name(), "newTab");
    click_at(&mut p, 5.0, 45.0, MouseButton::Left, 0);
    assert!(take(&mut p).opener);
    click_at(&mut p, 5.0, 65.0, MouseButton::Left, 0);
    let n = take(&mut p);
    assert_eq!((n.disposition, n.window_name.as_str(), n.opener), (NavigationDisposition::NewForegroundTab, "win", true));
    click_at(&mut p, 5.0, 85.0, MouseButton::Left, 0);
    let n = take(&mut p);
    assert_eq!((n.disposition, n.no_referrer), (NavigationDisposition::CurrentTab, true));
    click_at(&mut p, 5.0, 105.0, MouseButton::Left, 0);
    assert_eq!(take(&mut p).disposition, NavigationDisposition::CurrentTab);
    // Щелчок из скрипта — без активации пользователя; после навигации активация погашена.
    ev(&mut p, "s.click(); 0");
    let n = take(&mut p);
    assert_eq!((n.reason, n.user_activation), (NavigationReason::AnchorClick, false));
}

/// Модификаторы щелчка (Windows: Ctrl — новая вкладка): Ctrl — фоновая, Ctrl+Shift — передняя, Shift —
/// окно, средняя кнопка — фоновая; поверх `target`, без `opener`. Alt — загрузка (нет запроса);
/// Meta политику не меняет (`NavigationPolicyFromEventModifiers`) — переход по цели.
/// Недоверенный щелчок с Ctrl — передняя вкладка.
#[test]
fn modifier_clicks() {
    let mut p = load("<a id=a href='/m' target=frame1>m</a>");
    for (mods, button, want) in [
        (MOD_CTRL, MouseButton::Left, NavigationDisposition::NewBackgroundTab),
        (MOD_CTRL | MOD_SHIFT, MouseButton::Left, NavigationDisposition::NewForegroundTab),
        (MOD_SHIFT, MouseButton::Left, NavigationDisposition::NewWindow),
        (0, MouseButton::Middle, NavigationDisposition::NewBackgroundTab),
    ] {
        click_at(&mut p, 5.0, 5.0, button, mods);
        let n = take(&mut p);
        assert_eq!((n.disposition, n.opener, n.window_name.as_str()), (want, false, ""), "{mods} {button:?}");
        assert_eq!(n.url, url("https://a.test/m"));
    }
    click_at(&mut p, 5.0, 5.0, MouseButton::Left, MOD_ALT);
    none(&mut p);
    click_at(&mut p, 5.0, 5.0, MouseButton::Left, MOD_META);
    let n = take(&mut p);
    assert_eq!((n.disposition, n.window_name.as_str()), (NavigationDisposition::NewForegroundTab, "frame1"));
    ev(&mut p, "a.dispatchEvent(new MouseEvent('click', { ctrlKey: true, bubbles: true, cancelable: true })); 0");
    assert_eq!(take(&mut p).disposition, NavigationDisposition::NewForegroundTab);
    ev(&mut p, "a.dispatchEvent(new MouseEvent('click', { altKey: true, bubbles: true, cancelable: true })); 0");
    // Недоверенный Alt-щелчок — не загрузка, а переход по цели (`frame1` не найдено — новое окно).
    let n = take(&mut p);
    assert_eq!((n.disposition, n.window_name.as_str()), (NavigationDisposition::NewForegroundTab, "frame1"));
}

/// Отправка формы — задачей: `GET` (запрос в URL), `POST` (тело и `Content-Type`), `_blank`,
/// `rel=noreferrer`; до задачи запроса нет.
#[test]
fn form_submission() {
    let mut p = load(
        "<form id=g action='/s'><input name=q value='a b'></form>\
         <form id=f method=post action='/p' rel=noreferrer><input name=q value=1><input name=r value=é></form>\
         <form id=t method=post enctype=text/plain target=_blank action='/n'><input name=k value=v></form>",
    );
    ev(&mut p, "g.submit(); 0");
    none(&mut p);
    idle(&mut p);
    let n = take(&mut p);
    assert_eq!((n.url, n.kind, n.post), (url("https://a.test/s?q=a+b"), NavigationKind::Push, None));
    assert_eq!(n.reason, NavigationReason::FormSubmissionGet);
    assert_eq!(n.reason.cdp_name(), "formSubmissionGet");
    ev(&mut p, "f.requestSubmit(); 0");
    idle(&mut p);
    let n = take(&mut p);
    assert_eq!(n.url, url("https://a.test/p"));
    assert_eq!(n.reason, NavigationReason::FormSubmissionPost);
    assert!(n.no_referrer);
    assert_eq!(
        n.post,
        Some(NavigationPost { body: b"q=1&r=%C3%A9".to_vec(), content_type: "application/x-www-form-urlencoded".into() })
    );
    ev(&mut p, "t.submit(); 0");
    idle(&mut p);
    let n = take(&mut p);
    assert_eq!((n.disposition, n.opener), (NavigationDisposition::NewForegroundTab, false));
    assert_eq!(n.post, Some(NavigationPost { body: b"k=v\r\n".to_vec(), content_type: "text/plain".into() }));
    // Две отправки в то же окно до задачи — одна навигация, последняя.
    ev(&mut p, "g.submit(); f.submit(); 0");
    idle(&mut p);
    assert_eq!(take(&mut p).url, url("https://a.test/p"));
}

/// Отправка формы до `load` — замена записи, решённая при планировании.
#[test]
fn form_before_load_replaces() {
    let mut p = load_raw("<form id=g action='/s'></form><script>g.submit()</script>");
    idle(&mut p);
    let n = take(&mut p);
    assert_eq!((n.url, n.kind), (url("https://a.test/s?"), NavigationKind::Replace));
}

/// Щелчок `Enter` по ссылке в фокусе — переход (доверенный щелчок клавиатуры).
#[test]
fn enter_on_focused_link() {
    let mut p = load("<a id=a href='/k'>k</a>");
    ev(&mut p, "a.focus(); 0");
    let key = |action| untra_page::KeyInput {
        action,
        key: "Enter".into(),
        code: "Enter".into(),
        key_code: 13,
        text: if action == untra_page::KeyAction::KeyDown { "\r".into() } else { String::new() },
        location: 0,
        repeat: false,
        modifiers: 0,
        commands: Vec::new(),
    };
    p.dispatch_key(&key(untra_page::KeyAction::KeyDown));
    p.dispatch_key(&key(untra_page::KeyAction::KeyUp));
    let n = take(&mut p);
    assert_eq!((n.url, n.reason, n.user_activation), (url("https://a.test/k"), NavigationReason::AnchorClick, true));
}

/// Песочница кадра: без `allow-top-navigation` — `SecurityError` и сообщение консоли Blink;
/// с ним — запрос (инициатор — документ кадра); с одним `allow-top-navigation-by-user-activation`
/// без активации — отказ. Без `allow-popups` новое окно не открывается.
#[test]
fn sandboxed_frames() {
    let mut p = load(
        "<iframe id=a sandbox='allow-scripts allow-same-origin' srcdoc='<a id=l href=/x target=_blank>l</a>'></iframe>\
         <iframe id=b sandbox='allow-scripts allow-same-origin allow-top-navigation' srcdoc='<p>b'></iframe>\
         <iframe id=c sandbox='allow-scripts allow-same-origin allow-top-navigation-by-user-activation' srcdoc='<p>c'></iframe>",
    );
    idle(&mut p);
    let r = ev(
        &mut p,
        "try { a.contentWindow.eval(\"top.location.href = '/z'\"); 'нет' } catch (e) { e.name + ': ' + e.message }",
    );
    assert_eq!(
        r,
        "SecurityError: Failed to set the 'href' property on 'Location': The current window does not have permission \
         to navigate the target frame to 'https://a.test/z'."
    );
    none(&mut p);
    let errs = console_errors(&p);
    assert_eq!(
        errs.last().map(String::as_str),
        Some(
            "Unsafe attempt to initiate navigation for frame with URL 'https://a.test/dir/page' from frame with URL \
             'about:srcdoc'. The frame attempting navigation of the top-level window is sandboxed, but the flag of \
             'allow-top-navigation' or 'allow-top-navigation-by-user-activation' is not set.\n"
        )
    );
    ev(&mut p, "b.contentWindow.eval(\"top.location.href = '/z'\"); 0");
    let n = take(&mut p);
    assert_eq!((n.url, n.initiator_url), (url("https://a.test/z"), url("about:srcdoc")));
    ev(&mut p, "try { c.contentWindow.eval(\"top.location = '/z'\") } catch (e) {} 0");
    none(&mut p);
    assert!(console_errors(&p).last().is_some_and(|m| m.contains("has no user activation (aka gesture)")));
    // Кадр без `allow-popups`: щелчок по ссылке `_blank` — сообщение, окна нет.
    ev(&mut p, "a.contentDocument.getElementById('l').click(); 0");
    none(&mut p);
    assert_eq!(
        console_errors(&p).last().map(String::as_str),
        Some(
            "Blocked opening 'https://a.test/x' in a new window because the request was made in a sandboxed frame \
             whose 'allow-popups' permission is not set."
        )
    );
}

/// Ссылка в кадр по имени и `location` кадра — навигация кадра, не верхнего уровня.
#[test]
fn frame_targets_are_not_top_navigations() {
    let mut p = load("<iframe name=f srcdoc='<p>f'></iframe><a id=a href='/fx' target=f>a</a>");
    idle(&mut p);
    ev(&mut p, "a.click(); frames[0].location.href = '/fy'; 0");
    none(&mut p);
}

/// `data:` верхнего уровня из страницы — отказ с сообщением консоли (тип отрисовывается), тип
/// загрузки — запрос.
#[test]
fn data_url_top_navigation_blocked() {
    let mut p = load("<p>x</p>");
    ev(&mut p, "location.href = 'data:text/html,<b>x</b>'; 0");
    none(&mut p);
    assert_eq!(
        console_errors(&p).last().map(String::as_str),
        Some("Not allowed to navigate top frame to data URL: data:text/html,<b>x</b>")
    );
    ev(&mut p, "location.href = 'data:application/octet-stream,x'; 0");
    assert_eq!(take(&mut p).url, url("data:application/octet-stream,x"));
}

/// Выгрузка перед новым документом (Blink `Document::DispatchUnloadEvents`): `pagehide`
/// (`persisted` — нет), `visibilitychange` (документ скрыт), `unload`; кадры — после документа;
/// навигации во время и после выгрузки не запрашиваются.
#[test]
fn unload_events_order() {
    let mut p = load(
        "<iframe srcdoc='<script>addEventListener(\"unload\", () => top.log.push(\"frame unload\"))</script>'></iframe>\
         <script>var log = [];\
         addEventListener('pagehide', e => { log.push('pagehide ' + e.persisted + ' ' + e.constructor.name + ' ' + document.visibilityState); location.href = '/no'; });\
         document.addEventListener('visibilitychange', () => log.push('visibilitychange ' + document.visibilityState));\
         addEventListener('unload', e => log.push('unload ' + e.cancelable));</script>",
    );
    idle(&mut p);
    ev(&mut p, "location.href = '/next'; 0");
    assert_eq!(take(&mut p).url, url("https://a.test/next"));
    p.dispatch_unload();
    none(&mut p);
    p.dispatch_unload();
    assert_eq!(
        ev(&mut p, "log.join(' | ')"),
        "pagehide false PageTransitionEvent visible | visibilitychange hidden | unload false | frame unload"
    );
    ev(&mut p, "location.href = '/later'; 0");
    none(&mut p);
}

/// Новые окна не вытесняют друг друга и навигацию своего окна: сначала окна в порядке запроса,
/// затем своё окно (из нескольких — последняя).
#[test]
fn new_windows_queue_before_current() {
    let mut p = load("<a id=x href='/x' target=_blank>x</a><a id=y href='/y' target=win>y</a>");
    ev(&mut p, "location.href = '/one'; x.click(); y.click(); location.href = '/two'; 0");
    assert!(p.has_requested_navigation());
    let got: Vec<_> = std::iter::from_fn(|| p.take_requested_navigation()).map(|n| (n.url, n.disposition)).collect();
    assert_eq!(
        got,
        [
            (url("https://a.test/x"), NavigationDisposition::NewForegroundTab),
            (url("https://a.test/y"), NavigationDisposition::NewForegroundTab),
            (url("https://a.test/two"), NavigationDisposition::CurrentTab),
        ]
    );
    assert!(!p.has_requested_navigation());
}

/// Политика синтетического щелчка сверяется с текущим вводом (Blink `NavigationPolicyFromEvent`):
/// Ctrl-щелчок из обработчика щелчка без модификаторов — передняя вкладка, из Ctrl-щелчка — фоновая.
#[test]
fn synthetic_click_policy_follows_current_input() {
    let mut p = load(
        "<div id=d style='height: 20px'>d</div><a id=a href='/m'>m</a>\
         <script>d.onclick = () => a.dispatchEvent(new MouseEvent('click', { ctrlKey: true, bubbles: true, cancelable: true }));</script>",
    );
    click_at(&mut p, 5.0, 5.0, MouseButton::Left, 0);
    assert_eq!(take(&mut p).disposition, NavigationDisposition::NewForegroundTab);
    click_at(&mut p, 5.0, 5.0, MouseButton::Left, MOD_CTRL);
    assert_eq!(take(&mut p).disposition, NavigationDisposition::NewBackgroundTab);
}

/// Новое окно к `data:` (`CreateNewWindow`): окно открывается пустым, сообщения в консоли страницы
/// нет; Ctrl-щелчок вершины — отказ навигации вершины с сообщением (`StartNavigation`).
#[test]
fn data_url_new_window() {
    let mut p = load("<a id=a href='data:text/html,x' target=_blank>a</a><a id=b href='data:text/html,y'>b</a>");
    let before = console_errors(&p).len();
    ev(&mut p, "a.click(); 0");
    let n = take(&mut p);
    assert_eq!((n.url, n.disposition, n.post), (url("about:blank"), NavigationDisposition::NewForegroundTab, None));
    assert_eq!(console_errors(&p).len(), before);
    click_at(&mut p, 5.0, 25.0, MouseButton::Left, MOD_CTRL);
    none(&mut p);
    assert_eq!(
        console_errors(&p).last().map(String::as_str),
        Some("Not allowed to navigate top frame to data URL: data:text/html,y")
    );
}

/// Держит ответы: подресурс не загружается, `load` документа не наступает.
#[derive(Default)]
struct Hold(std::sync::Mutex<Vec<untra_page::Reply>>);

impl untra_page::ResourceLoader for Hold {
    fn start(&self, _request: untra_page::Request, reply: untra_page::Reply) {
        self.0.lock().unwrap().push(reply);
    }
}

/// Документ, чей `load` не начинался (`readyState` не «complete»), выгружается без событий и
/// остаётся видимым (Blink `kLoadEventNotRun`).
#[test]
fn unload_before_load_has_no_events() {
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile())),
        url: Some(url(URL)),
        loader: Some(Arc::new(Hold::default())),
        ..LoadOptions::DEFAULT
    };
    let html = "<!DOCTYPE html><script>var log = []; addEventListener('pagehide', () => log.push('pagehide'));\
        document.addEventListener('visibilitychange', () => log.push('visibilitychange'));\
        addEventListener('unload', () => log.push('unload'));</script><script async src='/never.js'></script>";
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    assert_eq!(ev(&mut p, "document.readyState"), "interactive");
    p.dispatch_unload();
    assert_eq!(ev(&mut p, "[log.join(), document.visibilityState, document.hidden].join('|')"), "|visible|false");
}

struct MemLoader(Vec<(&'static str, &'static str)>);

impl untra_page::ResourceLoader for MemLoader {
    fn start(&self, request: untra_page::Request, reply: untra_page::Reply) {
        let body = self.0.iter().find(|(u, _)| *u == request.url.as_str()).map(|(_, b)| *b);
        reply.send(Ok(untra_page::Response {
            nav: None,
            status: if body.is_some() { 200 } else { 404 },
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: body.unwrap_or_default().as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

/// Реестр общих суффиксов сети для хостов теста (`*.test`): регистрируемый домен — две последние
/// метки (у сети — `psl`).
struct TestSuffixes;

impl untra_page::CookieStore for TestSuffixes {
    fn cookies_for_document(&self, _: &Url) -> String {
        String::new()
    }
    fn set_from_document(&self, _: &Url, _: &str) {}
    fn registrable_domain(&self, host: &str) -> Option<String> {
        let labels: Vec<&str> = host.split('.').collect();
        (labels.len() >= 2).then(|| labels[labels.len() - 2..].join("."))
    }
}

/// Защита от фреймбастинга (Blink `Frame::CanNavigate`): кадр другого происхождения без
/// активации не навигирует вершину к чужому сайту (`SecurityError` и сообщение консоли); к
/// происхождению вершины и к её регистрируемому домену той же схемы (реестр — у хранилища cookie)
/// — навигирует.
#[test]
fn cross_site_frame_cannot_bust_top() {
    let bust = |to: &str| {
        format!(
            "<script>try {{ top.location.href = '{to}' }} catch (e) {{ parent.postMessage(e.name, '*') }}</script>"
        )
    };
    let routes = [("https://b.test/c", "https://c.test/x"), ("https://b.test/o", "https://a.test/y"), ("https://b.test/s", "https://www.a.test/z")];
    let routes: Vec<(&'static str, &'static str)> =
        routes.iter().map(|(u, to)| (*u, &*Box::leak(bust(to).into_boxed_str()))).collect();
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile())),
        url: Some(url(URL)),
        loader: Some(Arc::new(MemLoader(routes))),
        cookies: Some(Arc::new(TestSuffixes)),
        ..LoadOptions::DEFAULT
    };
    let html = "<!DOCTYPE html><script>var log = []; onmessage = e => log.push(e.data);</script>\
        <iframe src='https://b.test/c'></iframe>";
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    none(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "SecurityError");
    assert_eq!(
        console_errors(&p).last().map(String::as_str),
        Some(
            "Unsafe attempt to initiate navigation for frame with origin 'https://a.test' from frame with URL \
             'https://b.test/c'. The frame attempting navigation is targeting its top-level window, but is neither \
             same-origin with its target nor has it received a user gesture. See \
             https://www.chromestatus.com/feature/5851021045661696.\n"
        )
    );
    for (src, want) in [("https://b.test/o", "https://a.test/y"), ("https://b.test/s", "https://www.a.test/z")] {
        ev(&mut p, &format!("document.querySelector('iframe').src = '{src}'; 0"));
        idle(&mut p);
        let n = take(&mut p);
        assert_eq!((n.url, n.initiator_url), (url(want), url(src)));
    }
    assert_eq!(ev(&mut p, "log.join()"), "SecurityError");
}

/// `initiator_origin` — происхождение документа, а не его URL: `about:blank` и `srcdoc` наследуют его у создателя,
/// песочница без `allow-same-origin` — непрозрачное. Снято при запросе: кадра к чтению очереди уже нет.
#[test]
fn initiator_origin() {
    const LINK: &str = "<a id=l target=_blank href=https://b.test/z>l</a>";
    let mut p = load(&format!("{LINK}<iframe id=f></iframe>"));
    ev(&mut p, "l.click(); 0");
    let n = take(&mut p);
    assert_eq!((n.initiator_url, n.initiator_origin.as_str()), (url(URL), "https://a.test"));
    ev(
        &mut p,
        "f.contentDocument.body.innerHTML = l.outerHTML; f.contentDocument.getElementById('l').click(); f.remove(); 0",
    );
    let n = take(&mut p);
    assert_eq!((n.initiator_url, n.initiator_origin.as_str()), (url("about:blank"), "https://a.test"));
    drop(p);
    for (sandbox, want) in [
        ("", "https://a.test"),
        ("sandbox='allow-scripts allow-popups allow-same-origin'", "https://a.test"),
        ("sandbox='allow-scripts allow-popups'", "null"),
    ] {
        let mut p = load(&format!("<iframe {sandbox} srcdoc='{LINK}<script>l.click()</script>'></iframe>"));
        let n = take(&mut p);
        assert_eq!((n.initiator_url, n.initiator_origin.as_str()), (url("about:srcdoc"), want), "{sandbox}");
    }
}

/// Очередь новых окон ограничена, лишние сосчитаны; просьбы без жеста не вытесняют просьбу с жестом.
#[test]
fn new_window_requests_are_bounded_and_counted() {
    let mut p = load("<a id=w href='/w' target=_blank>w</a>");
    ev(&mut p, "for (let i = 0; i < 300; i++) w.click(); 0");
    click_at(&mut p, 5.0, 5.0, MouseButton::Left, 0);
    let all: Vec<_> = std::iter::from_fn(|| p.take_requested_navigation()).collect();
    assert_eq!(all.len(), 257);
    assert_eq!(all.iter().map(|n| n.skipped).sum::<u32>(), 44);
    assert_eq!((all[255].user_activation, all[255].skipped), (false, 44));
    assert!(all[256].user_activation);
}
