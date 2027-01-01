//! Локальные серверы для тестов: HTTPS (HTTP/2 и HTTP/1.1), сырой HTTP/1.1,
//! HTTP-прокси с CONNECT и SOCKS5. Только 127.0.0.1.
#![allow(dead_code)]

use std::{
    collections::HashMap,
    convert::Infallible,
    io::Write,
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, body::Incoming, service::service_fn};
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    server::conn::auto,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    },
};

pub mod www;

pub const PROFILE: &str = include_str!("../../../../profile/examples/linux-chrome157-draft.json");

pub fn profile() -> untra_profile::Profile {
    untra_profile::load(PROFILE).expect("пример профиля")
}

/// Тестовый CA и сертификат для `localhost`, `target.test`, `public.test`,
/// `a.test`, `b.a.test`, `b.test`, 127.0.0.1.
pub struct Tls {
    pub ca_pem: String,
    pub acceptor: TlsAcceptor,
}

pub fn tls() -> Tls {
    tls_with(|_| {})
}

/// [`tls`] с правкой настроек сервера.
pub fn tls_with(f: impl FnOnce(&mut ServerConfig)) -> Tls {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, SanType};
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.distinguished_name
        .push(rcgen::DnType::CommonName, "untra test CA");
    let ca_cert = ca.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca, ca_key);
    let key = KeyPair::generate().unwrap();
    let mut leaf = CertificateParams::new(vec![
        "localhost".to_string(),
        "target.test".to_string(),
        "public.test".to_string(),
        "a.test".to_string(),
        "b.a.test".to_string(),
        "b.test".to_string(),
    ])
    .unwrap();
    leaf.subject_alt_names
        .push(SanType::IpAddress("127.0.0.1".parse().unwrap()));
    let cert = leaf.signed_by(&key, &issuer).unwrap();
    let mut cfg = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert.der().to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
        )
        .unwrap();
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    f(&mut cfg);
    Tls {
        ca_pem: ca_cert.pem(),
        acceptor: TlsAcceptor::from(Arc::new(cfg)),
    }
}

fn resp(status: u16, headers: &[(&str, String)], body: impl Into<Bytes>) -> Response<Full<Bytes>> {
    let mut r = Response::builder().status(status);
    for (n, v) in headers {
        r = r.header(*n, v.as_str());
    }
    r.body(Full::new(body.into())).unwrap()
}

pub fn compress(enc: &str, data: &[u8]) -> Vec<u8> {
    match enc {
        "gzip" => {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(data).unwrap();
            e.finish().unwrap()
        }
        "deflate" => {
            let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(data).unwrap();
            e.finish().unwrap()
        }
        "br" => {
            let mut out = Vec::new();
            {
                let mut w = brotli::CompressorWriter::new(&mut out, 4096, 5, 22);
                w.write_all(data).unwrap();
            }
            out
        }
        "zstd" => zstd::encode_all(data, 3).unwrap(),
        other => panic!("кодировка {other}"),
    }
}

