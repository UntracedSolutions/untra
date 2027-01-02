//! `untra-net`: сетевой клиент режима «запрос» с TLS и HTTP/2 как у Chrome.
//!
//! Интерфейс — обмен сообщениями (ADR 008: `net` живёт в брокере):
//! [`ClientBuilder`] из профиля и параметров сессии, затем
//! [`Client::fetch`]`(`[`FetchRequest`]`) -> `[`FetchResponse`].
#![forbid(unsafe_code)]

mod agent;
mod cache;
mod chrome;
mod clear_site_data;
mod client;
mod client_hints;
mod document_cookie;
mod guard;
mod header_map;
mod headers;
mod hsts;
mod libcxx_hash;
mod wtf_hash;
pub mod obstacle;
mod transfer;
mod navigation;
mod observe;
mod nested;
mod port_util;
mod preflight;
mod priority;
mod proxy_bypass;
mod registry;
mod subresource;
mod websocket;
mod www;

/// Хранилище cookies: разбор `Set-Cookie`, сопоставление, пределы и запись на диск (ADR 154).
pub mod cookies;

/// Множество адресов, запрещённых для запросов страницы (ADR 154).
pub mod ssrf;

use std::fmt;

use serde::{Deserialize, Serialize};

pub use cache::{DISK_BYTES as CACHE_DISK_BYTES, MEMORY_BYTES as CACHE_MEMORY_BYTES};
pub use client::{Client, ClientBuilder, MAX_REDIRECTS, session_header_refused};
pub use document_cookie::DocumentScope;
pub use guard::ResolveOverride;
pub use observe::{Observer, Received, hide_authorization};
pub use priority::{PriorityHandle, RequestPriority};
pub use proxy_bypass::ProxyBypassRules;
pub use subresource::{UpdateViaCache, service_worker_script_cache};
pub use transfer::{ticks_of, time_ticks};
pub use websocket::{MAX_BUFFER as WS_MAX_BUFFER, WebSocketRequest, WsCommand, WsConnection, WsEvent, WsHeld, WsSent};

/// Регистрируемый домен хоста (Chrome `GetDomainAndRegistry` с
/// `INCLUDE_PRIVATE_REGISTRIES`, как у `SchemefulSite`): по реестру общих
/// суффиксов вместе с частными (`github.io`), неизвестный суффикс — последняя
/// метка. `host` — канонический хост URL (`Url::host`: строчный, IDN в
/// punycode, IPv6 в скобках). У IP, пустого хоста, публичного суффикса и
/// безточечного имени (`localhost`) — `None`: сайт по ним — сам хост.
/// Конечная точка хоста сохраняется (`a.com.` — `a.com.`).
pub fn registrable_domain(host: &str) -> Option<String> {
    subresource::registrable(host)
}

/// Запрос. Заголовки клиент ставит сам: значения устройства — из профиля,
/// постоянные для версии Chrome — из её таблицы, прочие — по правилам Fetch
/// из вида запроса.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchRequest {
    pub url: String,
    pub method: String,
    pub body: Option<Vec<u8>>,
    pub kind: RequestKind,
    /// Fetch «cache mode» (`fetch()`, `Request.cache`).
    #[serde(default)]
    pub cache: CacheMode,
    /// Происхождение документа верхнего уровня (ASCII; `null` —
    /// непрозрачное) для ключа HTTP-кэша подресурса; у документа верхнего
    /// уровня — его же происхождение. `None` — неизвестно: подресурс идёт
    /// мимо кэша (иначе запись кадра другого сайта была бы общей для всех
    /// страниц).
    #[serde(default)]
    pub top_frame: Option<String>,
    /// Инициатор навигации верхнего уровня (`URLRequest::initiator`,
    /// происхождение документа, начавшего её; ASCII, `null` — непрозрачное);
    /// `None` — из адресной строки. По нему и цепочке редиректов —
    /// `sec-fetch-site` и контекст SameSite cookies навигации; в ключе
    /// HTTP-кэша инициатор другого сайта — префикс `cn_`.
    #[serde(default)]
    pub navigation_initiator: Option<String>,
    /// Навигация (верхнего уровня или кадра) начата активацией пользователя
    /// (`ResourceRequest::TrustedParams::has_user_activation`): только тогда
    /// `sec-fetch-user: ?1` (`SetSecFetchUserHeader`). Умолчание
    /// [`FetchRequest::navigate`] — `true` (адресная строка: ввод
    /// пользователя), прочих конструкторов и serde — `false`; навигацию,
    /// начатую документом, вызывающий помечает по активации документа.
    #[serde(default)]
    pub user_activation: bool,
    /// Реферер навигации верхнего уровня (URL документа-инициатора или
    /// вычисленное значение; у CDP `Page.navigate` — его `referrer`); `None` —
    /// без реферера. На каждом шаге редиректа — заново по политике.
    #[serde(default)]
    pub navigation_referrer: Option<String>,
    /// Политика реферера навигации верхнего уровня: по ней `referer` и
    /// `origin` небезопасного метода; умолчание — `strict-origin-when-cross-origin`.
    #[serde(default)]
    pub navigation_referrer_policy: ReferrerPolicy,
    /// Тип тела навигации (`Navigate`, `Nested`): `content-type` формы
    /// (`application/x-www-form-urlencoded`, `multipart/form-data; boundary=…`,
    /// `text/plain`), его ставит Blink вместе с телом `body`. Посылается при
    /// методе не GET/HEAD; редирект со сменой метода на GET его снимает
    /// (`RedirectUtil::UpdateHttpRequest`). `None` — без заголовка. У
    /// подресурса не используется (тип — в заголовках автора).
    #[serde(default)]
    pub navigation_content_type: Option<String>,
    /// `navigation_content_type` взят из записи истории: форму повторно отправляет браузер
    /// (`Page.reload`, F5, переход по истории к записи `POST`; Chromium
    /// `CommitNavigationParams::post_content_type`). Тогда заголовок ставит браузерный процесс
    /// после `user-agent` и `origin` (`navigation_request.cc:2117-2132`), и место держится на
    /// всех шагах редиректа. `false` — тип среди заголовков рендерера: отправка формы и
    /// `location.reload()`.
    #[serde(default)]
    pub navigation_content_type_from_history: bool,
    /// Тождество непрозрачного сайта верхнего уровня документа (у `Subresource`
    /// и `Nested`; как непрозрачный `top_frame_site` его `NetworkIsolationKey`):
    /// один на документ верхнего уровня, общий для всех его запросов и кадров,
    /// — по нему раздел cookies (CHIPS), когда верхний уровень непрозрачен
    /// (`top_frame` или последний из `Nested::ancestors` — `null`). `None` —
    /// новое тождество на каждый `fetch` (раздел не общий с другими
    /// запросами документа). У `Navigate` не используется: сайт — URL шага.
    /// Только в памяти процесса: serde его не переносит.
    #[serde(skip)]
    pub opaque_top_level: Option<cookies::PartitionNonce>,
    /// Клиентские подсказки по политике разрешений документа (ADR 120): у `Nested` и
    /// `Subresource`. `None` — политика неизвестна: возможности `ch-*` по умолчанию
    /// (`EnableForSelf` — своему верхнему уровню при цепочке предков того же
    /// происхождения). У `Navigate` не используется.
    #[serde(default)]
    pub client_hints: Option<ClientHintsPolicy>,
    /// Заголовки сессии отладчика (`Network.setExtraHTTPHeaders`). В навигации (`Navigate`,
    /// `Nested`) — на каждом шаге редиректа: одноимённый заголовок профиля заменяется,
    /// прочие встают на место заголовков вне таблицы. У `Subresource` — поверх заголовков
    /// автора и мимо запретов Fetch, которые действуют только на [`Subresource::headers`];
    /// `Cookie` — до первого редиректа. Пусто — запрос прежний.
    #[serde(default)]
    pub extra_headers: Vec<(String, String)>,
    /// Команда `setUserAgentOverride` (ADR 161): `User-Agent`, `Accept-Language` и подсказки `Sec-CH-UA*`. `None` —
    /// значения профиля. Запросам самих service worker не ставится.
    #[serde(default)]
    pub agent: Option<Box<untra_profile::agent::AgentOverride>>,
    /// `stale-while-revalidate` подресурса. У навигаций не используется: их так не обслуживает и Chrome.
    #[serde(default)]
    pub stale: StaleMode,
}

