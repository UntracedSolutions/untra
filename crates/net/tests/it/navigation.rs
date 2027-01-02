//! Навигация верхнего уровня с инициатором против своих серверов на
//! 127.0.0.1: `sec-fetch-site` по инициатору и цепочке редиректов, контекст
//! SameSite cookies по инициатору и методу (Chromium
//! `ComputeSameSiteContextForRequest`), `referer` по политике, `origin`
//! небезопасного метода, заголовки небезопасного URL.

use crate::common;

use std::net::SocketAddr;

use common::*;
use untra_net::{Client, ClientBuilder, FetchRequest, FetchResponse, ReferrerPolicy, ResolveOverride};

fn resolve(host: &str, addr: SocketAddr) -> ResolveOverride {
    format!("{host}:{}:{}", addr.port(), addr.ip()).parse().unwrap()
}

fn text(r: &FetchResponse) -> String {
    String::from_utf8(r.body.clone()).unwrap()
}

fn get<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    h.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// Клиент с HTTPS-сервером под именами `a.test`, `b.a.test`, `b.test` и
/// cookies сайта `a.test` всех видов SameSite.
async fn h2() -> (Client, u16) {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let mut b: ClientBuilder = Client::builder(profile()).ca_pem(tls.ca_pem.into_bytes()).allow_private(true);
    for h in ["a.test", "b.a.test", "b.test"] {
        b = b.resolve(resolve(h, addr));
    }
    let c = b.build().unwrap();
    let target = untra_url::Url::parse(&format!("https://a.test:{}/", addr.port()));
    for set in ["strict=1; SameSite=Strict", "lax=1; SameSite=Lax", "unspecified=1", "none=1; SameSite=None; Secure"] {
        c.cookies().set_cookie(set, &target);
    }
    (c, addr.port())
}

/// Навигация к `url` методом `method` без активации от документа `initiator`; без
/// него — из адресной строки (с активацией, как [`FetchRequest::navigate`]).
/// Возвращает заголовки, которые получил сервер.
async fn navigate(c: &Client, url: &str, method: &str, initiator: Option<&str>) -> Vec<(String, String)> {
    navigate_with(c, url, method, initiator, initiator.is_none()).await
}

async fn navigate_with(
    c: &Client,
    url: &str,
    method: &str,
    initiator: Option<&str>,
    user_activation: bool,
) -> Vec<(String, String)> {
    let mut req = FetchRequest::navigate(url);
    req.method = method.into();
    req.navigation_initiator = initiator.map(str::to_string);
    req.user_activation = user_activation;
    let r = c.fetch(req).await.unwrap();
    assert_eq!(r.status, 200);
    echoed_headers(&text(&r))
}

fn names(h: &[(String, String)]) -> Vec<&str> {
    h.iter().map(|(n, _)| n.as_str()).collect()
}

/// Навигация документа `doc` (инициатор — его происхождение, реферер — он сам)
/// к `url` методом `method` с политикой `policy`.
async fn navigate_from(c: &Client, doc: &str, url: &str, method: &str, policy: ReferrerPolicy) -> Vec<(String, String)> {
    let mut req = FetchRequest::navigate(url);
    req.method = method.into();
    req.navigation_initiator = Some(url::Url::parse(doc).unwrap().origin().ascii_serialization());
    req.navigation_referrer = Some(doc.into());
    req.navigation_referrer_policy = policy;
    req.user_activation = false;
    let r = c.fetch(req).await.unwrap();
    assert_eq!(r.status, 200);
    echoed_headers(&text(&r))
}

const ALL: &str = "strict=1; lax=1; unspecified=1; none=1";

