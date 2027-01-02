//! Выход CDP: сырой клиент веб-сокета без Playwright, чтобы видеть сами сообщения.

use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::collect::chrome_libs;
use crate::proxyleak::traps::read_head;
use crate::sites::b64_decode;
use crate::winexe::{self, BRIDGE_START, Bridge};

use super::check::{Entry, Got, Seen, Source, miss};
use super::truth::{Frame, Headers, kind_name, read_frame, write_frame};

const CALL: Duration = Duration::from_secs(20);

/// Дочерний процесс, который не переживёт прогон.
pub struct Kid(pub Child);

impl Drop for Kid {
    fn drop(&mut self) {
        let kids = descendants(self.0.id());
        let _ = self.0.kill();
        let _ = self.0.wait();
        // у Chrome дети живут чуть дольше главного процесса и ещё пишут в профиль
        until(Duration::from_secs(10), || {
            let now = processes();
            !kids
                .iter()
                .any(|k| now.iter().any(|p| (p.pid, p.start) == (k.pid, k.start)))
        });
    }
}

fn until(limit: Duration, done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + limit;
    while !done() {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// Живой процесс: номер, родитель и время старта — номер сам по себе мог достаться другому.
#[derive(Clone, PartialEq, Eq)]
struct Process {
    pid: u32,
    parent: u32,
    start: u64,
}

/// Процессы из `/proc`; где его нет — пусто, и ждать нечего. Только чтение.
fn processes() -> Vec<Process> {
    let dir = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    dir.filter_map(|d| {
        let pid = d.file_name().to_str()?.parse().ok()?;
        let t = std::fs::read_to_string(d.path().join("stat")).ok()?;
        // имя в скобках может содержать пробелы: поля считаются после него
        let f: Vec<&str> = t.rsplit_once(')')?.1.split_whitespace().collect();
        (*f.first()? != "Z").then_some(())?;
        Some(Process {
            pid,
            parent: f.get(1)?.parse().ok()?,
            start: f.get(19)?.parse().ok()?,
        })
    })
    .collect()
}

fn descendants(root: u32) -> Vec<Process> {
    let all = processes();
    let mut out: Vec<Process> = Vec::new();
    let mut at = vec![root];
    while let Some(p) = at.pop() {
        for k in all
            .iter()
            .filter(|k| k.parent == p && !out.contains(k))
            .cloned()
            .collect::<Vec<_>>()
        {
            at.push(k.pid);
            out.push(k);
        }
    }
    out
}

/// Ждёт, пока не останется процессов с `dir` в командной строке: каталог прогона не делит никто, кроме своих.
pub fn gone(dir: &str, limit: Duration) -> bool {
    until(limit, || {
        let mut all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
        !all.any(|d| {
            std::fs::read(d.path().join("cmdline"))
                .is_ok_and(|c| String::from_utf8_lossy(&c).contains(dir))
        })
    })
}

/// Адрес веб-сокета браузера: untra пишет его в `--ready-file`, Chrome — в `DevToolsActivePort`.
fn endpoint(
    kid: &mut Kid,
    read: impl Fn() -> Option<(u16, String)>,
) -> Result<(u16, String), String> {
    let end = Instant::now() + CALL;
    loop {
        if let Some(e) = read() {
            return Ok(e);
        }
        if let Ok(Some(s)) = kid.0.try_wait() {
            return Err(format!("сервер CDP вышел: {s}"));
        }
        if Instant::now() > end {
            return Err("сервер CDP не открыл порт".into());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// `untra cdp` с аргументами `args`.
pub fn start_untra(bin: &Path, args: &[String], dir: &Path) -> Result<(Kid, Cdp), String> {
    let ready = dir.join("cdp-ready.json");
    let _ = std::fs::remove_file(&ready);
    let foreign = winexe::foreign_exe(bin);
    let ready_arg = winexe::native_path(&ready, foreign)?;
    let mut c = Command::new(bin);
    c.args(["cdp", "--port", "0", "--ready-file"])
        .arg(ready_arg)
        .args(args)
        .env_remove("UNTRA_PROFILE");
    let mut kid = quiet(&mut c)?;
    let (port, path) = endpoint(&mut kid, || {
        let v: Value = serde_json::from_slice(&std::fs::read(&ready).ok()?).ok()?;
        let ws = v["ws"].as_str()?;
        Some((
            v["port"].as_u64()? as u16,
            format!("/{}", ws.splitn(4, '/').nth(3)?),
        ))
    })?;
    // порт программы Windows из WSL виден только в сети mirrored
    if foreign && !matches!(winexe::windows_loopback_reachable(), Ok(true)) {
        return Ok((kid, Cdp::bridged(port, &path)?));
    }
    Ok((kid, Cdp::connect(port, &path)?))
}

/// Chrome for Testing — поверка самих ожиданий, не продукта.
pub fn start_chrome(bin: &Path, dir: &Path) -> Result<(Kid, Cdp), String> {
    let mut c = Command::new(bin);
    c.args([
        "--headless=new",
        "--remote-debugging-port=0",
        "--no-first-run",
        "--no-default-browser-check",
    ])
    .arg(format!("--user-data-dir={}", dir.display()))
    .arg("about:blank");
    chrome_libs(&mut c);
    let mut kid = quiet(&mut c)?;
    let (port, path) = endpoint(&mut kid, || {
        let t = std::fs::read_to_string(dir.join("DevToolsActivePort")).ok()?;
        let (port, path) = t.split_once('\n')?;
        Some((port.parse().ok()?, path.trim().to_string())).filter(|e| e.1.starts_with('/'))
    })?;
    Ok((kid, Cdp::connect(port, &path)?))
}

fn quiet(c: &mut Command) -> Result<Kid, String> {
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(Kid)
        .map_err(|e| format!("запуск: {e}"))
}

/// Одно звено цепочки запроса: у перенаправления `requestId` общий.
#[derive(Default)]
struct Hop {
    method: String,
    url: String,
    /// Из `requestWillBeSent`, у сокета — из запроса рукопожатия.
    headers: Value,
    /// Тело в событии: `postDataEntries` и `postData`.
    entries: Option<Vec<u8>>,
    text: Option<Vec<u8>>,
    /// `responseReceived`, у звена перенаправления — `redirectResponse`, у сокета — ответ рукопожатия.
    response: Value,
    /// `hasExtraInfo` или `redirectHasExtraInfo`.
    extra: bool,
    /// `responseReceived` у звена, которое потом перенаправлено.
    early: bool,
    socket: bool,
    error: Option<String>,
}

#[derive(Default)]
struct Chain {
    session: String,
    order: usize,
    hops: Vec<Hop>,
    /// `...ExtraInfo` приходят отдельно и могут опередить событие; k-е относится к k-му звену.
    sent: Vec<Value>,
    received: Vec<Value>,
    body: Option<Got<Vec<u8>>>,
    /// Ответ `getRequestPostData`: спрашивается в конце, поэтому относится к последнему звену.
    post: Option<Got<Vec<u8>>>,
    size: Option<u64>,
    /// Сумма `dataLength`: размер тела после распаковки.
    data: u64,
    closed: bool,
    frames: Vec<Frame>,
}

/// Чей ответ ждём.
enum Ask {
    Body(String),
    Post(String),
}

/// Сторона записи соединения с сервером CDP.
enum Wire {
    Tcp(TcpStream),
    Bridge(Bridge),
}

impl Wire {
    /// Ошибка с причиной, которую назвал мост: его отказ не должен выглядеть отказом программы.
    fn because(&mut self, e: String) -> String {
        match self {
            Wire::Bridge(b) => match b.why() {
                Some(why) => format!("{e}; мост Windows: {why}"),
                None => e,
            },
            Wire::Tcp(_) => e,
        }
    }

    /// Истёкший срок с состоянием моста.
    fn late(&mut self, e: String) -> String {
        match self {
            Wire::Bridge(b) => format!("{e}; мост Windows: {}", b.state()),
            Wire::Tcp(_) => e,
        }
    }
}

impl Write for Wire {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match self {
            Wire::Tcp(t) => t.write(b),
            Wire::Bridge(t) => t.write(b),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Wire::Tcp(t) => t.flush(),
            Wire::Bridge(t) => t.flush(),
        }
    }
}

pub struct Cdp {
    wire: Wire,
    rx: Receiver<Value>,
    id: u64,
    asks: HashMap<u64, Ask>,
    chains: BTreeMap<String, Chain>,
    pub console: Vec<Entry>,
    /// Включать домены у страниц и воркеров: без этого журнал не собирается.
    collect: bool,
    /// Срок ответа на вызов.
    pub limit: Duration,
}

impl Cdp {
    fn connect(port: u16, path: &str) -> Result<Cdp, String> {
        let e = |e: io::Error| format!("CDP: {e}");
        let tcp = TcpStream::connect(("127.0.0.1", port)).map_err(e)?;
        tcp.set_nodelay(true).map_err(e)?;
        let input = tcp.try_clone().map_err(e)?;
        Cdp::over(Wire::Tcp(tcp), input, port, path)
    }

    /// То же через процесс Windows.
    fn bridged(port: u16, path: &str) -> Result<Cdp, String> {
        let (bridge, output) = Bridge::open(port)?;
        Cdp::over(Wire::Bridge(bridge), output, port, path)
    }

    fn over(mut wire: Wire, input: impl Read + Send + 'static, port: u16, path: &str) -> Result<Cdp, String> {
        let hello = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n");
        if let Err(e) = wire.write_all(hello.as_bytes()) {
            return Err(wire.because(format!("CDP: {e}")));
        }
        let (head_tx, head_rx) = channel();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut r = BufReader::new(input);
            let head = read_head(&mut r);
            let failed = head.is_err();
            if head_tx.send(head).is_err() || failed {
                return;
            }
            let mut msg = Vec::new();
            while let Ok((fin, op, data)) = read_frame(&mut r) {
                if op > 2 {
                    continue;
                }
                msg.extend(data);
                if fin
                    && tx
                        .send(
                            serde_json::from_slice(&std::mem::take(&mut msg))
                                .unwrap_or(Value::Null),
                        )
                        .is_err()
                {
                    break;
                }
            }
        });
        // мост сначала запускается: дольше этого не отвечает уже он сам или сервер
        let head = match head_rx.recv_timeout(BRIDGE_START) {
            Ok(Ok(head)) => String::from_utf8_lossy(&head).into_owned(),
            Ok(Err(e)) => return Err(wire.because(format!("CDP: {e}"))),
            Err(_) => return Err(wire.late(format!("CDP: нет ответа на рукопожатие {} с", BRIDGE_START.as_secs()))),
        };
        if !head.starts_with("HTTP/1.1 101") {
            return Err(format!(
                "CDP не открыл веб-сокет: {}",
                head.lines().next().unwrap_or("")
            ));
        }
        Ok(Cdp {
            wire,
            rx,
            id: 0,
            asks: HashMap::new(),
            chains: BTreeMap::new(),
            console: Vec::new(),
            collect: false,
            limit: CALL,
        })
    }

    fn send(&mut self, method: &str, params: Value, session: &str) -> Result<u64, String> {
        self.id += 1;
        let mut m = json!({"id": self.id, "method": method, "params": params});
        if !session.is_empty() {
            m["sessionId"] = json!(session);
        }
        write_frame(&mut self.wire, 1, m.to_string().as_bytes(), true)
            .map_err(|e| self.wire.because(format!("{method}: {e}")))?;
        Ok(self.id)
    }

    pub fn call(&mut self, method: &str, params: Value, session: &str) -> Result<Value, String> {
        let id = self.send(method, params, session)?;
        let end = Instant::now() + self.limit;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let m = match self.rx.recv_timeout(left) {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => {
                    let why = format!("{method}: нет ответа {} с", self.limit.as_secs());
                    return Err(self.wire.late(why));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(self.wire.because(format!("{method}: соединение закрыто")));
                }
            };
            if m["id"] == json!(id) {
                return answer(&m).map_err(|e| format!("{method}: {e}"));
            }
            self.take(m)?;
        }
    }

    /// Разбирает события, пока не настанет `done` или срок.
    pub fn pump(&mut self, limit: Duration, done: impl Fn(&Cdp) -> bool) -> Result<bool, String> {
        let end = Instant::now() + limit;
        while !done(self) {
            if Instant::now() > end {
                return Ok(false);
            }
            match self.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(m) => self.take(m)?,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(self.wire.because("CDP закрыл соединение".into()));
                }
            }
        }
        Ok(true)
    }

    /// Все запрошенные тела получены.
    pub fn idle(&self) -> bool {
        self.asks.is_empty()
    }

    /// Страница с подключённой сессией; `collect` — включить сбор.
    pub fn open(&mut self, collect: bool) -> Result<String, String> {
        self.collect = collect;
        let t = self.call("Target.createTarget", json!({"url": "about:blank"}), "")?;
        let a = self.call(
            "Target.attachToTarget",
            json!({"targetId": t["targetId"], "flatten": true}),
            "",
        )?;
        let sid = a["sessionId"].as_str().ok_or("нет sessionId")?.to_string();
        if collect {
            for d in ["Page", "Network", "Runtime", "Log"] {
                self.call(&format!("{d}.enable"), json!({}), &sid)?;
            }
            // как Playwright: воркер ждёт, пока клиент включит его домены
            self.call(
                "Target.setAutoAttach",
                json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}),
                &sid,
            )?;
        }
        Ok(sid)
    }

    pub fn eval(
        &mut self,
        expr: &str,
        session: &str,
        context: Option<&Value>,
    ) -> Result<Value, String> {
        let mut p = json!({"expression": expr, "returnByValue": true, "awaitPromise": true});
        if let Some(c) = context {
            p["contextId"] = c.clone();
        }
        let r = self.call("Runtime.evaluate", p, session)?;
        if r.get("exceptionDetails").is_some() {
            return Err(format!(
                "исключение: {}",
                r["exceptionDetails"]["exception"]["description"]
                    .as_str()
                    .unwrap_or("?")
            ));
        }
        Ok(r["result"]["value"].clone())
    }

    fn take(&mut self, m: Value) -> Result<(), String> {
        if let Some(ask) = m["id"].as_u64().and_then(|id| self.asks.remove(&id)) {
            let r = answer(&m);
            match ask {
                Ask::Body(k) => {
                    let b = r.map(|r| {
                        let t = r["body"].as_str().unwrap_or("");
                        if r["base64Encoded"] == json!(true) {
                            b64_decode(t)
                        } else {
                            t.as_bytes().to_vec()
                        }
                    });
                    self.chain(&k).body = Some(b.map_err(|e| format!("getResponseBody: {e}")));
                }
                Ask::Post(k) => {
                    let b = r.map(|r| match r["base64Encoded"] == json!(true) {
                        true => b64_decode(r["postData"].as_str().unwrap_or("")),
                        false => r["postData"].as_str().unwrap_or("").as_bytes().to_vec(),
                    });
                    self.chain(&k).post = Some(b.map_err(|e| format!("getRequestPostData: {e}")));
                }
            }
            return Ok(());
        }
        let Some(method) = m["method"].as_str() else {
            return Ok(());
        };
        let sid = m["sessionId"].as_str().unwrap_or("").to_string();
        self.event(method, &m["params"], &sid)
    }

    fn chain(&mut self, key: &str) -> &mut Chain {
        let order = self.chains.len();
        self.chains.entry(key.to_string()).or_insert_with(|| Chain {
            order,
            ..Chain::default()
        })
    }

    fn event(&mut self, method: &str, p: &Value, sid: &str) -> Result<(), String> {
        let key = p["requestId"].as_str().unwrap_or("").to_string();
        match method {
            "Target.attachedToTarget" if self.collect => {
                let s = p["sessionId"].as_str().unwrap_or("").to_string();
                if p["waitingForDebugger"] == json!(true) {
                    self.send("Network.enable", json!({}), &s)?;
                    self.send("Runtime.enable", json!({}), &s)?;
                    self.send("Runtime.runIfWaitingForDebugger", json!({}), &s)?;
                }
            }
            "Network.requestWillBeSent" => {
                let r = &p["request"];
                let c = self.chain(&key);
                c.session = sid.into();
                if let Some(h) = c.hops.last_mut() {
                    h.early = !h.response.is_null();
                    h.response = p["redirectResponse"].clone();
                    h.extra = p["redirectHasExtraInfo"] == json!(true);
                }
                let entries = r["postDataEntries"].as_array().map(|a| {
                    a.iter()
                        .flat_map(|e| b64_decode(e["bytes"].as_str().unwrap_or("")))
                        .collect()
                });
                let url = r["url"].as_str().unwrap_or("").to_string()
                    + r["urlFragment"].as_str().unwrap_or("");
                c.hops.push(Hop {
                    method: r["method"].as_str().unwrap_or("").into(),
                    url,
                    headers: r["headers"].clone(),
                    entries,
                    text: r["postData"].as_str().map(post_text),
                    ..Hop::default()
                });
            }
            "Network.requestWillBeSentExtraInfo" => {
                self.chain(&key).sent.push(p["headers"].clone())
            }
            "Network.responseReceivedExtraInfo" => self.chain(&key).received.push(p.clone()),
            "Network.responseReceived" => {
                if let Some(h) = self.chain(&key).hops.last_mut() {
                    h.response = p["response"].clone();
                    h.extra = p["hasExtraInfo"] == json!(true);
                }
            }
            "Network.dataReceived" => {
                self.chain(&key).data += p["dataLength"].as_u64().unwrap_or(0);
            }
            "Network.loadingFinished" => {
                self.chain(&key).size = p["encodedDataLength"].as_f64().map(|n| n as u64);
                self.ask_post(&key, sid)?;
                let id = self.send("Network.getResponseBody", json!({"requestId": key}), sid)?;
                self.asks.insert(id, Ask::Body(key));
            }
            "Network.loadingFailed" => {
                if let Some(h) = self.chain(&key).hops.last_mut() {
                    h.error = Some(p["errorText"].as_str().unwrap_or("без текста").into());
                }
                self.ask_post(&key, sid)?;
            }
            "Network.webSocketCreated" => {
                let c = self.chain(&key);
                c.session = sid.into();
                c.hops.push(Hop {
                    method: "GET".into(),
                    url: p["url"].as_str().unwrap_or("").into(),
                    socket: true,
                    ..Hop::default()
                });
            }
            "Network.webSocketWillSendHandshakeRequest" => {
                if let Some(h) = self.chain(&key).hops.last_mut() {
                    h.headers = p["request"]["headers"].clone();
                }
            }
            "Network.webSocketHandshakeResponseReceived" => {
                if let Some(h) = self.chain(&key).hops.last_mut() {
                    h.response = p["response"].clone();
                }
            }
            "Network.webSocketClosed" => self.chain(&key).closed = true,
            "Network.webSocketFrameError" => {
                if let Some(h) = self.chain(&key).hops.last_mut() {
                    h.error = Some(p["errorMessage"].as_str().unwrap_or("без текста").into());
                }
            }
            "Network.webSocketFrameSent" | "Network.webSocketFrameReceived" => {
                let r = &p["response"];
                let op = r["opcode"].as_u64().unwrap_or(0) as u8;
                let t = r["payloadData"].as_str().unwrap_or("");
                // управляющие кадры — не сообщения страницы
                if op < 8 {
                    let data = if op == 1 {
                        t.as_bytes().to_vec()
                    } else {
                        b64_decode(t)
                    };
                    self.chain(&key).frames.push(Frame {
                        sent: method.ends_with("Sent"),
                        kind: kind_name(op).into(),
                        data,
                    });
                }
            }
            "Network.eventSourceMessageReceived" => {
                let s = |k: &str| p[k].as_str().unwrap_or("").to_string();
                let f = Frame {
                    sent: false,
                    kind: s("eventName"),
                    data: s("data").into_bytes(),
                };
                self.chain(&key).frames.push(f);
            }
            "Runtime.consoleAPICalled" => {
                let text = p["args"]
                    .as_array()
                    .map(|a| a.iter().map(arg).collect::<Vec<_>>().join(" "))
                    .unwrap_or_default();
                let at = p["stackTrace"]["callFrames"].get(0).cloned();
                let at = at.ok_or("нет stackTrace");
                self.console.push(entry(
                    p["type"].as_str().unwrap_or(""),
                    text,
                    at.as_ref().map_err(|e| e.to_string()),
                    &p["stackTrace"],
                ));
            }
            "Runtime.exceptionThrown" => {
                let d = &p["exceptionDetails"];
                let title = d["text"].as_str().unwrap_or("");
                let kind = if title.contains("(in promise)") {
                    "unhandledrejection"
                } else {
                    "exception"
                };
                self.console.push(entry(
                    kind,
                    format!("{title} {}", arg(&d["exception"])),
                    Ok(d),
                    &d["stackTrace"],
                ));
            }
            // сообщения других источников стенд не сверяет
            "Log.entryAdded" if p["entry"]["source"] == "network" => {
                let e = &p["entry"];
                let s = |k: &str| e[k].as_str().unwrap_or("").to_string();
                let got = entry(&s("level"), s("text"), Ok(e), &e["stackTrace"]);
                self.console.push(got);
            }
            _ => {}
        }
        Ok(())
    }

    /// Тело запроса ещё раз, запросом клиента. Спрашивается у каждого: у запроса без тела Chrome отвечает ошибкой.
    fn ask_post(&mut self, key: &str, sid: &str) -> Result<(), String> {
        let id = self.send("Network.getRequestPostData", json!({"requestId": key}), sid)?;
        self.asks.insert(id, Ask::Post(key.into()));
        Ok(())
    }

    /// Собранные запросы, по звену на запись.
    pub fn seen(&self) -> Vec<Seen> {
        let mut all: Vec<&Chain> = self.chains.values().collect();
        all.sort_by_key(|c| c.order);
        let mut out = Vec::new();
        for c in all {
            for (i, h) in c.hops.iter().enumerate() {
                let last = i + 1 == c.hops.len();
                let mut s = Seen::new(&h.method, &h.url, "нет в событиях Network");
                let id = out.len() as u64 + 1;
                (s.id, s.from) = (Some(id), Some(Ok((i > 0).then(|| id - 1))));
                s.frames = Ok(c.frames.clone());
                s.error = h.error.clone();
                let status = |v: &Value| v.as_u64().map(|n| n as u16);
                if h.socket {
                    s.headers = object(&h.headers, "нет webSocketWillSendHandshakeRequest");
                    s.status = status(&h.response["status"]);
                    s.resp_headers = object(
                        &h.response["headers"],
                        "нет webSocketHandshakeResponseReceived",
                    );
                    if !c.closed {
                        s.odd.push(miss("webSocketClosed", "есть", "нет события"));
                    }
                    out.push(s);
                    continue;
                }
                let none = Value::Null;
                let (sent, got) = (
                    c.sent.get(i).unwrap_or(&none),
                    c.received.get(i).unwrap_or(&none),
                );
                s.headers = object(sent, "нет requestWillBeSentExtraInfo");
                s.status = status(&got["statusCode"]);
                s.resp_headers = object(&got["headers"], "нет responseReceivedExtraInfo");
                let entries = h.entries.clone().ok_or("нет postDataEntries".to_string());
                if last {
                    s.body = c
                        .post
                        .clone()
                        .unwrap_or(Err("getRequestPostData без ответа".into()));
                    s.resp_body = c.body.clone().unwrap_or(Err("нет loadingFinished".into()));
                    s.decoded = Some(Ok(Some(c.data as i64)));
                    if h.error.is_none() {
                        s.encoded = Some(match c.size {
                            Some(n) => Ok(Some(n as i64)),
                            None => Err("нет loadingFinished".into()),
                        });
                    }
                } else {
                    s.body = entries.clone();
                    s.resp_body = Err("звено перенаправления: тела в CDP нет".into());
                }
                let answer = if last {
                    "responseReceived"
                } else {
                    "redirectResponse"
                };
                s.also = vec![
                    Source {
                        name: "requestWillBeSent",
                        headers: Some(object(&h.headers, "нет заголовков")),
                        body: Some(entries),
                        ..Source::default()
                    },
                    Source {
                        name: "postData",
                        body: Some(h.text.clone().ok_or("нет postData".into())),
                        ..Source::default()
                    },
                    Source {
                        name: answer,
                        status: Some(status(&h.response["status"])),
                        resp_headers: Some(object(&h.response["headers"], "нет заголовков")),
                        ..Source::default()
                    },
                ];
                if !h.response.is_null() && !h.extra {
                    s.odd.push(miss(
                        if last {
                            "hasExtraInfo"
                        } else {
                            "redirectHasExtraInfo"
                        },
                        "true",
                        "нет",
                    ));
                }
                if h.early {
                    s.odd.push(miss(
                        "responseReceived",
                        "нет: ответ в redirectResponse",
                        "есть у звена перенаправления",
                    ));
                }
                out.push(s);
            }
        }
        out
    }
}

