//! Что отдаёт запись запроса и что — страница: строки ответа как на проводе (наблюдатель, перенаправления, кэш),
//! строчные и сгруппированные — в `FetchResponse`; имена обрывов тела — как у Chrome 157 (съёмка CfT 157, Linux).

use crate::common;

use common::*;
use std::sync::{Arc, Mutex};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
};
use untra_net::{Client, FetchRequest, FetchResponse, NetError, Observer, Received};

type Lines = Vec<(String, String)>;

/// Ответы звеньев: статус, из кэша ли, строки.
#[derive(Default)]
struct Seen(Mutex<Vec<(u16, bool, Lines)>>);

impl Observer for Seen {
    fn hop(&self, _: &str, _: &str, _: bool) {}
    fn sent(&self, _: Lines, _: bool) {}
    fn received(&self, r: Received<'_>) {
        self.0.lock().unwrap().push((r.status, r.from_cache, r.headers.to_vec()));
    }
    fn preflight(&self, _: &str) -> Option<Arc<dyn Observer>> {
        None
    }
    fn end(&self, _: Option<&str>) {}
}

fn lines(list: &[(&str, &str)]) -> Lines {
    list.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
}

fn wire(status: &str, headers: &Lines, body: &str) -> String {
    let headers: String = headers.iter().map(|(n, v)| format!("{n}: {v}\r\n")).collect();
    format!("HTTP/1.1 {status}\r\n{headers}\r\n{body}")
}

/// Сервер: на очередной запрос — очередной ответ и закрытие.
async fn serve(list: Vec<String>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}/", l.local_addr().unwrap().port());
    tokio::spawn(async move {
        for reply in list {
            let (mut s, _) = l.accept().await.unwrap();
            read_head(&mut s).await;
            s.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    url
}

async fn read_head(s: &mut (impl AsyncReadExt + Unpin)) {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.unwrap());
    }
}

fn client() -> Client {
    Client::builder(profile()).allow_private(true).cache_size(untra_net::CACHE_MEMORY_BYTES).build().unwrap()
}

async fn observed(c: &Client, url: &str) -> (FetchResponse, Vec<(u16, bool, Lines)>) {
    let seen = Arc::new(Seen::default());
    let r = c.fetch_observed(FetchRequest::navigate(url), Some(seen.clone())).await.unwrap();
    let got = std::mem::take(&mut *seen.0.lock().unwrap());
    (r, got)
}

/// Регистр и порядок провода — у наблюдателя, в перенаправлении и в записи кэша; страница видит имена строчными,
/// повторы имени подряд.
#[tokio::test]
async fn response_lines_are_as_on_the_wire() {
    let hop = lines(&[("X-Hop", "1"), ("LOCATION", "/two"), ("x-hop", "2"), ("Content-Length", "0"), ("Connection", "close")]);
    let end = lines(&[
        ("X-Rep", "1"),
        ("ETag", "\"a\""),
        ("CACHE-Control", "max-age=60"),
        ("x-rep", "2"),
        ("Content-LENGTH", "4"),
        ("Connection", "close"),
        ("X-REP", "3"),
    ]);
    let url = serve(vec![wire("302 Found", &hop, ""), wire("200 OK", &end, "body")]).await;
    let c = client();
    let (r, seen) = observed(&c, &url).await;
    assert_eq!(seen, [(302, false, hop.clone()), (200, false, end.clone())]);
    assert_eq!(r.redirects[0].headers, hop);
    let page = lines(&[
        ("x-rep", "1"),
        ("x-rep", "2"),
        ("x-rep", "3"),
        ("etag", "\"a\""),
        ("cache-control", "max-age=60"),
        ("content-length", "4"),
        ("connection", "close"),
    ]);
    assert_eq!((r.headers, r.body.as_slice()), (page.clone(), &b"body"[..]));
    // Сервера больше нет: ответ — из кэша, а запись — без `Connection` (`SANS_HOP_BY_HOP`).
    let kept = |list: Lines| -> Lines { list.into_iter().filter(|(n, _)| !n.eq_ignore_ascii_case("connection")).collect() };
    let (r, seen) = observed(&c, &format!("{url}two")).await;
    assert_eq!(seen, [(200, true, kept(end))]);
    assert_eq!((r.from_cache, r.headers, r.body.as_slice()), (true, kept(page), &b"body"[..]));
}

