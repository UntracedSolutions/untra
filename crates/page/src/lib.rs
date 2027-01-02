//! untra-page: страница — изолят, контекст с глобальным Window, документ,
//! загрузка HTML, inline-скрипты и `evaluate`.
#![forbid(unsafe_code)]

mod binding;
mod chrome_obj;
mod console;
pub mod dialog;
mod csp;
mod ax_cdp;
mod dom_cdp;
mod embed;
mod emulation;
mod encoding;
mod favicon;
mod fetcher;
mod download;
mod filechooser;
mod frames;
mod history;
mod input;
mod intl;
mod json;
mod idleness;
mod lifecycle;
mod loader;
mod manifest;
mod navigation;
mod navtiming;
mod net_console;
mod netlog;
mod netlog_body;
mod netlog_journal;
#[cfg(test)]
mod netlog_limits_tests;
mod netlog_origin;
mod opensearch;
mod remote;
mod remote_preview;
mod resources;
mod scripts;
mod select;
mod shot_ready;
mod snapshot;
mod turn;
mod wasm;
mod watch;
mod websocket;
mod worker;
mod worlds;

pub use untra_dom::{WebglReduced, fonts_dir, set_angle_dir, set_fonts_dir, set_raster_arch, webgl_reduced};
pub use untra_dom::data_url;
pub use untra_js_core::fpu::Mode as FpuMode;

/// Режим FPU страниц процесса по архитектуре профиля (`profile.meta.os.arch`, ADR 143): на хосте
/// aarch64 профиль x86-64 — FPCR.AH=1 на потоках изолятов и пула V8 (биты NaN x86), если есть
/// FEAT_AFP и V8 собран с патчем; иначе FPCR не трогается. Один раз на процесс, до первого `Page`;
/// повтор с другой архитектурой — ошибка.
pub fn set_fpu_arch(arch: untra_profile::types::Arch) -> Result<FpuMode, String> {
    let x86 = arch == untra_profile::types::Arch::X86_64;
    untra_js_core::fpu::configure(x86).map_err(|got| {
        format!("the FPU mode of this process is already set by a profile of another architecture (mode {got:?}), this profile is {arch:?}: one profile architecture per process")
    })
}

/// Режим FPU страниц процесса ([`set_fpu_arch`]; до вызова — `Native`).
pub fn fpu_mode() -> FpuMode {
    untra_js_core::fpu::mode()
}
pub use untra_dom::{CookieChange, CookieChangeCause, CookieStore, ScriptCookie, ScriptCookies, ScriptSameSite, ScriptSetCookie};
pub use untra_dom::{WebSocketCommand, WebSocketCommands, WebSocketEvent, WebSocketEvents, WebSocketRequest};
pub use untra_dom::{ClipRect, MAX_JPEG_QUALITY, PrintError, PrintParams, Rgba, ScreenshotError, ScreenshotFormat, ScreenshotImage, ScreenshotParams};
pub use untra_dom::{KeyAction, KeyInput, WheelInput};
pub use untra_dom::{MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT, MouseAction, MouseButton, MouseInput, NodeBoxModel, NodeRect};
pub use untra_dom::client_hints_delegate::{HintAllow, HintsPolicy};
pub use untra_web::StorageNamespace;
pub use binding::{BindingCall, PageException};
pub use console::{CONSOLE_LOG_ENTRIES, CONSOLE_LOG_V8_SIZE, CONSOLE_TEXT_MAX, CallFrame, ConsoleMessage, ConsoleSource};
use console::ConsoleLog;
pub use emulation::{DeviceMetrics, Emulation};
pub use untra_dom::agent;
pub use untra_dom::{PermissionOverride, PermissionOverrides};
pub use untra_dom::{GeolocationFix, GeolocationOverride};
pub use favicon::FaviconHistory;
pub use download::{DownloadSource, RequestedDownload};
pub use untra_web::{BlobReadError, DownloadBody};
pub use filechooser::{FileChooserMode, FileChooserOpening, set_file_chooser_mode};
pub use frames::{FrameEvent, FrameRecord, SubFrame};
pub use history::HistoryTraversal;
pub use input::{InputOutcome, NodeInfo, WheelOutcome};
pub use ax_cdp::{AxNode, AxPart, AxPath, AxProp, AxReason, AxRelated, AxRole, AxRoot, AxSource, AxValue};
pub use dom_cdp::{DomBackendRef, DomDocument, DomGroup, DomMaps, DomNode, DomPush, DomRel};
pub use lifecycle::{LIFECYCLE_LOG_ENTRIES, Lifecycle, LifecycleEvent};
pub use worlds::{Automation, ContextEvent, ContextId, ExecutionContext, FrameId, InitScript, ScriptId};
pub use navigation::{NavigationDisposition, NavigationKind, NavigationPost, NavigationReason, RequestedNavigation};
pub use netlog::{NET_BODY_BUDGET, NET_LOG_ENTRIES, NetEntry, NetEvent, NetResponse, NetWatch, Notify};
pub use netlog_journal::{
    Body, BodyCapture, BodyLimits, Direction, Dropped, Initiator, NET_JOURNAL_HEADS, NET_JOURNAL_RECORDS, NetHop, NetJournal, NetProbe, NetRecord, NetReply, NetSocket, NetSource, NetState,
    NetTimings, Unread, WsFrame,
};
pub use remote::{CallArg, Later, Remote, RemoteError, RemoteId, RemoteObject, RemoteOptions, Settled, Thrown};
pub use shot_ready::Unloaded;
pub use turn::Turn;
pub use watch::{ActionKind, ActionMark, Crowded, MASK, PointerKind, PointerMark, Watch, WatchFrame, WatchState};
pub use remote_preview::{EntryPreview, InternalProperty, ObjectPreview, Properties, PropertyDescriptor, PropertyPreview, PropertyQuery};
pub use snapshot::{RefNode, RefSnapshot, SNAPSHOT_AFTER, SNAPSHOT_BEFORE, SNAPSHOT_CLICK, SNAPSHOT_CONTENT, SNAPSHOT_DISPLAY, SNAPSHOT_INVISIBLE, SNAPSHOT_MAX_DEPTH, SNAPSHOT_MAX_NODES, SNAPSHOT_TREE, SnapNode, Snapshot};
pub use loader::{
    BODY_BUFFER, BodySink, CacheMode, Cancelled, CredentialsMode, Destination, LoadError, LoadResult, Ready, RedirectMode, ReferrerPolicy,
    PhaseTimes, RedirectTiming, Reply, Request, RequestMode, RequestSource, ResourceLoader, Response, ResponseTiming,
    StepTiming, Tainting,
};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use untra_bindings::{ContextInfo, FIELD_PLATFORMS, Platform};
use untra_dom::Window;
use untra_profile::Profile;
use untra_profile::types::OsFamily;
pub use url::Url;
use untra_js::event_loop::{self, Rejection, RejectionKind, Uncaught, VirtualClock};
pub use untra_js::event_loop::{IdleReason, LoopWaker, RunLimits, RunOutcome};
use untra_js::testing::HeapStats;
pub use untra_js::InitOptions;
/// Ворота признаков генератора привязок (ADR 023), для `untra features`.
pub use untra_bindings::{FEATURE_GATES, FEATURE_GATES_ALL};
use untra_js::{Gc, Root, Runtime, Scope};
use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::v8;

/// Инициализация V8 на процесс; действует только первый вызов. Уровню 3 (`untra-cli`,
/// `untra-harness`) доступны только типизированные параметры: строку флагов V8 собирает клей
/// (ADR 014, проход 3) — произвольный флаг вроде `--allow-natives-syntax` снял бы границу.
pub fn init(opts: InitOptions) {
    let InitOptions { stress_gc } = opts;
    let mut flags = V8_FEATURE_FLAGS.join(" ");
    if stress_gc {
        flags.push(' ');
        flags.push_str(glue::STRESS_GC_FLAGS);
    }
    glue::init_with_flags(&flags);
}

/// Возможности JS, которые V8 целевого Chrome включает по умолчанию, а V8 крейта держит за
/// флагами (ADR 012 п. 5). Список — `versions.toml`, `[v8].feature_flags`; сверяет `./x ratchet`.
const V8_FEATURE_FLAGS: &[&str] = &[
    "--js-joint-iteration",
    "--js-iterator-join",
    "--js-iterator-includes",
];

/// Порядок собственных ключей встроенных объектов, как в V8 целевого Chrome (ADR 019):
/// `(объект от глобального, ключ, ключ перед которым он стоит, способ)`, исполняется по
/// порядку. Способ `move` — переопределить свойства объекта (`move_key`), `rebuild` —
/// пересобрать объект (`rebuild`, ADR 019 п. 5), `renumber` — перенумеровать ключи
/// глобального объекта (`renumber_key`, ADR 118). Список — `versions.toml`,
/// `[v8.key_order].moves`; сверяют тест `key_order_matches_versions` и `./x ratchet`.
const V8_KEY_ORDER: &[(&str, &str, &str, &str)] = &[
    ("Math", "f16round", "fround", "rebuild"),
    ("Math", "sumPrecise", "tan", "rebuild"),
    ("DataView.prototype", "getFloat16", "getFloat32", "move"),
    ("DataView.prototype", "setFloat16", "getFloat32", "move"),
    ("Intl.Locale.prototype", "variants", "baseName", "move"),
    ("globalThis", "SuppressedError", "globalThis", "renumber"),
    ("globalThis", "Float16Array", "DataView", "renumber"),
    ("globalThis", "DisposableStack", "decodeURI", "renumber"),
    ("globalThis", "AsyncDisposableStack", "decodeURI", "renumber"),
];

/// Собственное свойство: значение или пара геттер/сеттер и атрибуты.
enum Own<'s> {
    Data(v8::Local<'s, v8::Value>, v8::PropertyAttribute),
    Accessor(
        Option<v8::Local<'s, v8::Function>>,
        Option<v8::Local<'s, v8::Function>>,
        v8::PropertyAttribute,
    ),
}

/// Поле объекта-дескриптора, если оно есть (свои свойства данных — без исполнения JS).
fn field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    desc: v8::Local<'s, v8::Object>,
    name: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let k = v8::String::new(scope, name)?;
    if desc.has_own_property(scope, k.into())? {
        desc.get(scope, k.into())
    } else {
        None
    }
}

/// Собственное свойство `key` объекта `obj` по его дескриптору; геттеры не вызываются.
fn own<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: v8::Local<'s, v8::Name>,
) -> Option<Own<'s>> {
    let desc = obj.get_own_property_descriptor(scope, key)?;
    let desc: v8::Local<v8::Object> = desc.try_into().ok()?;
    let flag = |scope: &mut v8::PinScope<'s, '_>, name| {
        field(scope, desc, name).is_some_and(|v| v.boolean_value(scope))
    };
    let mut attr = v8::PropertyAttribute::NONE;
    if !flag(scope, "enumerable") {
        attr = attr | v8::PropertyAttribute::DONT_ENUM;
    }
    if !flag(scope, "configurable") {
        attr = attr | v8::PropertyAttribute::DONT_DELETE;
    }
    if let Some(value) = field(scope, desc, "value") {
        if !flag(scope, "writable") {
            attr = attr | v8::PropertyAttribute::READ_ONLY;
        }
        return Some(Own::Data(value, attr));
    }
    let get = field(scope, desc, "get").and_then(|f| f.try_into().ok());
    let set = field(scope, desc, "set").and_then(|f| f.try_into().ok());
    Some(Own::Accessor(get, set, attr))
}

/// Определяет на `obj` свойство `key` по `prop`.
fn define<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: v8::Local<'s, v8::Name>,
    prop: Own<'s>,
) -> Option<bool> {
    match prop {
        Own::Data(value, attr) => obj.define_own_property(scope, key, value, attr),
        Own::Accessor(get, set, attr) => glue::define_accessor(scope, obj, key, get, set, attr),
    }
}

/// Ключи из массива `own_property_names`/`own_property_symbols`.
fn names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: Option<v8::Local<'s, v8::Array>>,
) -> Vec<v8::Local<'s, v8::Name>> {
    let list = list.expect("ключи объекта");
    (0..list.length())
        .map(|i| {
            let k = list.get_index(scope, i).expect("ключ");
            k.try_into().expect("ключ — имя")
        })
        .collect()
}

/// Строковые ключи `obj` и их порядок с `key` прямо перед `before` (индексы в ключах).
fn string_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: &str,
    before: &str,
) -> (Vec<v8::Local<'s, v8::Name>>, Vec<String>, Vec<usize>) {
    let list = glue::own_property_names(scope, obj);
    let keys = names(scope, list);
    let text: Vec<String> = keys.iter().map(|k| k.to_rust_string_lossy(scope)).collect();
    let at = |name: &str| text.iter().position(|t| t == name);
    let (Some(from), Some(_)) = (at(key), at(before)) else {
        panic!("V8_KEY_ORDER: no key {key} or {before}");
    };
    let mut want: Vec<usize> = (0..keys.len()).filter(|&i| i != from).collect();
    let to = want.iter().position(|&i| text[i] == before).expect("сосед");
    want.insert(to, from);
    (keys, text, want)
}

/// Ставит собственный ключ `key` объекта `obj` перед `before`: свойства от первого
/// несовпадения порядка снимаются с конца и определяются заново в нужном порядке с теми же
/// значениями (той же парой геттер/сеттер) и атрибутами. Без исполнения JS.
fn move_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: &str,
    before: &str,
) {
    let (keys, text, want) = string_keys(scope, obj, key, before);
    let Some(start) = (0..keys.len()).find(|&i| want[i] != i) else {
        return;
    };
    let mut props: Vec<Option<Own>> = keys[start..]
        .iter()
        .map(|&k| Some(own(scope, obj, k).expect("дескриптор")))
        .collect();
    for i in (start..keys.len()).rev() {
        assert_eq!(
            obj.delete(scope, keys[i].into()),
            Some(true),
            "V8_KEY_ORDER: property {} is not configurable",
            text[i]
        );
    }
    for &i in &want[start..] {
        let prop = props[i - start].take().expect("одно определение");
        let done = define(scope, obj, keys[i], prop);
        assert_eq!(done, Some(true), "V8_KEY_ORDER: {} не определено", text[i]);
    }
}

/// Пересборка (ADR 019 п. 5) — когда после нужного места стоят неконфигурируемые свойства:
/// новый обычный объект с прототипом `obj` и всеми его собственными свойствами (те же
/// значения и атрибуты; строковые ключи — с `key` перед `before`, затем символы в прежнем
/// порядке) становится значением свойства `name` владельца `owner`; позиция и атрибуты этого
/// свойства не меняются. Без исполнения JS.
fn rebuild<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    name: v8::Local<'s, v8::Name>,
    obj: v8::Local<'s, v8::Object>,
    key: &str,
    before: &str,
) {
    let (strings, text, want) = string_keys(scope, obj, key, before);
    let list = glue::own_property_symbols(scope, obj);
    let symbols = names(scope, list);
    let order: Vec<v8::Local<v8::Name>> = want.iter().map(|&i| strings[i]).chain(symbols).collect();
    let proto = obj.get_prototype(scope).expect("прототип");
    let fresh = v8::Object::new(scope);
    assert_eq!(fresh.set_prototype(scope, proto), Some(true), "V8_KEY_ORDER: прототип");
    for k in order {
        let prop = own(scope, obj, k).expect("дескриптор");
        let done = define(scope, fresh, k, prop);
        assert_eq!(done, Some(true), "V8_KEY_ORDER: свойство не определено ({text:?})");
    }
    let Some(Own::Data(_, attr)) = own(scope, owner, name) else {
        panic!("V8_KEY_ORDER: owner has no data property");
    };
    let done = owner.define_own_property(scope, name, fresh.into(), attr);
    assert_eq!(done, Some(true), "V8_KEY_ORDER: свойство владельца не заменено");
}

