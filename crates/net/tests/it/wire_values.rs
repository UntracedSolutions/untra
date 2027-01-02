//! Значения заголовков запроса как байты и разбор Content-Length ответа
//! (WPT `fetch/api/headers/header-values*`, `fetch/content-length`).

use crate::common;

use common::*;
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};
use untra_net::{Client, Credentials, Destination, FetchRequest, NetError, RedirectMode, ReferrerPolicy, RequestMode, RequestSource, Subresource};

fn client() -> Client {
    Client::builder(profile()).allow_private(true).build().unwrap()
}

fn fetch_with(headers: Vec<(String, String)>, port: u16) -> FetchRequest {
    FetchRequest::subresource(
        format!("http://127.0.0.1:{port}/"),
        Subresource {
            destination: Destination::Empty,
            mode: RequestMode::SameOrigin,
            credentials: Credentials::SameOrigin,
            initiator: format!("http://127.0.0.1:{port}"),
            referrer: None,
            referrer_policy: ReferrerPolicy::NoReferrer,
            async_or_defer: false,
            synchronous: false,
            headers,
            redirect: RedirectMode::Follow,
            source: RequestSource::Fetch,
            use_cors_preflight: false,
        },
    )
}

/// Сервер отвечает один раз за соединение заранее заданными байтами.
async fn canned(head: impl AsRef<[u8]> + Clone + Send + 'static, body: &'static [u8]) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            let head = head.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let mut seen = Vec::new();
                while !seen.ends_with(b"\r\n\r\n") {
                    match tcp.read(&mut buf[..1]).await {
                        Ok(1) => seen.push(buf[0]),
                        _ => return,
                    }
                }
                let _ = tcp.write_all(head.as_ref()).await;
                let _ = tcp.write_all(body).await;
                let _ = tcp.shutdown().await;
            });
        }
    });
    port
}

#[tokio::test]
async fn request_value_is_byte_string() {
    // ByteString: символы U+00C3 U+00A9 уходят двумя байтами c3 a9, не UTF-8 от них.
    let addr = raw_server().await;
    let r = client()
        .fetch(fetch_with(vec![("x-test".into(), "caf\u{c3}\u{a9}".into()), ("x-lat".into(), "\u{e9}".into())], addr.port()))
        .await
        .unwrap();
    // Сервер отдаёт заголовок как `from_utf8_lossy`: c3 a9 — «é», одинокий e9 — U+FFFD.
    let t = String::from_utf8_lossy(&r.body).into_owned();
    assert!(t.contains("x-test: caf\u{e9}\r\n"), "{t:?}");
    assert!(t.contains("x-lat: \u{fffd}\r\n"), "{t:?}");
}

#[tokio::test]
async fn request_value_above_latin1_is_rejected() {
    let addr = raw_server().await;
    let e = client().fetch(fetch_with(vec![("x-a".into(), "\u{100}".into())], addr.port())).await.unwrap_err();
    assert!(matches!(e, NetError::Profile(_)), "{e:?}");
}

async fn cl(head: &'static str) -> Result<usize, NetError> {
    let body: &'static [u8] = b"Fact: this is really forty-two bytes long.";
    let port = canned(head, body).await;
    let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await?;
    Ok(r.body.len())
}

const H: &str = "HTTP/1.1 200 OK\r\nConnection: close\r\n";

