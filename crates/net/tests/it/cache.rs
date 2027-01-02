//! HTTP-кэш против своего сервера на 127.0.0.1: свежесть, ревалидация,
//! `Vary`, разделение по сайтам, режимы Fetch, инвалидация, диск сессии.
//!
//! Сервер отвечает по параметрам запроса: `s` — статус, `h=имя:значение` —
//! заголовки ответа, `v` — на условный запрос отвечать 304; тело и
//! заголовок `x-n` — номер обращения к этому пути с запросом.

use crate::common;

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use common::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use untra_net::{
    CacheMode, Client, ClientBuilder, Credentials, Destination, FetchRequest, FetchResponse, NetError,
    RedirectMode, ReferrerPolicy, RequestMode, RequestSource, ResolveOverride, StaleMode, Subresource,
};

type Log = Arc<Mutex<Vec<String>>>;

/// Заголовки запросов, полученные сервером (как пришли).
async fn server() -> (SocketAddr, Log) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let log: Log = Arc::default();
    let shared = log.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            let log = shared.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut b = [0u8; 1];
                while !buf.ends_with(b"\r\n\r\n") {
                    if tcp.read(&mut b).await.unwrap_or(0) == 0 {
                        return;
                    }
                    buf.push(b[0]);
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let target = head.split(' ').nth(1).unwrap_or("/").to_string();
                let n = {
                    let mut log = log.lock().unwrap();
                    log.push(head.clone());
                    log.iter().filter(|h| h.split(' ').nth(1) == Some(&target)).count()
                };
                let url = url::Url::parse(&format!("http://x{target}")).unwrap();
                let mut status = 200;
                let mut headers = String::new();
                let mut validate = false;
                for (k, v) in url.query_pairs() {
                    match &*k {
                        "s" => status = v.parse().unwrap(),
                        "h" => {
                            let (name, value) = v.split_once(':').unwrap();
                            headers.push_str(&format!("{name}: {value}\r\n"));
                        }
                        "v" => validate = true,
                        _ => {}
                    }
                }
                let lower = head.to_ascii_lowercase();
                if validate && (lower.contains("\r\nif-none-match:") || lower.contains("\r\nif-modified-since:")) {
                    status = 304;
                }
                let reason = match status {
                    200 => "OK",
                    301 => "Moved Permanently",
                    304 => "Not Modified",
                    404 => "Not Found",
                    _ => "Other",
                };
                let body = if status == 304 { String::new() } else { format!("hit {n}") };
                let r = format!(
                    "HTTP/1.1 {status} {reason}\r\n{headers}x-n: {n}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tcp.write_all(r.as_bytes()).await;
            });
        }
    });
    (addr, log)
}

fn resolve(host: &str, addr: SocketAddr) -> ResolveOverride {
    format!("{host}:{}:{}", addr.port(), addr.ip()).parse().unwrap()
}

fn builder(addr: SocketAddr) -> ClientBuilder {
    let mut b = Client::builder(profile()).allow_private(true).cache_size(untra_net::CACHE_MEMORY_BYTES);
    for h in ["a.test", "b.test", "c.test"] {
        b = b.resolve(resolve(h, addr));
    }
    b
}

async fn setup() -> (Client, String, Log) {
    let (addr, log) = server().await;
    (builder(addr).build().unwrap(), format!("http://a.test:{}", addr.port()), log)
}

fn text(r: &FetchResponse) -> &str {
    std::str::from_utf8(&r.body).unwrap()
}

fn get<'a>(r: &'a FetchResponse, name: &str) -> Option<&'a str> {
    r.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

/// Обращения к пути (с запросом).
fn hits(log: &Log, path: &str) -> usize {
    log.lock().unwrap().iter().filter(|h| h.split(' ').nth(1) == Some(path)).count()
}

/// Заголовок последнего запроса к пути.
fn last(log: &Log, path: &str) -> String {
    log.lock()
        .unwrap()
        .iter()
        .rfind(|h| h.split(' ').nth(1) == Some(path))
        .cloned()
        .unwrap()
}