/// Обработчик тестового сервера.
///
/// - `/echo` — тело: версия, метод, путь, тело запроса и заголовки по порядку;
/// - `/chain/N` — редирект 302 на `/chain/N-1`, `/chain/0` — эхо;
/// - `/status/C[?to=URL][&rp=P]` — статус C с `Location: URL` (без `to` — без `Location`) и `Referrer-Policy: P`;
/// - `/cookie?set=...&to=URL` — `Set-Cookie` и редирект 302 на URL;
/// - `/enc/E` — тело `сжатое тело` в кодировке E;
/// - у `/echo` и `/status/` `?acao=…&acac=…` — `Access-Control-Allow-Origin`
///   и `Access-Control-Allow-Credentials` ответа;
/// - OPTIONS на любой путь — предварительный запрос CORS: эхо запроса пишется
///   в журнал под `?id=` (см. [`preflights`]), ответ — статус `pfs` (200),
///   `pacao`/`pacac`/`acam`/`acah`/`maxage` — `Access-Control-Allow-Origin`/
///   `-Credentials`/`-Methods`/`-Headers`/`-Max-Age`, `pfloc` — `Location`.
async fn handle(req: Request<Incoming>) -> Result<Response<Full<Bytes>>, Infallible> {
    let path = req.uri().path().to_string();
    let query: HashMap<String, String> = req
        .uri()
        .query()
        .map(|q| url::form_urlencoded::parse(q.as_bytes()).into_owned().collect())
        .unwrap_or_default();
    let mut cors = Vec::new();
    if let Some(v) = query.get("acao") {
        cors.push(("access-control-allow-origin", v.clone()));
    }
    if let Some(v) = query.get("acac") {
        cors.push(("access-control-allow-credentials", v.clone()));
    }
    // Клиентские подсказки ответа (и редиректа `/status/`).
    for (q, name) in [("ach", "accept-ch"), ("cch", "critical-ch"), ("csd", "clear-site-data")] {
        if let Some(v) = query.get(q) {
            cors.push((name, v.clone()));
        }
    }
    if req.method() == hyper::Method::OPTIONS {
        let mut text = format!("version: {:?}\nmethod: OPTIONS\n", req.version());
        for (n, v) in req.headers() {
            text.push_str(&format!("h: {}: {}\n", n, v.to_str().unwrap_or("?")));
        }
        let id = query.get("id").cloned().unwrap_or_default();
        PREFLIGHTS.lock().unwrap().push((id, text));
        let mut h = Vec::new();
        for (q, name) in [
            ("pacao", "access-control-allow-origin"),
            ("pacac", "access-control-allow-credentials"),
            ("acam", "access-control-allow-methods"),
            ("acah", "access-control-allow-headers"),
            ("maxage", "access-control-max-age"),
            ("pfloc", "location"),
        ] {
            if let Some(v) = query.get(q) {
                h.push((name, v.clone()));
            }
        }
        let status = query.get("pfs").map_or(200, |s| s.parse().unwrap());
        return Ok(resp(status, &h, "тело предварительного ответа"));
    }
    if let Some(n) = path.strip_prefix("/chain/") {
        let n: u32 = n.parse().unwrap();
        if n > 0 {
            return Ok(resp(302, &[("location", format!("/chain/{}", n - 1))], ""));
        }
    }
    if let Some(code) = path.strip_prefix("/status/") {
        let code: u16 = code.parse().unwrap();
        let mut h = Vec::new();
        if let Some(to) = query.get("to") {
            h.push(("location", to.clone()));
        }
        if let Some(rp) = query.get("rp") {
            h.push(("referrer-policy", rp.clone()));
        }
        h.extend(cors);
        return Ok(resp(code, &h, ""));
    }
    if path == "/cookie" {
        return Ok(resp(
            302,
            &[
                ("set-cookie", query["set"].clone()),
                ("location", query["to"].clone()),
            ],
            "",
        ));
    }
    if let Some(enc) = path.strip_prefix("/enc/") {
        return Ok(resp(
            200,
            &[("content-encoding", enc.to_string())],
            compress(enc, "сжатое тело".as_bytes()),
        ));
    }
    let mut out = format!(
        "version: {:?}\nmethod: {}\npath: {}\n",
        req.version(),
        req.method(),
        req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("")
    );
    let mut headers = String::new();
    for (n, v) in req.headers() {
        headers.push_str(&format!("h: {}: {}\n", n, v.to_str().unwrap_or("?")));
    }
    let body = req.into_body().collect().await.unwrap().to_bytes();
    out.push_str(&format!("body: {}\n", String::from_utf8_lossy(&body)));
    out.push_str(&headers);
    cors.push(("content-type", "text/plain".into()));
    Ok(resp(200, &cors, out))
}

/// Журнал предварительных запросов: (`id`, эхо запроса).
static PREFLIGHTS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// Эхо предварительных запросов с `?id=id` по порядку.
pub fn preflights(id: &str) -> Vec<String> {
    PREFLIGHTS
        .lock()
        .unwrap()
        .iter()
        .filter(|(i, _)| i == id)
        .map(|(_, t)| t.clone())
        .collect()
}

/// HTTPS-сервер (ALPN h2 и http/1.1) на 127.0.0.1.
pub async fn https_server(acceptor: TlsAcceptor) -> SocketAddr {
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

/// HTTP/1.1-сервер без TLS на 127.0.0.1.
pub async fn http_server() -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = l.accept().await else { return };
            tokio::spawn(async move {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(tcp), service_fn(handle))
                    .await;
            });
        }
    });
    addr
}

