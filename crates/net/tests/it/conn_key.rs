//! Ключ группы соединений как в Chrome 157 (`ClientSocketPool::GroupId`,
//! client_socket_pool_manager.cc; `SpdySessionKey`; `SSLClientSessionCache::Key`):
//! запрос без учётных данных (privacy mode, `URLRequestHttpJob::DeterminePrivacyMode`)
//! и запрос с другим `NetworkAnonymizationKey` (сайт верхнего уровня, межсайтовый
//! кадр) идут в свои соединения, сессии HTTP/2 и возобновление TLS. Сервер считает
//! принятые соединения и возобновлённые рукопожатия, читает ClientHello.

use std::{
    collections::HashMap,
    convert::Infallible,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{Response, service::service_fn};
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
};
use tokio_rustls::{TlsAcceptor, rustls::HandshakeKind};
use untra_net::{
    Client, ClientBuilder, Credentials, Destination, FetchRequest, RedirectMode, ReferrerPolicy, RequestMode, RequestSource,
    ResolveOverride, Subresource, WebSocketRequest, cookies::PartitionNonce,
};

use crate::{
    common::{http_proxy, profile, read_head, tls},
    tls_requests::extensions,
};

/// Принятые и открытые сейчас соединения, вид рукопожатия каждого (TLS).
#[derive(Default)]
struct Conns {
    accepted: AtomicUsize,
    live: AtomicUsize,
    handshakes: Mutex<Vec<Option<HandshakeKind>>>,
    /// Есть ли в ClientHello каждого соединения билет (pre_shared_key).
    offers: Mutex<Vec<bool>>,
}

/// Расширение pre_shared_key (RFC 8446 4.2.11).
const PRE_SHARED_KEY: u16 = 41;

impl Conns {
    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }

    fn handshakes(&self) -> Vec<Option<HandshakeKind>> {
        self.handshakes.lock().unwrap().clone()
    }

    fn offers(&self) -> Vec<bool> {
        self.offers.lock().unwrap().clone()
    }

    /// Ждёт, пока сервер закроет все соединения, и даёт клиенту это заметить.
    async fn wait_closed(&self) {
        let closed = async {
            while self.live.load(Ordering::SeqCst) > 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let live = || self.live.load(Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(10), closed).await.unwrap_or_else(|_| panic!("соединения не закрыты: {}", live()));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn ok() -> Result<Response<Full<Bytes>>, Infallible> {
    Ok(Response::builder()
        .header("content-type", "text/javascript")
        .body(Full::new(Bytes::from_static(b"ok")))
        .unwrap())
}

/// HTTP/1.1 с keep-alive.
async fn h1_server(conns: Arc<Conns>) -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = l.accept().await else { return };
            conns.accepted.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(tcp), service_fn(|_| ok()))
                    .await;
            });
        }
    });
    addr
}

