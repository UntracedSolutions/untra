//! Запрос веб-манифеста и иконки (Chromium 157): заголовки, учётные данные, приоритет.
//! Ожидания — из исходника Chromium:
//! - `third_party/blink/renderer/modules/manifest/manifest_fetcher.cc:27-36` — контекст
//!   MANIFEST, destination `kManifest`, режим `kCors`, учётные данные `kInclude` при
//!   `use-credentials`, иначе `kOmit`;
//! - `third_party/blink/common/loader/network_utils.cc:76-93` — `accept: */*`;
//! - `third_party/blink/renderer/platform/loader/fetch/resource_fetcher.cc:188-192` — `kManifest` =
//!   `kMedium` (срочность 2), `resource_request_utils.cc:126-133` — не инкрементальный;
//! - `third_party/blink/renderer/modules/image_downloader/multi_resolution_image_resource_fetcher.cc`
//!   (Start) — иконка: destination `kImage`, режим `kNoCors`, учётные данные `kInclude`;
//!   ресурс `kRaw` = `kHigh` (`resource_fetcher.cc:184-187`, срочность 1), инкрементальный.

use crate::common;

use common::*;
use untra_net::{
    NetError, Client, ClientBuilder, Credentials, Destination, FetchRequest, RedirectMode, ReferrerPolicy, RequestMode,
    RequestSource, ResolveOverride, Subresource,
};

fn get<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    h.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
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
        synchronous: false,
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
        let r: ResolveOverride = format!("{h}:{}:{}", addr.port(), addr.ip()).parse().unwrap();
        b = b.resolve(r);
    }
    (b.build().unwrap(), addr.port())
}

async fn echo(c: &Client, url: &str, s: Subresource) -> Vec<(String, String)> {
    let r = c.fetch(FetchRequest::subresource(url, s)).await.unwrap();
    assert_eq!(r.version, "HTTP/2.0");
    echoed_headers(&String::from_utf8(r.body).unwrap().to_string())
}

fn manifest(doc: &str, use_credentials: bool) -> Subresource {
    let credentials = if use_credentials { Credentials::Include } else { Credentials::Omit };
    request(doc, Destination::Manifest, RequestMode::Cors, credentials)
}

/// Заголовки запроса манифеста: `sec-fetch-dest: manifest`, `sec-fetch-mode: cors`, `accept: */*`,
/// срочность 2 без `i`; у своего происхождения без `origin` (manifest_fetcher.cc:27-45: без
/// `SetCrossOriginAccessControl`, Origin ставит только CorsURLLoader при cross-origin).
#[tokio::test]
async fn manifest_headers_same_and_cross_origin() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let same = echo(&c, &format!("https://a.test:{port}/echo"), manifest(&doc, false)).await;
    assert_eq!(get(&same, "sec-fetch-dest"), Some("manifest"));
    assert_eq!(get(&same, "sec-fetch-mode"), Some("cors"));
    assert_eq!(get(&same, "sec-fetch-site"), Some("same-origin"));
    assert_eq!(get(&same, "accept"), Some("*/*"));
    assert_eq!(get(&same, "origin"), None);
    assert_eq!(get(&same, "priority"), Some("u=2"));
    let cross = echo(&c, &format!("https://b.test:{port}/echo?acao=*"), manifest(&doc, false)).await;
    assert_eq!(get(&cross, "sec-fetch-dest"), Some("manifest"));
    assert_eq!(get(&cross, "sec-fetch-mode"), Some("cors"));
    assert_eq!(get(&cross, "sec-fetch-site"), Some("cross-site"));
    assert_eq!(get(&cross, "origin"), Some(format!("https://a.test:{port}").as_str()));
    assert_eq!(get(&cross, "priority"), Some("u=2"));
}

