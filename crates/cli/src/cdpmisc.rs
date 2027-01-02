//! Малые команды CDP, которыми клиенты (Playwright `newContext`/`newPage`, Puppeteer `newPage`) начинают сессию:
//! `Security.setIgnoreCertificateErrors`, `Page.setBypassCSP`, `Page.setFontFamilies`, `Page.bringToFront`,
//! `Page.stopLoading`, `Page.setInterceptFileChooserDialog`, `Performance.enable/disable/getMetrics`, `Audits.enable/disable`, `Network.clearBrowserCache`,
//! `Network.setBypassServiceWorker`, `Network.emulateNetworkConditions`, часть `Emulation.*` и права
//! `Browser.grantPermissions/setPermission/resetPermissions`.
//!
//! Порядок и тексты ошибок — по Chromium 157: `security_handler.cc:168`, `page_handler.cc:1825,2044,2112`,
//! `inspector_page_agent.cc:898,1774-1852`, `inspector_performance_agent.cc:83-276`, `inspector_audits_agent.cc:140-169`, `network_handler.cc:2320,2635,2717`,
//! `emulation_handler.cc:574-660,910`, `browser_handler.cc:60-530`, `permission_overrides.cc:89-221`.
//! Команда либо исполняется, либо хранит значение сессии и честно отвечает; чего движок не умеет (дросселирование),
//! отклоняется явной ошибкой. Хранимое, но ещё не проведённое в загрузку/страницу, перечислено в SPEC.

use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde_json::{Map, Value, json};
use untra_cdp::{CdpError, PageReply};
use untra_net::{BodyStream, FetchRequest, FetchStream, NetError};
use untra_page::{FrameId, NavigationDisposition, NavigationKind, NavigationReason, PermissionOverride, RequestedNavigation};
use untra_profile::types::PermissionState;
use untra_url::{Origin, Url};

use super::{CdpBackend, EVAL_WAIT, de_error, default_context_id, op, unsupported};
use crate::fullpage::{EmuOp, NO_PAGE};
use crate::netloader::{DownloadPiece, NetLoader};

/// Имена `Browser.PermissionType` (`browser_protocol.pdl`): те же, что у `FromProtocolPermissionType`. `midiSysex` раньше
/// `midi`, как в `blink::PermissionType`: `grantPermissions` перебирает виды в этом порядке, и отказ в `midi` гасит sysex.
const PERMISSION_TYPES: &[&str] = &[
    "ar", "audioCapture", "automaticFullscreen", "backgroundFetch", "backgroundSync", "cameraPanTiltZoom", "capturedSurfaceControl",
    "clipboardReadWrite", "clipboardSanitizedWrite", "displayCapture", "durableStorage", "geolocation", "handTracking", "idleDetection",
    "keyboardLock", "localFonts", "localNetwork", "localNetworkAccess", "loopbackNetwork", "midiSysex", "midi", "nfc", "notifications",
    "paymentHandler", "periodicBackgroundSync", "pointerLock", "protectedMediaIdentifier", "sensors", "smartCard", "speakerSelection",
    "storageAccess", "topLevelStorageAccess", "videoCapture", "vr", "wakeLockScreen", "wakeLockSystem", "webAppInstallation", "webPrinting",
    "windowManagement",
];

/// Состояние сессии цели: то, что клиент задал командами этого модуля.
#[derive(Default)]
struct SessionState {
    bypass_service_worker: bool,
    /// `Performance.enable`: `Some(threadTicks)`.
    performance: Option<bool>,
    /// `Page.setFontFamilies` (задаётся один раз за сессию).
    fonts: Option<Value>,
    touch_for_mouse: Option<String>,
    idle: Option<(bool, bool)>,
    visible_size: Option<(i64, i64)>,
}

/// Замены прав контекста браузера.
#[derive(Default)]
struct Permissions {
    list: Vec<PermissionOverride>,
    /// Соединения, которые их ставили: закрытие любого сбрасывает все замены контекста
    /// (`BrowserHandler::Disable`, `contexts_with_overridden_permissions_`).
    connections: BTreeSet<u64>,
}

#[derive(Default)]
struct Inner {
    sessions: HashMap<String, SessionState>,
    /// Контекст браузера ("" — умолчательный) → замены прав.
    permissions: HashMap<String, Permissions>,
    /// `Browser.setDownloadBehavior`: контекст ("" — умолчательный) → (поведение, каталог).
    downloads: HashMap<String, DownloadBehavior>,
    /// Идущие загрузки `http(s)`.
    running: Vec<Arc<Running>>,
    /// Сервер закрывается: новые загрузки не начинаются.
    closed: bool,
}

/// Действующее переопределение пояса цели (`TimeZoneController::override_timezone_id_`) и сессия, что им владеет
/// (`InspectorEmulationAgent::timezone_override_`).
struct TimezoneOverride {
    session: String,
    id: String,
}

#[derive(Default)]
pub(super) struct Misc {
    inner: Mutex<Inner>,
    /// По целям. Под этим замком ставится в очередь страницы снятие, поэтому он берётся раньше `CdpBackend::lock`.
    timezones: Mutex<HashMap<String, TimezoneOverride>>,
}

impl Misc {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn timezones(&self) -> std::sync::MutexGuard<'_, HashMap<String, TimezoneOverride>> {
        self.timezones.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn boolean(p: &Value, k: &str) -> Result<bool, CdpError> {
    p.get(k).and_then(Value::as_bool).ok_or_else(|| de_error(k, "boolean value expected"))
}

fn number(p: &Value, k: &str) -> Result<f64, CdpError> {
    p.get(k).and_then(Value::as_f64).ok_or_else(|| de_error(k, "double value expected"))
}

fn integer(p: &Value, k: &str) -> Result<i64, CdpError> {
    p.get(k).and_then(Value::as_i64).ok_or_else(|| de_error(k, "integer value expected"))
}

/// `url::Origin::Create(GURL(s))`; непрозрачный — отказ (`ParseOriginString`, `browser_handler.cc:67`).
fn parse_origin(s: &str) -> Result<String, CdpError> {
    let o = Origin::from_url(&Url::parse(s));
    if o.is_opaque() {
        return Err(CdpError::invalid_params("Permission can't be granted to opaque origins."));
    }
    Ok(o.serialize())
}

/// `PermissionDescriptorToPermissionType` (`browser_handler.cc:140-250`): имя Permissions API → `Browser.PermissionType`.
fn descriptor_type(d: &Value) -> Result<&'static str, CdpError> {
    let name = d.get("name").and_then(Value::as_str).ok_or_else(|| de_error("permission.name", "string value expected"))?;
    let flag = |k: &str| d.get(k).and_then(Value::as_bool).unwrap_or(false);
    Ok(match name {
        "geolocation" => "geolocation",
        "camera" if flag("panTiltZoom") => "cameraPanTiltZoom",
        "camera" => "videoCapture",
        "microphone" => "audioCapture",
        "notifications" => "notifications",
        "persistent-storage" => "durableStorage",
        "push" if flag("userVisibleOnly") => "notifications",
        "push" => return Err(CdpError::invalid_params("Push Permission without userVisibleOnly:true isn't supported")),
        "midi" if flag("sysex") => "midiSysex",
        "midi" => "midi",
        "background-sync" => "backgroundSync",
        "ambient-light-sensor" | "accelerometer" | "gyroscope" | "magnetometer" => "sensors",
        "clipboard-read" => "clipboardReadWrite",
        "clipboard-write" if flag("allowWithoutSanitization") => "clipboardReadWrite",
        "clipboard-write" => "clipboardSanitizedWrite",
        "payment-handler" => "paymentHandler",
        "background-fetch" => "backgroundFetch",
        "idle-detection" => "idleDetection",
        "periodic-background-sync" => "periodicBackgroundSync",
        "screen-wake-lock" => "wakeLockScreen",
        "system-wake-lock" => "wakeLockSystem",
        "nfc" => "nfc",
        "window-management" => "windowManagement",
        "local-fonts" => "localFonts",
        "display-capture" => "displayCapture",
        "storage-access" => "storageAccess",
        "top-level-storage-access" => "topLevelStorageAccess",
        "captured-surface-control" => "capturedSurfaceControl",
        "speaker-selection" => "speakerSelection",
        "keyboard-lock" => "keyboardLock",
        "pointer-lock" => "pointerLock",
        "fullscreen" if flag("allowWithoutGesture") => "automaticFullscreen",
        "fullscreen" => return Err(CdpError::invalid_params("Fullscreen Permission only supports allowWithoutGesture:true")),
        "web-app-installation" => "webAppInstallation",
        "local-network-access" => "localNetworkAccess",
        "local-network" => "localNetwork",
        "loopback-network" => "loopbackNetwork",
        _ => return Err(CdpError::invalid_params(format!("Invalid PermissionDescriptor name: {name}"))),
    })
}