/// Предлагает ли ClientHello возобновление сессии; байты остаются в сокете.
async fn offers_psk(tcp: &TcpStream) -> bool {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = tcp.peek(&mut buf).await.unwrap();
        assert!(n > 0, "соединение закрыто до ClientHello");
        let len = if n < 5 { usize::MAX } else { 5 + usize::from(u16::from_be_bytes([buf[3], buf[4]])) };
        if n >= len {
            return extensions(&buf[5..len]).contains_key(&PRE_SHARED_KEY);
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// HTTPS с HTTP/2. `one_shot` — соединение закрывается (GOAWAY) после первого ответа.
async fn h2_server(acceptor: TlsAcceptor, conns: Arc<Conns>, one_shot: bool) -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = l.accept().await else { return };
            conns.accepted.fetch_add(1, Ordering::SeqCst);
            conns.live.fetch_add(1, Ordering::SeqCst);
            let conns = conns.clone();
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let offer = offers_psk(&tcp).await;
                conns.offers.lock().unwrap().push(offer);
                if let Ok(tls) = acceptor.accept(tcp).await {
                    conns.handshakes.lock().unwrap().push(tls.get_ref().1.handshake_kind());
                    let (done, mut answered) = tokio::sync::mpsc::unbounded_channel::<()>();
                    let svc = service_fn(move |_| {
                        let done = done.clone();
                        async move {
                            let r = ok().await;
                            let _ = done.send(());
                            r
                        }
                    });
                    let conn = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                        .serve_connection(TokioIo::new(tls), svc);
                    let mut conn = std::pin::pin!(conn);
                    if one_shot {
                        tokio::select! {
                            _ = conn.as_mut() => {}
                            _ = answered.recv() => {
                                conn.as_mut().graceful_shutdown();
                                let _ = conn.as_mut().await;
                            }
                        }
                    } else {
                        let _ = conn.await;
                    }
                }
                conns.live.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    addr
}

/// Клиент, у которого `target.test`, `a.test`, `b.test` ведут на `addr`.
fn https_client(ca_pem: String, addr: SocketAddr) -> Client {
    https_builder(ca_pem, addr).build().unwrap()
}

fn https_builder(ca_pem: String, addr: SocketAddr) -> ClientBuilder {
    let mut b = Client::builder(profile()).ca_pem(ca_pem.into_bytes()).allow_private(true);
    for h in ["target.test", "a.test", "b.test"] {
        let r: ResolveOverride = format!("{h}:{}:{}", addr.port(), addr.ip()).parse().unwrap();
        b = b.resolve(r);
    }
    b
}

/// Подресурс документа происхождения `doc` (верхний уровень — `top`).
pub(crate) fn sub(doc: &str, destination: Destination, mode: RequestMode, credentials: Credentials) -> Subresource {
    Subresource {
        destination,
        mode,
        credentials,
        initiator: doc.to_string(),
        referrer: Some(format!("{doc}/")),
        referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
        async_or_defer: false,
        synchronous: false,
        headers: Vec::new(),
        redirect: RedirectMode::Follow,
        source: RequestSource::Fetch,
        use_cors_preflight: false,
    }
}

async fn get(c: &Client, url: &str, top: &str, s: Subresource) {
    let mut req = FetchRequest::subresource(url, s);
    req.top_frame = Some(top.to_string());
    let r = c.fetch(req).await.expect("запрос");
    assert_eq!((r.status, r.body.as_slice()), (200, &b"ok"[..]));
}

/// `fetch()` того же происхождения с режимом учётных данных `credentials`.
async fn same_origin_fetch(c: &Client, origin: &str, i: usize, credentials: Credentials) {
    let s = sub(origin, Destination::Empty, RequestMode::Cors, credentials);
    get(c, &format!("{origin}/r{i}"), origin, s).await;
}

/// h2: запрос без учётных данных — в своё соединение; с одинаковым режимом —
/// одно соединение на режим.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h2_privacy_mode_splits_sessions() {
    let t = tls();
    let conns = Arc::new(Conns::default());
    let addr = h2_server(t.acceptor, conns.clone(), false).await;
    let c = https_client(t.ca_pem, addr);
    let origin = format!("https://target.test:{}", addr.port());
    same_origin_fetch(&c, &origin, 0, Credentials::Include).await;
    same_origin_fetch(&c, &origin, 1, Credentials::Include).await;
    assert_eq!(conns.accepted(), 1, "два запроса с учётными данными — одна сессия");
    same_origin_fetch(&c, &origin, 2, Credentials::Omit).await;
    assert_eq!(conns.accepted(), 2, "credentials: omit — отдельная сессия");
    same_origin_fetch(&c, &origin, 3, Credentials::Omit).await;
    same_origin_fetch(&c, &origin, 4, Credentials::Include).await;
    // `same-origin` к своему происхождению — с учётными данными.
    same_origin_fetch(&c, &origin, 5, Credentials::SameOrigin).await;
    assert_eq!(conns.accepted(), 2);
}

/// h1 с keep-alive: то же для пула HTTP/1.1.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h1_privacy_mode_splits_connections() {
    let conns = Arc::new(Conns::default());
    let addr = h1_server(conns.clone()).await;
    let c = Client::builder(profile()).allow_private(true).build().unwrap();
    let origin = format!("http://127.0.0.1:{}", addr.port());
    same_origin_fetch(&c, &origin, 0, Credentials::Include).await;
    same_origin_fetch(&c, &origin, 1, Credentials::Include).await;
    assert_eq!(conns.accepted(), 1, "два запроса с учётными данными — одно соединение");
    same_origin_fetch(&c, &origin, 2, Credentials::Omit).await;
    assert_eq!(conns.accepted(), 2, "credentials: omit — отдельное соединение");
    same_origin_fetch(&c, &origin, 3, Credentials::Omit).await;
    same_origin_fetch(&c, &origin, 4, Credentials::Include).await;
    assert_eq!(conns.accepted(), 2);
}

