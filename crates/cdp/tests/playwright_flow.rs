//! Последовательность Playwright `chromium.connectOverCDP` + goto + evaluate + close на поддельном `Backend`.
//! Порядок и параметры — по `crPage.js`/`crBrowser.js`/`crConnection.js` playwright-core 1.56.1 (`_initialize`, `connect`).

use serde_json::{Value, json};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use untra_cdp::{Backend, CdpError, Config, Hub, PageReply, Server, TargetEvent, TargetInfo};

/// Предел времени на тест: зависание превращается в падение.
async fn within<F: std::future::Future>(f: F) -> F::Output {
    tokio::time::timeout(std::time::Duration::from_secs(60), f).await.expect("тест завис: предел 60 с")
}

#[derive(Default)]
struct Fake {
    hub: OnceLock<Arc<Hub>>,
    log: Mutex<Vec<(String, Value)>>,
    sessions: Mutex<Vec<String>>,
}

impl Backend for Fake {
    fn targets(&self) -> Vec<TargetInfo> {
        let mut v = vec![TargetInfo { id: "T1".into(), kind: "page".into(), title: "".into(), url: "about:blank".into(), ..Default::default() }];
        if self.log.lock().unwrap().iter().any(|(m, _)| m == "createPage") {
            v.push(TargetInfo { id: "T2".into(), kind: "page".into(), title: "".into(), url: "about:blank".into(), ..Default::default() });
        }
        v
    }
    fn create_page(&self, url: &str, ctx: Option<&str>) -> Result<TargetInfo, String> {
        self.log.lock().unwrap().push(("createPage".into(), json!({"url": url, "ctx": ctx})));
        Ok(TargetInfo { id: "T2".into(), kind: "page".into(), title: "".into(), url: url.into(), ..Default::default() })
    }
    fn close_page(&self, _: &str) -> bool {
        false
    }
    fn browser_command(&self, method: &str, p: &Value) -> Result<Value, CdpError> {
        self.log.lock().unwrap().push((method.into(), p.clone()));
        match method {
            "Target.createBrowserContext" => Ok(json!({"browserContextId": "CTX2"})),
            m => Err(CdpError::not_found(m)),
        }
    }
    fn session_paused(&self, session: &str, _target: &str) {
        self.sessions.lock().unwrap().push(format!("pause:{session}"));
    }
    fn session_resumed(&self, session: &str, _target: &str) {
        self.sessions.lock().unwrap().push(format!("resume:{session}"));
    }
    fn session_opened(&self, session: &str, _target: &str) {
        self.sessions.lock().unwrap().push(format!("open:{session}"));
    }
    fn session_closed(&self, session: &str, _target: &str) {
        self.sessions.lock().unwrap().push(format!("close:{session}"));
    }
    fn page_session_command(&self, target: &str, method: &str, p: &Value) -> Result<PageReply, CdpError> {
        self.log.lock().unwrap().push((method.into(), p.clone()));
        let page = |m: &str, params: Value| self.hub.get().unwrap().publish(None, TargetEvent::Page { target: target.into(), method: m.into(), params });
        let mut r = PageReply { result: json!({}), ..Default::default() };
        match method {
            "Page.getFrameTree" => {
                r.result = json!({"frameTree": {"frame": {"id": "F1", "loaderId": "L0", "url": "about:blank", "domainAndRegistry": "", "securityOrigin": "://", "mimeType": "text/html", "secureContextType": "InsecureScheme", "crossOriginIsolatedContextType": "NotIsolated", "gatedAPIFeatures": []}}})
            }
            "Runtime.enable" => r.events.push((
                "Runtime.executionContextCreated".into(),
                json!({"context": {"id": 1, "origin": "", "name": "", "uniqueId": "u1", "auxData": {"isDefault": true, "type": "default", "frameId": "F1"}}}),
            )),
            "Page.addScriptToEvaluateOnNewDocument" => r.result = json!({"identifier": "1"}),
            "Page.createIsolatedWorld" => {
                // Chrome: контекст мира объявляется событием до ответа.
                r.events.push((
                    "Runtime.executionContextCreated".into(),
                    json!({"context": {"id": 2, "origin": "", "name": p["worldName"], "uniqueId": "u2", "auxData": {"isDefault": false, "type": "isolated", "frameId": p["frameId"]}}}),
                ));
                r.result = json!({"executionContextId": 2});
            }
            "Page.navigate" => {
                page("Page.frameStartedLoading", json!({"frameId": "F1"}));
                page("Page.lifecycleEvent", json!({"frameId": "F1", "loaderId": "L1", "name": "init", "timestamp": 1.0}));
                page("Page.frameNavigated", json!({"frame": {"id": "F1", "url": p["url"]}, "type": "Navigation"}));
                r.after.push(("Page.lifecycleEvent".into(), json!({"frameId": "F1", "loaderId": "L1", "name": "load", "timestamp": 2.0})));
                r.after.push(("Page.loadEventFired".into(), json!({"timestamp": 2.0})));
                r.result = json!({"frameId": "F1", "loaderId": "L1"});
            }
            "Test.flood" => {
                for i in 0..3000 {
                    page("Runtime.consoleAPICalled", json!({"type": "log", "i": i}));
                }
            }
            "Runtime.callFunctionOn" | "Runtime.evaluate" => r.result = json!({"result": {"type": "number", "value": 2}}),
            _ => {}
        }
        Ok(r)
    }
}

