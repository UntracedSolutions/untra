//! Запросы подресурсов (ADR 030) против своих серверов на 127.0.0.1: правила
//! Fetch для заголовков, редиректы, cookies, запрет адресов, сроки и пределы.
//! Сверка значений и порядка с Chrome — дело ворот `./x net`.

use crate::common;

use std::{net::SocketAddr, time::Duration};

use common::*;
use untra_net::cookies::{CookiePartitionKey, PartitionNonce};
use untra_net::{
    Client, ClientBuilder, Credentials, Destination, FetchRequest, FetchResponse, NetError,
    RedirectMode, ReferrerPolicy, RequestMode, RequestSource, ResolveOverride, ResponseTainting, Subresource,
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

/// Подресурс документа `doc`.
fn sub(doc: &str, destination: Destination, mode: RequestMode, credentials: Credentials) -> Subresource {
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

fn script(doc: &str) -> Subresource {
    sub(doc, Destination::Script, RequestMode::NoCors, Credentials::Include)
}

/// HTTPS-сервер (HTTP/2) и клиент, у которого `a.test`, `b.a.test`, `b.test`
/// ведут на него.
async fn h2() -> (Client, u16) {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let mut b: ClientBuilder = Client::builder(profile()).ca_pem(tls.ca_pem.into_bytes()).allow_private(true);
    for h in ["a.test", "b.a.test", "b.test"] {
        b = b.resolve(resolve(h, addr));
    }
    (b.build().unwrap(), addr.port())
}

async fn echo(c: &Client, url: &str, s: Subresource) -> Vec<(String, String)> {
    let r = c.fetch(FetchRequest::subresource(url, s)).await.unwrap();
    assert_eq!(r.version, "HTTP/2.0");
    echoed_headers(&text(&r))
}

/// Заголовки подресурса: значения устройства — из профиля, назначение и режим —
/// из запроса, навигационных (`upgrade-insecure-requests`, `sec-fetch-user`) нет;
/// `cookie` перед `priority`, `priority` — последний и только у не умолчательного
/// приоритета (у `async`/`defer` скрипта его нет), картинка — инкрементальная.
#[tokio::test]
async fn headers_follow_request() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc?q#frag");
    let p = profile();
    c.cookies()
        .set_cookie("k=1", &untra_url::Url::parse(&format!("https://a.test:{port}/")));
    let h = echo(&c, &format!("https://a.test:{port}/echo"), script(&doc)).await;
    assert_eq!(get(&h, "user-agent"), Some(p.net.user_agent.as_str()));
    assert_eq!(get(&h, "accept-language"), Some(p.net.accept_language.as_str()));
    assert_eq!(get(&h, "sec-ch-ua-platform"), Some("\"Linux\""));
    assert_eq!(get(&h, "sec-fetch-site"), Some("same-origin"));
    assert_eq!(get(&h, "sec-fetch-mode"), Some("no-cors"));
    assert_eq!(get(&h, "sec-fetch-dest"), Some("script"));
    assert_eq!(get(&h, "referer"), Some(format!("https://a.test:{port}/doc?q").as_str()));
    assert_eq!(get(&h, "accept-encoding"), Some("gzip, deflate, br, zstd"));
    assert_eq!(get(&h, "origin"), None, "no-cors GET без origin");
    for absent in ["upgrade-insecure-requests", "sec-fetch-user"] {
        assert_eq!(get(&h, absent), None, "{absent}");
    }
    let n = names(&h);
    let at = |x: &str| n.iter().position(|y| *y == x).unwrap();
    assert_eq!(n.last(), Some(&"priority"));
    assert_eq!(at("cookie") + 1, at("priority"));
    assert_eq!((at("sec-fetch-site") + 1, at("sec-fetch-mode") + 1), (at("sec-fetch-mode"), at("sec-fetch-dest")));

    let mut s = script(&doc);
    s.async_or_defer = true;
    let a = echo(&c, &format!("https://a.test:{port}/echo"), s).await;
    assert_eq!(get(&a, "priority"), None, "приоритет по умолчанию не посылается");
    let img = sub(&doc, Destination::Image, RequestMode::NoCors, Credentials::Include);
    let i = echo(&c, &format!("https://a.test:{port}/echo"), img).await;
    assert!(get(&i, "priority").unwrap().ends_with(", i"));
    assert_eq!(get(&i, "sec-fetch-dest"), Some("image"));
    assert_ne!(get(&i, "accept"), get(&h, "accept"), "accept по назначению");
}

/// `cors`: к своему происхождению — без `origin`, к другому — `origin` сразу
/// после `accept`; `sec-fetch-site` по схемному сайту; реферер — происхождение.
#[tokio::test]
async fn cors_origin_and_fetch_site() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let f = |m| sub(&doc, Destination::Empty, m, Credentials::SameOrigin);
    let same = echo(&c, &format!("https://a.test:{port}/echo"), f(RequestMode::Cors)).await;
    assert_eq!((get(&same, "origin"), get(&same, "sec-fetch-dest")), (None, Some("empty")));
    let site = echo(&c, &format!("https://b.a.test:{port}/echo?acao=*"), f(RequestMode::Cors)).await;
    assert_eq!(get(&site, "sec-fetch-site"), Some("same-site"));
    assert_eq!(get(&site, "origin"), Some(format!("https://a.test:{port}").as_str()));
    assert_eq!(get(&site, "referer"), Some(format!("https://a.test:{port}/").as_str()));
    let n = names(&site);
    let at = |x: &str| n.iter().position(|y| *y == x).unwrap();
    assert_eq!(at("accept") + 1, at("origin"));
    let cross = echo(&c, &format!("https://b.test:{port}/echo?acao=*"), f(RequestMode::Cors)).await;
    assert_eq!(get(&cross, "sec-fetch-site"), Some("cross-site"));
    let e = c
        .fetch(FetchRequest::subresource(format!("https://b.test:{port}/echo"), f(RequestMode::SameOrigin)))
        .await
        .unwrap_err();
    assert!(matches!(e, NetError::Blocked(_)), "{e:?}");
}

/// Редиректы: `sec-fetch-site` — по всей цепочке, реферер урезается и не
/// восстанавливается, `Referrer-Policy` ответа действует дальше, `origin`
/// после ухода через другое происхождение — `null`, POST → GET снимает `origin`.
#[tokio::test]
async fn redirects_recompute_headers() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let enc = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
    let doc = format!("{a}/doc");
    let back = format!("{b}/status/302?acao=*&to={}", enc(&format!("{a}/echo?acao=*")));
    let h = echo(&c, &format!("{a}/status/302?to={}", enc(&back)), script(&doc)).await;
    assert_eq!(get(&h, "sec-fetch-site"), Some("cross-site"));
    assert_eq!(get(&h, "referer"), Some(format!("{a}/").as_str()));

    let cors = sub(&doc, Destination::Empty, RequestMode::Cors, Credentials::SameOrigin);
    let h = echo(&c, &back, cors).await;
    assert_eq!(get(&h, "origin"), Some("null"), "испорченное происхождение");

    let rp = format!("{a}/status/302?rp=no-referrer&to=%2Fecho");
    assert_eq!(get(&echo(&c, &rp, script(&doc)).await, "referer"), None);

    let post = |to: &str| FetchRequest {
        method: "POST".into(),
        body: Some(b"x".to_vec()),
        ..FetchRequest::subresource(to, script(&doc))
    };
    let r = c.fetch(post(&format!("{b}/echo"))).await.unwrap();
    assert_eq!(get(&echoed_headers(&text(&r)), "origin"), Some(a.as_str()));
    let r = c.fetch(post(&format!("{b}/status/303?to=%2Fecho"))).await.unwrap();
    let t = text(&r);
    assert!(t.contains("method: GET\n"), "{t}");
    assert_eq!(get(&echoed_headers(&t), "origin"), None);
}

/// Политика запроса `origin` урезает реферер на первом шаге; `Referrer-Policy:
/// unsafe-url` перенаправления полный URL не возвращает — политика применяется
/// к уже урезанному (`URLRequest::Redirect` → `ComputeReferrerForPolicy`,
/// net/url_request/url_request.cc:756, url_request_job.cc:315).
#[tokio::test]
async fn redirect_policy_applies_to_trimmed_referrer() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let doc = format!("{a}/doc?q=1");
    for rp in ["unsafe-url", "no-referrer-when-downgrade", "origin-when-cross-origin"] {
        let sub = Subresource { referrer_policy: ReferrerPolicy::Origin, ..script(&doc) };
        let h = echo(&c, &format!("{a}/status/302?rp={rp}&to=%2Fecho"), sub).await;
        assert_eq!(get(&h, "referer"), Some(format!("{a}/").as_str()), "{rp}");
    }
}

