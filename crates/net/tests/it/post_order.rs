//! Порядок заголовков POST-навигации (эталон `form_post`/`form_redirect`):
//! `content-type` ставит Blink вместе с `upgrade-insecure-requests`, `origin` —
//! браузерный процесс после `user-agent` (`AddAdditionalRequestHeaders`). У повторной
//! отправки из истории `content-type` ставит тоже он, последним
//! (`navigation_request.cc:2117-2132`; съёмка Chrome 157 linux, h1 и h2).

use crate::common;

use common::*;
use untra_net::{Client, FetchRequest, ResolveOverride};

fn resolve(host: &str, addr: std::net::SocketAddr) -> ResolveOverride {
    format!("{host}:{}:{}", addr.port(), addr.ip()).parse().unwrap()
}

const FORM: &str = "application/x-www-form-urlencoded";
const CHAIN: [&str; 5] = ["upgrade-insecure-requests", "content-type", "user-agent", "origin", "accept"];

fn post(url: String, origin: &str) -> FetchRequest {
    let mut req = FetchRequest::navigate(url);
    req.method = "POST".into();
    req.body = Some(b"a=1".to_vec());
    req.navigation_initiator = Some(origin.into());
    req.navigation_referrer = Some(format!("{origin}/form"));
    req.navigation_content_type = Some(FORM.into());
    req.user_activation = true;
    req
}

fn has_chain(n: &[&str]) -> bool {
    n.windows(CHAIN.len()).any(|w| w == CHAIN)
}

#[tokio::test]
async fn post_navigation_order_h2() {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let c = Client::builder(profile())
        .ca_pem(tls.ca_pem.into_bytes())
        .allow_private(true)
        .resolve(resolve("a.test", addr))
        .build()
        .unwrap();
    let a = format!("https://a.test:{}", addr.port());

    let r = c.fetch(post(format!("{a}/echo"), &a)).await.unwrap();
    let h = echoed_headers(&String::from_utf8_lossy(&r.body));
    let n: Vec<&str> = h.iter().map(|(n, _)| n.as_str()).collect();
    assert!(has_chain(&n), "{n:?}");
    assert_eq!(n.iter().position(|x| *x == "sec-ch-ua").map(|i| i < 12), Some(true), "{n:?}");

    // 302 после POST: GET без тела, `origin` и `content-type` сняты.
    let to = format!("{a}/status/302?to=%2Fecho");
    let r = c.fetch(post(to, &a)).await.unwrap();
    let h = echoed_headers(&String::from_utf8_lossy(&r.body));
    let n: Vec<&str> = h.iter().map(|(n, _)| n.as_str()).collect();
    assert!(!n.contains(&"origin") && !n.contains(&"content-type") && !n.contains(&"content-length"), "{n:?}");
    let at = n.iter().position(|x| *x == "upgrade-insecure-requests").unwrap();
    assert_eq!(&n[at..at + 3], ["upgrade-insecure-requests", "user-agent", "accept"], "{n:?}");
}

#[tokio::test]
async fn post_navigation_order_h1() {
    let addr = raw_server().await;
    let c = Client::builder(profile())
        .allow_private(true)
        .resolve(resolve("plain.test", addr))
        .build()
        .unwrap();
    let o = format!("http://plain.test:{}", addr.port());
    let r = c.fetch(post(format!("{o}/"), &o)).await.unwrap();
    let head = String::from_utf8_lossy(&r.body).to_string();
    let n: Vec<String> = head.lines().filter_map(|l| l.split_once(':')).map(|(n, _)| n.to_ascii_lowercase()).collect();
    let n: Vec<&str> = n.iter().map(String::as_str).collect();
    assert!(has_chain(&n), "{head}");
}

const RESUBMIT: [&str; 5] = ["upgrade-insecure-requests", "user-agent", "origin", "content-type", "accept"];

fn resubmit(url: String, origin: &str) -> FetchRequest {
    let mut req = post(url, origin);
    req.navigation_content_type_from_history = true;
    req
}

async fn echo(c: &Client, req: FetchRequest) -> (String, Vec<(String, String)>) {
    let r = c.fetch(req).await.unwrap();
    let body = String::from_utf8_lossy(&r.body).into_owned();
    let h = echoed_headers(&body).into_iter().map(|(n, v)| (n.to_ascii_lowercase(), v)).collect();
    (body, h)
}