/// Клиентские подсказки запроса документа по его политике разрешений (ADR 120): чему
/// разрешает возможность `ch-*` каждой подсказки (Chromium `PermissionsPolicy::
/// IsFeatureEnabledForOrigin` с картой `GetClientHintToPolicyFeatureMap`) и что включено
/// сверх сохранённого `Accept-CH` верхнего уровня. У навигации кадра — политика верхнего
/// уровня с контейнерной политикой кадра (браузер,
/// `UpdateIFramePermissionsPolicyWithDelegationSupportForClientHints`), у подресурса —
/// политика документа (Blink `FrameFetchContext::AddClientHintsIfNecessary`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientHintsPolicy {
    /// Происхождение документа верхнего уровня (ASCII; `null` — непрозрачное): по нему
    /// сохранённый набор `Accept-CH` (`main_frame_origin`).
    pub top: String,
    /// Подсказки (имена `Accept-CH`, регистр не важен), включённые сверх сохранённых:
    /// `<meta http-equiv="accept-ch">` и `delegate-ch` верхнего уровня, у кадра — подсказки,
    /// чей список контейнерной политики содержит верхний уровень.
    pub enabled: Vec<String>,
    /// Списки разрешённых по подсказкам (имя `Accept-CH` → список); подсказке без записи
    /// не разрешено никому.
    pub allow: Vec<(String, HintAllowlist)>,
}

/// Список разрешённых происхождений возможности (Chromium `PermissionsPolicy::Allowlist`
/// без непрозрачных: подсказки им не посылаются).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HintAllowlist {
    /// `*` — любому происхождению.
    pub all: bool,
    /// Выражения происхождений (`OriginWithPossibleWildcards`, сериализация `CSPSource`:
    /// `https://a.example`, `https://*.a.example`, `https://a.example:*`, `https:`).
    pub origins: Vec<String>,
}

impl FetchRequest {
    /// Навигация верхнего уровня из адресной строки (с активацией
    /// пользователя): `GET` без тела.
    pub fn navigate(url: impl Into<String>) -> FetchRequest {
        FetchRequest {
            url: url.into(),
            method: "GET".into(),
            body: None,
            kind: RequestKind::Navigate,
            cache: CacheMode::Default,
            top_frame: None,
            navigation_initiator: None,
            user_activation: true,
            navigation_referrer: None,
            navigation_referrer_policy: ReferrerPolicy::default(),
            navigation_content_type: None,
            navigation_content_type_from_history: false,
            opaque_top_level: None,
            client_hints: None,
            extra_headers: Vec::new(),
            agent: None,
            stale: StaleMode::Refuse,
        }
    }

    /// Подресурс документа: `GET` без тела.
    pub fn subresource(url: impl Into<String>, sub: Subresource) -> FetchRequest {
        FetchRequest {
            url: url.into(),
            method: "GET".into(),
            body: None,
            kind: RequestKind::Subresource(sub),
            cache: CacheMode::Default,
            top_frame: None,
            navigation_initiator: None,
            user_activation: false,
            navigation_referrer: None,
            navigation_referrer_policy: ReferrerPolicy::default(),
            navigation_content_type: None,
            navigation_content_type_from_history: false,
            opaque_top_level: None,
            client_hints: None,
            extra_headers: Vec::new(),
            agent: None,
            stale: StaleMode::Refuse,
        }
    }

    /// Загрузка файла по ссылке с атрибутом `download` (`RenderFrameHostImpl::DownloadURL`): `GET` без тела мимо кэша.
    /// Инициатор, реферер и политика — поля `navigation_*`; `user_activation`, `extra_headers`, `client_hints` и `agent` не
    /// используются. Перенаправление на чужой источник не исполняется: [`FetchStream::cross_origin_redirect`].
    pub fn download(url: impl Into<String>) -> FetchRequest {
        FetchRequest { kind: RequestKind::Download, cache: CacheMode::Disabled, user_activation: false, ..FetchRequest::navigate(url) }
    }

