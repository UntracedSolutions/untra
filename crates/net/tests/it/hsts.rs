//! HSTS (ADR 136): `Strict-Transport-Security` с HTTPS-сервера на loopback,
//! затем `http:` к тому же имени — внутренний редирект 307 до сети;
//! предзагруженный список; `localhost` и `max-age=0`; предварительный запрос
//! CORS, 401, `redirect: "error"`, cookies шага; ошибки файла.

use std::{
    convert::Infallible,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{Request, Response, body::Incoming, service::service_fn};
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    server::conn::auto,
};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use crate::common::*;
use untra_net::{
    Client, Credentials, Destination, FetchRequest, NetError, RedirectMode, ReferrerPolicy, RequestMode, RequestSource,
    ResolveOverride, Subresource,
};

/// `?sts=V` — заголовок `Strict-Transport-Security: V`, `?options-sts=V` — только
/// в ответе на OPTIONS, `?auth-sts=V` — только в ответе 401 (Basic; с учётными
/// данными — 200), `?cookie=V` — `Set-Cookie: V`; всегда
/// `Access-Control-Allow-Origin: *`. Тело — заголовок `Cookie` запроса.
async fn handle(req: Request<Incoming>) -> Result<Response<Full<Bytes>>, Infallible> {
    let query: Vec<(String, String)> = req
        .uri()
        .query()
        .map(|q| url::form_urlencoded::parse(q.as_bytes()).into_owned().collect())
        .unwrap_or_default();
    let options = req.method() == hyper::Method::OPTIONS;
    let refused = query.iter().any(|(k, _)| k == "auth-sts") && !req.headers().contains_key("authorization");
    let mut r = Response::builder()
        .status(if refused { 401 } else { 200 })
        .header("access-control-allow-origin", "*")
        .header("access-control-allow-headers", "x-a");
    if refused {
        r = r.header("www-authenticate", "Basic realm=\"x\"");
    }
    for (k, v) in &query {
        match k.as_str() {
            "sts" => r = r.header("strict-transport-security", v.as_str()),
            "options-sts" if options => r = r.header("strict-transport-security", v.as_str()),
            "auth-sts" if refused => r = r.header("strict-transport-security", v.as_str()),
            "cookie" => r = r.header("set-cookie", v.as_str()),
            _ => {}
        }
    }
    let cookie = req.headers().get("cookie").map_or(Bytes::new(), |v| Bytes::copy_from_slice(v.as_bytes()));
    Ok(r.body(Full::new(cookie)).unwrap())
}

async fn server(acceptor: TlsAcceptor) -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = l.accept().await else { return };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(tcp).await else { return };
                let _ = auto::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(tls), service_fn(handle))
                    .await;
            });
        }
    });
    addr
}

fn resolve(host: &str, addr: SocketAddr) -> ResolveOverride {
    format!("{host}:{}:{}", addr.port(), addr.ip()).parse().unwrap()
}

fn client(addr: SocketAddr, ca_pem: &str, dir: Option<&std::path::Path>) -> Client {
    let mut b = Client::builder(profile()).ca_pem(ca_pem.as_bytes().to_vec()).allow_private(true);
    for h in ["a.test", "b.a.test", "b.test", "localhost"] {
        b = b.resolve(resolve(h, addr));
    }
    if let Some(d) = dir {
        b = b.session_dir(d);
    }
    b.build().unwrap()
}

fn header<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    h.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

fn sub(doc: &str, redirect: RedirectMode) -> Subresource {
    let d = url::Url::parse(doc).unwrap();
    Subresource {
        destination: Destination::Empty,
        mode: RequestMode::Cors,
        credentials: Credentials::SameOrigin,
        initiator: d.origin().ascii_serialization(),
        referrer: Some(doc.to_string()),
        referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
        async_or_defer: false,
        synchronous: false,
        headers: Vec::new(),
        redirect,
        source: RequestSource::Fetch,
        use_cors_preflight: false,
    }
}