fn lines(head: &str) -> Vec<&str> {
    head.split("\r\n").skip(1).filter(|l| !l.is_empty()).collect()
}

fn nav(url: &str, mode: CacheMode) -> FetchRequest {
    FetchRequest {
        cache: mode,
        ..FetchRequest::navigate(url)
    }
}

/// `fetch()` того же происхождения из документа `doc` верхнего уровня с
/// заголовками автора.
fn sub(url: &str, doc: &str, headers: &[(&str, &str)]) -> FetchRequest {
    let d = url::Url::parse(doc).unwrap();
    let mut req = FetchRequest::subresource(
        url,
        Subresource {
            destination: Destination::Empty,
            mode: RequestMode::Cors,
            credentials: Credentials::SameOrigin,
            initiator: d.origin().ascii_serialization(),
            referrer: Some(doc.to_string()),
            referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
            async_or_defer: false,
            synchronous: false,
            headers: headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(),
            redirect: RedirectMode::Follow,
            source: RequestSource::Fetch,
            use_cors_preflight: false,
        },
    );
    req.top_frame = Some(d.origin().ascii_serialization());
    req
}

/// Картинка документа `doc` (без CORS), документ — в кадре верхнего уровня `top`.
fn image(url: &str, doc: &str, top: Option<&str>) -> FetchRequest {
    let d = url::Url::parse(doc).unwrap();
    FetchRequest {
        top_frame: top.map(str::to_string),
        ..FetchRequest::subresource(
            url,
            Subresource {
                destination: Destination::Image,
                mode: RequestMode::NoCors,
                credentials: Credentials::Include,
                initiator: d.origin().ascii_serialization(),
                referrer: Some(doc.to_string()),
                referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
                async_or_defer: false,
                synchronous: false,
                headers: Vec::new(),
                redirect: RedirectMode::Follow,
                source: RequestSource::Fetch,
                use_cors_preflight: false,
            },
        )
    }
}

#[tokio::test]
async fn fresh_response_served_without_network() {
    let (c, base, log) = setup().await;
    for (path, cached) in [
        ("/f?h=cache-control:max-age%3D60", true),
        ("/f?h=Cache-Control:public,%20MAX-AGE%3D60", true),
        ("/f?h=expires:Mon,%2001%20Jan%202120%2000:00:00%20GMT", true),
        // Эвристика: десятая часть возраста `Last-Modified`.
        ("/f?h=last-modified:Sat,%2001%20Jan%202000%2000:00:00%20GMT", true),
        // `s-maxage` — только общим кэшам.
        ("/f?h=cache-control:s-maxage%3D60", false),
        ("/f?h=expires:Thu,%2001%20Jan%201970%2000:00:00%20GMT", false),
        ("/f?h=expires:0", false),
        ("/f?h=cache-control:max-age%3D60&h=age:61", false),
        ("/f?h=cache-control:max-age%3D60,%20no-cache", false),
        ("/f?h=cache-control:max-age%3D60,%20no-store", false),
        ("/f?h=cache-control:max-age%3D60&h=pragma:no-cache", false),
        ("/f?h=cache-control:max-age%3D60&h=vary:*", false),
        // Эвристика — только 200, 203, 206.
        ("/f?s=404&h=last-modified:Sat,%2001%20Jan%202000%2000:00:00%20GMT", false),
        ("/f?s=404&h=cache-control:max-age%3D60", true),
    ] {
        let url = format!("{base}{path}");
        let first = c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
        assert!(!first.from_cache, "{path}");
        let second = c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
        assert_eq!(second.from_cache, cached, "{path}");
        assert_eq!(hits(&log, path), if cached { 1 } else { 2 }, "{path}");
        let expect = if cached { "hit 1" } else { "hit 2" };
        assert_eq!(text(&second), expect, "{path}");
        assert_eq!(second.status, first.status);
        assert_eq!(second.status_text, first.status_text);
    }
}

