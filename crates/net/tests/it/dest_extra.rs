//! Назначения `audioworklet`, `paintworklet`, `serviceworker`, `report`, `object`, `embed`,
//! `fencedframe` (Chromium 157). Ожидания — из исходника Chromium:
//! - `services/network/public/cpp/request_destination.cc:24,26,33-37,45` — имена назначений;
//! - ворклет: `third_party/blink/renderer/core/workers/worklet_global_scope.cc:328` →
//!   `core/loader/modulescript/module_script_loader.cc:224-267` — тот же загрузчик модуля, что у
//!   `<script type=module>`: режим `cors`, `Origin` ставит Blink, `kScript` = срочность 1 без `i`
//!   (`platform/loader/fetch/resource_fetcher.cc:627-639`), `accept: */*`;
//! - отчёт CSP: `core/loader/ping_loader.cc:154-189` — POST, `Content-Type: application/csp-report`,
//!   контекст `CSP_REPORT` = `kVeryLow` (`resource_fetcher.cc:650-657`, срочность 4), `kRaw` — `i`;
//!   заголовки Blink — как у `sendBeacon` (тот же `PingLoader`, `kVeryLow`, `kRaw`);
//! - картинка `<object>`/`<embed>`: `core/loader/image_loader.cc:491-500` — `kImage` (срочность 3,
//!   `i`), `accept` по назначению (`blink/common/loader/network_utils.cc:76-94`) — `*/*`;
//! - скрипт service worker: `content/browser/service_worker/service_worker_loader_helpers.cc:274-394`
//!   — запрос браузера: `Accept: */*`, `Service-Worker: script`, режим `same-origin`, без
//!   клиентских подсказок, `priority` — `net::IDLE` (`resource_request.h:225`) с `i`; проверка
//!   кэша — `ShouldValidateBrowserCacheForScript` (`:219-243`) → `Cache-Control: max-age=0`
//!   (`net/http/http_network_transaction.cc:1486-1487`);
//! - кадр: `content/browser/renderer_host/navigation_request.cc:751-766`.

use crate::common;

use std::time::Duration;

use common::*;
use untra_net::{
    CacheMode, Client, ClientBuilder, Credentials, Destination, FetchRequest, FrameDestination, Nested, RedirectMode,
    ReferrerPolicy, RequestMode, RequestSource, Subresource, UpdateViaCache, service_worker_script_cache,
};

fn get<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    h.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

fn names(h: &[(String, String)]) -> Vec<&str> {
    h.iter().map(|(n, _)| n.as_str()).collect()
}

fn request(doc: &str, destination: Destination, mode: RequestMode, credentials: Credentials) -> Subresource {
    let d = url::Url::parse(doc).unwrap();
    Subresource {
        destination,
        mode,
        credentials,
        initiator: d.origin().ascii_serialization(),
        referrer: Some(doc.to_string()),
        referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
        async_or_defer: false,
        headers: Vec::new(),
        redirect: RedirectMode::Follow,
        source: RequestSource::Fetch,
        use_cors_preflight: false,
    }
}

async fn h2() -> (Client, u16) {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let mut b: ClientBuilder = Client::builder(profile()).ca_pem(tls.ca_pem.into_bytes()).allow_private(true);
    for h in ["a.test", "b.test"] {
        b = b.resolve(format!("{h}:{}:{}", addr.port(), addr.ip()).parse().unwrap());
    }
    (b.build().unwrap(), addr.port())
}

async fn send(c: &Client, req: FetchRequest) -> Vec<(String, String)> {
    let r = c.fetch(req).await.unwrap();
    assert_eq!(r.version, "HTTP/2.0");
    echoed_headers(&String::from_utf8(r.body).unwrap())
}

async fn echo(c: &Client, url: &str, s: Subresource) -> Vec<(String, String)> {
    send(c, FetchRequest::subresource(url, s)).await
}

/// Заголовки без `sec-fetch-dest` — для сравнения с запросом того же загрузчика.
fn without_dest(h: &[(String, String)]) -> Vec<(String, String)> {
    h.iter().filter(|(n, _)| n != "sec-fetch-dest").cloned().collect()
}

