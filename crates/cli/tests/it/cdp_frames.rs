//! `untra cdp`: вложенные кадры. Страница с `iframe` своего источника, другого источника (другой порт) и
//! вложенным `iframe` в нём; дерево кадров (`Page.getFrameTree` с `childFrames`), события кадров в порядке
//! Chrome (`frameAttached` → `frameNavigated` → контекст кадра; при снятии `frameDetached` → снятие
//! контекста), `Runtime.evaluate`/`callFunctionOn` в контексте подкадра, `DOM.getFrameOwner`,
//! `Page.createIsolatedWorld` в подкадре, динамическая вставка, навигация и снятие `iframe`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Сервер на свободном порту: путь → тело по `route`.
fn serve(route: fn(&str) -> String) -> u16 {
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
                let head = String::from_utf8_lossy(&data);
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                let body = route(&path);
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    port
}

/// Порт сервера другого источника (`/x`).
static CROSS: std::sync::OnceLock<u16> = std::sync::OnceLock::new();

fn cross_route(path: &str) -> String {
    match path {
        "/x" => "<!DOCTYPE html><title>x</title><p id=x>cross</p>".into(),
        "/form" => "<!DOCTYPE html><body style='margin:0'><script>var hits = [];</script><div style='height:600px'></div>\
            <button id=b onclick='hits.push([event.isTrusted, event.clientX, event.clientY].join())' \
            style='display:block;width:80px;height:30px'>B</button><input id=t>".into(),
        _ => String::new(),
    }
}

fn main_route(path: &str) -> String {
    let cross = CROSS.get().copied().unwrap_or(0);
    match path {
        "/" => format!(
            "<!DOCTYPE html><title>m</title><script>var pageVar = 'main';</script><iframe id=a src=/child></iframe>\
             <iframe name=bee id=b src=\"http://127.0.0.1:{cross}/x#frag\"></iframe>"
        ),
        "/child" => "<!DOCTYPE html><title>c</title><p id=c>child</p><iframe id=n srcdoc=\"<p id=deep>deep</p>\"></iframe>".into(),
        "/input" => format!(
            "<!DOCTYPE html><body style='margin:0'><iframe name=f src=\"http://127.0.0.1:{cross}/form\" \
             style='position:absolute;left:50px;top:900px;width:300px;height:200px;border:4px solid'></iframe><div style='height:3000px'></div>"
        ),
        "/child2" => "<!DOCTYPE html><title>c2</title><p id=c2>two</p>".into(),
        _ => String::new(),
    }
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
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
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

fn connect(cdp: &Cdp) -> TcpStream {
    let r = http_get(cdp.port, "/json/version");
    let v: Value = serde_json::from_str(r.split_once("\r\n\r\n").unwrap().1).unwrap();
    let ws = v["webSocketDebuggerUrl"].as_str().unwrap().to_string();
    let path = ws.split_once(&format!("127.0.0.1:{}", cdp.port)).unwrap().1.to_string();
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    // Событие, не пришедшее само, — сбой, а не зависание теста.
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", cdp.port).unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    s
}

/// Клиент сессии страницы: команды и все события, пришедшие до ответа, — в `log`.
struct Client {
    s: TcpStream,
    sid: String,
    id: i64,
    log: Vec<Value>,
}

impl Client {
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        send(&mut self.s, json!({"id": self.id, "method": method, "params": params, "sessionId": self.sid}));
        loop {
            let v = recv(&mut self.s);
            if v["id"] == self.id {
                return v;
            }
            if v.get("method").is_some() {
                self.log.push(v);
            }
        }
    }

    fn eval_in(&mut self, ctx: Option<i64>, expr: &str) -> Value {
        let mut p = json!({"expression": expr, "returnByValue": true});
        if let Some(c) = ctx {
            p["contextId"] = json!(c);
        }
        let r = self.call("Runtime.evaluate", p);
        assert!(r["result"]["exceptionDetails"].is_null() && r["error"].is_null(), "{expr}: {r}");
        r["result"]["result"]["value"].clone()
    }

    /// Ждёт условия по главному кадру (страница грузит подкадры сама; события уходят по готовности).
    fn wait_for(&mut self, expr: &str) {
        let t = Instant::now();
        while self.eval_in(None, expr) != json!(true) {
            assert!(t.elapsed() < Duration::from_secs(20), "не дождались {expr}: {:?}", self.names());
            std::thread::sleep(Duration::from_millis(50));
        }
        // Последние события шага страницы — до ответа следующей команды.
        self.eval_in(None, "1");
    }

    fn names(&self) -> Vec<String> {
        self.log.iter().map(|e| e["method"].as_str().unwrap_or("").to_string()).collect()
    }

    /// Номер первого события `method` после `from`, у которого `pred`.
    #[track_caller]
    fn find(&self, from: usize, method: &str, pred: impl Fn(&Value) -> bool) -> usize {
        match self.log[from..].iter().position(|e| e["method"] == method && pred(&e["params"])) {
            Some(i) => from + i,
            None => panic!("нет {method} после {from}: {:?}", self.names()),
        }
    }

    /// Контекст по умолчанию кадра `frame` (последний созданный).
    #[track_caller]
    fn default_ctx(&self, frame: &str) -> i64 {
        let c = self.log.iter().rev().find(|e| {
            e["method"] == "Runtime.executionContextCreated"
                && e["params"]["context"]["auxData"]["frameId"] == frame
                && e["params"]["context"]["auxData"]["isDefault"] == true
        });
        c.unwrap_or_else(|| panic!("нет контекста кадра {frame}: {:?}", self.names()))["params"]["context"]["id"].as_i64().unwrap()
    }
}

