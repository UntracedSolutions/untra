#![forbid(unsafe_code)]
//! `navigator.mediaDevices.enumerateDevices()` без права на устройства: счётчики `media.devices`
//! профиля → ответ странице (Blink `modules/mediastream/media_devices.cc`,
//! `content/.../media_devices_manager.cc`; WPT `mediacapture-streams/MediaDevices-enumerateDevices.https.html`).
//! Ожидания — съёмка Chrome 157: profile-devices/{настоящие,поддельные}-1.txt.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};
use untra_profile::types::{MediaDevices, PermissionState};

const PROFILE: &str = include_str!("../../../profile/examples/windows-x64-chrome157-nogpu.json");

/// Документ с кадром; политика — у `/policy`, `/no-camera` и `/no-microphone`.
struct Doc;

impl ResourceLoader for Doc {
    fn start(&self, request: Request, reply: Reply) {
        let policy = match request.url.path() {
            "/policy" => Some("camera=(), microphone=()"),
            "/no-camera" => Some("camera=()"),
            "/no-microphone" => Some("microphone=()"),
            _ => None,
        };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: policy.map(|v| ("Permissions-Policy".into(), v.into())).into_iter().collect(),
            body: b"<!DOCTYPE html><body><iframe srcdoc=x></iframe>".to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
        }));
    }
}

/// Профиль, в JSON которого записаны счётчики `[audio_inputs, video_inputs, audio_outputs]`.
fn profile(devices: [u32; 3]) -> untra_profile::Profile {
    let mut text = PROFILE.to_string();
    for (key, n) in ["audio_inputs", "video_inputs", "audio_outputs"].iter().zip(devices) {
        let field = format!("\"{key}\": ");
        let at = text.find(&field).expect("поле профиля") + field.len();
        let end = at + text[at..].find(|c: char| !c.is_ascii_digit()).expect("конец числа");
        text.replace_range(at..end, &n.to_string());
    }
    let p = untra_profile::load(&text).expect("профиль");
    let [audio_inputs, video_inputs, audio_outputs] = devices;
    assert_eq!(p.media.devices, MediaDevices { audio_inputs, video_inputs, audio_outputs, list: None, salt: None });
    p
}

/// Значение `src` на странице `url`; `states` — состояния прав.
fn run(url: &str, mut profile: untra_profile::Profile, states: &[(&str, PermissionState)], src: &str) -> String {
    for (name, state) in states {
        profile.features.permissions.iter_mut().find(|p| p.name == *name).expect("право профиля").state = *state;
    }
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), loader: Some(Arc::new(Doc)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_url(Url::parse(url).expect("URL теста"), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const LIST: &str = "navigator.mediaDevices.enumerateDevices().then(l => JSON.stringify(l), e => e.name + ': ' + e.message)";
const AUDIO_IN: &str = r#"{"deviceId":"","kind":"audioinput","label":"","groupId":""}"#;
const VIDEO_IN: &str = r#"{"deviceId":"","kind":"videoinput","label":"","groupId":""}"#;
const AUDIO_OUT: &str = r#"{"deviceId":"","kind":"audiooutput","label":"","groupId":""}"#;

/// Не больше одной записи на вид, в порядке `MediaDeviceType`, строки пусты; вида с нулём нет.
#[test]
fn counters_of_the_profile() {
    for (devices, want) in [
        ([3, 1, 2], vec![AUDIO_IN, VIDEO_IN, AUDIO_OUT]),
        ([0, 4, 1], vec![VIDEO_IN, AUDIO_OUT]),
        ([2, 0, 5], vec![AUDIO_IN, AUDIO_OUT]),
        ([1, 6, 0], vec![AUDIO_IN, VIDEO_IN]),
        ([0, 0, 0], vec![]),
    ] {
        assert_eq!(run("https://a.test/", profile(devices), &[], LIST), format!("[{}]", want.join(",")), "{devices:?}");
    }
}

#[test]
fn default_profile() {
    let p = untra_profile::load(PROFILE).expect("профиль");
    assert_eq!(run("https://a.test/", p, &[], LIST), format!("[{AUDIO_IN},{VIDEO_IN},{AUDIO_OUT}]"));
}

/// Свойства каждой записи: `toJSON` пишет пустые строки сам и неверный геттер не заметит.
#[test]
fn attributes() {
    let src = "navigator.mediaDevices.enumerateDevices().then(l => l.map(i => [String(i), i.kind, i.deviceId, i.label, i.groupId]
        .map(v => typeof v === 'string' ? v : 'не строка: ' + v).join('/')).join(' '))";
    assert_eq!(
        run("https://a.test/", profile([2, 1, 3]), &[], src),
        "[object InputDeviceInfo]/audioinput/// [object InputDeviceInfo]/videoinput/// [object MediaDeviceInfo]/audiooutput///"
    );
}

