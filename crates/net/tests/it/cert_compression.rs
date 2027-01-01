//! Сжатие сертификата сервера (RFC 8879): расширение `compress_certificate` в
//! ClientHello и распаковка `CompressedCertificate` настоящим рукопожатием.

use std::{
    io::Write,
    sync::atomic::{AtomicUsize, Ordering},
};

use tokio::{io::AsyncReadExt, net::TcpListener};
use tokio_rustls::rustls::{
    CertificateCompressionAlgorithm,
    compress::{CertCompressor, CompressionFailed, CompressionLevel},
};
use untra_net::{Client, FetchRequest, NetError};

use crate::common::*;

/// Сжимающая сторона сервера: brotli, при `damage` — с порчей. Объявленную
/// длину rustls берёт от несжатого сообщения, поэтому «неверная длина» — это
/// поток, который распаковывается длиннее или короче объявленного.
#[derive(Debug)]
struct Server {
    damage: Damage,
    calls: AtomicUsize,
}

#[derive(Debug, Clone, Copy)]
enum Damage {
    None,
    /// Не brotli.
    Garbage,
    /// Распакованное на байт длиннее объявленного.
    DeclaredShort,
    /// Распакованное на байт короче объявленного.
    DeclaredLong,
    /// Поток без последних `n` байт.
    Truncated(usize),
    /// Лишние байты за концом потока.
    Tail,
}

impl Server {
    const fn new(damage: Damage) -> Server {
        Server { damage, calls: AtomicUsize::new(0) }
    }
}

impl CertCompressor for Server {
    fn compress(&self, mut input: Vec<u8>, _: CompressionLevel) -> Result<Vec<u8>, CompressionFailed> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match self.damage {
            Damage::Garbage => return Ok(vec![0xff; 16]),
            Damage::DeclaredShort => input.push(0),
            Damage::DeclaredLong => {
                input.pop();
            }
            _ => {}
        }
        let mut out = Vec::new();
        brotli::CompressorWriter::new(&mut out, 4096, 11, 22)
            .write_all(&input)
            .map_err(|_| CompressionFailed)?;
        match self.damage {
            Damage::Truncated(n) => out.truncate(out.len().saturating_sub(n)),
            Damage::Tail => out.extend_from_slice(b"tail"),
            _ => {}
        }
        Ok(out)
    }

    fn algorithm(&self) -> CertificateCompressionAlgorithm {
        CertificateCompressionAlgorithm::Brotli
    }
}

async fn fetch_from(compressor: &'static Server) -> Result<u16, NetError> {
    let tls = tls_with(|cfg| cfg.cert_compressors = vec![compressor]);
    let addr = https_server(tls.acceptor).await;
    let client = Client::builder(profile())
        .allow_private(true)
        .ca_pem(tls.ca_pem.into_bytes())
        .build()
        .unwrap();
    let url = format!("https://localhost:{}/echo", addr.port());
    client.fetch(FetchRequest::navigate(url)).await.map(|r| r.status)
}

/// Отказ именно на распаковке: у клиента — ошибка BoringSSL
/// `CERT_DECOMPRESSION_FAILED`, сервер получает от него `decode_error`
/// (ssl/tls13_both.cc:149-164). Для Chrome это `ERR_SSL_PROTOCOL_ERROR`, и
/// рукопожатие повторяется один раз с нового соединения (ssl_connect_job.cc:485).
async fn assert_refused(server: &'static Server) {
    let tls = tls_with(|cfg| cfg.cert_compressors = vec![server]);
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://localhost:{}/", l.local_addr().unwrap().port());
    let seen = tokio::spawn(async move {
        let mut alerts = Vec::new();
        for _ in 0..2 {
            let (tcp, _) = l.accept().await.unwrap();
            alerts.push(tls.acceptor.accept(tcp).await.map(drop).unwrap_err().to_string());
        }
        (alerts, l)
    });
    let client = Client::builder(profile())
        .allow_private(true)
        .ca_pem(tls.ca_pem.into_bytes())
        .build()
        .unwrap();
    let e = client.fetch(FetchRequest::navigate(url)).await.unwrap_err();
    let damage = server.damage;
    assert!(
        matches!(&e, NetError::Connect(m) if m.contains("CERT_DECOMPRESSION_FAILED")),
        "{damage:?}: {e:?}"
    );
    let (alerts, l) = seen.await.unwrap();
    assert!(alerts.iter().all(|a| a.contains("DecodeError")), "{damage:?}: {alerts:?}");
    let third = tokio::time::timeout(std::time::Duration::from_millis(100), l.accept()).await;
    assert!(third.is_err(), "{damage:?}: третье соединение");
    assert!(server.calls.load(Ordering::SeqCst) > 0, "сервер сертификат не сжимал");
}