/// Шрифт (режим cors, учётные данные `same-origin`: css_font_face_src_value.cc)
/// с другого происхождения идёт без учётных данных — отдельно от скрипта того
/// же сервера.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cross_origin_font_is_anonymous() {
    let t = tls();
    let conns = Arc::new(Conns::default());
    let addr = h2_server(t.acceptor, conns.clone(), false).await;
    let c = https_client(t.ca_pem, addr);
    let top = format!("https://a.test:{}", addr.port());
    let cdn = format!("https://target.test:{}", addr.port());
    let script = sub(&top, Destination::Script, RequestMode::NoCors, Credentials::Include);
    get(&c, &format!("{cdn}/s.js"), &top, script).await;
    assert_eq!(conns.accepted(), 1);
    // Ответ без `access-control-allow-origin`: проверка CORS отклонит его, но
    // соединение уже открыто — его и считаем.
    let font = sub(&top, Destination::Font, RequestMode::Cors, Credentials::SameOrigin);
    let mut req = FetchRequest::subresource(format!("{cdn}/f.woff2"), font);
    req.top_frame = Some(top.clone());
    let _ = c.fetch(req).await;
    assert_eq!(conns.accepted(), 2, "межсайтовый шрифт — без учётных данных, своя сессия");
}

/// `NetworkAnonymizationKey`: два сайта верхнего уровня к одному CDN — два
/// соединения; межсайтовый кадр того же верхнего уровня — третье; повтор с
/// тем же ключом соединения не открывает.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn top_level_site_splits_connections() {
    let t = tls();
    let conns = Arc::new(Conns::default());
    let addr = h2_server(t.acceptor, conns.clone(), false).await;
    let c = https_client(t.ca_pem, addr);
    let port = addr.port();
    let (a, b) = (format!("https://a.test:{port}"), format!("https://b.test:{port}"));
    let cdn = |i: usize| format!("https://target.test:{port}/s{i}.js");
    let script = |doc: &str| sub(doc, Destination::Script, RequestMode::NoCors, Credentials::Include);
    get(&c, &cdn(0), &a, script(&a)).await;
    get(&c, &cdn(1), &a, script(&a)).await;
    assert_eq!(conns.accepted(), 1, "один сайт верхнего уровня — одна сессия");
    get(&c, &cdn(2), &b, script(&b)).await;
    assert_eq!(conns.accepted(), 2, "другой сайт верхнего уровня — своя сессия");
    // Кадр b.test внутри a.test: верхний уровень a.test, межсайтовый.
    get(&c, &cdn(3), &a, script(&b)).await;
    assert_eq!(conns.accepted(), 3, "межсайтовый кадр — своя сессия");
    get(&c, &cdn(4), &a, script(&b)).await;
    get(&c, &cdn(5), &b, script(&b)).await;
    get(&c, &cdn(6), &a, script(&a)).await;
    assert_eq!(conns.accepted(), 3);
}

/// Возобновление TLS не пересекает режимы: первая сессия без учётных данных —
/// полное рукопожатие, хотя билет для запросов с учётными данными есть; затем
/// каждый режим возобновляет свою сессию.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tls_resumption_stays_within_privacy_mode() {
    let t = tls();
    let conns = Arc::new(Conns::default());
    let addr = h2_server(t.acceptor, conns.clone(), true).await;
    let c = https_client(t.ca_pem, addr);
    let origin = format!("https://target.test:{}", addr.port());
    let modes = [Credentials::Include, Credentials::Omit, Credentials::Include, Credentials::Omit];
    for (i, m) in modes.into_iter().enumerate() {
        same_origin_fetch(&c, &origin, i, m).await;
        conns.wait_closed().await;
    }
    let resumed: Vec<bool> = conns.handshakes().iter().map(|k| *k == Some(HandshakeKind::Resumed)).collect();
    assert_eq!(resumed, [false, false, true, true], "рукопожатия: {:?}", conns.handshakes());
    assert_eq!(conns.offers(), [false, false, true, true], "билет в ClientHello");
}