/// Отказ отвечает как отсутствие права; политика документа снимает и выданное.
#[test]
fn denied_and_policy() {
    let want = format!("[{AUDIO_IN},{VIDEO_IN},{AUDIO_OUT}]");
    let all = |s: PermissionState| [("camera", s), ("microphone", s)];
    assert_eq!(run("https://a.test/", profile([2, 2, 2]), &all(PermissionState::Denied), LIST), want);
    assert_eq!(run("https://a.test/policy", profile([2, 2, 2]), &all(PermissionState::Granted), LIST), want);
}

#[test]
fn interfaces() {
    let src = "navigator.mediaDevices.enumerateDevices().then(l => [Array.isArray(l), Object.isFrozen(l), l.map(String).join(),
        l[0] instanceof MediaDeviceInfo, JSON.stringify(l[0].getCapabilities()), 'getCapabilities' in l[2],
        navigator.mediaDevices === navigator.mediaDevices, String(navigator.mediaDevices),
        navigator.mediaDevices.ondevicechange].join('|'))";
    assert_eq!(
        run("https://a.test/", profile([1, 1, 1]), &[], src),
        "true|false|[object InputDeviceInfo],[object InputDeviceInfo],[object MediaDeviceInfo]|true|{}|false|true|[object MediaDevices]|"
    );
    // Каждый ответ — новые объекты.
    let src = "(async () => { const m = navigator.mediaDevices, [a] = await m.enumerateDevices(), [b] = await m.enumerateDevices(); return a === b; })()";
    assert_eq!(run("https://a.test/", profile([1, 1, 1]), &[], src), "false");
}

/// Политика снимает право по своему имени: `camera` — камеру, `microphone` — микрофон и выходы звука.
/// Съёмки этих двух случаев нет: ожидание выведено из `DoCheckPermissionsOnUIThread`
/// (`content/browser/media/media_devices_permission_checker.cc`, Chromium 157.0.8103.78).
#[test]
fn policy_by_name() {
    let granted = [("camera", PermissionState::Granted), ("microphone", PermissionState::Granted)];
    let (audio_in, video_in, audio_out) = ([1, 0, 0], [0, 1, 0], [0, 0, 1]);
    for (path, devices, want) in [
        ("no-camera", audio_in, missing("audioinput")),
        ("no-camera", video_in, format!("[{VIDEO_IN}]")),
        ("no-camera", audio_out, missing("audiooutput")),
        ("no-microphone", audio_in, format!("[{AUDIO_IN}]")),
        ("no-microphone", video_in, missing("videoinput")),
        ("no-microphone", audio_out, format!("[{AUDIO_OUT}]")),
    ] {
        assert_eq!(run(&format!("https://a.test/{path}"), profile(devices), &granted, LIST), want, "{path} {devices:?}");
    }
}

/// Право выдано, а сведений об устройстве в профиле нет: своя ошибка, не ответ Chrome.
fn missing(kind: &str) -> String {
    format!("TypeError: Failed to execute 'enumerateDevices' on 'MediaDevices': Profile error: media.devices has no labels and ids for '{kind}' devices.")
}

