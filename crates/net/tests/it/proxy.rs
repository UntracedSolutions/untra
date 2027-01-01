//! Прокси как у Chrome 157: запрос CONNECT побайтно, 407 и повтор, раздельные
//! ошибки, никакого отката на прямое соединение, DNS цели — на прокси.

use crate::common;

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use common::*;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::TlsAcceptor;
use untra_net::{Client, ClientBuilder, FetchRequest, NetError, ResolveOverride};

const SECRET: &str = "s3cret";
/// base64("user:s3cret")
const BASIC: &str = "Basic dXNlcjpzM2NyZXQ=";

fn builder() -> ClientBuilder {
    Client::builder(profile())
}

fn resolve(host: &str, addr: SocketAddr) -> ResolveOverride {
    format!("{host}:{}:{}", addr.port(), addr.ip()).parse().unwrap()
}

/// Пароль и его base64 не видны ни в тексте, ни в `Debug` ошибки.
fn no_secret(e: &NetError) {
    let all = format!("{e} {e:?}");
    assert!(!all.contains(SECRET) && !all.contains("dXNlcjpzM2NyZXQ"), "{all}");
}

/// Пересылка на `to` со счётчиком принятых соединений: «сайт».
async fn counted(to: SocketAddr) -> (SocketAddr, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            n2.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let Ok(mut up) = TcpStream::connect(to).await else { return };
                let _ = tokio::io::copy_bidirectional(&mut tcp, &mut up).await;
            });
        }
    });
    (addr, n)
}

/// HTTP/1.1-сайт со счётчиком соединений: обещает 100000 байт тела, шлёт 1000
/// и закрывает соединение.
async fn cut_site() -> (SocketAddr, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            n2.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let _ = head(&mut tcp).await;
                let _ = tcp.write_all(&cut_response()).await;
            });
        }
    });
    (addr, n)
}

fn cut_response() -> Vec<u8> {
    let mut r = b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\n\r\n".to_vec();
    r.extend(std::iter::repeat_n(b'x', 1000));
    r
}

async fn head<S: AsyncRead + Unpin>(s: &mut S) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if s.read(&mut b).await.unwrap_or(0) == 0 {
            break;
        }
        buf.push(b[0]);
    }
    buf
}

/// Что делает ловушка-прокси в ответ на запрос.
#[derive(Clone)]
enum Act {
    /// Ответить и ждать следующий запрос по тому же соединению.
    Reply(Vec<u8>),
    /// Ответить и закрыть.
    ReplyClose(Vec<u8>),
    /// `200` и туннель к сайту; `Some(n)` — оборвать после `n` байт от сайта.
    Tunnel(Option<usize>),
    /// Закрыть, не ответив.
    Close,
}

type Script = Arc<dyn Fn(&str) -> Act + Send + Sync>;

/// Ловушка-прокси: пишет каждый запрос (номер соединения, байты) и число
/// соединений к сайту.
struct Trap {
    addr: SocketAddr,
    heads: Arc<Mutex<Vec<(usize, String)>>>,
    upstream: Arc<AtomicUsize>,
}

async fn trap(site: SocketAddr, tls: Option<TlsAcceptor>, script: impl Fn(&str) -> Act + Send + Sync + 'static) -> Trap {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let upstream = Arc::new(AtomicUsize::new(0));
    let script: Script = Arc::new(script);
    let (h, u) = (heads.clone(), upstream.clone());
    tokio::spawn(async move {
        for conn in 0.. {
            let Ok((tcp, _)) = l.accept().await else { return };
            let (h, u, script, tls) = (h.clone(), u.clone(), script.clone(), tls.clone());
            tokio::spawn(async move {
                match tls {
                    Some(a) => {
                        if let Ok(s) = a.accept(tcp).await {
                            serve(s, conn, site, &h, &u, &script).await;
                        }
                    }
                    None => serve(tcp, conn, site, &h, &u, &script).await,
                }
            });
        }
    });
    Trap { addr, heads, upstream }
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    mut s: S,
    conn: usize,
    site: SocketAddr,
    heads: &Mutex<Vec<(usize, String)>>,
    upstream: &AtomicUsize,
    script: &Script,
) {
    loop {
        let req = String::from_utf8(head(&mut s).await).unwrap();
        if req.is_empty() {
            return;
        }
        heads.lock().unwrap().push((conn, req.clone()));
        match script(&req) {
            Act::Reply(r) => {
                if s.write_all(&r).await.is_err() {
                    return;
                }
            }
            Act::ReplyClose(r) => {
                let _ = s.write_all(&r).await;
                return;
            }
            Act::Close => return,
            Act::Tunnel(cut) => {
                upstream.fetch_add(1, Ordering::SeqCst);
                let Ok(mut up) = TcpStream::connect(site).await else { return };
                if s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await.is_err() {
                    return;
                }
                match cut {
                    None => {
                        let _ = tokio::io::copy_bidirectional(&mut s, &mut up).await;
                    }
                    Some(n) => {
                        let (mut ur, mut uw) = up.into_split();
                        let (mut sr, mut sw) = tokio::io::split(s);
                        let up = tokio::spawn(async move {
                            let _ = tokio::io::copy(&mut sr, &mut uw).await;
                        });
                        let _ = tokio::io::copy(&mut (&mut ur).take(n as u64), &mut sw).await;
                        // Обрыв: обе половины закрываются.
                        up.abort();
                    }
                }
                return;
            }
        }
    }
}

/// HTTPS-сайт за счётчиком; адрес счётчика.
async fn https_site() -> (Tls, SocketAddr, Arc<AtomicUsize>) {
    let tls = tls();
    let https = https_server(tls.acceptor.clone()).await;
    let (addr, n) = counted(https).await;
    (tls, addr, n)
}