/// 304 обновляет строки записи, как бы ни были записаны имена.
#[tokio::test]
async fn not_modified_updates_lines_in_any_case() {
    let first = lines(&[("ETag", "\"a\""), ("Cache-Control", "no-cache"), ("X-Kept", "1"), ("X-New", "old"), ("Content-Length", "4"), ("Connection", "close")]);
    let second = lines(&[("etag", "\"a\""), ("cache-control", "max-age=60"), ("x-new", "new"), ("Connection", "close")]);
    let url = serve(vec![wire("200 OK", &first, "body"), wire("304 Not Modified", &second, "")]).await;
    let c = client();
    c.fetch(FetchRequest::navigate(&url)).await.unwrap();
    for pass in ["304", "свежая"] {
        let (r, _) = observed(&c, &url).await;
        assert_eq!((r.status, r.from_cache, r.body.as_slice()), (200, true, &b"body"[..]), "{pass}");
        let value = |n: &str| r.headers.iter().filter(|h| h.0 == n).map(|h| h.1.as_str()).collect::<Vec<_>>();
        assert_eq!((value("cache-control"), value("x-new"), value("x-kept")), (vec!["max-age=60"], vec!["new"], vec!["1"]), "{pass}");
    }
}

/// Копии одного имени в разном регистре — копии.
#[tokio::test]
async fn copies_differ_only_in_value() {
    for (a, b, name) in [
        ("Content-Length", "CONTENT-LENGTH", "net::ERR_RESPONSE_HEADERS_MULTIPLE_CONTENT_LENGTH"),
        ("Location", "location", "net::ERR_RESPONSE_HEADERS_MULTIPLE_LOCATION"),
    ] {
        let url = serve(vec![wire("302 Found", &lines(&[(a, "4"), (b, "5"), ("Connection", "close")]), "body")]).await;
        let e = client().fetch(FetchRequest::navigate(url)).await.unwrap_err();
        assert_eq!(e.chrome_error().map(|e| e.0), Some(name), "{e:?}");
    }
}

/// Тело целиком и потоком: ошибка чтения и куски до неё.
async fn broken(c: &Client, url: &str) -> (NetError, Vec<u8>) {
    let whole = c.fetch(FetchRequest::navigate(url)).await.unwrap_err();
    let mut r = c.fetch_stream(FetchRequest::navigate(url)).await.unwrap();
    assert_eq!(r.status, 200);
    let mut got = Vec::new();
    loop {
        match r.body.next().await.expect("тело кончилось без ошибки") {
            Ok(b) => got.extend(b),
            Err(e) => {
                assert_eq!(e.chrome_error(), whole.chrome_error(), "{e:?}, {whole:?}");
                return (e, got);
            }
        }
    }
}

fn assert_name(e: &NetError, want: (&'static str, i32), what: &str) {
    assert_eq!(e.chrome_error(), Some(want), "{what}: {e:?}");
}

const MISMATCH: (&str, i32) = ("net::ERR_CONTENT_LENGTH_MISMATCH", -354);
const INCOMPLETE: (&str, i32) = ("net::ERR_INCOMPLETE_CHUNKED_ENCODING", -355);
const INVALID: (&str, i32) = ("net::ERR_INVALID_CHUNKED_ENCODING", -321);
const RESET: (&str, i32) = ("net::ERR_CONNECTION_RESET", -101);

/// Обрыв и негодная разметка тела HTTP/1.1.
#[tokio::test]
async fn broken_http1_body_has_chrome_name() {
    for (head, body, want) in [
        ("Content-Length: 1000", "part", MISMATCH),
        ("Transfer-Encoding: chunked", "9\r\npart", INCOMPLETE),
        ("Transfer-Encoding: chunked", "4\r\npart\r\n", INCOMPLETE),
        ("Transfer-Encoding: chunked", "4\r\npart\r\n0\r\n", INCOMPLETE),
        ("Transfer-Encoding: chunked", "4\r\npart\r\nzz\r\n", INVALID),
        ("Transfer-Encoding: chunked", "4\r\npart!!", INVALID),
        ("Transfer-Encoding: chunked", "4\r\npart\r\n11111111111111111\r\n", INVALID),
    ] {
        let reply = format!("HTTP/1.1 200 OK\r\n{head}\r\n\r\n{body}");
        let url = serve(vec![reply.clone(), reply]).await;
        let (e, got) = broken(&client(), &url).await;
        assert_name(&e, want, body);
        assert_eq!(got, b"part", "{body:?}");
    }
    // Без длины конец тела — закрытие.
    let url = serve(vec!["HTTP/1.1 200 OK\r\n\r\npart".into()]).await;
    assert_eq!(client().fetch(FetchRequest::navigate(url)).await.unwrap().body, b"part");
}

/// Недобор сжатого тела — недобор, а не отказ распаковки.
#[tokio::test]
async fn cut_compressed_body_has_chrome_name() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}/", l.local_addr().unwrap().port());
    tokio::spawn(async move {
        use std::io::Write;
        let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&[b'a'; 5000]).unwrap();
        let z = z.finish().unwrap();
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            read_head(&mut s).await;
            let head = format!("HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n", z.len());
            s.write_all(&[head.as_bytes(), &z[..z.len() - 9]].concat()).await.unwrap();
        }
    });
    assert_name(&broken(&client(), &url).await.0, MISMATCH, "gzip");
}

