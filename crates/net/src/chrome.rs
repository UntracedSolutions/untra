//! Сетевые профили Chrome: TLS, HTTP/2 и постоянные заголовки навигации и
//! подресурсов.
//!
//! Всё, что сервер видит на уровне TLS и HTTP/2, собрано здесь в виде данных.
//! Профиль устройства выбирает таблицу по имени (`net.tls_profile`,
//! `net.http2_profile`, `chrome<мажор>` для заголовков). Значения, зависящие от
//! устройства (UA, client hints, языки), сюда не входят — они в профиле.
//!
//! `chrome157`: основа — `wreq-util` 3.0.0-rc.14, `Emulation::Chrome149`
//! (`tls_options!(7, CURVES_3)`, `http2_options!(3)`), исправлено по эталону
//! (`./x net`) и `net/socket/ssl_client_socket_impl.cc` тега 157.0.8103.78.
//! BoringSSL — ревизии Chrome 157 (ADR 017).

use crate::Destination;

/// Протокол в ALPN/ALPS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Proto {
    Http1,
    Http2,
}

/// Алгоритм сжатия сертификата (RFC 8879).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CertCompression {
    Brotli,
}

/// Параметр SETTINGS (RFC 9113 §6.5.2, RFC 8441, RFC 9218).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Setting {
    HeaderTableSize,
    EnablePush,
    MaxConcurrentStreams,
    InitialWindowSize,
    MaxFrameSize,
    MaxHeaderListSize,
    EnableConnectProtocol,
    NoRfc7540Priorities,
}

/// Псевдозаголовок HTTP/2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pseudo {
    Method,
    Authority,
    Scheme,
    Path,
}

pub(crate) struct Tls {
    pub alpn: &'static [Proto],
    pub alps: &'static [Proto],
    /// Кодовая точка ALPS 17613 (новая) вместо 17513.
    pub alps_new_codepoint: bool,
    pub ciphers: &'static [&'static str],
    pub curves: &'static [&'static str],
    /// Алгоритмы проверки подписи сервера, коды (`SSL_set_verify_algorithm_prefs`,
    /// как `kVerifyPrefs` в `net/socket/ssl_client_socket_impl.cc`).
    pub verify_sigalgs: &'static [u16],
    /// GREASE в signature_algorithms (`SSL_CTX_set_grease_sigalgs_enabled`,
    /// в Chrome — функция `kTlsGreaseSigalgs`).
    pub grease_sigalgs: bool,
    /// Версии TLS: (1, 2) — TLS 1.2, (1, 3) — TLS 1.3.
    pub min_version: (u8, u8),
    pub max_version: (u8, u8),
    pub grease: bool,
    pub ech_grease: bool,
    /// Chrome переставляет расширения ClientHello в каждом соединении (с 110).
    pub permute_extensions: bool,
    pub pre_shared_key: bool,
    pub session_ticket: bool,
    pub renegotiation: bool,
    pub ocsp_stapling: bool,
    pub signed_cert_timestamps: bool,
    pub cert_compression: &'static [CertCompression],
}

pub(crate) struct Http2 {
    pub header_table_size: Option<u32>,
    pub enable_push: Option<bool>,
    pub max_concurrent_streams: Option<u32>,
    pub initial_window_size: u32,
    pub max_frame_size: Option<u32>,
    pub max_header_list_size: Option<u32>,
    pub settings_order: &'static [Setting],
    /// Окно соединения: WINDOW_UPDATE на (значение − 65535) после SETTINGS.
    pub initial_connection_window_size: u32,
    /// Приоритет в кадре HEADERS: (зависимость, вес на проводе = вес − 1, исключительный).
    /// У запросов с `stream_priorities` — только запасное значение.
    pub headers_priority: Option<(u32, u8, bool)>,
    /// Приоритет HEADERS на запрос по его срочности (ADR 030); `None` — у всех
    /// потоков `headers_priority`.
    pub stream_priorities: Option<StreamPriorities>,
    pub pseudo_order: &'static [Pseudo],
}

/// Приоритет потока по срочности запроса, как у Chromium
/// (`SpdySession::CreateHeaders` → `Http2PriorityDependencies`): вес — по
/// срочности, зависимость — от последнего открытого потока той же срочности
/// или ближайшей более высокой, иначе от 0 (строит `http2`, `StreamPriority`).
pub(crate) struct StreamPriorities {
    /// Вес (1–256) по срочности 0–7. Срочность RFC 9218 у Chrome — тот же
    /// SPDY-приоритет (`HIGHEST − RequestPriority`), вес —
    /// `Spdy3PriorityToHttp2Weight`.
    pub weights: [u16; 8],
    pub exclusive: bool,
}

