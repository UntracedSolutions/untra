//! `Permissions` (`navigator.permissions`) и `PermissionStatus` (Permissions API;
//! Blink `modules/permissions/permissions.cc`, `permission_utils.cc`).
//!
//! `query` разбирает дескриптор как `ParsePermissionDescriptor` (имя — перечисление
//! `PermissionName`, отключённые в Chrome 157 имена и неполные дескрипторы — `TypeError`
//! с текстами Chrome) и исполняет промис задачей цикла (Blink — ответ браузерного процесса).
//! Состояние — [`crate::permission_overrides::state`]: замена автоматизации, иначе профиль
//! (`features.permissions`, ключ — имя JS); имена, которых в профиле нет, — ошибка профиля
//! (умолчаний нет). Статус — `EventTargetImpl` с данными разрешения; `change` наступает, только
//! когда меняются замены.

use crate::Dom;
use crate::event_target::EventTargetImpl;
use crate::permission_overrides::{self, Permission, Query};
use std::sync::Arc;
use untra_bindings::{PermissionState, PermissionStatusMethods, PermissionsMethods};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, JsObject, JsPromise, Root, Scope, Trace, TracedPromise, Wrappable, WrapperSlot};
use untra_profile::Profile;
use untra_url::{Origin, Url};

/// Объект `navigator.permissions`.
#[derive(Trace)]
pub struct Permissions {
    wrapper: WrapperSlot,
    #[no_trace]
    profile: Arc<Profile>,
}

impl Permissions {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, profile: Arc<Profile>) -> Gc<'s, Permissions> {
        Gc::new(cx, Permissions { wrapper: WrapperSlot::new(), profile })
    }
}

impl Wrappable for Permissions {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Permissions"
    }
}

const fn p(name: &'static str, key: &'static str, kind: &'static str) -> Result<Query, &'static str> {
    Ok(Query { name, permission: Permission { key, kind }, requested: None })
}

/// Blink `ParsePermissionDescriptor` для имени `name` (перечисление `PermissionName`);
/// `Err` — текст `TypeError` (имена с выключенным в Chrome 157 признаком).
fn by_name(name: &str) -> Option<Result<Query, &'static str>> {
    Some(match name {
        "geolocation" => p("geolocation", "geolocation", "geolocation"),
        "notifications" | "push" => p("notifications", "notifications", "notifications"),
        "midi" => p("midi", "midi", "midi"),
        "camera" => p("video_capture", "camera", "videoCapture"),
        "microphone" => p("audio_capture", "microphone", "audioCapture"),
        "background-fetch" => p("background_fetch", "background-fetch", "backgroundFetch"),
        "background-sync" => p("background_sync", "background-sync", "backgroundSync"),
        "persistent-storage" => p("durable_storage", "persistent-storage", "durableStorage"),
        "accelerometer" => p("sensors", "accelerometer", "sensors"),
        "gyroscope" => p("sensors", "gyroscope", "sensors"),
        "magnetometer" => p("sensors", "magnetometer", "sensors"),
        "screen-wake-lock" => p("screen_wake_lock", "screen-wake-lock", "wakeLockScreen"),
        "display-capture" => p("display_capture", "display-capture", "displayCapture"),
        "clipboard-read" => p("clipboard_read", "clipboard-read", "clipboardReadWrite"),
        "clipboard-write" => p("clipboard_write", "clipboard-write", "clipboardSanitizedWrite"),
        "payment-handler" => p("payment_handler", "payment-handler", "paymentHandler"),
        "idle-detection" => p("idle_detection", "idle-detection", "idleDetection"),
        "periodic-background-sync" => p("periodic_background_sync", "periodic-background-sync", "periodicBackgroundSync"),
        "storage-access" => p("storage-access", "storage-access", "storageAccess"),
        "window-management" => p("window-management", "window-management", "windowManagement"),
        "local-fonts" => p("local_fonts", "local-fonts", "localFonts"),
        "top-level-storage-access" => p("top-level-storage-access", "top-level-storage-access", "topLevelStorageAccess"),
        "captured-surface-control" => p("captured-surface-control", "captured-surface-control", "capturedSurfaceControl"),
        "keyboard-lock" => p("keyboard-lock", "keyboard-lock", "keyboardLock"),
        "pointer-lock" => p("pointer-lock", "pointer-lock", "pointerLock"),
        "fullscreen" => p("fullscreen", "fullscreen", "automaticFullscreen"),
        "local-network-access" => p("local-network-access", "local-network-access", "localNetworkAccess"),
        "local-network" => p("local-network", "local-network", "localNetwork"),
        "loopback-network" => p("loopback-network", "loopback-network", "loopbackNetwork"),
        "ambient-light-sensor" => Err("GenericSensorExtraClasses flag is not enabled."),
        "nfc" => Err("Web NFC is not enabled."),
        "system-wake-lock" => Err("System Wake Lock is not enabled."),
        "speaker-selection" => Err("The Speaker Selection API is not enabled."),
        "web-app-installation" => Err("The Web App Install API is not enabled."),
        "geolocation-approximate" => Err("Permission API support for approximate geolocation is not enabled."),
        _ => return None,
    })
}

const MEMBER: &str = "Failed to read the 'name' property from 'PermissionDescriptor'";

/// Член словаря `m` объекта `o`: `None` — `undefined`.
fn member<'s>(cx: &mut Scope<'s, '_>, o: JsObject<'s>, m: &str) -> Fallible<Option<untra_js::JsValue<'s>>> {
    let v = o.get(cx, m).map_err(|e| Error::value(cx, e))?;
    Ok((!v.is_undefined()).then_some(v))
}