    /// Навигация вложенного кадра, начатая документом: `GET` без тела.
    pub fn nested(url: impl Into<String>, nested: Nested) -> FetchRequest {
        FetchRequest {
            url: url.into(),
            method: "GET".into(),
            body: None,
            kind: RequestKind::Nested(nested),
            cache: CacheMode::Default,
            top_frame: None,
            navigation_initiator: None,
            user_activation: false,
            navigation_referrer: None,
            navigation_referrer_policy: ReferrerPolicy::default(),
            navigation_content_type: None,
            navigation_content_type_from_history: false,
            opaque_top_level: None,
            client_hints: None,
            extra_headers: Vec::new(),
            agent: None,
            stale: StaleMode::Refuse,
        }
    }
}

/// Как запрос обходится с записью кэша, устаревшей в пределах `stale-while-revalidate`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StaleMode {
    /// Проверить до ответа.
    #[default]
    Refuse,
    /// Отдать сразу с признаком [`FetchResponse::stale`] (`LOAD_SUPPORT_ASYNC_REVALIDATION`; Blink — у всех `GET`
    /// подресурсов). Вызывающий обязан затем послать тот же запрос с [`StaleMode::Revalidate`].
    Accept,
    /// Фоновая проверка (`ResourceFetcher::RevalidateStaleResource`): как `Refuse`, приоритет `kVeryLow`.
    Revalidate,
}

/// Fetch «cache mode»: как запрос пользуется HTTP-кэшем сессии.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CacheMode {
    /// Свежая запись — без сети, устаревшая — условным запросом.
    #[default]
    Default,
    /// Мимо кэша: не читать и не писать.
    NoStore,
    /// Как у клиента без кэша: не читать, не писать и, в отличие от [`CacheMode::NoStore`],
    /// без `Pragma` и `Cache-Control` (`LOAD_DISABLE_CACHE` без `LOAD_BYPASS_CACHE`).
    Disabled,
    /// Не читать, ответ записать.
    Reload,
    /// Любую запись — условным запросом.
    NoCache,
    /// Любая запись без проверки, нет записи — сеть.
    ForceCache,
    /// Любая запись без проверки, нет записи — [`NetError::CacheMiss`].
    OnlyIfCached,
}

/// Вид запроса.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestKind {
    /// Навигация верхнего уровня; инициатор —
    /// [`FetchRequest::navigation_initiator`] (без него `sec-fetch-site: none`).
    Navigate,
    /// Подресурс документа (ADR 030).
    Subresource(Subresource),
    /// Навигация вложенного кадра (`iframe`, `frame`), начатая документом.
    Nested(Nested),
    /// Загрузка файла по ссылке с `download` ([`FetchRequest::download`]).
    Download,
}

/// Навигация вложенного кадра: данные, из которых клиент выводит
/// `sec-fetch-site`, `sec-fetch-dest`, `referer` и контекст SameSite cookies
/// (Chromium `NavigationRequest` подкадра); `sec-fetch-user` — по
/// [`FetchRequest::user_activation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nested {
    pub destination: FrameDestination,
    /// Происхождение инициатора (документа, начавшего навигацию), сериализация
    /// ASCII; `null` — непрозрачное.
    pub initiator: String,
    /// Реферер (URL документа или вычисленное по политике значение); `None` —
    /// без реферера. На каждом шаге редиректа — заново по политике.
    pub referrer: Option<String>,
    pub referrer_policy: ReferrerPolicy,
    /// Происхождения документов-предков кадра от родителя до верхнего уровня
    /// (ASCII; `null` — непрозрачное): из них — «site for cookies».
    pub ancestors: Vec<String>,
}

/// Назначение навигации кадра (значение `sec-fetch-dest`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrameDestination {
    Iframe,
    Frame,
    /// Документ `<object>` (`GetDestinationFromFrameTreeNode`, navigation_request.cc:762-763).
    Object,
    /// Документ `<embed>` (navigation_request.cc:764-765).
    Embed,
    /// Кадр `<fencedframe>` (navigation_request.cc:753-754).
    FencedFrame,
}

/// Запрос подресурса: данные Fetch, из которых клиент выводит заголовки.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subresource {
    pub destination: Destination,
    pub mode: RequestMode,
    pub credentials: Credentials,
    /// Происхождение инициатора (документа), сериализация ASCII; `null` —
    /// непрозрачное. Для `sec-fetch-site`, `origin`, режима `same-origin`,
    /// учётных данных и контекста SameSite cookies.
    pub initiator: String,
    /// Реферер: URL документа (или уже вычисленное по политике значение);
    /// `None` — без реферера. На каждом шаге редиректа — заново по политике.
    pub referrer: Option<String>,
    pub referrer_policy: ReferrerPolicy,
    /// Скрипт с `async` или `defer`: не блокирует разбор, приоритет ниже.
    pub async_or_defer: bool,
    /// Загрузка синхронная (`XMLHttpRequest` с `async=false`, `importScripts`): наивысший приоритет
    /// (Blink `FetchParameters::MakeSynchronous`, fetch_parameters.cc:104-112).
    #[serde(default)]
    pub synchronous: bool,
    /// Заголовки автора (`fetch()`, `XMLHttpRequest`) в порядке добавления;
    /// запрещённые Fetch имена отбрасываются, значения одного имени
    /// склеиваются через `, `, `accept` и `accept-language` автора заменяют
    /// значения по умолчанию (ADR 033).
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// Fetch «redirect mode».
    #[serde(default)]
    pub redirect: RedirectMode,
    /// Кто создал запрос с заголовками автора: от этого зависит порядок их
    /// вставки в `HTTPHeaderMap` Blink (ADR 033).
    #[serde(default)]
    pub source: RequestSource,
    /// Fetch «use-CORS-preflight flag»: предварительный запрос CORS нужен
    /// даже простому запросу (XHR со слушателями `upload` и телом).
    #[serde(default)]
    pub use_cors_preflight: bool,
}

/// Источник запроса с заголовками автора. У подресурсов без них не важен.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestSource {
    /// `fetch()`: Blink вставляет имена автора по алфавиту (`FetchHeaderList` —
    /// `std::multimap` без учёта регистра).
    #[default]
    Fetch,
    /// `XMLHttpRequest`: вставка — обход собственной `HTTPHeaderMap` XHR
    /// (имена в порядке `setRequestHeader`, `content-type` тела — последним).
    Xhr,
    /// `navigator.sendBeacon`: заголовки автора как у `fetch()`, но приоритет
    /// `kVeryLow` (`ResourceFetcher::ComputeLoadPriority`, контекст BEACON).
    Beacon,
}

/// Fetch «redirect mode»: следовать, сетевая ошибка или вернуть ответ-редирект.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RedirectMode {
    #[default]
    Follow,
    Error,
    Manual,
}