/// Клиент с прокси; `target.test` на порту сайта разрешился бы напрямую в
/// сайт — прямое соединение было бы возможно.
fn client(tls: &Tls, proxy: String, site: SocketAddr) -> Client {
    builder()
        .ca_pem(tls.ca_pem.clone().into_bytes())
        .proxy(proxy)
        .resolve(resolve("target.test", site))
        .allow_private(true)
        .build()
        .unwrap()
}

fn connect_head(host: &str, auth: Option<&str>) -> String {
    let ua = profile().net.user_agent;
    let auth = auth.map(|a| format!("Proxy-Authorization: {a}\r\n")).unwrap_or_default();
    format!(
        "CONNECT {host} HTTP/1.1\r\nHost: {host}\r\nProxy-Connection: keep-alive\r\n\
         User-Agent: {ua}\r\n{auth}\r\n"
    )
}

/// Запрос CONNECT побайтно: Chromium 157 `net/http/proxy_client_socket.cc:25-45`
/// (`ProxyClientSocket::BuildTunnelRequest`): строка запроса, `Host`,
/// `Proxy-Connection: keep-alive`, `User-Agent` из настроек (у нас — профиль,
/// `HttpProxyConnectJob::GetUserAgent`), затем `Proxy-Authorization`;
/// сериализация — `HttpRequestHeaders::ToString`. Без учётных данных
/// `Proxy-Authorization` нет.
#[tokio::test]
async fn connect_request_bytes() {
    let (tls, site, accepts) = https_site().await;
    let t = trap(site, None, |_| Act::Tunnel(None)).await;
    let c = client(&tls, format!("http://127.0.0.1:{}", t.addr.port()), site);
    let url = format!("https://target.test:{}/echo", site.port());
    assert_eq!(c.fetch(FetchRequest::navigate(&url)).await.unwrap().status, 200);
    let host = format!("target.test:{}", site.port());
    assert_eq!(*t.heads.lock().unwrap(), [(0, connect_head(&host, None))]);
    assert_eq!(accepts.load(Ordering::SeqCst), t.upstream.load(Ordering::SeqCst));
    assert_eq!(c.local_resolutions(), 0);
}

/// 407 с вызовом `Basic` → повтор с `Proxy-Authorization`. Ответ keep-alive с
/// известной длиной тела (`Content-Length`, `chunked`) — повтор по тому же
/// соединению после слива тела (`HttpProxyClientSocket::PrepareForAuthRestart`);
/// `Connection: close` или тело до закрытия — по новому. Дальше авторизация
/// упреждающая (`HttpAuthController::SelectPreemptiveAuth`).
#[tokio::test]
async fn auth_after_407_then_preemptive() {
    let cases: [(&str, &str, bool); 4] = [
        ("Content-Length: 6\r\n", "denied", true),
        ("Transfer-Encoding: chunked\r\n", "3;x=y\r\nden\r\n3\r\nied\r\n0\r\nT: v\r\n\r\n", true),
        ("Connection: close\r\nContent-Length: 6\r\n", "denied", false),
        ("", "denied", false),
    ];
    for (headers, body, same) in cases {
        let (tls, site, accepts) = https_site().await;
        let r407 = format!(
            "HTTP/1.1 407 Proxy Authentication Required\r\n\
             Proxy-Authenticate: Basic realm=\"t\"\r\n{headers}\r\n{body}"
        );
        let keep = same;
        let t = trap(site, None, move |req| {
            if req.contains(&format!("\r\nProxy-Authorization: {BASIC}\r\n")) {
                Act::Tunnel(None)
            } else if keep {
                Act::Reply(r407.clone().into_bytes())
            } else {
                Act::ReplyClose(r407.clone().into_bytes())
            }
        })
        .await;
        let c = builder()
            .ca_pem(tls.ca_pem.clone().into_bytes())
            .proxy(format!("http://user:{SECRET}@127.0.0.1:{}", t.addr.port()))
            .allow_private(true)
            .build()
            .unwrap();
        for host in ["a.test", "b.test"] {
            let url = format!("https://{host}:{}/echo", site.port());
            assert_eq!(c.fetch(FetchRequest::navigate(&url)).await.unwrap().status, 200, "{headers}");
        }
        let (a, b) = (format!("a.test:{}", site.port()), format!("b.test:{}", site.port()));
        let heads = t.heads.lock().unwrap().clone();
        assert_eq!(heads.len(), 3, "{headers}");
        assert_eq!(heads[0].1, connect_head(&a, None));
        assert_eq!(heads[1].1, connect_head(&a, Some(BASIC)));
        assert_eq!(heads[0].0 == heads[1].0, same, "{headers}");
        // Новый туннель — сразу с авторизацией, по новому соединению.
        assert_eq!(heads[2].1, connect_head(&b, Some(BASIC)));
        assert_ne!(heads[2].0, heads[1].0);
        assert_eq!(accepts.load(Ordering::SeqCst), 2);
    }
}