/// Кадр дерева по имени.
fn by_name<'a>(tree: &'a Value, name: &str) -> &'a Value {
    let mut stack = vec![tree];
    while let Some(t) = stack.pop() {
        if t["frame"]["name"] == name {
            return t;
        }
        stack.extend(t["childFrames"].as_array().into_iter().flatten());
    }
    panic!("нет кадра {name} в {tree}")
}

/// Новая вкладка и сессия к ней.
fn open(cdp: &Cdp) -> (String, Client) {
    let mut s = connect(cdp);
    send(&mut s, json!({"id": 1, "method": "Target.createTarget", "params": {"url": "about:blank"}}));
    let tid = loop {
        let v = recv(&mut s);
        if v["id"] == 1 {
            break v["result"]["targetId"].as_str().unwrap().to_string();
        }
    };
    send(&mut s, json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": tid, "flatten": true}}));
    let sid = loop {
        let v = recv(&mut s);
        if v["id"] == 2 {
            break v["result"]["sessionId"].as_str().unwrap().to_string();
        }
    };
    (tid, Client { s, sid, id: 10, log: Vec::new() })
}

/// [`open`] с включёнными `Page` и `Runtime`.
fn attach(cdp: &Cdp) -> (Client, String) {
    let (tid, mut c) = open(cdp);
    c.call("Page.enable", json!({}));
    c.call("Runtime.enable", json!({}));
    (c, tid)
}

#[test]
fn subframes_tree_events_contexts_and_owner() {
    let cross = *CROSS.get_or_init(|| serve(cross_route));
    let port = serve(main_route);
    let cdp = start();
    let (mut c, tid) = attach(&cdp);
    let r = c.call("Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/")}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    c.wait_for("document.readyState == 'complete' && frames.length == 2 && frames[0].frames.length == 1");

    // Дерево: главный → a (→ n), b; имя — `name`, без него `id`; URL без фрагмента, фрагмент отдельно.
    let tree = c.call("Page.getFrameTree", json!({}))["result"]["frameTree"].clone();
    assert_eq!(tree["frame"]["id"], tid.as_str());
    let kids: Vec<&str> = tree["childFrames"].as_array().expect("childFrames").iter().map(|k| k["frame"]["name"].as_str().unwrap()).collect();
    assert_eq!(kids, ["a", "bee"], "{tree}");
    let (a, b, n) = (by_name(&tree, "a"), by_name(&tree, "bee"), by_name(&tree, "n"));
    let id = |t: &Value| t["frame"]["id"].as_str().unwrap().to_string();
    let (fa, fb, fnn) = (id(a), id(b), id(n));
    assert_eq!((a["frame"]["parentId"].as_str(), n["frame"]["parentId"].as_str()), (Some(tid.as_str()), Some(fa.as_str())));
    assert_eq!(a["frame"]["url"], format!("http://127.0.0.1:{port}/child"));
    assert_eq!((b["frame"]["url"].as_str(), b["frame"]["urlFragment"].as_str()), (Some(format!("http://127.0.0.1:{cross}/x").as_str()), Some("#frag")));
    assert_eq!(b["frame"]["securityOrigin"], format!("http://127.0.0.1:{cross}"));
    assert_eq!((n["frame"]["url"].as_str(), n["frame"]["mimeType"].as_str()), (Some("about:srcdoc"), Some("text/html")));
    assert!(a["childFrames"].as_array().is_some_and(|k| k.len() == 1) && b.get("childFrames").is_none(), "{tree}");
    assert_ne!(a["frame"]["loaderId"], b["frame"]["loaderId"]);

    // События каждого подкадра: `frameAttached` (родитель) → `frameNavigated` (его документ) → его контекст.
    for (f, parent) in [(&fa, tid.as_str()), (&fb, tid.as_str()), (&fnn, fa.as_str())] {
        let at = c.find(0, "Page.frameAttached", |p| p["frameId"] == f.as_str());
        assert_eq!(c.log[at]["params"]["parentFrameId"], parent);
        let nav = c.find(at, "Page.frameNavigated", |p| p["frame"]["id"] == f.as_str());
        c.find(nav, "Runtime.executionContextCreated", |p| p["context"]["auxData"]["frameId"] == f.as_str());
    }

    // `Runtime.evaluate` и `callFunctionOn` в контексте подкадра — его документ, глобальные — свои.
    let (ca, cb, cn) = (c.default_ctx(&fa), c.default_ctx(&fb), c.default_ctx(&fnn));
    assert_eq!(c.eval_in(Some(ca), "document.getElementById('c').textContent + typeof pageVar"), "childundefined");
    assert_eq!(c.eval_in(Some(cb), "document.getElementById('x').textContent + location.port"), format!("cross{cross}"));
    assert_eq!(c.eval_in(Some(cn), "document.getElementById('deep').textContent"), "deep");
    let r = c.call("Runtime.callFunctionOn", json!({"functionDeclaration": "function() { return location.pathname + location.hash; }",
        "executionContextId": cb, "returnByValue": true}));
    assert_eq!(r["result"]["result"]["value"], "/x#frag", "{r}");

    // `DOM.getFrameOwner`: элемент `iframe` в документе родителя; главный и неизвестный кадр — ошибки Chrome.
    let r = c.call("DOM.getFrameOwner", json!({"frameId": fnn}));
    let owner = r["result"]["backendNodeId"].as_i64().unwrap_or_else(|| panic!("{r}"));
    let d = c.call("DOM.describeNode", json!({"backendNodeId": owner}));
    assert_eq!((d["result"]["node"]["nodeName"].as_str(), d["result"]["node"]["frameId"].as_str()), (Some("IFRAME"), Some(fnn.as_str())), "{d}");
    let r = c.call("DOM.getFrameOwner", json!({"frameId": tid}));
    assert_eq!(r["error"]["message"], "Frame with the given id does not belong to the target.", "{r}");
    let r = c.call("DOM.getFrameOwner", json!({"frameId": format!("{tid}.999")}));
    assert_eq!(r["error"]["message"], "Frame with the given id was not found.", "{r}");

    // Изолированный мир подкадра: событие до ответа, свой контекст, тот же DOM, глобальные страницы не видны.
    let from = c.log.len();
    let r = c.call("Page.createIsolatedWorld", json!({"frameId": fnn, "worldName": "w"}));
    let w = r["result"]["executionContextId"].as_i64().unwrap_or_else(|| panic!("{r}"));
    let e = c.find(from, "Runtime.executionContextCreated", |p| p["context"]["id"] == w);
    let aux = &c.log[e]["params"]["context"]["auxData"];
    assert_eq!((aux["frameId"].as_str(), aux["isDefault"].as_bool(), aux["type"].as_str()), (Some(fnn.as_str()), Some(false), Some("isolated")));
    c.eval_in(Some(cn), "window.mark = 1");
    assert_eq!(c.eval_in(Some(w), "document.getElementById('deep').textContent + typeof mark"), "deepundefined");
    let r = c.call("Page.createIsolatedWorld", json!({"frameId": format!("{tid}.999")}));
    assert_eq!(r["error"]["message"], "No frame for given id found", "{r}");

    // Вставка: `frameAttached` → контекст нового кадра; снятие: `frameDetached` → снятие его контекста.
    let from = c.log.len();
    c.eval_in(None, "const d = document.createElement('iframe'); d.id = 'dyn'; document.body.append(d); 1");
    c.eval_in(None, "1");
    let at = c.find(from, "Page.frameAttached", |p| p["parentFrameId"] == tid.as_str());
    let fd = c.log[at]["params"]["frameId"].as_str().unwrap().to_string();
    let created = c.find(at, "Runtime.executionContextCreated", |p| p["context"]["auxData"]["frameId"] == fd.as_str());
    let cd = c.log[created]["params"]["context"]["id"].as_i64().unwrap();
    let tree = c.call("Page.getFrameTree", json!({}))["result"]["frameTree"].clone();
    assert_eq!(by_name(&tree, "dyn")["frame"]["url"], "about:blank");
    let from = c.log.len();
    c.eval_in(None, "document.getElementById('dyn').remove(); 1");
    c.eval_in(None, "1");
    let det = c.find(from, "Page.frameDetached", |p| p["frameId"] == fd.as_str());
    assert_eq!(c.log[det]["params"]["reason"], "remove");
    c.find(det, "Runtime.executionContextDestroyed", |p| p["executionContextId"] == cd);
    let r = c.call("Runtime.evaluate", json!({"expression": "1", "contextId": cd}));
    assert_eq!(r["error"]["message"], "Cannot find context with specified id", "{r}");

    // Навигация подкадра: `frameStartedLoading` → снятие прежнего контекста → `frameNavigated` → новый контекст;
    // вложенный кадр прежнего документа снят (`frameDetached`) до `frameNavigated`.
    let from = c.log.len();
    c.eval_in(None, "document.getElementById('a').src = '/child2'; 1");
    c.wait_for("frames[0].document.readyState == 'complete' && frames[0].location.pathname == '/child2'");
    let started = c.find(from, "Page.frameStartedLoading", |p| p["frameId"] == fa.as_str());
    let nav = c.find(started, "Page.frameNavigated", |p| p["frame"]["id"] == fa.as_str());
    assert_eq!(c.log[nav]["params"]["frame"]["url"], format!("http://127.0.0.1:{port}/child2"));
    let gone = c.find(started, "Runtime.executionContextDestroyed", |p| p["executionContextId"] == ca);
    assert!(gone < nav, "{:?}", c.names());
    let det = c.find(from, "Page.frameDetached", |p| p["frameId"] == fnn.as_str());
    assert!(det < nav, "{:?}", c.names());
    let ca2 = c.find(nav, "Runtime.executionContextCreated", |p| p["context"]["auxData"]["frameId"] == fa.as_str());
    let ca2 = c.log[ca2]["params"]["context"]["id"].as_i64().unwrap();
    assert_eq!(c.eval_in(Some(ca2), "document.getElementById('c2').textContent"), "two");
    let tree = c.call("Page.getFrameTree", json!({}))["result"]["frameTree"].clone();
    assert!(by_name(&tree, "a").get("childFrames").is_none(), "{tree}");
}