/// Модуль ворклета — тот же `ModuleScriptLoader`, что у `<script type=module>`: состав, порядок и
/// значения совпадают, кроме `sec-fetch-dest`; `origin` и на своём происхождении.
#[tokio::test]
async fn worklet_module_headers() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let doc = format!("{a}/doc");
    for (d, dest) in [(Destination::AudioWorklet, "audioworklet"), (Destination::PaintWorklet, "paintworklet")] {
        for url in [format!("{a}/echo"), format!("https://b.test:{port}/echo?acao=*")] {
            let h = echo(&c, &url, request(&doc, d, RequestMode::Cors, Credentials::SameOrigin)).await;
            let module = echo(&c, &url, request(&doc, Destination::Script, RequestMode::Cors, Credentials::SameOrigin)).await;
            assert_eq!(get(&h, "sec-fetch-dest"), Some(dest), "{d:?}");
            assert_eq!(get(&h, "sec-fetch-mode"), Some("cors"), "{d:?}");
            assert_eq!(get(&h, "accept"), Some("*/*"), "{d:?}");
            assert_eq!(get(&h, "origin"), Some(a.as_str()), "{d:?}");
            assert_eq!(get(&h, "priority"), Some("u=1"), "{d:?}");
            assert_eq!(without_dest(&h), without_dest(&module), "{d:?} {url}");
        }
    }
}

/// Отчёт CSP: POST с `content-type: application/csp-report`, `no-cors`, `u=4, i`; заголовки — как у
/// `sendBeacon` того же `PingLoader`, кроме `sec-fetch-dest`.
#[tokio::test]
async fn csp_report_headers() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let doc = format!("{a}/doc");
    let post = |d: Destination, source: RequestSource| {
        let mut s = request(&doc, d, RequestMode::NoCors, Credentials::SameOrigin);
        s.headers = vec![("Content-Type".into(), "application/csp-report".into())];
        s.source = source;
        s.redirect = RedirectMode::Error;
        FetchRequest {
            method: "POST".into(),
            body: Some(b"{}".to_vec()),
            ..FetchRequest::subresource(format!("{a}/echo"), s)
        }
    };
    let h = send(&c, post(Destination::Report, RequestSource::Fetch)).await;
    assert_eq!(get(&h, "sec-fetch-dest"), Some("report"));
    assert_eq!(get(&h, "sec-fetch-mode"), Some("no-cors"));
    assert_eq!(get(&h, "content-type"), Some("application/csp-report"));
    assert_eq!(get(&h, "accept"), Some("*/*"));
    assert_eq!(get(&h, "origin"), Some(a.as_str()), "POST — origin");
    assert_eq!(get(&h, "priority"), Some("u=4, i"));
    let beacon = send(&c, post(Destination::Empty, RequestSource::Beacon)).await;
    assert_eq!(get(&beacon, "sec-fetch-dest"), Some("empty"));
    assert_eq!(without_dest(&h), without_dest(&beacon));
}

/// Картинка `<object>`/`<embed>`: `no-cors`, `accept: */*`, срочность 3 с `i`; порядок — как у картинки.
#[tokio::test]
async fn object_embed_image_headers() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let url = format!("https://b.test:{port}/echo");
    let image = echo(&c, &url, request(&doc, Destination::Image, RequestMode::NoCors, Credentials::Include)).await;
    for (d, dest) in [(Destination::Object, "object"), (Destination::Embed, "embed")] {
        let h = echo(&c, &url, request(&doc, d, RequestMode::NoCors, Credentials::Include)).await;
        assert_eq!(get(&h, "sec-fetch-dest"), Some(dest), "{d:?}");
        assert_eq!(get(&h, "sec-fetch-mode"), Some("no-cors"), "{d:?}");
        assert_eq!(get(&h, "sec-fetch-site"), Some("cross-site"), "{d:?}");
        assert_eq!(get(&h, "accept"), Some("*/*"), "{d:?}");
        assert_eq!(get(&h, "origin"), None, "{d:?}");
        // Срочность 3 — умолчание RFC 9218, в поле не пишется.
        assert_eq!(get(&h, "priority"), Some("i"), "{d:?}");
        assert_eq!(names(&h), names(&image), "{d:?}");
    }
}

fn service_worker(doc: &str) -> Subresource {
    let mut s = request(doc, Destination::ServiceWorker, RequestMode::SameOrigin, Credentials::SameOrigin);
    s.redirect = RedirectMode::Error;
    s
}

