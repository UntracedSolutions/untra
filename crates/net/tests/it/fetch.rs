//! Клиент против своих серверов на 127.0.0.1.

use crate::common;

use std::{collections::HashMap, net::SocketAddr};

use common::*;
use untra_net::{Client, ClientBuilder, Credentials, Destination, FetchRequest, MAX_REDIRECTS, NetError, ProxyBypassRules, RedirectMode, ReferrerPolicy, RequestMode, RequestSource, ResolveOverride, Subresource};

fn builder() -> ClientBuilder {
    Client::builder(profile())
}

fn resolve(host: &str, addr: SocketAddr) -> ResolveOverride {
    format!("{host}:{}:{}", addr.port(), addr.ip()).parse().unwrap()
}

fn text(r: &untra_net::FetchResponse) -> String {
    String::from_utf8(r.body.clone()).unwrap()
}

/// Ожидаемые заголовки навигации из профиля-примера, по порядку.
fn expected_navigation() -> Vec<(String, String)> {
    let p = profile();
    let d = |n: &str| -> String {
        match n {
            "sec-ch-ua" => untra_profile::derive::sec_ch_ua(157, p.meta.browser.brand.as_deref()),
            "sec-ch-ua-mobile" => "?0".into(),
            "sec-ch-ua-platform" => "\"Linux\"".into(),
            "upgrade-insecure-requests" => "1".into(),
            "user-agent" => p.net.user_agent.clone(),
            "accept" => "text/html,application/xhtml+xml,application/xml;q=0.9,image/jxl,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7".into(),
            "sec-fetch-site" => "none".into(),
            "sec-fetch-mode" => "navigate".into(),
            "sec-fetch-user" => "?1".into(),
            "sec-fetch-dest" => "document".into(),
            "accept-encoding" => "gzip, deflate, br, zstd".into(),
            "accept-language" => p.net.accept_language.clone(),
            "priority" => "u=0, i".into(),
            other => panic!("{other}"),
        }
    };
    p.net
        .header_order
        .iter()
        .map(|n| (n.clone(), d(n)))
        .collect()
}

#[tokio::test]
async fn https_h2_with_ca_and_resolve() {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let client = builder()
        .ca_pem(tls.ca_pem.into_bytes())
        .resolve(resolve("target.test", addr))
        .allow_private(true)
        .build()
        .unwrap();
    let url = format!("https://target.test:{}/echo?x=1", addr.port());
    let r = client.fetch(FetchRequest::navigate(&url)).await.unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.version, "HTTP/2.0");
    assert_eq!(r.url, url);
    assert!(r.redirects.is_empty());
    let body = text(&r);
    assert!(body.contains("version: HTTP/2.0\nmethod: GET\npath: /echo?x=1\n"), "{body}");
    // HTTP/2: порядок профиля, `priority` в конце, без connection.
    assert_eq!(echoed_headers(&body), expected_navigation());
    assert!(r.headers.iter().any(|(n, v)| n == "content-type" && v == "text/plain"));
}

#[tokio::test]
async fn http1_order_and_case_like_chrome() {
    let addr = raw_server().await;
    let client = builder().allow_private(true).build().unwrap();
    let r = client
        .fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/raw", addr.port())))
        .await
        .unwrap();
    assert_eq!(r.version, "HTTP/1.1");
    let head = text(&r);
    let mut lines = head.split("\r\n");
    assert_eq!(lines.next(), Some("GET /raw HTTP/1.1"));
    let names: Vec<&str> = lines
        .filter(|l| !l.is_empty())
        .map(|l| l.split_once(": ").unwrap().0)
        .collect();
    assert_eq!(
        names,
        [
            "Host",
            "Connection",
            "sec-ch-ua",
            "sec-ch-ua-mobile",
            "sec-ch-ua-platform",
            "Upgrade-Insecure-Requests",
            "User-Agent",
            "Accept",
            "Sec-Fetch-Site",
            "Sec-Fetch-Mode",
            "Sec-Fetch-User",
            "Sec-Fetch-Dest",
            "Accept-Encoding",
            "Accept-Language",
        ]
    );
    assert!(head.contains("\r\nConnection: keep-alive\r\n"));
}

#[tokio::test]
async fn private_addresses_refused_by_default() {
    let addr = http_server().await;
    let client = builder().build().unwrap();
    // Литеральный адрес.
    let e = client
        .fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/echo", addr.port())))
        .await
        .unwrap_err();
    assert_eq!(e, NetError::Forbidden("127.0.0.1".into()));
    let e = client
        .fetch(FetchRequest::navigate(format!("http://[::1]:{}/echo", addr.port())))
        .await
        .unwrap_err();
    assert_eq!(e, NetError::Forbidden("::1".into()));
    // Адрес после DNS: переопределение и системный распознаватель.
    let client = builder().resolve(resolve("target.test", addr)).build().unwrap();
    let e = client
        .fetch(FetchRequest::navigate(format!("http://target.test:{}/echo", addr.port())))
        .await
        .unwrap_err();
    assert!(matches!(e, NetError::Forbidden(_)), "{e:?}");
    let e = client
        .fetch(FetchRequest::navigate(format!("http://localhost:{}/echo", addr.port())))
        .await
        .unwrap_err();
    assert!(matches!(e, NetError::Forbidden(_)), "{e:?}");
}

