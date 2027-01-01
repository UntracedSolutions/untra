//! `untra cdp`: домен `Accessibility` (Blink `InspectorAccessibilityAgent`) против ответов Chrome 157
//! на той же странице. `cdp_ax.html` — страница съёмки, `cdp_ax.json` — ответы: узлы в глубину, вместо
//! номеров — место в этом списке, `order` — порядок выдачи команд, `ua` — узел тени браузера, у
//! которого здесь нет `backendDOMNodeId`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
const PAGE: &str = include_str!("cdp_ax.html");
/// Имена по обходу с кругом. Первые три подписи — `ax_node_object_test.cc`
/// `NativeLabelNameStripsLeadingAndTrailingWhitespace`, `activate` и `combo` — `web_tests/accessibility/name-calc-control-in-label.html`,
/// `container0` и `container1` — `accname-recursive-combobox.html`; `check` и `button` — по `AXObject::RecursiveTextAlternative`.
const NAMES: &str = r#"<!doctype html><title>N</title>
<label><input id="leading"> foo</label>
<label>bar <input id="trailing"> </label>
<label><input id="internal">ok go</label>
<label><input type="checkbox" id="check"> Agree</label>
<label><button id="button">Go</button> now</label>
<input type="checkbox" id="activate"><label for="activate">Activate the button
  <input type="text" value="5" aria-label="Number of times to activate the button"> times</label>
<input type="radio" id="radio"><label for="radio">Befriend
  <select size="1" id="combo" title="Animal exterior"><option>furry</option><option selected>scaly</option></select> animals</label>
<h2 id="container0">
  Flash the screen
  <span tabindex="0" role="combobox">
    <span aria-labelledby="container0">recursive</span>
  </span> times
</h2>
<h2 id="container1">
  <div role="combobox" id="parent" tabindex="0" aria-haspopup="listbox" aria-owns="child">parent</div>
  <div role="listbox" id="child" tabindex="-1" aria-labelledby="parent">child</div>
</h2>"#;
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x64, 0xf8, 0xcf, 0x50,
    0x0f, 0x00, 0x03, 0x86, 0x01, 0x80, 0x5a, 0x34, 0x7d, 0x6b, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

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
                let (status, kind, body) = match path.as_str() {
                    "/" => ("200 OK", "text/html", PAGE.as_bytes()),
                    "/names" => ("200 OK", "text/html", NAMES.as_bytes()),
                    "/frame" => ("200 OK", "text/html", "<title>F</title><button id=fb>InFrame</button>".as_bytes()),
                    "/i.png" => ("200 OK", "image/png", PNG),
                    _ => ("404 Not Found", "text/html", "".as_bytes()),
                };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(body);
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

/// Вкладка на `/` с `Page.enable`: цель и сессия.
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
    navigate(s, 4, &sid, &format!("http://127.0.0.1:{port}/"));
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

/// Код и сообщение ошибки команды.
fn err(s: &mut TcpStream, sid: &str, method: &str, params: Value) -> (i64, String) {
    let (_, r) = call(s, 90, sid, method, params);
    let e = &r["error"];
    (e["code"].as_i64().unwrap_or_else(|| panic!("{method}: нет ошибки: {r}")), e["message"].as_str().unwrap().to_string())
}

fn nodes(s: &mut TcpStream, sid: &str, method: &str, params: Value) -> Vec<Value> {
    ok(s, 91, sid, method, params).1["nodes"].as_array().unwrap().clone()
}

fn expected() -> Value {
    serde_json::from_str(include_str!("cdp_ax.json")).unwrap()
}

/// `nodeId` выдачи в порядке глубины от корня.
fn in_depth(all: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![all[0]["nodeId"].as_str().unwrap().to_string()];
    while let Some(id) = stack.pop() {
        let n = all.iter().find(|n| n["nodeId"] == id.as_str()).unwrap_or_else(|| panic!("нет узла {id}"));
        stack.extend(n["childIds"].as_array().unwrap().iter().rev().map(|c| c.as_str().unwrap().to_string()));
        out.push(id);
    }
    out
}

