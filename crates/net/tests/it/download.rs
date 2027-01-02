//! Запрос загрузки по ссылке с `download` ([`FetchRequest::download`]; `RenderFrameHostImpl::DownloadURL`) против своих
//! серверов на 127.0.0.1: заголовки и их порядок, cookies, перенаправления своего и чужого источника.

use crate::common;

use common::*;
use untra_net::{Client, FetchRequest, FetchStream, NetError, ResolveOverride};

/// Клиент с HTTPS-сервером под именами `a.test` и `b.test` и cookie каждого; `a.test` с портом.
async fn h2() -> (Client, String, String) {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let mut b = Client::builder(profile()).ca_pem(tls.ca_pem.into_bytes()).allow_private(true);
    for h in ["a.test", "b.test"] {
        b = b.resolve(format!("{h}:{}:{}", addr.port(), addr.ip()).parse::<ResolveOverride>().unwrap());
    }
    let c = b.build().unwrap();
    let (a, b) = (format!("https://a.test:{}", addr.port()), format!("https://b.test:{}", addr.port()));
    for o in [&a, &b] {
        c.cookies().set_cookie("strict=1; SameSite=Strict", &untra_url::Url::parse(&format!("{o}/")));
    }
    (c, a, b)
}

/// Загрузка `url` со страницы `origin`/page.
fn download(origin: &str, url: &str) -> FetchRequest {
    let mut r = FetchRequest::download(url);
    r.navigation_initiator = Some(origin.into());
    r.navigation_referrer = Some(format!("{origin}/page"));
    r
}

async fn text(s: &mut FetchStream) -> String {
    let mut all = Vec::new();
    while let Some(chunk) = s.body.next().await {
        all.extend(chunk.unwrap());
    }
    String::from_utf8(all).unwrap()
}

fn names(h: &[(String, String)]) -> Vec<&str> {
    h.iter().map(|(n, _)| n.as_str()).collect()
}

fn get<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    h.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

/// Значения — съёмка Chrome 157 (`sec-fetch-*`, `referer`; нет `accept`, `upgrade-insecure-requests`, `origin` и
/// `sec-fetch-user` даже при активации). Порядок — сетевой стек: `SetFetchMetadataHeaders`, затем
/// `URLRequestHttpJob::Start` (url_request_http_job.cc:479-486, 743-758).
#[tokio::test]
async fn headers_of_a_download() {
    let (c, a, _) = h2().await;
    for activation in [false, true] {
        let mut r = download(&a, &format!("{a}/echo"));
        r.user_activation = activation;
        let h = echoed_headers(&text(&mut c.fetch_stream(r).await.unwrap()).await);
        let shown: Vec<_> = names(&h).into_iter().filter(|n| *n != "priority").collect();
        let order =
            ["sec-fetch-site", "sec-fetch-mode", "sec-fetch-dest", "referer", "user-agent", "accept-encoding", "accept-language", "cookie"];
        assert_eq!(shown, order);
        assert_eq!(get(&h, "sec-fetch-site"), Some("same-origin"));
        assert_eq!(get(&h, "sec-fetch-mode"), Some("navigate"));
        assert_eq!(get(&h, "sec-fetch-dest"), Some("empty"));
        assert_eq!(get(&h, "referer"), Some(format!("{a}/page").as_str()));
        assert_eq!(get(&h, "user-agent"), Some(profile().net.user_agent.as_str()));
        assert_eq!(get(&h, "cookie"), Some("strict=1"));
    }
}

/// HTTP/1.1: тот же порядок после `Host` и `Connection`, написание имён — как у навигации.
#[tokio::test]
async fn http1_headers_of_a_download() {
    let origin = format!("http://{}", raw_server().await);
    let c = Client::builder(profile()).allow_private(true).build().unwrap();
    let sent = text(&mut c.fetch_stream(download(&origin, &format!("{origin}/f"))).await.unwrap()).await;
    let shown: Vec<_> = sent.lines().skip(1).filter_map(|l| l.split_once(": ")).map(|(n, _)| n).collect();
    let order = [
        "Host",
        "Connection",
        "Sec-Fetch-Site",
        "Sec-Fetch-Mode",
        "Sec-Fetch-Dest",
        "Referer",
        "User-Agent",
        "Accept-Encoding",
        "Accept-Language",
    ];
    assert_eq!(shown, order);
}