#[tokio::test]
async fn resolve_override_applies_only_to_its_port() {
    let addr = http_server().await;
    // Переопределение для другого порта на недостижимый адрес документации:
    // запрос на порт сервера идёт через обычный DNS (localhost — из hosts).
    let client = builder()
        .resolve("localhost:1:192.0.2.1".parse().unwrap())
        .allow_private(true)
        .build()
        .unwrap();
    let r = client
        .fetch(FetchRequest::navigate(format!("http://localhost:{}/echo", addr.port())))
        .await
        .unwrap();
    assert_eq!(r.status, 200);
}

#[tokio::test]
async fn redirect_limit_is_twenty() {
    let addr = http_server().await;
    let client = builder().allow_private(true).build().unwrap();
    let base = format!("http://127.0.0.1:{}", addr.port());
    let r = client
        .fetch(FetchRequest::navigate(format!("{base}/chain/{MAX_REDIRECTS}")))
        .await
        .unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.redirects.len(), MAX_REDIRECTS);
    assert_eq!(r.url, format!("{base}/chain/0"));
    assert_eq!(r.redirects[0].url, format!("{base}/chain/{MAX_REDIRECTS}"));
    assert_eq!(r.redirects[0].status, 302);
    let e = client
        .fetch(FetchRequest::navigate(format!("{base}/chain/{}", MAX_REDIRECTS + 1)))
        .await
        .unwrap_err();
    assert_eq!(e, NetError::TooManyRedirects);
}

#[tokio::test]
async fn redirect_method_rules() {
    let addr = http_server().await;
    let client = builder().allow_private(true).build().unwrap();
    let base = format!("http://127.0.0.1:{}", addr.port());
    let post = |code: u16| FetchRequest {
        method: "POST".into(),
        body: Some(b"payload".to_vec()),
        ..FetchRequest::navigate(format!("{base}/status/{code}?to=/echo"))
    };
    for (code, method, body) in [
        (301, "GET", ""),
        (302, "GET", ""),
        (303, "GET", ""),
        (307, "POST", "payload"),
        (308, "POST", "payload"),
    ] {
        let r = client.fetch(post(code)).await.unwrap();
        let t = text(&r);
        assert!(t.contains(&format!("method: {method}\n")), "{code}: {t}");
        assert!(t.contains(&format!("body: {body}\n")), "{code}: {t}");
        assert_eq!(r.redirects[0].status, code);
    }
    // 303 сохраняет HEAD; 302 и PUT — метод тот же.
    let r = client
        .fetch(FetchRequest {
            method: "PUT".into(),
            body: Some(b"x".to_vec()),
            ..FetchRequest::navigate(format!("{base}/status/302?to=/echo"))
        })
        .await
        .unwrap();
    assert!(text(&r).contains("method: PUT\n"));
    // Фрагмент переносится на цель без своего фрагмента.
    let r = client
        .fetch(FetchRequest::navigate(format!("{base}/status/301?to=/echo#keep")))
        .await
        .unwrap();
    assert_eq!(r.url, format!("{base}/echo#keep"));
    let r = client
        .fetch(FetchRequest::navigate(format!("{base}/chain/1#frag")))
        .await
        .unwrap();
    assert_eq!(r.url, format!("{base}/chain/0#frag"));
    // Схема не http(s) — ошибка.
    let e = client
        .fetch(FetchRequest::navigate(format!(
            "{base}/status/302?to=ftp://example.com/"
        )))
        .await
        .unwrap_err();
    assert_eq!(e, NetError::UnsupportedScheme("ftp".into()));
}

#[tokio::test]
async fn cookies_on_each_redirect_step_and_session_dir() {
    let addr = http_server().await;
    let base = format!("http://127.0.0.1:{}", addr.port());
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join("s1");
    let client = builder()
        .allow_private(true)
        .session_dir(&session)
        .build()
        .unwrap();
    // Первый шаг ставит a, второй — b; на каждом шаге уходит то, что уже есть.
    let to2 = "/cookie?set=b%3D2%3B%20Max-Age%3D3600&to=%2Fecho";
    let url = format!(
        "{base}/cookie?set=a%3D1%3B%20Path%3D%2F%3B%20Max-Age%3D3600&to={}",
        url::form_urlencoded::byte_serialize(to2.as_bytes()).collect::<String>()
    );
    let r = client.fetch(FetchRequest::navigate(url)).await.unwrap();
    assert_eq!(r.redirects.len(), 2);
    let h = echoed_headers(&text(&r));
    assert!(h.contains(&("cookie".into(), "a=1; b=2".into())), "{h:?}");
    // Cookie — перед заголовками уровня протокола, после заголовков профиля.
    assert_eq!(h.last().unwrap().0, "cookie");
    // Каталог сессии: файл записан, новый клиент шлёт cookies.
    assert!(session.join("cookies.json").exists());
    let client2 = builder()
        .allow_private(true)
        .session_dir(&session)
        .build()
        .unwrap();
    let r = client2
        .fetch(FetchRequest::navigate(format!("{base}/echo")))
        .await
        .unwrap();
    let h = echoed_headers(&text(&r));
    assert!(h.contains(&("cookie".into(), "a=1; b=2".into())), "{h:?}");
}