/// Fetch «response tainting» итогового ответа: `basic` — того же
/// происхождения, `cors` — другого, прошедший проверку CORS, `opaque` —
/// другого в режиме `no-cors`. У навигации — `basic`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResponseTainting {
    #[default]
    Basic,
    Cors,
    Opaque,
}

/// Fetch «destination» подресурса (значение `sec-fetch-dest`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Destination {
    Script,
    Style,
    Image,
    Font,
    /// `fetch()`, `XMLHttpRequest` и прочие без назначения.
    Empty,
    /// Скрипт Dedicated Worker (`sec-fetch-dest: worker`).
    Worker,
    /// Скрипт Shared Worker (`sec-fetch-dest: sharedworker`).
    SharedWorker,
    /// Дорожка `<track>` (`sec-fetch-dest: track`).
    Track,
    /// Медиа `<audio>` (`sec-fetch-dest: audio`); `range: bytes=0-`, `accept-encoding: identity`.
    Audio,
    /// Медиа `<video>` (`sec-fetch-dest: video`); как `Audio`.
    Video,
    /// Предзагрузка `<link rel=prefetch>`: `sec-fetch-dest: empty`, `sec-purpose: prefetch`.
    Prefetch,
    /// Веб-манифест `<link rel=manifest>` (`sec-fetch-dest: manifest`, режим `cors`;
    /// `ManifestFetcher::Start`: учётные данные `include` при `crossorigin=use-credentials`,
    /// иначе `omit`).
    Manifest,
    /// Иконка сайта (`MultiResolutionImageResourceFetcher`): `sec-fetch-dest: image`,
    /// ресурс `kRaw` — срочность выше картинки.
    Favicon,
    /// JSON-модуль (`import … with { type: "json" }`): `sec-fetch-dest: json`
    /// (`module_script_loader.cc:104-141`, `kFetchDestinationJsonCssModules`).
    Json,
    /// Text-модуль: `sec-fetch-dest: text`.
    Text,
    /// Подресурсный WebBundle (`web_bundle_loader.cc:45`): `sec-fetch-dest: webbundle`, режим `cors`.
    WebBundle,
    /// XSLT-таблица (`xsl_style_sheet_resource.cc:45`): `sec-fetch-dest: xslt`.
    Xslt,
    /// Модуль `audioWorklet.addModule()` (`worklet_global_scope.cc:327-331`, модульный
    /// скрипт, режим `cors`): `sec-fetch-dest: audioworklet`.
    AudioWorklet,
    /// Модуль `CSS.paintWorklet.addModule()`: `sec-fetch-dest: paintworklet`.
    PaintWorklet,
    /// Главный скрипт service worker (`CreateRequestForServiceWorkerScript`,
    /// `service_worker_loader_helpers.cc:274-394`): запрос строит браузер —
    /// `sec-fetch-dest: serviceworker`, `service-worker: script`, без клиентских
    /// подсказок; режим кэша — [`service_worker_script_cache`]. И регистрация, и
    /// проверка обновления (`service_worker_single_script_update_checker.cc:156-159`).
    ServiceWorker,
    /// `importScripts()` классического service worker при установке: запрос Blink из
    /// воркера — синхронный (`worker_global_scope.cc:449`, `FetchParameters::MakeSynchronous`
    /// `kHighest`, fetch_parameters.cc:104-112), без клиентских подсказок
    /// (`WorkerFetchContext::AddAdditionalRequestHeaders`, worker_fetch_context.cc:232-249);
    /// `sec-fetch-dest: script`, режим `no-cors`.
    ServiceWorkerImportScripts,
    /// Статический импорт модульного service worker при установке: модуль Blink из воркера
    /// (`service_worker_global_scope.cc:300-306`) — `sec-fetch-dest: serviceworker`, режим
    /// `cors`, `Origin` от Blink, без клиентских подсказок.
    ServiceWorkerModuleImport,
    /// Импортированный скрипт при проверке обновления: запрос строит браузер
    /// (`CreateRequestForServiceWorkerScript` с `is_main_script = false`,
    /// service_worker_loader_helpers.cc:350-388) — порядок [`Destination::ServiceWorker`] без
    /// `service-worker`; классический (`mode: NoCors`) — `sec-fetch-dest: script`, модульный
    /// (`mode: Cors`) — `serviceworker`.
    ServiceWorkerUpdateImport,
    /// Отчёт о нарушении CSP (`PingLoader::SendViolationReport`, `ping_loader.cc:154-189`):
    /// `sec-fetch-dest: report`.
    Report,
    /// Картинка `<object>` (`ImageLoader`, `image_loader.cc:491-495`): `sec-fetch-dest: object`.
    Object,
    /// Картинка `<embed>` (`image_loader.cc:496-500`): `sec-fetch-dest: embed`.
    Embed,
}

/// Fetch «mode» подресурса (значение `sec-fetch-mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestMode {
    NoCors,
    Cors,
    SameOrigin,
}

/// Fetch «credentials mode»: посылать ли cookies и принимать ли `Set-Cookie`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Credentials {
    Omit,
    SameOrigin,
    Include,
}

/// Политика реферера (Referrer Policy).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReferrerPolicy {
    NoReferrer,
    NoReferrerWhenDowngrade,
    SameOrigin,
    Origin,
    StrictOrigin,
    OriginWhenCrossOrigin,
    /// Политика по умолчанию.
    #[default]
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

/// Шаг цепочки редиректов: какой URL ответил каким статусом и куда отправил.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Redirect {
    pub url: String,
    pub status: u16,
    pub location: String,
    /// Статусная строка ответа-редиректа (как у [`FetchResponse::status_text`]).
    #[serde(default)]
    pub status_text: String,
    /// `HTTP/1.1` или `HTTP/2.0`.
    #[serde(default)]
    pub version: String,
    /// Строки ответа-редиректа, как у [`Received::headers`]: порядок и регистр провода.
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// Соединение, тайминги и объёмы этого шага.
    #[serde(default)]
    pub transfer: Transfer,
}