/// Ставит собственный ключ `key` глобального объекта текущего контекста перед `before`:
/// ключи от первого до последнего несовпадения порядка получают те же номера
/// перечисления в нужном порядке (`glue::renumber_global_keys`, ADR 118). Свойства и их
/// ячейки не меняются, ленивые свойства не вычисляются.
fn renumber_key<'s>(scope: &mut v8::PinScope<'s, '_>, global: v8::Local<'s, v8::Object>, key: &str, before: &str) {
    let (keys, _, want) = string_keys(scope, global, key, before);
    let moved: Vec<usize> = (0..keys.len()).filter(|&i| want[i] != i).collect();
    let (Some(&start), Some(&end)) = (moved.first(), moved.last()) else {
        return;
    };
    let order: Vec<v8::Local<v8::Name>> = want[start..=end].iter().map(|&i| keys[i]).collect();
    glue::renumber_global_keys(scope, &order);
}

/// Исполняет `V8_KEY_ORDER` на глобальном объекте нового контекста, до первого скрипта.
fn apply_key_order<'s>(scope: &mut v8::PinScope<'s, '_>, global: v8::Local<'s, v8::Object>) {
    for &(path, key, before, how) in V8_KEY_ORDER {
        let (mut owner, mut obj, mut name) = (global, global, None);
        for part in path.split('.') {
            let k: v8::Local<v8::Name> = v8::String::new(scope, part).expect("имя").into();
            owner = obj;
            obj = match own(scope, obj, k) {
                Some(Own::Data(v, _)) => v.try_into().expect("V8_KEY_ORDER: путь не к объекту"),
                _ => panic!("V8_KEY_ORDER: no data property {path}"),
            };
            name = Some(k);
        }
        match how {
            "move" => move_key(scope, obj, key, before),
            "rebuild" => rebuild(scope, owner, name.expect("путь"), obj, key, before),
            "renumber" => {
                assert_eq!(path, "globalThis", "V8_KEY_ORDER: renumber — только у глобального объекта");
                renumber_key(scope, global, key, before);
            }
            _ => panic!("V8_KEY_ORDER: method {how}"),
        }
    }
}

/// HTML «cross-origin isolated capability»: без неё конструктора
/// `SharedArrayBuffer` на глобальном объекте нет (Chrome 157: `ReferenceError`);
/// сам тип остаётся достижим (`WebAssembly.Memory({shared: true}).buffer`). Межсайтовой
/// изоляции у страницы нет (`crossOriginIsolated` — `false`), поэтому — всегда.
/// Колбэка изолята `SharedArrayBufferConstructorEnabled` крейт `v8` 152.2.0 не
/// связывает: свойство снимается с глобального объекта нового контекста до кода страницы.
pub(crate) fn hide_shared_array_buffer<'s>(scope: &mut v8::PinScope<'s, '_>, global: v8::Local<'s, v8::Object>) {
    let k = v8::String::new(scope, "SharedArrayBuffer").expect("имя");
    global.delete(scope, k.into());
}

/// Срок сторожа по умолчанию на один вход в JS сверху (inline-скрипт, задача
/// цикла, `evaluate`): защита процесса от зависшей страницы. Процессорное
/// время потока: простой и ожидание (`Atomics.wait`, синхронный XHR) не в счёт.
pub const SCRIPT_TIMEOUT: Duration = Duration::from_secs(10);

/// Срок ожидания ответа на навигацию в [`Page::load_url`] по умолчанию. У Chrome
/// общего срока навигации нет (загрузка может «крутиться» без конца); 30 с —
/// срок навигации инструментов поверх DevTools (Puppeteer `page.goto`,
/// Playwright `navigationTimeout`). Страница не верит загрузчику на слово: и
/// при зависшем загрузчике (позже — брокере, ADR 008) поток не ждёт вечно.
pub const NAVIGATION_TIMEOUT: Duration = Duration::from_secs(30);

/// Параметры загрузки страницы.
#[derive(Clone)]
pub struct LoadOptions {
    /// Виртуальные часы цикла событий (`VirtualClock`): сроки таймеров
    /// наступают без реального ожидания. Средство инструментов и тестов; по
    /// умолчанию — часы хоста (ADR 022 п. 4).
    pub virtual_time: bool,
    /// Срок сторожа (`event_loop::set_watchdog`) на inline-скрипт, задачу цикла
    /// и `evaluate`; `None` — выключен. По умолчанию [`SCRIPT_TIMEOUT`].
    pub script_timeout: Option<Duration>,
    /// URL документа: `location`, `document.URL`, происхождение, безопасность
    /// контекста (`[SecureContext]`, `isSecureContext`), имя ресурса inline-скриптов.
    /// `None` — `about:blank`, как у документа без навигации.
    pub url: Option<Url>,
    /// Профиль устройства (неизменяемый, общий): платформа статуса признаков
    /// привязок — ОС `meta.os`. `None` — платформа хоста; всё, что берётся из
    /// профиля, остаётся заглушкой (значений по умолчанию нет).
    pub profile: Option<Arc<Profile>>,
    /// Загрузчик ресурсов (ADR 025): документ [`Page::load_url`] и внешние
    /// скрипты. `None` — сети нет: каждая загрузка подресурса — ошибка сети
    /// (событие `error` элемента).
    pub loader: Option<Arc<dyn ResourceLoader>>,
    /// Срок ожидания ответа на навигацию ([`Page::load_url`]); `None` — без
    /// срока (только для загрузчика, который отвечает сам). По умолчанию
    /// [`NAVIGATION_TIMEOUT`].
    pub navigation_timeout: Option<Duration>,
    /// Хранилище cookies для `document.cookie` (ADR 029), общее с сетью
    /// загрузчика. `None` — cookies у документа нет (геттер — пусто).
    pub cookies: Option<Arc<dyn CookieStore>>,
    /// Пространство имён `localStorage` (HTML §12.2.3): владелец — сессия (профиль), общее
    /// для её страниц. `None` — своё пустое у страницы.
    pub local_storage: Option<StorageNamespace>,
    /// Базы IndexedDB сессии (ADR 073); `None` — свои в памяти у страницы.
    pub idb: Option<untra_web::idb::IdbHost>,
    /// Пространство имён `sessionStorage` (HTML §12.2.2): владелец — вкладка, переживает
    /// навигации в ней. `None` — своё пустое у страницы.
    pub session_storage: Option<StorageNamespace>,
    /// Журнал «вызвано, но не реализовано» (ADR 035): вызовы членов без
    /// поведения с первого скрипта, выдача — [`Page::take_unimplemented`].
    /// Странице не виден. По умолчанию выключен.
    pub unimplemented_log: bool,
    /// Переопределения DevTools (ADR 059), действующие с первого скрипта документа: CDP
    /// хранит их у вкладки и передаёт каждой навигации. `None` (по умолчанию) — нет.
    pub emulation: Option<Emulation>,
    /// Замены прав автоматизации (CDP `Browser.setPermission`), действующие с первого скрипта;
    /// владелец — вкладка. `None` (по умолчанию) — нет: состояния прав только из профиля.
    pub permission_overrides: Option<PermissionOverrides>,
    /// Хранить тела ответов в журнале запросов (`Network.getResponseBody`); по умолчанию выключено —
    /// без CDP тела не копируются.
    pub keep_response_bodies: bool,
    /// Журнал запросов сессии ([`NetJournal`]); владелец — сессия, один на все её страницы и навигации.
    /// `None` (по умолчанию) — ничего не собирается.
    pub net_journal: Option<NetJournal>,
    /// История иконок вкладки (Chrome хранит её в профиле, `favicon_handler.cc`): сохранённые и
    /// неудачные (404) адреса не запрашиваются повторно. Владелец — сессия, как cookies; `None` —
    /// своя у страницы.
    pub favicons: Option<FaviconHistory>,
    /// Наблюдение для окна `--show` ([`Watch`]); владелец — вкладка. `None` (по умолчанию) — нет:
    /// страница ничего не пишет и кадров не снимает.
    pub watch: Option<Arc<Watch>>,
}

impl std::fmt::Debug for LoadOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadOptions")
            .field("virtual_time", &self.virtual_time)
            .field("script_timeout", &self.script_timeout)
            .field("url", &self.url)
            .field("profile", &self.profile.as_ref().map(|p| &p.meta.id))
            .field("loader", &self.loader.is_some())
            .field("navigation_timeout", &self.navigation_timeout)
            .field("cookies", &self.cookies.is_some())
            .field("local_storage", &self.local_storage.is_some())
            .field("session_storage", &self.session_storage.is_some())
            .field("unimplemented_log", &self.unimplemented_log)
            .field("emulation", &self.emulation)
            .field("permission_overrides", &self.permission_overrides)
            .field("keep_response_bodies", &self.keep_response_bodies)
            .field("net_journal", &self.net_journal)
            .field("favicons", &self.favicons.is_some())
            .field("watch", &self.watch.is_some())
            .finish()
    }
}

impl LoadOptions {
    /// Параметры по умолчанию (`const`).
    pub const DEFAULT: LoadOptions = LoadOptions {
        virtual_time: false,
        script_timeout: Some(SCRIPT_TIMEOUT),
        url: None,
        profile: None,
        loader: None,
        navigation_timeout: Some(NAVIGATION_TIMEOUT),
        cookies: None,
        local_storage: None,
        idb: None,
        session_storage: None,
        unimplemented_log: false,
        emulation: None,
        permission_overrides: None,
        keep_response_bodies: false,
        net_journal: None,
        favicons: None,
        watch: None,
    };

    /// Получатель журнала запросов каждой страницы, загруженной с этим загрузчиком
    /// ([`LoadOptions::loader`]): [`NetWatch`] отдаётся при создании журнала — до запроса
    /// документа и до возврата загрузки, на потоке страницы. Без загрузчика запросов нет и
    /// получатель не зовётся. Запросы идут через загрузчик как есть.
    pub fn with_net_watch(mut self, on_create: impl Fn(NetWatch) + Send + Sync + 'static) -> Self {
        self.loader = self.loader.map(|l| netlog::watched(l, Arc::new(on_create)));
        self
    }
}

/// URL документа без навигации.
const ABOUT_BLANK: &str = "about:blank";

/// Платформа статуса признаков Blink для ОС профиля.
fn platform_of(p: &Profile) -> Platform {
    match p.meta.os.family {
        OsFamily::Linux => Platform::Linux,
        OsFamily::Windows => Platform::Win,
    }
}

impl Default for LoadOptions {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Годится ли профиль странице: для платформы его ОС в сборке привязок есть
/// полевое состояние признаков (`untra_bindings::FIELD_PLATFORMS`, ADR 023),
/// иначе форма была бы по одним исходникам, а у Chrome такой нет. `Ok` —
/// платформа привязок. [`Page::load_with`] и [`Page::load_url`] проверяют это
/// сами; вызов заранее — чтобы не ходить в сеть зря.
pub fn check_profile(p: &Profile) -> Result<Platform, String> {
    frame_period(p)?;
    field_platform(p, FIELD_PLATFORMS)
}

/// Платформа ОС профиля, если она есть среди `platforms` — платформ с полевым слоем.
fn field_platform(p: &Profile, platforms: &[Platform]) -> Result<Platform, String> {
    let platform = platform_of(p);
    if !platforms.contains(&platform) {
        return Err(format!(
            "profile {}: OS {:?}: this build has no field trial state for platform {platform:?} (available: {platforms:?}); the page would not match Chrome",
            p.meta.id, p.meta.os.family
        ));
    }
    Ok(platform)
}

/// Период кадров (ADR 042 п. 3): `1 / screen.refresh_rate` профиля; частоты нет — `None`
/// (кадров нет, умолчания нет — ADR 005 п. 1). Ошибка — частота не конечна, не
/// положительна или даёт нулевой период.
fn frame_period(p: &Profile) -> Result<Option<Duration>, String> {
    let Some(hz) = p.screen.refresh_rate else {
        return Ok(None);
    };
    match Duration::try_from_secs_f64(1.0 / hz) {
        Ok(d) if hz.is_finite() && !d.is_zero() => Ok(Some(d)),
        _ => Err(format!("profile {}: screen.refresh_rate = {hz} gives no frame period", p.meta.id)),
    }
}

/// Тело кадра (ADR 042 п. 3): HTML «update the rendering» для дерева кадров главного окна
/// (задача кадра исполняется в его контексте); документы `iframe` обходит `untra-dom`.
fn on_frame<'s>(cx: &mut Scope<'s, '_>, frame_time: Duration) {
    if let Some(top) = untra_js::current_global(cx).and_then(|g| g.downcast::<Window>()) {
        untra_dom::update_the_rendering(cx, top, frame_time);
        watch::frame_done(cx, top);
    }
}

/// Пределы ожидания промиса в [`Page::evaluate`].
pub const EVAL_LIMITS: RunLimits = RunLimits {
    max_tasks: 1_000_000,
    max_time: Duration::from_secs(30),
};

/// Обёртка документа окна `window` — в кэш `document` глобального объекта `context` (после
/// `bind_global` и при каждой смене документа окна, до скрипта): иначе геттер из кэша
/// отдал бы `undefined`. Обёртка — в текущем контексте `scope` (контекст окна). Публична для
/// создателей контекстов окон вне страницы (`FrameHost` тестов): кэш пишется так же.
pub fn cache_document<'s>(scope: &mut v8::PinScope<'s, '_>, context: v8::Local<'s, v8::Context>, window: Gc<'s, Window>) {
    let document = window.document(glue::cx(scope));
    let value = glue::to_js(scope, document);
    let key = glue::cached_accessor_key(scope, untra_bindings::CACHED_WINDOW_DOCUMENT);
    glue::set_cached_value(scope, context, key, value.into());
}

/// Страница. Поля объявлены так, чтобы корни освобождались раньше изолята.
pub struct Page {
    context: GlobalRef<v8::Context>,
    window: Root<Window>,
    /// Ссылки на элементы снимка ([`Page::snapshot_refs`]): корни — до среды.
    refs: snapshot::NodeRefs,
    /// Наблюдение окна `--show` ([`LoadOptions::watch`]); держит узлы — снимается до `runtime`.
    watch: Option<watch::Guard>,
    /// Идентичность документа ([`Page::document_id`]).
    document: u64,
    /// Исполнитель скриптов и разборщик документа (корни — до среды).
    _scripts: std::rc::Rc<scripts::Host>,
    /// Создатель вложенных кадров (ADR 036) и миры (ADR 060): шаблон глобального объекта и
    /// контексты миров — до среды.
    frames: std::rc::Rc<frames::Frames>,
    /// Хозяин окон выбора файлов ([`Page::take_file_choosers`]).
    _file_choosers: std::rc::Rc<filechooser::Choosers>,
    /// Хозяин загрузок ([`Page::take_requested_downloads`]).
    downloads: std::rc::Rc<download::Downloads>,
    /// Загрузки таблиц стилей и изображений элементов (хук потока держит слабо).
    _resources: std::rc::Rc<dyn untra_dom::ResourceHost>,
    /// Выделенные воркеры страницы (ADR 043): при уничтожении страницы завершаются, их
    /// потоки — дожидаются.
    workers: std::rc::Rc<worker::Workers>,
    /// Запрошенная страницей навигация верхнего уровня (хук потока держит слабо).
    navigations: std::rc::Rc<navigation::TopNavigations>,
    /// Журнал консоли страницы ([`Page::console_log`]): аргументы записей — корни, до среды.
    console_log: ConsoleLog,
    runtime: Runtime,
    script_timeout: Option<Duration>,
    /// Журнал запросов страницы с навигации ([`Page::network_log`]).
    net_log: netlog::SharedLog,
    /// Загрузчик живёт, пока жива страница (ответы на начатые загрузки).
    _loader: Option<Arc<dyn ResourceLoader>>,
    /// Кодировка документа (HTML «document's character encoding»).
    encoding: &'static encoding_rs::Encoding,
    /// Тип документа (`document.contentType`).
    content_type: String,
    /// Хранилище cookies документа (ADR 029): живёт, пока жива страница; окну
    /// `untra-dom` передано для `document.cookie`.
    _cookies: Option<Arc<dyn CookieStore>>,
    /// URL документа (итоговый после редиректов у `load_url`).
    url: Url,
    /// Статус ответа документа (`load_url`; у `load_with` — `None`).
    status: Option<u16>,
    /// Статусы редиректов цепочки документа по порядку.
    redirect_statuses: Vec<u16>,
    /// Ответ главного документа (`load_url`; иначе `None`).
    document_response: Option<DocumentResponse>,
    /// Период кадров из профиля (ADR 042 п. 3); у скрытой страницы цикл получает `None`.
    frame_period: Option<Duration>,
    /// Профиль страницы: исходные экран и окно для эмуляции (ADR 059).
    profile: Option<Arc<Profile>>,
    /// Переопределения DevTools страницы (ADR 059).
    emulation: Emulation,
    /// Часовой пояс страницы и её воркеров.
    time_zone: untra_js::TimeZoneGroup,
    /// Готовность снимков ([`Page::screenshot_unloaded`]).
    shot: shot_ready::Shot,
    /// Начало навигации ([`Page::navigation_start`]).
    navigation_start: Option<Instant>,
}

