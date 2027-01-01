//! `navigator.permissions`, `navigator.bluetooth`, `navigator.gpu`: промисы завершаются.
//! Состояния — из профиля; тексты ошибок — Chrome 157 (`./x chrome`).
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_page::{LoadOptions, Page, Url};
use untra_profile::Profile;

fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-chrome157-nogpu.json");
    untra_profile::load(text).expect("пример профиля")
}

fn gpu_profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-chrome157.json");
    untra_profile::load(text).expect("пример профиля с GPU")
}

fn page() -> Page {
    page_with(profile())
}

fn page_with(profile: Profile) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn query_resolves_with_profile_state() {
    let prof = profile();
    let mut p = page();
    // `midi-sysex` и `camera-ptz` — не имена `PermissionName`, а ключи отдельных разрешений.
    for perm in prof.features.permissions.iter().filter(|e| e.name != "midi-sysex" && e.name != "camera-ptz") {
        let extra = match perm.name.as_str() {
            "top-level-storage-access" => ",requestedOrigin:'https://example.org'",
            "fullscreen" => ",allowWithoutGesture:true",
            _ => "",
        };
        let src = format!(
            "navigator.permissions.query({{name:'{}'{extra}}}).then(s => s.state + ':' + (s instanceof PermissionStatus))",
            perm.name
        );
        let state = format!("{:?}", perm.state).to_lowercase();
        assert_eq!(ev(&mut p, &src), format!("{state}:true"));
    }
}

#[test]
fn query_rejects_like_chrome() {
    let mut p = page();
    let rej = "navigator.permissions.query(%).then(() => 'ok', e => (e.name === 'TypeError' ? e.constructor.name : e.name) + ':' + e.message)";
    let r = |d: &str| rej.replace('%', d);
    assert_eq!(
        ev(&mut p, &r("{name:'nope'}")),
        "TypeError:Failed to execute 'query' on 'Permissions': Failed to read the 'name' property from 'PermissionDescriptor': The provided value 'nope' is not a valid enum value of type PermissionName."
    );
    assert_eq!(
        ev(&mut p, &r("{name:'push'}")),
        "NotSupportedError:Failed to execute 'query' on 'Permissions': Push Permission without userVisibleOnly:true isn't supported yet."
    );
}

/// У имён со своим словарём дескриптор преобразуется дважды: `name` читается заново, раньше членов.
#[test]
fn descriptor_members_are_read_like_blink() {
    let mut p = page();
    let mut reads = |name: &str, members: &str| {
        ev(
            &mut p,
            &format!(
                "(() => {{ const l = [], d = new Proxy({{name: '{name}', {members}}}, {{get(t, k) {{ l.push(String(k)); return t[k] }}, has(t, k) {{ l.push('has ' + String(k)); return k in t }}}}); \
                 return navigator.permissions.query(d).then(s => s.state, e => e.name + ': ' + e.message).then(r => l.join() + '|' + r) }})()"
            ),
        )
    };
    let failed = "TypeError: Failed to execute 'query' on 'Permissions': ";
    assert_eq!(reads("geolocation", ""), "name|prompt");
    assert_eq!(reads("storage-access", ""), "name|granted");
    assert_eq!(reads("midi", ""), "name,name,sysex|prompt");
    assert_eq!(reads("camera", ""), "name,name,panTiltZoom|prompt");
    assert_eq!(reads("push", "userVisibleOnly: true"), "name,name,userVisibleOnly|prompt");
    assert_eq!(reads("clipboard-read", ""), "name,name,allowWithoutGesture,allowWithoutSanitization|prompt");
    assert_eq!(reads("clipboard-write", ""), "name,name,allowWithoutGesture,allowWithoutSanitization|granted");
    assert_eq!(reads("fullscreen", "allowWithoutGesture: true"), "name,name,allowWithoutGesture|denied");
    assert_eq!(reads("fullscreen", ""), format!("name,name,allowWithoutGesture|{failed}Fullscreen Permission only supports allowWithoutGesture:true."));
    assert_eq!(reads("top-level-storage-access", "requestedOrigin: 'https://b.test'"), "name,name,requestedOrigin|prompt");
    assert_eq!(reads("top-level-storage-access", ""), format!("name,name,requestedOrigin|{failed}The requested origin is invalid."));
}

