//! Сведения о передаче для `Network.*`: шаги редиректов целиком, соединение из
//! пула, тайминги, TLS, байты по проводу.

use crate::common;

use std::net::SocketAddr;

use common::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use untra_net::{
    Client, Credentials, Destination, FetchRequest, NetError, RedirectMode, ReferrerPolicy, RequestMode, RequestSource,
    ResolveOverride, ResourceTiming, Subresource,
};

fn client() -> Client {
    Client::builder(profile()).allow_private(true).build().unwrap()
}

/// Все присутствующие моменты не убывают в порядке Chrome.
fn assert_monotonic(t: &ResourceTiming) {
    let seq = [
        t.dns_start,
        t.dns_end,
        t.connect_start,
        t.ssl_start,
        t.ssl_end,
        t.connect_end,
        t.send_start,
        t.send_end,
        t.receive_headers_start,
        t.receive_headers_end,
        t.receive_body_end,
    ];
    let mut last = 0.0;
    for v in seq {
        if v < 0.0 {
            assert_eq!(v, -1.0);
            continue;
        }
        assert!(v >= last, "{seq:?}");
        last = v;
    }
    assert!(t.send_start >= 0.0 && t.receive_headers_end >= 0.0, "{seq:?}");
    assert!(t.receive_body_end == -1.0 || t.receive_body_end >= t.receive_headers_end, "{seq:?}");
    assert_eq!((t.proxy_start, t.proxy_end), (-1.0, -1.0));
}

#[tokio::test]
async fn redirect_hop_has_full_response() {
    let addr = http_server().await;
    let c = client();
    let url = format!("http://127.0.0.1:{}/status/301?to=/echo", addr.port());
    let r = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.redirects.len(), 1);
    let hop = &r.redirects[0];
    assert_eq!((hop.status, hop.status_text.as_str(), hop.version.as_str()), (301, "Moved Permanently", "HTTP/1.1"));
    assert!(hop.headers.iter().any(|(n, v)| n == "location" && v == "/echo"), "{:?}", hop.headers);
    let t = hop.transfer.timing.as_ref().expect("тайминг шага");
    assert_monotonic(t);
    assert!(hop.transfer.connection_id.is_some());
    let fin = r.transfer.timing.as_ref().unwrap();
    assert_monotonic(fin);
    assert!(fin.request_time >= t.request_time);
    assert!(fin.wall_time >= t.wall_time);
}

#[tokio::test]
async fn pool_reuse_and_ids_are_real() {
    let addr = http_server().await;
    let c = client();
    let url = format!("http://127.0.0.1:{}/echo", addr.port());
    let a = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
    let b = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
    assert!(!a.transfer.connection_reused);
    assert!(b.transfer.connection_reused);
    assert_eq!(a.transfer.connection_id, b.transfer.connection_id);
    // Новое соединение: этап TCP есть, DNS (адрес-литерал) и TLS (http) нет.
    let ta = a.transfer.timing.as_ref().unwrap();
    assert_monotonic(ta);
    assert!(ta.connect_start >= 0.0 && ta.connect_end >= ta.connect_start);
    assert_eq!((ta.dns_start, ta.dns_end, ta.ssl_start, ta.ssl_end), (-1.0, -1.0, -1.0, -1.0));
    // Переиспользованное: подключения нет.
    let tb = b.transfer.timing.as_ref().unwrap();
    assert_monotonic(tb);
    assert_eq!((tb.connect_start, tb.connect_end), (-1.0, -1.0));
    assert!(tb.request_time > ta.request_time);
    // Второе соединение (другой клиент) — другой номер.
    let other = client().fetch(FetchRequest::navigate(&url)).await.unwrap();
    assert_ne!(other.transfer.connection_id, a.transfer.connection_id);
    assert_eq!(a.transfer.remote_addr.as_deref(), Some(format!("127.0.0.1:{}", addr.port()).as_str()));
}

#[tokio::test]
async fn named_host_has_dns_stage() {
    let addr = http_server().await;
    let resolve: ResolveOverride = format!("target.test:{}:{}", addr.port(), addr.ip()).parse().unwrap();
    let c = Client::builder(profile()).allow_private(true).resolve(resolve).build().unwrap();
    let r = c.fetch(FetchRequest::navigate(format!("http://target.test:{}/echo", addr.port()))).await.unwrap();
    let t = r.transfer.timing.as_ref().unwrap();
    assert_monotonic(t);
    // Переопределение `resolve` идёт через распознаватель `wreq`: этап DNS есть.
    assert!(t.dns_start >= 0.0 && t.dns_end >= t.dns_start, "{t:?}");
    assert!(t.connect_start >= t.dns_end);
}

#[tokio::test]
async fn tls_details_from_session() {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let resolve: ResolveOverride = format!("target.test:{}:{}", addr.port(), addr.ip()).parse().unwrap();
    let c = Client::builder(profile())
        .ca_pem(tls.ca_pem.into_bytes())
        .resolve(resolve)
        .allow_private(true)
        .build()
        .unwrap();
    let r = c.fetch(FetchRequest::navigate(format!("https://target.test:{}/echo", addr.port()))).await.unwrap();
    let s = r.transfer.security.as_ref().expect("TLS");
    assert_eq!(s.protocol, "TLS 1.3");
    assert_eq!(s.key_exchange, "");
    assert!(matches!(s.cipher.as_str(), "AES_128_GCM" | "AES_256_GCM" | "CHACHA20_POLY1305"), "{}", s.cipher);
    assert_eq!(s.mac, None);
    assert!(s.key_exchange_group.as_deref().is_some_and(|g| !g.is_empty()));
    assert_eq!(s.issuer, "untra test CA");
    assert!(s.san_list.iter().any(|n| n == "target.test") && s.san_list.iter().any(|n| n == "127.0.0.1"), "{:?}", s.san_list);
    // rcgen по умолчанию: 1975-01-01 .. 4096-01-01.
    assert_eq!(s.valid_from, 157_766_400);
    assert!(s.valid_to > 60_000_000_000, "{}", s.valid_to);
    assert!(s.server_signature_algorithm.is_some());
    assert!(!s.encrypted_client_hello);
    assert!(!s.certificate.is_empty());
    let t = r.transfer.timing.as_ref().unwrap();
    assert_monotonic(t);
    assert!(t.ssl_start >= t.connect_start && t.ssl_end >= t.ssl_start && t.connect_end == t.ssl_end, "{t:?}");
    // HTTP/2: объём по потоку неизвестен.
    assert_eq!(r.version, "HTTP/2.0");
    assert_eq!(r.transfer.received_bytes, None);
    assert_eq!((t.send_end, t.receive_headers_start), (-1.0, -1.0));
    // Открытый HTTP — без TLS.
    let plain = http_server().await;
    let p = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/echo", plain.port()))).await.unwrap();
    assert!(p.transfer.security.is_none());
}

/// Сервер отдаёт заданные байты и закрывает соединение.
async fn fixed_server(response: Vec<u8>) -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else { return };
            let response = response.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut b = [0u8; 1];
                while !buf.ends_with(b"\r\n\r\n") {
                    if s.read(&mut b).await.unwrap_or(0) == 0 {
                        return;
                    }
                    buf.push(b[0]);
                }
                let _ = s.write_all(&response).await;
            });
        }
    });
    addr
}