/// Отказы прокси — каждый своей ошибкой с кодом Chrome, без прямого
/// соединения взамен и без пароля в тексте.
#[tokio::test]
async fn failures_are_distinct_and_never_direct() {
    let r407 = |challenge: &str| {
        Act::Reply(
            format!(
                "HTTP/1.1 407 Proxy Authentication Required\r\n\
                 Proxy-Authenticate: {challenge}\r\nContent-Length: 0\r\n\r\n"
            )
            .into_bytes(),
        )
    };
    type Case = (&'static str, bool, Act, &'static str);
    let cases: Vec<Case> = vec![
        // `HttpProxyClientSocket::DoProcessResponseCode`: не 200 — туннель не открыт.
        ("403", true, Act::ReplyClose(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n".to_vec()), "net::ERR_TUNNEL_CONNECTION_FAILED"),
        ("302", true, Act::ReplyClose(b"HTTP/1.1 302 Found\r\nLocation: http://x/\r\nContent-Length: 0\r\n\r\n".to_vec()), "net::ERR_TUNNEL_CONNECTION_FAILED"),
        // Данные после заголовков 200.
        ("200+data", true, Act::ReplyClose(b"HTTP/1.1 200 OK\r\n\r\nextra".to_vec()), "net::ERR_TUNNEL_CONNECTION_FAILED"),
        ("HTTP/0.9", true, Act::ReplyClose(b"garbage\r\n\r\n".to_vec()), "net::ERR_TUNNEL_CONNECTION_FAILED"),
        // 407 без учётных данных — страница Chrome без обработчика авторизации.
        ("407 no creds", false, r407("Basic realm=\"t\""), "net::ERR_TUNNEL_CONNECTION_FAILED"),
        // Учётные данные отвергнуты.
        ("407 rejected", true, r407("Basic realm=\"t\""), "net::ERR_TUNNEL_CONNECTION_FAILED"),
        // `HttpAuthController::HandleAuthChallenge`: схемы нет — `ERR_PROXY_AUTH_UNSUPPORTED`.
        ("407 digest", true, r407("Digest realm=\"t\", nonce=\"n\""), "net::ERR_PROXY_AUTH_UNSUPPORTED"),
    ];
    for (name, creds, act, chrome) in cases {
        let (tls, site, accepts) = https_site().await;
        let t = trap(site, None, move |_| act.clone()).await;
        let userinfo = if creds { format!("user:{SECRET}@") } else { String::new() };
        let c = client(&tls, format!("http://{userinfo}127.0.0.1:{}", t.addr.port()), site);
        let url = format!("https://target.test:{}/echo", site.port());
        let e = c.fetch(FetchRequest::navigate(&url)).await.unwrap_err();
        assert_eq!(e.chrome_error().map(|c| c.0), Some(chrome), "{name}: {e:?}");
        match name {
            "407 no creds" | "407 rejected" => assert!(matches!(e, NetError::ProxyAuthRequired(_)), "{name}: {e:?}"),
            "407 digest" => assert!(matches!(e, NetError::ProxyAuthUnsupported(_)), "{name}: {e:?}"),
            _ => assert!(matches!(e, NetError::TunnelConnectionFailed(_)), "{name}: {e:?}"),
        }
        no_secret(&e);
        assert_eq!(accepts.load(Ordering::SeqCst), 0, "{name}");
        assert_eq!(c.local_resolutions(), 0, "{name}");
        let heads = t.heads.lock().unwrap();
        // Отвергнутые данные не повторяются; без них — одна попытка.
        let expect = if name == "407 rejected" { 2 } else { 1 };
        assert_eq!(heads.len(), expect, "{name}");
    }
}

/// Прокси недоступен (`ERR_PROXY_CONNECTION_FAILED`, `HttpProxyConnectJob`,
/// `SOCKSConnectJob`); SOCKS отказал (`ERR_SOCKS_CONNECTION_FAILED`).
#[tokio::test]
async fn unreachable_proxy_and_socks_refusal() {
    let (tls, site, accepts) = https_site().await;
    let dead_port = DeadPort::new();
    let closed = dead_port.port();
    let url = format!("https://target.test:{}/echo", site.port());
    for scheme in ["http", "https", "socks5h", "socks5"] {
        let c = client(&tls, format!("{scheme}://user:{SECRET}@127.0.0.1:{closed}"), site);
        let e = c.fetch(FetchRequest::navigate(&url)).await.unwrap_err();
        assert!(matches!(e, NetError::ProxyConnectionFailed(_)), "{scheme}: {e:?}");
        assert_eq!(e.chrome_error(), Some(("net::ERR_PROXY_CONNECTION_FAILED", -130)));
        no_secret(&e);
    }
    // Неверный пароль SOCKS5 (RFC 1929): прокси отвечает отказом.
    let (socks, log) = socks5_proxy(HashMap::from([("target.test".to_string(), site)])).await;
    for scheme in ["socks5h", "socks5"] {
        let c = client(&tls, format!("{scheme}://user:{SECRET}@127.0.0.1:{}", socks.port()), site);
        let e = c.fetch(FetchRequest::navigate(&url)).await.unwrap_err();
        assert!(matches!(e, NetError::SocksConnectionFailed(_)), "{scheme}: {e:?}");
        assert_eq!(e.chrome_error(), Some(("net::ERR_SOCKS_CONNECTION_FAILED", -120)));
        no_secret(&e);
    }
    assert_eq!(log.lock().unwrap().auth_ok, [false, false]);
    // Прокси принял TCP и закрыл его до ответа на приветствие (убит в этот
    // момент): `ERR_SOCKS_CONNECTION_FAILED`, socks5_client_socket.cc:306-310;
    // отказ в TCP выше — `ERR_PROXY_CONNECTION_FAILED`, socks_connect_job.cc:166.
    let (dead, closed_by) = front().await;
    for scheme in ["socks5h", "socks5"] {
        let c = client(&tls, format!("{scheme}://user:{SECRET}@127.0.0.1:{}", dead.port()), site);
        let e = c.fetch(FetchRequest::navigate(&url)).await.unwrap_err();
        assert_eq!(e.chrome_error(), Some(("net::ERR_SOCKS_CONNECTION_FAILED", -120)), "{scheme}: {e:?}");
        no_secret(&e);
    }
    assert!(closed_by.load(Ordering::SeqCst) >= 2);
    assert_eq!(accepts.load(Ordering::SeqCst), 0);
}

/// Прокси принял TCP и молчит: истёк срок соединения — `Timeout`, а не отказ
/// SOCKS; к сайту напрямую не идём.
#[tokio::test]
async fn silent_socks_is_timeout() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let silent = l.local_addr().unwrap();
    tokio::spawn(async move {
        let mut keep = Vec::new();
        while let Ok((s, _)) = l.accept().await {
            keep.push(s);
        }
    });
    let (site, direct) = front().await;
    for scheme in ["socks5h", "socks5"] {
        let c = builder()
            .proxy(format!("{scheme}://user:{SECRET}@127.0.0.1:{}", silent.port()))
            .resolve(resolve("target.test", site))
            .allow_private(true)
            .connect_timeout(std::time::Duration::from_millis(300))
            .build()
            .unwrap();
        let url = format!("http://target.test:{}/", site.port());
        let e = tokio::time::timeout(std::time::Duration::from_secs(10), c.fetch(FetchRequest::navigate(&url)))
            .await
            .expect("срок соединения действует на рукопожатие SOCKS")
            .unwrap_err();
        assert_eq!(e, NetError::Timeout, "{scheme}");
    }
    assert_eq!(direct.load(Ordering::SeqCst), 0);
}

/// Обрыв посреди загрузки — ошибка, а не прямое соединение: соединений с
/// сайтом ровно столько, сколько открыл прокси.
#[tokio::test]
async fn cut_mid_transfer_never_direct() {
    // Тело через SOCKS5h-туннель обрывается сайтом.
    let (site, accepts) = cut_site().await;
    let (socks, log) = socks5_proxy(HashMap::from([("target.test".to_string(), site)])).await;
    let c = builder()
        .proxy(format!("socks5h://user:pass@127.0.0.1:{}", socks.port()))
        .resolve(resolve("target.test", site))
        .allow_private(true)
        .build()
        .unwrap();
    let url = format!("http://target.test:{}/", site.port());
    c.fetch(FetchRequest::navigate(&url)).await.unwrap_err();
    let through = log.lock().unwrap().targets.len();
    assert!(through >= 1);
    assert_eq!(accepts.load(Ordering::SeqCst), through);

    // То же через `socks5://` (имя цели — прокси, как `socks5h://`): обрыв —
    // сразу ошибка, а не ожидание срока; прямых соединений нет, хотя
    // локальное разрешение дало бы «передний» адрес.
    let (site, accepts) = cut_site().await;
    let (front, direct) = front().await;
    let (socks, log) = socks5_proxy(HashMap::from([("target.test".to_string(), site)])).await;
    let c = builder()
        .proxy(format!("socks5://user:pass@127.0.0.1:{}", socks.port()))
        .resolve(resolve("target.test", front))
        .allow_private(true)
        .build()
        .unwrap();
    let url = format!("http://target.test:{}/", front.port());
    let e = tokio::time::timeout(std::time::Duration::from_secs(5), c.fetch(FetchRequest::navigate(&url)))
        .await
        .expect("ошибка обрыва — без ожидания")
        .unwrap_err();
    assert!(!matches!(e, NetError::Timeout), "{e:?}");
    assert_eq!(direct.load(Ordering::SeqCst), 0);
    let through = log.lock().unwrap().targets.len();
    assert!(through >= 1);
    assert_eq!(accepts.load(Ordering::SeqCst), through);

    // `http://` через HTTP-прокси: прокси сам отдаёт обрезанное тело.
    let (site, accepts) = cut_site().await;
    let t = trap(site, None, |_| Act::ReplyClose(cut_response())).await;
    let c = builder()
        .proxy(format!("http://127.0.0.1:{}", t.addr.port()))
        .resolve(resolve("target.test", site))
        .allow_private(true)
        .build()
        .unwrap();
    let url = format!("http://target.test:{}/", site.port());
    c.fetch(FetchRequest::navigate(&url)).await.unwrap_err();
    assert!(t.heads.lock().unwrap()[0].1.starts_with(&format!("GET {url} HTTP/1.1\r\n")));
    assert_eq!(accepts.load(Ordering::SeqCst), 0);

    // Туннель CONNECT рвётся посреди рукопожатия TLS с сайтом.
    let (tls, site, accepts) = https_site().await;
    let t = trap(site, None, |_| Act::Tunnel(Some(100))).await;
    let c = client(&tls, format!("http://127.0.0.1:{}", t.addr.port()), site);
    let url = format!("https://target.test:{}/echo", site.port());
    c.fetch(FetchRequest::navigate(&url)).await.unwrap_err();
    assert_eq!(accepts.load(Ordering::SeqCst), t.upstream.load(Ordering::SeqCst));

    // Прокси закрыл соединение, не ответив на CONNECT.
    let (tls, site, accepts) = https_site().await;
    let t = trap(site, None, |_| Act::Close).await;
    let c = client(&tls, format!("http://127.0.0.1:{}", t.addr.port()), site);
    let url = format!("https://target.test:{}/echo", site.port());
    let e = c.fetch(FetchRequest::navigate(&url)).await.unwrap_err();
    assert_eq!(e.chrome_error(), Some(("net::ERR_EMPTY_RESPONSE", -324)), "{e:?}");
    assert_eq!(accepts.load(Ordering::SeqCst), 0);
}

/// Обрыв до ответа на CONNECT — ошибки сокета, как у `HttpStreamParser`
/// (http_stream_parser.cc:851-885): ни байта на свежем соединении —
/// `ERR_EMPTY_RESPONSE`; часть заголовков — `ERR_RESPONSE_HEADERS_TRUNCATED`
/// (URL туннеля `https://`). Закрытие повторно используемого после 407
/// соединения — один повтор по новому (http_proxy_connect_job.cc:837-866).
#[tokio::test]
async fn tunnel_closed_before_reply() {
    let cases: [(&str, Act, &str, i32); 2] = [
        ("close", Act::Close, "net::ERR_EMPTY_RESPONSE", -324),
        ("truncated", Act::ReplyClose(b"HTTP/1.1 200 Connection Established\r\nX-A: b".to_vec()), "net::ERR_RESPONSE_HEADERS_TRUNCATED", -357),
    ];
    for (name, act, chrome, code) in cases {
        let (tls, site, accepts) = https_site().await;
        let t = trap(site, None, move |_| act.clone()).await;
        let c = client(&tls, format!("http://user:{SECRET}@127.0.0.1:{}", t.addr.port()), site);
        let url = format!("https://target.test:{}/echo", site.port());
        let e = c.fetch(FetchRequest::navigate(&url)).await.unwrap_err();
        assert_eq!(e.chrome_error(), Some((chrome, code)), "{name}: {e:?}");
        no_secret(&e);
        assert_eq!(t.heads.lock().unwrap().len(), 1, "{name}");
        assert_eq!(accepts.load(Ordering::SeqCst), 0, "{name}");
    }

    let (tls, site, accepts) = https_site().await;
    let calls = AtomicUsize::new(0);
    let t = trap(site, None, move |_| match calls.fetch_add(1, Ordering::SeqCst) {
        0 => Act::Reply(
            b"HTTP/1.1 407 Proxy Authentication Required\r\n\
              Proxy-Authenticate: Basic realm=\"t\"\r\nContent-Length: 0\r\n\r\n"
                .to_vec(),
        ),
        1 => Act::Close,
        _ => Act::Tunnel(None),
    })
    .await;
    let c = client(&tls, format!("http://user:{SECRET}@127.0.0.1:{}", t.addr.port()), site);
    let url = format!("https://target.test:{}/echo", site.port());
    assert_eq!(c.fetch(FetchRequest::navigate(&url)).await.unwrap().status, 200);
    let host = format!("target.test:{}", site.port());
    assert_eq!(
        *t.heads.lock().unwrap(),
        [(0, connect_head(&host, None)), (0, connect_head(&host, Some(BASIC))), (1, connect_head(&host, Some(BASIC)))]
    );
    assert_eq!(accepts.load(Ordering::SeqCst), 1);
}

/// Сертификат HTTPS-прокси не прошёл проверку — `ERR_PROXY_CERTIFICATE_INVALID`
/// (`HttpProxyConnectJob::DoSSLConnectComplete`, http_proxy_connect_job.cc),
/// а не ошибка сертификата сайта; к сайту не идём.
#[tokio::test]
async fn proxy_certificate_invalid() {
    let (tls, site, accepts) = https_site().await;
    // Второй независимый CA: его сертификат `localhost` клиенту чужой.
    let other = common::tls();
    let t = trap(site, Some(other.acceptor.clone()), |_| Act::Tunnel(None)).await;
    let c = client(&tls, format!("https://user:{SECRET}@localhost:{}", t.addr.port()), site);
    let url = format!("https://target.test:{}/echo", site.port());
    let e = c.fetch(FetchRequest::navigate(&url)).await.unwrap_err();
    assert!(matches!(e, NetError::ProxyCertificateInvalid(_)), "{e:?}");
    assert_eq!(e.chrome_error(), Some(("net::ERR_PROXY_CERTIFICATE_INVALID", -136)));
    no_secret(&e);
    assert!(t.heads.lock().unwrap().is_empty());
    assert_eq!(accepts.load(Ordering::SeqCst), 0);
}

/// Расширения первого ClientHello на `l` (запись TLS до конца; затем закрытие).
async fn client_hello_extensions(l: TcpListener) -> Vec<(u16, Vec<u8>)> {
    let (mut tcp, _) = l.accept().await.unwrap();
    let mut rec = [0u8; 5];
    tcp.read_exact(&mut rec).await.unwrap();
    assert_eq!(rec[0], 0x16);
    let mut body = vec![0u8; u16::from_be_bytes([rec[3], rec[4]]) as usize];
    tcp.read_exact(&mut body).await.unwrap();
    assert_eq!(body[0], 0x01);
    // type 1, длина 3, версия 2, random 32.
    let mut i = 4 + 2 + 32;
    i += 1 + body[i] as usize;
    i += 2 + u16::from_be_bytes([body[i], body[i + 1]]) as usize;
    i += 1 + body[i] as usize;
    let end = i + 2 + u16::from_be_bytes([body[i], body[i + 1]]) as usize;
    i += 2;
    let mut ext = Vec::new();
    while i < end {
        let ty = u16::from_be_bytes([body[i], body[i + 1]]);
        let len = u16::from_be_bytes([body[i + 2], body[i + 3]]) as usize;
        ext.push((ty, body[i + 4..i + 4 + len].to_vec()));
        i += 4 + len;
    }
    ext
}

/// TLS к HTTPS-прокси — тот же отпечаток, но ALPN только `http/1.1`
/// (`HttpServerProperties::MaybeForceHTTP11`, http_server_properties.cc:302-313,
/// без CONNECT поверх HTTP/2) и потому без ALPS: ALPS идёт только для
/// протоколов из ALPN (ssl_client_socket_impl.cc:819-835). ECH GREASE —
/// как к сайту.
#[tokio::test]
async fn proxy_tls_alpn_http11_only() {
    let (tls, site, _) = https_site().await;
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let hello = tokio::spawn(client_hello_extensions(l));
    let c = client(&tls, format!("https://localhost:{port}"), site);
    let url = format!("https://target.test:{}/echo", site.port());
    c.fetch(FetchRequest::navigate(&url)).await.unwrap_err();
    let ext = hello.await.unwrap();
    let types: Vec<u16> = ext.iter().map(|e| e.0).collect();
    let alpn = &ext.iter().find(|e| e.0 == 16).expect("ALPN").1;
    assert_eq!(alpn.as_slice(), b"\x00\x09\x08http/1.1");
    assert!(!types.contains(&17513) && !types.contains(&17613), "{types:?}");
    assert!(types.contains(&0xfe0d), "{types:?}");
    // SNI — имя прокси.
    let sni = &ext.iter().find(|e| e.0 == 0).expect("SNI").1;
    assert!(sni.ends_with(b"localhost"));
}

/// `http://` через HTTP-прокси — без туннеля (http_network_transaction.cc:1449-1495):
/// `Proxy-Connection: keep-alive` вместо `Connection`; первый запрос без
/// `Proxy-Authorization` (учётка из URL прокси не упреждающая); 407 с
/// `Basic` — слив тела и повтор по тому же соединению с авторизацией сразу
/// после `Proxy-Connection`; дальше авторизация упреждающая — и для GET, и
/// для CONNECT (один `HttpAuthCache`).
#[tokio::test]
async fn http_via_proxy_auth() {
    let (tls, site, accepts) = https_site().await;
    let t = trap(site, None, |req| {
        let authed = req.contains(&format!("\r\nProxy-Authorization: {BASIC}\r\n"));
        match (req.starts_with("CONNECT "), authed) {
            (true, true) => Act::Tunnel(None),
            (false, true) => Act::Reply(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec()),
            _ => Act::Reply(
                b"HTTP/1.1 407 Proxy Authentication Required\r\n\
                  Proxy-Authenticate: Basic realm=\"t\"\r\nContent-Length: 6\r\n\r\ndenied"
                    .to_vec(),
            ),
        }
    })
    .await;
    let c = client(&tls, format!("http://user:{SECRET}@127.0.0.1:{}", t.addr.port()), site);
    let a = format!("http://a.test:{}/", site.port());
    let b = format!("http://b.test:{}/", site.port());
    for url in [&a, &b] {
        let r = c.fetch(FetchRequest::navigate(url)).await.unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, b"ok".as_slice()), "{url}");
    }
    let https = format!("https://target.test:{}/echo", site.port());
    assert_eq!(c.fetch(FetchRequest::navigate(&https)).await.unwrap().status, 200);
    let heads = t.heads.lock().unwrap().clone();
    assert_eq!(heads.len(), 4, "{heads:?}");
    let start = |url: &str| {
        let host = url.trim_start_matches("http://").trim_end_matches('/');
        format!("GET {url} HTTP/1.1\r\nHost: {host}\r\nProxy-Connection: keep-alive\r\n")
    };
    let auth = format!("Proxy-Authorization: {BASIC}\r\n");
    assert!(heads[0].1.starts_with(&start(&a)), "{}", heads[0].1);
    assert!(!heads[0].1.contains("Proxy-Authorization") && !heads[0].1.contains("\r\nConnection:"));
    assert!(heads[1].1.starts_with(&(start(&a) + &auth)), "{}", heads[1].1);
    assert_eq!(heads[0].1.len() + auth.len(), heads[1].1.len());
    assert_eq!(heads[0].0, heads[1].0);
    assert!(heads[2].1.starts_with(&(start(&b) + &auth)), "{}", heads[2].1);
    assert_eq!(heads[3].1, connect_head(&format!("target.test:{}", site.port()), Some(BASIC)));
    assert_eq!(accepts.load(Ordering::SeqCst), 1);
}