fn protocol_type(t: &str) -> Result<&'static str, CdpError> {
    PERMISSION_TYPES.iter().copied().find(|k| *k == t).ok_or_else(|| CdpError::invalid_params(format!("Unknown permission type: {t}")))
}

/// `PermissionOverrides::Set`: `midiSysex` сильнее `midi` (выдача sysex выдаёт и `midi`, отказ в `midi` отказывает и sysex).
fn set_override(list: &mut Vec<PermissionOverride>, origins: &Option<(String, String)>, kind: &'static str, state: PermissionState) {
    let mut set = |kind: &str| {
        // Последняя запись действует: прежняя того же ключа уходит.
        list.retain(|o| o.kind != kind || o.origins != *origins);
        list.push(PermissionOverride { origins: origins.clone(), kind: kind.into(), state });
    };
    set(kind);
    if kind == "midi" && state != PermissionState::Granted {
        set("midiSysex");
    } else if kind == "midiSysex" && state == PermissionState::Granted {
        set("midi");
    }
}

impl CdpBackend {
    /// `FindBrowserContext`: умолчательный контекст или созданный `Target.createBrowserContext`.
    fn misc_context(&self, p: &Value) -> Result<String, CdpError> {
        let Some(id) = p.get("browserContextId").and_then(Value::as_str) else { return Ok(String::new()) };
        if id == default_context_id() {
            return Ok(String::new());
        }
        if self.lock().contexts.contains_key(id) {
            return Ok(id.to_string());
        }
        Err(CdpError::invalid_params(format!("Failed to find browser context for id {id}")))
    }

    /// Браузерные команды прав; `None` — не из этого модуля.
    pub(super) fn misc_browser(&self, connection: u64, method: &str, p: &Value) -> Option<Result<Value, CdpError>> {
        let r = match method {
            "Browser.setPermission" => self.misc_set_permission(connection, p),
            "Browser.grantPermissions" => self.misc_grant_permissions(connection, p),
            "Browser.resetPermissions" => self.misc_context(p).map(|ctx| {
                let mut g = self.misc.lock();
                if g.permissions.remove(&ctx).is_some() {
                    self.misc_send_permissions(&g, &ctx);
                }
                json!({})
            }),
            _ => return None,
        };
        Some(r)
    }

    /// Меняет замены контекста от имени соединения и извещает его страницы.
    fn misc_change_permissions(&self, connection: u64, ctx: &str, change: impl FnOnce(&mut Vec<PermissionOverride>)) {
        let mut g = self.misc.lock();
        let e = g.permissions.entry(ctx.to_string()).or_default();
        e.connections.insert(connection);
        change(&mut e.list);
        self.misc_send_permissions(&g, ctx);
    }

    /// Замены контекста — всем его страницам, ответа не ждём. Замок `misc` держится: списки приходят
    /// каждой странице в порядке команд.
    fn misc_send_permissions(&self, g: &Inner, ctx: &str) {
        let of = |e: &super::Entry| e.context.as_deref().filter(|c| *c != default_context_id()).unwrap_or_default() == ctx;
        let targets: Vec<String> = self.lock().pages.iter().filter(|(_, e)| of(e)).map(|(id, _)| id.clone()).collect();
        for t in targets {
            self.misc_send_to(g, ctx, &t);
        }
    }

    fn misc_send_to(&self, g: &Inner, ctx: &str, target: &str) {
        let list = g.permissions.get(ctx).map(|p| p.list.clone()).unwrap_or_default();
        // Ожидания нет: команда уже в очереди страницы, срок 0 — не ошибка.
        let _ = self.call(target, Duration::ZERO, op::SetPermissions { list });
    }

    /// Новая страница получает замены своего контекста до первого документа.
    pub(super) fn misc_page_created(&self, target: &str) {
        let g = self.misc.lock();
        let ctx = self.lock().pages.get(target).and_then(|e| e.context.clone()).filter(|c| *c != default_context_id()).unwrap_or_default();
        if g.permissions.contains_key(&ctx) {
            self.misc_send_to(&g, &ctx, target);
        }
    }

    fn misc_set_permission(&self, connection: u64, p: &Value) -> Result<Value, CdpError> {
        let ctx = self.misc_context(p)?;
        let ty = descriptor_type(p.get("permission").filter(|v| v.is_object()).ok_or_else(|| de_error("permission", "object expected"))?)?;
        let status = match p.get("setting").and_then(Value::as_str).ok_or_else(|| de_error("setting", "string value expected"))? {
            "granted" => PermissionState::Granted,
            "denied" => PermissionState::Denied,
            "prompt" => PermissionState::Prompt,
            s => return Err(CdpError::invalid_params(format!("Unknown permission setting: {s}"))),
        };
        let embedding = p.get("origin").and_then(Value::as_str).map(parse_origin).transpose()?;
        // Встроенный источник учитывается, только если задан встраивающий; без него — встраивающий (`browser_handler.cc:437`).
        let origins = match (embedding, p.get("embeddedOrigin").and_then(Value::as_str)) {
            (Some(e), Some(s)) => Some((parse_origin(s)?, e)),
            (e, _) => e.map(|e| (e.clone(), e)),
        };
        self.misc_change_permissions(connection, &ctx, |list| set_override(list, &origins, ty, status));
        Ok(json!({}))
    }

