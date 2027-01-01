// Copyright 2013 The Chromium Authors (`third_party/blink/renderer/modules/mediastream/
// media_devices.cc`, `media_device_info.cc`, `input_device_info.cc`; `content/browser/renderer_host/
// media/media_devices_manager.cc`, `content/browser/media/media_devices_permission_checker.cc`;
// BSD-3-Clause, см. LICENSE Chromium). Перенос на Rust — Untra (ADR 010 п. 5).
//! `navigator.mediaDevices.enumerateDevices()`: есть ли устройства вида — из `media.devices`
//! профиля. Без права на вид Chrome отдаёт не больше одной записи с пустыми `deviceId`, `label` и
//! `groupId`; имён и id для выданного права в профиле нет — ошибка профиля (долг SPEC).

use crate::event_target::EventTargetImpl;
use crate::permission_overrides::{self, Permission};
use crate::{Dom, Window};
use untra_bindings::{InputDeviceInfoMethods, MediaDeviceInfoMethods, MediaDeviceKind, MediaDevicesMethods, MediaTrackCapabilities, PermissionState};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, JsObject, JsPromise, JsValue, Root, Scope, Trace, TracedPromise, Wrappable, WrapperSlot};
use untra_profile::Profile;

const MICROPHONE: Permission = Permission { key: "microphone", kind: "audioCapture" };
const CAMERA: Permission = Permission { key: "camera", kind: "videoCapture" };
/// Имени в профиле нет (`SpeakerSelection` — experimental): право даёт только автоматизация.
const SPEAKER_SELECTION: Permission = Permission { key: "speaker-selection", kind: "speakerSelection" };

/// Сведения об устройстве, на которое у страницы нет права: строки пусты.
#[derive(Trace)]
pub struct MediaDeviceInfo {
    wrapper: WrapperSlot,
    #[no_trace]
    kind: MediaDeviceKind,
}

impl Wrappable for MediaDeviceInfo {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    /// `MediaDevices::DevicesEnumerated`: вход — `InputDeviceInfo`.
    fn interface_name(&self) -> &'static str {
        match self.kind {
            MediaDeviceKind::Audiooutput => "MediaDeviceInfo",
            MediaDeviceKind::Audioinput | MediaDeviceKind::Videoinput => "InputDeviceInfo",
        }
    }
}

impl MediaDeviceInfoMethods<Dom> for MediaDeviceInfo {
    fn device_id<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        String::new()
    }
    fn kind<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> MediaDeviceKind {
        this.kind
    }
    fn label<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        String::new()
    }
    fn group_id<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        String::new()
    }
    /// Blink `toJSONForBinding`: порядок ключей — свой.
    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        let o = JsObject::object(cx);
        for (key, value) in [("deviceId", ""), ("kind", this.kind.as_str()), ("label", ""), ("groupId", "")] {
            let v = JsValue::string(cx, value);
            let _ = o.create_data_property(cx, key, v);
        }
        o
    }
}

impl InputDeviceInfoMethods<Dom> for MediaDeviceInfo {
    /// Имя пусто (права нет) — словарь без членов.
    fn get_capabilities<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> MediaTrackCapabilities {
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
}

/// `DoCheckPermissionsOnUIThread`: право и политика возможности документа.
fn allowed<'s>(cx: &mut Scope<'s, '_>, profile: &Profile, w: Gc<'s, Window>, p: Permission, feature: &str) -> Fallible<bool> {
    let granted = permission_overrides::state(cx, Some(profile), Some(w), p)?.state() == PermissionState::Granted;
    Ok(granted && crate::permissions_policy::feature_enabled(cx, &w, feature))
}

/// `MediaDevicesManager::OnDevicesEnumeratedAndRanked`: виды в порядке `MediaDeviceType`.
fn enumerate<'s>(cx: &mut Scope<'s, '_>, profile: &Profile, w: Gc<'s, Window>) -> Fallible<Vec<MediaDeviceKind>> {
    let microphone = allowed(cx, profile, w, MICROPHONE, "microphone")?;
    let camera = allowed(cx, profile, w, CAMERA, "camera")?;
    let speaker = microphone || allowed(cx, profile, w, SPEAKER_SELECTION, "speaker-selection").unwrap_or(false);
    let devices = &profile.media.devices;
    let mut out = Vec::new();
    for (kind, count, permitted) in [
        (MediaDeviceKind::Audioinput, devices.audio_inputs, microphone),
        (MediaDeviceKind::Videoinput, devices.video_inputs, camera),
        (MediaDeviceKind::Audiooutput, devices.audio_outputs, speaker),
    ] {
        if count == 0 {
            continue;
        }
        if permitted {
            return Err(Error::Type(format!("Profile error: media.devices has no labels and ids for '{}' devices.", kind.as_str())));
        }
        out.push(kind);
    }
    Ok(out)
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
        let Some(profile) = crate::global::Global::Window(w).profile() else {
            return Err(Error::Type("Profile error: no profile for media.devices.".into()));
        };
        let kinds = enumerate(cx, &profile, w)?;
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
                let mut items = Vec::with_capacity(kinds.len());
                for &kind in &kinds {
                    let info = Gc::new(cx, MediaDeviceInfo { wrapper: WrapperSlot::new(), kind });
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