/// Сведения о передаче одного ответа по сети (источник для `Network.*`).
/// Ответ из HTTP-кэша без сети — всё пусто.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Transfer {
    /// Номер соединения (уникален в процессе, с 1); у ответа из кэша — `None`.
    pub connection_id: Option<u64>,
    /// Соединение взято из пула, а не создано для этого запроса.
    pub connection_reused: bool,
    /// Адрес сервера (или прокси) `ip:port`.
    pub remote_addr: Option<String>,
    pub timing: Option<ResourceTiming>,
    /// Параметры TLS; у открытого HTTP — `None`.
    pub security: Option<SecurityDetails>,
    /// Байты, прочитанные из сокета (после расшифровки TLS), от начала
    /// запроса: заголовки, тело до распаковки, разбиение на куски. Только
    /// HTTP/1.x (у HTTP/2 соединение общее, по потоку не известно). У
    /// [`FetchResponse`] — до конца тела; у [`FetchStream`] — к моменту
    /// заголовков, текущее — [`BodyStream::received_bytes`]; у шага
    /// редиректа — к моменту разбора заголовков (может включать начало тела).
    pub received_bytes: Option<u64>,
    /// Байты, записанные в сокет (только HTTP/1.x).
    pub sent_bytes: Option<u64>,
    /// Сырые байты тела (`encodedBodySize` Chrome, `GetRawBodyBytes`): HTTP/1 —
    /// после снятия chunked-кадрирования, HTTP/2 — полезная нагрузка DATA; в
    /// обоих случаях до распаковки (content-encoding), без заголовков и
    /// трейлеров. У [`FetchResponse`] — итог после конца тела; у
    /// [`FetchStream`] на заголовках `None`, текущее и итоговое значение —
    /// [`BodyStream::encoded_body_size`]. У ответа из кэша (в том числе
    /// после 304) — длина сырого тела записи, известная сразу (у `HEAD` — 0);
    /// `None` — запись, созданная до появления поля, или тело не прочитано
    /// до конца.
    #[serde(default)]
    pub encoded_body_size: Option<u64>,
    /// Тело распаковано (у ответа из кэша — при записи): `Content-Length` — длина сжатого тела,
    /// а не выданного (`SourceStream::type() != kNone`, url_request_job.cc:516-533).
    #[serde(default)]
    pub decoded: bool,
}

/// Как `ResourceTiming` Chrome (`LoadTimingInfo`): миллисекунды от
/// `request_time`, `-1` — этапа не было (переиспользованное соединение,
/// адрес без DNS, открытый HTTP, прокси). Значения монотонны: каждое не меньше
/// предыдущего по порядку полей ниже.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceTiming {
    /// Монотонное время начала запроса, секунды от первого запроса процесса.
    pub request_time: f64,
    /// Начало запроса, секунды Unix.
    pub wall_time: f64,
    /// Нет PAC: всегда `-1`.
    pub proxy_start: f64,
    pub proxy_end: f64,
    pub dns_start: f64,
    pub dns_end: f64,
    pub connect_start: f64,
    /// Начало рукопожатия TLS (`secureConnectionStart`).
    pub ssl_start: f64,
    pub ssl_end: f64,
    /// Конец подключения (после TLS, если он был).
    pub connect_end: f64,
    pub send_start: f64,
    pub send_end: f64,
    pub receive_headers_start: f64,
    pub receive_headers_end: f64,
    /// Конец тела: сеть дочитала последний кусок (`completion_time` Chromium,
    /// `URLLoaderCompletionStatus`), а не момент выдачи потребителю. `-1` —
    /// тела ещё нет или оно оборвалось. У [`FetchResponse`] — задан; у
    /// [`FetchStream`] на заголовках `-1`, итог — [`BodyStream::receive_body_end`].
    #[serde(default = "no_stage")]
    pub receive_body_end: f64,
}

fn no_stage() -> f64 {
    -1.0
}

/// Данные для `Network.SecurityDetails` (`BuildSecurityDetails`, Chromium).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityDetails {
    /// `TLS 1.3`, `TLS 1.2`.
    pub protocol: String,
    /// `ECDHE_RSA`, `ECDHE_ECDSA`, `RSA`; в TLS 1.3 — пусто.
    pub key_exchange: String,
    /// Группа (`X25519MLKEM768`, `X25519`...).
    pub key_exchange_group: Option<String>,
    /// `AES_128_GCM`, `CHACHA20_POLY1305`...
    pub cipher: String,
    /// `HMAC-SHA1`... только у не-AEAD.
    pub mac: Option<String>,
    /// CN субъекта.
    pub subject_name: String,
    pub san_list: Vec<String>,
    /// CN издателя.
    pub issuer: String,
    /// Секунды Unix.
    pub valid_from: i64,
    pub valid_to: i64,
    /// Код схемы подписи сервера (IANA `SignatureScheme`).
    pub server_signature_algorithm: Option<u16>,
    pub encrypted_client_hello: bool,
    /// DER листового сертификата.
    pub certificate: Vec<u8>,
}

/// Ответ после всех редиректов. Тело распаковано (gzip, deflate, br, zstd).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchResponse {
    pub status: u16,
    /// Статусная строка: HTTP/1.x — каноническая фраза статуса, HTTP/2 — пусто.
    #[serde(default)]
    pub status_text: String,
    /// `HTTP/1.1` или `HTTP/2.0`.
    pub version: String,
    /// В порядке первого появления имени; значения одного имени — подряд.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Конечный URL.
    pub url: String,
    pub redirects: Vec<Redirect>,
    #[serde(default)]
    pub tainting: ResponseTainting,
    /// Итоговый ответ взят из HTTP-кэша (без сети или после ответа 304).
    #[serde(default)]
    pub from_cache: bool,
    /// Ответ или редирект цепочки отдан устаревшим и ждёт фоновой проверки ([`StaleMode::Accept`]).
    #[serde(default)]
    pub stale: bool,
    /// Соединение, тайминги, TLS и объёмы итогового ответа.
    #[serde(default)]
    pub transfer: Transfer,
}

/// Число кусков тела, которое [`Client::fetch_stream`] держит в буфере;
/// пока потребитель их не забрал, из сокета не читают.
pub const STREAM_CHUNKS: usize = 4;

/// Ответ [`Client::fetch_stream`]: поля как у [`FetchResponse`], тело — потоком.
#[derive(Debug)]
pub struct FetchStream {
    pub status: u16,
    pub status_text: String,
    pub version: String,
    pub headers: Vec<(String, String)>,
    pub url: String,
    pub redirects: Vec<Redirect>,
    pub tainting: ResponseTainting,
    pub from_cache: bool,
    /// Как у [`FetchResponse::stale`].
    pub stale: bool,
    /// Как у [`FetchResponse::transfer`], `received_bytes` — к моменту заголовков.
    pub transfer: Transfer,
    pub body: BodyStream,
}

