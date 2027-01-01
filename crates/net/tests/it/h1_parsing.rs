//! Разбор ответа HTTP/1.x как в Chrome 157 (`net/http/http_stream_parser.cc`,
//! `http_response_headers.cc`, `http_util.cc`; в `wreq-proto` — модуль
//! `untra_chrome`, ADR 017): `TryToCreate` отвергает только NUL,
//! `AssembleRawHeaders` режет строки по одиночным CR и LF, `HeadersIterator`
//! пропускает строки без двоеточия и с именем не-токеном, `ParseStatusLine`
//! снисходителен к версии и коду, до `http` допускается до 4 байт мусора.
//!
//! Расхождения с ожиданиями WPT (`fetch/h1-parsing`), где сделано по исходникам
//! Chrome: `0200 BOO`, `-200 TEST`, `C8`, `0xA` и одиночный CR — не сетевая
//! ошибка. Отличие от Chrome: код вне 100–999 — сетевая ошибка (`http::StatusCode`).

use crate::common;

use common::*;
use tokio::{io::AsyncWriteExt, net::TcpListener};
use untra_net::{Client, FetchRequest};

/// Сервер отдаёт `bytes` как есть и закрывает соединение.
async fn serve(bytes: Vec<u8>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            let b = bytes.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = tokio::io::AsyncReadExt::read(&mut tcp, &mut buf).await;
                let _ = tcp.write_all(&b).await;
                let _ = tcp.shutdown().await;
            });
        }
    });
    port
}

async fn fetch(bytes: Vec<u8>) -> Result<untra_net::FetchResponse, untra_net::NetError> {
    let port = serve(bytes).await;
    let client = Client::builder(profile()).allow_private(true).build().unwrap();
    client.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await
}

const HEAD: &str = "HTTP/1.1 200 OK\r\n";
const TAIL: &str = "\r\nContent-Length: 5\r\n\r\nTest.";

fn with_header(h: &[u8]) -> Vec<u8> {
    let mut m = HEAD.as_bytes().to_vec();
    m.extend_from_slice(h);
    m.extend_from_slice(TAIL.as_bytes());
    m
}

fn header<'a>(r: &'a untra_net::FetchResponse, name: &str) -> Option<&'a str> {
    r.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

/// Строка без двоеточия, имя не токен, пустое имя — пропускаются, ответ принят.
#[tokio::test]
async fn malformed_header_lines_are_skipped() {
    for h in [&b"no colon line"[..], b"X Y: v", b"X (: v", b"X\x01Y: v", b": empty", b"\xffX: v", b" lead: v"] {
        let r = fetch(with_header(h)).await.unwrap_or_else(|e| panic!("{:?}: {e}", String::from_utf8_lossy(h)));
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"Test.");
        assert_eq!(r.headers.len(), 1, "{:?}: {:?}", String::from_utf8_lossy(h), r.headers);
    }
}

/// Пробел перед двоеточием обрезается (`HeadersIterator`: `TrimLWS` имени).
#[tokio::test]
async fn space_before_colon_is_trimmed() {
    let r = fetch(with_header(b"X-A : v")).await.unwrap();
    assert_eq!(header(&r, "x-a"), Some("v"));
}

/// Управляющие байты в значении не делают ответ сетевой ошибкой, значение
/// остаётся как есть (Latin-1), на своём месте среди строк.
#[tokio::test]
async fn control_bytes_in_value_are_kept() {
    for v in [&b"a\x01b"[..], b"a\x7fb", b"a\x0bb", b"\x1f", b"\x80\xff", b"\"x"] {
        let mut h = b"X-A: ".to_vec();
        h.extend_from_slice(v);
        let r = fetch(with_header(&h)).await.unwrap_or_else(|e| panic!("{v:?}: {e}"));
        assert_eq!((r.status, r.body.as_slice()), (200, &b"Test."[..]));
        let want: String = v.iter().map(|b| char::from(*b)).collect();
        assert_eq!(header(&r, "x-a"), Some(want.as_str()), "{v:?}");
    }
    let r = fetch(with_header(b"X-A: 1\r\nX-B: \x01\r\nX-A: 2")).await.unwrap();
    let names: Vec<(&str, &str)> = r.headers.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
    assert_eq!(names, [("x-a", "1"), ("x-a", "2"), ("x-b", "\u{1}"), ("content-length", "5")]);
}

