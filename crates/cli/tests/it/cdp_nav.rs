//! `untra cdp`: навигация верхнего окна, начатая страницей (клик по ссылке, `location`, форма, `target=_blank`):
//! события CDP как у Chrome и загрузка нового документа тем же путём, что у `Page.navigate`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Сервер маршрутов: `/a` — ссылка на `/b`, форма POST и ссылка `_blank`; остальное — страница с заголовком по пути.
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
                let path = String::from_utf8_lossy(&data).split(' ').nth(1).unwrap_or("/").to_string();
                let body = if path == "/a" {
                    "<!DOCTYPE html><title>A</title><body style=\"margin:0\"><a id=l href=\"/b\" style=\"display:block;width:200px;height:50px\">go</a>\
<a id=m href=\"/b\" target=_blank style=\"display:block;width:200px;height:50px\">blank</a><form id=f method=post action=\"/p\"><input name=q value=1></form>".to_string()
                } else {
                    format!("<!DOCTYPE html><title>T{path}</title><body><script>window.at = location.pathname;</script>")
                };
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

fn names(evs: &[Value]) -> Vec<String> {
    evs.iter().map(|e| e["method"].as_str().unwrap().to_string()).collect()
}

#[track_caller]
fn pos(evs: &[Value], m: &str) -> usize {
    match evs.iter().position(|e| e["method"] == m) {
        Some(i) => i,
        None => panic!("нет {m}: {:?}", names(evs)),
    }
}

