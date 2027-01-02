//! Сессии `Target.*` как у `TargetHandler` Chromium 157: `attachToBrowserTarget`, `detachFromTarget` чужой сессии,
//! разбор сессий закрытого владельца, события отключённой и отсоединённой сессии во время команды.
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use untra_cdp::{Backend, CdpError, Config, Connection, Hub, Server, TargetEvent, TargetInfo};

struct Rec {
    targets: Mutex<Vec<TargetInfo>>,
    closed: Mutex<Vec<String>>,
    gate: Mutex<Receiver<()>>,
    started: Mutex<Sender<()>>,
    /// Блокировать `Backend::session_closed` (бэкенд ждёт поток страницы).
    block_close: AtomicBool,
    /// Постановка целей на паузу и [`Told`], по порядку.
    pauses: Arc<Mutex<Vec<String>>>,
}

/// Отметка `Hub::announce`: пишет в журнал, когда её отпустили.
struct Told(Arc<Mutex<Vec<String>>>);

impl Drop for Told {
    fn drop(&mut self) {
        self.0.lock().unwrap().push("узнали".into());
    }
}

impl Backend for Rec {
    fn targets(&self) -> Vec<TargetInfo> {
        self.targets.lock().unwrap().clone()
    }
    fn create_page(&self, _: &str, _: Option<&str>) -> Result<TargetInfo, String> {
        Err("нет".into())
    }
    fn close_page(&self, id: &str) -> bool {
        let mut g = self.targets.lock().unwrap();
        let n = g.len();
        g.retain(|t| t.id != id);
        g.len() != n
    }
    fn page_command(&self, target: &str, method: &str, _: &Value) -> Result<Value, CdpError> {
        if method == "Network.disable" {
            self.started.lock().unwrap().send(()).unwrap();
            self.gate.lock().unwrap().recv().unwrap();
        }
        Ok(json!({"target": target}))
    }
    fn session_paused(&self, _: &str, target: &str) {
        self.pauses.lock().unwrap().push(format!("пауза {target}"));
    }
    fn session_closed(&self, session: &str, _: &str) {
        self.closed.lock().unwrap().push(session.to_string());
        if self.block_close.load(Ordering::SeqCst) {
            self.started.lock().unwrap().send(()).unwrap();
            self.gate.lock().unwrap().recv().unwrap();
        }
    }
}

/// Копия: паника сравнения не должна держать замок — разбор соединения зовёт `session_closed`.
fn closed(b: &Rec) -> Vec<String> {
    b.closed.lock().unwrap().clone()
}

