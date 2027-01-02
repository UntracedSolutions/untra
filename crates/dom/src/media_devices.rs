// Copyright 2013 The Chromium Authors (`third_party/blink/renderer/modules/mediastream/
// media_devices.cc`, `media_device_info.cc`, `input_device_info.cc`; `content/browser/renderer_host/
// media/media_devices_manager.cc`, `content/browser/media/media_devices_permission_checker.cc`;
// BSD-3-Clause, см. LICENSE Chromium). Перенос на Rust — Untra (ADR 010 п. 5).
//! `navigator.mediaDevices.enumerateDevices()`: устройства — из `media.devices` профиля: список
//! `list`, без него — счётчики. Без права на вид Chrome отдаёт не больше одной записи с пустыми
//! `deviceId`, `label` и `groupId`, с правом — все записи вида: имя как есть, id — хеш ([`Salts`]).

use crate::event_target::EventTargetImpl;
use crate::permission_overrides::{self, Permission};
use crate::{Dom, Window};
use untra_bindings::{
    BooleanOrString, DoubleRange, InputDeviceInfoMethods, LongRange, MediaDeviceInfoMethods, MediaDeviceKind, MediaDevicesMethods,
    MediaTrackCapabilities, PermissionState,
};
use untra_crypto::{Algorithm, Hash, KeyData, OpParams, Usage};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, JsObject, JsPromise, JsValue, Root, Scope, Trace, TracedPromise, Wrappable, WrapperSlot};
use untra_profile::Profile;
use untra_profile::types::{MediaDevice, MediaDeviceKind as Listed, OsFamily};

const MICROPHONE: Permission = Permission { key: "microphone", kind: "audioCapture" };
const CAMERA: Permission = Permission { key: "camera", kind: "videoCapture" };
/// Имени в профиле нет (`SpeakerSelection` — experimental): право даёт только автоматизация.
const SPEAKER_SELECTION: Permission = Permission { key: "speaker-selection", kind: "speakerSelection" };

/// Запись ответа (`blink::WebMediaDeviceInfo` после `TranslateMediaDeviceInfo`).
struct Device {
    kind: MediaDeviceKind,
    device_id: String,
    label: String,
    group_id: String,
    audio: AudioInput,
}

/// Параметры входа звука в [`Device`], от которых зависит `getCapabilities()`.
#[derive(Clone, Copy)]
struct AudioInput {
    /// Кадров в буфере.
    frames: u32,
    /// Эхо всей системы вычитается (`media::IsSystemLoopbackAsAecReferenceEnabled`).
    system_echo: bool,
}

impl AudioInput {
    /// Параметров входа в профиле нет: стерео, 48000 Гц и буфер исправного устройства. Windows — период
    /// движка звука (`GetSharedModeEnginePeriod`, `core_audio_util_win.cc`), 10 мс — обычный у WASAPI, не
    /// снято; `kFallbackBufferSize` Chrome берёт, только когда устройство не ответило. Linux —
    /// `kDefaultInputBufferSize` (`AudioManagerPulse`, `AudioManagerAlsa`).
    /// Вычитание эха системы — Windows 11 (`IsWindowsProcessLoopbackCaptureSupported`): старшее число
    /// `Sec-CH-UA-Platform-Version` от 13.
    fn of(profile: &Profile) -> AudioInput {
        match profile.meta.os.family {
            OsFamily::Windows => {
                let major = profile.net.client_hints.platform_version.split('.').next().and_then(|v| v.parse::<u32>().ok());
                AudioInput { frames: 480, system_echo: major.is_some_and(|v| v >= 13) }
            }
            OsFamily::Linux => AudioInput { frames: 1024, system_echo: false },
        }
    }
}

/// Сведения об устройстве; без права строки пусты.
#[derive(Trace)]
pub struct MediaDeviceInfo {
    wrapper: WrapperSlot,
    #[no_trace]
    device: Device,
}