/// Сырой HTTP/1.1: отвечает заголовком запроса как есть (регистр и порядок).
pub async fn raw_server() -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            tokio::spawn(async move {
                let head = read_head(&mut tcp).await;
                // Тело дочитывается: закрытие с непрочитанными байтами даёт клиенту RST.
                let len = head
                    .lines()
                    .filter_map(|l| l.split_once(':'))
                    .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
                    .and_then(|(_, v)| v.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                let _ = tokio::io::copy(&mut (&mut tcp).take(len), &mut tokio::io::sink()).await;
                let cors = if head.lines().next().is_some_and(|l| l.contains("acao=*")) { "Access-Control-Allow-Origin: *\r\n" } else { "" };
                let r = format!(
                    "HTTP/1.1 200 OK\r\n{cors}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    head.len(),
                    head
                );
                let _ = tcp.write_all(r.as_bytes()).await;
            });
        }
    });
    addr
}

pub async fn read_head(tcp: &mut (impl tokio::io::AsyncRead + Unpin)) -> String {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if tcp.read(&mut b).await.unwrap_or(0) == 0 {
            break;
        }
        buf.push(b[0]);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Что увидел прокси: цели соединений и учётные данные.
#[derive(Default)]
pub struct ProxyLog {
    pub targets: Vec<String>,
    pub auth_ok: Vec<bool>,
}

/// Имя цели → адрес (DNS на стороне прокси).
fn proxy_resolve(host: &str, port: u16, map: &HashMap<String, SocketAddr>) -> SocketAddr {
    map.get(host)
        .copied()
        .unwrap_or_else(|| SocketAddr::new(host.parse().unwrap(), port))
}

/// HTTP-прокси с CONNECT и Basic `user:pass`: без них — 407 с вызовом `Basic`.
pub async fn http_proxy(map: HashMap<String, SocketAddr>) -> (SocketAddr, Arc<Mutex<ProxyLog>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let log = Arc::new(Mutex::new(ProxyLog::default()));
    let log2 = log.clone();
    let map = Arc::new(map);
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            let log = log2.clone();
            let map = map.clone();
            tokio::spawn(async move {
                // Повтор после 407 — по тому же соединению (keep-alive).
                let target = loop {
                    let head = read_head(&mut tcp).await;
                    if head.is_empty() {
                        return;
                    }
                    let first = head.lines().next().unwrap_or("").to_string();
                    let target = first.split(' ').nth(1).unwrap_or("").to_string();
                    // base64("user:pass")
                    let ok = head
                        .lines()
                        .any(|l| l.eq_ignore_ascii_case("proxy-authorization: Basic dXNlcjpwYXNz"));
                    {
                        let mut g = log.lock().unwrap();
                        g.targets.push(target.clone());
                        g.auth_ok.push(ok);
                    }
                    if ok {
                        break target;
                    }
                    let r = b"HTTP/1.1 407 Proxy Authentication Required\r\n\
                              Proxy-Authenticate: Basic realm=\"proxy\"\r\nContent-Length: 0\r\n\r\n";
                    if tcp.write_all(r).await.is_err() {
                        return;
                    }
                };
                let (host, port) = target.rsplit_once(':').unwrap();
                let to = proxy_resolve(host, port.parse().unwrap(), &map);
                let Ok(mut up) = TcpStream::connect(to).await else { return };
                let _ = tcp.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await;
                let _ = tokio::io::copy_bidirectional(&mut tcp, &mut up).await;
            });
        }
    });
    (addr, log)
}

/// SOCKS5 с методом user/pass (`user`/`pass`). Цель записывается как
/// `domain:host:port` или `ip:addr:port`.
pub async fn socks5_proxy(map: HashMap<String, SocketAddr>) -> (SocketAddr, Arc<Mutex<ProxyLog>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let log = Arc::new(Mutex::new(ProxyLog::default()));
    let log2 = log.clone();
    let map = Arc::new(map);
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            let log = log2.clone();
            let map = map.clone();
            tokio::spawn(async move {
                let _ = socks5_session(&mut tcp, &log, &map).await;
            });
        }
    });
    (addr, log)
}