fn target(id: &str) -> TargetInfo {
    TargetInfo { id: id.into(), kind: "page".into(), title: String::new(), url: "about:blank".into(), can_access_opener: false, opener_id: None, browser_context_id: None }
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

fn backend() -> (Arc<Rec>, Sender<()>, Receiver<()>) {
    let (gate_tx, gate_rx) = channel();
    let (st_tx, st_rx) = channel();
    (Arc::new(Rec { targets: Mutex::new(vec![target("A")]), closed: Mutex::new(Vec::new()), gate: Mutex::new(gate_rx), started: Mutex::new(st_tx), block_close: AtomicBool::new(false), pauses: Arc::default() }), gate_tx, st_rx)
}

fn call(c: &mut Connection, v: Value) -> Vec<Value> {
    c.handle(&v.to_string()).iter().map(|s| serde_json::from_str(s).unwrap()).collect()
}

fn sid(r: &[Value]) -> String {
    r.last().unwrap()["result"]["sessionId"].as_str().unwrap().to_string()
}

#[test]
fn attach_to_browser_target_announces_browser_session_before_reply() {
    let (b, ..) = backend();
    let mut c = Connection::new(Arc::new(cfg()), b);
    let r = call(&mut c, json!({"id": 1, "method": "Target.attachToBrowserTarget"}));
    assert_eq!(r.len(), 2);
    assert_eq!(r[0]["method"], "Target.attachedToTarget");
    assert!(r[0].get("sessionId").is_none());
    assert_eq!(r[0]["params"]["sessionId"], r[1]["result"]["sessionId"]);
    assert_eq!(r[0]["params"]["waitingForDebugger"], false);
    let info = &r[0]["params"]["targetInfo"];
    assert_eq!((info["type"].as_str(), info["targetId"].as_str(), info["attached"].as_bool()), (Some("browser"), Some("bid"), Some(true)));
    // из браузерной сессии — событие помечено её sessionId
    let bs = sid(&r);
    let r = call(&mut c, json!({"id": 2, "sessionId": bs, "method": "Target.attachToBrowserTarget"}));
    assert_eq!(r[0]["method"], "Target.attachedToTarget");
    assert_eq!(r[0]["sessionId"], json!(bs));
    assert_eq!(r[0]["params"]["targetInfo"]["type"], "browser");
    // отсоединение приходит тому же владельцу
    let r = call(&mut c, json!({"id": 3, "sessionId": bs, "method": "Target.detachFromTarget", "params": {"sessionId": sid(&r)}}));
    assert_eq!(r[0]["method"], "Target.detachedFromTarget");
    assert_eq!(r[0]["sessionId"], json!(bs));
}

#[test]
fn detach_from_foreign_browser_session_is_rejected() {
    let (b, ..) = backend();
    let mut c = Connection::new(Arc::new(cfg()), b.clone());
    let r = call(&mut c, json!({"id": 1, "method": "Target.attachToBrowserTarget"}));
    let b1 = sid(&r);
    let r = call(&mut c, json!({"id": 2, "sessionId": b1, "method": "Target.attachToTarget", "params": {"targetId": "A", "flatten": true}}));
    let s1 = sid(&r);
    // корневая сессия эту не присоединяла
    let r = call(&mut c, json!({"id": 3, "method": "Target.detachFromTarget", "params": {"sessionId": s1}}));
    assert_eq!(r.len(), 1);
    assert_eq!(r[0]["error"]["code"], -32602);
    assert_eq!(r[0]["error"]["data"], "No session with given id");
    assert!(closed(&b).is_empty());
    // сессия жива
    assert!(call(&mut c, json!({"id": 4, "sessionId": s1, "method": "Page.getFrameTree"}))[0].get("result").is_some());
    // несуществующая — та же ошибка; без идентификаторов — своя
    let r = call(&mut c, json!({"id": 5, "method": "Target.detachFromTarget", "params": {"sessionId": "nope"}}));
    assert_eq!((r[0]["error"]["code"].as_i64(), r[0]["error"]["data"].as_str()), (Some(-32602), Some("No session with given id")));
    let r = call(&mut c, json!({"id": 6, "method": "Target.detachFromTarget", "params": {}}));
    assert_eq!(r[0]["error"]["data"], "Session id must be specified");
    // владелец отсоединяет (и по targetId — как `FindSession`)
    let r = call(&mut c, json!({"id": 7, "sessionId": b1, "method": "Target.detachFromTarget", "params": {"targetId": "A"}}));
    assert_eq!(r[0]["method"], "Target.detachedFromTarget");
    assert_eq!(r[0]["params"]["sessionId"], json!(s1));
    assert_eq!(closed(&b), [s1]);
}

#[test]
fn closed_owner_takes_its_sessions_with_it() {
    let (b, ..) = backend();
    let mut c = Connection::new(Arc::new(cfg()), b.clone());
    let b1 = sid(&call(&mut c, json!({"id": 1, "method": "Target.attachToBrowserTarget"})));
    call(&mut c, json!({"id": 2, "sessionId": b1, "method": "Target.setDiscoverTargets", "params": {"discover": true}}));
    let s1 = sid(&call(&mut c, json!({"id": 3, "sessionId": b1, "method": "Target.attachToTarget", "params": {"targetId": "A", "flatten": true}})));
    call(&mut c, json!({"id": 4, "sessionId": s1, "method": "Network.enable"}));
    let ev = TargetEvent::Page { target: "A".into(), method: "Network.requestWillBeSent".into(), params: json!({}) };
    assert_eq!(c.on_event(&ev).len(), 1);
    // корень отсоединяет браузерную сессию: её дочерняя разбирается молча, события на её sessionId не идут
    let r = call(&mut c, json!({"id": 5, "method": "Target.detachFromTarget", "params": {"sessionId": b1}}));
    assert_eq!(r.len(), 2);
    assert_eq!(r[0]["method"], "Target.detachedFromTarget");
    assert_eq!(r[0]["params"]["sessionId"], json!(b1));
    assert_eq!(closed(&b), [b1.clone(), s1.clone()]);
    assert!(c.on_event(&ev).is_empty());
    // живая цель: `Created` исчезнувшей соединение пропускает и без снятых флагов
    assert!(c.on_event(&TargetEvent::Created(target("A"))).is_empty());
    assert!(c.on_event(&TargetEvent::Destroyed("A".into())).is_empty());
    let r = call(&mut c, json!({"id": 6, "sessionId": s1, "method": "Network.enable"}));
    assert_eq!(r[0]["error"]["code"], -32001);
    assert_eq!(r[0]["sessionId"], json!(s1));
}

async fn start(b: Arc<Rec>) -> (SocketAddr, Arc<Hub>) {
    let s = Server::bind("127.0.0.1:0".parse().unwrap(), cfg(), b).await.unwrap();
    let (addr, hub) = (s.local_addr().unwrap(), s.hub());
    tokio::spawn(s.serve());
    (addr, hub)
}

fn frame(payload: &str) -> Vec<u8> {
    let p = payload.as_bytes();
    let mut f = vec![0x81];
    assert!(p.len() < 65536);
    if p.len() < 126 {
        f.push(0x80 | p.len() as u8);
    } else {
        f.push(0x80 | 126);
        f.extend((p.len() as u16).to_be_bytes());
    }
    f.extend([0, 0, 0, 0]);
    f.extend(p);
    f
}

async fn read_text(s: &mut TcpStream) -> Value {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).await.unwrap();
    let len = match h[1] {
        126 => {
            let mut l = [0u8; 2];
            s.read_exact(&mut l).await.unwrap();
            u16::from_be_bytes(l) as usize
        }
        127 => panic!("слишком длинный кадр"),
        n => n as usize,
    };
    let mut p = vec![0u8; len];
    s.read_exact(&mut p).await.unwrap();
    serde_json::from_slice(&p).unwrap()
}

