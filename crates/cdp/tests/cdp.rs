use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use untra_cdp::{Backend, CdpError, Config, Connection, Hub, Server, TargetEvent, TargetInfo};

/// Предел времени на тест: зависание превращается в падение.
async fn within<F: std::future::Future>(f: F) -> F::Output {
    tokio::time::timeout(std::time::Duration::from_secs(60), f).await.expect("тест завис: предел 60 с")
}

#[derive(Default)]
struct Fake(Mutex<Vec<TargetInfo>>, Mutex<Vec<String>>);

impl Backend for Fake {
    fn targets(&self) -> Vec<TargetInfo> {
        self.0.lock().unwrap().clone()
    }
    fn create_page(&self, url: &str, ctx: Option<&str>) -> Result<TargetInfo, String> {
        let mut g = self.0.lock().unwrap();
        let opener_id = g.first().map(|t| t.id.clone()).filter(|_| url.starts_with("about:opened"));
        let t = TargetInfo { id: format!("T{}", g.len() + 1), kind: "page".into(), title: String::new(), url: url.into(), can_access_opener: opener_id.is_some() && url != "about:opened-noopener", opener_id, browser_context_id: ctx.map(String::from) };
        g.push(t.clone());
        Ok(t)
    }
    fn page_command(&self, target: &str, method: &str, _p: &Value) -> Result<Value, CdpError> {
        Ok(json!({"target": target, "method": method}))
    }
    fn browser_command_in(&self, connection: u64, method: &str, _: &Value) -> Result<Value, CdpError> {
        if method != "Target.createBrowserContext" {
            return self.browser_command(method, &Value::Null);
        }
        self.1.lock().unwrap().push(format!("{method}@{connection}"));
        Ok(json!({"browserContextId": "CTX2"}))
    }
    fn browser_contexts(&self) -> Vec<String> {
        // созданные `Target.createBrowserContext` этого бэкенда: каждый вызов даёт `CTX2`
        self.1.lock().unwrap().iter().filter(|l| l.starts_with("Target.createBrowserContext@")).take(1).map(|_| "CTX2".to_string()).collect()
    }
    fn connection_closed(&self, connection: u64) {
        self.1.lock().unwrap().push(format!("closed@{connection}"));
    }
    fn session_paused(&self, session: &str, _: &str) {
        self.1.lock().unwrap().push(format!("paused:{session}"));
    }
    fn session_resumed(&self, session: &str, _: &str) {
        self.1.lock().unwrap().push(format!("resumed:{session}"));
    }
    fn close_page(&self, id: &str) -> bool {
        let mut g = self.0.lock().unwrap();
        let n = g.len();
        g.retain(|t| t.id != id);
        g.len() != n
    }
}

fn cfg() -> Config {
    Config {
        product: "Chrome/157.0.8103.78".into(),
        user_agent: "UA".into(),
        file_path_style: "posix".into(),
        v8_version: "15.7.1".into(),
        webkit_version: "537.36 (@abc)".into(),
        revision: "@abc".into(),
        browser_id: "bid".into(),
        browser_context_id: "CTX".into(),
    }
}

fn conn() -> (Connection, Arc<Fake>) {
    let b = Arc::new(Fake::default());
    (Connection::new(Arc::new(cfg()), b.clone()), b)
}

fn call(c: &mut Connection, v: Value) -> Vec<Value> {
    c.handle(&v.to_string()).iter().map(|s| serde_json::from_str(s).unwrap()).collect()
}

#[test]
fn version_and_errors() {
    let (mut c, _) = conn();
    let r = call(&mut c, json!({"id": 1, "method": "Browser.getVersion"}));
    assert_eq!(r[0]["result"]["product"], "Chrome/157.0.8103.78");
    assert_eq!(r[0]["result"]["protocolVersion"], "1.3");
    let r = call(&mut c, json!({"id": 2, "method": "Foo.bar"}));
    assert_eq!(r[0]["error"], json!({"code": -32601, "message": "'Foo.bar' wasn't found"}));
    let r = call(&mut c, json!({"id": 3, "method": "Target.closeTarget", "params": {}}));
    assert_eq!(r[0]["error"]["code"], -32602);
    assert_eq!(c.handle("nope").len(), 1);
}