#[tokio::test]
async fn wire_bytes_before_decompression() {
    use std::io::Write;
    let plain = "x".repeat(4000);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(plain.as_bytes()).unwrap();
    let gz = gz.finish().unwrap();
    let mut wire = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        gz.len()
    )
    .into_bytes();
    wire.extend_from_slice(&gz);
    let addr = fixed_server(wire.clone()).await;
    let c = client();
    let r = c.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port()))).await.unwrap();
    assert_eq!(r.body.len(), 4000, "тело распаковано");
    assert_eq!(
        r.headers,
        [("content-encoding", "gzip".to_string()), ("content-length", gz.len().to_string()), ("connection", "close".to_string())]
            .map(|(n, v)| (n.to_string(), v)),
        "заголовки и их порядок — с провода"
    );
    assert_eq!(r.transfer.received_bytes, Some(wire.len() as u64), "по проводу: заголовки и сжатое тело");
    assert!(r.transfer.sent_bytes.is_some_and(|n| n > 100));

    // Потоковый вариант: итог после конца тела.
    let addr = fixed_server(wire.clone()).await;
    let mut s = c.fetch_stream(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port()))).await.unwrap();
    while let Some(chunk) = s.body.next().await {
        chunk.unwrap();
    }
    assert_eq!(s.body.received_bytes(), Some(wire.len() as u64));
}

#[tokio::test]
async fn body_end_is_set_after_headers() {
    let wire = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_vec();
    let addr = fixed_server(wire).await;
    let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port()))).await.unwrap();
    let t = r.transfer.timing.as_ref().unwrap();
    assert_monotonic(t);
    assert!(t.receive_body_end >= t.receive_headers_end, "{t:?}");
}

fn gzip(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(data).unwrap();
    gz.finish().unwrap()
}

#[tokio::test]
async fn encoded_body_size_gzip_content_length() {
    let gz = gzip("x".repeat(4000).as_bytes());
    let mut wire = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        gz.len()
    )
    .into_bytes();
    wire.extend_from_slice(&gz);
    let addr = fixed_server(wire).await;
    let c = client();
    let url = format!("http://127.0.0.1:{}/", addr.port());
    let r = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
    assert_eq!(r.body.len(), 4000);
    assert_eq!(r.transfer.encoded_body_size, Some(gz.len() as u64));
    // Потоком: на заголовках итога нет, после конца тела — точное число.
    let mut s = c.fetch_stream(FetchRequest::navigate(&url)).await.unwrap();
    assert_eq!(s.transfer.encoded_body_size, None);
    while let Some(chunk) = s.body.next().await {
        chunk.unwrap();
    }
    assert_eq!(s.body.encoded_body_size(), Some(gz.len() as u64));
}

#[tokio::test]
async fn encoded_body_size_chunked_without_framing() {
    let wire = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n7\r\n, world\r\n0\r\n\r\n".to_vec();
    let addr = fixed_server(wire.clone()).await;
    let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port()))).await.unwrap();
    assert_eq!(r.body, b"hello, world");
    assert_eq!(r.transfer.encoded_body_size, Some(12));
    assert!(r.transfer.received_bytes.unwrap() > 12, "сокет считает и кадрирование");
}

#[tokio::test]
async fn encoded_body_size_chunked_gzip() {
    let gz = gzip(b"chunked and compressed body, chunked and compressed body");
    let (a, b) = gz.split_at(7);
    let mut wire = b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
    for part in [a, b] {
        wire.extend_from_slice(format!("{:x}\r\n", part.len()).as_bytes());
        wire.extend_from_slice(part);
        wire.extend_from_slice(b"\r\n");
    }
    wire.extend_from_slice(b"0\r\n\r\n");
    let addr = fixed_server(wire).await;
    let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port()))).await.unwrap();
    assert_eq!(r.body, b"chunked and compressed body, chunked and compressed body");
    assert_eq!(r.transfer.encoded_body_size, Some(gz.len() as u64));
}

#[tokio::test]
async fn encoded_body_size_h2_payload() {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let c = Client::builder(profile())
        .ca_pem(tls.ca_pem.into_bytes())
        .resolve(format!("target.test:{}:{}", addr.port(), addr.ip()).parse::<ResolveOverride>().unwrap())
        .allow_private(true)
        .build()
        .unwrap();
    let r = c.fetch(FetchRequest::navigate(format!("https://target.test:{}/enc/gzip", addr.port()))).await.unwrap();
    assert_eq!(r.version, "HTTP/2.0");
    assert_eq!(r.body, "сжатое тело".as_bytes());
    assert_eq!(r.transfer.received_bytes, None);
    assert_eq!(r.transfer.encoded_body_size, Some(gzip("сжатое тело".as_bytes()).len() as u64));
}

#[tokio::test]
async fn encoded_body_size_empty() {
    let addr = fixed_server(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_vec()).await;
    let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port()))).await.unwrap();
    assert_eq!(r.transfer.encoded_body_size, Some(0));
}

/// Признак распаковки — по делу, а не по наличию `Content-Encoding`; в кэше (и на диске) хранится.
#[tokio::test]
async fn decoded_only_when_body_was_decompressed() {
    let gz = gzip("x".repeat(4000).as_bytes());
    for (encoding, body, decoded, len) in [("gzip", &gz, true, 4000), ("foo", &gz, false, gz.len())] {
        let mut wire = format!(
            "HTTP/1.1 200 OK\r\nContent-Encoding: {encoding}\r\nContent-Length: {}\r\nCache-Control: max-age=600\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        wire.extend_from_slice(body);
        let addr = fixed_server(wire).await;
        let dir = tempfile::tempdir().unwrap();
        for from_cache in [false, true] {
            let c = Client::builder(profile())
                .allow_private(true)
                .cache_size(untra_net::CACHE_MEMORY_BYTES)
                .session_dir(dir.path())
                .build()
                .unwrap();
            let r = c.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port()))).await.unwrap();
            assert_eq!((r.from_cache, r.transfer.decoded, r.body.len()), (from_cache, decoded, len), "{encoding}");
            let length = r.headers.iter().find(|(n, _)| n == "content-length").map(|(_, v)| v.as_str());
            assert_eq!(length, Some(gz.len().to_string().as_str()), "{encoding}: длина с провода");
        }
    }
}

/// Сервер отдаёт gzip-тело без `Content-Length`, кусками (chunked); обращения считает.
/// Условный запрос (`If-None-Match`) — 304 без тела.
async fn chunked_gzip_server(cache_control: &'static str) -> (SocketAddr, std::sync::Arc<std::sync::atomic::AtomicUsize>, usize) {
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    let gz = gzip("x".repeat(4000).as_bytes());
    let raw_len = gz.len();
    let mut chunked = Vec::new();
    for part in gz.chunks(raw_len / 3 + 1) {
        chunked.extend_from_slice(format!("{:x}\r\n", part.len()).as_bytes());
        chunked.extend_from_slice(part);
        chunked.extend_from_slice(b"\r\n");
    }
    chunked.extend_from_slice(b"0\r\n\r\n");
    let hits = Arc::new(AtomicUsize::new(0));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let count = hits.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else { return };
            let (chunked, count) = (chunked.clone(), count.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut b = [0u8; 1];
                while !buf.ends_with(b"\r\n\r\n") {
                    if s.read(&mut b).await.unwrap_or(0) == 0 {
                        return;
                    }
                    buf.push(b[0]);
                }
                count.fetch_add(1, Ordering::SeqCst);
                let conditional = String::from_utf8_lossy(&buf).to_ascii_lowercase().contains("\r\nif-none-match:");
                let mut wire = if conditional {
                    format!("HTTP/1.1 304 Not Modified\r\nETag: \"e\"\r\nCache-Control: {cache_control}\r\nConnection: close\r\n\r\n").into_bytes()
                } else {
                    let mut w = format!(
                        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\nETag: \"e\"\r\nCache-Control: {cache_control}\r\nConnection: close\r\n\r\n"
                    )
                    .into_bytes();
                    w.extend_from_slice(&chunked);
                    w
                };
                let _ = s.write_all(&std::mem::take(&mut wire)).await;
            });
        }
    });
    (addr, hits, raw_len)
}

