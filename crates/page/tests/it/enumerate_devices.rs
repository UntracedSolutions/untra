#![forbid(unsafe_code)]
//! `navigator.mediaDevices.enumerateDevices()`: `media.devices` профиля → ответ странице (Blink `modules/mediastream/media_devices.cc`,
//! `content/.../media_devices_manager.cc`; WPT `mediacapture-streams/MediaDevices-enumerateDevices.https.html`).
//! Ожидания без права — съёмка Chrome 157: profile-devices/{настоящие,поддельные}-1.txt;
//! с правом — исходник Chromium 157.0.8103.78 (указан у тестов), имена и id устройств вымышлены.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};
use untra_profile::types::{MediaDevice, MediaDeviceKind, MediaDevices, OsFamily, PermissionState};

const PROFILE: &str = include_str!("../../../profile/examples/windows-x64-chrome157-nogpu.json");

/// Документ с кадром; политика — у `/policy`, `/no-camera` и `/no-microphone`. `/frames` собирает в
/// `got` ответы кадров `/child` по источнику и запросу их URL; `/nested` — кадр `a.test` внутри себя.
struct Doc;

const FRAMES: &str = "<!DOCTYPE html><script>const got = {}; onmessage = e => got[e.data[0]] = e.data[1];</script>
    <iframe src='https://a.test/child?1'></iframe><iframe src='https://a.test/child?2'></iframe>
    <iframe src='https://b.test/child?allow' allow='camera; microphone'></iframe>
    <iframe src='https://b.test/child?camera' allow='camera'></iframe>
    <iframe src='https://b.test/child?none'></iframe>
    <iframe src='https://b.test/nested' allow='camera; microphone'></iframe>
    <iframe src='https://a.test/child?sandbox1' sandbox='allow-scripts' allow='camera *; microphone *'></iframe>
    <iframe src='https://a.test/child?sandbox2' sandbox='allow-scripts' allow='camera *; microphone *'></iframe>";
const NESTED: &str = "<!DOCTYPE html><iframe src='https://a.test/child?nested' allow='camera; microphone'></iframe>";
const CHILD: &str = "<!DOCTYPE html><script>navigator.mediaDevices.enumerateDevices()
    .then(l => top.postMessage([location.host + location.search, l.map(i => i.toJSON())], '*'))</script>";