/// `document.cookie` и сеть — одно хранилище (ADR 029): `HttpOnly` от сервера
/// скрипту не виден, но уходит в сеть; запись из скрипта уходит в следующий
/// запрос и на диск сессии; `HttpOnly` из скрипта не ставится и не перезаписывается.
#[tokio::test]
async fn document_cookie_shares_jar_with_network() {
    let addr = http_server().await;
    let base = format!("http://127.0.0.1:{}", addr.port());
    let dir = tempfile::tempdir().unwrap();
    let client = builder().allow_private(true).session_dir(dir.path()).build().unwrap();
    for set in ["h=1; HttpOnly", "s=2"] {
        let set: String = url::form_urlencoded::byte_serialize(set.as_bytes()).collect();
        client
            .fetch(FetchRequest::navigate(format!("{base}/cookie?set={set}&to=%2Fecho")))
            .await
            .unwrap();
    }
    let doc = url::Url::parse(&format!("{base}/page")).unwrap();
    assert_eq!(client.document_cookies(&doc), "s=2");
    for line in ["j=3", "x=1; HttpOnly", "h=evil", "n\nl=1"] {
        client.set_document_cookie(&doc, line).unwrap();
    }
    assert_eq!(client.document_cookies(&doc), "s=2; j=3");
    let r = client.fetch(FetchRequest::navigate(format!("{base}/echo"))).await.unwrap();
    let h = echoed_headers(&text(&r));
    assert!(h.contains(&("cookie".into(), "h=1; s=2; j=3".into())), "{h:?}");
    let saved = std::fs::read_to_string(dir.path().join("cookies.json")).unwrap();
    assert!(saved.contains("\"j\""), "{saved}");
    // Путь документа: cookie с путём длиннее — раньше (порядок Chrome).
    client.set_document_cookie(&doc, "p=4; Path=/dir").unwrap();
    let deeper = url::Url::parse(&format!("{base}/dir/x")).unwrap();
    assert_eq!(client.document_cookies(&doc), "s=2; j=3");
    assert_eq!(client.document_cookies(&deeper), "p=4; s=2; j=3");
}

/// Правила Chrome для записи из скрипта: `Secure` и префиксы, домен,
/// `SameSite=None` без `Secure`, схема документа.
#[test]
fn document_cookie_rules() {
    let client = builder().build().unwrap();
    let http = url::Url::parse("http://a.test/x").unwrap();
    let https = url::Url::parse("https://a.test/x").unwrap();
    for line in ["a=1; Secure", "__Secure-b=1; Secure", "__Host-c=1; Secure; Path=/"] {
        client.set_document_cookie(&http, line).unwrap();
    }
    assert_eq!(client.document_cookies(&http), "");
    for line in [
        "__Host-c=1; Secure; Path=/",
        "__Host-d=1; Secure",
        "__Host-e=1; Secure; Path=/; Domain=a.test",
        "__secure-f=1",
        "__SECURE-g=1; Secure",
        "o=1; Domain=other.test",
        "k=1; SameSite=None",
        "m=1; SameSite=None; Secure",
    ] {
        client.set_document_cookie(&https, line).unwrap();
    }
    assert_eq!(client.document_cookies(&https), "__Host-c=1; __SECURE-g=1; m=1");
    assert_eq!(client.document_cookies(&http), "");
    let file = url::Url::parse("file:///tmp/a.html").unwrap();
    client.set_document_cookie(&file, "z=1").unwrap();
    assert_eq!(client.document_cookies(&file), "");
}

#[tokio::test]
async fn decompression() {
    let addr = http_server().await;
    let client = builder().allow_private(true).build().unwrap();
    for enc in ["gzip", "deflate", "br", "zstd"] {
        let r = client
            .fetch(FetchRequest::navigate(format!(
                "http://127.0.0.1:{}/enc/{enc}",
                addr.port()
            )))
            .await
            .unwrap();
        assert_eq!(text(&r), "сжатое тело", "{enc}");
        // Распаковка заголовков ответа не меняет.
        let header = |name: &str| r.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
        assert_eq!(header("content-encoding"), Some(enc));
        let length: usize = header("content-length").unwrap().parse().unwrap();
        assert_ne!(length, r.body.len(), "{enc}: длина сжатого тела");
    }
}

#[tokio::test]
async fn untrusted_certificate_rejected() {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    // Без своего CA тестовый сертификат не проходит проверку.
    let client = builder().allow_private(true).build().unwrap();
    let e = client
        .fetch(FetchRequest::navigate(format!("https://127.0.0.1:{}/echo", addr.port())))
        .await
        .unwrap_err();
    assert!(matches!(e, NetError::Connect(_)), "{e:?}");
}