fn cached_client(dir: &std::path::Path) -> Client {
    Client::builder(profile())
        .allow_private(true)
        .cache_size(untra_net::CACHE_MEMORY_BYTES)
        .session_dir(dir)
        .build()
        .unwrap()
}

/// Чтение из кэша: целый ответ, поток, `HEAD`.
async fn assert_cached_encoded(c: &Client, url: &str, raw: u64, what: &str) {
    let r = c.fetch(FetchRequest::navigate(url)).await.unwrap();
    assert!(r.from_cache, "{what}");
    assert_eq!((r.body.len(), r.transfer.encoded_body_size), (4000, Some(raw)), "{what}: целый ответ");
    let mut s = c.fetch_stream(FetchRequest::navigate(url)).await.unwrap();
    assert!(s.from_cache, "{what}");
    assert_eq!(s.transfer.encoded_body_size, Some(raw), "{what}: поток, заголовки");
    let mut n = 0;
    while let Some(chunk) = s.body.next().await {
        n += chunk.unwrap().len();
    }
    assert_eq!((n, s.body.encoded_body_size()), (4000, Some(raw)), "{what}: поток после конца");
}

/// Из кэша `encodedBodySize` — длина сырого (сжатого) тела без chunked, а не распакованного;
/// в памяти, с диска после перезапуска клиента и у записи, сделанной потоком.
#[tokio::test]
async fn encoded_body_size_from_cache() {
    use std::sync::atomic::Ordering;
    let (addr, hits, raw) = chunked_gzip_server("max-age=600").await;
    let raw = raw as u64;
    for stream_first in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("http://127.0.0.1:{}/{stream_first}", addr.port());
        let c = cached_client(dir.path());
        if stream_first {
            let mut s = c.fetch_stream(FetchRequest::navigate(&url)).await.unwrap();
            assert_eq!(s.transfer.encoded_body_size, None, "на заголовках сети — ещё нет");
            while let Some(chunk) = s.body.next().await {
                chunk.unwrap();
            }
            assert_eq!(s.body.encoded_body_size(), Some(raw));
        } else {
            let r = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
            assert_eq!((r.from_cache, r.body.len(), r.transfer.encoded_body_size), (false, 4000, Some(raw)));
        }
        let before = hits.load(Ordering::SeqCst);
        assert_cached_encoded(&c, &url, raw, "память").await;
        let mut head = FetchRequest::navigate(&url);
        head.method = "HEAD".into();
        let h = c.fetch(head).await.unwrap();
        assert_eq!((h.from_cache, h.body.len(), h.transfer.encoded_body_size), (true, 0, Some(0)), "HEAD: тело не читают");
        drop(c);
        let c = cached_client(dir.path());
        assert_cached_encoded(&c, &url, raw, "диск после перезапуска").await;
        assert_eq!(hits.load(Ordering::SeqCst), before, "сеть не нужна");
    }
}

/// 304: тело прежнее — длина из записи (в Chrome: сеть дала 0 байт тела, дальше читается запись).
#[tokio::test]
async fn encoded_body_size_after_304() {
    use std::sync::atomic::Ordering;
    let (addr, hits, raw) = chunked_gzip_server("no-cache").await;
    let dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}/", addr.port());
    let c = cached_client(dir.path());
    let r = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
    assert_eq!((r.from_cache, r.transfer.encoded_body_size), (false, Some(raw as u64)));
    let r = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 2, "проверка на сервере");
    assert_eq!((r.from_cache, r.status, r.body.len(), r.transfer.encoded_body_size), (true, 200, 4000, Some(raw as u64)));
    let mut s = c.fetch_stream(FetchRequest::navigate(&url)).await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    assert_eq!(s.transfer.encoded_body_size, Some(raw as u64));
    while let Some(chunk) = s.body.next().await {
        chunk.unwrap();
    }
    assert_eq!(s.body.encoded_body_size(), Some(raw as u64));
}

/// Пустое тело и `HEAD` из кэша — 0 (тело не читают).
#[tokio::test]
async fn encoded_body_size_empty_from_cache() {
    let wire = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nCache-Control: max-age=600\r\nConnection: close\r\n\r\n".to_vec();
    let addr = fixed_server(wire).await;
    let dir = tempfile::tempdir().unwrap();
    let c = cached_client(dir.path());
    let url = format!("http://127.0.0.1:{}/", addr.port());
    for from_cache in [false, true] {
        let r = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
        assert_eq!((r.from_cache, r.transfer.encoded_body_size), (from_cache, Some(0)));
    }
}