/// Продолжение строки (SP/HTAB в начале) склеивается одним пробелом (`AssembleRawHeaders`).
#[tokio::test]
async fn obs_fold_is_joined() {
    for h in [&b"X-A: 1\r\n b"[..], b"X-A: 1\r\n\tb", b"X-A: 1\n b"] {
        let r = fetch(with_header(h)).await.unwrap();
        assert_eq!(header(&r, "x-a"), Some("1 b"), "{:?}", String::from_utf8_lossy(h));
    }
}

/// NUL в любом месте головы — сетевая ошибка (`TryToCreate`), в теле — нет.
#[tokio::test]
async fn nul_in_head_is_network_error() {
    for h in [&b"X-A: a\0b"[..], b"X-A\0: v", b"\0X-A: v", b"X-A:\0", b"no colon \0"] {
        assert!(fetch(with_header(h)).await.is_err(), "{:?}", String::from_utf8_lossy(h));
    }
    for m in ["HTTP/1.1 200 \0OK", "HTTP/1.1 200\0 OK", "HTTP/1.1\0 200 OK", "HTTP\0/1.1 200 OK"] {
        let mut b = m.as_bytes().to_vec();
        b.extend_from_slice(b"\r\nContent-Length: 5\r\n\r\nTest.");
        assert!(fetch(b).await.is_err(), "{m:?}");
    }
    let b = b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nTe\0st.".to_vec();
    let r = fetch(b).await.unwrap();
    assert_eq!(r.body, b"Te\0st.");
}

/// Сырой ответ `head` + пустая строка + `body`, конец тела — закрытие.
fn raw(head: &str, body: &str) -> Vec<u8> {
    format!("{head}\r\n\r\n{body}").into_bytes()
}

/// `ParseStatusLine`/`ParseStatus`: версия приводится к 1.0/1.1, код — ведущие
/// цифры (нет — 200 без текста), пробелы вокруг текста срезаются, табуляции — нет.
#[tokio::test]
async fn lenient_status_line() {
    let cases: &[(&str, u16, &str, &str)] = &[
        ("HTTP/1.1 200 OK", 200, "OK", "HTTP/1.1"),
        ("HTTP/1.2 201 Yes", 201, "Yes", "HTTP/1.1"),
        ("http/1.1 202 low", 202, "low", "HTTP/1.1"),
        ("HTTP/1.0 200 OK", 200, "OK", "HTTP/1.0"),
        ("HTTP/2.0 200 OK", 200, "OK", "HTTP/1.1"),
        ("HTTP/9.9 200 OK", 200, "OK", "HTTP/1.1"),
        ("HTTP/1 200 OK", 200, "OK", "HTTP/1.0"),
        ("HTTP/x.y 200 OK", 200, "OK", "HTTP/1.0"),
        ("HTTPS/1.1 200 OK", 200, "OK", "HTTP/1.0"),
        ("HTTP/1.1 200", 200, "", "HTTP/1.1"),
        ("HTTP/1.1", 200, "OK", "HTTP/1.1"),
        ("HTTP/1.1 OK", 200, "", "HTTP/1.1"),
        ("HTTP/1.1 C8", 200, "", "HTTP/1.1"),
        ("HTTP/1.1 -200 TEST", 200, "", "HTTP/1.1"),
        ("HTTP/1.1 0200 BOO", 200, "BOO", "HTTP/1.1"),
        ("HTTP/1.1 999 DOES IT MATTER", 999, "DOES IT MATTER", "HTTP/1.1"),
        ("HTTP/1.1   404   Not  Found  ", 404, "Not  Found", "HTTP/1.1"),
        ("HTTP/1.1 200OK", 200, "OK", "HTTP/1.1"),
        ("HTTP/1.1 200 \tTab\t", 200, "\tTab\t", "HTTP/1.1"),
        ("HTTP/1.1 200 \x01x", 200, "\u{1}x", "HTTP/1.1"),
    ];
    for (line, status, text, version) in cases {
        let r = fetch(raw(&format!("{line}\r\nX-A: v"), "Body")).await.unwrap_or_else(|e| panic!("{line:?}: {e}"));
        assert_eq!((r.status, r.status_text.as_str(), r.version.as_str()), (*status, *text, *version), "{line:?}");
        assert_eq!((header(&r, "x-a"), r.body.as_slice()), (Some("v"), &b"Body"[..]), "{line:?}");
    }
}

