//! `untra cdp`: события страницы уходят по готовности, без следующей команды клиента. Клиент шлёт только
//! `Page.navigate` и ждёт: `load` позже ответа (асинхронный скрипт отдаётся с задержкой), запись консоли из таймера,
//! запрос скрипта и навигация, начатая страницей после `load`, — всё приходит само и в порядке Chrome 157.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Задержка ответа на `/slow.js`: дольше, чем движок ждёт после загрузки до ответа на `Page.navigate`.
const SLOW: Duration = Duration::from_millis(2500);

/// Задержки ответов `/r1`, `/r2`, `/r3` страницы `/idle`.
const IDLE_DELAYS: [Duration; 3] = [Duration::from_millis(300), Duration::from_millis(600), Duration::from_millis(900)];

/// Задача JS страницы `/busy` крутится столько (цикл по `performance.now()`), ответ `/late` приходит посреди неё.
const BUSY_MS: u64 = 4000;
/// Задержка ответа `/late` (запрос начат до задачи, ответ — во время неё).
const LATE: Duration = Duration::from_millis(1000);
/// Тело `/blank.js`.
const BLANK_JS: &str = "window.blank = 1;";
/// Страница `/busy`: после `load` запрос `/late`, затем задача на `BUSY_MS`, по её концу — запрос `/after`.
static BUSY_PAGE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "<!DOCTYPE html><title>busy</title><script>onload = () => {{ fetch('/late'); setTimeout(() => {{ \
         const t = performance.now(); while (performance.now() - t < {BUSY_MS}) {{}} fetch('/after'); }}, 100); }};</script>"
    )
});

/// Страница `/spin` после `load` занята `SPIN_TASKS` задачами встык (`MessageChannel`) по `SPIN_MS`; каждая в конце
/// начинает запрос `/spun<номер>` — его `Network.requestWillBeSent` уходит с потока страницы сразу (`NetFirst`), это
/// отметка хода страницы в потоке событий, — и пишет в консоль свой номер.
const SPIN_MS: u64 = 150;
const SPIN_TASKS: usize = 20;
static SPIN_PAGE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "<!DOCTYPE html><title>spin</title><script>onload = () => {{ const c = new MessageChannel(); let n = 0; \
         c.port1.onmessage = () => {{ const t = performance.now(); while (performance.now() - t < {SPIN_MS}) {{}} \
         fetch('/spun' + n); console.log('spin' + n); if (++n < {SPIN_TASKS}) c.port2.postMessage(0); }}; c.port2.postMessage(0); }};</script>"
    )
});

/// Страница `/endless` после `load` занята короткими задачами встык (`MessageChannel`), каждая пишет в консоль свой номер
/// и начинает запрос `/more`. Сама она не затихает: останавливает её ответ: `stopped` — тест получил события
/// ([`ENDLESS_SEEN`]), `gave up` — прошло [`ENDLESS_CAP`]; ответ страница пишет последним.
static ENDLESS_PAGE: &str = "<!DOCTYPE html><title>endless</title><script>onload = () => { const c = new MessageChannel(); let n = 0, stop = ''; \
    c.port1.onmessage = () => { if (stop) return console.log(stop); const t = performance.now(); while (performance.now() - t < 20) {} \
    console.log('spin' + n++); fetch('/more').then(r => r.text()).then(t => stop ||= t); c.port2.postMessage(0); }; c.port2.postMessage(0); };</script>";
/// Клиент получил `load` и записи занятой страницы `/endless`.
static ENDLESS_SEEN: AtomicBool = AtomicBool::new(false);
/// Предел занятости `/endless`: не мера задержки, а конец заведомо проваленного теста.
const ENDLESS_CAP: Duration = Duration::from_secs(15);