impl ResourceLoader for Doc {
    fn start(&self, request: Request, reply: Reply) {
        let policy = match request.url.path() {
            "/policy" => Some("camera=(), microphone=()"),
            "/no-camera" => Some("camera=()"),
            "/no-microphone" => Some("microphone=()"),
            _ => None,
        };
        let body = match request.url.path() {
            "/frames" => FRAMES,
            "/nested" => NESTED,
            "/child" => CHILD,
            _ => "<!DOCTYPE html><body><iframe srcdoc=x></iframe>",
        };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: policy.map(|v| ("Permissions-Policy".into(), v.into())).into_iter().collect(),
            body: body.as_bytes().to_vec(),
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

/// Микрофон с записями `default` и `communications`, две камеры (у второй нет группы), выход звука.
/// Порядок видов в списке — не порядок ответа.
fn listed(salt: Option<&str>) -> untra_profile::Profile {
    let device = |kind, label: &str, device_id: &str, group_id: &str| MediaDevice {
        kind,
        label: label.into(),
        device_id: device_id.into(),
        group_id: group_id.into(),
    };
    let mut p = profile([3, 2, 1]);
    p.media.devices.list = Some(vec![
        device(MediaDeviceKind::AudioOutput, "Колонки", "out-raw", "card"),
        device(MediaDeviceKind::AudioInput, "Default - Микрофон", "default", "card"),
        device(MediaDeviceKind::AudioInput, "Communications - Микрофон", "communications", "card"),
        device(MediaDeviceKind::AudioInput, "Микрофон", "mic-raw", "card"),
        device(MediaDeviceKind::VideoInput, "Камера Б", "cam-raw", "cam-raw"),
        device(MediaDeviceKind::VideoInput, "Камера А", "cam-2", ""),
    ]);
    p.media.devices.salt = salt.map(Into::into);
    p
}

const CAMERA: [(&str, PermissionState); 1] = [("camera", PermissionState::Granted)];
const MICROPHONE: [(&str, PermissionState); 1] = [("microphone", PermissionState::Granted)];
const BOTH: [(&str, PermissionState); 2] = [CAMERA[0], MICROPHONE[0]];
const LABELS: &str = "navigator.mediaDevices.enumerateDevices().then(l => l.map(i => i.kind + ':' + i.label).join('|'), String)";

/// Политика снимает право по своему имени: `camera` — камеру, `microphone` — микрофон и выходы звука.
/// Съёмки этих двух случаев нет: ожидание выведено из `DoCheckPermissionsOnUIThread`
/// (`content/browser/media/media_devices_permission_checker.cc`, Chromium 157.0.8103.78).
#[test]
fn policy_by_name() {
    let no_camera =
        "audioinput:Default - Микрофон|audioinput:Communications - Микрофон|audioinput:Микрофон|videoinput:|audiooutput:Колонки";
    assert_eq!(run("https://a.test/no-camera", listed(None), &BOTH, LABELS), no_camera);
    let no_microphone = "audioinput:|videoinput:Камера Б|videoinput:Камера А|audiooutput:";
    assert_eq!(run("https://a.test/no-microphone", listed(None), &BOTH, LABELS), no_microphone);
}

/// Право на вид открывает все его записи в порядке списка, остальные виды — одна пустая запись;
/// микрофон открывает и выходы звука (`MediaDevicesManager::OnDevicesEnumeratedAndRanked`).
#[test]
fn granted_devices() {
    for (states, want) in [
        (&BOTH[..0], "audioinput:|videoinput:|audiooutput:"),
        (&CAMERA[..], "audioinput:|videoinput:Камера Б|videoinput:Камера А|audiooutput:"),
        (
            &MICROPHONE[..],
            "audioinput:Default - Микрофон|audioinput:Communications - Микрофон|audioinput:Микрофон|videoinput:|audiooutput:Колонки",
        ),
        (
            &BOTH[..],
            "audioinput:Default - Микрофон|audioinput:Communications - Микрофон|audioinput:Микрофон|videoinput:Камера Б|videoinput:Камера А|audiooutput:Колонки",
        ),
    ] {
        assert_eq!(run("https://a.test/", listed(Some("соль-1")), states, LABELS), want, "{states:?}");
    }
}

/// `GetHMACForRawMediaDeviceID` (`content/browser/media/media_devices_util.cc`): ожидания посчитаны
/// отдельно — HMAC-SHA256, ключ `https://a.test`, данные — id, соль профиля и ключ хранения
/// `https://a.test https//a.test same-site`. Имена `default` и `communications` не хешируются.
#[test]
fn device_ids_are_hashed() {
    let src = "navigator.mediaDevices.enumerateDevices().then(l => l.slice(0, 4).map(i => i.deviceId).join())";
    for (salt, mic, cam) in [
        (
            Some("соль-1"),
            "7954d8c54c8059279a2d974ecd4bb9bf575927bd8efbc955c214f9a67e0f410c",
            "16ddaffb0b9bc43a2abe736241b0cb87ee5921c9d3770ab43ad8bc39ca6583ed",
        ),
        (
            None,
            "818d95ba178d26aba81f241d502e78a28ae3701fd56446471f910aaaeeebad92",
            "0ce871a945856df64d12e322999a5a959d8493b29b9db8bce9f3b44e591a6460",
        ),
    ] {
        assert_eq!(run("https://a.test/", listed(salt), &BOTH, src), format!("default,communications,{mic},{cam}"), "{salt:?}");
    }
}

/// Группа общая у записей одной карты и не равна id, даже когда исходные строки совпали (у камеры);
/// пустая остаётся пустой.
#[test]
fn group_ids() {
    let src = "navigator.mediaDevices.enumerateDevices().then(l => { const g = l.map(i => i.groupId), hex = v => /^[0-9a-f]{64}$/.test(v);
        return [hex(g[0]), g[0] === g[1] && g[1] === g[2] && g[2] === g[5], hex(g[3]), g[3] !== g[0], g[3] !== l[3].deviceId, g[4] === ''].join(); })";
    assert_eq!(run("https://a.test/", listed(Some("соль-1")), &BOTH, src), "true,true,true,true,true,true");
}