/// Cookies подресурса (ADR 029 + контекст SameSite): межсайтовому — только
/// `SameSite=None`; `omit` и `same-origin` к другому происхождению — без
/// cookies; `Set-Cookie` межсайтового ответа без `SameSite=None` — отказ.
#[tokio::test]
async fn cookies_by_credentials_and_site() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let target = untra_url::Url::parse(&format!("{a}/"));
    c.cookies().set_cookie("lax=1", &target);
    c.cookies().set_cookie("none=1; SameSite=None; Secure", &target);
    let cookie = |h: Vec<(String, String)>| get(&h, "cookie").map(str::to_string);
    let own = format!("{a}/doc");
    let other = format!("https://b.test:{port}/doc");
    let url = format!("{a}/echo");
    assert_eq!(cookie(echo(&c, &url, script(&own)).await).as_deref(), Some("lax=1; none=1"));
    assert_eq!(cookie(echo(&c, &url, script(&other)).await).as_deref(), Some("none=1"));
    let omit = sub(&own, Destination::Empty, RequestMode::Cors, Credentials::Omit);
    assert_eq!(cookie(echo(&c, &url, omit).await), None);
    let so = sub(&other, Destination::Empty, RequestMode::Cors, Credentials::SameOrigin);
    assert_eq!(cookie(echo(&c, &format!("{url}?acao=*"), so).await), None);

    let enc = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
    for set in ["x=1", "y=1; SameSite=None; Secure"] {
        c.fetch(FetchRequest::subresource(format!("{a}/cookie?set={}&to=%2Fecho", enc(set)), script(&other)))
            .await
            .unwrap();
    }
    assert_eq!(c.cookies().get_cookie_header(&target), "lax=1; none=1; y=1");
}

/// Заголовок `cookie` подресурса `url` документа `doc` при верхнем уровне `top`.
async fn cookie_under(c: &Client, url: &str, doc: &str, top: Option<&str>) -> Option<String> {
    let mut r = FetchRequest::subresource(url, script(doc));
    r.top_frame = top.map(str::to_string);
    let h = echoed_headers(&text(&c.fetch(r).await.unwrap()));
    get(&h, "cookie").map(str::to_string)
}

/// CHIPS: `Partitioned` cookie (только `Secure`) — в разделе сайта верхнего
/// уровня (`top_frame`) с битом межсайтового предка и отправляется только в
/// нём; навигация верхнего уровня — раздел своего сайта, без предка.
#[tokio::test]
async fn partitioned_cookies() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let set = |url: &str, doc: &str, line: &str| {
        let mut r = FetchRequest::subresource(format!("{url}/cookie?set={}&to=%2Fecho", enc(line)), script(doc));
        r.top_frame = Some(a.clone());
        r
    };
    // Третья сторона b под a: ключ (https://a.test, межсайтовый предок).
    c.fetch(set(&b, &format!("{a}/doc"), "p=1; Partitioned; Secure; SameSite=None")).await.unwrap();
    // Первая сторона a под a: ключ (https://a.test, без предка); без Secure — отказ.
    c.fetch(set(&a, &format!("{a}/doc"), "f=1; Partitioned; Secure")).await.unwrap();
    c.fetch(set(&a, &format!("{a}/doc"), "q=1; Partitioned")).await.unwrap();
    let mut keys: Vec<_> = c
        .cookies()
        .get_all_cookie_details()
        .into_iter()
        .map(|d| (d.info.name, d.partition_key))
        .collect();
    keys.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(
        keys,
        [
            ("f".to_string(), Some(CookiePartitionKey::new("https://a.test", false))),
            ("p".to_string(), Some(CookiePartitionKey::new("https://a.test", true))),
        ]
    );
    let doc_a = format!("{a}/doc");
    let doc_b = format!("{b}/doc");
    assert_eq!(cookie_under(&c, &format!("{b}/echo"), &doc_a, Some(&a)).await.as_deref(), Some("p=1"));
    // Сайт верхнего уровня тот же (b.a.test — сайт a.test).
    let sub_a = format!("https://b.a.test:{port}");
    assert_eq!(cookie_under(&c, &format!("{b}/echo"), &doc_a, Some(&sub_a)).await.as_deref(), Some("p=1"));
    // Другой раздел и неизвестный верхний уровень — без разделённых cookies.
    assert_eq!(cookie_under(&c, &format!("{b}/echo"), &doc_b, Some(&b)).await, None);
    assert_eq!(cookie_under(&c, &format!("{b}/echo"), &doc_a, None).await, None);
    assert_eq!(cookie_under(&c, &format!("{a}/echo"), &doc_a, Some(&a)).await.as_deref(), Some("f=1"));
    // Подресурс a из кадра b под a — межсайтовый предок: раздел без f.
    assert_eq!(cookie_under(&c, &format!("{a}/echo"), &doc_b, Some(&a)).await, None);
    for (url, cookie) in [(format!("{a}/echo"), Some("f=1")), (format!("{b}/echo"), None)] {
        let h = echoed_headers(&text(&c.fetch(FetchRequest::navigate(url)).await.unwrap()));
        assert_eq!(get(&h, "cookie"), cookie);
    }
}

/// CHIPS под непрозрачным верхним уровнем (`top_frame` — `null`): раздел
/// своего непрозрачного сайта — виден на редиректе того же `fetch`, не виден
/// другим (без `opaque_top_level` тождество — своё у каждого `fetch`) и не пишется в файл.
#[tokio::test]
async fn partitioned_cookies_under_opaque_top_level() {
    let (c, port) = h2().await;
    let b = format!("https://b.test:{port}");
    let doc = format!("{b}/doc");
    let mut r = FetchRequest::subresource(format!("{b}/cookie?set={}&to=%2Fecho", enc("o=1; Partitioned; Secure; SameSite=None")), script(&doc));
    r.top_frame = Some("null".to_string());
    let h = echoed_headers(&text(&c.fetch(r).await.unwrap()));
    assert_eq!(get(&h, "cookie"), Some("o=1"));
    let details = c.cookies().get_all_cookie_details();
    let key = details[0].partition_key.as_ref().unwrap();
    assert!(key.is_opaque() && !key.is_serializable());
    assert_eq!(cookie_under(&c, &format!("{b}/echo"), &doc, Some("null")).await, None);
}

/// Тождество непрозрачного верхнего уровня из запроса (`opaque_top_level`,
/// как в `NetworkIsolationKey` документа): раздел общий для всех запросов
/// документа и чужой для другого непрозрачного документа.
#[tokio::test]
async fn partitioned_cookies_share_opaque_top_level_identity() {
    let (c, port) = h2().await;
    let b = format!("https://b.test:{port}");
    let doc = format!("{b}/doc");
    let (mine, other) = (PartitionNonce::new(), PartitionNonce::new());
    let under = |url: String, id: PartitionNonce| {
        let mut r = FetchRequest::subresource(url, script(&doc));
        r.top_frame = Some("null".to_string());
        r.opaque_top_level = Some(id);
        r
    };
    c.fetch(under(format!("{b}/cookie?set={}&to=%2Fecho", enc("o=1; Partitioned; Secure; SameSite=None")), mine))
        .await
        .unwrap();
    for (id, expected) in [(mine, Some("o=1")), (other, None)] {
        let h = echoed_headers(&text(&c.fetch(under(format!("{b}/echo"), id)).await.unwrap()));
        assert_eq!(get(&h, "cookie"), expected);
    }
    assert_eq!(cookie_under(&c, &format!("{b}/echo"), &doc, Some("null")).await, None);
}

/// Небезопасный URL (http, не localhost): без client hints и `sec-fetch-*`,
/// `accept-encoding` без `br`/`zstd`; HTTP/1.1 — написание Chrome.
#[tokio::test]
async fn insecure_url_and_http1() {
    let addr = http_server().await;
    let c = Client::builder(profile())
        .allow_private(true)
        .resolve(resolve("plain.test", addr))
        .build()
        .unwrap();
    let doc = format!("http://plain.test:{}/doc", addr.port());
    let r = c
        .fetch(FetchRequest::subresource(format!("http://plain.test:{}/echo", addr.port()), script(&doc)))
        .await
        .unwrap();
    let h = echoed_headers(&text(&r));
    assert!(names(&h).iter().all(|n| !n.starts_with("sec-")), "{h:?}");
    assert_eq!(get(&h, "accept-encoding"), Some("gzip, deflate"));
    assert_eq!(get(&h, "referer"), Some(doc.as_str()));

    let raw = raw_server().await;
    let doc = format!("http://127.0.0.1:{}/doc", raw.port());
    let r = c
        .fetch(FetchRequest::subresource(format!("http://127.0.0.1:{}/raw", raw.port()), script(&doc)))
        .await
        .unwrap();
    let head = text(&r);
    let lines: Vec<&str> = head.split("\r\n").skip(1).filter(|l| !l.is_empty()).collect();
    let n: Vec<&str> = lines.iter().map(|l| l.split_once(": ").unwrap().0).collect();
    assert_eq!(&n[..2], ["Host", "Connection"]);
    for x in ["User-Agent", "Accept", "Sec-Fetch-Dest", "Referer", "Accept-Encoding", "sec-ch-ua"] {
        assert!(n.contains(&x), "{x}: {n:?}");
    }
    assert!(!n.contains(&"priority"), "priority — только HTTP/2");
}