thread_local! {
    /// Журнал ошибок страницы потока (на потоке одна страница, SPEC «Инварианты»):
    /// сколько всего и последние — текст и номер записи консоли, после которой она случилась;
    /// сбрасывается при загрузке страницы.
    static ERROR_LOG: std::cell::RefCell<(usize, Vec<(u64, String)>)> =
        const { std::cell::RefCell::new((0, Vec::new())) };
}

/// Предел списка [`USERINFO`]: разных логинов у страницы единицы, а каждый — проход по тексту каждого исключения.
const USERINFO_ENTRIES: usize = 64;

/// `//логин:пароль@` адресов потока.
#[derive(Default)]
struct Userinfo {
    /// Главного документа: не вытесняется.
    page: Option<String>,
    /// Прочих, без повторов: новые в конце, сверх предела вытесняются старые.
    recent: std::collections::VecDeque<String>,
}

thread_local! {
    /// Логины и пароли документов и скриптов потока ([`note_address`]).
    static USERINFO: std::cell::RefCell<Userinfo> = std::cell::RefCell::default();
}

/// `//логин:пароль@` адреса `url`, как он стоит в тексте.
pub(crate) fn userinfo_part(url: &str) -> Option<String> {
    untra_url::userinfo(url).map(|u| format!("//{u}"))
}

/// Запомнить логин и пароль адреса документа или скрипта: его повторяют тексты исключений
/// ([`hide_userinfo`]).
pub(crate) fn note_address(url: &Url) {
    if let Some(u) = userinfo_part(url.as_str()) {
        note_userinfo(u);
    }
}

/// [`note_address`] для готовой части ([`userinfo_part`]).
pub(crate) fn note_userinfo(u: String) {
    USERINFO.with_borrow_mut(|l| {
        l.recent.retain(|o| *o != u);
        if l.recent.len() >= USERINFO_ENTRIES {
            l.recent.pop_front();
        }
        l.recent.push_back(u);
    });
}

/// Запомнить адрес документа текущего контекста (окна, кадра, воркера) перед [`hide_userinfo`]:
/// из списка его могли вытеснить другие.
fn note_current(cx: &mut Scope<'_, '_>) {
    if let Some(url) = current_url(cx) {
        note_address(&url);
    }
}

/// Текст исключения или предупреждения движка для stderr и журнала ошибок: адреса документов и
/// скриптов страницы, по точному значению, — без логина и пароля, прочее — как есть. Сайту и
/// клиенту CDP уходит исходный текст.
pub(crate) fn hide_userinfo(text: &str) -> String {
    USERINFO.with_borrow(|l| cut(text, l.page.iter().chain(&l.recent)))
}

/// `text` без `//логин:пароль@` из `known`.
pub(crate) fn cut<'a>(text: &str, known: impl IntoIterator<Item = &'a String>) -> String {
    known.into_iter().fold(text.to_string(), |t, u| t.replace(u.as_str(), "//"))
}

/// Сколько последних текстов ошибок держит журнал.
pub const ERROR_LOG_ENTRIES: usize = 200;
/// Сколько байт тела главного документа хранит [`Page::document_response`].
pub const DOCUMENT_BODY_HEAD: usize = 64 * 1024;

/// Ответ главного документа: код, заголовки и начало тела до декодирования.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// Первые `DOCUMENT_BODY_HEAD` байт тела.
    pub body_head: Vec<u8>,
}

/// Строка консоли ошибок страницы (необработанное исключение, отклонение,
/// прерванный сторожем вход, неудачная загрузка скрипта): в stderr и в журнал.
pub(crate) fn log_error(text: &str) {
    eprintln!("{text}");
    let after = console::page().map_or(0, |(log, _)| log.last());
    ERROR_LOG.with(|l| {
        let mut l = l.borrow_mut();
        l.0 += 1;
        if l.1.len() >= ERROR_LOG_ENTRIES {
            l.1.remove(0);
        }
        l.1.push((after, text.to_string()));
    });
}

/// Необработанное исключение или отклонение без брошенного значения ([`Page::exception_log_after`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedException {
    /// Текст V8 целиком: `Uncaught Error: …`, `Uncaught (in promise) Error: …`.
    pub text: String,
    pub rejection: bool,
    /// Место броска с 0; у отклонения — кадра `stack`, если стек снимался.
    pub line: u32,
    pub column: u32,
    pub url: String,
    pub time: std::time::SystemTime,
    /// Стек создания ошибки. Пока страница ведёт журнал ([`LoadOptions::net_journal`]) — и без `Runtime`: кадры, которые
    /// V8 запомнил сам (до `Error.stackTraceLimit`), а если их нет — один кадр без имени функции.
    pub stack: Vec<CallFrame>,
    /// [`PageException::after`].
    pub after: u64,
    /// [`PageException::order`].
    pub order: u64,
    /// Какое по счёту в документе, с 1: в `order` есть и чужие номера, а разрыв здесь — вытесненные.
    pub nth: u64,
}

/// Журнал ошибок текущей страницы потока.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ErrorLog {
    /// Всего ошибок с загрузки (в `messages` — не больше [`ERROR_LOG_ENTRIES`] последних).
    pub total: usize,
    pub messages: Vec<String>,
}

/// Текст в одну строку (сообщения в stderr).
fn one_line(s: &str) -> String {
    s.replace(['\n', '\r'], " ")
}

/// HTML «report an exception»: событие `error` (`ErrorEvent`) на окне; не
/// отменено — `Uncaught …` в stderr одной строкой. Прерванное сторожем — сразу
/// в stderr (это не ошибка страницы).
pub(crate) fn on_error<'s>(cx: &mut Scope<'s, '_>, u: &Uncaught<'s>) {
    let sanitized = !u.interrupted && muted(cx, u.shared_cross_origin, &u.resource);
    // До события `error`: прочитанный его обработчиком `error.stack` стирает кадры.
    let created = if u.interrupted { Vec::new() } else { created_frames(glue::pin(cx), glue::value_local(u.exception), sanitized) };
    let message = match dom_exception_text(glue::pin(cx), glue::value_local(u.exception)) {
        Some(t) => format!("Uncaught {t}"),
        None => u.message.clone(),
    };
    if !u.interrupted {
        let r = if sanitized {
            // HTML «muted errors» (Blink `ErrorEvent::CreateSanitizedError`).
            untra_dom::ErrorReport {
                message: "Script error.".into(),
                filename: String::new(),
                lineno: 0,
                colno: 0,
                error: untra_js::JsValue::null(cx),
            }
        } else {
            untra_dom::ErrorReport {
                message: message.clone(),
                filename: u.resource.clone(),
                lineno: u.line,
                colno: u.column,
                error: u.exception,
            }
        };
        if !untra_dom::report_error(cx, &r) {
            return;
        }
    }
    note_current(cx);
    log_error(&one_line(&hide_userinfo(&message)));
    if !u.interrupted {
        // V8 `reportToFrontend`: чужой непрозрачный скрипт — полный текст без значения, иначе `Uncaught` и значение.
        let place = (u.line.saturating_sub(1), u.column.saturating_sub(1));
        let text = if sanitized { message.clone() } else { "Uncaught".to_string() };
        let note = Note { full: message, rejection: false, created };
        thrown(glue::pin(cx), text, place, u.resource.clone(), glue::value_local(u.exception), !sanitized, note);
    }
}

/// Сведения исключения, для которых брошенное значение читать не нужно.
struct Note {
    full: String,
    rejection: bool,
    created: Vec<CallFrame>,
}

/// Кадры создания ошибки для журнала сбора; консоль не читают — работы нет. Скрипт чужой (`muted`) или кадров нет — место.
fn created_frames<'s>(scope: &mut v8::PinScope<'s, '_>, value: v8::Local<'s, v8::Value>, muted: bool) -> Vec<CallFrame> {
    if !console::journaled() {
        return Vec::new();
    }
    let frames = if muted { Vec::new() } else { console::error_frames(scope, value) };
    if frames.is_empty() { created_at(scope, value).into_iter().collect() } else { frames }
}

/// Где создан объект ошибки: V8 помнит место сам (`ComputeLocationFromSimpleStackTrace`), JS страницы не исполняется.
/// Не помнит — `create_message` берёт место идущего сейчас вызова; оно не о том, и кадра нет.
fn created_at<'s>(scope: &mut v8::PinScope<'s, '_>, value: v8::Local<'s, v8::Value>) -> Option<CallFrame> {
    if !value.is_object() {
        return None;
    }
    let place = |scope: &mut v8::PinScope<'s, '_>, v| {
        let m = v8::Exception::create_message(scope, v);
        let line = u32::try_from(m.get_line_number(scope)?.checked_sub(1)?).ok()?;
        let url = m.get_script_resource_name(scope).filter(|n| n.is_string()).map_or_else(String::new, |n| n.to_rust_string_lossy(scope));
        Some(CallFrame { function_name: String::new(), script_id: String::new(), url, line, column: u32::try_from(m.get_start_column()).ok()? })
    };
    let own = place(scope, value)?;
    let nothing = v8::undefined(scope).into();
    (place(scope, nothing).as_ref() != Some(&own)).then_some(own)
}

/// Запись `Runtime.exceptionThrown` в журнал страницы потока.
fn thrown<'s>(scope: &mut v8::PinScope<'s, '_>, text: String, (line, column): (u32, u32), url: String, value: v8::Local<'s, v8::Value>, with_value: bool, note: Note) {
    console::record(scope, |scope, _, context| {
        let stack = console::thrown_stack(scope, value);
        let value = with_value.then(|| std::rc::Rc::new(GlobalRef::new(scope, value)));
        Some(console::Side::Thrown(console::Uncaught { text, line, column, url, context, time: std::time::SystemTime::now(), stack, value, full: note.full, rejection: note.rejection, created: note.created }))
    });
}

/// Скрипт инструмента, исключение которого — необработанное исключение страницы (V8
/// `V8InspectorSessionImpl::evaluate`: `TryCatch::SetVerbose`, сообщение — в Blink
/// `V8Initializer::MessageHandlerInMainThread`): исходник V8 `DebugEvaluate::Global` — без
/// имени, `ScriptOriginOptions(true, true)` (`shared_cross_origin`, непрозрачный), поэтому
/// событие `error` окна не приглушено (`Uncaught …`, имя ресурса пустое, место броска,
/// исключение); не отменено — `Uncaught …` в журнал ([`on_error`]). Затем контрольная точка
/// микрозадач (`MicrotasksScope` `kRunMicrotasks`). Прерывание сторожем здесь не сообщается.
pub(crate) fn run_tool_script(scope: &mut v8::PinScope<'_, '_>, source: &str) {
    let caught = {
        v8::tc_scope!(let tc, scope);
        let Some(src) = v8::String::new(tc, source) else {
            log_error("source is too large");
            return;
        };
        let name = v8::String::empty(tc);
        let origin = v8::ScriptOrigin::new(tc, name.into(), 0, 0, true, -1, None, true, false, false, None);
        match v8::Script::compile(tc, src, Some(&origin)).and_then(|s| s.run(tc)) {
            Some(_) => None,
            None if tc.can_continue() => tc.exception().map(|e| glue::caught(e, tc.message())),
            None => None,
        }
    };
    if let Some(c) = caught {
        event_loop::report_caught(glue::cx(scope), c);
    }
    glue::microtask_checkpoint(scope);
}

/// URL документа окна текущего контекста; у воркера — URL его скрипта.
fn current_url(cx: &mut Scope<'_, '_>) -> Option<Url> {
    match untra_js::current_global(cx).and_then(|g| g.downcast::<Window>()) {
        Some(window) => Some(window.url(cx)),
        None => worker::WORKER_URL.with(|w| w.borrow().clone()),
    }
}

/// Приглушить ли ошибку (Blink `ExecutionContext::ShouldSanitizeScriptError`):
/// скрипт места броска не `shared_cross_origin` (непрозрачный ответ) и его
/// ресурс — не `data:` и другого происхождения, чем документ. Имя ресурса
/// разбирается относительно URL документа (пустое — сам документ: строковые
/// таймеры без происхождения не приглушаются).
fn muted(cx: &mut Scope<'_, '_>, shared_cross_origin: bool, resource: &str) -> bool {
    if shared_cross_origin {
        return false;
    }
    let Some(doc) = current_url(cx) else { return false };
    match doc.join(resource) {
        Ok(r) if r.scheme() == "data" => false,
        Ok(r) => r.origin() != doc.origin(),
        Err(_) => false,
    }
}

/// `DOMException`: текст консоли Blink (`ToStringForConsole`, «имя: сообщение»).
/// Сообщение V8 у него пусто: `name` и `message` — аксессоры прототипа, а V8 без
/// побочных эффектов читает только свойства данных; Blink подставляет свой текст.
/// Части — `Get(name)` и `Get(message)` с `ToString`: собственное свойство (данные
/// или геттер страницы) важнее аксессора прототипа (Chrome 157: `Uncaught
/// AbortError: X`); исключение при чтении — текст по полям объекта.
fn dom_exception_text<'s>(scope: &mut v8::PinScope<'s, '_>, v: v8::Local<'s, v8::Value>) -> Option<String> {
    let o = v8::Local::<v8::Object>::try_from(v).ok()?;
    let e = glue::unwrap_any(scope, o)?.downcast::<untra_dom::DomException>()?;
    let fallback = e.console_text();
    v8::tc_scope!(let tc, scope);
    let part = |k: &str| {
        let k = v8::String::new(tc, k)?;
        let s = o.get(tc, k.into())?.to_string(tc)?;
        Some(s.to_rust_string_lossy(tc))
    };
    let (name, message) = match (part("name"), part("message")) {
        (Some(n), Some(m)) => (n, m),
        _ => return Some(fallback),
    };
    Some(match (name.is_empty(), message.is_empty()) {
        (true, _) => message,
        (false, true) => name,
        (false, false) => format!("{name}: {message}"),
    })
}