/// Повторный вызов — те же строки. Новая загрузка — те же `deviceId`, но другой `groupId`: его соль
/// Chrome меняет каждой навигацией (`RenderFrameHostImpl::media_device_id_salt_base_`).
#[test]
fn ids_between_calls_and_loads() {
    let src = "(async () => { const f = async () => JSON.stringify(await navigator.mediaDevices.enumerateDevices()), a = await f(); return a === await f(); })()";
    assert_eq!(run("https://a.test/", listed(Some("соль-1")), &BOTH, src), "true");
    let load = |src: &str| run("https://a.test/", listed(Some("соль-1")), &BOTH, src);
    let ids = "navigator.mediaDevices.enumerateDevices().then(l => l.map(i => i.deviceId).join())";
    assert_eq!(load(ids), load(ids));
    let groups = "navigator.mediaDevices.enumerateDevices().then(l => l[0].groupId)";
    assert_ne!(load(groups), load(groups));
}

/// Документ своего источника занимает окно начального `about:blank`: объекты окна те же, `groupId` новый.
#[test]
fn group_changes_with_document_in_the_same_window() {
    let src = "(async () => {
        const f = document.createElement('iframe'); document.body.append(f);
        const n = f.contentWindow.navigator, ids = async () => (await n.mediaDevices.enumerateDevices())[0];
        const a = await ids(), loaded = new Promise(r => f.onload = r);
        f.src = '/x'; await loaded;
        const b = await ids();
        return [f.contentWindow.navigator === n, a.deviceId === b.deviceId, a.groupId !== b.groupId].join(); })()";
    assert_eq!(run("https://a.test/", listed(Some("соль-1")), &BOTH, src), "true,true,true");
}

/// Кадры: право у чужого источника — только по `allow`, у `camera` без `microphone` — только камера.
/// `deviceId` — общий у документов одного источника; у другого источника, у своего источника внутри
/// чужого сайта и у каждого непрозрачного — другой. `groupId` у каждого документа свой.
#[test]
fn frames() {
    let labels = "Object.keys(got).sort().map(k => k + '=' + got[k].filter(i => i.label).length).join()";
    assert_eq!(
        run("https://a.test/frames", listed(Some("соль-1")), &BOTH, labels),
        "a.test?1=6,a.test?2=6,a.test?nested=6,a.test?sandbox1=6,a.test?sandbox2=6,b.test?allow=6,b.test?camera=2,b.test?none=0"
    );
    let ids = "navigator.mediaDevices.enumerateDevices().then(l => {
        const mic = k => got[k][2], own = l[2], all = ['a.test?1', 'b.test?allow', 'a.test?nested', 'a.test?sandbox1', 'a.test?sandbox2'];
        return [own.deviceId === mic('a.test?1').deviceId, own.deviceId === mic('a.test?2').deviceId,
            new Set(all.map(k => mic(k).deviceId)).size,
            new Set([own.groupId, mic('a.test?2').groupId, ...all.map(k => mic(k).groupId)]).size].join(); })";
    assert_eq!(run("https://a.test/frames", listed(Some("соль-1")), &BOTH, ids), "true,true,5,7");
}

