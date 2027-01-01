//! `navigator.getBattery()` (Blink 157 `modules/battery/battery_manager.cc`,
//! `script_promise_property.h`; WPT `battery-status`). Ожидания — по исходнику, съёмкой не
//! сверены; значения записаны в текст профиля и прочитаны страницей.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};
use untra_profile::Profile;

const WINDOWS: &str = include_str!("../../../profile/examples/windows-x64-cft157-ref-amd-graphite.json");
/// Связи полей `ComputeWebBatteryStatus` профиль проверяет только у Windows: здесь каждое поле
/// меняется отдельно.
const LINUX: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");

/// Профиль `text`, у которого раздел `features.battery` — `battery` (`None` — раздела нет).
fn profile(text: &str, battery: Option<&str>) -> Profile {
    let mut text = text.to_owned();
    if let Some(i) = text.find("\"battery\": {") {
        let end = i + text[i..].find("},").expect("конец раздела") + 2;
        text.replace_range(i..end, "");
    }
    if let Some(b) = battery {
        let head = "\n  \"features\": {";
        let i = text.find(head).expect("раздел features") + head.len();
        text.insert_str(i, &format!("\"battery\": {b},"));
    }
    let p = untra_profile::load(&text).expect("профиль");
    assert_eq!(p.features.battery.is_some(), battery.is_some());
    p
}

/// Кадр другого происхождения: ответ — сообщением родителю.
struct Frame;