/// Запрет частных адресов, срок и предел тела действуют и для подресурса.
#[tokio::test]
async fn guard_timeout_and_limit_apply() {
    let addr = http_server().await;
    let doc = format!("http://127.0.0.1:{}/doc", addr.port());
    let url = format!("http://127.0.0.1:{}/echo", addr.port());
    let c = Client::builder(profile()).build().unwrap();
    let e = c.fetch(FetchRequest::subresource(&url, script(&doc))).await.unwrap_err();
    assert_eq!(e, NetError::Forbidden("127.0.0.1".into()));

    let n = "сжатое тело".len() as u64;
    let c = Client::builder(profile()).allow_private(true).max_body_bytes(n - 1).build().unwrap();
    let gz = format!("http://127.0.0.1:{}/enc/gzip", addr.port());
    let e = c.fetch(FetchRequest::subresource(&gz, script(&doc))).await.unwrap_err();
    assert_eq!(e, NetError::BodyTooLarge(n - 1));

    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let silent = l.local_addr().unwrap();
    tokio::spawn(async move {
        let mut keep = Vec::new();
        while let Ok((s, _)) = l.accept().await {
            keep.push(s);
        }
    });
    let c = Client::builder(profile())
        .allow_private(true)
        .timeout(Duration::from_millis(300))
        .build()
        .unwrap();
    let e = c
        .fetch(FetchRequest::subresource(format!("http://127.0.0.1:{}/", silent.port()), script(&doc)))
        .await
        .unwrap_err();
    assert_eq!(e, NetError::Timeout);
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
}

/// Заголовки автора (ADR 033): запрещённые отброшены, одно имя — через `, `,
/// все (и `accept`) — вместе с `user-agent` и клиентскими подсказками в
/// порядке обхода `HTTPHeaderMap` Blink (порядок снят с Chrome 157 для
/// `fetch()` и XHR через `./x chrome`); длина тела — первой (HTTP/2), у POST
/// без тела — `0`; статусная строка HTTP/2 пуста.
#[tokio::test]
async fn author_headers_and_body() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let mut s = sub(&format!("{a}/doc"), Destination::Empty, RequestMode::Cors, Credentials::SameOrigin);
    s.headers = pairs(&[
        ("X-Foo", "1"),
        ("Cookie", "a=b"),
        ("Content-Type", "text/plain;charset=UTF-8"),
        ("x-foo", "2"),
        ("Accept", "application/json"),
        ("Sec-Bad", "1"),
        ("Proxy-Bad", "1"),
    ]);
    let post = |body: Option<&[u8]>| FetchRequest {
        method: "POST".into(),
        body: body.map(<[u8]>::to_vec),
        ..FetchRequest::subresource(format!("{a}/echo"), s.clone())
    };
    let r = c.fetch(post(Some(b"xyz"))).await.unwrap();
    assert_eq!((r.status_text.as_str(), r.tainting), ("", ResponseTainting::Basic));
    let t = text(&r);
    assert!(t.contains("body: xyz\n"), "{t}");
    let h = echoed_headers(&t);
    assert_eq!(get(&h, "x-foo"), Some("1, 2"));
    assert_eq!(get(&h, "accept"), Some("application/json"));
    assert_eq!(get(&h, "content-length"), Some("3"));
    assert_eq!(get(&h, "origin"), Some(a.as_str()), "POST cors — origin");
    for absent in ["cookie", "sec-bad", "proxy-bad"] {
        assert_eq!(get(&h, absent), None, "{absent}");
    }
    assert_eq!(
        names(&h),
        [
            "content-length",
            "sec-ch-ua-platform",
            "user-agent",
            "accept",
            "sec-ch-ua",
            "content-type",
            "x-foo",
            "sec-ch-ua-mobile",
            "origin",
            "sec-fetch-site",
            "sec-fetch-mode",
            "sec-fetch-dest",
            "referer",
            "accept-encoding",
            "accept-language",
            "priority"
        ],
        "порядок обхода HTTPHeaderMap Blink"
    );
    let r = c.fetch(post(None)).await.unwrap();
    assert_eq!(get(&echoed_headers(&text(&r)), "content-length"), Some("0"));
}

/// Редирект, сменивший метод на GET (301/302 у POST, 303), снимает тело и
/// заголовки тела автора — `content-type`, `-encoding`, `-language`,
/// `-location` (Fetch «HTTP-redirect fetch» шаг 12, Chromium
/// `RedirectUtil::UpdateHttpRequest`); `content-length` нет. 307/308 и GET → GET
/// по 303 их сохраняют.
#[tokio::test]
async fn method_changing_redirect_drops_body_headers() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let mut s = sub(&format!("{a}/doc"), Destination::Empty, RequestMode::Cors, Credentials::SameOrigin);
    s.headers = pairs(&[
        ("Content-Type", "text/plain"),
        ("Content-Encoding", "gzip"),
        ("Content-Language", "ru"),
        ("Content-Location", "/x"),
        ("X-Foo", "1"),
    ]);
    const BODY: [&str; 5] = ["content-type", "content-encoding", "content-language", "content-location", "content-length"];
    for (status, method, kept) in [
        (301, "POST", false),
        (302, "POST", false),
        (303, "POST", false),
        (303, "PUT", false),
        (307, "POST", true),
        (308, "POST", true),
        (303, "GET", true),
    ] {
        let req = FetchRequest {
            method: method.into(),
            body: (method != "GET").then(|| b"xyz".to_vec()),
            ..FetchRequest::subresource(format!("{a}/status/{status}?to=/echo"), s.clone())
        };
        let r = c.fetch(req).await.unwrap();
        let t = text(&r);
        let h = echoed_headers(&t);
        assert_eq!(get(&h, "x-foo"), Some("1"), "{status} {method}");
        for n in BODY {
            let want = kept && (n != "content-length" || method != "GET");
            assert_eq!(get(&h, n).is_some(), want, "{status} {method}: {n}\n{t}");
        }
        assert_eq!(t.contains("body: xyz\n"), kept && method != "GET", "{status} {method}");
    }
}

/// Автор заменяет из имён таблицы `accept`, `accept-language` и `priority` (ADR 033):
/// их значения — в `HTTPHeaderMap` Blink, на проводе в порядке её обхода; своего
/// `priority` HTTP/2 при авторском сеть не добавляет (Chrome for Testing 157, `fetch()` и
/// XHR, съёмка `ncx/fhc` `mix`/`mix-xhr`: тот же порядок).
#[tokio::test]
async fn author_replaces_accept_and_priority() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let base = sub(&format!("{a}/doc"), Destination::Empty, RequestMode::Cors, Credentials::SameOrigin);
    let mut s = base;
    s.headers = pairs(&[("Priority", "u=7"), ("Accept-Language", "xx"), ("Accept", "a/b")]);
    let h = echo(&c, &format!("{a}/echo"), s).await;
    assert_eq!(get(&h, "accept"), Some("a/b"));
    assert_eq!(get(&h, "accept-language"), Some("xx"));
    let p: Vec<_> = h.iter().filter(|(n, _)| n == "priority").map(|(_, v)| v.as_str()).collect();
    assert_eq!(p, ["u=7"], "значение автора, своего сеть не добавляет");
    assert_eq!(
        names(&h),
        [
            "sec-ch-ua-platform",
            "accept-language",
            "accept",
            "sec-ch-ua",
            "user-agent",
            "sec-ch-ua-mobile",
            "priority",
            "sec-fetch-site",
            "sec-fetch-mode",
            "sec-fetch-dest",
            "referer",
            "accept-encoding",
        ],
        "accept, accept-language и priority автора — в обходе карты"
    );
}