/// Ответ с телом `body` и строками `Content-Encoding` как есть.
fn encoded_wire(lines: &[&str], body: &[u8]) -> Vec<u8> {
    let lines: String = lines.iter().map(|l| format!("Content-Encoding: {l}\r\n")).collect();
    let mut wire =
        format!("HTTP/1.1 200 OK\r\n{lines}Content-Length: {}\r\nCache-Control: max-age=600\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
    wire.extend_from_slice(body);
    wire
}

/// Список кодировок — как Chrome 157 (`FilterSourceStream::GetContentEncodingTypes`, filter_source_stream.cc:110):
/// все значения всех строк, снимаются с последней; регистр не важен, `x-gzip` — это gzip; неизвестное или пустое
/// значение — тело как есть. Из кэша (памяти и диска) тело второй раз не распаковывается.
#[tokio::test]
async fn content_encoding_list() {
    let plain = "тело ".repeat(800).into_bytes();
    let wrap = |list: &[&str]| list.iter().fold(plain.clone(), |b, e| compress(e, &b));
    let (gz, gzbr) = (wrap(&["gzip"]), wrap(&["gzip", "br"]));
    let cases: Vec<(Vec<&str>, Vec<u8>, bool)> = vec![
        (vec!["gzip, br"], gzbr.clone(), true),
        (vec!["gzip", "br"], gzbr.clone(), true),
        (vec!["deflate,zstd , br", "gzip"], wrap(&["deflate", "zstd", "br", "gzip"]), true),
        (vec!["gzip, gzip"], wrap(&["gzip", "gzip"]), true),
        (vec!["GZIP"], gz.clone(), true),
        (vec!["x-gzip"], gz.clone(), true),
        (vec!["X-GZip, Br"], gzbr.clone(), true),
        (vec!["gzip, foo"], gz.clone(), false),
        (vec!["foo, gzip"], gz.clone(), false),
        (vec!["gzip", "identity"], gz.clone(), false),
        (vec!["gzip,"], gz.clone(), false),
        (vec!["", "gzip"], gz.clone(), false),
        (vec![""], gz.clone(), false),
        (vec!["gzip,,gzip"], wrap(&["gzip", "gzip"]), false),
        (vec!["compress"], gz.clone(), false),
    ];
    for (lines, body, decoded) in cases {
        let addr = fixed_server(encoded_wire(&lines, &body)).await;
        let url = format!("http://127.0.0.1:{}/", addr.port());
        let dir = tempfile::tempdir().unwrap();
        let builder = || Client::builder(profile()).allow_private(true).cache_size(untra_net::CACHE_MEMORY_BYTES);
        let memory = builder().build().unwrap();
        for (disk, from_cache) in [(false, false), (false, true), (true, false), (true, true)] {
            // Каталог сессии заперт за одним клиентом: запись с диска читает следующий.
            let on_disk = disk.then(|| builder().session_dir(dir.path()).build().unwrap());
            let c = on_disk.as_ref().unwrap_or(&memory);
            let r = c.fetch(FetchRequest::navigate(url.clone())).await.unwrap();
            assert_eq!((r.from_cache, r.transfer.decoded), (from_cache, decoded), "{lines:?}");
            assert!(r.body == if decoded { &plain[..] } else { &body[..] }, "{lines:?}: тело, диск {disk}, из кэша {from_cache}");
            let values = |name: &str| r.headers.iter().filter(|(n, _)| n == name).map(|(_, v)| v.clone()).collect::<Vec<_>>();
            assert_eq!(values("content-encoding"), lines.iter().map(|l| l.trim()).collect::<Vec<_>>(), "с провода");
            assert_eq!(values("content-length"), [body.len().to_string()], "{lines:?}: длина с провода");
            if !from_cache {
                assert_eq!(r.transfer.encoded_body_size, Some(body.len() as u64), "{lines:?}");
            }
        }
    }
}

/// Что Chrome 157 отвергает до распаковки (`HttpNetworkTransaction::ContentEncodingsValid`,
/// http_network_transaction.cc:2539): известная кодировка не из `Accept-Encoding` запроса, пустой элемент списка,
/// параметры и пробел внутри значения; у редиректа — только последние два.
#[tokio::test]
async fn content_encoding_not_accepted() {
    let gz = gzip(b"body");
    for lines in [vec!["gzip", ""], vec!["", ""], vec!["foo", ""], vec!["gzip, ,gzip"], vec!["gzip foo"], vec!["gzip;q=1"], vec!["foo=1"]] {
        let addr = fixed_server(encoded_wire(&lines, &gz)).await;
        let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port()))).await;
        assert!(r.is_err(), "{lines:?}");
    }
    // `http` не на localhost: в запросе только `gzip, deflate`.
    for (encoding, ok) in [("gzip", true), ("x-gzip", true), ("br", false), ("zstd", false), ("compress", true)] {
        let body = if encoding == "br" || encoding == "zstd" { compress(encoding, b"body") } else { gz.clone() };
        let addr = fixed_server(encoded_wire(&[encoding], &body)).await;
        let c = Client::builder(profile()).allow_private(true).resolve(format!("plain.test:{}:{}", addr.port(), addr.ip()).parse().unwrap()).build().unwrap();
        let r = c.fetch(FetchRequest::navigate(format!("http://plain.test:{}/", addr.port()))).await;
        assert_eq!(r.is_ok(), ok, "{encoding}");
    }
    let target = fixed_server(encoded_wire(&[], b"target")).await;
    for (encoding, ok) in [("gzip, br", true), (["gzip"; 11].join(",").as_str(), true), ("gzip foo", false), ("gzip;q=1", false)] {
        let head = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{}/\r\nContent-Encoding: {encoding}\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc",
            target.port()
        );
        let addr = fixed_server(head.into_bytes()).await;
        let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port()))).await;
        assert_eq!(r.map(|r| r.body).ok().as_deref(), ok.then_some(&b"target"[..]), "{encoding}");
    }
}

/// Ошибка любого слоя списка — ошибка тела (`ERR_CONTENT_DECODING_FAILED`), а больше 10 кодировок — ошибка запроса
/// (`kMaxNestedSourceStreamDepth`, url_request_http_job.cc:1514; имя у Chrome 157 — `ERR_ABORTED`).
#[tokio::test]
async fn content_encoding_list_errors() {
    let wrap = |list: &[&str]| list.iter().fold(b"x".repeat(4000), |b, e| compress(e, &b));
    let ten = ["gzip"; 10];
    let ok = wrap(&ten);
    for (lines, body, good) in [
        // Внешний слой цел, внутренний — не gzip.
        ("gzip, br", compress("br", &b"not gzip".repeat(50)), false),
        // Внешний слой испорчен.
        ("gzip, br", wrap(&["gzip"]), false),
        // Порядок перепутан.
        ("br, gzip", wrap(&["gzip", "br"]), false),
        (ten.join(",").as_str(), ok, true),
        (["gzip"; 11].join(",").as_str(), wrap(&["gzip"; 11]), false),
    ] {
        let addr = fixed_server(encoded_wire(&[lines], &body)).await;
        let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port()))).await;
        assert_eq!(r.is_ok(), good, "{lines}: {:?}", r.map(|r| r.body.len()));
    }
}

const DECODING_FAILED: &str = "net::ERR_CONTENT_DECODING_FAILED";

/// Ответ `status` со строками заголовков `headers`; тело — с `Content-Length` или кусками по 7 байт.
fn reply(status: &str, headers: &[&str], body: &[u8], chunked: bool) -> Vec<u8> {
    let mut wire = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
    for h in headers {
        wire += h;
        wire += "\r\n";
    }
    if !chunked {
        if !status.starts_with("204") && !status.starts_with("304") {
            wire += &format!("Content-Length: {}\r\n", body.len());
        }
        return [wire.as_bytes(), b"\r\n", body].concat();
    }
    [(wire + "Transfer-Encoding: chunked\r\n\r\n").as_bytes(), &chunks(body, 7)].concat()
}

/// Тело `chunked` кусками по `size` байт.
fn chunks(body: &[u8], size: usize) -> Vec<u8> {
    let mut wire = Vec::new();
    for part in body.chunks(size) {
        wire.extend(format!("{:x}\r\n", part.len()).bytes());
        wire.extend(part);
        wire.extend(b"\r\n");
    }
    wire.extend(b"0\r\n\r\n");
    wire
}

/// Сервер: на очередной запрос — очередной ответ, последний повторяется; заголовки запросов — вторым значением.
async fn replies(list: Vec<Vec<u8>>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}/", l.local_addr().unwrap().port());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else { return };
            let mut head = Vec::new();
            let mut b = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && s.read(&mut b).await.unwrap_or(0) > 0 {
                head.push(b[0]);
            }
            if !head.ends_with(b"\r\n\r\n") {
                continue;
            }
            let n = {
                let mut log = log.lock().unwrap();
                log.push(String::from_utf8_lossy(&head).to_ascii_lowercase());
                log.len() - 1
            };
            let _ = s.write_all(&list[n.min(list.len() - 1)]).await;
        }
    });
    (url, seen)
}

/// Ошибка Chrome: `chrome_error` — имя и номер, имя же — в конце текста.
fn assert_error<T>(r: Result<T, NetError>, name: &str, what: &str) {
    let code = match name {
        "net::ERR_CONTENT_DECODING_FAILED" => -330,
        "net::ERR_ZSTD_WINDOW_SIZE_TOO_BIG" => -386,
        "net::ERR_ABORTED" => -3,
        other => panic!("{other}"),
    };
    match r {
        Ok(_) => panic!("{what}: нет ошибки {name}"),
        Err(e) => {
            assert_eq!(e.chrome_error(), Some((name, code)), "{what}: {e}");
            assert!(e.to_string().ends_with(name), "{what}: {e}");
        }
    }
}

/// 300 КБ текста, который сжимается примерно вдвое.
fn large_text() -> Vec<u8> {
    let mut x = 1u64;
    let mut out = Vec::new();
    while out.len() < 300_000 {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        out.extend(format!("{:08x}", x >> 32).bytes());
    }
    out
}

