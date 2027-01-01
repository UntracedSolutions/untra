//! `untra cdp` под нагрузку и снаружи: предел соединений, ready-file, токен, Origin.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cdp::{Cdp, call, connect, send, start_args};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

fn start(extra: &[&str]) -> Cdp {
    start_args(PROFILE, "thread", extra, &[])
}

fn tmp(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cdp-serve-{name}-{}", std::process::id()))
}

fn raw(port: u16, request: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    s.write_all(request.as_bytes()).unwrap();
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    // Ответ HTTP целиком или до закрытия; рукопожатие 101 не закрывается — читаем до конца головы.
    while !out.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
        }
    }
    if !String::from_utf8_lossy(&out).starts_with("HTTP/1.1 101") {
        while let Ok(n) = s.read(&mut buf) {
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn get(port: u16, path: &str, extra: &str) -> String {
    raw(port, &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{extra}Connection: close\r\n\r\n"))
}

fn status(resp: &str) -> &str {
    resp.lines().next().unwrap_or("")
}

fn upgrade(port: u16, path: &str, extra: &str) -> String {
    raw(
        port,
        &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{extra}\r\n"),
    )
}

fn browser_path(port: u16, extra: &str) -> String {
    let v = get(port, "/json/version", extra);
    let body: Value = serde_json::from_str(v.split_once("\r\n\r\n").unwrap().1).unwrap_or_else(|_| panic!("{v}"));
    let url = body["webSocketDebuggerUrl"].as_str().unwrap().to_string();
    url.split_once(&format!(":{port}")).unwrap().1.to_string()
}

/// Постоянное соединение, уже получившее ответ: сервер держит за ним место предела.
fn hold(port: u16, extra: &str) -> TcpStream {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    write!(s, "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{extra}\r\n").unwrap();
    let mut out = Vec::new();
    let mut b = [0u8; 1];
    while !out.ends_with(b"\r\n\r\n") {
        assert_eq!(s.read(&mut b).unwrap(), 1);
        out.push(b[0]);
    }
    let head = String::from_utf8_lossy(&out).to_ascii_lowercase();
    assert!(head.starts_with("http/1.1 200"), "{head}");
    let len: usize = head.split("content-length:").nth(1).unwrap().split("\r\n").next().unwrap().trim().parse().unwrap();
    let mut body = vec![0u8; len];
    s.read_exact(&mut body).unwrap();
    s
}

#[test]
fn connection_limit_answers_503_and_server_survives() {
    let c = start(&["--max-connections", "2"]);
    let held = [hold(c.port, ""), hold(c.port, "")];
    let refused = get(c.port, "/json/version", "");
    assert!(status(&refused).contains("503"), "{refused}");
    assert!(refused.ends_with("Too many connections"), "{refused}");
    drop(held);
    // Освобождение места — в задаче сервера, чуть позже закрытия клиентом.
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let r = get(c.port, "/json/version", "");
        if status(&r).contains("200") {
            break;
        }
        assert!(Instant::now() < end, "сервер не восстановился: {r}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn silent_unauthorized_clients_do_not_take_slots() {
    let file = tmp("slots-token");
    std::fs::write(&file, "tok\n").unwrap();
    let c = start(&["--max-connections", "1", "--token-file", file.to_str().unwrap()]);
    let silent: Vec<TcpStream> = (0..8).map(|_| TcpStream::connect(("127.0.0.1", c.port)).unwrap()).collect();
    // Законный клиент с токеном проходит, хотя предел — одно соединение.
    let ok = get(c.port, "/json/version", "Authorization: Bearer tok\r\n");
    assert!(status(&ok).contains("200"), "{ok}");
    // Ответ 401 читается целиком, а не обрывается RST.
    let denied = get(c.port, "/json/version", "");
    assert!(status(&denied).contains("401") && denied.contains("Unauthorized: a token is required"), "{denied}");
    drop(silent);
    let _ = std::fs::remove_file(&file);
}

#[test]
fn ready_file_with_port_zero() {
    let path = tmp("ready.json");
    // Файл прежнего запуска: по его port/pid готовность не определить.
    std::fs::write(&path, r#"{"port":1,"pid":1,"ws":"ws://stale"}"#).unwrap();
    let mut c = start(&["--ready-file", path.to_str().unwrap()]);
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(v["port"], c.port);
    assert_eq!(v["pid"], c.child.id());
    let ws = v["ws"].as_str().unwrap();
    assert!(ws.starts_with(&format!("ws://127.0.0.1:{}/devtools/browser/", c.port)), "{ws}");
    assert_eq!(browser_path(c.port, ""), ws.split_once(&format!(":{}", c.port)).unwrap().1);
    let tmps = std::fs::read_dir(path.parent().unwrap()).unwrap().filter_map(Result::ok).filter(|e| {
        let n = e.file_name().to_string_lossy().into_owned();
        n.starts_with(path.file_name().unwrap().to_str().unwrap()) && n.ends_with(".tmp")
    });
    assert_eq!(tmps.count(), 0, "временный файл остался");
    // Штатное завершение по сигналу убирает свой файл готовности.
    #[cfg(unix)]
    {
        let killed = Command::new("kill").args(["-TERM", &c.child.id().to_string()]).status().unwrap();
        assert!(killed.success());
        let st = c.child.wait().unwrap();
        assert!(!path.exists(), "файл готовности остался после SIGTERM, выход {st:?}");
    }
    #[cfg(not(unix))]
    let _ = &mut c;
    let _ = std::fs::remove_file(&path);
}

fn run_cdp(args: &[&str]) -> (Option<i32>, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .env_remove("UNTRA_PROFILE")
        .args(["cdp", "--profile", PROFILE, "--port", "0"])
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = err.read_to_string(&mut text);
        text
    });
    // Отказ приходит сразу; сервер, который поднялся, не завершится: срок ожидания — красный тест, не зависание.
    let end = Instant::now() + Duration::from_secs(60);
    let code = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break Some(st.code());
        }
        if Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let text = reader.join().unwrap();
    match code {
        Some(c) => (c, text),
        None => panic!("untra cdp не завершился за 60 с (сервер поднялся, а должен был отказать): {text}"),
    }
}

/// `Browser.close` гасит процесс с кодом 0 и при странице в бесконечном цикле; cookies сессии на диске, файл готовности убран.
fn browser_close_ends_the_process(engine: &str) {
    let dir = tmp(&format!("close-{engine}"));
    let ready = dir.join("ready.json");
    std::fs::create_dir_all(&dir).unwrap();
    let session = dir.join("session");
    let args = ["--session", session.to_str().unwrap(), "--ready-file", ready.to_str().unwrap()];
    let mut c = start_args(PROFILE, engine, &args, &[]);
    let mut s = connect(&c);
    let cookie = json!({"name": "k", "value": "v", "domain": "example.test", "path": "/", "expires": 4102444800i64});
    let (_, r) = call(&mut s, 1, None, "Storage.setCookies", json!({"cookies": [cookie]}));
    assert!(r["error"].is_null(), "{r}");
    let (_, r) = call(&mut s, 2, None, "Target.createTarget", json!({"url": "about:blank"}));
    let (_, r) = call(&mut s, 3, None, "Target.attachToTarget", json!({"targetId": r["result"]["targetId"], "flatten": true}));
    let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    let (_, r) = call(&mut s, 4, Some(&sid), "Runtime.evaluate", json!({"expression": "1"}));
    assert_eq!(r["result"]["result"]["value"], 1, "{r}");
    send(&mut s, json!({"id": 5, "sessionId": sid, "method": "Runtime.evaluate", "params": {"expression": "for (;;);"}}));

    // Закрывает другое соединение: первое занято циклом.
    let mut other = connect(&c);
    let (_, r) = call(&mut other, 1, None, "Browser.close", json!({}));
    assert_eq!(r["result"], json!({}), "{r}");
    let end = Instant::now() + Duration::from_secs(15);
    let status = loop {
        match c.child.try_wait().unwrap() {
            Some(st) => break st,
            None => assert!(Instant::now() < end, "процесс жив после Browser.close"),
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(0));
    assert!(!ready.exists(), "файл готовности остался");

    let c = start_args(PROFILE, engine, &args, &[]);
    let (_, r) = call(&mut connect(&c), 1, None, "Storage.getCookies", json!({}));
    assert_eq!(r["result"]["cookies"][0]["value"], "v", "{r}");
    drop(c);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn thread_browser_close_ends_the_process() {
    browser_close_ends_the_process("thread");
}

#[cfg(unix)]
#[test]
fn process_browser_close_ends_the_process() {
    browser_close_ends_the_process("process");
}

#[test]
fn ready_file_write_error_is_exit_1() {
    let bad = tmp("no-such-dir").join("ready.json");
    let (code, err) = run_cdp(&["--ready-file", bad.to_str().unwrap()]);
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains("--ready-file"), "{err}");
}

#[test]
fn non_loopback_bind_needs_token() {
    let (code, err) = run_cdp(&["--bind", "0.0.0.0"]);
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains("--token-file"), "{err}");
    let empty = tmp("empty-token");
    std::fs::write(&empty, "\n").unwrap();
    let (code, err) = run_cdp(&["--bind", "0.0.0.0", "--token-file", empty.to_str().unwrap()]);
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains("empty"), "{err}");
    let _ = std::fs::remove_file(&empty);
}

#[test]
fn token_file_must_be_utf8() {
    let f = tmp("bad-token");
    std::fs::write(&f, [0xffu8, 0xfe, b'a']).unwrap();
    let (code, err) = run_cdp(&["--token-file", f.to_str().unwrap()]);
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains("UTF-8"), "{err}");
    let _ = std::fs::remove_file(&f);
}