/// Вид запроса service worker эталона windows-x64 (Chrome 157.0.8103.78, net-sw.json; заголовки
/// дословно — n-ref-win-sw-report.md, ветка n/ref-win-sw 1c0568e1).
struct SwCase {
    name: &'static str,
    destination: Destination,
    mode: RequestMode,
    /// Реферер — URL воркера (иначе страница `/sw/`).
    from_worker: bool,
    main_script: bool,
    via: UpdateViaCache,
    /// Проверка обновления сразу после регистрации (иначе установка: проверки ещё не было).
    update: bool,
    /// Заголовки на проводе по порядку; `PROFILE` — значение из профиля (у эталона —
    /// `user-agent` Chrome 157 Windows, `gzip, deflate, br, zstd`, `ru-RU,…`).
    headers: &'static [(&'static str, &'static str)],
}

const PROFILE: &str = "";
const REGISTER: &[(&str, &str)] = &[
    ("cache-control", "max-age=0"),
    ("accept", "*/*"),
    ("service-worker", "script"),
    ("sec-fetch-site", "same-origin"),
    ("sec-fetch-mode", "same-origin"),
    ("sec-fetch-dest", "serviceworker"),
    ("referer", "/sw/"),
    ("user-agent", PROFILE),
    ("accept-encoding", PROFILE),
    ("accept-language", PROFILE),
    ("priority", "u=4, i"),
];
const UPDATE_CACHED: &[(&str, &str)] = &[
    ("accept", "*/*"),
    ("service-worker", "script"),
    ("sec-fetch-site", "same-origin"),
    ("sec-fetch-mode", "same-origin"),
    ("sec-fetch-dest", "serviceworker"),
    ("referer", "/sw/"),
    ("user-agent", PROFILE),
    ("accept-encoding", PROFILE),
    ("accept-language", PROFILE),
    ("priority", "u=4, i"),
];
const IMPORT_INSTALL: &[(&str, &str)] = &[
    ("cache-control", "max-age=0"),
    ("user-agent", PROFILE),
    ("accept", "*/*"),
    ("sec-fetch-site", "same-origin"),
    ("sec-fetch-mode", "no-cors"),
    ("sec-fetch-dest", "script"),
    ("referer", "sw.js"),
    ("accept-encoding", PROFILE),
    ("accept-language", PROFILE),
    ("priority", "u=0, i"),
];
const IMPORT_UPDATE_CACHED: &[(&str, &str)] = &[
    ("accept", "*/*"),
    ("sec-fetch-site", "same-origin"),
    ("sec-fetch-mode", "no-cors"),
    ("sec-fetch-dest", "script"),
    ("referer", "/sw/"),
    ("user-agent", PROFILE),
    ("accept-encoding", PROFILE),
    ("accept-language", PROFILE),
    ("priority", "u=4, i"),
];
const IMPORT_UPDATE_VALIDATE: &[(&str, &str)] = &[
    ("cache-control", "max-age=0"),
    ("accept", "*/*"),
    ("sec-fetch-site", "same-origin"),
    ("sec-fetch-mode", "no-cors"),
    ("sec-fetch-dest", "script"),
    ("referer", "/sw/"),
    ("user-agent", PROFILE),
    ("accept-encoding", PROFILE),
    ("accept-language", PROFILE),
    ("priority", "u=4, i"),
];
const MODULE_IMPORT_INSTALL: &[(&str, &str)] = &[
    ("cache-control", "max-age=0"),
    ("user-agent", PROFILE),
    ("origin", "ORIGIN"),
    ("accept", "*/*"),
    ("sec-fetch-site", "same-origin"),
    ("sec-fetch-mode", "cors"),
    ("sec-fetch-dest", "serviceworker"),
    ("referer", "sw.js"),
    ("accept-encoding", PROFILE),
    ("accept-language", PROFILE),
    ("priority", "u=1"),
];
const MODULE_IMPORT_UPDATE: &[(&str, &str)] = &[
    ("accept", "*/*"),
    ("sec-fetch-site", "same-origin"),
    ("sec-fetch-mode", "cors"),
    ("sec-fetch-dest", "serviceworker"),
    ("referer", "/sw/"),
    ("user-agent", PROFILE),
    ("accept-encoding", PROFILE),
    ("accept-language", PROFILE),
    ("priority", "u=4, i"),
];

