//! Cookies клиента против своего сервера на 127.0.0.1: кадры, `Clear-Site-Data`, срок по `Date`.

use crate::common;

use std::time::{SystemTime, UNIX_EPOCH};

use common::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use untra_net::{
    Client, Credentials, Destination, DocumentScope, FetchRequest, RedirectMode, ReferrerPolicy, RequestMode, RequestSource,
    ResolveOverride, Subresource, WebSocketRequest,
    cookies::{CookiePartitionKey, PartitionNonce, SameSiteContext},
};

/// Сервер, отвечающий на голову запроса (строчными) строками `reply` как есть.
async fn raw_server(reply: impl Fn(&str) -> String + Send + Sync + 'static) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = l.accept().await {
            let (mut head, mut b) = (Vec::new(), [0u8; 1]);
            while !head.ends_with(b"\r\n\r\n") && tcp.read(&mut b).await.unwrap_or(0) > 0 {
                head.push(b[0]);
            }
            let r = reply(&String::from_utf8_lossy(&head).to_lowercase());
            let _ = tcp.write_all(r.as_bytes()).await;
        }
    });
    port
}

/// Ответ `status` без тела с заголовками `headers`.
fn answer(status: &str, headers: &[&str]) -> String {
    let lines: String = headers.iter().map(|h| format!("{h}\r\n")).collect();
    format!("HTTP/1.1 {status}\r\n{lines}Content-Length: 0\r\nConnection: close\r\n\r\n")
}

fn client(port: u16) -> Client {
    let mut b = Client::builder(profile()).allow_private(true);
    for host in ["shop.localhost", "m.shop.localhost", "shop.test"] {
        b = b.resolve(format!("{host}:{port}:127.0.0.1").parse::<ResolveOverride>().unwrap());
    }
    b.build().unwrap()
}

fn url(s: &str) -> untra_url::Url {
    untra_url::Url::parse(s)
}

/// Имена всех cookies хранилища по алфавиту.
fn names(c: &Client) -> Vec<String> {
    let mut v: Vec<String> = c.cookies().get_all_cookies().into_iter().map(|c| c.name).collect();
    v.sort();
    v
}

/// Скрипт документа `doc` под верхним уровнем `top`.
fn script(target: &str, doc: &str, top: &str, credentials: Credentials) -> FetchRequest {
    let mut r = FetchRequest::subresource(
        target,
        Subresource {
            destination: Destination::Script,
            mode: RequestMode::NoCors,
            credentials,
            initiator: doc.into(),
            referrer: None,
            referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
            async_or_defer: false,
            synchronous: false,
            headers: Vec::new(),
            redirect: RedirectMode::Follow,
            source: RequestSource::Fetch,
            use_cors_preflight: false,
        },
    );
    r.top_frame = Some(top.into());
    r
}

fn frame(doc: &url::Url, ancestors: &[&str], opaque_top: Option<PartitionNonce>) -> DocumentScope {
    let ancestors: Vec<String> = ancestors.iter().map(|a| a.to_string()).collect();
    DocumentScope::frame(doc, &ancestors, opaque_top).unwrap()
}

/// `ComputeSameSiteContextForScriptGet`: межсайтовому кадру видны только `SameSite=None`, кадру
/// своего сайта — все; межсайтовый предок посередине делает кадр межсайтовым.
#[test]
fn document_cookie_of_a_frame_follows_same_site() {
    let c = client(1);
    let doc = url::Url::parse("https://www.shop.test/x").unwrap();
    for line in ["none=1; SameSite=None; Secure", "bare=1", "lax=1; SameSite=Lax", "strict=1; SameSite=Strict"] {
        c.set_document_cookie(&doc, line).unwrap();
    }
    let all = "none=1; bare=1; lax=1; strict=1";
    for (ancestors, want) in [
        (&[][..], all),
        (&["https://shop.test"], all),
        (&["https://a.shop.test", "https://shop.test"], all),
        (&["https://press.test"], "none=1"),
        (&["http://shop.test"], "none=1"),
        (&["https://press.test", "https://shop.test"], "none=1"),
        (&["https://shop.test", "https://press.test"], "none=1"),
        (&["null"], "none=1"),
    ] {
        assert_eq!(c.document_cookies_in(&doc, &frame(&doc, ancestors, None)), want, "{ancestors:?}");
    }
    assert!(DocumentScope::frame(&doc, &["x y".into()], None).is_err());
}