/// Корни по умолчанию разбираются лениво, при первом TLS-соединении. Цепочка
/// проверяется как раньше: недоверенный сертификат отвергается с ошибкой проверки
/// (а не сбоем загрузки корней), и это же повторяется на втором соединении.
#[tokio::test]
async fn lazy_default_roots_still_verify_chain() {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let client = builder().allow_private(true).build().unwrap();
    for _ in 0..2 {
        let e = client
            .fetch(FetchRequest::navigate(format!("https://127.0.0.1:{}/echo", addr.port())))
            .await
            .unwrap_err();
        let NetError::Connect(m) = &e else { panic!("{e:?}") };
        let m = m.to_lowercase();
        assert!(m.contains("certificate") && !m.contains("root certificates"), "{m}");
    }
}

#[tokio::test]
async fn timeout() {
    // Сервер принимает соединение и молчит.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        let mut keep = Vec::new();
        while let Ok((s, _)) = l.accept().await {
            keep.push(s);
        }
    });
    let client = builder()
        .allow_private(true)
        .timeout(std::time::Duration::from_millis(300))
        .build()
        .unwrap();
    let e = client
        .fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port())))
        .await
        .unwrap_err();
    assert_eq!(e, NetError::Timeout);
}

/// Сервер: на каждое соединение — заголовок `head`, затем куски `next()` без
/// конца (пока клиент не закроет соединение).
async fn endless(head: &'static str, gap: std::time::Duration, next: fn() -> Vec<u8>) -> SocketAddr {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                if s.write_all(head.as_bytes()).await.is_err() {
                    return;
                }
                loop {
                    if s.write_all(&next()).await.is_err() {
                        return;
                    }
                    tokio::time::sleep(gap).await;
                }
            });
        }
    });
    addr
}

#[tokio::test]
async fn timeout_covers_dripping_body() {
    // Заголовок сразу, тело — по байту раз в 20 мс: общий срок обрывает чтение.
    let addr = endless(
        "HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n",
        std::time::Duration::from_millis(20),
        || b"x".to_vec(),
    )
    .await;
    let client = builder()
        .allow_private(true)
        .timeout(std::time::Duration::from_millis(400))
        .build()
        .unwrap();
    let started = std::time::Instant::now();
    let e = client
        .fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port())))
        .await
        .unwrap_err();
    assert_eq!(e, NetError::Timeout);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

/// Кусок бесконечного gzip-потока нулей (`Transfer-Encoding: chunked`): 1 МиБ
/// нулей сжимается примерно в килобайт.
fn gzip_zeros_chunk() -> Vec<u8> {
    use std::io::Write;
    thread_local! {
        static ENC: std::cell::RefCell<flate2::write::GzEncoder<Vec<u8>>> =
            std::cell::RefCell::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best()));
    }
    let data = ENC.with(|e| {
        let mut e = e.borrow_mut();
        e.write_all(&[0u8; 1 << 20]).unwrap();
        e.flush().unwrap();
        std::mem::take(e.get_mut())
    });
    let mut out = format!("{:x}\r\n", data.len()).into_bytes();
    out.extend(data);
    out.extend(b"\r\n");
    out
}

#[tokio::test]
async fn body_limit_cuts_endless_gzip_bomb() {
    // Тело не кончается никогда: вернуться можно только потоковым чтением с
    // отсечкой по пределу после распаковки.
    let addr = endless(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n\r\n",
        std::time::Duration::ZERO,
        gzip_zeros_chunk,
    )
    .await;
    let client = builder()
        .allow_private(true)
        .max_body_bytes(4 << 20)
        .build()
        .unwrap();
    let r = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        client.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port()))),
    )
    .await
    .expect("чтение тела не остановилось на пределе");
    assert_eq!(r.unwrap_err(), NetError::BodyTooLarge(4 << 20));
}

#[tokio::test]
async fn body_limit_allows_body_up_to_limit() {
    let addr = http_server().await;
    let n = "сжатое тело".len() as u64;
    for (limit, ok) in [(n, true), (n - 1, false)] {
        let client = builder().allow_private(true).max_body_bytes(limit).build().unwrap();
        let r = client
            .fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/enc/gzip", addr.port())))
            .await;
        match r {
            Ok(r) => assert!(ok && text(&r) == "сжатое тело", "{limit}"),
            Err(e) => assert!(!ok && e == NetError::BodyTooLarge(limit), "{limit}: {e:?}"),
        }
    }
}

#[tokio::test]
async fn http_connect_proxy_with_credentials() {
    let tls = tls();
    let target = https_server(tls.acceptor).await;
    let map = HashMap::from([("target.test".to_string(), target)]);
    let (proxy, log) = http_proxy(map).await;
    let client = builder()
        .ca_pem(tls.ca_pem.into_bytes())
        .proxy(format!("http://user:pass@127.0.0.1:{}", proxy.port()))
        .allow_private(true)
        .build()
        .unwrap();
    let url = format!("https://target.test:{}/echo", target.port());
    let r = client.fetch(FetchRequest::navigate(&url)).await.unwrap();
    assert_eq!(r.version, "HTTP/2.0");
    let g = log.lock().unwrap();
    // Как Chrome: первый CONNECT без `Proxy-Authorization`, после 407 — с ним.
    let t = format!("target.test:{}", target.port());
    assert_eq!(g.targets, [t.clone(), t]);
    assert_eq!(g.auth_ok, [false, true]);
}