#[test]
fn token_checked_on_http_and_websocket() {
    let file = tmp("token");
    std::fs::write(&file, "s3cret-token\n").unwrap();
    let ready = tmp("token-ready.json");
    let c = start(&["--token-file", file.to_str().unwrap(), "--ready-file", ready.to_str().unwrap()]);
    let p = c.port;
    assert!(status(&get(p, "/json/version", "")).contains("401"));
    assert!(status(&get(p, "/json/version", "Authorization: Bearer wrong\r\n")).contains("401"));
    assert!(status(&get(p, "/json/version?token=wrong", "")).contains("401"));
    assert!(status(&get(p, "/json/version", "Authorization: Bearer s3cret-token\r\n")).contains("200"));
    assert!(status(&get(p, "/json/version?token=s3cret-token", "")).contains("200"));
    let path = browser_path(p, "Authorization: Bearer s3cret-token\r\n");
    assert!(status(&upgrade(p, &path, "")).contains("401"));
    assert!(status(&upgrade(p, &path, "Authorization: Bearer s3cret-token\r\n")).contains("101"));
    assert!(status(&upgrade(p, &format!("{path}?token=s3cret-token"), "")).contains("101"));
    // Страница: токен в запросе не попадает ни в id цели, ни в URL новой вкладки, ни в запрос к сайту.
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let site = format!("http://127.0.0.1:{}/x", l.local_addr().unwrap().port());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let mut b = [0u8; 4096];
            let n = s.read(&mut b).unwrap_or(0);
            let _ = tx.send(String::from_utf8_lossy(&b[..n]).into_owned());
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx");
        }
    });
    let opened = raw(p, &format!("PUT /json/new?token=s3cret-token&{site} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nConnection: close\r\n\r\n"));
    let target: Value = serde_json::from_str(opened.split_once("\r\n\r\n").unwrap().1).unwrap_or_else(|_| panic!("{opened}"));
    assert_eq!(target["url"], site.as_str(), "{opened}");
    let asked = rx.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(asked.starts_with("GET /x HTTP/1.1") && !asked.contains("s3cret"), "{asked}");
    let page = format!("/devtools/page/{}", target["id"].as_str().unwrap());
    assert!(status(&upgrade(p, &page, "")).contains("401"));
    assert!(status(&upgrade(p, &format!("{page}?token=wrong"), "")).contains("401"));
    assert!(status(&upgrade(p, &format!("{page}?token=s3cret-token"), "")).contains("101"));
    let ready_text = std::fs::read_to_string(&ready).unwrap();
    assert!(!ready_text.contains("s3cret"), "токен в ready-file: {ready_text}");
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_file(&ready);
}