impl Wrappable for MediaDeviceInfo {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    /// `MediaDevices::DevicesEnumerated`: вход — `InputDeviceInfo`.
    fn interface_name(&self) -> &'static str {
        match self.device.kind {
            MediaDeviceKind::Audiooutput => "MediaDeviceInfo",
            MediaDeviceKind::Audioinput | MediaDeviceKind::Videoinput => "InputDeviceInfo",
        }
    }
}

impl MediaDeviceInfoMethods<Dom> for MediaDeviceInfo {
    fn device_id<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.device.device_id.clone()
    }
    fn kind<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> MediaDeviceKind {
        this.device.kind
    }
    fn label<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.device.label.clone()
    }
    fn group_id<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.device.group_id.clone()
    }
    /// Blink `toJSONForBinding`: порядок ключей — свой.
    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        let o = JsObject::object(cx);
        let d = &this.device;
        for (key, value) in [("deviceId", &*d.device_id), ("kind", d.kind.as_str()), ("label", &*d.label), ("groupId", &*d.group_id)] {
            let v = JsValue::string(cx, value);
            let _ = o.create_data_property(cx, key, v);
        }
        o
    }
}

impl InputDeviceInfoMethods<Dom> for MediaDeviceInfo {
    /// Имя пусто (права нет) — словарь без членов. Размеры и частота кадров камеры — запасной список
    /// Chrome для устройства без форматов (`kFallbackVideoResolutions`, `kFallbackVideoFrameRates`):
    /// форматов и стороны камеры в профиле нет.
    fn get_capabilities<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> MediaTrackCapabilities {
        let d = &this.device;
        if d.label.is_empty() {
            return no_capabilities();
        }
        let own = MediaTrackCapabilities { device_id: Some(d.device_id.clone()), group_id: Some(d.group_id.clone()), ..no_capabilities() };
        let long = |min, max| Some(LongRange { max: Some(max), min: Some(min) });
        let double = |min, max| Some(DoubleRange { max: Some(max), min: Some(min) });
        if d.kind == MediaDeviceKind::Videoinput {
            return MediaTrackCapabilities {
                width: long(1, 1920),
                height: long(1, 1080),
                aspect_ratio: double(1.0 / 1080.0, 1920.0),
                frame_rate: double(1.0, 60.0),
                facing_mode: Some(Vec::new()),
                resize_mode: Some(vec!["none".into(), "crop-and-scale".into()]),
                ..own
            };
        }
        let mut echo = vec![BooleanOrString::Boolean(true), BooleanOrString::Boolean(false), BooleanOrString::String("remote-only".into())];
        if d.audio.system_echo {
            echo.push(BooleanOrString::String("all".into()));
        }
        // `AudioParameters::GetBufferDuration` — целые микросекунды; нижняя граница —
        // `kFallbackAudioLatencyMs / 1000` в целых числах, то есть 0.
        let latency = f64::from(d.audio.frames * 1000 / 48) / 1e6;
        MediaTrackCapabilities {
            echo_cancellation: Some(echo),
            auto_gain_control: Some(vec![true, false]),
            noise_suppression: Some(vec![true, false]),
            voice_isolation: Some(vec![false]),
            sample_size: long(16, 16),
            channel_count: long(1, 2),
            sample_rate: long(48_000, 48_000),
            latency: double(0.0, latency),
            ..own
        }
    }
}

fn no_capabilities() -> MediaTrackCapabilities {
    MediaTrackCapabilities {
        width: None,
        height: None,
        aspect_ratio: None,
        frame_rate: None,
        facing_mode: None,
        resize_mode: None,
        echo_cancellation: None,
        auto_gain_control: None,
        noise_suppression: None,
        voice_isolation: None,
        restrict_own_audio: None,
        sample_size: None,
        channel_count: None,
        sample_rate: None,
        latency: None,
        device_id: None,
        group_id: None,
        white_balance_mode: None,
        exposure_mode: None,
        focus_mode: None,
        exposure_compensation: None,
        exposure_time: None,
        color_temperature: None,
        iso: None,
        brightness: None,
        contrast: None,
        saturation: None,
        sharpness: None,
        focus_distance: None,
        pan: None,
        tilt: None,
        zoom: None,
        torch: None,
        display_surface: None,
    }
}