/// Инициатор того же происхождения, того же сайта, другого сайта и адресная
/// строка: меняется `sec-fetch-site`, без активации (и у адресной строки) нет
/// `sec-fetch-user`,
/// прочие заголовки и порядок — как у навигации из адресной строки; cookies —
/// все, кроме межсайтового инициатора (без `SameSite=Strict`).
#[tokio::test]
async fn initiator_sets_fetch_site_and_cookies() {
    let (c, port) = h2().await;
    let url = format!("https://a.test:{port}/echo");
    let bar = navigate(&c, &url, "GET", None).await;
    assert_eq!(get(&bar, "sec-fetch-site"), Some("none"));
    assert_eq!(get(&bar, "cookie"), Some(ALL));
    let cases = [
        (format!("https://a.test:{port}"), "same-origin", ALL),
        (format!("https://b.a.test:{port}"), "same-site", ALL),
        (format!("https://b.test:{port}"), "cross-site", "lax=1; unspecified=1; none=1"),
        ("null".to_string(), "cross-site", "lax=1; unspecified=1; none=1"),
    ];
    assert_eq!(get(&bar, "sec-fetch-user"), Some("?1"));
    let quiet = navigate_with(&c, &url, "GET", None, false).await;
    let without_user: Vec<_> = bar.iter().filter(|(n, _)| n != "sec-fetch-user").cloned().collect();
    assert_eq!(quiet, without_user);
    for (initiator, site, cookie) in cases {
        for activation in [false, true] {
            let h = navigate_with(&c, &url, "GET", Some(&initiator), activation).await;
            assert_eq!(get(&h, "sec-fetch-site"), Some(site), "{initiator}");
            assert_eq!(get(&h, "cookie"), Some(cookie), "{initiator}");
            let expected: Vec<(String, String)> = bar
                .iter()
                .filter(|(n, _)| activation || n != "sec-fetch-user")
                .map(|(n, v)| (n.clone(), if n == "sec-fetch-site" { site.to_string() } else { v.clone() }))
                .map(|(n, v)| (n.clone(), if n == "cookie" { cookie.to_string() } else { v }))
                .collect();
            assert_eq!(h, expected, "{initiator} {activation}");
        }
    }
}

/// Небезопасный метод с межсайтовым инициатором — контекст
/// `SAME_SITE_LAX_METHOD_UNSAFE`: только `SameSite=None` и недавно созданные
/// cookies без `SameSite` («Lax-allowing-unsafe»). Того же сайта — все.
#[tokio::test]
async fn unsafe_method_from_other_site() {
    let (c, port) = h2().await;
    let url = format!("https://a.test:{port}/echo");
    let h = navigate(&c, &url, "POST", Some(&format!("https://b.test:{port}"))).await;
    assert_eq!(get(&h, "cookie"), Some("unspecified=1; none=1"));
    assert_eq!(get(&h, "sec-fetch-site"), Some("cross-site"));
    let h = navigate(&c, &url, "POST", Some(&format!("https://b.a.test:{port}"))).await;
    assert_eq!(get(&h, "cookie"), Some(ALL));
}

/// Редирект через чужой сайт: `sec-fetch-site` — по всей цепочке
/// (`cross-site`), контекст cookies — по инициатору и текущему URL (цепочку не
/// учитывает: `kCookieSameSiteConsidersRedirectChain` выключен), поэтому
/// `SameSite=Strict` возвращается на последнем шаге. Без инициатора —
/// `none` на всех шагах.
#[tokio::test]
async fn redirect_through_other_site() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let via = format!("{a}/status/302?to={}", enc(&format!("{b}/status/302?to={}", enc(&format!("{a}/echo")))));
    let h = navigate(&c, &via, "GET", Some(&a)).await;
    assert_eq!(get(&h, "sec-fetch-site"), Some("cross-site"));
    assert_eq!(get(&h, "cookie"), Some(ALL));
    let h = navigate(&c, &via, "GET", None).await;
    assert_eq!(get(&h, "sec-fetch-site"), Some("none"));

    // Межсайтовый инициатор, редирект внутри сайта цели: Lax на каждом шаге.
    let inner = format!("{a}/status/302?to=%2Fecho");
    let h = navigate(&c, &inner, "GET", Some(&b)).await;
    assert_eq!(get(&h, "sec-fetch-site"), Some("cross-site"));
    assert_eq!(get(&h, "cookie"), Some("lax=1; unspecified=1; none=1"));
}

/// `Set-Cookie` ответа навигации верхнего уровня принимается при любом
/// инициаторе (`ComputeSameSiteContextForResponse`: главный кадр —
/// включающий контекст).
#[tokio::test]
async fn set_cookie_accepted_from_cross_site_navigation() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let to = format!("{a}/cookie?set={}&to=%2Fecho", enc("fresh=1; SameSite=Strict"));
    navigate(&c, &to, "GET", Some(&format!("https://b.test:{port}"))).await;
    let target = untra_url::Url::parse(&format!("{a}/"));
    assert!(c.cookies().get_cookie_header(&target).contains("fresh=1"));
}