/// Постоянные заголовки навигации верхнего уровня (запрос из адресной строки).
pub(crate) struct Navigation {
    /// Значения, не зависящие от устройства, по имени в нижнем регистре.
    pub fixed: &'static [(&'static str, &'static str)],
    /// Только в HTTP/2: добавляются на уровне протокола, после прочих заголовков.
    pub http2_only: &'static [(&'static str, &'static str)],
    /// Только в HTTP/1.1: идут первыми, в этом порядке (`host` подставляет клиент).
    pub http1_leading: &'static [(&'static str, Option<&'static str>)],
    /// Написание имён в HTTP/1.1; не названные здесь идут в нижнем регистре.
    pub http1_case: &'static [&'static str],
    /// Срочность запроса (та же, что в `priority` из `http2_only`): по ней
    /// приоритет потока HTTP/2 (`Http2::stream_priorities`).
    pub urgency: u8,
    /// Клиентские подсказки навигации в порядке на проводе (Chromium
    /// `AddNavigationRequestClientHintsHeaders`). Блок стоит на месте первой
    /// подсказки `net.header_order` профиля в первом запросе навигации; на
    /// шаге после редиректа (подсказки снимаются и ставятся заново) — сразу
    /// после `client_hints_after_redirect`; в первом запросе после перезапуска
    /// по `Critical-CH` — после `client_hints_after_restart`.
    pub client_hints: &'static [&'static str],
    pub client_hints_after_redirect: &'static str,
    pub client_hints_after_restart: &'static str,
}

/// Заголовки подресурса (ADR 030): порядок на проводе и постоянное для версии.
/// Значения устройства — из профиля, вычисляемые (`origin`, `sec-fetch-*`,
/// `referer`) — по правилам Fetch в `subresource.rs`.
pub(crate) struct Subresources {
    /// Порядок заголовков (HTTP/2; у HTTP/1.1 — после `http1_leading` навигации).
    /// Заголовки вне списка (`cookie`) — перед `priority`.
    pub order: &'static [&'static str],
    /// Заголовки, которые Blink кладёт в `HTTPHeaderMap` запроса (`user-agent`
    /// и все клиентские подсказки), в порядке добавления (после заголовков
    /// автора). Вместе с заголовками автора они идут на проводе в порядке
    /// обхода хэш-таблицы (`header_map`) из реально добавленных имён на месте
    /// первого из них в `order`. Подсказки в `order` — посылаемые по
    /// умолчанию; прочие ставятся по набору запроса.
    pub blink_map: &'static [&'static str],
    pub kinds: &'static [SubresourceKind],
    /// Главный скрипт обычного и общего воркера: свой порядок без карты Blink.
    pub worker_script: WorkerScript,
    /// Главный скрипт service worker: свой порядок без карты Blink.
    pub service_worker: ServiceWorkerScript,
    /// Срочность синхронной загрузки (Blink `MakeSynchronous`: `kHighest` → `HIGHEST`), инкрементальная: и `importScripts`,
    /// и XHR — тип `kRaw`.
    pub synchronous_urgency: u8,
    /// Срочность скрипта с `async`/`defer` (Blink `kLow` → `LOWEST`).
    pub async_or_defer_urgency: u8,
    /// Срочность `sendBeacon` (Blink `kVeryLow`).
    pub beacon_urgency: u8,
    /// `accept` предзагрузки в режиме `cors`
    /// (`prefetch_url_loader.cc:31-32,78-83`).
    pub prefetch_cors_accept: &'static str,
    /// `accept-encoding` для криптографической схемы и localhost
    /// (`URLRequestHttpJob`: `br` и `zstd` — только там).
    pub accept_encoding_secure: &'static str,
    pub accept_encoding_plain: &'static str,
    /// Написание имён в HTTP/1.1 сверх навигационных.
    pub http1_case: &'static [&'static str],
    pub preflight: Preflight,
    pub www_probe: BrowserRequest,
    pub download: BrowserRequest,
}

/// Запрос, который браузерный процесс строит без своих заголовков: всё ставит сеть.
pub(crate) struct BrowserRequest {
    pub order: &'static [&'static str],
    pub fixed: &'static [(&'static str, &'static str)],
    pub urgency: u8,
    pub incremental: bool,
}