#[tokio::test]
async fn cached_response_keeps_headers_but_not_cookies() {
    let (c, base, _) = setup().await;
    let url = format!("{base}/k?h=cache-control:max-age%3D60&h=set-cookie:a%3D1&h=x-a:1&h=x-a:2");
    c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
    let r = c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
    assert!(r.from_cache);
    assert_eq!(get(&r, "set-cookie"), None);
    let xa: Vec<&str> = r.headers.iter().filter(|(n, _)| n == "x-a").map(|(_, v)| v.as_str()).collect();
    assert_eq!(xa, ["1", "2"]);
    assert_eq!(get(&r, "x-n"), Some("1"));
}

#[tokio::test]
async fn stale_entry_revalidated_after_cookie() {
    let (c, base, log) = setup().await;
    let path = "/v?v&h=cache-control:no-cache&h=etag:%22e1%22&h=last-modified:Sat,%2001%20Jan%202000%2000:00:00%20GMT&h=set-cookie:sid%3D1&h=x-content-type-options:nosniff";
    let url = format!("{base}{path}");
    let first = c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
    assert_eq!((first.status, text(&first)), (200, "hit 1"));
    let r = c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
    // Ответ 304 подтвердил запись: тело прежнее, заголовки обновлены.
    assert_eq!((r.status, r.status_text.as_str(), text(&r), r.from_cache), (200, "OK", "hit 1", true));
    assert_eq!(get(&r, "x-n"), Some("2"));
    assert_eq!(hits(&log, path), 2);
    let head = last(&log, path);
    let l = lines(&head);
    let at = |p: &str| l.iter().position(|x| x.starts_with(p)).unwrap_or_else(|| panic!("{p} в {head}"));
    assert_eq!(l[at("If-None-Match")], "If-None-Match: \"e1\"");
    assert_eq!(l[at("If-Modified-Since")], "If-Modified-Since: Sat, 01 Jan 2000 00:00:00 GMT");
    assert_eq!(at("Cookie") + 1, at("If-None-Match"));
    assert_eq!(at("If-None-Match") + 1, at("If-Modified-Since"));
    assert_eq!(at("If-Modified-Since"), l.len() - 1);
    // Ответ с другим телом заменяет запись.
    let plain = format!("{base}/v2?h=cache-control:no-cache&h=etag:%22e1%22");
    c.fetch(nav(&plain, CacheMode::Default)).await.unwrap();
    let r = c.fetch(nav(&plain, CacheMode::Default)).await.unwrap();
    assert_eq!((text(&r), r.from_cache), ("hit 2", false));
    assert!(last(&log, "/v2?h=cache-control:no-cache&h=etag:%22e1%22").contains("\r\nIf-None-Match: \"e1\"\r\n"));
}

#[tokio::test]
async fn entry_without_validators_refetched() {
    // Без `ETag` и `Last-Modified` устаревшая запись не проверяется, а
    // заменяется (`ConditionalizeRequest` → режим записи).
    let (c, base, log) = setup().await;
    let path = "/n?v&h=cache-control:no-cache";
    let url = format!("{base}{path}");
    c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
    let r = c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
    assert_eq!((text(&r), r.from_cache), ("hit 2", false));
    let head = last(&log, path).to_ascii_lowercase();
    assert!(!head.contains("if-none-match") && !head.contains("if-modified-since"), "{head}");
}