/// Небезопасный URL (`http` не на localhost): без `sec-fetch-*` и client
/// hints при любом инициаторе, `accept-encoding` без `br`/`zstd`; прочие
/// заголовки и порядок — как у localhost по `http` (потенциально надёжного:
/// всё, как у `https`).
#[tokio::test]
async fn insecure_url_has_no_fetch_metadata_or_client_hints() {
    let addr = http_server().await;
    let c = Client::builder(profile()).allow_private(true).resolve(resolve("plain.test", addr)).build().unwrap();
    let local = navigate(&c, &format!("http://127.0.0.1:{}/echo", addr.port()), "GET", None).await;
    assert!(local.iter().any(|(n, _)| n.starts_with("sec-ch-")), "{local:?}");
    assert!(local.iter().any(|(n, _)| n.starts_with("sec-fetch-")), "{local:?}");
    let secure_encoding = get(&local, "accept-encoding").unwrap();
    assert!(secure_encoding.contains("br") && secure_encoding.contains("zstd"));
    let url = format!("http://plain.test:{}/echo", addr.port());
    for initiator in [None, Some("http://other.test")] {
        let h = navigate(&c, &url, "GET", initiator).await;
        let expected: Vec<&str> =
            names(&local).into_iter().filter(|n| !n.starts_with("sec-ch-") && !n.starts_with("sec-fetch-")).collect();
        assert_eq!(names(&h), expected);
        assert_eq!(get(&h, "accept-encoding"), Some("gzip, deflate"));
        assert_eq!(get(&h, "upgrade-insecure-requests"), Some("1"));
    }
}

/// `referer` навигации — по политике (по умолчанию
/// `strict-origin-when-cross-origin`): тому же происхождению — URL документа
/// без фрагмента, другому — происхождение, на месте после `sec-fetch-dest`;
/// из адресной строки — нет. `Referrer-Policy` редиректа меняет политику.
#[tokio::test]
async fn referrer_follows_policy() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let doc = format!("{a}/doc?q#f");
    let policy = ReferrerPolicy::default();
    let bar = navigate(&c, &format!("{a}/echo"), "GET", None).await;
    assert_eq!(get(&bar, "referer"), None);

    let h = navigate_from(&c, &doc, &format!("{a}/echo"), "GET", policy).await;
    assert_eq!(get(&h, "referer"), Some(format!("{a}/doc?q").as_str()));
    let expected: Vec<&str> = names(&bar)
        .into_iter()
        .filter(|n| *n != "sec-fetch-user")
        .flat_map(|n| if n == "sec-fetch-dest" { vec![n, "referer"] } else { vec![n] })
        .collect();
    assert_eq!(names(&h), expected);

    let h = navigate_from(&c, &doc, &format!("{b}/echo"), "GET", policy).await;
    assert_eq!(get(&h, "referer"), Some(format!("{a}/").as_str()));
    let h = navigate_from(&c, &doc, &format!("{b}/echo"), "GET", ReferrerPolicy::UnsafeUrl).await;
    assert_eq!(get(&h, "referer"), Some(format!("{a}/doc?q").as_str()));
    let via = format!("{a}/status/302?to={}&rp=no-referrer", enc(&format!("{a}/echo")));
    let h = navigate_from(&c, &doc, &via, "GET", ReferrerPolicy::UnsafeUrl).await;
    assert_eq!(get(&h, "referer"), None);
}

