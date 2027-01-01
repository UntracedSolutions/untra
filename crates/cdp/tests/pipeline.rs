//! Конвейер команд одного соединения (`DevToolsSession::DispatchProtocolMessage`,
//! `content/browser/devtools/devtools_session.cc:287-377`): команда принимается сразу, не дожидаясь ответов
//! предыдущих; команды одной сессии цели исполняются по порядку (`FallThrough`/`DispatchToAgent`, :428-461, :490-517);
//! `Fetch.*` обрабатывает браузер (`fetch_handler.cc:427-437`) — мимо очереди сессии; разные сессии — независимо.
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use untra_cdp::{Backend, CdpError, Config, Hub, PageReply, Server, TargetEvent, TargetInfo};

/// `*.wait` и `Fetch.enable` ждут ворот; каждая команда пишет в журнал «начата»/«кончена».
struct Gated {
    gate: Mutex<Receiver<()>>,
    /// Очередь к воротам в порядке `started`: сколько встало и сколько прошло.
    line: (Mutex<(u32, u32)>, Condvar),
    started: Mutex<Sender<()>>,
    log: Mutex<Vec<String>>,
    hub: OnceLock<Arc<Hub>>,
    /// Номера команд `Later.*` по порядку.
    tokens: Mutex<Vec<u64>>,
    /// Ключи сессий: открытые, приславшие `Later.*` и закрытые.
    opened: Mutex<Vec<String>>,
    callers: Mutex<Vec<String>>,
    closed: Mutex<Vec<String>>,
    /// Пришедшая `Stop.now`: живо, пока она ждёт очереди.
    arrived: Mutex<Option<std::sync::Weak<dyn std::any::Any + Send + Sync>>>,
}

/// Страница, продолжающая работу по ответу: при `drop` публикует событие цели A.
struct Resume(Arc<Hub>);

impl Drop for Resume {
    fn drop(&mut self) {
        self.0.publish(None, TargetEvent::Page { target: "A".into(), method: "Input.next".into(), params: json!({}) });
    }
}

impl Backend for Gated {
    fn targets(&self) -> Vec<TargetInfo> {
        vec![target("A"), target("B")]
    }
    fn create_page(&self, _: &str, _: Option<&str>) -> Result<TargetInfo, String> {
        Err("нет".into())
    }
    fn close_page(&self, _: &str) -> bool {
        false
    }
    fn page_command(&self, target: &str, method: &str, _: &Value) -> Result<Value, CdpError> {
        self.log.lock().unwrap().push(format!("{target} {method}"));
        if method.ends_with(".wait") || method == "Fetch.enable" {
            let (line, moved) = &self.line;
            let mut at = line.lock().unwrap();
            let mine = at.0;
            at.0 += 1;
            self.started.lock().unwrap().send(()).unwrap();
            drop(moved.wait_while(at, |at| at.1 != mine).unwrap());
            // Упавший тест ворота уже бросил: команда кончается, иначе его среда ждала бы её вечно.
            let _ = self.gate.lock().unwrap().recv();
            line.lock().unwrap().1 += 1;
            moved.notify_all();
        }
        self.log.lock().unwrap().push(format!("{target} {method} done"));
        Ok(json!({}))
    }
    fn browser_command(&self, method: &str, p: &Value) -> Result<Value, CdpError> {
        self.page_command("browser", method, p)
    }
    /// `Later.answer` на приход публикует событие, которого сессии не ждут, и ответ первой `Later.*`.
    fn page_command_arrived(&self, _: &str, method: &str, _: &Value) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
        if method == "Later.answer" {
            let hub = self.hub.get().unwrap();
            hub.publish(None, TargetEvent::Page { target: "A".into(), method: "Log.entryAdded".into(), params: json!({}) });
            hub.publish(None, TargetEvent::Reply { target: "A".into(), token: self.tokens.lock().unwrap()[0], result: Ok(json!({"n": 1})) });
        }
        let waiting: Arc<dyn std::any::Any + Send + Sync> = Arc::new(());
        matches!(method, "Stop.now" | "Stop.old").then(|| {
            *self.arrived.lock().unwrap() = Some(Arc::downgrade(&waiting));
            waiting
        })
    }
    fn page_command_starts(&self, _: &str, _: &str, method: &str, _: &Value, _: Arc<dyn std::any::Any + Send + Sync>) -> bool {
        method != "Stop.old"
    }
    fn marks_enable(&self, method: &str) -> bool {
        method == "Mark.enable"
    }
    fn page_session_command(&self, target: &str, method: &str, p: &Value) -> Result<PageReply, CdpError> {
        // Навигация: фиксация и `load` — после ответа.
        let after = if method == "Page.navigate.wait" { vec![("Page.frameNavigated".into(), json!({})), ("Page.loadEventFired".into(), json!({}))] } else { Vec::new() };
        let until_sent = method.starts_with("Slow.resume").then(|| Arc::new(Resume(self.hub.get().unwrap().clone())) as _);
        Ok(PageReply { result: self.page_command(target, method, p)?, after, until_sent, ..Default::default() })
    }
    /// `Later.*` откладывают ответ; `Later.now` публикует его до своего конца. `Mark.enable` ждёт ворот и отмечает включение.
    fn page_session_command_later(&self, session: &str, target: &str, method: &str, p: &Value, token: u64) -> Result<PageReply, CdpError> {
        if method == "Mark.enable" {
            self.page_command(target, "Mark.wait", p)?;
            let hub = self.hub.get().unwrap();
            hub.publish(None, TargetEvent::Enabled { target: target.into(), token, method: method.into(), events: vec![("Mark.old".into(), json!({}))] });
            hub.publish(None, TargetEvent::Page { target: target.into(), method: "Mark.live".into(), params: json!({}) });
            return Ok(PageReply { result: json!({}), ..Default::default() });
        }
        if !method.starts_with("Later.") {
            return self.page_session_command_in(session, target, method, p);
        }
        self.tokens.lock().unwrap().push(token);
        self.callers.lock().unwrap().push(session.into());
        if method == "Later.now" {
            self.hub.get().unwrap().publish(None, TargetEvent::Reply { target: target.into(), token, result: Ok(json!({})) });
        }
        Ok(PageReply { later: true, ..Default::default() })
    }
    fn session_opened(&self, session: &str, _: &str) {
        self.opened.lock().unwrap().push(session.into());
    }
    fn session_closed(&self, session: &str, _: &str) {
        self.closed.lock().unwrap().push(session.into());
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
    } else if h[1] == 127 {
        s.read_u64().await.unwrap() as usize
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

async fn start() -> (SocketAddr, Arc<Gated>, Sender<()>, Receiver<()>) {
    let (gate_tx, gate_rx) = channel();
    let (st_tx, st_rx) = channel();
    let b = Arc::new(Gated { gate: Mutex::new(gate_rx), line: Default::default(), started: Mutex::new(st_tx), log: Mutex::new(Vec::new()), hub: OnceLock::new(), tokens: Mutex::default(), opened: Mutex::default(), callers: Mutex::default(), closed: Mutex::default(), arrived: Mutex::default() });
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
    let addr = s.local_addr().unwrap();
    b.hub.set(s.hub()).ok();
    tokio::spawn(s.serve());
    (addr, b, gate_tx, st_rx)
}

async fn connect(addr: SocketAddr, path: &str) -> TcpStream {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.unwrap());
    }
    assert!(head.starts_with(b"HTTP/1.1 101"), "{}", String::from_utf8_lossy(&head));
    s
}