/// `Priority` страницы уходит и по HTTP/1.1, на своём месте в карте Blink; значение не
/// разбирается (съёмка Chrome for Testing 157 `ncx/fhc`, `prio-x` и `prio-bad`, имена по порядку).
#[tokio::test]
async fn author_priority_over_http1() {
    let raw = raw_server().await;
    let c = Client::builder(profile()).allow_private(true).build().unwrap();
    let doc = format!("http://127.0.0.1:{}/doc", raw.port());
    let head = ["host", "connection", "sec-ch-ua-platform", "user-agent", "sec-ch-ua", "sec-ch-ua-mobile", "priority"];
    let tail = ["accept", "sec-fetch-site", "sec-fetch-mode", "sec-fetch-dest", "referer", "accept-encoding", "accept-language"];
    for (list, mid) in [(&[("Priority", "u=0"), ("X-B", "1")][..], &["x-b"][..]), (&[("Priority", "zz")][..], &[][..])] {
        let mut s = sub(&doc, Destination::Empty, RequestMode::Cors, Credentials::SameOrigin);
        s.headers = pairs(list);
        let r = c.fetch(FetchRequest::subresource(format!("http://127.0.0.1:{}/raw", raw.port()), s)).await.unwrap();
        let text = text(&r);
        let lines: Vec<(String, &str)> = text
            .split("\r\n")
            .skip(1)
            .filter(|l| !l.is_empty())
            .map(|l| l.split_once(": ").unwrap())
            .map(|(n, v)| (n.to_ascii_lowercase(), v))
            .collect();
        let got: Vec<&str> = lines.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(got, [&head[..], mid, &tail].concat(), "{list:?}");
        assert_eq!(lines[6].1, list[0].1);
    }
}

/// HTTP/1.1: имена заголовков страницы — в её написании и на своих местах карты Blink, у одноимённых — первое;
/// `Cache-Control` флагов кэша и `Range` после кэша — в написании сетевого стека. Съёмка Chrome for Testing 157
/// `ncx/fhc` (`f-uu`, `arr`, `post-CT`, `acc-U`, `al-l`, `prio-U`, `inm`, `range`, `cc`, `xhr-ul`, `mix`, `mix-x`).
#[tokio::test]
async fn author_names_keep_their_spelling_over_http1() {
    let raw = raw_server().await;
    let c = Client::builder(profile()).allow_private(true).build().unwrap();
    let doc = format!("http://127.0.0.1:{}/doc", raw.port());
    const P: &str = "sec-ch-ua-platform";
    const UA: &str = "User-Agent";
    const C: &str = "sec-ch-ua";
    const M: &str = "sec-ch-ua-mobile";
    type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a [&'a str]);
    let cases: [Case; 12] = [
        ("GET", &[("X-B", "1")], &[P, UA, C, M, "X-B", "Accept"]),
        ("GET", &[("X-B", "1"), ("x-b", "2"), ("X-C", "3")], &[P, "X-C", UA, C, M, "X-B", "Accept"]),
        ("POST", &[("CONTENT-TYPE", "text/plain")], &["Content-Length", P, UA, C, "CONTENT-TYPE", M, "Accept"]),
        ("GET", &[("ACCEPT", "a/b")], &[P, UA, "ACCEPT", C, M]),
        ("GET", &[("accept-language", "xx")], &[P, "accept-language", C, UA, M, "Accept"]),
        ("GET", &[("PRIORITY", "u=2, i")], &[P, UA, C, M, "PRIORITY", "Accept"]),
        (
            "GET",
            &[("IF-NONE-MATCH", "\"e\""), ("If-Modified-Since", "Tue, 01 Jan 2030 00:00:00 GMT")],
            &["Cache-Control", "IF-NONE-MATCH", P, UA, "If-Modified-Since", C, M, "Accept"],
        ),
        ("GET", &[("RANGE", "bytes=0-1")], &[P, UA, C, M, "Accept", "Range"]),
        ("GET", &[("CACHE-CONTROL", "no-cache"), ("pragma", "x")], &[P, "CACHE-CONTROL", UA, "pragma", C, M, "Accept"]),
        ("XHR", &[("X-B", "1"), ("x-b", "2")], &[P, UA, C, M, "X-B", "Accept"]),
        ("GET", &[("Priority", "u=7"), ("Accept-Language", "xx"), ("Accept", "a/b")], &[P, "Accept-Language", "Accept", C, UA, M, "Priority"]),
        ("GET", &[("X-B", "1"), ("priority", "u=7"), ("x-a", "2")], &[M, P, UA, C, "x-a", "priority", "X-B", "Accept"]),
    ];
    for (method, list, want) in cases {
        let mut s = sub(&doc, Destination::Empty, RequestMode::Cors, Credentials::SameOrigin);
        s.headers = pairs(list);
        if method == "XHR" {
            s.source = RequestSource::Xhr;
        }
        let mut req = FetchRequest::subresource(format!("http://127.0.0.1:{}/raw", raw.port()), s);
        if method == "POST" {
            req.method = "POST".into();
            req.body = Some(b"abc".to_vec());
        }
        let text = text(&c.fetch(req).await.unwrap());
        let lines: Vec<(&str, &str)> = text.split("\r\n").skip(1).filter_map(|l| l.split_once(": ")).collect();
        let page = |n: &str| list.iter().any(|(m, _)| n.eq_ignore_ascii_case(m));
        let tail = ["Origin", "Sec-Fetch-Site", "Sec-Fetch-Mode", "Sec-Fetch-Dest", "Referer", "Accept-Encoding", "Accept-Language"];
        let got: Vec<&str> = lines.iter().skip(2).map(|(n, _)| *n).filter(|n| page(n) || !tail.contains(n)).collect();
        assert_eq!(got, want, "{list:?}");
        if list.len() > 1 && list[1].0 == "x-b" {
            assert!(lines.contains(&("X-B", "1, 2")), "{text}");
        }
    }
}

/// Проверка CORS (Fetch «CORS check»): чужое происхождение без
/// `Access-Control-Allow-Origin` — сетевая ошибка, `*` — ответ `cors`, но не с
/// `include`; с `include` — точное происхождение и `Access-Control-Allow-Credentials`.
/// Своё — `basic`, `no-cors` к чужому — `opaque`. Редирект проверяется тоже.
#[tokio::test]
async fn cors_check_and_tainting() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let doc = format!("{a}/doc");
    let go = |url: String, mode, cred| c.fetch(FetchRequest::subresource(url, sub(&doc, Destination::Empty, mode, cred)));
    let blocked = |r: Result<FetchResponse, NetError>| matches!(r, Err(NetError::Blocked(_)));
    assert!(blocked(go(format!("{b}/echo"), RequestMode::Cors, Credentials::SameOrigin).await));
    let r = go(format!("{b}/echo?acao=*"), RequestMode::Cors, Credentials::SameOrigin).await.unwrap();
    assert_eq!(r.tainting, ResponseTainting::Cors);
    assert!(blocked(go(format!("{b}/echo?acao=*"), RequestMode::Cors, Credentials::Include).await));
    let exact = format!("{b}/echo?acao={}", url::form_urlencoded::byte_serialize(a.as_bytes()).collect::<String>());
    assert!(blocked(go(exact.clone(), RequestMode::Cors, Credentials::Include).await));
    let r = go(format!("{exact}&acac=true"), RequestMode::Cors, Credentials::Include).await.unwrap();
    assert_eq!(r.tainting, ResponseTainting::Cors);
    let r = go(format!("{a}/echo"), RequestMode::Cors, Credentials::SameOrigin).await.unwrap();
    assert_eq!(r.tainting, ResponseTainting::Basic);
    let r = go(format!("{b}/echo"), RequestMode::NoCors, Credentials::Include).await.unwrap();
    assert_eq!(r.tainting, ResponseTainting::Opaque);
    // Редирект без `Access-Control-Allow-Origin` на чужом шаге.
    let to = url::form_urlencoded::byte_serialize(format!("{a}/echo").as_bytes()).collect::<String>();
    assert!(blocked(go(format!("{b}/status/302?to={to}"), RequestMode::Cors, Credentials::SameOrigin).await));
}