async fn send(s: &mut TcpStream, v: Value) {
    s.write_all(&frame(&v.to_string())).await.unwrap();
}

async fn reply(s: &mut TcpStream, v: Value) -> Value {
    let id = v["id"].clone();
    send(s, v).await;
    loop {
        let m = read_text(s).await;
        if m["id"] == id {
            return m;
        }
    }
}

async fn connect(addr: SocketAddr) -> TcpStream {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!("GET /devtools/browser/bid HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.unwrap());
    }
    s
}

fn page_event(method: &str) -> TargetEvent {
    TargetEvent::Page { target: "A".into(), method: method.into(), params: json!({})}
}

async fn wait_started(rx: Receiver<()>) -> Receiver<()> {
    tokio::task::spawn_blocking(move || {
        rx.recv().unwrap();
        rx
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn event_arriving_during_disable_is_not_written_to_disabled_session() {
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let (b, gate, started) = backend();
        let (addr, hub) = start(b).await;
        let mut s = connect(addr).await;
        let sess = reply(&mut s, json!({"id": 1, "method": "Target.attachToTarget", "params": {"targetId": "A", "flatten": true}})).await["result"]["sessionId"].as_str().unwrap().to_string();
        reply(&mut s, json!({"id": 2, "sessionId": sess, "method": "Network.enable"})).await;
        reply(&mut s, json!({"id": 3, "sessionId": sess, "method": "Page.enable"})).await;
        send(&mut s, json!({"id": 4, "sessionId": sess, "method": "Network.disable"})).await;
        let _started = wait_started(started).await;
        // контроль: событие включённого домена той же сессии идёт сразу, значит маршрут жив
        hub.publish(None, page_event("Page.frameNavigated"));
        let m = read_text(&mut s).await;
        assert_eq!(m["method"], "Page.frameNavigated", "{m}");
        hub.publish(None, page_event("Network.requestWillBeSent"));
        // дать событию дойти до записи (его судьба решается при записи, не в конце команды)
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        gate.send(()).unwrap();
        let m = read_text(&mut s).await;
        assert_eq!(m["id"], 4, "{m}");
        hub.publish(None, page_event("Network.requestWillBeSent"));
        let m = reply(&mut s, json!({"id": 5, "method": "Browser.getVersion"})).await;
        assert!(m.get("result").is_some());
    })
    .await
    .expect("тест завис");
}

#[tokio::test]
async fn event_arriving_during_detach_is_not_written_to_detached_session() {
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let (b, gate, started) = backend();
        let (addr, hub) = start(b.clone()).await;
        let mut s = connect(addr).await;
        let sess = reply(&mut s, json!({"id": 1, "method": "Target.attachToTarget", "params": {"targetId": "A", "flatten": true}})).await["result"]["sessionId"].as_str().unwrap().to_string();
        let other = reply(&mut s, json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": "A", "flatten": true}})).await["result"]["sessionId"].as_str().unwrap().to_string();
        reply(&mut s, json!({"id": 3, "sessionId": sess, "method": "Network.enable"})).await;
        reply(&mut s, json!({"id": 4, "sessionId": other, "method": "Network.enable"})).await;
        b.block_close.store(true, Ordering::SeqCst);
        send(&mut s, json!({"id": 5, "method": "Target.detachFromTarget", "params": {"sessionId": sess}})).await;
        let _started = wait_started(started).await;
        hub.publish(None, page_event("Network.requestWillBeSent"));
        // событие уходит только оставшейся сессии
        let m = read_text(&mut s).await;
        assert_eq!((m["method"].as_str(), m["sessionId"].as_str()), (Some("Network.requestWillBeSent"), Some(other.as_str())), "{m}");
        b.block_close.store(false, Ordering::SeqCst);
        gate.send(()).unwrap();
        let m = read_text(&mut s).await;
        assert_eq!(m["method"], "Target.detachedFromTarget", "{m}");
        let m = read_text(&mut s).await;
        assert_eq!(m["id"], 5, "{m}");
    })
    .await
    .expect("тест завис");
}