    fn misc_grant_permissions(&self, connection: u64, p: &Value) -> Result<Value, CdpError> {
        let list = p.get("permissions").and_then(Value::as_array).ok_or_else(|| de_error("permissions", "array expected"))?;
        let ctx = self.misc_context(p)?;
        let mut granted = Vec::new();
        for t in list {
            granted.push(protocol_type(t.as_str().ok_or_else(|| de_error("permissions", "string value expected"))?)?);
        }
        let origin = p.get("origin").and_then(Value::as_str).map(parse_origin).transpose()?;
        let origins = origin.map(|o| (o.clone(), o));
        // `GrantPermissions`: перечисленные — `granted`, все прочие — `denied`.
        self.misc_change_permissions(connection, &ctx, |list| {
            for &t in PERMISSION_TYPES {
                set_override(list, &origins, t, if granted.contains(&t) { PermissionState::Granted } else { PermissionState::Denied });
            }
        });
        Ok(json!({}))
    }

    /// `Browser.setDownloadBehavior` браузерной сессии: действует, пока живо подключение `connection`, которое его задало.
    pub(super) fn misc_set_download_behavior(&self, connection: u64, p: &Value) -> Result<Value, CdpError> {
        self.set_download_behavior(self.misc_context(p)?, DownloadOwner::Connection(connection), p)?;
        Ok(json!({}))
    }

    /// `setDownloadBehavior` сессии страницы: `Page.*` — для контекста страницы (`page_handler.cc:1844`), `Browser.*` — для
    /// названного или умолчательного, как у браузерной сессии. Действует, пока жива сессия.
    pub(super) fn misc_page_download_behavior(&self, session: &str, target: &str, method: &str, p: &Value) -> Result<(), CdpError> {
        let ctx = if method.starts_with("Page.") { self.download_context(target) } else { self.misc_context(p)? };
        self.set_download_behavior(ctx, DownloadOwner::Session(session.to_string()), p)
    }

    /// Контекст страницы ключом `Inner::downloads`.
    fn download_context(&self, target: &str) -> String {
        let ctx = self.lock().pages.get(target).and_then(|e| e.context.clone());
        ctx.filter(|c| *c != default_context_id()).unwrap_or_default()
    }

    /// Действует последнее заданное; с уходом задавшего — умолчание, а не прежнее
    /// (`DevToolsDownloadManagerDelegate::ResetDownloadBehavior`).
    fn set_download_behavior(&self, ctx: String, owner: DownloadOwner, p: &Value) -> Result<(), CdpError> {
        let get = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let loader = self.context_parts((!ctx.is_empty()).then_some(ctx.as_str())).map(|p| p.0).ok_or_else(|| CdpError::server("Browser context not found"))?;
        let behavior = get("behavior");
        let allowed = matches!(behavior.as_str(), "allow" | "allowAndName");
        let mut misc = self.misc.lock();
        // Прежняя запись контекста снимает свой признак при удалении — новый ставится после.
        misc.downloads.insert(ctx, DownloadBehavior { owner, behavior, dir: get("downloadPath"), loader: loader.clone() });
        loader.allow_downloads(allowed);
        Ok(())
    }

    pub(super) fn misc_forget_connection(&self, connection: u64) {
        if connection == 0 {
            return;
        }
        let mut g = self.misc.lock();
        g.downloads.retain(|_, d| d.owner != DownloadOwner::Connection(connection));
        let own: Vec<String> = g.permissions.iter().filter(|(_, p)| p.connections.contains(&connection)).map(|(c, _)| c.clone()).collect();
        for ctx in own {
            g.permissions.remove(&ctx);
            self.misc_send_permissions(&g, &ctx);
        }
    }

    /// Событие загрузки `name` по порядку Chrome (`devtools_instrumentation::WillBeginDownload`,
    /// `devtools_instrumentation.cc:1421-1430`): `Browser.*` и `Page.*` сессиям страницы, затем `Browser.*` браузерным.
    /// Кому из них — решает `eventsEnabled` сессии. `filePath` есть только у `Browser.*`.
    pub(super) fn emit_download(&self, target: &str, name: &str, params: Value, path: Option<String>) {
        let mut browser = params.clone();
        if let Some(path) = path {
            browser["filePath"] = json!(path);
        }
        let method = format!("Browser.{name}");
        self.emit(target, &method, browser.clone());
        self.emit(target, &format!("Page.{name}"), params);
        if let Some(h) = self.hub.get() {
            h.publish(None, untra_cdp::TargetEvent::Browser { method, params: browser });
        }
    }

    /// Сохраняет тело ответа-загрузки по `Browser.setDownloadBehavior` и сообщает `downloadProgress`: `allowAndName` — файл
    /// `<каталог>/<guid>`, `allow` — под предлагаемым именем (занятое — `имя (N).ext`), `deny` — отмена. Без заданного
    /// поведения — только `downloadWillBegin`.
    pub(super) fn save_download(&self, target: &str, guid: &str, body: Option<&[u8]>, name: &str) {
        let Some(place) = self.download_place(&self.download_context(target), guid, name) else { return };
        let total = body.map_or(0, <[u8]>::len);
        let (Some(file), Some(body)) = (place.file, body) else { return self.emit_progress(target, guid, (0, total), "canceled", None) };
        self.emit_progress(target, guid, (0, total), "inProgress", None);
        self.write_download(target, guid, total, (&place.dir, &file), body);
    }

    /// Куда поведение контекста `ctx` кладёт загрузку; `None` — поведение не задано.
    fn download_place(&self, ctx: &str, guid: &str, name: &str) -> Option<DownloadPlace> {
        let misc = self.misc.lock();
        let b = misc.downloads.get(ctx)?;
        let file = match b.behavior.as_str() {
            "allow" => Some(name.to_string()),
            "allowAndName" => Some(guid.to_string()),
            "deny" => None,
            _ => return None,
        };
        Some(DownloadPlace { dir: b.dir.clone(), file })
    }

    /// `downloadProgress`; `bytes` — принято и всего (0 — неизвестно).
    fn emit_progress(&self, target: &str, guid: &str, bytes: (usize, usize), state: &str, path: Option<String>) {
        let params = json!({"guid": guid, "totalBytes": bytes.1, "receivedBytes": bytes.0, "state": state});
        self.emit_download(target, "downloadProgress", params, path);
    }

    /// Пишет тело в файл `to` (каталог, имя) и сообщает конец загрузки; `total` — ожидавшаяся длина.
    fn write_download(&self, target: &str, guid: &str, total: usize, to: (&str, &str), body: &[u8]) {
        match write_new(Path::new(to.0), to.1, body) {
            Ok(path) => self.emit_progress(target, guid, (body.len(), body.len()), "completed", Some(path.to_string_lossy().into_owned())),
            Err(e) => {
                eprintln!("untra: download {}: {e}", to.1);
                self.emit_progress(target, guid, (0, total), "canceled", None);
            }
        }
    }