/// `DoCheckPermissionsOnUIThread`: право и политика возможности документа. Права в профиле нет —
/// не выдано: в Chrome состояние без решения пользователя — `prompt`.
fn allowed<'s>(cx: &mut Scope<'s, '_>, profile: &Profile, w: Gc<'s, Window>, p: Permission, feature: &str) -> bool {
    let granted = permission_overrides::state(cx, Some(profile), Some(w), p).is_ok_and(|a| a.state() == PermissionState::Granted);
    granted && crate::permissions_policy::feature_enabled(cx, &w, feature)
}

/// Соли и источник документа (`MediaDeviceSaltAndOrigin`).
struct Salts {
    origin: String,
    device: String,
    group: String,
}

impl Salts {
    /// `GetMediaDeviceSaltAndOrigin` и `GotSalt`. Соль `deviceId` — своя у ключа хранения
    /// (`ContentBrowserClient::GetMediaDeviceIDSalt`): соль профиля и ключ, поэтому id одни и те же
    /// между загрузками, а у кадра чужого сайта — не те, что у его источника на верхнем уровне.
    /// Соль `groupId` — ещё и своя у документа: Chrome берёт её случайной на каждую навигацию
    /// (`media_device_id_salt_base_`), это его случайность, не профиля. Непрозрачному источнику
    /// хранить соль негде — его `deviceId` тоже живут один документ.
    fn of<'s>(cx: &mut Scope<'s, '_>, salt: &str, w: Gc<'s, Window>) -> Salts {
        let extras = Window::ensure_extras(w, cx);
        let document = extras.media_salt.borrow_mut().get_or_insert_with(|| hex(&crate::crypto::random_bytes(16))).clone();
        let stored = format!("{salt}{}", crate::broadcast_channel::window_key(cx, w));
        let group = format!("{stored}{document}group_id");
        let device = if w.opaque(cx).is_some() { format!("{stored}{document}") } else { stored };
        Salts { origin: w.origin_text(cx), device, group }
    }

    /// `GetHMACForRawMediaDeviceID`: HMAC-SHA256 с ключом-источником от исходного id и соли.
    fn hash(&self, raw: &str, salt: &str) -> String {
        if matches!(raw, "" | "default" | "communications") {
            return raw.to_owned();
        }
        let hmac = Algorithm::Hmac { hash: Hash::Sha256, length: None };
        let key = untra_crypto::import_key(&KeyData::Raw(self.origin.as_bytes().to_vec()), &hmac, false, &[Usage::Sign]);
        let mac = key.and_then(|key| untra_crypto::sign(&OpParams::Hmac, &key, format!("{raw}{salt}").as_bytes()));
        hex(&mac.expect("ключ HMAC — непустой источник"))
    }

    /// `TranslateMediaDeviceInfo` при выданном праве.
    fn translate(&self, kind: MediaDeviceKind, d: &MediaDevice, audio: AudioInput) -> Device {
        Device {
            kind,
            device_id: self.hash(&d.device_id, &self.device),
            label: d.label.clone(),
            group_id: self.hash(&d.group_id, &self.group),
            audio,
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `MediaDevicesManager::OnDevicesEnumeratedAndRanked`: виды в порядке `MediaDeviceType`, внутри
/// вида — порядок списка профиля.
///
/// Право выдано, счётчик больше нуля, а списка нет: имена взять неоткуда, вид пропускается. Так же
/// отвечает Chrome, когда право выдано, а перечислить устройства вида не вышло
/// (`VideoInputDevicesEnumerated` с ошибкой — пустой снимок) или их отключили; пустая запись при
/// выданном праве у него невозможна. О нехватке сообщают правило `media-devices` и журнал.
fn enumerate<'s>(cx: &mut Scope<'s, '_>, profile: &Profile, w: Gc<'s, Window>) -> Vec<Device> {
    let microphone = allowed(cx, profile, w, MICROPHONE, "microphone");
    let camera = allowed(cx, profile, w, CAMERA, "camera");
    let speaker = microphone || allowed(cx, profile, w, SPEAKER_SELECTION, "speaker-selection");
    let devices = &profile.media.devices;
    let audio = AudioInput::of(profile);
    let salts = if devices.list.is_some() && (speaker || camera) {
        Some(Salts::of(cx, devices.salt.as_deref().unwrap_or_default(), w))
    } else {
        None
    };
    let hidden = |kind| Device { kind, device_id: String::new(), label: String::new(), group_id: String::new(), audio };
    let mut out = Vec::new();
    for (kind, listed, count, permitted) in [
        (MediaDeviceKind::Audioinput, Listed::AudioInput, devices.audio_inputs, microphone),
        (MediaDeviceKind::Videoinput, Listed::VideoInput, devices.video_inputs, camera),
        (MediaDeviceKind::Audiooutput, Listed::AudioOutput, devices.audio_outputs, speaker),
    ] {
        let Some(list) = &devices.list else {
            match (count, permitted) {
                (0, _) => {}
                (_, true) => report_missing_list(),
                (_, false) => out.push(hidden(kind)),
            }
            continue;
        };
        let mut own = list.iter().filter(|d| d.kind == listed);
        match &salts {
            Some(salts) if permitted => out.extend(own.map(|d| salts.translate(kind, d, audio))),
            _ => out.extend(own.next().map(|_| hidden(kind))),
        }
    }
    out
}

/// Раз за процесс: страница может спрашивать устройства часто.
fn report_missing_list() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| eprintln!("untra: media.devices.list is not set in the profile: granted devices are not shown to the page"));
}

