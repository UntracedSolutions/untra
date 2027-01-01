//! Долги CDP (`untra cdp`): `canceled` у `net::ERR_ABORTED`, событие `abort` у XHR, заголовки `Fetch.continueRequest`,
//! запрещённые странице. Ожидания — съёмка Chrome 157 (`tmp/ncx/s/cap9.js`, `tmp/ncx/out2-forb.json`).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Сервер: `/` — пустой документ, прочие пути — `ok` с `Access-Control-Allow-Origin`; пишет путь и заголовки запроса.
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
                let (ty, body) = if path == "/" { ("text/html", "<!DOCTYPE html><title>t</title>") } else { ("text/plain", "ok") };
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {ty}\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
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
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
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


/// Ждёт событие `method` на соединении, пропуская прочие.
fn until(s: &mut TcpStream, method: &str) -> Value {
    loop {
        let e = recv(s);
        if e["method"] == method {
            return e;
        }
    }
}

/// Страница с `Network` и `Fetch` на пути `/h*`.
fn setup() -> (Cdp, TcpStream, String, Seen) {
    let (port, seen) = site();
    let cdp = start();
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    call(&mut s, 10, Some(&sid), "Network.enable", json!({}));
    call(&mut s, 11, Some(&sid), "Fetch.enable", json!({"patterns": [{"urlPattern": "*/h*"}]}));
    let (_, r) = call(&mut s, 12, Some(&sid), "Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/")}));
    assert!(r["error"].is_null(), "{r}");
    (cdp, s, sid, seen)
}

