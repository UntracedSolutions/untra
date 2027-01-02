#![forbid(unsafe_code)]
//! `window.open` с `noopener`/`noreferrer`: исход — `null`, окно — запросом хозяину
//! (`Page::take_requested_navigation`) с адресом, реферером, именем и видом окна. Ожидания — Blink
//! 157.0.8103.78 (`LocalDOMWindow::open`, `core/page/create_window.cc`) и WPT
//! `html/browsers/the-window-object`. Запрос с `opener` эти тесты не считают: окно с открывателем —
//! отдельная работа (`dom/SPEC.md`, долги).

use std::sync::Arc;
use std::time::Duration;
use untra_dom::{MOD_CTRL, MouseAction, MouseButton, MouseInput};
use untra_page::{
    LoadOptions, NavigationDisposition, NavigationKind, NavigationReason, Page, RequestedNavigation, RunLimits,
    RunOutcome, Url,
};

const URL: &str = "https://a.test/dir/page";

/// Отвечает пустым документом на любой адрес.
struct Blank;

impl untra_page::ResourceLoader for Blank {
    fn start(&self, request: untra_page::Request, reply: untra_page::Reply) {
        reply.send(Ok(untra_page::Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: b"<!DOCTYPE html><p>blank".to_vec(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        url: Some(url(URL)),
        loader: Some(Arc::new(Blank)),
        ..LoadOptions::DEFAULT
    };
    let doc = format!("<!DOCTYPE html><style>body {{ margin: 0 }} button {{ display: block; height: 20px }}</style>{html}");
    let mut p = Page::load_with(doc.as_bytes(), opts).expect("загрузка");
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

/// Просьбы нового окна без `opener` со времени прошлого вызова.
fn opened(p: &mut Page) -> Vec<RequestedNavigation> {
    std::iter::from_fn(|| p.take_requested_navigation()).filter(|n| !n.opener).collect()
}

/// `window.open('/w', 'n', features)`: исход и единственная просьба окна без `opener`.
fn open(p: &mut Page, features: &str) -> (String, Option<RequestedNavigation>) {
    let r = ev(p, &format!("String(window.open('/w', 'n', {features:?}))"));
    let mut all = opened(p);
    assert!(all.len() <= 1, "{features:?}: {all:?}");
    (r, all.pop())
}

fn click(p: &mut Page, y: f64, modifiers: u16) {
    for (action, button, buttons) in
        [(MouseAction::Move, MouseButton::None, 0), (MouseAction::Down, MouseButton::Left, 1), (MouseAction::Up, MouseButton::Left, 0)]
    {
        let click_count = if action == MouseAction::Move { 0 } else { 1 };
        p.dispatch_mouse(&MouseInput { action, x: 5.0, y, button, buttons, click_count, modifiers, force: None });
    }
}

/// Строки WPT `window-open-noopener.html` (`testData`): `noopener` среди разделителей.
#[test]
fn noopener_strings() {
    let mut p = load("");
    for (features, noopener) in [
        ("noopener", true),
        ("noopener=1", true),
        ("noopener=true", true),
        ("noopener=0", false),
        ("make me noopener", true),
        ("abc def,  \n\r noopener", true),
        ("noopener \x0c\t , hey, there", true),
        ("and now, noopener   , hey, there", true),
        ("noreferrer", true),
    ] {
        let (r, n) = open(&mut p, features);
        assert_eq!(n.is_some(), noopener, "{features:?}");
        if noopener {
            assert_eq!(r, "null", "{features:?}");
        }
    }
}

/// Значения WPT `window-open-windowfeatures-values.html` у `noopener`, `noreferrer` и `popup`; в
/// кавычках — всегда ложь. Вид окна у `popup` — по `NavigationPolicyForCreateWindow`, `noopener` его
/// не меняет (WPT `window-open-popup-behavior.html` ждёт при `noopener` видимых панелей — это `BarProp`
/// самого нового окна, не вид в запросе).
#[test]
fn feature_values() {
    let mut p = load("");
    for (value, want) in [
        ("", true),
        ("yes", true),
        ("true", true),
        ("foo", false),
        ("0", false),
        ("00", false),
        ("1", true),
        ("99999", true),
        ("-1", true),
        ("1foo", true),
        ("0foo", false),
    ] {
        let quotes: &[&str] = if value.is_empty() { &[""] } else { &["", "\"", "'"] };
        for q in quotes {
            let want = want && q.is_empty();
            let feature = |name: &str| if value.is_empty() { name.to_owned() } else { format!("{name}={q}{value}{q}") };
            let (_, n) = open(&mut p, &feature("noopener"));
            assert_eq!(n.map(|n| n.no_referrer), want.then_some(false), "noopener {q}{value}{q}");
            let (_, n) = open(&mut p, &feature("noreferrer"));
            assert_eq!(n.map(|n| n.no_referrer), want.then_some(true), "noreferrer {q}{value}{q}");
            let (_, n) = open(&mut p, &format!("{},noopener", feature("popup")));
            let kind = if want { NavigationDisposition::NewWindow } else { NavigationDisposition::NewForegroundTab };
            assert_eq!(n.map(|n| n.disposition), Some(kind), "popup {q}{value}{q}");
        }
    }
}

/// Запрос: адрес — от документа, инициатор — он же, имя остаётся и у `noopener` (съёмка
/// meas/target-windows-3112, windows 04, 05), у `_blank` и пустой цели — пусто; пустой адрес —
/// `about:blank`. Исход — `null`.
#[test]
fn request_fields() {
    let mut p = load("");
    for (call, to, name, no_referrer) in [
        ("open('sub?q#h', 'win', 'noopener')", "https://a.test/dir/sub?q#h", "win", false),
        ("open('/n', 'win', 'noreferrer')", "https://a.test/n", "win", true),
        ("open('https://b.test/', '_BLANK', 'noopener')", "https://b.test/", "", false),
        ("open('/e', '', 'noopener')", "https://a.test/e", "", false),
        ("open('', '', 'noopener')", "about:blank", "", false),
        ("open(undefined, undefined, 'noopener')", "about:blank", "", false),
    ] {
        assert_eq!(ev(&mut p, &format!("String({call})")), "null", "{call}");
        let all = opened(&mut p);
        let [n] = all.as_slice() else { panic!("{call}: {all:?}") };
        assert_eq!((n.url.as_str(), n.window_name.as_str(), n.no_referrer), (to, name, no_referrer), "{call}");
        assert_eq!((&n.initiator_url, n.kind, n.reason), (&url(URL), NavigationKind::Push, NavigationReason::ScriptInitiated), "{call}");
        assert_eq!((&n.post, n.user_activation), (&None, false), "{call}");
    }
    // Пробел в хосте Chrome 157 пропускает (`kDisallowSpaceCharacterInURLHostParsing` выключен,
    // `url/url_features.cc:10`), буквы в порту — нет.
    let bad = "try { open('https://a:b/', '', 'noopener'); 'нет' } catch (e) { e.name }";
    assert_eq!(ev(&mut p, bad), "SyntaxError");
    assert_eq!(opened(&mut p), []);
}

/// Политика реферера документа: `no-referrer` у документа — без реферера и при `noopener`.
#[test]
fn document_referrer_policy() {
    let mut p = load("<meta name=referrer content=no-referrer>");
    assert_eq!(open(&mut p, "noopener").1.map(|n| n.no_referrer), Some(true));
}

/// Жест достаётся первому окну (`CreateNewWindow` гасит активацию; съёмка windows 11: второй `open`
/// с тем же жестом — `null`); модификатор щелчка — поверх списка features.
#[test]
fn user_activation_and_modifiers() {
    let mut p = load(
        "<button onclick=\"open('/1', '', 'noopener'); open('/2', '', 'noopener')\">a</button>\
         <button onclick=\"open('/3', '', 'noopener,width=400')\">b</button>",
    );
    click(&mut p, 5.0, 0);
    let all: Vec<_> = opened(&mut p).into_iter().map(|n| (n.url.path().to_owned(), n.user_activation)).collect();
    assert_eq!(all, [("/1".to_owned(), true), ("/2".to_owned(), false)]);
    for (modifiers, want) in [(0, NavigationDisposition::NewWindow), (MOD_CTRL, NavigationDisposition::NewBackgroundTab)] {
        click(&mut p, 25.0, modifiers);
        let all: Vec<_> = opened(&mut p).into_iter().map(|n| n.disposition).collect();
        assert_eq!(all, [want]);
    }
}

/// `document.open` с тремя аргументами — `window.open` окна документа (Blink `Document::open`,
/// `document.cc:4301`): документ не переоткрывается; у документа без окна — `InvalidAccessError`.
#[test]
fn document_open_with_three_arguments() {
    let mut p = load("<p id=kept>");
    assert_eq!(ev(&mut p, "String(document.open('/d', 'win', 'noopener'))"), "null");
    let all: Vec<_> = opened(&mut p).into_iter().map(|n| (n.url, n.window_name)).collect();
    assert_eq!(all, [(url("https://a.test/d"), "win".to_owned())]);
    assert_eq!(ev(&mut p, "String(document.open('', '_self', '') === window && !!document.querySelector('#kept'))"), "true");
    let orphan = "try { document.implementation.createHTMLDocument('').open('/d', '', ''); 'нет' } catch (e) { `${e.name}: ${e.message}` }";
    assert_eq!(
        ev(&mut p, orphan),
        "InvalidAccessError: Failed to execute 'open' on 'Document': The document has no window associated."
    );
    assert_eq!(opened(&mut p), []);
    assert_eq!(ev(&mut p, "String(document.open('text/html', 'replace') === document && !document.querySelector('#kept'))"), "true");
}

/// `_self`, `_parent`, `_top` — окно и при `noopener` (WPT `window-open-noopener.html?_self` и
/// прочие: вызов из кадра, пустой адрес ничего не навигирует).
#[test]
fn special_targets_ignore_noopener() {
    for (target, want) in [("_self", "true,false"), ("_parent", "false,true"), ("_top", "false,true"), ("_TOP", "false,true")] {
        let mut p = load(&format!(
            "<script>function report(w) {{ r = [w === frames[0], w === window].join() }}</script>\
             <iframe srcdoc=\"<script>parent.report(window.open('', '{target}', 'noopener'))</script>\"></iframe>"
        ));
        assert_eq!(ev(&mut p, "r"), want, "{target}");
        assert_eq!(opened(&mut p), [], "{target}");
    }
}

/// Кадр, найденный по имени, навигируется и при `noopener` (WPT
/// `window-open-noopener-existing-iframe.html`), исход — `null`, нового окна нет; `noreferrer` — без
/// реферера у документа кадра.
#[test]
fn existing_frame_is_navigated() {
    let mut p = load("<iframe name=f></iframe>");
    for (features, referrer) in [("noopener", URL), ("noreferrer", "")] {
        assert_eq!(ev(&mut p, &format!("String(open('/f-{features}', 'f', '{features}'))")), "null");
        idle(&mut p);
        assert_eq!(ev(&mut p, "frames[0].location.pathname + ' ' + frames[0].document.referrer"), format!("/f-{features} {referrer}"));
        assert_eq!(opened(&mut p), []);
    }
}

/// Окно открывает то окно, у которого вызван `open`, инициатор — документ скрипта (Blink:
/// `CreateNewWindow` от `GetFrame()`, `FrameLoadRequest` от `entered_window`): кадру без
/// `allow-popups` своё окно не открыть — сообщение консоли, через `top.open` — можно.
#[test]
fn opener_window_and_initiator() {
    let frame = |call: &str| {
        load(&format!("<iframe sandbox='allow-scripts allow-same-origin' srcdoc=\"<script>parent.r = String({call}('/x', '', 'noopener'))</script>\"></iframe>"))
    };
    let mut p = frame("open");
    assert_eq!(ev(&mut p, "r"), "null");
    assert_eq!(opened(&mut p), []);
    let errors: Vec<_> = p.console_log().into_iter().filter(|m| m.level == "error" && m.source != Some("network")).map(|m| m.text).collect();
    assert_eq!(
        errors,
        ["Blocked opening 'https://a.test/x' in a new window because the request was made in a sandboxed frame whose \
          'allow-popups' permission is not set."]
    );
    drop(p); // в потоке — одна страница
    let mut p = frame("top.open");
    assert_eq!(ev(&mut p, "r"), "null");
    let all: Vec<_> = opened(&mut p).into_iter().map(|n| (n.url, n.initiator_url)).collect();
    assert_eq!(all, [(url("https://a.test/x"), url("about:srcdoc"))]);
}