/// `ComputeSameSiteContextForScriptSet`: межсайтовый кадр ставит только `SameSite=None` и не
/// заменяет прочими уже стоящие.
#[test]
fn cross_site_frame_sets_only_same_site_none() {
    let c = client(1);
    let doc = url::Url::parse("https://shop.test/x").unwrap();
    c.set_document_cookie(&doc, "keep=1").unwrap();
    let cross = frame(&doc, &["https://press.test"], None);
    for line in [
        "none=1; SameSite=None; Secure",
        "keep=2",
        "keep=; Max-Age=0",
        "lax=1; SameSite=Lax",
        "strict=1; SameSite=Strict",
        "odd=1; SameSite=odd",
        "last=1; SameSite=None; Secure; SameSite=Lax",
    ] {
        c.set_document_cookie_in(&doc, &cross, line).unwrap();
    }
    assert_eq!(c.document_cookies(&doc), "keep=1; none=1");
    c.set_document_cookie_in(&doc, &frame(&doc, &["https://shop.test"], None), "lax=1; SameSite=Lax").unwrap();
    assert_eq!(c.document_cookies(&doc), "keep=1; none=1; lax=1");
}

/// Раздел кадра — сайт верхнего уровня и межсайтовый предок; непрозрачный верхний уровень
/// различается тождеством.
#[test]
fn document_cookie_of_a_frame_uses_its_partition() {
    let c = client(1);
    let doc = url::Url::parse("https://shop.test/x").unwrap();
    let (mine, other) = (PartitionNonce::new(), PartitionNonce::new());
    let scopes = [
        frame(&doc, &[], None),
        frame(&doc, &["https://press.test"], None),
        frame(&doc, &["https://news.test"], None),
        frame(&doc, &["https://press.test", "https://shop.test"], None),
        frame(&doc, &["null"], Some(mine)),
        frame(&doc, &["null"], Some(other)),
    ];
    for (i, scope) in scopes.iter().enumerate() {
        c.set_document_cookie_in(&doc, scope, &format!("id={i}; SameSite=None; Secure; Partitioned")).unwrap();
    }
    for (i, scope) in scopes.iter().enumerate() {
        assert_eq!(c.document_cookies_in(&doc, scope), format!("id={i}"));
    }
    // Тот же раздел, что у запросов: ответ и скрипт говорят об одной cookie.
    let key = CookiePartitionKey::new("https://press.test", true);
    let header = |key| c.cookies().get_cookie_header_partitioned(&url(doc.as_str()), SameSiteContext::CrossSite, key);
    assert_eq!(header(Some(&key)), "id=1");
    // Документ в кадре своего сайта — в том же разделе, что и верхний уровень.
    assert_eq!(c.document_cookies_in(&doc, &frame(&doc, &["https://www.shop.test"], None)), "id=0");
}

/// Cookies сайта `shop.localhost` и соседей для проверки области удаления.
fn stock(c: &Client) {
    let shop = url("https://shop.localhost/");
    let own = CookiePartitionKey::new("http://shop.localhost", false);
    let other = CookiePartitionKey::new("https://press.test", true);
    let jar = c.cookies();
    jar.set_cookie("host=1; Secure; HttpOnly; Path=/deep", &shop);
    jar.set_cookie("wide=1; Domain=shop.localhost", &shop);
    jar.set_cookie("sub=1", &url("https://m.shop.localhost/"));
    jar.set_cookie("next=1", &url("https://next.localhost/"));
    jar.set_cookie_partitioned("own=1; Secure; Partitioned", &shop, Some(&own));
    jar.set_cookie_partitioned("other=1; Secure; Partitioned", &shop, Some(&other));
}

/// `ClearSiteDataHandler`: `"cookies"` и `"*"` убирают cookies регистрируемого домена ответа —
/// неразделённые и своего раздела; `Set-Cookie` того же ответа не сохраняется.
#[tokio::test]
async fn clear_site_data_removes_the_cookies_of_the_site() {
    let port = raw_server(|head| {
        let csd = match head.split(' ').nth(1).unwrap() {
            "/cookies" => "Clear-Site-Data: \"cache\", \"cookies\"",
            "/all" => "Clear-Site-Data: \"*\"",
            "/case" => "Clear-Site-Data: \"Cookies\", cookies",
            _ => "Clear-Site-Data: \"storage\", \"cache\"",
        };
        answer("200 OK", &[csd, "Set-Cookie: fresh=1"])
    })
    .await;
    let rest = ["fresh", "host", "next", "other", "own", "sub", "wide"];
    for (path, want) in
        [("cookies", &["next", "other"][..]), ("all", &["next", "other"]), ("case", &rest), ("storage", &rest)]
    {
        let c = client(port);
        stock(&c);
        c.fetch(FetchRequest::navigate(format!("http://m.shop.localhost:{port}/{path}"))).await.unwrap();
        assert_eq!(names(&c), want, "{path}");
    }
}