    /// Объявляет загрузку кадра `frame`; её `guid`.
    fn begin_download(&self, target: &str, frame: u64, url: &str, name: &str) -> Option<String> {
        let guid = untra_cdp::random_browser_id().inspect_err(|e| eprintln!("untra: download: {e}")).ok()?;
        let params = json!({"frameId": Self::frame_name(target, frame), "guid": guid, "url": url, "suggestedFilename": name});
        self.emit_download(target, "downloadWillBegin", params, None);
        Some(guid)
    }

    /// Загрузка по ссылке с `download`: `data:`, `blob:`, `http(s)` ([`Self::fetch_download`]). Отозванный до щелчка `blob:` и тело, которое не прочиталось, —
    /// `canceled` сразу после начала (съёмка 157). Тело читается, только если его сохраняют.
    pub(super) fn start_download(&self, target: &str, d: op::DownloadRec) {
        let url = d.url.as_str();
        let (mime, data) = match (d.url.scheme(), &d.blob) {
            ("data", _) => untra_page::data_url(&d.url).map_or((None, None), |(mime, body)| (Some(mime), Some(body))),
            ("blob", blob) => (blob.as_ref().map(|b| b.1.clone()), None),
            ("http" | "https", _) => return self.fetch_download(target, d),
            _ => return eprintln!("untra: downloads are not supported: {}", untra_url::without_userinfo(url)),
        };
        let name = crate::netloader::link_filename(None, d.name.as_deref(), url, mime.as_deref());
        let Some(guid) = self.begin_download(target, d.frame, url, &name) else { return };
        let ctx = self.download_context(target);
        let saves = self.misc.lock().downloads.get(&ctx).is_some_and(|b| matches!(b.behavior.as_str(), "allow" | "allowAndName"));
        let body = match d.blob {
            Some((id, _)) if saves => self.read_download(target, id),
            Some((id, _)) => {
                self.post(target, op::DropDownload { body: id });
                None
            }
            None => data,
        };
        self.save_download(target, &guid, body.as_deref(), &name);
    }

    /// Загрузка `http(s)` (`RenderFrameHostImpl::DownloadURL`): запрос уходит сразу, ответ ждёт и файл пишет свой поток —
    /// вкладка ими не занята, её закрытие загрузку не кончает, удаление контекста — кончает. Запрос начал браузер: в
    /// событиях `Network` страницы его нет (съёмка 157).
    fn fetch_download(&self, target: &str, d: op::DownloadRec) {
        let Ok(loader) = self.jar_of(target) else { return };
        let Some(document) = self.lock().pages.get(target).map(|e| e.loaders) else { return };
        let mut request = FetchRequest::download(d.url.as_str());
        // Загрузкой бывает только ссылка на источник своего документа (`CanReadContent`, untra-dom `download.rs`), прочие —
        // переход. URL документа источника не даёт: у `about:blank` и `srcdoc` он унаследован.
        request.navigation_initiator = Some(d.url.origin().ascii_serialization());
        request.navigation_referrer = d.referrer.clone();
        let (response, task) = loader.request_download(request);
        let handle = loader.handle().clone();
        let running = Arc::new(Running { ctx: self.download_context(target), slot: Mutex::new(Slot { task, partial: None, stopped: false }) });
        // В учёте с запроса: сервер может молчать, а отмена ждать его не должна.
        if !self.enter_download(&running) {
            return running.stop();
        }
        let (me, target, entered) = (self.me.clone(), target.to_string(), running.clone());
        let spawned = std::thread::Builder::new().name("untra-download".into()).spawn(move || {
            // Канал закрыт без ответа: загрузка отменена или сеть контекста остановлена.
            let begun = response.recv().ok().and_then(|r| me.upgrade()?.download_response(&target, &running.ctx, document, d, r));
            if let Some((saving, body)) = begun {
                let (pieces, task) = crate::netloader::stream_download(&handle, body);
                running.receive(task);
                Self::receive_download(&me, &target, &saving, &running, pieces);
            }
            if let Some(b) = me.upgrade() {
                b.leave_download(&running);
            }
        });
        if let Err(e) = spawned {
            eprintln!("untra: download: {e}");
            entered.stop();
            self.leave_download(&entered);
        }
    }

    /// Пишет тело в файл по мере прихода и сообщает ход загрузки; обрыв тела, отказ записи и отмена — `canceled`, файла нет.
    /// Пока тело идёт, сервер цели не держим.
    fn receive_download(me: &Weak<Self>, target: &str, saving: &Saving, running: &Arc<Running>, mut pieces: tokio::sync::mpsc::Receiver<DownloadPiece>) {
        let report = |received: usize, total: usize, state: &str, path: Option<String>| {
            if let Some(b) = me.upgrade() {
                b.emit_progress(target, &saving.guid, (received, total), state, path);
            }
        };
        let (mut received, mut reported) = (0, 0);
        let mut receive = || -> std::io::Result<Option<PathBuf>> {
            if running.slot().stopped {
                return Ok(None);
            }
            running.open(Path::new(&saving.dir), &saving.file)?;
            while let Some(piece) = pieces.blocking_recv() {
                match piece {
                    DownloadPiece::Bytes(bytes) => {
                        running.write(&bytes)?;
                        received += bytes.len();
                    }
                    DownloadPiece::Progress => {
                        reported = received;
                        report(received, saving.total, "inProgress", None);
                    }
                    DownloadPiece::End => return running.finish().map(Some),
                }
            }
            Ok(None)
        };
        let path = receive().unwrap_or_else(|e| {
            eprintln!("untra: download {}: {e}", saving.file);
            None
        });
        running.stop();
        let Some(path) = path else { return report(received, saving.total, "canceled", None) };
        if reported != received {
            report(received, saving.total, "inProgress", None);
        }
        report(received, received, "completed", Some(path.to_string_lossy().into_owned()));
    }

    /// Ставит загрузку в учёт; `false` — сервер закрывается.
    fn enter_download(&self, running: &Arc<Running>) -> bool {
        let mut misc = self.misc.lock();
        if !misc.closed {
            misc.running.push(running.clone());
        }
        !misc.closed
    }

    fn leave_download(&self, running: &Arc<Running>) {
        self.misc.lock().running.retain(|r| !Arc::ptr_eq(r, running));
    }

    /// Сервер закрывается: идущие загрузки отменены, их недокачанных файлов к возврату нет
    /// (`DownloadManagerImpl::Shutdown`, `download_manager_impl.cc:725-761`).
    pub(crate) fn stop_downloads(&self) {
        let running = {
            let mut misc = self.misc.lock();
            misc.closed = true;
            std::mem::take(&mut misc.running)
        };
        running.iter().for_each(|r| r.stop());
    }