#[tokio::test]
async fn vary_matches_request_headers() {
    let (c, base, log) = setup().await;
    let path = "/vary?h=cache-control:max-age%3D60&h=vary:X-K&h=etag:%22e%22";
    let url = format!("{base}{path}");
    let doc = format!("{base}/doc");
    let r = c.fetch(sub(&url, &doc, &[("X-K", "1")])).await.unwrap();
    assert!(!r.from_cache);
    let r = c.fetch(sub(&url, &doc, &[("X-K", "1")])).await.unwrap();
    assert!(r.from_cache);
    // Другое значение — условный запрос только по `ETag`, новый ответ.
    let r = c.fetch(sub(&url, &doc, &[("X-K", "2")])).await.unwrap();
    assert_eq!((text(&r), r.from_cache), ("hit 2", false));
    assert!(last(&log, path).contains("\r\nIf-None-Match: \"e\"\r\n"));
    // Запись теперь — для `X-K: 2`; без заголовка — снова сеть.
    let r = c.fetch(sub(&url, &doc, &[("X-K", "2")])).await.unwrap();
    assert!(r.from_cache);
    let r = c.fetch(sub(&url, &doc, &[])).await.unwrap();
    assert!(!r.from_cache);
    assert_eq!(hits(&log, path), 3);
}

#[tokio::test]
async fn partitioned_by_top_frame_and_frame_site() {
    let (c, base, log) = setup().await;
    let port = base.rsplit(':').next().unwrap();
    let path = "/img?h=cache-control:max-age%3D60";
    let url = format!("http://c.test:{port}{path}");
    let a = format!("http://a.test:{port}/doc");
    let b = format!("http://b.test:{port}/doc");
    let top_a = format!("http://a.test:{port}");
    let top_b = format!("http://b.test:{port}");
    let fetch = |doc: &str, top: Option<&str>| c.fetch(image(&url, doc, top));
    assert!(!fetch(&a, Some(&top_a)).await.unwrap().from_cache);
    assert!(fetch(&a, Some(&top_a)).await.unwrap().from_cache);
    // Другой сайт верхнего уровня — другая запись.
    assert!(!fetch(&b, Some(&top_b)).await.unwrap().from_cache);
    // Кадр b внутри a — своя запись (сайт кадра входит в ключ).
    assert!(!fetch(&b, Some(&top_a)).await.unwrap().from_cache);
    assert!(fetch(&b, Some(&top_a)).await.unwrap().from_cache);
    // Порт не входит в сайт.
    assert!(fetch("http://a.test:1/doc", Some("http://a.test:1")).await.unwrap().from_cache);
    assert_eq!(hits(&log, path), 3);
    // Верхний уровень неизвестен — мимо кэша: не читает и не пишет.
    assert!(!fetch(&b, None).await.unwrap().from_cache);
    assert!(!fetch(&b, None).await.unwrap().from_cache);
    assert_eq!(hits(&log, path), 5);
    // Навигация верхнего уровня и подресурс документа того же сайта — общий ключ.
    let page = format!("http://c.test:{port}/page?h=cache-control:max-age%3D60");
    c.fetch(nav(&page, CacheMode::Default)).await.unwrap();
    let doc = format!("http://c.test:{port}/doc");
    let top_c = format!("http://c.test:{port}");
    assert!(c.fetch(image(&page, &doc, Some(&top_c))).await.unwrap().from_cache);
    // Непрозрачный инициатор — мимо кэша.
    let mut req = image(&url, &a, Some(&top_a));
    if let untra_net::RequestKind::Subresource(s) = &mut req.kind {
        s.initiator = "null".into();
    }
    assert!(!c.fetch(req.clone()).await.unwrap().from_cache);
    assert!(!c.fetch(req).await.unwrap().from_cache);
}

#[tokio::test]
async fn navigation_from_cross_site_initiator_keyed_apart() {
    let (c, base, log) = setup().await;
    let port = base.rsplit(':').next().unwrap();
    let path = "/n?h=cache-control:max-age%3D60";
    let url = format!("http://c.test:{port}{path}");
    let from = |initiator: Option<String>| FetchRequest {
        navigation_initiator: initiator,
        ..nav(&url, CacheMode::Default)
    };
    // Адресная строка.
    assert!(!c.fetch(from(None)).await.unwrap().from_cache);
    // Инициатор того же сайта (другой порт) — та же запись.
    let same = Some("http://c.test:1".to_string());
    assert!(c.fetch(from(same)).await.unwrap().from_cache);
    // Инициатор другого сайта — своя запись (`cn_`), общая для всех таких.
    assert!(!c.fetch(from(Some(base.clone()))).await.unwrap().from_cache);
    let other = Some(format!("http://b.test:{port}"));
    assert!(c.fetch(from(other)).await.unwrap().from_cache);
    // Непрозрачный инициатор не того же сайта ни с кем.
    assert!(c.fetch(from(Some("null".into()))).await.unwrap().from_cache);
    assert_eq!(hits(&log, path), 2);
}