/// Режим редиректа: `error` — сетевая ошибка, `manual` — сам ответ-редирект;
/// `no-cors` к чужому без `follow` — ошибка. Нужен предварительный запрос
/// (метод вне `GET HEAD POST`, не разрешённый заголовок), а сервер его не
/// разрешает — ошибка; к своему происхождению — запрос как есть.
#[tokio::test]
async fn redirect_modes_and_preflight() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let doc = format!("{a}/doc");
    let jump = format!("{a}/status/302?to=%2Fecho");
    let with = |mode, redirect| {
        let mut s = sub(&doc, Destination::Empty, mode, Credentials::SameOrigin);
        s.redirect = redirect;
        s
    };
    let e = c.fetch(FetchRequest::subresource(&jump, with(RequestMode::Cors, RedirectMode::Error))).await;
    assert!(matches!(e, Err(NetError::Blocked(_))), "{e:?}");
    let r = c.fetch(FetchRequest::subresource(&jump, with(RequestMode::Cors, RedirectMode::Manual))).await.unwrap();
    assert_eq!((r.status, r.redirects.len(), r.url.as_str()), (302, 0, jump.as_str()));
    let e = c
        .fetch(FetchRequest::subresource(format!("{b}/echo"), with(RequestMode::NoCors, RedirectMode::Manual)))
        .await;
    assert!(matches!(e, Err(NetError::Blocked(_))), "{e:?}");

    let put = |url: String| FetchRequest {
        method: "PUT".into(),
        ..FetchRequest::subresource(url, with(RequestMode::Cors, RedirectMode::Follow))
    };
    let e = c.fetch(put(format!("{b}/echo?acao=*"))).await;
    assert!(matches!(e, Err(NetError::Blocked(_))), "{e:?}");
    let r = c.fetch(put(format!("{a}/echo"))).await.unwrap();
    assert!(text(&r).contains("method: PUT\n"));
    let mut s = with(RequestMode::Cors, RedirectMode::Follow);
    s.headers = pairs(&[("x-custom", "1")]);
    let e = c.fetch(FetchRequest::subresource(format!("{b}/echo?acao=*"), s.clone())).await;
    assert!(matches!(e, Err(NetError::Blocked(_))), "{e:?}");
    s.headers = pairs(&[("content-type", "text/plain"), ("accept", "text/html")]);
    let r = c.fetch(FetchRequest::subresource(format!("{b}/echo?acao=*"), s)).await.unwrap();
    assert_eq!(r.tainting, ResponseTainting::Cors);
}

/// HTTP/1.1: `Content-Length` — после `Host` и `Connection`, статусная строка —
/// каноническая фраза.
#[tokio::test]
async fn http1_content_length_and_status_text() {
    let raw = raw_server().await;
    let c = Client::builder(profile()).allow_private(true).build().unwrap();
    let doc = format!("http://127.0.0.1:{}/doc", raw.port());
    let mut s = sub(&doc, Destination::Empty, RequestMode::Cors, Credentials::SameOrigin);
    s.headers = pairs(&[("content-type", "text/plain")]);
    let r = c
        .fetch(FetchRequest {
            method: "POST".into(),
            body: Some(b"ab".to_vec()),
            ..FetchRequest::subresource(format!("http://127.0.0.1:{}/raw", raw.port()), s)
        })
        .await
        .unwrap();
    assert_eq!(r.status_text, "OK");
    let head = text(&r);
    let lines: Vec<&str> = head.split("\r\n").skip(1).filter(|l| !l.is_empty()).collect();
    let n: Vec<&str> = lines.iter().map(|l| l.split_once(": ").unwrap().0).collect();
    assert_eq!(&n[..3], ["Host", "Connection", "Content-Length"]);
    assert!(lines.contains(&"Content-Length: 2"), "{lines:?}");
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// Заголовки автора лежат в `HTTPHeaderMap` Blink вместе с `user-agent` и
/// клиентскими подсказками: на проводе — порядок обхода его хэш-таблицы
/// (эталон Chrome 157, `cors_put`), `accept` — после них. Предварительный
/// запрос — с `i` и у неинкрементального запроса (`style`).
#[tokio::test]
async fn author_headers_follow_blink_header_map() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let doc = format!("{a}/doc");
    let ao = enc(&a);
    let url = format!("{b}/echo?id=map&acao={ao}&pacao={ao}&acam=PUT&acah=content-type,x-untra");
    let req = FetchRequest {
        body: Some(b"{}".to_vec()),
        ..cors("PUT", url, &doc, Credentials::SameOrigin, &[("Content-Type", "application/json"), ("X-Untra", "1")])
    };
    let r = c.fetch(req).await.unwrap();
    let h = echoed_headers(&text(&r));
    assert_eq!(
        names(&h),
        [
            "content-length",
            "sec-ch-ua-platform",
            "user-agent",
            "sec-ch-ua",
            "content-type",
            "sec-ch-ua-mobile",
            "x-untra",
            "accept",
            "origin",
            "sec-fetch-site",
            "sec-fetch-mode",
            "sec-fetch-dest",
            "referer",
            "accept-encoding",
            "accept-language",
            "priority",
        ]
    );
    let p = preflights("map");
    assert_eq!(get(&echoed_headers(&p[0]), "priority"), Some("u=1, i"));

    let mut s = sub(&doc, Destination::Style, RequestMode::Cors, Credentials::SameOrigin);
    s.headers = pairs(&[("x-untra", "1")]);
    let url = format!("{b}/echo?id=style&acao={ao}&pacao={ao}&acah=x-untra");
    let h = echoed_headers(&text(&c.fetch(FetchRequest::subresource(url, s)).await.unwrap()));
    assert_eq!(get(&h, "priority"), Some("u=0"));
    let p = preflights("style");
    assert_eq!(get(&echoed_headers(&p[0]), "priority"), Some("u=0, i"));
}

/// Порядок вставки заголовков автора в `HTTPHeaderMap` зависит от источника
/// (Chrome 157, `./x chrome`, эхо-сервер на 127.0.0.1): пара `X-CSRF-Token`,
/// `Authorization` делит ячейку хэша; `fetch()` вставляет по алфавиту —
/// `authorization` первым, XHR — в порядке `setRequestHeader`.
#[tokio::test]
async fn author_header_order_depends_on_source() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let doc = format!("{a}/doc");
    let ao = enc(&a);
    let url = format!("{b}/echo?acao={ao}&pacao={ao}&acah=x-csrf-token,authorization");
    let wire = async |source| {
        let mut s = sub(&doc, Destination::Empty, RequestMode::Cors, Credentials::SameOrigin);
        s.headers = pairs(&[("X-CSRF-Token", "1"), ("Authorization", "x")]);
        s.source = source;
        let h = echoed_headers(&text(&c.fetch(FetchRequest::subresource(&url, s)).await.unwrap()));
        h.into_iter().map(|(n, _)| n).take(7).collect::<Vec<_>>()
    };
    let tail = ["user-agent", "sec-ch-ua", "sec-ch-ua-mobile", "accept"];
    let fetch = ["sec-ch-ua-platform", "authorization", "x-csrf-token"];
    let xhr = ["sec-ch-ua-platform", "x-csrf-token", "authorization"];
    assert_eq!(wire(RequestSource::Fetch).await, [&fetch[..], &tail].concat());
    assert_eq!(wire(RequestSource::Xhr).await, [&xhr[..], &tail].concat());
}

/// Fetch «use-CORS-preflight flag» (XHR со слушателями `upload`, Chrome 157):
/// простой POST к чужому происхождению уходит после OPTIONS без
/// `access-control-request-headers`; без флага и к своему происхождению —
/// без предварительного; запись кэша избавляет от повтора.
#[tokio::test]
async fn forced_preflight_for_simple_request() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let doc = format!("{a}/doc");
    let post = |url: String, flag: bool| {
        let mut s = sub(&doc, Destination::Empty, RequestMode::Cors, Credentials::SameOrigin);
        s.headers = pairs(&[("Content-Type", "text/plain;charset=UTF-8")]);
        s.source = RequestSource::Xhr;
        s.use_cors_preflight = flag;
        FetchRequest {
            method: "POST".into(),
            body: Some(b"a".to_vec()),
            ..FetchRequest::subresource(url, s)
        }
    };
    let r = c.fetch(post(format!("{b}/echo?id=forced&acao=*&pacao=*&maxage=60"), true)).await.unwrap();
    assert!(text(&r).contains("method: POST\n"));
    let p = preflights("forced");
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(p[0].starts_with("version: HTTP/2.0\nmethod: OPTIONS\n"), "{}", p[0]);
    let h = echoed_headers(&p[0]);
    assert_eq!(get(&h, "access-control-request-method"), Some("POST"));
    assert_eq!(get(&h, "access-control-request-headers"), None);
    c.fetch(post(format!("{b}/echo?id=forced&acao=*&pacao=*&maxage=60"), true)).await.unwrap();
    assert_eq!(preflights("forced").len(), 1, "запись кэша");

    c.fetch(post(format!("{b}/echo?id=plain&acao=*&pacao=*"), false)).await.unwrap();
    c.fetch(post(format!("{a}/echo?id=plain"), true)).await.unwrap();
    assert!(preflights("plain").is_empty());
    // Отказ предварительного ответа — сетевая ошибка и для простого запроса.
    let e = c.fetch(post(format!("{b}/echo?id=refused&acao=*"), true)).await;
    assert!(matches!(e, Err(NetError::Blocked(_))), "{e:?}");
}

/// Метод `m` к `url` подресурсом `fetch()` документа `doc`.
fn cors(m: &str, url: String, doc: &str, cred: Credentials, headers: &[(&str, &str)]) -> FetchRequest {
    let mut s = sub(doc, Destination::Empty, RequestMode::Cors, cred);
    s.headers = pairs(headers);
    FetchRequest {
        method: m.into(),
        ..FetchRequest::subresource(url, s)
    }
}