/// Второе чтение `name` проверяется, но право выбирает первое.
#[test]
fn second_name_read_is_validated_but_does_not_choose() {
    let mut p = page();
    let mut ask = |second: &str| {
        ev(&mut p, &format!("(() => {{ let i = 0; return navigator.permissions.query({{get name() {{ return i++ ? {second} : 'camera' }}}}).then(s => s.name, e => e.name + ': ' + e.message) }})()"))
    };
    let failed = "TypeError: Failed to execute 'query' on 'Permissions': Failed to read the 'name' property from 'PermissionDescriptor': ";
    assert_eq!(ask("'geolocation'"), "video_capture");
    assert_eq!(ask("undefined"), format!("{failed}Required member is undefined."));
    assert_eq!(ask("'zzz'"), format!("{failed}The provided value 'zzz' is not a valid enum value of type PermissionName."));
}

#[test]
fn bluetooth_availability_comes_from_profile() {
    let mut prof = profile();
    let expected = prof.features.bluetooth.as_ref().expect("bluetooth в профиле").availability;
    let got = ev(&mut page_with(prof.clone()), "navigator.bluetooth.getAvailability()");
    assert_eq!(got, expected.to_string());
    prof.features.bluetooth = Some(untra_profile::types::Bluetooth { availability: !expected });
    let got = ev(&mut page_with(prof), "navigator.bluetooth.getAvailability()");
    assert_eq!(got, (!expected).to_string());
}

/// `sysex:true` и `panTiltZoom:true` — отдельные разрешения Blink (ключи профиля `midi-sysex`,
/// `camera-ptz`); имя статуса прежнее.
#[test]
fn midi_sysex_and_camera_ptz_use_their_own_profile_keys() {
    use untra_profile::types::{Permission, PermissionState};
    let mut prof = profile();
    for e in &mut prof.features.permissions {
        if e.name == "midi-sysex" || e.name == "camera-ptz" {
            e.state = PermissionState::Denied;
        }
    }
    let mut p = page_with(prof);
    let q = |d: &str| format!("navigator.permissions.query({d}).then(s => s.name + ':' + s.state)");
    assert_eq!(ev(&mut p, &q("{name:'midi',sysex:true}")), "midi:denied");
    assert_eq!(ev(&mut p, &q("{name:'midi',sysex:false}")), "midi:prompt");
    assert_eq!(ev(&mut p, &q("{name:'camera',panTiltZoom:true}")), "video_capture:denied");
    assert_eq!(ev(&mut p, &q("{name:'camera'}")), "video_capture:prompt");
    drop(p);
    // Имени нет в профиле — ошибка профиля, а не умолчание.
    let mut prof = profile();
    prof.features.permissions.retain(|e: &Permission| e.name != "keyboard-lock");
    let r = ev(&mut page_with(prof), "navigator.permissions.query({name:'keyboard-lock'}).then(() => 'ok', e => e.message)");
    assert!(r.contains("features.permissions") && r.contains("keyboard-lock"), "{r}");
}

/// Класс nogpu: во всех видах запроса адаптера нет (`null` в снимке профиля).
#[test]
fn webgpu_nogpu_profile_gives_null() {
    let mut p = page();
    for opts in ["", "{powerPreference:'low-power'}", "{powerPreference:'high-performance'}", "{featureLevel:'compatibility'}", "{forceFallbackAdapter:true}"] {
        assert_eq!(ev(&mut p, &format!("navigator.gpu.requestAdapter({opts})")), "null", "{opts}");
    }
}

/// Профиль с GPU: info, limits и features адаптера — из снимка профиля.
#[test]
fn webgpu_adapter_matches_profile() {
    let prof = gpu_profile();
    let snap = prof.gpu.webgpu.as_ref().expect("снимок webgpu");
    let a = snap.adapters.default.as_ref().expect("адаптер default");
    let mut p = page_with(prof.clone());
    let info = ev(&mut p, "navigator.gpu.requestAdapter().then(a => [a.info.vendor, a.info.architecture, a.info.subgroupMinSize, a.info.subgroupMaxSize, a.info.isFallbackAdapter].join())");
    let i = &a.info;
    assert_eq!(info, format!("{},{},{},{},{}", i.vendor, i.architecture, i.subgroup_min_size, i.subgroup_max_size, i.is_fallback_adapter));
    for (name, value) in &a.limits {
        assert_eq!(ev(&mut p, &format!("navigator.gpu.requestAdapter().then(a => String(a.limits.{name}))")), value.to_string(), "{name}");
    }
    assert_eq!(ev(&mut p, "navigator.gpu.requestAdapter().then(a => a.features.size)"), a.features.len().to_string());
    // Адаптер compatibility в профиле есть, fallback — нет.
    assert_eq!(ev(&mut p, "navigator.gpu.requestAdapter({forceFallbackAdapter:true})"), "null");
    assert_eq!(ev(&mut p, "navigator.gpu.requestAdapter({featureLevel:'compatibility'}).then(a => a instanceof GPUAdapter)"), "true");
}