/// Повреждённые тела — как Chrome 157 (съёмка на этих же байтах; `gzip_source_stream.cc`, `brotli_source_stream.cc`,
/// `zstd_source_stream.cc`). Обрыв — не ошибка ни у одной кодировки: остаётся распакованное до него. Лишнее после
/// конца отбрасывают gzip, deflate и br, а zstd читает следующим кадром. CRC и длину gzip Chrome не сверяет, Adler-32
/// у deflate и сумму у zstd — сверяет. Целое и обрезанное тело повторяется из кэша, ошибочное в кэш не попадает.
#[tokio::test]
async fn content_encoding_damaged_body() {
    macro_rules! data {
        ($name:literal) => {
            &include_bytes!(concat!("../data/content-encoding/", $name))[..]
        };
    }
    let plain = data!("plain.js");
    let (gz, zz, raw, br, zst) = (data!("gzip"), data!("deflate"), data!("deflate-raw"), data!("br"), data!("zstd"));
    let nocheck = data!("zstd-nocheck");
    let flip = |z: &[u8], at: usize, n: usize| {
        let mut z = z.to_vec();
        z[at..at + n].iter_mut().for_each(|b| *b ^= 0xa5);
        z
    };
    let cut = |z: &[u8], n: usize| z[..z.len() - n].to_vec();
    let half = |z: &[u8]| z[..z.len() / 2].to_vec();
    let add = |z: &[u8], tail: &[u8]| [z, tail].concat();
    let failed = || Err(DECODING_FAILED);

    // Имя, кодировка, тело, длина распакованного или ошибка.
    type Case = (&'static str, &'static str, Vec<u8>, Result<usize, &'static str>);
    let mut cases: Vec<Case> = Vec::new();
    for (enc, z, middle, other) in [("gzip", gz, 1989, br), ("deflate", zz, 1996, gz), ("br", br, 1963, gz), ("zstd", zst, 0, gz)] {
        let n = z.len();
        let kept = if enc == "zstd" { failed() } else { Ok(4050) };
        cases.extend([
            ("цело", enc, z.to_vec(), Ok(4050)),
            ("половина", enc, half(z), Ok(middle)),
            ("без 1 байта", enc, cut(z, 1), Ok(if enc == "br" { 4049 } else { 4050 })),
            ("без 2 байт", enc, cut(z, 2), Ok(if enc == "br" { 4047 } else { 4050 })),
            ("1 байт", enc, z[..1].to_vec(), Ok(0)),
            ("пусто", enc, Vec::new(), Ok(0)),
            ("лишние байты", enc, add(z, b"extra bytes after the end"), kept),
            ("лишние нули", enc, add(z, &[0; 16]), kept),
            ("два потока", enc, add(z, &compress(enc, b"//second\n")), Ok(if enc == "zstd" { 4059 } else { 4050 })),
            ("битое начало", enc, flip(z, 0, 4), failed()),
            ("битая середина", enc, flip(z, n / 2, 8), failed()),
            ("битый хвост", enc, flip(z, n - 3, 3), if enc == "gzip" { Ok(4050) } else { failed() }),
            ("другая кодировка", enc, other.to_vec(), failed()),
            ("без сжатия", enc, plain.to_vec(), failed()),
        ]);
    }
    cases.extend([
        ("без подвала", "gzip", cut(gz, 8), Ok(4050)),
        ("обрыв до подвала", "gzip", cut(gz, 9), Ok(4050)),
        ("битый CRC", "gzip", flip(gz, gz.len() - 8, 4), Ok(4050)),
        ("битая длина", "gzip", flip(gz, gz.len() - 4, 4), Ok(4050)),
        ("без Adler", "deflate", cut(zz, 4), Ok(4050)),
        ("обрыв до Adler", "deflate", cut(zz, 5), Ok(4050)),
        ("без заголовка zlib", "deflate", raw.to_vec(), Ok(4050)),
        ("половина без заголовка zlib", "deflate", raw[..zz.len() / 2].to_vec(), Ok(1998)),
        ("лишнее без заголовка zlib", "deflate", add(raw, b"extra"), failed()),
        ("без суммы", "zstd", nocheck.to_vec(), Ok(4050)),
        ("без суммы и 1 байта", "zstd", cut(nocheck, 1), Ok(0)),
        ("половина без суммы", "zstd", nocheck[..zst.len() / 2].to_vec(), Ok(0)),
        ("лишнее без суммы", "zstd", add(nocheck, b"extra bytes"), failed()),
        ("обрезана сумма", "zstd", cut(zst, 4), Ok(4050)),
        ("пропускаемый кадр", "zstd", add(zst, b"\x50\x2a\x4d\x18\x04\0\0\0abcd"), Ok(4050)),
        ("окно 128 МБ", "zstd", data!("zstd-window27").to_vec(), Err("net::ERR_ZSTD_WINDOW_SIZE_TOO_BIG")),
    ]);
    let both = [plain, b"//second\n"].concat();
    for (name, enc, body, want) in cases {
        for chunked in [false, true] {
            let what = format!("{enc}, {name}, chunked {chunked}");
            let line = format!("Content-Encoding: {enc}");
            let wire = reply("200 OK", &[&line, "Cache-Control: max-age=600"], &body, chunked);
            let (url, seen) = replies(vec![wire, reply("200 OK", &[], b"second", false)]).await;
            let dir = tempfile::tempdir().unwrap();
            let c = cached_client(dir.path());
            let r = c.fetch(FetchRequest::navigate(&url)).await;
            let want = match want {
                Ok(n) => &both[..n],
                Err(error) => {
                    assert_error(r, error, &what);
                    let r = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
                    assert_eq!((r.from_cache, &r.body[..]), (false, &b"second"[..]), "{what}: повтор из сети");
                    continue;
                }
            };
            let r = r.unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!((r.status, r.from_cache, r.body.len()), (200, false, want.len()), "{what}");
            assert!(r.body == want, "{what}: тело");
            let again = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
            drop(c);
            let disk = cached_client(dir.path()).fetch(FetchRequest::navigate(&url)).await.unwrap();
            for (r, from) in [(again, "память"), (disk, "диск")] {
                assert!(r.from_cache && r.body == want, "{what}: {from}, {} байт", r.body.len());
            }
            assert_eq!(seen.lock().unwrap().len(), 1, "{what}: сеть не нужна");
        }
    }
}

/// Ответ получен со статусом `status`, ошибка распаковки приходит при чтении тела.
async fn read_error(url: &str, status: u16, what: &str) {
    let mut s = client().fetch_stream(FetchRequest::navigate(url)).await.unwrap_or_else(|e| panic!("{what}: {e}"));
    assert_eq!(s.status, status, "{what}");
    let error = loop {
        match s.body.next().await.unwrap_or_else(|| panic!("{what}: ошибки нет")) {
            Ok(_) => {}
            Err(e) => break e,
        }
    };
    assert_error(Err::<(), _>(error), DECODING_FAILED, what);
}
/// Тело, которое не распаковалось, у Chrome не меняет статус: `fetch` получает ответ, ошибка приходит при чтении тела.
/// Статус 200 при битом начале у каждой кодировки; 500 с битым началом — не кэшируется и каждый раз идёт в сеть;
/// обрезанный 404 отдаёт распакованное до обрыва (1989 байт) и кэшируется, как любой ответ (съёмка hdr: 404-cut, 500-badstart).
#[tokio::test]
async fn content_encoding_error_keeps_status() {
    let (gz, zz, br, zst) = (
        &include_bytes!("../data/content-encoding/gzip")[..],
        &include_bytes!("../data/content-encoding/deflate")[..],
        &include_bytes!("../data/content-encoding/br")[..],
        &include_bytes!("../data/content-encoding/zstd")[..],
    );
    let plain = &include_bytes!("../data/content-encoding/plain.js")[..];
    let flip = |z: &[u8]| {
        let mut z = z.to_vec();
        z[..4].iter_mut().for_each(|b| *b ^= 0xa5);
        z
    };
    for (enc, z) in [("gzip", gz), ("deflate", zz), ("br", br), ("zstd", zst)] {
        let line = format!("Content-Encoding: {enc}");
        let (url, _) = replies(vec![reply("200 OK", &[&line], &flip(z), false)]).await;
        assert_error(client().fetch(FetchRequest::navigate(&url)).await, DECODING_FAILED, enc);
        read_error(&url, 200, enc).await;
    }

    let dir = tempfile::tempdir().unwrap();
    let c = cached_client(dir.path());
    let line = "Content-Encoding: gzip";
    let (url, seen) = replies(vec![reply("500 Internal Server Error", &[line, "Cache-Control: max-age=600"], &flip(gz), false)]).await;
    for _ in 0..2 {
        assert_error(c.fetch(FetchRequest::navigate(&url)).await, DECODING_FAILED, "500, битое начало");
    }
    assert_eq!(seen.lock().unwrap().len(), 2, "500: ошибочное тело в кэш не попадает");
    read_error(&url, 500, "500, поток").await;

    let (url, seen) =
        replies(vec![reply("404 Not Found", &[line, "Cache-Control: max-age=600"], &gz[..gz.len() / 2], false)]).await;
    let dir = tempfile::tempdir().unwrap();
    let c = cached_client(dir.path());
    let r = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
    assert_eq!((r.status, r.from_cache, r.body.len()), (404, false, 1989));
    assert!(r.body == plain[..1989]);
    let again = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
    assert_eq!((again.status, again.from_cache, again.body.len()), (404, true, 1989));
    assert_eq!(seen.lock().unwrap().len(), 1, "404: повтор из кэша");
}

/// Ревалидация с `Content-Encoding` ответа 200 (`Cache-Control: no-cache`, ETag): `gzip` кэшируется и дальше идёт
/// условным запросом; `gzip, br` (br к уже распакованному) и `gzip foo` не распаковываются, в кэш не попадают, условного
/// запроса нет (съёмка reval). Статус 200 у `gzip, br` остаётся, у `gzip foo` ошибка до тела.
#[tokio::test]
async fn content_encoding_revalidation() {
    let gz = &include_bytes!("../data/content-encoding/gzip")[..];
    let plain = &include_bytes!("../data/content-encoding/plain.js")[..];
    for list in ["gzip", "gzip, br", "gzip foo"] {
        let line = format!("Content-Encoding: {list}");
        let headers = [line.as_str(), "ETag: \"a\"", "Cache-Control: no-cache"];
        // Сервер Chrome-съёмки отвечает 304 только на условный запрос; без него — снова 200.
        let second = if list == "gzip" { reply("304 Not Modified", &headers, b"", false) } else { reply("200 OK", &headers, gz, false) };
        let (url, seen) = replies(vec![reply("200 OK", &headers, gz, false), second]).await;
        let dir = tempfile::tempdir().unwrap();
        let c = cached_client(dir.path());
        let mut results = Vec::new();
        for _ in 0..2 {
            results.push(c.fetch(FetchRequest::navigate(&url)).await);
        }
        let conditional: Vec<bool> = seen.lock().unwrap().iter().map(|h| h.contains("\r\nif-none-match:")).collect();
        for (round, r) in results.into_iter().enumerate() {
            let what = format!("{list}, запрос {round}, условные запросы {conditional:?}");
            if list == "gzip" {
                let r = r.unwrap_or_else(|e| panic!("{what}: {e}"));
                assert!(r.status == 200 && r.body == plain, "{what}");
            } else {
                assert_error(r, DECODING_FAILED, &what);
            }
        }
        if list == "gzip, br" {
            read_error(&url, 200, "gzip, br, поток").await;
        }
        let want: &[bool] = if list == "gzip" { &[false, true] } else { &[false; 2] };
        assert_eq!(&conditional[..2], want, "{list}");
    }
}

/// Обрыв больших тел посередине сжатого потока: сколько распакованного остаётся, зависит от кодировки
/// (съёмка body: cutmid large). Для zstd — целые блоки по 128 КБ (проверено выше). Оракул — те же байты через flate2 и brotli.
#[tokio::test]
async fn content_encoding_large_cut() {
    use std::io::Read;
    macro_rules! half {
        ($name:literal) => {
            &include_bytes!(concat!("../data/content-encoding/large-", $name, "-half"))[..]
        };
    }
    fn oracle(mut r: impl Read) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = r.read_to_end(&mut out);
        out
    }
    for (enc, z, len) in [("gzip", half!("gzip"), 149_604), ("deflate", half!("deflate"), 149_625), ("br", half!("br"), 149_874)] {
        let line = format!("Content-Encoding: {enc}");
        let known = match enc {
            "gzip" => oracle(flate2::read::GzDecoder::new(z)),
            "deflate" => oracle(flate2::read::ZlibDecoder::new(z)),
            _ => oracle(brotli::Decompressor::new(z, 4096)),
        };
        assert!(known.len() >= len, "{enc}: оракул {} байт", known.len());
        for chunked in [false, true] {
            let (url, _) = replies(vec![reply("200 OK", &[&line], z, chunked)]).await;
            let r = client().fetch(FetchRequest::navigate(url)).await.unwrap();
            assert_eq!((r.status, r.body.len()), (200, len), "{enc}, chunked {chunked}");
            assert!(r.body == known[..len], "{enc}, chunked {chunked}: тело");
        }
    }
}

