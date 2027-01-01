#![forbid(unsafe_code)]
//! `navigator.userActivation` (Blink `UserActivation`): живой вид на активацию окна — щелчок
//! включает `isActive` на 5 с часов цикла и навсегда `hasBeenActive`; один объект на `Navigator`;
//! у `WorkerNavigator` атрибута нет. Профиль windows-x64.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, MouseAction, MouseButton, MouseInput, Page, RunLimits, RunOutcome, Url};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(format!("<!DOCTYPE html>{html}").as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(60) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn click(p: &mut Page) {
    for (action, buttons) in [(MouseAction::Down, 1), (MouseAction::Up, 0)] {
        p.dispatch_mouse(&MouseInput { action, x: 10.0, y: 10.0, button: MouseButton::Left, buttons, click_count: 1, modifiers: 0, force: None });
    }
}

const STATE: &str = "navigator.userActivation.isActive + '/' + navigator.userActivation.hasBeenActive";

#[test]
fn click_activates_for_five_seconds_then_sticky() {
    let mut p = load("<button id=b style='width:50px;height:50px'>B</button>");
    assert_eq!(ev(&mut p, STATE), "false/false");
    let ua = ev(&mut p, "globalThis.ua = navigator.userActivation; String(ua === navigator.userActivation)");
    assert_eq!(ua, "true");
    click(&mut p);
    // Тот же объект видит новое состояние: не снимок.
    assert_eq!(ev(&mut p, "ua.isActive + '/' + ua.hasBeenActive"), "true/true");
    ev(&mut p, "globalThis.r = []; setTimeout(() => r.push('4.9:' + ua.isActive), 4900); setTimeout(() => r.push('5:' + ua.isActive + '/' + ua.hasBeenActive), 5000)");
    idle(&mut p);
    assert_eq!(ev(&mut p, "r.join(' ')"), "4.9:true 5:false/true");
}

#[test]
fn interface_shape() {
    let mut p = load("");
    let src = "const d = Object.getOwnPropertyDescriptors(UserActivation.prototype); \
        Object.keys(d).sort().join() + '|' + typeof d.isActive.get + typeof d.hasBeenActive.get + '|' + \
        d[Symbol.toStringTag].value + '|' + Object.prototype.toString.call(navigator.userActivation)";
    assert_eq!(ev(&mut p, src), "constructor,hasBeenActive,isActive|functionfunction|UserActivation|[object UserActivation]");
    assert_eq!(ev(&mut p, "'userActivation' in Navigator.prototype"), "true");
}

#[test]
fn worker_navigator_has_no_user_activation() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/page.html").expect("URL")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    ev(
        &mut p,
        "globalThis.log = [];
         const u = URL.createObjectURL(new Blob([\"postMessage([typeof navigator, 'userActivation' in navigator, Object.getPrototypeOf(navigator)[Symbol.toStringTag]].join())\"], {type: 'text/javascript'}));
         const w = new Worker(u); w.onmessage = e => log.push(e.data); w.onerror = e => log.push('error');",
    );
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    assert_eq!(ev(&mut p, "log.join('|')"), "object,false,WorkerNavigator");
}