fn click(s: &mut TcpStream, id: i64, sid: &str, x: i64, y: i64, modifiers: i64) -> Vec<Value> {
    call(s, id, Some(sid), "Input.dispatchMouseEvent", json!({"type": "mouseMoved", "x": x, "y": y}));
    call(s, id + 1, Some(sid), "Input.dispatchMouseEvent", json!({"type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1, "modifiers": modifiers}));
    let (evs, r) = call(s, id + 2, Some(sid), "Input.dispatchMouseEvent", json!({"type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1, "modifiers": modifiers}));
    assert!(r["error"].is_null(), "{r}");
    evs
}

fn start_page(port: u16) -> (Cdp, TcpStream, String) {
    let cdp = start();
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    call(&mut s, 10, Some(&sid), "Network.enable", json!({}));
    call(&mut s, 11, Some(&sid), "Runtime.enable", json!({}));
    navigate_wait(&mut s, 12, &sid, &format!("http://127.0.0.1:{port}/a"));
    (cdp, s, sid)
}

#[test]
fn click_on_link_loads_second_document_with_chrome_events() {
    let port = site();
    let (_cdp, mut s, sid) = start_page(port);
    let first = call(&mut s, 20, Some(&sid), "Page.getFrameTree", json!({})).1["result"]["frameTree"]["frame"]["loaderId"].clone();
    let evs = click(&mut s, 30, &sid, 10, 10, 0);
    let n = names(&evs);
    let order = ["Page.frameRequestedNavigation", "Page.frameStartedNavigating", "Page.frameStartedLoading", "Network.requestWillBeSent", "Page.frameNavigated", "Page.loadEventFired", "Page.frameStoppedLoading"];
    let at: Vec<usize> = order.iter().map(|m| pos(&evs, m)).collect();
    assert!(at.windows(2).all(|w| w[0] < w[1]), "{n:?}");
    let url = format!("http://127.0.0.1:{port}/b");
    let req = &evs[at[0]]["params"];
    assert_eq!((req["reason"].as_str(), req["url"].as_str(), req["disposition"].as_str()), (Some("anchorClick"), Some(url.as_str()), Some("currentTab")), "{req}");
    let started = &evs[at[1]]["params"];
    assert_eq!(started["navigationType"], "differentDocument");
    let sent = &evs[at[3]]["params"];
    assert_eq!(sent["type"], "Document");
    assert_eq!(sent["initiator"], json!({"type": "other"}));
    assert_eq!(sent["hasUserGesture"], true);
    let nav = &evs[at[4]]["params"]["frame"];
    assert_eq!(started["loaderId"], sent["loaderId"]);
    assert_eq!(sent["loaderId"], nav["loaderId"]);
    assert_ne!(nav["loaderId"], first);
    assert_eq!(nav["url"], url);
    assert_eq!(eval(&mut s, 40, &sid, "location.pathname + '|' + window.at"), "/b|/b");
    let (_, h) = call(&mut s, 41, Some(&sid), "Page.getNavigationHistory", json!({}));
    assert_eq!(h["result"]["entries"].as_array().unwrap().len(), 2, "{h}");
    assert_eq!(h["result"]["currentIndex"], 1);
    let first_entry = h["result"]["entries"][0]["id"].clone();
    call(&mut s, 42, Some(&sid), "Page.navigateToHistoryEntry", json!({"entryId": first_entry}));
    assert_eq!(eval(&mut s, 43, &sid, "location.pathname"), "/a");
}

/// Дочитывает события до `frameStoppedLoading` включительно.
fn until_stopped(s: &mut TcpStream, mut evs: Vec<Value>) -> Vec<Value> {
    while !evs.iter().any(|e| e["method"] == "Page.frameStoppedLoading") {
        evs.push(recv(s));
    }
    evs
}

/// Имена событий; у `lifecycleEvent` — с видом.
fn life_names(evs: &[Value]) -> Vec<String> {
    evs.iter()
        .map(|e| match e["params"]["name"].as_str().filter(|_| e["method"] == "Page.lifecycleEvent") {
            Some(n) => format!("lifecycle:{n}"),
            None => e["method"].as_str().unwrap().to_string(),
        })
        .collect()
}

/// `order` идут в `got` по порядку, каждый — ровно один раз.
fn assert_sequence(got: &[String], order: &[&str]) {
    for m in order {
        assert_eq!(got.iter().filter(|g| g == m).count(), 1, "{m} не один раз: {got:?}");
    }
    let at: Vec<usize> = order.iter().map(|m| got.iter().position(|g| g == m).unwrap()).collect();
    assert!(at.windows(2).all(|w| w[0] < w[1]), "порядок {order:?}: {got:?}");
}

#[test]
fn link_click_and_history_back_have_full_chrome_sequence() {
    let port = site();
    let (_cdp, mut s, sid) = start_page(port);
    call(&mut s, 20, Some(&sid), "Page.setLifecycleEventsEnabled", json!({"enabled": true}));
    // Клик по ссылке: навигация, начатая страницей, — от запроса до остановки загрузки
    // (`frame_loader.cc:999` `FrameRequestedNavigation`; фиксация и загрузка — рендерер, остановка — браузер).
    let clicked = click(&mut s, 30, &sid, 10, 10, 0);
    let evs = until_stopped(&mut s, clicked);
    let got = life_names(&evs);
    assert_sequence(&got, &["Page.frameRequestedNavigation", "Page.frameStartedNavigating", "Page.frameStartedLoading", "lifecycle:init", "Page.frameNavigated", "Page.domContentEventFired", "lifecycle:DOMContentLoaded", "Page.loadEventFired", "lifecycle:load", "Page.frameStoppedLoading"]);
    let loader = evs[pos(&evs, "Page.frameNavigated")]["params"]["frame"]["loaderId"].clone();
    for e in evs.iter().filter(|e| e["method"] == "Page.lifecycleEvent") {
        assert_eq!(e["params"]["loaderId"], loader, "события жизненного цикла — нового документа: {e}");
    }
    assert_eq!(eval(&mut s, 40, &sid, "location.pathname"), "/b");
    // Назад, как Playwright `goBack`: ответ `navigateToHistoryEntry` — при передаче на фиксацию, до событий рендерера.
    let (_, h) = call(&mut s, 41, Some(&sid), "Page.getNavigationHistory", json!({}));
    let back = h["result"]["entries"][0]["id"].clone();
    let (before, r) = call(&mut s, 42, Some(&sid), "Page.navigateToHistoryEntry", json!({"entryId": back}));
    assert!(r["error"].is_null(), "{r}");
    let pre = life_names(&before);
    assert_sequence(&pre, &["Page.frameStartedNavigating", "Page.frameStartedLoading"]);
    assert_eq!(before[pos(&before, "Page.frameStartedNavigating")]["params"]["navigationType"], "historyDifferentDocument");
    assert!(!pre.iter().any(|n| n == "Page.frameNavigated" || n.starts_with("lifecycle:")), "до ответа — только начало навигации: {pre:?}");
    let evs = until_stopped(&mut s, Vec::new());
    assert_sequence(&life_names(&evs), &["lifecycle:init", "Page.frameNavigated", "Page.domContentEventFired", "lifecycle:DOMContentLoaded", "Page.loadEventFired", "lifecycle:load", "Page.frameStoppedLoading"]);
    assert_eq!(eval(&mut s, 43, &sid, "location.pathname"), "/a");
    // Загрузка снова завершена: следующий клик снова начинает её.
    let clicked = click(&mut s, 50, &sid, 10, 10, 0);
    let evs = until_stopped(&mut s, clicked);
    assert_sequence(&life_names(&evs), &["Page.frameRequestedNavigation", "Page.frameStartedLoading", "Page.frameNavigated", "lifecycle:load", "Page.frameStoppedLoading"]);
}

#[test]
fn script_location_and_reload() {
    let port = site();
    let (_cdp, mut s, sid) = start_page(port);
    let (evs, r) = call(&mut s, 20, Some(&sid), "Runtime.evaluate", json!({"expression": "location.href = '/c'; 1", "returnByValue": true}));
    assert_eq!(r["result"]["result"]["value"], 1, "{r}");
    let req = &evs[pos(&evs, "Page.frameRequestedNavigation")]["params"];
    assert_eq!(req["reason"], "scriptInitiated");
    assert_eq!(req["url"], format!("http://127.0.0.1:{port}/c"));
    // Запрос документа `/c` (значок прежнего документа Chrome запрашивает после `frameStoppedLoading` — он может прийти раньше).
    let sent = &evs.iter().find(|e| e["method"] == "Network.requestWillBeSent" && e["params"]["request"]["url"] == format!("http://127.0.0.1:{port}/c")).unwrap_or_else(|| panic!("нет запроса /c: {:?}", names(&evs)))["params"];
    assert_eq!(sent["initiator"]["type"], "script");
    assert_eq!(sent["hasUserGesture"], false);
    assert_eq!(eval(&mut s, 21, &sid, "window.at"), "/c");
    let (evs, _) = call(&mut s, 22, Some(&sid), "Runtime.evaluate", json!({"expression": "location.reload()"}));
    let req = &evs[pos(&evs, "Page.frameRequestedNavigation")]["params"];
    assert_eq!(req["reason"], "reload");
    assert_eq!(evs[pos(&evs, "Page.frameStartedNavigating")]["params"]["navigationType"], "reload");
    let (_, h) = call(&mut s, 23, Some(&sid), "Page.getNavigationHistory", json!({}));
    assert_eq!(h["result"]["entries"].as_array().unwrap().len(), 2, "перезагрузка не добавляет запись: {h}");
    // Одна навигация на запрос: ничего не осталось к исполнению.
    let (evs, _) = call(&mut s, 24, Some(&sid), "Runtime.evaluate", json!({"expression": "1"}));
    assert!(!names(&evs).contains(&"Page.frameRequestedNavigation".to_string()), "{:?}", names(&evs));
}

#[test]
fn blank_target_opens_new_tab_and_post_is_reported() {
    let port = site();
    let (_cdp, mut s, sid) = start_page(port);
    call(&mut s, 19, None, "Target.setDiscoverTargets", json!({"discover": true}));
    let mut evs = click(&mut s, 20, &sid, 10, 60, 0);
    let req = &evs[pos(&evs, "Page.frameRequestedNavigation")]["params"];
    assert_eq!((req["reason"].as_str(), req["disposition"].as_str()), (Some("anchorClick"), Some("newTab")), "{req}");
    assert!(!names(&evs).contains(&"Page.frameNavigated".to_string()), "текущая страница не уходит");
    // Окно грузится само по себе, щелчок его не ждёт: адрес сообщает `Target.targetInfoChanged`.
    while !evs.iter().any(|e| e["method"] == "Target.targetInfoChanged" && e["params"]["targetInfo"]["openerId"].is_string()) {
        evs.push(recv(&mut s));
    }
    assert_eq!(eval(&mut s, 21, &sid, "location.pathname"), "/a");
    let (_, t) = call(&mut s, 22, None, "Target.getTargets", json!({}));
    let pages: Vec<&Value> = t["result"]["targetInfos"].as_array().unwrap().iter().filter(|t| t["type"] == "page").collect();
    assert_eq!(pages.len(), 2, "{t}");
    assert!(pages.iter().any(|p| p["url"].as_str().is_some_and(|u| u.ends_with("/b")) && p["openerId"].is_string()), "{t}");
    // POST: запрос сообщён (`formSubmissionPost`).
    let (evs, _) = call(&mut s, 23, Some(&sid), "Runtime.evaluate", json!({"expression": "document.getElementById('f').submit()"}));
    let req = &evs[pos(&evs, "Page.frameRequestedNavigation")]["params"];
    assert_eq!(req["reason"], "formSubmissionPost");
    assert_eq!(req["url"], format!("http://127.0.0.1:{port}/p"));
}

/// Запрос, принятый сервером: метод, путь, заголовки (имена в нижнем регистре) и тело.
#[derive(Clone, Debug)]
struct Seen {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

type Log = std::sync::Arc<std::sync::Mutex<Vec<Seen>>>;

/// Сервер с журналом запросов: `/a` — ссылка и POST-форма с кнопкой отправки, `/p` отвечает 302 на `/after`,
/// `/stop` — страница, гасящая `keydown`; остальное — страница с заголовком по пути.
fn recording_site() -> (u16, Log) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log: Log = Default::default();
    let shared = log.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let log = shared.clone();
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                let head_end = loop {
                    if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&data[..head_end]).to_string();
                let mut lines = head.split("\r\n");
                let mut first = lines.next().unwrap_or("").split(' ');
                let (method, path) = (first.next().unwrap_or("").to_string(), first.next().unwrap_or("/").to_string());
                let headers: Vec<(String, String)> =
                    lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())).collect();
                let want: usize = headers.iter().find(|(k, _)| k == "content-length").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
                while data.len() < head_end + want {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let body = String::from_utf8_lossy(&data[head_end..]).to_string();
                let is_post = method == "POST";
                log.lock().unwrap().push(Seen { method, path: path.clone(), headers, body });
                let redirect = match path.as_str() {
                    "/p" => Some(("302 Found", "/after")),
                    "/self" if is_post => Some(("302 Found", "/self")),
                    "/p307" => Some(("307 Temporary Redirect", "/after307")),
                    "/p303" => Some(("303 See Other", "/after")),
                    _ => None,
                };
                if let Some((status, to)) = redirect {
                    let _ = write!(s, "HTTP/1.1 {status}\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                }
                let page = match path.as_str() {
                    "/a" => "<!DOCTYPE html><title>A</title><body style=\"margin:0\"><a id=l href=\"/b\" style=\"display:block;width:200px;height:50px\">go</a>\
<form method=post action=\"/p\" style=\"margin:0\"><input type=hidden name=q value=1><button type=submit style=\"display:block;width:200px;height:50px;margin:0\">send</button></form><form id=g method=post action=\"/ok\"><input type=hidden name=q value=2></form>\
<form id=h method=post action=\"/p\"><input type=hidden name=q value=3></form><form id=r method=post action=\"/rep\"><input type=hidden name=q value=4></form>\
<form id=s method=post action=\"/self\"><input type=hidden name=q value=5></form><form id=t method=post action=\"/p307\"><input type=hidden name=q value=6></form><form id=u method=post action=\"/p303\"><input type=hidden name=q value=7></form><form id=e method=post action=\"/ok\"></form><a id=m href=\"/b\" target=_blank style=\"display:block;width:200px;height:50px\">blank</a>",
                    "/rep" => "<!DOCTYPE html><title>R</title><body><script>location.replace('/after2')</script>",
                    "/stop" => "<!DOCTYPE html><title>S</title><body><script>addEventListener('keydown', e => e.preventDefault());</script>",
                    _ => "<!DOCTYPE html><title>T</title><body>",
                };
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
            });
        }
    });
    (port, log)
}

/// Запросы к `path` (ждёт, пока их станет не меньше `n`).
#[track_caller]
fn requests(log: &Log, path: &str, n: usize) -> Vec<Seen> {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let got: Vec<Seen> = log.lock().unwrap().iter().filter(|r| r.path == path).cloned().collect();
        if got.len() >= n || std::time::Instant::now() > end {
            assert!(got.len() >= n, "запросов к {path}: {} из {n}", got.len());
            return got;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn key(s: &mut TcpStream, id: i64, sid: &str, ty: &str, vk: i64, native: i64) {
    let (_, r) = call(
        s,
        id,
        Some(sid),
        "Input.dispatchKeyEvent",
        json!({"type": ty, "key": "F5", "code": "F5", "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": native}),
    );
    assert!(r["error"].is_null(), "{r}");
}

#[test]
fn submit_button_click_posts_form_and_follows_redirect_as_get() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    click(&mut s, 20, &sid, 10, 70, 0);
    let post = &requests(&log, "/p", 1)[0];
    let origin = format!("http://127.0.0.1:{port}");
    assert_eq!(post.method, "POST");
    assert_eq!(post.body, "q=1");
    assert_eq!(post.header("content-type"), Some("application/x-www-form-urlencoded"));
    assert_eq!(post.header("origin"), Some(origin.as_str()));
    assert_eq!(post.header("referer"), Some(format!("{origin}/a").as_str()));
    assert_eq!(post.header("sec-fetch-site"), Some("same-origin"));
    assert_eq!(post.header("sec-fetch-user"), Some("?1"));
    let after = &requests(&log, "/after", 1)[0];
    assert_eq!(after.method, "GET");
    assert_eq!(after.body, "");
    // Chromium: смена метода при редиректе снимает `Origin` (`net/url_request/redirect_util.cc:44-54`).
    assert_eq!(after.header("origin"), None);
    assert_eq!(eval(&mut s, 30, &sid, "location.pathname"), "/after");
}

#[test]
fn link_click_carries_referer_and_same_origin() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    click(&mut s, 20, &sid, 10, 10, 0);
    let req = &requests(&log, "/b", 1)[0];
    assert_eq!(req.header("referer"), Some(format!("http://127.0.0.1:{port}/a").as_str()));
    assert_eq!(req.header("sec-fetch-site"), Some("same-origin"));
    assert_eq!(req.header("sec-fetch-user"), Some("?1"));
}

#[test]
fn page_navigate_is_not_web_triggerable_so_sec_fetch_user_is_set() {
    let (port, log) = recording_site();
    let (_cdp, _s, _sid) = start_page(port);
    let req = &requests(&log, "/a", 1)[0];
    assert_eq!(req.header("sec-fetch-user"), Some("?1"));
    assert_eq!(req.header("sec-fetch-site"), Some("none"));
    assert_eq!(req.header("referer"), None);
}

#[test]
fn f5_reloads_with_validation_unless_keydown_is_cancelled() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    key(&mut s, 20, &sid, "rawKeyDown", 116, 116);
    key(&mut s, 21, &sid, "keyUp", 116, 116);
    let second = &requests(&log, "/a", 2)[1];
    assert_eq!(second.header("cache-control"), Some("max-age=0"));
    assert_eq!(second.header("sec-fetch-user"), Some("?1"));
    assert_eq!(second.header("sec-fetch-site"), Some("none"));
    assert_eq!(second.header("referer"), None);
    // без нативного кода событие браузеру не уходит; отменённый `keydown` страница оставляет себе
    key(&mut s, 22, &sid, "rawKeyDown", 116, 0);
    navigate_wait(&mut s, 23, &sid, &format!("http://127.0.0.1:{port}/stop"));
    key(&mut s, 24, &sid, "rawKeyDown", 116, 116);
    assert_eq!(eval(&mut s, 25, &sid, "location.pathname"), "/stop");
    assert_eq!(requests(&log, "/a", 1).len(), 2, "лишних перезагрузок нет");
    assert_eq!(log.lock().unwrap().iter().filter(|r| r.path == "/stop").count(), 1);
}

fn evaluate(s: &mut TcpStream, id: i64, sid: &str, expr: &str) {
    let (_, r) = call(s, id, Some(sid), "Runtime.evaluate", json!({"expression": expr}));
    assert!(r["error"].is_null(), "{r}");
}

#[test]
fn script_reload_without_gesture_is_a_document_navigation() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    evaluate(&mut s, 20, &sid, "location.reload()");
    let second = &requests(&log, "/a", 2)[1];
    // `location.reload()` — переход LINK документа: `?1` только от жеста; реферер — документ (`frame_loader.cc:204-218`)
    assert_eq!(second.header("sec-fetch-user"), None);
    assert_eq!(second.header("referer"), Some(format!("http://127.0.0.1:{port}/a").as_str()));
    assert_eq!(second.header("sec-fetch-site"), Some("same-origin"));
    assert_eq!(second.header("cache-control"), Some("max-age=0"));
}