    /// Ответ на запрос загрузки: её начало и куда писать тело; `None` — тело не нужно (соединение рвётся). Имя —
    /// `Content-Disposition`, затем атрибут; `url` события — конечный адрес; неуспешный статус — `canceled` без `inProgress`
    /// (съёмка 157). `document` — номер документа ссылки ([`super::Entry::loaders`]).
    fn download_response(&self, target: &str, ctx: &str, document: u64, d: op::DownloadRec, r: Result<FetchStream, NetError>) -> Option<(Saving, BodyStream)> {
        let s = match r {
            Ok(s) => s,
            // Ответа нет — как у отозванного `blob:`: начало и сразу отмена (сбой сети не снят, SPEC).
            Err(e) => {
                eprintln!("untra: download: {}", crate::netloader::load_error(&e).0);
                let name = crate::netloader::link_filename(None, d.name.as_deref(), d.url.as_str(), None);
                let guid = self.begin_download(target, d.frame, d.url.as_str(), &name)?;
                self.download_place(ctx, &guid, &name)?;
                self.emit_progress(target, &guid, (0, 0), "canceled", None);
                return None;
            }
        };
        if let Some(to) = s.cross_origin_redirect().and_then(|u| untra_page::Url::parse(u).ok()) {
            drop(s);
            self.download_leaves(target, document, d, to);
            return None;
        }
        let header = |n: &str| s.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.as_str());
        let url = if s.redirects.is_empty() { d.url.as_str() } else { s.url.as_str() };
        let name = crate::netloader::link_filename(header("content-disposition"), d.name.as_deref(), url, header("content-type"));
        // Длина сжатого тела — не длина файла (`url_request_job.cc:512-527`).
        let total = header("content-length").filter(|_| !s.transfer.decoded).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
        let guid = self.begin_download(target, d.frame, url, &name)?;
        let DownloadPlace { dir, file } = self.download_place(ctx, &guid, &name)?;
        // Прочие успешные (204, 205 — тела нет) — не загрузка; снят только 404, остальное — долг съёмки (SPEC).
        let Some(file) = file.filter(|_| matches!(s.status, 200..=203 | 206)) else {
            self.emit_progress(target, &guid, (0, total), "canceled", None);
            return None;
        };
        self.emit_progress(target, &guid, (0, total), "inProgress", None);
        Some((Saving { guid, dir, file, total }, s.body))
    }

    /// Загрузку перенаправили на чужой источник: её нет, вкладка уходит на `to` обычным переходом от имени документа ссылки
    /// (`DownloadManagerImpl::InterceptDownload`, `download_manager_impl.cc:763-808`), если он ещё на месте. Просила не
    /// страница: `Page.frameRequestedNavigation` нет (съёмка 157).
    fn download_leaves(&self, target: &str, document: u64, d: op::DownloadRec, to: untra_page::Url) {
        if !matches!(to.scheme(), "http" | "https") {
            return;
        }
        if d.frame != FrameId::MAIN.get() {
            // Chrome ведёт кадр ссылки; увести кадр отсюда нечем (долг, SPEC), увести вместо него вкладку — неверно.
            return eprintln!("untra: download redirected to another origin in a frame is not supported: {}", untra_url::without_userinfo(to.as_str()));
        }
        let Some(gate) = self.lock().pages.get(target).map(|e| e.gate.clone()) else { return };
        let _g = gate.enter();
        self.wait_owed(target);
        if self.lock().pages.get(target).is_some_and(|e| e.loaders == document) {
            let req = RequestedNavigation {
                url: to,
                kind: NavigationKind::Push,
                reason: NavigationReason::AnchorClick,
                initiator_url: d.initiator_url,
                initiator_origin: d.initiator_origin,
                post: None,
                no_referrer: d.referrer.is_none(),
                disposition: NavigationDisposition::CurrentTab,
                window_name: String::new(),
                opener: false,
                user_activation: d.user_activation,
                post_from_history: false,
                skipped: 0,
            };
            if self.replace_document(target, req) {
                self.follow_navigation(target);
            }
        }
    }

    /// Тело `blob:` целиком; `None` — не прочиталось.
    fn read_download(&self, target: &str, id: u64) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            match self.call(target, EVAL_WAIT, op::ReadDownload { body: id }) {
                Ok(Ok((chunk, end))) => {
                    out.extend(chunk.0);
                    if end {
                        return Some(out);
                    }
                }
                Ok(Err(e)) => {
                    eprintln!("untra: download: {e}");
                    return None;
                }
                Err(e) => {
                    eprintln!("untra: download: {}", e.message);
                    return None;
                }
            }
        }
    }

    /// Контекст удалён (`Target.disposeBrowserContext`): его права уходят вместе с ним, идущие загрузки отменены.
    pub(super) fn misc_forget_context(&self, id: &str) {
        let running: Vec<_> = {
            let mut misc = self.misc.lock();
            misc.downloads.remove(id);
            misc.permissions.remove(id);
            misc.running.extract_if(.., |r| r.ctx == id).collect()
        };
        running.iter().for_each(|r| r.stop());
    }

    pub(super) fn misc_session_closed(&self, session: &str) {
        let mut g = self.misc.lock();
        g.sessions.remove(session);
        g.downloads.retain(|_, d| !matches!(&d.owner, DownloadOwner::Session(s) if s == session));
        drop(g);
        self.release_timezone(session);
    }

    /// `InspectorEmulationAgent::disable`: сессия отсоединилась, её пояс снимается; страницу не ждёт.
    fn release_timezone(&self, session: &str) {
        self.misc.timezones().retain(|target, z| {
            let own = z.session == session;
            if own {
                self.post(target, op::Emulate { op: EmuOp::Timezone(None) });
            }
            !own
        });
    }

    /// `InspectorEmulationAgent::setTimezoneOverride` (`inspector_emulation_agent.cc:1068-1099`) и
    /// `TimeZoneController::SetTimeZoneOverride`. Команды цели идут по одной (`Entry::gate`), вклиниться может только
    /// отсоединение сессии.
    fn set_timezone(&self, session: &str, target: &str, p: &Value) -> Result<(), CdpError> {
        let id = p.get("timezoneId").and_then(Value::as_str).ok_or_else(|| de_error("timezoneId", "string value expected"))?;
        let (other, changes) = {
            let mut zones = self.misc.timezones();
            let other = zones.get(target).filter(|z| z.session != session).map(|z| z.id.clone());
            if id.is_empty() {
                if other.is_some() || zones.remove(target).is_none() {
                    return Ok(());
                }
                drop(zones);
                return self.emulate(target, EmuOp::Timezone(None));
            }
            (other, zones.contains_key(target))
        };
        match other {
            // Тот же пояс — успех, но владельцем сессия не становится.
            Some(z) if z == id => return Ok(()),
            Some(_) => return Err(CdpError::server("Timezone override is already in effect")),
            None => {}
        }
        let current = match self.call(target, EVAL_WAIT, op::SetTimezone { id: id.to_string() }) {
            Ok(Ok(current)) => current.unwrap_or_else(|| id.to_string()),
            Ok(Err(e)) if e.starts_with(NO_PAGE) => return Err(CdpError::server(e)),
            // `TimeZoneOverride::change` об ошибке не сообщает: остаётся прежний пояс.
            Ok(Err(_)) if changes => return Ok(()),
            Ok(Err(_)) => return Err(CdpError::new(-32602, "Invalid timezone id")),
            Err(e) => {
                // Ответа нет, но команда могла остаться в очереди страницы: за ней встаёт прежнее значение.
                let zones = self.misc.timezones();
                let before = zones.get(target).map(|z| z.id.clone());
                self.post(target, op::Emulate { op: EmuOp::Timezone(before) });
                return Err(e);
            }
        };
        self.misc.timezones().insert(target.to_string(), TimezoneOverride { session: session.to_string(), id: current });
        // `session_closed` снимает сессию с учёта до своей уборки: убирает либо она, либо эта проверка.
        if !self.prints.is_open(session, target) {
            self.release_timezone(session);
        }
        Ok(())
    }

    /// Команда сессии страницы; `None` — не из этого модуля.
    pub(super) fn misc_command(&self, session: &str, target: &str, method: &str, p: &Value) -> Option<Result<PageReply, CdpError>> {
        let with = |f: &mut dyn FnMut(&mut SessionState)| f(self.misc.lock().sessions.entry(session.to_string()).or_default());
        let r: Result<(), CdpError> = match method {
            // `SecurityHandler::SetIgnoreCertificateErrors`: режим «игнорировать всё»; ошибки сертификатов загрузчик не пропускает (SPEC cli).
            // Проводки в загрузчик нет: `true` отклоняется явно (страница иначе молча режет скрипты или падает на сертификате), `false` — штатное состояние.
            "Security.setIgnoreCertificateErrors" => match boolean(p, "ignore") {
                Ok(true) => Err(unsupported("Ignoring certificate errors")),
                r => r.map(drop),
            },
            "Page.setBypassCSP" => match boolean(p, "enabled") {
                Ok(true) => Err(unsupported("Bypassing CSP")),
                r => r.map(drop),
            },
            // `InputHandler::SetInterceptDrags`: движок начала перетаскивания (`dragstart` от мыши) не порождает (долг dom/input),
            // поэтому `Input.dragIntercepted` не приходит; обычные нажатие и движение мыши с зажатой кнопкой работают.
            "Input.setInterceptDrags" => boolean(p, "enabled").map(drop),
            "Network.setBypassServiceWorker" => boolean(p, "bypass").map(|v| with(&mut |s| s.bypass_service_worker = v)),
            // `PageHandler::BringToFront`: окна нет, цель остаётся единственной активной.
            "Page.bringToFront" => Ok(()),
            // `PageHandler::StopLoading` (`web_contents->Stop()`): вкладка перестаёт грузиться.
            "Page.stopLoading" => {
                self.cancel_name(target, false);
                self.stop_loading(target);
                Ok(())
            }
            // У `untra-net::Client` нет публичной очистки кэша (заявка `Client::clear_cache`): успех без очистки был бы ложным.
            "Network.clearBrowserCache" => Err(unsupported("Clearing the browser cache")),
            "Page.setInterceptFileChooserDialog" | "Page.enable" | "Page.disable" => return self.file_chooser_agent(session, target, method, p),
            "Page.getResourceTree" | "Page.getResourceContent" => return Some(self.resources_command(session, target, method, p)),
            "Network.emulateNetworkConditions" => self.misc_network_conditions(p),
            "Page.setFontFamilies" => self.misc_fonts(session, p),
            "Performance.enable" => self.misc_performance_enable(session, target, p),
            "Performance.disable" => {
                self.misc_performance_disable(session, target);
                Ok(())
            }
            "Performance.getMetrics" => return Some(self.misc_metrics(session, target)),
            // `InspectorAuditsAgent::enable/disable` (`inspector_audits_agent.cc:140-169`): повтор — успех. Замечаний движок не
            // собирает, поэтому `Audits.issueAdded` не приходит (долг в SPEC).
            "Audits.enable" | "Audits.disable" => Ok(()),
            "Emulation.setEmitTouchEventsForMouse" => boolean(p, "enabled").and_then(|on| {
                let conf = match p.get("configuration").and_then(Value::as_str) {
                    None | Some("mobile" | "desktop") => p.get("configuration").and_then(Value::as_str).unwrap_or("").to_string(),
                    Some(_) => return Err(de_error("configuration", "enum value expected")),
                };
                with(&mut |s| s.touch_for_mouse = on.then(|| conf.clone()));
                Ok(())
            }),
            "Emulation.setIdleOverride" => boolean(p, "isUserActive").and_then(|a| boolean(p, "isScreenUnlocked").map(|u| with(&mut |s| s.idle = Some((a, u))))),
            "Emulation.clearIdleOverride" => {
                with(&mut |s| s.idle = None);
                Ok(())
            }
            "Emulation.clearGeolocationOverride" => Ok(()),
            "Emulation.setTimezoneOverride" => self.set_timezone(session, target, p),
            // Дросселирования ЦП нет: единица («без дросселирования») принимается, прочее — явный отказ.
            "Emulation.setCPUThrottlingRate" => number(p, "rate").and_then(|r| if r == 1.0 { Ok(()) } else { Err(unsupported("CPU throttling")) }),
            "Emulation.setVisibleSize" => integer(p, "width").and_then(|w| {
                let h = integer(p, "height")?;
                if w < 0 || h < 0 {
                    return Err(CdpError::invalid_params("Width and height must be non-negative"));
                }
                with(&mut |s| s.visible_size = Some((w, h)));
                Ok(())
            }),
            _ => return None,
        };
        Some(r.map(|()| PageReply { result: json!({}), ..Default::default() }))
    }

    /// `NetworkHandler::EmulateNetworkConditions` (`network_handler.cc:2635`): дросселирование включено при `offline`,
    /// `latency > 0` или пропускной способности > 0. Без него — снятие (успех); с ним загрузчик не умеет — отказ.
    fn misc_network_conditions(&self, p: &Value) -> Result<(), CdpError> {
        let offline = boolean(p, "offline")?;
        let latency = number(p, "latency")?;
        let down = number(p, "downloadThroughput")?;
        let up = number(p, "uploadThroughput")?;
        if offline || latency > 0.0 || down > 0.0 || up > 0.0 {
            return Err(unsupported("Network throttling and offline emulation"));
        }
        Ok(())
    }

    /// `InspectorPerformanceAgent::enable` (`inspector_performance_agent.cc:83`): при включённом домене имя домена времени не
    /// проверяется, а сверяется с действующим. Операция странице — под замком `misc`: порядок включений и выключений один.
    fn misc_performance_enable(&self, session: &str, target: &str, p: &Value) -> Result<(), CdpError> {
        let domain = p.get("timeDomain").and_then(Value::as_str).unwrap_or("timeTicks");
        let mut g = self.misc.lock();
        let s = g.sessions.entry(session.to_string()).or_default();
        if let Some(thread) = s.performance {
            let same = domain == if thread { "threadTicks" } else { "timeTicks" };
            return same.then_some(()).ok_or_else(|| CdpError::server("Cannot change time domain while performance metrics collection is enabled."));
        }
        s.performance = Some(match domain {
            "timeTicks" => false,
            "threadTicks" => true,
            _ => return Err(CdpError::server("Invalid time domain specification.")),
        });
        self.post(target, op::SetPerformance { session: session.to_string(), on: true });
        Ok(())
    }

    fn misc_performance_disable(&self, session: &str, target: &str) {
        let mut g = self.misc.lock();
        if g.sessions.get_mut(session).and_then(|s| s.performance.take()).is_some() {
            self.post(target, op::SetPerformance { session: session.to_string(), on: false });
        }
    }

    /// `InspectorPerformanceAgent::getMetrics` (`inspector_performance_agent.cc:178-276`): без `enable` список пуст. Порядок —
    /// Chrome; имён, которых движок не считает, в ответе нет (перечень — SPEC). Времена — секунды часов `timestamp` событий.
    fn misc_metrics(&self, session: &str, target: &str) -> Result<PageReply, CdpError> {
        let on = self.misc.lock().sessions.get(session).is_some_and(|s| s.performance.is_some());
        let mut metrics = Vec::new();
        if on {
            let m = self.call(target, EVAL_WAIT, op::Metrics { session: session.to_string() })?.map_err(CdpError::server)?;
            let mut add = |name: &str, value: Value| metrics.push(json!({"name": name, "value": value}));
            add("Timestamp", json!(self.ts(m.at)));
            add("LayoutCount", json!(m.layouts));
            add("JSHeapUsedSize", json!(m.heap_used));
            add("JSHeapTotalSize", json!(m.heap_total));
            if let Some(at) = m.navigation_start {
                add("NavigationStart", json!(self.ts(at)));
            }
        }
        Ok(PageReply { result: json!({"metrics": metrics}), ..Default::default() })
    }

    /// `InspectorPageAgent::setFontFamilies` (`inspector_page_agent.cc:1774-1852`): один раз за сессию; имя письма проверяется.
    fn misc_fonts(&self, session: &str, p: &Value) -> Result<(), CdpError> {
        let fams = p.get("fontFamilies").filter(|v| v.is_object()).ok_or_else(|| de_error("fontFamilies", "object expected"))?;
        let check = |o: &Value, k: &str| -> Result<(), CdpError> {
            for f in ["standard", "fixed", "serif", "sansSerif", "cursive", "fantasy", "math"] {
                if o.get(f).is_some_and(|v| !v.is_string()) {
                    return Err(de_error(&format!("{k}.{f}"), "string value expected"));
                }
            }
            Ok(())
        };
        check(fams, "fontFamilies")?;
        let mut scripts = Map::new();
        for (i, e) in p.get("forScripts").and_then(Value::as_array).into_iter().flatten().enumerate() {
            let name = e.get("script").and_then(Value::as_str).ok_or_else(|| de_error(&format!("forScripts[{i}].script"), "string value expected"))?;
            check(e.get("fontFamilies").filter(|v| v.is_object()).ok_or_else(|| de_error(&format!("forScripts[{i}].fontFamilies"), "object expected"))?, &format!("forScripts[{i}].fontFamilies"))?;
            // ICU `uscript_getCode`: коды ISO 15924 и названия письма — только буквы.
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphabetic() || c == '_' || c == ' ') {
                return Err(CdpError::invalid_params(format!("Invalid script name: {name}")));
            }
            scripts.insert(name.to_string(), e["fontFamilies"].clone());
        }
        let mut g = self.misc.lock();
        let s = g.sessions.entry(session.to_string()).or_default();
        if s.fonts.is_some() {
            return Err(CdpError::server("Font families can only be set once"));
        }
        s.fonts = Some(json!({"fontFamilies": fams, "forScripts": scripts}));
        Ok(())
    }
}

