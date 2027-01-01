//! Свободное HTTP/1-соединение как в Chrome 157: при возврате в пул и при выдаче сокет
//! проверяется `recv(MSG_PEEK)` (`TransportClientSocketPool::ReleaseSocket`, `IdleSocket::IsUsable`,
//! transport_client_socket_pool.cc:806-826,1058; `SocketPosix::IsConnectedAndIdle`,
//! socket_posix.cc:281; `TCPSocketWin::IsConnectedAndIdle`, tcp_socket_win.cc:707; для TLS —
//! `SSLClientSocketImpl::IsConnectedAndIdle`, ssl_client_socket_impl.cc:456-475). Пришли байты или
//! EOF — соединение не выдаётся, запрос идёт на новое. Лишние байты, которые пришли уже после
//! отправки запроса, Chrome не отсеивает: ответ — мусор, повтора нет
//! (`HttpNetworkTransaction::HandleIOError` не повторяет ERR_INVALID_HTTP_RESPONSE).
//!
//! Серверы — в std-потоках: тест стоит на блокирующем ожидании, реактор tokio (current_thread)
//! в это время не вертится и о байтах в ядре не знает — проверку делает только сам пул.

use crate::common;

use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use common::profile;
use untra_net::{Client, FetchRequest};

/// Запросы, которые прочитал сервер: (номер соединения, строка запроса).
type Log = Arc<Mutex<Vec<(usize, String)>>>;

/// Сервер в std-потоке; каждое соединение — свой поток `serve(номер, сокет, журнал)`.
fn server(serve: impl Fn(usize, TcpStream, Log) + Send + Sync + 'static) -> (u16, Arc<AtomicUsize>, Log) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let conns = Arc::new(AtomicUsize::new(0));
    let log: Log = Arc::default();
    let (c, lg) = (conns.clone(), log.clone());
    let serve = Arc::new(serve);
    thread::spawn(move || {
        for tcp in l.incoming() {
            let Ok(tcp) = tcp else { return };
            let n = c.fetch_add(1, Ordering::SeqCst);
            let (serve, lg) = (serve.clone(), lg.clone());
            thread::spawn(move || serve(n, tcp, lg));
        }
    });
    (port, conns, log)
}

/// Голова запроса (тела у GET нет); `None` — соединение закрыто.
fn read_request(tcp: &mut impl Read) -> Option<String> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if tcp.read(&mut b).ok()? == 0 {
            return None;
        }
        buf.push(b[0]);
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    Some(head.lines().next().unwrap_or("").to_string())
}

/// Отвечает 200 «ok» на каждый запрос, пока соединение открыто.
fn ok_loop(n: usize, tcp: &mut (impl Read + Write), log: &Log) {
    while let Some(line) = read_request(tcp) {
        log.lock().unwrap().push((n, line));
        if tcp.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").is_err() {
            return;
        }
        let _ = tcp.flush();
    }
}

const NO_CONTENT: &[u8] = b"HTTP/1.1 204 No Content\r\nContent-Length: 11\r\n\r\n";

fn client() -> Client {
    Client::builder(profile()).allow_private(true).build().unwrap()
}

fn get(port: u16, path: &str) -> FetchRequest {
    FetchRequest::navigate(format!("http://127.0.0.1:{port}{path}"))
}

/// Блокирующее ожидание: реактор стоит, байты сервера ложатся в очередь сокета ядра.
fn wait_blocking(rx: &mpsc::Receiver<()>) {
    rx.recv_timeout(Duration::from_secs(10)).expect("сигнал сервера");
    thread::sleep(Duration::from_millis(50));
}

fn requests_on(log: &Log, conn: usize) -> Vec<String> {
    log.lock().unwrap().iter().filter(|(c, _)| *c == conn).map(|(_, l)| l.clone()).collect()
}

