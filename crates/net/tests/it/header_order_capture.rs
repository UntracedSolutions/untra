//! Порядок заголовков против съёмки Chrome 157 (21.12, свой сервер на 127.0.0.1,
//! headless linux-x64): перезагрузки, отправка формы, `fetch` с телом по режимам
//! кэша, cacheDisabled. Сверяются имена по порядку и значения `cache-control`,
//! `pragma`, `priority` (постоянные; остальные значения — из профиля).
//! Повторная отправка формы перезагрузкой браузера здесь не покрыта: долг в SPEC.

use std::sync::{Arc, Mutex};

use http_body_util::Full;
use hyper::{Request, Response, body::{Bytes, Incoming}, service::service_fn};
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    server::conn::auto,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

use crate::common;

use common::*;
use untra_net::{
    CacheMode, Client, Credentials, Destination, FetchRequest, ReferrerPolicy, RequestMode,
    RequestSource, ResolveOverride, RedirectMode, Subresource,
};

const HINTS: [&str; 3] = ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"];
const NO_CACHE: [&str; 2] = ["pragma: no-cache", "cache-control: no-cache"];
const MAX_AGE: [&str; 1] = ["cache-control: max-age=0"];

fn resolve(host: &str, addr: std::net::SocketAddr) -> ResolveOverride {
    format!("{host}:{}:{}", addr.port(), addr.ip()).parse().unwrap()
}

/// Навигация верхнего уровня: `post` — форма, иначе перезагрузка из адресной строки.
fn navigation(url: String, origin: &str, post: bool, cache: CacheMode) -> FetchRequest {
    let mut req = FetchRequest::navigate(url);
    if post {
        req.method = "POST".into();
        req.body = Some(b"q=1".to_vec());
        req.navigation_initiator = Some(origin.into());
        req.navigation_referrer = Some(format!("{origin}/page"));
        req.navigation_content_type = Some("application/x-www-form-urlencoded".into());
    }
    req.cache = cache;
    req.user_activation = true;
    req
}

/// Имена по порядку; у `cache-control`, `pragma`, `priority` — со значением.
fn seen(h: &[(String, String)]) -> Vec<String> {
    h.iter()
        .map(|(n, v)| match n.as_str() {
            "cache-control" | "pragma" | "priority" => format!("{n}: {v}"),
            _ => n.clone(),
        })
        .collect()
}