/// Предварительный запрос (Chromium `PreflightController::CreatePreflightRequest`):
/// OPTIONS, `accept: */*`, `access-control-request-method`, отсортированные
/// строчные `access-control-request-headers` через `,`, `origin`, `user-agent`,
/// `sec-fetch-mode: cors`, затем `sec-fetch-site`/`-dest`, `referer` и прочие
/// по таблице; без cookies даже с `include`, `priority` — срочность запроса и
/// `i` (инкрементальность не копируется, умолчание `ResourceRequest`). После —
/// сам запрос. Простой запрос и запрос к своему происхождению — без
/// предварительного.
#[tokio::test]
async fn preflight_request_headers() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let doc = format!("{a}/doc");
    c.cookies().set_cookie("s=1; SameSite=None; Secure", &untra_url::Url::parse(&format!("{b}/")));
    let ao = enc(&a);
    let url = format!("{b}/echo?id=hdr&acao={ao}&acac=true&pacao={ao}&pacac=true&acam=PUT&acah=x-b,X-A,content-type");
    let r = c
        .fetch(cors(
            "PUT",
            url,
            &doc,
            Credentials::Include,
            &[("X-B", "1"), ("x-a", "2"), ("Content-Type", "application/json"), ("Accept", "text/plain")],
        ))
        .await
        .unwrap();
    assert_eq!(r.tainting, ResponseTainting::Cors);
    let t = text(&r);
    assert!(t.contains("method: PUT\n"), "{t}");
    assert_eq!(get(&echoed_headers(&t), "cookie"), Some("s=1"), "сам запрос — с cookies");

    let p = preflights("hdr");
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(p[0].starts_with("version: HTTP/2.0\nmethod: OPTIONS\n"), "{}", p[0]);
    let h = echoed_headers(&p[0]);
    assert_eq!(
        names(&h),
        [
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
        ]
    );
    let want = [
        ("accept", "*/*"),
        ("access-control-request-method", "PUT"),
        ("access-control-request-headers", "content-type,x-a,x-b"),
        ("origin", a.as_str()),
        ("sec-fetch-mode", "cors"),
        ("sec-fetch-site", "cross-site"),
        ("sec-fetch-dest", "empty"),
        ("referer", &format!("{a}/")),
        ("priority", "u=1, i"),
    ];
    for (n, v) in want {
        assert_eq!(get(&h, n), Some(v), "{n}");
    }

    // Нужен только метод: без `access-control-request-headers`.
    c.fetch(cors("DELETE", format!("{b}/echo?id=m&acao=*&pacao=*&acam=DELETE"), &doc, Credentials::SameOrigin, &[]))
        .await
        .unwrap();
    let h = echoed_headers(&preflights("m")[0]);
    assert_eq!(get(&h, "access-control-request-method"), Some("DELETE"));
    assert_eq!(get(&h, "access-control-request-headers"), None);

    // Без предварительного: простой метод и заголовки, своё происхождение.
    let simple = [("Content-Type", "text/plain;charset=UTF-8"), ("Accept-Language", "ru")];
    c.fetch(cors("POST", format!("{b}/echo?id=none&acao=*"), &doc, Credentials::SameOrigin, &simple))
        .await
        .unwrap();
    c.fetch(cors("PUT", format!("{a}/echo?id=none"), &doc, Credentials::SameOrigin, &[("x-a", "1")]))
        .await
        .unwrap();
    assert!(preflights("none").is_empty());
}

/// Отказ предварительного ответа — сетевая ошибка, сам запрос не уходит: нет
/// `Access-Control-Allow-Origin`, статус не 2xx, редирект, метод или заголовок
/// не разрешён, `*` с учётными данными, неверный токен.
#[tokio::test]
async fn preflight_refusals() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let doc = format!("{a}/doc");
    let ao = enc(&a);
    let cases = [
        ("no-acao", "acam=PUT", Credentials::SameOrigin, "PUT"),
        ("status", "pacao=*&acam=PUT&pfs=204", Credentials::SameOrigin, "PUT-ok"),
        ("status", "pacao=*&acam=PUT&pfs=404", Credentials::SameOrigin, "PUT"),
        ("redirect", "pacao=*&acam=PUT&pfs=307&pfloc=%2Fecho", Credentials::SameOrigin, "PUT"),
        ("method", "pacao=*&acam=put", Credentials::SameOrigin, "PUT"),
        ("header", "pacao=*&acam=PUT&acah=x-b", Credentials::SameOrigin, "x-a"),
        ("star-cred", &format!("pacao={ao}&pacac=true&acam=*"), Credentials::Include, "PUT"),
        ("no-acac", &format!("pacao={ao}&acam=PUT"), Credentials::Include, "PUT"),
        ("token", "pacao=*&acam=P%20T", Credentials::SameOrigin, "PUT"),
    ];
    for (i, (id, q, cred, what)) in cases.into_iter().enumerate() {
        let id = format!("{id}{i}");
        let url = format!("{b}/echo?id={id}&acao={ao}&acac=true&{q}");
        let r = match what {
            "x-a" => c.fetch(cors("GET", url, &doc, cred, &[("x-a", "1")])).await,
            _ => c.fetch(cors("PUT", url, &doc, cred, &[])).await,
        };
        assert_eq!(preflights(&id).len(), 1, "{id}");
        if what == "PUT-ok" {
            assert!(text(&r.unwrap()).contains("method: PUT\n"), "{id}");
        } else {
            assert!(matches!(r, Err(NetError::Blocked(_))), "{id}: {r:?}");
        }
    }
}

/// Кэш сессии по (происхождение, URL): `Access-Control-Max-Age` (умолчание
/// 5 с) — повтор без предварительного, `0` — каждый раз; запись не разрешает
/// новый заголовок — новый запрос; запись без учётных данных не годится запросу
/// с `include`; другой URL — свой запрос.
#[tokio::test]
async fn preflight_cache() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let doc = format!("{a}/doc");
    let ao = enc(&a);
    let put = |q: &str, cred, h: &'static [(&'static str, &'static str)]| {
        cors("PUT", format!("{b}/echo?acao={ao}&acac=true&pacao={ao}&pacac=true&{q}"), &doc, cred, h)
    };
    let so = Credentials::SameOrigin;
    for _ in 0..3 {
        c.fetch(put("id=c1&acam=PUT", so, &[])).await.unwrap();
    }
    assert_eq!(preflights("c1").len(), 1, "умолчание 5 с");
    for _ in 0..2 {
        c.fetch(put("id=c2&acam=PUT&maxage=0", so, &[])).await.unwrap();
    }
    assert_eq!(preflights("c2").len(), 2, "Max-Age 0");
    c.fetch(put("id=c3&acam=PUT&acah=x-a&maxage=600", so, &[("x-a", "1")])).await.unwrap();
    c.fetch(put("id=c3&acam=PUT&acah=x-a&maxage=600", so, &[])).await.unwrap();
    assert_eq!(preflights("c3").len(), 1);
    c.fetch(put("id=c3&acam=PUT&acah=x-a&maxage=600", so, &[("x-b", "1")])).await.unwrap_err();
    assert_eq!(preflights("c3").len(), 2, "новый заголовок");
    c.fetch(put("id=c3&acam=PUT&acah=x-a&maxage=600", Credentials::Include, &[])).await.unwrap();
    assert_eq!(preflights("c3").len(), 3, "запись без учётных данных");
    c.fetch(put("id=c3&acam=PUT&acah=x-a&maxage=600", Credentials::Include, &[])).await.unwrap();
    assert_eq!(preflights("c3").len(), 3);
    c.fetch(put("id=c4&acam=PUT&acah=x-a&maxage=600", so, &[])).await.unwrap();
    assert_eq!(preflights("c4").len(), 1, "другой URL");
}

/// Fetch «HTTP-redirect fetch» шаг 2: ответ без `Location` — не редирект,
/// возвращается как есть, и при `redirect: error`.
#[tokio::test]
async fn redirect_without_location_is_not_a_redirect() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let doc = format!("{a}/doc");
    for redirect in [RedirectMode::Error, RedirectMode::Follow, RedirectMode::Manual] {
        let mut s = sub(&doc, Destination::Empty, RequestMode::Cors, Credentials::SameOrigin);
        s.redirect = redirect;
        let r = c.fetch(FetchRequest::subresource(format!("{a}/status/302"), s)).await.unwrap();
        assert_eq!((r.status, r.redirects.len()), (302, 0), "{redirect:?}");
    }
}