/// `errorText` отказа навигации: имя `net::ERR_…` из текста ошибки; ошибки соединения без имени (причина — в тексте
/// системы или клиента) получают имя Chrome. Долг net: типизированная ошибка вместо разбора текста.
pub(super) fn navigation_error_text(url: &str, e: &str) -> String {
    let named = super::cdpnet::error_text(e);
    if named.starts_with("net::ERR_") {
        return named.to_string();
    }
    let has = |needles: &[&str]| needles.iter().any(|n| e.contains(n));
    match () {
        () if has(&["Connection refused", "os error 111", "os error 10061", "actively refused"]) => "net::ERR_CONNECTION_REFUSED",
        () if has(&["dns error", "failed to lookup address", "os error 11001", "No such host"]) => "net::ERR_NAME_NOT_RESOLVED",
        // Перенаправление из сети на `file:`; сам адрес `file:` без `fileloader` (`--engine process`) — схема
        // неизвестна.
        () if has(&["unsupported scheme: file"]) && !url.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("file:")) => "net::ERR_UNSAFE_REDIRECT",
        () if has(&["unsupported scheme"]) => "net::ERR_UNKNOWN_URL_SCHEME",
        () => return named.to_string(),
    }
    .to_string()
}

/// Кто задал поведение загрузок: подключение (его браузерная сессия) или сессия страницы.
#[derive(PartialEq)]
enum DownloadOwner {
    Connection(u64),
    Session(String),
}