fn cfg() -> Config {
    Config {
        product: "Chrome/157.0.8103.78".into(),
        user_agent: "UA".into(),
        file_path_style: "posix".into(),
        v8_version: "15.7".into(),
        webkit_version: "537.36".into(),
        revision: "@r".into(),
        browser_id: "bid".into(),
        browser_context_id: "CTX".into(),
    }
}

struct Client(TcpStream);

impl Client {
    async fn send(&mut self, v: Value) {
        let payload = v.to_string().into_bytes();
        let mask = [3u8, 1, 4, 1];
        let mut f = vec![0x81];
        match payload.len() {
            n if n < 126 => f.push(0x80 | n as u8),
            n => {
                f.push(0x80 | 126);
                f.extend_from_slice(&(n as u16).to_be_bytes());
            }
        }
        f.extend_from_slice(&mask);
        f.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.0.write_all(&f).await.unwrap();
    }

    /// `None` — кадр close.
    /// `None` — сервер кончил TCP; кадра закрытия Chrome не шлёт (съёмка 157).
    async fn recv(&mut self) -> Option<Value> {
        let mut h = [0u8; 2];
        if self.0.read(&mut h[..1]).await.unwrap() == 0 {
            return None;
        }
        assert_eq!(h[0], 0x81);
        self.0.read_exact(&mut h[1..]).await.unwrap();
        let len = match h[1] & 0x7F {
            126 => self.0.read_u16().await.unwrap() as usize,
            127 => self.0.read_u64().await.unwrap() as usize,
            n => n as usize,
        };
        let mut p = vec![0u8; len];
        self.0.read_exact(&mut p).await.unwrap();
        Some(serde_json::from_slice(&p).unwrap())
    }

    /// Шлёт команду и читает до её ответа; возвращает (события до ответа, ответ).
    async fn call(&mut self, id: i64, session: Option<&str>, method: &str, params: Value) -> (Vec<Value>, Value) {
        let mut m = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            m["sessionId"] = json!(s);
        }
        self.send(m).await;
        let mut events = Vec::new();
        loop {
            let v = self.recv().await.expect("close до ответа");
            if v["id"] == id {
                return (events, v);
            }
            events.push(v);
        }
    }
}