async fn socks5_session(
    tcp: &mut TcpStream,
    log: &Mutex<ProxyLog>,
    map: &HashMap<String, SocketAddr>,
) -> std::io::Result<()> {
    let mut h = [0u8; 2];
    tcp.read_exact(&mut h).await?;
    let mut methods = vec![0u8; h[1] as usize];
    tcp.read_exact(&mut methods).await?;
    if !methods.contains(&2) {
        tcp.write_all(&[5, 0xff]).await?;
        log.lock().unwrap().auth_ok.push(false);
        return Ok(());
    }
    tcp.write_all(&[5, 2]).await?;
    let mut v = [0u8; 2];
    tcp.read_exact(&mut v).await?;
    let mut user = vec![0u8; v[1] as usize];
    tcp.read_exact(&mut user).await?;
    let mut pl = [0u8; 1];
    tcp.read_exact(&mut pl).await?;
    let mut pass = vec![0u8; pl[0] as usize];
    tcp.read_exact(&mut pass).await?;
    let ok = user == b"user" && pass == b"pass";
    log.lock().unwrap().auth_ok.push(ok);
    tcp.write_all(&[1, if ok { 0 } else { 1 }]).await?;
    if !ok {
        return Ok(());
    }
    let mut req = [0u8; 4];
    tcp.read_exact(&mut req).await?;
    let (label, host) = match req[3] {
        1 => {
            let mut a = [0u8; 4];
            tcp.read_exact(&mut a).await?;
            ("ip", std::net::Ipv4Addr::from(a).to_string())
        }
        3 => {
            let mut n = [0u8; 1];
            tcp.read_exact(&mut n).await?;
            let mut d = vec![0u8; n[0] as usize];
            tcp.read_exact(&mut d).await?;
            ("domain", String::from_utf8_lossy(&d).into_owned())
        }
        _ => {
            let mut a = [0u8; 16];
            tcp.read_exact(&mut a).await?;
            ("ip", std::net::Ipv6Addr::from(a).to_string())
        }
    };
    let mut p = [0u8; 2];
    tcp.read_exact(&mut p).await?;
    let port = u16::from_be_bytes(p);
    log.lock()
        .unwrap()
        .targets
        .push(format!("{label}:{host}:{port}"));
    let to = proxy_resolve(&host, port, map);
    let mut up = TcpStream::connect(to).await?;
    tcp.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    tokio::io::copy_bidirectional(tcp, &mut up).await?;
    Ok(())
}

/// Строки заголовков из ответа `/echo`: (имя, значение) по порядку. Крошки
/// `cookie` из HTTP/2 склеиваются через `;` на месте первой (RFC 9113, 8.2.3),
/// как это делает любой сервер; по HTTP/1.1 строки остаются как есть.
pub fn echoed_headers(body: &str) -> Vec<(String, String)> {
    let h2 = body.lines().next() == Some("version: HTTP/2.0");
    let mut out: Vec<(String, String)> = Vec::new();
    for (n, v) in body
        .lines()
        .filter_map(|l| l.strip_prefix("h: "))
        .filter_map(|l| l.split_once(": "))
    {
        match out.iter_mut().find(|(m, _)| h2 && n == "cookie" && m == "cookie") {
            Some((_, joined)) => {
                joined.push_str("; ");
                joined.push_str(v);
            }
            None => out.push((n.to_string(), v.to_string())),
        }
    }
    out
}

/// Порт без слушателя на 127.0.0.1: сокет привязан, но не слушает, поэтому
/// подключение получает ECONNREFUSED, а чужой процесс порт занять не может.
/// Держать значение живым до конца теста.
pub struct DeadPort {
    sock: tokio::net::TcpSocket,
    addr: SocketAddr,
}

impl DeadPort {
    pub fn new() -> Self {
        let sock = tokio::net::TcpSocket::new_v4().unwrap();
        sock.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = sock.local_addr().unwrap();
        DeadPort { sock, addr }
    }

    pub fn addr(&self) -> SocketAddr {
        let _ = &self.sock;
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }
}