#[test]
fn navigate_with_web_triggerable_transition_has_no_sec_fetch_user() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    let (_, r) = call(&mut s, 20, Some(&sid), "Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/b"), "transitionType": "link"}));
    assert!(r["error"].is_null(), "{r}");
    assert_eq!(requests(&log, "/b", 1)[0].header("sec-fetch-user"), None);
    call(&mut s, 21, Some(&sid), "Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/c"), "transitionType": "typed"}));
    assert_eq!(requests(&log, "/c", 1)[0].header("sec-fetch-user"), Some("?1"));
}

#[test]
fn blank_target_popup_carries_opener_as_initiator() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    click(&mut s, 20, &sid, 10, 120, 0);
    let req = &requests(&log, "/b", 1)[0];
    assert_eq!(req.header("sec-fetch-user"), Some("?1"));
    assert_eq!(req.header("sec-fetch-site"), Some("same-origin"));
    assert_eq!(req.header("referer"), Some(format!("http://127.0.0.1:{port}/a").as_str()));
    // `window.open` без жеста блокируется, запроса нет (блокировщик всплывающих окон)
    evaluate(&mut s, 30, &sid, "window.open('/d')");
    evaluate(&mut s, 31, &sid, "window.open('/d', '_blank', 'noopener')");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(log.lock().unwrap().iter().all(|r| r.path != "/d"));
    // Навигация своего окна из того же скрипта идёт до ответа команды, сколько бы окон ни стояло перед ней
    evaluate(&mut s, 32, &sid, "for (let i = 0; i < 20; i++) window.open('/d', '_blank', 'noopener'); location.href = '/c'");
    assert!(log.lock().unwrap().iter().any(|r| r.path == "/c"), "навигация своего окна не исполнена командой");
    assert!(log.lock().unwrap().iter().all(|r| r.path != "/d"));
}