/// `http://` через HTTP-прокси: 407 без учётных данных или с отвергнутыми —
/// ответ странице (у Chrome без обработчика авторизации — тело 407), без
/// повтора отвергнутых.
#[tokio::test]
async fn http_via_proxy_407_to_page() {
    for creds in [false, true] {
        let (tls, site, accepts) = https_site().await;
        let t = trap(site, None, |_| {
            Act::Reply(
                b"HTTP/1.1 407 Proxy Authentication Required\r\n\
                  Proxy-Authenticate: Basic realm=\"t\"\r\nContent-Length: 6\r\n\r\ndenied"
                    .to_vec(),
            )
        })
        .await;
        let userinfo = if creds { format!("user:{SECRET}@") } else { String::new() };
        let c = client(&tls, format!("http://{userinfo}127.0.0.1:{}", t.addr.port()), site);
        let url = format!("http://a.test:{}/", site.port());
        let r = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
        assert_eq!((r.status, r.body.as_slice()), (407, b"denied".as_slice()));
        let heads = t.heads.lock().unwrap().clone();
        assert_eq!(heads.len(), if creds { 2 } else { 1 }, "{creds}");
        // Отвергнутые не упреждаются в следующем запросе.
        if creds {
            c.fetch(FetchRequest::navigate(&url)).await.unwrap();
            let heads = t.heads.lock().unwrap().clone();
            assert_eq!(heads.len(), 4);
            assert!(!heads[2].1.contains("Proxy-Authorization"));
        }
        assert_eq!(accepts.load(Ordering::SeqCst), 0);
    }
}