/// Обход прокси (`ProxyHostMatchingRules`): URL под правилом и неявно loopback
/// идут напрямую, прочие — через прокси; `<-loopback>` возвращает loopback в
/// прокси.
#[tokio::test]
async fn proxy_bypass_rules() {
    let tls = tls();
    let target = https_server(tls.acceptor).await;
    let map = HashMap::from([("a.test".to_string(), target), ("b.test".to_string(), target)]);
    let (proxy, log) = http_proxy(map).await;
    let client = |rules: &str| {
        builder()
            .ca_pem(tls.ca_pem.clone().into_bytes())
            .proxy(format!("http://user:pass@127.0.0.1:{}", proxy.port()))
            .proxy_bypass(ProxyBypassRules::parse(rules))
            .resolve(resolve("a.test", target))
            .resolve(resolve("b.test", target))
            .allow_private(true)
            .build()
            .unwrap()
    };
    let port = target.port();
    async fn get(c: &Client, host: &str, port: u16) {
        let req = FetchRequest::navigate(format!("https://{host}:{port}/echo"));
        assert_eq!(c.fetch(req).await.unwrap().status, 200);
    }
    let c = client("b.test:1, *.a.test, https://a.test");
    get(&c, "a.test", port).await;
    get(&c, "127.0.0.1", port).await;
    assert!(log.lock().unwrap().targets.is_empty());
    // Каждый CONNECT нового клиента — сначала без авторизации, затем после 407.
    get(&c, "b.test", port).await;
    let b = format!("b.test:{port}");
    assert_eq!(log.lock().unwrap().targets, [b.clone(), b.clone()]);
    let c = client("<-loopback>");
    get(&c, "127.0.0.1", port).await;
    let l = format!("127.0.0.1:{port}");
    assert_eq!(log.lock().unwrap().targets, [b.clone(), b, l.clone(), l]);
}

#[tokio::test]
async fn socks5h_resolves_on_proxy() {
    let tls = tls();
    let target = https_server(tls.acceptor).await;
    let map = HashMap::from([("target.test".to_string(), target)]);
    let (proxy, log) = socks5_proxy(map).await;
    let client = builder()
        .ca_pem(tls.ca_pem.into_bytes())
        .proxy(format!("socks5h://user:pass@127.0.0.1:{}", proxy.port()))
        .allow_private(true)
        .build()
        .unwrap();
    let r = client
        .fetch(FetchRequest::navigate(format!(
            "https://target.test:{}/echo",
            target.port()
        )))
        .await
        .unwrap();
    assert_eq!(r.version, "HTTP/2.0");
    let g = log.lock().unwrap();
    assert_eq!(g.targets, [format!("domain:target.test:{}", target.port())]);
    assert_eq!(g.auth_ok, [true]);
}

/// `socks5://` — как `socks5h://` (Chrome, socks5_client_socket.cc:337-357):
/// имя цели уходит прокси, у нас оно не разрешается — ни `--resolve`, ни
/// проверка адреса после DNS не участвуют.
#[tokio::test]
async fn socks5_sends_name_to_proxy() {
    let target = http_server().await;
    let (proxy, log) = socks5_proxy(HashMap::from([("target.test".to_string(), target)])).await;
    let url = format!("http://target.test:{}/echo", target.port());
    let proxy_url = format!("socks5://user:pass@127.0.0.1:{}", proxy.port());
    for allow in [true, false] {
        let client = builder()
            .proxy(&proxy_url)
            .resolve(resolve("target.test", "127.0.0.1:9".parse().unwrap()))
            .allow_private(allow)
            .build()
            .unwrap();
        let r = client.fetch(FetchRequest::navigate(&url)).await.unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(client.local_resolutions(), 0);
    }
    let want = format!("domain:target.test:{}", target.port());
    assert_eq!(log.lock().unwrap().targets, [want.clone(), want]);
}

#[tokio::test]
async fn redirect_to_private_address_refused() {
    // Цель за socks5h (DNS на прокси) — имя не частное; редирект ведёт на
    // литеральный 127.0.0.1 и отклоняется на втором шаге.
    let target = http_server().await;
    let map = HashMap::from([("public.test".to_string(), target)]);
    let (proxy, _log) = socks5_proxy(map).await;
    let client = builder()
        .proxy(format!("socks5h://user:pass@127.0.0.1:{}", proxy.port()))
        .build()
        .unwrap();
    let to = format!("http://127.0.0.1:{}/echo", target.port());
    let r = client
        .fetch(FetchRequest::navigate(format!(
            "http://public.test:{}/status/302?to=/echo",
            target.port()
        )))
        .await
        .unwrap();
    assert_eq!(r.status, 200, "первый шаг через прокси проходит");
    let e = client
        .fetch(FetchRequest::navigate(format!(
            "http://public.test:{}/status/302?to={}",
            target.port(),
            url::form_urlencoded::byte_serialize(to.as_bytes()).collect::<String>()
        )))
        .await
        .unwrap_err();
    assert_eq!(e, NetError::Forbidden("127.0.0.1".into()));
}