#[test]
fn remote_allow_origins_exact_and_star() {
    let c = start(&[]);
    let path = browser_path(c.port, "");
    let r = upgrade(c.port, &path, "Origin: http://evil.test\r\n");
    assert!(status(&r).contains("403") && r.contains("--remote-allow-origins=http://evil.test"), "{r}");
    assert!(status(&upgrade(c.port, &path, &format!("Origin: http://127.0.0.1:{}\r\n", c.port))).contains("101"));
    drop(c);

    let c = start(&["--remote-allow-origins", "http://ok.test,http://also.test"]);
    let path = browser_path(c.port, "");
    assert!(status(&upgrade(c.port, &path, "Origin: http://also.test\r\n")).contains("101"));
    assert!(status(&upgrade(c.port, &path, "Origin: http://evil.test\r\n")).contains("403"));
    drop(c);

    // `*` — только с токеном: id браузера вычислим, чужая страница подключилась бы сама.
    let file = tmp("star-token");
    std::fs::write(&file, "s3cret-token\n").unwrap();
    let c = start(&["--remote-allow-origins", "*", "--token-file", file.to_str().unwrap()]);
    let path = browser_path(c.port, "Authorization: Bearer s3cret-token\r\n");
    assert!(status(&upgrade(c.port, &path, "Origin: http://any.test\r\n")).contains("401"));
    assert!(status(&upgrade(c.port, &format!("{path}?token=s3cret-token"), "Origin: http://any.test\r\n")).contains("101"));
    let _ = std::fs::remove_file(&file);
}