fn poll(s: &mut TcpStream, sid: &str, id0: i64, expr: &str) -> Value {
    for i in 0..200 {
        let v = eval(s, id0 + i, sid, expr);
        if !v.is_null() {
            return v;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("не дождались: {expr}");
}

/// `Fetch.failRequest` с `Aborted` у `fetch`: `loadingFailed` с `net::ERR_ABORTED` и `canceled: true` (Chrome 157,
/// `out2-forb.json`); у прочих ошибок `canceled: false`.
#[test]
fn aborted_request_is_canceled_in_loading_failed() {
    let (_cdp, mut s, sid, _seen) = setup();
    for (k, (path, reason, text, canceled)) in [("/h1", "Aborted", "net::ERR_ABORTED", true), ("/h2", "Failed", "net::ERR_FAILED", false)].into_iter().enumerate() {
        let k = k as i64;
        send(&mut s, json!({"id": 20 + k, "sessionId": sid, "method": "Runtime.evaluate", "params": {"expression": format!("fetch('{path}').catch(() => 0); 1")}}));
        let p = until(&mut s, "Fetch.requestPaused");
        // События исхода приходят до ответа команды: ждём их самих, ответ пропускается.
        send(&mut s, json!({"id": 30 + k, "sessionId": sid, "method": "Fetch.failRequest", "params": {"requestId": p["params"]["requestId"], "errorReason": reason}}));
        let f = until(&mut s, "Network.loadingFailed")["params"].clone();
        assert_eq!((&f["errorText"], &f["canceled"]), (&json!(text), &json!(canceled)), "{f}");
        assert!(f.get("blockedReason").is_none(), "{f}");
    }
}

/// `ERR_ABORTED` у XHR — событие `abort`, не `error` (Blink `XMLHttpRequest::DidFail`: `IsCancellation`); прочие ошибки — `error`.
#[test]
fn xhr_aborted_by_network_fires_abort() {
    let (_cdp, mut s, sid, _seen) = setup();
    for (k, (path, reason, want)) in [("/h1", "Failed", "error"), ("/h2", "Aborted", "abort")].into_iter().enumerate() {
        let k = k as i64;
        let js = format!("window.ev = []; {{ const x = new XMLHttpRequest(); x.open('GET', '{path}'); for (const e of ['abort', 'error', 'load', 'timeout']) x.addEventListener(e, () => ev.push(e)); x.send(); }} 1");
        send(&mut s, json!({"id": 20 + k, "sessionId": sid, "method": "Runtime.evaluate", "params": {"expression": js}}));
        let p = until(&mut s, "Fetch.requestPaused");
        call(&mut s, 30 + k, Some(&sid), "Fetch.failRequest", json!({"requestId": p["params"]["requestId"], "errorReason": reason}));
        let got = poll(&mut s, &sid, 100 + 1000 * k, "ev.length ? ev.join() : null");
        assert_eq!(got, json!(want), "{reason}");
    }
}

/// Заголовки `Fetch.continueRequest`, запрещённые странице, уходят в сеть как есть — у `fetch`, XHR и скрипта (съёмка Chrome 157
/// `cap9.js`: `Origin`, `Referer`, `User-Agent`, `Cookie`, `Via`, `Date`, `DNT`, `Accept-Charset`, `Sec-Foo` видны серверу).
#[test]
fn continue_request_sends_headers_forbidden_to_page() {
    let (_cdp, mut s, sid, seen) = setup();
    let sent = [("Origin", "http://o.example"), ("Referer", "http://r.example/"), ("User-Agent", "UA/1"), ("Cookie", "k=v"), ("Via", "v"), ("Date", "d"), ("DNT", "1"), ("Accept-Charset", "x"), ("Sec-Foo", "1"), ("X-Ok", "1")];
    let headers: Vec<Value> = sent.iter().map(|(n, v)| json!({"name": n, "value": v})).collect();
    for (k, (path, js)) in [
        ("/h1", "fetch('/h1').catch(() => 0); 1"),
        ("/h2", "const x = new XMLHttpRequest(); x.open('GET', '/h2'); x.send(); 1"),
        ("/h3", "const e = document.createElement('script'); e.src = '/h3'; document.head.append(e); 1"),
    ]
    .into_iter()
    .enumerate()
    {
        let k = k as i64;
        send(&mut s, json!({"id": 20 + k, "sessionId": sid, "method": "Runtime.evaluate", "params": {"expression": js}}));
        let p = until(&mut s, "Fetch.requestPaused");
        let (_, r) = call(&mut s, 30 + k, Some(&sid), "Fetch.continueRequest", json!({"requestId": p["params"]["requestId"], "headers": headers}));
        assert!(r["error"].is_null(), "{r}");
        let head = poll_server(&seen, path);
        for (n, v) in sent {
            let line = format!("\r\n{}: {}\r\n", n.to_ascii_lowercase(), v.to_ascii_lowercase());
            assert!(head.contains(&line), "{path}: нет {n}: {v} в\n{head}");
        }
    }
}

fn poll_server(seen: &Mutex<Vec<(String, String)>>, path: &str) -> String {
    for _ in 0..200 {
        if let Some((_, h)) = seen.lock().unwrap().iter().find(|(p, _)| p == path) {
            return h.clone();
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("сервер не получил {path}");
}

fn upper_hex32(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}

/// `browserContextId` (умолчательного и созданного) и `sessionId` — случайные, как у Chrome: 32 шестнадцатеричных знака в верхнем
/// регистре, у двух запусков разные (ADR 055); порядок `Target.getBrowserContexts` — порядок создания.
#[test]
fn context_and_session_ids_are_random_upper_hex() {
    let mut runs = Vec::new();
    for _ in 0..2 {
        let cdp = start();
        let mut s = connect(&cdp);
        let (_, r) = call(&mut s, 1, None, "Target.createBrowserContext", json!({}));
        let first = r["result"]["browserContextId"].as_str().unwrap().to_string();
        let (_, r) = call(&mut s, 2, None, "Target.createBrowserContext", json!({}));
        let second = r["result"]["browserContextId"].as_str().unwrap().to_string();
        let (_, r) = call(&mut s, 3, None, "Target.getBrowserContexts", json!({}));
        let listed: Vec<String> = r["result"]["browserContextIds"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        assert_eq!(listed, [first.clone(), second.clone()], "{r}");
        let (_, r) = call(&mut s, 4, None, "Target.getTargets", json!({}));
        let default = r["result"]["targetInfos"].as_array().unwrap().iter().find(|t| t["type"] == "page").map(|t| t["browserContextId"].as_str().unwrap().to_string());
        let (tid_sid, sid) = open_page(&mut s, 10);
        assert!(!tid_sid.is_empty());
        let mut ids = vec![first, second, sid];
        ids.extend(default);
        for id in &ids {
            assert!(upper_hex32(id), "{id}");
        }
        runs.push(ids);
    }
    for (a, b) in runs[0].iter().zip(&runs[1]) {
        assert_ne!(a, b);
    }
}
