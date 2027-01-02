//! Тела, редиректы и сетевые сведения событий `Network.*` режима `untra cdp` на странице потока и процесса движка. Ожидания — по
//! исходнику Chromium 157 (`inspector_network_agent.cc`: `FormDataToString` 902, `BuildObjectForTiming` 873, редирект 1375,
//! `getRequestPostData` 2887; `network_handler.cc` 3187); текст отказа о непрочитанном теле снят с Chrome for Testing 157.
//! `read_fetch_body_*`, `unread_*` зависят от правки журнала страницы (`crates/page/src/netlog.rs`): когда тело `fetch()` забрано.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

struct Cdp {
    child: Child,
    port: u16,
    _stderr: BufReader<std::process::ChildStderr>,
}

impl Drop for Cdp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(engine: &str, more: &[&str]) -> Cdp {
    let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .args(["cdp", "--profile", PROFILE, "--allow-private", "--port", "0", "--engine", engine])
        .args(more)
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

fn connect(cdp: &Cdp) -> TcpStream {
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    write!(s, "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", cdp.port).unwrap();
    let mut r = String::new();
    s.read_to_string(&mut r).unwrap();
    let v: Value = serde_json::from_str(r.split_once("\r\n\r\n").unwrap().1).unwrap();
    let ws = v["webSocketDebuggerUrl"].as_str().unwrap().to_string();
    let path = ws.split_once(&format!("127.0.0.1:{}", cdp.port)).unwrap().1.to_string();
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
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
            return (events, v);
        }
        events.push(v);
    }
}

fn open(s: &mut TcpStream) -> String {
    send(s, json!({"id": 1, "method": "Target.createTarget", "params": {"url": "about:blank"}}));
    let tid = loop {
        let v = recv(s);
        if v["id"] == 1 {
            break v["result"]["targetId"].as_str().unwrap_or_else(|| panic!("{v}")).to_string();
        }
    };
    send(s, json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": tid, "flatten": true}}));
    loop {
        let v = recv(s);
        if v["id"] == 2 {
            return v["result"]["sessionId"].as_str().unwrap().to_string();
        }
    }
}

/// Страница, с которой сняты ответы Chrome 157 на `Page.getResourceTree` и `Page.getResourceContent`
/// (картинки там настоящие, здесь — строка: содержимое команды не разбирают).
const RICH: &str = r##"<!DOCTYPE html><html lang=ru><head><meta charset=utf-8><title>Проба = 1</title><meta http-equiv="Content-Security-Policy" content="img-src *"><link rel=stylesheet href="/s.css"><style>p{color:red}</style><script src="a.js"></script></head><body onload="1" class="a&amp;b"><!--c--><p hidden>скрыт</p><input type=hidden name=q><input value=1><p>Привет &lt;b&gt; &nbsp;x</p><a href="/next?a=1&amp;b=2" ping="/p" onclick="x()">n</a><img src="i.png" srcset="i.png 2x"><noscript>no</noscript><iframe src="/f"></iframe><iframe srcdoc="<b>s</b>"></iframe><div id=h></div><br><svg viewBox="0 0 1 1"><path d="M0 0"/></svg><template><i>t</i></template><script>h.attachShadow({mode:'open'}).innerHTML='<style>i{top:0}</style><i>sh</i>';fetch('/j')</script></body></html>"##;

/// Ответ сервера на `path`; `None` — запрос висит.
fn answer(method: &str, path: &str) -> Option<String> {
    let full = |status: &str, headers: &str, body: &str| Some(format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\n\r\n{body}", body.len()));
    match path {
        "/json" => full("200 OK", "Content-Type: application/json\r\n", r#"{"a":1}"#),
        "/no-store" => full("200 OK", "Content-Type: text/plain\r\nCache-Control: no-store\r\n", "kept"),
        "/302" => full("302 Found", "Location: /303\r\nX-Step: one\r\n", ""),
        "/303" => full("303 See Other", "Location: /to?q#f\r\nX-Step: two\r\n", ""),
        "/307" => full("307 Temporary Redirect", "Location: /to\r\n", ""),
        "/doc302" => full("302 Found", "Location: /page\r\n", ""),
        "/hang" | "/hang?next" | "/hang?worker" | "/hang?frame" | "/hang?gone" => None,
        "/no-frames" => full("200 OK", "Content-Type: text/html\r\nContent-Security-Policy: frame-src 'none'\r\n", "<!DOCTYPE html><title>n</title>"),
        "/empty-body" => full("200 OK", "Content-Type: text/plain\r\n", ""),
        "/cached" => full("200 OK", "Content-Type: text/plain\r\nCache-Control: max-age=99\r\n", "cached"),
        "/missing" => full("404 Not Found", "Content-Type: application/json\r\n", r#"{"error":"none"}"#),
        "/" => full("200 OK", "Content-Type: text/html; charset=utf-8\r\n", RICH),
        "/f" => full("200 OK", "Content-Type: text/html\r\n", "<title>f</title><img src=/i.png?f><p>in</p>"),
        "/s.css" => full("200 OK", "Content-Type: text/css\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\n", "body{background:url(b.png)}"),
        "/a.js" => full("200 OK", "Content-Type: text/javascript\r\n", "var a=1;"),
        "/i.png" | "/b.png" | "/i.png?f" => full("200 OK", "Content-Type: image/png\r\n", "picture"),
        "/page" => full("200 OK", "Content-Type: text/html\r\n", "<!DOCTYPE html><title>n</title>"),
        "/csp" => full("200 OK", "Content-Type: text/html\r\nContent-Security-Policy: connect-src 'self'\r\n", "<!DOCTYPE html><title>n</title>"),
        "/busy" => full("200 OK", "Content-Type: text/html\r\n", "<!DOCTYPE html><title>n</title><script>fetch('/hang').catch(() => 0)</script>"),
        "/imports.js" => full("200 OK", "Content-Type: text/javascript\r\n", "importScripts('/dep.js'); postMessage(1)"),
        "/dep.js" | "/pre.js" => full("200 OK", "Content-Type: text/javascript\r\n", "var dep=1;"),
        "/hang-worker.js" => full("200 OK", "Content-Type: text/javascript\r\n", "fetch('/hang?worker')"),
        _ => full("200 OK", "Content-Type: text/plain\r\n", method),
    }
}

/// `hello ` пятьдесят раз, сжатое gzip.
const GZIP: &[u8] = &[31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 203, 72, 205, 201, 201, 87, 200, 24, 37, 137, 32, 1, 193, 72, 66, 89, 44, 1, 0, 0];

/// HTTP/1.1 с постоянными соединениями.
fn server() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            std::thread::spawn(move || serve(s));
        }
    });
    port
}