/// Тело после 204 (как у wptserve: голова, затем отдельной записью «hello-world») пришло в ядро,
/// пока соединение лежало в пуле: соединение не выдаётся, второй запрос — на новом.
#[tokio::test]
async fn late_body_after_204_is_not_reused() {
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let (sent_tx, sent_rx) = mpsc::channel::<()>();
    let go_rx = Mutex::new(Some(go_rx));
    let sent_tx = Mutex::new(Some(sent_tx));
    let (port, conns, log) = server(move |n, mut tcp, log| {
        if n == 0 {
            let line = read_request(&mut tcp).unwrap();
            log.lock().unwrap().push((n, line));
            tcp.write_all(NO_CONTENT).unwrap();
            let go = go_rx.lock().unwrap().take().unwrap();
            go.recv().unwrap();
            tcp.write_all(b"hello-world").unwrap();
            sent_tx.lock().unwrap().take().unwrap().send(()).unwrap();
        }
        ok_loop(n, &mut tcp, &log);
    });
    let c = client();
    assert_eq!(c.fetch(get(port, "/204")).await.unwrap().status, 204);
    go_tx.send(()).unwrap();
    wait_blocking(&sent_rx);
    let r = c.fetch(get(port, "/next")).await.expect("запрос на новом соединении");
    assert_eq!(r.status, 200);
    assert_eq!(r.body, b"ok");
    assert_eq!(conns.load(Ordering::SeqCst), 2, "второе соединение");
    assert_eq!(requests_on(&log, 1), ["GET /next HTTP/1.1"]);
    assert_eq!(requests_on(&log, 0).len(), 1, "в старое соединение запрос не ушёл");
}

/// Лишние байты пришли вместе с головой 204 и уже лежат в буфере соединения
/// (`HttpStreamParser::CanReuseConnection`, http_stream_parser.cc:1198-1217).
#[tokio::test]
async fn extra_bytes_in_connection_buffer_are_not_reused() {
    let (port, conns, log) = server(|n, mut tcp, log| {
        if n == 0 {
            let line = read_request(&mut tcp).unwrap();
            log.lock().unwrap().push((n, line));
            tcp.write_all(&[NO_CONTENT, b"hello-world"].concat()).unwrap();
        }
        ok_loop(n, &mut tcp, &log);
    });
    let c = client();
    assert_eq!(c.fetch(get(port, "/204")).await.unwrap().status, 204);
    thread::sleep(Duration::from_millis(50));
    let r = c.fetch(get(port, "/next")).await.expect("запрос на новом соединении");
    assert_eq!(r.status, 200);
    assert_eq!(conns.load(Ordering::SeqCst), 2);
    assert_eq!(requests_on(&log, 0).len(), 1);
}

/// Сервер закрыл свободное соединение (FIN), реактор об этом не знает: EOF виден в
/// `recv(MSG_PEEK)`, запрос сразу идёт на новое соединение, в закрытое не пишется.
#[tokio::test]
async fn eof_on_idle_connection_is_not_reused() {
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let (sent_tx, sent_rx) = mpsc::channel::<()>();
    let go_rx = Mutex::new(Some(go_rx));
    let sent_tx = Mutex::new(Some(sent_tx));
    let (port, conns, log) = server(move |n, mut tcp, log| {
        if n == 0 {
            let line = read_request(&mut tcp).unwrap();
            log.lock().unwrap().push((n, line));
            tcp.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap();
            let go = go_rx.lock().unwrap().take().unwrap();
            go.recv().unwrap();
            // Полузакрытие: сервер видит, пришёл ли в это соединение ещё запрос.
            tcp.shutdown(std::net::Shutdown::Write).unwrap();
            sent_tx.lock().unwrap().take().unwrap().send(()).unwrap();
            while let Some(line) = read_request(&mut tcp) {
                log.lock().unwrap().push((n, line));
            }
            return;
        }
        ok_loop(n, &mut tcp, &log);
    });
    let c = client();
    assert_eq!(c.fetch(get(port, "/first")).await.unwrap().status, 200);
    go_tx.send(()).unwrap();
    wait_blocking(&sent_rx);
    let r = c.fetch(get(port, "/next")).await.expect("запрос на новом соединении");
    assert_eq!(r.status, 200);
    assert_eq!(conns.load(Ordering::SeqCst), 2);
    // Поток сервера мог ещё не дописать журнал.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(requests_on(&log, 0), ["GET /first HTTP/1.1"], "в закрытое соединение запрос не ушёл");
}