impl FetchStream {
    /// Загрузка ([`FetchRequest::download`]) остановлена на перенаправлении с чужим источником
    /// (`RedirectMode::kManual`): его адрес. Сам ответ — это перенаправление, оно же последнее в `redirects`.
    pub fn cross_origin_redirect(&self) -> Option<&str> {
        let to = self.redirects.last()?.location.as_str();
        let origin = |u: &str| untra_url::Origin::from_url(&untra_url::Url::parse(u));
        (origin(to) != origin(&self.url)).then_some(to)
    }
}

/// Куски тела ответа. Сброс закрывает соединение или поток HTTP/2.
#[derive(Debug)]
pub struct BodyStream {
    rx: tokio::sync::mpsc::Receiver<Result<Vec<u8>, NetError>>,
    /// Длина сырого тела ответа из кэша (из записи).
    encoded: Option<u64>,
    info: Option<wreq::conn_info::RequestInfo>,
    /// Конец тела в мс от `request_time` (биты `f64`); `NO_END` — не наступил.
    end: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

pub(crate) const NO_END: u64 = u64::MAX;

impl BodyStream {
    /// Следующий кусок; `None` — тело кончилось. После `Err` потока больше нет.
    pub async fn next(&mut self) -> Option<Result<Vec<u8>, NetError>> {
        self.rx.recv().await
    }

    /// Отмена: закрыть соединение, не дожидаясь конца тела.
    pub fn cancel(self) {}

    /// Конец тела, мс от `request_time` ([`ResourceTiming`]): момент, когда
    /// сеть дочитала последний кусок (не момент `next()`). `-1` — тело ещё
    /// читается, оборвалось, пришло из кэша или потребитель ушёл раньше.
    /// Значение появляется до выдачи `None` из [`BodyStream::next`].
    pub fn receive_body_end(&self) -> f64 {
        match self.end.load(std::sync::atomic::Ordering::Acquire) {
            NO_END => -1.0,
            bits => f64::from_bits(bits),
        }
    }

    /// Сырые байты тела, прочитанные к этому моменту (после конца тела — итог);
    /// см. [`Transfer::encoded_body_size`]. У ответа из кэша — длина из записи
    /// (`None` у записи, созданной до появления поля).
    pub fn encoded_body_size(&self) -> Option<u64> {
        self.info.as_ref().map(wreq::conn_info::RequestInfo::encoded_body_bytes).or(self.encoded)
    }

    /// Байты, прочитанные из сокета с начала запроса к этому моменту (после
    /// конца тела — итог); см. [`Transfer::received_bytes`]. `None` — HTTP/2
    /// или ответ из кэша.
    pub fn received_bytes(&self) -> Option<u64> {
        self.info.as_ref().and_then(wreq::conn_info::RequestInfo::received_bytes)
    }
}

/// Ошибка клиента.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetError {
    /// В профиле нет нужного значения или нет сетевой таблицы для его версии.
    Profile(String),
    /// Неверные параметры сессии (прокси, CA, переопределения DNS).
    Config(String),
    InvalidUrl(String),
    UnsupportedScheme(String),
    /// Частный адрес без явного разрешения.
    Forbidden(String),
    /// Больше [`MAX_REDIRECTS`] редиректов (`ERR_TOO_MANY_REDIRECTS`).
    TooManyRedirects,
    /// `Location` не разбирается в URL (`ERR_INVALID_REDIRECT`).
    InvalidRedirect(String),
    Timeout,
    Connect(String),
    /// Сертификат сервера выписан на другое имя (`ERR_CERT_COMMON_NAME_INVALID`).
    CertificateName(CertificateName),
    Http(String),
    /// Обмен оборвался на сокете: вид ошибки и текст цепочки.
    Transport(SocketError, String),
    /// Тело ответа оборвано или негодно: вид и текст цепочки.
    Body(BodyError, String),
    /// Голова ответа отвергнута: вид отказа и текст.
    InvalidResponse(ResponseError, String),
    /// Чтение или запись cookies сессии.
    Cookies(String),
    /// Тело ответа после распаковки больше предела (байт).
    BodyTooLarge(u64),
    /// Сетевая ошибка по правилам Fetch (режим `same-origin` к другому
    /// происхождению, учётные данные в URL редиректа `cors`, проверка CORS,
    /// режим редиректа `error`, нужен предварительный запрос).
    Blocked(String),
    /// Режим `only-if-cached`, а подходящей записи в кэше нет.
    CacheMiss(String),
    /// Прокси недоступен: TCP или TLS до него не установлены
    /// (`ERR_PROXY_CONNECTION_FAILED`). Прямого соединения взамен нет.
    ProxyConnectionFailed(String),
    /// SOCKS-рукопожатие не удалось или прокси отказал
    /// (`ERR_SOCKS_CONNECTION_FAILED`).
    SocksConnectionFailed(String),
    /// Прокси ответил на CONNECT не чистым 200 (`ERR_TUNNEL_CONNECTION_FAILED`).
    TunnelConnectionFailed(String),
    /// Прокси ответил 407 с вызовом `Basic`, а учётных данных нет или он их
    /// отверг. Страница Chrome без обработчика авторизации получает здесь
    /// `ERR_TUNNEL_CONNECTION_FAILED` (`HttpNetworkTransaction::Read`).
    ProxyAuthRequired(String),
    /// 407 без поддерживаемой схемы (`ERR_PROXY_AUTH_UNSUPPORTED`).
    ProxyAuthUnsupported(String),
    /// Сертификат HTTPS-прокси не прошёл проверку
    /// (`ERR_PROXY_CERTIFICATE_INVALID`, http_proxy_connect_job.cc:540-546).
    ProxyCertificateInvalid(String),
    /// Соединение с прокси оборвалось до ответа на CONNECT: ошибка сокета,
    /// как её видит Chrome (`HttpStreamParser`, `MapSystemError`).
    TunnelBroken(SocketError, String),
    /// Ответ 407 не от HTTP-прокси без туннеля: напрямую, через туннель или
    /// SOCKS (`ERR_UNEXPECTED_PROXY_AUTH`, http_network_transaction.cc:2462-2470).
    UnexpectedProxyAuth(String),
    /// Слой распаковки тела отказал (`Content-Encoding`): вид отказа и текст цепочки ошибок.
    ContentDecoding(ContentDecodingError, String),
    /// Рукопожатие WebSocket отвергнуто: текст — как у Chrome в консоли
    /// (`WebSocketBasicHandshakeStream`, `OnFailChannel`).
    WebSocket(String),
    /// Порт из списка небезопасных (`ERR_UNSAFE_PORT`, port_util.cc).
    UnsafePort(u16),
}