fn navigation_names(post: bool, cache: &[&'static str]) -> Vec<&'static str> {
    let mut n = Vec::new();
    if post {
        n.push("content-length");
    }
    n.extend_from_slice(cache);
    n.extend(HINTS);
    n.push("upgrade-insecure-requests");
    if post {
        n.extend(["content-type", "user-agent", "origin"]);
    } else {
        n.push("user-agent");
    }
    n.extend(["accept", "sec-fetch-site", "sec-fetch-mode", "sec-fetch-user", "sec-fetch-dest"]);
    if post {
        n.push("referer");
    }
    n.extend(["accept-encoding", "accept-language", "priority: u=0, i"]);
    n
}

fn sub(origin: &str, destination: Destination, mode: RequestMode, source: RequestSource) -> Subresource {
    Subresource {
        destination,
        mode,
        credentials: Credentials::SameOrigin,
        initiator: origin.into(),
        referrer: Some(format!("{origin}/page")),
        referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
        async_or_defer: false,
        synchronous: false,
        headers: Vec::new(),
        redirect: RedirectMode::Follow,
        source,
        use_cors_preflight: false,
    }
}

/// `fetch()`/XHR/beacon своего происхождения.
fn fetch(origin: &str, method: &str, body: Option<&str>, cache: CacheMode, source: RequestSource) -> FetchRequest {
    let mut s = sub(origin, Destination::Empty, RequestMode::Cors, source);
    if body.is_some() {
        // Имя ставит Blink: страница писала только тело (съёмка `ncx/fhc`, `post-body`).
        s.headers.push(("Content-Type".into(), "text/plain;charset=UTF-8".into()));
    }
    let mut req = FetchRequest::subresource(format!("{origin}/echo"), s);
    req.method = method.into();
    req.body = body.map(|b| b.as_bytes().to_vec());
    req.cache = cache;
    req
}

/// Случаи: подпись, запрос, заголовки по съёмке HTTP/2.
fn cases(o: &str) -> Vec<(&'static str, FetchRequest, Vec<&'static str>)> {
    use CacheMode::{Default, NoCache, NoStore, Reload};
    use RequestSource::{Beacon, Fetch, Xhr};
    let page = |c| navigation(format!("{o}/echo"), o, false, c);
    let form = |c| navigation(format!("{o}/echo"), o, true, c);
    // `fetch()` с телом: длина, стек кэша, `extra` автора, карта Blink, остальное.
    let posted = |cache: &[&'static str], extra: &[&'static str], body: bool, priority: &'static str| {
        let mut n = vec!["content-length"];
        n.extend_from_slice(cache);
        n.extend_from_slice(extra);
        n.extend(["sec-ch-ua-platform", "user-agent", "sec-ch-ua"]);
        if body {
            n.push("content-type");
        }
        n.extend(["sec-ch-ua-mobile", "accept", "origin", "sec-fetch-site", "sec-fetch-mode", "sec-fetch-dest"]);
        n.extend(["referer", "accept-encoding", "accept-language", priority]);
        n
    };
    // GET: `fetch()` или `<script src>`.
    let got = |mode: CacheMode, cache: &[&'static str], dest: Destination| {
        let mut n = cache.to_vec();
        n.extend(["sec-ch-ua-platform", "user-agent", "sec-ch-ua", "sec-ch-ua-mobile", "accept"]);
        n.extend(["sec-fetch-site", "sec-fetch-mode", "sec-fetch-dest", "referer"]);
        n.extend(["accept-encoding", "accept-language"]);
        let script = dest == Destination::Script;
        n.push(if script { "priority: u=1" } else { "priority: u=1, i" });
        let fetch_mode = if script { RequestMode::NoCors } else { RequestMode::Cors };
        let mut req = FetchRequest::subresource(format!("{o}/echo"), sub(o, dest, fetch_mode, Fetch));
        req.cache = mode;
        (req, n)
    };
    let body = Some("x");
    let custom = |cache| {
        let mut req = fetch(o, "POST", body, cache, Fetch);
        if let untra_net::RequestKind::Subresource(s) = &mut req.kind {
            s.headers.push(("x-custom".into(), "1".into()));
        }
        req
    };
    let usual = "priority: u=1, i";
    let mut out = vec![
        ("nav", page(Default), navigation_names(false, &[])),
        ("reload", page(NoCache), navigation_names(false, &MAX_AGE)),
        ("hard-reload", page(Reload), navigation_names(false, &NO_CACHE)),
        ("cacheDisabled nav", page(NoStore), navigation_names(false, &NO_CACHE)),
        ("form-post", form(NoCache), navigation_names(true, &MAX_AGE)),
        ("form-post hard", form(Reload), navigation_names(true, &NO_CACHE)),
        ("cacheDisabled form-post", form(NoStore), navigation_names(true, &NO_CACHE)),
        ("fetch-post", fetch(o, "POST", body, Default, Fetch), posted(&[], &[], true, usual)),
        ("fetch-post empty", fetch(o, "POST", None, Default, Fetch), posted(&[], &[], false, usual)),
        ("fetch-post custom", custom(Default), posted(&[], &["x-custom"], true, usual)),
        ("cacheDisabled fetch-post custom", custom(NoStore), posted(&NO_CACHE, &["x-custom"], true, usual)),
        ("cacheDisabled fetch-post empty", fetch(o, "POST", None, NoStore, Fetch), posted(&NO_CACHE, &[], false, usual)),
        ("fetch-no-store", fetch(o, "POST", body, NoStore, Fetch), posted(&NO_CACHE, &[], true, usual)),
        ("fetch-reload", fetch(o, "POST", body, Reload, Fetch), posted(&NO_CACHE, &[], true, usual)),
        ("fetch-no-cache", fetch(o, "POST", body, NoCache, Fetch), posted(&MAX_AGE, &[], true, usual)),
        ("xhr-post", fetch(o, "POST", body, Default, Xhr), posted(&[], &[], true, usual)),
        ("beacon", fetch(o, "POST", body, Default, Beacon), posted(&[], &[], true, "priority: u=4, i")),
        ("cacheDisabled beacon", fetch(o, "POST", body, NoStore, Beacon), posted(&NO_CACHE, &[], true, "priority: u=4, i")),
    ];
    let none: &[&str] = &[];
    for (label, mode, cache, dest) in [
        ("fetch-get", Default, none, Destination::Empty),
        ("cacheDisabled fetch-get", NoStore, &NO_CACHE[..], Destination::Empty),
        ("s.js", Default, none, Destination::Script),
        ("s.js hard-reload", Reload, &NO_CACHE[..], Destination::Script),
        ("cacheDisabled s.js", NoStore, &NO_CACHE[..], Destination::Script),
    ] {
        let (req, want) = got(mode, cache, dest);
        out.push((label, req, want));
    }
    out
}

#[tokio::test]
async fn chrome157_order_h2() {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let c = Client::builder(profile())
        .ca_pem(tls.ca_pem.into_bytes())
        .allow_private(true)
        .resolve(resolve("a.test", addr))
        .resolve(resolve("b.test", addr))
        .build()
        .unwrap();
    let o = format!("https://a.test:{}", addr.port());
    let mut bad = Vec::new();
    for (label, req, want) in cases(&o) {
        let r = c.fetch(req).await.unwrap();
        assert_eq!(r.version, "HTTP/2.0");
        let h = echoed_headers(&String::from_utf8_lossy(&r.body));
        let got = seen(&h);
        if got != want {
            bad.push(format!("{label}\n  got  {got:?}\n  want {want:?}"));
        }
    }

    // Предварительный запрос `fetch(cross, {method: 'PUT', cache: 'no-store'})`.
    let s = sub(&o, Destination::Empty, RequestMode::Cors, RequestSource::Fetch);
    let q = "id=order&acam=PUT&pacao=*&acao=*";
    let mut req = FetchRequest::subresource(format!("https://b.test:{}/echo?{q}", addr.port()), s);
    req.method = "PUT".into();
    req.cache = CacheMode::NoStore;
    c.fetch(req).await.unwrap();
    let h = echoed_headers(&preflights("order")[0]);
    let got = seen(&h);
    let want = [
        "pragma: no-cache", "cache-control: no-cache", "accept", "access-control-request-method", "origin",
        "user-agent", "sec-fetch-mode", "sec-fetch-site", "sec-fetch-dest", "referer", "accept-encoding",
        "accept-language", "priority: u=1, i",
    ];
    if got != want {
        bad.push(format!("preflight\n  got  {got:?}\n  want {want:?}"));
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// HTTP/1.1: `Host` и `Connection` впереди, стек кэша — за длиной тела,
/// написание имён — как в съёмке.
#[tokio::test]
async fn chrome157_order_h1() {
    let addr = raw_server().await;
    let c = Client::builder(profile())
        .allow_private(true)
        .resolve(resolve("localhost", addr))
        .build()
        .unwrap();
    let o = format!("http://localhost:{}", addr.port());
    let mut bad = Vec::new();
    for (label, req, _) in cases(&o) {
        let want = match label {
            "reload" => "Host Connection Cache-Control sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
            "hard-reload" => "Host Connection Pragma Cache-Control sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
            "form-post" => "Host Connection Content-Length Cache-Control sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests Content-Type User-Agent Origin Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Referer Accept-Encoding Accept-Language",
            "fetch-no-store" => "Host Connection Content-Length Pragma Cache-Control sec-ch-ua-platform User-Agent sec-ch-ua Content-Type sec-ch-ua-mobile Accept Origin Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language",
            _ => continue,
        };
        let r = c.fetch(req).await.unwrap();
        let head = String::from_utf8_lossy(&r.body).to_string();
        let got: Vec<&str> = head.lines().filter_map(|l| l.split_once(':')).map(|(n, _)| n).collect();
        if got.join(" ") != want {
            bad.push(format!("{label}\n  got  {}\n  want {want}", got.join(" ")));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Перезагрузка с cookie и записью кэша: условные заголовки — за `Cookie`.
#[tokio::test]
async fn chrome157_order_h1_reload_with_cookie_and_validators() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let heads = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = heads.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            let mut head = Vec::new();
            let mut b = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && tcp.read(&mut b).await.is_ok_and(|n| n > 0) {
                head.push(b[0]);
            }
            seen.lock().unwrap().push(String::from_utf8_lossy(&head).into_owned());
            let r = "HTTP/1.1 200 OK\r\nETag: \"p1\"\r\nLast-Modified: Mon, 05 Jan 2026 10:00:00 GMT\r\n\
                     Set-Cookie: a=1\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
            let _ = tcp.write_all(r.as_bytes()).await;
        }
    });
    let c = Client::builder(profile())
        .allow_private(true)
        .cache_size(1 << 20)
        .resolve(resolve("localhost", ([127, 0, 0, 1], port).into()))
        .build()
        .unwrap();
    let url = format!("http://localhost:{port}/page");
    for cache in [CacheMode::Default, CacheMode::NoCache] {
        c.fetch(navigation(url.clone(), "", false, cache)).await.unwrap();
    }
    let head = heads.lock().unwrap()[1].clone();
    let got: Vec<&str> = head.lines().filter_map(|l| l.split_once(':')).map(|(n, _)| n).collect();
    let want = "Host Connection Cache-Control sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests \
                User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding \
                Accept-Language Cookie If-None-Match If-Modified-Since";
    assert_eq!(got.join(" "), want, "{head}");
}

/// HTTP/2 с cookie: обычная навигация, `<script src>` и перезагрузка с записью
/// кэша — `cookie`, затем условные заголовки, затем `priority`.
#[tokio::test]
async fn chrome157_order_h2_with_cookie_and_validators() {
    let tls = tls();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let acceptor = tls.acceptor;
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = l.accept().await else { return };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(tcp) = acceptor.accept(tcp).await else { return };
                let echo = service_fn(|req: Request<Incoming>| async move {
                    let mut out = format!("version: {:?}\n", req.version());
                    for (n, v) in req.headers() {
                        out.push_str(&format!("h: {n}: {}\n", v.to_str().unwrap_or("?")));
                    }
                    Response::builder()
                        .header("etag", "\"p1\"")
                        .header("last-modified", "Mon, 05 Jan 2026 10:00:00 GMT")
                        .header("set-cookie", "a=1")
                        .body(Full::new(Bytes::from(out)))
                });
                let _ = auto::Builder::new(TokioExecutor::new()).serve_connection(TokioIo::new(tcp), echo).await;
            });
        }
    });
    let c = Client::builder(profile())
        .ca_pem(tls.ca_pem.into_bytes())
        .allow_private(true)
        .cache_size(1 << 20)
        .resolve(resolve("a.test", ([127, 0, 0, 1], port).into()))
        .build()
        .unwrap();
    let o = format!("https://a.test:{port}");
    let page = |path: &str, cache| navigation(format!("{o}{path}"), &o, false, cache);
    // Первый заход ставит cookie и запись кэша.
    c.fetch(page("/page", CacheMode::Default)).await.unwrap();

    let mut nav = navigation_names(false, &[]);
    let mut reload = navigation_names(false, &MAX_AGE);
    let at = nav.len() - 1;
    nav.insert(at, "cookie");
    let at = reload.len() - 1;
    reload.splice(at..at, ["cookie", "if-none-match", "if-modified-since"]);
    let script = [
        "sec-ch-ua-platform", "user-agent", "sec-ch-ua", "sec-ch-ua-mobile", "accept", "sec-fetch-site",
        "sec-fetch-mode", "sec-fetch-dest", "referer", "accept-encoding", "accept-language", "cookie",
        "priority: u=1",
    ];
    let mut s = sub(&o, Destination::Script, RequestMode::NoCors, RequestSource::Fetch);
    s.credentials = Credentials::Include;
    for (label, req, want) in [
        ("nav", page("/page?2", CacheMode::Default), nav),
        ("s.js", FetchRequest::subresource(format!("{o}/s.js"), s), script.to_vec()),
        ("reload", page("/page", CacheMode::NoCache), reload),
    ] {
        let r = c.fetch(req).await.unwrap();
        assert_eq!(r.version, "HTTP/2.0");
        let h = echoed_headers(&String::from_utf8_lossy(&r.body));
        assert_eq!(seen(&h), want, "{label}");
    }
}