/// Щелчок, как у Playwright, по кнопке кадра другого источника: `DOM.scrollIntoViewIfNeeded` →
/// `DOM.getContentQuads` (координаты окна страницы) → `Input.dispatchMouseEvent`; `Input.insertText` —
/// в поле кадра в фокусе.
#[test]
fn input_in_cross_origin_frame() {
    CROSS.get_or_init(|| serve(cross_route));
    let port = serve(main_route);
    let cdp = start();
    let (mut c, _) = attach(&cdp);
    let r = c.call("Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/input")}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    c.wait_for("document.readyState == 'complete' && frames.length == 1");
    let tree = c.call("Page.getFrameTree", json!({}))["result"]["frameTree"].clone();
    let ctx = c.default_ctx(by_name(&tree, "f")["frame"]["id"].as_str().unwrap());

    let r = c.call("Runtime.evaluate", json!({"expression": "document.getElementById('b')", "contextId": ctx}));
    let b = r["result"]["result"]["objectId"].as_str().unwrap_or_else(|| panic!("{r}")).to_string();
    let r = c.call("DOM.scrollIntoViewIfNeeded", json!({"objectId": b}));
    assert!(r["error"].is_null(), "{r}");
    let r = c.call("DOM.getContentQuads", json!({"objectId": b}));
    let q: Vec<f64> = r["result"]["quads"][0].as_array().unwrap_or_else(|| panic!("{r}")).iter().map(|v| v.as_f64().unwrap()).collect();
    assert_eq!((q[0], q[4] - q[0], q[5] - q[1]), (54.0, 80.0, 30.0), "{q:?}");
    let (x, y) = (q[0] + 40.0, q[1] + 15.0);
    for (kind, button, buttons) in [("mouseMoved", "none", 0), ("mousePressed", "left", 1), ("mouseReleased", "left", 0)] {
        let r = c.call("Input.dispatchMouseEvent", json!({"type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": 1}));
        assert!(r["error"].is_null(), "{r}");
    }
    let top = c.eval_in(Some(ctx), "document.getElementById('b').getBoundingClientRect().top").as_f64().unwrap();
    assert_eq!(c.eval_in(Some(ctx), "hits.join(' ')"), format!("true,40,{}", top + 15.0));

    c.eval_in(Some(ctx), "document.getElementById('t').focus()");
    c.call("Input.insertText", json!({"text": "текст"}));
    assert_eq!(c.eval_in(Some(ctx), "document.getElementById('t').value"), "текст");
}