#[test]
fn reload_of_post_document_repeats_post_with_body() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    evaluate(&mut s, 20, &sid, "document.getElementById('g').submit()");
    let first = &requests(&log, "/ok", 1)[0];
    assert_eq!((first.method.as_str(), first.body.as_str()), ("POST", "q=2"));
    for (i, params) in [json!({}), json!({"ignoreCache": false})].into_iter().enumerate() {
        call(&mut s, 30 + i as i64, Some(&sid), "Page.reload", params);
        let again = &requests(&log, "/ok", 2 + i)[1 + i];
        assert_eq!((again.method.as_str(), again.body.as_str()), ("POST", "q=2"));
        assert_eq!(again.header("origin"), Some(format!("http://127.0.0.1:{port}").as_str()));
    }
    // `location.reload()` документа от `POST` тоже повторяет `POST`
    evaluate(&mut s, 40, &sid, "location.reload()");
    assert_eq!(requests(&log, "/ok", 4)[3].body, "q=2");
}

#[test]
fn history_traversal_to_link_entry_has_no_sec_fetch_user() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    click(&mut s, 20, &sid, 10, 10, 0);
    assert_eq!(requests(&log, "/b", 1)[0].header("sec-fetch-user"), Some("?1"));
    navigate_wait(&mut s, 30, &sid, &format!("http://127.0.0.1:{port}/c"));
    let (_, h) = call(&mut s, 31, Some(&sid), "Page.getNavigationHistory", json!({}));
    let entries = h["result"]["entries"].as_array().unwrap();
    let b = entries.iter().find(|e| e["url"].as_str().is_some_and(|u| u.ends_with("/b"))).unwrap()["id"].clone();
    call(&mut s, 32, Some(&sid), "Page.navigateToHistoryEntry", json!({"entryId": b}));
    assert_eq!(requests(&log, "/b", 2)[1].header("sec-fetch-user"), None);
    // запись, созданная `Page.navigate` (TYPED), — с `?1`
    let a = entries[0]["id"].clone();
    call(&mut s, 33, Some(&sid), "Page.navigateToHistoryEntry", json!({"entryId": a}));
    assert_eq!(requests(&log, "/a", 2)[1].header("sec-fetch-user"), Some("?1"));
}