/// Кадры zstd старых форматов (v0.4-v0.7, магия `24..27 b5 2f fd`): Chrome 157 их не знает и отвечает как на мусор —
/// `ERR_CONTENT_DECODING_FAILED` (съёмка CfT 157, fetch и CDP); кадр текущего формата в том же виде проходит.
#[tokio::test]
async fn content_encoding_zstd_legacy_frames() {
    let html = b"<!DOCTYPE html><p id=x>hello</p>";
    // Одиночный сегмент с размером в один байт и один последний сырой блок.
    let frame = |magic: u8| {
        let block = 1u32 | ((html.len() as u32) << 3);
        [&[magic, 0xb5, 0x2f, 0xfd, 0x20, html.len() as u8][..], &block.to_le_bytes()[..3], &html[..]].concat()
    };
    for (magic, ok) in [(0x28, true), (0x27, false), (0x26, false), (0x25, false), (0x24, false)] {
        for chunked in [false, true] {
            let what = format!("магия {magic:#x}, chunked {chunked}");
            let (url, _) = replies(vec![reply("200 OK", &["Content-Encoding: zstd"], &frame(magic), chunked)]).await;
            let r = client().fetch(FetchRequest::navigate(&url)).await;
            if ok {
                let r = r.unwrap_or_else(|e| panic!("{what}: {e}"));
                assert!(r.body == html, "{what}");
            } else {
                assert_error(r, DECODING_FAILED, &what);
            }
        }
    }
}

/// Отказ распаковки — тип `ContentDecodingError`, а не конец текста: границу с `wreq` проходит `NetError::http`.
#[test]
fn content_decoding_error_is_typed() {
    use untra_net::ContentDecodingError as E;
    for (kind, name, code) in [
        (E::Failed, "net::ERR_CONTENT_DECODING_FAILED", -330),
        (E::ZstdWindowSizeTooBig, "net::ERR_ZSTD_WINDOW_SIZE_TOO_BIG", -386),
        (E::Aborted, "net::ERR_ABORTED", -3),
    ] {
        let e = NetError::http(format!("error sending request: body: {name}"));
        assert_eq!(e, NetError::ContentDecoding(kind, format!("error sending request: body: {name}")));
        assert_eq!(e.chrome_error(), Some((name, code)));
        assert_eq!(kind.chrome_error(), (name, code));
        assert!(e.to_string().ends_with(name), "{e}");
    }
    // Имя в середине текста не делает ошибку отказом распаковки.
    let e = NetError::http("net::ERR_ABORTED while reading headers".into());
    assert_eq!((e.clone(), e.chrome_error()), (NetError::Http("net::ERR_ABORTED while reading headers".into()), None));
}