#[test]
fn any_origin_needs_token() {
    let (code, err) = run_cdp(&["--remote-allow-origins", "*"]);
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains("--token-file"), "{err}");
}

/// Второй запуск с тем же файлом готовности не трогает файл живого сервера; после аварии файл занять можно.
#[test]
fn ready_file_of_live_server_is_kept() {
    let path = tmp("live-ready.json");
    let file = path.to_str().unwrap();
    let c = start(&["--ready-file", file]);
    let before = std::fs::read_to_string(&path).unwrap();
    for port in [c.port.to_string(), "0".into()] {
        let (code, err) = run_cdp(&["--ready-file", file, "--port", &port]);
        assert_eq!(code, Some(1), "{err}");
        assert!(err.contains("--ready-file"), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before, "порт {port}");
    }
    assert!(status(&get(c.port, "/json/version", "")).contains("200"));
    drop(c); // SIGKILL: файл остался, блокировку сняла ОС
    assert!(path.exists());
    let c = start(&["--ready-file", file]);
    let now: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(now["port"], c.port);
    drop(c);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(format!("{file}.lock"));
}

fn body(resp: &str) -> &str {
    resp.split_once("\r\n\r\n").map_or("", |x| x.1)
}

fn new_target(port: u16) -> String {
    let r = raw(port, &format!("PUT /json/new HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"));
    let v: Value = serde_json::from_str(body(&r)).unwrap_or_else(|_| panic!("{r}"));
    v["id"].as_str().unwrap().to_string()
}