#[tokio::test]
async fn content_length_table() {
    // (строки заголовка, ожидание) — fetch/content-length/resources/content-lengths.json.
    let cases: &[(&'static str, Option<usize>)] = &[
        ("Content-Length: 42\r\n\r\n", Some(42)),
        ("Content-Length: 42,42\r\n\r\n", Some(42)),
        ("Content-Length: 42\r\nContent-Length: 42\r\n\r\n", Some(42)),
        ("Content-Length: 30\r\n\r\n", Some(30)),
        // Значения режутся по запятым, как `HttpResponseHeaders::AddHeader`.
        ("Content-Length: 30,30,  30  \r\nContent-Length: 30  \r\n\r\n", Some(30)),
        ("Content-Length: 030, 30\r\n\r\n", None),
        ("Content-Length: 30,30\r\nContent-Length: 30,30\r\n\r\n", Some(30)),
        ("Content-Length: 30,42\r\nContent-Length: 30\r\n\r\n", None),
        ("Content-Length: 42,30\r\n\r\n", None),
        ("Content-Length: 42\r\nContent-Length: 30\r\n\r\n", None),
        ("Content-Length: 30,\r\n\r\n", None),
        ("Content-Length: ,30\r\n\r\n", None),
        ("Content-Length: aaaah\r\nContent-Length: nah\r\n\r\n", None),
        ("Content-Length: aaaah,nah\r\n\r\n", None),
        ("Content-Length: 030\r\n\r\n", Some(30)),
        ("Content-Length: 030\r\nContent-Length: 30\r\n\r\n", None),
        ("Content-Length: 30\r\nContent-Length: ,\r\nContent-Length: 30\r\n\r\n", None),
    ];
    let mut bad = Vec::new();
    for (lines, want) in cases {
        let head: &'static str = Box::leak(format!("{H}{lines}").into_boxed_str());
        let got = cl(head).await.ok();
        if got != *want {
            bad.push(format!("{lines:?}: ждали {want:?}, получили {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[tokio::test]
async fn content_length_longer_than_body_fails() {
    // Заголовок 50, тело 42 байта и закрытие: ERR_CONTENT_LENGTH_MISMATCH.
    assert!(cl("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 50\r\n\r\n").await.is_err());
}

#[tokio::test]
async fn duplicate_content_length_keeps_reason_and_values() {
    let port = canned(
        "HTTP/1.1 200 BLAH\r\nTest: x\r\nTest: x\r\nContent-Type: text/plain\r\nContent-Type: text/plain\r\nContent-Length: 6\r\nContent-Length: 6\r\n\r\n",
        b"Test.\n",
    )
    .await;
    let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await.unwrap();
    assert_eq!(r.status_text, "BLAH");
    let all = |n: &str| r.headers.iter().filter(|(h, _)| h == n).map(|(_, v)| v.as_str()).collect::<Vec<_>>().join(", ");
    assert_eq!(all("content-length"), "6, 6");
    assert_eq!(all("test"), "x, x");
    assert_eq!(r.body, b"Test.\n");
}

#[tokio::test]
async fn response_header_bytes_are_latin1() {
    let port = canned(b"HTTP/1.1 200 OK\r\nConnection: close\r\nX-A: caf\xc3\xa9\xe9\r\nContent-Length: 0\r\n\r\n", b"").await;
    let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await.unwrap();
    let v = r.headers.iter().find(|(n, _)| n == "x-a").unwrap();
    assert_eq!(v.1, "caf\u{c3}\u{a9}\u{e9}");
}

#[tokio::test]
async fn http10_chunked_does_not_excuse_distinct_content_length() {
    // IsChunkEncoded: у HTTP/1.0 `chunked` игнорируется, проверка Content-Length действует.
    assert!(cl("HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n").await.is_err());
}

/// Chrome (`HttpUtil::IsValidHeaderValue`) отвергает только NUL, CR и LF;
/// прочие управляющие байты уходят в сеть как есть.
#[tokio::test]
async fn request_value_control_bytes_reach_the_wire() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let got = tokio::spawn(async move {
        let (mut tcp, _) = l.accept().await.unwrap();
        let mut seen = Vec::new();
        let mut b = [0u8; 1];
        while !seen.ends_with(b"\r\n\r\n") {
            if tcp.read(&mut b).await.unwrap_or(0) == 0 {
                break;
            }
            seen.push(b[0]);
        }
        let _ = tcp.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
        seen
    });
    let h = vec![("x-a".into(), "a\u{1}b".into()), ("x-b".into(), "\u{1f}".into()), ("x-c".into(), "p\u{7f}q\tr".into())];
    client().fetch(fetch_with(h, port)).await.unwrap();
    let seen = got.await.unwrap();
    let has = |n: &[u8]| seen.windows(n.len()).any(|w| w == n);
    assert!(has(b"x-a: a\x01b\r\n"), "{seen:?}");
    assert!(has(b"x-b: \x1f\r\n"), "{seen:?}");
    assert!(has(b"x-c: p\x7fq\tr\r\n"), "{seen:?}");
}

#[tokio::test]
async fn request_value_nul_cr_lf_rejected() {
    let addr = raw_server().await;
    for v in ["a\0b", "a\rb", "a\nb"] {
        let e = client().fetch(fetch_with(vec![("x-a".into(), v.into())], addr.port())).await.unwrap_err();
        assert!(matches!(e, NetError::Profile(_)), "{v:?}: {e:?}");
    }
}

/// Текст подстановки в значении автора — просто текст: сырые байты чужого значения не подставляются.
#[tokio::test]
async fn forged_stub_text_is_plain_value() {
    let addr = raw_server().await;
    let forged = "\u{80}untra-raw-value:0".to_string();
    let h = vec![("x-a".into(), "a\u{1}b".into()), ("x-b".into(), forged)];
    let r = client().fetch(fetch_with(h, addr.port())).await.unwrap();
    let b = r.body.clone();
    let has = |n: &[u8]| b.windows(n.len()).any(|w| w == n);
    assert!(has(b"x-a: a\x01b\r\n"), "{b:?}");
    assert!(has("x-b: \u{fffd}untra-raw-value:0\r\n".as_bytes()), "{b:?}");
    assert!(!has(b"x-b: a\x01b"), "{b:?}");
}