/// Команды, которые сами разбирают журнал страницы (`Page.getLayoutMetrics`, повторный `Runtime.enable`), событий
/// кадров не теряют и не повторяют; `runImmediately` в мире, созданном для подкадра, идёт в главный кадр.
#[test]
fn frame_events_survive_other_commands() {
    const FRAMES: usize = 40;
    let cdp = start();
    let (tid, mut c) = open(&cdp);
    c.call("Page.enable", json!({}));
    c.call("Runtime.enable", json!({}));
    c.eval_in(None, "window.left = 40; const t = setInterval(() => { document.body.append(document.createElement('iframe')); \
         if (--left === 0) clearInterval(t); }, 5); 1");
    let t = Instant::now();
    while c.eval_in(None, "left === 0") != json!(true) {
        assert!(t.elapsed() < Duration::from_secs(20), "вставка кадров не кончилась");
        for _ in 0..5 {
            assert!(c.call("Page.getLayoutMetrics", json!({}))["error"].is_null());
            c.call("Runtime.enable", json!({}));
        }
    }
    c.eval_in(None, "1");
    let mut attached: Vec<&str> = c.log.iter().filter(|e| e["method"] == "Page.frameAttached").map(|e| e["params"]["frameId"].as_str().unwrap()).collect();
    assert_eq!(attached.len(), FRAMES, "{attached:?}");
    attached.sort_unstable();
    attached.dedup();
    assert_eq!(attached.len(), FRAMES, "повтор frameAttached");
    let sub = attached[0].to_string();

    // Контекст подкадра — только после его `frameAttached`.
    for (i, e) in c.log.iter().enumerate().filter(|(_, e)| e["method"] == "Runtime.executionContextCreated") {
        let f = &e["params"]["context"]["auxData"]["frameId"];
        let known = *f == tid.as_str() || c.log[..i].iter().any(|a| a["method"] == "Page.frameAttached" && a["params"]["frameId"] == *f);
        assert!(known, "контекст до frameAttached: {f}");
    }
    // Служебный мир `Page.getLayoutMetrics` не объявлен ни в одном кадре.
    assert!(!c.log.iter().any(|e| e["params"]["context"]["name"] == "untra-internal"), "{:?}", c.names());

    let from = c.log.len();
    let r = c.call("Page.createIsolatedWorld", json!({"frameId": sub, "worldName": "only-sub"}));
    let w = r["result"]["executionContextId"].as_i64().unwrap_or_else(|| panic!("{r}"));
    c.call("Page.addScriptToEvaluateOnNewDocument", json!({"source": "globalThis.ran = 1", "worldName": "only-sub", "runImmediately": true}));
    let e = c.find(from, "Runtime.executionContextCreated", |p| p["context"]["name"] == "only-sub" && p["context"]["auxData"]["frameId"] == tid.as_str());
    let main = c.log[e]["params"]["context"]["id"].as_i64().unwrap();
    assert_eq!(c.eval_in(Some(main), "typeof ran"), "number");
    assert_eq!(c.eval_in(Some(w), "typeof ran"), "undefined");
}