/// Списка в профиле нет: вид с правом пропущен, без права — пустая запись по счётчику. Так отвечает
/// Chrome, когда устройства вида не перечислились (`MediaDevicesManager::VideoInputDevicesEnumerated`).
/// Текста о профиле страница не видит.
#[test]
fn granted_without_list() {
    for (states, want) in
        [(&CAMERA[..], format!("[{AUDIO_IN},{AUDIO_OUT}]")), (&MICROPHONE[..], format!("[{VIDEO_IN}]")), (&BOTH[..], "[]".to_owned())]
    {
        assert_eq!(run("https://a.test/", profile([1, 1, 1]), states, LIST), want, "{states:?}");
    }
}

/// Права в профиле нет вовсе — ответ как без решения пользователя (`prompt`), а не ошибка профиля.
#[test]
fn permission_missing_in_profile() {
    let mut p = listed(None);
    p.features.permissions.retain(|p| p.name != "camera" && p.name != "microphone");
    assert_eq!(run("https://a.test/", p, &[], LIST), format!("[{AUDIO_IN},{VIDEO_IN},{AUDIO_OUT}]"));
}

/// Список главнее счётчиков и без права: вида, которого в нём нет, нет и в ответе.
#[test]
fn list_over_counters() {
    let mut p = profile([1, 1, 0]);
    p.media.devices.list =
        listed(None).media.devices.list.map(|l| l.into_iter().filter(|d| d.kind != MediaDeviceKind::VideoInput).collect());
    assert_eq!(run("https://a.test/", p, &[], LIST), format!("[{AUDIO_IN},{AUDIO_OUT}]"));
    let mut p = profile([1, 1, 1]);
    p.media.devices.list = Some(vec![]);
    assert_eq!(run("https://a.test/", p, &BOTH, LIST), "[]");
}

/// `InputDeviceInfo::getCapabilities` при праве (`input_device_info.cc`). Буфер микрофона —
/// период 10 мс на Windows (обычный у WASAPI, не снято) и `AudioManagerPulse` на Linux, форматы камеры —
/// `kFallbackVideoResolutions` и `kFallbackVideoFrameRates`; `all` — только Windows 11.
#[test]
fn capabilities() {
    let src = "navigator.mediaDevices.enumerateDevices().then(l => [l[2], l.find(i => i.kind === 'videoinput')].map(i => {
        const c = i.getCapabilities(), same = c.deviceId === i.deviceId && c.groupId === i.groupId;
        delete c.deviceId; delete c.groupId;
        return same + JSON.stringify(Object.fromEntries(Object.entries(c).sort(([a], [b]) => a < b ? -1 : 1))); }).join('\\n'))";
    let mic = |echo: &str, latency: &str| {
        format!(
            r#"true{{"autoGainControl":[true,false],"channelCount":{{"max":2,"min":1}},"echoCancellation":[true,false,"remote-only"{echo}],"latency":{{"max":{latency},"min":0}},"noiseSuppression":[true,false],"sampleRate":{{"max":48000,"min":48000}},"sampleSize":{{"max":16,"min":16}},"voiceIsolation":[false]}}"#
        )
    };
    let cam = r#"true{"aspectRatio":{"max":1920,"min":0.000925925925925926},"facingMode":[],"frameRate":{"max":60,"min":1},"height":{"max":1080,"min":1},"resizeMode":["none","crop-and-scale"],"width":{"max":1920,"min":1}}"#;
    let with = |family, version: &str| {
        let mut p = listed(None);
        p.meta.os.family = family;
        p.net.client_hints.platform_version = version.into();
        run("https://a.test/", p, &BOTH, src)
    };
    assert_eq!(with(OsFamily::Windows, "19.0.0"), format!("{}\n{cam}", mic(r#","all""#, "0.01")));
    assert_eq!(with(OsFamily::Windows, "10.0.0"), format!("{}\n{cam}", mic("", "0.01")));
    assert_eq!(with(OsFamily::Linux, "6.8.0"), format!("{}\n{cam}", mic("", "0.021333")));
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