/// Причина отклонения текстом консоли Chrome: `Uncaught (in promise) …`.
fn rejection_text<'s>(scope: &mut v8::PinScope<'s, '_>, reason: v8::Local<'s, v8::Value>) -> String {
    if let Some(t) = dom_exception_text(scope, reason) {
        return format!("Uncaught (in promise) {t}");
    }
    let m = v8::Exception::create_message(scope, reason).get(scope);
    let m = m.to_rust_string_lossy(scope);
    let m = m.strip_prefix("Uncaught ").unwrap_or(&m);
    format!("Uncaught (in promise) {m}")
}

/// HTML «notify about rejected promises»: `unhandledrejection` (не отменено —
/// `Uncaught (in promise) …` в stderr одной строкой) или `rejectionhandled` на окне.
pub(crate) fn on_rejection<'s>(cx: &mut Scope<'s, '_>, r: &Rejection<'s>) {
    // До события, как в [`on_error`].
    let created = if r.kind == RejectionKind::Unhandled && console::journaled() {
        let (reason, scope) = (glue::value_local(r.reason), glue::pin(cx));
        let m = v8::Exception::create_message(scope, reason);
        let resource = m.get_script_resource_name(scope).filter(|n| n.is_string()).map_or_else(String::new, |n| n.to_rust_string_lossy(scope));
        let foreign = muted(cx, m.is_shared_cross_origin(), &resource);
        created_frames(glue::pin(cx), reason, foreign)
    } else {
        Vec::new()
    };
    let not_canceled = untra_dom::report_rejection(cx, r.kind, r.promise, r.reason);
    if r.kind == RejectionKind::Unhandled && not_canceled {
        note_current(cx);
        let s = glue::pin(cx);
        let reason = glue::value_local(r.reason);
        let text = rejection_text(s, reason);
        log_error(&one_line(&hide_userinfo(&text)));
        // Место — где создано значение (у не-`Error` — пусто).
        let stack = console::thrown_stack(s, reason);
        let top = stack.first();
        let place = top.map_or((0, 0), |f| (f.line, f.column));
        let url = top.map_or_else(String::new, |f| f.url.clone());
        thrown(s, "Uncaught (in promise)".to_string(), place, url, reason, true, Note { full: text, rejection: true, created });
    }
}

/// Сообщение о входе, прерванном сторожем.
pub(crate) fn interrupted(what: &str, timeout: Option<Duration>) -> String {
    let ms = timeout.unwrap_or_default().as_millis();
    format!("terminated by the watchdog: {what} ran longer than {ms} ms")
}

/// `String(value)` под `TryCatch` (исключение — пустая строка), затем
/// контрольная точка микрозадач: `toString` страницы мог их поставить.
fn string_of<'s>(scope: &mut v8::PinScope<'s, '_>, v: v8::Local<'s, v8::Value>) -> String {
    let text = {
        v8::tc_scope!(let tc, scope);
        v.to_rust_string_lossy(tc)
    };
    glue::microtask_checkpoint(scope);
    text
}

/// Исход скрипта: значение или исключение текстом `Uncaught …`. Контрольная
/// точка микрозадач — после скрипта (стек JS пуст).
fn run_script<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let out = {
        v8::tc_scope!(let tc, scope);
        let src = v8::String::new(tc, source).ok_or("source is too large")?;
        match v8::Script::compile(tc, src, None).and_then(|s| s.run(tc)) {
            Some(v) => Ok(v),
            None => {
                let msg = tc.exception().map_or_else(
                    || "execution terminated".into(),
                    |e| e.to_rust_string_lossy(tc),
                );
                Err(format!("Uncaught {msg}"))
            }
        }
    };
    glue::microtask_checkpoint(scope);
    out
}

/// Промис, которого ждёт [`Page::evaluate`].
enum Outcome<T> {
    Done(Result<T, String>),
    Pending(GlobalRef<v8::Promise>),
}

/// Результат [`Page::evaluate_json`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Evaluated {
    /// Значение, сериализованное `JSON.stringify` V8.
    Json(String),
    /// Несериализуемое значение: описание (`undefined`, `function`, `symbol`,
    /// `bigint`, `number NaN`, `promise`, `object (not serializable: …)`).
    Opaque(String),
}

/// Значение для [`Page::evaluate_json`] (SPEC «`evaluate_json`»): нативный обход
/// ([`json`]), не `JSON` страницы; `toJSON` и геттеры значения исполняются под
/// сторожем, как `String(value)`.
fn json_of<'s>(scope: &mut v8::PinScope<'s, '_>, v: v8::Local<'s, v8::Value>) -> Evaluated {
    let opaque = |t: &str| Evaluated::Opaque(t.into());
    let out = if v.is_undefined() {
        opaque("undefined")
    } else if v.is_function() {
        opaque("function")
    } else if v.is_symbol() {
        opaque("symbol")
    } else if v.is_big_int() {
        opaque("bigint")
    } else if v.is_promise() {
        opaque("promise")
    } else if let Some(n) = v.number_value(scope).filter(|n| v.is_number() && !n.is_finite()) {
        Evaluated::Opaque(format!("number {n}"))
    } else {
        v8::tc_scope!(let tc, scope);
        let mut text = String::new();
        match json::write(tc, v, 0, &mut text) {
            Ok(true) => Evaluated::Json(text),
            // `toJSON`, вернувший `undefined`.
            Ok(false) => opaque("undefined"),
            Err(why) => Evaluated::Opaque(format!("object (not serializable: {why})")),
        }
    };
    glue::microtask_checkpoint(scope);
    out
}

/// Рендер значения: `String(value)` или JSON.
type Render<T> = for<'s> fn(&mut v8::PinScope<'s, '_>, v8::Local<'s, v8::Value>) -> T;

impl Page {
    /// Загружает HTML из байтов: разбор, затем inline-скрипты в порядке
    /// документа (упрощение среза: после окончания разбора), затем HTML «the
    /// end» (`readyState` «interactive»; `DOMContentLoaded` и `load` — задачи
    /// цикла, исполняются [`Page::run_until_idle`] или ожиданием в
    /// [`Page::evaluate`]). Ошибки скриптов печатаются в stderr, как консоль.
    pub fn load(html: &[u8]) -> Page {
        Self::load_with(html, LoadOptions::default()).expect("без профиля загрузка не отказывает")
    }

    /// [`Page::load`] с параметрами. Байты без транспорта (файл): кодировка — BOM,
    /// затем `<meta charset>` в первых 1024 байтах (HTML «prescan»), иначе UTF-8
    /// (у Chrome для `file:` — определение по содержимому, которое у UTF-8 даёт
    /// UTF-8). Ошибка — ОС профиля, для платформы которой в
    /// сборке привязок нет полевого состояния признаков (`untra_bindings::FIELD_PLATFORMS`,
    /// ADR 023): форма была бы по одним исходникам, а у Chrome такой нет.
    pub fn load_with(html: &[u8], opts: LoadOptions) -> Result<Page, String> {
        Self::load_with_automation(html, opts, Automation::default())
    }

    /// [`Page::load_with`] с состоянием автоматизации вкладки ([`Automation`], ADR 060):
    /// скрипты нового документа и контексты изолированных миров главного кадра — до первого
    /// скрипта документа.
    pub fn load_with_automation(html: &[u8], mut opts: LoadOptions, automation: Automation) -> Result<Page, String> {
        let enc = encoding::sniff_html(html, None, encoding_rs::UTF_8);
        let (text, enc) = encoding::decode(html, enc);
        // Журнал запросов пишет обёртка загрузчика (у `load_url` — с запроса документа).
        let net_log = netlog::NetLog::new(opts.keep_response_bodies, opts.net_journal.clone());
        opts.loader = opts.loader.map(|l| netlog::wrap(l, &net_log));
        Self::load_document(&text, enc, "text/html".into(), ([None, None, None, None, None, None], None), opts, net_log, automation)
    }

    /// Документ из текста (уже декодированного) в кодировке `encoding`; `head` — заголовки
    /// `Permissions-Policy`, `Feature-Policy` (ADR 036 п. 3), `Referrer-Policy`,
    /// `Content-Security-Policy` и `-Report-Only` (ADR 106), `Refresh` ответа и
    /// сведения о навигации ([`navtiming`]; документ из байтов — без них).
    fn load_document(
        html: &str,
        encoding: &'static encoding_rs::Encoding,
        content_type: String,
        head: ([Option<String>; 6], Option<navtiming::Seed>),
        opts: LoadOptions,
        net_log: netlog::SharedLog,
        automation: Automation,
    ) -> Result<Page, String> {
        let (policy, nav) = head;
        let navigation_start = nav.as_ref().map(|n| n.started);
        let (platform, frame_period) = match opts.profile.as_deref() {
            None => (Platform::host(), None),
            Some(p) => {
                let platform = check_profile(p)?;
                // Без таблицы агента страница не создаётся (не тихий откат без неё).
                untra_dom::check_user_agent_sheet(p)?;
                (platform, frame_period(p)?)
            }
        };
        init(InitOptions::default());
        intl::apply(opts.profile.as_deref())?;
        let url = opts
            .url
            .clone()
            .unwrap_or_else(|| Url::parse(ABOUT_BLANK).expect("about:blank"));
        netlog::lock(&net_log).set_page_url(&url);
        // Верхний уровень, создателя нет: безопасность — по URL создания документа; происхождение
        // `data:` непрозрачное и ненадёжное.
        let info = ContextInfo {
            secure: url.scheme() != "data" && untra_dom::is_potentially_trustworthy(&url),
        };
        ERROR_LOG.with(|l| *l.borrow_mut() = (0, Vec::new()));
        USERINFO.set(Userinfo { page: userinfo_part(url.as_str()), ..Userinfo::default() });
        let mut runtime = Building(Some(Runtime::new()));
        let worker_console = console::WorkerConsole::default();
        let console_log = ConsoleLog::new(worker_console.clone(), Some(net_log.clone()));
        let watch = watch::attach(opts.watch.clone(), &net_log);
        let navigations = std::rc::Rc::new(navigation::TopNavigations::new(console_log.clone()));
        // Журнал привязок — потока страницы (ADR 035): флаг ставится каждой
        // загрузкой (прежняя страница потока не оставляет свой) после создания
        // изолята, до установки привязок и первого скрипта; записи прежнего
        // изолята стирает установка привязок нового.
        untra_bindings::set_unimplemented_log(opts.unimplemented_log);
        untra_bindings::set_global_privacy_control(opts.profile.as_deref().is_some_and(|p| p.navigator.gpc()));
        let group = event_loop::ActivityGroup::new();
        let time_zone = intl::time_zone(opts.profile.as_deref(), opts.emulation.as_ref())?;
        let permission_overrides = opts.permission_overrides.clone().unwrap_or_default();
        let emulation = opts.emulation.as_ref().map(|e| e.to_dom(opts.profile.as_deref())).unwrap_or_default();
        let (context, window, host, frames, resources, workers, file_choosers, downloads) = runtime.get().scope(|rs| {
            event_loop::join_group(rs, group.activity());
            event_loop::set_error_hook(rs, on_error);
            event_loop::set_rejection_hook(rs, on_rejection);
            event_loop::set_watchdog(rs, opts.script_timeout);
            if opts.virtual_time {
                event_loop::set_clock(rs, VirtualClock::new());
            } else if let Some(n) = &nav {
                // Часы цикла идут от начала навигации: окно создаётся на `elapsed` позже него.
                event_loop::set_clock(rs, navtiming::NavigationClock::new(n.started));
            }
            let hs = glue::runtime_pin(rs);
            let global_template = untra_glue::install(hs, platform, untra_bindings::GlobalKind::Window)
                .expect("новый изолят");
            let frames = std::rc::Rc::new(frames::Frames::new(
                Some(GlobalRef::new(hs, global_template)),
                opts.loader.clone(),
                opts.script_timeout,
                encoding,
                opts.virtual_time,
            ));
            console_log.attach(&frames);
            let frame_host: std::rc::Rc<dyn untra_dom::FrameHost> = frames.clone();
            untra_dom::set_frame_host(Some(&frame_host));
            let file_choosers = filechooser::install(&frames);
            let downloads = download::install(&frames);
            let resources: std::rc::Rc<dyn untra_dom::ResourceHost> =
                std::rc::Rc::new(resources::Resources { loader: opts.loader.clone() });
            untra_dom::set_resource_host(Some(&resources));
            let workers = std::rc::Rc::new(worker::Workers::new(worker::Config {
                loader: netlog::quiet(&net_log),
                platform,
                script_timeout: opts.script_timeout,
                group: group.clone(),
                time_zone: time_zone.clone(),
                policy: None,
                from_window: true,
                console: worker_console,
                permission_overrides: permission_overrides.clone(),
                journaled: netlog::journaled(&net_log),
            }));
            let worker_host: std::rc::Rc<dyn untra_dom::WorkerHost> = workers.clone();
            untra_dom::set_worker_host(Some(&worker_host));
            let nav_host: std::rc::Rc<dyn untra_dom::TopNavigationHost> = navigations.clone();
            untra_dom::set_top_navigation_host(Some(&nav_host));
            // Ключ кэша `document` — до первого контекста (позже ядро его не примет).
            glue::cached_accessor_key(hs, untra_bindings::CACHED_WINDOW_DOCUMENT);
            // Журнал консоли — приёмник изолята (контексты страницы и кадров — в одном изоляте).
            frames.state().console = console_log.clone();
            glue::set_console_sink(hs, Some(console_log.sink(frames.clone())));
            if console_log.console_journaled() {
                glue::set_console_stack(hs, console::JOURNAL_STACK);
            }
            // `compileStreaming`/`instantiateStreaming` — до первого контекста.
            wasm::install(hs);
            let context = glue::new_context(hs, Some(global_template));
            glue::set_frame_hook(hs, context, on_frame);
            glue::set_frame_period(hs, frame_period);
            let scope = &mut v8::ContextScope::new(hs, context);
            time_zone.join(glue::cx(scope));
            let global = context.global(scope);
            hide_shared_array_buffer(scope, global);
            apply_key_order(scope, global);
            chrome_obj::install(scope, global);
            // Как у окна ниже: эмуляция та же.
            if untra_dom::touch_detection(opts.profile.as_deref(), &emulation) {
                untra_bindings::glue::enable_touch_detection(scope);
            }
            untra_bindings::glue::expose(scope, global, info);
            // Переопределения DevTools — до окна и первого скрипта (на потоке одна страница:
            // прежние стираются).
            untra_dom::set_emulation(glue::cx(scope), None, emulation);
            untra_dom::set_agent(opts.emulation.as_ref().and_then(|e| e.agent.clone()));
            untra_dom::set_permission_overrides(permission_overrides);
            untra_dom::set_geolocation_override(glue::cx(scope), None, opts.emulation.as_ref().and_then(|e| e.geolocation));
            Window::reset_page_focus(opts.emulation.as_ref().is_some_and(|e| e.focus));
            let document = scripts::new_document(glue::cx(scope), &content_type);
            let window =
                untra_dom::new_window(glue::cx(scope), document, url.clone(), opts.profile.clone());
            if let Some(mut n) = nav {
                n.info.elapsed = if opts.virtual_time { Duration::ZERO } else { n.started.elapsed() };
                untra_dom::set_navigation_info(glue::cx(scope), window, n.info);
            }
            untra_dom::set_cookie_store(window, opts.cookies.clone());
            untra_dom::set_storage(glue::cx(scope), window, opts.local_storage.clone(), opts.session_storage.clone());
            untra_dom::set_idb(opts.idb.clone());
            untra_web::set_fetcher(std::rc::Rc::new(fetcher::LoaderFetcher {
                loader: opts.loader.clone(),
                document: url.clone(),
                policy: None,
                loads: Default::default(),
            }));
            untra_dom::set_websocket_connector(Some(std::rc::Rc::new(websocket::Connector {
                loader: opts.loader.clone(),
                console: websocket::Console::Page(console_log.clone()),
            })));
            untra_dom::set_document_info(window, encoding.name(), &content_type);
            untra_dom::set_permissions_policy(glue::cx(scope), window, policy[0].as_deref(), policy[1].as_deref());
            let referrer = policy[2].as_deref().and_then(resources::header_referrer_policy);
            window.set_referrer_policy(referrer.as_deref());
            // Консоль сообщений CSP — страницы потока, слабой ссылкой (без выделения памяти).
            untra_dom::set_csp_console(Some(&console_log.browser_console()));
            untra_dom::set_csp_headers(glue::cx(scope), window, policy[3].as_deref(), policy[4].as_deref());
            // Blink `DocumentLoader::CommitNavigation`: заголовок `Refresh` — до разбора тела.
            untra_dom::handle_http_refresh_header(glue::cx(scope), window, policy[5].as_deref());
            glue::bind_global(scope, context, window);
            cache_document(scope, context, window);
            // Контекст главного мира — в таблице контекстов; скрипты нового документа и миры
            // прежнего документа вкладки — с готовностью «loading», до разбора (ADR 060).
            automation.capture_error_stacks(scope);
            frames.set_top(glue::cx(scope), window, context, info.secure, automation.next_context);
            frames.lifecycle().watch_network(&net_log);
            // Манифест — раньше значка: у Chrome `DidFinishLoad` браузера идёт до обновления значка.
            manifest::watch(glue::cx(scope), window, opts.loader.clone(), frames.lifecycle());
            opensearch::watch(glue::cx(scope), window, netlog::quiet(&net_log), frames.lifecycle());
            favicon::watch(glue::cx(scope), window, opts.loader.clone(), opts.favicons.clone().unwrap_or_default(), frames.lifecycle());
            let top = Root::new(window);
            let before = |cx: &mut Scope<'_, '_>| {
                let w = top.get(cx);
                frames.top_document(cx, w, automation);
                true
            };
            // Блокирующий разбор со скриптами (inline — синхронно, внешние — по доставкам) и «the end».
            let host = scripts::load(
                scope,
                window,
                html,
                &content_type,
                opts.loader.clone(),
                opts.script_timeout,
                encoding,
                lifecycle::Track { frame: FrameId::MAIN, document: 0, log: frames.lifecycle().clone() },
                before,
            );
            // Конец задачи разбора: реакции промисов, исполненных хостом.
            glue::microtask_checkpoint(scope);
            frames.lifecycle().parse_done(std::time::Instant::now());
            (GlobalRef::new(scope, context), Root::new(window), host, frames, resources, workers, file_choosers, downloads)
        });
        runtime.get().scope(|rs| event_loop::set_task_observer(rs, Some(frames.lifecycle().task_observer())));
        let document = net_log.lock().unwrap_or_else(|e| e.into_inner()).document;
        Ok(Page {
            context,
            window,
            refs: Default::default(),
            document,
            _scripts: host,
            frames,
            _file_choosers: file_choosers,
            downloads,
            _resources: resources,
            workers,
            navigations,
            runtime: runtime.finish(),
            script_timeout: opts.script_timeout,
            watch,
            net_log,
            console_log,
            _loader: opts.loader,
            encoding,
            content_type,
            _cookies: opts.cookies,
            url,
            status: None,
            redirect_statuses: Vec::new(),
            document_response: None,
            frame_period,
            profile: opts.profile,
            emulation: opts.emulation.unwrap_or_default(),
            time_zone,
            shot: shot_ready::Shot::default(),
            navigation_start,
        })
    }