#[tokio::test]
async fn header_upgrades_http() {
    let tls = tls();
    let addr = server(tls.acceptor).await;
    let c = client(addr, &tls.ca_pem, None);
    let port = addr.port();
    // До заголовка — без апгрейда: открытый HTTP на TLS-порт не отвечает.
    assert!(c.fetch(FetchRequest::navigate(format!("http://a.test:{port}/"))).await.is_err());
    let r = c
        .fetch(FetchRequest::navigate(format!("https://a.test:{port}/?sts=max-age%3D100%3B%20includeSubDomains")))
        .await
        .unwrap();
    assert_eq!(r.status, 200);
    let r = c.fetch(FetchRequest::navigate(format!("http://b.a.test:{port}/p?q#f"))).await.unwrap();
    assert_eq!((r.status, r.url.as_str()), (200, format!("https://b.a.test:{port}/p?q#f").as_str()));
    let hop = &r.redirects[0];
    assert_eq!((hop.status, hop.status_text.as_str(), hop.version.as_str()), (307, "Internal Redirect", "HTTP/1.1"));
    assert_eq!(hop.url, format!("http://b.a.test:{port}/p?q#f"));
    assert_eq!(
        hop.headers,
        [
            ("Location".to_string(), format!("https://b.a.test:{port}/p?q#f")),
            ("Cross-Origin-Resource-Policy".to_string(), "Cross-Origin".to_string()),
            ("Non-Authoritative-Reason".to_string(), "HSTS".to_string()),
        ]
    );
    assert_eq!((hop.transfer.connection_id, hop.transfer.remote_addr.as_deref()), (None, None));
    let t = hop.transfer.timing.as_ref().unwrap();
    assert_eq!((t.dns_start, t.connect_start, t.ssl_start), (-1.0, -1.0, -1.0));
    assert_eq!(t.send_start, t.receive_headers_end);

    // `max-age=0` снимает запись.
    c.fetch(FetchRequest::navigate(format!("https://a.test:{port}/?sts=max-age%3D0"))).await.unwrap();
    assert!(c.fetch(FetchRequest::navigate(format!("http://b.a.test:{port}/"))).await.is_err());
}

#[tokio::test]
async fn cors_request_gets_allow_origin() {
    let tls = tls();
    let addr = server(tls.acceptor).await;
    let c = client(addr, &tls.ca_pem, None);
    let port = addr.port();
    c.fetch(FetchRequest::navigate(format!("https://a.test:{port}/?sts=max-age%3D100"))).await.unwrap();
    let doc = format!("http://b.test:{port}/doc");
    let url = format!("http://a.test:{port}/x");
    let r = c.fetch(FetchRequest::subresource(&url, sub(&doc, RedirectMode::Follow))).await.unwrap();
    assert_eq!((r.status, r.url.as_str()), (200, format!("https://a.test:{port}/x").as_str()));
    let h = &r.redirects[0].headers;
    assert_eq!(header(h, "access-control-allow-origin"), Some(format!("http://b.test:{port}").as_str()));
    assert_eq!(header(h, "access-control-allow-credentials"), Some("true"));
    // `redirect: "manual"` — сам синтезированный ответ.
    let r = c.fetch(FetchRequest::subresource(&url, sub(&doc, RedirectMode::Manual))).await.unwrap();
    assert_eq!((r.status, r.status_text.as_str(), r.from_cache), (307, "Internal Redirect", false));
    assert_eq!(header(&r.headers, "non-authoritative-reason"), Some("HSTS"));
}

#[tokio::test]
async fn localhost_and_ip_ignored() {
    let tls = tls();
    let addr = server(tls.acceptor).await;
    let c = client(addr, &tls.ca_pem, None);
    let port = addr.port();
    for host in ["localhost", "127.0.0.1"] {
        let r = c.fetch(FetchRequest::navigate(format!("https://{host}:{port}/?sts=max-age%3D100"))).await.unwrap();
        assert_eq!(r.status, 200);
        assert!(c.fetch(FetchRequest::navigate(format!("http://{host}:{port}/"))).await.is_err(), "{host}");
    }
}