#[tokio::test]
async fn cache_off_by_default() {
    let (addr, log) = server().await;
    let path = "/o?h=cache-control:max-age%3D60";
    let url = format!("http://a.test:{}{path}", addr.port());
    let mut b = Client::builder(profile()).allow_private(true);
    b = b.resolve(resolve("a.test", addr));
    let c = b.build().unwrap();
    for _ in 0..2 {
        assert!(!c.fetch(nav(&url, CacheMode::Default)).await.unwrap().from_cache);
    }
    assert_eq!(hits(&log, path), 2);
}

#[tokio::test]
async fn fetch_cache_modes() {
    let (c, base, log) = setup().await;
    let fresh = "/m?v&h=cache-control:max-age%3D60&h=etag:%22m%22";
    let url = format!("{base}{fresh}");
    // `only-if-cached` без записи — ошибка без сети.
    let e = c.fetch(nav(&url, CacheMode::OnlyIfCached)).await;
    assert!(matches!(e, Err(NetError::CacheMiss(_))), "{e:?}");
    assert_eq!(hits(&log, fresh), 0);
    // `no-store`: не пишет.
    let r = c.fetch(nav(&url, CacheMode::NoStore)).await.unwrap();
    assert!(!r.from_cache);
    let wire = last(&log, fresh);
    assert_eq!(&lines(&wire)[..4], ["Host: a.test:".to_string() + base.rsplit(':').next().unwrap(), "Connection: keep-alive".into(), "Pragma: no-cache".into(), "Cache-Control: no-cache".into()]);
    assert!(matches!(c.fetch(nav(&url, CacheMode::OnlyIfCached)).await, Err(NetError::CacheMiss(_))));
    c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
    assert_eq!(hits(&log, fresh), 2);
    assert!(c.fetch(nav(&url, CacheMode::Default)).await.unwrap().from_cache);
    // `reload`: не читает, пишет.
    let r = c.fetch(nav(&url, CacheMode::Reload)).await.unwrap();
    assert_eq!((text(&r), r.from_cache), ("hit 3", false));
    assert!(!last(&log, fresh).contains("If-None-Match"));
    assert_eq!(text(&c.fetch(nav(&url, CacheMode::Default)).await.unwrap()), "hit 3");
    // `no-cache`: свежую запись — условным запросом, `Cache-Control: max-age=0`
    // на месте сетевого стека.
    let r = c.fetch(nav(&url, CacheMode::NoCache)).await.unwrap();
    assert_eq!((text(&r), r.from_cache), ("hit 3", true));
    let wire = last(&log, fresh);
    let l = lines(&wire);
    assert_eq!(l[2], "Cache-Control: max-age=0");
    assert_eq!(l[l.len() - 1], "If-None-Match: \"m\"");
    // `no-store` не трогает запись.
    c.fetch(nav(&url, CacheMode::NoStore)).await.unwrap();
    assert_eq!(text(&c.fetch(nav(&url, CacheMode::OnlyIfCached)).await.unwrap()), "hit 3");
    assert_eq!(hits(&log, fresh), 5);

    // Устаревшая запись: `force-cache` и `only-if-cached` берут её как есть.
    let stale = "/st?h=cache-control:max-age%3D0";
    let url = format!("{base}{stale}");
    c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
    let r = c.fetch(nav(&url, CacheMode::ForceCache)).await.unwrap();
    assert_eq!((text(&r), r.from_cache), ("hit 1", true));
    let r = c.fetch(nav(&url, CacheMode::OnlyIfCached)).await.unwrap();
    assert_eq!((text(&r), r.from_cache), ("hit 1", true));
    let r = c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
    assert_eq!((text(&r), r.from_cache), ("hit 2", false));
    // `force-cache` без записи — сеть.
    let other = format!("{base}/other");
    assert!(!c.fetch(nav(&other, CacheMode::ForceCache)).await.unwrap().from_cache);
}