/// Код вне 100–999 Chrome хранит, а `http::StatusCode` — нет: сетевая ошибка.
#[tokio::test]
async fn status_outside_http_crate_range_is_error() {
    for line in ["HTTP/1.1 0 OK", "HTTP/1.1 99 NOT OK", "HTTP/1.1 1000 BOO", "HTTP/1.1 65736 X", "HTTP/1.1 0xA"] {
        assert!(fetch(raw(line, "")).await.is_err(), "{line:?}");
    }
}

/// `LocateStartOfStatusLine`: до 4 байт перед `http`; дальше — HTTP/0.9, а он не
/// принят (порт не по умолчанию).
#[tokio::test]
async fn junk_before_status_line() {
    for junk in ["\r\n", "\n\n\n\n", "abcd", " "] {
        let r = fetch(raw(&format!("{junk}HTTP/1.1 203 J"), "B")).await.unwrap_or_else(|e| panic!("{junk:?}: {e}"));
        assert_eq!((r.status, r.status_text.as_str(), r.body.as_slice()), (203, "J", &b"B"[..]), "{junk:?}");
    }
    for junk in ["abcde", "\r\n\r\n\r\n"] {
        assert!(fetch(raw(&format!("{junk}HTTP/1.1 200 OK"), "B")).await.is_err(), "{junk:?}");
    }
}

/// Одиночные CR и LF — разделители строк (`AssembleRawHeaders`), конец головы —
/// два LF подряд, между ними допустим CR (`LocateEndOfHeaders`).
#[tokio::test]
async fn lone_cr_and_lf() {
    let r = fetch(b"HTTP/1.1 200 OK\nA: 1\rB: 2\n\nBODY".to_vec()).await.unwrap();
    assert_eq!((header(&r, "a"), header(&r, "b"), r.body.as_slice()), (Some("1"), Some("2"), &b"BODY"[..]));
    // Строка статуса до первого CR: «200 OK» — строка без двоеточия.
    let r = fetch(b"HTTP/1.1\r200 Hi\n\nBODY".to_vec()).await.unwrap();
    assert_eq!((r.status, r.status_text.as_str(), r.headers.len(), r.body.as_slice()), (200, "OK", 0, &b"BODY"[..]));
    // `A` и `: 1` — порознь, обе пропускаются; ` 2` продолжает `B:`.
    let r = fetch(b"HTTP/1.1 200 OK\nA\r: 1\nB:\r 2\n\r\nBODY".to_vec()).await.unwrap();
    assert_eq!((header(&r, "a"), header(&r, "b"), r.body.as_slice()), (None, Some("2"), &b"BODY"[..]));
    // `\r\r\n` — не конец головы, `\n\r\n` — конец.
    let r = fetch(b"HTTP/1.1 200 OK\nA: 1\r\r\nB: 2\n\r\nBODY".to_vec()).await.unwrap();
    assert_eq!((header(&r, "a"), header(&r, "b"), r.body.as_slice()), (Some("1"), Some("2"), &b"BODY"[..]));
}

/// `GetContentLength`: неверная длина — тело до закрытия (`CalculateResponseBodySize`).
#[tokio::test]
async fn invalid_content_length_reads_to_close() {
    for v in ["aaaah", "42s", "-1", "", "+5", "5 5", "0x5"] {
        let r = fetch(raw(&format!("HTTP/1.1 200 OK\r\nContent-Length: {v}"), "Test.")).await.unwrap_or_else(|e| panic!("{v:?}: {e}"));
        assert_eq!(r.body, b"Test.", "{v:?}");
    }
    // Первое значение списка; одинаковые копии допустимы.
    let r = fetch(raw("HTTP/1.1 200 OK\r\nContent-Length: 3, 3", "Test.")).await.unwrap();
    assert_eq!(r.body, b"Tes");
    let r = fetch(raw("HTTP/1.1 200 OK\r\nContent-Length: -0", "Test.")).await.unwrap();
    assert_eq!(r.body, b"");
}

