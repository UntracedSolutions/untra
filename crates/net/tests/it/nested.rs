//! Навигация вложенного кадра против своих серверов на 127.0.0.1: заголовки
//! навигации с `sec-fetch-site` по инициатору, `sec-fetch-dest: iframe`/`frame`,
//! без `sec-fetch-user`, с `referer`; cookies по «site for cookies» предков.

use crate::common;

use std::net::SocketAddr;

use common::*;
use untra_net::{
    Client, ClientBuilder, FetchRequest, FetchResponse, FrameDestination, Nested, ReferrerPolicy, ResolveOverride,
};

fn resolve(host: &str, addr: SocketAddr) -> ResolveOverride {
    format!("{host}:{}:{}", addr.port(), addr.ip()).parse().unwrap()
}

fn text(r: &FetchResponse) -> String {
    String::from_utf8(r.body.clone()).unwrap()
}

fn names(h: &[(String, String)]) -> Vec<&str> {
    h.iter().map(|(n, _)| n.as_str()).collect()
}

fn get<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    h.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

/// Навигация кадра из документа `doc` с предками `ancestors` (от родителя вверх).
fn frame(doc: &str, ancestors: &[&str]) -> Nested {
    let d = url::Url::parse(doc).unwrap();
    Nested {
        destination: FrameDestination::Iframe,
        initiator: d.origin().ascii_serialization(),
        referrer: Some(doc.to_string()),
        referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
        ancestors: ancestors.iter().map(|a| a.to_string()).collect(),
    }
}

async fn h2() -> (Client, u16) {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let mut b: ClientBuilder = Client::builder(profile()).ca_pem(tls.ca_pem.into_bytes()).allow_private(true);
    for h in ["a.test", "b.a.test", "b.test"] {
        b = b.resolve(resolve(h, addr));
    }
    (b.build().unwrap(), addr.port())
}

async fn echo(c: &Client, url: &str, n: Nested) -> Vec<(String, String)> {
    let r = c.fetch(FetchRequest::nested(url, n)).await.unwrap();
    assert_eq!(r.version, "HTTP/2.0");
    echoed_headers(&text(&r))
}

/// Заголовки навигации кадра — порядок навигации верхнего уровня без
/// `sec-fetch-user`, с `referer` после `sec-fetch-dest`; `sec-fetch-site` — по
/// инициатору, назначение — `iframe` или `frame`.
#[tokio::test]
async fn headers_follow_navigation() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let top = c.fetch(FetchRequest::navigate(format!("{a}/echo"))).await.unwrap();
    let top = echoed_headers(&text(&top));
    let doc = format!("{a}/doc?q#f");
    let h = echo(&c, &format!("{a}/echo"), frame(&doc, &[&a])).await;
    assert_eq!(get(&h, "sec-fetch-site"), Some("same-origin"));
    assert_eq!(get(&h, "sec-fetch-mode"), Some("navigate"));
    assert_eq!(get(&h, "sec-fetch-dest"), Some("iframe"));
    assert_eq!(get(&h, "sec-fetch-user"), None);
    assert_eq!(get(&h, "referer"), Some(format!("{a}/doc?q").as_str()));
    for same in ["upgrade-insecure-requests", "accept", "user-agent", "sec-ch-ua", "accept-encoding", "priority"] {
        assert_eq!(get(&h, same), get(&top, same), "{same}");
    }
    let expected: Vec<&str> = names(&top)
        .into_iter()
        .filter(|n| *n != "sec-fetch-user")
        .flat_map(|n| if n == "sec-fetch-dest" { vec![n, "referer"] } else { vec![n] })
        .collect();
    assert_eq!(names(&h), expected);

    // С активацией — `sec-fetch-user` на месте навигации верхнего уровня.
    let mut req = FetchRequest::nested(format!("{a}/echo"), frame(&doc, &[&a]));
    req.user_activation = true;
    let active = echoed_headers(&text(&c.fetch(req).await.unwrap()));
    assert_eq!(get(&active, "sec-fetch-user"), Some("?1"));
    let expected: Vec<&str> = names(&top)
        .into_iter()
        .flat_map(|n| if n == "sec-fetch-dest" { vec![n, "referer"] } else { vec![n] })
        .collect();
    assert_eq!(names(&active), expected);

    let mut f = frame(&doc, &[&a]);
    f.destination = FrameDestination::Frame;
    let h = echo(&c, &format!("https://b.a.test:{port}/echo"), f).await;
    assert_eq!(get(&h, "sec-fetch-dest"), Some("frame"));
    assert_eq!(get(&h, "sec-fetch-site"), Some("same-site"));
    assert_eq!(get(&h, "referer"), Some(format!("{a}/").as_str()));

    let mut f = frame(&doc, &[&a]);
    f.referrer_policy = ReferrerPolicy::NoReferrer;
    assert_eq!(get(&echo(&c, &format!("{a}/echo"), f).await, "referer"), None);
}

