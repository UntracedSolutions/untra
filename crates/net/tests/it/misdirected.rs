//! 421 Misdirected Request как в Chrome 157: `HttpNetworkTransaction::DoReadHeadersComplete`
//! (http_network_transaction.cc:1733-1746) — один повтор на новом соединении;
//! `HttpStreamParser::HandleReadHeaderResult` (http_stream_parser.cc:853-899) —
//! по http голова ответа, оборванная закрытием, принимается как есть.

use crate::common;

use std::sync::{Arc, Mutex};

use common::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use untra_net::{Client, FetchRequest};

type Seen = Arc<Mutex<Vec<(usize, Vec<u8>)>>>;

/// Сервер keep-alive: на каждый запрос записывает (номер соединения, байты запроса) и
/// отвечает 421, пока число запросов не превысило `misdirected`, затем 200.
async fn serve(misdirected: usize) -> (u16, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let s = seen.clone();
    tokio::spawn(async move {
        let mut conn = 0usize;
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            let id = conn;
            conn += 1;
            let seen = s.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                loop {
                    let Some(req) = read_request(&mut tcp, &mut buf).await else { return };
                    let n = {
                        let mut g = seen.lock().unwrap();
                        g.push((id, req));
                        g.len()
                    };
                    let resp: &[u8] = if n <= misdirected {
                        b"HTTP/1.1 421 Misdirected Request\r\nContent-Length: 0\r\n\r\n"
                    } else {
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"
                    };
                    if tcp.write_all(resp).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, seen)
}

async fn read_request(tcp: &mut tokio::net::TcpStream, buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..p]).to_ascii_lowercase();
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()))
                .unwrap_or(0);
            if buf.len() >= p + 4 + len {
                return Some(buf.drain(..p + 4 + len).collect());
            }
        }
        let n = tcp.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn client() -> Client {
    Client::builder(profile()).allow_private(true).build().unwrap()
}

#[tokio::test]
async fn retried_once_on_a_new_connection() {
    let (port, seen) = serve(1).await;
    let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await.unwrap();
    assert_eq!(r.status, 200);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_ne!(seen[0].0, seen[1].0, "повтор на том же соединении");
    assert_eq!(seen[0].1, seen[1].1, "повтор другими байтами запроса");
}

#[tokio::test]
async fn second_421_is_returned_to_the_page() {
    let (port, seen) = serve(usize::MAX).await;
    let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await.unwrap();
    assert_eq!(r.status, 421);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "третьего запроса быть не должно");
    assert_ne!(seen[0].0, seen[1].0);
}

#[tokio::test]
async fn post_body_is_resent() {
    let (port, seen) = serve(1).await;
    let mut req = FetchRequest::navigate(format!("http://127.0.0.1:{port}/"));
    req.method = "POST".into();
    req.body = Some(b"hello body".to_vec());
    let r = client().fetch(req).await.unwrap();
    assert_eq!(r.status, 200);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_ne!(seen[0].0, seen[1].0);
    assert_eq!(seen[0].1, seen[1].1);
    assert!(seen[1].1.ends_with(b"hello body"));
}

/// Сервер отдаёт `bytes` и закрывает соединение.
async fn close_after(bytes: &'static [u8]) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = tcp.read(&mut buf).await;
                let _ = tcp.write_all(bytes).await;
                let _ = tcp.shutdown().await;
            });
        }
    });
    port
}

/// Голова без пустой строки, закрытие по http: принята как есть, тела нет.
#[tokio::test]
async fn truncated_head_over_http_is_accepted() {
    let port = close_after(b"HTTP/1.1 200 OK\nContent-Length: 0\nFoo-Test: 1\nFoo-Test: 2").await;
    let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await.unwrap();
    assert_eq!(r.status, 200);
    let foo: Vec<_> = r.headers.iter().filter(|(n, _)| n == "foo-test").map(|(_, v)| v.as_str()).collect();
    assert_eq!(foo.join(", "), "1, 2");
    assert!(r.body.is_empty());
}

/// Закрытие без единого байта (`ERR_EMPTY_RESPONSE`) — ошибка.
#[tokio::test]
async fn closed_without_any_bytes_is_an_error() {
    let port = close_after(b"").await;
    assert!(client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await.is_err());
}

/// Закрытие посреди строки статуса, но с `http` в начале: Chrome разбирает всё прочитанное
/// (http_stream_parser.cc:885-896), `ParseStatusLine` снисходителен — ответ 200, тело пустое.
#[tokio::test]
async fn closed_in_the_middle_of_the_status_line_is_parsed_as_is() {
    let port = close_after(b"HTTP/1.1 200").await;
    let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await.unwrap();
    assert_eq!(r.status, 200);
    assert!(r.body.is_empty());
}

/// Тело после такой головы — пустое без ошибки, что бы ни обещали `Content-Length` и chunked
/// (`CalculateResponseBodySize` не вызывается, http_stream_parser.cc:891-899;
/// `ERR_CONNECTION_CLOSED` -> OK, http_network_transaction.cc:1625).
#[tokio::test]
async fn body_after_truncated_head_is_empty() {
    for head in [&b"HTTP/1.1 200 OK\nContent-Length: 5"[..], b"HTTP/1.1 200 OK\nTransfer-Encoding: chunked"] {
        let port = close_after(Box::leak(head.to_vec().into_boxed_slice())).await;
        let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await.unwrap();
        assert_eq!(r.status, 200);
        assert!(r.body.is_empty());
    }
}

/// По https оборванная голова — ошибка (`ERR_RESPONSE_HEADERS_TRUNCATED`, cc:883-886);
/// сервер согласует только http/1.1, чтобы ответ разбирал HTTP/1.
#[tokio::test]
async fn truncated_head_over_https_is_an_error() {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, SanType};
    use tokio_rustls::rustls::{self, pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer}};
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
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
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = l.accept().await else { return };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else { return };
                let mut buf = [0u8; 4096];
                let _ = tls.read(&mut buf).await;
                let _ = tls.write_all(b"HTTP/1.1 200 OK\nContent-Length: 0").await;
                let _ = tls.shutdown().await;
            });
        }
    });
    let c = Client::builder(profile()).ca_pem(ca_cert.pem().into_bytes()).allow_private(true).build().unwrap();
    assert!(c.fetch(FetchRequest::navigate(format!("https://localhost:{port}/"))).await.is_err());
}