/// TLS без `close_notify`: тот же недобор.
#[tokio::test]
async fn cut_tls_body_has_chrome_name() {
    let t = tls_with(|c| c.alpn_protocols = vec![b"http/1.1".to_vec()]);
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let acceptor = t.acceptor.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = l.accept().await {
            let Ok(mut s) = acceptor.accept(tcp).await else { continue };
            read_head(&mut s).await;
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\npart").await.unwrap();
            s.flush().await.unwrap();
        }
    });
    let c = Client::builder(profile()).ca_pem(t.ca_pem.into_bytes()).allow_private(true).build().unwrap();
    let (e, got) = broken(&c, &format!("https://localhost:{port}/")).await;
    assert_name(&e, MISMATCH, "TLS");
    assert_eq!(got, b"part");
}

/// Чем сервер заканчивает поток 1 HTTP/2 после `:status: 200` и куска `part`.
#[derive(Clone)]
enum End {
    Frame(u8, u32, Vec<u8>),
    Close,
    Reset,
}

fn h2_frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).unwrap().to_be_bytes();
    [&len[1..], &[kind, flags], &stream.to_be_bytes(), payload].concat()
}

async fn h2_serve(tcp: TcpStream, acceptor: tokio_rustls::TlsAcceptor, headers: Vec<u8>, end: End, go: oneshot::Receiver<()>) {
    let mut io = acceptor.accept(tcp).await.unwrap();
    io.write_all(&h2_frame(4, 0, 0, &[])).await.unwrap();
    io.read_exact(&mut [0u8; 24]).await.unwrap();
    let stream = loop {
        let mut head = [0u8; 9];
        io.read_exact(&mut head).await.unwrap();
        let len = usize::from(head[0]) << 16 | usize::from(head[1]) << 8 | usize::from(head[2]);
        io.read_exact(&mut vec![0u8; len]).await.unwrap();
        if head[3] == 1 {
            break u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7fff_ffff;
        }
    };
    io.write_all(&[h2_frame(4, 1, 0, &[]), h2_frame(1, 4, stream, &headers), h2_frame(0, 0, stream, b"part")].concat()).await.unwrap();
    // Обрыв — после того, как клиент получил `part`.
    let _ = go.await;
    match end {
        End::Frame(kind, on, payload) => io.write_all(&h2_frame(kind, u8::from(kind == 0 && on != 0), if on == 0 { 0 } else { stream }, &payload)).await.unwrap(),
        End::Close => io.shutdown().await.unwrap(),
        End::Reset => {
            io.get_ref().0.set_zero_linger().unwrap();
            return;
        }
    }
    let _ = io.read_to_end(&mut Vec::new()).await;
}