/// Право выдано только на камеру: микрофон остаётся пустой записью; сведений о камере в профиле
/// нет — ошибка профиля, а не выдуманное имя. Право на микрофон открывает и выходы звука.
#[test]
fn granted_needs_profile_labels() {
    let camera = [("camera", PermissionState::Granted)];
    let microphone = [("microphone", PermissionState::Granted)];
    assert_eq!(run("https://a.test/", profile([1, 0, 1]), &camera, LIST), format!("[{AUDIO_IN},{AUDIO_OUT}]"));
    assert_eq!(run("https://a.test/", profile([1, 1, 0]), &camera, LIST), missing("videoinput"));
    assert_eq!(run("https://a.test/", profile([0, 1, 1]), &microphone, LIST), missing("audiooutput"));
}

/// Ответ — отдельной задачей: микрозадачи раньше.
#[test]
fn answer_is_a_task() {
    let src = "(async () => { const o = [], p = navigator.mediaDevices.enumerateDevices().then(() => o.push('список'));
        (async () => { for (let i = 0; i < 200; i++) await 0; o.push('микрозадачи'); })(); await p; return o.join(); })()";
    assert_eq!(run("https://a.test/", profile([1, 1, 1]), &[], src), "микрозадачи,список");
}

/// Чьи промис, исключение, массив и запись: страницы или кадра. Кадр снимается до вызова (`before`)
/// либо сразу после него (`after`).
fn realms(call: &str, before: bool, after: bool) -> String {
    let src = format!(
        "(() => {{ const f = document.querySelector('iframe'), w = f.contentWindow, m = w.navigator.mediaDevices, own = m.enumerateDevices,
            F = {{ P: w.Promise, E: w.DOMException, T: w.TypeError, A: w.Array, I: w.MediaDeviceInfo }},
            whose = (v, page, frame) => v instanceof page ? 'страница' : v instanceof frame ? 'кадр' : 'ничей';
        if ({before}) f.remove();
        const p = {call};
        if ({after}) f.remove();
        const answer = p.then(l => [l.length, whose(l, Array, F.A), whose(l[0], MediaDeviceInfo, F.I)].join(),
            e => [e.name, e.message, e.name === 'TypeError' ? whose(e, TypeError, F.T) : whose(e, DOMException, F.E)].join('|'));
        return Promise.race([answer, new Promise(r => setTimeout(r, 2000, 'висит'))]).then(x => whose(p, Promise, F.P) + ': ' + x); }})()"
    );
    run("https://a.test/", profile([1, 1, 1]), &[], &src)
}

#[test]
fn realm_of_the_receiver() {
    let detached = "NotSupportedError|Failed to execute 'enumerateDevices' on 'MediaDevices': Current frame is detached.";
    let illegal = "TypeError|Failed to execute 'enumerateDevices' on 'MediaDevices': Illegal invocation";
    // Одним сравнением: видно каждый неверный случай, а не только первый.
    let got = [
        realms("m.enumerateDevices()", false, false),
        realms("m.enumerateDevices()", true, false),
        realms("m.enumerateDevices()", false, true),
        realms("navigator.mediaDevices.enumerateDevices.call(m)", true, false),
        realms("own.call(navigator.mediaDevices)", true, false),
        realms("own.call({})", false, false),
    ];
    let want = [
        "кадр: 3,кадр,кадр".to_owned(),
        format!("кадр: {detached}|кадр"),
        "кадр: висит".to_owned(),
        format!("страница: {detached}|страница"),
        "страница: 3,страница,страница".to_owned(),
        format!("кадр: {illegal}|кадр"),
    ];
    assert_eq!(got, want);
}

#[test]
fn insecure_context() {
    let src = "['mediaDevices' in navigator, typeof MediaDevices, typeof MediaDeviceInfo, typeof InputDeviceInfo].join()";
    assert_eq!(run("http://a.test/", profile([1, 1, 1]), &[], src), "false,undefined,undefined,function");
}