/// Следующий ответ (события пропускаются).
async fn reply(s: &mut TcpStream) -> Value {
    loop {
        let v = read_text(s).await;
        if v.get("id").is_some() {
            return v;
        }
    }
}

async fn attach(s: &mut TcpStream, id: i64, t: &str) -> String {
    send(s, json!({"id": id, "method": "Target.attachToTarget", "params": {"targetId": t, "flatten": true}})).await;
    let r = reply(s).await;
    assert_eq!(r["id"], id, "{r:?}");
    r["result"]["sessionId"].as_str().unwrap().to_string()
}

/// Ждать, пока бэкенд начнёт `Slow.wait`.
async fn wait_started(st_rx: Receiver<()>) -> Receiver<()> {
    tokio::task::spawn_blocking(move || {
        st_rx.recv().unwrap();
        st_rx
    })
    .await
    .unwrap()
}

async fn guarded(f: impl std::future::Future<Output = ()>) {
    tokio::time::timeout(Duration::from_secs(60), f).await.expect("тест завис");
}

#[tokio::test]
async fn fetch_command_answers_while_session_command_runs() {
    guarded(async {
        let (addr, _, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        send(&mut s, json!({"id": 100, "sessionId": a, "method": "Slow.wait"})).await;
        let _st = wait_started(st).await;
        send(&mut s, json!({"id": 101, "sessionId": a, "method": "Fetch.continueRequest", "params": {"requestId": "r1"}})).await;
        let r = reply(&mut s).await;
        assert_eq!((r["id"].as_i64(), r["sessionId"].as_str()), (Some(101), Some(a.as_str())), "{r:?}");
        gate.send(()).unwrap();
        assert_eq!(reply(&mut s).await["id"], 100);
    })
    .await;
}

/// О команде, вставшей в очередь сессии, бэкенд узнаёт сразу; отметка живёт до её начала.
#[tokio::test]
async fn backend_hears_of_a_waiting_command() {
    guarded(async {
        let (addr, b, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        send(&mut s, json!({"id": 100, "sessionId": a, "method": "Slow.wait"})).await;
        let _st = wait_started(st).await;
        send(&mut s, json!({"id": 101, "sessionId": a, "method": "Stop.now"})).await;
        // Ответ на следующую команду значит, что 101 уже принята.
        send(&mut s, json!({"id": 102, "sessionId": a, "method": "Fetch.continueRequest", "params": {"requestId": "r1"}})).await;
        assert_eq!(reply(&mut s).await["id"], 102);
        let waiting = b.arrived.lock().unwrap().clone().expect("бэкенд не узнал о команде");
        assert!(waiting.upgrade().is_some());
        assert!(!b.log.lock().unwrap().iter().any(|l| l.contains("Stop.now")));
        gate.send(()).unwrap();
        assert_eq!(reply(&mut s).await["id"], 100);
        assert_eq!(reply(&mut s).await["id"], 101);
        assert!(waiting.upgrade().is_none());
    })
    .await;
}

#[tokio::test]
async fn commands_of_one_session_run_in_order() {
    guarded(async {
        let (addr, b, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        send(&mut s, json!({"id": 100, "sessionId": a, "method": "Slow.wait"})).await;
        let _st = wait_started(st).await;
        send(&mut s, json!({"id": 101, "sessionId": a, "method": "Runtime.evaluate", "params": {"expression": "1"}})).await;
        // Ответ на следующую команду значит, что 101 уже принята: она стоит за 100, а не исполняется.
        send(&mut s, json!({"id": 102, "sessionId": a, "method": "Fetch.continueRequest", "params": {"requestId": "r1"}})).await;
        assert_eq!(reply(&mut s).await["id"], 102);
        assert!(!b.log.lock().unwrap().iter().any(|l| l.contains("Runtime.evaluate")), "{:?}", b.log.lock().unwrap());
        gate.send(()).unwrap();
        assert_eq!(reply(&mut s).await["id"], 100);
        assert_eq!(reply(&mut s).await["id"], 101);
        let log = b.log.lock().unwrap().clone();
        let at = |l: &str| log.iter().position(|x| x == l).unwrap();
        assert!(at("A Slow.wait done") < at("A Runtime.evaluate"), "{log:?}");
    })
    .await;
}

#[tokio::test]
async fn sessions_of_one_connection_run_independently() {
    guarded(async {
        let (addr, _, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        let b = attach(&mut s, 2, "B").await;
        send(&mut s, json!({"id": 100, "sessionId": a, "method": "Slow.wait"})).await;
        let _st = wait_started(st).await;
        send(&mut s, json!({"id": 101, "sessionId": b, "method": "Runtime.evaluate", "params": {"expression": "1"}})).await;
        let r = reply(&mut s).await;
        assert_eq!((r["id"].as_i64(), r["sessionId"].as_str()), (Some(101), Some(b.as_str())), "{r:?}");
        // Браузерная команда тоже не ждёт команду сессии цели.
        send(&mut s, json!({"id": 102, "method": "Target.getTargets"})).await;
        assert_eq!(reply(&mut s).await["id"], 102);
        gate.send(()).unwrap();
        assert_eq!(reply(&mut s).await["id"], 100);
    })
    .await;
}

#[tokio::test]
async fn page_endpoint_answers_fetch_while_command_runs() {
    guarded(async {
        let (addr, _, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/page/A").await;
        send(&mut s, json!({"id": 1, "method": "Slow.wait"})).await;
        let _st = wait_started(st).await;
        send(&mut s, json!({"id": 2, "method": "Fetch.failRequest", "params": {"requestId": "r1", "errorReason": "Aborted"}})).await;
        let r = reply(&mut s).await;
        assert_eq!(r["id"], 2, "{r:?}");
        assert!(r.get("sessionId").is_none(), "{r:?}");
        gate.send(()).unwrap();
        assert_eq!(reply(&mut s).await["id"], 1);
    })
    .await;
}

#[tokio::test]
async fn fetch_commands_keep_their_order_apart_from_session_queue() {
    guarded(async {
        let (addr, b, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        let bs = attach(&mut s, 2, "B").await;
        send(&mut s, json!({"id": 100, "sessionId": a, "method": "Fetch.wait"})).await;
        let _st = wait_started(st).await;
        send(&mut s, json!({"id": 101, "sessionId": a, "method": "Fetch.continueRequest", "params": {"requestId": "r1"}})).await;
        // Ответ другой сессии: соединение разобрало все предыдущие сообщения (команда той же сессии ждала бы `Fetch.*`).
        send(&mut s, json!({"id": 102, "sessionId": bs, "method": "Runtime.evaluate", "params": {"expression": "1"}})).await;
        assert_eq!(reply(&mut s).await["id"], 102);
        assert!(!b.log.lock().unwrap().iter().any(|l| l.contains("Fetch.continueRequest")), "{:?}", b.log.lock().unwrap());
        gate.send(()).unwrap();
        assert_eq!(reply(&mut s).await["id"], 100);
        assert_eq!(reply(&mut s).await["id"], 101);
    })
    .await;
}

#[tokio::test]
async fn io_method_is_not_queued_behind_session_command() {
    guarded(async {
        let (addr, _, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        send(&mut s, json!({"id": 100, "sessionId": a, "method": "Slow.wait"})).await;
        let _st = wait_started(st).await;
        send(&mut s, json!({"id": 101, "sessionId": a, "method": "Runtime.terminateExecution"})).await;
        assert_eq!(reply(&mut s).await["id"], 101);
        gate.send(()).unwrap();
        assert_eq!(reply(&mut s).await["id"], 100);
    })
    .await;
}

/// Команда сессии, пришедшая после `Fetch.*` той же сессии, начинается только после её конца: перехват включён
/// к началу навигации.
#[tokio::test]
async fn command_after_fetch_waits_for_it() {
    guarded(async {
        let (addr, b, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        let bs = attach(&mut s, 2, "B").await;
        send(&mut s, json!({"id": 100, "sessionId": a, "method": "Fetch.enable"})).await;
        send(&mut s, json!({"id": 101, "sessionId": a, "method": "Page.navigate", "params": {"url": "http://x/"}})).await;
        let _st = wait_started(st).await;
        // Ответ другой сессии: соединение разобрало все предыдущие сообщения.
        send(&mut s, json!({"id": 102, "sessionId": bs, "method": "Runtime.evaluate", "params": {"expression": "1"}})).await;
        assert_eq!(reply(&mut s).await["id"], 102);
        assert!(!b.log.lock().unwrap().iter().any(|l| l == "A Page.navigate"), "{:?}", b.log.lock().unwrap());
        gate.send(()).unwrap();
        assert_eq!(reply(&mut s).await["id"], 100);
        assert_eq!(reply(&mut s).await["id"], 101);
        let log = b.log.lock().unwrap().clone();
        let at = |m: &str| log.iter().position(|l| l == m).unwrap();
        assert!(at("A Fetch.enable done") < at("A Page.navigate"), "{log:?}");
    })
    .await;
}

/// `Fetch.*`, пришедшая во время долгой команды сессии, её не ждёт, а следующая за ней команда ждёт обеих.
#[tokio::test]
async fn fetch_during_long_command_does_not_wait_for_it() {
    guarded(async {
        let (addr, b, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        send(&mut s, json!({"id": 100, "sessionId": a, "method": "Slow.wait"})).await;
        let st = wait_started(st).await;
        send(&mut s, json!({"id": 101, "sessionId": a, "method": "Fetch.enable"})).await;
        let _st = wait_started(st).await;
        send(&mut s, json!({"id": 102, "sessionId": a, "method": "Runtime.evaluate", "params": {"expression": "1"}})).await;
        gate.send(()).unwrap();
        gate.send(()).unwrap();
        let mut ids = vec![reply(&mut s).await["id"].as_i64().unwrap()];
        ids.push(reply(&mut s).await["id"].as_i64().unwrap());
        ids.sort();
        assert_eq!(ids, [100, 101]);
        assert_eq!(reply(&mut s).await["id"], 102);
        let log = b.log.lock().unwrap().clone();
        let at = |m: &str| log.iter().position(|l| l == m).unwrap();
        assert!(at("A Fetch.enable done") < at("A Runtime.evaluate"), "{log:?}");
        assert!(at("A Slow.wait done") < at("A Runtime.evaluate"), "{log:?}");
    })
    .await;
}

/// `PageReply::until_sent`: сделанное страницей по ответу приходит после самого ответа.
#[tokio::test]
async fn page_resumes_after_reply_is_written() {
    guarded(async {
        let (addr, _, _gate, _st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        for id in 100..120 {
            send(&mut s, json!({"id": id, "sessionId": a, "method": "Slow.resume"})).await;
            let first = read_text(&mut s).await;
            assert_eq!(first["id"], id, "{first:?}");
            assert_eq!(read_text(&mut s).await["method"], "Input.next");
        }
    })
    .await;
}

/// Отложенный ответ (`DevToolsSession::pending_messages_`): команда не держит следующие той же сессии, ответ уходит на своём
/// месте среди событий и только приславшему соединению.
#[tokio::test]
async fn deferred_reply_frees_the_session() {
    guarded(async {
        let (addr, b, ..) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let mut other = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        let o = attach(&mut other, 1, "A").await;
        send(&mut s, json!({"id": 100, "sessionId": a, "method": "Later.go"})).await;
        send(&mut s, json!({"id": 101, "sessionId": a, "method": "Runtime.evaluate"})).await;
        assert_eq!(reply(&mut s).await["id"], 101);
        send(&mut other, json!({"id": 200, "sessionId": o, "method": "Later.go"})).await;
        send(&mut other, json!({"id": 201, "sessionId": o, "method": "Runtime.evaluate"})).await;
        assert_eq!(reply(&mut other).await["id"], 201);
        let hub = b.hub.get().unwrap();
        let tokens = b.tokens.lock().unwrap().clone();
        let event = |m: &str| hub.publish(None, TargetEvent::Page { target: "A".into(), method: m.into(), params: json!({}) });
        event("Input.before");
        hub.publish(None, TargetEvent::Reply { target: "A".into(), token: tokens[0], result: Ok(json!({"n": 1})) });
        event("Input.after");
        assert_eq!(read_text(&mut s).await["method"], "Input.before");
        assert_eq!(read_text(&mut s).await, json!({"id": 100, "sessionId": a, "result": {"n": 1}}));
        assert_eq!(read_text(&mut s).await["method"], "Input.after");
        assert_eq!(read_text(&mut other).await["method"], "Input.before");
        assert_eq!(read_text(&mut other).await["method"], "Input.after");
        hub.publish(None, TargetEvent::Reply { target: "A".into(), token: tokens[1], result: Err(CdpError::server("no")) });
        assert_eq!(read_text(&mut other).await["error"]["message"], "no");
    })
    .await;
}

/// Исход раньше конца самой команды — один ответ; отсоединённой сессии ответа нет; гибель страницы — `Target crashed`
/// и для команды, отложенной уже после неё.
#[tokio::test]
async fn deferred_reply_ends_once() {
    guarded(async {
        let (addr, b, ..) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        let gone = attach(&mut s, 2, "A").await;
        send(&mut s, json!({"id": 100, "sessionId": a, "method": "Later.now"})).await;
        send(&mut s, json!({"id": 101, "sessionId": a, "method": "Runtime.evaluate"})).await;
        assert_eq!(reply(&mut s).await["id"], 100);
        assert_eq!(reply(&mut s).await["id"], 101);
        send(&mut s, json!({"id": 102, "sessionId": gone, "method": "Later.go"})).await;
        send(&mut s, json!({"id": 103, "sessionId": gone, "method": "Runtime.evaluate"})).await;
        assert_eq!(reply(&mut s).await["id"], 103);
        send(&mut s, json!({"id": 104, "method": "Target.detachFromTarget", "params": {"sessionId": gone}})).await;
        assert_eq!(reply(&mut s).await["id"], 104);
        let hub = b.hub.get().unwrap();
        let token = *b.tokens.lock().unwrap().last().unwrap();
        hub.publish(None, TargetEvent::Reply { target: "A".into(), token, result: Ok(json!({})) });
        send(&mut s, json!({"id": 105, "sessionId": a, "method": "Later.go"})).await;
        send(&mut s, json!({"id": 106, "sessionId": a, "method": "Runtime.evaluate"})).await;
        assert_eq!(reply(&mut s).await["id"], 106);
        hub.publish(None, TargetEvent::Crashed("A".into()));
        assert_eq!(reply(&mut s).await, json!({"id": 105, "sessionId": a, "error": {"code": -32000, "message": "Target crashed"}}));
        send(&mut s, json!({"id": 107, "sessionId": a, "method": "Later.go"})).await;
        assert_eq!(reply(&mut s).await["error"]["message"], "Target crashed");
    })
    .await;
}

/// Прямые соединения `/devtools/page/<id>` одной цели — разные сессии `Backend`: закрытие одного не касается другого,
/// адресное событие идёт только своему; `sessionId` клиенту не пишется.
#[tokio::test]
async fn page_connections_are_separate_sessions() {
    guarded(async {
        let (addr, b, ..) = start().await;
        let mut one = connect(addr, "/devtools/page/A").await;
        let mut two = connect(addr, "/devtools/page/A").await;
        for (s, id) in [(&mut one, 100), (&mut two, 200)] {
            send(s, json!({"id": id, "method": "Later.go"})).await;
            send(s, json!({"id": id + 1, "method": "Runtime.evaluate"})).await;
            assert_eq!(reply(s).await, json!({"id": id + 1, "result": {}}));
        }
        let keys = b.callers.lock().unwrap().clone();
        assert_ne!(keys[0], keys[1]);
        assert_eq!(*b.opened.lock().unwrap(), keys);
        let hub = b.hub.get().unwrap();
        hub.publish(None, TargetEvent::Page { target: "A".into(), method: "Runtime.bindingCalled".into(), params: json!({"untraSession": keys[1], "name": "f"}) });
        hub.publish(None, TargetEvent::Page { target: "A".into(), method: "Input.both".into(), params: json!({}) });
        assert_eq!(read_text(&mut one).await, json!({"method": "Input.both", "params": {}}));
        assert_eq!(read_text(&mut two).await, json!({"method": "Runtime.bindingCalled", "params": {"name": "f"}}));
        assert_eq!(read_text(&mut two).await, json!({"method": "Input.both", "params": {}}));
        drop(one);
        while b.closed.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(*b.closed.lock().unwrap(), keys[..1]);
        let token = b.tokens.lock().unwrap()[1];
        hub.publish(None, TargetEvent::Reply { target: "A".into(), token, result: Ok(json!({"n": 2})) });
        assert_eq!(read_text(&mut two).await, json!({"id": 200, "result": {"n": 2}}));
    })
    .await;
}

/// Предел отложенного за время команды — для событий: ответ на команду уходит и сверх него, соединение живо.
#[tokio::test]
async fn deferred_reply_survives_held_overflow() {
    guarded(async {
        let (addr, b, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        send(&mut s, json!({"id": 100, "sessionId": a, "method": "Later.go"})).await;
        send(&mut s, json!({"id": 101, "sessionId": a, "method": "Fetch.enable"})).await;
        let _st = wait_started(st).await;
        while b.tokens.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let hub = b.hub.get().unwrap().clone();
        // Порциями: очередь шины соединение успевает вычитать, копится только отложенное до ответа `Fetch.enable`.
        // Номер подписки соединения снаружи не виден; подписок здесь единицы.
        let lost = || (1..=8).map(|id| hub.losses(id).0).sum::<u64>();
        let mut left = untra_cdp::QUEUE + 1000;
        while left > 0 {
            let n = left.min(4096);
            left -= n;
            let before = lost();
            for _ in 0..n {
                hub.publish(None, TargetEvent::Page { target: "A".into(), method: "Fetch.requestPaused".into(), params: json!({}) });
            }
            // Соединение на этом же потоке: потеря за время публикации — только в очереди шины.
            assert_eq!(lost(), before, "переполнилась очередь шины, а не отложенное");
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        while lost() < 1000 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(lost(), 1000, "сверх предела отложенного");
        let token = b.tokens.lock().unwrap()[0];
        hub.publish(None, TargetEvent::Reply { target: "A".into(), token, result: Ok(json!({"n": 1})) });
        tokio::time::sleep(Duration::from_millis(40)).await;
        gate.send(()).unwrap();
        for _ in 0..untra_cdp::QUEUE {
            assert_eq!(read_text(&mut s).await["method"], "Fetch.requestPaused");
        }
        assert_eq!(read_text(&mut s).await, json!({"id": 100, "sessionId": a, "result": {"n": 1}}));
        assert_eq!(read_text(&mut s).await["id"], 101);
    })
    .await;
}

/// Очередь сообщений — у каждой сессии своя (`DevToolsSession`, Blink `DevToolsSession::notification_queue_`): `*.enable`
/// другой сессии цели не задерживает ни событий, ни отложенного ответа — ответ долгой команды их не обгоняет.
#[tokio::test]
async fn enable_of_other_session_does_not_reorder() {
    guarded(async {
        let (addr, b, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let one = attach(&mut s, 1, "A").await;
        let two = attach(&mut s, 2, "A").await;
        send(&mut s, json!({"id": 3, "sessionId": one, "method": "Log.enable"})).await;
        assert_eq!(reply(&mut s).await["id"], 3);
        send(&mut s, json!({"id": 100, "sessionId": one, "method": "Later.go"})).await;
        send(&mut s, json!({"id": 101, "sessionId": one, "method": "Slow.wait"})).await;
        let st = wait_started(st).await;
        send(&mut s, json!({"id": 102, "sessionId": two, "method": "Fetch.enable"})).await;
        let _st = wait_started(st).await;
        let hub = b.hub.get().unwrap();
        hub.publish(None, TargetEvent::Page { target: "A".into(), method: "Log.entryAdded".into(), params: json!({}) });
        let token = b.tokens.lock().unwrap()[0];
        hub.publish(None, TargetEvent::Reply { target: "A".into(), token, result: Ok(json!({})) });
        // Ворота по очереди: первой ждёт `Slow.wait`.
        gate.send(()).unwrap();
        let got = read_text(&mut s).await;
        assert_eq!((&got["method"], &got["sessionId"]), (&json!("Log.entryAdded"), &json!(one)), "{got}");
        assert_eq!(read_text(&mut s).await["id"], 100);
        assert_eq!(read_text(&mut s).await["id"], 101);
        gate.send(()).unwrap();
        assert_eq!(read_text(&mut s).await["id"], 102);
    })
    .await;
}

/// Метод события или номер ответа — для сверки порядка.
fn what(v: &Value) -> String {
    v["method"].as_str().map_or_else(|| v["id"].to_string(), str::to_string)
}

/// Отметка включения (`TargetEvent::Enabled`): случившееся до неё включившей сессии живым не приходит — оно в повторе,
/// — а другой сессии с включённым доменом приходит, и повтора она не видит. Чужая команда, меняющая маршруты, порядка не меняет.
#[tokio::test]
async fn enable_mark_splits_replay_and_live_events() {
    guarded(async {
        let (addr, b, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let one = attach(&mut s, 1, "A").await;
        let two = attach(&mut s, 2, "A").await;
        send(&mut s, json!({"id": 3, "sessionId": one, "method": "Mark.enable"})).await;
        let st = wait_started(st).await;
        gate.send(()).unwrap();
        assert_eq!([what(&read_text(&mut s).await), what(&read_text(&mut s).await), what(&read_text(&mut s).await)], ["Mark.old", "Mark.live", "3"]);
        send(&mut s, json!({"id": 100, "sessionId": two, "method": "Mark.enable"})).await;
        let st = wait_started(st).await;
        send(&mut s, json!({"id": 101, "sessionId": two, "method": "Fetch.enable"})).await;
        let _st = wait_started(st).await;
        b.hub.get().unwrap().publish(None, TargetEvent::Page { target: "A".into(), method: "Mark.entry".into(), params: json!({}) });
        // Ворота по очереди: первой ждёт `Mark.enable`.
        gate.send(()).unwrap();
        gate.send(()).unwrap();
        let mut got = (Vec::new(), Vec::new());
        for _ in 0..6 {
            let v = read_text(&mut s).await;
            if v["sessionId"] == one.as_str() { &mut got.0 } else { &mut got.1 }.push(what(&v));
        }
        assert_eq!(got.0, ["Mark.entry", "Mark.live"]);
        // `Fetch.*` исполняется вне очереди сессии: место её ответа относительно чужого не задано.
        got.1.retain(|m| m != "101");
        assert_eq!(got.1, ["Mark.old", "Mark.live", "100"]);
    })
    .await;
}

/// То же, когда соединение занято браузерной командой.
#[tokio::test]
async fn enable_mark_during_browser_command() {
    guarded(async {
        let (addr, b, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        send(&mut s, json!({"id": 100, "sessionId": a, "method": "Mark.enable"})).await;
        let st = wait_started(st).await;
        send(&mut s, json!({"id": 101, "method": "Slow.wait"})).await;
        let _st = wait_started(st).await;
        b.hub.get().unwrap().publish(None, TargetEvent::Page { target: "A".into(), method: "Mark.entry".into(), params: json!({}) });
        gate.send(()).unwrap();
        gate.send(()).unwrap();
        let mut got = Vec::new();
        for _ in 0..4 {
            got.push(what(&read_text(&mut s).await));
        }
        // Ответ `Mark.enable` ждёт соединения или приходит раньше браузерной команды — но всегда за своим повтором.
        got.retain(|m| m != "101");
        assert_eq!(got, ["Mark.old", "Mark.live", "100"]);
    })
    .await;
}

/// Отсоединить `sid`: сообщения до ответа включительно.
async fn detach(s: &mut TcpStream, id: i64, sid: &str) -> Vec<Value> {
    send(s, json!({"id": id, "method": "Target.detachFromTarget", "params": {"sessionId": sid}})).await;
    let mut got = Vec::new();
    while got.last().is_none_or(|v: &Value| v["id"] != id) {
        got.push(read_text(s).await);
    }
    got
}

/// Готовое до отсоединения приходит раньше `detachedFromTarget` (`TargetHandler::Session::Detach`,
/// `target_handler.cc:528-540`), и когда ждало за командой, меняющей маршруты сессии.
#[tokio::test]
async fn held_messages_precede_detach() {
    guarded(async {
        let (addr, b, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let one = attach(&mut s, 1, "A").await;
        let two = attach(&mut s, 2, "A").await;
        send(&mut s, json!({"id": 3, "sessionId": two, "method": "Log.enable"})).await;
        assert_eq!(reply(&mut s).await["id"], 3);
        send(&mut s, json!({"id": 100, "sessionId": one, "method": "Later.go"})).await;
        send(&mut s, json!({"id": 101, "sessionId": one, "method": "Slow.wait"})).await;
        let st = wait_started(st).await;
        send(&mut s, json!({"id": 102, "sessionId": one, "method": "Fetch.enable"})).await;
        let _st = wait_started(st).await;
        let hub = b.hub.get().unwrap();
        let entry = || TargetEvent::Page { target: "A".into(), method: "Log.entryAdded".into(), params: json!({}) };
        // Событие, о котором первой сессии ещё не решено, и ответ за ним. По второй сессии видно, что соединение их разобрало.
        hub.publish(None, entry());
        let token = b.tokens.lock().unwrap()[0];
        hub.publish(None, TargetEvent::Reply { target: "A".into(), token, result: Ok(json!({"n": 1})) });
        hub.publish(None, entry());
        for _ in 0..2 {
            assert_eq!(read_text(&mut s).await["sessionId"], json!(two));
        }
        let got = detach(&mut s, 5, &one).await;
        assert_eq!(got.iter().map(what).collect::<Vec<_>>(), ["100", "Target.detachedFromTarget", "5"], "{got:?}");
        assert_eq!((&got[0]["sessionId"], &got[0]["result"]), (&json!(one), &json!({"n": 1})));
        gate.send(()).unwrap();
        gate.send(()).unwrap();
    })
    .await;
}

/// После `detachedFromTarget` сообщений сессии нет: `~DevToolsSession` (`devtools_session.cc:150-161`) незаконченным и
/// ждавшим очереди командам не отвечает.
#[tokio::test]
async fn detached_session_is_silent() {
    guarded(async {
        let (addr, b, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let one = attach(&mut s, 1, "A").await;
        send(&mut s, json!({"id": 100, "sessionId": one, "method": "Slow.wait"})).await;
        let st = wait_started(st).await;
        send(&mut s, json!({"id": 101, "sessionId": one, "method": "Slow.queued"})).await;
        send(&mut s, json!({"id": 102, "sessionId": one, "method": "Fetch.enable"})).await;
        let _st = wait_started(st).await;
        let got = detach(&mut s, 5, &one).await;
        assert_eq!(got.iter().map(what).collect::<Vec<_>>(), ["Target.detachedFromTarget", "5"], "{got:?}");
        gate.send(()).unwrap();
        gate.send(()).unwrap();
        while b.log.lock().unwrap().iter().filter(|l| l.ends_with(" done")).count() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
        send(&mut s, json!({"id": 6, "method": "Browser.getVersion"})).await;
        let v = read_text(&mut s).await;
        assert_eq!(v["id"], 6, "{v}");
        assert!(!b.log.lock().unwrap().iter().any(|l| l.contains("Slow.queued")));
    })
    .await;
}

/// Ждать записи `line` в журнале бэкенда.
async fn logged(b: &Gated, line: &str) {
    while !b.log.lock().unwrap().iter().any(|l| l == line) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Команда, подействовавшая при приходе, исполняется и после отсоединения своей сессии (без ответа), и после обрыва
/// соединения; остальные, ждавшие очереди, — нет. Устаревшая к началу отвечает, но не исполняется.
#[tokio::test]
async fn arrived_command_outlives_its_session() {
    guarded(async {
        let (addr, b, gate, mut st) = start().await;
        for cut in [false, true] {
            b.log.lock().unwrap().clear();
            let mut s = connect(addr, "/devtools/browser/bid").await;
            let one = attach(&mut s, 1, "A").await;
            for (id, m) in [(100, "Slow.wait"), (101, "Slow.queued"), (102, "Stop.now")] {
                send(&mut s, json!({"id": id, "sessionId": one, "method": m})).await;
            }
            st = wait_started(st).await;
            // Ответ на следующую команду значит, что 102 уже принята.
            send(&mut s, json!({"id": 103, "sessionId": one, "method": "Fetch.continueRequest"})).await;
            assert_eq!(reply(&mut s).await["id"], 103);
            if cut {
                drop(s);
                logged(&b, "A Stop.now done").await;
                gate.send(()).unwrap();
            } else {
                let got = detach(&mut s, 5, &one).await;
                assert_eq!(got.iter().map(what).collect::<Vec<_>>(), ["Target.detachedFromTarget", "5"], "{got:?}");
                gate.send(()).unwrap();
                logged(&b, "A Stop.now done").await;
                send(&mut s, json!({"id": 6, "method": "Browser.getVersion"})).await;
                assert_eq!(read_text(&mut s).await["id"], 6);
            }
            assert!(!b.log.lock().unwrap().iter().any(|l| l.contains("Slow.queued")));
        }
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let one = attach(&mut s, 1, "A").await;
        send(&mut s, json!({"id": 7, "sessionId": one, "method": "Stop.old"})).await;
        assert_eq!(reply(&mut s).await["result"], json!({}));
        assert!(!b.log.lock().unwrap().iter().any(|l| l.contains("Stop.old")));
    })
    .await;
}

/// Клиент оборвался, пока шла его навигация: фиксацию и `load` получает второй клиент вкладки.
#[tokio::test]
async fn navigation_of_a_gone_client_reaches_the_others() {
    guarded(async {
        let (addr, b, gate, st) = start().await;
        let mut other = connect(addr, "/devtools/page/A").await;
        send(&mut other, json!({"id": 1, "method": "Page.enable"})).await;
        assert_eq!(reply(&mut other).await["id"], 1);
        let mut s = connect(addr, "/devtools/page/A").await;
        send(&mut s, json!({"id": 1, "method": "Page.navigate.wait"})).await;
        let _st = wait_started(st).await;
        drop(s);
        // Сессия разобрана: соединения больше нет.
        while b.closed.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        gate.send(()).unwrap();
        for m in ["Page.frameNavigated", "Page.loadEventFired"] {
            assert_eq!(what(&read_text(&mut other).await), m);
        }
    })
    .await;
}

/// Ответ, готовый к приходу `detachFromTarget`, сессия получает раньше отсоединения.
#[tokio::test]
async fn ready_reply_precedes_detach() {
    guarded(async {
        let (addr, _, _gate, _st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let one = attach(&mut s, 1, "A").await;
        send(&mut s, json!({"id": 9, "sessionId": one, "method": "Later.go"})).await;
        send(&mut s, json!({"id": 10, "sessionId": one, "method": "Slow.go"})).await;
        assert_eq!(reply(&mut s).await["id"], 10);
        // Одной записью: между приходом первой команды и отсоединением соединение шину не читает.
        let mut both = frame(&json!({"id": 11, "sessionId": one, "method": "Later.answer"}).to_string());
        both.extend(frame(&json!({"id": 5, "method": "Target.detachFromTarget", "params": {"sessionId": one}}).to_string()));
        s.write_all(&both).await.unwrap();
        let mut got = vec![read_text(&mut s).await];
        while got.last().unwrap()["id"] != 5 {
            got.push(read_text(&mut s).await);
        }
        assert_eq!(got.iter().map(what).collect::<Vec<_>>(), ["9", "Target.detachedFromTarget", "5"], "{got:?}");
        assert_eq!(got[0]["result"], json!({"n": 1}));
    })
    .await;
}

/// Команда кончилась, пока соединение занято браузерной, а цель тем временем закрыл другой клиент: ответ раньше отсоединения.
#[tokio::test]
async fn finished_command_answers_before_target_is_destroyed() {
    guarded(async {
        let (addr, b, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let one = attach(&mut s, 1, "A").await;
        send(&mut s, json!({"id": 100, "sessionId": one, "method": "Slow.resume.wait"})).await;
        let st = wait_started(st).await;
        send(&mut s, json!({"id": 5, "method": "Slow.wait"})).await;
        let _st = wait_started(st).await;
        gate.send(()).unwrap();
        // Событие страницы, продолжившей работу: итог команды 100 соединение уже приняло.
        assert_eq!(what(&read_text(&mut s).await), "Input.next");
        b.hub.get().unwrap().publish(None, TargetEvent::Destroyed("A".into()));
        gate.send(()).unwrap();
        let mut got = vec![read_text(&mut s).await];
        while got.last().unwrap()["id"] != 5 {
            got.push(read_text(&mut s).await);
        }
        assert_eq!(got.iter().map(what).collect::<Vec<_>>(), ["100", "Target.detachedFromTarget", "5"], "{got:?}");
    })
    .await;
}

/// Тысячи команд `Fetch.*` отсоединённой сессии кончаются без исполнения разом: стек цикла соединения от их числа не зависит.
#[tokio::test]
async fn thousands_of_dropped_fetch_commands_end_at_once() {
    guarded(async {
        let (addr, _, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        let mut batch = frame(&json!({"id": 2, "sessionId": a, "method": "Fetch.enable"}).to_string());
        for id in 0..4000 {
            batch.extend(frame(&json!({"id": 100 + id, "sessionId": a, "method": "Fetch.disable"}).to_string()));
        }
        batch.extend(frame(&json!({"id": 3, "method": "Target.detachFromTarget", "params": {"sessionId": a}}).to_string()));
        s.write_all(&batch).await.unwrap();
        let _st = wait_started(st).await;
        assert_eq!(reply(&mut s).await["id"], 3);
        gate.send(()).unwrap();
        send(&mut s, json!({"id": 4, "method": "Browser.getVersion"})).await;
        // Команды отсоединённой сессии молчат.
        let r = reply(&mut s).await;
        assert_eq!((&r["id"], &r["result"]["product"]), (&json!(4), &json!("Chrome/157.0.8103.78")), "{r}");
        // Соединение живо и после их конца.
        let b = attach(&mut s, 5, "B").await;
        send(&mut s, json!({"id": 6, "sessionId": b, "method": "Fetch.disable"})).await;
        assert_eq!(reply(&mut s).await["id"], 6);
    })
    .await;
}

/// Пачка вперемешку: у каждой очереди сессии ответы — в порядке прихода, команда не раньше предшествующей ей `Fetch.*`.
#[tokio::test]
async fn batch_answers_keep_arrival_order() {
    guarded(async {
        let (addr, _, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        let mut batch = frame(&json!({"id": 100, "sessionId": a, "method": "Fetch.enable"}).to_string());
        // Нечётные — `Fetch.*`; чётные кончаются без исполнения (`page_command_starts`).
        for id in 101..1101 {
            let method = if id % 2 == 1 { "Fetch.disable" } else { "Stop.old" };
            batch.extend(frame(&json!({"id": id, "sessionId": a, "method": method}).to_string()));
        }
        s.write_all(&batch).await.unwrap();
        let _st = wait_started(st).await;
        gate.send(()).unwrap();
        let mut got = Vec::new();
        while got.len() < 1001 {
            got.push(reply(&mut s).await["id"].as_i64().unwrap());
        }
        for odd in [0, 1] {
            let lane: Vec<i64> = got.iter().copied().filter(|id| id % 2 == odd && *id != 100).collect();
            assert!(lane.is_sorted(), "{lane:?}");
        }
        let at: std::collections::HashMap<i64, usize> = got.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        assert!((102..1101).step_by(2).all(|id| at[&(id - 1)] < at[&id]), "{got:?}");
    })
    .await;
}

/// Предел неотправленного соединению: `kSendBufferSizeForDevTools` (`content/browser/devtools/devtools_http_handler.cc:100`).
const UNSENT: usize = 256 << 20;
const BIG: usize = 4 << 20;
/// Событий по `BIG` в пределе: с именем метода и скобками они чуть длиннее.
const FIT: u64 = (UNSENT / BIG) as u64 - 1;

fn publish_big(hub: &Hub, target: &str, method: &str, count: usize) {
    for _ in 0..count {
        hub.publish(None, TargetEvent::Page { target: target.into(), method: method.into(), params: json!({"entry": "x".repeat(BIG)}) });
    }
}

/// Номер подписки соединения снаружи не виден; подписок здесь единицы.
fn lost(hub: &Hub) -> u64 {
    (1..=8).map(|id| hub.losses(id).0).sum()
}

async fn later_token(b: &Gated) -> u64 {
    loop {
        if let Some(t) = b.tokens.lock().unwrap().first() {
            return *t;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Клиент не читает: предел в байтах — на всё неотправленное (очередь шины и начатая запись); лишние события теряются,
/// ответ на команду и соединение — нет (`QueuedWriteIOBuffer::Append`, `net/server/http_connection.cc`).
#[tokio::test]
async fn events_for_a_silent_client_are_bounded_by_bytes() {
    guarded(async {
        let (addr, b, _gate, _st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        send(&mut s, json!({"id": 2, "sessionId": a, "method": "Log.enable"})).await;
        assert_eq!(reply(&mut s).await["id"], 2);
        send(&mut s, json!({"id": 100, "sessionId": a, "method": "Later.go"})).await;
        let token = later_token(&b).await;
        let hub = b.hub.get().unwrap().clone();
        publish_big(&hub, "A", "Log.entryAdded", 80);
        assert_eq!(lost(&hub), 80 - FIT, "очередь шины");
        // Поток один: сон кончается, когда соединение взяло очередь и встало на записи.
        tokio::time::sleep(Duration::from_millis(200)).await;
        publish_big(&hub, "A", "Log.entryAdded", 80);
        // Свободно лишь то, что вместили буферы сокетов.
        let all = lost(&hub);
        assert!(all >= 160 - FIT - 8, "запись в пределе не учтена: потеряно {all}");
        hub.publish(None, TargetEvent::Reply { target: "A".into(), token, result: Ok(json!({"n": 1})) });
        let mut events = 0;
        let r = loop {
            let v = read_text(&mut s).await;
            if v.get("id").is_some() {
                break v;
            }
            events += 1;
        };
        assert_eq!(r, json!({"id": 100, "sessionId": a, "result": {"n": 1}}));
        assert_eq!(events + all, 160);
        // Место освободилось.
        publish_big(&hub, "A", "Log.entryAdded", 1);
        assert_eq!(read_text(&mut s).await["method"], "Log.entryAdded");
        assert_eq!(lost(&hub), all);
    })
    .await;
}

/// Отложенное до ответа команды — в том же пределе: и очередь сессии (`Fetch.enable`), и накопленное за браузерную команду
/// (`Log` включила лишь одна из двух сессий цели).
#[tokio::test]
async fn deferred_events_are_bounded_by_bytes() {
    for by_browser in [false, true] {
        guarded(async {
            let (addr, b, gate, st) = start().await;
            let mut s = connect(addr, "/devtools/browser/bid").await;
            let a = attach(&mut s, 1, "A").await;
            let other = attach(&mut s, 2, "A").await;
            send(&mut s, json!({"id": 3, "sessionId": other, "method": "Log.enable"})).await;
            assert_eq!(reply(&mut s).await["id"], 3);
            send(&mut s, json!({"id": 100, "sessionId": a, "method": "Later.go"})).await;
            let token = later_token(&b).await;
            let (slow, event, to) = if by_browser {
                (json!({"id": 101, "method": "Slow.wait"}), "Log.entryAdded", &other)
            } else {
                (json!({"id": 101, "sessionId": a, "method": "Fetch.enable"}), "Fetch.requestPaused", &a)
            };
            send(&mut s, slow).await;
            let _st = wait_started(st).await;
            let hub = b.hub.get().unwrap().clone();
            // Порциями: очередь шины соединение успевает вычитать, копится только отложенное.
            for _ in 0..8 {
                publish_big(&hub, "A", event, 10);
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            assert_eq!(lost(&hub), 80 - FIT, "браузерная команда: {by_browser}");
            hub.publish(None, TargetEvent::Reply { target: "A".into(), token, result: Ok(json!({"n": 1})) });
            tokio::time::sleep(Duration::from_millis(40)).await;
            gate.send(()).unwrap();
            for _ in 0..FIT {
                let v = read_text(&mut s).await;
                assert_eq!((&v["method"], &v["sessionId"]), (&json!(event), &json!(to)));
            }
            assert_eq!(read_text(&mut s).await, json!({"id": 100, "sessionId": a, "result": {"n": 1}}));
            assert_eq!(read_text(&mut s).await["id"], 101);
        })
        .await;
    }
}

/// Отложенное в пределе и после записи в JSON: управляющий символ там вшестеро длиннее (`\u0001`).
#[tokio::test]
async fn escaped_deferred_events_are_bounded_by_bytes() {
    const COUNT: usize = 100;
    const LEN: usize = 1 << 20;
    guarded(async {
        let (addr, b, gate, st) = start().await;
        let mut s = connect(addr, "/devtools/browser/bid").await;
        let a = attach(&mut s, 1, "A").await;
        send(&mut s, json!({"id": 100, "sessionId": a, "method": "Fetch.enable"})).await;
        let _st = wait_started(st).await;
        let hub = b.hub.get().unwrap().clone();
        for _ in 0..COUNT {
            hub.publish(None, TargetEvent::Page { target: "A".into(), method: "Fetch.requestPaused".into(), params: json!({"body": "\u{1}".repeat(LEN)}) });
        }
        assert_eq!(lost(&hub), 0, "до записи предел не исчерпан");
        tokio::time::sleep(Duration::from_millis(40)).await;
        gate.send(()).unwrap();
        let mut events = 0;
        while read_text(&mut s).await["id"] != 100 {
            events += 1;
        }
        assert!(events > 0 && events * 6 * LEN <= UNSENT, "записано разом {events}");
        assert_eq!(lost(&hub), (COUNT - events) as u64);
    })
    .await;
}

/// Предел соединения — для адресованного ему: у Chrome в буфер сокета попадает лишь то, что послали сессии этого клиента.
/// Цель без сессии и цель, чья сессия домена не включала, событий соседней не вытесняют.
#[tokio::test]
async fn noise_of_other_target_does_not_displace_events() {
    for attached in [false, true] {
        guarded(async {
            let (addr, b, _gate, _st) = start().await;
            let mut s = connect(addr, "/devtools/browser/bid").await;
            let a = attach(&mut s, 1, "A").await;
            send(&mut s, json!({"id": 2, "sessionId": a, "method": "Log.enable"})).await;
            assert_eq!(reply(&mut s).await["id"], 2);
            if attached {
                let other = attach(&mut s, 3, "B").await;
                send(&mut s, json!({"id": 4, "sessionId": other, "method": "Page.enable"})).await;
                assert_eq!(reply(&mut s).await["id"], 4);
            }
            let hub = b.hub.get().unwrap().clone();
            publish_big(&hub, "B", "Log.entryAdded", 80);
            publish_big(&hub, "A", "Log.entryAdded", 10);
            assert_eq!(lost(&hub), 0, "сессия B: {attached}");
            for _ in 0..10 {
                assert_eq!(read_text(&mut s).await["sessionId"], json!(a));
            }
        })
        .await;
    }
}