#[tokio::test]
async fn preloaded_without_network() {
    let dead = DeadPort::new();
    let c = Client::builder(profile())
        .allow_private(true)
        .resolve(resolve("accounts.google.com", dead.addr()))
        .build()
        .unwrap();
    let doc = format!("http://accounts.google.com:{}/doc", dead.port());
    let url = format!("http://x.accounts.google.com:{}/", dead.port());
    let r = c.fetch(FetchRequest::subresource(&url, sub(&doc, RedirectMode::Manual))).await.unwrap();
    assert_eq!((r.status, r.status_text.as_str()), (307, "Internal Redirect"));
    assert_eq!(header(&r.headers, "location"), Some(format!("https://x.accounts.google.com:{}/", dead.port()).as_str()));
}

#[tokio::test]
async fn persisted_in_session_dir() {
    let tls = tls();
    let addr = server(tls.acceptor).await;
    let port = addr.port();
    let dir = tempfile::tempdir().unwrap();
    {
        let c = client(addr, &tls.ca_pem, Some(dir.path()));
        c.fetch(FetchRequest::navigate(format!("https://a.test:{port}/?sts=max-age%3D100"))).await.unwrap();
    }
    let c = client(addr, &tls.ca_pem, Some(dir.path()));
    let r = c.fetch(FetchRequest::navigate(format!("http://a.test:{port}/"))).await.unwrap();
    assert_eq!(r.url, format!("https://a.test:{port}/"));
}

/// Открытый порт: сколько соединений на него пришло.
async fn plain_port() -> (SocketAddr, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let seen = Arc::new(AtomicUsize::new(0));
    let count = seen.clone();
    tokio::spawn(async move {
        while l.accept().await.is_ok() {
            count.fetch_add(1, Ordering::SeqCst);
        }
    });
    (addr, seen)
}

fn with_preflight(doc: &str) -> Subresource {
    Subresource { headers: vec![("x-a".into(), "1".into())], ..sub(doc, RedirectMode::Follow) }
}

/// OPTIONS к `http:` хоста под HSTS получает внутренний редирект, а редирект
/// предварительного запроса — ошибка CORS; в сеть не уходит ничего.
#[tokio::test]
async fn preflight_is_not_sent_in_clear() {
    let tls = tls();
    let addr = server(tls.acceptor).await;
    let (plain, seen) = plain_port().await;
    let c = Client::builder(profile())
        .ca_pem(tls.ca_pem.into_bytes())
        .allow_private(true)
        .resolve(resolve("a.test", addr))
        .resolve(resolve("a.test", plain))
        .build()
        .unwrap();
    let doc = format!("http://b.test:{}/doc", plain.port());
    let url = format!("http://a.test:{}/x", plain.port());
    c.fetch(FetchRequest::navigate(format!("https://a.test:{}/?sts=max-age%3D100", addr.port()))).await.unwrap();
    let e = c.fetch(FetchRequest::subresource(&url, with_preflight(&doc))).await.unwrap_err();
    assert!(matches!(&e, NetError::Blocked(m) if m.contains("CORS preflight: redirect 307")), "{e}");
    assert_eq!(seen.load(Ordering::SeqCst), 0);
    // Без записи HSTS тот же запрос до порта доходит: счётчик настоящий.
    c.fetch(FetchRequest::navigate(format!("https://a.test:{}/?sts=max-age%3D0", addr.port()))).await.unwrap();
    assert!(c.fetch(FetchRequest::subresource(&url, with_preflight(&doc))).await.is_err());
    assert!(seen.load(Ordering::SeqCst) > 0);
}