fn answer(m: &Value) -> Got<Value> {
    match m.get("error") {
        Some(e) => Err(e["message"].as_str().unwrap_or("ошибка без текста").into()),
        None => Ok(m["result"].clone()),
    }
}

fn object(v: &Value, why: &str) -> Got<Headers> {
    v.as_object()
        .filter(|o| !o.is_empty())
        .map(|o| {
            o.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                .collect()
        })
        .ok_or(why.into())
}

fn arg(v: &Value) -> String {
    match &v["value"] {
        Value::String(s) => s.clone(),
        Value::Null => v["description"].as_str().unwrap_or("").to_string(),
        x => x.to_string(),
    }
}

/// `at` — кадр стека или описание исключения: место в обоих считается с нуля.
fn entry(kind: &str, text: String, at: Got<&Value>, stack: &Value) -> Entry {
    let num = |k: &str| {
        at.clone()
            .and_then(|a| a[k].as_u64().map(|n| n + 1).ok_or(format!("нет {k}")))
    };
    Entry {
        kind: kind.into(),
        text,
        url: at
            .clone()
            .and_then(|a| a["url"].as_str().map(String::from).ok_or("нет url".into())),
        line: num("lineNumber"),
        column: Some(num("columnNumber")),
        stack: stack["callFrames"]
            .as_array()
            .ok_or("нет stackTrace".into())
            .map(|l| {
                l.iter()
                    .map(|f| {
                        let n = |k: &str| f[k].as_u64().map_or(0, |n| n + 1);
                        let url = f["url"].as_str().unwrap_or("").to_string();
                        (url, n("lineNumber"), n("columnNumber"))
                    })
                    .collect()
            }),
    }
}