/// `origin` — у небезопасного метода (у GET нет): происхождение инициатора
/// сразу после `user-agent` (Chromium `navigation_request.cc:389-440`
/// `AddAdditionalRequestHeaders`: UIR, UA, затем `Origin` через `SetHeader`;
/// эталон `form_post`); без тела (нет `content-type`) цепочка
/// `upgrade-insecure-requests`, `user-agent`, `origin`; `no-referrer` — `null`; 307 к другому
/// происхождению — `null`, 302 (POST → GET) — снят.
#[tokio::test]
async fn origin_for_unsafe_method() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let doc = format!("{a}/form");
    let policy = ReferrerPolicy::default();
    let h = navigate_from(&c, &doc, &format!("{a}/echo"), "GET", policy).await;
    assert_eq!(get(&h, "origin"), None);

    let h = navigate_from(&c, &doc, &format!("{b}/echo"), "POST", policy).await;
    assert_eq!(get(&h, "origin"), Some(a.as_str()));
    let n = names(&h);
    let at = n.iter().position(|n| *n == "upgrade-insecure-requests").unwrap();
    assert_eq!(&n[at..at + 3], ["upgrade-insecure-requests", "user-agent", "origin"], "{n:?}");
    assert_eq!(get(&h, "content-length"), Some("0"));

    let h = navigate_from(&c, &doc, &format!("{b}/echo"), "POST", ReferrerPolicy::NoReferrer).await;
    assert_eq!(get(&h, "origin"), Some("null"));
    assert_eq!(get(&h, "referer"), None);

    let to_b = |code: u16| format!("{a}/status/{code}?to={}", enc(&format!("{b}/echo")));
    let h = navigate_from(&c, &doc, &to_b(307), "POST", policy).await;
    assert_eq!(get(&h, "origin"), Some("null"));
    let h = navigate_from(&c, &doc, &to_b(302), "POST", policy).await;
    assert_eq!(get(&h, "origin"), None);
    let same = format!("{a}/status/307?to=%2Fecho");
    let h = navigate_from(&c, &doc, &same, "POST", policy).await;
    assert_eq!(get(&h, "origin"), Some(a.as_str()));
}

/// `content-type` тела навигации: сразу за `upgrade-insecure-requests` (заголовок
/// Blink: `form_submission.cc:337-349`, `frame_loader.cc:1932`), перед `user-agent`
/// и `origin` (`navigation_request.cc:389-440`; эталон `form_post`); 307 сохраняет, 302 (POST → GET) снимает, у GET
/// не посылается.
#[tokio::test]
async fn content_type_of_post_navigation() {
    let (c, port) = h2().await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let form = "application/x-www-form-urlencoded";
    let post = |url: String, method: &str| {
        let mut req = FetchRequest::navigate(url);
        req.method = method.into();
        req.body = (method != "GET").then(|| b"q=1".to_vec());
        req.navigation_initiator = Some(a.clone());
        req.navigation_referrer = Some(format!("{a}/form"));
        req.navigation_content_type = Some(form.into());
        req
    };
    let c = &c;
    let send = move |req| async move { echoed_headers(&text(&c.fetch(req).await.unwrap())) };

    let h = send(post(format!("{b}/echo"), "POST")).await;
    assert_eq!(get(&h, "content-type"), Some(form));
    assert_eq!(get(&h, "content-length"), Some("3"));
    let n = names(&h);
    let at = n.iter().position(|n| *n == "upgrade-insecure-requests").unwrap();
    assert_eq!(&n[at..at + 4], ["upgrade-insecure-requests", "content-type", "user-agent", "origin"], "{n:?}");

    let to_b = |code: u16| format!("{a}/status/{code}?to={}", enc(&format!("{b}/echo")));
    let h = send(post(to_b(307), "POST")).await;
    assert_eq!(get(&h, "content-type"), Some(form));
    let h = send(post(to_b(302), "POST")).await;
    assert_eq!(get(&h, "content-type"), None);
    assert_eq!(get(&h, "content-length"), None);
    let h = send(post(format!("{b}/echo"), "GET")).await;
    assert_eq!(get(&h, "content-type"), None);
}

/// HTTP/1.1 по небезопасному URL: `Origin` и `Referer` с написанием Chrome,
/// без client hints.
#[tokio::test]
async fn http1_origin_and_referer() {
    let addr = raw_server().await;
    let c = Client::builder(profile()).allow_private(true).resolve(resolve("plain.test", addr)).build().unwrap();
    let doc = format!("http://plain.test:{}/form", addr.port());
    let mut req = FetchRequest::navigate(format!("http://plain.test:{}/", addr.port()));
    req.method = "POST".into();
    req.navigation_initiator = Some(format!("http://plain.test:{}", addr.port()));
    req.navigation_referrer = Some(doc.clone());
    req.navigation_content_type = Some("text/plain".into());
    let head = text(&c.fetch(req).await.unwrap());
    let lines: Vec<&str> = head.lines().collect();
    assert!(lines.contains(&format!("Origin: http://plain.test:{}", addr.port()).as_str()), "{head}");
    assert!(lines.contains(&format!("Referer: {doc}").as_str()), "{head}");
    assert!(lines.contains(&"Content-Length: 0"), "{head}");
    assert!(lines.contains(&"Content-Type: text/plain"), "{head}");
    assert!(lines.iter().all(|l| !l.to_ascii_lowercase().starts_with("sec-")), "{head}");
}