/// Промис до ответа браузерного процесса.
#[derive(Trace)]
struct Pending {
    promise: TracedPromise,
}

impl MediaDevicesMethods<Dom> for EventTargetImpl {
    /// Окно, промис и ответ — realm получателя (`ScriptState::ForRelevantRealm`), отказ — текущего.
    fn enumerate_devices<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        let wrapper = untra_js::to_js(cx, this);
        let window = untra_js::creation_global(cx, wrapper).and_then(|g| g.downcast::<Window>()).filter(|w| !w.is_closed(cx));
        let detached = || crate::node::dom_err("NotSupportedError", "Current frame is detached.");
        let w = window.ok_or_else(detached)?;
        // Без профиля устройств нет.
        let devices = crate::global::Global::Window(w).profile().map_or_else(Vec::new, |profile| enumerate(cx, &profile, w));
        untra_js::with_context_of(cx, wrapper, |cx| {
            let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
            let pending = Gc::new(cx, Pending { promise: TracedPromise::empty() });
            pending.promise.set(cx, Some(promise));
            let pending = Root::new(pending);
            post_task(cx, TaskSource::DomManipulation, move |cx| {
                if crate::node::current_window(cx).is_none_or(|w| w.is_closed(cx)) {
                    return Ok(());
                }
                let promise = pending.get(cx).promise.get(cx).expect("промис");
                let mut items = Vec::with_capacity(devices.len());
                for device in devices {
                    let info = Gc::new(cx, MediaDeviceInfo { wrapper: WrapperSlot::new(), device });
                    items.push(untra_js::to_js(cx, info).into());
                }
                let list = JsObject::array(cx, &items);
                promise.resolve(cx, list.into())
            });
            Ok(promise)
        })
        .unwrap_or_else(|| Err(detached()))
    }
    /// Состав устройств профиля не меняется: `devicechange` не наступает.
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        crate::events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        crate::events::set_event_handler(cx, &this.listeners, name, value);
    }
}