/// Перенаправление на свой источник исполняется с теми же заголовками.
#[tokio::test]
async fn own_redirect_is_followed() {
    let (c, a, _) = h2().await;
    let mut s = c.fetch_stream(download(&a, &format!("{a}/chain/2"))).await.unwrap();
    assert_eq!((s.status, s.url.as_str(), s.redirects.len()), (200, format!("{a}/chain/0").as_str(), 2));
    assert_eq!(s.cross_origin_redirect(), None);
    let h = echoed_headers(&text(&mut s).await);
    assert_eq!(get(&h, "sec-fetch-dest"), Some("empty"));
    assert_eq!(get(&h, "sec-fetch-site"), Some("same-origin"));
    assert_eq!(get(&h, "accept"), None);
}

/// На чужом источнике запрос останавливается (`RedirectMode::kManual`): ответ — само перенаправление, чужой сервер
/// запроса не видит. И после своего шага.
#[tokio::test]
async fn stops_at_another_origin() {
    let (c, a, _) = h2().await;
    // Порт мёртвый: запрос к нему кончился бы ошибкой.
    let dead = DeadPort::new();
    let target = format!("http://127.0.0.1:{}/page", dead.port());
    let to: String = url::form_urlencoded::byte_serialize(target.as_bytes()).collect();
    let first = format!("{a}/status/302?to={to}");
    let s = c.fetch_stream(download(&a, &first)).await.unwrap();
    assert_eq!((s.status, s.url.as_str(), s.cross_origin_redirect()), (302, first.as_str(), Some(target.as_str())));
    let own: String = url::form_urlencoded::byte_serialize(format!("/status/307?to={to}").as_bytes()).collect();
    let s = c.fetch_stream(download(&a, &format!("{a}/status/302?to={own}"))).await.unwrap();
    assert_eq!((s.status, s.redirects.len(), s.cross_origin_redirect()), (307, 2, Some(target.as_str())));
}

/// Навигация чужое перенаправление исполняет сама: признака нет.
#[tokio::test]
async fn navigation_follows_to_another_origin() {
    let (c, a, b) = h2().await;
    let to: String = url::form_urlencoded::byte_serialize(format!("{b}/echo").as_bytes()).collect();
    let s = c.fetch_stream(FetchRequest::navigate(format!("{a}/status/302?to={to}"))).await.unwrap();
    assert_eq!((s.status, s.url.as_str(), s.cross_origin_redirect()), (200, format!("{b}/echo").as_str(), None));
}

/// Срок и предел тела клиента на загрузку не действуют: у навигации того же клиента — действуют.
#[tokio::test]
async fn no_deadline_and_no_body_limit() {
    let origin = format!("http://{}", raw_server().await);
    let url = format!("{origin}/f");
    let client = || Client::builder(profile()).allow_private(true);
    // Нулевой срок истекает на первом же ожидании сети.
    let c = client().timeout(std::time::Duration::ZERO).build().unwrap();
    assert_eq!(c.fetch_stream(FetchRequest::navigate(&url)).await.err(), Some(NetError::Timeout));
    assert_eq!(c.fetch_stream(download(&origin, &url)).await.unwrap().status, 200);
    let c = client().max_body_bytes(4).build().unwrap();
    assert_eq!(c.fetch(FetchRequest::navigate(&url)).await.err(), Some(NetError::BodyTooLarge(4)));
    assert!(text(&mut c.fetch_stream(download(&origin, &url)).await.unwrap()).await.starts_with("GET /f "));
}