/// Поведение загрузок контекста и тот, кто его задал.
struct DownloadBehavior {
    owner: DownloadOwner,
    behavior: String,
    dir: String,
    loader: Arc<NetLoader>,
}

/// Запись уходит (отключение клиента или его сессии, удаление контекста, замена) — разрешение читать тела загрузок кончается с ней.
impl Drop for DownloadBehavior {
    fn drop(&mut self) {
        self.loader.allow_downloads(false);
    }
}

/// Куда поведение загрузок кладёт файл.
struct DownloadPlace {
    dir: String,
    /// Имя файла; `None` — `deny`.
    file: Option<String>,
}

/// Загрузка `http(s)`, тело которой сохраняется.
struct Saving {
    guid: String,
    dir: String,
    file: String,
    /// `Content-Length` ответа; 0 — неизвестна.
    total: usize,
}

/// Идущая загрузка `http(s)`, с запроса до конца тела.
struct Running {
    /// Контекст браузера ("" — умолчательный).
    ctx: String,
    slot: Mutex<Slot>,
}

struct Slot {
    /// Ожидание ответа, затем приём тела.
    task: tokio::task::AbortHandle,
    partial: Option<Partial>,
    stopped: bool,
}

impl Running {
    fn slot(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Ответ пришёл, тело принимает `task`; отменённой раньше загрузке оно не нужно.
    fn receive(&self, task: tokio::task::AbortHandle) {
        let mut slot = self.slot();
        if slot.stopped {
            task.abort();
        }
        slot.task = task;
    }

    fn open(&self, dir: &Path, name: &str) -> std::io::Result<()> {
        let mut slot = self.slot();
        if slot.stopped {
            return Err(stopped());
        }
        slot.partial = Some(Partial::create(dir, name)?);
        Ok(())
    }

    fn write(&self, bytes: &[u8]) -> std::io::Result<()> {
        self.slot().partial.as_mut().ok_or_else(stopped)?.file.write_all(bytes)
    }

    fn finish(&self) -> std::io::Result<PathBuf> {
        // Под замком до конца: отмена застаёт либо временный файл, либо готовый.
        let mut slot = self.slot();
        slot.partial.take().ok_or_else(stopped)?.finish()
    }

    /// Кончает ожидание ответа или приём; недокачанного файла к возврату нет, пишущего потока она не ждёт.
    fn stop(&self) {
        let mut slot = self.slot();
        slot.stopped = true;
        slot.partial = None;
        slot.task.abort();
    }
}

fn stopped() -> std::io::Error {
    std::io::Error::other("canceled")
}

/// Недокачанный файл `<имя>.crdownload` (`devtools_download_manager_delegate.cc:186`); брошенный — удаляется.
struct Partial {
    file: std::fs::File,
    temp: TempPath,
    dir: PathBuf,
    name: String,
}

/// Путь временного файла; `None` — файл уже под своим именем.
struct TempPath(Option<PathBuf>);

impl Drop for TempPath {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Partial {
    fn create(dir: &Path, name: &str) -> std::io::Result<Partial> {
        let (file, path) = create_unique(dir, &format!("{name}.crdownload"))?;
        Ok(Partial { file, temp: TempPath(Some(path)), dir: dir.to_path_buf(), name: name.to_string() })
    }