/// Сайт: `/` с асинхронным скриптом `/slow.js` (держит `load`), таймером консоли и уходом на `/next` после `load`.
/// Возвращает порт и момент, когда отдан `/slow.js`.
fn site() -> (u16, Arc<Mutex<Option<Instant>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let served = Arc::new(Mutex::new(None));
    let mark = served.clone();
    let endless = Arc::new(Mutex::new(None::<Instant>));
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let (mark, endless) = (mark.clone(), endless.clone());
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
                let (ctype, body) = match path.as_str() {
                    "/" => ("text/html", "<!DOCTYPE html><title>a</title><script async src=/slow.js></script>\
                        <script>setTimeout(() => console.log('timer'), 300); onload = () => setTimeout(() => location.href = '/next', 100);</script>"),
                    "/slow.js" => {
                        std::thread::sleep(SLOW);
                        *mark.lock().unwrap() = Some(Instant::now());
                        ("text/javascript", "window.slow = 1;")
                    }
                    "/next" => ("text/html", "<!DOCTYPE html><title>b</title><p>b"),
                    // Уход страницы на адрес, закрывающий соединение без ответа.
                    "/fail" => ("text/html", "<!DOCTYPE html><title>f</title><script>onload = () => setTimeout(() => location.href = '/drop', 100);</script>"),
                    "/drop" => return,
                    // Тишина сети: после `DOMContentLoaded` три запроса, ответы через `IDLE_DELAYS`.
                    "/idle" => ("text/html", "<!DOCTYPE html><title>i</title><script>addEventListener('DOMContentLoaded', () => { for (const r of ['r1', 'r2', 'r3']) fetch('/' + r); });</script>"),
                    "/busy" => ("text/html", BUSY_PAGE.as_str()),
                    "/spin" => ("text/html", SPIN_PAGE.as_str()),
                    "/endless" => {
                        *endless.lock().unwrap() = Some(Instant::now());
                        ("text/html", ENDLESS_PAGE)
                    }
                    "/more" if ENDLESS_SEEN.load(SeqCst) => ("text/plain", "stopped"),
                    "/more" if endless.lock().unwrap().is_some_and(|t| t.elapsed() > ENDLESS_CAP) => ("text/plain", "gave up"),
                    // Ответ на `fetch` с другого источника (пустая вкладка): CORS разрешён.
                    "/cors" => ("text/plain", "cors"),
                    // Скрипт, вставленный в пустую вкладку.
                    "/blank.js" => ("text/javascript", BLANK_JS),
                    "/late" => {
                        std::thread::sleep(LATE);
                        ("text/plain", "late")
                    }
                    "/r1" | "/r2" | "/r3" => {
                        std::thread::sleep(IDLE_DELAYS[usize::from(path.as_bytes()[2] - b'1')]);
                        ("text/plain", "r")
                    }
                    _ => ("text/plain", ""),
                };
                let cors = if path == "/cors" { "Access-Control-Allow-Origin: *\r\n" } else { "" };
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\n{cors}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    (port, served)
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
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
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

fn call(s: &mut TcpStream, id: i64, session: Option<&str>, method: &str, params: Value) -> Value {
    let mut m = json!({"id": id, "method": method, "params": params});
    if let Some(sid) = session {
        m["sessionId"] = json!(sid);
    }
    send(s, m);
    loop {
        let v = recv(s);
        if v["id"] == id {
            return v;
        }
    }
}

fn connect(cdp: &Cdp) -> TcpStream {
    let r = http_get(cdp.port, "/json/version");
    let v: Value = serde_json::from_str(r.split_once("\r\n\r\n").unwrap().1).unwrap();
    let ws = v["webSocketDebuggerUrl"].as_str().unwrap().to_string();
    let path = ws.split_once(&format!("127.0.0.1:{}", cdp.port)).unwrap().1.to_string();
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    // Событие, не пришедшее само, — сбой, а не зависание теста.
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", cdp.port).unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    s
}

/// Имя события; у `lifecycleEvent` — с именем этапа, у `Network.*` — с путём запроса, где он есть.
fn name(e: &Value) -> String {
    let m = e["method"].as_str().unwrap_or("");
    match (e["params"]["name"].as_str(), e["params"]["request"]["url"].as_str()) {
        (Some(n), _) if m == "Page.lifecycleEvent" => format!("{m}:{n}"),
        (_, Some(u)) => format!("{m}:{}", u.rsplit('/').next().unwrap_or("")),
        _ => m.to_string(),
    }
}

#[track_caller]
fn pos(names: &[String], from: usize, n: &str) -> usize {
    match names[from..].iter().position(|x| x == n) {
        Some(i) => from + i,
        None => panic!("нет {n} после {from}: {names:?}"),
    }
}

#[test]
fn lifecycle_network_console_and_page_navigation_arrive_without_commands() {
    let (port, served) = site();
    let cdp = start();
    let mut s = connect(&cdp);
    let r = call(&mut s, 1, None, "Target.createTarget", json!({"url": "about:blank"}));
    let tid = r["result"]["targetId"].as_str().unwrap().to_string();
    let r = call(&mut s, 2, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
    let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    for (i, m) in ["Page.enable", "Runtime.enable", "Network.enable"].iter().enumerate() {
        call(&mut s, 3 + i as i64, Some(&sid), m, json!({}));
    }
    call(&mut s, 6, Some(&sid), "Page.setLifecycleEventsEnabled", json!({"enabled": true}));
    let base = format!("http://127.0.0.1:{port}");
    // Дальше клиент только читает: ни одной команды после `Page.navigate`.
    send(&mut s, json!({"id": 10, "method": "Page.navigate", "params": {"url": format!("{base}/")}, "sessionId": sid}));
    let mut evs = Vec::new();
    let mut at = Vec::new();
    let mut stops = 0;
    while stops < 2 {
        let e = recv(&mut s);
        at.push(Instant::now());
        if e["method"] == "Page.frameStoppedLoading" {
            stops += 1;
        }
        evs.push(e);
    }
    let names: Vec<String> = evs.iter().map(|e| if e["id"] == 10 { "reply".to_string() } else { name(e) }).collect();
    let reply = pos(&names, 0, "reply");
    assert!(evs[reply]["result"]["errorText"].is_null(), "{:?}", evs[reply]);

    // Первый документ: одна пара Started/Stopped; DCL и load — событие главного кадра раньше `lifecycleEvent`
    // (`inspector_page_agent.cc:1098-1113`); `frameStoppedLoading` — после `load` (`ProgressTracker::ProgressCompleted`).
    let started = pos(&names, 0, "Page.frameStartedLoading");
    let dcl = pos(&names, started, "Page.domContentEventFired");
    assert_eq!(names[dcl + 1], "Page.lifecycleEvent:DOMContentLoaded", "{names:?}");
    let timer = pos(&names, reply, "Runtime.consoleAPICalled");
    let slow = pos(&names, pos(&names, started, "Network.requestWillBeSent:slow.js"), "Network.loadingFinished");
    let load = pos(&names, reply, "Page.loadEventFired");
    assert_eq!(names[load + 1], "Page.lifecycleEvent:load", "{names:?}");
    let stop = pos(&names, load, "Page.frameStoppedLoading");
    assert_eq!(stop, load + 2, "{names:?}");
    assert!(reply < load && timer < load && slow < load, "{names:?}");
    assert_eq!(names[..stop].iter().filter(|n| n.ends_with("StartedLoading")).count(), 1, "{names:?}");
    assert_eq!(evs[timer]["params"]["args"][0]["value"], "timer");

    // `load` пришёл по готовности: вскоре после ответа `/slow.js`, а не при следующей команде (её нет).
    let served = served.lock().unwrap().expect("/slow.js отдан");
    assert!(at[load] > served && at[load] - served < Duration::from_millis(1000), "load через {:?} после /slow.js", at[load].checked_duration_since(served));

    // Навигация, начатая страницей после `load`: запрос кадра, новая загрузка и её завершение — тоже сами.
    let req = pos(&names, stop, "Page.frameRequestedNavigation");
    assert_eq!(evs[req]["params"]["reason"], "scriptInitiated", "{:?}", evs[req]);
    let started2 = pos(&names, req, "Page.frameStartedLoading");
    let nav2 = pos(&names, started2, "Page.frameNavigated");
    assert_eq!(evs[nav2]["params"]["frame"]["url"], format!("{base}/next"));
    let load2 = pos(&names, nav2, "Page.loadEventFired");
    assert_eq!(names[load2 + 1], "Page.lifecycleEvent:load", "{names:?}");
    assert_eq!(names.len(), load2 + 3, "{names:?}");
    assert_eq!(names[load2 + 2], "Page.frameStoppedLoading", "{names:?}");
}

/// Цель с сессией: `Target.createTarget` about:blank и `attachToTarget` (flatten); после — `Page.enable` и `Network.enable`.
fn open_target(s: &mut TcpStream, id: i64) -> (String, String) {
    let r = call(s, id, None, "Target.createTarget", json!({"url": "about:blank"}));
    let tid = r["result"]["targetId"].as_str().unwrap().to_string();
    let r = call(s, id + 1, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
    let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    call(s, id + 2, Some(&sid), "Page.enable", json!({}));
    call(s, id + 3, Some(&sid), "Network.enable", json!({}));
    (tid, sid)
}

/// `timestamp` события `i`.
fn ts(evs: &[Value], i: usize) -> f64 {
    evs[i]["params"]["timestamp"].as_f64().unwrap_or_else(|| panic!("нет timestamp: {:?}", evs[i]))
}

/// Тишина сети (`IdlenessDetector`, Blink 157): после `DOMContentLoaded` запросов три; `networkAlmostIdle` — когда их
/// стало не больше 2 и так 0,5 с, `networkIdle` — когда ни одного 0,5 с; отметка каждого — начало тишины (исход
/// запроса, после которого она наступила), событие — по её окну, без команд клиента. Отметка `loadEventFired` и
/// `domContentEventFired` — та же, что у их `lifecycleEvent` (момент события в странице).
#[test]
fn network_idle_after_quiet_window_with_quiet_start_timestamp() {
    let (port, _) = site();
    let cdp = start();
    let mut s = connect(&cdp);
    let (_, sid) = open_target(&mut s, 1);
    call(&mut s, 5, Some(&sid), "Page.setLifecycleEventsEnabled", json!({"enabled": true}));
    send(&mut s, json!({"id": 10, "method": "Page.navigate", "params": {"url": format!("http://127.0.0.1:{port}/idle")}, "sessionId": sid}));
    let mut evs = Vec::new();
    let mut at = Vec::new();
    // До `networkIdle` документа навигации (у начального about:blank — своя тишина, до её `frameNavigated`).
    let mut committed = false;
    while !(committed && evs.last().is_some_and(|e: &Value| name(e) == "Page.lifecycleEvent:networkIdle")) {
        let e = recv(&mut s);
        committed |= e["method"] == "Page.frameNavigated";
        at.push(Instant::now());
        evs.push(e);
    }
    let names: Vec<String> = evs.iter().map(|e| if e["id"] == 10 { "reply".to_string() } else { name(e) }).collect();
    let reply = pos(&names, 0, "reply");
    let commit = (0..names.len()).rev().find(|&i| names[i] == "Page.frameNavigated").unwrap();
    let loader = evs[commit]["params"]["frame"]["loaderId"].clone();
    let dcl = pos(&names, commit, "Page.domContentEventFired");
    assert_eq!(names[dcl + 1], "Page.lifecycleEvent:DOMContentLoaded", "{names:?}");
    assert_eq!(ts(&evs, dcl), ts(&evs, dcl + 1), "одна отметка у domContentEventFired и его lifecycleEvent");
    let load = pos(&names, dcl, "Page.loadEventFired");
    assert_eq!(names[load + 1], "Page.lifecycleEvent:load", "{names:?}");
    assert_eq!(ts(&evs, load), ts(&evs, load + 1), "одна отметка у loadEventFired и его lifecycleEvent");
    assert!(ts(&evs, dcl) <= ts(&evs, load), "{names:?}");

    let almost = pos(&names, load, "Page.lifecycleEvent:networkAlmostIdle");
    let idle = names.len() - 1;
    assert_eq!(names[idle], "Page.lifecycleEvent:networkIdle");
    assert!(almost < idle && reply < idle, "{names:?}");
    for i in [almost, idle] {
        assert_eq!(evs[i]["params"]["loaderId"], loader, "{:?}", evs[i]);
    }
    assert_eq!(names[commit..].iter().filter(|n| n.contains("networkAlmostIdle") || n.contains("networkIdle")).count(), 2, "раз на документ: {names:?}");

    // Начало тишины — исход запроса, после которого она наступила: `/r1` (осталось 2) и `/r3` (ни одного).
    let finished = |path: &str| {
        // Запросы из `DOMContentLoaded` — и до `frameNavigated`: разбор документа здесь идёт до ответа навигации.
        let sent = pos(&names, pos(&names, 0, "Network.requestWillBeSent:idle"), &format!("Network.requestWillBeSent:{path}"));
        let id = &evs[sent]["params"]["requestId"];
        (sent..names.len()).find(|&i| names[i] == "Network.loadingFinished" && evs[i]["params"]["requestId"] == *id).unwrap_or_else(|| panic!("нет исхода {path}: {names:?}"))
    };
    let (r1, r3) = (finished("r1"), finished("r3"));
    assert!((ts(&evs, almost) - ts(&evs, r1)).abs() < 0.03, "networkAlmostIdle {} при исходе /r1 {}", ts(&evs, almost), ts(&evs, r1));
    assert!((ts(&evs, idle) - ts(&evs, r3)).abs() < 0.03, "networkIdle {} при исходе /r3 {}", ts(&evs, idle), ts(&evs, r3));
    // Событие — после окна тишины 0,5 с, в которое запросов не было.
    assert!(at[idle] - at[r3] >= Duration::from_millis(450), "networkIdle через {:?} после исхода /r3", at[idle] - at[r3]);
    assert!(at[almost] - at[r1] >= Duration::from_millis(450), "networkAlmostIdle через {:?} после исхода /r1", at[almost] - at[r1]);
    assert!(!names[r3..idle].iter().any(|n| n.starts_with("Network.requestWillBeSent")), "{names:?}");
}

/// `Page.setLifecycleEventsEnabled(true)` повторяет наступившее у загруженного документа (`inspector_page_agent.cc:591-625`):
/// commit, DOMContentLoaded, load, networkAlmostIdle, networkIdle со своими отметками — включившей сессии, до ответа.
#[test]
fn lifecycle_enable_replays_loaded_document() {
    let (port, _) = site();
    let cdp = start();
    let mut s = connect(&cdp);
    let (tid, sid) = open_target(&mut s, 1);
    send(&mut s, json!({"id": 10, "method": "Page.navigate", "params": {"url": format!("http://127.0.0.1:{port}/idle")}, "sessionId": sid}));
    let mut evs = Vec::new();
    while evs.last().is_none_or(|e: &Value| e["method"] != "Page.loadEventFired") {
        evs.push(recv(&mut s));
    }
    let dcl = evs.iter().find(|e| e["method"] == "Page.domContentEventFired").expect("domContentEventFired")["params"]["timestamp"].clone();
    let load = evs.last().unwrap()["params"]["timestamp"].clone();
    assert!(evs.iter().all(|e| e["method"] != "Page.lifecycleEvent"), "lifecycleEvent до включения: {evs:?}");
    // Ответы `/r1`..`/r3` и окно тишины после последнего.
    std::thread::sleep(IDLE_DELAYS[2] + Duration::from_millis(1000));
    send(&mut s, json!({"id": 20, "method": "Page.setLifecycleEventsEnabled", "params": {"enabled": true}, "sessionId": sid}));
    let mut replay = Vec::new();
    loop {
        let e = recv(&mut s);
        if e["id"] == 20 {
            break;
        }
        if e["method"] == "Page.lifecycleEvent" {
            replay.push(e["params"].clone());
        }
    }
    let got: Vec<&str> = replay.iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(got, ["commit", "DOMContentLoaded", "load", "networkAlmostIdle", "networkIdle"], "{replay:?}");
    assert!(replay.iter().all(|p| p["frameId"] == tid.as_str()), "{replay:?}");
    assert_eq!(replay[1]["timestamp"], dcl, "отметка DOMContentLoaded — та, что при событии");
    assert_eq!(replay[2]["timestamp"], load, "отметка load — та, что при событии");
    let t: Vec<f64> = replay.iter().map(|p| p["timestamp"].as_f64().unwrap()).collect();
    assert!(t[1] <= t[2] && t[3] < t[4], "{replay:?}");
}

/// Сбой навигации, начатой страницей: запрос документа (`requestId` = `loaderId`, `type` Document) закрыт
/// `loadingFailed`, затем `frameStoppedLoading` — без команд клиента. По `loadingFailed` запроса документа
/// Playwright снимает ожидание навигации после клика (`FrameManager.requestFailed` → `frameAbortedNavigation`).
#[test]
fn page_navigation_failure_closes_document_request() {
    let (port, _) = site();
    let cdp = start();
    let mut s = connect(&cdp);
    let (_, sid) = open_target(&mut s, 1);
    send(&mut s, json!({"id": 10, "method": "Page.navigate", "params": {"url": format!("http://127.0.0.1:{port}/fail")}, "sessionId": sid}));
    let mut evs: Vec<Value> = Vec::new();
    let mut stops = 0;
    while stops < 2 {
        let e = recv(&mut s);
        if e["method"] == "Page.frameStoppedLoading" {
            stops += 1;
        }
        evs.push(e);
    }
    let names: Vec<String> = evs.iter().map(name).collect();
    let req = pos(&names, 0, "Page.frameRequestedNavigation");
    let sent = pos(&names, req, "Network.requestWillBeSent:drop");
    let p = &evs[sent]["params"];
    assert_eq!(p["requestId"], p["loaderId"], "{p}");
    assert_eq!(p["type"], "Document", "{p}");
    let failed = pos(&names, sent, "Network.loadingFailed");
    assert_eq!(evs[failed]["params"]["requestId"], p["requestId"], "{:?}", evs[failed]);
    // Имя ошибки (`net::ERR_EMPTY_RESPONSE` у Chrome) — забота сети: `NetError::Http` его пока не несёт.
    assert!(!evs[failed]["params"]["errorText"].as_str().unwrap().is_empty(), "{:?}", evs[failed]);
    assert_eq!(names.last().unwrap(), "Page.frameStoppedLoading", "{names:?}");
    assert!(failed < names.len() - 1, "{names:?}");
}

/// Поток страницы занят задачей JS (`BUSY_MS`): ответ подресурса, пришедший во время неё, уходит клиенту сразу
/// (`Network.responseReceived` по отметке приёма — задолго до запроса `/after`, начатого концом задачи), а команда
/// браузера `Target.getTargets` не ждёт занятую страницу (ответ — тоже задолго до конца задачи). Журнал сети читается
/// не потоком страницы. Сроки — относительно конца задачи (она идёт по часам, а не по нагрузке машины).
#[test]
fn network_events_do_not_wait_for_busy_page_thread() {
    assert!(BUSY_MS > 2 * LATE.as_millis() as u64);
    let (port, _) = site();
    let cdp = start();
    let mut s = connect(&cdp);
    let (_, sid) = open_target(&mut s, 1);
    let r = call(&mut s, 10, Some(&sid), "Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/busy")}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    let mut late = None;
    let mut seen = Vec::new();
    let (mut response, mut after, mut targets) = (None, None, None);
    while after.is_none() {
        let e = recv(&mut s);
        let at = Instant::now();
        let n = name(&e);
        seen.push(n.clone());
        if n == "Network.requestWillBeSent:late" {
            late = Some((e["params"]["requestId"].as_str().unwrap().to_string(), at));
        }
        if e["method"] == "Network.responseReceived" && late.as_ref().is_some_and(|l| e["params"]["requestId"] == l.0.as_str()) {
            response = Some(at);
            // Задача ещё идёт: команда браузера отвечает, не дожидаясь её.
            send(&mut s, json!({"id": 20, "method": "Target.getTargets", "params": {}}));
            targets = Some((at, None));
        }
        if e["id"] == 20 {
            assert!(e["result"]["targetInfos"].as_array().is_some_and(|t| !t.is_empty()), "{e}");
            targets = targets.map(|(sent, _)| (sent, Some(at)));
        }
        if n == "Network.requestWillBeSent:after" {
            after = Some(at);
        }
    }
    assert!(late.is_some(), "нет запроса /late: {seen:?}");
    let (response, after) = (response.unwrap_or_else(|| panic!("нет ответа /late: {seen:?}")), after.unwrap());
    let answered = targets.unwrap().1.unwrap_or_else(|| panic!("Target.getTargets без ответа до конца задачи: {seen:?}"));
    // Ответ пришёл через ~LATE после запроса, а не по концу задачи (~BUSY_MS).
    assert!(after - response > Duration::from_millis(BUSY_MS / 2), "ответ /late за {:?} до конца задачи: {seen:?}", after - response);
    assert!(after - answered > Duration::from_millis(BUSY_MS / 4), "getTargets за {:?} до конца задачи", after - answered);
}

/// Пустая вкладка (документ создан без навигации): скрипт, вставленный `Runtime.evaluate`, и `fetch` из него дают
/// `Network.*`; тело скрипта доступно `Network.getResponseBody`. Тело `fetch` не проверяется: потоковый ответ
/// журнал `page` не хранит (`Tap::head`), это долг page, а не рассылки.
#[test]
fn blank_tab_reports_requests_from_evaluate() {
    let (port, _) = site();
    let cdp = start();
    let mut s = connect(&cdp);
    let (_, sid) = open_target(&mut s, 1);
    let expr = format!(
        "new Promise((ok, no) => {{ const s = document.createElement('script'); s.src = 'http://127.0.0.1:{port}/blank.js'; \
         s.onload = ok; s.onerror = no; document.documentElement.append(s); }}).then(() => fetch('http://127.0.0.1:{port}/cors')).then(r => r.text())"
    );
    send(&mut s, json!({"id": 10, "sessionId": sid, "method": "Runtime.evaluate", "params": {"expression": expr, "awaitPromise": true}}));
    // Для `blank.js` и `cors`: requestId, был ли responseReceived, был ли loadingFinished.
    let mut reqs: [(&str, Option<String>, bool, bool); 2] = [("blank.js", None, false, false), ("cors", None, false, false)];
    let mut answered = false;
    let mut seen = Vec::new();
    while !(answered && reqs.iter().all(|r| r.3)) {
        let e = recv(&mut s);
        let n = name(&e);
        seen.push(n.clone());
        if e["id"] == 10 {
            assert_eq!(e["result"]["result"]["value"], "cors", "{e}");
            answered = true;
        }
        for (file, id, responded, finished) in &mut reqs {
            if n == format!("Network.requestWillBeSent:{file}") {
                *id = e["params"]["requestId"].as_str().map(str::to_string);
            }
            let mine = id.as_deref().is_some_and(|i| e["params"]["requestId"] == i);
            if mine && e["method"] == "Network.loadingFailed" {
                panic!("{e}: {seen:?}");
            }
            *responded |= mine && e["method"] == "Network.responseReceived";
            *finished |= mine && e["method"] == "Network.loadingFinished";
        }
    }
    assert!(reqs.iter().all(|r| r.2), "нет responseReceived: {seen:?}");
    let r = call(&mut s, 11, Some(&sid), "Network.getResponseBody", json!({"requestId": reqs[0].1}));
    assert_eq!(r["result"]["body"], BLANK_JS, "{r}");
}

/// Перехват `Fetch` подресурса: `Network.requestWillBeSent` раньше `Fetch.requestPaused`, как у Chrome 157 — Blink
/// шлёт `requestWillBeSent` до запуска загрузки (`resource_fetcher.cc:2820` `WillSendRequest` →
/// `inspector_network_agent.cc:1463`), перехват — в браузере, на пути запроса (`devtools_url_loader_interceptor.cc`).
#[test]
fn request_will_be_sent_precedes_request_paused() {
    let (port, _) = site();
    let cdp = start();
    let mut s = connect(&cdp);
    let (_, sid) = open_target(&mut s, 1);
    let r = call(&mut s, 10, Some(&sid), "Fetch.enable", json!({"patterns": [{"urlPattern": "*/cors"}]}));
    assert!(r["error"].is_null(), "{r}");
    let expr = format!("fetch('http://127.0.0.1:{port}/cors'); 1");
    send(&mut s, json!({"id": 11, "sessionId": sid, "method": "Runtime.evaluate", "params": {"expression": expr}}));
    let mut seen = Vec::new();
    let paused = loop {
        let e = recv(&mut s);
        seen.push(name(&e));
        if e["method"] == "Fetch.requestPaused" {
            break e;
        }
    };
    assert!(seen.iter().any(|n| n == "Network.requestWillBeSent:cors"), "requestPaused раньше requestWillBeSent: {seen:?}");
    send(&mut s, json!({"id": 12, "sessionId": sid, "method": "Fetch.continueRequest", "params": {"requestId": paused["params"]["requestId"]}}));
    let (mut continued, mut finished) = (false, false);
    while !(continued && finished) {
        let e = recv(&mut s);
        if e["id"] == 12 {
            assert!(e["error"].is_null(), "{e}");
            continued = true;
        }
        assert_ne!(e["method"], "Network.loadingFailed", "{e}");
        finished |= e["method"] == "Network.loadingFinished";
    }
}

/// Страница без пауз занята короткими задачами: события, случившиеся до них (`load`), уходят клиенту между задачами,
/// а не когда страница затихнет. Мера — не часы, а место события среди отметок хода страницы (`/spun<n>`).
#[test]
fn events_reach_client_while_page_never_idles() {
    let (port, _) = site();
    let cdp = start();
    let mut s = connect(&cdp);
    let (_, sid) = open_target(&mut s, 1);
    call(&mut s, 5, Some(&sid), "Runtime.enable", json!({}));
    send(&mut s, json!({"id": 10, "method": "Page.navigate", "params": {"url": format!("http://127.0.0.1:{port}/spin")}, "sessionId": sid}));
    let (mut order, mut spun) = (Vec::new(), 0);
    while spun < SPIN_TASKS {
        let e = recv(&mut s);
        match e["method"].as_str() {
            // Считается `load` самой `/spin`: последний (первым может прийти `load` начального пустого документа).
            Some("Page.loadEventFired") => {
                order.retain(|e| e != "load");
                order.push("load".to_string());
            }
            Some("Runtime.consoleAPICalled") => {
                assert_eq!(e["params"]["args"][0]["value"], format!("spin{spun}"), "{order:?}");
                order.push(format!("spin{spun}"));
                spun += 1;
            }
            Some("Network.requestWillBeSent") => {
                let url = e["params"]["request"]["url"].as_str().unwrap_or_default();
                order.extend(url.rsplit_once('/').map(|(_, f)| f.to_string()).filter(|f| f.starts_with("spun")));
            }
            _ => {}
        }
    }
    let at = |n: &str| order.iter().position(|e| e == n).unwrap_or_else(|| panic!("нет {n}: {order:?}"));
    // Рассылка пропускает не больше одной задачи подряд: случившееся до задачи `n` уходит раньше конца задачи `n + 1`
    // (`load` — до задачи 0, запись `n` — до задачи `n + 1`), записи трёх задач разом не приходят.
    assert!(at("load") < at("spun1"), "load позже второй задачи: {order:?}");
    for n in 0..SPIN_TASKS - 2 {
        assert!(at(&format!("spin{n}")) < at(&format!("spun{}", n + 2)), "запись задачи {n} ждала две следующие: {order:?}");
    }
}

/// Страница занята задачами без пауз и затихает только после того, как клиент получил её `load` и записи консоли:
/// поток событий, задержанный до простоя, клиент увидит лишь за `gave up`. Длительность среза рассылки не важна.
#[test]
fn events_do_not_wait_for_page_idle() {
    let (port, _) = site();
    let cdp = start();
    let mut s = connect(&cdp);
    let (_, sid) = open_target(&mut s, 1);
    call(&mut s, 5, Some(&sid), "Runtime.enable", json!({}));
    send(&mut s, json!({"id": 10, "method": "Page.navigate", "params": {"url": format!("http://127.0.0.1:{port}/endless")}, "sessionId": sid}));
    let (mut navigated, mut loaded, mut spun) = (false, false, 0);
    loop {
        let e = recv(&mut s);
        match e["method"].as_str() {
            Some("Page.frameNavigated") => navigated = true,
            // `load` самой `/endless`, а не начального пустого документа.
            Some("Page.loadEventFired") => loaded |= navigated,
            Some("Runtime.consoleAPICalled") => match e["params"]["args"][0]["value"].as_str() {
                Some("stopped") => break,
                Some("gave up") => panic!("события ждали простоя страницы: load {loaded}, записей {spun}"),
                v => {
                    assert_eq!(v, Some(format!("spin{spun}").as_str()));
                    assert!(loaded, "запись {spun} раньше load");
                    spun += 1;
                    // Не одна запись: рассылка идёт и дальше, а не один раз после загрузки.
                    if spun == 3 {
                        ENDLESS_SEEN.store(true, SeqCst);
                    }
                }
            },
            _ => {}
        }
    }
    assert!(spun >= 3, "записей {spun}");
}

/// Вкладка с полями `a` и `c` и журналом событий фокуса; `c` в фокусе, `Tab` уводит фокус за край страницы.
fn tab_past_the_edge(s: &mut TcpStream, emulate: bool) -> String {
    let (_, sid) = open_target(s, 1);
    if emulate {
        call(s, 5, Some(&sid), "Emulation.setFocusEmulationEnabled", json!({"enabled": true}));
    }
    let html = "document.body.innerHTML = '<input id=a><input id=c>'; var log = []; \
        for (const t of ['focus', 'blur', 'focusin', 'focusout', 'keydown', 'input']) addEventListener(t, e => log.push(t + ':' + (e.target.id || 'window')), true); \
        c.focus(); log = []";
    eval(s, &sid, html);
    call(s, 6, Some(&sid), "Input.dispatchKeyEvent", json!({"type": "rawKeyDown", "key": "Tab", "code": "Tab", "windowsVirtualKeyCode": 9}));
    assert_eq!(eval(s, &sid, FOCUS_LOG), "keydown:c blur:c focusout:c blur:window | false");
    sid
}

/// Журнал событий фокуса и `hasFocus()`; журнал очищается.
const FOCUS_LOG: &str = "(() => { const r = log.join(' ') + ' | ' + document.hasFocus(); log = []; return r; })()";

fn eval(s: &mut TcpStream, sid: &str, src: &str) -> Value {
    call(s, 7, Some(sid), "Runtime.evaluate", json!({"expression": src, "returnByValue": true}))["result"]["result"]["value"].take()
}

/// При `Emulation.setFocusEmulationEnabled` (Playwright включает всегда) `focus()` элемента возвращает фокус, ушедший
/// по `Tab` за край, без ввода.
#[test]
fn focus_after_tab_past_the_edge_under_emulation() {
    let cdp = start();
    let mut s = connect(&cdp);
    let sid = tab_past_the_edge(&mut s, true);
    eval(&mut s, &sid, "a.focus()");
    assert_eq!(eval(&mut s, &sid, FOCUS_LOG), "focus:window focus:a focusin:a | true");
}

/// Без эмуляции `focus()` после `Tab` за край событий не даёт, первый же ввод возвращает фокус странице до своих событий.
#[test]
fn input_after_tab_past_the_edge_returns_focus() {
    let cdp = start();
    let mut s = connect(&cdp);
    let q = json!({"type": "keyDown", "key": "q", "code": "KeyQ", "windowsVirtualKeyCode": 81, "text": "q"});
    let blank = json!({"type": "mouseMoved", "x": 600, "y": 400});
    let up = json!({"type": "mouseReleased", "x": 600, "y": 400, "button": "left", "clickCount": 1});
    let wheel = json!({"type": "mouseWheel", "x": 600, "y": 400, "deltaX": 0, "deltaY": 10});
    for (method, params, want) in [
        ("Input.dispatchKeyEvent", q, "focus:window focus:a focusin:a keydown:a input:a | true"),
        ("Input.insertText", json!({"text": "q"}), "focus:window focus:a focusin:a input:a | true"),
        ("Input.dispatchMouseEvent", blank, "focus:window focus:a focusin:a | true"),
        ("Input.dispatchMouseEvent", up, "focus:window focus:a focusin:a | true"),
        ("Input.dispatchMouseEvent", wheel, "focus:window focus:a focusin:a | true"),
    ] {
        let sid = tab_past_the_edge(&mut s, false);
        eval(&mut s, &sid, "a.focus()");
        assert_eq!(eval(&mut s, &sid, FOCUS_LOG), " | false", "{method}");
        call(&mut s, 8, Some(&sid), method, params);
        assert_eq!(eval(&mut s, &sid, FOCUS_LOG), want, "{method}");
        call(&mut s, 9, Some(&sid), "Input.dispatchMouseEvent", json!({"type": "mouseMoved", "x": 610, "y": 400}));
        assert_eq!(eval(&mut s, &sid, FOCUS_LOG), " | true", "{method}: уже в фокусе");
    }
}
