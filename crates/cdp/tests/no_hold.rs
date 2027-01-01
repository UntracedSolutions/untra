//! Долгая команда не копит готовые события до ответа: они уходят клиенту сразу.
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use untra_cdp::{Backend, CdpError, Config, Hub, Server, TargetEvent, TargetInfo};

struct Slow {
    targets: Mutex<Vec<TargetInfo>>,
    gate: Mutex<Receiver<()>>,
    started: Mutex<Sender<()>>,
    /// Блокировать и `X.enable` (команда, меняющая состояние сессии).
    block_enable: AtomicBool,
}

impl Backend for Slow {
    fn targets(&self) -> Vec<TargetInfo> {
        self.targets.lock().unwrap().clone()
    }
    fn create_page(&self, _: &str, _: Option<&str>) -> Result<TargetInfo, String> {
        Err("нет".into())
    }
    fn close_page(&self, _: &str) -> bool {
        false
    }
    fn page_command(&self, target: &str, method: &str, _: &Value) -> Result<Value, CdpError> {
        if method == "Slow.wait" || (method.ends_with(".enable") && self.block_enable.load(Ordering::SeqCst)) {
            self.started.lock().unwrap().send(()).unwrap();
            self.gate.lock().unwrap().recv().unwrap();
        }
        Ok(json!({"target": target}))
    }
}

fn target(id: &str) -> TargetInfo {
    TargetInfo { id: id.into(), kind: "page".into(), title: String::new(), url: "about:blank".into(), can_access_opener: false, opener_id: None, browser_context_id: None }
}

fn frame(payload: &str) -> Vec<u8> {
    let mask = [9u8, 8, 7, 6];
    let p = payload.as_bytes();
    assert!(p.len() < 126);
    let mut f = vec![0x81, 0x80 | p.len() as u8];
    f.extend_from_slice(&mask);
    f.extend(p.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    f
}

async fn read_text(s: &mut TcpStream) -> Value {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).await.unwrap();
    let len = if h[1] == 126 {
        let mut l = [0u8; 2];
        s.read_exact(&mut l).await.unwrap();
        u16::from_be_bytes(l) as usize
    } else {
        h[1] as usize
    };
    let mut p = vec![0u8; len];
    s.read_exact(&mut p).await.unwrap();
    serde_json::from_slice(&p).unwrap()
}

async fn send(s: &mut TcpStream, v: Value) {
    s.write_all(&frame(&v.to_string())).await.unwrap();
}

async fn start(gate: Receiver<()>, started: Sender<()>) -> (SocketAddr, Arc<Hub>, Arc<Slow>) {
    let b = Arc::new(Slow { targets: Mutex::new(vec![target("A"), target("B")]), gate: Mutex::new(gate), started: Mutex::new(started), block_enable: AtomicBool::new(false) });
    let cfg = Config {
        product: "Chrome/157.0.8103.78".into(),
        user_agent: "UA".into(),
        file_path_style: "posix".into(),
        v8_version: "15.7.1".into(),
        webkit_version: "537.36 (@abc)".into(),
        revision: "@abc".into(),
        browser_id: "bid".into(),
        browser_context_id: "CTX".into(),
    };
    let s = Server::bind("127.0.0.1:0".parse().unwrap(), cfg, b.clone()).await.unwrap();
    let (addr, hub) = (s.local_addr().unwrap(), s.hub());
    tokio::spawn(s.serve());
    (addr, hub, b)
}

fn page_event(target: &str, method: &str) -> TargetEvent {
    TargetEvent::Page { target: target.into(), method: method.into(), params: json!({})}
}

#[tokio::test]
async fn long_command_does_not_hold_ready_events() {
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let (gate_tx, gate_rx) = channel();
        let (st_tx, st_rx) = channel();
        let (addr, hub, b) = start(gate_rx, st_tx).await;
        let mut s = TcpStream::connect(addr).await.unwrap();
        let req = format!("GET /devtools/browser/bid HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n");
        s.write_all(req.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(s.read_u8().await.unwrap());
        }
        let mut sessions = Vec::new();
        for (i, t) in ["A", "B"].iter().enumerate() {
            send(&mut s, json!({"id": i, "method": "Target.attachToTarget", "params": {"targetId": t, "flatten": true}})).await;
            loop {
                let v = read_text(&mut s).await;
                if v["id"] == i {
                    sessions.push(v["result"]["sessionId"].as_str().unwrap().to_string());
                    break;
                }
            }
        }
        for (i, sid) in sessions.iter().enumerate() {
            send(&mut s, json!({"id": 10 + i, "sessionId": sid, "method": "Network.enable"})).await;
            assert_eq!(read_text(&mut s).await["id"], 10 + i);
        }
        send(&mut s, json!({"id": 20, "method": "Target.setDiscoverTargets", "params": {"discover": true}})).await;
        loop {
            if read_text(&mut s).await["id"] == 20 {
                break;
            }
        }
        // Долгая команда цели A.
        send(&mut s, json!({"id": 100, "sessionId": sessions[0], "method": "Slow.wait"})).await;
        tokio::task::spawn_blocking(move || st_rx.recv().unwrap()).await.unwrap();
        hub.publish(None, page_event("B", "Network.requestWillBeSent"));
        hub.publish(None, page_event("A", "Network.responseReceived"));
        // Уровня браузера — откладывается до ответа.
        b.targets.lock().unwrap().push(target("C"));
        hub.publish(None, TargetEvent::Created(target("C")));
        let b = read_text(&mut s).await;
        let a = read_text(&mut s).await;
        assert_eq!((b["method"].as_str(), b["sessionId"].as_str()), (Some("Network.requestWillBeSent"), Some(sessions[1].as_str())));
        assert_eq!((a["method"].as_str(), a["sessionId"].as_str()), (Some("Network.responseReceived"), Some(sessions[0].as_str())));
        gate_tx.send(()).unwrap();
        let rest = [read_text(&mut s).await, read_text(&mut s).await];
        let order: Vec<Option<&str>> = rest.iter().map(|v| v["method"].as_str()).collect();
        assert_eq!(order, [Some("Target.targetCreated"), None], "{rest:?}");
        assert_eq!(rest[1]["id"], 100);
    })
    .await
    .expect("тест завис");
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