/// То же для сайтов верхнего уровня: билет, полученный под одним сайтом, в
/// ClientHello под другим не предъявляется.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tls_resumption_stays_within_top_level_site() {
    let t = tls();
    let conns = Arc::new(Conns::default());
    let addr = h2_server(t.acceptor, conns.clone(), true).await;
    let c = https_client(t.ca_pem, addr);
    let port = addr.port();
    let (a, b) = (format!("https://a.test:{port}"), format!("https://b.test:{port}"));
    for (i, top) in [&a, &b, &a, &b].into_iter().enumerate() {
        let script = sub(top, Destination::Script, RequestMode::NoCors, Credentials::Include);
        get(&c, &format!("https://target.test:{port}/s{i}.js"), top, script).await;
        conns.wait_closed().await;
    }
    assert_eq!(conns.accepted(), 4);
    assert_eq!(conns.offers(), [false, false, true, true], "билет в ClientHello");
}

/// `wss://` предъявляет билет, полученный по `https://` тем же ключом: в
/// `SSLClientSessionCache::Key` нет ни версии HTTP, ни вида пула. Под другим
/// сайтом верхнего уровня билета нет.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn websocket_shares_tls_sessions_with_https() {
    let t = tls();
    let conns = Arc::new(Conns::default());
    let addr = h2_server(t.acceptor, conns.clone(), true).await;
    let c = https_client(t.ca_pem, addr);
    let port = addr.port();
    let (a, b) = (format!("https://a.test:{port}"), format!("https://b.test:{port}"));
    let script = sub(&a, Destination::Script, RequestMode::NoCors, Credentials::Include);
    get(&c, &format!("https://target.test:{port}/s.js"), &a, script).await;
    conns.wait_closed().await;
    for top in [&b, &a] {
        let req = WebSocketRequest {
            url: format!("wss://target.test:{port}/"),
            origin: top.clone(),
            top_frame: Some(top.clone()),
            protocols: Vec::new(),
            opaque_top_level: None,
            extra_headers: Vec::new(),
            agent: None,
        };
        // Сервер отвечает по HTTP/2: рукопожатие WebSocket не состоится, но
        // ClientHello уже прочитан.
        assert!(c.websocket(req).await.is_err());
        conns.wait_closed().await;
    }
    assert_eq!(conns.offers(), [false, false, true], "билет в ClientHello");
}

/// Знание «сервер говорит HTTP/2» ведётся по серверу и `NetworkAnonymizationKey`
/// без privacy mode (`HttpServerProperties::GetSupportsSpdy`): после ответа с
/// учётными данными одновременные запросы без них ждут одну сессию.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h2_support_is_known_across_privacy_modes() {
    let t = tls();
    let conns = Arc::new(Conns::default());
    let addr = h2_server(t.acceptor, conns.clone(), false).await;
    let c = https_client(t.ca_pem, addr);
    let origin = format!("https://target.test:{}", addr.port());
    same_origin_fetch(&c, &origin, 0, Credentials::Include).await;
    tokio::join!(
        same_origin_fetch(&c, &origin, 1, Credentials::Omit),
        same_origin_fetch(&c, &origin, 2, Credentials::Omit),
        same_origin_fetch(&c, &origin, 3, Credentials::Omit),
    );
    assert_eq!(conns.accepted(), 2, "по одной сессии на режим");
}

/// Предварительный запрос CORS идёт без учётных данных
/// (preflight_controller.cc: `credentials_mode = kOmit`) — в свою сессию, хотя
/// сам запрос с ними.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn preflight_is_anonymous() {
    let t = tls();
    let conns = Arc::new(Conns::default());
    let addr = h2_server(t.acceptor, conns.clone(), false).await;
    let c = https_client(t.ca_pem, addr);
    let top = format!("https://a.test:{}", addr.port());
    let cdn = format!("https://target.test:{}", addr.port());
    let script = sub(&top, Destination::Script, RequestMode::NoCors, Credentials::Include);
    get(&c, &format!("{cdn}/s.js"), &top, script).await;
    assert_eq!(conns.accepted(), 1);
    let mut req = FetchRequest::subresource(
        format!("{cdn}/api"),
        sub(&top, Destination::Empty, RequestMode::Cors, Credentials::Include),
    );
    req.method = "PUT".into();
    req.top_frame = Some(top);
    assert!(c.fetch(req).await.is_err(), "ответ без access-control-allow-origin");
    assert_eq!(conns.accepted(), 2, "предварительный запрос — своя сессия");
}