/// Без `use-credentials` (`kOmit`) cookie не уходит даже своему происхождению; с ним (`kInclude`) —
/// уходит по правилам SameSite.
#[tokio::test]
async fn manifest_credentials_follow_use_credentials() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    c.cookies().set_cookie("lax=1", &untra_url::Url::parse(&format!("{a}/")));
    c.cookies().set_cookie("none=1; SameSite=None; Secure", &untra_url::Url::parse(&format!("{b}/")));
    let doc = format!("{a}/doc");
    let cookie = |h: Vec<(String, String)>| get(&h, "cookie").map(str::to_string);
    let url = format!("{a}/echo");
    assert_eq!(cookie(echo(&c, &url, manifest(&doc, false)).await), None);
    assert_eq!(cookie(echo(&c, &url, manifest(&doc, true)).await).as_deref(), Some("lax=1"));
    let cross = format!("{b}/echo?acao=*");
    assert_eq!(cookie(echo(&c, &cross, manifest(&doc, false)).await), None);
    let cross = format!("{b}/echo?acao={}&acac=true", a.replace(':', "%3A").replace('/', "%2F"));
    assert_eq!(cookie(echo(&c, &cross, manifest(&doc, true)).await).as_deref(), Some("none=1"));
}

/// Иконка: `sec-fetch-dest: image`, `no-cors`, `accept` картинки, срочность 1 (`kRaw`) с `i`.
#[tokio::test]
async fn favicon_is_raw_priority_image() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let s = request(&doc, Destination::Favicon, RequestMode::NoCors, Credentials::Include);
    let h = echo(&c, &format!("https://a.test:{port}/echo"), s).await;
    assert_eq!(get(&h, "sec-fetch-dest"), Some("image"));
    assert_eq!(get(&h, "sec-fetch-mode"), Some("no-cors"));
    assert_eq!(get(&h, "accept"), Some("image/jxl,image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8"));
    assert_eq!(get(&h, "priority"), Some("u=1, i"));
}

/// Сервер: 200 только с верным `authorization: basic` (`u:p`), иначе 401 с областью. Журнал — были ли
/// запросы с `authorization`.
async fn basic_server() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<bool>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen: std::sync::Arc<std::sync::Mutex<Vec<bool>>> = Default::default();
    let s2 = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            let s2 = s2.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut b = [0u8; 1];
                while !buf.ends_with(b"\r\n\r\n") {
                    if tcp.read(&mut b).await.unwrap_or(0) == 0 {
                        return;
                    }
                    buf.push(b[0]);
                }
                let head = String::from_utf8_lossy(&buf).to_lowercase();
                s2.lock().unwrap().push(head.contains("authorization:"));
                let r = if head.contains("authorization: basic dtpw") {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                } else {
                    "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                let _ = tcp.write_all(r.as_bytes()).await;
            });
        }
    });
    (port, seen)
}

/// Учётка из URL межсайтовой картинки не используется (`request_conversion.cc:413`,
/// `IsBannedCrossSiteAuth` для `kImage`), у иконки (`!dest->is_favicon`) и прочих подресурсов — да.
#[tokio::test]
async fn embedded_credentials_banned_for_cross_site_image_not_favicon() {
    let (port, seen) = basic_server().await;
    let c = Client::builder(profile()).allow_private(true).build().unwrap();
    let doc = "http://127.0.0.1:1/doc";
    let url = format!("http://u:pw@localhost:{port}/i");
    let status = |d: Destination| {
        let (c, url) = (&c, url.clone());
        async move {
            let s = request(doc, d, RequestMode::NoCors, Credentials::Include);
            c.fetch(FetchRequest::subresource(url, s)).await.unwrap().status
        }
    };
    assert_eq!(status(Destination::Image).await, 401);
    assert_eq!(status(Destination::Favicon).await, 200);
    assert_eq!(status(Destination::Script).await, 200);
    assert!(seen.lock().unwrap().iter().any(|a| *a));
}

/// `http://` иконка на `https://` странице — blockable (`mixed_content.cc:63`, FAVICON не в
/// `kOptionallyBlockable`, `:46-49`): отказ до сети, без повышения до https; картинка (IMAGE) повышается.
#[tokio::test]
async fn insecure_favicon_on_secure_page_is_blocked() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let url = format!("http://b.test:{port}/echo");
    let s = request(&doc, Destination::Favicon, RequestMode::NoCors, Credentials::Include);
    let e = c.fetch(FetchRequest::subresource(url.clone(), s)).await.unwrap_err();
    assert!(matches!(&e, NetError::Blocked(m) if m.contains("mixed content")), "{e:?}");
    let s = request(&doc, Destination::Image, RequestMode::NoCors, Credentials::Include);
    let e = c.fetch(FetchRequest::subresource(url, s)).await;
    assert!(!matches!(&e, Err(NetError::Blocked(m)) if m.contains("mixed content")), "картинка повышается до https: {e:?}");
}