/// Запрос главного скрипта обычного или общего воркера, построенный браузером.
pub(crate) struct WorkerScript {
    /// Порядок заголовков (HTTP/2; у HTTP/1.1 — после `http1_leading` навигации).
    pub order: &'static [&'static str],
    pub urgency: u8,
    pub incremental: bool,
}

/// Запрос главного скрипта service worker, построенный браузером.
pub(crate) struct ServiceWorkerScript {
    /// Порядок заголовков (HTTP/2; у HTTP/1.1 — после `http1_leading` навигации).
    pub order: &'static [&'static str],
    /// Постоянные значения.
    pub fixed: &'static [(&'static str, &'static str)],
    /// Написание имён в HTTP/1.1 сверх подресурсных.
    pub http1_case: &'static [&'static str],
}

/// Предварительный запрос CORS (Chromium `PreflightController`,
/// `CreatePreflightRequest`; `PreflightResult`).
pub(crate) struct Preflight {
    /// Порядок заголовков (HTTP/2; у HTTP/1.1 — после `http1_leading`
    /// навигации). Клиентских подсказок нет: их ставит Blink в исходный запрос,
    /// а в предварительный копируется только `User-Agent`.
    pub order: &'static [&'static str],
    pub accept: &'static str,
    /// Инкрементальность `priority`: срочность копируется из запроса,
    /// инкрементальность — нет (умолчание `ResourceRequest` —
    /// `net::kDefaultPriorityIncremental`).
    pub incremental: bool,
    /// Написание имён в HTTP/1.1 сверх навигационных.
    pub http1_case: &'static [&'static str],
    /// Срок кэша без `Access-Control-Max-Age` или с неверным (секунды).
    pub default_max_age: u64,
    /// Предел срока кэша (секунды).
    pub max_max_age: u64,
}

/// Рукопожатие WebSocket (`WebSocketStream::ConnectWithRequest`,
/// `WebSocketBasicHandshakeStream::SendRequest`, websocket_stream.cc:162-173,
/// websocket_basic_handshake_stream.cc:253-281): только HTTP/1.1, флаги
/// `LOAD_DISABLE_CACHE | LOAD_BYPASS_CACHE` дают `Pragma` и `Cache-Control`.
pub(crate) struct WebSocket {
    /// Порядок после `http1_leading` навигации: заголовки Blink
    /// (`User-Agent`), затем `Upgrade`, `Origin`, `Sec-WebSocket-Version`,
    /// заголовки `URLRequestHttpJob`, cookies и заголовки рукопожатия.
    pub order: &'static [&'static str],
    /// Постоянные значения (`connection` — поверх `keep-alive` навигации).
    pub fixed: &'static [(&'static str, &'static str)],
    /// Предложение расширений (`WebSocketDeflateParameters::AsExtension` по
    /// умолчанию: `client_max_window_bits` без значения).
    pub extensions: &'static str,
    /// Написание имён в HTTP/1.1 сверх навигационных.
    pub http1_case: &'static [&'static str],
}

/// Постоянное для назначения: `accept` и приоритет (RFC 9218: срочность и
/// инкрементальность; Blink `ResourceFetcher::ComputeLoadPriority` →
/// `net::RequestPriority`, Blink `ShouldLoadIncremental`).
pub(crate) struct SubresourceKind {
    pub destination: Destination,
    pub accept: &'static str,
    pub urgency: u8,
    pub incremental: bool,
}

pub(crate) struct NetworkProfile {
    pub name: &'static str,
    pub tls: Tls,
    pub http2: Http2,
    pub navigation: Navigation,
    pub subresource: Subresources,
    pub websocket: WebSocket,
}