/// Номера связанных узлов — местом в списке, порт адреса — `PORT`.
fn settle(v: &mut Value, ids: &[String], port: u16) {
    match v {
        Value::Object(o) => {
            for (k, v) in o.iter_mut() {
                if k == "backendDOMNodeId" {
                    let id = v.to_string();
                    *v = json!(ids.iter().position(|i| *i == id));
                } else {
                    settle(v, ids, port);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|v| settle(v, ids, port)),
        Value::String(s) => *s = s.replace(&format!(":{port}/"), ":PORT/"),
        _ => {}
    }
}

fn full_tree_matches_chrome(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (tid, sid) = open(&mut s, port);
    let want = expected();
    let tree = want["tree"].as_array().unwrap();

    let all = nodes(&mut s, &sid, "Accessibility.getFullAXTree", json!({}));
    assert_eq!(all[0]["frameId"], json!(tid));
    let ids = in_depth(&all);
    let at = |id: &Value| ids.iter().position(|i| id == i.as_str());
    for (i, id) in ids.iter().enumerate() {
        let got = all.iter().find(|n| n["nodeId"] == id.as_str()).unwrap();
        let want = tree.get(i).unwrap_or_else(|| panic!("лишний узел: {got}"));
        for k in ["ignored", "ignoredReasons", "role", "chromeRole", "name", "description", "value", "properties"] {
            let mut got = got[k].clone();
            settle(&mut got, &ids, port);
            assert_eq!(got, want[k], "узел {i}, {k}");
        }
        let kids: Vec<_> = got["childIds"].as_array().unwrap().iter().filter_map(at).collect();
        assert_eq!(kids, places(&want["children"]), "дети узла {i}");
        for c in kids {
            let c = all.iter().find(|n| n["nodeId"] == ids[c].as_str()).unwrap();
            assert_eq!(c["parentId"], json!(id));
        }
        let dom = want["dom"] == true && want["ua"] != true;
        assert_eq!(got["backendDOMNodeId"].is_u64(), dom, "backendDOMNodeId узла {i}");
        assert!(!dom || got["backendDOMNodeId"].as_u64() == id.parse().ok());
    }
    assert_eq!(ids.len(), tree.len());

    let order = |v: &[Value]| v.iter().filter_map(|n| at(&n["nodeId"])).collect::<Vec<_>>();
    assert_eq!(order(&all), places(&want["order"]["full"]));
    let two = nodes(&mut s, &sid, "Accessibility.getFullAXTree", json!({"depth": 2}));
    assert_eq!(order(&two), places(&want["order"]["depth2"]), "номера частей постоянны");

    // Номер узла дерева — номер узла DOM.
    let (_, doc) = ok(&mut s, 5, &sid, "DOM.getDocument", json!({}));
    let (_, q) = ok(&mut s, 6, &sid, "DOM.querySelector", json!({"nodeId": doc["root"]["nodeId"], "selector": "#i"}));
    let (_, d) = ok(&mut s, 7, &sid, "DOM.describeNode", json!({"nodeId": q["nodeId"]}));
    let field = all.iter().find(|n| n["role"]["value"] == "textbox").unwrap();
    assert_eq!(field["backendDOMNodeId"], d["node"]["backendNodeId"]);
}

/// Места списка эталона.
fn places(v: &Value) -> Vec<usize> {
    v.as_array().unwrap().iter().map(|i| i.as_u64().unwrap() as usize).collect()
}

/// Роли и имена выдачи.
fn brief(v: &[Value]) -> Vec<(&str, &str)> {
    v.iter().map(|n| (n["role"]["value"].as_str().unwrap(), n["name"]["value"].as_str().unwrap())).collect()
}

fn query(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    let (_, doc) = ok(&mut s, 5, &sid, "DOM.getDocument", json!({}));
    let root = doc["root"]["nodeId"].clone();
    let find = |s: &mut TcpStream, sel: &str| ok(s, 6, &sid, "DOM.querySelector", json!({"nodeId": root, "selector": sel})).1["nodeId"].clone();
    let (btn, host, list) = (find(&mut s, "#btn"), find(&mut s, "#host"), find(&mut s, "ul"));
    const M: &str = "Accessibility.queryAXTree";

    // Как в Chrome: роль и имя вместе, без условий — всё поддерево.
    let got = nodes(&mut s, &sid, M, json!({"nodeId": root, "role": "button", "accessibleName": "Go"}));
    assert_eq!(brief(&got), [("button", "Go")]);
    let got = nodes(&mut s, &sid, M, json!({"nodeId": btn}));
    assert_eq!(brief(&got), [("button", "Go"), ("StaticText", "Go"), ("InlineTextBox", "Go")]);

    let got = nodes(&mut s, &sid, M, json!({"nodeId": root, "role": "button"}));
    assert_eq!(brief(&got), [("button", "Go"), ("button", "InShadow")]);
    let got = nodes(&mut s, &sid, M, json!({"nodeId": list, "accessibleName": "L2"}));
    assert_eq!(brief(&got), [("StaticText", "L2"), ("InlineTextBox", "L2")]);
    assert!(nodes(&mut s, &sid, M, json!({"nodeId": root, "role": "slider"})).is_empty());
    // Пропущенный узел — со своей ролью и причинами.
    let got = nodes(&mut s, &sid, M, json!({"nodeId": list, "role": "none"}));
    assert!(got.iter().all(|n| n["ignored"] == true), "{got:?}");

    // Теневой корень: поиск от хозяина.
    let (_, h) = ok(&mut s, 7, &sid, "DOM.describeNode", json!({"nodeId": host}));
    let (_, o) = ok(&mut s, 8, &sid, "Runtime.evaluate", json!({"expression": "host.shadowRoot"}));
    let got = nodes(&mut s, &sid, M, json!({"objectId": o["result"]["objectId"]}));
    assert_eq!(got[0]["backendDOMNodeId"], h["node"]["backendNodeId"]);
    assert_eq!(brief(&got[1..]), [("button", "InShadow"), ("StaticText", "InShadow"), ("InlineTextBox", "InShadow")]);

    let (_, e) = err(&mut s, &sid, M, json!({}));
    assert_eq!(e, "Either nodeId, backendNodeId or objectId must be specified");
    let (_, e) = err(&mut s, &sid, M, json!({"backendNodeId": 999_999}));
    assert_eq!(e, "No node found for given backend id");
}

fn frames_and_enable(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (tid, sid) = open(&mut s, port);
    let no_frame = (-32602, "Frame with the given frameId is not found.".to_string());
    let disabled = (-32000, "Accessibility has not been enabled.".to_string());
    for m in ["Accessibility.getFullAXTree", "Accessibility.getRootAXNode"] {
        assert_eq!(err(&mut s, &sid, m, json!({"frameId": "нет"})), no_frame);
        assert_eq!(err(&mut s, &sid, m, json!({"frameId": format!("{tid}.99")})), no_frame);
    }
    assert_eq!(err(&mut s, &sid, "Accessibility.getRootAXNode", json!({})), disabled);
    assert_eq!(ok(&mut s, 5, &sid, "Accessibility.enable", json!({})).1, json!({}));
    let (_, r) = ok(&mut s, 6, &sid, "Accessibility.getRootAXNode", json!({}));
    assert_eq!(r["node"]["role"], json!({"type": "internalRole", "value": "RootWebArea"}));
    assert_eq!(r["node"]["frameId"], json!(tid));

    let (_, t) = ok(&mut s, 7, &sid, "Page.getFrameTree", json!({}));
    let frame = t["frameTree"]["childFrames"][0]["frame"]["id"].clone();
    let inner = nodes(&mut s, &sid, "Accessibility.getFullAXTree", json!({"frameId": frame}));
    assert_eq!(inner[0]["frameId"], frame);
    assert_eq!(inner[0]["name"]["value"], "F");
    assert!(inner.iter().any(|n| n["role"]["value"] == "button" && n["name"]["value"] == "InFrame"));

    assert_eq!(ok(&mut s, 8, &sid, "Accessibility.disable", json!({})).1, json!({}));
    assert_eq!(err(&mut s, &sid, "Accessibility.getRootAXNode", json!({})), disabled);
}

/// `getPartialAXTree`, `getAXNodeAndAncestors`, `getChildAXNodes`: порядок узлов и ошибки.
fn relatives(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    let want = expected();
    let all = nodes(&mut s, &sid, "Accessibility.getFullAXTree", json!({}));
    let ids = in_depth(&all);
    let order = |v: &[Value]| v.iter().map(|n| ids.iter().position(|i| n["nodeId"] == i.as_str()).unwrap()).collect::<Vec<_>>();
    let (_, doc) = ok(&mut s, 5, &sid, "DOM.getDocument", json!({}));
    let root = doc["root"]["nodeId"].clone();
    let find = |s: &mut TcpStream, sel: &str| ok(s, 6, &sid, "DOM.querySelector", json!({"nodeId": root, "selector": sel})).1["nodeId"].clone();
    let (btn, none, body) = (find(&mut s, "#btn"), find(&mut s, "#h"), find(&mut s, "body"));
    const PARTIAL: &str = "Accessibility.getPartialAXTree";
    const UP: &str = "Accessibility.getAXNodeAndAncestors";
    const KIDS: &str = "Accessibility.getChildAXNodes";

    // Домен включать не нужно; по умолчанию — с детьми и предками.
    let got = nodes(&mut s, &sid, PARTIAL, json!({"nodeId": btn, "fetchRelatives": false}));
    assert_eq!(order(&got), places(&want["order"]["partial"]));
    let got = nodes(&mut s, &sid, PARTIAL, json!({"nodeId": btn}));
    assert_eq!(order(&got), [19, 20, 2, 1, 0]);
    // Пропущенный узел: детей нет, у родителя он первый.
    let got = nodes(&mut s, &sid, PARTIAL, json!({"nodeId": body}));
    assert_eq!(order(&got), [2, 1, 0]);
    assert_eq!(got[1]["childIds"][0], got[0]["nodeId"]);
    // Узла нет в дереве.
    let got = nodes(&mut s, &sid, PARTIAL, json!({"nodeId": none}));
    let (_, d) = ok(&mut s, 7, &sid, "DOM.describeNode", json!({"nodeId": none}));
    let absent = json!({
        "nodeId": "0", "ignored": true, "role": {"type": "role", "value": "none"}, "chromeRole": {"type": "internalRole", "value": 0},
        "ignoredReasons": [{"name": "notRendered", "value": {"type": "boolean", "value": true}}],
        "backendDOMNodeId": d["node"]["backendNodeId"],
    });
    assert_eq!(got[0], absent);
    assert_eq!(order(&got[1..]), [2, 1, 0]);
    assert_eq!(got[1]["childIds"][0], "0");

    let disabled = (-32000, "Accessibility has not been enabled.".to_string());
    assert_eq!(err(&mut s, &sid, UP, json!({"nodeId": btn})), disabled);
    assert_eq!(err(&mut s, &sid, KIDS, json!({"id": ids[0]})), disabled);
    ok(&mut s, 8, &sid, "Accessibility.enable", json!({}));
    let got = nodes(&mut s, &sid, UP, json!({"nodeId": btn}));
    assert_eq!(order(&got), places(&want["order"]["ancestors"]));
    assert_eq!(nodes(&mut s, &sid, UP, json!({"nodeId": none})), [absent]);

    // Дети: под пропущенными — и их дети, как первый шаг полного дерева.
    let got = nodes(&mut s, &sid, KIDS, json!({"id": ids[0]}));
    assert_eq!(order(&got), places(&want["order"]["full"])[1..18]);
    let got = nodes(&mut s, &sid, KIDS, json!({"id": ids[4]}));
    assert_eq!(brief(&got), [("InlineTextBox", "Head")]);
    for id in ["", "нет", "0", "99999999999"] {
        assert_eq!(err(&mut s, &sid, KIDS, json!({"id": id})), (-32602, "Invalid ID".to_string()));
    }
    let (_, e) = err(&mut s, &sid, PARTIAL, json!({}));
    assert_eq!(e, "Either nodeId, backendNodeId or objectId must be specified");
}

/// Поле внутри своей подписи: обход имени не ходит по кругу (`visited` в `AXObject::RecursiveTextAlternative`).
#[test]
fn field_inside_its_label() {
    let port = site();
    let cdp = start("thread");
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    navigate(&mut s, 5, &sid, &format!("http://127.0.0.1:{port}/names"));
    let all = nodes(&mut s, &sid, "Accessibility.getFullAXTree", json!({}));
    let (_, doc) = ok(&mut s, 6, &sid, "DOM.getDocument", json!({}));
    for (id, name) in [
        ("leading", "foo"),
        ("trailing", "bar"),
        ("internal", "ok go"),
        ("check", "Agree"),
        ("button", "now"),
        ("activate", "Activate the button 5 times"),
        ("radio", "Befriend scaly animals"),
        ("combo", "Animal exterior"),
        ("container0", "Flash the screen Flash the screen times"),
        ("container1", "parent"),
    ] {
        let (_, q) = ok(&mut s, 7, &sid, "DOM.querySelector", json!({"nodeId": doc["root"]["nodeId"], "selector": format!("#{id}")}));
        let (_, d) = ok(&mut s, 8, &sid, "DOM.describeNode", json!({"nodeId": q["nodeId"]}));
        let node = all.iter().find(|n| n["backendDOMNodeId"] == d["node"]["backendNodeId"]).unwrap_or_else(|| panic!("нет узла #{id}"));
        assert_eq!(node["name"]["value"], name, "#{id}");
    }
}

/// Вкладка с разметкой, которую собрал сценарий `script`.
fn scripted(script: &str) -> (Cdp, TcpStream, String) {
    let port = site();
    let cdp = start("thread");
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    navigate(&mut s, 5, &sid, &format!("http://127.0.0.1:{port}/frame"));
    let (_, r) = ok(&mut s, 6, &sid, "Runtime.evaluate", json!({"expression": script}));
    assert!(r["exceptionDetails"].is_null(), "{r}");
    (cdp, s, sid)
}

/// Имена узлов роли `role` полного дерева по порядку документа.
fn names_of(s: &mut TcpStream, sid: &str, role: &str) -> Vec<String> {
    let all = nodes(s, sid, "Accessibility.getFullAXTree", json!({}));
    all.iter().filter(|n| n["role"]["value"] == role).map(|n| n["name"]["value"].as_str().unwrap().to_string()).collect()
}

/// Кнопка названа подписью, подпись — следующей кнопкой, и так `n` раз; имя есть только у последней.
fn label_chain(n: usize) -> Vec<String> {
    let (_cdp, mut s, sid) = scripted(&format!(
        "let h = ''; for (let k = 0; k < {n}; k++) h += `<button id=b${{k}}></button><label for=b${{k}} aria-labelledby=b${{k + 1}}></label>`;
         document.body.innerHTML = h + '<button id=b{n} aria-label=End></button>'; 0"
    ));
    names_of(&mut s, &sid, "button")
}

#[test]
fn label_chain_keeps_names() {
    assert_eq!(label_chain(200), vec!["End"; 201]);
}

/// Длинная цепочка сервер не роняет: за пределом глубины имя пустое, ближе к концу цепочки — прежнее.
#[test]
fn long_label_chain() {
    let got = label_chain(8000);
    assert_eq!(got.len(), 8001);
    assert_eq!(got[0], "");
    assert!(got[7800..].iter().all(|n| n == "End"));
}

/// Имя заголовка, в котором `n` комбобоксов один в другом: через `aria-owns` или вложенностью в документе.
fn combobox_chain(n: usize, nested: bool) -> Vec<String> {
    let build = if nested {
        "let at = h; for (let k = 0; k < n; k++) { const c = document.createElement('div'); c.setAttribute('role', 'combobox'); at.append(c); at = c; }
         at.textContent = 'End';"
    } else {
        "let t = ''; for (let k = n; k > 0; k--) t += `<div id=c${k} role=combobox aria-owns=c${k + 1}>${k == n ? 'End' : ''}</div>`;
         h.setAttribute('aria-owns', 'c1'); const box = document.createElement('div'); box.innerHTML = t; document.body.append(box);"
    };
    let (_cdp, mut s, sid) = scripted(&format!("const n = {n}; const h = document.createElement('h2'); document.body.append(h); {build} 0"));
    names_of(&mut s, &sid, "heading")
}

#[test]
fn combobox_chain_keeps_name() {
    assert_eq!(combobox_chain(300, false), ["End"]);
    assert_eq!(combobox_chain(300, true), ["End"]);
}

#[test]
fn long_combobox_chain() {
    assert_eq!(combobox_chain(20_000, false), [""]);
}

/// Глубина — за пределом вложенности имён (512), но посильная отладочной сборке: вставку вглубь в ней проверяет
/// `AncestorFilter::debug_covers` (`untra-style`), квадратично.
#[test]
fn deep_nested_comboboxes() {
    assert_eq!(combobox_chain(2_000, true), [""]);
}

/// Номера пунктов у краёв `int` и по правилам `ListItemOrdinal`: насыщение, негодные `start` и `value`, обратный счёт, пункты
/// не прямыми детьми списка, вложенный список, пункты без списка.
#[test]
fn list_numbers() {
    let (_cdp, mut s, sid) = scripted(
        "document.body.innerHTML = `
         <ol start=2147483647><li>a<li>b</ol>
         <ol reversed start=-2147483648><li>a<li>b</ol>
         <ol start=-9223372036854775808><li>a<li value=2147483648>b<li value=' +7x'>c<li value=-3>d</ol>
         <ol reversed><li>a<li value=9>b<li>c</ol>
         <ol reversed start=9223372036854775807><li>a</ol>
         <ol><div><li>a</div><li>b<ol><li>c</ol><li style='display:block'>d<li>e</ol>
         <div><li style='list-style-type:decimal'>a</li><li style='list-style-type:decimal'>b</li></div>`; 0",
    );
    let all = nodes(&mut s, &sid, "Accessibility.getFullAXTree", json!({}));
    let marks: Vec<String> = in_depth(&all)
        .iter()
        .filter_map(|id| all.iter().find(|n| n["nodeId"] == id.as_str()))
        .filter(|n| n["role"]["value"] == "ListMarker")
        .map(|n| n["name"]["value"].as_str().unwrap().trim_end().to_string())
        .collect();
    assert_eq!(
        marks,
        [
            "2147483647.", "2147483647.", "-2147483648.", "-2147483648.", "1.", "2.", "7.", "-3.", "3.", "9.", "8.", "1.", "1.", "2.", "1.", "3.", "1.",
            "2."
        ]
    );
}

/// Номера длинного списка считаются за один проход.
#[test]
fn long_list_numbers() {
    let (_cdp, mut s, sid) = scripted("document.body.innerHTML = '<ol>' + '<li>a'.repeat(20000) + '</ol>'; 0");
    let marks = names_of(&mut s, &sid, "ListMarker");
    assert_eq!((marks.len(), marks[19_999].trim_end()), (20_000, "20000."));
}

/// Выбранный пункт — среди детей списка (`AXNodeObject::SelectedOptions`), у комбобокса — первого его списка. Пункт в `role=group`
/// комбобокса не выбран им, а сама группа имени из содержимого не берёт (`AXObject::SupportsNameFromContents`, `kGroup`).
#[test]
fn selected_option_is_a_child() {
    let (_cdp, mut s, sid) = scripted(
        "document.body.innerHTML = `
         <h2><div role=combobox><div role=listbox><div role=option>a</div><div role=option aria-selected=true>b</div></div></div></h2>
         <h2><div role=combobox>text<div role=group><div role=option aria-selected=true>b</div></div></div></h2>`; 0",
    );
    let got = names_of(&mut s, &sid, "heading");
    assert_eq!(got, ["b", "text"]);
}

/// Номер части живёт, пока часть есть в дереве: исчезнувшая и вернувшаяся — новый объект (`AXObjectCacheImpl::GenerateAXID`), номера
/// остальных не меняются, в том числе после запроса дерева другого кадра.
#[test]
fn part_numbers_end_with_the_part() {
    let port = site();
    let cdp = start("thread");
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    let (_, t) = ok(&mut s, 5, &sid, "Page.getFrameTree", json!({}));
    let frame = t["frameTree"]["childFrames"][0]["frame"]["id"].clone();
    let list = "const l = document.createElement('ol'); l.innerHTML = '<li>a<li>b'; document.body.append(l); 0";
    ok(&mut s, 6, &sid, "Runtime.evaluate", json!({"expression": list}));
    let marks = |s: &mut TcpStream| {
        let all = nodes(s, &sid, "Accessibility.getFullAXTree", json!({}));
        let find = |name: &str| all.iter().find(|n| n["role"]["value"] == "ListMarker" && n["name"]["value"] == name).map(|n| n["nodeId"].clone());
        (find("1. "), find("2. "))
    };
    let (one, two) = marks(&mut s);
    assert!(one.is_some() && two.is_some());
    nodes(&mut s, &sid, "Accessibility.getFullAXTree", json!({"frameId": frame}));
    assert_eq!(marks(&mut s), (one.clone(), two.clone()));
    ok(&mut s, 7, &sid, "Runtime.evaluate", json!({"expression": "l.lastChild.style.display = 'none'; 0"}));
    assert_eq!(marks(&mut s), (one.clone(), None));
    ok(&mut s, 8, &sid, "Runtime.evaluate", json!({"expression": "l.lastChild.style.display = ''; 0"}));
    let (again, back) = marks(&mut s);
    assert_eq!(again, one);
    assert!(back.is_some() && back != two, "{back:?}");
}

macro_rules! engines {
    ($($name:ident)*) => {
        mod thread {
            $(#[test] fn $name() { super::$name("thread") })*
        }
        /// Страница в отдельном процессе: дерево идёт командой странице движка.
        #[cfg(unix)]
        mod process {
            $(#[test] fn $name() { super::$name("process") })*
        }
    };
}

engines! { full_tree_matches_chrome query frames_and_enable relatives }