/// Fetch «simple range header value»: число, не помещающееся в `u64`, — не
/// safelisted, нужен предварительный запрос.
#[tokio::test]
async fn unparsable_range_needs_preflight() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let doc = format!("{a}/doc");
    let ao = enc(&a);
    for (id, range, preflight) in [
        ("rng_ok", "bytes=0-5", false),
        ("rng_big_end", "bytes=0-99999999999999999999999", true),
        ("rng_big_start", "bytes=99999999999999999999999-", true),
        ("rng_order", "bytes=5-0", true),
    ] {
        let url = format!("{b}/echo?id={id}&acao={ao}&pacao={ao}&acah=range");
        c.fetch(cors("GET", url, &doc, Credentials::SameOrigin, &[("Range", range)])).await.unwrap();
        assert_eq!(!preflights(id).is_empty(), preflight, "{range}");
    }
}

/// Условные заголовки автора (Chrome 157, `fetch()` и XHR, `./x chrome`):
/// Blink ставит `kValidateCache`, сетевой стек — `Cache-Control: max-age=0`
/// сразу за длиной тела (до заголовков `HTTPHeaderMap`); `Cache-Control` автора
/// заменяет значение на этом месте, а не идёт в порядке карты. Без условных
/// заголовков `Cache-Control` автора — в порядке карты, сам не появляется.
#[tokio::test]
async fn conditional_author_headers_add_cache_control() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let doc = format!("{a}/doc");
    let ao = enc(&a);
    let run = |id: &str, method: &str, headers: &[(&str, &str)]| {
        let url = format!("{b}/echo?id={id}&acao={ao}&pacao={ao}&acam={method}&acah=*");
        let mut req = cors(method, url, &doc, Credentials::SameOrigin, headers);
        req.body = (method == "POST").then(|| b"abc".to_vec());
        let c = &c;
        async move { echoed_headers(&text(&c.fetch(req).await.unwrap())) }
    };
    let h = run("cc1", "GET", &[("If-None-Match", "\"a\""), ("X-A", "1")]).await;
    assert_eq!(
        names(&h),
        [
            "cache-control",
            "if-none-match",
            "sec-ch-ua-platform",
            "user-agent",
            "sec-ch-ua",
            "x-a",
            "sec-ch-ua-mobile",
            "accept",
            "origin",
            "sec-fetch-site",
            "sec-fetch-mode",
            "sec-fetch-dest",
            "referer",
            "accept-encoding",
            "accept-language",
            "priority",
        ]
    );
    assert_eq!(get(&h, "cache-control"), Some("max-age=0"));
    for cond in ["If-Modified-Since", "If-Match", "If-Unmodified-Since", "If-Range"] {
        let h = run("cc2", "GET", &[(cond, "x")]).await;
        assert_eq!(get(&h, "cache-control"), Some("max-age=0"), "{cond}");
        assert_eq!(names(&h)[0], "cache-control", "{cond}");
    }
    let h = run("cc3", "GET", &[("X-A", "1"), ("Cache-Control", "no-cache"), ("If-None-Match", "\"a\"")]).await;
    assert_eq!(&names(&h)[..3], ["cache-control", "if-none-match", "sec-ch-ua-platform"]);
    assert_eq!(get(&h, "cache-control"), Some("no-cache"));
    assert_eq!(names(&h).iter().filter(|n| **n == "cache-control").count(), 1);
    let h = run("cc4", "GET", &[("X-A", "1"), ("Cache-Control", "no-cache")]).await;
    assert_eq!(&names(&h)[..4], ["sec-ch-ua-platform", "cache-control", "user-agent", "sec-ch-ua"], "{h:?}");
    let h = run("cc5", "GET", &[("X-A", "1")]).await;
    assert_eq!(get(&h, "cache-control"), None);
    let h = run("cc6", "POST", &[("If-None-Match", "\"a\""), ("Content-Type", "text/plain")]).await;
    assert_eq!(&names(&h)[..3], ["content-length", "cache-control", "if-none-match"]);
}

/// Главный скрипт воркера: `sec-fetch-dest` по назначению, `accept: */*`, `priority: u=4, i`
/// (`net::IDLE` — умолчание `ResourceRequest`, resource_request.h:225-226), порядок —
/// запроса браузера, без клиентских подсказок (съёмка Chrome 157, Linux и Windows, HTTP/2).
#[tokio::test]
async fn worker_destinations_headers() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let url = format!("https://a.test:{port}/echo");
    for (d, name) in [
        (Destination::Worker, "worker"),
        (Destination::SharedWorker, "sharedworker"),
    ] {
        let h = echo(&c, &url, sub(&doc, d, RequestMode::SameOrigin, Credentials::SameOrigin)).await;
        assert_eq!(get(&h, "sec-fetch-dest"), Some(name));
        assert_eq!(get(&h, "sec-fetch-mode"), Some("same-origin"));
        assert_eq!(get(&h, "sec-fetch-site"), Some("same-origin"));
        assert_eq!(get(&h, "accept"), Some("*/*"));
        assert_eq!(get(&h, "priority"), Some("u=4, i"), "{name}");
        assert_eq!(
            names(&h),
            [
                "accept",
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-dest",
                "referer",
                "user-agent",
                "accept-encoding",
                "accept-language",
                "priority",
            ],
            "{name}"
        );
    }
}

/// `priority` запросов воркера (съёмка Chrome 157, HTTP/2, Linux и Windows); последний — синхронный XHR.
#[tokio::test]
async fn worker_requests_priority() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let url = format!("https://a.test:{port}/echo");
    let mut wrong = Vec::new();
    for (d, mode, synchronous, want) in [
        (Destination::Worker, RequestMode::SameOrigin, false, "u=4, i"),
        (Destination::SharedWorker, RequestMode::SameOrigin, false, "u=4, i"),
        (Destination::Worker, RequestMode::Cors, false, "u=1"),
        (Destination::SharedWorker, RequestMode::Cors, false, "u=1"),
        (Destination::Script, RequestMode::Cors, false, "u=1"),
        (Destination::Empty, RequestMode::Cors, false, "u=1, i"),
        // `importScripts`.
        (Destination::Script, RequestMode::NoCors, true, "u=0, i"),
        (Destination::Empty, RequestMode::Cors, true, "u=0, i"),
    ] {
        let h = echo(&c, &url, Subresource { synchronous, ..sub(&doc, d, mode, Credentials::SameOrigin) }).await;
        if get(&h, "priority") != Some(want) {
            wrong.push(format!("{d:?} {mode:?} синхронный={synchronous}: ждали {want}, дошло {:?}", get(&h, "priority")));
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

/// `Range` автора — `accept-encoding: identity` (Fetch «HTTP-network-or-cache fetch»).
#[tokio::test]
async fn range_author_header_means_identity_encoding() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let mut s = script(&doc);
    s.headers = vec![("range".to_string(), "bytes=0-10".to_string())];
    let h = echo(&c, &format!("https://a.test:{port}/echo"), s).await;
    assert_eq!(get(&h, "accept-encoding"), Some("identity"));
    let h = echo(&c, &format!("https://a.test:{port}/echo"), script(&doc)).await;
    assert_eq!(get(&h, "accept-encoding"), Some("gzip, deflate, br, zstd"));
}

/// Дорожка, медиа и предзагрузка: `sec-fetch-dest`, `accept: */*` (у предзагрузки —
/// `PrefetchURLLoader`, см. `prefetch_accept`), у медиа —
/// `range: bytes=0-` и `accept-encoding: identity`, у предзагрузки —
/// `sec-purpose: prefetch` при `sec-fetch-dest: empty`.
#[tokio::test]
async fn media_track_prefetch_headers() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let url = format!("https://a.test:{port}/echo");
    for (d, name) in [
        (Destination::Track, "track"),
        (Destination::Audio, "audio"),
        (Destination::Video, "video"),
        (Destination::Prefetch, "empty"),
    ] {
        let h = echo(&c, &url, sub(&doc, d, RequestMode::NoCors, Credentials::SameOrigin)).await;
        assert_eq!(get(&h, "sec-fetch-dest"), Some(name), "{d:?}");
        if d != Destination::Prefetch {
            assert_eq!(get(&h, "accept"), Some("*/*"), "{d:?}");
        }
        let media = matches!(d, Destination::Audio | Destination::Video);
        assert_eq!(get(&h, "range"), media.then_some("bytes=0-"), "{d:?}");
        assert_eq!(get(&h, "accept-encoding"), Some(if media { "identity" } else { "gzip, deflate, br, zstd" }), "{d:?}");
        assert_eq!(get(&h, "sec-purpose"), (d == Destination::Prefetch).then_some("prefetch"), "{d:?}");
    }
    // Свой `Range` автора не дублируется.
    let mut s = sub(&doc, Destination::Video, RequestMode::NoCors, Credentials::SameOrigin);
    s.headers = vec![("range".to_string(), "bytes=5-".to_string())];
    let h = echo(&c, &url, s).await;
    assert_eq!(get(&h, "range"), Some("bytes=5-"));
    assert_eq!(h.iter().filter(|(n, _)| n == "range").count(), 1);
}