/// `http://` через HTTPS-прокси — тот же запрос в абсолютной форме внутри TLS прокси, без CONNECT и прямых
/// соединений.
#[tokio::test]
async fn http_via_https_proxy() {
    let (tls, site, accepts) = https_site().await;
    let t = trap(site, Some(tls.acceptor.clone()), |_| Act::Reply(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec())).await;
    let c = client(&tls, format!("https://localhost:{}", t.addr.port()), site);
    let url = format!("http://target.test:{}/x", site.port());
    for _ in 0..2 {
        let r = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, b"ok".as_slice()));
    }
    let heads = t.heads.lock().unwrap().clone();
    assert_eq!(heads.len(), 2);
    for (_, h) in &heads {
        assert!(h.starts_with(&format!("GET {url} HTTP/1.1\r\nHost: target.test:{}\r\nProxy-Connection: keep-alive\r\n", site.port())), "{h}");
    }
    assert_eq!((t.upstream.load(Ordering::SeqCst), accepts.load(Ordering::SeqCst)), (0, 0));
}

/// «Передний» адрес сайта для прямых соединений: принимает, считает и
/// закрывает. Его отдало бы локальное разрешение имён (`--resolve`); прокси
/// знает настоящий адрес сайта по имени, так что прямое соединение или
/// локальный DNS видны только здесь.
async fn front() -> (SocketAddr, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = l.accept().await else { return };
            n2.fetch_add(1, Ordering::SeqCst);
            drop(tcp);
        }
    });
    (addr, n)
}