#[test]
fn playwright_new_cdp_session_gets_new_session_for_already_attached_page() {
    // crBrowser.js: root `Target.setAutoAttach{waitForDebuggerOnStart:true,flatten}`, затем `newCDPSession` =
    // `attachToBrowserTarget` + `attachToTarget{targetId той же страницы, flatten}` на браузерной сессии.
    // target_handler.cc: на одну цель допустимо несколько сессий; событие уходит только вызвавшей.
    let (b, ..) = backend();
    let mut c = Connection::new(Arc::new(cfg()), b);
    let r = call(&mut c, json!({"id": 1, "method": "Target.setAutoAttach", "params": {"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}}));
    let auto: Vec<&Value> = r.iter().filter(|m| m["method"] == "Target.attachedToTarget").collect();
    assert_eq!(auto.len(), 1);
    assert!(auto[0].get("sessionId").is_none());
    assert_eq!(auto[0]["params"]["targetInfo"]["targetId"], "A");
    let root_page = auto[0]["params"]["sessionId"].as_str().unwrap().to_string();

    let r = call(&mut c, json!({"id": 2, "method": "Target.attachToBrowserTarget"}));
    // Playwright игнорирует attachedToTarget типа browser
    assert_eq!(r[0]["params"]["targetInfo"]["type"], "browser");
    let bs = sid(&r);

    let r = call(&mut c, json!({"id": 3, "sessionId": bs, "method": "Target.attachToTarget", "params": {"targetId": "A", "flatten": true}}));
    assert!(r.last().unwrap().get("error").is_none(), "{r:?}");
    let new_sid = sid(&r);
    assert_ne!(new_sid, root_page);
    let ev: Vec<&Value> = r.iter().filter(|m| m["method"] == "Target.attachedToTarget").collect();
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["sessionId"], json!(bs));
    assert_eq!(ev[0]["params"]["sessionId"], json!(new_sid));
    assert!(r.iter().all(|m| m["method"] != "Target.attachedToTarget" || m.get("sessionId").is_some()), "корень не должен получить второй attachedToTarget");

    // обе сессии работают независимо
    for (i, s) in [(4, &root_page), (5, &new_sid)] {
        let r = call(&mut c, json!({"id": i, "sessionId": s, "method": "Page.getFrameTree"}));
        assert!(r[0].get("result").is_some(), "{r:?}");
        assert_eq!(r[0]["sessionId"], json!(s));
    }
    let r = call(&mut c, json!({"id": 6, "sessionId": bs, "method": "Target.detachFromTarget", "params": {"sessionId": new_sid}}));
    assert_eq!(r[0]["method"], "Target.detachedFromTarget");
    let r = call(&mut c, json!({"id": 7, "sessionId": root_page, "method": "Page.getFrameTree"}));
    assert!(r[0].get("result").is_some(), "{r:?}");
}

/// Метод сообщения (`ответ` — без метода) и `attached` его цели.
fn seen(m: &Value) -> (&str, Option<bool>) {
    (m["method"].as_str().unwrap_or("ответ"), m["params"]["targetInfo"]["attached"].as_bool())
}

async fn expect(s: &mut TcpStream, want: &[(&str, Option<bool>)]) -> Value {
    let mut last = Value::Null;
    for w in want {
        last = read_text(s).await;
        assert_eq!(seen(&last), *w, "{last}");
    }
    last
}

/// Сессии цели считаются по всем соединениям: первая и последняя видны обоим, промежуточные — никому.
#[tokio::test]
async fn attached_state_is_shared_between_connections() {
    const CHANGED: &str = "Target.targetInfoChanged";
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let (b, ..) = backend();
        let (addr, hub) = start(b).await;
        let (mut one, mut two) = (connect(addr).await, connect(addr).await);
        for s in [&mut one, &mut two] {
            reply(s, json!({"id": 1, "method": "Target.setDiscoverTargets", "params": {"discover": true}})).await;
        }
        let attach = json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": "A", "flatten": true}});
        send(&mut one, attach.clone()).await;
        expect(&mut one, &[(CHANGED, Some(true)), ("Target.attachedToTarget", Some(true)), ("ответ", None)]).await;
        expect(&mut two, &[(CHANGED, Some(true))]).await;
        // вторая сессия — на другом соединении
        send(&mut two, attach.clone()).await;
        let sid = expect(&mut two, &[("Target.attachedToTarget", Some(true)), ("ответ", None)]).await["result"]["sessionId"].clone();
        send(&mut two, json!({"id": 3, "method": "Target.detachFromTarget", "params": {"sessionId": sid}})).await;
        expect(&mut two, &[("Target.detachedFromTarget", None), ("ответ", None)]).await;
        // смена адреса — обоим, `attached` по чужой сессии
        let (method, params) = TargetInfo { url: "http://a.test/".into(), ..target("A") }.changed();
        hub.page("A", method, params);
        for s in [&mut one, &mut two] {
            assert_eq!(expect(s, &[(CHANGED, Some(true))]).await["params"]["targetInfo"]["url"], "http://a.test/");
        }
        // оборвано соединение с последней сессией
        drop(one);
        expect(&mut two, &[(CHANGED, Some(false))]).await;
        // закрытие цели командой: ответ, отсоединение, уничтожение
        send(&mut two, attach).await;
        expect(&mut two, &[(CHANGED, Some(true)), ("Target.attachedToTarget", Some(true)), ("ответ", None)]).await;
        send(&mut two, json!({"id": 4, "method": "Target.closeTarget", "params": {"targetId": "A"}})).await;
        expect(&mut two, &[("ответ", None), (CHANGED, Some(false)), ("Target.detachedFromTarget", None), ("Target.targetDestroyed", None)]).await;
    })
    .await
    .expect("тест завис");
}

/// `autoAttach: false` отсоединяет сессии, присоединённые этой командой, раньше ответа; `attachToTarget` — остаётся
/// (`TargetHandler::SetAutoAttachInternal`, `target_handler.cc:899`).
#[test]
fn auto_attach_off_detaches_only_its_sessions() {
    let (b, ..) = backend();
    let mut c = Connection::new(Arc::new(cfg()), b.clone());
    let auto = |id: i64, on: bool| json!({"id": id, "method": "Target.setAutoAttach", "params": {"autoAttach": on, "waitForDebuggerOnStart": on, "flatten": true}});
    let r = call(&mut c, auto(1, true));
    let own = r[0]["params"]["sessionId"].as_str().unwrap().to_string();
    let by_hand = sid(&call(&mut c, json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": "A", "flatten": true}})));
    let r = call(&mut c, auto(3, false));
    assert_eq!(r.iter().map(|m| seen(m).0).collect::<Vec<_>>(), ["Target.detachedFromTarget", "ответ"], "{r:?}");
    assert_eq!(r[0]["params"]["sessionId"], json!(own));
    assert_eq!(closed(&b), [own]);
    assert!(call(&mut c, json!({"id": 4, "sessionId": by_hand, "method": "Page.getFrameTree"}))[0].get("result").is_some());
    assert_eq!(call(&mut c, auto(5, false)).len(), 1);
    // Снова включённое присоединяет цель заново.
    call(&mut c, json!({"id": 6, "method": "Target.detachFromTarget", "params": {"sessionId": by_hand}}));
    assert_eq!(call(&mut c, auto(7, true))[0]["method"], "Target.attachedToTarget");
}

/// `Hub::announce` ждёт соединение с `waitForDebuggerOnStart` — до присоединения его сессии, прочих не ждёт. Рабочий поток
/// здесь один: пока тест не уступил его, соединение события не видело.
#[tokio::test]
async fn announcement_waits_only_for_pausing_connections() {
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let (b, ..) = backend();
        let (addr, hub) = start(b.clone()).await;
        let mut s = connect(addr).await;
        let log = || b.pauses.lock().unwrap().clone();
        let announce = |id: &str| {
            b.targets.lock().unwrap().push(target(id));
            hub.announce(target(id), Arc::new(Told(b.pauses.clone())));
        };
        for (i, (on, wait)) in [(false, false), (true, false), (false, true)].into_iter().enumerate() {
            reply(&mut s, json!({"id": i, "method": "Target.setAutoAttach", "params": {"autoAttach": on, "waitForDebuggerOnStart": wait, "flatten": true}})).await;
            announce(&format!("N{i}"));
            assert_eq!(log(), ["узнали"], "autoAttach {on}, wait {wait}");
            b.pauses.lock().unwrap().clear();
        }
        reply(&mut s, json!({"id": 10, "method": "Target.setAutoAttach", "params": {"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}})).await;
        announce("P");
        assert!(log().is_empty(), "{:?}", log());
        loop {
            let m = read_text(&mut s).await;
            if m["method"] == "Target.attachedToTarget" && m["params"]["targetInfo"]["targetId"] == "P" {
                assert_eq!(m["params"]["waitingForDebugger"], true, "{m}");
                break;
            }
        }
        assert_eq!(log(), ["пауза P", "узнали"]);
        // Закрытого соединения не ждут.
        drop(s);
        announce("Q");
        while log().last().is_none_or(|l| l != "узнали") || log().len() < 3 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("тест завис");
}