    /// Кодировка документа — имя Encoding Standard (`UTF-8`, `windows-1252`,
    /// `Shift_JIS`…), как `document.characterSet` Chrome.
    pub fn character_set(&self) -> &'static str {
        self.encoding.name()
    }

    /// Тип документа (`text/html`, типы XML, текстовые, JSON), как
    /// `document.contentType`.
    pub fn content_type(&self) -> &str {
        &self.content_type
    }

    /// Навигация верхнего уровня (ADR 025): документ `url` запрашивается через
    /// `opts.loader` (обязателен), поток ждёт ответа; URL документа — итоговый
    /// URL после редиректов (`opts.url` не используется); статус ответа не
    /// мешает показу (страница ошибки сервера — тоже документ). Вид документа —
    /// по `Content-Type` (HTML, типы XML — `XMLDocument` разбором XML, текстовые —
    /// обёртка Blink `TextDocument`, JSON — `JSONDocument` в UTF-8; иное — ошибка «тип не
    /// поддержан»), кодировка — HTML «encoding sniffing algorithm» (умолчание —
    /// windows-1252). Затем как
    /// [`Page::load_with`]: подресурсы — через тот же загрузчик. Ошибка — нет
    /// загрузчика, ошибка сети или профиль (как у `load_with`).
    pub fn load_url(url: Url, opts: LoadOptions) -> Result<Page, String> {
        Self::load_url_with_automation(url, opts, Automation::default())
    }

    /// [`Page::load_url`] с состоянием автоматизации вкладки, как [`Page::load_with_automation`]:
    /// навигация верхнего уровня вкладки под CDP передаёт [`Page::automation`] прежней страницы.
    /// Навигация — как из адресной строки Chrome: с активацией пользователя
    /// ([`Request::user_activation`]), кэш по умолчанию; иная — [`Page::load_navigation`].
    pub fn load_url_with_automation(url: Url, opts: LoadOptions, automation: Automation) -> Result<Page, String> {
        let request = Request { user_activation: true, ..Request::navigation(url) };
        Self::load_navigation(request, opts, automation)
    }


    /// Исполняет навигацию окна верхнего уровня, которую запросила страница
    /// ([`Page::take_requested_navigation`]), как [`Page::load_url_with_automation`], но запросом
    /// документа, начатым документом (Blink `FrameLoader::StartNavigation` →
    /// `NavigationRequest`): метод `POST` с телом и `Content-Type` отправки формы
    /// (`FormSubmission::Create`: `SetHttpBody`, `SetHTTPContentType`), иначе `GET`; инициатор —
    /// `initiator_origin` запроса (по нему сеть ставит `Sec-Fetch-Site` и `Origin`
    /// у `POST`); реферер — по политике умолчания `strict-origin-when-cross-origin` (полной политики
    /// инициатора в запросе нет — долг SPEC, навигация верхнего уровня), у `no_referrer` — без него. URL документа — итоговый после
    /// редиректов (фрагмент — как у [`Page::load_url`]).
    /// Активация пользователя — инициатора (`user_activation`; `location.reload()` — навигация документа, переход
    /// LINK, web-triggerable: `?1` только от жеста); перезагрузка (`kind: Reload`,
    /// Blink `FrameLoadType::kReload` → `ReloadType::NORMAL`) — с проверкой кэша
    /// ([`CacheMode::ValidateCache`]). Куда открыть (`disposition`, `window_name`, `opener`) и
    /// тип записи истории (`kind`) — дело вызывающего.
    pub fn load_request(nav: &RequestedNavigation, opts: LoadOptions, automation: Automation) -> Result<Page, String> {
        let policy = if nav.no_referrer { ReferrerPolicy::NoReferrer } else { ReferrerPolicy::default() };
        let (method, headers, body) = match &nav.post {
            Some(p) => ("POST", vec![("Content-Type".to_owned(), p.content_type.clone())], Some(p.body.clone())),
            None => ("GET", Vec::new(), None),
        };
        let request = Request {
            url: nav.url.clone(),
            method: method.into(),
            headers,
            body,
            destination: Destination::Document,
            mode: RequestMode::Navigate,
            referrer: loader::referrer_by(policy, &nav.initiator_url, &nav.url),
            // Переход документа `file:` к `file:` помечен: загрузчик отдаёт локальный файл только такому.
            initiator: Some(match (nav.url.scheme(), nav.initiator_url.scheme()) {
                ("file", "file") => "file://".into(),
                _ => nav.initiator_origin.clone(),
            }),
            credentials: CredentialsMode::Include,
            redirect: RedirectMode::Follow,
            async_or_defer: false,
            synchronous: false,
            source: RequestSource::Fetch,
            use_cors_preflight: false,
            agent: None,
            client_hints: None,
            exempt_headers: Vec::new(),
            referrer_policy: policy,
            ancestors: Vec::new(),
            user_activation: nav.user_activation,
            body_from_history: nav.post_from_history,
            downloads_sandboxed: false,
            cache: if nav.kind == NavigationKind::Reload { CacheMode::ValidateCache } else { CacheMode::Default },
        };
        Self::load_navigation(request, opts, automation)
    }

    /// Навигация верхнего уровня запросом `request` (вид — [`Request::navigation`]: назначение
    /// `document`, режим `navigate`; активация пользователя и режим кэша — от вызывающего,
    /// например CDP `Page.navigate` без активации, `Page.reload` —
    /// [`CacheMode::ValidateCache`]), затем как [`Page::load_url`]. Ошибка — запрос не
    /// навигация верхнего уровня, нет загрузчика, ошибка сети или профиль.
    pub fn load_navigation(request: Request, opts: LoadOptions, automation: Automation) -> Result<Page, String> {
        let Some(watch) = opts.watch.clone() else { return Self::navigate(request, opts, automation) };
        watch.navigating(request.url.as_str());
        Self::navigate(request, opts, automation).inspect_err(|_| watch.navigation_failed())
    }

    fn navigate(request: Request, mut opts: LoadOptions, automation: Automation) -> Result<Page, String> {
        if request.destination != Destination::Document || request.mode != RequestMode::Navigate {
            return Err(format!("{}: request is not a top-level navigation", request.url));
        }
        let url = request.url.clone();
        let loader = opts.loader.clone().ok_or("navigation without a loader")?;
        if let Some(p) = opts.profile.as_deref() {
            check_profile(p)?;
            untra_dom::check_user_agent_sheet(p)?;
        }
        let net_log = netlog::NetLog::new(opts.keep_response_bodies, opts.net_journal.clone());
        let loader = netlog::wrap(loader, &net_log);
        opts.loader = Some(loader.clone());
        let (reply, rx) = Reply::channel();
        let kind = navtiming::kind(&request);
        let has_referrer = request.referrer.as_deref().is_some_and(|r| !r.is_empty());
        let started = std::time::Instant::now();
        loader.start(request, reply);
        if loader.gave_up() {
            return Err(format!("{url}: the page did not load within {} ms", started.elapsed().as_millis()));
        }
        let received = match opts.navigation_timeout {
            Some(d) => rx.recv_timeout(d).map_err(|e| match e {
                mpsc::RecvTimeoutError::Timeout => {
                    format!("{url}: the page did not load within {} ms", d.as_millis())
                }
                mpsc::RecvTimeoutError::Disconnected => format!("{url}: loader dropped the request"),
            }),
            None => rx.recv().map_err(|_| format!("{url}: loader dropped the request")),
        };
        let response = match received? {
            Ok(r) => r,
            Err(e) => return Err(format!("{url}: {}", e.0)),
        };
        // Часы цикла до создания окна нет: начало навигации — по часам хоста (виртуальное время
        // детерминировано — без отступа).
        let response_end = if opts.virtual_time { Duration::ZERO } else { started.elapsed() };
        let info = navtiming::info(kind, &response, response_end, Duration::ZERO, has_referrer, !opts.virtual_time);
        let nav = navtiming::Seed { info, started };
        let doc = encoding::document(&response).map_err(|e| format!("{url}: {e}"))?;
        opts.url = Some(response.navigated_url(&url));
        let policy = [
            "permissions-policy",
            "feature-policy",
            "referrer-policy",
            "content-security-policy",
            "content-security-policy-report-only",
            "refresh",
        ]
        .map(|n| response.header_combined(n));
        let mut page = Self::load_document(&doc.html, doc.encoding, doc.content_type, (policy, Some(nav)), opts, net_log, automation)?;
        page.status = Some(response.status);
        page.redirect_statuses = response.nav.as_ref().map(|n| n.redirects.iter().map(|r| r.status).collect()).unwrap_or_default();
        let head = response.body.len().min(DOCUMENT_BODY_HEAD);
        page.document_response =
            Some(DocumentResponse { status: response.status, headers: response.headers.clone(), body_head: response.body[..head].to_vec() });
        Ok(page)
    }

    /// URL документа: итоговый после редиректов у [`Page::load_url`], иначе
    /// `LoadOptions::url` или `about:blank` (URL загрузки; фрагмент и `history` его не меняют).
    pub fn url(&self) -> &Url {
        &self.url
    }

    /// Статус ответа документа ([`Page::load_url`]); `None` — документ из байтов.
    pub fn status(&self) -> Option<u16> {
        self.status
    }

    /// Ответ главного документа ([`Page::load_url`]): код, заголовки, начало тела; `None` — документ не из сети.
    pub fn document_response(&self) -> Option<&DocumentResponse> {
        self.document_response.as_ref()
    }

    /// Статусы редиректов, пройденных при загрузке документа, по порядку; пусто — без редиректов или документ не из сети.
    pub fn redirect_statuses(&self) -> &[u16] {
        &self.redirect_statuses
    }

    /// Журнал ошибок страницы с загрузки: необработанные исключения, отклонения
    /// без обработчика, входы, прерванные сторожем, неудачные загрузки скриптов
    /// (то, что идёт в stderr). Сообщения `console.*` — в [`Page::console_log`].
    pub fn errors(&self) -> ErrorLog {
        ERROR_LOG.with(|l| {
            let l = l.borrow();
            ErrorLog {
                total: l.0,
                messages: l.1.iter().map(|e| e.1.clone()).collect(),
            }
        })
    }

    /// Вход хоста в главный контекст — задача (Blink: операция браузера приходит
    /// задачей). В её конце контрольная точка микрозадач: реакции промисов, которые
    /// хост исполнил мимо JS (`JsPromise::resolve` точки не ставит), не ждут чужой задачи.
    fn with_scope<R>(
        &mut self,
        f: impl FnOnce(&mut v8::PinScope<'_, '_>, &Root<Window>) -> R,
    ) -> R {
        let (context, window) = (&self.context, &self.window);
        self.runtime.scope(|rs| {
            let hs = glue::runtime_pin(rs);
            let context = context.get(hs);
            let scope = &mut v8::ContextScope::new(hs, context);
            let r = f(scope, window);
            glue::microtask_checkpoint(scope);
            r
        })
    }

    /// Как `with_scope`, в контексте `at` (`None` — главный мир главного кадра); контекста
    /// нет (снят навигацией или кадром) — ошибка, как у Chrome.
    fn with_scope_in<R>(
        &mut self,
        at: Option<ContextId>,
        f: impl FnOnce(&mut v8::PinScope<'_, '_>) -> R,
    ) -> Result<R, String> {
        let Some(id) = at else { return Ok(self.with_scope(|scope, _| f(scope))) };
        let (context, frames) = (&self.context, &self.frames);
        self.runtime.scope(|rs| {
            let hs = glue::runtime_pin(rs);
            let main = context.get(hs);
            let target = {
                let scope = &mut v8::ContextScope::new(hs, main);
                frames.resolve(glue::cx(scope), id)
            };
            let target = target.ok_or_else(|| "Cannot find context with specified id".to_owned())?;
            let scope = &mut v8::ContextScope::new(hs, target);
            let r = f(scope);
            glue::microtask_checkpoint(scope);
            Ok(r)
        })
    }

    /// Скрывает или показывает страницу (ADR 015 п. 5: окно сессии не в фокусе скрыто;
    /// ADR 042 п. 3): у скрытой кадров нет (период цикла — `None`, заказы `requestAnimationFrame`
    /// ждут), при показе — снова период из профиля. Новая страница видима.
    pub fn set_hidden(&mut self, hidden: bool) {
        let period = if hidden { None } else { self.frame_period };
        self.runtime.scope(|rs| glue::set_frame_period(glue::runtime_pin(rs), period));
    }

    /// Переопределения DevTools страницы (ADR 059): для [`LoadOptions::emulation`] следующей
    /// навигации.
    pub fn emulation(&self) -> &Emulation {
        &self.emulation
    }

    /// CDP `Emulation.setDeviceMetricsOverride` (ADR 059): окно просмотра (`innerWidth`,
    /// `innerHeight`, `visualViewport`, медиа-запросы `width`/`height`), плотность
    /// (`devicePixelRatio`, `resolution`), экран и окно (`screen.*`, `outerWidth`, `screenX`)
    /// по Blink `ScreenMetricsEmulator::Apply` из профиля; изменился размер — `resize` окна
    /// и `visualViewport` в следующем кадре. Ошибка — параметры вне пределов Chrome
    /// (`InvalidParams`), состояние не меняется.
    pub fn set_device_metrics_override(&mut self, metrics: DeviceMetrics) -> Result<(), String> {
        metrics.validate()?;
        self.emulation.device_metrics = Some(metrics);
        self.apply_emulation();
        Ok(())
    }

    /// CDP `Emulation.clearDeviceMetricsOverride`: экран и окно — снова из профиля.
    pub fn clear_device_metrics_override(&mut self) {
        self.emulation.device_metrics = None;
        self.apply_emulation();
    }

    /// CDP `Emulation.setEmulatedMedia`: тип носителя (пусто — без переопределения) и
    /// признаки, заменяющие прежние (Blink `MediaFeatureOverrides`: `prefers-color-scheme`,
    /// `prefers-contrast`, `prefers-reduced-motion`, `prefers-reduced-data`,
    /// `prefers-reduced-transparency`, `forced-colors`, `color-gamut`; неверное значение —
    /// без переопределения).
    pub fn set_emulated_media(&mut self, media: &str, features: Vec<(String, String)>) {
        self.emulation.media_type = media.to_owned();
        self.emulation.media_features = features;
        self.apply_emulation();
    }

    /// CDP `Emulation.setFocusEmulationEnabled`: страница в фокусе и тогда, когда отдала его браузеру (`Tab` за край).
    /// У страницы в фокусе видимого действия нет ([`Window::set_focus_emulated`]).
    pub fn set_focus_emulation(&mut self, enabled: bool) {
        self.emulation.focus = enabled;
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            Window::set_focus_emulated(w, cx, enabled);
        });
    }

    /// CDP `Emulation.setTouchEmulationEnabled`: `navigator.maxTouchPoints` (по умолчанию 1)
    /// и медиа-запросы указателя (`coarse`, без наведения), как Blink
    /// `DevToolsEmulator::SetTouchEventEmulationEnabled`. Ошибка — число касаний вне 1..=16
    /// (проверяется и при выключении, как у Chrome).
    pub fn set_touch_emulation(&mut self, enabled: bool, max_touch_points: Option<i32>) -> Result<(), String> {
        let n = emulation::touch_points(max_touch_points)?;
        self.emulation.touch_points = enabled.then_some(n);
        self.apply_emulation();
        Ok(())
    }

    fn apply_emulation(&mut self) {
        let e = self.emulation.to_dom(self.profile.as_deref());
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            untra_dom::set_emulation(cx, Some(w), e);
        });
    }

    /// Список [`LoadOptions::permission_overrides`] изменён: статусы прав документов страницы
    /// обновляются и получают `change`.
    pub fn permission_overrides_changed(&mut self) {
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            untra_dom::permission_overrides_changed(cx, w);
        });
    }

    /// CDP `Page.captureScreenshot` главного кадра ([`untra_dom::capture_screenshot`], ADR 064):
    /// раскладка обновляется перед снимком. До неё — готовые задачи страницы, а пока картинки или шрифты в пути, цикл
    /// идёт ещё не дольше периода кадра (`shot_ready.rs`); что не пришло — [`Page::screenshot_unloaded`]. Байты PNG
    /// или JPEG.
    pub fn capture_screenshot(&mut self, params: ScreenshotParams) -> Result<Vec<u8>, ScreenshotError> {
        self.ready_for_shot(&params);
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            untra_dom::capture_screenshot(cx, w, &params)
        })
    }

    /// Пиксели снимка без кодирования ([`untra_dom::capture_screenshot_pixels`]): что есть сейчас, цикл не идёт. Сразу
    /// за ними [`Page::capture_screenshot`] с теми же `params` снимает тот же кадр, без ожидания.
    pub fn capture_screenshot_pixels(&mut self, params: ScreenshotParams) -> Result<ScreenshotImage, ScreenshotError> {
        self.shot.taken = Some(params);
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            untra_dom::capture_screenshot_pixels(cx, w, &params)
        })
    }

    /// CDP `Page.printToPDF` главного кадра ([`untra_dom::print_to_pdf`]): `beforeprint`,
    /// раскладка по листам, `afterprint`; после — экранная раскладка и прокрутка. Слушатели страницы
    /// идут под сторожем, срок — на каждую рассылку; прерванная печать не отменяет. Байты PDF.
    pub fn print_to_pdf(&mut self, params: PrintParams) -> Result<Vec<u8>, PrintError> {
        let timeout = self.script_timeout;
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            untra_dom::print_to_pdf(cx, w, &params, &mut |cx, what, fire| {
                let ((), fired) = glue::watched(glue::pin(cx), |scope| fire(glue::cx(scope)));
                if fired {
                    log_error(&interrupted(what, timeout));
                }
            })
        })
    }

    /// Исполняет задачи и таймеры цикла событий, пока они есть, в пределах
    /// `limits` (сроки таймеров — по часам цикла).
    pub fn run_until_idle(&mut self, limits: RunLimits) -> RunOutcome {
        self.shot.taken = None;
        // `IdlenessDetector::WillProcessTask` — до задач прокачки.
        self.frames.lifecycle().network_quiet(std::time::Instant::now());
        let out = self.runtime.scope(|rs| event_loop::run_until_idle(rs, limits));
        self.refresh_watch();
        out
    }

    /// [`Page::run_until_idle`], но цикл останавливается между задачами, когда запрошен переход текущего
    /// окна (`location.*`, ссылка, форма; новые окна ожидание не прерывают): `None`, запрос ждёт
    /// [`Page::take_requested_navigation`]. Пределы `limits` — одни на весь вызов.
    pub fn run_until_idle_or_navigation(&mut self, limits: RunLimits) -> Option<RunOutcome> {
        self.shot.taken = None;
        self.frames.lifecycle().network_quiet(std::time::Instant::now());
        let navigations = &self.navigations;
        let out = self.runtime.scope(|rs| event_loop::run_until_idle_or(rs, limits, &|| navigations.has_current()));
        self.refresh_watch();
        out
    }

    /// [`Page::run_until_idle`] с условием остановки: `stop` проверяется между задачами и после пробуждения
    /// [`Page::waker`]; истинное — `None`.
    pub fn run_until_idle_or(&mut self, limits: RunLimits, stop: &dyn Fn() -> bool) -> Option<RunOutcome> {
        self.shot.taken = None;
        self.frames.lifecycle().network_quiet(std::time::Instant::now());
        let out = self.runtime.scope(|rs| event_loop::run_until_idle_or(rs, limits, stop));
        self.refresh_watch();
        out
    }

    /// Пробуждение цикла событий страницы для других потоков ([`event_loop::waker`]).
    pub fn waker(&mut self) -> LoopWaker {
        self.runtime.scope(event_loop::waker)
    }

    /// Состояние и просимый кадр наблюдателю ([`Watch`]), если он есть. Зовёт хозяин потока, когда ни
    /// задания, ни готовой работы страницы нет; просьба кадра его не будит, поэтому пока зритель есть,
    /// хозяин возвращается сюда и без внешнего входа.
    pub fn serve_watch(&mut self) {
        if self.watch.is_none() {
            return;
        }
        let network = self.frames.lifecycle().network_due(std::time::Instant::now());
        // Задержку съёма заметил бы собеседник, чьи сообщения срок работы не предсказывает.
        let pinged = self.workers.alive() || untra_dom::websockets_open() || !matches!(self.idle_reason(), IdleReason::Busy { loads: 0, .. });
        self.with_watch(|at, cx, w| {
            let work = event_loop::known_work(cx);
            let due = [work, network].into_iter().flatten().min();
            at.serve(cx, w, due, due.is_none() && !pinged && !at.loading());
        });
    }

    /// Состояние наблюдателю, если он есть; кадр не снимается.
    fn refresh_watch(&mut self) {
        self.with_watch(|at, cx, w| at.refresh(cx, w));
    }

    /// `f` с наблюдением страницы (`None` — его нет). Контрольной точки микрозадач нет: наблюдение
    /// ничего не исполняет.
    fn with_watch<R>(&mut self, f: impl for<'s> FnOnce(&watch::Attached, &mut Scope<'s, '_>, Gc<'s, Window>) -> R) -> Option<R> {
        let at = self.watch.as_ref()?.attached();
        Some(self.with_window_quiet(|cx, w| f(&at, cx, w)))
    }

    /// `f` в мире страницы без контрольной точки микрозадач.
    fn with_window_quiet<R>(&mut self, f: impl for<'s> FnOnce(&mut Scope<'s, '_>, Gc<'s, Window>) -> R) -> R {
        let (context, window) = (&self.context, &self.window);
        self.runtime.scope(|rs| {
            let hs = glue::runtime_pin(rs);
            let context = context.get(hs);
            let scope = &mut v8::ContextScope::new(hs, context);
            let cx = glue::cx(scope);
            let w = window.get(cx);
            f(cx, w)
        })
    }

    /// Что держит цикл событий (после `run_until_idle` с пределом): готовые задачи и загрузки
    /// либо ближайший таймер ([`event_loop::idle_reason`]). Только чтение.
    pub fn idle_reason(&mut self) -> IdleReason {
        self.runtime.scope(event_loop::idle_reason)
    }

    /// Когда цикл событий страницы снова займётся работой без внешнего входа
    /// ([`event_loop::next_work`]): `None` — работы нет, иначе через сколько (ноль — сейчас).
    /// Хозяин потока страницы по нему прокачивает цикл между своими вызовами, как рендерер Chrome.
    pub fn next_work(&mut self) -> Option<Duration> {
        let quiet = self.frames.lifecycle().network_due(std::time::Instant::now());
        let work = self.runtime.scope(event_loop::next_work);
        // Конец окна тишины сети — тоже работа (событие тишины сети, [`idleness`]).
        match (work, quiet) {
            (Some(w), Some(q)) => Some(w.min(q)),
            (w, q) => w.or(q),
        }
    }

    /// Через сколько страница займётся работой с известным сроком ([`event_loop::known_work`]): ноль — задачи готовы;
    /// открытых сокетов и идущих загрузок не считает — этим отличается от [`Page::next_work`].
    pub fn known_work(&mut self) -> Option<Duration> {
        self.with_window_quiet(|cx, _| event_loop::known_work(cx))
    }

    /// Исполняет выражение или скрипт в мире страницы; результат — `String(value)`
    /// или `Uncaught …`. Промис ждётся в пределах [`EVAL_LIMITS`] (см.
    /// [`Page::evaluate_with`]).
    pub fn evaluate(&mut self, source: &str) -> Result<String, String> {
        self.evaluate_with(source, EVAL_LIMITS)
    }

    /// [`Page::evaluate`]: если результат — промис, цикл событий прокачивается
    /// по задаче до его завершения: исполнен — `String(value)`, отклонён —
    /// `Uncaught (in promise) …` (промис помечается обработанным, как при
    /// ожидании инструментом, — уведомления об отклонении нет). Задач больше
    /// нет, а промис ждёт, или исчерпан предел — ошибка с причиной. Скрипт и
    /// `String(value)` — под сторожем (`LoadOptions::script_timeout`): прерван —
    /// ошибка `terminated by the watchdog: …`; задачи цикла — каждая под своим сроком.
    pub fn evaluate_with(&mut self, source: &str, limits: RunLimits) -> Result<String, String> {
        self.evaluate_core(None, source, limits, true, string_of)
    }

    /// [`Page::evaluate`] с результатом как JSON ([`Evaluated`]). `await_promise` —
    /// ждать промис, как [`Page::evaluate_with`] (пределы [`EVAL_LIMITS`]); иначе
    /// промис — `Opaque("promise")`. Исключение, отклонение, сторож — ошибка, как у `evaluate`.
    pub fn evaluate_json(&mut self, source: &str, await_promise: bool) -> Result<Evaluated, String> {
        self.evaluate_core(None, source, EVAL_LIMITS, await_promise, json_of)
    }

    /// [`Page::evaluate`] в контексте `context` (изолированный мир или главный мир кадра,
    /// CDP `Runtime.evaluate` с `contextId`). Контекста нет — ошибка `Cannot find context with
    /// specified id`; снят, пока ждётся промис, — `Execution context was destroyed.`.
    pub fn evaluate_in_world(&mut self, context: ContextId, source: &str) -> Result<String, String> {
        self.evaluate_core(Some(context), source, EVAL_LIMITS, true, string_of)
    }

    /// [`Page::evaluate_json`] в контексте `context`, как [`Page::evaluate_in_world`].
    pub fn evaluate_json_in_world(&mut self, context: ContextId, source: &str, await_promise: bool) -> Result<Evaluated, String> {
        self.evaluate_core(Some(context), source, EVAL_LIMITS, await_promise, json_of)
    }

    /// Главный кадр страницы.
    pub fn main_frame(&self) -> FrameId {
        FrameId::MAIN
    }

    /// Контекст главного мира главного кадра.
    pub fn main_context(&self) -> ContextId {
        let st = self.frames.state();
        st.find(FrameId::MAIN, None).expect("контекст главного кадра").id
    }

    /// CDP `Page.createIsolatedWorld` (ADR 060; Blink `InspectorPageAgent::CreateIsolatedWorldImpl`):
    /// изолированный мир `name` (один на имя у страницы, Blink
    /// `EnsureInspectorIsolatedWorldWithName`) и его контекст на окне кадра `frame` — свои
    /// встроенные и обёртки DOM, тот же документ; существующий контекст мира кадра — он же.
    /// Новый документ кадра получает новый контекст мира до скриптов страницы. Странице мир не
    /// виден. `grant_universal_access` хранится у мира (долг: доступ мира в обход
    /// происхождения не реализован). Ошибка — нет кадра (`No frame for given id found`).
    pub fn create_isolated_world(&mut self, frame: FrameId, name: &str, grant_universal_access: bool) -> Result<ContextId, String> {
        let frames = self.frames.clone();
        self.with_scope(|scope, _| frames.create_isolated_world(glue::cx(scope), frame, name, grant_universal_access))
    }

    /// CDP `Page.addScriptToEvaluateOnNewDocument`: `source` исполняется в каждом новом
    /// документе каждого кадра страницы (и следующих страниц вкладки через [`Page::automation`])
    /// сразу после создания контекста главного мира, до скриптов документа; `world_name`
    /// (непустой) — в изолированном мире с этим именем (создаётся при надобности), иначе в
    /// главном. Порядок — по номерам. В текущем документе не исполняется. Исключение —
    /// необработанное исключение страницы, как у Chrome (V8 `V8InspectorSessionImpl::evaluate`
    /// с `TryCatch::SetVerbose`): событие `error` окна (не приглушено: исходник инструмента —
    /// `shared_cross_origin`), не отменено — `Uncaught …` в журнал ошибок.
    pub fn add_script_to_evaluate_on_new_document(&mut self, source: &str, world_name: Option<&str>) -> ScriptId {
        self.frames.state().automation.add_script(source, world_name)
    }

    /// CDP `Page.removeScriptToEvaluateOnNewDocument`; нет такого — `Script not found`.
    pub fn remove_script_to_evaluate_on_new_document(&mut self, id: ScriptId) -> Result<(), String> {
        match self.frames.state().automation.remove_script(id) {
            true => Ok(()),
            false => Err("Script not found".into()),
        }
    }

    /// `Runtime.enable`/`Runtime.disable` сессии инструмента в части привязок: новые контексты получают
    /// запомненное только у включённой; `disable` его забывает.
    pub fn set_runtime(&mut self, session: &str, on: bool) {
        self.frames.state().automation.set_runtime(session, on);
        self.capture_error_stacks();
    }

    fn capture_error_stacks(&mut self) {
        let frames = self.frames.clone();
        self.with_scope(|scope, _| frames.state().automation.capture_error_stacks(scope));
    }

    /// `Runtime.addBinding` сессии: функция `name` на глобальном объекте контекста `only`, иначе всех контекстов
    /// мира `context_name` (`None` — всех) с запоминанием для следующих.
    pub fn add_binding(&mut self, session: &str, name: &str, only: Option<ContextId>, context_name: Option<&str>) -> Result<(), String> {
        let frames = self.frames.clone();
        self.with_scope(|scope, _| frames.add_binding(glue::cx(scope), session, name, only, context_name))
    }

    /// `Runtime.removeBinding`: вызовы сессии больше не сообщаются; функции на объектах остаются.
    pub fn remove_binding(&mut self, session: &str, name: &str) {
        self.frames.state().automation.remove_binding(session, name);
    }

    /// Сессия инструмента закрыта: её привязки и ожидания промисов сняты.
    pub fn close_session(&mut self, session: &str) {
        let mut st = self.frames.state();
        st.automation.close_session(session);
        st.remotes.close_session(session);
        drop(st);
        self.capture_error_stacks();
    }

    /// Вызовы привязок с прошлого вызова — только те, у которых есть получатель.
    pub fn take_binding_calls(&mut self) -> Vec<BindingCall> {
        let calls = self.console_log.take_calls();
        self.received(calls)
    }

    /// Вызовы привязок, у которых есть получатель.
    fn received(&self, calls: console::Calls) -> Vec<BindingCall> {
        let st = self.frames.state();
        calls
            .into_iter()
            .filter_map(|(order, after, name, payload, context)| {
                let sessions = st.automation.bindings.listeners(&name);
                (!sessions.is_empty()).then_some(BindingCall { name, payload, context, sessions, after, order })
            })
            .collect()
    }

    /// Необработанные исключения и отклонения с номером [`PageException::order`] больше `after` (держатся
    /// последние 1000); `preview` — объект с превью.
    pub fn exceptions_after(&mut self, after: u64, preview: bool) -> Vec<PageException> {
        let frames = self.frames.clone();
        let thrown = self.console_log.thrown_after(after);
        thrown
            .into_iter()
            .map(|(order, after, t)| {
                let exception = t.context.zip(t.value.as_ref()).and_then(|(ctx, value)| {
                    self.with_scope_in(Some(ctx), |scope| {
                        let v = value.get(scope);
                        match preview {
                            true => remote_preview::wrap_preview(scope, &frames, ctx, Some("console"), v),
                            false => remote::wrap_console(scope, &frames, ctx, v),
                        }
                        .ok()
                    })
                    .ok()
                    .flatten()
                });
                PageException { text: t.text, line: t.line, column: t.column, url: t.url, context: t.context, time: t.time, stack: t.stack, exception, after, order }
            })
            .collect()
    }

    /// Исключения и отклонения с номером больше `after` — как записаны в момент броска. Брошенное значение не читается:
    /// его описание ([`Page::exceptions_after`]) зовёт геттеры прототипов страницы, и чтение журнала было бы ей заметно.
    pub fn exception_log_after(&self, after: u64) -> Vec<LoggedException> {
        let thrown = self.console_log.thrown_after(after);
        let before = self.console_log.thrown_total() - thrown.len() as u64;
        (before + 1..)
            .zip(thrown)
            .map(|(nth, (order, after, t))| LoggedException {
                text: t.full,
                rejection: t.rejection,
                line: t.line,
                column: t.column,
                url: t.url,
                time: t.time,
                stack: if t.stack.is_empty() { t.created } else { t.stack },
                after,
                order,
                nth,
            })
            .collect()
    }

    /// Состояние автоматизации вкладки для следующей навигации верхнего уровня
    /// ([`Page::load_url_with_automation`]): скрипты нового документа и изолированные миры с
    /// контекстом в главном кадре.
    pub fn automation(&self) -> Automation {
        let st = self.frames.state();
        let mut a = st.automation.clone();
        a.bindings.forget_contexts();
        a.next_context = st.next_context;
        a.worlds = st
            .contexts
            .iter()
            .filter(|c| c.frame == FrameId::MAIN && c.announced())
            .filter_map(|c| c.world)
            .map(|i| (st.worlds[i].name.clone(), st.worlds[i].grant))
            .collect();
        a
    }

    /// Живые контексты страницы (главный мир и изолированные миры кадров) в порядке создания;
    /// дальше — журнал [`Page::take_context_events`] (CDP `Runtime.enable`: сначала
    /// `executionContextCreated` для существующих).
    pub fn enable_context_events(&mut self) -> Vec<ExecutionContext> {
        let mut st = self.frames.state();
        st.events.get_or_insert_with(Vec::new);
        st.contexts.iter().filter(|c| c.announced()).map(|c| st.describe(c)).collect()
    }

    /// Главные миры всех кадров, и ещё грузящихся, объявлены (CDP `Runtime.enable`; Blink
    /// `MainThreadDebugger::beginEnsureAllContextsInGroup` → `ChangeType::kDOMWorlds`).
    pub fn force_main_worlds(&mut self) {
        let mut st = self.frames.state();
        let frames: Vec<FrameId> = st.contexts.iter().filter(|c| c.world.is_none()).map(|c| c.frame).collect();
        for frame in frames {
            st.expose(frame);
        }
    }

    /// События контекстов с прошлого вызова (после [`Page::enable_context_events`]): создан
    /// (новый документ кадра, мир, кадр) и снят (навигация кадра, снятие кадра).
    pub fn take_context_events(&mut self) -> Vec<ContextEvent> {
        self.frames.state().take_events().1
    }

    /// События жизненного цикла документов кадров ([`Lifecycle`]) с загрузки или прошлого вызова,
    /// по порядку (последние [`LIFECYCLE_LOG_ENTRIES`]): `DOMContentLoaded` и `load` первого
    /// документа и каждого, открытого `document.open()` (его «init» — [`Lifecycle::Opened`]).
    /// «init» и «commit» навигации шлёт тот, кто её ведёт. `networkAlmostIdle` и `networkIdle`
    /// главного кадра ([`idleness`]) — раз на документ (`LocalFrame::NetworkBecameIdle`), после
    /// `document.open()` — нет; срок их проверки входит в [`Page::next_work`].
    pub fn take_lifecycle_events(&mut self) -> Vec<LifecycleEvent> {
        let log = self.frames.lifecycle().clone();
        self.with_scope(|scope, _| log.settle(glue::cx(scope)));
        log.take()
    }

    /// Начала тишины сети главного кадра: «networkAlmostIdle» и «networkIdle» (Blink
    /// `IdlenessDetector::GetNetworkAlmostIdleTime`/`GetNetworkIdleTime`, [`idleness`]) — для повтора событий при
    /// `Page.setLifecycleEventsEnabled(true)`. Как у Blink, начало есть и тогда, когда окно тишины ещё не прошло.
    pub fn network_quiet_times(&self) -> (Option<Instant>, Option<Instant>) {
        self.frames.lifecycle().network_times()
    }

    /// Отметка журналов страницы: растёт, когда в них появилось новое — событие жизненного цикла,
    /// запрос, его ответ или исход, запись консоли страницы или воркера, запрос навигации верхнего
    /// окна, запрос загрузки. Журналы не читаются: хозяин потока страницы по ней узнаёт, что клиенту есть что
    /// сообщить (CDP шлёт события по готовности, а не при следующей команде).
    pub fn activity(&self) -> u64 {
        netlog::lock(&self.net_log).revision() + self.frames.lifecycle().pushed() + self.console_log.revision() + self.navigations.requested() + self.downloads.requested()
    }

    /// Скрипт под сторожем, при необходимости ожидание промиса, `render` значения.
    fn evaluate_core<T>(
        &mut self,
        at: Option<ContextId>,
        source: &str,
        limits: RunLimits,
        await_promise: bool,
        render: Render<T>,
    ) -> Result<T, String> {
        let timeout = self.script_timeout;
        let first = self.with_scope_in(at, |scope| {
            let (out, fired) = glue::watched(scope, |scope| match run_script(scope, source) {
                Err(e) => Outcome::Done(Err(e)),
                Ok(v) => match v8::Local::<v8::Promise>::try_from(v) {
                    Ok(p) if await_promise => {
                        p.mark_as_handled();
                        Outcome::Pending(GlobalRef::new(scope, p))
                    }
                    _ => Outcome::Done(Ok(render(scope, v))),
                },
            });
            if fired {
                Outcome::Done(Err(interrupted("evaluate", timeout)))
            } else {
                out
            }
        })?;
        let promise = match first {
            Outcome::Done(r) => return r,
            Outcome::Pending(p) => p,
        };
        self.wait(limits, |p| p.settled(at, &promise, render))?
    }

    /// Прокачивает цикл по задаче, пока `poll` не даст исход (промис завершён): задач и
    /// таймеров не осталось или исчерпан предел `limits` — ошибка с причиной.
    fn wait<O>(&mut self, limits: RunLimits, mut poll: impl FnMut(&mut Self) -> Option<O>) -> Result<O, String> {
        let deadline = self
            .runtime
            .scope(event_loop::now)
            .saturating_add(limits.max_time);
        let mut tasks = 0usize;
        let mut last = None;
        loop {
            if let Some(r) = poll(self) {
                return Ok(r);
            }
            match last {
                // `run_until_idle` вернул `Idle` — задач и таймеров не осталось.
                Some(RunOutcome::Idle) => {
                    return Err("Promise was not settled: no tasks or timers left".into());
                }
                Some(RunOutcome::TimeLimit) => {
                    return Err(format!(
                        "Promise was not settled within {} ms",
                        limits.max_time.as_millis()
                    ));
                }
                _ if tasks >= limits.max_tasks => {
                    return Err(format!("Promise was not settled within {tasks} event loop tasks"));
                }
                _ => {}
            }
            last = Some(self.runtime.scope(|rs| {
                let left = deadline.saturating_sub(event_loop::now(rs));
                let step = RunLimits {
                    max_tasks: 1,
                    max_time: left,
                };
                event_loop::run_until_idle(rs, step)
            }));
            tasks += 1;
        }
    }

    /// Исход завершённого промиса: `String(value)` или `Uncaught (in promise) …`.
    fn settled<T>(
        &mut self,
        at: Option<ContextId>,
        promise: &GlobalRef<v8::Promise>,
        render: Render<T>,
    ) -> Option<Result<T, String>> {
        let timeout = self.script_timeout;
        let out = self.with_scope_in(at, |scope| {
            let p = promise.get(scope);
            match p.state() {
                v8::PromiseState::Pending => None,
                v8::PromiseState::Fulfilled => {
                    let v = p.result(scope);
                    match glue::watched(scope, |scope| render(scope, v)) {
                        (_, true) => Some(Err(interrupted("evaluate", timeout))),
                        (text, false) => Some(Ok(text)),
                    }
                }
                v8::PromiseState::Rejected => {
                    let r = p.result(scope);
                    Some(Err(one_line(&rejection_text(scope, r))))
                }
            }
        });
        out.unwrap_or_else(|_| Some(Err("Execution context was destroyed.".into())))
    }

    /// Журнал сетевых запросов страницы с навигации (`load_url`) или загрузки: последние
    /// [`NET_LOG_ENTRIES`] в порядке начала.
    pub fn network_log(&self) -> Vec<NetEntry> {
        netlog::lock(&self.net_log).entries()
    }

    /// Тот же журнал запросов для чтения с любого потока ([`NetWatch`]).
    pub fn network_watch(&self) -> NetWatch {
        NetWatch::of(&self.net_log)
    }

    /// Включает или выключает хранение тел ответов в журнале для следующих ответов
    /// (`LoadOptions::keep_response_bodies` у живой страницы); выключение сбрасывает уже сохранённые.
    pub fn set_keep_response_bodies(&mut self, on: bool) {
        netlog::lock(&self.net_log).set_keep_bodies(on);
    }

    /// Нативный снимок истории сеанса документа (`untra_dom::history_entries`): URL записей и номер
    /// активной. Страница не видит обращения (скрипты не исполняются, `History.prototype` не читается).
    pub fn history_entries(&mut self) -> (Vec<String>, usize) {
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            untra_dom::history_entries(cx, window.get(cx))
        })
    }

    /// Навигация окна верхнего уровня, которую запросила страница (`location.href = …`,
    /// `location.assign`/`replace`/`reload`, `history.go(0)`, переход по ссылке, отправка формы, в
    /// том числе в новое окно) после прошлого вызова: сначала новые окна в порядке запроса (каждое
    /// открывается), затем навигация своего окна (из нескольких подряд — последняя). Цикл событий
    /// не идёт, скрипты не исполняются. Исполнить запрос (загрузить документ, события
    /// CDP) — дело вызывающего; перед фиксацией нового документа — [`Page::dispatch_unload`].
    pub fn take_requested_navigation(&mut self) -> Option<RequestedNavigation> {
        self.navigations.take()
    }

    /// Есть ли неисполненный запрос навигации ([`Page::take_requested_navigation`]).
    pub fn has_requested_navigation(&self) -> bool {
        self.navigations.has()
    }

    /// Запрошен ли уход самой страницы: запрос новой вкладки её документ не меняет.
    pub(crate) fn leaves(&self) -> bool {
        self.navigations.has_current()
    }

    /// Выгрузка документа перед фиксацией нового документа навигации
    /// (`untra_dom::unload_top_document`: `pagehide`, `visibilitychange`, `unload`, затем кадры);
    /// после неё страница новых навигаций не запрашивает. Повторный вызов — ничего. Затем
    /// контрольная точка микрозадач; задачи не исполняются.
    pub fn dispatch_unload(&mut self) {
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            untra_dom::unload_top_document(cx, window.get(cx));
            glue::microtask_checkpoint(scope);
        });
    }

    /// Сколько запросов страницы ещё без ответа (ожидание «сеть утихла»).
    pub fn pending_requests(&self) -> usize {
        netlog::lock(&self.net_log).pending()
    }

    /// Текущий URL документа (`location.href`): меняется `history.pushState`/`replaceState`, обходом
    /// истории и навигацией к фрагменту; [`Page::url`] — URL загрузки.
    pub fn document_url(&mut self) -> Url {
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            window.get(cx).url(cx)
        })
    }

    /// `document.title`.
    pub fn title(&mut self) -> String {
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            let d = w.document(cx);
            untra_dom::document_title(cx, d)
        })
    }

    /// Текущие значения поля формы с `id` (`None` — нет такого поля).
    pub fn field_state(&mut self, id: &str) -> Option<untra_dom::FieldState> {
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            let d = w.document(cx);
            untra_dom::field_state_by_id(cx, d, id)
        })
    }

    /// Вычисленный стиль элемента с `id`: пары «имя — значение» в порядке `getComputedStyle`
    /// (`None` у значения — не перенесено); `None` — нет элемента или профиля.
    pub fn computed_style(&mut self, id: &str) -> Option<Vec<(String, Option<String>)>> {
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            let d = w.document(cx);
            untra_dom::computed_style_by_id(cx, d, id).map(|v| v.entries())
        })
    }

    /// Полная сборка мусора (средство тестов, странице не видно).
    pub fn collect_garbage(&mut self) {
        self.runtime.scope(untra_js::testing::collect_garbage);
    }

    /// Только для тестов (cargo-feature `testing`, включается лишь из
    /// `[dev-dependencies]`): полная сборка без обхода стека вне JS — точный
    /// счёт живых объектов (`testing::collect_garbage_precise`).
    #[cfg(feature = "testing")]
    pub fn collect_garbage_precise(&mut self) {
        self.runtime.scope(untra_js::testing::collect_garbage_precise);
    }

    /// Только для тестов (cargo-feature `testing`): следующий съём не ждёт отдыха после прежних и не
    /// знает их цен — тесты на виртуальных часах снимают чаще, чем позволил бы настоящий отдых.
    #[cfg(feature = "testing")]
    pub fn forget_capture_costs_for_testing(&self) {
        if let Some(w) = &self.watch {
            w.attached().forget_costs();
        }
    }

    /// Только для тестов (cargo-feature `testing`): съёмы стоят `cost`, какой бы ни была машина:
    /// столько ждут от следующего, по этой цене идёт и отдых после него.
    #[cfg(feature = "testing")]
    pub fn expect_capture_cost_for_testing(&self, cost: Duration) {
        if let Some(w) = &self.watch {
            w.attached().expect_cost(cost);
        }
    }

    /// Только для тестов (cargo-feature `testing`): в кадре зрителя сейчас был бы неготовый вложенный кадр;
    /// `None` — не было бы и кадра.
    #[cfg(feature = "testing")]
    pub fn frame_is_partial_for_testing(&mut self) -> Option<bool> {
        let shots = untra_dom::FrameShots::default();
        self.capture_frame_for_testing(640, 400, untra_dom::CaptureLayout::Ready, &shots).ok().flatten().map(|c| c.partial)
    }

    /// Только для тестов (cargo-feature `testing`): раскладок на потоке страницы.
    #[cfg(feature = "testing")]
    pub fn layout_count_for_testing(&self) -> u64 {
        untra_dom::layout_count_for_testing()
    }

    /// Только для тестов (cargo-feature `testing`): съём кадра зрителя в любой точке между
    /// задачами, без правил [`Page::serve_watch`] ([`untra_dom::capture_frame`]).
    #[cfg(feature = "testing")]
    pub fn capture_frame_for_testing(
        &mut self,
        max_w: u32,
        max_h: u32,
        layout: untra_dom::CaptureLayout,
        shots: &untra_dom::FrameShots,
    ) -> Result<Option<untra_dom::CapturedFrame>, untra_dom::ScreenshotError> {
        self.with_window_quiet(|cx, w| untra_dom::capture_frame(cx, w, max_w, max_h, layout, shots))
    }

    /// Начало навигации документа по часам хоста (Blink `DocumentLoadTiming::NavigationStart`): от него же отсчитан
    /// `performance.timeOrigin`. `None` — документ создан без запроса ([`Page::load_with`]).
    pub fn navigation_start(&self) -> Option<Instant> {
        self.navigation_start
    }

    /// Число раскладок документов на потоке страницы, с вложенными кадрами: растёт только на исполненной раскладке, запрос
    /// геометрии без изменений её не повторяет (Blink `probe::UpdateLayout`).
    pub fn layout_count() -> u64 {
        untra_dom::layout_count_for_testing()
    }

    /// Размеры куч V8 и cppgc.
    pub fn heap_stats(&mut self) -> HeapStats {
        self.runtime.scope(untra_js::testing::heap_stats)
    }

    /// Журнал «вызвано, но не реализовано» (ADR 035) с загрузки или прошлой
    /// выдачи: `("Интерфейс.член", число)` по убыванию числа, при равенстве — по
    /// имени; выдача очищает. Без `LoadOptions::unimplemented_log` — пусто.
    /// Журнал — потока изолята; `Page` не `Send`, поэтому вызов всегда на нём.
    pub fn take_unimplemented(&mut self) -> Vec<(String, u32)> {
        untra_bindings::take_unimplemented()
    }
}