/// `socks5://` — как у Chrome: в SOCKS5 всегда имя цели (`ATYP` 3,
/// `SOCKS5ClientSocket::BuildHandshakeWriteBuffer`, socks5_client_socket.cc:337-357),
/// ни одного разрешения целевого имени у нас. Документ и подресурс идут в SOCKS по имени, прямых соединений нет.
#[tokio::test]
async fn socks5_sends_target_name() {
    let (tls, site, accepts) = https_site().await;
    let (front, direct) = front().await;
    let (socks, log) = socks5_proxy(HashMap::from([("target.test".to_string(), site)])).await;
    let c = builder()
        .ca_pem(tls.ca_pem.clone().into_bytes())
        .proxy(format!("socks5://user:pass@127.0.0.1:{}", socks.port()))
        .resolve(resolve("target.test", front))
        .allow_private(true)
        .build()
        .unwrap();
    let url = format!("https://target.test:{}/echo", front.port());
    assert_eq!(c.fetch(FetchRequest::navigate(&url)).await.unwrap().status, 200);
    assert_eq!(c.fetch(FetchRequest::navigate(format!("{url}?2"))).await.unwrap().status, 200);
    assert_eq!(c.local_resolutions(), 0);
    assert_eq!(direct.load(Ordering::SeqCst), 0);
    let g = log.lock().unwrap();
    assert!(!g.targets.is_empty());
    assert!(g.targets.iter().all(|t| *t == format!("domain:target.test:{}", front.port())), "{:?}", g.targets);
    assert_eq!(accepts.load(Ordering::SeqCst), g.targets.len());
}