impl ResourceLoader for Frame {
    fn start(&self, request: Request, reply: Reply) {
        let body = "<!DOCTYPE html><script>navigator.getBattery().then(b => parent.postMessage('' + b.level, '*'), \
                    e => parent.postMessage(e.name, '*'))</script>";
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: body.into(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

fn page(url: &str, profile: Profile, html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL теста")),
        profile: Some(Arc::new(profile)),
        loader: Some(Arc::new(Frame)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// `charging,chargingTime,dischargingTime,level`, прочитанные страницей.
fn read(text: &str, battery: &str) -> String {
    let mut p = page("https://a.test/", profile(text, Some(battery)), "<!DOCTYPE html>");
    ev(&mut p, "navigator.getBattery().then(b => [b.charging, b.chargingTime, b.dischargingTime, b.level].join())")
}

/// Настольная машина: значения `ComputeWebBatteryStatus` без батареи.
fn desktop() -> Profile {
    profile(WINDOWS, Some(r#"{"charging": true, "charging_time": 0, "discharging_time": null, "level": 1}"#))
}

#[test]
fn charging_comes_from_the_profile() {
    assert_eq!(read(LINUX, r#"{"charging": false, "charging_time": 0, "discharging_time": null, "level": 1}"#), "false,0,Infinity,1");
}

#[test]
fn charging_time_comes_from_the_profile() {
    assert_eq!(read(LINUX, r#"{"charging": true, "charging_time": 1800, "discharging_time": null, "level": 1}"#), "true,1800,Infinity,1");
}

#[test]
fn discharging_time_comes_from_the_profile() {
    assert_eq!(read(LINUX, r#"{"charging": true, "charging_time": 0, "discharging_time": 5400, "level": 1}"#), "true,0,5400,1");
}

#[test]
fn level_comes_from_the_profile() {
    assert_eq!(read(LINUX, r#"{"charging": true, "charging_time": 0, "discharging_time": null, "level": 0.42}"#), "true,0,Infinity,0.42");
}

/// `null` профиля — `Infinity` у обоих времён.
#[test]
fn null_times_are_infinity() {
    assert_eq!(read(LINUX, r#"{"charging": true, "charging_time": null, "discharging_time": null, "level": 1}"#), "true,Infinity,Infinity,1");
}

/// Сочетания, которые бывают у Chrome на Windows (`battery_status_manager_win.cc:117-143`).
#[test]
fn windows_states() {
    for (battery, want) in [
        (r#"{"charging": true, "charging_time": 0, "discharging_time": null, "level": 1}"#, "true,0,Infinity,1"),
        (r#"{"charging": true, "charging_time": null, "discharging_time": null, "level": 0.8}"#, "true,Infinity,Infinity,0.8"),
        (r#"{"charging": false, "charging_time": null, "discharging_time": 7200, "level": 0.57}"#, "false,Infinity,7200,0.57"),
    ] {
        assert_eq!(read(WINDOWS, battery), want, "{battery}");
    }
}

/// Раздела нет — состояние не снято: значений не выдумываем, промис один и без исхода.
#[test]
fn absent_section_is_not_invented() {
    let mut p = page("https://a.test/", profile(WINDOWS, None), "<!DOCTYPE html>");
    assert_eq!(ev(&mut p, "navigator.getBattery() === navigator.getBattery()"), "true");
    let src = "Promise.race([navigator.getBattery().then(() => 'исход', () => 'отказ'), new Promise(r => setTimeout(r, 1000, 'ожидание'))])";
    assert_eq!(ev(&mut p, src), "ожидание");
}

#[test]
fn one_promise_and_manager_per_navigator() {
    let mut p = page("https://a.test/", desktop(), "<!DOCTYPE html>");
    let src = "(async () => { const a = navigator.getBattery(), b = navigator.getBattery(); let done = false; a.then(() => done = true); \
        for (let i = 0; i < 20; i++) await null; \
        const early = done, m = await a; \
        return [a === b, early, a === navigator.getBattery(), m === await navigator.getBattery(), m instanceof BatteryManager, m instanceof EventTarget, \
          String(m), m.onchargingchange, m.onchargingtimechange, m.ondischargingtimechange, m.onlevelchange].map(String).join(); })()";
    assert_eq!(ev(&mut p, src), "true,false,true,true,true,true,[object BatteryManager],null,null,null,null");
}

/// `[SecureContext]` у метода и интерфейса (`navigator_battery.idl`, `battery_manager.idl`).
#[test]
fn insecure_context_has_no_battery() {
    let mut p = page("http://a.test/", desktop(), "<!DOCTYPE html>");
    assert_eq!(ev(&mut p, "['getBattery' in navigator, typeof BatteryManager].join()"), "false,undefined");
}

/// Промис и объект — realm навигатора, чьей бы функцией он ни был получен.
#[test]
fn promise_belongs_to_the_realm_of_the_navigator() {
    let mut p = page("https://a.test/", desktop(), "<!DOCTYPE html><iframe></iframe>");
    let src = "(async () => { const w = document.querySelector('iframe').contentWindow; \
        const own = w.navigator.getBattery.call(navigator), theirs = navigator.getBattery.call(w.navigator); \
        return [own instanceof Promise, own === navigator.getBattery(), await own instanceof BatteryManager, \
          theirs instanceof w.Promise, theirs === w.navigator.getBattery(), await theirs instanceof w.BatteryManager, own === theirs].join(); })()";
    assert_eq!(ev(&mut p, src), "true,true,true,true,true,true,false");
}

/// У каждого мира свой промис и своя обёртка; мир, пришедший после ответа, получает исход.
#[test]
fn worlds_have_their_own_promises() {
    const ASK: &str = "globalThis.out = 'ждёт'; { const p = navigator.getBattery(); \
        p.then(b => { out = [p instanceof Promise, b instanceof BatteryManager, b.mark, b.level].map(String).join(); b.mark = 1; }); } 0";
    let mut p = page("https://a.test/", desktop(), "<!DOCTYPE html>");
    let frame = p.main_frame();
    let first = p.create_isolated_world(frame, "first", false).expect("мир");
    let late = p.create_isolated_world(frame, "late", false).expect("мир");
    ev(&mut p, ASK);
    p.evaluate_in_world(first, ASK).expect("мир");
    idle(&mut p);
    p.evaluate_in_world(late, ASK).expect("поздний мир");
    idle(&mut p);
    assert_eq!(ev(&mut p, "out"), "true,true,undefined,1");
    assert_eq!(p.evaluate_in_world(first, "out").as_deref(), Ok("true,true,undefined,1"));
    assert_eq!(p.evaluate_in_world(late, "out").as_deref(), Ok("true,true,undefined,1"));
}

/// Документ снят до вызова (`EmptyPromise`) или до ответа (`ScriptPromiseProperty::Resolve` без
/// контекста): объекта страница не получает.
#[test]
fn detached_document_gets_no_manager() {
    for take in ["f.remove(); const r = n.getBattery();", "const r = n.getBattery(); f.remove();"] {
        let mut p = page("https://a.test/", desktop(), "<!DOCTYPE html><iframe></iframe>");
        let src = format!(
            "(() => {{ const f = document.querySelector('iframe'), n = f.contentWindow.navigator; {take} \
             return Promise.race([Promise.resolve(r).then(b => b === undefined ? 'нет' : 'есть'), new Promise(r => setTimeout(r, 1000, 'нет'))]); }})()"
        );
        assert_eq!(ev(&mut p, &src), "нет", "{take}");
    }
}

/// Политика `battery` вызов не запрещает, Blink только считает такие обращения
/// (`CountUseIfFeatureWouldBeBlockedByPermissionsPolicy`): кадр другого сайта без `allow` получает ответ.
#[test]
fn cross_origin_frame_is_answered() {
    let html = "<!DOCTYPE html><script>onmessage = e => globalThis.got = e.origin + ' ' + e.data</script><iframe src='https://b.test/'></iframe>";
    let mut p = page("https://a.test/", desktop(), html);
    assert_eq!(ev(&mut p, "String(globalThis.got)"), "https://b.test 1");
}
