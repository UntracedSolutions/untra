//! `Network.setCacheDisabled` (`untra cdp`): видимое серверу. Без флага свежие записи HTTP-кеша
//! (`max-age=600`) отдаются без запроса; с флагом документ и подресурсы идут в сеть с `pragma: no-cache`
//! и `cache-control: no-cache` (`LOAD_BYPASS_CACHE`); выключение возвращает кеш.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Сервер: `/` — документ со скриптом `/s.js`, оба с `max-age=600`; пишет путь и заголовки каждого запроса.
type Seen = Arc<Mutex<Vec<(String, String)>>>;

fn site() -> (u16, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let log = log.clone();
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&data).to_ascii_lowercase();
                let path = head.split(' ').nth(1).unwrap_or("/").to_string();
                log.lock().unwrap().push((path.clone(), head));
                let (ty, body) = if path == "/s.js" { ("text/javascript", "window.s = 1;") } else { ("text/html", "<!DOCTYPE html><title>t</title><script src=\"/s.js\"></script>") };
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {ty}\r\nCache-Control: max-age=600\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    (port, seen)
}

struct Cdp {
    child: Child,
    port: u16,
    // Читающий конец stderr живёт, пока жив сервер: закрытая труба превращает `eprintln!` сервера в панику.
    _stderr: BufReader<std::process::ChildStderr>,
}

impl Drop for Cdp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start() -> Cdp {
    // порт 0: сервер сам занимает свободный и печатает его (занять-и-отпустить в тесте — гонка с соседними тестами)
    let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .args(["cdp", "--profile", PROFILE, "--allow-private", "--port", "0"])
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // сервер печатает адрес в stderr, когда слушает
    let mut line = String::new();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    // предупреждения загрузки профиля, если есть, идут раньше адреса
    while stderr.read_line(&mut line).unwrap() > 0 && line.starts_with("untra: warning:") {
        line.clear();
    }
    assert!(line.starts_with("untra cdp: ws://"), "{line}");
    let port = line.split_once("ws://").unwrap().1.split('/').next().unwrap().rsplit(':').next().unwrap().parse().unwrap_or_else(|_| panic!("{line}"));
    Cdp { child, port, _stderr: stderr }
}