/// Несовпадение имени сертификата, см. [`Client::www_redirect`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertificateName {
    /// URL шага, на котором соединение отвергнуто.
    pub url: String,
    /// Прочие проверки (доверие, срок, назначение) цепочка проходит.
    pub only_error: bool,
    /// Имена DNS из `subjectAltName`.
    pub dns_names: Vec<String>,
    /// Текст цепочки ошибок.
    pub text: String,
}

/// Отказ проверки головы ответа (`HttpStreamParser::HandleReadHeaderResult`, `ValidateHeaders`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResponseError {
    /// Голова HTTP/1.x больше `kMaxHeaderBufSize` (`ERR_RESPONSE_HEADERS_TOO_BIG`).
    HeadersTooBig,
    /// Разные копии `Content-Length` (`ERR_RESPONSE_HEADERS_MULTIPLE_CONTENT_LENGTH`).
    MultipleContentLength,
    /// Разные копии `Content-Disposition` (`ERR_RESPONSE_HEADERS_MULTIPLE_CONTENT_DISPOSITION`).
    MultipleContentDisposition,
    /// Разные копии `Location` (`ERR_RESPONSE_HEADERS_MULTIPLE_LOCATION`).
    MultipleLocation,
}

impl ResponseError {
    /// Имя и номер ошибки (`net/base/net_error_list.h`).
    pub fn chrome_error(self) -> (&'static str, i32) {
        match self {
            ResponseError::HeadersTooBig => ("net::ERR_RESPONSE_HEADERS_TOO_BIG", -325),
            ResponseError::MultipleContentLength => ("net::ERR_RESPONSE_HEADERS_MULTIPLE_CONTENT_LENGTH", -346),
            ResponseError::MultipleContentDisposition => ("net::ERR_RESPONSE_HEADERS_MULTIPLE_CONTENT_DISPOSITION", -349),
            ResponseError::MultipleLocation => ("net::ERR_RESPONSE_HEADERS_MULTIPLE_LOCATION", -350),
        }
    }
}

/// Ошибка сокета Chrome 157 при обмене с сервером или CONNECT с прокси
/// (http_stream_parser.cc:851-885, net/base/net_errors_posix.cc).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SocketError {
    /// Закрыто до первого байта ответа на свежем соединении (`ERR_EMPTY_RESPONSE`).
    EmptyResponse,
    /// Закрыто до первого байта ответа на повторно используемом соединении
    /// после 407 (`ERR_CONNECTION_CLOSED`); одно переподключение уже было.
    /// Соединение HTTP/2 закрыто посреди тела.
    ConnectionClosed,
    /// `ECONNRESET`, `EPIPE` (`ERR_CONNECTION_RESET`).
    ConnectionReset,
    /// `ECONNABORTED` (`ERR_CONNECTION_ABORTED`).
    ConnectionAborted,
    /// `ENOTCONN` (`ERR_SOCKET_NOT_CONNECTED`).
    SocketNotConnected,
    /// Закрыто посреди заголовков ответа; URL запроса CONNECT — `https://`
    /// (`ERR_RESPONSE_HEADERS_TRUNCATED`).
    ResponseHeadersTruncated,
}

/// Обрыв тела ответа не из-за сокета (`HttpStreamParser::DoReadBodyComplete`, `HttpChunkedDecoder`,
/// `SpdySession::OnRstStream`, `OnGoAway`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BodyError {
    /// Закрыто раньше `Content-Length` (`ERR_CONTENT_LENGTH_MISMATCH`).
    ContentLengthMismatch,
    /// Закрыто раньше последнего куска (`ERR_INCOMPLETE_CHUNKED_ENCODING`).
    IncompleteChunked,
    /// Негодный размер или конец куска (`ERR_INVALID_CHUNKED_ENCODING`).
    InvalidChunked,
    /// Поток или соединение HTTP/2 закончены ошибкой (`ERR_HTTP2_PROTOCOL_ERROR`).
    Http2Protocol,
    /// Сервер отказался от потока HTTP/2 (`ERR_HTTP2_SERVER_REFUSED_STREAM`).
    Http2Refused,
    /// Сервер требует HTTP/1.1 (`ERR_HTTP_1_1_REQUIRED`).
    Http11Required,
}

impl BodyError {
    /// Имя и номер ошибки (`net/base/net_error_list.h`).
    pub fn chrome_error(self) -> (&'static str, i32) {
        match self {
            BodyError::ContentLengthMismatch => ("net::ERR_CONTENT_LENGTH_MISMATCH", -354),
            BodyError::IncompleteChunked => ("net::ERR_INCOMPLETE_CHUNKED_ENCODING", -355),
            BodyError::InvalidChunked => ("net::ERR_INVALID_CHUNKED_ENCODING", -321),
            BodyError::Http2Protocol => ("net::ERR_HTTP2_PROTOCOL_ERROR", -337),
            BodyError::Http2Refused => ("net::ERR_HTTP2_SERVER_REFUSED_STREAM", -351),
            BodyError::Http11Required => ("net::ERR_HTTP_1_1_REQUIRED", -365),
        }
    }
}

/// Отказ слоя распаковки тела (`Content-Encoding`), как его называет Chrome 157.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContentDecodingError {
    /// `ERR_CONTENT_DECODING_FAILED`: битый поток, неизвестная кодировка в списке.
    Failed,
    /// `ERR_ZSTD_WINDOW_SIZE_TOO_BIG`: окно кадра zstd больше 8 МБ.
    ZstdWindowSizeTooBig,
    /// `ERR_ABORTED`: больше 10 кодировок в списке (`url_request_http_job.cc:1514`).
    Aborted,
}