/// `postData` — текст; тело, которое не UTF-8, Chrome 157 отдаёт по знаку на байт.
fn post_text(t: &str) -> Vec<u8> {
    let one: Option<Vec<u8>> = t.chars().map(|c| u8::try_from(c).ok()).collect();
    one.filter(|b| std::str::from_utf8(b).is_err())
        .unwrap_or_else(|| t.as_bytes().to_vec())
}

/// Какие заголовки провода Chrome 157 ещё не знает в `requestWillBeSent` (снято сырым CDP, два прогона согласны):
/// их добавляет сетевой слой. Остальные обязаны там быть, с тем же значением.
pub fn late(path: &str, name: &str) -> bool {
    match name {
        "accept" => !matches!(path, "/sse" | "/w.js"),
        "accept-encoding" | "accept-language" | "connection" | "content-length" | "cookie"
        | "host" | "origin" | "sec-fetch-dest" | "sec-fetch-mode" | "sec-fetch-site"
        | "sec-fetch-user" => true,
        // после перенаправления заголовки страницы восстановлены не все
        "sec-ch-ua" | "sec-ch-ua-mobile" | "sec-ch-ua-platform" => {
            matches!(path, "/after302" | "/after307")
        }
        "content-type" => path == "/after307",
        "referer" | "user-agent" => path == "/w.js",
        "cache-control" | "pragma" => path == "/sse",
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::check::{Rules, console, failed_loads, requests};
    use crate::capture::truth::{End, Truth};

    const RULES: Rules = Rules {
        listed: false,
        head_in_size: true,
        head_only: &[],
        no_size: &[],
        hidden: &[],
        late,
        closing: false,
    };
    const CASES: &[(&str, &str)] = &[("POST", "/r307"), ("POST", "/after307"), ("GET", "/ws")];

    fn list(v: &[(&str, &str)]) -> Headers {
        v.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    fn truth() -> Vec<Truth> {
        let t = |method: &str, url: &str, status, resp: &[(&str, &str)], plain: &[u8], end| Truth {
            method: method.into(),
            url: url.into(),
            headers: list(&[("Host", "h"), ("X-A", "1")]),
            body: if method == "POST" {
                b"q".to_vec()
            } else {
                vec![]
            },
            status: Some(status),
            resp_headers: list(resp),
            head_len: 50,
            wire: plain.to_vec(),
            plain: plain.to_vec(),
            frames: vec![],
            gone: false,
            close: None,
            end,
        };
        let to = [("Location", "/after307")];
        let two = [("Set-Cookie", "a=1"), ("X-M", "1"), ("X-M", "2")];
        let up = [("Upgrade", "websocket")];
        vec![
            t("POST", "http://h/r307", 307, &to, b"", End::Done),
            t("POST", "http://h/after307", 200, &two, b"ok", End::Done),
            t("GET", "ws://h/ws", 101, &up, b"", End::Frames),
        ]
    }

    /// События Chrome на тот же обмен; ответы клиенту — строками `Post` и `Body`.
    fn events() -> Vec<(&'static str, Value)> {
        let request = |p: &str| {
            json!({"method": "POST", "url": format!("http://h{p}"), "headers": {"X-A": "1"}, "hasPostData": true,
                "postData": "q", "postDataEntries": [{"bytes": "cQ=="}]})
        };
        let wire = json!({"Host": "h", "X-A": "1"});
        vec![
            (
                "Network.requestWillBeSent",
                json!({"requestId": "1", "request": request("/r307")}),
            ),
            (
                "Network.requestWillBeSentExtraInfo",
                json!({"requestId": "1", "headers": wire}),
            ),
            (
                "Network.responseReceivedExtraInfo",
                json!({"requestId": "1", "statusCode": 307, "headers": {"Location": "/after307"}}),
            ),
            (
                "Network.requestWillBeSent",
                json!({"requestId": "1", "request": request("/after307"), "redirectHasExtraInfo": true,
                    "redirectResponse": {"status": 307, "headers": {"Location": "/after307"}}}),
            ),
            (
                "Network.requestWillBeSentExtraInfo",
                json!({"requestId": "1", "headers": wire}),
            ),
            (
                "Network.responseReceivedExtraInfo",
                json!({"requestId": "1", "statusCode": 200, "headers": {"Set-Cookie": "a=1", "X-M": "1\n2"}}),
            ),
            (
                "Network.responseReceived",
                json!({"requestId": "1", "hasExtraInfo": true, "response": {"status": 200, "headers": {"X-M": "1, 2"}}}),
            ),
            (
                "Network.dataReceived",
                json!({"requestId": "1", "dataLength": 2}),
            ),
            (
                "Network.loadingFinished",
                json!({"requestId": "1", "encodedDataLength": 52}),
            ),
            ("Post", json!({"postData": "q", "base64Encoded": false})),
            ("Body", json!({"body": "ok", "base64Encoded": false})),
            (
                "Network.webSocketCreated",
                json!({"requestId": "2", "url": "ws://h/ws"}),
            ),
            (
                "Network.webSocketWillSendHandshakeRequest",
                json!({"requestId": "2", "request": {"headers": wire}}),
            ),
            (
                "Network.webSocketHandshakeResponseReceived",
                json!({"requestId": "2", "response": {"status": 101, "headers": {"Upgrade": "websocket"}}}),
            ),
            ("Network.webSocketClosed", json!({"requestId": "2"})),
        ]
    }

    /// Слушающий сокет живёт вместе с клиентом: иначе его запросы уйдут в оборванное соединение.
    fn client() -> (std::net::TcpListener, Cdp) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let b = Cdp {
            wire: Wire::Tcp(TcpStream::connect(l.local_addr().unwrap()).unwrap()),
            rx: channel().1,
            id: 0,
            asks: HashMap::new(),
            chains: BTreeMap::new(),
            console: Vec::new(),
            collect: true,
            limit: CALL,
        };
        (l, b)
    }

    /// Поля несовпадений после порчи событий.
    fn after(spoil: impl FnOnce(&mut Vec<(&'static str, Value)>)) -> Vec<String> {
        let (_l, mut b) = client();
        let mut all = events();
        spoil(&mut all);
        for (name, p) in all {
            let post = match name {
                "Post" => true,
                "Body" => false,
                _ => {
                    b.event(name, &p, "").unwrap();
                    continue;
                }
            };
            let id = b
                .asks
                .iter()
                .find(|a| matches!(a.1, Ask::Post(_)) == post)
                .map(|a| *a.0);
            b.take(json!({"id": id, "result": p})).unwrap();
        }
        requests(&truth(), &b.seen(), CASES, RULES)
            .into_iter()
            .flat_map(|i| i.misses)
            .map(|m| m.field)
            .collect()
    }

    #[test]
    fn chrome_events_are_green() {
        assert_eq!(after(|_| {}), Vec::<String>::new());
    }

    #[test]
    fn each_event_is_checked_next_to_extra_info() {
        let set = |i: usize, at: &'static str, v: Value| {
            after(move |e| *e[i].1.pointer_mut(at).unwrap() = v)
        };
        assert_eq!(
            set(0, "/request/headers", json!({"X-A": "2"})),
            ["requestWillBeSent: заголовки запроса"]
        );
        assert_eq!(
            set(3, "/request/headers", json!({"X-A": "1", "Host": "h"})),
            ["requestWillBeSent: заголовки запроса"],
            "Host у Chrome здесь ещё нет"
        );
        assert_eq!(
            set(6, "/response/status", json!(0)),
            ["responseReceived: статус"]
        );
        assert_eq!(
            set(
                6,
                "/response/headers",
                json!({"X-M": "1, 2", "Set-Cookie": "a=1"})
            ),
            ["responseReceived: заголовки ответа"]
        );
        assert_eq!(set(6, "/hasExtraInfo", json!(false)), ["hasExtraInfo"]);
        assert_eq!(set(5, "/statusCode", json!(204)), ["статус"]);
        assert_eq!(
            set(4, "/headers", json!({"X-A": "1"})),
            ["заголовки запроса"]
        );
        assert_eq!(
            after(|e| drop(e.remove(4))),
            ["заголовки запроса"],
            "ExtraInfo не заменить событием"
        );
    }

    #[test]
    fn post_data_is_checked_in_the_event_and_in_the_answer() {
        assert_eq!(
            after(|e| e[9].1 = json!({"postData": "w"})),
            ["тело запроса"]
        );
        assert_eq!(
            after(|e| drop(e.remove(9))),
            ["тело запроса"],
            "клиент спрашивает, хотя тело есть в событии"
        );
        assert_eq!(
            after(|e| e[3].1["request"]["postData"] = json!("w")),
            ["postData: тело запроса"]
        );
        assert_eq!(
            after(|e| e[3].1["request"]["postDataEntries"] = Value::Null),
            ["requestWillBeSent: тело запроса"]
        );
        assert_eq!(post_text("тело"), "тело".as_bytes());
        assert_eq!(post_text("\u{0}\u{ff}"), [0, 255]);
    }

    #[test]
    fn redirect_keeps_the_id_and_brings_the_answer() {
        let other = after(|e| {
            for x in &mut e[3..9] {
                x.1["requestId"] = json!("9");
            }
            let r = json!({"requestId": "1", "hasExtraInfo": true, "response": e[3].1["redirectResponse"]});
            e.insert(3, ("Network.responseReceived", r));
        });
        assert!(other.contains(&"redirectFrom".to_string()), "{other:?}");
        let none = after(|e| e[3].1["redirectResponse"] = Value::Null);
        assert_eq!(
            none,
            [
                "redirectResponse: статус",
                "redirectResponse: заголовки ответа"
            ]
        );
        assert_eq!(
            after(|e| {
                let r = json!({"requestId": "1", "hasExtraInfo": true, "response": e[3].1["redirectResponse"]});
                e.insert(3, ("Network.responseReceived", r));
            }),
            ["responseReceived"]
        );
    }

    #[test]
    fn socket_end_and_body_size_are_checked() {
        assert_eq!(after(|e| drop(e.pop())), ["webSocketClosed"]);
        let broken = json!({"requestId": "2", "errorMessage": "x"});
        assert_eq!(
            after(|e| e.push(("Network.webSocketFrameError", broken))),
            ["ошибка"]
        );
        assert_eq!(after(|e| e[7].1["dataLength"] = json!(1)), ["размер тела"]);
    }

    /// Форма события — с записи Chrome 157 (отказ соединения); текст ответа 404 и адрес подставлены.
    #[test]
    fn failed_load_comes_from_the_log_event() {
        let event = json!({"method": "Log.entryAdded", "params": {"entry": {
            "source": "network", "level": "error",
            "text": "Failed to load resource: the server responded with a status of 404 (Not Found)",
            "timestamp": 1797328987677.38, "url": "http://h/missing", "networkRequestId": "232313.50"
        }}, "sessionId": "C511797AE6B14EF8DB123AF3C9BA54C8"});
        let mut log = truth();
        log.truncate(1);
        (log[0].url, log[0].status) = ("http://h/missing".into(), Some(404));
        let red = |events: &[Value]| {
            let (_l, mut b) = client();
            for e in events {
                b.take(e.clone()).unwrap();
            }
            console(&[], &failed_loads(&log), &b.console, "http://h/con.js", true)
                .into_iter()
                .filter(|i| i.what != "порядок вызовов")
                .flat_map(|i| i.misses)
                .map(|m| m.field)
                .collect::<Vec<_>>()
        };
        let spoil = |k: &str, v: Value| {
            let mut e = event.clone();
            e["params"]["entry"][k] = v;
            red(&[e])
        };
        assert!(red(std::slice::from_ref(&event)).is_empty());
        assert_eq!(red(&[]), ["запись"], "событие не пришло");
        assert_eq!(red(&[event.clone(), event.clone()]), ["запись"], "лишняя");
        assert_eq!(spoil("url", json!("http://h/other")), ["адрес"]);
        assert_eq!(spoil("url", Value::Null), ["адрес"]);
        assert_eq!(spoil("level", json!("warning")), ["вид"]);
        assert_eq!(spoil("source", json!("other")), ["запись"]);
    }

    /// Порт 1 на 127.0.0.1 никто не слушает: отказ — ошибка с причиной моста, а не пропуск.
    #[test]
    fn refused_bridge_is_an_error() {
        if Command::new("wslpath").args(["-w", "/"]).output().is_err() {
            eprintln!("мост Windows: не проверено — не WSL");
            return;
        }
        let why = Cdp::bridged(1, "/").err().expect("соединение не могло открыться");
        assert!(why.starts_with("CDP: ") && why.contains("мост Windows: "), "{why}");
    }

    /// Мост-замена: открывает веб-сокет, дочитывает рукопожатие и выполняет `then`.
    fn session(then: &str) -> Cdp {
        let mut c = Command::new("sh");
        c.arg("-c").arg(format!(
            "printf 'HTTP/1.1 101 x\\r\\n\\r\\n'; while read -r l && [ ${{#l}} -gt 1 ]; do :; done; {then}"
        ));
        let (bridge, output) = Bridge::spawn(c).unwrap();
        Cdp::over(Wire::Bridge(bridge), output, 1, "/").unwrap()
    }

    #[test]
    fn bridge_lost_in_the_middle_is_a_named_error() {
        // первый байт вызова дошёл — мост обрывается
        let lost = |end: &str| {
            let mut b = session(&format!("head -c 1 >/dev/null; {end}"));
            let start = Instant::now();
            let why = b.call("Browser.getVersion", json!({}), "").unwrap_err();
            assert!(start.elapsed() < CALL / 2, "ждали срока вызова: {why}");
            why
        };
        let why = lost("echo обрыв >&2; exit 1");
        assert_eq!(why, "Browser.getVersion: соединение закрыто; мост Windows: обрыв");
        let why = lost("exit 3");
        assert!(why.contains("соединение закрыто; мост Windows: вышел: "), "{why}");
    }

    #[test]
    fn expired_call_names_the_bridge_state() {
        let mut b = session("cat >/dev/null");
        b.limit = Duration::from_millis(200);
        let why = b.call("Browser.getVersion", json!({}), "").unwrap_err();
        assert!(why.contains("нет ответа") && why.ends_with("; мост Windows: работает"), "{why}");
    }

    #[test]
    fn own_children_are_seen_and_awaited() {
        let c = Command::new("sh")
            .args(["-c", "sleep 0.5 & wait"])
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let kid = Kid(c);
        until(Duration::from_secs(5), || {
            descendants(kid.0.id()).len() == 1
        });
        let kids = descendants(kid.0.id());
        assert_eq!(kids.len(), 1, "дочерний sleep");
        drop(kid);
        let left = processes();
        assert!(
            !left
                .iter()
                .any(|p| (p.pid, p.start) == (kids[0].pid, kids[0].start))
        );
        assert!(gone("/нет/такого/каталога/", Duration::ZERO));
    }
}