#[tokio::test]
async fn author_headers_set_cache_flags() {
    let (c, base, log) = setup().await;
    let path = "/au?v&h=cache-control:max-age%3D60&h=etag:%22a%22";
    let url = format!("{base}{path}");
    let doc = format!("{base}/doc");
    c.fetch(sub(&url, &doc, &[])).await.unwrap();
    assert!(c.fetch(sub(&url, &doc, &[])).await.unwrap().from_cache);
    // `Cache-Control: no-cache` автора — мимо чтения (`LOAD_BYPASS_CACHE`),
    // заголовков стека нет: на проводе значение автора.
    let r = c.fetch(sub(&url, &doc, &[("Cache-Control", "no-cache")])).await.unwrap();
    assert_eq!((text(&r), r.from_cache), ("hit 2", false));
    let head = last(&log, path);
    assert!(!head.contains("Pragma") && !head.to_ascii_lowercase().contains("if-none-match"), "{head}");
    // Свой условный запрос: ответ 304 уходит автору как есть.
    let r = c.fetch(sub(&url, &doc, &[("If-None-Match", "\"a\"")])).await.unwrap();
    assert_eq!((r.status, r.from_cache), (304, false));
    assert!(last(&log, path).contains("\r\nCache-Control: max-age=0\r\n"));
    assert_eq!(hits(&log, path), 3);
}

#[tokio::test]
async fn unsafe_methods_invalidate() {
    let (c, base, log) = setup().await;
    let path = "/u?h=cache-control:max-age%3D60";
    let url = format!("{base}{path}");
    c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
    assert!(c.fetch(nav(&url, CacheMode::Default)).await.unwrap().from_cache);
    let post = FetchRequest {
        method: "POST".into(),
        body: Some(b"x".to_vec()),
        ..FetchRequest::navigate(url.clone())
    };
    assert!(!c.fetch(post).await.unwrap().from_cache);
    assert!(!c.fetch(nav(&url, CacheMode::Default)).await.unwrap().from_cache);
    assert!(c.fetch(nav(&url, CacheMode::Default)).await.unwrap().from_cache);
    let delete = FetchRequest {
        method: "DELETE".into(),
        ..FetchRequest::navigate(url.clone())
    };
    assert!(!c.fetch(delete).await.unwrap().from_cache);
    assert!(!c.fetch(nav(&url, CacheMode::Default)).await.unwrap().from_cache);
    // HEAD читает запись GET, сам не пишет.
    let head = || FetchRequest {
        method: "HEAD".into(),
        ..FetchRequest::navigate(url.clone())
    };
    let r = c.fetch(head()).await.unwrap();
    assert!(r.from_cache && r.body.is_empty());
    assert_eq!(hits(&log, path), 5);
}

#[tokio::test]
async fn redirect_cached() {
    let (c, base, log) = setup().await;
    let to = "/to?h=cache-control:max-age%3D60";
    let from = format!("/from?s=301&h=location:{}", "/to%3Fh%3Dcache-control:max-age%253D60");
    let url = format!("{base}{from}");
    let r = c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
    assert_eq!((r.status, r.redirects.len(), r.from_cache), (200, 1, false));
    let r = c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
    assert_eq!((r.status, r.redirects.len(), r.from_cache, text(&r)), (200, 1, true, "hit 1"));
    assert_eq!((hits(&log, &from), hits(&log, to)), (1, 1));
}

