//! Размеры сжатого ответа без `Content-Length` в записях `navigation` и `resource`: сырые байты
//! тела известны только в его конце. Страницы на потоках сервера и в процессе движка (брокер).

use std::io::{Read, Write};
use std::net::TcpListener;

use serde_json::json;

use super::mcp_pages::{Mcp, PROFILE};

/// gzip 1000 букв `a`.
const GZIP: [u8; 29] =
    [31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 75, 76, 28, 5, 163, 96, 20, 12, 119, 0, 0, 3, 218, 56, 154, 232, 3, 0, 0];
/// Сжатых байт до обрыва `/cut`.
const CUT: usize = 18;

/// `/page`, `/data` — [`GZIP`] двумя chunked-кусками; `/cut` — первый кусок и разрыв; остальное — 404.
fn server() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&data).to_string();
                let path = head.split(' ').nth(1).unwrap_or("");
                let ty = match path {
                    "/page" => "text/html",
                    "/data" | "/cut" => "text/plain",
                    _ => {
                        let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    }
                };
                let mut r = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ty}\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                )
                .into_bytes();
                let mut chunk = |part: &[u8]| {
                    r.extend(format!("{:x}\r\n", part.len()).bytes());
                    r.extend(part);
                    r.extend(b"\r\n");
                };
                chunk(&GZIP[..CUT]);
                if path != "/cut" {
                    chunk(&GZIP[CUT..]);
                    chunk(&[]);
                }
                let _ = s.write_all(&r);
            });
        }
    });
    port
}

fn compressed_sizes(engine: &str) {
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    let (err, text, _) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{}/page", server())}));
    assert!(!err, "{text}");
    let mut sizes = |expression: &str| {
        let (err, text, _) = m.call("evaluate", json!({ "expression": expression, "await_promise": true }));
        assert!(!err, "{text}");
        text
    };
    let dump = "e => [e.contentEncoding, e.encodedBodySize, e.decodedBodySize, e.transferSize].join()";
    assert_eq!(sizes(&format!("performance.getEntriesByType('navigation').map({dump})[0]")), "\"gzip,29,1000,329\"");
    let entry = |path: &str, rest: &str| {
        format!(
            "fetch('{path}').then(r => r.text()).then(t => t.length, e => e.name)
             .then(r => r + ' ' + performance.getEntriesByType('resource').filter(e => e.name.endsWith('{path}')).map({rest}).join('|'))"
        )
    };
    assert_eq!(sizes(&entry("/data", dump)), "\"1000 gzip,29,1000,329\"");
    // Оборванное тело: сырые байты, пришедшие до обрыва.
    assert_eq!(
        sizes(&entry("/cut", "e => [e.encodedBodySize, e.decodedBodySize < 1000, e.transferSize].join()")),
        format!("\"TypeError {CUT},true,{}\"", CUT + 300)
    );
}

#[test]
fn thread() {
    compressed_sizes("thread");
}

#[cfg(unix)]
#[test]
fn process() {
    compressed_sizes("process");
}
