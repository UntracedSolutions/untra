//! Профиль устройства → `navigator`, `screen`, размеры и положение окна. Ожидаемое —
//! из самого профиля (`crates/profile/examples/windows-x64-cft157-ref.json`, собран из
//! эталона хоста) и `untra_profile::derive`, не зашитые строки; ещё идентичность
//! объектов, типы, `[SecureContext]`, `[Replaceable]` и страница без профиля.
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_page::{LoadOptions, Page, Url};
use untra_profile::{Profile, derive};

fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

fn load(url: &str, profile: Option<Profile>) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL теста")),
        profile: profile.map(Arc::new),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Строка JSON.
fn js(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `[{"brand":…,"version":…},…]`.
fn brands_json(pairs: &[(String, String)]) -> String {
    let items: Vec<String> = pairs
        .iter()
        .map(|(b, v)| format!("{{\"brand\":{},\"version\":{}}}", js(b), js(v)))
        .collect();
    format!("[{}]", items.join(","))
}

fn major(p: &Profile) -> u32 {
    derive::chrome_major(&p.meta.chrome_version).expect("версия")
}

#[test]
fn navigator_values_from_profile() {
    let p = profile();
    let mut page = load("https://example.test/", Some(p.clone()));
    let n = &p.navigator;
    let cases: Vec<(&str, String)> = vec![
        ("navigator.userAgent", p.net.user_agent.clone()),
        ("navigator.appVersion", derive::navigator_app_version(&p.net.user_agent).into()),
        ("navigator.platform", derive::navigator_platform(p.meta.os.family, p.meta.os.arch).into()),
        // HTML §8.9.1.1: постоянные спецификации.
        ("navigator.appName + navigator.appCodeName + navigator.product", "NetscapeMozillaGecko".into()),
        ("navigator.productSub", n.product_sub.clone()),
        ("navigator.vendor", n.vendor.clone()),
        ("navigator.vendorSub", n.vendor_sub.clone()),
        ("navigator.language", derive::navigator_language(&p).into()),
        ("navigator.onLine", "true".into()),
        ("navigator.hardwareConcurrency", n.hardware_concurrency.to_string()),
        ("navigator.deviceMemory", n.device_memory.to_string()),
        ("navigator.maxTouchPoints", n.max_touch_points.to_string()),
        ("navigator.cookieEnabled", n.cookie_enabled.to_string()),
        ("navigator.webdriver", n.webdriver.to_string()),
        ("navigator.pdfViewerEnabled", n.pdf_viewer_enabled.to_string()),
        ("navigator.doNotTrack", n.do_not_track.clone().unwrap_or_else(|| "null".into())),
        ("navigator.javaEnabled()", "false".into()),
        // Идентичность и типы.
        ("navigator === clientInformation && navigator === window.navigator", "true".into()),
        ("Object.getPrototypeOf(navigator) === Navigator.prototype", "true".into()),
        ("Object.prototype.toString.call(navigator)", "[object Navigator]".into()),
        (
            "[typeof navigator.hardwareConcurrency, typeof navigator.deviceMemory, typeof navigator.doNotTrack, typeof navigator.onLine].join()",
            "number,number,object,boolean".into(),
        ),
        ("Object.keys(navigator).length", "0".into()),
    ];
    for (expr, want) in &cases {
        assert_eq!(ev(&mut page, expr), *want, "{expr}");
    }
}

#[test]
fn user_agent_data_from_profile() {
    let p = profile();
    let mut page = load("https://example.test/", Some(p.clone()));
    let ch = &p.net.client_hints;
    let brand = p.meta.browser.brand.as_deref();
    let brands = brands_json(&derive::user_agent_data_brands(major(&p), brand));
    let low = format!(
        "{{\"brands\":{brands},\"mobile\":{},\"platform\":{}}}",
        ch.mobile,
        js(&ch.platform)
    );
    assert_eq!(ev(&mut page, "navigator.userAgentData === navigator.userAgentData"), "true");
    assert_eq!(ev(&mut page, "navigator.userAgentData.mobile"), ch.mobile.to_string());
    assert_eq!(ev(&mut page, "navigator.userAgentData.platform"), ch.platform);
    assert_eq!(ev(&mut page, "JSON.stringify(navigator.userAgentData)"), low);
    assert_eq!(
        ev(&mut page, "navigator.userAgentData.toJSON() !== navigator.userAgentData.toJSON()"),
        "true"
    );
    // Полный список: из `Sec-CH-UA-Full-Version-List` производных.
    let full = derive::sec_ch_ua_full_version_list(major(&p), brand, &p.meta.chrome_version);
    let full_pairs: Vec<(String, String)> = full
        .split(", ")
        .map(|item| {
            let (b, v) = item.split_once(";v=").expect("элемент списка");
            (b.trim_matches('"').to_string(), v.trim_matches('"').to_string())
        })
        .collect();
    let high = format!(
        "{{\"architecture\":{},\"bitness\":{},\"brands\":{brands},\"fullVersionList\":{},\"mobile\":{},\"model\":{},\"platform\":{},\"platformVersion\":{},\"uaFullVersion\":{},\"wow64\":{}}}",
        js(&ch.architecture),
        js(&ch.bitness),
        brands_json(&full_pairs),
        ch.mobile,
        js(&ch.model),
        js(&ch.platform),
        js(&ch.platform_version),
        js(&p.meta.chrome_version),
        ch.wow64,
    );
    let all = "['wow64', 'uaFullVersion', 'platformVersion', 'model', 'fullVersionList', 'bitness', 'architecture', 'unknownHint']";
    assert_eq!(
        ev(&mut page, &format!("navigator.userAgentData.getHighEntropyValues({all}).then(JSON.stringify)")),
        high
    );
    assert_eq!(
        ev(&mut page, "navigator.userAgentData.getHighEntropyValues([]).then(JSON.stringify)"),
        low
    );
    assert_eq!(
        ev(
            &mut page,
            "NavigatorUAData.prototype.getHighEntropyValues.call({}, []).catch(e => e.constructor.name + ':' + e.message)"
        ),
        "TypeError:Failed to execute 'getHighEntropyValues' on 'NavigatorUAData': Illegal invocation"
    );
}

#[test]
fn screen_and_window_from_profile() {
    let p = profile();
    let mut page = load("https://example.test/", Some(p.clone()));
    let s = &p.screen;
    let w = &s.window;
    let orientation = match s.orientation.kind {
        untra_profile::types::OrientationType::LandscapePrimary => "landscape-primary",
        untra_profile::types::OrientationType::LandscapeSecondary => "landscape-secondary",
        untra_profile::types::OrientationType::PortraitPrimary => "portrait-primary",
        untra_profile::types::OrientationType::PortraitSecondary => "portrait-secondary",
    };
    let cases: Vec<(&str, String)> = vec![
        ("screen.width", s.width.to_string()),
        ("screen.height", s.height.to_string()),
        ("screen.availWidth", s.avail_width.to_string()),
        ("screen.availHeight", s.avail_height.to_string()),
        ("screen.availLeft", s.avail_left.to_string()),
        ("screen.availTop", s.avail_top.to_string()),
        ("screen.colorDepth", s.color_depth.to_string()),
        ("screen.pixelDepth", derive::screen_pixel_depth(&p).to_string()),
        ("screen.orientation.type", orientation.into()),
        ("screen.orientation.angle", s.orientation.angle.to_string()),
        ("innerWidth", w.inner_width.to_string()),
        ("innerHeight", w.inner_height.to_string()),
        ("outerWidth", w.outer_width.to_string()),
        ("outerHeight", w.outer_height.to_string()),
        ("screenX + ',' + screenLeft", format!("{0},{0}", w.screen_x)),
        ("screenY + ',' + screenTop", format!("{0},{0}", w.screen_y)),
        ("devicePixelRatio", s.device_pixel_ratio.to_string()),
        ("[scrollX, scrollY, pageXOffset, pageYOffset].join()", "0,0,0,0".into()),
        // Идентичность, типы, события.
        ("screen === window.screen && screen.orientation === screen.orientation", "true".into()),
        ("screen instanceof Screen && screen.orientation instanceof ScreenOrientation", "true".into()),
        ("screen instanceof EventTarget && screen.orientation instanceof EventTarget", "true".into()),
        (
            "let t = []; screen.addEventListener('x', e => t.push(e.target === screen, e.composedPath().length)); \
             screen.dispatchEvent(new Event('x')); screen.orientation.dispatchEvent(new Event('x')); t.join()",
            "true,1".into(),
        ),
        ("typeof devicePixelRatio + typeof innerWidth", "numbernumber".into()),
        // `[Replaceable]`: присваивание — собственное свойство данных окна.
        ("innerWidth = 5; screen = 7; [innerWidth, screen].join()", "5,7".into()),
    ];
    for (expr, want) in &cases {
        assert_eq!(ev(&mut page, expr), *want, "{expr}");
    }
}

/// `[SecureContext]`: в небезопасном контексте нет `deviceMemory` и `userAgentData`.
#[test]
fn insecure_context_hides_secure_members() {
    let mut page = load("http://example.test/", Some(profile()));
    assert_eq!(
        ev(&mut page, "['deviceMemory' in navigator, 'userAgentData' in navigator, typeof navigator.userAgent].join()"),
        "false,false,string"
    );
}

/// Без профиля значения из профиля — заглушки (`undefined`), положение прокрутки — 0.
#[test]
fn without_profile_members_are_stubs() {
    let mut page = load("https://example.test/", None);
    assert_eq!(
        ev(
            &mut page,
            "[navigator, clientInformation, screen, innerWidth, outerHeight, screenX, screenTop, devicePixelRatio].map(x => typeof x).join()"
        ),
        "undefined,undefined,undefined,undefined,undefined,undefined,undefined,undefined"
    );
    assert_eq!(ev(&mut page, "scrollX + scrollY"), "0");
    assert_eq!(ev(&mut page, "'navigator' in window && typeof Navigator"), "function");
}

/// `getHighEntropyValues` исполняется отдельной задачей: после микрозадач
/// вызывающей задачи (и вложенных), до таймера 0 мс, поставленного после вызова —
/// порядок Chrome 157 `m1,m3,hev,t0` (`./x chrome`).
#[test]
fn high_entropy_values_resolve_in_a_task() {
    let mut page = load("https://example.test/", Some(profile()));
    assert_eq!(
        ev(
            &mut page,
            "new Promise(done => { const r = [];
               navigator.userAgentData.getHighEntropyValues(['model']).then(v => r.push('hev:' + ('brands' in v && 'mobile' in v && 'platform' in v && 'model' in v)));
               Promise.resolve().then(() => { r.push('m1'); Promise.resolve().then(() => r.push('m3')); });
               setTimeout(() => { r.push('t0'); done(r.join()); }, 0); })"
        ),
        "m1,m3,hev:true,t0"
    );
}
