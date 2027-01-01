//! Конвейер команд `untra cdp`: на одном соединении `Fetch.continueRequest` отвечает, пока `Page.navigate` ещё
//! исполняется (как у Chrome, `devtools_session.cc:287-377`), и навигация доходит до load — путь Playwright `page.route`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Сервер: на любой путь — документ без подресурсов.
fn site() -> u16 {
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
                let body = "<!DOCTYPE html><title>t</title>";
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    port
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
    let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .args(["cdp", "--profile", PROFILE, "--allow-private", "--port", "0"])
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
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
        127 => {
            let mut l = [0u8; 8];
            s.read_exact(&mut l).unwrap();
            u64::from_be_bytes(l) as usize
        }
        n => n as usize,
    };
    let mut p = vec![0u8; len];
    s.read_exact(&mut p).unwrap();
    serde_json::from_slice(&p).unwrap()
}

fn call(s: &mut TcpStream, id: i64, session: Option<&str>, method: &str, params: Value) -> Value {
    let mut m = json!({"id": id, "method": method, "params": params});
    if let Some(sid) = session {
        m["sessionId"] = json!(sid);
    }
    send(s, m);
    loop {
        let v = recv(s);
        if v["id"] == id {
            return v;
        }
    }
}

fn connect(cdp: &Cdp) -> TcpStream {
    let r = http_get(cdp.port, "/json/version");
    let v: Value = serde_json::from_str(r.split_once("\r\n\r\n").unwrap().1).unwrap();
    let ws = v["webSocketDebuggerUrl"].as_str().unwrap().to_string();
    let path = ws.split_once(&format!("127.0.0.1:{}", cdp.port)).unwrap().1.to_string();
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    // Чтение не дольше минуты: зависший конвейер — падение, а не вечный тест.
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

/// Одно соединение: `Fetch.enable` и сразу `Page.navigate`; на `Fetch.requestPaused` — `Fetch.continueRequest`, пока
/// навигация не ответила; приходит `Page.loadEventFired`.
#[test]
fn continue_request_during_navigate_reaches_load() {
    let site = site();
    let cdp = start();
    let mut s = connect(&cdp);
    let r = call(&mut s, 1, None, "Target.createTarget", json!({"url": "about:blank"}));
    let tid = r["result"]["targetId"].as_str().unwrap().to_string();
    let r = call(&mut s, 2, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
    let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    let r = call(&mut s, 3, Some(&sid), "Page.enable", json!({}));
    assert!(r.get("error").is_none(), "{r}");
    let url = format!("http://127.0.0.1:{site}/");
    // Без ожидания ответа на `Fetch.enable`: навигация начинается после него (перехват уже включён).
    send(&mut s, json!({"id": 4, "sessionId": sid, "method": "Fetch.enable", "params": {"patterns": [{"urlPattern": "*"}]}}));
    send(&mut s, json!({"id": 5, "sessionId": sid, "method": "Page.navigate", "params": {"url": url}}));
    let (mut paused, mut navigated, mut loaded, mut next) = (Vec::new(), false, false, 100);
    while !(navigated && loaded) {
        let v = recv(&mut s);
        match (v["id"].as_i64(), v["method"].as_str()) {
            (Some(4), _) => assert!(v.get("error").is_none(), "{v}"),
            (Some(5), _) => {
                assert!(v.get("error").is_none() && v["result"].get("errorText").is_none(), "{v}");
                navigated = true;
            }
            (Some(_), _) => assert!(v.get("error").is_none(), "{v}"),
            (None, Some("Fetch.requestPaused")) => {
                assert_eq!(v["sessionId"], sid.as_str(), "{v}");
                assert!(!navigated, "навигация ответила раньше перехваченного документа: {v}");
                paused.push(v["params"]["request"]["url"].as_str().unwrap().to_string());
                let rid = v["params"]["requestId"].clone();
                send(&mut s, json!({"id": next, "sessionId": sid, "method": "Fetch.continueRequest", "params": {"requestId": rid}}));
                next += 1;
            }
            (None, Some("Page.loadEventFired")) => {
                assert_eq!(v["sessionId"], sid.as_str(), "{v}");
                loaded = true;
            }
            _ => {}
        }
    }
    assert_eq!(paused.first(), Some(&url), "первым перехвачен документ: {paused:?}");
}