#[tokio::test]
async fn connect_over_cdp_goto_evaluate_close() {
    within(async {
    let fake = Arc::new(Fake::default());
    let server = Server::bind_local(0, cfg(), fake.clone()).await.unwrap();
    fake.hub.set(server.hub()).ok();
    let addr = server.local_addr().unwrap();
    tokio::spawn(server.serve());

    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(format!("GET /devtools/browser/bid HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.unwrap());
    }
    let mut c = Client(s);

    let (_, r) = c.call(1, None, "Browser.getVersion", json!({})).await;
    assert_eq!(r["result"]["product"], "Chrome/157.0.8103.78");
    // crBrowser.connect (persistent): setAutoAttach, затем getTargetInfo без параметров; _defaultContext._initialize
    let (ev, _) = c.call(2, None, "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true})).await;
    assert_eq!(ev[0]["method"], "Target.attachedToTarget");
    assert_eq!(ev[0]["params"]["targetInfo"]["type"], "page");
    assert_eq!(ev[0]["params"]["targetInfo"]["browserContextId"], "CTX");
    let sid = ev[0]["params"]["sessionId"].as_str().unwrap().to_string();
    let sid = sid.as_str();
    let (_, r) = c.call(20, None, "Target.getTargetInfo", json!({})).await;
    assert_eq!(r["result"]["targetInfo"]["type"], "browser");
    let (_, r) = c.call(21, None, "Browser.setDownloadBehavior", json!({"behavior": "deny", "downloadPath": "/tmp"})).await;
    assert_eq!(r["result"], json!({}));
    let (_, r) = c.call(22, None, "Target.createBrowserContext", json!({"disposeOnDetach": true})).await;
    assert_eq!(r["result"]["browserContextId"], "CTX2");

    // CRSession._initialize (crPage.js): всё одним пакетом, порядок как в массиве promises
    c.call(3, Some(sid), "Page.enable", json!({})).await;
    let (_, r) = c.call(4, Some(sid), "Page.getFrameTree", json!({})).await;
    assert_eq!(r["result"]["frameTree"]["frame"]["id"], "F1");
    let (ev, r) = c.call(23, Some(sid), "Page.createIsolatedWorld", json!({"frameId": "F1", "grantUniveralAccess": true, "worldName": "__playwright_utility_world__"})).await;
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["method"], "Runtime.executionContextCreated");
    assert_eq!(ev[0]["sessionId"], sid);
    assert_eq!(ev[0]["params"]["context"]["name"], "__playwright_utility_world__");
    assert_eq!(ev[0]["params"]["context"]["auxData"]["frameId"], "F1");
    assert_eq!(ev[0]["params"]["context"]["id"], r["result"]["executionContextId"]);
    assert_eq!(r["result"]["executionContextId"], 2);
    c.call(5, Some(sid), "Log.enable", json!({})).await;
    c.call(6, Some(sid), "Page.setLifecycleEventsEnabled", json!({"enabled": true})).await;
    let (ev, _) = c.call(7, Some(sid), "Runtime.enable", json!({})).await;
    assert_eq!((ev[0]["method"].as_str(), ev[0]["sessionId"].as_str()), (Some("Runtime.executionContextCreated"), Some(sid)));
    let (_, r) = c.call(8, Some(sid), "Page.addScriptToEvaluateOnNewDocument", json!({"source": "", "worldName": "__playwright_utility_world__"})).await;
    assert_eq!(r["result"]["identifier"], "1");
    c.call(9, Some(sid), "Network.enable", json!({})).await;
    c.call(10, Some(sid), "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true})).await;
    c.call(24, Some(sid), "Emulation.setFocusEmulationEnabled", json!({"enabled": true})).await;
    c.call(25, Some(sid), "Emulation.setGeolocationOverride", json!({})).await;
    c.call(26, Some(sid), "Emulation.setEmulatedMedia", json!({"media": "", "features": []})).await;
    c.call(27, Some(sid), "Page.setInterceptFileChooserDialog", json!({"enabled": false})).await;
    c.call(11, Some(sid), "Emulation.setUserAgentOverride", json!({"userAgent": "UA"})).await;
    c.call(12, Some(sid), "Runtime.runIfWaitingForDebugger", json!({})).await;

    // goto
    // события, возникшие за время команды, приходят до ответа; load — после (как у Chrome)
    let (events, r) = c.call(13, Some(sid), "Page.navigate", json!({"url": "http://127.0.0.1/", "frameId": "F1"})).await;
    assert_eq!(r["result"]["loaderId"], "L1");
    let mut names = Vec::new();
    for e in &events {
        assert_eq!(e["sessionId"], sid);
        let m = e["method"].as_str().unwrap().to_string();
        names.push(match e["params"]["name"].as_str() {
            Some(n) => format!("{m}:{n}"),
            None => m,
        });
    }
    assert_eq!(
        names,
        ["Page.frameStartedLoading", "Page.lifecycleEvent:init", "Page.frameNavigated"]
    );
    // load — после ответа, отдельными событиями (как у Chrome)
    for want in ["Page.lifecycleEvent:load", "Page.loadEventFired"] {
        let e = c.recv().await.unwrap();
        assert_eq!(e["sessionId"], sid);
        let n = match e["params"]["name"].as_str() {
            Some(n) => format!("{}:{n}", e["method"].as_str().unwrap()),
            None => e["method"].as_str().unwrap().to_string(),
        };
        assert_eq!(n, want);
    }

    // evaluate
    let (_, r) = c.call(14, Some(sid), "Runtime.callFunctionOn", json!({"functionDeclaration": "() => 1+1", "executionContextId": 1, "returnByValue": true})).await;
    assert_eq!(r["result"]["result"]["value"], 2);

    let methods: Vec<String> = fake.log.lock().unwrap().iter().map(|(m, _)| m.clone()).collect();
    assert!(methods.iter().position(|m| m == "Page.enable") < methods.iter().position(|m| m == "Page.navigate"));
    assert!(!methods.contains(&"Runtime.runIfWaitingForDebugger".to_string()), "обрабатывается в cdp");
    let world = fake.log.lock().unwrap().iter().find(|(m, _)| m == "Page.addScriptToEvaluateOnNewDocument").unwrap().1["worldName"].clone();
    assert_eq!(world, "__playwright_utility_world__");
    // Browser.setDownloadBehavior проверяет крейт и отдаёт бэкенду (он хранит поведение); Emulation.* доходят до бэкенда
    let downloads: Vec<Value> = fake.log.lock().unwrap().iter().filter(|(m, _)| m == "Browser.setDownloadBehavior").map(|(_, p)| p.clone()).collect();
    assert_eq!(downloads, [json!({"behavior": "deny", "downloadPath": "/tmp"})]);
    assert!(methods.contains(&"Emulation.setUserAgentOverride".to_string()));

    // close
    let (_, r) = c.call(15, None, "Browser.close", json!({})).await;
    assert_eq!(r["result"], json!({}));
    assert!(c.recv().await.is_none());
    })
    .await
}

async fn connect(fake: &Arc<Fake>) -> (Client, std::net::SocketAddr) {
    let server = Server::bind_local(0, cfg(), fake.clone()).await.unwrap();
    fake.hub.set(server.hub()).ok();
    let addr = server.local_addr().unwrap();
    tokio::spawn(server.serve());
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(format!("GET /devtools/browser/bid HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.unwrap());
    }
    (Client(s), addr)
}

#[tokio::test]
async fn event_burst_during_command_keeps_connection_and_precedes_reply() {
    within(async {
    let fake = Arc::new(Fake::default());
    let (mut c, _) = connect(&fake).await;
    let (ev, _) = c.call(1, None, "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true})).await;
    let sid = ev[0]["params"]["sessionId"].as_str().unwrap().to_string();
    c.call(2, Some(&sid), "Runtime.enable", json!({})).await;
    // 3000 событий за одну синхронную команду (старая очередь 1024 переполнялась, когда вычитывающая задача отставала):
    // соединение живо, события — до ответа
    let (events, r) = c.call(3, Some(&sid), "Test.flood", json!({})).await;
    assert_eq!(r["result"], json!({}));
    assert_eq!(events.iter().filter(|e| e["method"] == "Runtime.consoleAPICalled").count(), 3000);
    let (_, r) = c.call(4, None, "Browser.getVersion", json!({})).await;
    assert!(r["result"]["product"].is_string());
    })
    .await
}

#[tokio::test]
async fn backend_sees_session_lifecycle() {
    within(async {
    let fake = Arc::new(Fake::default());
    let (mut c, _) = connect(&fake).await;
    let (ev, _) = c.call(1, None, "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true})).await;
    let sid = ev[0]["params"]["sessionId"].as_str().unwrap().to_string();
    assert_eq!(fake.sessions.lock().unwrap().as_slice(), [format!("open:{sid}")]);
    // обрыв соединения закрывает сессии
    drop(c);
    for _ in 0..100 {
        if fake.sessions.lock().unwrap().len() == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(fake.sessions.lock().unwrap().as_slice(), [format!("open:{sid}"), format!("close:{sid}")]);
    // явное отсоединение — тоже
    let (mut c2, _) = connect(&fake).await;
    let (ev, _) = c2.call(1, None, "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true})).await;
    let sid2 = ev[0]["params"]["sessionId"].as_str().unwrap().to_string();
    c2.call(2, None, "Target.detachFromTarget", json!({"sessionId": sid2})).await;
    assert!(fake.sessions.lock().unwrap().contains(&format!("close:{sid2}")));
    })
    .await
}

/// Порядок настоящего playwright-core 1.56.1 (`DEBUG=pw:protocol`, `browser.newContext()`-путь `connectOverCDP` + `newPage`):
/// Target.createTarget -> attachedToTarget(waitingForDebugger) -> пакет команд сессии -> runIfWaitingForDebugger -> createIsolatedWorld.
#[tokio::test]
async fn new_page_pauses_until_run_if_waiting_for_debugger() {
    within(async {
    let fake = Arc::new(Fake::default());
    let (mut c, _) = connect(&fake).await;
    c.call(1, None, "Browser.getVersion", json!({})).await;
    let (ev, _) = c.call(2, None, "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true})).await;
    assert_eq!(ev.len(), 1, "существующая цель присоединяется без паузы");
    assert_eq!(ev[0]["params"]["waitingForDebugger"], false);
    let (ev, r) = c.call(5, None, "Target.createTarget", json!({"url": "about:blank", "browserContextId": "CTX2"})).await;
    assert_eq!(r["result"]["targetId"], "T2");
    let att = ev.iter().find(|e| e["method"] == "Target.attachedToTarget").expect("attachedToTarget до ответа createTarget");
    assert_eq!(att["params"]["waitingForDebugger"], true);
    assert_eq!(att["params"]["targetInfo"]["targetId"], "T2");
    assert_eq!(att["params"]["targetInfo"]["attached"], true);
    let sid = att["params"]["sessionId"].as_str().unwrap().to_string();
    let sid = sid.as_str();
    for (id, m, p) in [
        (6, "Page.enable", json!({})),
        (7, "Page.getFrameTree", json!({})),
        (8, "Log.enable", json!({})),
        (9, "Page.setLifecycleEventsEnabled", json!({"enabled": true})),
        (10, "Runtime.enable", json!({})),
        (11, "Page.addScriptToEvaluateOnNewDocument", json!({"source": "", "worldName": "__playwright_utility_world__"})),
        (12, "Network.enable", json!({})),
        (13, "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true})),
        (14, "Emulation.setFocusEmulationEnabled", json!({"enabled": true})),
        (15, "Emulation.setEmulatedMedia", json!({"media": "", "features": []})),
    ] {
        let (_, r) = c.call(id, Some(sid), m, p).await;
        assert!(r.get("error").is_none(), "{m}: {r}");
    }
    assert!(!fake.sessions.lock().unwrap().iter().any(|s| s.starts_with("resume:")), "до runIfWaitingForDebugger пауза держится");
    assert!(fake.sessions.lock().unwrap().contains(&format!("pause:{sid}")));
    c.call(16, Some(sid), "Runtime.runIfWaitingForDebugger", json!({})).await;
    assert!(fake.sessions.lock().unwrap().contains(&format!("resume:{sid}")));
    let (ev, r) = c.call(17, Some(sid), "Page.createIsolatedWorld", json!({"frameId": "F1", "grantUniveralAccess": true, "worldName": "__playwright_utility_world__"})).await;
    assert_eq!(r["result"]["executionContextId"], 2);
    assert_eq!(ev[0]["method"], "Runtime.executionContextCreated");
    let (_, r) = c.call(18, None, "Target.closeTarget", json!({"targetId": "T2"})).await;
    assert!(r.get("error").is_none());
    })
    .await
}