#[test]
fn reload_after_post_redirected_to_get_is_get() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    evaluate(&mut s, 20, &sid, "document.getElementById('h').submit()");
    assert_eq!(requests(&log, "/after", 1)[0].method, "GET");
    // запись хранит метод фиксации (`navigation_request.cc:4029`, `navigation_controller_impl.cc:2489`, `:4954`): `GET` без тела
    call(&mut s, 30, Some(&sid), "Page.reload", json!({}));
    let again = &requests(&log, "/after", 2)[1];
    assert_eq!((again.method.as_str(), again.body.as_str()), ("GET", ""));
    evaluate(&mut s, 31, &sid, "location.reload()");
    assert_eq!(requests(&log, "/after", 3)[2].method, "GET");
    assert_eq!(log.lock().unwrap().iter().filter(|r| r.path == "/p").count(), 1, "POST не повторялся");
}

/// `POST /self` → 302 → `/self`: адрес тот же, метод фиксации `GET` (`redirect_info.cc:29-33`).
#[test]
fn reload_after_post_redirected_to_same_url_is_get() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    evaluate(&mut s, 20, &sid, "document.getElementById('s').submit()");
    let all = requests(&log, "/self", 2);
    assert_eq!((all[0].method.as_str(), all[1].method.as_str()), ("POST", "GET"));
    call(&mut s, 30, Some(&sid), "Page.reload", json!({}));
    let again = &requests(&log, "/self", 3)[2];
    assert_eq!((again.method.as_str(), again.body.as_str()), ("GET", ""));
    evaluate(&mut s, 31, &sid, "location.reload()");
    let again = &requests(&log, "/self", 4)[3];
    assert_eq!((again.method.as_str(), again.body.as_str()), ("GET", ""));
    let posts = log.lock().unwrap().iter().filter(|r| r.path == "/self" && r.method == "POST").count();
    assert_eq!(posts, 1, "POST не повторялся");
}

