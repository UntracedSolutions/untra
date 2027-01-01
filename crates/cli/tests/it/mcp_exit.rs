//! Закрытие stdin завершает `untra mcp`, даже если вызов страницы ещё идёт: процесс не ждёт его срока.

use std::io::{BufRead, Read, Write};
use std::net::TcpListener;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::mcp_pages::PROFILE;

/// Незаконченным ответам даётся 5 с (`rmcp`), сети — 30 с: выход должен уложиться между ними.
const LIMIT: Duration = Duration::from_secs(15);

fn spawn(engine: &str) -> Child {
    spawn_with(engine, Stdio::null())
}

fn spawn_with(engine: &str, stdout: Stdio) -> Child {
    Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .args(["mcp", "--profile", PROFILE, "--engine", engine, "--allow-private"])
        .env_remove("UNTRA_PROFILE")
        .env_remove("UNTRA_FONTS_DIR")
        .stdin(Stdio::piped())
        .stdout(stdout)
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn navigate(stdin: &mut impl Write, port: u16) {
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;
    let ready = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    let go = format!(r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"navigate","arguments":{{"url":"http://127.0.0.1:{port}/"}}}}}}"#);
    writeln!(stdin, "{init}\n{ready}\n{go}").unwrap();
}

/// Ждёт выхода не дольше `LIMIT`; `None` — не вышел и убит.
fn wait_exit(child: &mut Child) -> Option<ExitStatus> {
    let start = Instant::now();
    let status = loop {
        match child.try_wait().unwrap() {
            Some(s) => break Some(s),
            None if start.elapsed() > LIMIT => break None,
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    status
}

fn exits_while_navigate_hangs(engine: &str) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    // Запрос принят, ответа нет: соединения живут до конца теста.
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let mut b = [0u8; 1024];
            if s.read(&mut b).is_ok_and(|n| n > 0) {
                let _ = tx.send(());
            }
            held.push(s);
        }
    });
    let mut child = spawn(engine);
    let mut stdin = child.stdin.take().unwrap();
    navigate(&mut stdin, port);
    let asked = rx.recv_timeout(Duration::from_secs(60));
    drop(stdin);
    let start = Instant::now();
    let status = wait_exit(&mut child);
    assert!(asked.is_ok(), "страница не запрошена");
    assert!(status.is_some_and(|s| s.success()), "через {:?} после закрытия stdin: {status:?}", start.elapsed());
}

#[test]
fn thread_exits_while_navigate_hangs() {
    exits_while_navigate_hangs("thread");
}

#[test]
fn process_exits_while_navigate_hangs() {
    exits_while_navigate_hangs("process");
}

/// Страница `body` открыта движком-процессом, затем stdin закрыт; `/held*` без ответа, остальное — пустой скрипт.
/// `wait` — путь, после запроса которого закрыть stdin. Пути, запрошенные до выхода, и канал опоздавших.
#[cfg(unix)]
fn requested_until_exit(body: &'static str, wait: &str) -> (Vec<String>, mpsc::Receiver<String>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let mut b = [0u8; 4096];
            let n = s.read(&mut b).unwrap_or(0);
            let head = String::from_utf8_lossy(&b[..n]).into_owned();
            let Some(path) = head.split_whitespace().nth(1) else { continue };
            let _ = tx.send(path.to_string());
            if path.starts_with("/held") {
                held.push(s);
                continue;
            }
            let (kind, text) = if path == "/" { ("text/html", body) } else { ("text/javascript", "") };
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
        }
    });
    let mut child = spawn("process");
    let mut stdin = child.stdin.take().unwrap();
    navigate(&mut stdin, port);
    let mut paths = Vec::new();
    while !paths.iter().any(|p| p == wait) {
        match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(p) => paths.push(p),
            Err(_) => break,
        }
    }
    drop(stdin);
    let status = wait_exit(&mut child);
    assert!(paths.iter().any(|p| p == wait), "нет запроса {wait}: {paths:?}");
    assert!(status.is_some_and(|s| s.success()), "{status:?}");
    (paths, rx)
}

/// Запрос, начатый страницей после обрыва остальных (скрипт идёт дальше за оборванным синхронным), к серверу не уходит.
#[cfg(unix)]
#[test]
fn fetch_started_after_close_is_aborted() {
    let (mut paths, rx) = requested_until_exit(
        "<!DOCTYPE html><script>for (const u of ['/held1', '/held2']) { const x = new XMLHttpRequest(); x.open('GET', u, false); try { x.send() } catch {} }</script>",
        "/held1",
    );
    paths.extend(rx.recv_timeout(Duration::from_secs(1)));
    assert!(!paths.iter().any(|p| p == "/held2"), "{paths:?}");
}

/// `sendBeacon` после обрыва остальных загрузок — keepalive: запрос доходит до сервера.
#[cfg(unix)]
#[test]
fn beacon_started_after_close_is_sent() {
    let (mut paths, rx) = requested_until_exit(
        "<!DOCTYPE html><script>const x = new XMLHttpRequest(); x.open('GET', '/held1', false); try { x.send() } catch {} navigator.sendBeacon('/beacon', 'b')</script>",
        "/held1",
    );
    while !paths.iter().any(|p| p == "/beacon") {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(p) => paths.push(p),
            Err(_) => panic!("{paths:?}"),
        }
    }
}

/// Маяк загруженной страницы висит без ответа: сессия его не ждёт — процесс выходит, соединение рвётся (Chrome при
/// завершении идущие keepalive-запросы обрывает: `KeepAliveURLLoaderService::Shutdown`, keep_alive_url_loader_service.cc).
#[cfg(unix)]
#[test]
fn hanging_beacon_is_dropped_at_exit() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut b = [0u8; 4096];
                let n = s.read(&mut b).unwrap_or(0);
                if !b[..n].starts_with(b"POST /beacon ") {
                    let body = "<!DOCTYPE html><body onload=\"setTimeout(() => navigator.sendBeacon('/beacon', 'b'), 300)\">";
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    return;
                }
                let _ = tx.send("started");
                // Ответа нет; чтение кончается только обрывом соединения.
                while s.read(&mut b).is_ok_and(|n| n > 0) {}
                let _ = tx.send("dropped");
            });
        }
    });
    let mut child = spawn_with("process", Stdio::piped());
    let mut stdin = child.stdin.take().unwrap();
    let mut answers = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    navigate(&mut stdin, port);
    let navigated = answers.any(|l| l.is_ok_and(|l| l.contains("\"id\":2")));
    let started = rx.recv_timeout(Duration::from_secs(60));
    let early = rx.try_recv();
    drop(stdin);
    let start = Instant::now();
    let status = wait_exit(&mut child);
    assert!(navigated, "нет ответа navigate");
    assert_eq!(started, Ok("started"));
    assert!(early.is_err(), "соединение маяка оборвано до конца сессии");
    assert!(status.is_some_and(|s| s.success()), "через {:?} после закрытия stdin: {status:?}", start.elapsed());
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok("dropped"));
}