/// Член `name` словаря `PermissionDescriptor` — перечисление `PermissionName`.
fn read_name<'s>(cx: &mut Scope<'s, '_>, d: JsObject<'s>) -> Fallible<(String, Result<Query, &'static str>)> {
    let Some(v) = member(cx, d, "name")? else {
        return Err(Error::Type(format!("{MEMBER}: Required member is undefined.")));
    };
    let name = v.to_string(cx).map_err(|e| Error::value(cx, e))?;
    match by_name(&name) {
        Some(found) => Ok((name, found)),
        None => Err(Error::Type(format!("{MEMBER}: The provided value '{name}' is not a valid enum value of type PermissionName."))),
    }
}

/// Второе преобразование того же дескриптора: `name` читается и проверяется, значение не нужно.
fn reread_name<'s>(cx: &mut Scope<'s, '_>, d: JsObject<'s>) -> Fallible<()> {
    read_name(cx, d).map(drop)
}

/// Член `m` типа `boolean`, по умолчанию `false`.
fn flag<'s>(cx: &mut Scope<'s, '_>, d: JsObject<'s>, m: &str) -> Fallible<bool> {
    Ok(member(cx, d, m)?.is_some_and(|v| untra_bindings::to_boolean(cx, v)))
}

/// Blink `ParsePermissionDescriptor`. У имён со своим словарём дескриптор преобразуется второй раз:
/// `name` унаследован и читается (и проверяется) заново раньше своих членов, а выбор права — по
/// первому чтению.
fn parse<'s>(cx: &mut Scope<'s, '_>, d: JsObject<'s>) -> Fallible<Query> {
    let (name, found) = read_name(cx, d)?;
    let mut query = found.map_err(|m| Error::Type(m.into()))?;
    match name.as_str() {
        // Blink: `sysex:true` — отдельное разрешение MIDI_SYSEX, `panTiltZoom:true` — VIDEO_CAPTURE_PTZ;
        // имя `PermissionStatus.name` остаётся прежним.
        "midi" => {
            reread_name(cx, d)?;
            if flag(cx, d, "sysex")? {
                query.permission = Permission { key: "midi-sysex", kind: "midiSysex" };
            }
        }
        "camera" => {
            reread_name(cx, d)?;
            if flag(cx, d, "panTiltZoom")? {
                query.permission = Permission { key: "camera-ptz", kind: "cameraPanTiltZoom" };
            }
        }
        // Запись без санитарной обработки или без жеста — право чтения и записи, то же, что у
        // `clipboard-read` (Blink permission_utils.cc:367-389: члены читаются у обоих имён).
        "clipboard-read" | "clipboard-write" => {
            reread_name(cx, d)?;
            let gesture = flag(cx, d, "allowWithoutGesture")?;
            let raw = flag(cx, d, "allowWithoutSanitization")?;
            if gesture || raw {
                query.permission = Permission { key: "clipboard-read", kind: "clipboardReadWrite" };
            }
        }
        "push" => {
            reread_name(cx, d)?;
            if !flag(cx, d, "userVisibleOnly")? {
                return Err(Error::Dom {
                    name: "NotSupportedError",
                    message: "Push Permission without userVisibleOnly:true isn't supported yet.".into(),
                });
            }
        }
        "fullscreen" => {
            reread_name(cx, d)?;
            if !flag(cx, d, "allowWithoutGesture")? {
                return Err(Error::Type("Fullscreen Permission only supports allowWithoutGesture:true.".into()));
            }
        }
        // `requestedOrigin` по умолчанию — пустая строка, негодный URL.
        "top-level-storage-access" => {
            reread_name(cx, d)?;
            let origin = match member(cx, d, "requestedOrigin")? {
                Some(v) => v.to_string(cx).map_err(|e| Error::value(cx, e))?,
                None => String::new(),
            };
            let url = Url::parse(&origin);
            if !url.is_valid() {
                return Err(Error::Type("The requested origin is invalid.".into()));
            }
            query.requested = Some(Origin::from_url(&url));
        }
        _ => {}
    }
    Ok(query)
}

/// Промис запроса до задачи, которая его исполнит.
#[derive(Trace)]
struct Pending {
    promise: TracedPromise,
}

impl PermissionsMethods<Dom> for Permissions {
    /// Permissions §query: ответ берётся сразу, статус создаёт отдельная задача, которая и исполняет
    /// промис.
    fn query<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, permission: JsObject<'s>) -> Fallible<JsPromise<'s>> {
        let query = parse(cx, permission)?;
        let window = crate::node::current_window(cx);
        let answer = query.answer(cx, Some(&this.profile), window)?;
        let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
        let pending = Gc::new(cx, Pending { promise: TracedPromise::empty() });
        pending.promise.set(cx, Some(promise));
        let pending = Root::new(pending);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let status = permission_overrides::listen(cx, &query, answer);
            let promise = pending.get(cx).promise.get(cx).expect("промис");
            let v = untra_js::to_js(cx, status).into();
            promise.resolve(cx, v)
        });
        Ok(promise)
    }
}

impl PermissionStatusMethods<Dom> for EventTargetImpl {
    fn name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.permission.get(cx).map(|l| l.name.to_owned()).unwrap_or_default()
    }
    fn state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> PermissionState {
        this.permission.get(cx).map_or(PermissionState::Prompt, |l| l.state.get())
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        crate::events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        crate::events::set_event_handler(cx, &this.listeners, name, value);
    }
}