#[tokio::test]
async fn compressed_certificate_is_decompressed() {
    static SERVER: Server = Server::new(Damage::None);
    assert_eq!(fetch_from(&SERVER).await.unwrap(), 200);
    assert!(SERVER.calls.load(Ordering::SeqCst) > 0, "сервер сертификат не сжимал");
}

#[tokio::test]
async fn broken_compressed_certificate_fails_handshake() {
    static SERVER: Server = Server::new(Damage::Garbage);
    assert_refused(&SERVER).await;
}

/// `DecompressBrotliCert` (net/ssl/cert_compression.cc:31-36): распакованная
/// длина обязана равняться объявленной.
#[tokio::test]
async fn wrong_declared_length_fails_handshake() {
    static SHORT: Server = Server::new(Damage::DeclaredShort);
    static LONG: Server = Server::new(Damage::DeclaredLong);
    assert_refused(&SHORT).await;
    assert_refused(&LONG).await;
}

/// Незаконченный поток — отказ, даже если все байты сертификата уже выданы
/// (срезан только конец потока).
#[tokio::test]
async fn truncated_compressed_certificate_fails_handshake() {
    static LAST: Server = Server::new(Damage::Truncated(1));
    static MORE: Server = Server::new(Damage::Truncated(40));
    assert_refused(&LAST).await;
    assert_refused(&MORE).await;
}

/// Хвост за концом потока Chrome принимает: `DecompressBrotliCert` зовёт
/// одношаговый `BrotliDecoderDecompress`, а тот не проверяет, что вход прочитан
/// весь (brotli `c/dec/decode.c`; сверено по копии из поставки Skia, не по
/// `third_party/brotli` Chromium 157, и не проверено живым Chrome).
#[tokio::test]
async fn tail_after_brotli_stream_is_ignored() {
    static SERVER: Server = Server::new(Damage::Tail);
    assert_eq!(fetch_from(&SERVER).await.unwrap(), 200);
    assert!(SERVER.calls.load(Ordering::SeqCst) > 0, "сервер сертификат не сжимал");
}

/// Первый ClientHello объявляет ровно один алгоритм — brotli (2).
#[tokio::test]
async fn client_hello_offers_brotli_only() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://localhost:{}/", l.local_addr().unwrap().port());
    let hello = tokio::spawn(async move {
        let (mut tcp, _) = l.accept().await.unwrap();
        let mut head = [0u8; 5];
        tcp.read_exact(&mut head).await.unwrap();
        let mut body = vec![0u8; usize::from(u16::from_be_bytes([head[3], head[4]]))];
        tcp.read_exact(&mut body).await.unwrap();
        body
    });
    let client = Client::builder(profile()).allow_private(true).build().unwrap();
    client.fetch(FetchRequest::navigate(url)).await.unwrap_err();
    // Расширение целиком: тип 27, длина 3, длина списка 2, алгоритм 2.
    let want = [0x00, 0x1b, 0x00, 0x03, 0x02, 0x00, 0x02];
    assert!(hello.await.unwrap().windows(want.len()).any(|w| w == want));
}