/// `Range` валидного диапазона у GET уходит в конец заголовков кэша — после
/// `accept-language`, перед `priority` (`http_cache_transaction.cc:2920-2929`,
/// `partial_data.cc:76-92`): у медиа и у `fetch()` автора, своего и чужого сайта;
/// недопустимый диапазон и `cache: no-store` остаются в карте Blink.
#[tokio::test]
async fn range_follows_http_cache_rule() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let tail = |h: &[(String, String)]| {
        let n = names(h);
        let i = n.iter().position(|x| *x == "range").unwrap();
        n[i - 1] == "accept-language" && n[i + 1] == "priority"
    };
    for host in ["a.test", "b.test"] {
        let url = format!("https://{host}:{port}/echo?acao=*&pacao=*&acah=range");
        for d in [Destination::Video, Destination::Audio] {
            let h = echo(&c, &url, sub(&doc, d, RequestMode::NoCors, Credentials::SameOrigin)).await;
            assert!(tail(&h), "{d:?} {host}: {:?}", names(&h));
        }
        let mut s = sub(&doc, Destination::Empty, RequestMode::Cors, Credentials::SameOrigin);
        s.headers = vec![("range".to_string(), "bytes=5-9".to_string())];
        let h = echo(&c, &url, s.clone()).await;
        assert!(tail(&h), "fetch {host}: {:?}", names(&h));
        s.headers = vec![("range".to_string(), "bytes=9-5".to_string())];
        let h = echo(&c, &url, s).await;
        assert!(!tail(&h), "недопустимый диапазон {host}: {:?}", names(&h));
    }
    let url = format!("https://a.test:{port}/echo");
    let mut s = sub(&doc, Destination::Empty, RequestMode::Cors, Credentials::SameOrigin);
    s.headers = vec![("range".to_string(), "bytes=5-9".to_string())];
    let mut r = FetchRequest::subresource(&url, s);
    r.cache = untra_net::CacheMode::NoStore;
    let h = echoed_headers(&text(&c.fetch(r).await.unwrap()));
    assert!(!tail(&h), "no-store: {:?}", names(&h));
}

/// `Range` остаётся на месте автора, когда Chromium ставит `LOAD_DISABLE_CACHE`:
/// с `If-Range`/`If-Match`/`If-Unmodified-Since` (`http_cache_util.cc:32-36`) и с
/// `If-None-Match`/`If-Modified-Since` (`http_cache_transaction.cc:2907-2910`);
/// `bytes=-0` недопустим (`HttpByteRange::IsValid`). Контроль — тот же `Range` без условных.
#[tokio::test]
async fn range_stays_with_conditional_headers() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let url = format!("https://a.test:{port}/echo");
    let at_tail = |h: &[(String, String)]| {
        let n = names(h);
        let i = n.iter().position(|x| *x == "range").unwrap();
        n[i - 1] == "accept-language" && n[i + 1] == "priority"
    };
    let run = |extra: Vec<(&str, &str)>, range: &str| {
        let mut s = sub(&doc, Destination::Empty, RequestMode::Cors, Credentials::SameOrigin);
        s.headers = vec![("range".to_string(), range.to_string())];
        s.headers.extend(extra.into_iter().map(|(n, v)| (n.to_string(), v.to_string())));
        (s, url.clone())
    };
    let (s, u) = run(vec![], "bytes=5-9");
    assert!(at_tail(&echo(&c, &u, s).await), "контроль");
    for (n, v) in [
        ("if-range", "\"x\""),
        ("if-match", "\"x\""),
        ("if-unmodified-since", "Wed, 21 Oct 2015 07:28:00 GMT"),
        ("if-none-match", "\"x\""),
        ("if-modified-since", "Wed, 21 Oct 2015 07:28:00 GMT"),
    ] {
        let (s, u) = run(vec![(n, v)], "bytes=5-9");
        let h = echo(&c, &u, s).await;
        assert!(!at_tail(&h), "{n}: {:?}", names(&h));
    }
    let (s, u) = run(vec![], "bytes=-0");
    let h = echo(&c, &u, s).await;
    assert!(!at_tail(&h), "bytes=-0: {:?}", names(&h));
    let (s, u) = run(vec![], "bytes=-5");
    assert!(at_tail(&echo(&c, &u, s).await), "bytes=-5");
}

/// `Origin` первым — только там, где Blink ставит его в свою карту
/// (`SetCrossOriginAccessControl`): скрипт, стиль, картинка, шрифт; у `fetch()`/XHR,
/// манифеста, WebBundle и медиа его добавляет сеть (`cors_url_loader.cc:1242`) на
/// своё место, после `accept`.
#[tokio::test]
async fn origin_first_only_where_blink_sets_it() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let url = format!("https://b.test:{port}/echo?acao=*");
    for (d, first) in [
        (Destination::Script, true),
        (Destination::Style, true),
        (Destination::Image, true),
        (Destination::Font, true),
        (Destination::Track, true),
        (Destination::Empty, false),
        (Destination::Manifest, false),
        (Destination::WebBundle, false),
        (Destination::Video, false),
        (Destination::Audio, false),
    ] {
        let h = echo(&c, &url, sub(&doc, d, RequestMode::Cors, Credentials::SameOrigin)).await;
        let n = names(&h);
        assert_eq!(n[0] == "origin", first, "{d:?}: {n:?}");
        let i = n.iter().position(|x| *x == "origin").unwrap_or_else(|| panic!("{d:?}: нет origin {n:?}"));
        if !first {
            assert!(i > n.iter().position(|x| *x == "accept").unwrap(), "{d:?}: {n:?}");
        }
    }
}

/// `sendBeacon` — `kVeryLow` (Blink `ResourceFetcher::ComputeLoadPriority`,
/// контекст BEACON): `u=4, i`; обычный fetch — прежний `u=1, i`.
#[tokio::test]
async fn beacon_has_very_low_priority() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let url = format!("https://a.test:{port}/echo");
    let mut b = sub(&doc, Destination::Empty, RequestMode::Cors, Credentials::Include);
    b.source = RequestSource::Beacon;
    let h = echo(&c, &url, b).await;
    assert_eq!(get(&h, "priority"), Some("u=4, i"));
    let f = sub(&doc, Destination::Empty, RequestMode::Cors, Credentials::Include);
    let h = echo(&c, &url, f).await;
    assert_eq!(get(&h, "priority"), Some("u=1, i"));
}

/// `sec-fetch-storage-access` (`sec_header_helpers.cc:201-222`): межсайтовый
/// запрос с `credentials: include` — `active` сразу за `sec-fetch-dest`; свой
/// сайт, `omit` и `same-origin` — заголовка нет.
#[tokio::test]
async fn storage_access_cross_site_credentialed() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let cross_url = format!("https://b.test:{port}/echo");
    let cross = echo(&c, &cross_url, script(&doc)).await;
    assert_eq!(get(&cross, "sec-fetch-storage-access"), Some("active"));
    let n = names(&cross);
    let at = |x: &str| n.iter().position(|y| *y == x).unwrap();
    assert_eq!(at("sec-fetch-dest") + 1, at("sec-fetch-storage-access"));
    assert_eq!(at("sec-fetch-storage-access") + 1, at("referer"));
    let omit = sub(&doc, Destination::Script, RequestMode::NoCors, Credentials::Omit);
    assert_eq!(get(&echo(&c, &cross_url, omit).await, "sec-fetch-storage-access"), None);
    let own = echo(&c, &format!("https://b.a.test:{port}/echo"), script(&doc)).await;
    assert_eq!(get(&own, "sec-fetch-storage-access"), None);
}

/// `accept` предзагрузки: без CORS — как у кадра с SXG (`PrefetchURLLoader`,
/// `content/browser/loader/prefetch_url_loader.cc:78-83`), с CORS —
/// `application/signed-exchange;v=b3;q=0.7,*/*;q=0.8` (`:31-32`).
#[tokio::test]
async fn prefetch_accept() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let url = format!("https://a.test:{port}/echo");
    let pf = |m| sub(&doc, Destination::Prefetch, m, Credentials::Include);
    let nav = echoed_headers(&text(&c.fetch(FetchRequest::navigate(url.clone())).await.unwrap()));
    let plain = echo(&c, &url, pf(RequestMode::NoCors)).await;
    assert_eq!(get(&plain, "accept"), get(&nav, "accept"));
    let cors = echo(&c, &url, pf(RequestMode::Cors)).await;
    assert_eq!(get(&cors, "accept"), Some("application/signed-exchange;v=b3;q=0.7,*/*;q=0.8"));
}