/// Ответ HTTP/2 потоком: строки ответа, куски и исход.
async fn h2(headers: &[u8], end: End) -> (Vec<(u16, bool, Lines)>, Vec<u8>, Option<NetError>) {
    let t = tls();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let (go, wait) = oneshot::channel();
    let (acceptor, headers) = (t.acceptor.clone(), headers.to_vec());
    tokio::spawn(async move {
        let (tcp, _) = l.accept().await.unwrap();
        h2_serve(tcp, acceptor, headers, end, wait).await;
    });
    let c = Client::builder(profile()).ca_pem(t.ca_pem.into_bytes()).allow_private(true).build().unwrap();
    let seen = Arc::new(Seen::default());
    let mut r = c.fetch_stream_observed(FetchRequest::navigate(format!("https://localhost:{port}/")), Some(seen.clone())).await.unwrap();
    let mut got = r.body.next().await.unwrap().unwrap();
    go.send(()).unwrap();
    let end = loop {
        match r.body.next().await {
            Some(Ok(b)) => got.extend(b),
            Some(Err(e)) => break Some(e),
            None => break None,
        }
    };
    let seen = std::mem::take(&mut *seen.0.lock().unwrap());
    (seen, got, end)
}

const PROTOCOL: (&str, i32) = ("net::ERR_HTTP2_PROTOCOL_ERROR", -337);
const REFUSED: (&str, i32) = ("net::ERR_HTTP2_SERVER_REFUSED_STREAM", -351);
const NEED_HTTP1: (&str, i32) = ("net::ERR_HTTP_1_1_REQUIRED", -365);
const CLOSED: (&str, i32) = ("net::ERR_CONNECTION_CLOSED", -100);

/// Обрыв тела HTTP/2: `RST_STREAM`, `GOAWAY`, негодный кадр, закрытие и сброс соединения.
#[tokio::test]
async fn broken_http2_body_has_chrome_name() {
    let rst = |code: u32| End::Frame(3, 1, code.to_be_bytes().to_vec());
    // `last_stream_id` = 0: поток 1 сервер не обработал.
    let go_away = |code: u32| End::Frame(7, 0, [0u32.to_be_bytes(), code.to_be_bytes()].concat());
    for (what, end, want) in [
        ("RST PROTOCOL_ERROR", rst(1), PROTOCOL),
        ("RST INTERNAL_ERROR", rst(2), PROTOCOL),
        ("RST CANCEL", rst(8), PROTOCOL),
        ("RST REFUSED_STREAM", rst(7), REFUSED),
        ("RST HTTP_1_1_REQUIRED", rst(13), NEED_HTTP1),
        ("GOAWAY PROTOCOL_ERROR", go_away(1), PROTOCOL),
        ("GOAWAY HTTP_1_1_REQUIRED", go_away(13), NEED_HTTP1),
        ("DATA на потоке 0", End::Frame(0, 0, b"x".to_vec()), PROTOCOL),
        ("закрытие", End::Close, CLOSED),
        ("сброс", End::Reset, RESET),
    ] {
        let (_, got, e) = h2(&[0x88], end).await;
        assert_name(&e.unwrap_or_else(|| panic!("{what}: тело принято")), want, what);
        assert_eq!(got, b"part", "{what}");
    }
    // `RST_STREAM(NO_ERROR)` — конец тела.
    let (_, got, e) = h2(&[0x88], rst(0)).await;
    assert_eq!((got.as_slice(), e), (&b"part"[..], None));
}

/// HTTP/2: имена строчные, повторы имени подряд на месте первого — как хранит их Chrome.
#[tokio::test]
async fn http2_lines_are_grouped() {
    let literal = |n: &str, v: &str| [&[0, n.len() as u8], n.as_bytes(), &[v.len() as u8], v.as_bytes()].concat();
    let headers = [vec![0x88], literal("x-b", "1"), literal("x-a", "1"), literal("x-b", "2")].concat();
    let (seen, _, e) = h2(&headers, End::Frame(0, 1, b"!".to_vec())).await;
    assert_eq!(e, None);
    assert_eq!(seen, [(200, false, lines(&[("x-b", "1"), ("x-b", "2"), ("x-a", "1")]))]);
}

/// Сброс TCP посреди тела HTTP/1.1.
#[tokio::test]
async fn reset_http1_body_has_chrome_name() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}/", l.local_addr().unwrap().port());
    let (go, wait) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        read_head(&mut s).await;
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\npart").await.unwrap();
        let _ = wait.await;
        s.set_zero_linger().unwrap();
    });
    let mut r = client().fetch_stream(FetchRequest::navigate(url)).await.unwrap();
    assert_eq!(r.body.next().await.unwrap().unwrap(), b"part");
    go.send(()).unwrap();
    assert_name(&r.body.next().await.unwrap().unwrap_err(), RESET, "сброс");
}