impl Drop for Page {
    /// Приёмник консоли изолята держит `frames`: снимается, пока изолят жив, — `Frames`
    /// (шаблон глобального объекта, контексты миров) освобождается вместе с полями страницы,
    /// до среды, а не при снятии реестра в `Runtime`. Там же снимаются незавершённые потоковые
    /// компиляции WebAssembly (их корни и приёмники V8 живут в таблице потока).
    fn drop(&mut self) {
        release_isolate(&mut self.runtime);
        netlog::leave(&self.net_log);
    }
}

/// Снимает приёмник консоли, наблюдателя задач (держит журнал событий с корнями окон),
/// соединитель `WebSocket` потока (держит журнал консоли с корнями аргументов; каналы
/// страницы разорваны — Blink `ContextDestroyed`), незавершённые потоковые компиляции
/// WebAssembly, чтения тел и ожидания подресурсов документов, пока изолят жив, и сеть `fetch()` потока: загрузчик
/// отпускается вместе со страницей, а не деструкторами потока при его выходе (у главного
/// потока под Windows прочие потоки к ним уже оборваны).
fn release_isolate(runtime: &mut Runtime) {
    untra_dom::set_websocket_connector(None);
    untra_web::clear_fetcher();
    runtime.scope(|rs| {
        untra_web::cancel_wasm_streams();
        untra_web::cancel_body_reads();
        untra_dom::release_subresources();
        glue::set_console_sink(glue::runtime_pin(rs), None);
        event_loop::set_task_observer(rs, None);
    });
}