#[tokio::test]
async fn profile_without_header_value_is_rejected() {
    let mut p = profile();
    p.net.header_order.push("x-unknown".into());
    let e = Client::builder(p).build().err().unwrap();
    assert!(matches!(e, NetError::Profile(_)), "{e:?}");
    let mut p = profile();
    p.net.tls_profile = "chrome1".into();
    assert!(matches!(
        Client::builder(p).build().err().unwrap(),
        NetError::Profile(_)
    ));
}

/// По HTTP/2 значение с управляющими байтами не передать (`HeaderValue`): заголовок
/// не отправляется, подстановка из `author_header` в сеть не уходит.
#[tokio::test]
async fn h2_control_byte_value_never_sends_stub() {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let client = builder().ca_pem(tls.ca_pem.into_bytes()).resolve(resolve("target.test", addr)).allow_private(true).build().unwrap();
    let origin = format!("https://target.test:{}", addr.port());
    let req = FetchRequest::subresource(
        format!("{origin}/echo"),
        Subresource {
            destination: Destination::Empty,
            mode: RequestMode::SameOrigin,
            credentials: Credentials::SameOrigin,
            initiator: origin,
            referrer: None,
            referrer_policy: ReferrerPolicy::NoReferrer,
            async_or_defer: false,
            synchronous: false,
            headers: vec![("x-a".into(), "a\u{1}b".into()), ("x-b".into(), "ok".into())],
            redirect: RedirectMode::Follow,
            source: RequestSource::Fetch,
            use_cors_preflight: false,
        },
    );
    let r = client.fetch(req).await.unwrap();
    assert_eq!(r.version, "HTTP/2.0");
    let body = text(&r);
    assert!(!body.contains("untra-raw") && !body.contains("x-a"), "{body}");
    assert!(body.contains("x-b: ok"), "{body}");
}

/// Сервер Basic: 401 без верного `authorization` (с `Set-Cookie: s=1`), 200 с ним.
/// Журнал: (есть `authorization`, есть `cookie`) на каждый запрос.
async fn basic_server() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<(bool, bool)>>>) {
    let (port, seen, _) = basic_server_switch().await;
    (port, seen)
}

/// То же, но с выключателем: `false` — верные данные тоже отвергаются.
async fn basic_server_switch() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<(bool, bool)>>>, std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::{Arc, Mutex};
    let on = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let on2 = on.clone();
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            let s2 = s2.clone();
            let on2 = on2.clone();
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
                s2.lock().unwrap().push((head.contains("authorization:"), head.contains("cookie: s=1")));
                let r = if head.contains("authorization: basic dtpw") && on2.load(std::sync::atomic::Ordering::SeqCst) {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                } else {
                    "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\nSet-Cookie: s=1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                let _ = tcp.write_all(r.as_bytes()).await;
            });
        }
    });
    (port, seen, on)
}

/// Сервер, который отвечает на n-й запрос n-м ответом (`Content-Length` и `Connection` дописаны); журнал —
/// головы запросов.
async fn scripted_server(replies: Vec<String>) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        for reply in replies {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            let mut buf = Vec::new();
            let mut b = [0u8; 1];
            while !buf.ends_with(b"\r\n\r\n") {
                if tcp.read(&mut b).await.unwrap_or(0) == 0 {
                    return;
                }
                buf.push(b[0]);
            }
            log.lock().unwrap().push(String::from_utf8_lossy(&buf).into_owned());
            let r = format!("HTTP/1.1 {reply}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            let _ = tcp.write_all(r.as_bytes()).await;
        }
    });
    (port, seen)
}

/// Имена заголовков запроса строчными и значение `Cookie`.
fn names_and_cookie(head: &str) -> (Vec<String>, Option<String>) {
    let fields: Vec<_> = head.lines().skip(1).filter_map(|l| l.split_once(": ")).map(|(n, v)| (n.to_lowercase(), v.to_string())).collect();
    let cookie = fields.iter().find(|(n, _)| n == "cookie").map(|(_, v)| v.clone());
    (fields.into_iter().map(|(n, _)| n).collect(), cookie)
}

/// Повтор после 401 считает `Cookie` заново (`URLRequestHttpJob::RestartTransaction`,
/// url_request_http_job.cc:1335-1364): снятая ответом 401 cookie не уходит, новая — на прежнем месте.
#[tokio::test]
async fn cookies_are_read_again_after_401() {
    for (set, want) in [("Set-Cookie: s=2; Path=/", Some("s=2")), ("Set-Cookie: s=; Path=/; Max-Age=0", None)] {
        let (port, seen) = scripted_server(vec![
            "200 OK\r\nSet-Cookie: s=1; Path=/".to_string(),
            format!("401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\n{set}"),
            "200 OK".to_string(),
        ])
        .await;
        let client = builder().allow_private(true).build().unwrap();
        client.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/in"))).await.unwrap();
        let r = client.fetch(FetchRequest::navigate(format!("http://u:p@127.0.0.1:{port}/d"))).await.unwrap();
        assert_eq!(r.status, 200);
        let log: Vec<_> = seen.lock().unwrap().iter().map(|h| names_and_cookie(h)).collect();
        assert_eq!(log.len(), 3);
        assert_eq!((log[1].1.as_deref(), log[2].1.as_deref()), (Some("s=1"), want));
        let order = |names: &[String], skip: &str| names.iter().filter(|n| *n != "authorization" && *n != skip).cloned().collect::<Vec<_>>();
        let skip = if want.is_none() { "cookie" } else { "" };
        assert_eq!(order(&log[2].0, ""), order(&log[1].0, skip));
    }
}