    /// Файл — под своим именем: оно сперва занимается пустым файлом, поэтому чужого переименование не затирает.
    fn finish(self) -> std::io::Result<PathBuf> {
        let Partial { file, mut temp, dir, name } = self;
        drop(file);
        let (claim, path) = create_unique(&dir, &name)?;
        drop(claim);
        if let Some(from) = &temp.0 {
            std::fs::rename(from, &path).inspect_err(|_| _ = std::fs::remove_file(&path))?;
        }
        temp.0 = None;
        Ok(path)
    }
}

/// Новый файл `dir/name` с телом `body` ([`create_unique`]).
fn write_new(dir: &Path, name: &str, body: &[u8]) -> std::io::Result<PathBuf> {
    let (mut file, path) = create_unique(dir, name)?;
    if let Err(e) = file.write_all(body) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}

/// Новый пустой файл `dir/name`: имя — один компонент пути, существующий файл или ссылка не
/// затирается — `имя (1).ext`; Chrome при `allow` пишет поверх (`devtools_download_manager_delegate.cc`).
fn create_unique(dir: &Path, name: &str) -> std::io::Result<(std::fs::File, PathBuf)> {
    let mut parts = Path::new(name).components();
    if !matches!((parts.next(), parts.next()), (Some(Component::Normal(n)), None) if n == name) {
        return Err(std::io::Error::other("file name is not a single path component"));
    }
    std::fs::create_dir_all(dir)?;
    let dot = name.rfind('.').filter(|d| *d > 0).unwrap_or(name.len());
    let dot = if name[..dot].ends_with(".tar") && dot > 4 { dot - 4 } else { dot };
    let (stem, ext) = name.split_at(dot);
    for n in 0..1000 {
        let path = dir.join(if n == 0 { name.to_string() } else { format!("{stem} ({n}){ext}") });
        match std::fs::File::create_new(&path) {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_names_follow_chromium() {
        assert_eq!(descriptor_type(&json!({"name": "camera"})).unwrap(), "videoCapture");
        assert_eq!(descriptor_type(&json!({"name": "camera", "panTiltZoom": true})).unwrap(), "cameraPanTiltZoom");
        assert_eq!(descriptor_type(&json!({"name": "midi", "sysex": true})).unwrap(), "midiSysex");
        assert_eq!(descriptor_type(&json!({"name": "clipboard-write"})).unwrap(), "clipboardSanitizedWrite");
        assert!(descriptor_type(&json!({"name": "push"})).is_err());
        assert!(descriptor_type(&json!({"name": "fullscreen"})).is_err());
        assert!(descriptor_type(&json!({"name": "nope"})).is_err());
    }

    #[test]
    fn midi_sysex_coupling() {
        let mut m = Vec::new();
        let state = |m: &[PermissionOverride], k: &str| m.iter().filter(|o| o.kind == k).map(|o| o.state).collect::<Vec<_>>();
        set_override(&mut m, &None, "midiSysex", PermissionState::Granted);
        assert_eq!(state(&m, "midi"), [PermissionState::Granted]);
        set_override(&mut m, &None, "midi", PermissionState::Denied);
        assert_eq!(state(&m, "midiSysex"), [PermissionState::Denied]);
        assert_eq!(m.len(), 2);
        // `grantPermissions(["midiSysex"])` в Chrome 157: sysex перебирается первым, отказ в `midi` гасит и его.
        for &t in PERMISSION_TYPES {
            set_override(&mut m, &None, t, if t == "midiSysex" { PermissionState::Granted } else { PermissionState::Denied });
        }
        assert_eq!(state(&m, "midi"), [PermissionState::Denied]);
        assert_eq!(state(&m, "midiSysex"), [PermissionState::Denied]);
    }

    /// Сессия закрыта — её записи нет: у каждого прямого соединения ключ свой, и записи копились бы до конца процесса.
    #[test]
    fn closed_session_leaves_no_record() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = Arc::new(NetLoader::start(untra_net::Client::builder(profile.clone())).unwrap());
        let storage = untra_page::StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
        let b = CdpBackend::new(loader, storage, Arc::new(profile), None);
        for key in ["page:1", "page:2"] {
            b.misc_command(key, "T", "Performance.enable", &json!({})).unwrap().unwrap();
        }
        untra_cdp::Backend::session_closed(&*b, "page:1", "T");
        assert_eq!(b.misc.lock().sessions.keys().collect::<Vec<_>>(), ["page:2"]);
    }

    /// Чужое перенаправление уводит вкладку, только пока документ ссылки на месте.
    #[test]
    fn redirected_download_leaves_only_its_own_document() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = Arc::new(NetLoader::start(untra_net::Client::builder(profile.clone())).unwrap());
        let storage = untra_page::StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
        let b = CdpBackend::new(loader, storage, Arc::new(profile), None);
        let id = untra_cdp::Backend::create_page(&*b, "about:blank", None).unwrap().id;
        let state = || b.lock().pages.get(&id).map(|e| (e.loaders, e.issued)).unwrap();
        // Клиент без `allow_private`: переход начнётся, но в сеть не выйдет.
        let to = untra_page::Url::parse("http://127.0.0.1:1/").unwrap();
        let leave = |document| {
            let initiator_url = untra_page::Url::parse("about:blank").unwrap();
            let d = op::DownloadRec {
                url: to.clone(),
                name: None,
                frame: FrameId::MAIN.get(),
                initiator_url,
                initiator_origin: "null".into(),
                referrer: None,
                user_activation: false,
                blob: None,
            };
            b.download_leaves(&id, document, d, to.clone());
        };
        let (document, _) = state();
        let _ = b.load_document_as(&id, "about:blank", None, None);
        let (next, issued) = state();
        assert_ne!(next, document);
        leave(document);
        assert_eq!(state(), (next, issued), "документа ссылки уже нет");
        leave(next);
        assert!(state().1 > issued, "документ ссылки на месте");
    }

    #[test]
    fn opaque_origins_are_refused() {
        assert_eq!(parse_origin("https://example.com/path").unwrap(), "https://example.com");
        assert_eq!(parse_origin("http://localhost:8080/x").unwrap(), "http://localhost:8080");
        assert!(parse_origin("about:blank").is_err());
        assert!(parse_origin("").is_err());
    }
}