/// `Strict-Transport-Security` действует и из ответа на OPTIONS, и из 401 перед
/// повтором с учётными данными.
#[tokio::test]
async fn header_of_preflight_and_401() {
    let tls = tls();
    let addr = server(tls.acceptor).await;
    let port = addr.port();
    let doc = format!("https://b.test:{port}/doc");

    let c = client(addr, &tls.ca_pem, None);
    let url = format!("https://a.test:{port}/?options-sts=max-age%3D100");
    let r = c.fetch(FetchRequest::subresource(&url, with_preflight(&doc))).await.unwrap();
    assert_eq!((r.status, header(&r.headers, "strict-transport-security")), (200, None));
    let r = c.fetch(FetchRequest::navigate(format!("http://a.test:{port}/"))).await.unwrap();
    assert_eq!(r.redirects[0].status, 307);

    let c = client(addr, &tls.ca_pem, None);
    let r = c.fetch(FetchRequest::navigate(format!("https://u:p@a.test:{port}/?auth-sts=max-age%3D100"))).await.unwrap();
    assert_eq!((r.status, header(&r.headers, "strict-transport-security")), (200, None));
    let r = c.fetch(FetchRequest::navigate(format!("http://a.test:{port}/"))).await.unwrap();
    assert_eq!(r.redirects[0].status, 307);
}

/// `redirect: "error"`: внутренний редирект — тоже редирект.
#[tokio::test]
async fn redirect_error_mode() {
    let tls = tls();
    let addr = server(tls.acceptor).await;
    let c = client(addr, &tls.ca_pem, None);
    let port = addr.port();
    c.fetch(FetchRequest::navigate(format!("https://a.test:{port}/?sts=max-age%3D100"))).await.unwrap();
    let doc = format!("http://a.test:{port}/doc");
    let e = c
        .fetch(FetchRequest::subresource(format!("http://a.test:{port}/x"), sub(&doc, RedirectMode::Error)))
        .await
        .unwrap_err();
    assert!(matches!(&e, NetError::Blocked(m) if m.contains("redirect mode is error: 307")), "{e}");
}

/// Шаг 307 cookies не ставит, а запрос после него — уже `https:` и несёт `Secure`.
#[tokio::test]
async fn cookies_across_upgrade() {
    let tls = tls();
    let addr = server(tls.acceptor).await;
    let c = client(addr, &tls.ca_pem, None);
    let port = addr.port();
    c.fetch(FetchRequest::navigate(format!("https://a.test:{port}/?sts=max-age%3D100&cookie=s%3D1%3B%20Secure"))).await.unwrap();
    let r = c.fetch(FetchRequest::navigate(format!("http://a.test:{port}/"))).await.unwrap();
    assert_eq!(r.redirects.len(), 1);
    assert_eq!(header(&r.redirects[0].headers, "set-cookie"), None);
    assert_eq!(r.body, b"s=1");
}

/// Негодный файл не мешает создать клиент, ошибка записи не роняет ответ; обе
/// видны вызывающему.
#[tokio::test]
async fn file_errors_are_reported_not_fatal() {
    let tls = tls();
    let addr = server(tls.acceptor).await;
    let port = addr.port();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("transport_security.json");
    std::fs::write(&file, "{").unwrap();
    let c = client(addr, &tls.ca_pem, Some(dir.path()));
    assert!(c.hsts_error().is_some_and(|e| e.contains("transport_security.json")));
    // На месте файла каталог: запись не удастся.
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let r = c.fetch(FetchRequest::navigate(format!("https://a.test:{port}/?sts=max-age%3D100"))).await.unwrap();
    assert_eq!(r.status, 200);
    assert!(matches!(c.flush_cookies(), Err(NetError::Cookies(m)) if m.contains("transport_security.json")));
    assert_eq!(c.fetch(FetchRequest::navigate(format!("http://a.test:{port}/"))).await.unwrap().redirects.len(), 1);
    std::fs::remove_dir(&file).unwrap();
    c.flush_cookies().unwrap();
    assert_eq!(c.hsts_error(), None);
    assert!(std::fs::read_to_string(&file).unwrap().contains("a.test"));
}