fn names(h: &[(String, String)]) -> Vec<&str> {
    h.iter().map(|(n, _)| n.as_str()).collect()
}

fn value<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    h.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

/// Первый запрос, редиректы к тому же и к другому происхождению `b`, заголовок сессии.
async fn resubmit_cases(c: &Client, a: &str, b: &str) {
    let (body, h) = echo(c, resubmit(format!("{a}/echo"), a)).await;
    let n = names(&h);
    assert!(n.windows(5).any(|w| w == RESUBMIT), "{n:?}");
    assert!(body.contains("body: a=1"), "{body}");
    // Прочие заголовки и значения — как у отправки формы.
    let (_, form) = echo(c, post(format!("{a}/echo"), a)).await;
    assert!(has_chain(&names(&form)), "{form:?}");
    let rest = |h: &[(String, String)]| h.iter().filter(|(n, _)| n != "content-type").cloned().collect::<Vec<_>>();
    assert_eq!(rest(&h), rest(&form));
    assert_eq!(value(&h, "content-type"), Some(FORM));

    for code in [307, 308] {
        for (to, origin) in [("/echo".to_string(), a), (format!("{b}/echo"), "null")] {
            let to: String = url::form_urlencoded::byte_serialize(to.as_bytes()).collect();
            let url = format!("{a}/status/{code}?to={to}");
            let (body, h) = echo(c, resubmit(url.clone(), a)).await;
            let n = names(&h);
            assert!(n.windows(5).any(|w| w == RESUBMIT), "{code} {origin}: {n:?}");
            assert_eq!(value(&h, "origin"), Some(origin), "{code}");
            assert!(body.contains("method: POST") && body.contains("body: a=1"), "{body}");
            // Подсказки шага после редиректа — за `sec-fetch-dest`, тип тела их не сдвигает.
            let at = |x: &str| n.iter().position(|m| *m == x);
            assert!(at("sec-fetch-dest").unwrap() < at("sec-ch-ua").unwrap(), "{n:?}");
            let (_, form) = echo(c, post(url, a)).await;
            assert!(has_chain(&names(&form)), "{code} {origin}: {form:?}");
        }
    }
    for code in [302, 303] {
        let (body, h) = echo(c, resubmit(format!("{a}/status/{code}?to=%2Fecho"), a)).await;
        let n = names(&h);
        assert!(body.contains("method: GET"), "{body}");
        assert!(!n.contains(&"origin") && !n.contains(&"content-type"), "{code}: {n:?}");
    }

    let mut req = resubmit(format!("{a}/echo"), a);
    req.extra_headers = vec![("X-Extra".into(), "1".into())];
    let (_, h) = echo(c, req).await;
    let n = names(&h);
    let tail = ["user-agent", "origin", "content-type", "x-extra", "accept"];
    assert!(n.windows(5).any(|w| w == tail), "{n:?}");
}

#[tokio::test]
async fn resubmit_from_history_order_h2() {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let c = Client::builder(profile())
        .ca_pem(tls.ca_pem.into_bytes())
        .allow_private(true)
        .resolve(resolve("a.test", addr))
        .resolve(resolve("b.test", addr))
        .build()
        .unwrap();
    let port = addr.port();
    let a = format!("https://a.test:{port}");
    let (body, _) = echo(&c, resubmit(format!("{a}/echo"), &a)).await;
    assert!(body.starts_with("version: HTTP/2.0"), "{body}");
    resubmit_cases(&c, &a, &format!("https://b.test:{port}")).await;
}

#[tokio::test]
async fn resubmit_from_history_order_h1() {
    let (a, b) = (http_server().await, http_server().await);
    let c = Client::builder(profile()).allow_private(true).build().unwrap();
    resubmit_cases(&c, &format!("http://{a}"), &format!("http://{b}")).await;
}

/// Признак без типа тела и у `GET` ничего не добавляет.
#[tokio::test]
async fn resubmit_flag_without_body_type() {
    let a = format!("http://{}", http_server().await);
    let c = Client::builder(profile()).allow_private(true).build().unwrap();
    let mut req = FetchRequest::navigate(format!("{a}/echo"));
    let (_, plain) = echo(&c, req.clone()).await;
    req.navigation_content_type_from_history = true;
    assert_eq!(echo(&c, req).await.1, plain);
}