fn http_get(port: u16, path: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

fn send(s: &mut TcpStream, v: Value) {
    let p = v.to_string().into_bytes();
    let mask = [1u8, 2, 3, 4];
    let mut f = vec![0x81];
    match p.len() {
        n if n < 126 => f.push(0x80 | n as u8),
        n => {
            f.push(0x80 | 126);
            f.extend_from_slice(&(n as u16).to_be_bytes());
        }
    }
    f.extend_from_slice(&mask);
    f.extend(p.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    s.write_all(&f).unwrap();
}

fn recv(s: &mut TcpStream) -> Value {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).unwrap();
    let len = match h[1] & 0x7F {
        126 => {
            let mut l = [0u8; 2];
            s.read_exact(&mut l).unwrap();
            u16::from_be_bytes(l) as usize
        }
        n => n as usize,
    };
    let mut p = vec![0u8; len];
    s.read_exact(&mut p).unwrap();
    serde_json::from_slice(&p).unwrap()
}

fn call(s: &mut TcpStream, id: i64, session: Option<&str>, method: &str, params: Value) -> (Vec<Value>, Value) {
    let mut m = json!({"id": id, "method": method, "params": params});
    if let Some(sid) = session {
        m["sessionId"] = json!(sid);
    }
    send(s, m);
    let mut events = Vec::new();
    loop {
        let v = recv(s);
        if v["id"] == id {
            return (events, v);
        }
        events.push(v);
    }
}


fn connect(cdp: &Cdp) -> TcpStream {
    let r = http_get(cdp.port, "/json/version");
    let v: Value = serde_json::from_str(r.split_once("\r\n\r\n").unwrap().1).unwrap();
    let ws = v["webSocketDebuggerUrl"].as_str().unwrap().to_string();
    let path = ws.split_once(&format!("127.0.0.1:{}", cdp.port)).unwrap().1.to_string();
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", cdp.port).unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    s
}

fn eval(s: &mut TcpStream, id: i64, sid: &str, expr: &str) -> Value {
    let (_, r) = call(s, id, Some(sid), "Runtime.evaluate", json!({"expression": expr, "returnByValue": true}));
    r["result"]["result"]["value"].clone()
}

fn open_page(s: &mut TcpStream, sid_base: i64) -> (String, String) {
    let (_, r) = call(s, sid_base, None, "Target.createTarget", json!({"url": "about:blank"}));
    let tid = r["result"]["targetId"].as_str().unwrap().to_string();
    let (_, r) = call(s, sid_base + 1, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
    let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    call(s, sid_base + 2, Some(&sid), "Page.enable", json!({}));
    (tid, sid)
}

fn navigate_wait(s: &mut TcpStream, id: i64, sid: &str, url: &str) -> Vec<Value> {
    let (mut evs, r) = call(s, id, Some(sid), "Page.navigate", json!({"url": url}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    loop {
        let e = recv(s);
        let done = e["method"] == "Page.frameStoppedLoading";
        evs.push(e);
        if done {
            return evs;
        }
    }
}



fn count(seen: &Mutex<Vec<(String, String)>>, path: &str) -> usize {
    seen.lock().unwrap().iter().filter(|(p, _)| p == path).count()
}

/// Заголовки последнего запроса пути.
fn last(seen: &Mutex<Vec<(String, String)>>, path: &str) -> String {
    seen.lock().unwrap().iter().rev().find(|(p, _)| p == path).map(|(_, h)| h.clone()).unwrap()
}

fn cache_disabled(s: &mut TcpStream, id: i64, sid: &str, on: bool) {
    let (_, r) = call(s, id, Some(sid), "Network.setCacheDisabled", json!({"cacheDisabled": on}));
    assert!(r["error"].is_null(), "{r}");
}

#[test]
fn cache_disabled_bypasses_cache_for_document_and_subresource_then_restores() {
    let (port, seen) = site();
    let cdp = start();
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    call(&mut s, 10, Some(&sid), "Network.enable", json!({}));
    let url = format!("http://127.0.0.1:{port}/");
    // (а) без флага: вторая навигация — из кеша, сервер не видит ни документ, ни скрипт.
    navigate_wait(&mut s, 11, &sid, &url);
    assert_eq!((count(&seen, "/"), count(&seen, "/s.js")), (1, 1));
    navigate_wait(&mut s, 12, &sid, &url);
    assert_eq!((count(&seen, "/"), count(&seen, "/s.js")), (1, 1), "свежие записи должны отдаваться без запроса");
    // (б) с флагом: оба запроса в сеть, с заголовками обхода кеша.
    cache_disabled(&mut s, 13, &sid, true);
    navigate_wait(&mut s, 14, &sid, &url);
    assert_eq!((count(&seen, "/"), count(&seen, "/s.js")), (2, 2));
    for p in ["/", "/s.js"] {
        let h = last(&seen, p);
        assert!(h.contains("\r\npragma: no-cache\r\n") && h.contains("\r\ncache-control: no-cache\r\n"), "{p}: {h}");
        assert!(!h.contains("if-none-match") && !h.contains("if-modified-since"), "{p}: {h}");
    }
    assert_eq!(eval(&mut s, 15, &sid, "window.s"), json!(1));
    // (в) выключение возвращает кеш: записи, сделанные в обход, свежи (обход пишет в кеш).
    cache_disabled(&mut s, 16, &sid, false);
    navigate_wait(&mut s, 17, &sid, &url);
    assert_eq!((count(&seen, "/"), count(&seen, "/s.js")), (2, 2), "после выключения флага — снова из кеша");
}

/// Область флага: своя цель; документ — браузерный флаг (переживает `Network.disable`, не действует без
/// включённого `Network`: `network_handler.cc:1461-1474`, `devtools_instrumentation.cc:1709-1715`),
/// подресурсы — флаг blink (`Network.disable` сбрасывает: `inspector_network_agent.cc:2433`).
#[test]
fn cache_disabled_scope_is_target_and_document_differs_from_subresource() {
    let (port, seen) = site();
    let cdp = start();
    let mut s = connect(&cdp);
    let (_, a) = open_page(&mut s, 1);
    let (_, b) = open_page(&mut s, 10);
    call(&mut s, 20, Some(&a), "Network.enable", json!({}));
    let url = format!("http://127.0.0.1:{port}/");
    let n = |seen: &Mutex<Vec<(String, String)>>| (count(seen, "/"), count(seen, "/s.js"));
    navigate_wait(&mut s, 21, &a, &url);
    assert_eq!(n(&seen), (1, 1));
    // Другая цель флагом не затронута.
    cache_disabled(&mut s, 22, &a, true);
    navigate_wait(&mut s, 23, &b, &url);
    assert_eq!(n(&seen), (1, 1), "вторая цель берёт запись из общего кеша сессии");
    // После `Network.disable` флаг документа хранится, но не действует: всё из кеша.
    call(&mut s, 24, Some(&a), "Network.disable", json!({}));
    navigate_wait(&mut s, 25, &a, &url);
    assert_eq!(n(&seen), (1, 1), "без Network флаг не действует");
    // После `Network.enable` документ снова в обход (флаг браузера пережил disable), подресурс — из кеша (blink сброшен).
    call(&mut s, 26, Some(&a), "Network.enable", json!({}));
    navigate_wait(&mut s, 27, &a, &url);
    assert_eq!(n(&seen), (2, 1), "документ в обход, подресурс из кеша");
    // Повторный `setCacheDisabled(true)` возвращает обход и подресурсам.
    cache_disabled(&mut s, 28, &a, true);
    navigate_wait(&mut s, 29, &a, &url);
    assert_eq!(n(&seen), (3, 2));
    // `false` снимает оба.
    cache_disabled(&mut s, 30, &a, false);
    navigate_wait(&mut s, 31, &a, &url);
    assert_eq!(n(&seen), (3, 2));
}