/// `sec-fetch-site` — по всей цепочке редиректов; `Referrer-Policy` ответа
/// действует дальше.
#[tokio::test]
async fn redirects_recompute_headers() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let enc = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
    let doc = format!("{a}/doc");
    let via = format!("{a}/status/302?to={}", enc(&format!("{b}/status/302?to={}", enc(&format!("{a}/echo")))));
    let h = echo(&c, &via, frame(&doc, &[&a])).await;
    assert_eq!(get(&h, "sec-fetch-site"), Some("cross-site"));
    assert_eq!(get(&h, "referer"), Some(format!("{a}/").as_str()));
    let rp = format!("{a}/status/302?rp=no-referrer&to=%2Fecho");
    assert_eq!(get(&echo(&c, &rp, frame(&doc, &[&a])).await, "referer"), None);
}

/// Cookies навигации кадра: тот же сайт, что «site for cookies» и инициатор, —
/// все; иначе (кадр другого сайта, межсайтовый предок) — только
/// `SameSite=None`, и `Set-Cookie` без `SameSite=None` не принимается.
#[tokio::test]
async fn cookies_by_site_for_cookies() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let target = untra_url::Url::parse(&format!("{a}/"));
    c.cookies().set_cookie("lax=1", &target);
    c.cookies().set_cookie("none=1; SameSite=None; Secure", &target);
    let cookie = |h: Vec<(String, String)>| get(&h, "cookie").map(str::to_string);
    let url = format!("{a}/echo");
    let own = format!("{a}/doc");
    let other = format!("{b}/doc");
    assert_eq!(cookie(echo(&c, &url, frame(&own, &[&a])).await).as_deref(), Some("lax=1; none=1"));
    // Кадр сайта a в документе сайта b.
    assert_eq!(cookie(echo(&c, &url, frame(&other, &[&b])).await).as_deref(), Some("none=1"));
    // Родитель того же сайта, но верхний уровень — другой.
    assert_eq!(cookie(echo(&c, &url, frame(&own, &[&a, &b])).await).as_deref(), Some("none=1"));
    // Межсайтовый промежуточный предок.
    assert_eq!(cookie(echo(&c, &url, frame(&own, &[&a, &b, &a])).await).as_deref(), Some("none=1"));

    let enc = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
    for set in ["x=1", "y=1; SameSite=None; Secure"] {
        let to = format!("{a}/cookie?set={}&to=%2Fecho", enc(set));
        c.fetch(FetchRequest::nested(to, frame(&other, &[&b]))).await.unwrap();
    }
    assert_eq!(c.cookies().get_cookie_header(&target), "lax=1; none=1; y=1");
}

/// Небезопасный URL: без client hints и `sec-fetch-*`, `accept-encoding` без
/// `br`/`zstd`; `upgrade-insecure-requests` и `referer` — есть.
#[tokio::test]
async fn insecure_url() {
    let addr = http_server().await;
    let c = Client::builder(profile()).allow_private(true).resolve(resolve("plain.test", addr)).build().unwrap();
    let doc = format!("http://plain.test:{}/doc", addr.port());
    let r = c
        .fetch(FetchRequest::nested(format!("http://plain.test:{}/echo", addr.port()), frame(&doc, &[&doc])))
        .await
        .unwrap();
    let h = echoed_headers(&text(&r));
    assert!(names(&h).iter().all(|n| !n.starts_with("sec-")), "{h:?}");
    assert_eq!(get(&h, "accept-encoding"), Some("gzip, deflate"));
    assert_eq!(get(&h, "upgrade-insecure-requests"), Some("1"));
    assert_eq!(get(&h, "referer"), Some(doc.as_str()));
}

/// `sec-fetch-storage-access` (`SetSecFetchStorageAccessHeader`,
/// `services/network/sec_header_helpers.cc:201-222`): межсайтовый кадр (учётные
/// данные `include`) получает `active`, сразу за `sec-fetch-dest`
/// (`SetFetchMetadataHeaders`, `:297-298`); кадр первой стороны — нет.
#[tokio::test]
async fn storage_access_cross_site_frame() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let doc = format!("{a}/doc");
    let cross = echo(&c, &format!("https://b.test:{port}/echo"), frame(&doc, &[&a])).await;
    assert_eq!(get(&cross, "sec-fetch-site"), Some("cross-site"));
    assert_eq!(get(&cross, "sec-fetch-storage-access"), Some("active"));
    let n = names(&cross);
    let at = |x: &str| n.iter().position(|y| *y == x).unwrap();
    assert_eq!(at("sec-fetch-dest") + 1, at("sec-fetch-storage-access"));
    assert_eq!(at("sec-fetch-storage-access") + 1, at("referer"));
    let same = echo(&c, &format!("https://b.a.test:{port}/echo"), frame(&doc, &[&a])).await;
    assert_eq!(get(&same, "sec-fetch-storage-access"), None);
}