/// `IsChunkEncoded`: у HTTP/1.0 `chunked` не действует, у 1.1 — любое значение
/// списка; 205 — без тела.
#[tokio::test]
async fn body_framing() {
    let chunked = "5\r\nTest.\r\n0\r\n\r\n";
    let r = fetch(raw("HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked", chunked)).await.unwrap();
    assert_eq!(r.body, chunked.as_bytes());
    let r = fetch(raw("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked, x\r\nContent-Length: 2", chunked)).await.unwrap();
    assert_eq!(r.body, b"Test.");
    let r = fetch(raw("HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip2\r\nContent-Length: 2", chunked)).await.unwrap();
    assert_eq!(r.body, b"5\r");
    let r = fetch(raw("HTTP/1.1 205 Reset\r\nContent-Length: 5", "Test.")).await.unwrap();
    assert_eq!((r.status, r.body.as_slice()), (205, &b""[..]));
}

/// Много строк заголовков (150) — не отказ: предела в 100 строк у Chrome нет.
#[tokio::test]
async fn many_headers_are_accepted() {
    let mut h = Vec::new();
    for i in 0..150 {
        h.extend_from_slice(format!("X-{i}: v\r\n").as_bytes());
    }
    h.truncate(h.len() - 2);
    let r = fetch(with_header(&h)).await.unwrap();
    assert_eq!((r.status, r.headers.len()), (200, 151));
}

/// Имена отказов, как в `Page.navigate.errorText` Chrome 157.
#[tokio::test]
async fn failures_have_chrome_names() {
    let redirect = |to: &str| format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\n\r\n").into_bytes();
    let cases = [
        (Vec::new(), ("net::ERR_EMPTY_RESPONSE", -324)),
        (with_header(b"Content-Length: 4"), ("net::ERR_RESPONSE_HEADERS_MULTIPLE_CONTENT_LENGTH", -346)),
        (redirect("/"), ("net::ERR_TOO_MANY_REDIRECTS", -310)),
        (redirect("http://[::1"), ("net::ERR_INVALID_REDIRECT", -303)),
        (redirect("http://a:99999/"), ("net::ERR_INVALID_REDIRECT", -303)),
    ];
    for (reply, want) in cases {
        let shown = String::from_utf8_lossy(&reply).into_owned();
        let e = fetch(reply).await.unwrap_err();
        assert_eq!(e.chrome_error(), Some(want), "{shown:?}: {e:?}");
    }
}

/// Закрытие без ответа по https: то же имя, что по http.
#[tokio::test]
async fn empty_reply_over_https_has_chrome_name() {
    let t = tls_with(|c| c.alpn_protocols = vec![b"http/1.1".to_vec()]);
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let acceptor = t.acceptor.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = l.accept().await {
            let Ok(mut tls) = acceptor.accept(tcp).await else { continue };
            let mut buf = [0u8; 4096];
            let _ = tokio::io::AsyncReadExt::read(&mut tls, &mut buf).await;
            let _ = tls.shutdown().await;
        }
    });
    let client = Client::builder(profile()).ca_pem(t.ca_pem.into_bytes()).allow_private(true).build().unwrap();
    let e = client.fetch(FetchRequest::navigate(format!("https://localhost:{port}/"))).await.unwrap_err();
    assert_eq!(e.chrome_error(), Some(("net::ERR_EMPTY_RESPONSE", -324)), "{e:?}");
}

/// Сервер закрыл сокет с непрочитанным запросом: клиент видит RST.
#[tokio::test]
async fn reset_has_chrome_name() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = l.accept().await {
            tcp.readable().await.unwrap();
            drop(tcp);
        }
    });
    let client = Client::builder(profile()).allow_private(true).build().unwrap();
    let e = client.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await.unwrap_err();
    assert_eq!(e.chrome_error(), Some(("net::ERR_CONNECTION_RESET", -101)), "{e:?}");
}

/// Предел головы — 256 КиБ (`kMaxHeaderBufSize`): 200 000 байт проходят, 300 000 — нет, одним куском или частями.
#[tokio::test]
async fn head_size_limit() {
    let head = |n: usize| with_header(&[b"X-A: ".as_slice(), &vec![b'a'; n]].concat());
    assert_eq!(fetch(head(200_000)).await.unwrap().status, 200);
    fetch(head(300_000)).await.unwrap_err();
}