/// Условный запрос кэша повторяется с прежним `Cookie`: его заголовки — копия
/// (`HttpCache::Transaction::EnsureMutableRequest`, http_cache_transaction.cc:3355,4646-4651).
#[tokio::test]
async fn conditional_request_keeps_its_cookies_after_401() {
    let (port, seen) = scripted_server(vec![
        "200 OK\r\nCache-Control: no-cache\r\nETag: \"e\"\r\nSet-Cookie: s=1; Path=/".to_string(),
        "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\nSet-Cookie: s=2; Path=/".to_string(),
        "200 OK".to_string(),
    ])
    .await;
    let client = builder().allow_private(true).cache_size(untra_net::CACHE_MEMORY_BYTES).build().unwrap();
    let url = format!("http://u:p@127.0.0.1:{port}/d");
    for _ in 0..2 {
        assert_eq!(client.fetch(FetchRequest::navigate(url.clone())).await.unwrap().status, 200);
    }
    let log: Vec<_> = seen.lock().unwrap().iter().map(|h| names_and_cookie(h)).collect();
    assert_eq!(log.len(), 3);
    assert!(log[1].0.contains(&"if-none-match".to_string()) && log[2].0.contains(&"authorization".to_string()), "{log:?}");
    assert_eq!((log[1].1.as_deref(), log[2].1.as_deref()), (Some("s=1"), Some("s=1")));
}

/// Учётные данные из URL уходят только после 401 Basic (`HttpAuthController`);
/// `Set-Cookie` ответа 401 сохраняется; область запоминается — следующий запрос
/// в тот же каталог несёт учётку сразу.
#[tokio::test]
async fn url_credentials_only_after_401() {
    let (port, seen) = basic_server().await;
    let client = builder().allow_private(true).build().unwrap();
    let r = client.fetch(FetchRequest::navigate(format!("http://u:p@127.0.0.1:{port}/d/a"))).await.unwrap();
    assert_eq!((r.status, text(&r).as_str()), (200, "ok"));
    // Повтор считает `Cookie` заново: cookie ответа 401 уже в нём (url_request_http_job.cc:1335-1364).
    assert_eq!(*seen.lock().unwrap(), vec![(false, false), (true, true)]);
    // Область в кэше: тот же каталог — сразу с учёткой (и cookie 401).
    let r = client.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/d/b"))).await.unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(seen.lock().unwrap()[2], (true, true));
    // Другой каталог: 401 без учётки, затем повтор сам по области без учёта пути
    // (`SelectNextAuthIdentityToTry`, IDENT_SRC_REALM_LOOKUP).
    let r = client.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/other"))).await.unwrap();
    assert_eq!(r.status, 200);
    let log = seen.lock().unwrap();
    assert_eq!((log[3].0, log[4].0), (false, true));
}

/// Отказ в кэшированных данных сбрасывает запись области: следующий запрос уходит
/// без учётки; URL с именем не берёт кэш упреждающе.
#[tokio::test]
async fn rejected_cache_entry_is_dropped_and_url_name_skips_preemptive() {
    let (port, seen) = basic_server().await;
    let client = builder().allow_private(true).build().unwrap();
    let r = client.fetch(FetchRequest::navigate(format!("http://u:p@127.0.0.1:{port}/d/a"))).await.unwrap();
    assert_eq!(r.status, 200);
    seen.lock().unwrap().clear();
    // Имя в URL (неверное): первый запрос без учётки, хотя кэш есть; затем учётка URL,
    // затем область из кэша (`SelectNextAuthIdentityToTry`) — три запроса, 200.
    let r = client.fetch(FetchRequest::navigate(format!("http://u:bad@127.0.0.1:{port}/d/b"))).await.unwrap();
    assert_eq!(r.status, 200);
    let log: Vec<bool> = seen.lock().unwrap().iter().map(|e| e.0).collect();
    assert_eq!(log, vec![false, true, true]);
    // Кэш с данными, которые сервер теперь отвергает: запись сброшена, повтора нет.
    let (port, seen, on) = basic_server_switch().await;
    let client = builder().allow_private(true).build().unwrap();
    let r = client.fetch(FetchRequest::navigate(format!("http://u:p@127.0.0.1:{port}/d/a"))).await.unwrap();
    assert_eq!(r.status, 200);
    on.store(false, std::sync::atomic::Ordering::SeqCst);
    seen.lock().unwrap().clear();
    let r = client.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/d/b"))).await.unwrap();
    assert_eq!(r.status, 401);
    assert_eq!(seen.lock().unwrap().len(), 1);
    let r = client.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/d/c"))).await.unwrap();
    assert_eq!(r.status, 401);
    assert!(!seen.lock().unwrap()[1].0);
}

