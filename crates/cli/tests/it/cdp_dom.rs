//! `untra cdp`: домены `DOM`/`CSS`/`Overlay` (Blink `InspectorDOMAgent`, `InspectorCSSAgent`,
//! `InspectorOverlayAgent`): `nodeId` из карты сессии, `DOM.setChildNodes` по пути к узлу, сброс карты
//! с `DOM.documentUpdated` при новом документе. Оба режима: поток и процесс-движок.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// `/doc`: пробельный текст между элементами (`childNodeCount` его не считает), комментарий,
/// единственный текстовый ребёнок у `p`, `span` и `title`.
const DOC: &str = "<!DOCTYPE html><html><head><title>t</title></head><body>\n\
<div id=a style=\"display:flex;color:rgb(1, 2, 3)\"><p>x</p><span>y</span></div>\n<!--c--></body></html>";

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
                let (status, body) = match path.as_str() {
                    "/doc" => ("200 OK", DOC),
                    "/next" => ("200 OK", "<!DOCTYPE html><title>next</title><p>n</p>"),
                    _ => ("404 Not Found", ""),
                };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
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

fn start(engine: &str) -> Cdp {
    let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .args(["cdp", "--profile", PROFILE, "--allow-private", "--port", "0", "--engine", engine])
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    // предупреждения загрузки профиля идут раньше адреса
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

/// Команда сессии: события до ответа и ответ (с ошибкой или без).
fn call(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> (Vec<Value>, Value) {
    send(s, json!({"id": id, "method": method, "params": params, "sessionId": sid}));
    let mut events = Vec::new();
    loop {
        let v = recv(s);
        if v["id"] == id {
            return (events, v);
        }
        events.push(v);
    }
}

/// Команда без ошибки: события и `result`.
fn ok(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> (Vec<Value>, Value) {
    let (evs, r) = call(s, id, sid, method, params);
    assert!(r["error"].is_null(), "{method}: {r}");
    (evs, r["result"].clone())
}

/// Сообщение ошибки команды.
fn err(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> String {
    let (_, r) = call(s, id, sid, method, params);
    r["error"]["message"].as_str().unwrap_or_else(|| panic!("{method}: нет ошибки: {r}")).to_string()
}

fn names(evs: &[Value]) -> Vec<&str> {
    evs.iter().filter_map(|e| e["method"].as_str()).collect()
}

/// События `DOM.setChildNodes`: (`parentId`, `nodes`).
fn child_sets(evs: &[Value]) -> Vec<(i64, Vec<Value>)> {
    evs.iter()
        .filter(|e| e["method"] == "DOM.setChildNodes")
        .map(|e| (e["params"]["parentId"].as_i64().unwrap(), e["params"]["nodes"].as_array().unwrap().clone()))
        .collect()
}

/// Вкладка на `/doc` с `Page.enable`: цель и сессия.
fn open(s: &mut TcpStream, port: u16) -> (String, String) {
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
    ok(s, 3, &sid, "Page.enable", json!({}));
    navigate(s, 4, &sid, &format!("http://127.0.0.1:{port}/doc"));
    (tid, sid)
}

/// `Page.navigate` и события до `frameStoppedLoading` включительно.
fn navigate(s: &mut TcpStream, id: i64, sid: &str, url: &str) -> Vec<Value> {
    let (mut evs, r) = ok(s, id, sid, "Page.navigate", json!({"url": url}));
    assert!(r["errorText"].is_null(), "{r}");
    loop {
        let v = recv(s);
        let end = v["method"] == "Page.frameStoppedLoading";
        evs.push(v);
        if end {
            return evs;
        }
    }
}

fn kids(n: &Value) -> Vec<Value> {
    n["children"].as_array().unwrap_or_else(|| panic!("нет children: {n}")).clone()
}

/// Все `nodeId` поддерева.
fn ids(n: &Value, out: &mut Vec<i64>) {
    out.push(n["nodeId"].as_i64().unwrap());
    for c in n["children"].as_array().into_iter().flatten() {
        ids(c, out);
    }
}

/// `nodeId` первого совпадения `selector` от корня.
fn query(s: &mut TcpStream, id: i64, sid: &str, root: i64, selector: &str) -> i64 {
    ok(s, id, sid, "DOM.querySelector", json!({"nodeId": root, "selector": selector})).1["nodeId"].as_i64().unwrap()
}

fn get_document_depth_and_monotonic_ids(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (tid, sid) = open(&mut s, port);
    ok(&mut s, 10, &sid, "DOM.enable", json!({}));

    // depth 1: документ и его дети; у `html` детей нет, `childNodeCount` есть.
    let (_, r) = ok(&mut s, 11, &sid, "DOM.getDocument", json!({"depth": 1}));
    let root = &r["root"];
    assert_eq!((root["nodeId"].clone(), root["nodeType"].clone(), root["nodeName"].clone()), (json!(1), json!(9), json!("#document")), "{r}");
    assert_eq!(root["documentURL"], format!("http://127.0.0.1:{port}/doc"), "{r}");
    assert_eq!((root["xmlVersion"].clone(), root["compatibilityMode"].clone(), root["childNodeCount"].clone()), (json!(""), json!("NoQuirksMode"), json!(2)), "{r}");
    assert!(root.get("parentId").is_none(), "{r}");
    let top = kids(root);
    assert_eq!((top[0]["nodeType"].clone(), top[0]["nodeName"].clone(), top[0]["publicId"].clone()), (json!(10), json!("html"), json!("")), "{r}");
    let html = &top[1];
    assert_eq!((html["localName"].clone(), html["parentId"].clone(), html["childNodeCount"].clone()), (json!("html"), json!(1), json!(2)), "{r}");
    assert_eq!(html["frameId"], json!(tid), "{r}");
    assert!(html.get("children").is_none(), "{r}");
    let mut first = Vec::new();
    ids(root, &mut first);

    // По умолчанию глубина 2: дети `html` есть, у `head` и `body` — нет.
    let (_, r) = ok(&mut s, 12, &sid, "DOM.getDocument", json!({}));
    let html = kids(&r["root"])[1].clone();
    let hb = kids(&html);
    assert_eq!(hb.iter().map(|n| n["nodeName"].clone()).collect::<Vec<_>>(), [json!("HEAD"), json!("BODY")], "{r}");
    assert!(hb[1].get("children").is_none(), "{r}");
    // Пробельный текст в `body` не считается: `div` и комментарий.
    assert_eq!(hb[1]["childNodeCount"], 2, "{r}");

    // depth −1: всё дерево; номера не начинаются заново после сброса карты.
    let (_, r) = ok(&mut s, 13, &sid, "DOM.getDocument", json!({"depth": -1}));
    let mut all = Vec::new();
    ids(&r["root"], &mut all);
    assert!(all.iter().all(|id| *id > *first.iter().max().unwrap()), "{first:?} {all:?}");
    let body = kids(&kids(&r["root"])[1])[1].clone();
    let b = kids(&body);
    assert_eq!(b.iter().map(|n| n["nodeName"].clone()).collect::<Vec<_>>(), [json!("DIV"), json!("#comment")], "{body}");
    assert_eq!((b[1]["nodeValue"].clone(), b[1]["parentId"].clone()), (json!("c"), body["nodeId"].clone()), "{body}");
    let p = kids(&b[0])[0].clone();
    assert_eq!((p["localName"].clone(), kids(&p)[0]["nodeValue"].clone(), kids(&p)[0]["nodeType"].clone()), (json!("p"), json!("x"), json!(3)), "{p}");
    assert_eq!(b[0]["attributes"], json!(["id", "a", "style", "display:flex;color:rgb(1, 2, 3)"]), "{body}");
    // Старые номера после `getDocument` недействительны.
    assert_eq!(err(&mut s, 14, &sid, "DOM.describeNode", json!({"nodeId": first[1]})), "Could not find node with given id");
    // `describeNode` по номеру карты: тот же узел и тот же номер.
    let (_, d) = ok(&mut s, 15, &sid, "DOM.describeNode", json!({"nodeId": p["nodeId"]}));
    assert_eq!((d["node"]["nodeId"].clone(), d["node"]["backendNodeId"].clone()), (p["nodeId"].clone(), p["backendNodeId"].clone()), "{d}");

    // Новый документ: `DOM.documentUpdated` раньше `Page.domContentEventFired`, старая карта недействительна.
    let evs = navigate(&mut s, 16, &sid, &format!("http://127.0.0.1:{port}/next"));
    let n = names(&evs);
    let du = n.iter().position(|m| *m == "DOM.documentUpdated").unwrap_or_else(|| panic!("{n:?}"));
    assert!(du < n.iter().position(|m| *m == "Page.domContentEventFired").unwrap(), "{n:?}");
    assert_eq!(err(&mut s, 17, &sid, "DOM.describeNode", json!({"nodeId": p["nodeId"]})), "Could not find node with given id");
    ok(&mut s, 18, &sid, "DOM.disable", json!({}));
    assert_eq!(err(&mut s, 19, &sid, "DOM.disable", json!({})), "DOM agent hasn't been enabled");
}

fn query_selector_pushes_path(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    let (_, r) = ok(&mut s, 10, &sid, "DOM.getDocument", json!({"depth": 1}));
    let root = r["root"]["nodeId"].as_i64().unwrap();
    let html = kids(&r["root"])[1]["nodeId"].as_i64().unwrap();

    // Путь к `p`: дети `html`, `body`, `div` — по событию на уровень, сверху вниз.
    let (evs, r) = ok(&mut s, 11, &sid, "DOM.querySelector", json!({"nodeId": root, "selector": "#a p"}));
    let sets = child_sets(&evs);
    assert_eq!(sets.len(), 3, "{evs:?}");
    assert_eq!(sets[0].0, html, "{evs:?}");
    let body = sets[0].1[1]["nodeId"].as_i64().unwrap();
    assert_eq!(sets[1].0, body, "{evs:?}");
    assert_eq!(sets[0].1[1]["parentId"], html, "{evs:?}");
    let div = sets[1].1[0]["nodeId"].as_i64().unwrap();
    assert_eq!(sets[2].0, div, "{evs:?}");
    let p = &sets[2].1[0];
    assert_eq!(r["nodeId"], p["nodeId"], "{r} {p}");
    // Единственный текстовый ребёнок передаётся сразу.
    assert_eq!(kids(p)[0]["nodeValue"], "x", "{p}");

    // Уже переданные узлы — без событий, номера те же.
    let (evs, r) = ok(&mut s, 12, &sid, "DOM.querySelectorAll", json!({"nodeId": root, "selector": "p, span"}));
    assert!(child_sets(&evs).is_empty(), "{evs:?}");
    assert_eq!(r["nodeIds"], json!([p["nodeId"], sets[2].1[1]["nodeId"]]), "{r}");

    // Нет совпадения — 0 и пустой список; неверный селектор и неизвестный узел — ошибки Chrome.
    assert_eq!(query(&mut s, 13, &sid, root, "#nope"), 0);
    assert_eq!(ok(&mut s, 14, &sid, "DOM.querySelectorAll", json!({"nodeId": root, "selector": "#nope"})).1["nodeIds"], json!([]));
    assert_eq!(err(&mut s, 15, &sid, "DOM.querySelector", json!({"nodeId": root, "selector": "##"})), "DOM Error while querying");
    assert_eq!(err(&mut s, 16, &sid, "DOM.querySelectorAll", json!({"nodeId": 99999, "selector": "p"})), "Could not find node with given id");
    let text = kids(p)[0]["nodeId"].as_i64().unwrap();
    assert_eq!(err(&mut s, 17, &sid, "DOM.querySelector", json!({"nodeId": text, "selector": "p"})), "Not a container node");
    // Параметр — `selector` (DOM.pdl); без него и с другим именем — ошибка разбора.
    for (id, method, params, what) in [
        (30, "DOM.querySelector", json!({"nodeId": root}), "mandatory field missing"),
        (31, "DOM.querySelectorAll", json!({"nodeId": root, "selectors": "p"}), "mandatory field missing"),
        (32, "DOM.querySelector", json!({"nodeId": root, "selector": 1}), "string value expected"),
    ] {
        let (_, r) = call(&mut s, id, &sid, method, params);
        assert_eq!(r["error"]["data"], format!("Failed to deserialize params.selector - BINDINGS: {what}"), "{r}");
    }

    // requestChildNodes: дети `head` (у `title` — его текст); глубина 0 — ошибка; повтор — без событий.
    let head = sets[0].1[0]["nodeId"].as_i64().unwrap();
    let (evs, _) = ok(&mut s, 18, &sid, "DOM.requestChildNodes", json!({"nodeId": head}));
    let sets = child_sets(&evs);
    assert_eq!((sets.len(), sets[0].0, sets[0].1[0]["nodeName"].clone()), (1, head, json!("TITLE")), "{evs:?}");
    assert_eq!(kids(&sets[0].1[0])[0]["nodeValue"], "t", "{evs:?}");
    assert!(child_sets(&ok(&mut s, 19, &sid, "DOM.requestChildNodes", json!({"nodeId": head})).0).is_empty());
    assert_eq!(
        err(&mut s, 20, &sid, "DOM.requestChildNodes", json!({"nodeId": head, "depth": 0})),
        "Please provide a positive integer as a depth or -1 for entire subtree"
    );
}

fn outer_html_by_node_backend_and_object(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    let (_, r) = ok(&mut s, 10, &sid, "DOM.getDocument", json!({}));
    let root = r["root"]["nodeId"].as_i64().unwrap();
    let div = query(&mut s, 11, &sid, root, "#a");
    let want = "<div id=\"a\" style=\"display:flex;color:rgb(1, 2, 3)\"><p>x</p><span>y</span></div>";
    assert_eq!(ok(&mut s, 12, &sid, "DOM.getOuterHTML", json!({"nodeId": div})).1["outerHTML"], want);
    let (_, d) = ok(&mut s, 13, &sid, "DOM.describeNode", json!({"nodeId": div}));
    assert_eq!(ok(&mut s, 14, &sid, "DOM.getOuterHTML", json!({"backendNodeId": d["node"]["backendNodeId"]})).1["outerHTML"], want);
    let (_, e) = ok(&mut s, 15, &sid, "Runtime.evaluate", json!({"expression": "document.querySelector('span')"}));
    let (_, h) = ok(&mut s, 16, &sid, "DOM.getOuterHTML", json!({"objectId": e["result"]["objectId"]}));
    assert_eq!(h["outerHTML"], "<span>y</span>");
    assert_eq!(err(&mut s, 17, &sid, "DOM.getOuterHTML", json!({})), "Either nodeId, backendNodeId or objectId must be specified");
    assert_eq!(err(&mut s, 18, &sid, "DOM.getOuterHTML", json!({"nodeId": 99999})), "Could not find node with given id");
}

fn request_node_from_object_id(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    let (_, r) = ok(&mut s, 10, &sid, "DOM.getDocument", json!({"depth": 0}));
    let root = r["root"]["nodeId"].as_i64().unwrap();
    let obj = |s: &mut TcpStream, id: i64, expr: &str| -> Value {
        let (_, e) = ok(s, id, &sid, "Runtime.evaluate", json!({"expression": expr}));
        e["result"]["objectId"].clone()
    };

    // Узел документа: путь от корня, последнее событие — дети `div`.
    let span = obj(&mut s, 11, "document.querySelector('span')");
    let (evs, r) = ok(&mut s, 12, &sid, "DOM.requestNode", json!({"objectId": span}));
    let sets = child_sets(&evs);
    assert_eq!(sets.len(), 4, "{evs:?}");
    assert_eq!(sets[0].0, root, "{evs:?}");
    let last = sets.last().unwrap();
    assert_eq!(last.1[1]["nodeName"], "SPAN", "{evs:?}");
    assert_eq!(r["nodeId"], last.1[1]["nodeId"], "{r}");
    // Тот же узел — тот же номер, без событий.
    let span2 = obj(&mut s, 13, "document.querySelector('span')");
    let (evs, r2) = ok(&mut s, 14, &sid, "DOM.requestNode", json!({"objectId": span2}));
    assert!(evs.is_empty(), "{evs:?}");
    assert_eq!(r2["nodeId"], r["nodeId"]);

    // Отсоединённый узел: корень его дерева — `setChildNodes` с `parentId` 0.
    let b = obj(&mut s, 15, "(() => { const b = document.createElement('b'); b.textContent = 'z'; return b; })()");
    let (evs, r) = ok(&mut s, 16, &sid, "DOM.requestNode", json!({"objectId": b}));
    let sets = child_sets(&evs);
    assert_eq!((sets.len(), sets[0].0, sets[0].1[0]["nodeName"].clone()), (1, 0, json!("B")), "{evs:?}");
    assert!(sets[0].1[0].get("parentId").is_none(), "{evs:?}");
    assert_eq!(r["nodeId"], sets[0].1[0]["nodeId"], "{r}");
    assert_eq!(kids(&sets[0].1[0])[0]["nodeValue"], "z", "{evs:?}");
    assert_eq!(err(&mut s, 17, &sid, "DOM.requestNode", json!({"objectId": "1.99999.1"})), "Could not find object with given id");
}

fn computed_style_for_node(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    assert_eq!(err(&mut s, 10, &sid, "CSS.enable", json!({})), "DOM agent needs to be enabled first.");
    ok(&mut s, 11, &sid, "DOM.enable", json!({}));
    let (_, r) = ok(&mut s, 12, &sid, "DOM.getDocument", json!({}));
    let root = r["root"]["nodeId"].as_i64().unwrap();
    let div = query(&mut s, 13, &sid, root, "#a");
    assert_eq!(err(&mut s, 14, &sid, "CSS.getComputedStyleForNode", json!({"nodeId": div})), "CSS agent was not enabled");
    ok(&mut s, 15, &sid, "CSS.enable", json!({}));
    let (_, r) = ok(&mut s, 16, &sid, "CSS.getComputedStyleForNode", json!({"nodeId": div}));
    let style: Vec<(String, String)> =
        r["computedStyle"].as_array().unwrap().iter().map(|p| (p["name"].as_str().unwrap().to_string(), p["value"].as_str().unwrap().to_string())).collect();
    let get = |k: &str| style.iter().find(|p| p.0 == k).map(|p| p.1.clone());
    assert_eq!((get("display"), get("color")), (Some("flex".into()), Some("rgb(1, 2, 3)".into())), "{r}");
    // Только длинные свойства, без повторов; значения — как у `getComputedStyle`.
    assert_eq!(get("margin"), None, "{r}");
    let mut names: Vec<&str> = style.iter().map(|p| p.0.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), style.len(), "{r}");
    let (_, e) = ok(
        &mut s,
        17,
        &sid,
        "Runtime.evaluate",
        json!({"expression": "(() => { const c = getComputedStyle(document.getElementById('a')); return [c.width, c.fontFamily]; })()", "returnByValue": true}),
    );
    assert_eq!(json!([get("width"), get("font-family")]), e["result"]["value"], "{r}");
    assert_eq!(r["extraFields"], json!({"isAppearanceBase": false}), "{r}");
    assert_eq!(err(&mut s, 18, &sid, "CSS.getComputedStyleForNode", json!({"nodeId": root})), "Node does not have an owner document");
}

fn highlight_node_does_not_draw(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    assert_eq!(err(&mut s, 10, &sid, "Overlay.enable", json!({})), "DOM should be enabled first");
    ok(&mut s, 11, &sid, "DOM.enable", json!({}));
    let (_, r) = ok(&mut s, 12, &sid, "DOM.getDocument", json!({}));
    let div = query(&mut s, 13, &sid, r["root"]["nodeId"].as_i64().unwrap(), "#a");
    let config = json!({"contentColor": {"r": 255, "g": 0, "b": 0, "a": 0.5}, "showInfo": true});
    assert_eq!(
        err(&mut s, 14, &sid, "Overlay.highlightNode", json!({"nodeId": div, "highlightConfig": config})),
        "Overlay must be enabled before a tool can be shown"
    );
    ok(&mut s, 15, &sid, "Overlay.enable", json!({}));
    let before = ok(&mut s, 16, &sid, "Page.captureScreenshot", json!({})).1["data"].clone();
    ok(&mut s, 17, &sid, "Overlay.highlightNode", json!({"nodeId": div, "highlightConfig": config}));
    let after = ok(&mut s, 18, &sid, "Page.captureScreenshot", json!({})).1["data"].clone();
    assert!(before.is_string() && before == after, "подсветка изменила снимок");
    assert_eq!(err(&mut s, 19, &sid, "Overlay.highlightNode", json!({"nodeId": div, "highlightConfig": {"colorFormat": "cmyk"}})), "Unknown color format");
    assert_eq!(err(&mut s, 20, &sid, "Overlay.highlightNode", json!({"nodeId": 99999, "highlightConfig": config})), "Could not find node with given id");
    ok(&mut s, 21, &sid, "Overlay.hideHighlight", json!({}));
    ok(&mut s, 22, &sid, "Overlay.setShowViewportSizeOnResize", json!({"show": true}));
    ok(&mut s, 23, &sid, "Overlay.disable", json!({}));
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

both_engines!(
    get_document_depth_and_monotonic_ids,
    query_selector_pushes_path,
    outer_html_by_node_backend_and_object,
    request_node_from_object_id,
    computed_style_for_node,
    highlight_node_does_not_draw,
);