/// `POST` → 307 → `/after307`: метод и тело сохраняются, запись — `POST` (`redirect_info.cc:19-33`).
#[test]
fn reload_after_post_redirected_307_repeats_post_with_body() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    evaluate(&mut s, 20, &sid, "document.getElementById('t').submit()");
    let first = &requests(&log, "/after307", 1)[0];
    assert_eq!((first.method.as_str(), first.body.as_str()), ("POST", "q=6"));
    let origin = format!("http://127.0.0.1:{port}");
    call(&mut s, 30, Some(&sid), "Page.reload", json!({}));
    let again = &requests(&log, "/after307", 2)[1];
    assert_eq!((again.method.as_str(), again.body.as_str()), ("POST", "q=6"));
    assert_eq!(again.header("origin"), Some(origin.as_str()));
    key(&mut s, 31, &sid, "rawKeyDown", 116, 116);
    key(&mut s, 32, &sid, "keyUp", 116, 116);
    let again = &requests(&log, "/after307", 3)[2];
    assert_eq!((again.method.as_str(), again.body.as_str()), ("POST", "q=6"));
    assert_eq!(again.header("origin"), Some(origin.as_str()));
}

/// `POST` → 303 → `/after`: `GET`.
#[test]
fn reload_after_post_redirected_303_is_get() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    evaluate(&mut s, 20, &sid, "document.getElementById('u').submit()");
    assert_eq!(requests(&log, "/after", 1)[0].method, "GET");
    call(&mut s, 30, Some(&sid), "Page.reload", json!({}));
    let again = &requests(&log, "/after", 2)[1];
    assert_eq!((again.method.as_str(), again.body.as_str()), ("GET", ""));
    assert_eq!(log.lock().unwrap().iter().filter(|r| r.path == "/p303").count(), 1, "POST не повторялся");
}