fn serve(mut s: TcpStream) {
    loop {
        let mut data = Vec::new();
        let mut b = [0u8; 1];
        while !data.ends_with(b"\r\n\r\n") {
            match s.read(&mut b) {
                Ok(0) | Err(_) => return,
                Ok(_) => data.push(b[0]),
            }
        }
        let head = String::from_utf8_lossy(&data).to_string();
        let mut first = head.split(' ');
        let (method, path) = (first.next().unwrap_or_default(), first.next().unwrap_or_default());
        let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").and_then(|n| n.parse().ok())).unwrap_or(0);
        let mut body = vec![0u8; length];
        if s.read_exact(&mut body).is_err() {
            return;
        }
        if path == "/gzip" {
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n", GZIP.len());
            let _ = s.write_all(GZIP);
            continue;
        }
        if path == "/part" {
            // Половина тела; остальное не придёт никогда.
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 8\r\n\r\npart");
            let _ = s.read(&mut b);
            return;
        }
        if path == "/late" {
            // Вторая часть приходит, когда команд уже нет.
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 12\r\n\r\npart");
            std::thread::sleep(std::time::Duration::from_millis(500));
            let _ = s.write_all(b"late");
            let _ = s.read(&mut b);
            return;
        }
        match answer(method, path) {
            Some(r) => {
                if s.write_all(r.as_bytes()).is_err() {
                    return;
                }
            }
            // Клиент рвёт соединение сам.
            None => {
                let _ = s.read(&mut b);
                return;
            }
        }
    }
}

pub(crate) struct Tab {
    _cdp: Cdp,
    s: TcpStream,
    sid: String,
    base: String,
    id: i64,
    pub(crate) events: Vec<Value>,
}

impl Tab {
    /// Вкладка с `Network.enable` (`params`) на странице `/page`.
    fn new(engine: &str, params: Value) -> Tab {
        let mut t = Tab::open(engine, &[], &format!("http://127.0.0.1:{}", server()), params);
        t.navigate("/page");
        t
    }

    /// Пустая вкладка с `Network.enable`; `more` — ключи `untra cdp`, `base` — происхождение, от которого берутся пути.
    pub(crate) fn at(engine: &str, more: &[&str], base: &str) -> Tab {
        Tab::open(engine, more, base, json!({}))
    }

    fn open(engine: &str, more: &[&str], base: &str, params: Value) -> Tab {
        let cdp = start(engine, more);
        let mut s = connect(&cdp);
        let sid = open(&mut s);
        let mut t = Tab { _cdp: cdp, s, sid, base: base.into(), id: 10, events: Vec::new() };
        t.ok("Page.enable", json!({}));
        t.ok("Network.enable", params);
        t
    }

    fn port(&self) -> u16 {
        self.base.rsplit(':').next().unwrap().parse().unwrap()
    }

    pub(crate) fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let (evs, r) = call(&mut self.s, self.id, &self.sid, method, params);
        self.events.extend(evs);
        r
    }

    pub(crate) fn ok(&mut self, method: &str, params: Value) -> Value {
        let r = self.call(method, params);
        assert!(r["error"].is_null(), "{method}: {r}");
        r["result"].clone()
    }

    pub(crate) fn navigate(&mut self, path: &str) {
        self.events.clear();
        let url = format!("{}{path}", self.base);
        self.ok("Page.navigate", json!({"url": url}));
        self.wait("Page.loadEventFired", |_| true);
    }

    pub(crate) fn eval(&mut self, expr: &str) -> Value {
        let r = self.ok("Runtime.evaluate", json!({"expression": expr, "returnByValue": true, "awaitPromise": true}));
        assert!(r["exceptionDetails"].is_null(), "{r}");
        r["result"]["value"].clone()
    }

    /// Параметры первого события `method`, подходящего под `f`: уже пришедшего или следующего.
    pub(super) fn wait(&mut self, method: &str, f: impl Fn(&Value) -> bool) -> Value {
        let mut i = 0;
        loop {
            if i == self.events.len() {
                let e = recv(&mut self.s);
                self.events.push(e);
            }
            let e = &self.events[i];
            if e["method"] == method && f(&e["params"]) {
                return e["params"].clone();
            }
            i += 1;
        }
    }

    /// Запрос `path` от начала до исхода: параметры `requestWillBeSent` по порядку, `responseReceived` и исход.
    pub(crate) fn request(&mut self, path: &str) -> (Vec<Value>, Value, Value) {
        let url = format!("{}{path}", self.base);
        let id = self.wait("Network.requestWillBeSent", |p| p["request"]["url"] == url.as_str())["requestId"].clone();
        let end = self.wait("Network.loadingFinished", |p| p["requestId"] == id);
        let of = |m: &str| self.events.iter().filter(|e| e["method"] == m && e["params"]["requestId"] == id).map(|e| e["params"].clone()).collect::<Vec<_>>();
        let mut response = of("Network.responseReceived");
        assert_eq!(response.len(), 1, "{response:?}");
        (of("Network.requestWillBeSent"), response.remove(0), end)
    }
}

pub(crate) fn error(r: &Value) -> (i64, &str) {
    (r["error"]["code"].as_i64().unwrap_or_else(|| panic!("нет ошибки: {r}")), r["error"]["message"].as_str().unwrap_or_default())
}

