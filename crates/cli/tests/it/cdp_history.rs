//! `untra cdp`: `Page.navigateToHistoryEntry` (так идут `goBack`/`goForward` Playwright и Puppeteer). Запись того же
//! документа (фрагмент, `pushState`) — обход внутри документа, как у Chrome (`DetermineActionForHistoryNavigation` →
//! `kSameDocument`): `popstate`/`hashchange`, `Page.navigatedWithinDocument`, без запроса документа и повторного
//! исполнения его скриптов; запись другого документа загружается заново. Оба режима: поток и процесс-движок.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Число запросов по путям.
type Hits = Arc<Mutex<HashMap<String, usize>>>;

/// Документ `/doc`: ссылка на фрагмент `#/active` во весь верх страницы; скрипт считает свои исполнения в
/// `sessionStorage` (переживает перезагрузку во вкладке) и пишет `popstate`/`hashchange` в журнал документа.
const DOC: &str = "<!DOCTYPE html><title>doc</title><body style=\"margin:0\">\
<a id=l href=\"#/active\" style=\"display:block;width:300px;height:60px\">active</a><script>\
sessionStorage.runs = String(Number(sessionStorage.runs || 0) + 1);\
window.log = [];\
addEventListener('popstate', e => log.push('pop:' + location.pathname + location.hash + ':' + JSON.stringify(e.state)));\
addEventListener('hashchange', e => log.push('hc:' + new URL(e.newURL).hash));\
</script>";

fn site() -> (u16, Hits) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let hits: Hits = Arc::default();
    let h = hits.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let h = h.clone();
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
                *h.lock().unwrap().entry(path.clone()).or_default() += 1;
                let (status, body) = match path.as_str() {
                    "/doc" => ("200 OK", DOC.to_string()),
                    "/other" => ("200 OK", "<!DOCTYPE html><title>other</title>".to_string()),
                    _ => ("404 Not Found", String::new()),
                };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    (port, hits)
}