/// Тело длиннее буферов распаковки: целиком, по блокам до обрыва (zstd отдаёт только целые блоки) и потоком до ошибки.
#[tokio::test]
async fn content_encoding_large_body() {
    let plain = large_text();
    for enc in ["gzip", "deflate", "br", "zstd"] {
        for chunked in [false, true] {
            let line = format!("Content-Encoding: {enc}");
            let (url, _) = replies(vec![reply("200 OK", &[&line], &compress(enc, &plain), chunked)]).await;
            let r = client().fetch(FetchRequest::navigate(url)).await.unwrap();
            assert!(r.body == plain, "{enc}, chunked {chunked}: {} байт", r.body.len());
        }
    }
    let zst = compress("zstd", &plain);
    for (len, want) in [(zst.len() - 1, 2 << 17), (zst.len() / 2, 1 << 17)] {
        let (url, _) = replies(vec![reply("200 OK", &["Content-Encoding: zstd"], &zst[..len], false)]).await;
        let r = client().fetch(FetchRequest::navigate(url)).await.unwrap();
        assert_eq!(r.body.len(), want);
        assert!(r.body == plain[..want]);
    }
    // Неверный Adler-32 виден только в конце: заголовки и начало тела уже отданы.
    let mut zz = compress("deflate", &plain);
    *zz.last_mut().unwrap() ^= 0xa5;
    let (url, _) = replies(vec![reply("200 OK", &["Content-Encoding: deflate"], &zz, false)]).await;
    let mut s = client().fetch_stream(FetchRequest::navigate(url)).await.unwrap();
    assert_eq!(s.status, 200);
    let mut got = Vec::new();
    let error = loop {
        match s.body.next().await.expect("ошибка раньше конца") {
            Ok(chunk) => got.extend_from_slice(&chunk),
            Err(e) => break e,
        }
    };
    assert!(!got.is_empty() && plain.starts_with(&got), "{} байт", got.len());
    assert_error(Err::<(), _>(error), DECODING_FAILED, "поток");
}

/// Отказ по самому заголовку — как Chrome 157: и без тела (204, HEAD); больше 10 кодировок — `ERR_ABORTED`.
#[tokio::test]
async fn content_encoding_header_without_body() {
    let eleven = ["gzip"; 11].join(",");
    let twelve = ["gzip"; 12].join(",");
    let gz = gzip(b"body");
    for (list, error) in [
        ("gzip, br", None),
        ("gzip foo", Some(DECODING_FAILED)),
        ("gzip;q=1", Some(DECODING_FAILED)),
        (eleven.as_str(), Some("net::ERR_ABORTED")),
        (twelve.as_str(), Some("net::ERR_ABORTED")),
    ] {
        let line = format!("Content-Encoding: {list}");
        for (status, method, body) in [("204 No Content", "GET", &b""[..]), ("200 OK", "GET", &b""[..]), ("200 OK", "HEAD", &gz[..])] {
            let what = format!("{status} {method} {list}");
            let (url, _) = replies(vec![reply(status, &[&line], body, false)]).await;
            let mut request = FetchRequest::navigate(url);
            request.method = method.into();
            let r = client().fetch(request).await;
            match error {
                None => {
                    let r = r.unwrap_or_else(|e| panic!("{what}: {e}"));
                    assert_eq!((r.status.to_string(), r.body.len()), (status[..3].to_string(), 0), "{what}");
                }
                Some(name) => assert_error(r, name, &what),
            }
        }
    }
}

/// 304 со своим `Content-Encoding`: тело — из записи, уже распакованное.
#[tokio::test]
async fn content_encoding_after_304() {
    let headers = ["Content-Encoding: gzip", "ETag: \"e\"", "Cache-Control: no-cache"];
    let plain = b"plain body".repeat(100);
    let (url, seen) = replies(vec![
        reply("200 OK", &headers, &gzip(&plain), false),
        reply("304 Not Modified", &headers, b"", false),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let c = cached_client(dir.path());
    for _ in 0..3 {
        let r = c.fetch(FetchRequest::navigate(&url)).await.unwrap();
        assert!(r.status == 200 && r.body == plain, "{} {}", r.status, r.body.len());
    }
    let seen = seen.lock().unwrap();
    assert_eq!(seen.iter().map(|h| h.contains("\r\nif-none-match:")).collect::<Vec<_>>(), [false, true, true]);
}

/// С `Range` автора уходит `accept-encoding: identity`, и сжатый ответ отвергается.
#[tokio::test]
async fn content_encoding_with_range() {
    let gz = gzip(&b"plain body".repeat(100));
    let range = format!("Content-Range: bytes 0-{}/{}", gz.len() - 1, gz.len());
    for (status, ranged) in [("200 OK", false), ("200 OK", true), ("206 Partial Content", true)] {
        let mut headers = vec!["Content-Encoding: gzip"];
        if status.starts_with("206") {
            headers.push(&range);
        }
        let (url, seen) = replies(vec![reply(status, &headers, &gz, false)]).await;
        let sub = Subresource {
            destination: Destination::Empty,
            mode: RequestMode::SameOrigin,
            credentials: Credentials::SameOrigin,
            initiator: url.trim_end_matches('/').to_string(),
            referrer: Some(url.clone()),
            referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
            async_or_defer: false,
            headers: if ranged { vec![("range".into(), "bytes=0-99999".into())] } else { Vec::new() },
            redirect: RedirectMode::Follow,
            source: RequestSource::Fetch,
            use_cors_preflight: false,
        };
        let r = client().fetch(FetchRequest::subresource(&url, sub)).await;
        assert_eq!(seen.lock().unwrap()[0].contains("\r\naccept-encoding: identity\r\n"), ranged, "{status}");
        if ranged {
            assert_error(r, DECODING_FAILED, status);
        } else {
            assert_eq!(r.unwrap().body, b"plain body".repeat(100));
        }
    }
}

/// Кадр zstd без суммы: `first` как есть, затем `blocks` блоков RLE — 4 байта на 128 КБ нулей.
fn zstd_zeros(first: &[u8], blocks: usize) -> Vec<u8> {
    let block = |size: usize, kind: usize, last: bool| ((size << 3 | kind << 1 | usize::from(last)) as u32).to_le_bytes()[..3].to_vec();
    // Окно 128 КБ.
    let mut out = b"\x28\xb5\x2f\xfd\x00\x38".to_vec();
    out.extend(block(first.len(), 0, false));
    out.extend(first);
    for i in 1..=blocks {
        out.extend(block(128 << 10, 1, i == blocks));
        out.push(0);
    }
    out
}

/// Занятая память процесса, байт.
#[cfg(target_os = "linux")]
fn resident() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("VmRSS:")).unwrap();
    line.trim().trim_end_matches(" kB").parse::<usize>().unwrap() << 10
}

