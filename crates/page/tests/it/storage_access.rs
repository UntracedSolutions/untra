//! Storage Access API (`untra-dom`, `storage_access.rs`). Ожидания сняты с Chrome for Testing 157
//! (`--headless=new`, верхний документ и кадры разных сайтов, замены — CDP `Browser.setPermission`);
//! где указано «Blink» — из `modules/storage_access/document_storage_access.cc` 157.
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, MouseAction, MouseButton, MouseInput, Page, PermissionOverride, PermissionOverrides, Reply, Request, ResourceLoader, Response, RunLimits, Url};
use untra_profile::types::PermissionState::{self, Denied, Granted, Prompt};

const A: &str = "https://a.test";
const B: &str = "https://b.test";

struct MemLoader(HashMap<String, String>);

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        let (status, body) = match self.0.get(request.url.as_str()) {
            Some(b) => (200, b.clone()),
            None => (404, String::new()),
        };
        reply.send(Ok(Response {
            nav: None,
            status,
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: body.into_bytes(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

/// `t(f)` — исход промиса строкой.
const LIB: &str = "<script>var t = f => f().then(v => 'ok ' + v, e => e.name + ': ' + e.message);</script>";
/// Кадр: ответы без жеста, затем по щелчку — запрос и активация после него.
const FRAME: &str = "<body style='margin:0;height:150px'><script>\
    (async () => parent.postMessage([await t(() => navigator.permissions.query({name: 'storage-access'}).then(s => s.state)), \
      await t(() => document.hasStorageAccess()), await t(() => document.hasUnpartitionedCookieAccess()), \
      await t(() => document.requestStorageAccess())].join(' | '), '*'))(); \
    onclick = async () => { const active = navigator.userActivation.isActive; const r = await t(() => document.requestStorageAccess()); \
      parent.postMessage([active, r, navigator.userActivation.isActive].join(' | '), '*') };</script>";
const DENIED: &str = "NotAllowedError: requestStorageAccess not allowed";

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 5000, max_time: Duration::from_secs(10) });
}

/// Обёртка: внутри неё кадр другого сайта без своего `sandbox`.
const NESTED: &str = "<body style='margin:0'><script>onmessage = e => parent.postMessage(e.data, '*')</script>\
    <iframe style='width:300px;height:150px;border:0' src='https://b.test/f'></iframe>";

fn load(url: &str, html: &str, overrides: Option<&PermissionOverrides>) -> Page {
    let prof = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref-amd-graphite.json")).expect("профиль");
    let frame = format!("<!DOCTYPE html>{LIB}{FRAME}");
    let routes = HashMap::from([(format!("{A}/f"), frame.clone()), (format!("{B}/f"), frame), (format!("{A}/n"), format!("<!DOCTYPE html>{NESTED}"))]);
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL")),
        profile: Some(Arc::new(prof)),
        loader: Some(Arc::new(MemLoader(routes))),
        permission_overrides: overrides.cloned(),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(format!("<!DOCTYPE html>{LIB}{html}").as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

/// Выполняет `src` (итог кладёт в `window.r`), ждёт задачи, читает `r`.
fn run(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("window.r = 'нет ответа'; {src}; 0")).unwrap_or_else(|e| panic!("{e}"));
    idle(p);
    p.evaluate("String(window.r)").expect("чтение")
}

fn call(p: &mut Page, expr: &str) -> String {
    run(p, &format!("t(() => {expr}).then(v => r = v)"))
}

/// Ответы кадра без жеста и по щелчку в нём.
fn frame(src: &str, sandbox: Option<&str>, setting: Option<PermissionState>) -> (String, String) {
    let (_, first, click) = frame_under(&format!("{A}/"), src, sandbox, setting);
    (first, click)
}

fn click_at(p: &mut Page, x: f64, y: f64) {
    for (action, buttons) in [(MouseAction::Down, 1), (MouseAction::Up, 0)] {
        p.dispatch_mouse(&MouseInput { action, x, y, button: MouseButton::Left, buttons, click_count: 1, modifiers: 0, force: None });
    }
    idle(p);
}

fn overridden(setting: Option<PermissionState>) -> PermissionOverrides {
    let overrides = PermissionOverrides::default();
    if let Some(state) = setting {
        overrides.replace(vec![PermissionOverride { origins: None, kind: "storageAccess".into(), state }]);
    }
    overrides
}

fn frame_under(top: &str, src: &str, sandbox: Option<&str>, setting: Option<PermissionState>) -> (Page, String, String) {
    let overrides = overridden(setting);
    let sandbox = sandbox.map(|s| format!("sandbox='{s}'")).unwrap_or_default();
    let html = format!(
        "<body style='margin:0'><script>var got = []; onmessage = e => got.push(e.data)</script>\
         <iframe style='width:300px;height:150px;border:0' {sandbox} src='{src}'></iframe>"
    );
    let mut p = load(top, &html, Some(&overrides));
    click_at(&mut p, 10.0, 10.0);
    let at = |p: &mut Page, i: usize| p.evaluate(&format!("String(got[{i}])")).expect("чтение");
    let (first, click) = (at(&mut p, 0), at(&mut p, 1));
    (p, first, click)
}

fn warned(p: &Page, message: &str) -> bool {
    p.console_log().iter().any(|m| m.level == "error" && m.text == format!("requestStorageAccess: {message}"))
}

#[test]
fn top_document() {
    let mut p = load(&format!("{A}/"), "", None);
    assert_eq!(call(&mut p, "document.hasStorageAccess()"), "ok true");
    assert_eq!(call(&mut p, "document.hasUnpartitionedCookieAccess()"), "ok true");
    assert_eq!(call(&mut p, "document.requestStorageAccess()"), "ok undefined");
    assert_eq!(
        run(&mut p, "r = []; document.hasStorageAccess().then(() => r.push('has')); document.requestStorageAccess().then(() => r.push('request')); Promise.resolve().then(() => r.push('micro'))"),
        "has,request,micro"
    );
    assert_eq!(
        p.evaluate("['hasStorageAccess', 'requestStorageAccess', 'hasUnpartitionedCookieAccess'].map(n => n + ' ' + document[n].length + ' ' + Object.hasOwn(Document.prototype, n)).join()").expect("форма"),
        "hasStorageAccess 0 true,requestStorageAccess 0 true,hasUnpartitionedCookieAccess 0 true"
    );
}

#[test]
fn insecure_top_document() {
    let mut p = load("http://a.test/", "", None);
    assert_eq!(call(&mut p, "document.hasStorageAccess()"), "ok false");
    assert_eq!(call(&mut p, "document.hasUnpartitionedCookieAccess()"), "ok false");
    assert_eq!(call(&mut p, "document.requestStorageAccess()"), DENIED);
}

#[test]
fn document_without_frame() {
    let mut p = load(&format!("{A}/"), "", None);
    for name in ["hasStorageAccess", "requestStorageAccess"] {
        assert_eq!(
            call(&mut p, &format!("document.implementation.createHTMLDocument().{name}()")),
            format!("InvalidStateError: {name}: Cannot be used unless the document is fully active.")
        );
    }
}

/// Без замены кадр своего и чужого сайта получает доступ без жеста, хотя право — `prompt`.
#[test]
fn frame_is_granted_without_gesture() {
    for src in [format!("{A}/f"), format!("{B}/f")] {
        let (first, click) = frame(&src, None, None);
        assert_eq!(first, "ok prompt | ok true | ok true | ok undefined", "{src}");
        assert_eq!(click, "true | ok undefined | true", "{src}");
    }
}

#[test]
fn frame_override_decides() {
    for src in [format!("{A}/f"), format!("{B}/f")] {
        for state in [Prompt, Denied] {
            let (first, click) = frame(&src, None, Some(state));
            assert_eq!(first, format!("ok prompt | ok true | ok true | {DENIED}"), "{src} {state:?}");
            assert_eq!(click, format!("true | {DENIED} | false"), "отказ в праве расходует активацию: {src} {state:?}");
        }
        let (first, click) = frame(&src, None, Some(Granted));
        assert_eq!(first, "ok granted | ok true | ok true | ok undefined", "{src}");
        assert_eq!(click, "true | ok undefined | true", "{src}");
    }
}

#[test]
fn sandboxed_frame() {
    let src = format!("{B}/f");
    let (first, click) = frame(&src, Some("allow-scripts allow-same-origin"), None);
    assert_eq!(first, format!("ok prompt | ok true | ok true | {DENIED}"));
    assert_eq!(click, format!("true | {DENIED} | true"), "песочница активацию не расходует");
    let (first, _) = frame(&src, Some("allow-scripts allow-same-origin allow-storage-access-by-user-activation"), None);
    assert_eq!(first, "ok prompt | ok true | ok true | ok undefined");
    let (p, first, click) = frame_under(&format!("{A}/"), &src, Some("allow-scripts allow-storage-access-by-user-activation"), None);
    assert_eq!(first, format!("ok prompt | ok false | ok false | {DENIED}"));
    assert_eq!(click, format!("true | {DENIED} | true"));
    assert!(warned(&p, "Cannot be used by opaque origins."), "{:?}", p.console_log());
}

/// Blink: флаги песочницы наследуются вложенным кадром.
#[test]
fn nested_frame_inherits_sandbox() {
    let (p, first, click) = frame_under(&format!("{A}/"), &format!("{A}/n"), Some("allow-scripts allow-same-origin"), None);
    assert_eq!(first, format!("ok prompt | ok true | ok true | {DENIED}"));
    assert_eq!(click, format!("true | {DENIED} | true"));
    assert!(warned(&p, "Refused to execute request. The document is sandboxed, and the 'allow-storage-access-by-user-activation' keyword is not set."), "{:?}", p.console_log());
}

/// Blink: кадр `https` под вершиной `http` — небезопасный контекст.
#[test]
fn insecure_frame() {
    let (p, first, click) = frame_under("http://a.test/", &format!("{B}/f"), None, None);
    assert!(first.ends_with(&format!(" | ok false | ok false | {DENIED}")), "{first}");
    assert_eq!(click, format!("true | {DENIED} | true"));
    assert!(warned(&p, "May not be used in an insecure context."), "{:?}", p.console_log());
}

/// Страница с кадром своего сайта; `d` — его документ.
fn parent_of_frame(setting: Option<PermissionState>) -> Page {
    let overrides = overridden(setting);
    let html = format!(
        "<body style='margin:0'><iframe id=f style='width:300px;height:150px;border:0' src='{A}/f'></iframe>\
         <script>var el = f, r = 'нет щелчка', d; el.onload = () => d = el.contentDocument; \
         var call = m => Document.prototype[m].call(d).then(v => r = 'ok ' + v, e => r = e.name + ': ' + e.message);</script>"
    );
    load(&format!("{A}/"), &html, Some(&overrides))
}

/// `r` после щелчка и активация вершины (`run` затёр бы `r`).
fn answered(p: &mut Page) -> String {
    idle(p);
    p.evaluate("r + ' ' + navigator.userActivation.isActive").expect("чтение")
}

/// Blink: у документа снятого кадра нет `GetFrame()`.
#[test]
fn frame_removed_before_call() {
    let mut p = parent_of_frame(None);
    for name in ["hasStorageAccess", "requestStorageAccess"] {
        assert_eq!(
            run(&mut p, &format!("el.remove(); call('{name}')")),
            format!("InvalidStateError: {name}: Cannot be used unless the document is fully active.")
        );
    }
}

/// Blink: кадр сняли до ответа — промис не решается и активация не расходуется.
#[test]
fn frame_removed_before_answer() {
    for state in [Denied, Granted] {
        let mut p = parent_of_frame(Some(state));
        p.evaluate("onclick = () => { r = 'нет ответа'; call('requestStorageAccess'); el.remove() }; 0").expect("обработчик");
        click_at(&mut p, 400.0, 300.0);
        assert_eq!(answered(&mut p), "нет ответа true", "{state:?}");
    }
}

/// Метод другого окна: решает окно документа, отказ расходует активацию его дерева.
#[test]
fn call_from_another_window() {
    for (state, expected) in [(Denied, format!("{DENIED} false")), (Granted, "ok undefined true".into())] {
        let mut p = parent_of_frame(Some(state));
        p.evaluate("onclick = () => call('requestStorageAccess'); 0").expect("обработчик");
        click_at(&mut p, 400.0, 300.0);
        assert_eq!(answered(&mut p), expected, "{state:?}");
    }
}