/// Заголовки сессии отладчика в HTTP/1.1 уходят в заданном написании, в блоке после `User-Agent` и до `Accept`;
/// одноимённый `accept-language` переезжает в этот блок. Без них запрос прежний.
#[tokio::test]
async fn http1_extra_headers_keep_case_and_place() {
    let addr = raw_server().await;
    let c = Client::builder(profile()).allow_private(true).resolve(resolve("plain.test", addr)).build().unwrap();
    let url = format!("http://plain.test:{}/", addr.port());
    let base = text(&c.fetch(FetchRequest::navigate(url.clone())).await.unwrap());
    let same = text(&c.fetch(FetchRequest { extra_headers: Vec::new(), ..FetchRequest::navigate(url.clone()) }).await.unwrap());
    assert_eq!(base, same);
    let extra = vec![
        ("X-Extra".to_string(), "one".to_string()),
        ("accept-language".to_string(), "xx".to_string()),
        ("X-B".to_string(), "two".to_string()),
    ];
    let head = text(&c.fetch(FetchRequest { extra_headers: extra, ..FetchRequest::navigate(url) }).await.unwrap());
    let lines: Vec<&str> = head.lines().collect();
    let at = |l: &str| lines.iter().position(|x| *x == l).unwrap_or_else(|| panic!("нет {l}: {head}"));
    let (b, e, a) = (at("X-B: two"), at("X-Extra: one"), at("accept-language: xx"));
    assert!(b < e && e < a, "{head}");
    let ua = lines.iter().position(|l| l.starts_with("User-Agent:")).unwrap();
    let accept = lines.iter().position(|l| l.starts_with("Accept:")).unwrap();
    assert!(ua < b && a < accept, "{head}");
    assert!(lines.iter().all(|l| !l.starts_with("Accept-Language:")), "{head}");
}

/// Редирект с надёжного адреса на ненадёжный снимает у заголовков сессии `sec-ch-*` и `sec-fetch-*`
/// (`MaybeRemoveSecHeaders`), прямой запрос на ненадёжный — нет. Навигация снята у Chrome 157, подресурс — по его коду.
#[tokio::test]
async fn session_sec_headers_removed_on_downgrade() {
    let tls = tls();
    let secure = https_server(tls.acceptor).await;
    let plain = http_server().await;
    let c = Client::builder(profile())
        .ca_pem(tls.ca_pem.into_bytes())
        .allow_private(true)
        .resolve(resolve("a.test", secure))
        .resolve(resolve("plain.test", plain))
        .build()
        .unwrap();
    let direct = format!("http://plain.test:{}/echo", plain.port());
    let downgrade = format!("https://a.test:{}/status/302?to={}", secure.port(), enc(&direct));
    let image = |url: &str| {
        FetchRequest::subresource(
            url,
            untra_net::Subresource {
                destination: untra_net::Destination::Image,
                mode: untra_net::RequestMode::NoCors,
                credentials: untra_net::Credentials::Include,
                initiator: "http://doc.test".into(),
                referrer: None,
                referrer_policy: ReferrerPolicy::default(),
                async_or_defer: false,
                synchronous: false,
                headers: Vec::new(),
                redirect: untra_net::RedirectMode::Follow,
                source: untra_net::RequestSource::Fetch,
                use_cors_preflight: false,
            },
        )
    };
    let extra: Vec<(String, String)> = ["Sec-Fetch-Foo", "Sec-Fetch-Mode", "Sec-Fetch-Site", "X-S"].map(|n| (n.into(), "v".into())).to_vec();
    for kind in [FetchRequest::navigate("").kind, image("").kind] {
        for (url, want) in [(&direct, vec!["sec-fetch-foo", "sec-fetch-mode", "sec-fetch-site", "x-s"]), (&downgrade, vec!["x-s"])] {
            let r = c
                .fetch(FetchRequest { kind: kind.clone(), extra_headers: extra.clone(), ..FetchRequest::navigate(url.clone()) })
                .await
                .unwrap();
            let sent = echoed_headers(&text(&r));
            let mut own: Vec<&str> = names(&sent).into_iter().filter(|n| n.starts_with("sec-") || *n == "x-s").collect();
            own.sort_unstable();
            assert_eq!(own, want, "{kind:?} {url}");
        }
    }
}