#[tokio::test]
async fn disk_cache_in_session_dir() {
    let (addr, log) = server().await;
    let dir = tempfile::tempdir().unwrap();
    let path = "/d?h=cache-control:max-age%3D60";
    let url = format!("http://a.test:{}{path}", addr.port());
    let c = builder(addr).session_dir(dir.path()).build().unwrap();
    c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
    drop(c);
    assert!(dir.path().join("http_cache").is_dir());
    let c = builder(addr).session_dir(dir.path()).build().unwrap();
    let r = c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
    assert_eq!((text(&r), r.from_cache), ("hit 1", true));
    assert_eq!(hits(&log, path), 1);
    // Каталог занят другим клиентом — второй работает без диска.
    let held = builder(addr).session_dir(dir.path()).build().unwrap();
    let c = builder(addr).session_dir(dir.path()).build().unwrap();
    let other = format!("http://a.test:{}/d2?h=cache-control:max-age%3D60", addr.port());
    c.fetch(nav(&other, CacheMode::Default)).await.unwrap();
    assert!(c.fetch(nav(&other, CacheMode::Default)).await.unwrap().from_cache);
    assert!(!c.fetch(nav(&url, CacheMode::Default)).await.unwrap().from_cache);
    drop((c, held));
    let c = builder(addr).session_dir(dir.path()).build().unwrap();
    assert!(matches!(c.fetch(nav(&other, CacheMode::OnlyIfCached)).await, Err(NetError::CacheMiss(_))));
    // Без кэша — всегда сеть.
    let c = builder(addr).cache_size(0).build().unwrap();
    assert!(!c.fetch(nav(&url, CacheMode::Default)).await.unwrap().from_cache);
    assert!(matches!(c.fetch(nav(&url, CacheMode::OnlyIfCached)).await, Err(NetError::CacheMiss(_))));
}

/// `stale-while-revalidate`: устаревшее — сразу и с признаком, проверка — отдельным запросом, за ней новая версия.
/// Версии 1, 1, 2 и два запроса, как у Chrome 157.
#[tokio::test]
async fn stale_while_revalidate_serves_then_checks() {
    let (c, base, log) = setup().await;
    let path = "/swr?h=cache-control:max-age=0,%20stale-while-revalidate=60&h=etag:%22e1%22";
    let req = |stale| FetchRequest { stale, ..sub(&format!("{base}{path}"), &format!("{base}/"), &[]) };
    let first = c.fetch(req(StaleMode::Accept)).await.unwrap();
    assert_eq!((text(&first), first.stale, first.from_cache), ("hit 1", false, false));
    let second = c.fetch(req(StaleMode::Accept)).await.unwrap();
    assert_eq!((text(&second), second.stale, second.from_cache), ("hit 1", true, true));
    assert_eq!(hits(&log, path), 1);
    let check = c.fetch(req(StaleMode::Revalidate)).await.unwrap();
    assert_eq!((text(&check), check.stale), ("hit 2", false));
    assert!(last(&log, path).contains("\r\nIf-None-Match: \"e1\"\r\n"));
    let third = c.fetch_stream(req(StaleMode::Accept)).await.unwrap();
    assert!(third.stale && third.from_cache);
    assert_eq!(hits(&log, path), 2);
    // Без согласия вызывающего и у навигации проверка идёт до ответа.
    let r = c.fetch(req(StaleMode::Refuse)).await.unwrap();
    assert_eq!((text(&r), r.stale), ("hit 3", false));
    let page = || FetchRequest { stale: StaleMode::Accept, ..nav(&format!("{base}{path}"), CacheMode::Default) };
    c.fetch(page()).await.unwrap();
    assert!(!c.fetch(page()).await.unwrap().stale);
}