/// Чистое свободное соединение используется повторно, даже если реактор стоял.
#[tokio::test]
async fn clean_connection_is_reused_http() {
    let (port, conns, log) = server(|n, mut tcp, log| ok_loop(n, &mut tcp, &log));
    let c = client();
    assert_eq!(c.fetch(get(port, "/a")).await.unwrap().status, 200);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(c.fetch(get(port, "/b")).await.unwrap().status, 200);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(c.fetch(get(port, "/c")).await.unwrap().status, 200);
    assert_eq!(conns.load(Ordering::SeqCst), 1, "одно соединение");
    assert_eq!(requests_on(&log, 0).len(), 3);
}

/// То же по TLS (сервер согласует только http/1.1; TLS 1.3 — с билетами сессии после рукопожатия).
#[tokio::test]
async fn clean_connection_is_reused_https() {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, SanType};
    use tokio_rustls::rustls::{
        self,
        pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    };
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    // Разные имена у корня и листа: иначе у обоих по умолчанию один subject и цепочка не строится.
    ca.distinguished_name.push(rcgen::DnType::CommonName, "untra test CA");
    let ca_cert = ca.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca, ca_key);
    let key = KeyPair::generate().unwrap();
    let mut leaf = CertificateParams::new(vec!["localhost".to_string()]).unwrap();
    leaf.subject_alt_names.push(SanType::IpAddress("127.0.0.1".parse().unwrap()));
    let cert = leaf.signed_by(&key, &issuer).unwrap();
    let mut cfg = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert.der().to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
        )
        .unwrap();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let cfg = Arc::new(cfg);
    let (port, conns, log) = server(move |n, tcp, log| {
        let Ok(conn) = rustls::ServerConnection::new(cfg.clone()) else { return };
        let mut tls = rustls::StreamOwned::new(conn, tcp);
        ok_loop(n, &mut tls, &log);
    });
    let c = Client::builder(profile()).ca_pem(ca_cert.pem().into_bytes()).allow_private(true).build().unwrap();
    let url = |p: &str| FetchRequest::navigate(format!("https://localhost:{port}{p}"));
    assert_eq!(c.fetch(url("/a")).await.unwrap().status, 200);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(c.fetch(url("/b")).await.unwrap().status, 200);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(c.fetch(url("/c")).await.unwrap().status, 200);
    assert_eq!(conns.load(Ordering::SeqCst), 1, "одно соединение");
    assert_eq!(requests_on(&log, 0).len(), 3);
}

/// Граница правки, как у Chrome: «hello-world» пришло уже после того, как второй запрос
/// ушёл в соединение, — ответ испорчен, ошибка без повтора.
#[tokio::test]
async fn late_body_after_request_sent_is_an_error_without_retry() {
    let (port, conns, log) = server(|n, mut tcp, log| {
        let line = read_request(&mut tcp).unwrap();
        log.lock().unwrap().push((n, line));
        tcp.write_all(NO_CONTENT).unwrap();
        let Some(line) = read_request(&mut tcp) else { return };
        log.lock().unwrap().push((n, line));
        let _ = tcp.write_all(b"hello-world");
        thread::sleep(Duration::from_millis(300));
    });
    let c = client();
    assert_eq!(c.fetch(get(port, "/204")).await.unwrap().status, 204);
    assert!(c.fetch(get(port, "/next")).await.is_err(), "мусор вместо строки статуса");
    assert_eq!(conns.load(Ordering::SeqCst), 1, "повтора на новом соединении нет");
    assert_eq!(log.lock().unwrap().len(), 2);
}