impl ContentDecodingError {
    /// Имя и номер ошибки (`net/base/net_error_list.h`).
    pub fn chrome_error(self) -> (&'static str, i32) {
        match self {
            ContentDecodingError::Failed => ("net::ERR_CONTENT_DECODING_FAILED", -330),
            ContentDecodingError::ZstdWindowSizeTooBig => ("net::ERR_ZSTD_WINDOW_SIZE_TOO_BIG", -386),
            ContentDecodingError::Aborted => ("net::ERR_ABORTED", -3),
        }
    }

    /// Вид отказа из текста цепочки ошибок `wreq`: слой распаковки ставит имя ошибки в её конец,
    /// другого носителя у отказа нет (ошибка приходит из `hyper` строкой). Разбор — только здесь, один раз,
    /// на границе с `wreq`; дальше отказ — тип.
    pub fn from_chain(text: &str) -> Option<Self> {
        [Self::Failed, Self::ZstdWindowSizeTooBig, Self::Aborted]
            .into_iter()
            .find(|e| text.ends_with(e.chrome_error().0))
    }
}

impl NetError {
    /// Ошибка `wreq` с текстом цепочки `text`: отказ распаковки получает свой вид, прочее — `Http`.
    pub fn http(text: String) -> NetError {
        match ContentDecodingError::from_chain(&text) {
            Some(kind) => NetError::ContentDecoding(kind, text),
            None => NetError::Http(text),
        }
    }
}

impl SocketError {
    /// Имя и номер ошибки (`net/base/net_error_list.h`).
    pub fn chrome_error(self) -> (&'static str, i32) {
        match self {
            SocketError::EmptyResponse => ("net::ERR_EMPTY_RESPONSE", -324),
            SocketError::ConnectionClosed => ("net::ERR_CONNECTION_CLOSED", -100),
            SocketError::ConnectionReset => ("net::ERR_CONNECTION_RESET", -101),
            SocketError::ConnectionAborted => ("net::ERR_CONNECTION_ABORTED", -103),
            SocketError::SocketNotConnected => ("net::ERR_SOCKET_NOT_CONNECTED", -15),
            SocketError::ResponseHeadersTruncated => ("net::ERR_RESPONSE_HEADERS_TRUNCATED", -357),
        }
    }
}

impl NetError {
    /// Ошибка Chrome 157 (`net/base/net_error_list.h`), которую в том же
    /// случае видит страница и CDP (`errorText` `Network.loadingFailed`):
    /// имя с `net::` и номер; `None` — вид отказа имени пока не имеет (`SPEC.md`).
    pub fn chrome_error(&self) -> Option<(&'static str, i32)> {
        Some(match self {
            NetError::CertificateName(_) => ("net::ERR_CERT_COMMON_NAME_INVALID", -200),
            NetError::ProxyConnectionFailed(_) => ("net::ERR_PROXY_CONNECTION_FAILED", -130),
            NetError::SocksConnectionFailed(_) => ("net::ERR_SOCKS_CONNECTION_FAILED", -120),
            NetError::TunnelConnectionFailed(_) | NetError::ProxyAuthRequired(_) => {
                ("net::ERR_TUNNEL_CONNECTION_FAILED", -111)
            }
            NetError::ProxyAuthUnsupported(_) => ("net::ERR_PROXY_AUTH_UNSUPPORTED", -115),
            NetError::ProxyCertificateInvalid(_) => ("net::ERR_PROXY_CERTIFICATE_INVALID", -136),
            NetError::TunnelBroken(e, _) | NetError::Transport(e, _) => e.chrome_error(),
            NetError::InvalidResponse(e, _) => e.chrome_error(),
            NetError::Body(e, _) => e.chrome_error(),
            NetError::TooManyRedirects => ("net::ERR_TOO_MANY_REDIRECTS", -310),
            NetError::InvalidRedirect(_) => ("net::ERR_INVALID_REDIRECT", -303),
            NetError::UnexpectedProxyAuth(_) => ("net::ERR_UNEXPECTED_PROXY_AUTH", -323),
            NetError::UnsafePort(_) => ("net::ERR_UNSAFE_PORT", -312),
            NetError::ContentDecoding(kind, _) => kind.chrome_error(),
            _ => return None,
        })
    }
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::Profile(m) => write!(f, "profile: {m}"),
            NetError::Config(m) => write!(f, "configuration: {m}"),
            NetError::InvalidUrl(m) => write!(f, "invalid URL: {m}"),
            NetError::UnsupportedScheme(m) => write!(f, "unsupported scheme: {m}"),
            NetError::Forbidden(m) => write!(f, "private address blocked: {m}"),
            NetError::TooManyRedirects => write!(f, "more than {MAX_REDIRECTS} redirects"),
            NetError::Timeout => write!(f, "timed out"),
            NetError::Connect(m) | NetError::CertificateName(CertificateName { text: m, .. }) => write!(f, "connection: {m}"),
            NetError::InvalidRedirect(m) => write!(f, "invalid redirect: {m}"),
            NetError::Http(m)
            | NetError::ContentDecoding(_, m)
            | NetError::Transport(_, m)
            | NetError::Body(_, m)
            | NetError::InvalidResponse(_, m) => write!(f, "HTTP: {m}"),
            NetError::Cookies(m) => write!(f, "cookies: {m}"),
            NetError::BodyTooLarge(n) => write!(f, "response body is larger than {n} bytes"),
            NetError::Blocked(m) => write!(f, "request blocked: {m}"),
            NetError::CacheMiss(m) => write!(f, "not in cache: {m}"),
            NetError::ProxyConnectionFailed(m) => write!(f, "proxy unreachable: {m}"),
            NetError::SocksConnectionFailed(m) => write!(f, "SOCKS proxy failed: {m}"),
            NetError::TunnelConnectionFailed(m) => write!(f, "proxy refused the tunnel (CONNECT): {m}"),
            NetError::ProxyAuthRequired(m) => write!(f, "proxy requires authentication (407): {m}"),
            NetError::ProxyAuthUnsupported(m) => write!(f, "unsupported proxy authentication scheme (407): {m}"),
            NetError::ProxyCertificateInvalid(m) => write!(f, "proxy certificate is invalid: {m}"),
            NetError::UnexpectedProxyAuth(m) => write!(f, "407 response not from a proxy: {m}"),
            NetError::UnsafePort(p) => write!(f, "unsafe port {p}"),
            NetError::TunnelBroken(e, m) => write!(f, "proxy connection closed before the CONNECT response ({}): {m}", e.chrome_error().0),
            NetError::WebSocket(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for NetError {}