const fn case(
    name: &'static str,
    destination: Destination,
    mode: RequestMode,
    via: UpdateViaCache,
    update: bool,
    headers: &'static [(&'static str, &'static str)],
) -> SwCase {
    let main_script = matches!(destination, Destination::ServiceWorker);
    let from_worker = matches!(
        destination,
        Destination::ServiceWorkerImportScripts | Destination::ServiceWorkerModuleImport
    );
    SwCase { name, destination, mode, from_worker, main_script, via, update, headers }
}

const SW: Destination = Destination::ServiceWorker;
const IMPORT: Destination = Destination::ServiceWorkerImportScripts;
const MODULE_IMPORT: Destination = Destination::ServiceWorkerModuleImport;
const UPDATE_IMPORT: Destination = Destination::ServiceWorkerUpdateImport;
const SAME: RequestMode = RequestMode::SameOrigin;
const NO_CORS: RequestMode = RequestMode::NoCors;
const CORS: RequestMode = RequestMode::Cors;
use UpdateViaCache::{All, Imports, None as NoneVia};

/// Все 16 видов эталона: `sw_*` — `/sw/imp/` (`updateViaCache` по умолчанию `imports`),
/// `sw_all_*`, `sw_none_*`, `sw_module_*` (`type: module`).
const SW_CASES: [SwCase; 16] = [
    case("sw_register", SW, SAME, Imports, false, REGISTER),
    case("sw_update", SW, SAME, Imports, true, REGISTER),
    case("sw_import", IMPORT, NO_CORS, Imports, false, IMPORT_INSTALL),
    case("sw_import_update", UPDATE_IMPORT, NO_CORS, Imports, true, IMPORT_UPDATE_CACHED),
    case("sw_all_register", SW, SAME, All, false, REGISTER),
    case("sw_all_update", SW, SAME, All, true, UPDATE_CACHED),
    case("sw_all_import", IMPORT, NO_CORS, All, false, IMPORT_INSTALL),
    case("sw_all_import_update", UPDATE_IMPORT, NO_CORS, All, true, IMPORT_UPDATE_CACHED),
    case("sw_none_register", SW, SAME, NoneVia, false, REGISTER),
    case("sw_none_update", SW, SAME, NoneVia, true, REGISTER),
    case("sw_none_import", IMPORT, NO_CORS, NoneVia, false, IMPORT_INSTALL),
    case("sw_none_import_update", UPDATE_IMPORT, NO_CORS, NoneVia, true, IMPORT_UPDATE_VALIDATE),
    case("sw_module_register", SW, SAME, Imports, false, REGISTER),
    case("sw_module_update", SW, SAME, Imports, true, REGISTER),
    case("sw_module_import", MODULE_IMPORT, CORS, Imports, false, MODULE_IMPORT_INSTALL),
    case("sw_module_import_update", UPDATE_IMPORT, CORS, Imports, true, MODULE_IMPORT_UPDATE),
];

/// Заголовки и порядок на проводе всех 16 видов service worker — как в эталоне windows-x64.
/// Режим кэша — [`service_worker_script_cache`]: установка — проверки обновления ещё не было
/// (`None`), обновление — сразу после неё.
#[tokio::test]
async fn service_worker_reference_kinds() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let page = format!("{a}/sw/");
    let nav = send(&c, FetchRequest::navigate(format!("{a}/echo"))).await;
    for k in &SW_CASES {
        let dir = match k.name.split('_').nth(1) {
            Some("all") => "all",
            Some("none") => "none",
            Some("module") => "mod",
            _ => "imp",
        };
        let worker = format!("{a}/sw/{dir}/sw.js");
        let referrer = if k.from_worker { worker.clone() } else { page.clone() };
        let credentials = if k.mode == CORS { Credentials::Omit } else { Credentials::SameOrigin };
        let mut s = request(&referrer, k.destination, k.mode, credentials);
        s.redirect = RedirectMode::Error;
        let mut req = FetchRequest::subresource(format!("{a}/echo"), s);
        let since = k.update.then_some(Duration::from_secs(1));
        req.cache = service_worker_script_cache(k.main_script, k.via, since, false);
        let h = send(&c, req).await;
        let want: Vec<(String, String)> = k
            .headers
            .iter()
            .map(|(n, v)| {
                let v = match (*n, *v) {
                    (_, PROFILE) => get(&nav, n).unwrap_or_default().to_string(),
                    ("origin", _) => a.clone(),
                    ("referer", "/sw/") => page.clone(),
                    ("referer", _) => worker.clone(),
                    _ => v.to_string(),
                };
                (n.to_string(), v)
            })
            .collect();
        assert_eq!(h, want, "{}", k.name);
    }
}