fn read_fetch_body(engine: &str) {
    let mut t = Tab::new(engine, json!({}));
    assert_eq!(t.eval("fetch('/json').then(r => r.json()).then(j => j.a)"), 1);
    let (sent, ..) = t.request("/json");
    let r = t.ok("Network.getResponseBody", json!({"requestId": sent[0]["requestId"]}));
    assert_eq!(r, json!({"body": r#"{"a":1}"#, "base64Encoded": false}));
}

/// `fetch()` с телом: ответ 200 и ответ 404 отдают тело, запрос — `postData` в событии и командой.
fn post_fetch_bodies(engine: &str) {
    let mut t = Tab::new(engine, json!({}));
    for (path, status, body) in [("/json", 200, r#"{"a":1}"#), ("/missing", 404, r#"{"error":"none"}"#)] {
        let sent = format!(r#"{{"to":"{path}"}}"#);
        let expr = format!("fetch('{path}', {{method: 'POST', headers: {{'X-Probe': 'p'}}, body: '{sent}'}}).then(r => r.text())");
        assert_eq!(t.eval(&expr), body);
        let (start, response, _) = t.request(path);
        let id = json!({"requestId": start[0]["requestId"]});
        // Регистр имени Chrome сохраняет, `Headers` крейта web приводит к строчным: долг web, здесь — только наличие.
        let probe = start[0]["request"]["headers"].as_object().unwrap().iter().find(|(k, _)| k.eq_ignore_ascii_case("x-probe"));
        assert_eq!((&start[0]["request"]["postData"], probe.map(|p| p.1)), (&json!(sent), Some(&json!("p"))), "{path}");
        assert_eq!(response["response"]["status"], status);
        assert_eq!(t.ok("Network.getRequestPostData", id.clone())["postData"], sent.as_str());
        assert_eq!(t.ok("Network.getResponseBody", id), json!({"body": body, "base64Encoded": false}), "{path}");
    }
}

/// Дерево и содержимое ресурсов: `fetch` не ресурс, фрагмент адреса не важен.
fn page_resources(engine: &str) {
    let mut t = Tab::new(engine, json!({}));
    t.navigate("/");
    let base = t.base.clone();
    let tree = t.ok("Page.getResourceTree", json!({}))["frameTree"].clone();
    let main = tree["frame"]["id"].clone();
    assert_eq!((&tree["frame"]["url"], tree["childFrames"].as_array().unwrap().len()), (&json!(format!("{base}/")), 2));
    assert!(tree["childFrames"].as_array().unwrap().iter().all(|f| f["resources"].is_array()), "{tree}");
    let list = tree["resources"].as_array().unwrap();
    let get = |p: &str| list.iter().find(|r| r["url"] == format!("{base}{p}")).unwrap_or_else(|| panic!("нет {p}: {list:?}"));
    assert_eq!(*get("/s.css"), json!({"url": format!("{base}/s.css"), "type": "Stylesheet", "mimeType": "text/css", "contentSize": 27, "lastModified": 1445412480}));
    assert_eq!((&get("/a.js")["type"], &get("/i.png")["type"], &get("/b.png")["mimeType"]), (&json!("Script"), &json!("Image"), &json!("image/png")));
    assert!(list.iter().all(|r| r["url"] != format!("{base}/j") && r["url"] != format!("{base}/")), "{list:?}");
    t.eval("new Promise(r => { globalThis.w = new Worker('/imports.js'); w.onmessage = () => r(1) })");
    t.eval("new Promise(r => { const l = document.createElement('link'); l.rel = 'prefetch'; l.href = '/pre.js'; l.onload = l.onerror = r; document.head.append(l) }).then(() => 1)");
    let mut content = |url: String| t.call("Page.getResourceContent", json!({"frameId": main, "url": url}));
    assert_eq!(content(format!("{base}/#x"))["result"], json!({"content": RICH, "base64Encoded": false}));
    assert_eq!(content(format!("{base}/a.js"))["result"], json!({"content": "var a=1;", "base64Encoded": false}));
    assert_eq!(content(format!("{base}/dep.js"))["result"], json!({"content": "var dep=1;", "base64Encoded": false}));
    // Предзагруженное Chrome текстом не считает (`HasTextContent`, `inspector_page_agent.cc:258`).
    assert_eq!(content(format!("{base}/pre.js"))["result"], json!({"content": "dmFyIGRlcD0xOw==", "base64Encoded": true}));
    assert_eq!(content(format!("{base}/i.png"))["result"], json!({"content": "cGljdHVyZQ==", "base64Encoded": true}));
    for p in ["/j", "/none"] {
        assert_eq!(error(&content(format!("{base}{p}"))), (-32000, "No resource with given URL found"), "{p}");
    }
    let r = t.call("Page.getResourceContent", json!({"frameId": "X", "url": base}));
    assert_eq!(error(&r), (-32000, "No frame for given id found"));
    t.ok("Page.disable", json!({}));
    let r = t.call("Page.getResourceContent", json!({"frameId": main, "url": base}));
    assert_eq!(error(&r), (-32000, "Agent is not enabled."));
}

/// Обычный ответ Chrome вычитывает сам, через 50 мс после заголовков: `loadingFinished` приходит без чтения страницей, тело
/// после него есть (съёмка 157).
fn unread_fetch_body(engine: &str) {
    let mut t = Tab::new(engine, json!({}));
    assert_eq!(t.eval("fetch('/json').then(r => { globalThis.kept = r; return r.status; })"), 200);
    let (sent, ..) = t.request("/json");
    let r = t.ok("Network.getResponseBody", json!({"requestId": sent[0]["requestId"]}));
    assert_eq!(r, json!({"body": r#"{"a":1}"#, "base64Encoded": false}));
}

/// Ответ `no-store` ждёт чтения страницей сколько угодно: до него нет ни тела, ни `loadingFinished` (съёмка 157).
fn unread_no_store_body(engine: &str) {
    let mut t = Tab::new(engine, json!({}));
    assert_eq!(t.eval("fetch('/no-store').then(r => { globalThis.kept = r; return new Promise(d => setTimeout(d, 200, r.status)); })"), 200);
    let id = t.wait("Network.responseReceived", |p| p["type"] == "Fetch")["requestId"].clone();
    let r = t.call("Network.getResponseBody", json!({"requestId": id}));
    assert_eq!(error(&r), (-32000, "No data found for resource with given identifier"));
    assert!(!t.events.iter().any(|e| e["method"] == "Network.loadingFinished" && e["params"]["requestId"] == id), "{:?}", t.events);
    assert_eq!(t.eval("kept.text()"), "kept");
    t.wait("Network.loadingFinished", |p| p["requestId"] == id);
    assert_eq!(t.ok("Network.getResponseBody", json!({"requestId": id}))["body"], "kept");
}

fn post_data(engine: &str) {
    let mut t = Tab::new(engine, json!({"maxPostDataSize": 8}));
    t.eval("fetch('/text', {method: 'POST', body: 'a=\u{44f}'}).then(r => r.text())");
    t.eval("fetch('/bin', {method: 'POST', body: new Uint8Array([255, 0])}).then(r => r.text())");
    t.eval("fetch('/long', {method: 'PUT', body: '123456789'}).then(r => r.text())");
    t.eval("fetch('/empty', {method: 'POST', body: ''}).then(r => r.text())");
    let mut sent = |path: &str| t.request(path).0.remove(0);
    let (text, bin, long, empty) = (sent("/text"), sent("/bin"), sent("/long"), sent("/empty"));
    let shown = |v: &Value| (v["request"]["hasPostData"].clone(), v["request"]["postData"].clone(), v["request"]["postDataEntries"].clone());
    assert_eq!(shown(&text), (json!(true), json!("a=\u{44f}"), json!([{"bytes": "YT3Rjw=="}])));
    assert_eq!(shown(&bin), (json!(true), json!("\u{ff}\0"), json!([{"bytes": "/wA="}])));
    // Больше `maxPostDataSize` — только признак; содержимое отдаёт команда.
    assert_eq!(shown(&long), (json!(true), Value::Null, Value::Null));
    // Пустое тело — тоже тело (съёмка 157).
    assert_eq!(shown(&empty), (json!(true), Value::Null, json!([{"bytes": ""}])));
    assert_eq!(t.ok("Network.getRequestPostData", json!({"requestId": text["requestId"]})), json!({"postData": "a=\u{44f}", "base64Encoded": false}));
    assert_eq!(t.ok("Network.getRequestPostData", json!({"requestId": long["requestId"]}))["postData"], "123456789");
    assert_eq!(t.ok("Network.getRequestPostData", json!({"requestId": empty["requestId"]})), json!({"postData": "", "base64Encoded": true}));
    let r = t.call("Network.getRequestPostData", json!({"requestId": "none"}));
    assert_eq!(error(&r), (-32000, "No resource with given id was found"));
}

fn redirects(engine: &str) {
    let mut t = Tab::new(engine, json!({}));
    let base = t.base.clone();
    assert_eq!(t.eval("fetch('/302', {method: 'POST', body: 'x'}).then(r => r.text())"), "GET");
    let (sent, response, _) = t.request("/302");
    let steps: Vec<_> = sent.iter().map(|p| (p["request"]["method"].as_str().unwrap(), p["request"]["url"].as_str().unwrap().strip_prefix(&base).unwrap(), &p["redirectResponse"]["status"])).collect();
    assert_eq!(steps, [("POST", "/302", &Value::Null), ("GET", "/303", &json!(302)), ("GET", "/to?q", &json!(303))]);
    assert_eq!(sent[2]["request"]["urlFragment"], "#f");
    assert_eq!((&sent[1]["redirectResponse"]["url"], &sent[2]["redirectResponse"]["url"]), (&json!(format!("{base}/302")), &json!(format!("{base}/303"))));
    let step = |v: &Value| v["redirectResponse"]["headers"].as_object().unwrap().iter().find(|(k, _)| k.eq_ignore_ascii_case("x-step")).unwrap().1.clone();
    assert_eq!((step(&sent[1]), step(&sent[2])), (json!("one"), json!("two")));
    assert_eq!((&sent[0]["request"]["hasPostData"], &sent[1]["request"]["hasPostData"]), (&json!(true), &Value::Null));
    assert_eq!(sent[1]["redirectResponse"]["remotePort"], t.port());
    let mut at: Vec<f64> = sent.iter().map(|p| p["timestamp"].as_f64().unwrap()).collect();
    at.push(response["timestamp"].as_f64().unwrap());
    assert!(at.is_sorted(), "{at:?}");
    assert_eq!(response["response"]["status"], 200);

    let r = t.call("Network.getRequestPostData", json!({"requestId": sent[0]["requestId"]}));
    assert_eq!(error(&r), (-32000, "No post data available for the request"));

    // 307 сохраняет метод и тело.
    assert_eq!(t.eval("fetch('/307', {method: 'POST', body: 'x'}).then(r => r.text())"), "POST");
    let (sent, ..) = t.request("/307");
    assert_eq!(sent.len(), 2);
    assert_eq!((&sent[1]["request"]["method"], &sent[1]["request"]["postData"]), (&json!("POST"), &json!("x")));
    assert_eq!(t.ok("Network.getRequestPostData", json!({"requestId": sent[0]["requestId"]}))["postData"], "x");

    // Документ: `documentURL` шага — его адрес.
    t.navigate("/doc302");
    let (sent, ..) = t.request("/doc302");
    let docs: Vec<_> = sent.iter().map(|p| p["documentURL"].as_str().unwrap().strip_prefix(&base).unwrap()).collect();
    assert_eq!(docs, ["/doc302", "/page"]);
    assert_eq!(sent[1]["redirectResponse"]["status"], 302);
}

fn transfer(engine: &str) {
    let mut t = Tab::new(engine, json!({}));
    let mut last = Value::Null;
    for path in ["/a", "/b"] {
        t.eval(&format!("fetch('{path}').then(r => r.text())"));
        let (sent, response, end) = t.request(path);
        let r = &response["response"];
        assert_eq!((&r["remoteIPAddress"], &r["remotePort"], &r["protocol"], &r["fromDiskCache"]), (&json!("127.0.0.1"), &json!(t.port()), &json!("http/1.1"), &json!(false)));
        assert_eq!(end["encodedDataLength"], answer("GET", path).unwrap().len());
        assert!(r["encodedDataLength"].as_u64().unwrap() <= end["encodedDataLength"].as_u64().unwrap(), "{r}");
        // Номер соединения есть всегда; тот же, что у прошлого запроса, — только у переиспользованного.
        assert!(r["connectionId"].as_u64().unwrap() > 0, "{r}");
        if r["connectionId"] == last {
            assert_eq!(r["connectionReused"], true, "{r}");
        }
        last = r["connectionId"].clone();
        // `requestTime` — по шкале `timestamp`; этапы переиспользованного соединения — `-1`.
        let at = r["timing"]["requestTime"].as_f64().unwrap();
        assert!(sent[0]["timestamp"].as_f64().unwrap() <= at && at <= response["timestamp"].as_f64().unwrap(), "{sent:?} {response}");
        if r["connectionReused"] == true {
            assert_eq!(r["timing"]["connectStart"], -1.0, "{r}");
        }
        assert!(r["timing"]["receiveHeadersEnd"].as_f64().unwrap() >= r["timing"]["sendEnd"].as_f64().unwrap(), "{r}");
    }
}

fn aborted(engine: &str) {
    let mut t = Tab::new(engine, json!({}));
    t.eval("globalThis.c = new AbortController(); globalThis.p = fetch('/hang', {signal: c.signal}).catch(e => e.name); 1");
    let id = t.wait("Network.requestWillBeSent", |p| p["type"] == "Fetch")["requestId"].clone();
    assert_eq!(t.eval("c.abort(); p"), "AbortError");
    let f = t.wait("Network.loadingFailed", |p| p["requestId"] == id);
    assert_eq!((&f["errorText"], &f["canceled"]), (&json!("net::ERR_ABORTED"), &json!(true)));
}

/// Событие запроса не ждёт ни ответа, ни сведений, которых не будет: обрыв сразу после отправки, отказ CSP перед следующим
/// запросом, запрос воркера без ответа, подмена и отказ на паузе `Fetch`. Перехвата у процесса движка нет — он отказывает (SPEC.md).
fn early_ends(engine: &str) {
    let mut t = Tab::new(engine, json!({}));
    t.navigate("/csp");
    let url = |t: &Tab, path: &str| format!("{}{path}", t.base);
    // Порядок событий запроса `id`: первое — его начало.
    let order = |t: &Tab, id: &Value| -> Vec<String> {
        let mine = t.events.iter().filter(|e| e["params"]["requestId"] == *id || e["params"]["networkId"] == *id);
        mine.map(|e| e["method"].as_str().unwrap().to_string()).filter(|m| !m.ends_with("ExtraInfo")).collect()
    };

    assert_eq!(t.eval("const c = new AbortController(); const p = fetch('/hang', {signal: c.signal}).catch(e => e.name); c.abort(); p"), "AbortError");
    let hang = url(&t, "/hang");
    let id = t.wait("Network.requestWillBeSent", |p| p["request"]["url"] == hang)["requestId"].clone();
    t.wait("Network.loadingFailed", |p| p["requestId"] == id);
    assert_eq!(order(&t, &id), ["Network.requestWillBeSent", "Network.loadingFailed"]);

    let other = format!("http://127.0.0.1:{}", server());
    assert_eq!(t.eval(&format!("fetch('{other}/json').catch(e => e.name)")), "TypeError");
    t.eval("fetch('/hang?next').catch(() => 0); new Worker('/hang-worker.js'); 1");
    for path in ["/hang?next", "/hang?worker"] {
        let u = url(&t, path);
        t.wait("Network.requestWillBeSent", |p| p["request"]["url"] == u);
    }
    // Долг: Chrome по исходнику сообщает и о запрещённом (`InspectorNetworkAgent::DidBlockRequest`, `inspector_network_agent.cc:1314`).
    assert!(!t.events.iter().any(|e| e["params"]["request"]["url"] == format!("{other}/json")), "{:?}", t.events);

    if engine == "process" {
        let r = t.call("Fetch.enable", json!({}));
        assert_eq!(error(&r), (-32000, "Fetch interception is not supported for engine-process targets"));
        return;
    }
    t.ok("Fetch.enable", json!({"patterns": [{"urlPattern": "*/twin"}]}));
    for (command, more, end) in [
        ("Fetch.fulfillRequest", json!({"responseCode": 200}), &["Network.responseReceived", "Network.loadingFinished"][..]),
        ("Fetch.failRequest", json!({"errorReason": "Failed"}), &["Network.loadingFailed"][..]),
    ] {
        t.events.clear();
        t.eval("fetch('/twin').catch(() => 0); 1");
        let paused = t.wait("Fetch.requestPaused", |_| true);
        let id = paused["networkId"].clone();
        let mut go = more;
        go["requestId"] = paused["requestId"].clone();
        t.ok(command, go);
        t.wait(end[end.len() - 1], |p| p["requestId"] == id);
        let all: Vec<&str> = ["Network.requestWillBeSent", "Fetch.requestPaused"].iter().chain(end).copied().collect();
        assert_eq!(order(&t, &id), all, "{command}");
    }
}

/// Событие документа кадра ждёт сведений о запросе; чем бы навигация кадра ни кончилась, ни оно, ни событие следующего запроса не
/// застревает. `VeryHigh` — константа навигации (`network_handler.cc:3220`); съёмка 157 есть для обычного кадра и `/hang-doc`.
fn frame_documents(engine: &str) {
    let mut t = Tab::new(engine, json!({}));
    let port = tokio::net::TcpSocket::new_v4().unwrap();
    port.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let (finished, failed) = ("Network.loadingFinished", "Network.loadingFailed");
    let mut n = 0;
    // Навигация кадра `f`, адрес её запроса (пусто — запроса нет) и исход (пусто — его не ждём); следом — запрос страницы.
    let mut run = |t: &mut Tab, start: &str, url: &str, end: &str| {
        n += 1;
        t.events.clear();
        t.eval(&format!("{{ const f = document.createElement('iframe'); {start}; if (!f.name && !f.dataset.gone) document.body.append(f); fetch('/json?{n}').then(r => r.text(), () => 0) }}"));
        let next = format!("{}/json?{n}", t.base);
        t.wait("Network.requestWillBeSent", |p| p["request"]["url"] == next);
        if url.is_empty() {
            return Value::Null;
        }
        let url = if url.starts_with('/') { format!("{}{url}", t.base) } else { url.to_string() };
        let sent = t.wait("Network.requestWillBeSent", |p| p["request"]["url"] == url);
        assert_eq!((&sent["type"], &sent["request"]["initialPriority"]), (&json!("Document"), &json!("VeryHigh")), "{start}");
        if !end.is_empty() {
            t.wait(end, |p| p["requestId"] == sent["requestId"]);
        }
        sent
    };
    let far = format!("http://localhost:{}/f?far", t.port());
    let dead = format!("http://{}/", port.local_addr().unwrap());
    for (url, end) in [("/f", finished), (far.as_str(), finished), ("/doc302", finished), ("/cached", finished), ("/cached", finished), (dead.as_str(), failed), ("/hang?frame", "")] {
        run(&mut t, &format!("f.src = '{url}'"), url, end);
    }
    run(&mut t, "f.src = '/hang?gone'; document.body.append(f); f.remove(); f.dataset.gone = 1", "/hang?gone", failed);
    for start in ["f.src = 'data:text/html,a'", "f.src = 'about:blank'", "f.srcdoc = 'c'", "f.src = URL.createObjectURL(new Blob(['b'], {type: 'text/html'}))"] {
        run(&mut t, start, "", "");
    }
    let form = "f.name = 'p'; document.body.append(f); const m = document.createElement('form'); [m.method, m.action, m.target] = ['post', '/post', 'p']; \
                m.innerHTML = '<input name=a value=1>'; document.body.append(m); m.submit()";
    let sent = run(&mut t, form, "/post", finished)["request"].clone();
    assert_eq!((&sent["method"], &sent["postData"], &sent["headers"]["Origin"]), (&json!("POST"), &json!("a=1"), &json!(t.base)));
    // Заголовок сессии, с которым сеть Chrome запрос не начинает: отказ до загрузчика.
    t.ok("Network.setExtraHTTPHeaders", json!({"headers": {"Connection": "upgrade"}}));
    run(&mut t, "f.src = '/f?refused'", "/f?refused", failed);
    t.ok("Network.setExtraHTTPHeaders", json!({"headers": {}}));
    if engine == "thread" {
        t.ok("Fetch.enable", json!({"patterns": [{"urlPattern": "*/twin?*"}]}));
        for (command, mut go, end) in [("Fetch.fulfillRequest", json!({"responseCode": 200}), finished), ("Fetch.failRequest", json!({"errorReason": "Failed"}), failed)] {
            let sent = run(&mut t, &format!("f.src = '/twin?{command}'"), &format!("/twin?{command}"), "");
            go["requestId"] = t.wait("Fetch.requestPaused", |p| p["networkId"] == sent["requestId"])["requestId"].clone();
            t.ok(command, go);
            t.wait(end, |p| p["requestId"] == sent["requestId"]);
        }
        t.ok("Fetch.disable", json!({}));
    }
    t.navigate("/no-frames");
    run(&mut t, "f.src = '/f'", "", "");
}

/// Новое соединение и его сессия цели.
fn attach(cdp: &Cdp, target: &Value) -> (TcpStream, String) {
    let mut s = connect(cdp);
    send(&mut s, json!({"id": 1, "method": "Target.attachToTarget", "params": {"targetId": target, "flatten": true}}));
    loop {
        let v = recv(&mut s);
        if v["id"] == 1 {
            return (s, v["result"]["sessionId"].as_str().unwrap_or_else(|| panic!("{v}")).to_string());
        }
    }
}

/// Страница сама ушла на адрес, где никто не слушает; следующая команда — `Network.enable` новой сессии: ни висевшего запроса,
/// ни самого отказа она не знает.
fn enabled_after_a_failed_navigation(engine: &str) {
    let mut t = Tab::new(engine, json!({}));
    t.navigate("/busy");
    let hang = format!("{}/hang", t.base);
    let hang = t.wait("Network.requestWillBeSent", |p| p["request"]["url"] == hang)["requestId"].clone();
    let target = t.ok("Page.getFrameTree", json!({}))["frameTree"]["frame"]["id"].clone();
    let second = attach(&t._cdp, &target);
    // Привязан, но не слушает: в соединении отказано, а порт до конца теста никто не займёт.
    let port = tokio::net::TcpSocket::new_v4().unwrap();
    port.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let dead = format!("http://{}/", port.local_addr().unwrap());
    t.eval(&format!("setTimeout(() => location.href = '{dead}', 0); 1"));
    let failed = t.wait("Network.requestWillBeSent", |p| p["request"]["url"] == dead);
    assert_eq!(failed["request"]["initialPriority"], "VeryHigh");
    let failed = failed["requestId"].clone();
    t.wait("Network.loadingFailed", |p| p["requestId"] == failed);
    let _first = (std::mem::replace(&mut t.s, second.0), std::mem::replace(&mut t.sid, second.1));
    t.events.clear();
    t.ok("Network.enable", json!({}));
    t.eval("1");
    for id in [hang, failed] {
        assert!(!t.events.iter().any(|e| e["params"]["requestId"] == id), "{:?}", t.events);
        let r = t.call("Network.getResponseBody", json!({"requestId": id}));
        assert_eq!(error(&r), (-32000, "No resource with given identifier found"), "{id}");
    }
    drop(port);
}

/// `Network.enable` той же сессии и другой, когда `fetch()` документа уже начат и ответа не имеет: о прежних запросах событий
/// начала нет, а событий следующих они не держат. Посреди навигации включить нельзя: команды цели идут по одной.
fn enabled_after_a_pending_request(engine: &str) {
    for other in [false, true] {
        let mut t = Tab::new(engine, json!({}));
        t.ok("Network.disable", json!({}));
        t.events.clear();
        t.navigate("/busy");
        let target = t.ok("Page.getFrameTree", json!({}))["frameTree"]["frame"]["id"].clone();
        if other {
            (t.s, t.sid) = attach(&t._cdp, &target);
        }
        t.ok("Network.enable", json!({}));
        t.eval("fetch('/json').then(r => r.text())");
        t.request("/json");
        t.eval("1");
        let sent: Vec<_> = t.events.iter().filter(|e| e["method"] == "Network.requestWillBeSent").map(|e| e["params"]["request"]["url"].as_str().unwrap()).collect();
        assert_eq!(sent, [format!("{}/json", t.base)], "{other}");
    }
}

/// Агент `Network` у каждой сессии свой (`inspector_network_agent.cc`): тела отдаются той, что включила его до запроса; уход одной
/// сессии — командой или обрывом — другой не касается.
fn sessions_keep_their_bodies(engine: &str) {
    const NONE: (i64, &str) = (-32000, "No resource with given identifier found");
    let mut t = Tab::new(engine, json!({}));
    let page = format!("{}/page", t.base);
    send(&mut t.s, json!({"id": 3, "method": "Target.getTargets"}));
    let target = loop {
        let v = recv(&mut t.s);
        if v["id"] == 3 {
            break v["result"]["targetInfos"].as_array().unwrap().iter().find(|i| i["url"] == page.as_str()).unwrap_or_else(|| panic!("{v}"))["targetId"].clone();
        }
        t.events.push(v);
    };
    let join = |cdp: &Cdp| {
        let mut s = connect(cdp);
        send(&mut s, json!({"id": 1, "method": "Target.attachToTarget", "params": {"targetId": target, "flatten": true}}));
        let sid = loop {
            let v = recv(&mut s);
            if v["id"] == 1 {
                break v["result"]["sessionId"].as_str().unwrap_or_else(|| panic!("{v}")).to_string();
            }
        };
        (s, sid)
    };
    let body = |s: &mut TcpStream, sid: &str, id: &Value| call(s, 5, sid, "Network.getResponseBody", json!({"requestId": id})).1;
    t.eval("fetch('/json').then(r => r.text())");
    let first = t.request("/json").0[0]["requestId"].clone();
    let (mut s, sid) = join(&t._cdp);
    assert_eq!(error(&body(&mut s, &sid, &first)), NONE);
    assert!(call(&mut s, 6, &sid, "Network.enable", json!({})).1["error"].is_null());
    assert_eq!(error(&body(&mut s, &sid, &first)), NONE);
    assert_eq!(t.ok("Network.getResponseBody", json!({"requestId": first}))["body"], r#"{"a":1}"#);
    t.eval("fetch('/second').then(r => r.text())");
    let second = t.request("/second").0[0]["requestId"].clone();
    assert_eq!(body(&mut s, &sid, &second)["result"]["body"], "GET");
    // Выключение второй сессией и её обрыв первой не касаются.
    assert!(call(&mut s, 7, &sid, "Network.disable", json!({})).1["error"].is_null());
    assert_eq!(error(&body(&mut s, &sid, &second)), NONE);
    assert_eq!(t.ok("Network.getResponseBody", json!({"requestId": second}))["body"], "GET");
    assert!(call(&mut s, 8, &sid, "Network.enable", json!({})).1["error"].is_null());
    drop(s);
    assert_eq!(t.ok("Network.getResponseBody", json!({"requestId": second}))["body"], "GET");
    // Последняя ушла обрывом: новой сессии прежние тела не достаются — ни до `Network.enable`, ни после.
    let Tab { _cdp: cdp, s: old, .. } = t;
    drop(old);
    let (mut s, sid) = join(&cdp);
    assert_eq!(error(&body(&mut s, &sid, &second)), NONE);
    assert!(call(&mut s, 9, &sid, "Network.enable", json!({})).1["error"].is_null());
    assert_eq!(error(&body(&mut s, &sid, &second)), NONE);
}

/// `Network.dataReceived` (съёмка Chrome 157): между ответом и исходом; сумма `dataLength` — распакованное тело, сумма
/// `encodedDataLength` — тело на проводе, у документа и ответа из кэша — 0; у пустого тела и задержанного ORB событий нет.
fn data_received(engine: &str) {
    let mut t = Tab::new(engine, json!({}));
    let other = format!("http://127.0.0.1:{}", server());
    let page = t.events.iter().find(|e| e["method"] == "Network.requestWillBeSent").unwrap()["params"]["request"]["url"].clone();
    let own = |p: &str| format!("{}{p}", page.as_str().unwrap().trim_end_matches("/page"));
    let size = |p: &str| answer("GET", p).unwrap().split_once("\r\n\r\n").unwrap().1.len() as u64;
    let steps = [
        (own("/page"), None, size("/page"), 0),
        (own("/json"), Some("cors"), size("/json"), size("/json")),
        (own("/gzip"), Some("cors"), 300, GZIP.len() as u64),
        (own("/empty-body"), Some("cors"), 0, 0),
        (own("/cached"), Some("cors"), 6, 6),
        (own("/cached"), Some("cors"), 6, 0),
        (format!("{other}/json"), Some("no-cors"), 0, 0),
        (format!("{other}/a.js"), Some("no-cors"), 8, 8),
    ];
    for (url, mode, decoded, encoded) in steps {
        if let Some(mode) = mode {
            t.events.clear();
            t.eval(&format!("fetch('{url}', {{mode: '{mode}'}}).then(r => r.text()).then(t => t.length)"));
        }
        let id = t.wait("Network.requestWillBeSent", |p| p["request"]["url"] == url.as_str())["requestId"].clone();
        t.wait("Network.loadingFinished", |p| p["requestId"] == id);
        let mine: Vec<&Value> = t.events.iter().filter(|e| e["params"]["requestId"] == id).collect();
        let at = |m: &str| mine.iter().position(|e| e["method"] == m).unwrap();
        let data: Vec<usize> = (0..mine.len()).filter(|&i| mine[i]["method"] == "Network.dataReceived").collect();
        let sum = |k: &str| data.iter().map(|&i| mine[i]["params"][k].as_u64().unwrap()).sum::<u64>();
        assert_eq!((sum("dataLength"), sum("encodedDataLength")), (decoded, encoded), "{url}: {mine:?}");
        assert_eq!(data.is_empty(), decoded == 0, "{url}: {mine:?}");
        assert!(data.iter().all(|&i| i > at("Network.responseReceived") && i < at("Network.loadingFinished")), "{url}: {mine:?}");
        let times: Vec<f64> = mine.iter().filter_map(|e| e["params"]["timestamp"].as_f64()).collect();
        assert!(times.is_sorted(), "{url}: {mine:?}");
    }

    // Тело не кончилось: у страницы потока о пришедшей части известно сразу, у процесса движка — не позже исхода.
    t.events.clear();
    t.eval("globalThis.c = new AbortController(); fetch('/part', {signal: c.signal}).then(r => (globalThis.r = r.body.getReader()).read()).then(v => v.value.length)");
    let id = t.wait("Network.requestWillBeSent", |p| p["type"] == "Fetch")["requestId"].clone();
    if engine == "thread" {
        t.wait("Network.dataReceived", |p| p["requestId"] == id);
    }
    t.eval("r.closed.catch(() => {}); c.abort(); 1");
    t.wait("Network.loadingFailed", |p| p["requestId"] == id);
    let data: Vec<_> = t.events.iter().filter(|e| e["method"] == "Network.dataReceived" && e["params"]["requestId"] == id).map(|e| (&e["params"]["dataLength"], &e["params"]["encodedDataLength"])).collect();
    assert_eq!(data, [(&json!(4), &json!(4))]);

    if engine == "thread" {
        t.events.clear();
        t.eval("fetch('/late').then(r => (globalThis.l = r.body.getReader()).read()).then(v => (l.read(), v.value.length))");
        t.events.clear();
        t.wait("Network.dataReceived", |p| p["dataLength"] == 4);
    }
}

/// Тело ответа `no-cors` (съёмка Chrome 157): задержанное ORB — пустое и без байтов сети, пропущенное — как есть.
fn opaque_bodies(engine: &str) {
    let mut t = Tab::new(engine, json!({}));
    let other = format!("http://127.0.0.1:{}", server());
    for (path, body) in [("/page", None), ("/json", None), ("/a.js", Some("var a=1;"))] {
        assert_eq!(t.eval(&format!("fetch('{other}{path}', {{mode: 'no-cors'}}).then(r => r.type)")), "opaque");
        let id = t.wait("Network.requestWillBeSent", |p| p["request"]["url"] == format!("{other}{path}"))["requestId"].clone();
        let end = t.wait("Network.loadingFinished", |p| p["requestId"] == id);
        assert_eq!(end["encodedDataLength"] == 0, body.is_none(), "{path}: {end}");
        let r = t.call("Network.getResponseBody", json!({"requestId": id}));
        assert_eq!(r["result"], json!({"body": body.unwrap_or_default(), "base64Encoded": false}), "{path}: {r}");
    }
}

/// Одинаковые запросы на паузе `Fetch`: ответ достаётся тому, который отпущен, и при подменённом адресе. Только поток: у
/// процесса движка перехвата нет (SPEC.md).
#[test]
fn paused_twins_thread() {
    let mut t = Tab::new("thread", json!({}));
    t.ok("Fetch.enable", json!({"patterns": [{"urlPattern": "*/twin"}]}));
    t.eval("globalThis.p = ['1', '2'].map(body => fetch('/twin', {method: 'POST', body}).then(r => r.text())); 0");
    let url = format!("{}/307", t.base);
    for (body, change, steps) in [("1", json!({}), 1), ("2", json!({"url": url}), 2)] {
        let id = t.wait("Network.requestWillBeSent", |p| p["request"]["postData"] == body)["requestId"].clone();
        let mut go = change;
        go["requestId"] = t.wait("Fetch.requestPaused", |p| p["networkId"] == id)["requestId"].clone();
        t.ok("Fetch.continueRequest", go);
        t.wait("Network.loadingFinished", |p| p["requestId"] == id);
        let of = |m: &str| t.events.iter().filter(|e| e["method"] == m && e["params"]["requestId"] == id).collect::<Vec<_>>();
        assert_eq!(of("Network.requestWillBeSent").len(), steps, "{body}");
        assert_eq!(of("Network.responseReceived")[0]["params"]["response"]["remotePort"], t.port(), "{body}");
    }
}

macro_rules! both {
    ($($name:ident: $thread:ident, $process:ident;)*) => {$(
        #[test]
        fn $thread() {
            $name("thread");
        }

        #[test]
        fn $process() {
            $name("process");
        }
    )*};
}

both! {
    read_fetch_body: read_fetch_body_thread, read_fetch_body_process;
    unread_fetch_body: unread_fetch_body_thread, unread_fetch_body_process;
    unread_no_store_body: unread_no_store_body_thread, unread_no_store_body_process;
    post_data: post_data_thread, post_data_process;
    redirects: redirects_thread, redirects_process;
    transfer: transfer_thread, transfer_process;
    aborted: aborted_thread, aborted_process;
    early_ends: early_ends_thread, early_ends_process;
    frame_documents: frame_documents_thread, frame_documents_process;
    enabled_after_a_pending_request: enabled_after_a_pending_request_thread, enabled_after_a_pending_request_process;
    enabled_after_a_failed_navigation: enabled_after_a_failed_navigation_thread, enabled_after_a_failed_navigation_process;
    sessions_keep_their_bodies: sessions_keep_their_bodies_thread, sessions_keep_their_bodies_process;
    data_received: data_received_thread, data_received_process;
    opaque_bodies: opaque_bodies_thread, opaque_bodies_process;
    post_fetch_bodies: post_fetch_bodies_thread, post_fetch_bodies_process;
    page_resources: page_resources_thread, page_resources_process;
}
