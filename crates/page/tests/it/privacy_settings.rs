//! `privacy.do_not_track` и `privacy.global_privacy_control` профиля в странице, её кадре и выделенном воркере.
//! Ожидания — Chromium 157: `navigatorDoNotTrack` есть только у окна, `NavigatorGlobalPrivacyControl` — и у воркера, а
//! при выключенном признаке `GlobalPrivacyControl` (стабильный выпуск) члена нет вовсе.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

/// Отдаёт воркер, который исполняет присланный текст.
struct Scripts;

impl ResourceLoader for Scripts {
    fn start(&self, request: Request, reply: Reply) {
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/javascript".into())],
            body: b"onmessage = e => postMessage(String((0, eval)(e.data)));".to_vec(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

fn load(dnt: Option<&str>, gpc: Option<bool>) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("профиль");
    profile.navigator.do_not_track = dnt.map(str::to_string);
    profile.navigator.global_privacy_control = gpc;
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL")),
        profile: Some(Arc::new(profile)),
        loader: Some(Arc::new(Scripts)),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html><body>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| panic!("{src}: {e}"))
}

/// Итог выражения `js` в новом воркере.
fn in_worker(p: &mut Page, js: &str) -> String {
    ev(p, &format!("var got = 'нет ответа', w = new Worker('/w.js'); w.onmessage = e => got = e.data; w.postMessage(`{js}`); ''"));
    p.run_until_idle(RunLimits { max_tasks: 5000, max_time: Duration::from_secs(10) });
    ev(p, "got")
}

/// Есть ли член и где, его значение и вид.
const GPC: &str = "(() => { const proto = Object.getPrototypeOf(navigator), d = Object.getOwnPropertyDescriptor(proto, 'globalPrivacyControl'); \
    const keys = []; for (const k in navigator) keys.push(k); \
    return JSON.stringify(['globalPrivacyControl' in navigator, navigator.globalPrivacyControl, Object.hasOwn(navigator, 'globalPrivacyControl'), \
    d && [typeof d.get, typeof d.set, d.enumerable, d.configurable, d.get.name], keys.includes('globalPrivacyControl')]) })()";
const ON: &str = r#"[true,true,false,["function","undefined",true,true,"get globalPrivacyControl"],true]"#;
const OFF: &str = r#"[false,null,false,null,false]"#;

#[test]
fn global_privacy_control_exists_only_when_set() {
    // Порядок — со сменой туда и обратно в одном потоке: признак прошлой страницы не остаётся.
    for (gpc, want) in [(None, OFF), (Some(true), ON), (Some(false), OFF)] {
        let mut p = load(None, gpc);
        assert_eq!(ev(&mut p, GPC), want, "страница, {gpc:?}");
        let frame = "(() => { const f = document.body.appendChild(document.createElement('iframe')); \
            return String(f.contentWindow.navigator.globalPrivacyControl) })()";
        assert_eq!(ev(&mut p, frame), if want == ON { "true" } else { "undefined" }, "кадр, {gpc:?}");
        assert_eq!(in_worker(&mut p, GPC), want, "воркер, {gpc:?}");
    }
}

/// Остальные члены `navigator` и их порядок от настройки не зависят.
#[test]
fn global_privacy_control_adds_one_member() {
    const KEYS: &str = "Object.getOwnPropertyNames(Object.getPrototypeOf(navigator)).filter(k => k != 'globalPrivacyControl').join()";
    // Страницы — по очереди: у потока один изолят.
    let [off, on] = [None, Some(true)].map(|gpc| {
        let mut p = load(None, gpc);
        (ev(&mut p, KEYS), in_worker(&mut p, KEYS))
    });
    assert!(off.0.contains("userAgent") && off.1.contains("userAgent"), "{off:?}");
    assert_eq!(on, off);
}

#[test]
fn do_not_track_is_the_value_of_the_profile() {
    const DNT: &str = "JSON.stringify([navigator.doNotTrack, 'doNotTrack' in navigator])";
    for (dnt, want) in [(None, "[null,true]"), (Some("1"), r#"["1",true]"#), (Some("0"), r#"["0",true]"#)] {
        let mut p = load(dnt, None);
        assert_eq!(ev(&mut p, DNT), want, "{dnt:?}");
        assert_eq!(in_worker(&mut p, DNT), "[null,false]", "у WorkerNavigator члена нет, {dnt:?}");
    }
}