#[test]
fn replace_after_post_makes_a_fresh_get_entry() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    evaluate(&mut s, 20, &sid, "document.getElementById('r').submit()");
    assert_eq!(requests(&log, "/after2", 1)[0].method, "GET");
    assert_eq!(eval(&mut s, 21, &sid, "location.pathname"), "/after2");
    call(&mut s, 30, Some(&sid), "Page.reload", json!({}));
    assert_eq!(requests(&log, "/after2", 2)[1].method, "GET");
    assert_eq!(log.lock().unwrap().iter().filter(|r| r.path == "/rep").count(), 1, "POST не повторялся");
}

#[test]
fn history_traversal_to_post_entry_does_not_reach_the_network() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    evaluate(&mut s, 20, &sid, "document.getElementById('g').submit()");
    requests(&log, "/ok", 1);
    navigate_wait(&mut s, 30, &sid, &format!("http://127.0.0.1:{port}/c"));
    let (_, h) = call(&mut s, 31, Some(&sid), "Page.getNavigationHistory", json!({}));
    let ok = h["result"]["entries"].as_array().unwrap().iter().find(|e| e["url"].as_str().is_some_and(|u| u.ends_with("/ok"))).unwrap()["id"].clone();
    let (evs, _) = call(&mut s, 32, Some(&sid), "Page.navigateToHistoryEntry", json!({"entryId": ok}));
    // `LOAD_ONLY_FROM_CACHE` (`navigation_request.cc:333-337`): запроса нет, загрузка завершается ошибкой
    assert!(evs.iter().any(|e| e["method"] == "Page.frameStoppedLoading"), "{:?}", names(&evs));
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(log.lock().unwrap().iter().filter(|r| r.path == "/ok").count(), 1);
    assert_eq!(eval(&mut s, 33, &sid, "location.pathname"), "/c");
}

