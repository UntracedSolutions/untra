//! `untra run` по сети: сроки и предел тела (свои серверы на 127.0.0.1) — сервер,
//! который молчит, сервер, который капает по байту, бесконечная gzip-бомба;
//! цикл событий и `--idle-ms` не ждут недоставленный подресурс.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Что сервер делает с запросом пути.
type Handler = fn(&str, &mut TcpStream);

/// HTTP/1.1 на 127.0.0.1: заголовок запроса читается, ответ — `handler`.
fn server(handler: Handler) -> u16 {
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
                let path = head.split(' ').nth(1).unwrap_or("").to_string();
                handler(&path, &mut s);
            });
        }
    });
    port
}

fn reply(s: &mut TcpStream, ctype: &str, body: &str) {
    let r = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = s.write_all(r.as_bytes());
}

/// Принять и молчать, пока клиент не закроет соединение.
fn silent(s: &mut TcpStream) {
    let mut b = [0u8; 64];
    while matches!(s.read(&mut b), Ok(n) if n > 0) {}
}

/// Заголовок сразу, тело — по байту раз в 50 мс, без конца.
fn drip(s: &mut TcpStream) {
    if s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 1000000\r\n\r\n").is_err() {
        return;
    }
    while s.write_all(b" ").is_ok() {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Бесконечный gzip-поток нулей (`Transfer-Encoding: chunked`): 1 МиБ нулей
/// сжимается примерно в килобайт.
fn bomb(s: &mut TcpStream, ctype: &str) {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n\r\n"
    );
    if s.write_all(head.as_bytes()).is_err() {
        return;
    }
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    let zeros = vec![0u8; 1 << 20];
    loop {
        enc.write_all(&zeros).unwrap();
        enc.flush().unwrap();
        let data = std::mem::take(enc.get_mut());
        let mut chunk = format!("{:x}\r\n", data.len()).into_bytes();
        chunk.extend(data);
        chunk.extend(b"\r\n");
        if s.write_all(&chunk).is_err() {
            return;
        }
    }
}

fn untra(args: &[&str]) -> (Output, Duration) {
    let started = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .args(["run"])
        .args(args)
        .output()
        .unwrap();
    (out, started.elapsed())
}

fn run_url(port: u16, path: &str, extra: &[&str]) -> (Output, Duration) {
    let url = format!("http://127.0.0.1:{port}{path}");
    let mut args = vec![url.as_str(), "--profile", PROFILE, "--allow-private",];
    args.extend_from_slice(extra);
    untra(&args)
}

#[test]
fn silent_server_hits_timeout() {
    let port = server(|_, s| silent(s));
    let (out, took) = run_url(port, "/", &["--timeout-ms", "500"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("500 ms") || stderr.contains("timed out"), "{stderr}");
    assert!(took < Duration::from_secs(15), "{took:?}");
}

#[test]
fn dripping_server_hits_timeout() {
    let port = server(|_, s| drip(s));
    let (out, took) = run_url(port, "/", &["--timeout-ms", "700"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("700 ms") || stderr.contains("timed out"), "{stderr}");
    assert!(took < Duration::from_secs(15), "{took:?}");
}

#[test]
fn gzip_bomb_document_is_refused() {
    let port = server(|_, s| bomb(s, "text/html"));
    let (out, took) = run_url(port, "/", &["--max-body-bytes", "1000000"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("response body is larger than 1000000 bytes"), "{stderr}");
    assert!(took < Duration::from_secs(30), "{took:?}");
}

/// Бомба в подресурсе — ошибка сети скрипта (`error` элемента), страница живёт.
#[test]
fn gzip_bomb_script_is_network_error() {
    let port = server(|path, s| match path {
        "/" => reply(
            s,
            "text/html",
            "<script>globalThis.log = []; \
             document.addEventListener('error', e => log.push('error'), true); \
             document.addEventListener('load', e => log.push('load'), true);</script>\
             <script src=/bomb.js></script>",
        ),
        _ => bomb(s, "text/javascript"),
    });
    let (out, _) = run_url(port, "/", &["--max-body-bytes", "1000000", "--eval", "log.join() + ' ' + document.readyState"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("bomb.js: response body is larger than 1000000 bytes"), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "error complete");
}

/// Подресурс, на который сервер не отвечает: цикл событий ждёт его не дольше
/// `--idle-ms`, процесс завершается, не дожидаясь срока загрузки.
#[test]
fn idle_limit_does_not_wait_for_undelivered_script() {
    let port = server(|path, s| match path {
        "/" => reply(
            s,
            "text/html",
            "<title>t</title><script async src=/a.js></script><script src=/b.js></script>",
        ),
        _ => silent(s),
    });
    let (out, took) = run_url(
        port,
        "/",
        &["--timeout-ms", "120000", "--idle-ms", "300", "--eval", "document.title + ' ' + document.readyState"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("event loop did not go idle in 300 ms"), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "t loading");
    assert!(took < Duration::from_secs(20), "{took:?}");
}

#[test]
fn limit_flags_usage() {
    for bad in [["--timeout-ms", "0"], ["--connect-timeout-ms", "x"], ["--max-body-bytes", "-1"]] {
        let (out, _) = untra(&["http://127.0.0.1:1/", "--profile", PROFILE, bad[0], bad[1]]);
        assert_eq!(out.status.code(), Some(2), "{bad:?}");
    }
    // Флаги сети для файла без --allow-net.
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("p.html");
    std::fs::write(&f, "<p>").unwrap();
    let (out, _) = untra(&[f.to_str().unwrap(), "--timeout-ms", "1000"]);
    assert_eq!(out.status.code(), Some(2));
}