/// Этапы кадра `frame` в журнале после `from`: (этап, `loaderId`).
fn frame_stages(c: &Client, from: usize, frame: &str) -> Vec<(String, String)> {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    c.log[from..]
        .iter()
        .filter_map(|e| {
            let p = &e["params"];
            match e["method"].as_str()? {
                "Page.frameAttached" if p["frameId"] == frame => Some(("attached".into(), String::new())),
                "Page.frameNavigated" if p["frame"]["id"] == frame => Some(("navigated".into(), text(&p["frame"]["loaderId"]))),
                "Page.lifecycleEvent" if p["frameId"] == frame => Some((text(&p["name"]), text(&p["loaderId"]))),
                _ => None,
            }
        })
        .collect()
}

/// Документы подкадров фиксируются, пока клиент шлёт команды: этапы кадра не обгоняют его `frameAttached` и
/// `frameNavigated`, между какими бы заданиями рассылки ни пришлась фиксация.
#[test]
fn lifecycle_never_overtakes_frame_navigation() {
    const FRAMES: usize = 60;
    let port = serve(main_route);
    let cdp = start();
    let (mut c, _) = attach(&cdp);
    c.call("Page.setLifecycleEventsEnabled", json!({"enabled": true}));
    c.call("Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/child2")}));
    let from = c.log.len();
    c.eval_in(None, "window.left = 60; window.loaded = 0; const t = setInterval(() => { const f = document.createElement('iframe'); \
         f.src = '/child2'; f.onload = () => loaded++; document.body.append(f); if (--left === 0) clearInterval(t); }, 5); 1");
    let t = Instant::now();
    while c.eval_in(None, "loaded === 60") != json!(true) {
        assert!(t.elapsed() < Duration::from_secs(60), "кадры не загрузились");
    }
    c.eval_in(None, "1");
    let frames: Vec<String> = c.log[from..]
        .iter()
        .filter(|e| e["method"] == "Page.frameAttached")
        .map(|e| e["params"]["frameId"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(frames.len(), FRAMES, "{frames:?}");
    for f in &frames {
        let st = frame_stages(&c, from, f);
        let names: Vec<_> = st.iter().map(|s| s.0.as_str()).collect();
        assert!(names.starts_with(&["attached", "init", "init", "navigated", "DOMContentLoaded", "load"]), "{f}: {st:?}");
    }
}

/// `Page.lifecycleEvent` подкадра несёт `loaderId` своего документа, а не главного: «init» начального пустого документа
/// при создании кадра, «init» документа навигации до `frameNavigated`, затем `DOMContentLoaded` и `load`; повтор при
/// включении — с `loaderId` текущего документа кадра.
#[test]
fn lifecycle_events_carry_frame_loader() {
    CROSS.get_or_init(|| serve(cross_route));
    let port = serve(main_route);
    let cdp = start();
    let (mut c, tid) = attach(&cdp);
    c.call("Page.setLifecycleEventsEnabled", json!({"enabled": true}));
    let r = c.call("Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/")}));
    let main = r["result"]["loaderId"].as_str().unwrap().to_string();
    c.wait_for("document.readyState == 'complete' && frames.length == 2 && frames[0].frames.length == 1");
    let tree = c.call("Page.getFrameTree", json!({}))["result"]["frameTree"].clone();
    let names = |st: &[(String, String)]| st.iter().map(|s| s.0.clone()).collect::<Vec<_>>();
    let mut loaders = vec![main.clone()];
    for frame in ["a", "bee", "n"] {
        let f = &by_name(&tree, frame)["frame"];
        let (id, loader) = (f["id"].as_str().unwrap(), f["loaderId"].as_str().unwrap().to_string());
        let st = frame_stages(&c, 0, id);
        assert_eq!(names(&st), ["attached", "init", "init", "navigated", "DOMContentLoaded", "load"], "{frame}: {st:?}");
        assert!(st[2..].iter().all(|s| s.1 == loader), "{frame} {loader}: {st:?}");
        assert!(!st[1].1.is_empty() && st[1].1 != loader, "у начального пустого документа свой loaderId: {st:?}");
        loaders.push(loader);
    }
    let count = loaders.len();
    loaders.sort();
    loaders.dedup();
    assert_eq!(loaders.len(), count, "loaderId документов различны");
    let st = frame_stages(&c, 0, &tid);
    assert!(st.iter().any(|s| s.0 == "load" && s.1 == main), "{st:?}");
    assert!(st.iter().all(|s| s.0 != "commit"), "живого «commit» у Chrome нет: {st:?}");

    // Новый документ кадра — новый `loaderId`; повтор отдаёт отметки только его.
    let a = by_name(&tree, "a")["frame"]["id"].as_str().unwrap().to_string();
    let from = c.log.len();
    c.eval_in(None, "document.getElementById('a').src = '/child2'; 1");
    c.wait_for("!!frames[0].document.getElementById('c2') && frames[0].document.readyState == 'complete'");
    let st = frame_stages(&c, from, &a);
    assert_eq!(names(&st), ["init", "navigated", "DOMContentLoaded", "load"], "{st:?}");
    let next = st[0].1.clone();
    assert!(st.iter().all(|s| s.1 == next) && !loaders.contains(&next), "{st:?}");
    c.call("Page.setLifecycleEventsEnabled", json!({"enabled": false}));
    let from = c.log.len();
    c.call("Page.setLifecycleEventsEnabled", json!({"enabled": true}));
    let st = frame_stages(&c, from, &a);
    assert!(st.iter().any(|s| s.0 == "load") && st.iter().all(|s| s.1 == next), "{st:?}");
}