#[test]
fn address_bar_transition_has_no_sec_fetch_user() {
    let (port, log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    // основной тип `FROM_ADDRESS_BAR | FROM_API` — LINK (квалификатор снимается), web-triggerable (`page_transition_types.cc:64-75`)
    call(&mut s, 20, Some(&sid), "Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/b"), "transitionType": "address_bar"}));
    assert_eq!(requests(&log, "/b", 1)[0].header("sec-fetch-user"), None);
    for (i, ty) in ["auto_bookmark", "generated", "auto_toplevel", "reload", "keyword", "keyword_generated", "other"].into_iter().enumerate() {
        let path = format!("/t{i}");
        call(&mut s, 30 + i as i64, Some(&sid), "Page.navigate", json!({"url": format!("http://127.0.0.1:{port}{path}"), "transitionType": ty}));
        assert_eq!(requests(&log, &path, 1)[0].header("sec-fetch-user"), Some("?1"), "{ty}");
    }
}

#[test]
fn post_data_entries_only_for_non_empty_body() {
    let (port, _log) = recording_site();
    let (_cdp, mut s, sid) = start_page(port);
    let post = |evs: &[Value]| evs.iter().find(|e| e["method"] == "Network.requestWillBeSent" && e["params"]["request"]["method"] == "POST").unwrap()["params"]["request"].clone();
    let (evs, _) = call(&mut s, 20, Some(&sid), "Runtime.evaluate", json!({"expression": "document.getElementById('g').submit()"}));
    let full = post(&evs);
    // `network_handler.cc:3229-3239`: `hasPostData`, `postData` и записи — при непустом байтовом теле
    assert_eq!((full["hasPostData"].clone(), full["postData"].clone(), full["postDataEntries"][0]["bytes"].clone()), (json!(true), json!("q=2"), json!("cT0y")));
    navigate_wait(&mut s, 30, &sid, &format!("http://127.0.0.1:{port}/a"));
    let (evs, _) = call(&mut s, 31, Some(&sid), "Runtime.evaluate", json!({"expression": "document.getElementById('e').submit()"}));
    let empty = post(&evs);
    // у пустого тела `GetPostData` ложен (`network_handler.cc:810-829`): записей нет
    assert_eq!(empty["hasPostData"], true);
    assert!(empty["postData"].is_null() && empty["postDataEntries"].is_null(), "{empty}");
}