/// Маленькое тело с огромной распаковкой: куски не больше 32 КБ, память не растёт, предел тела действует.
#[tokio::test]
async fn content_encoding_bomb_in_portions() {
    let zeros = vec![0u8; 8 << 20];
    for enc in ["gzip", "deflate", "br", "zstd"] {
        let line = format!("Content-Encoding: {enc}");
        let (url, _) = replies(vec![reply("200 OK", &[&line], &compress(enc, &zeros), false)]).await;
        let mut s = client().fetch_stream(FetchRequest::navigate(&url)).await.unwrap();
        let mut total = 0;
        while let Some(chunk) = s.body.next().await {
            let chunk = chunk.unwrap();
            assert!(!chunk.is_empty() && chunk.len() <= 32 << 10, "{enc}: {}", chunk.len());
            total += chunk.len();
        }
        assert_eq!(total, zeros.len(), "{enc}");
        let small = Client::builder(profile()).allow_private(true).max_body_bytes(1 << 20).build().unwrap();
        assert_eq!(small.fetch(FetchRequest::navigate(url)).await.unwrap_err(), NetError::BodyTooLarge(1 << 20), "{enc}");
    }

    // 32 КБ раскрываются в 1 ГБ.
    let wire = reply("200 OK", &["Content-Encoding: zstd"], &zstd_zeros(b"x", 8192), false);
    assert!(wire.len() < 40 << 10);
    let (url, _) = replies(vec![wire]).await;
    let mut s = client().fetch_stream(FetchRequest::navigate(url)).await.unwrap();
    #[cfg(target_os = "linux")]
    let before = resident();
    let mut total = 0usize;
    while let Some(chunk) = s.body.next().await {
        let chunk = chunk.unwrap();
        assert!(chunk.len() <= 32 << 10, "{}", chunk.len());
        total += chunk.len();
        // Соседние тесты занимают десятки мегабайт, накопленное тело — сотни.
        #[cfg(target_os = "linux")]
        if total % (64 << 20) < chunk.len() {
            let grown = resident().saturating_sub(before);
            assert!(grown < 300 << 20, "выдано {total}, память выросла на {grown}");
        }
    }
    assert_eq!(total, 1 + (1 << 30));
}

/// Слой, который читает вход и ничего не выдаёт (нули после конца gzip), уступает поток исполнения соседним задачам.
#[tokio::test]
async fn content_encoding_without_output_yields() {
    use std::time::{Duration, Instant};
    let body = zstd_zeros(&gzip(b"x"), 8192);
    let mut seen = Vec::new();
    // Отношение самой долгой паузы соседней задачи ко всему чтению; повтор — на случай заминки машины.
    for _ in 0..3 {
        let (url, _) = replies(vec![reply("200 OK", &["Content-Encoding: gzip, zstd"], &body, false)]).await;
        let c = client();
        let pause = std::sync::Arc::new(std::sync::Mutex::new(Duration::ZERO));
        let longest = pause.clone();
        let ticker = tokio::spawn(async move {
            let mut last = Instant::now();
            loop {
                tokio::task::yield_now().await;
                let now = Instant::now();
                let mut longest = longest.lock().unwrap();
                *longest = (*longest).max(now - last);
                last = now;
            }
        });
        let mut s = c.fetch_stream(FetchRequest::navigate(url)).await.unwrap();
        *pause.lock().unwrap() = Duration::ZERO;
        let started = Instant::now();
        let mut got = Vec::new();
        while let Some(chunk) = s.body.next().await {
            got.extend(chunk.unwrap());
        }
        let total = started.elapsed();
        tokio::task::yield_now().await;
        ticker.abort();
        assert_eq!(got, b"x");
        let longest = *pause.lock().unwrap();
        if longest * 8 < total {
            return;
        }
        seen.push((longest, total));
    }
    panic!("соседняя задача стояла: {seen:?}");
}

/// Граница кадра в любом месте: тело по байту, у gzip — со всеми необязательными полями заголовка (RFC 1952),
/// и обрыв на каждом байте заголовка — пустое тело без ошибки.
#[tokio::test]
async fn content_encoding_split_header() {
    let plain = b"split header ".repeat(50);
    let gz = gzip(&plain);
    // FTEXT, FHCRC, FEXTRA, FNAME, FCOMMENT.
    let mut full = gz[..10].to_vec();
    full[3] = 0x1f;
    full.extend(b"\x05\0extra");
    full.extend(b"name\0comment\0\x12\x34");
    let header = full.len();
    full.extend(&gz[10..]);
    let mut cases = vec![("gzip", full.clone(), &plain[..])];
    for enc in ["gzip", "deflate", "br", "zstd"] {
        cases.push((enc, compress(enc, &plain), &plain[..]));
    }
    // Тот же deflate без заголовка zlib и Adler-32.
    let zz = compress("deflate", &plain);
    cases.push(("deflate", zz[2..zz.len() - 4].to_vec(), &plain[..]));
    cases.extend((0..=header).map(|n| ("gzip", full[..n].to_vec(), &b""[..])));
    for (enc, body, want) in cases {
        let head = format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Encoding: {enc}\r\nTransfer-Encoding: chunked\r\n\r\n");
        let (url, _) = replies(vec![[head.as_bytes(), &chunks(&body, 1)].concat()]).await;
        let r = client().fetch(FetchRequest::navigate(url)).await.unwrap_or_else(|e| panic!("{enc}, {} байт: {e}", body.len()));
        assert!(r.body == want, "{enc}, {} байт: {}", body.len(), r.body.len());
    }
}

/// Пустые кадры DATA (HTTP/2) до, посреди и после сжатого тела чтения не останавливают и не зацикливают.
#[tokio::test]
async fn content_encoding_empty_frames() {
    fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
        let len = (payload.len() as u32).to_be_bytes();
        [&[len[1], len[2], len[3], kind, flags], &stream.to_be_bytes()[..], payload].concat()
    }
    let plain = b"empty frames ".repeat(50);
    for enc in ["gzip", "deflate", "br", "zstd"] {
        let body = compress(enc, &plain);
        let tls = tls();
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let acceptor = tls.acceptor.clone();
        tokio::spawn(async move {
            let (tcp, _) = l.accept().await.unwrap();
            let mut io = acceptor.accept(tcp).await.unwrap();
            io.write_all(&frame(4, 0, 0, &[])).await.unwrap();
            let mut preface = [0u8; 24];
            io.read_exact(&mut preface).await.unwrap();
            let mut head = [0u8; 9];
            while io.read_exact(&mut head).await.is_ok() {
                let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
                let stream = u32::from_be_bytes([head[5], head[6], head[7], head[8]]);
                io.read_exact(&mut vec![0; len]).await.unwrap();
                let out = match head[3] {
                    4 if head[4] & 1 == 0 => frame(4, 1, 0, &[]),
                    1 => {
                        // `:status: 200` и `content-encoding` (26 в статической таблице) без индексации.
                        let fields = [&[0x88, 0x0f, 0x0b, enc.len() as u8], enc.as_bytes()].concat();
                        let mut out = frame(1, 0x4, stream, &fields);
                        for part in [&body[..1], &body[1..3], &body[3..body.len() / 2], &body[body.len() / 2..]] {
                            out.extend(frame(0, 0, stream, &[]).repeat(20));
                            out.extend(frame(0, 0, stream, part));
                        }
                        out.extend(frame(0, 0, stream, &[]).repeat(20));
                        out.extend(frame(0, 1, stream, &[]));
                        out
                    }
                    _ => continue,
                };
                io.write_all(&out).await.unwrap();
            }
        });
        let resolve: ResolveOverride = format!("a.test:{}:{}", addr.port(), addr.ip()).parse().unwrap();
        let c = Client::builder(profile())
            .ca_pem(tls.ca_pem.clone().into_bytes())
            .allow_private(true)
            .resolve(resolve)
            .build()
            .unwrap();
        let request = FetchRequest::navigate(format!("https://a.test:{}/", addr.port()));
        let r = tokio::time::timeout(std::time::Duration::from_secs(20), c.fetch(request)).await.expect("чтение не кончилось").unwrap();
        assert!(r.body == plain, "{enc}: {} байт", r.body.len());
    }
}