async fn call(s: &mut TcpStream, v: Value) -> Value {
    let id = v["id"].clone();
    send(s, v).await;
    loop {
        let r = read_text(s).await;
        if r["id"] == id {
            return r;
        }
    }
}

async fn attach(s: &mut TcpStream, id: i64, t: &str) -> String {
    call(s, json!({"id": id, "method": "Target.attachToTarget", "params": {"targetId": t, "flatten": true}})).await["result"]["sessionId"].as_str().unwrap().to_string()
}

async fn blocked_command(s: &mut TcpStream, st_rx: Receiver<()>, v: Value) {
    send(s, v).await;
    tokio::task::spawn_blocking(move || st_rx.recv().unwrap()).await.unwrap();
}

#[tokio::test]
async fn event_after_created_of_same_target_waits_for_reply() {
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let (gate_tx, gate_rx) = channel();
        let (st_tx, st_rx) = channel();
        let (addr, hub, b) = start(gate_rx, st_tx).await;
        // Цель появляется в `targets()` раньше своего `Created`: к ней уже присоединились.
        b.targets.lock().unwrap().retain(|t| t.id != "A");
        let mut s = connect(addr).await;
        call(&mut s, json!({"id": 3, "method": "Target.setDiscoverTargets", "params": {"discover": true}})).await;
        b.targets.lock().unwrap().push(target("A"));
        let a = attach(&mut s, 1, "A").await;
        call(&mut s, json!({"id": 2, "sessionId": a, "method": "Network.enable"})).await;
        blocked_command(&mut s, st_rx, json!({"id": 100, "sessionId": a, "method": "Slow.wait"})).await;
        hub.publish(None, TargetEvent::Created(target("A")));
        hub.publish(None, page_event("A", "Network.responseReceived"));
        gate_tx.send(()).unwrap();
        let got: Vec<Value> = vec![read_text(&mut s).await, read_text(&mut s).await, read_text(&mut s).await];
        let order: Vec<Option<&str>> = got.iter().map(|v| v["method"].as_str()).collect();
        assert_eq!(order, [Some("Target.targetCreated"), Some("Network.responseReceived"), None], "{got:?}");
        assert_eq!(got[2]["id"], 100);
    })
    .await
    .expect("тест завис");
}

#[tokio::test]
async fn event_without_addressee_is_kept_when_command_enables_domain() {
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let (gate_tx, gate_rx) = channel();
        let (st_tx, st_rx) = channel();
        let (addr, hub, backend) = start(gate_rx, st_tx).await;
        let mut s = connect(addr).await;
        let a = attach(&mut s, 1, "A").await;
        backend.block_enable.store(true, Ordering::SeqCst);
        blocked_command(&mut s, st_rx, json!({"id": 100, "sessionId": a, "method": "Network.enable"})).await;
        hub.publish(None, page_event("A", "Network.requestWillBeSent"));
        gate_tx.send(()).unwrap();
        let ev = read_text(&mut s).await;
        assert_eq!((ev["method"].as_str(), ev["sessionId"].as_str()), (Some("Network.requestWillBeSent"), Some(a.as_str())));
        assert_eq!(read_text(&mut s).await["id"], 100);
    })
    .await
    .expect("тест завис");
}

#[tokio::test]
async fn second_session_enabling_domain_during_command_gets_event_once_each() {
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let (gate_tx, gate_rx) = channel();
        let (st_tx, st_rx) = channel();
        let (addr, hub, backend) = start(gate_rx, st_tx).await;
        let mut s = connect(addr).await;
        let a1 = attach(&mut s, 1, "A").await;
        let a2 = attach(&mut s, 2, "A").await;
        call(&mut s, json!({"id": 3, "sessionId": a1, "method": "Network.enable"})).await;
        backend.block_enable.store(true, Ordering::SeqCst);
        blocked_command(&mut s, st_rx, json!({"id": 100, "sessionId": a2, "method": "Network.enable"})).await;
        hub.publish(None, page_event("A", "Network.requestWillBeSent"));
        gate_tx.send(()).unwrap();
        let got = [read_text(&mut s).await, read_text(&mut s).await, read_text(&mut s).await];
        let mut sessions: Vec<&str> = got[..2].iter().map(|v| v["sessionId"].as_str().unwrap()).collect();
        sessions.sort_unstable();
        let mut want = vec![a1.as_str(), a2.as_str()];
        want.sort_unstable();
        assert_eq!(sessions, want, "{got:?}");
        assert_eq!(got[2]["id"], 100);
    })
    .await
    .expect("тест завис");
}