#[test]
fn target_flow_flatten() {
    let (mut c, _) = conn();
    call(&mut c, json!({"id": 1, "method": "Target.setDiscoverTargets", "params": {"discover": true}}));
    call(&mut c, json!({"id": 2, "method": "Target.setAutoAttach", "params": {"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}}));
    let r = call(&mut c, json!({"id": 3, "method": "Target.createTarget", "params": {"url": "about:blank"}}));
    // О первой сессии цели — раньше `attachedToTarget` (съёмка 157).
    assert_eq!(methods(&r), ["Target.targetCreated", "Target.targetInfoChanged", "Target.attachedToTarget", "ответ"]);
    assert_eq!(r[1]["params"]["targetInfo"]["attached"], true);
    let sid = r[2]["params"]["sessionId"].as_str().unwrap().to_string();
    assert_eq!(sid.len(), 32);
    assert_eq!(r[2]["params"]["targetInfo"]["attached"], true);
    assert_eq!(r[3]["result"]["targetId"], "T1");

    let r = call(&mut c, json!({"id": 4, "method": "Target.getTargets"}));
    let ti = &r[0]["result"]["targetInfos"][0];
    assert_eq!((ti["type"].as_str(), ti["browserContextId"].as_str(), ti["attached"].as_bool()), (Some("page"), Some("CTX"), Some(true)));

    // команда в сессии идёт цели
    let r = call(&mut c, json!({"id": 5, "sessionId": sid, "method": "Page.enable"}));
    assert_eq!((r[0]["sessionId"].as_str(), r[0]["result"]["target"].as_str()), (Some(sid.as_str()), Some("T1")));
    let r = call(&mut c, json!({"id": 6, "sessionId": "nope", "method": "Page.enable"}));
    assert_eq!(r[0]["error"]["code"], -32001);

    let r = call(&mut c, json!({"id": 7, "method": "Target.closeTarget", "params": {"targetId": "T1"}}));
    assert_eq!(methods(&r), ["ответ", "Target.targetInfoChanged", "Target.detachedFromTarget", "Target.targetDestroyed"]);
    assert_eq!((&r[0]["result"]["success"], &r[1]["params"]["targetInfo"]["attached"]), (&json!(true), &json!(false)));
}

#[test]
fn attach_requires_flatten_and_browser_close() {
    let (mut c, b) = conn();
    b.create_page("about:blank", None).unwrap();
    let r = call(&mut c, json!({"id": 1, "method": "Target.attachToTarget", "params": {"targetId": "T1"}}));
    assert!(r[0]["error"].is_object());
    let r = call(&mut c, json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": "T1", "flatten": true}}));
    assert!(r[1]["result"]["sessionId"].is_string());
    let session = r[1]["result"]["sessionId"].clone();
    let r = call(&mut c, json!({"id": 3, "method": "Browser.close", "sessionId": session}));
    assert_eq!(r, [json!({"id": 3, "result": {}, "sessionId": session})]);
    assert!(c.closing());
    let (mut c, _) = conn();
    call(&mut c, json!({"id": 1, "method": "Browser.close"}));
    assert!(c.closing());
}

async fn start() -> (SocketAddr, Arc<Fake>) {
    let b = Arc::new(Fake::default());
    b.create_page("about:blank", None).unwrap();
    let s = Server::bind("127.0.0.1:0".parse().unwrap(), cfg(), b.clone()).await.unwrap();
    let addr = s.local_addr().unwrap();
    tokio::spawn(s.serve());
    (addr, b)
}

async fn http(addr: SocketAddr, req: &str) -> String {
    // соединения постоянные: без `Connection: close` сервер не закроет сокет до конца простоя
    let req = match req.split_once("\r\n") {
        Some((first, rest)) if !rest.to_ascii_lowercase().contains("connection: close") && !rest.to_ascii_lowercase().contains("upgrade") => {
            format!("{first}\r\nConnection: close\r\n{rest}")
        }
        _ => req.to_string(),
    };
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    String::from_utf8(out).unwrap()
}

#[tokio::test]
async fn http_json_shapes() {
    within(async {
    let (addr, _) = start().await;
    let host = addr.to_string();
    let r = http(addr, &format!("GET /json/version HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")).await;
    let (head, body) = r.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK\r\nContent-Security-Policy:frame-ancestors 'none'\r\nContent-Length:"), "{head}");
    assert!(head.ends_with("Content-Type:application/json; charset=UTF-8"));
    let v: Value = serde_json::from_str(body).unwrap();
    assert_eq!(v["Browser"], "Chrome/157.0.8103.78");
    assert_eq!(v["webSocketDebuggerUrl"], format!("ws://{host}/devtools/browser/bid"));
    let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["Browser", "File-Path-Style", "Protocol-Version", "User-Agent", "V8-Version", "WebKit-Version", "webSocketDebuggerUrl"]);
    assert!(body.ends_with("}\n"));
    assert!(body.starts_with("{\n   \"Browser\""), "{body}");

    let r = http(addr, &format!("GET /json/list HTTP/1.1\r\nHost: {host}\r\n\r\n")).await;
    let v: Value = serde_json::from_str(r.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(v[0]["type"], "page");
    assert_eq!(v[0]["webSocketDebuggerUrl"], format!("ws://{host}/devtools/page/T1"));

    let r = http(addr, "GET /json/version HTTP/1.1\r\nHost: example.com\r\n\r\n").await;
    assert!(r.starts_with("HTTP/1.1 500"), "{r}");
    let r = http(addr, &format!("GET /json/zz HTTP/1.1\r\nHost: {host}\r\n\r\n")).await;
    assert!(r.starts_with("HTTP/1.1 404") && r.ends_with("Unknown command: zz"), "{r}");
    let r = http(addr, &format!("GET /jsonx HTTP/1.1\r\nHost: {host}\r\n\r\n")).await;
    assert!(r.ends_with("Malformed query: /jsonx"), "{r}");
    let r = http(addr, &format!("GET /json/new HTTP/1.1\r\nHost: {host}\r\n\r\n")).await;
    assert!(r.starts_with("HTTP/1.1 405") && r.ends_with("This action supports only PUT verb."));
    })
    .await
}

fn client_frame(payload: &[u8]) -> Vec<u8> {
    let mask = [9u8, 8, 7, 6];
    let mut f = vec![0x81];
    assert!(payload.len() < 126);
    f.push(0x80 | payload.len() as u8);
    f.extend_from_slice(&mask);
    f.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    f
}

async fn read_text(s: &mut TcpStream) -> String {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).await.unwrap();
    assert_eq!(h[0], 0x81);
    let len = match h[1] {
        126 => {
            let mut l = [0u8; 2];
            s.read_exact(&mut l).await.unwrap();
            u16::from_be_bytes(l) as usize
        }
        n => n as usize,
    };
    let mut p = vec![0u8; len];
    s.read_exact(&mut p).await.unwrap();
    String::from_utf8(p).unwrap()
}

#[tokio::test]
async fn websocket_session() {
    within(async {
    let (addr, _) = start().await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET /devtools/browser/bid HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.unwrap());
    }
    let head = String::from_utf8(head).unwrap();
    assert!(head.starts_with("HTTP/1.1 101 WebSocket Protocol Handshake\r\nUpgrade: WebSocket\r\nConnection: Upgrade\r\n"));
    assert!(head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"));

    s.write_all(&client_frame(br#"{"id":1,"method":"Browser.getVersion"}"#)).await.unwrap();
    let v: Value = serde_json::from_str(&read_text(&mut s).await).unwrap();
    assert_eq!((v["id"].as_i64(), v["result"]["userAgent"].as_str()), (Some(1), Some("UA")));

    s.write_all(&client_frame(br#"{"id":2,"method":"Target.getTargets"}"#)).await.unwrap();
    let v: Value = serde_json::from_str(&read_text(&mut s).await).unwrap();
    assert_eq!(v["result"]["targetInfos"][0]["targetId"], "T1");

    // неверный путь и Origin отклоняются
    let r = http(addr, &format!("GET /devtools/browser/zzz HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: k\r\n\r\n")).await;
    assert!(r.starts_with("HTTP/1.1 404"));
    let r = http(addr, &format!("GET /devtools/browser/bid HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://x.test\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: k\r\n\r\n")).await;
    assert!(r.starts_with("HTTP/1.1 403"));
    })
    .await
}

#[test]
fn hub_events_reach_other_connection() {
    let b = Arc::new(Fake::default());
    let mut a = Connection::new(Arc::new(cfg()), b.clone());
    let mut o = Connection::new(Arc::new(cfg()), b.clone());
    call(&mut o, json!({"id": 1, "method": "Target.setDiscoverTargets", "params": {"discover": true}}));
    call(&mut o, json!({"id": 2, "method": "Target.setAutoAttach", "params": {"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}}));
    let t = b.create_page("about:blank", None).unwrap();
    let ev: Vec<Value> = o.on_event(&TargetEvent::Created(t)).iter().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(methods(&ev), ["Target.targetCreated", "Target.targetInfoChanged", "Target.attachedToTarget"]);
    assert_eq!(ev[1]["params"]["targetInfo"]["attached"], true);
    let sid = ev[2]["params"]["sessionId"].as_str().unwrap().to_string();
    let lc = || TargetEvent::Page { target: "T1".into(), method: "Page.lifecycleEvent".into(), params: json!({"name": "load"}) };
    // без Page.enable и setLifecycleEventsEnabled события сессии не идут
    assert!(o.on_event(&lc()).is_empty());
    call(&mut o, json!({"id": 3, "sessionId": sid, "method": "Page.enable"}));
    assert!(o.on_event(&lc()).is_empty());
    call(&mut o, json!({"id": 4, "sessionId": sid, "method": "Page.setLifecycleEventsEnabled", "params": {"enabled": true}}));
    let ev = o.on_event(&lc());
    let v: Value = serde_json::from_str(&ev[0]).unwrap();
    assert_eq!((v["sessionId"].as_str(), v["params"]["name"].as_str()), (Some(sid.as_str()), Some("load")));
    let ev: Vec<Value> = o.on_event(&TargetEvent::Destroyed("T1".into())).iter().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(methods(&ev), ["Target.detachedFromTarget", "Target.targetDestroyed"]);
    assert!(a.on_event(&TargetEvent::Destroyed("T1".into())).is_empty());
}

#[tokio::test]
async fn page_endpoint_and_broadcast() {
    within(async {
    let (addr, _) = start().await;
    let handshake = format!(
        "GET {{}} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    async fn open(addr: SocketAddr, req: String) -> TcpStream {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(req.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(s.read_u8().await.unwrap());
        }
        assert!(head.starts_with(b"HTTP/1.1 101"), "{}", String::from_utf8_lossy(&head));
        s
    }
    let mut page = open(addr, handshake.replace("{}", "/devtools/page/T1")).await;
    page.write_all(&client_frame(br#"{"id":1,"method":"Runtime.evaluate"}"#)).await.unwrap();
    let v: Value = serde_json::from_str(&read_text(&mut page).await).unwrap();
    assert_eq!((v["result"]["target"].as_str(), v.get("sessionId")), (Some("T1"), None));
    let r = http(addr, &format!("GET /devtools/page/nope HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: k\r\n\r\n")).await;
    assert!(r.starts_with("HTTP/1.1 500") && r.ends_with("No such target id: nope"), "{r}");

    // соединение A видит цель, созданную соединением B
    let mut a = open(addr, handshake.replace("{}", "/devtools/browser/bid")).await;
    a.write_all(&client_frame(br#"{"id":1,"method":"Target.setDiscoverTargets","params":{"discover":true}}"#)).await.unwrap();
    for _ in 0..2 {
        read_text(&mut a).await; // targetCreated(T1), ответ
    }
    let mut b = open(addr, handshake.replace("{}", "/devtools/browser/bid")).await;
    b.write_all(&client_frame(br#"{"id":1,"method":"Target.createTarget","params":{"url":"about:blank"}}"#)).await.unwrap();
    let v: Value = serde_json::from_str(&read_text(&mut b).await).unwrap();
    assert_eq!(v["result"]["targetId"], "T2");
    let v: Value = serde_json::from_str(&read_text(&mut a).await).unwrap();
    assert_eq!((v["method"].as_str(), v["params"]["targetInfo"]["targetId"].as_str()), (Some("Target.targetCreated"), Some("T2")));
    })
    .await
}

#[tokio::test]
async fn chrome_texts_and_checks() {
    within(async {
    let (addr, b) = start().await;
    let r = http(addr, &format!("GET /nope HTTP/1.1\r\nHost: {addr}\r\n\r\n")).await;
    assert!(r.starts_with("HTTP/1.1 404 Not Found\r\nContent-Length:0\r\n"), "{r}");
    let r = http(addr, &format!("GET /json/close/zz HTTP/1.1\r\nHost: {addr}\r\n\r\n")).await;
    assert!(r.starts_with("HTTP/1.1 404") && r.ends_with("No such target id: zz"), "{r}");
    let r = http(addr, &format!("PUT /json/new?http%3A%2F%2Fa.test%2Fx%3Fq%3D1 HTTP/1.1\r\nHost: a.localhost:{}\r\n\r\n", addr.port())).await;
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    assert_eq!(b.targets()[1].url, "http://a.test/x?q=1");
    http(addr, &format!("PUT /json/new?not%20a%20url HTTP/1.1\r\nHost: {addr}\r\n\r\n")).await;
    assert_eq!(b.targets()[2].url, "about:blank");
    // Host проверяется раньше Origin; неверная версия — 500
    let base = |extra: &str, host: &str| format!("GET /devtools/browser/bid HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n{extra}Sec-WebSocket-Key: k\r\n\r\n");
    let r = http(addr, &base("Origin: http://x.test\r\nSec-WebSocket-Version: 13\r\n", "example.com")).await;
    assert!(r.starts_with("HTTP/1.1 500") && r.contains("Host header is specified"), "{r}");
    let r = http(addr, &base("Sec-WebSocket-Version: 12\r\n", &addr.to_string())).await;
    assert!(r.starts_with("HTTP/1.1 500") && r.ends_with("The version is not valid."), "{r}");
    })
    .await
}

#[test]
fn slow_subscriber_keeps_subscription_and_loses_overflow() {
    let hub = Hub::new();
    // приёмник не читает: сверх QUEUE события отбрасываются, но подписка жива
    let (_id, mut rx) = hub.subscribe();
    for i in 0..(untra_cdp::QUEUE + 1000) {
        hub.publish(None, TargetEvent::Destroyed(i.to_string()));
    }
    let mut n = 0;
    while rx.try_recv().is_ok() {
        n += 1;
    }
    assert_eq!(n, untra_cdp::QUEUE);
    assert!(matches!(rx.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Empty)));
    hub.publish(None, TargetEvent::Destroyed("after".into()));
    assert_eq!(*rx.try_recv().unwrap(), TargetEvent::Destroyed("after".into()));
}

/// Прямое соединение цели `T1`.
async fn page_socket(addr: SocketAddr) -> TcpStream {
    let req = format!("GET /devtools/page/T1 HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n");
    let mut p = TcpStream::connect(addr).await.unwrap();
    p.write_all(req.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(p.read_u8().await.unwrap());
    }
    p
}

/// `Inspector.detached`, затем конец TCP без кадра закрытия.
async fn ends_detached(p: &mut TcpStream) {
    let v: Value = serde_json::from_str(&read_text(p).await).unwrap();
    assert_eq!(v, json!({"method": "Inspector.detached", "params": {"reason": "target_closed"}}));
    let mut rest = Vec::new();
    p.read_to_end(&mut rest).await.unwrap();
    assert!(rest.is_empty(), "{rest:?}");
}

/// После `Inspector.detached` событий закрытой цели прямое соединение не получает: её сессии больше нет.
#[test]
fn page_endpoint_is_silent_after_detach() {
    let b = Arc::new(Fake::default());
    b.create_page("about:blank", None).unwrap();
    let mut c = Connection::for_page(Arc::new(cfg()), b, "T1".into());
    call(&mut c, json!({"id": 1, "method": "Page.enable"}));
    let load = TargetEvent::Page { target: "T1".into(), method: "Page.loadEventFired".into(), params: json!({"timestamp": 1.0}) };
    let mut methods = |ev: &TargetEvent| c.on_event(ev).iter().map(|m| serde_json::from_str::<Value>(m).unwrap()["method"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(methods(&load), ["Page.loadEventFired"]);
    assert_eq!(methods(&TargetEvent::Destroyed("T1".into())), ["Inspector.detached"]);
    assert!(methods(&load).is_empty());
}

/// Вкладку закрыли: прямые соединения с ней кончаются одинаково, кто бы её ни закрыл; закрывшему — сначала ответ
/// (съёмка 157).
#[tokio::test]
async fn page_endpoint_closes_when_target_destroyed() {
    within(async {
    let (addr, _) = start().await;
    let mut p = page_socket(addr).await;
    let r = http(addr, &format!("GET /json/close/T1 HTTP/1.1\r\nHost: {addr}\r\n\r\n")).await;
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    ends_detached(&mut p).await;

    let (addr, _) = start().await;
    let (mut own, mut other) = (page_socket(addr).await, page_socket(addr).await);
    own.write_all(&client_frame(br#"{"id":1,"method":"Page.close"}"#)).await.unwrap();
    let v: Value = serde_json::from_str(&read_text(&mut own).await).unwrap();
    assert_eq!(v, json!({"id": 1, "result": {}}));
    ends_detached(&mut own).await;
    ends_detached(&mut other).await;
    })
    .await
}

#[tokio::test]
async fn http_keep_alive_then_upgrade_on_same_socket() {
    within(async {
    let (addr, _) = start().await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    let get = format!("GET /json/version HTTP/1.1\r\nHost: {addr}\r\n\r\n");
    for _ in 0..2 {
        s.write_all(get.as_bytes()).await.unwrap();
        let mut got = Vec::new();
        let mut b = [0u8; 1];
        while !got.ends_with(b"}\n") {
            s.read_exact(&mut b).await.unwrap();
            got.push(b[0]);
        }
        assert!(got.starts_with(b"HTTP/1.1 200 OK"));
    }
    let up = format!("GET /devtools/browser/bid HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n");
    s.write_all(up.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.unwrap());
    }
    assert!(head.starts_with(b"HTTP/1.1 101"));
    })
    .await
}

#[tokio::test]
async fn request_body_is_consumed_by_content_length() {
    within(async {
    let (addr, _) = start().await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    // тело PUT выглядит как начало второго запроса; оно не должно исполниться
    let body = format!("GET /json/close/T1 HTTP/1.1\r\nHost: {addr}\r\n\r\n");
    let req = format!("PUT /json/new HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\n\r\n{body}GET /json/version HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n", body.len());
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(out.matches("HTTP/1.1 200 OK").count(), 2, "{out}");
    assert!(!out.contains("Target is closing"), "{out}");
    })
    .await
}

#[tokio::test]
async fn origin_matches_chrome_ip_endpoint() {
    within(async {
    let (addr, _) = start().await;
    let req = |origin: &str| {
        format!("GET /devtools/browser/bid HTTP/1.1\r\nHost: {addr}\r\nOrigin: {origin}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n")
    };
    // свой http://<ip>:<порт> допускается, того же IP без порта — нет (Chrome: IPEndPoint::ToString с портом)
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(req(&format!("http://{addr}")).as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.unwrap());
    }
    assert!(head.starts_with(b"HTTP/1.1 101"), "{}", String::from_utf8_lossy(&head));
    let r = http(addr, &req("http://127.0.0.1")).await;
    assert!(r.starts_with("HTTP/1.1 403") && r.contains("Rejected an incoming WebSocket connection from the http://127.0.0.1 origin"), "{r}");
    })
    .await
}

#[tokio::test]
async fn page_endpoint_gets_destroy_right_after_handshake() {
    within(async {
    for _ in 0..200 {
        let (addr, _) = start().await;
        let mut p = page_socket(addr).await;
        http(addr, &format!("GET /json/close/T1 HTTP/1.1\r\nHost: {addr}\r\n\r\n")).await;
        ends_detached(&mut p).await;
    }
    })
    .await
}

/// Цель закрывают сразу после первой её проверки.
struct Closing(std::sync::OnceLock<Arc<Hub>>, Mutex<bool>);

impl Backend for Closing {
    fn targets(&self) -> Vec<TargetInfo> {
        if std::mem::replace(&mut *self.1.lock().unwrap(), true) {
            return Vec::new();
        }
        self.0.get().unwrap().publish(None, TargetEvent::Destroyed("T1".into()));
        vec![Fake::default().create_page("about:blank", None).unwrap()]
    }
    fn create_page(&self, _: &str, _: Option<&str>) -> Result<TargetInfo, String> {
        Err("нет".into())
    }
    fn page_command(&self, _: &str, _: &str, _: &Value) -> Result<Value, CdpError> {
        Ok(json!({}))
    }
    fn close_page(&self, _: &str) -> bool {
        false
    }
}

/// Закрытие между проверкой цели и ответом 101 соединение не пропускает.
#[tokio::test]
async fn page_endpoint_gets_destroy_during_handshake() {
    within(async {
        let b = Arc::new(Closing(Default::default(), Mutex::new(false)));
        let s = Server::bind("127.0.0.1:0".parse().unwrap(), cfg(), b.clone()).await.unwrap();
        b.0.set(s.hub()).ok();
        let addr = s.local_addr().unwrap();
        tokio::spawn(s.serve());
        ends_detached(&mut page_socket(addr).await).await;
    })
    .await
}

/// `targetDestroyed` — только о цели, о которой сессии ушло `targetCreated`, и один раз; повторное включение известных
/// целей не повторяет (`target_handler.cc:1101-1112`, `:1489-1509`).
#[test]
fn destroyed_is_sent_for_reported_targets_only() {
    let (mut c, b) = conn();
    b.create_page("about:blank", None).unwrap();
    let discover = |c: &mut Connection, on: bool| call(c, json!({"id": 1, "method": "Target.setDiscoverTargets", "params": {"discover": on}})).len();
    assert_eq!((discover(&mut c, true), discover(&mut c, true)), (2, 1));
    let gone = |c: &mut Connection, id: &str| c.on_event(&TargetEvent::Destroyed(id.into())).len();
    assert_eq!((gone(&mut c, "T2"), gone(&mut c, "T1"), gone(&mut c, "T1")), (0, 1, 0));
    assert_eq!((discover(&mut c, false), discover(&mut c, true)), (1, 2));
}

/// Цель закрыли между её созданием и `Created` (`/json/new`, popup): объявлять и присоединять уже нечего.
#[test]
fn created_after_destroyed_attaches_nobody() {
    let (mut c, b) = conn();
    call(&mut c, json!({"id": 1, "method": "Target.setDiscoverTargets", "params": {"discover": true}}));
    call(&mut c, json!({"id": 2, "method": "Target.setAutoAttach", "params": {"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}}));
    let t = b.create_page("about:blank", None).unwrap();
    assert!(b.close_page(&t.id));
    assert!(c.on_event(&TargetEvent::Destroyed(t.id.clone())).is_empty());
    assert!(c.on_event(&TargetEvent::Created(t)).is_empty());
    // живая цель объявлена и присоединена
    let t = b.create_page("about:blank", None).unwrap();
    let ev: Vec<Value> = c.on_event(&TargetEvent::Created(t)).iter().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(methods(&ev), ["Target.targetCreated", "Target.targetInfoChanged", "Target.attachedToTarget"]);
    assert_eq!(ev[1]["params"]["targetInfo"]["attached"], true);
}

#[test]
fn download_behavior_allow_is_accepted() {
    let (mut c, _) = conn();
    for (i, b) in ["deny", "default", "allow", "allowAndName"].iter().enumerate() {
        let r = call(&mut c, json!({"id": i + 1, "method": "Browser.setDownloadBehavior", "params": {"behavior": b, "downloadPath": "/tmp"}}));
        assert_eq!(r.last().unwrap()["result"], json!({}), "{b}: {r:?}");
    }
}

#[test]
fn domains_without_enable_deliver_events() {
    let (mut c, b) = conn();
    b.create_page("about:blank", None).unwrap();
    let r = call(&mut c, json!({"id": 1, "method": "Target.attachToTarget", "params": {"targetId": "T1", "flatten": true}}));
    let sid = r.last().unwrap()["result"]["sessionId"].as_str().unwrap().to_string();
    let ev = |m: &str| TargetEvent::Page { target: "T1".into(), method: m.into(), params: json!({}) };
    // `Page.*` без Page.enable не идёт, `Input.*` — идёт
    assert!(c.on_event(&ev("Page.frameNavigated")).is_empty());
    let out = c.on_event(&ev("Input.dragIntercepted"));
    let v: Value = serde_json::from_str(&out[0]).unwrap();
    assert_eq!((v["method"].as_str(), v["sessionId"].as_str()), (Some("Input.dragIntercepted"), Some(sid.as_str())));
}

#[test]
fn browser_session_flags_are_isolated() {
    let (mut c, b) = conn();
    let r = call(&mut c, json!({"id": 1, "method": "Target.attachToBrowserTarget"}));
    let bs = r.last().unwrap()["result"]["sessionId"].as_str().unwrap().to_string();
    let r = call(&mut c, json!({"id": 2, "sessionId": bs, "method": "Target.setDiscoverTargets", "params": {"discover": true}}));
    assert_eq!(r.last().unwrap()["sessionId"], json!(bs));
    let t = b.create_page("about:blank", None).unwrap();
    let ev: Vec<Value> = c.on_event(&TargetEvent::Created(t)).iter().map(|s| serde_json::from_str(s).unwrap()).collect();
    // только браузерная сессия включила discover: событие несёт её sessionId, корневой потока нет
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!((ev[0]["method"].as_str(), ev[0]["sessionId"].as_str()), (Some("Target.targetCreated"), Some(bs.as_str())));
    // корневая сессия включает своё: теперь событие и ей, без sessionId
    call(&mut c, json!({"id": 3, "method": "Target.setDiscoverTargets", "params": {"discover": true}}));
    let t = b.create_page("about:blank", None).unwrap();
    let ev: Vec<Value> = c.on_event(&TargetEvent::Created(t)).iter().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(ev.len(), 2, "{ev:?}");
    assert_eq!(ev.iter().filter(|e| e.get("sessionId").is_none()).count(), 1);
}

#[test]
fn download_behavior_errors_like_chrome() {
    let (mut c, _) = conn();
    let r = call(&mut c, json!({"id": 1, "method": "Browser.setDownloadBehavior", "params": {"behavior": "allowAndName"}}));
    // `Response::InvalidParams` (`browser_handler.cc:585`): текст в `message`
    assert_eq!(r.last().unwrap()["error"], json!({"code": -32602, "message": "downloadPath not provided"}));
    // неизвестный контекст проверяется раньше поведения
    let r = call(&mut c, json!({"id": 2, "method": "Browser.setDownloadBehavior", "params": {"behavior": "bogus", "browserContextId": "NOPE"}}));
    assert_eq!(r.last().unwrap()["error"], json!({"code": -32602, "message": "Failed to find browser context for id NOPE"}));
    let r = call(&mut c, json!({"id": 3, "method": "Browser.setDownloadBehavior", "params": {"behavior": "deny", "browserContextId": "CTX"}}));
    assert_eq!(r.last().unwrap()["result"], json!({}));
    let r = call(&mut c, json!({"id": 4, "method": "Browser.setDownloadBehavior", "params": {"behavior": "bogus"}}));
    assert_eq!(r.last().unwrap()["error"]["code"], -32602);
    // контекст, созданный бэкендом, известен и `Browser.setDownloadBehavior`
    let r = call(&mut c, json!({"id": 5, "method": "Browser.setDownloadBehavior", "params": {"behavior": "deny", "browserContextId": "CTX2"}}));
    assert_eq!(r.last().unwrap()["error"]["message"], "Failed to find browser context for id CTX2");
    let r = call(&mut c, json!({"id": 6, "method": "Target.createBrowserContext", "params": {}}));
    assert_eq!(r.last().unwrap()["result"]["browserContextId"], "CTX2");
    let r = call(&mut c, json!({"id": 7, "method": "Browser.setDownloadBehavior", "params": {"behavior": "deny", "browserContextId": "CTX2"}}));
    assert_eq!(r.last().unwrap()["result"], json!({}));
}

#[test]
fn browser_contexts_from_backend() {
    let (mut c, _) = conn();
    let r = call(&mut c, json!({"id": 1, "method": "Target.getBrowserContexts"}));
    assert_eq!(r.last().unwrap()["result"], json!({"browserContextIds": [], "defaultBrowserContextId": "CTX"}));
    call(&mut c, json!({"id": 2, "method": "Target.createBrowserContext", "params": {}}));
    let r = call(&mut c, json!({"id": 3, "method": "Target.getBrowserContexts"}));
    assert_eq!(r.last().unwrap()["result"], json!({"browserContextIds": ["CTX2"], "defaultBrowserContextId": "CTX"}));
}

#[test]
fn hub_counts_losses_and_flags_critical() {
    let hub = Hub::new();
    let (id, _rx) = hub.subscribe();
    let page = |m: &str| TargetEvent::Page { target: "T1".into(), method: m.into(), params: json!({}) };
    for _ in 0..untra_cdp::QUEUE {
        hub.publish(None, page("Runtime.consoleAPICalled"));
    }
    assert_eq!(hub.losses(id), (0, false));
    hub.publish(None, page("Runtime.consoleAPICalled"));
    assert_eq!(hub.losses(id), (1, false));
    hub.publish(None, page("Runtime.executionContextCreated"));
    assert_eq!(hub.losses(id), (2, true));
}

/// Переполненная очередь подписчика теряет события, но не ответы на команды и не гибель страницы.
#[test]
fn full_queue_keeps_replies() {
    let hub = Hub::new();
    let (id, mut rx) = hub.subscribe();
    for _ in 0..untra_cdp::QUEUE + 5 {
        hub.publish(None, TargetEvent::Page { target: "T1".into(), method: "Runtime.consoleAPICalled".into(), params: json!({}) });
    }
    let last = [TargetEvent::Reply { target: "T1".into(), token: 1, result: Ok(json!({})) }, TargetEvent::Crashed("T1".into())];
    for e in &last {
        hub.publish(None, e.clone());
    }
    assert_eq!(hub.losses(id), (5, false));
    let mut got = Vec::new();
    while let Ok(e) = rx.try_recv() {
        got.push(e);
    }
    assert_eq!(got.len(), untra_cdp::QUEUE + 2);
    assert_eq!([&*got[untra_cdp::QUEUE], &*got[untra_cdp::QUEUE + 1]], [&last[0], &last[1]]);
}

#[test]
fn auto_attach_skips_already_attached_on_accumulated_created() {
    let (mut c, b) = conn();
    let t = b.create_page("about:blank", None).unwrap();
    // setAutoAttach присоединяет существующую цель; `Created` для неё, накопившийся за время команды, второго attach не даёт
    let r = call(&mut c, json!({"id": 1, "method": "Target.setAutoAttach", "params": {"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}}));
    assert_eq!(r.iter().filter(|m| m["method"] == "Target.attachedToTarget").count(), 1);
    assert!(c.on_event(&TargetEvent::Created(t)).iter().all(|m| !m.contains("attachedToTarget")));
    // новая цель присоединяется один раз
    let t2 = b.create_page("about:blank", None).unwrap();
    let n = |c: &mut Connection| c.on_event(&TargetEvent::Created(t2.clone())).iter().filter(|m| m.contains("attachedToTarget")).count();
    assert_eq!((n(&mut c), n(&mut c)), (1, 0));
}

#[test]
fn reply_bytes_keep_chrome_field_order() {
    let (mut c, _) = conn();
    let out = c.handle(&json!({"id": 7, "method": "Browser.getVersion"}).to_string());
    assert!(out[0].starts_with(r#"{"id":7,"result":{"#), "{}", out[0]);
    let out = c.handle(&json!({"id": 8, "method": "No.such"}).to_string());
    assert!(out[0].starts_with(r#"{"id":8,"error":{"#), "{}", out[0]);
    assert!(!out[0].contains("sessionId"));
}

#[test]
fn target_context_and_opener_reach_the_wire() {
    let (mut c, b) = conn();
    b.create_page("about:blank", None).unwrap();
    let r = call(&mut c, json!({"id": 1, "method": "Target.createTarget", "params": {"url": "about:opened", "browserContextId": "CTX2"}}));
    let id = r.last().unwrap()["result"]["targetId"].as_str().unwrap().to_string();
    let r = call(&mut c, json!({"id": 2, "method": "Target.getTargetInfo", "params": {"targetId": id}}));
    let info = &r[0]["result"]["targetInfo"];
    assert_eq!(info["browserContextId"], "CTX2");
    assert_eq!(info["openerId"], "T1");
    assert_eq!(info["canAccessOpener"], true);
    let r = call(&mut c, json!({"id": 3, "method": "Target.getTargetInfo", "params": {"targetId": "T1"}}));
    assert_eq!(r[0]["result"]["targetInfo"]["canAccessOpener"], false);
    assert!(r[0]["result"]["targetInfo"].get("openerId").is_none());
    // noopener: openerId есть, доступа нет
    let r = call(&mut c, json!({"id": 4, "method": "Target.createTarget", "params": {"url": "about:opened-noopener"}}));
    let id = r.last().unwrap()["result"]["targetId"].as_str().unwrap().to_string();
    let r = call(&mut c, json!({"id": 5, "method": "Target.getTargetInfo", "params": {"targetId": id}}));
    assert_eq!(r[0]["result"]["targetInfo"]["openerId"], "T1");
    assert_eq!(r[0]["result"]["targetInfo"]["canAccessOpener"], false);
}

#[test]
fn wait_for_debugger_pauses_only_new_targets() {
    let (mut c, b) = conn();
    b.create_page("about:blank", None).unwrap();
    let r = call(&mut c, json!({"id": 1, "method": "Target.setAutoAttach", "params": {"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}}));
    let ev = r.iter().find(|m| m["method"] == "Target.attachedToTarget").unwrap();
    assert_eq!(ev["params"]["waitingForDebugger"], false);
    assert!(b.1.lock().unwrap().is_empty());
    let t = b.create_page("about:blank", None).unwrap();
    let m: Vec<Value> = c.on_event(&TargetEvent::Created(t)).iter().map(|s| serde_json::from_str(s).unwrap()).collect();
    let ev = m.iter().find(|m| m["method"] == "Target.attachedToTarget").unwrap();
    assert_eq!(ev["params"]["waitingForDebugger"], true);
    let sid = ev["params"]["sessionId"].as_str().unwrap().to_string();
    for id in [2, 3] {
        call(&mut c, json!({"id": id, "sessionId": sid, "method": "Runtime.runIfWaitingForDebugger"}));
    }
    assert_eq!(*b.1.lock().unwrap(), [format!("paused:{sid}"), format!("resumed:{sid}")]);
    call(&mut c, json!({"id": 4, "method": "Target.setAutoAttach", "params": {"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}}));
    let t = b.create_page("about:blank", None).unwrap();
    assert!(c.on_event(&TargetEvent::Created(t)).iter().any(|m| m.contains("\"waitingForDebugger\":false")));
}

#[test]
fn browser_events_reach_root_and_browser_sessions_only() {
    let (mut c, b) = conn();
    let t = b.create_page("about:blank", None).unwrap();
    let r = call(&mut c, json!({"id": 1, "method": "Target.attachToBrowserTarget"}));
    let bsid = r.last().unwrap()["result"]["sessionId"].as_str().unwrap().to_string();
    call(&mut c, json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": t.id, "flatten": true}}));
    let ev = TargetEvent::Browser { method: "Browser.downloadWillBegin".into(), params: json!({"guid": "g"}) };
    // по умолчанию eventsEnabled=false: событий нет
    assert!(c.on_event(&ev).is_empty());
    call(&mut c, json!({"id": 3, "method": "Browser.setDownloadBehavior", "params": {"behavior": "default", "eventsEnabled": true}}));
    let m = c.on_event(&ev);
    assert_eq!(m.len(), 1);
    assert!(!m[0].contains("sessionId"));
    call(&mut c, json!({"id": 4, "sessionId": bsid, "method": "Browser.setDownloadBehavior", "params": {"behavior": "deny", "eventsEnabled": true}}));
    let m = c.on_event(&ev);
    let v: Vec<Value> = m.iter().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(v.len(), 2);
    assert!(v[0].get("sessionId").is_none());
    assert_eq!(v[1]["sessionId"], bsid);
    assert!(v.iter().all(|e| e["method"] == "Browser.downloadWillBegin" && e["params"]["guid"] == "g"));
}

/// `Browser.setDownloadBehavior` сессии цели и прямой точки `/devtools/page/<id>`: команда доходит до бэкенда, события
/// цели — только включившей сессии; браузерной сессии `Page.setDownloadBehavior` нет.
#[test]
fn page_sessions_set_download_behavior() {
    let (mut c, b) = conn();
    let t = b.create_page("about:blank", None).unwrap();
    let mut attach = |id: i64| {
        let r = call(&mut c, json!({"id": id, "method": "Target.attachToTarget", "params": {"targetId": t.id, "flatten": true}}));
        r.last().unwrap()["result"]["sessionId"].as_str().unwrap().to_string()
    };
    let (sid, _silent) = (attach(1), attach(2));
    let begin = |target: &str| TargetEvent::Page { target: target.into(), method: "Browser.downloadWillBegin".into(), params: json!({"guid": "g"}) };
    let set = |id: i64, method: &str, on: bool| json!({"id": id, "sessionId": sid, "method": method, "params": {"behavior": "deny", "eventsEnabled": on}});
    call(&mut c, set(3, "Page.setDownloadBehavior", true));
    assert!(c.on_event(&begin(&t.id)).is_empty());
    let r = call(&mut c, set(4, "Browser.setDownloadBehavior", true));
    assert_eq!(r, [json!({"id": 4, "sessionId": sid, "result": {"target": t.id, "method": "Browser.setDownloadBehavior"}})]);
    let m: Vec<Value> = c.on_event(&begin(&t.id)).iter().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(m, [json!({"method": "Browser.downloadWillBegin", "params": {"guid": "g"}, "sessionId": sid})]);
    assert!(c.on_event(&begin("T9")).is_empty());
    // событие браузерного уровня сессии страницы не идёт
    assert!(c.on_event(&TargetEvent::Browser { method: "Browser.downloadWillBegin".into(), params: json!({}) }).is_empty());
    // ошибка ничего не меняет, повтор без событий — выключает
    let r = call(&mut c, json!({"id": 5, "sessionId": sid, "method": "Browser.setDownloadBehavior", "params": {"behavior": "allow"}}));
    assert_eq!(r[0]["error"], json!({"code": -32602, "message": "downloadPath not provided"}));
    assert_eq!(c.on_event(&begin(&t.id)).len(), 1);
    call(&mut c, set(6, "Browser.setDownloadBehavior", false));
    assert!(c.on_event(&begin(&t.id)).is_empty());
    let r = call(&mut c, json!({"id": 7, "method": "Page.setDownloadBehavior", "params": {"behavior": "deny"}}));
    assert_eq!(r[0]["error"]["code"], -32601);

    let mut p = Connection::for_page(Arc::new(cfg()), b.clone(), t.id.clone());
    let r = call(&mut p, json!({"id": 1, "method": "Browser.setDownloadBehavior", "params": {"behavior": "deny", "eventsEnabled": true}}));
    assert_eq!(r[0]["result"]["target"], json!(t.id));
    let m: Vec<Value> = p.on_event(&begin(&t.id)).iter().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(m, [json!({"method": "Browser.downloadWillBegin", "params": {"guid": "g"}})]);
}

#[tokio::test]
async fn connection_close_reaches_backend_with_same_id() {
    within(async {
        let (addr, b) = start().await;
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(format!("GET /devtools/browser/bid HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(s.read_u8().await.unwrap());
        }
        s.write_all(&client_frame(br#"{"id":1,"method":"Target.createBrowserContext","params":{"disposeOnDetach":true}}"#)).await.unwrap();
        read_text(&mut s).await;
        drop(s);
        loop {
            let log = b.1.lock().unwrap().clone();
            if log.len() == 2 {
                let id = log[0].strip_prefix("Target.createBrowserContext@").expect("команда с id соединения");
                assert_ne!(id, "0");
                assert_eq!(log[1], format!("closed@{id}"));
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
}

/// `Browser.close` кончает `serve`; гибель цели прямого соединения и то же из окна просмотра — нет.
#[tokio::test]
async fn browser_close_ends_serve_but_target_death_and_viewer_do_not() {
    within(async {
    let ws = |addr: SocketAddr, path: &str| format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n");
    let close = |addr: SocketAddr, path: String| async move {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(ws(addr, &path).as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(s.read_u8().await.unwrap());
        }
        assert!(head.starts_with(b"HTTP/1.1 101"), "{}", String::from_utf8_lossy(&head));
        s.write_all(&client_frame(br#"{"id":1,"method":"Browser.close"}"#)).await.unwrap();
        let v: Value = serde_json::from_str(&read_text(&mut s).await).unwrap();
        assert_eq!(v, json!({"id": 1, "result": {}}));
        assert_eq!(s.read(&mut [0u8; 8]).await.unwrap(), 0, "соединение закрыто");
    };

    let b = Arc::new(Fake::default());
    b.create_page("about:blank", None).unwrap();
    let gate = Arc::new(untra_cdp::Handoff::new());
    let token = gate.open("T1").unwrap();
    let s = Server::bind("127.0.0.1:0".parse().unwrap(), cfg(), b.clone()).await.unwrap().with_handoff(gate.clone());
    let addr = s.local_addr().unwrap();
    let viewer = tokio::spawn(s.serve());
    close(addr, format!("/devtools/page/T1?t={token}")).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!viewer.is_finished(), "окно просмотра живо");

    let s = Server::bind("127.0.0.1:0".parse().unwrap(), cfg(), b.clone()).await.unwrap();
    let addr = s.local_addr().unwrap();
    let served = tokio::spawn(s.serve());
    let mut p = page_socket(addr).await;
    http(addr, &format!("GET /json/close/T1 HTTP/1.1\r\nHost: {addr}\r\n\r\n")).await;
    ends_detached(&mut p).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!served.is_finished(), "гибель цели браузер не гасит");
    close(addr, "/devtools/browser/bid".into()).await;
    served.await.unwrap().unwrap();

    // Соединение прямо к странице распоряжается браузером так же.
    b.create_page("about:blank", None).unwrap();
    let s = Server::bind("127.0.0.1:0".parse().unwrap(), cfg(), b.clone()).await.unwrap();
    let addr = s.local_addr().unwrap();
    let served = tokio::spawn(s.serve());
    close(addr, "/devtools/page/T1".into()).await;
    served.await.unwrap().unwrap();
    })
    .await
}

/// Сервер окна просмотра: вкладку видно и трогать можно только с токеном её окна, и только пока окно открыто.
#[tokio::test]
async fn handoff_websocket_requires_token() {
    within(async {
    let b = Arc::new(Fake::default());
    b.create_page("about:blank", None).unwrap();
    let gate = Arc::new(untra_cdp::Handoff::new());
    let token = gate.open("T1").unwrap();
    let s = Server::bind("127.0.0.1:0".parse().unwrap(), cfg(), b.clone()).await.unwrap().with_handoff(gate.clone());
    let addr = s.local_addr().unwrap();
    tokio::spawn(s.serve());
    let ws = |path: &str| format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n");
    let wrong: String = token.chars().map(|c| if c == '0' { '1' } else { '0' }).collect();
    for path in ["/devtools/page/T1".to_string(), format!("/devtools/page/T1?t={wrong}"), "/devtools/page/T1?t=".into(), "/devtools/browser/bid".into(), format!("/devtools/browser/bid?t={token}"), format!("/devtools/page/T2?t={token}")] {
        let r = http(addr, &ws(&path)).await;
        assert!(r.starts_with("HTTP/1.1 404"), "{path}: {r}");
    }
    for path in ["/json/list", "/json/version", "/json", "/json/new?about:blank"] {
        let r = http(addr, &format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n\r\n")).await;
        assert!(r.starts_with("HTTP/1.1 404") && !r.contains("T1") && !r.contains("devtools"), "{path}: {r}");
    }
    assert_eq!(b.targets().len(), 1, "/json/new без токена не создаёт вкладку");

    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(ws(&format!("/devtools/page/T1?t={token}")).as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.unwrap());
    }
    assert!(head.starts_with(b"HTTP/1.1 101"), "{}", String::from_utf8_lossy(&head));
    s.write_all(&client_frame(br#"{"id":7,"method":"Page.captureScreenshot"}"#)).await.unwrap();
    let v: Value = serde_json::from_str(&read_text(&mut s).await).unwrap();
    assert_eq!((v["id"].as_i64(), v["result"]["target"].as_str(), v["result"]["method"].as_str()), (Some(7), Some("T1"), Some("Page.captureScreenshot")));

    let r = http(addr, &format!("POST /handoff/T1/done?t={token} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 0\r\n\r\n")).await;
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    let r = http(addr, &ws(&format!("/devtools/page/T1?t={token}"))).await;
    assert!(r.starts_with("HTTP/1.1 404"), "после «Готово»: {r}");
    })
    .await
}

#[test]
fn explicit_attach_event_goes_only_to_calling_browser_session() {
    // Playwright: корневая сессия автоприсоединяет страницу, `newCDPSession` берёт отдельную браузерную сессию и attachToTarget на ней.
    // Chrome (TargetHandler::Session::Attach) шлёт `attachedToTarget` только её фронтенду: у корня повторного события (Duplicate target) нет.
    let (mut c, b) = conn();
    let t = b.create_page("about:blank", None).unwrap();
    let r = call(&mut c, json!({"id": 1, "method": "Target.setAutoAttach", "params": {"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}}));
    assert_eq!(r.iter().filter(|m| m["method"] == "Target.attachedToTarget" && m.get("sessionId").is_none()).count(), 1);
    let r = call(&mut c, json!({"id": 2, "method": "Target.attachToBrowserTarget"}));
    let bs = r.last().unwrap()["result"]["sessionId"].as_str().unwrap().to_string();
    let r = call(&mut c, json!({"id": 3, "sessionId": bs, "method": "Target.attachToTarget", "params": {"targetId": t.id, "flatten": true}}));
    let ev: Vec<&Value> = r.iter().filter(|m| m["method"] == "Target.attachedToTarget").collect();
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["sessionId"], json!(bs));
    assert!(r.iter().all(|m| m["method"] != "Target.attachedToTarget" || m.get("sessionId").is_some()));
    let new_sid = r.last().unwrap()["result"]["sessionId"].clone();
    assert_eq!(ev[0]["params"]["sessionId"], new_sid);
    // отсоединение и закрытие цели адресуются владельцу сессии
    let r = call(&mut c, json!({"id": 4, "sessionId": bs, "method": "Target.detachFromTarget", "params": {"sessionId": new_sid}}));
    assert_eq!(r.iter().find(|m| m["method"] == "Target.detachedFromTarget").unwrap()["sessionId"], json!(bs));
}

/// `Page.close` в соединении без `Hub`: отсоединение и уничтожение цели приходят в самом соединении (как у `Target.closeTarget`).
/// Ответ — раньше отсоединения: цель закрывается отдельной задачей (`RenderFrameHostImpl::DispatchBeforeUnload`,
/// `render_frame_host_impl.cc:12130-12142`), после него сообщений сессии нет.
#[test]
fn page_close_without_hub_detaches() {
    let (mut c, b) = conn();
    b.create_page("about:blank", None).unwrap();
    let r = call(&mut c, json!({"id": 1, "method": "Target.attachToTarget", "params": {"targetId": "T1", "flatten": true}}));
    let sid = r[1]["result"]["sessionId"].as_str().unwrap().to_string();
    let r = call(&mut c, json!({"id": 2, "sessionId": sid, "method": "Page.close"}));
    let methods: Vec<_> = r.iter().map(|m| m["method"].as_str().unwrap_or("-")).collect();
    assert_eq!(methods, ["-", "Target.detachedFromTarget"], "{r:?}");
    assert_eq!((&r[0]["id"], &r[0]["result"]), (&json!(2), &json!({})));
    assert!(b.targets().is_empty());
}

fn methods(msgs: &[Value]) -> Vec<&str> {
    msgs.iter().map(|m| m["method"].as_str().unwrap_or("ответ")).collect()
}

fn on_event(c: &mut Connection, ev: TargetEvent) -> Vec<Value> {
    c.on_event(&ev).iter().map(|s| serde_json::from_str(s).unwrap()).collect()
}

/// `Target.targetInfoChanged` идёт каждой сессии с `setDiscoverTargets`, которой уже ушло `targetCreated` этой цели
/// (`target_handler.cc:1007-1014`).
#[test]
fn target_info_changed_goes_to_discovering_sessions_that_know_the_target() {
    let (mut c, b) = conn();
    let mut t = b.create_page("about:blank", None).unwrap();
    let discover = |c: &mut Connection, session: Option<&str>, on: bool| {
        let mut m = json!({"id": 1, "method": "Target.setDiscoverTargets", "params": {"discover": on}});
        if let Some(s) = session {
            m["sessionId"] = json!(s);
        }
        methods(&call(c, m)).len()
    };
    let r = call(&mut c, json!({"id": 1, "method": "Target.attachToBrowserTarget"}));
    let bs = r.last().unwrap()["result"]["sessionId"].as_str().unwrap().to_string();
    (t.url, t.title) = ("http://a.test/x".into(), "a.test/x".into());
    let changed = |c: &mut Connection, t: &TargetInfo| on_event(c, TargetEvent::Changed(t.clone(), true));
    assert!(changed(&mut c, &t).is_empty(), "без discover события нет");
    assert_eq!((discover(&mut c, None, true), discover(&mut c, Some(&bs), true)), (2, 2));
    let ev = changed(&mut c, &t);
    assert_eq!(methods(&ev), ["Target.targetInfoChanged"; 2]);
    let mut keys: Vec<Option<&str>> = ev.iter().map(|e| e["sessionId"].as_str()).collect();
    keys.sort_unstable();
    assert_eq!(keys, [None, Some(bs.as_str())]);
    let info = json!({"targetId": "T1", "type": "page", "title": "a.test/x", "url": "http://a.test/x", "attached": true, "canAccessOpener": false, "browserContextId": "CTX"});
    assert!(ev.iter().all(|e| e["params"] == json!({"targetInfo": info})), "{ev:?}");
    // цель, о которой сессиям не сообщали
    let t2 = b.create_page("about:blank", None).unwrap();
    assert!(changed(&mut c, &t2).is_empty());
    // повторное включение молчит и ничего не снимает; выключенной сессии событий нет; включённая заново узнаёт о целях снова
    assert_eq!((discover(&mut c, Some(&bs), true), discover(&mut c, None, false)), (2, 1));
    let ev = changed(&mut c, &t);
    assert_eq!((ev.len(), ev[0]["sessionId"].as_str()), (1, Some(bs.as_str())), "{ev:?}");
    assert_eq!(discover(&mut c, None, true), 3);
    assert_eq!(changed(&mut c, &t).len(), 2);
}

/// Присоединение без `setDiscoverTargets` — ручное и автоматическое — событий о цели не даёт (`target_handler.cc:926-932`).
#[test]
fn attached_session_without_discover_gets_no_target_info_changed() {
    for auto in [false, true] {
        let (mut c, b) = conn();
        let t = b.create_page("about:blank", None).unwrap();
        let r = match auto {
            false => call(&mut c, json!({"id": 1, "method": "Target.attachToTarget", "params": {"targetId": "T1", "flatten": true}})),
            true => call(&mut c, json!({"id": 1, "method": "Target.setAutoAttach", "params": {"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}})),
        };
        assert_eq!(methods(&r), ["Target.attachedToTarget", "ответ"], "auto {auto}");
        assert!(on_event(&mut c, TargetEvent::Changed(t, true)).is_empty(), "auto {auto}");
    }
}

/// `attached` меняют первая сессия цели и последняя: событие раньше `attachedToTarget`, но позже `detachedFromTarget`.
#[test]
fn first_attach_and_last_detach_report_target_info_changed() {
    let (mut c, b) = conn();
    b.create_page("about:blank", None).unwrap();
    call(&mut c, json!({"id": 1, "method": "Target.setDiscoverTargets", "params": {"discover": true}}));
    let attach = |c: &mut Connection| {
        let r = call(c, json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": "T1", "flatten": true}}));
        (r.last().unwrap()["result"]["sessionId"].clone(), r)
    };
    let detach = |c: &mut Connection, sid: Value| call(c, json!({"id": 3, "method": "Target.detachFromTarget", "params": {"sessionId": sid}}));
    let (s1, r) = attach(&mut c);
    assert_eq!(methods(&r), ["Target.targetInfoChanged", "Target.attachedToTarget", "ответ"]);
    assert_eq!(r[0]["params"]["targetInfo"]["attached"], true);
    let (s2, r) = attach(&mut c);
    assert_eq!(methods(&r), ["Target.attachedToTarget", "ответ"]);
    assert_eq!(methods(&detach(&mut c, s1)), ["Target.detachedFromTarget", "ответ"]);
    let r = detach(&mut c, s2);
    assert_eq!(methods(&r), ["Target.detachedFromTarget", "Target.targetInfoChanged", "ответ"]);
    assert_eq!(r[1]["params"]["targetInfo"]["attached"], false);
}

/// Закрытие цели — не отсоединение: `attached: false` раньше `detachedFromTarget`; у цели без сессий события нет.
#[test]
fn closing_target_reports_detached_state_before_detach() {
    for attached in [true, false] {
        let (mut c, b) = conn();
        b.create_page("about:blank", None).unwrap();
        call(&mut c, json!({"id": 1, "method": "Target.setDiscoverTargets", "params": {"discover": true}}));
        if attached {
            call(&mut c, json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": "T1", "flatten": true}}));
        }
        let r = call(&mut c, json!({"id": 3, "method": "Target.closeTarget", "params": {"targetId": "T1"}}));
        if attached {
            assert_eq!(methods(&r), ["ответ", "Target.targetInfoChanged", "Target.detachedFromTarget", "Target.targetDestroyed"]);
            assert_eq!(r[1]["params"]["targetInfo"]["attached"], false);
        } else {
            assert_eq!(methods(&r), ["ответ", "Target.targetDestroyed"]);
        }
    }
}