/// Условия удаления: надёжный URL и учётные данные; третья сторона удаляет тоже. `Set-Cookie` не
/// сохраняется и там, где удаления нет.
#[tokio::test]
async fn clear_site_data_needs_a_trustworthy_url_and_credentials() {
    let sets = ["Set-Cookie: fresh=1", "Set-Cookie: free=1; SameSite=None; Secure"];
    let port = raw_server(move |_| answer("200 OK", &["Clear-Site-Data: \"cookies\"", sets[0], sets[1]])).await;
    let c = client(port);
    c.cookies().set_cookie("keep=1", &url("http://shop.test/"));
    c.fetch(FetchRequest::navigate(format!("http://shop.test:{port}/"))).await.unwrap();
    assert_eq!(names(&c), ["keep"]);

    let target = format!("http://shop.localhost:{port}/a.js");
    let c = client(port);
    stock(&c);
    c.fetch(script(&target, "https://press.test", "https://press.test", Credentials::Omit)).await.unwrap();
    assert_eq!(names(&c), ["host", "next", "other", "own", "sub", "wide"]);
    c.fetch(script(&target, "https://press.test", "https://press.test", Credentials::Include)).await.unwrap();
    assert_eq!(names(&c), ["next", "own"]);
}

/// Ответ 401, за которым идёт повтор с учёткой, и отказ рукопожатия WebSocket: `Set-Cookie` рядом
/// с `Clear-Site-Data` не сохраняется; удаляет cookies только первый.
#[tokio::test]
async fn clear_site_data_of_401_and_websocket() {
    let port = raw_server(|head| {
        if head.contains("authorization:") {
            return answer("200 OK", &["Set-Cookie: last=1"]);
        }
        let (csd, set) = ("Clear-Site-Data: \"cookies\"", "Set-Cookie: fresh=1");
        if head.contains("sec-websocket-key:") {
            answer("403 Forbidden", &[csd, set])
        } else {
            answer("401 Unauthorized", &["WWW-Authenticate: Basic realm=\"x\"", csd, set])
        }
    })
    .await;
    let c = client(port);
    c.cookies().set_cookie("old=1", &url("http://shop.localhost/"));
    c.fetch(FetchRequest::navigate(format!("http://u:p@shop.localhost:{port}/"))).await.unwrap();
    assert_eq!(names(&c), ["last"]);
    let site = format!("http://shop.localhost:{port}");
    let ws = WebSocketRequest {
        url: format!("ws://shop.localhost:{port}/"),
        origin: site.clone(),
        top_frame: Some(site),
        protocols: Vec::new(),
        opaque_top_level: None,
        extra_headers: Vec::new(),
        agent: None,
    };
    assert!(c.websocket(ws).await.is_err());
    assert_eq!(names(&c), ["last"]);
}

/// `CanonicalCookie::ParseExpiration`: `Expires` сдвигается на отставание часов сервера по `Date`
/// ответа; `Max-Age` — нет; без `Date` и с неразборчивым `Date` поправки нет.
#[tokio::test]
async fn expires_is_corrected_by_the_date_of_the_response() {
    // 2020-09-13 12:26:40 и на 1000 с позже.
    let expires = "Set-Cookie: e=1; Expires=Sun, 13 Sep 2020 12:43:20 GMT";
    let port = raw_server(move |head| match head.split(' ').nth(1).unwrap() {
        "/date" => answer("200 OK", &["Date: Sun, 13 Sep 2020 12:26:40 GMT", expires, "Set-Cookie: m=1; Max-Age=50"]),
        "/none" => answer("200 OK", &[expires]),
        _ => answer("200 OK", &["Date: yesterday", expires]),
    })
    .await;
    let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()).unwrap();
    let c = client(port);
    c.fetch(FetchRequest::navigate(format!("http://shop.localhost:{port}/date"))).await.unwrap();
    let left = |name: &str| {
        let all = c.cookies().get_all_cookies();
        all.iter().find(|c| c.name == name).map(|c| c.expires.unwrap() - now)
    };
    assert!((1000..1030).contains(&left("e").unwrap()), "{:?}", left("e"));
    assert!((50..80).contains(&left("m").unwrap()), "{:?}", left("m"));
    for path in ["none", "bad"] {
        let c = client(port);
        c.fetch(FetchRequest::navigate(format!("http://shop.localhost:{port}/{path}"))).await.unwrap();
        assert!(names(&c).is_empty(), "{path}");
    }
}