/// Одновременные проверки одного адреса: в сеть идёт одна, вторая ждёт её и берёт свежую запись.
#[tokio::test]
async fn concurrent_stale_checks_send_one_request() {
    let (c, base, log) = setup().await;
    let path = "/swr1?h=cache-control:max-age=3,%20stale-while-revalidate=60&h=etag:%22e1%22";
    let req = |stale| FetchRequest { stale, ..sub(&format!("{base}{path}"), &format!("{base}/"), &[]) };
    c.fetch(req(StaleMode::Accept)).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(3100)).await;
    assert!(c.fetch(req(StaleMode::Accept)).await.unwrap().stale);
    let (a, b) = tokio::join!(c.fetch(req(StaleMode::Revalidate)), c.fetch(req(StaleMode::Revalidate)));
    assert_eq!((text(&a.unwrap()), text(&b.unwrap())), ("hit 2", "hit 2"));
    assert_eq!(hits(&log, path), 2);
}

/// Фоновая проверка идёт с приоритетом `kVeryLow` (`u=4, i`) при любом назначении, прочие заголовки те же.
#[tokio::test]
async fn stale_check_has_very_low_priority() {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let c = Client::builder(profile()).ca_pem(tls.ca_pem.into_bytes()).allow_private(true).resolve(resolve("a.test", addr)).build().unwrap();
    let base = format!("https://a.test:{}", addr.port());
    for destination in [Destination::Empty, Destination::Script, Destination::Font] {
        let mut req = sub(&format!("{base}/echo"), &format!("{base}/"), &[]);
        let untra_net::RequestKind::Subresource(s) = &mut req.kind else { unreachable!() };
        s.destination = destination;
        let usual = echoed_headers(text(&c.fetch(req.clone()).await.unwrap()));
        let mut check = echoed_headers(text(&c.fetch(FetchRequest { stale: StaleMode::Revalidate, ..req }).await.unwrap()));
        let p = check.iter_mut().find(|(n, _)| n == "priority").unwrap();
        assert_eq!(p.1, "u=4, i", "{destination:?}");
        p.1 = usual.iter().find(|(n, _)| n == "priority").unwrap().1.clone();
        assert_eq!(check, usual, "{destination:?}");
    }
}

/// `ETag` и `Last-Modified` с байтами выше 0x7F уходят в проверке теми же байтами: сервер узнаёт свою метку, 304 отдаёт запись.
#[tokio::test]
async fn validators_keep_their_bytes() {
    let etag = b"\"\xfc\xe9-\xd0\xb9\"";
    let modified = b"Sun, 06 Nov 1994 08:49:37 GMT \xe9";
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let seen: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = l.accept().await {
            let mut head = Vec::new();
            let mut b = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                if tcp.read(&mut b).await.unwrap_or(0) == 0 {
                    break;
                }
                head.push(b[0]);
            }
            let known = head.windows(etag.len()).any(|w| w == etag);
            log.lock().unwrap().push(head);
            let mut answer = if known { b"HTTP/1.1 304 Not Modified\r\n".to_vec() } else { b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n".to_vec() };
            answer.extend_from_slice(b"Cache-Control: no-cache\r\nConnection: close\r\nETag: ");
            answer.extend_from_slice(etag);
            answer.extend_from_slice(b"\r\nLast-Modified: ");
            answer.extend_from_slice(modified);
            answer.extend_from_slice(if known { b"\r\n\r\n" } else { b"\r\n\r\nbody" });
            let _ = tcp.write_all(&answer).await;
        }
    });
    let c = builder(addr).build().unwrap();
    let url = format!("http://a.test:{}/e", addr.port());
    for cached in [false, true] {
        let r = c.fetch(nav(&url, CacheMode::Default)).await.unwrap();
        assert_eq!((r.from_cache, text(&r)), (cached, "body"));
    }
    let seen = seen.lock().unwrap();
    let line = |name: &str| -> Vec<u8> {
        let lines = seen[1].split(|b| *b == b'\n').map(<[u8]>::trim_ascii);
        lines.filter(|l| l.len() > name.len() && l[..name.len()].eq_ignore_ascii_case(name.as_bytes())).map(|l| l[name.len()..].to_vec()).next().unwrap_or_default()
    };
    assert_eq!(line("if-none-match: "), etag);
    assert_eq!(line("if-modified-since: "), modified);
}