/// Имя цели разрешает прокси (`http`, `https`, `socks5h`, `socks5`): у нас ни
/// одного разрешения имени (у Chrome SOCKS5 всегда шлёт имя,
/// socks5_client_socket.cc:337-357).
#[tokio::test]
async fn target_dns_on_proxy() {
    let tls = tls();
    let https = https_server(tls.acceptor.clone()).await;
    let url = format!("https://target.test:{}/echo", https.port());
    let map = HashMap::from([("target.test".to_string(), https)]);
    let get = |c: Client| {
        let url = url.clone();
        async move {
            assert_eq!(c.fetch(FetchRequest::navigate(&url)).await.unwrap().status, 200);
            c.local_resolutions()
        }
    };
    let ca = || tls.ca_pem.clone().into_bytes();

    let (http, log) = http_proxy(map.clone()).await;
    let c = builder().ca_pem(ca()).proxy(format!("http://user:pass@127.0.0.1:{}", http.port())).allow_private(true).build().unwrap();
    assert_eq!(get(c).await, 0);
    assert_eq!(log.lock().unwrap().targets.len(), 2);

    // HTTPS-прокси: CONNECT внутри TLS до прокси (тот же CA, имя `localhost`).
    let t = trap(https, Some(tls.acceptor.clone()), |_| Act::Tunnel(None)).await;
    let c = builder().ca_pem(ca()).proxy(format!("https://localhost:{}", t.addr.port())).allow_private(true).build().unwrap();
    assert_eq!(get(c).await, 0);
    assert_eq!(*t.heads.lock().unwrap(), [(0, connect_head(&format!("target.test:{}", https.port()), None))]);

    let (socks, log) = socks5_proxy(map.clone()).await;
    let c = builder().ca_pem(ca()).proxy(format!("socks5h://user:pass@127.0.0.1:{}", socks.port())).allow_private(true).build().unwrap();
    assert_eq!(get(c).await, 0);
    assert_eq!(log.lock().unwrap().targets, [format!("domain:target.test:{}", https.port())]);

    // `socks5://` с логином и паролем — тоже имя на прокси.
    let (socks, log) = socks5_proxy(map.clone()).await;
    let c = builder().ca_pem(ca()).proxy(format!("socks5://user:pass@127.0.0.1:{}", socks.port())).allow_private(true).build().unwrap();
    assert_eq!(get(c).await, 0);
    let g = log.lock().unwrap();
    assert_eq!(g.auth_ok, [true]);
    assert_eq!(g.targets, [format!("domain:target.test:{}", https.port())]);
}