fn sub_req(port: u16, initiator: &str, dest: Destination, credentials: Credentials, mode: RequestMode) -> FetchRequest {
    let mut r = FetchRequest::subresource(
        format!("http://u:p@127.0.0.1:{port}/x"),
        Subresource {
            destination: dest,
            mode,
            credentials,
            initiator: initiator.into(),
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
    r.top_frame = Some(initiator.into());
    r
}

/// `omit` и межсайтовая картинка — без учётки URL; схема в «том же сайте» не учитывается.
#[tokio::test]
async fn url_credentials_respect_privacy_mode_and_cross_site_images() {
    let origin = |p: u16| format!("http://127.0.0.1:{p}");
    let client = builder().allow_private(true).build().unwrap();
    let (port, seen) = basic_server().await;
    let r = client.fetch(sub_req(port, &origin(port), Destination::Empty, Credentials::Omit, RequestMode::NoCors)).await.unwrap();
    assert_eq!((r.status, seen.lock().unwrap().len()), (401, 1));
    // Картинка чужого сайта: 401 без повтора.
    let (port, seen) = basic_server().await;
    let r = client.fetch(sub_req(port, "http://a.test", Destination::Image, Credentials::Include, RequestMode::NoCors)).await.unwrap();
    assert_eq!((r.status, seen.lock().unwrap().len()), (401, 1));
    // Тот же сайт: повтор с учёткой.
    let (port, seen) = basic_server().await;
    let r = client.fetch(sub_req(port, &origin(port), Destination::Image, Credentials::Include, RequestMode::NoCors)).await.unwrap();
    assert_eq!((r.status, seen.lock().unwrap().len()), (200, 2));
    // Страница https, картинка http того же хоста (доверенный): схема не в счёт.
    let (port, seen) = basic_server().await;
    let r = client.fetch(sub_req(port, "https://127.0.0.1", Destination::Image, Credentials::Include, RequestMode::NoCors)).await.unwrap();
    assert_eq!((r.status, seen.lock().unwrap().len()), (200, 2));
}

/// Повторный 401 с другой областью: поиск в кэше идёт заново по новой области,
/// учётка URL повторно не пробуется.
#[tokio::test]
async fn realm_change_restarts_cache_lookup() {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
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
                let auth = head.lines().find_map(|l| l.strip_prefix("authorization: basic ")).unwrap_or("-").to_string();
                s2.lock().unwrap().push(auth.clone());
                let realm = if auth == "dtpiywq=" || head.starts_with("get /p/") { "y" } else { "x" };
                let r = if auth == "etp6" {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_string()
                } else {
                    format!("HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"{realm}\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                };
                let _ = tcp.write_all(r.as_bytes()).await;
            });
        }
    });
    let client = builder().allow_private(true).build().unwrap();
    let r = client.fetch(FetchRequest::navigate(format!("http://y:z@127.0.0.1:{port}/p/a"))).await.unwrap();
    assert_eq!(r.status, 200);
    seen.lock().unwrap().clear();
    // Без учётки — область x; `u:bad` — отказ с областью y; кэш по y даёт `y:z`.
    let r = client.fetch(FetchRequest::navigate(format!("http://u:bad@127.0.0.1:{port}/q"))).await.unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(*seen.lock().unwrap(), vec!["-", "dtpiywq=", "etp6"]);
}

/// `Set-Cookie` ответа и `document.cookie` разбираются одним `ParsedCookie`
/// (parsed_cookie.cc, canonical_cookie.cc): name+value > 4096 — отказ, `Max-Age`
/// главнее `Expires` в любом порядке, безымянная cookie уходит голым значением.
#[tokio::test]
async fn set_cookie_response_follows_chrome_parsed_cookie() {
    let addr = http_server().await;
    let base = format!("http://127.0.0.1:{}", addr.port());
    let client = builder().allow_private(true).build().unwrap();
    let past = "Expires=Thu, 01 Jan 1970 00:00:00 GMT";
    let big = format!("big={}", "v".repeat(4097 - 3));
    let edge = format!("edge={}", "v".repeat(4096 - 5));
    let lines = [
        big.clone(),
        edge.clone(),
        format!("a=1; {past}; Max-Age=3600"),
        format!("b=1; Max-Age=3600; {past}"),
        "c=1; Max-Age=0; Expires=Fri, 01 Jan 2100 00:00:00 GMT".to_string(),
        "bare".to_string(),
    ];
    for set in lines {
        let set: String = url::form_urlencoded::byte_serialize(set.as_bytes()).collect();
        client
            .fetch(FetchRequest::navigate(format!("{base}/cookie?set={set}&to=%2Fecho")))
            .await
            .unwrap();
    }
    let doc = url::Url::parse(&format!("{base}/page")).unwrap();
    assert_eq!(client.document_cookies(&doc), format!("{edge}; a=1; b=1; bare"));
    assert!(!client.document_cookies(&doc).contains("big="));
}