/// Среда строящейся страницы: паника конструктора до появления `Page` снимает приёмник
/// консоли (он держит `Frames`) и потоковые компиляции, пока изолят жив, — как `Drop` страницы.
struct Building(Option<Runtime>);

impl Building {
    fn get(&mut self) -> &mut Runtime {
        self.0.as_mut().expect("среда строящейся страницы")
    }

    fn finish(mut self) -> Runtime {
        self.0.take().expect("среда строящейся страницы")
    }
}

impl Drop for Building {
    fn drop(&mut self) {
        if let Some(runtime) = &mut self.0 {
            release_isolate(runtime);
        }
    }
}

#[cfg(test)]
mod tests {
    /// Список логинов для [`super::hide_userinfo`]: без повторов и не длиннее предела; недавние на
    /// месте, вытесненные — нет.
    #[test]
    fn userinfo_list_is_bounded() {
        use super::{USERINFO, Url, hide_userinfo, note_address};
        let len = || USERINFO.with_borrow(|l| l.recent.len());
        for _ in 0..3 {
            note_address(&Url::parse("http://bob:pw@h/").unwrap());
        }
        assert_eq!(len(), 1);
        for i in 0..1000 {
            note_address(&Url::parse(&format!("http://n{i}@h/")).unwrap());
        }
        assert_eq!(len(), 64);
        assert_eq!(hide_userinfo("http://n999@h/ http://n936@h/ http://n935@h/"), "http://h/ http://h/ http://n935@h/");
    }

