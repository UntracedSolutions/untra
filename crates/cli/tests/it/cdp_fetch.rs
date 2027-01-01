//! `Fetch.*` и `Network.setBlockedURLs` (`untra cdp`): видимое серверу и странице. Запрос, подошедший под шаблон,
//! ждёт `continueRequest`/`failRequest`/`fulfillRequest`; блок-список даёт `net::ERR_BLOCKED_BY_CLIENT` до сети.
//! `Page.navigate` держит своё соединение до конца загрузки, поэтому навигация идёт с соединения B, а `Fetch` — с A.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Сервер: `/` — документ со скриптом `/s.js`, оба с `max-age=600` (прочие пути — тот же документ), `/r` — `302` на
/// `/c`; пишет путь и заголовки каждого запроса.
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
                if path == "/r" {
                    let _ = write!(s, "HTTP/1.1 302 Found\r\nLocation: /c\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                }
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

fn count(seen: &Mutex<Vec<(String, String)>>, path: &str) -> usize {
    seen.lock().unwrap().iter().filter(|(p, _)| p == path).count()
}

/// Заголовки последнего запроса пути.
fn last(seen: &Mutex<Vec<(String, String)>>, path: &str) -> String {
    seen.lock().unwrap().iter().rev().find(|(p, _)| p == path).map(|(_, h)| h.clone()).unwrap()
}


/// Ждёт событие `method` на соединении (прочие пропускаются), `sid` — сессия события.
fn event(s: &mut TcpStream, method: &str) -> Value {
    loop {
        let e = recv(s);
        if e["method"] == method {
            return e;
        }
    }
}

/// Соединение с двумя сессиями одной цели: A — управляет `Fetch`, B — навигация.
struct Pair {
    cdp: Cdp,
    a: TcpStream,
    b: TcpStream,
    sa: String,
    sb: String,
    tid: String,
    /// События A, пришедшие до ответов её команд, — ещё не разобранные [`Pair::until`].
    queued: std::collections::VecDeque<Value>,
}

fn pair() -> Pair {
    pair_with(true)
}

/// `network` — `Network.enable` на B.
fn pair_with(network: bool) -> Pair {
    let cdp = start();
    let mut a = connect(&cdp);
    let mut b = connect(&cdp);
    let (tid, sa) = open_page(&mut a, 1);
    let (_, r) = call(&mut b, 1, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
    let sb = r["result"]["sessionId"].as_str().unwrap().to_string();
    call(&mut b, 2, Some(&sb), "Page.enable", json!({}));
    if network {
        call(&mut b, 3, Some(&sb), "Network.enable", json!({}));
    }
    Pair { cdp, a, b, sa, sb, tid, queued: Default::default() }
}

impl Pair {
    fn fetch(&mut self, id: i64, method: &str, params: Value) -> Value {
        let sa = self.sa.clone();
        let (events, r) = call(&mut self.a, id, Some(&sa), method, params);
        self.queued.extend(events);
        r
    }

    /// Следующее событие A.
    fn next(&mut self) -> Value {
        self.queued.pop_front().unwrap_or_else(|| recv(&mut self.a))
    }

    /// События A по порядку прихода — до первого `method` включительно.
    fn until(&mut self, method: &str) -> Vec<Value> {
        let mut out = Vec::new();
        loop {
            let e = self.next();
            let hit = e["method"] == method;
            out.push(e);
            if hit {
                return out;
            }
        }
    }

    /// `Page.navigate` без ожидания ответа.
    fn go(&mut self, id: i64, url: &str) {
        send(&mut self.b, json!({"id": id, "sessionId": self.sb, "method": "Page.navigate", "params": {"url": url}}));
    }

    /// Ответ `Page.navigate` и конец загрузки; события — всё, что пришло.
    fn done(&mut self, id: i64) -> Vec<Value> {
        let mut evs = Vec::new();
        let (mut replied, mut stopped) = (false, false);
        while !(replied && stopped) {
            let e = recv(&mut self.b);
            replied |= e["id"] == id;
            stopped |= e["method"] == "Page.frameStoppedLoading";
            evs.push(e);
        }
        evs
    }

    fn paused(&mut self) -> Value {
        self.until("Fetch.requestPaused").pop().unwrap()["params"].clone()
    }
}

fn header(h: &str, name: &str) -> bool {
    h.contains(&format!("\r\n{name}\r\n"))
}

/// (а) Пауза документа и скрипта; `continueRequest` с подменой заголовка виден серверу.
#[test]
fn paused_document_and_script_continue_with_header_override() {
    let (port, seen) = site();
    let mut t = pair();
    let r = t.fetch(10, "Fetch.enable", json!({}));
    assert!(r["error"].is_null(), "{r}");
    let url = format!("http://127.0.0.1:{port}/");
    t.go(11, &url);
    let doc = t.paused();
    assert_eq!(doc["resourceType"], "Document", "{doc}");
    assert_eq!(doc["request"]["url"], url);
    assert_eq!(doc["request"]["method"], "GET");
    assert!(doc["requestId"].as_str().unwrap().starts_with("interception-job-"), "{doc}");
    assert_eq!(doc["frameId"].as_str().unwrap().len(), 32, "{doc}");
    assert_eq!(count(&seen, "/"), 0, "до continueRequest сервер запроса не видит");
    // Заголовки навигации сеть от автора не берёт: подмена — ошибка, запрос остаётся ждать.
    let r = t.fetch(12, "Fetch.continueRequest", json!({"requestId": doc["requestId"], "headers": [{"name": "X-Probe", "value": "doc"}]}));
    assert_eq!(r["error"]["message"], "Overriding headers of navigation requests is not supported", "{r}");
    let r = t.fetch(16, "Fetch.continueRequest", json!({"requestId": doc["requestId"], "headers": [{"name": "bad name", "value": "x"}]}));
    assert_eq!(r["error"]["data"], "Invalid header: bad name", "{r}");
    assert_eq!(count(&seen, "/"), 0);
    let r = t.fetch(17, "Fetch.continueRequest", json!({"requestId": doc["requestId"]}));
    assert!(r["error"].is_null(), "{r}");
    let js = t.paused();
    assert_eq!(js["resourceType"], "Script", "{js}");
    assert_eq!(js["request"]["url"], format!("{url}s.js"));
    assert_eq!(count(&seen, "/s.js"), 0);
    let r = t.fetch(13, "Fetch.continueRequest", json!({"requestId": js["requestId"], "headers": [{"name": "X-Probe", "value": "script"}]}));
    assert!(r["error"].is_null(), "{r}");
    t.done(11);
    assert!(header(&last(&seen, "/s.js"), "x-probe: script"), "{}", last(&seen, "/s.js"));
    // Тот же запрос второй раз — номер уже не действует.
    let r = t.fetch(14, "Fetch.continueRequest", json!({"requestId": js["requestId"]}));
    assert_eq!(r["error"]["data"], "Invalid InterceptionId.", "{r}");
    let sb = t.sb.clone();
    assert_eq!(eval(&mut t.b, 15, &sb, "window.s"), json!(1));
}

/// (б) `failRequest`: страница получает ошибку, `loadingFailed` с `errorText`, сервер скрипта не видит.
#[test]
fn fail_request_errors_the_load() {
    let (port, seen) = site();
    let mut t = pair();
    t.fetch(10, "Fetch.enable", json!({"patterns": [{"urlPattern": "*s.js"}]}));
    t.go(11, &format!("http://127.0.0.1:{port}/"));
    let js = t.paused();
    let r = t.fetch(12, "Fetch.failRequest", json!({"requestId": js["requestId"], "errorReason": "ConnectionRefused"}));
    assert!(r["error"].is_null(), "{r}");
    let evs = t.done(11);
    let failed = evs.iter().find(|e| e["method"] == "Network.loadingFailed").cloned().unwrap_or_else(|| event(&mut t.b, "Network.loadingFailed"));
    assert_eq!(failed["params"]["errorText"], "net::ERR_CONNECTION_REFUSED", "{failed}");
    assert!(failed["params"]["blockedReason"].is_null(), "{failed}");
    assert_eq!(count(&seen, "/s.js"), 0);
    let sb = t.sb.clone();
    assert_eq!(eval(&mut t.b, 13, &sb, "typeof window.s"), json!("undefined"));
    // `BlockedByClient` — с `blockedReason: inspector`; неизвестная причина и неизвестный номер — ошибки.
    let r = t.fetch(14, "Fetch.failRequest", json!({"requestId": "interception-job-99.0", "errorReason": "Failed"}));
    assert_eq!(r["error"]["data"], "Invalid InterceptionId.", "{r}");
    let r = t.fetch(15, "Fetch.failRequest", json!({"requestId": "x", "errorReason": "Nope"}));
    assert_eq!(r["error"]["data"], "Unknown errorReason", "{r}");
}

/// (в) `fulfillRequest`: сервер запроса не видит, страница получает подставленное тело.
#[test]
fn fulfill_request_replaces_response_without_network() {
    let (port, seen) = site();
    let mut t = pair();
    t.fetch(10, "Fetch.enable", json!({"patterns": [{"urlPattern": "*s.js", "requestStage": "Request"}]}));
    t.go(11, &format!("http://127.0.0.1:{port}/"));
    let js = t.paused();
    let body = "window.s = 42;";
    let b64 = {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut o = String::new();
        for c in body.as_bytes().chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..4 {
                o.push(if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
            }
        }
        o
    };
    let r = t.fetch(12, "Fetch.fulfillRequest", json!({"requestId": js["requestId"], "responseCode": 200, "responseHeaders": [{"name": "Content-Type", "value": "text/javascript"}], "body": b64}));
    assert!(r["error"].is_null(), "{r}");
    t.done(11);
    assert_eq!(count(&seen, "/s.js"), 0, "подставленный ответ не ходит в сеть");
    let sb = t.sb.clone();
    assert_eq!(eval(&mut t.b, 13, &sb, "window.s"), json!(42));
    // Ответ без кода и фразы — ошибка Chrome.
    let r = t.fetch(14, "Fetch.fulfillRequest", json!({"requestId": "x", "responseCode": 599}));
    assert_eq!(r["error"]["data"], "Invalid http status code or phrase", "{r}");
}

/// (г) `Network.setBlockedURLs`: `ERR_BLOCKED_BY_CLIENT` до сети, `blockedReason: inspector`; пустой список снимает блок.
#[test]
fn blocked_urls_fail_with_blocked_by_client_then_unblock() {
    let (port, seen) = site();
    let mut t = pair();
    let url = format!("http://127.0.0.1:{port}/");
    let sb = t.sb.clone();
    let (_, r) = call(&mut t.b, 20, Some(&sb), "Network.setBlockedURLs", json!({"urls": ["*s.js"]}));
    assert!(r["error"].is_null(), "{r}");
    t.go(21, &url);
    let evs = t.done(21);
    let failed = evs.iter().find(|e| e["method"] == "Network.loadingFailed").cloned().unwrap_or_else(|| event(&mut t.b, "Network.loadingFailed"));
    assert_eq!(failed["params"]["errorText"], "net::ERR_BLOCKED_BY_CLIENT", "{failed}");
    assert_eq!(failed["params"]["blockedReason"], "inspector", "{failed}");
    assert_eq!(count(&seen, "/s.js"), 0);
    assert_eq!(count(&seen, "/"), 1, "документ не блокируется");
    assert_eq!(eval(&mut t.b, 22, &sb, "typeof window.s"), json!("undefined"));
    // Шаблон `urlPatterns` с `block: false` перед блокирующим пропускает запрос.
    let (_, r) = call(&mut t.b, 23, Some(&sb), "Network.setBlockedURLs", json!({"urlPatterns": [{"urlPattern": format!("http://127.0.0.1:{port}/s.js"), "block": false}], "urls": ["*s.js"]}));
    assert!(r["error"].is_null(), "{r}");
    t.go(24, &url);
    t.done(24);
    assert_eq!(count(&seen, "/s.js"), 1);
    // Пустой список снимает блок (уже загруженный скрипт — из кеша, `window.s` задан).
    let (_, r) = call(&mut t.b, 25, Some(&sb), "Network.setBlockedURLs", json!({"urls": []}));
    assert!(r["error"].is_null(), "{r}");
    t.go(26, &url);
    t.done(26);
    assert_eq!(eval(&mut t.b, 27, &sb, "window.s"), json!(1));
    // Непригодный `URLPattern` — ошибка параметров.
    let (_, r) = call(&mut t.b, 28, Some(&sb), "Network.setBlockedURLs", json!({"urlPatterns": [{"urlPattern": "s.js", "block": true}]}));
    assert_eq!(r["error"]["data"], "Pattern \"s.js\" failed to parse as a URLPattern.", "{r}");
    drop(t.cdp);
}

/// (д) Шаблоны и `resourceType` фильтруют; `Fetch.disable` отпускает ждущее; без `enable` — ошибка Chrome.
#[test]
fn patterns_and_resource_type_filter_and_disable_releases() {
    let (port, seen) = site();
    let mut t = pair();
    let url = format!("http://127.0.0.1:{port}/");
    let r = t.fetch(9, "Fetch.continueRequest", json!({"requestId": "x"}));
    assert_eq!(r["error"]["message"], "Fetch domain is not enabled", "{r}");
    let r = t.fetch(10, "Fetch.enable", json!({"patterns": [{"resourceType": "Bogus"}]}));
    assert_eq!(r["error"]["data"], "Unknown resource type in fetch filter: 'Bogus'", "{r}");
    let r = t.fetch(11, "Fetch.enable", json!({"patterns": [], "handleAuth": true}));
    assert_eq!(r["error"]["data"], "Can't specify empty patterns with handleAuth set", "{r}");
    // Только скрипты: документ идёт мимо, ждёт скрипт.
    t.fetch(12, "Fetch.enable", json!({"patterns": [{"urlPattern": "*", "resourceType": "Script"}]}));
    t.go(13, &url);
    let js = t.paused();
    assert_eq!(js["resourceType"], "Script", "{js}");
    assert_eq!(count(&seen, "/"), 1, "документ не подошёл под шаблон");
    assert_eq!(count(&seen, "/s.js"), 0);
    // `Fetch.disable` пускает ждущий скрипт дальше без изменений (`InterceptionJob::Detach`).
    let r = t.fetch(14, "Fetch.disable", json!({}));
    assert!(r["error"].is_null(), "{r}");
    t.done(13);
    assert_eq!(count(&seen, "/s.js"), 1);
    // Шаблон с другим URL ничего не держит: загрузка идёт целиком.
    t.fetch(15, "Fetch.enable", json!({"patterns": [{"urlPattern": "*nomatch*"}]}));
    let sb = t.sb.clone();
    call(&mut t.b, 16, Some(&sb), "Network.setCacheDisabled", json!({"cacheDisabled": true}));
    t.go(17, &url);
    t.done(17);
    assert_eq!(count(&seen, "/s.js"), 2);
    // Шаблон `?`: один символ.
    t.fetch(18, "Fetch.enable", json!({"patterns": [{"urlPattern": "*/s.j?"}]}));
    t.go(19, &url);
    let js = t.paused();
    assert_eq!(js["request"]["url"], format!("{url}s.js"), "{js}");
    t.fetch(20, "Fetch.continueRequest", json!({"requestId": js["requestId"]}));
    t.done(19);
}

/// (е) Закрытие страницы бросает ждущий запрос: в сеть он не уходит.
#[test]
fn closing_the_page_drops_paused_requests() {
    let (port, seen) = site();
    let mut t = pair();
    t.fetch(10, "Fetch.enable", json!({"patterns": [{"urlPattern": "*s.js"}]}));
    t.go(11, &format!("http://127.0.0.1:{port}/"));
    t.paused();
    let tid = t.tid.clone();
    let (_, r) = call(&mut t.a, 12, None, "Target.closeTarget", json!({"targetId": tid}));
    assert_eq!(r["result"]["success"], true, "{r}");
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(count(&seen, "/s.js"), 0);
}

/// (ж) `continueRequest`: сначала «not enabled», затем `Invalid header`, затем `Unsafe header` (`fetch_handler.cc:274`).
#[test]
fn continue_request_rejects_unsafe_headers_in_chrome_order() {
    let (port, _seen) = site();
    let mut t = pair();
    let bad = json!([{"name": "Host", "value": "evil"}]);
    let r = t.fetch(9, "Fetch.continueRequest", json!({"requestId": "x", "headers": bad}));
    assert_eq!(r["error"]["message"], "Fetch domain is not enabled", "{r}");
    t.fetch(10, "Fetch.enable", json!({"patterns": [{"urlPattern": "*s.js"}]}));
    t.go(11, &format!("http://127.0.0.1:{port}/"));
    let js = t.paused();
    let id = js["requestId"].clone();
    for (n, (name, value, text)) in [("Host", "evil", "Unsafe header: Host"), ("proxy-x", "1", "Unsafe header: proxy-x"), ("Connection", "upgrade", "Unsafe header: Connection"), ("bad name", "1", "Invalid header: bad name")].into_iter().enumerate() {
        let r = t.fetch(12 + n as i64, "Fetch.continueRequest", json!({"requestId": id, "headers": [{"name": name, "value": value}]}));
        assert_eq!(r["error"]["data"], text, "{r}");
    }
    let r = t.fetch(20, "Fetch.continueRequest", json!({"requestId": id, "headers": [{"name": "X-Ok", "value": "1"}]}));
    assert!(r["error"].is_null(), "{r}");
    t.done(11);
}

/// (з) Фрагмент в сравнении шаблона не участвует; `resourceType: Prefetch` отклоняется (`fetch_handler.cc:75-150`).
#[test]
fn pattern_ignores_fragment_and_rejects_prefetch() {
    let (port, _seen) = site();
    let mut t = pair();
    let r = t.fetch(10, "Fetch.enable", json!({"patterns": [{"urlPattern": "*/", "resourceType": "Prefetch"}]}));
    assert_eq!(r["error"]["data"], "Unknown resource type in fetch filter: 'Prefetch'", "{r}");
    t.fetch(11, "Fetch.enable", json!({"patterns": [{"urlPattern": "*/", "resourceType": "Document"}]}));
    t.go(12, &format!("http://127.0.0.1:{port}/#frag"));
    let doc = t.paused();
    assert_eq!(doc["resourceType"], "Document", "{doc}");
    t.fetch(13, "Fetch.continueRequest", json!({"requestId": doc["requestId"]}));
    t.done(12);
}

/// (и) Запрос, отменённый страницей (`AbortController`), из ждущих убирается.
#[test]
fn request_cancelled_by_page_leaves_the_paused_set() {
    let (port, _seen) = site();
    let mut t = pair();
    t.go(10, &format!("http://127.0.0.1:{port}/"));
    t.done(10);
    t.fetch(11, "Fetch.enable", json!({"patterns": [{"urlPattern": "*/x"}]}));
    let sb = t.sb.clone();
    eval(&mut t.b, 12, &sb, "window.c = new AbortController(); fetch('/x', {signal: c.signal}).catch(() => {}); 1");
    let x = t.paused();
    eval(&mut t.b, 13, &sb, "c.abort(); 1");
    let r = t.fetch(14, "Fetch.continueRequest", json!({"requestId": x["requestId"]}));
    assert_eq!(r["error"]["data"], "Invalid InterceptionId.", "{r}");
}

/// (к) Запрос, отменённый страницей, при `Fetch.disable` в сеть не уходит.
#[test]
fn cancelled_request_is_not_sent_on_disable() {
    let (port, seen) = site();
    let mut t = pair();
    t.go(10, &format!("http://127.0.0.1:{port}/"));
    t.done(10);
    t.fetch(11, "Fetch.enable", json!({"patterns": [{"urlPattern": "*/x"}]}));
    let sb = t.sb.clone();
    eval(&mut t.b, 12, &sb, "window.c = new AbortController(); fetch('/x', {signal: c.signal}).catch(() => {}); 1");
    t.paused();
    eval(&mut t.b, 13, &sb, "c.abort(); 1");
    let r = t.fetch(14, "Fetch.disable", json!({}));
    assert!(r["error"].is_null(), "{r}");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(count(&seen, "/x"), 0);
}

fn b64(s: &str) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::new();
    for c in s.as_bytes().chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            o.push(if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    o
}

/// `Network.requestWillBeSent` среди событий (последнее с этим `requestId`, если задан).
fn sent<'a>(evs: &'a [Value], url: &str) -> Vec<&'a Value> {
    evs.iter().filter(|e| e["method"] == "Network.requestWillBeSent" && e["params"]["request"]["url"] == url).map(|e| &e["params"]).collect()
}

/// (л) `networkId` — это `requestId` события `Network.requestWillBeSent` того же запроса (`Fetch.pdl:226-228`;
/// `devtools_request_id`: `devtools_url_loader_interceptor.cc:887`, `:1831-1832`, `fetch_handler.cc:619-625`), и это
/// событие приходит раньше `Fetch.requestPaused`. Документ: браузер шлёт его при старте запроса навигации, до перехвата
/// (`navigation_request.cc:6166` → `network_handler.cc:3187-3277`, `requestId` = `loaderId` = `devtools_navigation_token`,
/// `devtools_instrumentation.cc:2748-2758`). Подресурс: blink шлёт его до запуска загрузки (`resource_fetcher.cc:2820` →
/// `inspector_network_agent.cc:1597`), в т. ч. для скрипта, которого ждёт разбор ещё не принятого документа.
#[test]
fn network_id_is_request_will_be_sent_id_and_comes_first() {
    let (port, _seen) = site();
    let mut t = pair_with(false);
    let r = t.fetch(9, "Network.enable", json!({}));
    assert!(r["error"].is_null(), "{r}");
    t.fetch(10, "Fetch.enable", json!({}));
    let url = format!("http://127.0.0.1:{port}/");
    t.go(11, &url);
    let evs = t.until("Fetch.requestPaused");
    let doc = &evs.last().unwrap()["params"];
    let started = evs.iter().find(|e| e["method"] == "Page.frameStartedNavigating").expect("frameStartedNavigating");
    let s = sent(&evs, &url);
    assert_eq!(s.len(), 1, "{evs:?}");
    assert_eq!(doc["networkId"], s[0]["requestId"], "{doc}");
    assert_eq!(s[0]["loaderId"], s[0]["requestId"], "{}", s[0]);
    assert_eq!(s[0]["loaderId"], started["params"]["loaderId"], "{started}");
    assert_eq!((&s[0]["type"], &s[0]["documentURL"]), (&json!("Document"), &json!(url)), "{}", s[0]);
    assert!(doc.get("redirectedRequestId").is_none(), "{doc}");
    t.fetch(12, "Fetch.continueRequest", json!({"requestId": doc["requestId"]}));
    let evs = t.until("Fetch.requestPaused");
    let js = &evs.last().unwrap()["params"];
    let s = sent(&evs, &format!("{url}s.js"));
    assert_eq!(s.len(), 1, "{evs:?}");
    assert_eq!(js["networkId"], s[0]["requestId"], "{js}");
    assert_eq!(s[0]["loaderId"], doc["networkId"], "{}", s[0]);
    assert_ne!(js["networkId"], doc["networkId"]);
    assert!(sent(&evs, &url).is_empty(), "requestWillBeSent документа — один раз: {evs:?}");
    t.fetch(13, "Fetch.continueRequest", json!({"requestId": js["requestId"]}));
    t.done(11);
    // Документ сообщён ровно один раз и за всю загрузку (ранняя рассылка не повторяется после ответа навигации).
    let evs = t.until("Page.loadEventFired");
    assert!(sent(&evs, &url).is_empty() && sent(&evs, &format!("{url}s.js")).is_empty(), "{evs:?}");
    assert!(evs.iter().any(|e| e["method"] == "Network.loadingFinished" && e["params"]["requestId"] == js["networkId"]), "{evs:?}");
}

/// (м) Без `Network.enable` ни у одной сессии `networkId` нет: идентификатор ставят только включённые обработчики
/// (`navigation_url_loader_impl.cc:323-325` → `MaybeAssignResourceRequestId`; у подресурса — проба агента blink, который
/// есть, пока `Network` включён: `inspector_network_agent.cc:2425`, `:2432`), и `requestWillBeSent` не шлются.
#[test]
fn no_network_id_without_network_domain() {
    let (port, _seen) = site();
    let mut t = pair_with(false);
    t.fetch(10, "Fetch.enable", json!({}));
    t.go(11, &format!("http://127.0.0.1:{port}/"));
    let evs = t.until("Fetch.requestPaused");
    let doc = &evs.last().unwrap()["params"];
    assert!(doc.get("networkId").is_none(), "{doc}");
    t.fetch(12, "Fetch.continueRequest", json!({"requestId": doc["requestId"]}));
    let mut evs2 = t.until("Fetch.requestPaused");
    let js = evs2.last().unwrap()["params"].clone();
    assert!(js.get("networkId").is_none(), "{js}");
    t.fetch(13, "Fetch.continueRequest", json!({"requestId": js["requestId"]}));
    t.done(11);
    evs2.extend(evs);
    assert!(!evs2.iter().any(|e| e["method"].as_str().is_some_and(|m| m.starts_with("Network."))), "{evs2:?}");
    // `Network.disable` снимает и `networkId`.
    let r = t.fetch(14, "Network.enable", json!({}));
    assert!(r["error"].is_null(), "{r}");
    t.fetch(15, "Network.disable", json!({}));
    let sb = t.sb.clone();
    eval(&mut t.b, 16, &sb, "fetch('/x').catch(() => {}); 1");
    let x = t.paused();
    assert!(x.get("networkId").is_none(), "{x}");
    t.fetch(17, "Fetch.continueRequest", json!({"requestId": x["requestId"]}));
}

/// (н) После `continueRequest`, `failRequest` и `fulfillRequest` события `Network.*` идут с `requestId` = `networkId`:
/// ответ и `loadingFinished`; у отказа — `loadingFailed` с `errorText` причины (`Failed` → `net::ERR_FAILED`,
/// `fetch_handler.cc` `NetErrorFromString`) без `blockedReason` (он только у `ERR_BLOCKED_BY_CLIENT`,
/// `inspector_network_agent.cc:498`); подставленный ответ — с кодом и заголовками из команды.
#[test]
fn network_events_follow_continue_fail_and_fulfill() {
    let (port, seen) = site();
    let mut t = pair_with(false);
    let url = format!("http://127.0.0.1:{port}/");
    let sb = t.sb.clone();
    send(&mut t.b, json!({"id": 9, "sessionId": sb, "method": "Page.navigate", "params": {"url": url}}));
    t.done(9);
    t.fetch(10, "Network.enable", json!({}));
    t.fetch(11, "Fetch.enable", json!({"patterns": [{"urlPattern": "*/c"}, {"urlPattern": "*/x"}, {"urlPattern": "*/y"}]}));
    eval(&mut t.b, 12, &sb, "window.got = {}; for (const p of ['c', 'x', 'y']) fetch('/' + p).then(r => r.text()).then(b => got[p] = b.length + ':' + b.slice(0, 6), () => got[p] = 'err'); 1");
    let mut ids = std::collections::HashMap::new();
    let mut evs = Vec::new();
    while ids.len() < 3 {
        evs.extend(t.until("Fetch.requestPaused"));
        let p = evs.last().unwrap()["params"].clone();
        let u = p["request"]["url"].as_str().unwrap().to_string();
        let s = sent(&evs, &u);
        assert_eq!(s.len(), 1, "requestWillBeSent до requestPaused: {evs:?}");
        assert_eq!(p["networkId"], s[0]["requestId"], "{p}");
        ids.insert(u.rsplit('/').next().unwrap().to_string(), p);
    }
    let net = |k: &str| ids[k]["networkId"].clone();
    t.fetch(13, "Fetch.continueRequest", json!({"requestId": ids["c"]["requestId"]}));
    t.fetch(14, "Fetch.failRequest", json!({"requestId": ids["x"]["requestId"], "errorReason": "Failed"}));
    t.fetch(15, "Fetch.fulfillRequest", json!({"requestId": ids["y"]["requestId"], "responseCode": 201, "responseHeaders": [{"name": "Content-Type", "value": "text/plain"}], "body": b64("ROUTED")}));
    let mut evs = Vec::new();
    let closed = |evs: &[Value], id: &Value| evs.iter().any(|e| e["params"]["requestId"] == *id && (e["method"] == "Network.loadingFinished" || e["method"] == "Network.loadingFailed"));
    while !["c", "x", "y"].iter().all(|k| closed(&evs, &net(k))) {
        evs.push(t.next());
    }
    let of = |m: &str, k: &str| evs.iter().find(|e| e["method"] == m && e["params"]["requestId"] == net(k)).map(|e| e["params"].clone());
    let c = of("Network.responseReceived", "c").expect("ответ continue");
    assert_eq!((&c["response"]["status"], &c["response"]["url"]), (&json!(200), &json!(format!("{url}c"))), "{c}");
    assert!(of("Network.loadingFinished", "c").is_some());
    let x = of("Network.loadingFailed", "x").expect("loadingFailed failRequest");
    assert_eq!((&x["errorText"], &x["canceled"]), (&json!("net::ERR_FAILED"), &json!(false)), "{x}");
    assert!(x.get("blockedReason").is_none(), "{x}");
    assert!(of("Network.responseReceived", "x").is_none());
    let y = of("Network.responseReceived", "y").expect("ответ fulfill");
    assert_eq!(y["response"]["status"], 201, "{y}");
    assert!(of("Network.loadingFinished", "y").is_some());
    assert_eq!((count(&seen, "/c"), count(&seen, "/x"), count(&seen, "/y")), (1, 0, 0));
    let mut got = Value::Null;
    for i in 0..100 {
        got = eval(&mut t.b, 20 + i, &sb, "Object.keys(got).length == 3 ? got : null");
        if !got.is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!((&got["x"], &got["y"]), (&json!("err"), &json!("6:ROUTED")), "{got}");
    assert!(got["c"].as_str().unwrap().ends_with(":<!DOCT"), "{got}");
}

/// (о) Редирект: запрос встаёт на паузу со своим адресом, `networkId` = `requestId` его `requestWillBeSent`, без
/// `redirectedRequestId` (он только у шага после редиректа, `devtools_url_loader_interceptor.cc:2031-2035`, `:1844`);
/// шаг на `/c` под шаблон `*/r` не подходит и не ждёт; ответ и `loadingFinished` — с тем же `requestId` и итоговым адресом.
#[test]
fn redirected_request_keeps_network_id() {
    let (port, seen) = site();
    let mut t = pair_with(false);
    let url = format!("http://127.0.0.1:{port}/");
    let sb = t.sb.clone();
    send(&mut t.b, json!({"id": 9, "sessionId": sb, "method": "Page.navigate", "params": {"url": url}}));
    t.done(9);
    t.fetch(10, "Network.enable", json!({}));
    t.fetch(11, "Fetch.enable", json!({"patterns": [{"urlPattern": "*/r"}]}));
    eval(&mut t.b, 12, &sb, "window.got = null; fetch('/r').then(r => r.url).then(u => got = u, () => got = 'err'); 1");
    let evs = t.until("Fetch.requestPaused");
    let p = &evs.last().unwrap()["params"];
    assert_eq!(p["request"]["url"], format!("{url}r"), "{p}");
    let s = sent(&evs, &format!("{url}r"));
    assert_eq!(s.len(), 1, "{evs:?}");
    assert_eq!(p["networkId"], s[0]["requestId"], "{p}");
    assert!(p.get("redirectedRequestId").is_none(), "{p}");
    assert_eq!(count(&seen, "/r"), 0);
    t.fetch(13, "Fetch.continueRequest", json!({"requestId": p["requestId"]}));
    let evs = t.until("Network.loadingFinished");
    let fin = &evs.last().unwrap()["params"];
    assert_eq!(fin["requestId"], p["networkId"], "{evs:?}");
    let resp = evs.iter().find(|e| e["method"] == "Network.responseReceived" && e["params"]["requestId"] == p["networkId"]).expect("responseReceived");
    assert_eq!(resp["params"]["response"]["url"], format!("{url}c"), "{resp}");
    assert!(!evs.iter().any(|e| e["method"] == "Fetch.requestPaused"), "{evs:?}");
    assert_eq!((count(&seen, "/r"), count(&seen, "/c")), (1, 1));
    let mut got = Value::Null;
    for i in 0..100 {
        got = eval(&mut t.b, 20 + i, &sb, "got");
        if !got.is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(got, json!(format!("{url}c")));
}