/// Чужая страница (`<img src="http://127.0.0.1:<порт>/json/close/<id>">`) не должна угадать id: он случаен, как у Chrome.
#[test]
fn target_and_browser_ids_are_random_not_guessable() {
    let c = start(&[]);
    let p = c.port;
    let (a, b) = (new_target(p), new_target(p));
    for id in [&a, &b] {
        assert!(id.len() == 32 && id.bytes().all(|c| c.is_ascii_digit() || (b'A'..=b'F').contains(&c)), "{id}");
    }
    assert!(!a.starts_with("5A17") && !b.starts_with("5A17") && a[..16] != b[..16], "{a} {b}");
    // Прежняя схема: подряд идущие числа под фиксированной меткой.
    for n in 1..=4u128 {
        let guess = format!("{:032X}", 0x5A17_0000_0000_0000u128 << 64 | n);
        assert!(status(&get(p, &format!("/json/close/{guess}"), "")).contains("404"), "{guess}");
    }
    let list: Value = serde_json::from_str(body(&get(p, "/json/list", ""))).unwrap();
    let ids: Vec<&str> = list.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert!(ids.len() >= 2 && ids[ids.len() - 2..] == [a.as_str(), b.as_str()], "порядок создания: {ids:?}");
    // id браузера — GUID Chrome: строчные 8-4-4-4-12, версия 4; не зависит от порта.
    let v: Value = serde_json::from_str(body(&get(p, "/json/version", ""))).unwrap();
    let ws = v["webSocketDebuggerUrl"].as_str().unwrap();
    let guid = ws.rsplit('/').next().unwrap();
    let lens: Vec<usize> = guid.split('-').map(str::len).collect();
    assert_eq!(lens, [8, 4, 4, 4, 12], "{ws}");
    assert!(guid.bytes().all(|c| c == b'-' || c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) && guid.split('-').nth(2).unwrap().starts_with('4'), "{ws}");
    assert!(!status(&upgrade(p, &format!("/devtools/browser/{:032X}", 0x5A17u128 << 100 | u128::from(p)), "")).contains("101"));
}

/// Как Chrome: флаг и заголовок `Origin` сравниваются без учёта регистра.
#[test]
fn remote_allow_origins_ignore_case() {
    let c = start(&["--remote-allow-origins", "HTTP://Ok.Test"]);
    let path = browser_path(c.port, "");
    assert!(status(&upgrade(c.port, &path, "Origin: http://ok.test\r\n")).contains("101"));
    assert!(status(&upgrade(c.port, &path, "Origin: http://OK.test\r\n")).contains("101"));
    assert!(status(&upgrade(c.port, &path, "Origin: http://evil.test\r\n")).contains("403"));
}

#[test]
fn null_origin_needs_token() {
    for flag in ["null", "NULL", "http://ok.test,null"] {
        let (code, err) = run_cdp(&["--remote-allow-origins", flag]);
        assert_eq!(code, Some(2), "{flag}: {err}");
        assert!(err.contains("--token-file"), "{err}");
    }
}

/// Верный токен принимается, где бы он ни стоял среди нескольких `token=`.
#[test]
fn any_token_parameter_may_match() {
    let file = tmp("multi-token");
    std::fs::write(&file, "good\n").unwrap();
    let c = start(&["--token-file", file.to_str().unwrap()]);
    for q in ["token=good", "token=bad&token=good", "token=good&token=bad", "token=a&token=good&token=b"] {
        let r = get(c.port, &format!("/json/version?{q}"), "");
        assert!(status(&r).contains("200"), "{q}: {r}");
    }
    assert!(status(&get(c.port, "/json/version?token=bad&token=worse", "")).contains("401"));
    let _ = std::fs::remove_file(&file);
}

/// Молчащие неавторизованные соединения до предела не отнимают место у клиента с токеном: самые старые вытесняются.
#[test]
fn silent_flood_does_not_lock_out_token_client() {
    let file = tmp("flood-token");
    std::fs::write(&file, "tok\n").unwrap();
    let c = start(&["--token-file", file.to_str().unwrap()]);
    let mut silent: Vec<TcpStream> = (0..700).map(|_| TcpStream::connect(("127.0.0.1", c.port)).unwrap()).collect();
    let ok = get(c.port, "/json/version", "Authorization: Bearer tok\r\n");
    assert!(status(&ok).contains("200"), "{}", status(&ok));
    // Самое старое молчащее соединение закрыто сервером.
    let first = &mut silent[0];
    first.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut b = [0u8; 1];
    assert!(matches!(first.read(&mut b), Ok(0) | Err(_)));
    drop(silent);
    let _ = std::fs::remove_file(&file);
}

#[test]
fn help_says_the_port_is_open_http() {
    let out = Command::new(env!("CARGO_BIN_EXE_untra")).args(["cdp", "--help"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("open plain HTTP") && text.contains("--token-file"), "{text}");
}