static CHROME157: NetworkProfile = NetworkProfile {
    name: "chrome157",
    tls: Tls {
        alpn: &[Proto::Http2, Proto::Http1],
        alps: &[Proto::Http2],
        alps_new_codepoint: true,
        ciphers: &[
            "TLS_AES_128_GCM_SHA256",
            "TLS_AES_256_GCM_SHA384",
            "TLS_CHACHA20_POLY1305_SHA256",
            "TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256",
            "TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256",
            "TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384",
            "TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384",
            "TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256",
            "TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256",
            "TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA",
            "TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA",
            "TLS_RSA_WITH_AES_128_GCM_SHA256",
            "TLS_RSA_WITH_AES_256_GCM_SHA384",
            "TLS_RSA_WITH_AES_128_CBC_SHA",
            "TLS_RSA_WITH_AES_256_CBC_SHA",
        ],
        curves: &["X25519MLKEM768", "X25519", "P-256", "P-384"],
        verify_sigalgs: &[
            0x0904, // ML-DSA-44
            0x0905, // ML-DSA-65
            0x0906, // ML-DSA-87
            0x0403, // ecdsa_secp256r1_sha256
            0x0804, // rsa_pss_rsae_sha256
            0x0401, // rsa_pkcs1_sha256
            0x0503, // ecdsa_secp384r1_sha384
            0x0805, // rsa_pss_rsae_sha384
            0x0501, // rsa_pkcs1_sha384
            0x0806, // rsa_pss_rsae_sha512
            0x0601, // rsa_pkcs1_sha512
        ],
        grease_sigalgs: true,
        min_version: (1, 2),
        max_version: (1, 3),
        grease: true,
        ech_grease: true,
        permute_extensions: true,
        pre_shared_key: true,
        session_ticket: true,
        renegotiation: true,
        ocsp_stapling: true,
        signed_cert_timestamps: true,
        cert_compression: &[CertCompression::Brotli],
    },
    http2: Http2 {
        header_table_size: Some(65536),
        enable_push: Some(false),
        max_concurrent_streams: None,
        initial_window_size: 6291456,
        max_frame_size: None,
        max_header_list_size: Some(262144),
        settings_order: &[
            Setting::HeaderTableSize,
            Setting::EnablePush,
            Setting::MaxConcurrentStreams,
            Setting::InitialWindowSize,
            Setting::MaxFrameSize,
            Setting::MaxHeaderListSize,
            Setting::EnableConnectProtocol,
            Setting::NoRfc7540Priorities,
        ],
        initial_connection_window_size: 15728640,
        headers_priority: Some((0, 255, true)),
        // Эталон: вес 256, 220, 183, 147 у срочности 0–3 (документ и стиль,
        // скрипт и fetch/XHR, картинка, `async`/`defer`), исключительный.
        // 4–7 — по `Spdy3PriorityToHttp2Weight` тега 157 эталоном не покрыты.
        stream_priorities: Some(StreamPriorities {
            weights: [256, 220, 183, 147, 110, 74, 37, 1],
            exclusive: true,
        }),
        pseudo_order: &[Pseudo::Method, Pseudo::Authority, Pseudo::Scheme, Pseudo::Path],
    },
    navigation: Navigation {
        fixed: &[
            ("upgrade-insecure-requests", "1"),
            (
                "accept",
                "text/html,application/xhtml+xml,application/xml;q=0.9,image/jxl,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7",
            ),
            ("sec-fetch-site", "none"),
            ("sec-fetch-mode", "navigate"),
            ("sec-fetch-user", "?1"),
            ("sec-fetch-dest", "document"),
            ("accept-encoding", "gzip, deflate, br, zstd"),
        ],
        http2_only: &[("priority", "u=0, i")],
        http1_leading: &[("host", None), ("connection", Some("keep-alive"))],
        http1_case: &[
            "Host",
            "Connection",
            "Upgrade-Insecure-Requests",
            "User-Agent",
            "Accept",
            "Sec-Fetch-Site",
            "Sec-Fetch-Mode",
            "Sec-Fetch-User",
            "Sec-Fetch-Dest",
            "Sec-Fetch-Storage-Access",
            "Accept-Encoding",
            "Accept-Language",
            "Cookie",
            // `Origin` небезопасного метода, `Referer` (сетевой стек,
            // `HttpRequestHeaders::kReferer`), длина и тип тела POST.
            "Origin",
            "Referer",
            "Content-Length",
            "Content-Type",
            // Сетевой стек (`HttpRequestHeaders::kPragma`, `kCacheControl`) и
            // кэш (`kIfNoneMatch`, `kIfModifiedSince`).
            "Pragma",
            "Cache-Control",
            "If-None-Match",
            "If-Modified-Since",
        ],
        urgency: 0,
        // Порядок блока — `content/browser/client_hints/client_hints.cc`
        // тега 157: `AddRequestClientHintsHeaders` (стр. 862–933), подсказки
        // UA — `UpdateNavigationRequestClientUaHeadersImpl` (стр. 676–790).
        // Места блока (`client_hints_after_*`) эталоном не сверены (SPEC).
        // `width`, `sec-ch-width` навигации не посылаются.
        client_hints: &[
            "device-memory",
            "sec-ch-device-memory",
            "dpr",
            "sec-ch-dpr",
            "viewport-width",
            "sec-ch-viewport-width",
            "sec-ch-viewport-height",
            "rtt",
            "downlink",
            "ect",
            "sec-ch-ua",
            "sec-ch-ua-mobile",
            "sec-ch-ua-full-version",
            "sec-ch-ua-arch",
            "sec-ch-ua-platform",
            "sec-ch-ua-platform-version",
            "sec-ch-ua-model",
            "sec-ch-ua-bitness",
            "sec-ch-ua-wow64",
            "sec-ch-ua-full-version-list",
            "sec-ch-ua-form-factors",
            "sec-ch-prefers-color-scheme",
            "sec-ch-prefers-reduced-motion",
            "sec-ch-prefers-reduced-transparency",
            "save-data",
        ],
        // На редиректе `URLLoader::FollowRedirect` (`url_loader.cc:795-800`) сначала
        // ставит `sec-fetch-*` (`SetFetchMetadataHeaders`, `sec_header_helpers.cc:
        // 297-298` — `storage-access` последним из них), затем сливает подсказки.
        client_hints_after_redirect: "sec-fetch-storage-access",
        client_hints_after_restart: "accept",
    },
    // Сверено с `./x ref …/subresources` (style, script, async, defer, image,
    // fetch, xhr — один источник). `origin` и `font` эталоном не покрыты:
    // место `origin` и значения шрифта — по исходникам Blink тега 157.
    subresource: Subresources {
        order: &[
            "sec-ch-ua-platform",
            "user-agent",
            "sec-ch-ua",
            "sec-ch-ua-mobile",
            "accept",
            "origin",
            "sec-fetch-site",
            "sec-fetch-mode",
            "sec-fetch-dest",
            "sec-fetch-storage-access",
            "referer",
            "accept-encoding",
            "accept-language",
            "priority",
        ],
        // `UpgradeResourceRequestForLoader` (`resource_request_utils.cc`, тег
        // 157): сначала `FrameFetchContext::AddClientHintsIfNecessary` —
        // подсказки в порядке его проверок, затем `FrameFetchContext::PrepareRequest`
        // — `User-Agent`. Порядок `order` выше для `kUA`, `kUAMobile`,
        // `kUAPlatform` — обход той же таблицы (проверяет тест). `accept` в
        // таблицу не попадает: на проводе он после неё у всех видов.
        blink_map: &[
            "device-memory",
            "sec-ch-device-memory",
            "rtt",
            "downlink",
            "ect",
            "sec-ch-ua",
            "sec-ch-ua-mobile",
            "sec-ch-ua-arch",
            "sec-ch-ua-platform",
            "sec-ch-ua-platform-version",
            "sec-ch-ua-model",
            "sec-ch-ua-full-version",
            "sec-ch-ua-full-version-list",
            "sec-ch-ua-bitness",
            "sec-ch-ua-wow64",
            "sec-ch-ua-form-factors",
            "save-data",
            "sec-ch-prefers-reduced-transparency",
            "sec-ch-prefers-reduced-motion",
            "sec-ch-prefers-color-scheme",
            "dpr",
            "sec-ch-dpr",
            "viewport-width",
            "sec-ch-viewport-width",
            "sec-ch-viewport-height",
            "width",
            "sec-ch-width",
            "user-agent",
        ],
        kinds: &[
            SubresourceKind {
                destination: Destination::Style,
                accept: "text/css,*/*;q=0.1",
                urgency: 0,
                incremental: false,
            },
            SubresourceKind {
                destination: Destination::Script,
                accept: "*/*",
                urgency: 1,
                incremental: false,
            },
            // Срочность — у первых картинок документа (Blink поднимает их до
            // `kMedium`); прочие — `kLow` (долг: нужен признак от страницы).
            SubresourceKind {
                destination: Destination::Image,
                accept: "image/jxl,image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
                urgency: 2,
                incremental: true,
            },
            SubresourceKind {
                destination: Destination::Font,
                accept: "*/*",
                urgency: 0,
                incremental: false,
            },
            SubresourceKind {
                destination: Destination::Empty,
                accept: "*/*",
                urgency: 1,
                incremental: true,
            },
            // Скрипты воркеров (`Worker`, `SharedWorker` ниже): зависимости графа модулей — срочность 1, не инкрементальные,
            // `accept: */*`; съёмка Chrome 157. Главный скрипт — `worker_script`.
            // Медиа, дорожки, предзагрузка: `accept: */*`; срочность — `kLow`
            // (3) у медиа и дорожек, `kVeryLow` (4) у предзагрузки
            // (`ResourceFetcher::ComputeLoadPriority`); инкрементальность — `ShouldLoadIncremental`
            // (kTextTrack, kAudio, kVideo, kLinkPrefetch — true). По исходникам,
            // эталоном сверены только Audio и Video (video, audio, *_cross), Track и Prefetch — нет.
            SubresourceKind {
                destination: Destination::Track,
                accept: "*/*",
                urgency: 3,
                incremental: true,
            },
            SubresourceKind {
                destination: Destination::Audio,
                accept: "*/*",
                urgency: 3,
                incremental: true,
            },
            SubresourceKind {
                destination: Destination::Video,
                accept: "*/*",
                urgency: 3,
                incremental: true,
            },
            SubresourceKind {
                destination: Destination::Prefetch,
                accept: "text/html,application/xhtml+xml,application/xml;q=0.9,image/jxl,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7",
                urgency: 4,
                incremental: true,
            },
            // Манифест: `ResourceType::kManifest` — `kMedium` (`resource_fetcher.cc:188-192`,
            // TypeToPriority) = срочность 2, не инкрементальный (`resource_request_utils.cc:126-133`
            // ShouldLoadIncremental, kManifest → false); `accept: */*` —
            // `network_utils.cc:76-93` GetAcceptHeaderForDestination (иначе-ветка:
            // `kDefaultAcceptHeaderValue`, `services/network/public/cpp/constants.cc:26`).
            SubresourceKind {
                destination: Destination::Manifest,
                accept: "*/*",
                urgency: 2,
                incremental: false,
            },
            // Иконка: `request_destination = kImage` (`multi_resolution_image_resource_fetcher.cc`
            // Start), accept — как у картинки (`GetAcceptHeaderForDestination(kImage)`); загрузка
            // через `ThreadableLoader` → `RawResource::Fetch` (`kRaw`): `kHigh`
            // (`resource_fetcher.cc:184-187`) = срочность 1, `ShouldLoadIncremental(kRaw)` = true.
            SubresourceKind {
                destination: Destination::Favicon,
                accept: "image/jxl,image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
                urgency: 1,
                incremental: true,
            },
            SubresourceKind {
                destination: Destination::Worker,
                accept: "*/*",
                urgency: 1,
                incremental: false,
            },
            SubresourceKind {
                destination: Destination::SharedWorker,
                accept: "*/*",
                urgency: 1,
                incremental: false,
            },
            // JSON-/text-модули: `ResourceType::kScript` (срочность `kHigh` = 1, не
            // инкрементальный); `accept` — `network_utils.cc:20-23,76-94`.
            SubresourceKind {
                destination: Destination::Json,
                accept: "application/json,*/*;q=0.5",
                urgency: 1,
                incremental: false,
            },
            SubresourceKind {
                destination: Destination::Text,
                accept: "text/plain,*/*;q=0.5",
                urgency: 1,
                incremental: false,
            },
            // WebBundle: `ThreadableLoader` (`kRaw`) с явным `kHigh`
            // (`web_bundle_loader.cc:46`) = 1, инкрементальный (`ShouldLoadIncremental(kRaw)`).
            SubresourceKind {
                destination: Destination::WebBundle,
                accept: "application/webbundle;v=b2",
                urgency: 1,
                incremental: true,
            },
            // XSLT: `kXSLStyleSheet` = `kHigh` = 1, не инкрементальный; `accept` сети —
            // `kStylesheetAcceptHeader` (`SetAcceptHeader` перезаписывает `Accept` Blink).
            SubresourceKind {
                destination: Destination::Xslt,
                accept: "text/css,*/*;q=0.1",
                urgency: 1,
                incremental: false,
            },
            // Модули ворклетов: `ModuleScriptLoader::FetchInternal` (module_script_loader.cc:
            // 224-267) — `SetCrossOriginAccessControl` (режим `cors`, `Origin` в карте Blink),
            // `kLazyLoad`, но приоритет понижается только классическому скрипту
            // (resource_fetcher.cc:627-639): `kScript` = `kHigh` = 1, не инкрементальный
            // (resource_request_utils.cc:126-133); `accept` — умолчание
            // (`GetAcceptHeaderForDestination`, network_utils.cc:76-94).
            SubresourceKind {
                destination: Destination::AudioWorklet,
                accept: "*/*",
                urgency: 1,
                incremental: false,
            },
            SubresourceKind {
                destination: Destination::PaintWorklet,
                accept: "*/*",
                urgency: 1,
                incremental: false,
            },
            // Скрипт service worker: `accept: */*` (service_worker_loader_helpers.cc:305-307),
            // приоритет — умолчание `ResourceRequest::priority` `net::IDLE` (resource_request.h:225)
            // = срочность 4, `priority_incremental` — `kDefaultPriorityIncremental` = true
            // (resource_request.h:226, request_priority.h:62). Порядок — `service_worker`.
            SubresourceKind {
                destination: Destination::ServiceWorker,
                accept: "*/*",
                urgency: 4,
                incremental: true,
            },
            // `importScripts()` при установке: синхронный `RawResource` — `kHighest` = 0
            // (fetch_parameters.cc:104-112), `kRaw` инкрементальный; эталон windows-x64
            // `sw_import`: `priority: u=0, i`, вес 256.
            SubresourceKind {
                destination: Destination::ServiceWorkerImportScripts,
                accept: "*/*",
                urgency: 0,
                incremental: true,
            },
            // Статический импорт модульного SW: модуль `kScript` = `kHigh` = 1 без `i`
            // (эталон `sw_module_import`: `priority: u=1`).
            SubresourceKind {
                destination: Destination::ServiceWorkerModuleImport,
                accept: "*/*",
                urgency: 1,
                incremental: false,
            },
            // Импорт при проверке обновления — запрос браузера, как главный скрипт:
            // `net::IDLE` = 4 с `i` (эталон `sw_import_update`: `priority: u=4, i`).
            SubresourceKind {
                destination: Destination::ServiceWorkerUpdateImport,
                accept: "*/*",
                urgency: 4,
                incremental: true,
            },
            // Отчёт CSP: `RawResource` (`kRaw`, инкрементальный), контекст `CSP_REPORT` —
            // `kVeryLow` = 4 (resource_fetcher.cc:650-657); `accept` — умолчание.
            SubresourceKind {
                destination: Destination::Report,
                accept: "*/*",
                urgency: 4,
                incremental: true,
            },
            // Картинка `<object>`/`<embed>`: `ImageResource` (`kImage` = `kLow` = 3,
            // инкрементальный); подъём первых картинок (`AdjustImagePriority`) — только у
            // найденных сканером предзагрузки, `<object>`/`<embed>` он не берёт; `accept` —
            // умолчание: `GetAcceptHeaderForDestination` даёт картиночный только `kImage`.
            SubresourceKind {
                destination: Destination::Object,
                accept: "*/*",
                urgency: 3,
                incremental: true,
            },
            SubresourceKind {
                destination: Destination::Embed,
                accept: "*/*",
                urgency: 3,
                incremental: true,
            },
        ],
        // Главный скрипт воркера строит браузер (`WorkerScriptFetcher`, worker_script_fetcher.cc:109-129): в карте только
        // `Accept` и `Save-Data`, прочее ставит сеть, как у service worker ниже. Съёмка Chrome 157 (Linux и Windows,
        // HTTP/1.1 и HTTP/2); место `Save-Data` — по исходнику.
        worker_script: WorkerScript {
            order: &[
                "accept",
                "save-data",
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-dest",
                "sec-fetch-storage-access",
                "referer",
                "user-agent",
                "accept-encoding",
                "accept-language",
                "priority",
            ],
            // `net::IDLE` и `kDefaultPriorityIncremental` — умолчания `ResourceRequest` (resource_request.h:225-226).
            urgency: 4,
            incremental: true,
        },
        // Главный скрипт service worker строит браузер (`CreateRequestForServiceWorkerScript`,
        // service_worker_loader_helpers.cc:274-394): карта `net::HttpRequestHeaders` —
        // `Accept` (:305-307), `Service-Worker: script` (:339); клиентских подсказок и
        // `User-Agent` Blink нет (`UpdateAdditionalHeadersForBrowserInitiatedRequest` —
        // только DNT, GPC, Save-Data; browser_initiated_resource_request.cc:18-61). Сеть:
        // `sec-fetch-*` (`SetFetchMetadataHeaders`), `Referer`, `User-Agent` по
        // `SetHeaderIfMissing`, `Accept-Encoding`, `Accept-Language`
        // (url_request_http_job.cc:469-488,743-758), `cookie` — после них.
        service_worker: ServiceWorkerScript {
            order: &[
                "accept",
                "service-worker",
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-dest",
                "sec-fetch-storage-access",
                "referer",
                "user-agent",
                "accept-encoding",
                "accept-language",
                "priority",
            ],
            fixed: &[("service-worker", "script")],
            http1_case: &["Service-Worker"],
        },
        // Съёмка Chrome 157, Linux и Windows.
        synchronous_urgency: 0,
        async_or_defer_urgency: 3,
        beacon_urgency: 4,
        prefetch_cors_accept: "application/signed-exchange;v=b3;q=0.7,*/*;q=0.8",
        accept_encoding_secure: "gzip, deflate, br, zstd",
        accept_encoding_plain: "gzip, deflate",
        // `Content-Length` ставит сетевой стек, `Content-Type` тела — Blink;
        // написание прочих заголовков автора в HTTP/1.1 — долг (SPEC).
        http1_case: &["Origin", "Referer", "Content-Length", "Content-Type", "Cache-Control"],
        // Порядок — по исходникам тега 157, эталоном не сверен: `Accept`,
        // `Access-Control-Request-Method`, `-Headers`, `Origin`, `User-Agent`,
        // `Sec-Fetch-Mode` ставит `CreatePreflightRequest`; `sec-fetch-site` и
        // `-dest` добавляет `SetFetchMetadataHeaders` (`mode` уже есть — на
        // своём месте); `referer`, `accept-encoding`, `accept-language` —
        // сетевой стек, как у подресурса. Сроки — `PreflightResult`
        // (`kDefaultTimeout` 5 с, `kMaxTimeout` 2 ч).
        preflight: Preflight {
            order: &[
                "accept",
                "access-control-request-method",
                "access-control-request-headers",
                "origin",
                "user-agent",
                "sec-fetch-mode",
                "sec-fetch-site",
                "sec-fetch-dest",
                "referer",
                "accept-encoding",
                "accept-language",
                "priority",
            ],
            accept: "*/*",
            // `CreatePreflightRequest` копирует только `priority`; сверено с
            // эталоном (`cors_preflight`: `u=1, i`).
            incremental: true,
            http1_case: &[
                "Access-Control-Request-Method",
                "Access-Control-Request-Headers",
                "Origin",
                "Referer",
            ],
            default_max_age: 5,
            max_max_age: 7200,
        },
        // Проба соседнего имени `www` (`CommonNameMismatchHandler::CheckSuggestedUrl`): порядок и значения — съёмка
        // Chrome 157. HTTP/1.1 не снят: тот же порядок после `http1_leading`.
        www_probe: BrowserRequest {
            order: &[
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-dest",
                "user-agent",
                "accept-encoding",
                "accept-language",
                "priority",
            ],
            fixed: &[("sec-fetch-site", "none"), ("sec-fetch-mode", "no-cors"), ("sec-fetch-dest", "empty")],
            urgency: 4,
            incremental: true,
        },
        // Загрузка по ссылке (`RenderFrameHostImpl::DownloadURL`): `sec-fetch-*` и `referer` и отсутствие `accept`,
        // `upgrade-insecure-requests`, `origin`, `sec-fetch-user` — съёмка Chrome 157. Порядок — исходник: `sec-fetch-*`
        // (`SetFetchMetadataHeaders`), затем url_request_http_job.cc:479-486, 743-758. Не сняты: подсказки (их ставят
        // навигация и Blink, здесь нет ни той, ни другого) и приоритет — умолчание `ResourceRequest`
        // (`net::IDLE`, resource_request.h:225-226), как у пробы `www`.
        download: BrowserRequest {
            order: &[
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-dest",
                "referer",
                "user-agent",
                "accept-encoding",
                "accept-language",
                "priority",
            ],
            fixed: &[],
            urgency: 4,
            incremental: true,
        },
    },
    websocket: WebSocket {
        order: &[
            "pragma",
            "cache-control",
            "user-agent",
            "upgrade",
            "origin",
            "sec-websocket-version",
            "accept-encoding",
            "accept-language",
            "cookie",
            "sec-websocket-key",
            "sec-websocket-extensions",
            "sec-websocket-protocol",
        ],
        fixed: &[
            ("connection", "Upgrade"),
            ("pragma", "no-cache"),
            ("cache-control", "no-cache"),
            ("upgrade", "websocket"),
            ("sec-websocket-version", "13"),
        ],
        extensions: "permessage-deflate; client_max_window_bits",
        http1_case: &[
            "Pragma",
            "Cache-Control",
            "Upgrade",
            "Origin",
            "Sec-WebSocket-Version",
            "Sec-WebSocket-Key",
            "Sec-WebSocket-Extensions",
            "Sec-WebSocket-Protocol",
        ],
    },
};

static PROFILES: &[&NetworkProfile] = &[&CHROME157];

/// Таблица по имени (`chrome157`).
pub(crate) fn lookup(name: &str) -> Option<&'static NetworkProfile> {
    PROFILES.iter().copied().find(|p| p.name == name)
}