/// Неверный URL прокси — `Config` без пароля в тексте.
#[test]
fn config_error_hides_password() {
    for p in [format!("http://user:{SECRET}@"), format!("http://user:{SECRET}@[::1:80")] {
        let Err(e) = builder().proxy(&p).build() else { panic!("{}", p.replace(SECRET, "***")) };
        assert!(matches!(e, NetError::Config(_)), "{e:?}");
        no_secret(&e);
    }
}

/// SOCKS5, не принявший ни одного предложенного метода (ответ `05 FF`, RFC 1928, 3).
async fn socks5_no_method() -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            tokio::spawn(async move {
                let mut h = [0u8; 2];
                tcp.read_exact(&mut h).await?;
                let mut methods = vec![0u8; h[1] as usize];
                tcp.read_exact(&mut methods).await?;
                tcp.write_all(&[5, 0xff]).await?;
                std::io::Result::Ok(())
            });
        }
    });
    addr
}

/// SOCKS5 без аутентификации: на CONNECT отвечает отказом `rep` (RFC 1928, 6).
async fn socks5_refusing(rep: u8) -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            tokio::spawn(async move {
                let mut h = [0u8; 2];
                tcp.read_exact(&mut h).await?;
                let mut methods = vec![0u8; h[1] as usize];
                tcp.read_exact(&mut methods).await?;
                tcp.write_all(&[5, 0]).await?;
                let mut req = [0u8; 4];
                tcp.read_exact(&mut req).await?;
                let mut rest = [0u8; 300];
                let _ = tokio::time::timeout(std::time::Duration::from_millis(100), tcp.read(&mut rest)).await;
                tcp.write_all(&[5, rep, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
                std::io::Result::Ok(())
            });
        }
    });
    addr
}

/// Сбой прокси при навигации — ошибка навигации с кодом Chrome; к сайту не идём.
#[tokio::test]
async fn proxy_failures_are_navigation_errors() {
    fn check<T>(name: &str, r: Result<T, NetError>, chrome: (&str, i32)) {
        let e = r.map(|_| ()).unwrap_err();
        assert_eq!(e.chrome_error(), Some(chrome), "{name}: {e:?}");
        no_secret(&e);
    }

    // SOCKS5: отказ в CONNECT (ненулевой REP).
    let (tls, site, accepts) = https_site().await;
    let url = format!("https://target.test:{}/echo", site.port());
    for rep in [1u8, 2, 5] {
        let socks = socks5_refusing(rep).await;
        let c = client(&tls, format!("socks5h://127.0.0.1:{}", socks.port()), site);
        check(&format!("socks rep {rep}"), c.fetch(FetchRequest::navigate(&url)).await, ("net::ERR_SOCKS_CONNECTION_FAILED", -120));
    }

    // SOCKS5: ни один метод не принят.
    let socks = socks5_no_method().await;
    let c = client(&tls, format!("socks5h://127.0.0.1:{}", socks.port()), site);
    check("socks no method", c.fetch(FetchRequest::navigate(&url)).await, ("net::ERR_SOCKS_CONNECTION_FAILED", -120));

    // HTTPS-прокси с чужим сертификатом.
    let other = common::tls();
    let t = trap(site, Some(other.acceptor.clone()), |_| Act::Tunnel(None)).await;
    let c = client(&tls, format!("https://user:{SECRET}@localhost:{}", t.addr.port()), site);
    check("proxy cert", c.fetch(FetchRequest::navigate(&url)).await, ("net::ERR_PROXY_CERTIFICATE_INVALID", -136));
    assert!(t.heads.lock().unwrap().is_empty());

    // Прокси обрывает туннель: без ответа на CONNECT и на полуслове.
    let cases: [(&str, Act, (&str, i32)); 2] = [
        ("close", Act::Close, ("net::ERR_EMPTY_RESPONSE", -324)),
        (
            "truncated",
            Act::ReplyClose(b"HTTP/1.1 200 Connection Established\r\nX-A: b".to_vec()),
            ("net::ERR_RESPONSE_HEADERS_TRUNCATED", -357),
        ),
    ];
    for (name, act, chrome) in cases {
        let t = trap(site, None, move |_| act.clone()).await;
        let c = client(&tls, format!("http://user:{SECRET}@127.0.0.1:{}", t.addr.port()), site);
        check(name, c.fetch(FetchRequest::navigate(&url)).await, chrome);
    }

    // Туннель оборван после `200` на CONNECT, посреди ответа сайта: ошибка сайта (TLS поверх
    // туннеля), не прокси. У Chrome EOF в рукопожатии — `ERR_CONNECTION_CLOSED` (-100,
    // socket_bio_adapter.cc:184-187); `chrome_error` пока размечает только отказы прокси, поэтому
    // здесь проверяем, что это не код прокси/туннеля.
    let t = trap(site, None, |_| Act::Tunnel(Some(10))).await;
    let c = client(&tls, format!("http://user:{SECRET}@127.0.0.1:{}", t.addr.port()), site);
    let e = c.fetch(FetchRequest::navigate(&url)).await.map(|_| ()).unwrap_err();
    assert!(matches!(e, NetError::Connect(_)), "{e:?}");
    // Не код прокси/туннеля; -100 (как у Chrome) допустим после починки долга (net/SPEC.md «Не сделано»).
    assert!(matches!(e.chrome_error(), None | Some((_, -100))), "{e:?}");
    no_secret(&e);
    // Рукопожатие повторяется один раз, с новым туннелем (ssl_connect_job.cc:485).
    assert_eq!(t.heads.lock().unwrap().len(), 2);
    assert_eq!(accepts.load(Ordering::SeqCst), 2);
}