fn hits(h: &Hits, path: &str) -> usize {
    h.lock().unwrap().get(path).copied().unwrap_or(0)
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

fn start(engine: &str) -> Cdp {
    let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .args(["cdp", "--profile", PROFILE, "--allow-private", "--port", "0", "--engine", engine])
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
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

fn connect(cdp: &Cdp) -> TcpStream {
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    write!(s, "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", cdp.port).unwrap();
    let mut r = String::new();
    s.read_to_string(&mut r).unwrap();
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

fn call(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> (Vec<Value>, Value) {
    send(s, json!({"id": id, "method": method, "params": params, "sessionId": sid}));
    let mut events = Vec::new();
    loop {
        let v = recv(s);
        if v["id"] == id {
            assert!(v["error"].is_null(), "{method}: {v}");
            return (events, v);
        }
        events.push(v);
    }
}

fn eval(s: &mut TcpStream, id: i64, sid: &str, expr: &str) -> Value {
    let (_, r) = call(s, id, sid, "Runtime.evaluate", json!({"expression": expr, "returnByValue": true}));
    r["result"]["result"]["value"].clone()
}

fn names(evs: &[Value]) -> Vec<&str> {
    evs.iter().filter_map(|e| e["method"].as_str()).collect()
}

/// Вкладка с `Page.enable`; номер сессии.
fn open_page(s: &mut TcpStream) -> String {
    send(s, json!({"id": 1, "method": "Target.createTarget", "params": {"url": "about:blank"}}));
    let tid = loop {
        let v = recv(s);
        if v["id"] == 1 {
            break v["result"]["targetId"].as_str().unwrap().to_string();
        }
    };
    send(s, json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": tid, "flatten": true}}));
    let sid = loop {
        let v = recv(s);
        if v["id"] == 2 {
            break v["result"]["sessionId"].as_str().unwrap().to_string();
        }
    };
    call(s, 3, &sid, "Page.enable", json!({}));
    sid
}

/// `Page.navigate` и события до `frameStoppedLoading`.
fn navigate_wait(s: &mut TcpStream, id: i64, sid: &str, url: &str) {
    let (_, r) = call(s, id, sid, "Page.navigate", json!({"url": url}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    while recv(s)["method"] != "Page.frameStoppedLoading" {}
}

/// `Page.navigateToHistoryEntry` к записи с номером `index` в `Page.getNavigationHistory`; события до ответа
/// и после него — до ответа на следующую команду.
fn go_to(s: &mut TcpStream, id: i64, sid: &str, index: usize) -> Vec<Value> {
    let (_, h) = call(s, id, sid, "Page.getNavigationHistory", json!({}));
    let entry = h["result"]["entries"][index]["id"].clone();
    assert!(entry.is_u64(), "{h}");
    let (mut evs, _) = call(s, id + 1, sid, "Page.navigateToHistoryEntry", json!({"entryId": entry}));
    // События после ответа (`r.after`) — до ответа на следующую команду.
    let (after, _) = call(s, id + 2, sid, "Page.getNavigationHistory", json!({}));
    evs.extend(after);
    evs
}

fn current_index(s: &mut TcpStream, id: i64, sid: &str) -> (u64, usize) {
    let (_, h) = call(s, id, sid, "Page.getNavigationHistory", json!({}));
    (h["result"]["currentIndex"].as_u64().unwrap(), h["result"]["entries"].as_array().unwrap().len())
}

/// Журнал `popstate`/`hashchange` документа с прошлого вызова и текущий адрес.
fn take_log(s: &mut TcpStream, id: i64, sid: &str) -> String {
    // Задача `hashchange` после ответа — до таймера.
    let expr = "new Promise(r => setTimeout(r, 0)).then(() => { const t = log.join(' ') + ' @ ' + location.pathname + location.hash; log = []; return t; })";
    let (_, r) = call(s, id, sid, "Runtime.evaluate", json!({"expression": expr, "awaitPromise": true, "returnByValue": true}));
    r["result"]["result"]["value"].as_str().unwrap_or_else(|| panic!("{r}")).to_string()
}

#[track_caller]
fn assert_within_document(evs: &[Value], url: &str) {
    let n = names(evs);
    let within: Vec<&Value> = evs.iter().filter(|e| e["method"] == "Page.navigatedWithinDocument").collect();
    assert_eq!(within.len(), 1, "{n:?}");
    assert_eq!(within[0]["params"]["url"], url, "{n:?}");
    for m in ["Page.frameNavigated", "Page.frameStartedLoading", "Page.lifecycleEvent", "Page.loadEventFired", "Page.domContentEventFired"] {
        assert!(!n.contains(&m), "{m}: {n:?}");
    }
}

/// goto → клик по ссылке `#/active` → `pushState` → назад, назад, вперёд, вперёд: документ загружен один раз, его
/// скрипт исполнен один раз, каждый шаг — `popstate` (и `hashchange` при смене фрагмента) и `navigatedWithinDocument`.
fn same_document_entries_are_traversed_in_place(engine: &str) {
    let (port, h) = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    let base = format!("http://127.0.0.1:{port}");
    navigate_wait(&mut s, 10, &sid, &format!("{base}/doc"));
    for (i, ty) in ["mouseMoved", "mousePressed", "mouseReleased"].into_iter().enumerate() {
        call(&mut s, 20 + i as i64, &sid, "Input.dispatchMouseEvent", json!({"type": ty, "x": 10, "y": 10, "button": "left", "clickCount": 1}));
    }
    // Навигация к фрагменту — `popstate`, затем `hashchange` (как Chrome).
    assert_eq!(take_log(&mut s, 29, &sid), "pop:/doc#/active:null hc:#/active @ /doc#/active");
    eval(&mut s, 30, &sid, "history.pushState({n: 1}, '', '/doc/state'); 1");
    assert_eq!(current_index(&mut s, 31, &sid), (2, 3));

    let evs = go_to(&mut s, 40, &sid, 1);
    assert_within_document(&evs, &format!("{base}/doc#/active"));
    // Другой путь (`/doc/state` -> `/doc#/active`): `hashchange` нет (Blink `EqualIgnoringFragmentIdentifier`).
    assert_eq!(take_log(&mut s, 43, &sid), "pop:/doc#/active:null @ /doc#/active");

    let evs = go_to(&mut s, 50, &sid, 0);
    assert_within_document(&evs, &format!("{base}/doc"));
    assert_eq!(take_log(&mut s, 53, &sid), "pop:/doc:null hc: @ /doc");

    let evs = go_to(&mut s, 60, &sid, 1);
    assert_within_document(&evs, &format!("{base}/doc#/active"));
    assert_eq!(take_log(&mut s, 63, &sid), "pop:/doc#/active:null hc:#/active @ /doc#/active");

    let evs = go_to(&mut s, 70, &sid, 2);
    assert_within_document(&evs, &format!("{base}/doc/state"));
    assert_eq!(take_log(&mut s, 73, &sid), "pop:/doc/state:{\"n\":1} @ /doc/state");

    assert_eq!(current_index(&mut s, 80, &sid), (2, 3));
    assert_eq!(eval(&mut s, 81, &sid, "sessionStorage.runs"), "1");
    assert_eq!(hits(&h, "/doc"), 1);
}

/// Запись другого документа загружается заново (`kDifferentDocument`): запрос документа, `frameNavigated`,
/// скрипт исполняется снова.
fn other_document_entry_is_loaded(engine: &str) {
    let (port, h) = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    let base = format!("http://127.0.0.1:{port}");
    navigate_wait(&mut s, 10, &sid, &format!("{base}/doc"));
    eval(&mut s, 11, &sid, "location.hash = '#x'; 1");
    navigate_wait(&mut s, 12, &sid, &format!("{base}/other"));
    assert_eq!(current_index(&mut s, 13, &sid), (2, 3));

    let mut evs = go_to(&mut s, 20, &sid, 1);
    while !names(&evs).contains(&"Page.frameStoppedLoading") {
        evs.push(recv(&mut s));
    }
    assert!(names(&evs).contains(&"Page.frameNavigated"), "{:?}", names(&evs));
    assert!(!names(&evs).contains(&"Page.navigatedWithinDocument"), "{:?}", names(&evs));
    assert_eq!(hits(&h, "/doc"), 2);
    assert_eq!(eval(&mut s, 30, &sid, "sessionStorage.runs + location.hash"), "2#x");
    assert_eq!(current_index(&mut s, 31, &sid), (1, 3));
}

macro_rules! both_engines {
    ($($name:ident),* $(,)?) => {
        mod thread {
            $(#[test] fn $name() { super::$name("thread") })*
        }
        mod process {
            $(#[test] fn $name() { super::$name("process") })*
        }
    };
}

both_engines!(same_document_entries_are_traversed_in_place, other_document_entry_is_loaded);