    /// Профиль ОС без полевого слоя признаков (ADR 023) — отказ; слой есть — платформа.
    #[test]
    fn os_without_field_layer_is_refused() {
        use super::{Platform, field_platform};
        let text = include_str!("../../profile/examples/windows-x64-cft157-ref.json");
        let win = untra_profile::load(text).expect("пример профиля");
        let err = field_platform(&win, &[Platform::Mac, Platform::Linux]).expect_err("Windows без полевого слоя");
        assert!(err.contains("field trial state"), "{err}");
        assert_eq!(field_platform(&win, &[Platform::Win]), Ok(Platform::Win));
    }

    /// `V8_KEY_ORDER` — построчная копия `[v8.key_order].moves` из `versions.toml`.
    #[test]
    fn key_order_matches_versions() {
        let toml = include_str!("../../../versions.toml");
        let mut lines = toml.lines().skip_while(|l| l.trim() != "[v8.key_order]");
        assert!(lines.next().is_some(), "нет раздела [v8.key_order]");
        let section: Vec<&str> = lines
            .take_while(|l| !l.starts_with('['))
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        let mut want = vec!["moves = ["];
        let rows: Vec<String> = super::V8_KEY_ORDER
            .iter()
            .map(|(o, k, b, h)| format!("[\"{o}\", \"{k}\", \"{b}\", \"{h}\"],"))
            .collect();
        want.extend(rows.iter().map(String::as_str));
        want.push("]");
        if rows.is_empty() {
            want = vec!["moves = []"];
        }
        assert_eq!(section, want);
    }

    /// Загрузчик: HTML маршрута сразу; запрос без маршрута не отвечает до закрытия страницы.
    struct Hang {
        routes: Vec<(&'static str, &'static str)>,
        held: std::sync::Mutex<Vec<(String, super::Reply)>>,
    }

    impl super::ResourceLoader for Hang {
        fn start(&self, request: super::Request, reply: super::Reply) {
            let Some((_, body)) = self.routes.iter().find(|(u, _)| *u == request.url.as_str()) else {
                self.held.lock().unwrap().push((request.url.path().to_owned(), reply));
                return;
            };
            reply.send(Ok(super::Response {
                nav: None,
                status: 200,
                status_text: String::new(),
                headers: vec![("content-type".into(), "text/html".into())],
                body: body.as_bytes().to_vec(),
                url: request.url,
                redirects: vec![],
                tainting: Default::default(),
            }));
        }
    }

    /// Долгая задача после `DOMContentLoaded` — не тишина сети (Blink `IdlenessDetector::DidProcessTask`).
    #[test]
    fn busy_task_is_not_network_idle() {
        const BUSY: &str = "{ const e = performance.now() + 700; while (performance.now() < e); }";
        busy_not_idle(&format!("<!DOCTYPE html><script>addEventListener('DOMContentLoaded', () => setTimeout(() => {BUSY}, 0))</script>"));
        // Слушатель `load` — в задаче разбора, вне цикла.
        busy_not_idle(&format!("<!DOCTYPE html><script>addEventListener('load', () => {BUSY})</script>"));
    }

    fn busy_not_idle(html: &str) {
        use std::time::Instant;
        for _ in 0..5 {
            let start = Instant::now();
            let mut p = super::Page::load_with(html.as_bytes(), super::LoadOptions::DEFAULT).unwrap();
            let limits = super::RunLimits { max_tasks: 1000, max_time: super::Duration::from_secs(5) };
            p.run_until_idle(limits);
            p.run_until_idle(limits);
            let names: Vec<&str> = p.take_lifecycle_events().into_iter().map(|e| e.kind.name()).collect();
            let spent = start.elapsed();
            assert!(spent >= super::Duration::from_millis(700), "задача исполнена");
            // Вне задачи прошло больше окна (машина занята) — тишина законна, замер негоден.
            if spent >= super::Duration::from_millis(1200) {
                continue;
            }
            assert_eq!(names, ["DOMContentLoaded", "load"]);
            return;
        }
        panic!("машина занята: ни одного годного замера");
    }

    /// Кадр с отложенным `load` (его кадр не загружен) снят: из ожидания журнала уходит (корень
    /// окна не держится), `load` родителя его не ждёт, своего `load` в журнале нет (Chrome 157).
    #[test]
    fn removed_frame_leaves_lifecycle_pending() {
        let l = std::sync::Arc::new(Hang {
            routes: vec![("https://a.test/", "<iframe id=a src=/a></iframe>"), ("https://a.test/a", "<iframe src=/b></iframe>")],
            held: Default::default(),
        });
        let opts = super::LoadOptions { virtual_time: true, loader: Some(l.clone()), ..super::LoadOptions::DEFAULT };
        let mut p = super::Page::load_url(super::Url::parse("https://a.test/").unwrap(), opts).unwrap();
        let limits = super::RunLimits { max_tasks: 1000, max_time: super::Duration::from_secs(5) };
        p.run_until_idle(limits);
        // Тишина сети — по настенным часам (окно 0,5 с, как `IdlenessDetector`), а не по
        // виртуальному времени цикла: наступит ли она между прогонами, зависит от скорости машины.
        // Здесь проверяется `load`; тишина сети — в тестах `idleness` и `cli` `cdp_lifecycle`.
        let names = |p: &mut super::Page| -> Vec<(bool, &str)> {
            p.take_lifecycle_events()
                .into_iter()
                .filter(|e| !matches!(e.kind, super::Lifecycle::NetworkAlmostIdle | super::Lifecycle::NetworkIdle))
                .map(|e| (e.frame == super::FrameId::MAIN, e.kind.name()))
                .collect()
        };
        assert_eq!(names(&mut p), [(true, "DOMContentLoaded"), (false, "DOMContentLoaded")]);
        assert_eq!(p.frames.lifecycle().pending(), 2, "load главного и кадра a ждут");
        assert_eq!(p.evaluate("document.getElementById('a').remove(); 1").unwrap(), "1");
        p.run_until_idle(limits);
        assert_eq!(names(&mut p), [(true, "load")]);
        assert_eq!(p.frames.lifecycle().pending(), 0);
        // Запрос `/b` был; `load` главного кадра наступил в цикле — значок вкладки (ADR 102).
        let held: Vec<String> = l.held.lock().unwrap().iter().map(|(u, _)| u.clone()).collect();
        assert_eq!(held, ["/b", "/favicon.ico"]);
    }

    /// Новый документ в окне кадра: отметки `:hover`/`:active` прежнего не остаются — его элемент,
    /// перенесённый в новый документ, без них.
    #[test]
    fn reused_window_drops_user_marks() {
        use untra_bindings::HTMLIFrameElementMethods as Frame;
        let profile = untra_profile::load(include_str!("../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
        let opts = super::LoadOptions {
            virtual_time: true,
            url: super::Url::parse("https://a.test/").ok(),
            profile: Some(std::sync::Arc::new(profile)),
            ..super::LoadOptions::DEFAULT
        };
        let html = "<!DOCTYPE html><style>body{margin:0}</style><iframe id=f></iframe>";
        let mut p = super::Page::load_with(html.as_bytes(), opts).unwrap();
        let limits = super::RunLimits { max_tasks: 1000, max_time: super::Duration::from_secs(5) };
        p.run_until_idle(limits);
        p.evaluate("w=f.contentWindow;old=w.document;old.body.innerHTML='<div id=d style=height:50px>d</div>';d=old.getElementById('d');1").unwrap();
        p.with_scope(|scope, window| {
            let cx = super::glue::cx(scope);
            let main = window.get(cx);
            let iframe = untra_dom::hit_test(cx, main, 20.0, 20.0).expect("iframe");
            let w = <untra_dom::Node as Frame<untra_dom::Dom>>::content_window(iframe, cx).expect("окно кадра");
            for action in [untra_dom::MouseAction::Move, untra_dom::MouseAction::Down] {
                let input = untra_dom::MouseInput {
                    action,
                    x: 20.0,
                    y: 20.0,
                    button: untra_dom::MouseButton::Left,
                    buttons: 1,
                    click_count: 1,
                    modifiers: 0,
                    force: None,
                };
                untra_dom::dispatch_mouse(cx, w, &input);
            }
        });
        // Документы кадра — quirks: голые `:hover`/`:active` у не-ссылки не совпадают (Blink
        // `ShouldMatchHoverOrActive`, selector_checker.cc:431).
        assert_eq!(p.evaluate("d.matches('#d:hover')+','+d.matches('#d:active')").unwrap(), "true,true");
        p.evaluate("f.srcdoc='<p>new';1").unwrap();
        p.run_until_idle(limits);
        let moved = "(w===f.contentWindow)+','+(old!==w.document)+','+(w.document.body.append(d),d.matches('#d:hover'))+','+d.matches('#d:active')";
        assert_eq!(p.evaluate(moved).unwrap(), "true,true,false,false");
    }
}