/// Непрозрачный верхний уровень (`null`): запросы с одним тождеством документа делят соединение, с другим — нет.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn opaque_top_level_identity_keys_connections() {
    let conns = Arc::new(Conns::default());
    let addr = h1_server(conns.clone()).await;
    let c = Client::builder(profile()).allow_private(true).build().unwrap();
    let (a, b) = (PartitionNonce::new(), PartitionNonce::new());
    for (i, (document, accepted)) in [(a, 1), (a, 1), (b, 2), (a, 2), (b, 2)].into_iter().enumerate() {
        let script = Subresource {
            referrer: None,
            ..sub("null", Destination::Script, RequestMode::NoCors, Credentials::Include)
        };
        let mut req = FetchRequest::subresource(format!("http://{addr}/s{i}.js"), script);
        req.top_frame = Some("null".into());
        req.opaque_top_level = Some(document);
        assert_eq!(c.fetch(req).await.unwrap().status, 200);
        assert_eq!(conns.accepted(), accepted, "запрос {i}");
    }
}

/// Туннели через HTTP-прокси делятся тем же ключом: свой на режим учётных данных и на сайт верхнего уровня, повтор
/// нового туннеля не открывает.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn proxy_tunnels_are_split_by_key() {
    let t = tls();
    let conns = Arc::new(Conns::default());
    let addr = h2_server(t.acceptor, conns.clone(), false).await;
    let (proxy, log) = http_proxy(HashMap::from([("target.test".to_string(), addr)])).await;
    let c = https_builder(t.ca_pem, addr).proxy(format!("http://user:pass@{proxy}")).build().unwrap();
    let port = addr.port();
    let (a, b) = (format!("https://a.test:{port}"), format!("https://b.test:{port}"));
    use Credentials::{Include, Omit};
    let steps = [(&a, Include, 1), (&a, Include, 1), (&a, Omit, 2), (&b, Include, 3), (&a, Omit, 3), (&b, Include, 3), (&a, Include, 3)];
    for (i, (top, credentials, accepted)) in steps.into_iter().enumerate() {
        let script = sub(top, Destination::Script, RequestMode::NoCors, credentials);
        get(&c, &format!("https://target.test:{port}/s{i}.js"), top, script).await;
        assert_eq!(conns.accepted(), accepted, "запрос {i}");
    }
    assert_eq!(log.lock().unwrap().auth_ok.iter().filter(|ok| **ok).count(), 3, "все соединения — через прокси");
}

/// HTTPS-прокси с CONNECT к `site`: есть ли билет в ClientHello каждого соединения с самим прокси.
async fn tls_proxy(acceptor: TlsAcceptor, site: SocketAddr) -> (SocketAddr, Arc<Conns>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let conns = Arc::new(Conns::default());
    let seen = conns.clone();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = l.accept().await else { return };
            let (acceptor, seen) = (acceptor.clone(), seen.clone());
            tokio::spawn(async move {
                let offer = offers_psk(&tcp).await;
                seen.offers.lock().unwrap().push(offer);
                let Ok(mut tls) = acceptor.accept(tcp).await else { return };
                assert!(read_head(&mut tls).await.starts_with("CONNECT target.test:"));
                let mut up = TcpStream::connect(site).await.unwrap();
                tls.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut tls, &mut up).await;
            });
        }
    });
    (addr, conns)
}

/// Билет самого HTTPS-прокси ведётся по сайту верхнего уровня без privacy mode (connect_job_params_factory.cc:165-203):
/// запрос без учётных данных его предъявляет, под другим сайтом — нет. Билеты сайта за прокси режимы не делят.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn https_proxy_tickets_ignore_privacy_mode() {
    let t = tls();
    let conns = Arc::new(Conns::default());
    let addr = h2_server(t.acceptor.clone(), conns.clone(), false).await;
    let (proxy, proxied) = tls_proxy(t.acceptor, addr).await;
    let c = https_builder(t.ca_pem, addr).proxy(format!("https://localhost:{}", proxy.port())).build().unwrap();
    let port = addr.port();
    let (a, b) = (format!("https://a.test:{port}"), format!("https://b.test:{port}"));
    for (i, (top, credentials)) in [(&a, Credentials::Include), (&a, Credentials::Omit), (&b, Credentials::Include)].into_iter().enumerate() {
        let script = sub(top, Destination::Script, RequestMode::NoCors, credentials);
        get(&c, &format!("https://target.test:{port}/s{i}.js"), top, script).await;
    }
    assert_eq!(proxied.offers(), [false, true, false], "билет прокси");
    assert_eq!(conns.offers(), [false, false, false], "билет сайта");
}