/// Заголовков автора у запроса браузера нет.
#[tokio::test]
async fn service_worker_script_rejects_author_headers() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let mut s = service_worker(&doc);
    s.headers = vec![("x-a".into(), "1".into())];
    assert!(c.fetch(FetchRequest::subresource(format!("https://a.test:{port}/echo"), s)).await.is_err());
}

/// `ShouldValidateBrowserCacheForScript` (service_worker_loader_helpers.cc:219-243).
#[test]
fn service_worker_cache_mode() {
    let fresh = Some(Duration::from_secs(60));
    let day = Some(Duration::from_secs(24 * 60 * 60));
    let stale = Some(Duration::from_secs(24 * 60 * 60 + 1));
    use CacheMode::{Default as Use, NoCache as Validate};
    for (main, via, since, force, want) in [
        (true, UpdateViaCache::Imports, fresh, false, Validate),
        (false, UpdateViaCache::Imports, fresh, false, Use),
        (true, UpdateViaCache::All, fresh, false, Use),
        (false, UpdateViaCache::All, fresh, false, Use),
        (false, UpdateViaCache::None, fresh, false, Validate),
        (false, UpdateViaCache::All, day, false, Use),
        (false, UpdateViaCache::All, stale, false, Validate),
        (false, UpdateViaCache::All, None, false, Validate),
        (false, UpdateViaCache::All, fresh, true, Validate),
    ] {
        assert_eq!(service_worker_script_cache(main, via, since, force), want, "{main} {via:?} {since:?} {force}");
    }
    assert_eq!(UpdateViaCache::default(), UpdateViaCache::Imports);
}

/// Навигация кадра `<object>`/`<embed>`/`<fencedframe>`: `sec-fetch-dest` по виду кадра, порядок —
/// как у `<iframe>`.
#[tokio::test]
async fn frame_destinations() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let doc = format!("{a}/doc");
    let frame = |destination: FrameDestination| Nested {
        destination,
        initiator: a.clone(),
        referrer: Some(doc.clone()),
        referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
        ancestors: vec![a.clone()],
    };
    let url = format!("{a}/echo");
    let iframe = send(&c, FetchRequest::nested(&url, frame(FrameDestination::Iframe))).await;
    for (d, dest) in [
        (FrameDestination::Object, "object"),
        (FrameDestination::Embed, "embed"),
        (FrameDestination::FencedFrame, "fencedframe"),
    ] {
        let h = send(&c, FetchRequest::nested(&url, frame(d))).await;
        assert_eq!(get(&h, "sec-fetch-dest"), Some(dest), "{d:?}");
        assert_eq!(get(&h, "sec-fetch-mode"), Some("navigate"), "{d:?}");
        assert_eq!(without_dest(&h), without_dest(&iframe), "{d:?}");
    }
}

/// Заголовки сессии отладчика в навигации (`FetchRequest::extra_headers`): новый — добавляется, одноимённый — заменяется;
/// без них запрос прежний.
#[tokio::test]
async fn navigation_extra_headers() {
    let (c, port) = h2().await;
    let url = format!("https://a.test:{port}/echo");
    let base = send(&c, FetchRequest::navigate(url.clone())).await;
    let again = send(&c, FetchRequest { extra_headers: Vec::new(), ..FetchRequest::navigate(url.clone()) }).await;
    assert_eq!(base, again);
    let with = send(
        &c,
        FetchRequest {
            extra_headers: vec![("x-extra".into(), "one".into()), ("accept-language".into(), "xx".into())],
            ..FetchRequest::navigate(url)
        },
    )
    .await;
    assert_eq!(get(&with, "x-extra"), Some("one"));
    assert_eq!(get(&with, "accept-language"), Some("xx"));
    assert_eq!(get(&base, "x-extra"), None);
    assert_eq!(with.len(), base.len() + 1);
}
