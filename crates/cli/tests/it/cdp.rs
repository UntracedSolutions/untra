//! `untra cdp` сквозной: `/json/version`, `Target.createTarget`, `Page.navigate` на свой HTTP-сервер, `Runtime.evaluate`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

fn page_server() -> u16 {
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
                let body = "<!DOCTYPE html><title>CDP demo</title><body><script>window.answer = 40 + 2;</script>";
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    port
}

pub(crate) struct Cdp {
    pub(crate) child: Child,
    pub(crate) port: u16,
    // Читающий конец stderr живёт, пока жив сервер: закрытая труба превращает `eprintln!` сервера в панику.
    pub(crate) _stderr: BufReader<std::process::ChildStderr>,
}

impl Drop for Cdp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_in(engine: &str) -> Cdp {
    start_with(PROFILE, engine)
}

/// Копия профиля с явной частотой кадров: без неё нет кадров и `scroll` (ADR 042).
fn profile_60hz(engine: &str) -> String {
    let mut profile: Value = serde_json::from_str(&std::fs::read_to_string(PROFILE).unwrap()).unwrap();
    profile["screen"]["refresh_rate"] = json!(60);
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cdp-60hz-{engine}-{}.json", std::process::id()));
    std::fs::write(&path, profile.to_string()).unwrap();
    path.to_str().unwrap().to_string()
}

fn start_with(profile: &str, engine: &str) -> Cdp {
    start_args(profile, engine, &[], &[])
}

/// Запуск `untra cdp` с дополнительными аргументами и переменными окружения.
pub(crate) fn start_args(profile: &str, engine: &str, extra: &[&str], envs: &[(&str, &str)]) -> Cdp {
    // порт 0: сервер сам занимает свободный и печатает его (занять-и-отпустить в тесте — гонка с соседними тестами)
    let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .args(["cdp", "--profile", profile, "--allow-private", "--port", "0", "--engine", engine])
        .args(extra)
        // `--show` без окна: иначе оно открылось бы на столе того, кто гоняет тесты, и задало бы размер картинки.
        .env_remove("WAYLAND_SOCKET")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .envs(envs.iter().copied())
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // сервер печатает адрес в stderr, когда слушает
    let mut line = String::new();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    // предупреждения загрузки профиля, если есть, идут раньше адреса
    while stderr.read_line(&mut line).unwrap() > 0 && line.starts_with("untra: warning:") {
        line.clear();
    }
    assert!(line.starts_with("untra cdp: ws://"), "{line}");
    let port = line.split_once("ws://").unwrap().1.split('/').next().unwrap().rsplit(':').next().unwrap().parse().unwrap_or_else(|_| panic!("{line}"));
    Cdp { child, port, _stderr: stderr }
}

fn http_get(port: u16, path: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

pub(crate) fn send(s: &mut TcpStream, v: Value) {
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

pub(crate) fn recv(s: &mut TcpStream) -> Value {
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

pub(crate) fn call(s: &mut TcpStream, id: i64, session: Option<&str>, method: &str, params: Value) -> (Vec<Value>, Value) {
    let mut m = json!({"id": id, "method": method, "params": params});
    if let Some(sid) = session {
        m["sessionId"] = json!(sid);
    }
    send(s, m);
    let mut events = Vec::new();
    loop {
        let v = recv(s);
        if v["id"] == id {
            return (events, v);
        }
        events.push(v);
    }
}

fn event_name(e: &Value) -> String {
    match e["params"]["name"].as_str() {
        Some(n) => format!("{}:{n}", e["method"].as_str().unwrap()),
        None => e["method"].as_str().unwrap().to_string(),
    }
}

/// `/json/version` и `Browser.getVersion` отдают версии и ревизию из профиля, не константы: профиль с другими значениями.
/// UA любой: версия WebKit берётся не из него.
fn version_fields_come_from_profile(engine: &str) {
    let mut profile: Value = serde_json::from_str(&std::fs::read_to_string(PROFILE).unwrap()).unwrap();
    profile["meta"]["v8_version"] = json!("15.7.999.1");
    profile["meta"]["revision"] = json!("@0123456789abcdef0123456789abcdef01234567");
    profile["net"]["user_agent"] = json!("Any/1.0");
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cdp-version-{engine}-{}.json", std::process::id()));
    std::fs::write(&path, profile.to_string()).unwrap();
    let cdp = start_with(path.to_str().unwrap(), engine);
    let r = http_get(cdp.port, "/json/version");
    let (_, body) = r.split_once("\r\n\r\n").unwrap();
    let v: Value = serde_json::from_str(body).unwrap();
    assert_eq!(v["V8-Version"], "15.7.999.1", "{v}");
    assert_eq!(v["WebKit-Version"], "537.36 (@0123456789abcdef0123456789abcdef01234567)", "{v}");
    assert_eq!(v["Browser"], format!("Chrome/{}", profile["meta"]["chrome_version"].as_str().unwrap()));
    let ws = v["webSocketDebuggerUrl"].as_str().unwrap();
    let path = ws.split_once(&format!("127.0.0.1:{}", cdp.port)).unwrap().1;
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", cdp.port).unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    let (_, r) = call(&mut s, 1, None, "Browser.getVersion", json!({}));
    assert_eq!(r["result"]["jsVersion"], "15.7.999.1", "{r}");
    assert_eq!(r["result"]["revision"], "@0123456789abcdef0123456789abcdef01234567", "{r}");
    assert_eq!(r["result"]["userAgent"], profile["net"]["user_agent"], "{r}");
}

fn version_create_navigate_evaluate(engine: &str) {
    let web = page_server();
    let cdp = start_in(engine);
    let r = http_get(cdp.port, "/json/version");
    let (_, body) = r.split_once("\r\n\r\n").unwrap();
    let v: Value = serde_json::from_str(body).unwrap();
    assert!(v["Browser"].as_str().unwrap().starts_with("Chrome/157."), "{v}");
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
    assert!(String::from_utf8_lossy(&head).starts_with("HTTP/1.1 101"));

    let (_, r) = call(&mut s, 90, None, "Target.createTarget", json!({"url": "about:blank", "browserContextId": "NOSUCH"}));
    assert_eq!(r["error"]["message"], "Failed to find browser context with id NOSUCH");
    let (_, r) = call(&mut s, 1, None, "Target.createTarget", json!({"url": "about:blank"}));
    let tid = r["result"]["targetId"].as_str().unwrap().to_string();
    let (ev, r) = call(&mut s, 2, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
    let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    assert_eq!(ev[0]["method"], "Target.attachedToTarget");
    let sid = sid.as_str();
    call(&mut s, 3, Some(sid), "Page.enable", json!({}));
    call(&mut s, 4, Some(sid), "Page.setLifecycleEventsEnabled", json!({"enabled": true}));
    let (nav_events, r) = call(&mut s, 5, Some(sid), "Page.navigate", json!({"url": format!("http://127.0.0.1:{web}/")}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    assert_eq!(r["result"]["frameId"], tid.as_str());
    // до ответа — только начало навигации: Chrome отвечает, передавая навигацию на фиксацию
    // (`navigation_request.cc:9903` → `PageHandler::NavigationReset`); `frameNavigated`, commit и загрузка — после ответа
    let before: Vec<String> = nav_events.iter().map(event_name).collect();
    assert!(before.contains(&"Page.frameStartedNavigating".to_string()), "{before:?}");
    assert!(!before.iter().any(|n| n.contains("frameNavigated") || n.contains("commit") || n.contains("load") || n.contains("DOMContentLoaded") || n.contains("frameStoppedLoading")), "{before:?}");
    let mut names = before;
    let mut seen_stop = false;
    while !seen_stop {
        let e = recv(&mut s);
        names.push(event_name(&e));
        seen_stop = e["method"] == "Page.frameStoppedLoading";
    }
    assert!(names.contains(&"Page.frameNavigated".to_string()) && names.contains(&"Page.lifecycleEvent:load".to_string()) && names.contains(&"Page.loadEventFired".to_string()), "{names:?}");

    let (_, r) = call(&mut s, 6, Some(sid), "Runtime.evaluate", json!({"expression": "1+1", "returnByValue": true}));
    assert_eq!(r["result"]["result"], json!({"type": "number", "value": 2, "description": "2"}), "{r}");
    let (_, r) = call(&mut s, 7, Some(sid), "Runtime.evaluate", json!({"expression": "window.answer", "returnByValue": true}));
    assert_eq!(r["result"]["result"]["value"], 42);
    let (_, r) = call(&mut s, 8, Some(sid), "Runtime.evaluate", json!({"expression": "document.title", "returnByValue": true}));
    assert_eq!(r["result"]["result"]["value"], "CDP demo");
    // изолированный мир: свой глобальный объект, общий DOM
    let (_, r) = call(&mut s, 9, Some(sid), "Page.createIsolatedWorld", json!({"frameId": tid, "worldName": "w"}));
    assert!(r["result"]["executionContextId"].as_u64().is_some(), "{r}");
    let (_, r) = call(&mut s, 10, None, "Target.closeTarget", json!({"targetId": tid}));
    assert_eq!(r["result"]["success"], true);
}

pub(crate) fn connect(cdp: &Cdp) -> TcpStream {
    let r = http_get(cdp.port, "/json/version");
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

fn metrics2() -> Value {
    json!({"width": 1280, "height": 720, "deviceScaleFactor": 1, "mobile": false})
}

pub(crate) fn eval(s: &mut TcpStream, id: i64, sid: &str, expr: &str) -> Value {
    let (_, r) = call(s, id, Some(sid), "Runtime.evaluate", json!({"expression": expr, "returnByValue": true}));
    r["result"]["result"]["value"].clone()
}

fn emulation_device_metrics_persist_across_navigation(engine: &str) {
    let web = page_server();
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, r) = call(&mut s, 1, None, "Target.createTarget", json!({"url": "about:blank"}));
    let tid = r["result"]["targetId"].as_str().unwrap().to_string();
    let (_, r) = call(&mut s, 2, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
    let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    let sid = sid.as_str();
    let url = format!("http://127.0.0.1:{web}/");

    // до первой навигации: переопределение действует с первого скрипта страницы
    let metrics = json!({"width": 1280, "height": 720, "deviceScaleFactor": 1, "mobile": false, "screenWidth": 1280, "screenHeight": 720});
    let (_, r) = call(&mut s, 3, Some(sid), "Emulation.setDeviceMetricsOverride", metrics.clone());
    assert_eq!(r["result"], json!({}), "{r}");
    let (_, r) = call(&mut s, 4, Some(sid), "Page.navigate", json!({"url": url}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    assert_eq!(eval(&mut s, 5, sid, "innerWidth"), 1280);
    assert_eq!(eval(&mut s, 6, sid, "innerHeight"), 720);
    assert_eq!(eval(&mut s, 7, sid, "devicePixelRatio"), 1);

    // другой размер на живой странице и после навигации
    let mut m2 = metrics.clone();
    m2["width"] = json!(800);
    m2["height"] = json!(600);
    let (_, r) = call(&mut s, 8, Some(sid), "Emulation.setDeviceMetricsOverride", m2);
    assert_eq!(r["result"], json!({}), "{r}");
    assert_eq!(eval(&mut s, 9, sid, "innerWidth"), 800);
    let (_, r) = call(&mut s, 10, Some(sid), "Page.navigate", json!({"url": url}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    assert_eq!(eval(&mut s, 11, sid, "innerWidth"), 800);

    // Page.enable был в начале? нет: frameResized приходит только после Page.enable
    let (ev, _) = call(&mut s, 40, Some(sid), "Emulation.setDeviceMetricsOverride", metrics2());
    assert!(!ev.iter().any(|e| e["method"] == "Page.frameResized"), "{ev:?}");
    call(&mut s, 41, Some(sid), "Page.enable", json!({}));
    let (ev, _) = call(&mut s, 42, Some(sid), "Emulation.setDeviceMetricsOverride", metrics2());
    let mut names: Vec<_> = ev.iter().map(|e| e["method"].as_str().unwrap_or("").to_string()).collect();
    if !names.iter().any(|n| n == "Page.frameResized") {
        names.push(event_name(&recv(&mut s)));
    }
    assert!(names.iter().any(|n| n == "Page.frameResized"), "{names:?}");
    let (_, r) = call(&mut s, 43, Some(sid), "Emulation.setDeviceMetricsOverride", json!({"width": 800, "height": 600, "deviceScaleFactor": 1, "mobile": false}));
    assert_eq!(r["result"], json!({}));

    // сброс — из профиля, и после навигации тоже
    let (_, r) = call(&mut s, 12, Some(sid), "Emulation.clearDeviceMetricsOverride", json!({}));
    assert_eq!(r["result"], json!({}), "{r}");
    let w = eval(&mut s, 13, sid, "innerWidth");
    assert_ne!(w, 800);
    let (_, r) = call(&mut s, 14, Some(sid), "Page.navigate", json!({"url": url}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    assert_eq!(eval(&mut s, 15, sid, "innerWidth"), w);

    // остальные ответы — {}, ошибки параметров — InvalidParams, прочее — честная ошибка
    for (id, m, p) in [
        (16, "Emulation.setEmulatedMedia", json!({"media": "", "features": [{"name": "prefers-color-scheme", "value": "dark"}]})),
        (17, "Emulation.setTouchEmulationEnabled", json!({"enabled": true, "maxTouchPoints": 5})),
        (18, "Emulation.setFocusEmulationEnabled", json!({"enabled": true})),
    ] {
        let (_, r) = call(&mut s, id, Some(sid), m, p);
        assert_eq!(r["result"], json!({}), "{m}: {r}");
    }
    assert_eq!(eval(&mut s, 19, sid, "navigator.maxTouchPoints"), 5);
    let mut bad = metrics;
    bad["width"] = json!(-1);
    let (_, r) = call(&mut s, 21, Some(sid), "Emulation.setDeviceMetricsOverride", bad);
    assert_eq!(r["error"]["code"], -32602, "{r}");
    let (_, r) = call(&mut s, 30, Some(sid), "Emulation.setEmulatedMedia", json!({"features": [{"name": "prefers-color-scheme"}]}));
    assert_eq!(r["error"]["code"], -32602, "{r}");
    let mut wide = metrics2();
    wide["width"] = json!(5_000_000_000i64);
    let (_, r) = call(&mut s, 31, Some(sid), "Emulation.setDeviceMetricsOverride", wide);
    assert_eq!(r["error"]["code"], -32602, "{r}");
    assert!(r["error"]["data"].as_str().unwrap().contains("params.width"), "{r}");
    let (_, r) = call(&mut s, 22, Some(sid), "Emulation.setTouchEmulationEnabled", json!({"enabled": true, "maxTouchPoints": 99}));
    assert_eq!(r["error"]["code"], -32602, "{r}");
    let (_, r) = call(&mut s, 23, Some(sid), "Emulation.setTimezoneOverride", json!({"timezoneId": "Foo/Bar"}));
    assert_eq!(r["error"]["code"], -32602, "{r}");
    let (_, r) = call(&mut s, 24, Some(sid), "Emulation.setTimezoneOverride", json!({"timezoneId": "UTC"}));
    assert_eq!(r["result"], json!({}), "{r}");
    assert_eq!(eval(&mut s, 25, sid, "new Date(0).getHours()"), 0);
}

pub(crate) fn open_page(s: &mut TcpStream, sid_base: i64) -> (String, String) {
    let (_, r) = call(s, sid_base, None, "Target.createTarget", json!({"url": "about:blank"}));
    let tid = r["result"]["targetId"].as_str().unwrap().to_string();
    let (_, r) = call(s, sid_base + 1, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
    let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    call(s, sid_base + 2, Some(&sid), "Page.enable", json!({}));
    (tid, sid)
}

pub(crate) fn navigate_wait(s: &mut TcpStream, id: i64, sid: &str, url: &str) -> Vec<Value> {
    let (mut evs, r) = call(s, id, Some(sid), "Page.navigate", json!({"url": url}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    loop {
        let e = recv(s);
        let done = e["method"] == "Page.frameStoppedLoading";
        evs.push(e);
        if done {
            return evs;
        }
    }
}

fn isolated_world_and_init_scripts(engine: &str) {
    let web = page_server();
    let url = format!("http://127.0.0.1:{web}/");
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (tid, sid) = open_page(&mut s, 1);
    let sid = sid.as_str();
    let (evs, r) = call(&mut s, 10, Some(sid), "Runtime.enable", json!({}));
    assert!(r["error"].is_null(), "{r}");
    assert!(evs.iter().any(|e| e["method"] == "Runtime.executionContextCreated"), "{evs:?}");

    // init-скрипт выполняется в главном мире до скриптов страницы
    let (_, r) = call(&mut s, 11, Some(sid), "Page.addScriptToEvaluateOnNewDocument", json!({"source": "window.seenBefore = typeof window.answer;"}));
    let ident = r["result"]["identifier"].as_str().unwrap().to_string();
    let evs = navigate_wait(&mut s, 12, sid, &url);
    let names: Vec<String> = evs.iter().map(event_name).collect();
    let cleared = names.iter().position(|n| n == "Runtime.executionContextsCleared");
    let created = names.iter().position(|n| n == "Runtime.executionContextCreated");
    assert!(cleared.is_some() && created.is_some() && cleared < created, "{names:?}");
    assert_eq!(eval(&mut s, 13, sid, "window.seenBefore"), "undefined");
    assert_eq!(eval(&mut s, 14, sid, "window.answer"), 42);

    // изолированный мир
    let (evs, r) = call(&mut s, 15, Some(sid), "Page.createIsolatedWorld", json!({"frameId": tid, "worldName": "iso"}));
    let ctx = r["result"]["executionContextId"].as_u64().unwrap();
    let created = evs.iter().find(|e| e["method"] == "Runtime.executionContextCreated").unwrap_or_else(|| panic!("{evs:?}"));
    let c = &created["params"]["context"];
    assert_eq!(c["id"].as_u64(), Some(ctx));
    assert_eq!(c["name"], "iso");
    assert_eq!(c["auxData"]["isDefault"], false);
    assert_eq!(c["auxData"]["frameId"], tid.as_str());
    let (_, r) = call(&mut s, 16, Some(sid), "Runtime.evaluate", json!({"expression": "window.mine = 7; typeof window.answer", "contextId": ctx, "returnByValue": true}));
    assert_eq!(r["result"]["result"]["value"], "undefined", "{r}");
    assert_eq!(eval(&mut s, 17, sid, "typeof window.mine"), "undefined");
    let (_, r) = call(&mut s, 18, Some(sid), "Runtime.evaluate", json!({"expression": "window.mine + document.title.length", "contextId": ctx, "returnByValue": true}));
    assert_eq!(r["result"]["result"]["value"], 15, "{r}");
    let (_, r) = call(&mut s, 19, Some(sid), "Page.createIsolatedWorld", json!({"frameId": "NOSUCH", "worldName": "x"}));
    assert!(r["error"].is_object(), "{r}");

    // навигация уничтожает контексты
    let (_, r) = call(&mut s, 20, Some(sid), "Page.removeScriptToEvaluateOnNewDocument", json!({"identifier": ident}));
    assert!(r["error"].is_null(), "{r}");
    let evs = navigate_wait(&mut s, 21, sid, &url);
    let names: Vec<String> = evs.iter().map(event_name).collect();
    assert!(names.contains(&"Runtime.executionContextsCleared".to_string()), "{names:?}");
    // remove отменил скрипт
    assert_eq!(eval(&mut s, 22, sid, "typeof window.seenBefore"), "undefined");
    let (_, r) = call(&mut s, 23, Some(sid), "Page.removeScriptToEvaluateOnNewDocument", json!({"identifier": ident}));
    assert_eq!(r["error"]["code"], -32000, "{r}");
    let (_, r) = call(&mut s, 24, Some(sid), "Runtime.evaluate", json!({"expression": "1", "contextId": ctx}));
    assert!(r["error"].is_object(), "{r}");
}

fn init_script_in_named_world_and_run_immediately(engine: &str) {
    let web = page_server();
    let url = format!("http://127.0.0.1:{web}/");
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (tid, sid) = open_page(&mut s, 1);
    let sid = sid.as_str();
    // без Runtime.enable событий контекстов нет
    let evs = navigate_wait(&mut s, 11, sid, &url);
    assert!(evs.iter().all(|e| !e["method"].as_str().unwrap().starts_with("Runtime.")), "{evs:?}");
    // runImmediately без мира: выполняется в главном
    let (evs, r) = call(&mut s, 12, Some(sid), "Page.addScriptToEvaluateOnNewDocument", json!({"source": "window.now = 1;", "runImmediately": true}));
    assert!(r["result"]["identifier"].is_string(), "{r}");
    assert!(evs.is_empty(), "{evs:?}");
    assert_eq!(eval(&mut s, 13, sid, "window.now"), 1);
    // runImmediately в ещё не существующем мире: мир создаётся и скрипт выполняется в нём
    call(&mut s, 14, Some(sid), "Runtime.enable", json!({}));
    let src = "window.tag = 'in-iso2:' + typeof window.answer;";
    let (evs, r) = call(&mut s, 15, Some(sid), "Page.addScriptToEvaluateOnNewDocument", json!({"source": src, "worldName": "iso2", "runImmediately": true}));
    assert!(r["result"]["identifier"].is_string(), "{r}");
    let created = evs.iter().find(|e| e["method"] == "Runtime.executionContextCreated").unwrap_or_else(|| panic!("{evs:?}"));
    assert_eq!(created["params"]["context"]["name"], "iso2");
    let ctx = created["params"]["context"]["id"].as_u64().unwrap();
    let (_, r) = call(&mut s, 16, Some(sid), "Runtime.evaluate", json!({"expression": "window.tag", "contextId": ctx, "returnByValue": true}));
    assert_eq!(r["result"]["result"]["value"], "in-iso2:undefined", "{r}");
    assert_eq!(eval(&mut s, 17, sid, "typeof window.tag"), "undefined");
    // и при следующей навигации — в мире с тем же именем, не в главном
    navigate_wait(&mut s, 18, sid, &url);
    let (_, r) = call(&mut s, 19, Some(sid), "Page.createIsolatedWorld", json!({"frameId": tid, "worldName": "iso2"}));
    let ctx2 = r["result"]["executionContextId"].as_u64().unwrap();
    let (_, r) = call(&mut s, 20, Some(sid), "Runtime.evaluate", json!({"expression": "window.tag", "contextId": ctx2, "returnByValue": true}));
    assert_eq!(r["result"]["result"]["value"], "in-iso2:undefined", "{r}");
    assert_eq!(eval(&mut s, 21, sid, "typeof window.tag"), "undefined");
    let (_, r) = call(&mut s, 22, Some(sid), "Page.addScriptToEvaluateOnNewDocument", json!({}));
    assert_eq!(r["error"]["code"], -32602, "{r}");
    assert!(r["error"]["data"].as_str().unwrap().starts_with("Failed to deserialize params.source - BINDINGS:"), "{r}");
}

fn remote_objects_evaluate_call_release(engine: &str) {
    let web = page_server();
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{web}/"));
    let sid = Some(sid.as_str());

    let (_, r) = call(&mut s, 20, sid, "Runtime.evaluate", json!({"expression": "({a: 1, n: window.answer})", "objectGroup": "g"}));
    let obj = &r["result"]["result"];
    assert_eq!(obj["type"], "object", "{r}");
    let id = obj["objectId"].as_str().unwrap().to_string();

    // this = объект
    let (_, r) = call(&mut s, 21, sid, "Runtime.callFunctionOn", json!({"objectId": id, "functionDeclaration": "function() { return this.n + this.a; }", "returnByValue": true}));
    assert_eq!(r["result"]["result"]["value"], 43, "{r}");

    // объект в arguments
    let (_, r) = call(&mut s, 22, sid, "Runtime.callFunctionOn", json!({"objectId": id, "functionDeclaration": "function(o, x) { return o === this && x === 5; }",
        "arguments": [{"objectId": id}, {"value": 5}], "returnByValue": true}));
    assert_eq!(r["result"]["result"]["value"], true, "{r}");

    // исключение с объектом
    let (_, r) = call(&mut s, 23, sid, "Runtime.evaluate", json!({"expression": "throw new Error('boom')"}));
    let d = &r["result"]["exceptionDetails"];
    assert!(d["exception"]["objectId"].is_string(), "{r}");
    assert_eq!(d["exception"]["subtype"], "error", "{r}");

    let (_, r) = call(&mut s, 24, sid, "Runtime.releaseObject", json!({"objectId": id}));
    assert!(r["error"].is_null(), "{r}");
    let (_, r) = call(&mut s, 25, sid, "Runtime.callFunctionOn", json!({"objectId": id, "functionDeclaration": "function() { return 1; }"}));
    assert!(r["error"]["message"].as_str().unwrap().contains("Could not find object"), "{r}");

    let (_, r) = call(&mut s, 26, sid, "Runtime.evaluate", json!({"expression": "({})", "objectGroup": "h"}));
    let id2 = r["result"]["result"]["objectId"].as_str().unwrap().to_string();
    let (_, r) = call(&mut s, 27, sid, "Runtime.releaseObjectGroup", json!({"objectGroup": "h"}));
    assert!(r["error"].is_null(), "{r}");
    let (_, r) = call(&mut s, 28, sid, "Runtime.callFunctionOn", json!({"objectId": id2, "functionDeclaration": "function() { return 1; }"}));
    assert!(r["error"].is_object(), "{r}");
}

fn remote_objects_errors_and_details(engine: &str) {
    let web = page_server();
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{web}/"));
    let sid = Some(sid.as_str());
    let msg = |r: &Value| r["error"]["message"].as_str().unwrap_or("").to_string();
    let f = "function() { return 1; }";

    let (_, r) = call(&mut s, 20, sid, "Runtime.evaluate", json!({"expression": "window.answer"}));
    assert_eq!(r["result"]["result"]["description"], "42", "{r}");
    let (_, r) = call(&mut s, 21, sid, "Runtime.evaluate", json!({"expression": "({})"}));
    let id = r["result"]["result"]["objectId"].as_str().unwrap().to_string();
    let h = id.split('.').nth(1).unwrap().to_string();

    let (_, r) = call(&mut s, 22, sid, "Runtime.callFunctionOn", json!({"functionDeclaration": f}));
    assert_eq!(msg(&r), "Either ObjectId or executionContextId must be specified", "{r}");
    let (_, r) = call(&mut s, 23, sid, "Runtime.callFunctionOn", json!({"functionDeclaration": f, "objectId": id, "executionContextId": 1}));
    assert_eq!(msg(&r), "ObjectId must not be specified together with executionContextId", "{r}");
    for bad in ["junk", "1.2", "a.b.1", "1.2.1.4"] {
        let (_, r) = call(&mut s, 24, sid, "Runtime.callFunctionOn", json!({"functionDeclaration": f, "objectId": bad}));
        assert_eq!(msg(&r), "Invalid remote object id", "{bad} {r}");
    }
    let (_, r) = call(&mut s, 25, sid, "Runtime.callFunctionOn", json!({"functionDeclaration": f, "objectId": format!("999999.{h}.1")}));
    assert_eq!(msg(&r), "Cannot find context with specified id", "{r}");
    let ctx = id.split('.').next().unwrap();
    let (_, r) = call(&mut s, 26, sid, "Runtime.callFunctionOn", json!({"functionDeclaration": f, "objectId": format!("{ctx}.987654.1")}));
    assert_eq!(msg(&r), "Could not find object with given id", "{r}");
    let (_, r) = call(&mut s, 27, sid, "Runtime.releaseObject", json!({"objectId": format!("{ctx}.987654.1")}));
    assert_eq!(msg(&r), "Could not find object with given id", "{r}");
    let (_, r) = call(&mut s, 28, sid, "Runtime.releaseObject", json!({"objectId": id}));
    assert!(r["error"].is_null(), "{r}");
    let (_, r) = call(&mut s, 29, sid, "Runtime.releaseObject", json!({"objectId": id}));
    assert_eq!(msg(&r), "Could not find object with given id", "{r}");

    let (_, a) = call(&mut s, 30, sid, "Runtime.evaluate", json!({"expression": "throw 1"}));
    let (_, b) = call(&mut s, 31, sid, "Runtime.evaluate", json!({"expression": "throw 2"}));
    let (da, db) = (&a["result"]["exceptionDetails"], &b["result"]["exceptionDetails"]);
    assert!(db["exceptionId"].as_u64() > da["exceptionId"].as_u64(), "{a} {b}");
    // `executionContextId` Chrome 157 здесь не шлёт: chrome-r1.txt, ключи всех случаев.
    assert!(da.get("executionContextId").is_none() && da["scriptId"].is_string(), "{a}");
}

fn navigation_history_and_layout_metrics(engine: &str) {
    let port = page_server();
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    let (_, r) = call(&mut s, 10, Some(&sid), "Page.getNavigationHistory", json!({}));
    assert_eq!(r["result"]["currentIndex"], 0);
    assert_eq!(r["result"]["entries"][0]["url"], "about:blank");
    let a = format!("http://127.0.0.1:{port}/");
    let b = format!("http://127.0.0.1:{port}/b");
    navigate_wait(&mut s, 11, &sid, &a);
    navigate_wait(&mut s, 12, &sid, &b);
    let (_, r) = call(&mut s, 13, Some(&sid), "Page.getNavigationHistory", json!({}));
    let e = r["result"]["entries"].as_array().unwrap();
    assert_eq!(r["result"]["currentIndex"], 1);
    assert_eq!(e.len(), 2, "{r}");
    assert_eq!(e[0]["url"], a);
    assert_eq!(e[1]["url"], b);
    assert!(e[1]["id"].is_u64() && e[1]["transitionType"].is_string());
    call(&mut s, 14, Some(&sid), "Emulation.setDeviceMetricsOverride", json!({"width": 800, "height": 600, "deviceScaleFactor": 2, "mobile": false}));
    let (_, r) = call(&mut s, 16, Some(&sid), "Runtime.evaluate", json!({"expression": "window.hits = 0; Object.defineProperty(window, 'innerWidth', {get() { window.hits++; return 1; }, configurable: true}); Object.defineProperty(window, 'devicePixelRatio', {get() { window.hits++; return 9; }, configurable: true}); 0"}));
    assert!(r["result"]["exceptionDetails"].is_null(), "{r}");
    let (_, r) = call(&mut s, 15, Some(&sid), "Page.getLayoutMetrics", json!({}));
    let m = &r["result"];
    let (_, h) = call(&mut s, 17, Some(&sid), "Runtime.evaluate", json!({"expression": "window.hits"}));
    assert_eq!(h["result"]["result"]["value"], 0, "геттеры страницы вызваны: {h}");
    assert_eq!(m["cssLayoutViewport"]["clientWidth"], 800, "{r}");
    assert_eq!(m["cssLayoutViewport"]["clientHeight"], 600);
    assert_eq!(m["layoutViewport"]["clientWidth"], 1600);
    assert_eq!(m["cssVisualViewport"]["scale"].as_f64(), Some(1.0));
    assert!(m["cssContentSize"]["width"].as_f64().unwrap() >= 800.0);
}

fn names(evs: &[Value]) -> Vec<String> {
    evs.iter().map(|e| e["method"].as_str().unwrap().to_string()).collect()
}

fn network_events_follow_navigation(engine: &str) {
    let port = page_server();
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    call(&mut s, 10, Some(&sid), "Network.enable", json!({}));
    let url = format!("http://127.0.0.1:{port}/doc");
    let evs = navigate_wait(&mut s, 11, &sid, &url);
    let n = names(&evs);
    let pos = |m: &str| n.iter().position(|x| x == m).unwrap_or_else(|| panic!("нет {m}: {n:?}"));
    // Запрос и ответ документа — до фиксации навигации, окончание — после неё и до DOMContentLoaded.
    assert!(pos("Network.requestWillBeSent") < pos("Network.responseReceived"));
    assert!(pos("Network.responseReceived") < pos("Page.frameNavigated"));
    assert!(pos("Page.frameNavigated") < pos("Network.loadingFinished"));
    assert!(pos("Network.loadingFinished") < pos("Page.domContentEventFired"));
    let req = &evs[pos("Network.requestWillBeSent")]["params"];
    let nav = evs.iter().find(|e| e["method"] == "Page.frameNavigated").unwrap();
    assert_eq!(req["requestId"], req["loaderId"]);
    assert_eq!(req["loaderId"], nav["params"]["frame"]["loaderId"]);
    assert_eq!(req["type"], "Document");
    assert_eq!(req["request"]["url"], url);
    assert_eq!(req["request"]["method"], "GET");
    assert_eq!(req["frameId"], nav["params"]["frame"]["id"]);
    let resp = &evs[pos("Network.responseReceived")]["params"];
    assert_eq!(resp["response"]["status"], 200);
    assert_eq!(resp["response"]["mimeType"], "text/html");
    let hs = resp["response"]["headers"].as_object().unwrap();
    assert!(hs.iter().any(|(k, v)| k.eq_ignore_ascii_case("content-type") && v == "text/html"), "{hs:?}");
    let (_, b) = call(&mut s, 12, Some(&sid), "Network.getResponseBody", json!({"requestId": req["requestId"]}));
    assert_eq!(b["result"]["base64Encoded"], false, "{b}");
    assert!(b["result"]["body"].as_str().unwrap().contains("window.answer"), "{b}");
    let (_, b) = call(&mut s, 13, Some(&sid), "Network.getResponseBody", json!({"requestId": "nope"}));
    assert!(b["error"].is_object(), "{b}");
}

fn same_document_navigation_and_history_traversal(engine: &str) {
    let port = page_server();
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    let a = format!("http://127.0.0.1:{port}/a");
    navigate_wait(&mut s, 10, &sid, &a);
    let (evs, r) = call(&mut s, 11, Some(&sid), "Runtime.evaluate", json!({"expression": "history.pushState(null, '', '/pushed'); 1"}));
    assert!(r["result"]["exceptionDetails"].is_null(), "{r}");
    let e = evs.iter().find(|e| e["method"] == "Page.navigatedWithinDocument").unwrap_or_else(|| panic!("{evs:?}"));
    assert_eq!(e["params"]["url"], format!("http://127.0.0.1:{port}/pushed"));
    assert_eq!(e["params"]["navigationType"], "historyApi");
    let (evs, _) = call(&mut s, 12, Some(&sid), "Runtime.evaluate", json!({"expression": "location.hash = 'x'; 1"}));
    let e = evs.iter().find(|e| e["method"] == "Page.navigatedWithinDocument").unwrap_or_else(|| panic!("{evs:?}"));
    assert_eq!(e["params"]["navigationType"], "fragment");
    let (_, r) = call(&mut s, 13, Some(&sid), "Page.getNavigationHistory", json!({}));
    let h = r["result"]["entries"].as_array().unwrap();
    assert_eq!(r["result"]["currentIndex"], 2, "{r}");
    assert_eq!(h.len(), 3);
    // Назад к первой записи — запись того же документа: обход внутри документа без загрузки
    // (`DetermineActionForHistoryNavigation` → `kSameDocument`), запись не добавляется.
    eval(&mut s, 17, &sid, "window.marker = 1");
    let id = h[0]["id"].clone();
    let (evs, r) = call(&mut s, 14, Some(&sid), "Page.navigateToHistoryEntry", json!({"entryId": id}));
    assert!(r["error"].is_null(), "{r}");
    let e = evs.iter().find(|e| e["method"] == "Page.navigatedWithinDocument").unwrap_or_else(|| panic!("{evs:?}"));
    assert_eq!(e["params"]["url"], a);
    assert!(!names(&evs).iter().any(|m| m == "Page.frameNavigated" || m == "Page.loadEventFired"), "{evs:?}");
    assert_eq!(eval(&mut s, 18, &sid, "window.marker + location.pathname"), "1/a");
    let (_, r) = call(&mut s, 15, Some(&sid), "Page.getNavigationHistory", json!({}));
    assert_eq!(r["result"]["currentIndex"], 0, "{r}");
    assert_eq!(r["result"]["entries"].as_array().unwrap().len(), 3);
    let (_, r) = call(&mut s, 16, Some(&sid), "Page.navigateToHistoryEntry", json!({"entryId": 99999}));
    assert!(r["error"].is_object(), "{r}");
}

fn replace_state_replaces_current_history_entry(engine: &str) {
    let port = page_server();
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/a"));
    let (evs, _) = call(&mut s, 11, Some(&sid), "Runtime.evaluate", json!({"expression": "history.replaceState(null, '', '/replaced'); 1"}));
    let e = evs.iter().find(|e| e["method"] == "Page.navigatedWithinDocument").unwrap_or_else(|| panic!("{evs:?}"));
    assert_eq!(e["params"]["url"], format!("http://127.0.0.1:{port}/replaced"));
    assert_eq!(e["params"]["navigationType"], "historyApi");
    let (_, r) = call(&mut s, 12, Some(&sid), "Page.getNavigationHistory", json!({}));
    let h = r["result"]["entries"].as_array().unwrap();
    assert_eq!((h.len(), r["result"]["currentIndex"].as_u64()), (1, Some(0)), "{r}");
    assert_eq!(h[0]["url"], format!("http://127.0.0.1:{port}/replaced"));
    // Добавление после замены — по-прежнему новая запись; обход назад страницей — без новой записи.
    call(&mut s, 13, Some(&sid), "Runtime.evaluate", json!({"expression": "history.pushState(null, '', '/p'); 1"}));
    let (evs, _) = call(&mut s, 14, Some(&sid), "Runtime.evaluate", json!({"expression": "history.pushState(null, '', '/q'); history.back(); 1"}));
    let _ = evs;
    let (_, r) = call(&mut s, 15, Some(&sid), "Runtime.evaluate", json!({"expression": "new Promise(r => setTimeout(() => r(location.href), 20))", "awaitPromise": true}));
    assert!(r["result"]["result"]["value"].as_str().unwrap().ends_with("/p"), "{r}");
    let (_, r) = call(&mut s, 16, Some(&sid), "Page.getNavigationHistory", json!({}));
    assert_eq!(r["result"]["entries"].as_array().unwrap().len(), 3, "{r}");
    assert_eq!(r["result"]["currentIndex"], 1, "{r}");
}

fn response_bodies_only_after_network_enable(engine: &str) {
    let port = page_server();
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    let evs = navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/doc"));
    assert!(!names(&evs).contains(&"Network.requestWillBeSent".to_string()));
    call(&mut s, 11, Some(&sid), "Network.enable", json!({}));
    let (_, b) = call(&mut s, 12, Some(&sid), "Network.getResponseBody", json!({"requestId": "00000000000000000000000000000001"}));
    assert!(b["error"].is_object(), "{b}");
}

fn dom_node_methods_describe_resolve_scroll_quads_boxmodel(engine: &str) {
    let web = page_server();
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{web}/"));
    let sid = Some(sid.as_str());
    let setup = "document.body.innerHTML='<div id=a style=\"margin:4px;padding:5px;border:3px solid;width:100px;height:40px\">x</div>\
<div id=n style=\"display:none\"></div><div id=far style=\"height:3000px\"></div><p id=low>low</p>'; window.__d = document.createElement('i');";
    call(&mut s, 19, sid, "Runtime.evaluate", json!({"expression": setup}));
    let get = |s: &mut TcpStream, id: i64, expr: &str| -> String {
        let (_, r) = call(s, id, sid, "Runtime.evaluate", json!({"expression": expr, "objectGroup": "g"}));
        r["result"]["result"]["objectId"].as_str().unwrap_or_else(|| panic!("{r}")).to_string()
    };
    let a = get(&mut s, 20, "document.getElementById('a')");

    // describeNode: форма по PDL, backendNodeId стабилен на узел
    let (_, r) = call(&mut s, 21, sid, "DOM.describeNode", json!({"objectId": a}));
    let n = &r["result"]["node"];
    assert_eq!((n["nodeType"].clone(), n["nodeName"].clone(), n["localName"].clone()), (json!(1), json!("DIV"), json!("div")), "{r}");
    assert_eq!(n["attributes"][0], "id", "{r}");
    let backend = n["backendNodeId"].as_u64().unwrap();
    let a2 = get(&mut s, 22, "document.getElementById('a')");
    let (_, r) = call(&mut s, 23, sid, "DOM.describeNode", json!({"objectId": a2}));
    assert_eq!(r["result"]["node"]["backendNodeId"].as_u64().unwrap(), backend, "{r}");
    let (_, r) = call(&mut s, 24, sid, "DOM.describeNode", json!({"objectId": "1.99999.1"}));
    assert_eq!(r["error"]["message"], "Could not find object with given id", "{r}");

    // resolveNode: обратно в тот же узел
    let (_, r) = call(&mut s, 25, sid, "DOM.resolveNode", json!({"backendNodeId": backend}));
    let o = r["result"]["object"].clone();
    assert_eq!((o["type"].clone(), o["subtype"].clone(), o["className"].clone()), (json!("object"), json!("node"), json!("HTMLDivElement")), "{r}");
    let (_, r) = call(&mut s, 26, sid, "Runtime.callFunctionOn", json!({"objectId": o["objectId"], "functionDeclaration": "function(){return this.id}", "returnByValue": true}));
    assert_eq!(r["result"]["result"]["value"], "a", "{r}");
    let (_, r) = call(&mut s, 27, sid, "DOM.resolveNode", json!({"backendNodeId": 99999}));
    assert_eq!(r["error"]["message"], "No node with given id found", "{r}");

    // getContentQuads / getBoxModel
    let (_, r) = call(&mut s, 28, sid, "DOM.getContentQuads", json!({"objectId": a}));
    let q = r["result"]["quads"][0].as_array().unwrap_or_else(|| panic!("{r}")).clone();
    assert_eq!(q.len(), 8, "{r}");
    let (_, r) = call(&mut s, 29, sid, "DOM.getBoxModel", json!({"objectId": a}));
    let m = &r["result"]["model"];
    assert_eq!((m["width"].clone(), m["height"].clone()), (json!(116), json!(56)), "{r}");
    assert_eq!(m["border"], json!(q), "{r}");
    assert_eq!(m["content"][0].as_f64().unwrap() - m["border"][0].as_f64().unwrap(), 8.0, "{r}");
    assert_eq!(m["margin"][0].as_f64().unwrap() - m["border"][0].as_f64().unwrap(), -4.0, "{r}");
    let none = get(&mut s, 30, "document.getElementById('n')");
    let (_, r) = call(&mut s, 31, sid, "DOM.getContentQuads", json!({"objectId": none}));
    assert_eq!(r["error"]["message"], "Could not compute content quads.", "{r}");

    // scrollIntoViewIfNeeded
    let (_, r) = call(&mut s, 32, sid, "DOM.scrollIntoViewIfNeeded", json!({"objectId": none}));
    assert_eq!(r["error"]["message"], "Node does not have a layout object", "{r}");
    let det = get(&mut s, 33, "window.__d");
    let (_, r) = call(&mut s, 34, sid, "DOM.scrollIntoViewIfNeeded", json!({"objectId": det}));
    assert_eq!(r["error"]["message"], "Node is detached from document", "{r}");
    let (_, r) = call(&mut s, 35, sid, "DOM.scrollIntoViewIfNeeded", json!({"objectId": a}));
    assert!(r["error"].is_null(), "{r}");
    let (_, r) = call(&mut s, 36, sid, "Runtime.evaluate", json!({"expression": "scrollY", "returnByValue": true}));
    assert_eq!(r["result"]["result"]["value"], 0, "{r}");
    let low = get(&mut s, 37, "document.getElementById('low')");
    let (_, r) = call(&mut s, 38, sid, "DOM.scrollIntoViewIfNeeded", json!({"objectId": low}));
    assert!(r["error"].is_null(), "{r}");
}

fn history_urls(s: &mut TcpStream, id: i64, sid: &str, port: u16) -> (Vec<String>, u64, Vec<u64>) {
    let (_, r) = call(s, id, Some(sid), "Page.getNavigationHistory", json!({}));
    let h = r["result"]["entries"].as_array().unwrap();
    let urls = h.iter().map(|e| e["url"].as_str().unwrap().trim_start_matches(&format!("http://127.0.0.1:{port}")).to_string()).collect();
    (urls, r["result"]["currentIndex"].as_u64().unwrap(), h.iter().map(|e| e["id"].as_u64().unwrap()).collect())
}

fn settle(s: &mut TcpStream, id: i64, sid: &str) {
    call(s, id, Some(sid), "Runtime.evaluate", json!({"expression": "new Promise(r => setTimeout(r, 20))", "awaitPromise": true}));
}

fn history_from_native_snapshot_push_after_back_and_duplicates(engine: &str) {
    let port = page_server();
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/a"));
    // Страница подменяет `History.prototype.length`: на историю не влияет.
    call(&mut s, 11, Some(&sid), "Runtime.evaluate", json!({"expression": "Object.defineProperty(History.prototype, 'length', {get() { return 1; }}); history.pushState(null, '', '/b'); history.pushState(null, '', '/c'); 1"}));
    let (u, i, ids) = history_urls(&mut s, 12, &sid, port);
    assert_eq!((u.as_slice(), i), (["/a".to_string(), "/b".into(), "/c".into()].as_slice(), 2));
    call(&mut s, 13, Some(&sid), "Runtime.evaluate", json!({"expression": "history.back(); 1"}));
    settle(&mut s, 14, &sid);
    let (_, i, _) = history_urls(&mut s, 15, &sid, port);
    assert_eq!(i, 1);
    call(&mut s, 16, Some(&sid), "Runtime.evaluate", json!({"expression": "history.pushState(null, '', '/d'); 1"}));
    let (u, i, ids2) = history_urls(&mut s, 17, &sid, port);
    assert_eq!((u.as_slice(), i), (["/a".to_string(), "/b".into(), "/d".into()].as_slice(), 2));
    assert_eq!(ids[..2], ids2[..2], "записи a и b сохраняют идентификаторы");
    assert_ne!(ids[2], ids2[2]);
    // Повторяющиеся URL: [/a, /x, /a, /x] — назад дважды приводит к записи 1, а не к ближайшей по URL.
    call(&mut s, 18, Some(&sid), "Runtime.evaluate", json!({"expression": "history.pushState(null, '', '/a'); history.pushState(null, '', '/x'); history.pushState(null, '', '/a'); history.pushState(null, '', '/x'); history.go(-2); 1"}));
    settle(&mut s, 19, &sid);
    let (u, i, _) = history_urls(&mut s, 20, &sid, port);
    assert_eq!((u.len(), i, u[i as usize].as_str()), (7, 4, "/x"));
    call(&mut s, 21, Some(&sid), "Runtime.evaluate", json!({"expression": "history.go(-3); 1"}));
    settle(&mut s, 22, &sid);
    let (u, i, _) = history_urls(&mut s, 23, &sid, port);
    assert_eq!((u.len(), i, u[i as usize].as_str()), (7, 1, "/b"));
}

const NATIVE_SETUP: &str = "document.body.style.margin='0';\
document.body.innerHTML='<button id=b style=\"position:absolute;left:100px;top:50px;width:80px;height:30px;margin:0;padding:0;border:0\">go</button>';\
window.__calls=0;window.__ev=[];\
Element.prototype.getBoundingClientRect=function(){window.__calls++;return {left:1,top:1,right:2,bottom:2,width:1,height:1}};\
Element.prototype.getClientRects=function(){window.__calls++;return []};\
const b=document.getElementById('b');\
for(const t of ['mousedown','mouseup','click'])b.addEventListener(t,e=>window.__ev.push([e.type,e.isTrusted,e.clientX,e.clientY,e.detail,e.buttons,e.button,''+e.ctrlKey+e.shiftKey+e.altKey+e.metaKey]));";

fn backend_of(s: &mut TcpStream, id: i64, sid: &str, expr: &str) -> u64 {
    let (_, r) = call(s, id, Some(sid), "Runtime.evaluate", json!({"expression": expr}));
    let oid = r["result"]["result"]["objectId"].as_str().unwrap_or_else(|| panic!("{r}")).to_string();
    let (_, r) = call(s, id + 1, Some(sid), "DOM.describeNode", json!({"objectId": oid}));
    r["result"]["node"]["backendNodeId"].as_u64().unwrap_or_else(|| panic!("{r}"))
}

fn native_dom_methods_by_backend_id_do_not_run_page_js(engine: &str) {
    let web = page_server();
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (tid, sid) = open_page(&mut s, 1);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{web}/"));
    let sid = sid.as_str();
    call(&mut s, 19, Some(sid), "Runtime.evaluate", json!({"expression": NATIVE_SETUP}));
    let b = backend_of(&mut s, 20, sid, "document.getElementById('b')");

    // describeNode по backendNodeId: описание и frameId документа не нужны элементу, у документа он есть
    let (_, r) = call(&mut s, 22, Some(sid), "DOM.describeNode", json!({"backendNodeId": b}));
    let n = &r["result"]["node"];
    assert_eq!((n["nodeName"].clone(), n["localName"].clone(), n["nodeType"].clone()), (json!("BUTTON"), json!("button"), json!(1)), "{r}");
    assert_eq!(n["attributes"], json!(["id", "b", "style", "position:absolute;left:100px;top:50px;width:80px;height:30px;margin:0;padding:0;border:0"]), "{r}");
    assert_eq!(n["childNodeCount"], 1, "{r}");
    let d = backend_of(&mut s, 23, sid, "document");
    let (_, r) = call(&mut s, 25, Some(sid), "DOM.describeNode", json!({"backendNodeId": d}));
    assert_eq!((r["result"]["node"]["nodeType"].clone(), r["result"]["node"]["frameId"].clone()), (json!(9), json!(tid)), "{r}");
    assert_eq!(r["result"]["node"]["documentURL"], json!(format!("http://127.0.0.1:{web}/")), "{r}");
    assert_eq!(r["result"]["node"]["baseURL"], r["result"]["node"]["documentURL"], "{r}");
    let (_, r) = call(&mut s, 26, Some(sid), "DOM.describeNode", json!({"backendNodeId": 987654}));
    assert_eq!(r["error"]["message"], "No node found for given backend id", "{r}");
    let (_, r) = call(&mut s, 44, Some(sid), "DOM.describeNode", json!({"backendNodeId": b}));
    assert!(r["result"]["node"].get("documentURL").is_none() && r["result"]["node"].get("baseURL").is_none(), "{r}");

    // objectId из главного мира (Runtime.evaluate), без backendNodeId
    let (_, r) = call(&mut s, 38, Some(sid), "Runtime.evaluate", json!({"expression": "document.getElementById('b')"}));
    let oid = r["result"]["result"]["objectId"].as_str().unwrap_or_else(|| panic!("{r}")).to_string();
    let (_, r) = call(&mut s, 39, Some(sid), "DOM.getContentQuads", json!({"objectId": oid}));
    assert_eq!(r["result"]["quads"], json!([[100.0, 50.0, 180.0, 50.0, 180.0, 80.0, 100.0, 80.0]]), "{r}");
    let (_, r) = call(&mut s, 40, Some(sid), "DOM.getBoxModel", json!({"objectId": oid}));
    let m = &r["result"]["model"];
    assert_eq!((m["width"].clone(), m["height"].clone()), (json!(80), json!(30)), "{r}");
    assert_eq!(m["border"], json!([100.0, 50.0, 180.0, 50.0, 180.0, 80.0, 100.0, 80.0]), "{r}");
    assert_eq!(eval(&mut s, 41, sid, "window.__calls"), 0, "getBoundingClientRect/getClientRects страницы вызваны");

    // quads и boxModel — из раскладки, переопределения страницы не вызываются
    let (_, r) = call(&mut s, 27, Some(sid), "DOM.getContentQuads", json!({"backendNodeId": b}));
    assert_eq!(r["result"]["quads"], json!([[100.0, 50.0, 180.0, 50.0, 180.0, 80.0, 100.0, 80.0]]), "{r}");
    let (_, r) = call(&mut s, 28, Some(sid), "DOM.getBoxModel", json!({"backendNodeId": b}));
    let m = &r["result"]["model"];
    assert_eq!((m["width"].clone(), m["height"].clone()), (json!(80), json!(30)), "{r}");
    assert_eq!(m["border"], json!([100.0, 50.0, 180.0, 50.0, 180.0, 80.0, 100.0, 80.0]), "{r}");
    let (_, r) = call(&mut s, 29, Some(sid), "DOM.scrollIntoViewIfNeeded", json!({"backendNodeId": b, "rect": {"x": 0, "y": 0, "width": 10, "height": 10}}));
    assert!(r["error"].is_null(), "{r}");
    let (_, r) = call(&mut s, 30, Some(sid), "DOM.scrollIntoViewIfNeeded", json!({"backendNodeId": 987654}));
    assert_eq!(r["error"]["message"], "No node found for given backend id", "{r}");

    // клик тремя событиями: цель, isTrusted, координаты, buttons, Shift (CDP-бит 8 → бит page)
    let ev = |s: &mut TcpStream, id: i64, p: Value| {
        let (_, r) = call(s, id, Some(sid), "Input.dispatchMouseEvent", p);
        assert!(r["error"].is_null(), "{r}");
    };
    ev(&mut s, 31, json!({"type": "mouseMoved", "x": 140, "y": 65, "modifiers": 8}));
    ev(&mut s, 32, json!({"type": "mousePressed", "x": 140, "y": 65, "button": "left", "clickCount": 1, "modifiers": 8}));
    ev(&mut s, 33, json!({"type": "mouseReleased", "x": 140, "y": 65, "button": "left", "clickCount": 1, "modifiers": 8}));
    let got = eval(&mut s, 34, sid, "JSON.stringify(window.__ev)");
    let got: Value = serde_json::from_str(got.as_str().unwrap()).unwrap();
    assert_eq!(
        got,
        json!([["mousedown", true, 140, 65, 1, 1, 0, "falsetruefalsefalse"], ["mouseup", true, 140, 65, 1, 0, 0, "falsetruefalsefalse"], ["click", true, 140, 65, 1, 0, 0, "falsetruefalsefalse"]]),
    );
    assert_eq!(eval(&mut s, 35, sid, "window.__calls"), 0, "переопределённые функции страницы вызваны");

    // каждый модификатор по отдельности: Alt=1, Ctrl=2, Meta=4, Shift=8 (порядок строки: ctrl, shift, alt, meta)
    for (k, (bit, flags)) in [(1, "falsefalsetruefalse"), (2, "truefalsefalsefalse"), (4, "falsefalsefalsetrue"), (8, "falsetruefalsefalse")].into_iter().enumerate() {
        let id = 50 + 10 * k as i64;
        eval(&mut s, id, sid, "window.__ev=[]");
        ev(&mut s, id + 1, json!({"type": "mousePressed", "x": 140, "y": 65, "button": "left", "clickCount": 1, "modifiers": bit}));
        ev(&mut s, id + 2, json!({"type": "mouseReleased", "x": 140, "y": 65, "button": "left", "clickCount": 1, "modifiers": bit}));
        let got = eval(&mut s, id + 3, sid, "JSON.stringify(window.__ev.map(e=>e[7]))");
        assert_eq!(got.as_str().unwrap(), format!("[{}]", vec![format!("\"{flags}\""); 3].join(",")), "modifiers={bit}");
    }

    let (_, r) = call(&mut s, 36, Some(sid), "Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": 1, "y": 1}));
    assert_eq!((r["error"]["code"].clone(), r["error"]["message"].clone()), (json!(-32602), json!("'deltaX' and 'deltaY' are expected for mouseWheel event")), "{r}");
    for (id, p, text) in [
        (38, json!({"type": "mouseMoved", "x": 1, "y": 1, "button": "bogus"}), "Invalid mouse button"),
        (39, json!({"type": "mouseMoved", "x": 1, "y": 1, "force": 5}), "'force' should be in the range of [0,1]"),
        (140, json!({"type": "mousePressed", "x": 1, "y": 1, "tangentialPressure": -2}), "'tangential_pressure' should be in the range of [-1,1]"),
        (141, json!({"type": "mouseMoved", "x": 1, "y": 1, "tiltX": 91}), "'tilt_x' should be in the range of [-90,90]"),
        (142, json!({"type": "mouseMoved", "x": 1, "y": 1, "tiltY": -91}), "'tilt_y' should be in the range of [-90,90]"),
        (143, json!({"type": "mouseReleased", "x": 1, "y": 1, "twist": 360}), "'twist' should be in the range of [0,359]"),
        (144, json!({"type": "mouseWheel", "x": 1, "y": 1, "deltaX": 0, "force": 5}), "'deltaX' and 'deltaY' are expected for mouseWheel event"),
    ] {
        let (_, r) = call(&mut s, id, Some(sid), "Input.dispatchMouseEvent", p);
        assert_eq!((r["error"]["code"].clone(), r["error"]["message"].clone()), (json!(-32602), json!(text)), "{r}");
    }
    // input_handler.cc:465-494: свойства пера у колеса не проверяются; `pointerType` — без проверки (:216).
    for (id, p) in [
        (145, json!({"type": "mouseWheel", "x": 1, "y": 1, "deltaX": 0, "deltaY": 0, "force": 5})),
        (146, json!({"type": "mouseMoved", "x": 1, "y": 1, "pointerType": "bogus"})),
    ] {
        let (_, r) = call(&mut s, id, Some(sid), "Input.dispatchMouseEvent", p);
        assert!(r["error"].is_null(), "{r}");
    }
    let (_, r) = call(&mut s, 37, Some(sid), "Input.dispatchMouseEvent", json!({"type": "mouseMoved", "y": 1}));
    assert!(r["error"].is_object(), "{r}");
}

const WHEEL_SETUP: &str = "document.body.style.margin='0';document.body.innerHTML='<div id=tall style=\"height:3000px\"></div>';\
window.__ev=[];\
addEventListener('wheel',e=>window.__ev.push(['wheel',e.isTrusted,e.cancelable,e.deltaX,e.deltaY,e.deltaMode,e.clientX,e.clientY,e.shiftKey,e.buttons,e.wheelDeltaY]),{passive:false});\
addEventListener('scroll',()=>window.__ev.push(['scroll',scrollY]));";

fn input_wheel_event_scrolls_page(engine: &str) {
    let web = page_server();
    let cdp = start_with(&profile_60hz(engine), engine);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{web}/"));
    let sid = sid.as_str();
    call(&mut s, 19, Some(sid), "Runtime.evaluate", json!({"expression": WHEEL_SETUP}));
    let (_, r) = call(&mut s, 20, Some(sid), "Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": 100, "y": 200, "deltaX": 0, "deltaY": 100, "modifiers": 8}));
    assert!(r["error"].is_null(), "{r}");
    // ответ пришёл после обработки: событие и прокрутка уже видны странице; `scroll` — в кадре
    call(&mut s, 41, Some(sid), "Runtime.evaluate", json!({"expression": "new Promise(r => setTimeout(r, 100))", "awaitPromise": true}));
    let got = eval(&mut s, 21, sid, "JSON.stringify(window.__ev.concat([[scrollY,innerHeight,document.scrollingElement.scrollHeight]]))");
    let got: Value = serde_json::from_str(got.as_str().unwrap()).unwrap();
    // Shift без горизонтального сдвига крутит по горизонтали (`kScrollHorizontal`), а страница не шире окна
    assert_eq!(got, json!([["wheel", true, true, 0, 100, 0, 100, 200, true, 0, -120], [0, 861, 3000]]), "{got}");
    eval(&mut s, 25, sid, "window.__ev=[]");
    let (_, r) = call(&mut s, 26, Some(sid), "Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": 100, "y": 200, "deltaX": 0, "deltaY": 100}));
    assert!(r["error"].is_null(), "{r}");
    call(&mut s, 45, Some(sid), "Runtime.evaluate", json!({"expression": "new Promise(r => setTimeout(r, 100))", "awaitPromise": true}));
    let got = eval(&mut s, 46, sid, "JSON.stringify(window.__ev.concat([[scrollY,innerHeight,document.scrollingElement.scrollHeight]]))");
    let got: Value = serde_json::from_str(got.as_str().unwrap()).unwrap();
    assert_eq!(got, json!([["wheel", true, true, 0, 100, 0, 100, 200, false, 0, -120], ["scroll", 100], [100, 861, 3000]]), "{got}");
    // горизонтальной прокрутки нет (страница уже окна) — только wheel
    eval(&mut s, 22, sid, "window.__ev=[]");
    let (_, r) = call(&mut s, 23, Some(sid), "Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": 5, "y": 6, "deltaX": 30, "deltaY": 0, "buttons": 1}));
    assert!(r["error"].is_null(), "{r}");
    let got = eval(&mut s, 24, sid, "JSON.stringify(window.__ev)");
    assert_eq!(got.as_str().unwrap(), r#"[["wheel",true,true,30,0,0,5,6,false,1,0]]"#);
    // Chrome 157 headless=new по CDP: при не пассивном слушателе окна (`WHEEL_SETUP`) событие
    // приходит до прокрутки (offsetY 40), на чистой странице слушатель окна пассивен — после
    // неё (offsetY 140, `cancelable` false).
    const SC: &str = "document.body.innerHTML='<div id=sc style=\"position:absolute;left:20px;top:340px;width:200px;height:100px;overflow:auto\"><div id=in style=\"height:1000px\"></div></div>';window.__ev2=[];addEventListener('wheel',e=>window.__ev2.push([e.target.id,e.offsetX,e.offsetY,e.cancelable]));true";
    for (fresh, want) in [(false, r#"[["in",80,40,true]]"#), (true, r#"[["in",80,140,false]]"#)] {
        if fresh {
            navigate_wait(&mut s, 42, sid, &format!("http://127.0.0.1:{web}/"));
        }
        eval(&mut s, 27, sid, SC);
        let (_, r) = call(&mut s, 28, Some(sid), "Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": 100, "y": 380, "deltaX": 0, "deltaY": 100}));
        assert!(r["error"].is_null(), "{r}");
        call(&mut s, 48, Some(sid), "Runtime.evaluate", json!({"expression": "new Promise(r => setTimeout(r, 100))", "awaitPromise": true}));
        assert_eq!(eval(&mut s, 58, sid, "document.getElementById('sc').scrollTop"), json!(100));
        assert_eq!(eval(&mut s, 40, sid, "JSON.stringify(window.__ev2)").as_str().unwrap(), want);
    }
    // ошибки параметров
    let (_, r) = call(&mut s, 25, Some(sid), "Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": 1, "y": 1, "deltaY": 1}));
    assert_eq!(r["error"]["message"], "'deltaX' and 'deltaY' are expected for mouseWheel event", "{r}");
    let (_, r) = call(&mut s, 26, Some(sid), "Input.dispatchMouseEvent", json!({"type": "mouseWheel", "y": 1, "deltaX": 0, "deltaY": 1}));
    assert!(r["error"].is_object(), "{r}");
}

const KEYS_SETUP: &str = "document.body.innerHTML='<form id=f><input id=i><button id=sb type=submit>ok</button></form><div id=ce contenteditable>x</div>';\
window.__ev=[];window.__sub=0;\
const i=document.getElementById('i');\
for(const t of ['keydown','keypress','keyup','beforeinput','input'])i.addEventListener(t,e=>window.__ev.push(e.type+(e.isTrusted?'':'!')+(e.type.startsWith('key')?':'+e.key+':'+e.location+':'+e.repeat+':'+e.keyCode+':'+e.charCode:'')));\
document.getElementById('f').addEventListener('submit',e=>{e.preventDefault();window.__sub++});\
i.focus();";

fn input_key_events_and_insert_text_native(engine: &str) {
    let web = page_server();
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{web}/"));
    let sid = sid.as_str();
    call(&mut s, 11, Some(sid), "Runtime.evaluate", json!({"expression": KEYS_SETUP}));
    let mut id = 100;
    let mut key = |s: &mut TcpStream, p: Value| {
        id += 1;
        let (_, r) = call(s, id, Some(sid), "Input.dispatchKeyEvent", p);
        assert!(r["error"].is_null() && r["result"] == json!({}), "{r}");
    };
    let log = |s: &mut TcpStream, id: i64| -> Value {
        let v = eval(s, id, sid, "JSON.stringify(window.__ev.splice(0))");
        serde_json::from_str(v.as_str().unwrap()).unwrap()
    };

    // печатная клавиша: keydown, keypress, beforeinput, input, keyup; доверенные события
    key(&mut s, json!({"type": "keyDown", "key": "a", "code": "KeyA", "windowsVirtualKeyCode": 65, "text": "a", "unmodifiedText": "a"}));
    key(&mut s, json!({"type": "keyUp", "key": "a", "code": "KeyA", "windowsVirtualKeyCode": 65}));
    assert_eq!(log(&mut s, 20), json!(["keydown:a:0:false:65:0", "keypress:a:0:false:97:97", "beforeinput", "input", "keyup:a:0:false:65:0"]));
    assert_eq!(eval(&mut s, 21, sid, "document.getElementById('i').value"), "a");

    // rawKeyDown и keyDown без text — без keypress и без вставки
    key(&mut s, json!({"type": "rawKeyDown", "key": "b", "code": "KeyB", "windowsVirtualKeyCode": 66}));
    key(&mut s, json!({"type": "keyDown", "key": "b", "code": "KeyB", "windowsVirtualKeyCode": 66}));
    assert_eq!(log(&mut s, 22), json!(["keydown:b:0:false:66:0", "keydown:b:0:false:66:0"]));
    assert_eq!(eval(&mut s, 23, sid, "document.getElementById('i').value"), "a");

    // autoRepeat и isKeypad
    key(&mut s, json!({"type": "keyDown", "key": "c", "code": "Numpad1", "windowsVirtualKeyCode": 97, "text": "123", "isKeypad": true, "location": 1, "autoRepeat": true}));
    assert_eq!(log(&mut s, 24), json!(["keydown:c:3:true:97:0", "keypress:c:3:true:49:49", "beforeinput", "input"]));
    assert_eq!(eval(&mut s, 25, sid, "document.getElementById('i').value"), "a123");

    // location по битам: 2 — правая, 3 без isKeypad — левая, 4 — 0
    for (loc, want) in [(2, 2), (3, 1), (4, 0)] {
        key(&mut s, json!({"type": "keyUp", "key": "Shift", "code": "ShiftLeft", "windowsVirtualKeyCode": 16, "location": loc}));
        assert_eq!(log(&mut s, 29), json!([format!("keyup:Shift:{want}:false:16:0")]));
    }

    // Ctrl+a: selectAll без вставки (командой редактора, text пуст)
    key(&mut s, json!({"type": "rawKeyDown", "key": "a", "code": "KeyA", "windowsVirtualKeyCode": 65, "modifiers": 2, "commands": ["selectAll"]}));
    assert_eq!(log(&mut s, 26), json!(["keydown:a:0:false:65:0"]));
    assert_eq!(eval(&mut s, 27, sid, "document.getElementById('i').value"), "a123");
    assert_eq!(eval(&mut s, 28, sid, "document.getElementById('i').selectionEnd-document.getElementById('i').selectionStart"), 4);

    // insertText: в input, пусто — без событий
    let (_, r) = call(&mut s, 30, Some(sid), "Input.insertText", json!({"text": "щ😀"}));
    assert!(r["error"].is_null() && r["result"] == json!({}), "{r}");
    assert_eq!(log(&mut s, 31), json!(["beforeinput", "input"]));
    assert_eq!(eval(&mut s, 32, sid, "document.getElementById('i').value"), "щ😀");
    call(&mut s, 33, Some(sid), "Input.insertText", json!({"text": ""}));
    assert_eq!(log(&mut s, 34), json!([]));

    // Enter: keypress с "\r" и неявная отправка формы
    key(&mut s, json!({"type": "keyDown", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "text": "\r"}));
    key(&mut s, json!({"type": "keyUp", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13}));
    assert_eq!(eval(&mut s, 35, sid, "window.__sub"), 1);
    log(&mut s, 36);

    // contenteditable в фокусе
    eval(&mut s, 37, sid, "document.getElementById('ce').focus();0");
    call(&mut s, 38, Some(sid), "Input.insertText", json!({"text": "yz"}));
    assert!(eval(&mut s, 39, sid, "document.getElementById('ce').textContent").as_str().unwrap().contains("yz"));

    // без редактируемого фокуса — тихо ok
    eval(&mut s, 40, sid, "document.activeElement.blur();0");
    let (_, r) = call(&mut s, 41, Some(sid), "Input.insertText", json!({"text": "q"}));
    assert!(r["error"].is_null(), "{r}");
    assert_eq!(eval(&mut s, 42, sid, "document.getElementById('i').value"), "щ😀");

    // ошибки параметров
    let (_, r) = call(&mut s, 43, Some(sid), "Input.dispatchKeyEvent", json!({"type": "bogus"}));
    assert_eq!((r["error"]["code"].clone(), r["error"]["message"].clone()), (json!(-32602), json!("Unexpected event type 'bogus'")), "{r}");
    assert!(r["error"].get("data").is_none(), "{r}");
    let (_, r) = call(&mut s, 50, Some(sid), "Input.dispatchMouseEvent", json!({"type": "bogus", "x": 1, "y": 1}));
    assert_eq!(r["error"]["message"], "Unexpected event type 'bogus'", "{r}");
    for (n, p, m) in [
        (46, json!({"type": "keyDown", "text": "1234"}), "Invalid 'text' parameter"),
        (47, json!({"type": "keyDown", "text": "a", "unmodifiedText": "1234"}), "Invalid 'unmodifiedText' parameter"),
        (48, json!({"type": "keyDown", "windowsVirtualKeyCode": -1}), "Invalid 'windowsVirtualKeyCode' parameter"),
    ] {
        let (_, r) = call(&mut s, n, Some(sid), "Input.dispatchKeyEvent", p);
        assert_eq!((r["error"]["code"].clone(), r["error"]["message"].clone()), (json!(-32602), json!(m)), "{r}");
    }
    let (_, r) = call(&mut s, 49, Some(sid), "Input.dispatchKeyEvent", json!({"type": "keyUp", "modifiers": 4294967296u64}));
    assert_eq!(r["error"]["code"], -32602, "{r}");
    let (_, r) = call(&mut s, 44, Some(sid), "Input.dispatchKeyEvent", json!({"key": "a"}));
    assert_eq!(r["error"]["code"], -32602, "{r}");
    let (_, r) = call(&mut s, 45, Some(sid), "Input.insertText", json!({}));
    assert_eq!(r["error"]["code"], -32602, "{r}");
}

fn unb64(s: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let mut out = Vec::new();
    for c in s.as_bytes().chunks(4) {
        let n = c.iter().filter(|b| **b != b'=').fold(0u32, |a, b| a << 6 | val(*b) as u32) << (6 * (4 - c.iter().filter(|b| **b != b'=').count()));
        let k = c.iter().filter(|b| **b != b'=').count() - 1;
        out.extend_from_slice(&n.to_be_bytes()[1..1 + k]);
    }
    out
}

/// (ширина, высота, первый пиксель RGBA) PNG; первый пиксель первой строки не зависит от фильтра.
fn png_info(b: &[u8]) -> (u32, u32, [u8; 4]) {
    assert_eq!(&b[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&b[12..16], b"IHDR");
    let w = u32::from_be_bytes(b[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(b[20..24].try_into().unwrap());
    assert_eq!((b[24], b[25]), (8, 6), "ожидается RGBA8");
    let mut idat = Vec::new();
    let mut i = 8;
    while i + 8 <= b.len() {
        let n = u32::from_be_bytes(b[i..i + 4].try_into().unwrap()) as usize;
        if &b[i + 4..i + 8] == b"IDAT" {
            idat.extend_from_slice(&b[i + 8..i + 8 + n]);
        }
        i += 12 + n;
    }
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&idat[..]).read_to_end(&mut raw).unwrap();
    (w, h, raw[1..5].try_into().unwrap())
}

/// Пиксели картинки (PNG, WebP) на прозрачном.
fn decoded(b: &[u8]) -> untra_gfx::Pixels {
    use untra_gfx::{DisplayList, Image, Item, Rect, Rgba, Sampling, rasterize};
    let image = Image::decode(b).expect("картинка");
    let n = image.natural();
    let dest = Rect::new(0.0, 0.0, n.width.unwrap(), n.height.unwrap());
    let items = vec![Item::Image { image, dest, clip: None, sampling: Sampling::Smooth }];
    rasterize(&DisplayList { items }, dest, 1.0, Some(Rgba::new(0, 0, 0, 0))).unwrap()
}

fn capture_screenshot_formats_clip_and_background(engine: &str) {
    let web = page_server();
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, r) = call(&mut s, 1, None, "Target.createTarget", json!({"url": "about:blank"}));
    let tid = r["result"]["targetId"].as_str().unwrap().to_string();
    let (_, r) = call(&mut s, 2, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
    let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    let sid = sid.as_str();
    call(&mut s, 3, Some(sid), "Emulation.setDeviceMetricsOverride", json!({"width": 300, "height": 200, "deviceScaleFactor": 1, "mobile": false}));
    let (_, r) = call(&mut s, 4, Some(sid), "Page.navigate", json!({"url": format!("http://127.0.0.1:{web}/")}));
    assert!(r["result"]["errorText"].is_null(), "{r}");

    let shot = |s: &mut TcpStream, id: i64, p: Value| -> Value { call(s, id, Some(sid), "Page.captureScreenshot", p).1 };
    // по умолчанию: PNG окна просмотра на белом
    let r = shot(&mut s, 10, json!({}));
    assert_eq!(png_info(&unb64(r["result"]["data"].as_str().unwrap())), (300, 200, [255, 255, 255, 255]), "{r}");
    // clip: размеры = clip * scale
    let r = shot(&mut s, 11, json!({"clip": {"x": 0, "y": 0, "width": 50, "height": 40, "scale": 2}}));
    let (w, h, _) = png_info(&unb64(r["result"]["data"].as_str().unwrap()));
    assert_eq!((w, h), (100, 80), "{r}");
    // JPEG
    let r = shot(&mut s, 12, json!({"format": "jpeg", "quality": 50}));
    assert_eq!(&unb64(r["result"]["data"].as_str().unwrap())[..3], [0xFF, 0xD8, 0xFF], "{r}");
    // фон: прозрачный и цветной, сброс — белый
    let (_, r) = call(&mut s, 13, Some(sid), "Emulation.setDefaultBackgroundColorOverride", json!({"color": {"r": 0, "g": 0, "b": 0, "a": 0}}));
    assert_eq!(r["result"], json!({}), "{r}");
    let r = shot(&mut s, 14, json!({}));
    assert_eq!(png_info(&unb64(r["result"]["data"].as_str().unwrap())).2[3], 0, "{r}");
    call(&mut s, 15, Some(sid), "Emulation.setDefaultBackgroundColorOverride", json!({"color": {"r": 0, "g": 0, "b": 255}}));
    let r = shot(&mut s, 16, json!({}));
    assert_eq!(png_info(&unb64(r["result"]["data"].as_str().unwrap())).2, [0, 0, 255, 255], "{r}");
    call(&mut s, 17, Some(sid), "Emulation.setDefaultBackgroundColorOverride", json!({}));
    let r = shot(&mut s, 18, json!({}));
    assert_eq!(png_info(&unb64(r["result"]["data"].as_str().unwrap())).2, [255, 255, 255, 255], "{r}");
    // ошибки параметров
    for (id, p) in [
        (20, json!({"format": "bmp"})),
        (21, json!({"format": "webp", "quality": "80"})),
        (22, json!({"clip": {"x": 0, "y": 0, "width": 0, "height": 10, "scale": 1}})),
        (23, json!({"clip": {"x": 0, "y": 0, "width": 10, "height": 10, "scale": -1}})),
        (24, json!({"clip": {"x": 0, "y": 0, "width": 10}})),
    ] {
        let r = shot(&mut s, id, p.clone());
        assert_eq!(r["error"]["code"], -32602, "{p}: {r}");
    }
    let (_, r) = call(&mut s, 25, Some(sid), "Emulation.setDefaultBackgroundColorOverride", json!({"color": {"r": 0, "g": 0, "b": 0, "a": 2}}));
    assert_eq!(r["error"]["code"], -32602, "{r}");
    let r = shot(&mut s, 26, json!({"format": "bmp"}));
    assert_eq!(r["error"]["message"], "Invalid image format", "{r}");
    // WebP и качество (GetEncoder): без quality и вне 0..=100 — 80, у WebP 100 — без потерь
    let paint = "document.body.style.cssText = 'margin:0;height:200px;background:linear-gradient(90deg,red,lime,blue)'; 1";
    let (_, r) = call(&mut s, 30, Some(sid), "Runtime.evaluate", json!({"expression": paint}));
    assert_eq!(r["result"]["result"]["value"], 1, "{r}");
    let mut id = 30;
    let mut image = |format: &str, quality: Option<i32>| {
        id += 1;
        let mut p = json!({"format": format, "clip": {"x": 20, "y": 10, "width": 50, "height": 40, "scale": 2}});
        if let Some(q) = quality {
            p["quality"] = json!(q);
        }
        let r = shot(&mut s, id, p);
        unb64(r["result"]["data"].as_str().unwrap_or_else(|| panic!("{format} {quality:?}: {r}")))
    };
    let png = image("png", None);
    assert!(image("png", Some(101)) == png, "png не смотрит на quality");
    for format in ["jpeg", "webp"] {
        let q80 = image(format, None);
        for q in [80, 101, -1] {
            assert!(image(format, Some(q)) == q80, "{format} quality {q}");
        }
        let low = image(format, Some(5));
        assert!(low.len() < q80.len(), "{format}: {} {}", low.len(), q80.len());
    }
    let (q80, lossless) = (image("webp", None), image("webp", Some(100)));
    let has = |b: &[u8], tag: &[u8]| b.windows(4).any(|w| w == tag);
    assert_eq!((&q80[..4], &q80[8..12]), (b"RIFF".as_slice(), b"WEBP".as_slice()));
    assert!(has(&q80, b"VP8 ") && has(&lossless, b"VP8L"));
    let (png, q80, lossless) = (decoded(&png), decoded(&q80), decoded(&lossless));
    assert_eq!((png.width(), png.height()), (100, 80));
    assert!(lossless == png, "без потерь — пиксели PNG");
    assert_eq!((q80.width(), q80.height()), (100, 80));
    let off = q80.data().iter().zip(png.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
    assert!((1..=24).contains(&off), "с потерями: {off}");
}

fn attach(s: &mut TcpStream, id: i64, ctx: Option<&str>, url: &str) -> (String, String) {
    let mut p = json!({"url": url});
    if let Some(c) = ctx {
        p["browserContextId"] = json!(c);
    }
    let (_, r) = call(s, id, None, "Target.createTarget", p);
    let tid = r["result"]["targetId"].as_str().unwrap_or_else(|| panic!("{r}")).to_string();
    let (_, r) = call(s, id + 1, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
    (tid, r["result"]["sessionId"].as_str().unwrap().to_string())
}

fn cookies_network_and_storage_methods(engine: &str) {
    let web = page_server();
    let origin = format!("http://127.0.0.1:{web}");
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, sid) = attach(&mut s, 1, None, &format!("{origin}/"));
    let sid = sid.as_str();
    let (_, r) = call(&mut s, 10, Some(sid), "Network.setCookies", json!({"cookies": [
        {"name": "a", "value": "1", "url": format!("{origin}/")},
        {"name": "b", "value": "2", "url": format!("{origin}/"), "httpOnly": true, "sameSite": "Strict", "expires": 4102444800.0},
    ]}));
    assert!(r["error"].is_null(), "{r}");
    let (_, r) = call(&mut s, 11, Some(sid), "Network.getCookies", json!({}));
    let cs = r["result"]["cookies"].as_array().unwrap();
    assert_eq!(cs.len(), 2, "{r}");
    let b = cs.iter().find(|c| c["name"] == "b").unwrap();
    assert_eq!((b["value"].as_str(), b["domain"].as_str(), b["path"].as_str()), (Some("2"), Some("127.0.0.1"), Some("/")), "{b}");
    assert_eq!((&b["httpOnly"], &b["secure"], &b["session"], &b["sameSite"], &b["size"]), (&json!(true), &json!(false), &json!(false), &json!("Strict"), &json!(2)), "{b}");
    // Срок ограничен 400 днями: `CanonicalCookie::ValidateAndAdjustExpiryDate` (net/cookies/canonical_cookie.cc:266).
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    assert!((b["expires"].as_f64().unwrap() - now - 400.0 * 86400.0).abs() < 300.0, "{b}");
    let a = cs.iter().find(|c| c["name"] == "a").unwrap();
    assert_eq!((&a["session"], &a["expires"]), (&json!(true), &json!(-1.0)), "{a}");
    // страница видит только не-HttpOnly
    assert_eq!(eval(&mut s, 12, sid, "document.cookie"), json!("a=1"));
    // другой URL — других cookies нет
    let (_, r) = call(&mut s, 13, Some(sid), "Network.getCookies", json!({"urls": ["http://localhost:1/"]}));
    assert_eq!(r["result"]["cookies"], json!([]), "{r}");
    let (_, r) = call(&mut s, 14, None, "Storage.getCookies", json!({}));
    assert_eq!(r["result"]["cookies"].as_array().unwrap().len(), 2, "{r}");
    // неверное поле — ошибка, ничего не записано
    let (_, r) = call(&mut s, 15, Some(sid), "Network.setCookies", json!({"cookies": [{"name": "c", "value": "3", "url": format!("{origin}/")}, {"name": "d", "value": "4"}]}));
    assert!(r["error"].is_object(), "{r}");
    let (_, r) = call(&mut s, 16, Some(sid), "Network.deleteCookies", json!({"name": "a", "url": format!("{origin}/")}));
    assert!(r["error"].is_null(), "{r}");
    let (_, r) = call(&mut s, 17, Some(sid), "Network.getCookies", json!({}));
    let names: Vec<&str> = r["result"]["cookies"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["b"], "{r}");
    let (_, r) = call(&mut s, 18, Some(sid), "Network.clearBrowserCookies", json!({}));
    assert!(r["error"].is_null(), "{r}");
    let (_, r) = call(&mut s, 19, None, "Storage.setCookies", json!({"cookies": [{"name": "z", "value": "9", "domain": "127.0.0.1", "path": "/"}]}));
    assert!(r["error"].is_null(), "{r}");
    assert_eq!(eval(&mut s, 20, sid, "document.cookie"), json!("z=9"));
    let (_, r) = call(&mut s, 21, None, "Storage.clearCookies", json!({}));
    assert!(r["error"].is_null(), "{r}");
    assert_eq!(eval(&mut s, 22, sid, "document.cookie"), json!(""));
}

fn browser_contexts_isolate_cookies_and_storage_and_close_targets(engine: &str) {
    let web = page_server();
    let origin = format!("http://127.0.0.1:{web}/");
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    call(&mut s, 90, None, "Target.setDiscoverTargets", json!({"discover": true}));
    let (_, r) = call(&mut s, 1, None, "Target.createBrowserContext", json!({"disposeOnDetach": true}));
    let (a, b) = (r["result"]["browserContextId"].as_str().unwrap().to_string(), {
        let (_, r) = call(&mut s, 2, None, "Target.createBrowserContext", json!({}));
        r["result"]["browserContextId"].as_str().unwrap().to_string()
    });
    assert_ne!(a, b);
    let (ta, sa) = attach(&mut s, 3, Some(&a), &origin);
    let (_, sb) = attach(&mut s, 5, Some(&b), &origin);
    let (_, sd) = attach(&mut s, 7, None, &origin);
    let (_, r) = call(&mut s, 9, None, "Target.getTargetInfo", json!({"targetId": ta}));
    assert_eq!(r["result"]["targetInfo"]["browserContextId"], json!(a), "{r}");
    let (_, r) = call(&mut s, 10, None, "Storage.setCookies", json!({"browserContextId": a, "cookies": [{"name": "k", "value": "v", "url": origin}]}));
    assert!(r["error"].is_null(), "{r}");
    assert_eq!(eval(&mut s, 11, &sa, "document.cookie"), json!("k=v"));
    assert_eq!(eval(&mut s, 12, &sb, "document.cookie"), json!(""));
    assert_eq!(eval(&mut s, 13, &sd, "document.cookie"), json!(""));
    let (_, r) = call(&mut s, 14, None, "Storage.getCookies", json!({"browserContextId": b}));
    assert_eq!(r["result"]["cookies"], json!([]), "{r}");
    eval(&mut s, 15, &sa, "localStorage.setItem('x', '1'); sessionStorage.setItem('y', '2')");
    assert_eq!(eval(&mut s, 16, &sa, "localStorage.getItem('x')"), json!("1"));
    assert_eq!(eval(&mut s, 17, &sb, "localStorage.getItem('x')"), Value::Null);
    assert_eq!(eval(&mut s, 18, &sd, "localStorage.getItem('x')"), Value::Null);
    // неизвестный контекст
    let (_, r) = call(&mut s, 19, None, "Target.createTarget", json!({"url": "about:blank", "browserContextId": "nope"}));
    assert!(r["error"].is_object(), "{r}");
    // закрытие контекста: его цель уничтожена, чужие целы
    let (mut evs, r) = call(&mut s, 20, None, "Target.disposeBrowserContext", json!({"browserContextId": a}));
    assert!(r["error"].is_null(), "{r}");
    while !(evs.iter().any(|e| e["method"] == "Target.targetDestroyed") && evs.iter().any(|e| e["method"] == "Target.detachedFromTarget")) {
        evs.push(recv(&mut s));
    }
    let destroyed = evs.iter().find(|e| e["method"] == "Target.targetDestroyed").unwrap();
    assert_eq!(destroyed["params"]["targetId"], json!(ta), "{destroyed}");
    let (_, r) = call(&mut s, 21, None, "Target.disposeBrowserContext", json!({"browserContextId": a}));
    assert!(r["error"].is_object(), "{r}");
    assert_eq!(eval(&mut s, 22, &sb, "1 + 1"), json!(2));
    let (_, r) = call(&mut s, 23, None, "Target.getTargets", json!({}));
    assert_eq!(r["result"]["targetInfos"].as_array().unwrap().len(), 2, "{r}");
}

fn emulation_overrides_locale_timezone_and_place_accept_profile_values_only(engine: &str) {
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, sid) = attach(&mut s, 1, None, "about:blank");
    let sid = sid.as_str();
    let ua = eval(&mut s, 10, sid, "navigator.userAgent");
    let profile: Value = serde_json::from_str(&std::fs::read_to_string(PROFILE).unwrap()).unwrap();
    let tz = profile["locale"]["timezone"].clone();
    let lang = profile["locale"]["languages"][0].clone();
    let al_full = profile["net"]["accept_language"].as_str().unwrap().to_string();
    let al_list = al_full.split(',').map(|t| t.split(';').next().unwrap()).collect::<Vec<_>>().join(",");
    let ok = |s: &mut TcpStream, id: i64, m: &str, p: Value| {
        let (_, r) = call(s, id, Some(sid), m, p);
        assert!(r["error"].is_null(), "{m}: {r}");
    };
    let bad = |s: &mut TcpStream, id: i64, m: &str, p: Value| {
        let (_, r) = call(s, id, Some(sid), m, p);
        assert_eq!(r["error"]["code"], json!(-32000), "{m}: {r}");
    };
    // то, что шлёт Playwright newContext() без опций, и значения профиля
    ok(&mut s, 20, "Emulation.setGeolocationOverride", json!({}));
    ok(&mut s, 21, "Emulation.setUserAgentOverride", json!({"userAgent": ""}));
    ok(&mut s, 22, "Emulation.setUserAgentOverride", json!({"userAgent": ua}));
    ok(&mut s, 23, "Network.setUserAgentOverride", json!({"userAgent": ua, "acceptLanguage": al_list}));
    ok(&mut s, 24, "Emulation.setLocaleOverride", json!({"locale": profile["locale"]["ui"]}));
    ok(&mut s, 25, "Emulation.setLocaleOverride", json!({}));
    ok(&mut s, 26, "Emulation.setTimezoneOverride", json!({"timezoneId": tz}));
    ok(&mut s, 27, "Emulation.setTimezoneOverride", json!({"timezoneId": ""}));
    // UA, язык запросов и платформа — поверх профиля (ADR 161), каждая команда заменяет все
    ok(&mut s, 30, "Emulation.setUserAgentOverride", json!({"userAgent": "Mozilla/5.0 Other"}));
    assert_eq!(eval(&mut s, 45, sid, "navigator.userAgent"), "Mozilla/5.0 Other");
    ok(&mut s, 31, "Network.setUserAgentOverride", json!({"userAgent": ua, "acceptLanguage": "xx-YY"}));
    assert_eq!(eval(&mut s, 46, sid, "[navigator.userAgent, navigator.language]"), json!([ua, "xx-YY"]));
    ok(&mut s, 32, "Emulation.setUserAgentOverride", json!({"userAgent": ua, "platform": "Nope"}));
    assert_eq!(eval(&mut s, 47, sid, "[navigator.platform, navigator.language]"), json!(["Nope", lang]));
    // отличное от профиля — явная ошибка
    bad(&mut s, 33, "Emulation.setLocaleOverride", json!({"locale": "xx-YY"}));
    // `languages[0]` — не язык интерфейса: у Chrome `Intl` сменился бы с `ru` на `ru-RU`
    bad(&mut s, 50, "Emulation.setLocaleOverride", json!({"locale": lang}));
    // пояс — любой (`cdp_locale.rs`)
    ok(&mut s, 34, "Emulation.setTimezoneOverride", json!({"timezoneId": "Pacific/Kiritimati"}));
    assert_eq!(eval(&mut s, 51, sid, "new Date(1557437122406).getTimezoneOffset()"), -840);
    ok(&mut s, 52, "Emulation.setTimezoneOverride", json!({"timezoneId": ""}));
    bad(&mut s, 35, "Emulation.setGeolocationOverride", json!({"latitude": 1.0, "longitude": 2.0, "accuracy": 1.0}));
    // один язык из списка профиля — тоже команда
    ok(&mut s, 36, "Network.setUserAgentOverride", json!({"userAgent": ua, "acceptLanguage": lang}));
    assert_eq!(eval(&mut s, 48, sid, "[...navigator.languages]"), json!([lang]));
    // userAgentMetadata: обязательные поля, значения профиля и свои
    let ch = &profile["net"]["client_hints"];
    let meta = json!({"platform": ch["platform"], "platformVersion": ch["platform_version"], "architecture": ch["architecture"], "model": ch["model"], "mobile": ch["mobile"]});
    ok(&mut s, 37, "Emulation.setUserAgentOverride", json!({"userAgent": ua, "userAgentMetadata": meta}));
    let mut fv = meta.clone();
    fv["fullVersion"] = profile["meta"]["chrome_version"].clone();
    ok(&mut s, 38, "Emulation.setUserAgentOverride", json!({"userAgent": ua, "userAgentMetadata": fv}));
    let mut m = meta.clone();
    m.as_object_mut().unwrap().remove("model");
    let (_, r) = call(&mut s, 41, Some(sid), "Emulation.setUserAgentOverride", json!({"userAgent": ua, "userAgentMetadata": m}));
    assert_eq!(r["error"]["code"], json!(-32602), "{r}");
    let mut m = meta.clone();
    m["fullVersion"] = json!("1.2.3.4");
    ok(&mut s, 42, "Emulation.setUserAgentOverride", json!({"userAgent": ua, "userAgentMetadata": m}));
    let mut m = meta.clone();
    m["formFactors"] = json!(["Mobile"]);
    ok(&mut s, 43, "Emulation.setUserAgentOverride", json!({"userAgent": ua, "userAgentMetadata": m}));
    let mut m = meta.clone();
    m["fullVersionList"] = json!([{"brand": "Chromium", "version": "1.0.0.0"}]);
    ok(&mut s, 44, "Emulation.setUserAgentOverride", json!({"userAgent": ua, "userAgentMetadata": m}));
    ok(&mut s, 49, "Emulation.setUserAgentOverride", json!({"userAgent": ""}));
    // страница по-прежнему видит профиль
    assert_eq!(eval(&mut s, 40, sid, "navigator.userAgent"), ua);
}

fn cookie_leading_dot_is_domain_cookie_and_bypass_list_is_accepted(engine: &str) {
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, sid) = attach(&mut s, 1, None, "about:blank");
    let sid = sid.as_str();
    let (_, r) = call(&mut s, 2, Some(sid), "Network.setCookie", json!({"name": "a", "value": "1", "domain": ".example.com", "path": "/"}));
    assert_eq!(r["result"]["success"], json!(true), "{r}");
    let (_, r) = call(&mut s, 3, Some(sid), "Network.getCookies", json!({"urls": ["http://sub.example.com/"]}));
    assert_eq!(r["result"]["cookies"].as_array().unwrap().len(), 1, "domain cookie must reach subdomains: {r}");
    let (_, r) = call(&mut s, 4, Some(sid), "Network.setCookie", json!({"name": "b", "value": "1", "url": "http://example.org/"}));
    assert_eq!(r["result"]["success"], json!(true), "{r}");
    let (_, r) = call(&mut s, 5, Some(sid), "Network.getCookies", json!({"urls": ["http://sub.example.org/"]}));
    assert!(r["result"]["cookies"].as_array().unwrap().is_empty(), "host-only cookie must not reach subdomains: {r}");
    let (_, r) = call(&mut s, 6, Some(sid), "Network.setCookie", json!({"name": "__Host-c", "value": "1", "domain": "example.com", "path": "/", "secure": true}));
    // `domain` без точки — cookie только хоста, `__Host-` принимается (network_handler.cc:481-496).
    assert_eq!(r["result"]["success"], json!(true), "{r}");
    let (_, r) = call(&mut s, 9, Some(sid), "Network.setCookie", json!({"name": "__Host-d", "value": "1", "domain": ".example.com", "path": "/", "secure": true}));
    assert_eq!((&r["error"]["code"], &r["error"]["message"]), (&json!(-32602), &json!("Sanitizing cookie failed")), "{r}");
    // `proxyBypassList` разбирается как у Chrome и действует вместе с `proxyServer`; без него игнорируется.
    for (id, p) in [(7, json!({"proxyServer": "socks5h://127.0.0.1:9", "proxyBypassList": "localhost,*.test"})), (8, json!({"proxyBypassList": "localhost"}))] {
        let (_, r) = call(&mut s, id, None, "Target.createBrowserContext", p);
        assert!(r["result"]["browserContextId"].is_string(), "{r}");
    }
}

type SeenCookies = std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>;

/// Сервер пишет `Host` (без порта) и `Cookie` каждого запроса.
fn cookie_server() -> (u16, SeenCookies) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let log = log.clone();
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&data).into_owned();
                let get = |k: &str| head.lines().filter_map(|l| l.split_once(": ")).find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.to_string()).unwrap_or_default();
                log.lock().unwrap().push((get("host").split(':').next().unwrap().to_string(), get("cookie")));
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
            });
        }
    });
    (port, seen)
}

/// `addCookies` с `__Host-` и `domain` без точки: на поддомен уходит только доменная cookie.
fn storage_set_cookies_host_prefix_and_scope_reach_the_wire(engine: &str) {
    let (web, seen) = cookie_server();
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, r) = call(&mut s, 1, None, "Storage.setCookies", json!({"cookies": [
        {"name": "__Host-s", "value": "1", "domain": "app.localhost", "path": "/", "secure": true},
        {"name": "h", "value": "2", "domain": "app.localhost", "path": "/"},
        {"name": "d", "value": "3", "domain": ".app.localhost", "path": "/"},
    ]}));
    assert!(r["error"].is_null(), "{r}");
    let (_, r) = call(&mut s, 2, None, "Storage.getCookies", json!({}));
    let mut have: Vec<(&str, &str)> = r["result"]["cookies"].as_array().unwrap().iter().map(|c| (c["name"].as_str().unwrap(), c["domain"].as_str().unwrap())).collect();
    have.sort();
    assert_eq!(have, [("__Host-s", "app.localhost"), ("d", ".app.localhost"), ("h", "app.localhost")], "{r}");
    for (id, host, want) in [(3, "app.localhost", "__Host-s=1; h=2; d=3"), (5, "sub.app.localhost", "d=3")] {
        attach(&mut s, id, None, &format!("http://{host}:{web}/"));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let got = loop {
            if let Some((_, c)) = seen.lock().unwrap().iter().find(|(h, _)| h == host) {
                break c.clone();
            }
            assert!(std::time::Instant::now() < end, "{host}: запроса нет");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert_eq!(got, want, "{host}");
    }
}

fn browser_contexts_listed_in_creation_order_and_download_behavior_checks_id(engine: &str) {
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, r) = call(&mut s, 1, None, "Target.getBrowserContexts", json!({}));
    assert!(r["result"]["browserContextIds"].as_array().unwrap().is_empty(), "{r}");
    let mut ids = Vec::new();
    for i in 0..2 {
        let (_, r) = call(&mut s, 2 + i, None, "Target.createBrowserContext", json!({}));
        ids.push(r["result"]["browserContextId"].as_str().unwrap().to_string());
    }
    let (_, r) = call(&mut s, 5, None, "Target.getBrowserContexts", json!({}));
    assert_eq!(r["result"]["browserContextIds"], json!(ids), "{r}");
    let (_, r) = call(&mut s, 6, None, "Browser.setDownloadBehavior", json!({"behavior": "deny", "browserContextId": ids[0]}));
    assert_eq!(r["result"], json!({}), "{r}");
    let (_, r) = call(&mut s, 7, None, "Browser.setDownloadBehavior", json!({"behavior": "deny", "browserContextId": "NOPE"}));
    assert_eq!(r["error"]["code"], json!(-32602), "{r}");
}

fn window_for_target_per_context_with_profile_bounds(engine: &str) {
    let web = page_server();
    let origin = format!("http://127.0.0.1:{web}/");
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let (_, r) = call(&mut s, 1, None, "Target.createBrowserContext", json!({}));
    let ctx = r["result"]["browserContextId"].as_str().unwrap().to_string();
    let (t0, _) = attach(&mut s, 2, None, &origin);
    let (t1, _) = attach(&mut s, 4, Some(&ctx), &origin);
    let (_, a) = call(&mut s, 6, None, "Browser.getWindowForTarget", json!({"targetId": t0}));
    let (_, b) = call(&mut s, 7, None, "Browser.getWindowForTarget", json!({"targetId": t1}));
    assert_ne!(a["result"]["windowId"], b["result"]["windowId"], "{a} {b}");
    assert_eq!(a["result"]["bounds"]["windowState"], json!("normal"), "{a}");
    assert_eq!(a["result"]["bounds"], b["result"]["bounds"]);
    let (_, sid1) = attach(&mut s, 11, Some(&ctx), &origin);
    let (_, r) = call(&mut s, 12, Some(&sid1), "Browser.getWindowForTarget", json!({}));
    assert!(r["result"]["windowId"].is_i64(), "{r}");
    let w = b["result"]["windowId"].clone();
    let (_, r) = call(&mut s, 8, None, "Browser.getWindowBounds", json!({"windowId": w}));
    assert_eq!(r["result"]["bounds"], a["result"]["bounds"], "{r}");
    assert!(a["result"]["bounds"]["width"].as_i64().unwrap() > 0);
    let (_, r) = call(&mut s, 13, None, "Browser.setWindowBounds", json!({"windowId": w, "bounds": {"width": 801, "height": 602}}));
    assert_eq!(r["result"], json!({}), "{r}");
    let (_, r) = call(&mut s, 16, Some(&sid1), "Browser.setWindowBounds", json!({"windowId": w, "bounds": {"width": 801, "height": 602}}));
    assert_eq!(r["result"], json!({}), "{r}");
    let (_, r) = call(&mut s, 14, None, "Browser.getWindowBounds", json!({"windowId": w}));
    assert_eq!(r["result"]["bounds"]["width"], json!(801), "{r}");
    let (_, r) = call(&mut s, 15, None, "Browser.getWindowForTarget", json!({"targetId": t0}));
    assert_eq!(r["result"]["bounds"], a["result"]["bounds"], "{r}");
    let (_, r) = call(&mut s, 9, None, "Browser.getWindowBounds", json!({"windowId": 999}));
    assert!(r["error"].is_object(), "{r}");
    let (_, r) = call(&mut s, 10, None, "Browser.getWindowForTarget", json!({"targetId": "nope"}));
    assert!(r["error"].is_object(), "{r}");
}

/// Дочерние `untra engine` процесса `pid` (не Linux, нет `/proc`: `ps`).
#[cfg(not(target_os = "linux"))]
pub(crate) fn engines_of(pid: u32) -> Vec<u32> {
    let out = Command::new("ps").args(["-A", "-o", "pid=,ppid=,command="]).output().unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let (p, pp): (u32, u32) = (f.next()?.parse().ok()?, f.next()?.parse().ok()?);
            (pp == pid && l.trim_end().ends_with(" engine")).then_some(p)
        })
        .collect()
}

#[cfg(not(target_os = "linux"))]
fn process_exists(pid: u32) -> bool {
    Command::new("ps").args(["-p", &pid.to_string()]).output().unwrap().status.success()
}

#[cfg(target_os = "linux")]
fn process_exists(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// Дочерние `untra engine` процесса `pid` (Linux, `/proc`).
#[cfg(target_os = "linux")]
pub(crate) fn engines_of(pid: u32) -> Vec<u32> {
    let me = pid.to_string();
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|d| d.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter(|p| {
            let stat = std::fs::read_to_string(format!("/proc/{p}/stat")).unwrap_or_default();
            let cmd = std::fs::read(format!("/proc/{p}/cmdline")).unwrap_or_default();
            stat.rsplit(") ").next().and_then(|r| r.split(' ').nth(1)) == Some(me.as_str()) && cmd.ends_with(b"engine\0")
        })
        .collect()
}

/// `--engine process`: страницы целей — в дочернем `untra engine`, контекст браузера — там же; гибель движка —
/// ошибка команды страницы, движок дождан, сервер жив.
#[test]
fn process_engine_serves_targets_and_its_death_spares_the_server() {
    let cdp = start_in("process");
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    assert_eq!(eval(&mut s, 10, &sid, "6 * 7"), json!(42));
    let (_, r) = call(&mut s, 11, None, "Target.createBrowserContext", json!({}));
    let ctx = r["result"]["browserContextId"].as_str().unwrap().to_string();
    let (_, r) = call(&mut s, 12, None, "Target.createTarget", json!({"url": "about:blank", "browserContextId": ctx}));
    assert!(r["result"]["targetId"].is_string(), "{r}");
    let engines = engines_of(cdp.child.id());
    assert_eq!(engines.len(), 1, "{engines:?}");
    let pid = engines[0];
    assert!(Command::new("kill").args(["-9", &pid.to_string()]).status().unwrap().success());
    let reaped = (0..250).any(|_| {
        let gone = !process_exists(pid);
        if !gone {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        gone
    });
    assert!(reaped, "engine {pid} not reaped");
    let (_, r) = call(&mut s, 13, Some(&sid), "Runtime.evaluate", json!({"expression": "1"}));
    assert!(r["error"]["message"].as_str().unwrap_or_default().contains("engine"), "{r}");
    assert!(http_get(cdp.port, "/json/version").contains("Chrome/157."));
}

/// Иконка вкладки (ADR 102): история — на контекст, а не на вкладку; вторая вкладка того же
/// контекста `/favicon.ico` не запрашивает (Chrome: найденная иконка — в истории профиля).
fn favicon_requested_once_per_context(engine: &str) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let hits = Arc::new(AtomicUsize::new(0));
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let web = l.local_addr().unwrap().port();
    let h = hits.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let h = h.clone();
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let (ct, body) = if data.starts_with(b"GET /favicon.ico") {
                    h.fetch_add(1, Ordering::SeqCst);
                    ("image/svg+xml", "<svg xmlns='http://www.w3.org/2000/svg'/>")
                } else {
                    ("text/html", "<!DOCTYPE html><title>t</title><body>")
                };
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    let cdp = start_in(engine);
    let mut s = connect(&cdp);
    let url = format!("http://127.0.0.1:{web}/");
    let (_, sid1) = open_page(&mut s, 1);
    navigate_wait(&mut s, 10, &sid1, &url);
    let wait = |n: usize| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while hits.load(Ordering::SeqCst) < n && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    };
    wait(1);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let (_, sid2) = open_page(&mut s, 20);
    navigate_wait(&mut s, 30, &sid2, &url);
    // Отрицательное ожидание: запроса, которого быть не должно, ждём ограниченное время.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

/// Каждый сценарий — в обоих видах: страницы на потоках сервера и в процессе движка
/// (`--engine process`, ADR 008): клиент CDP разницы не видит.
macro_rules! both_engines {
    ($($name:ident),* $(,)?) => {
        mod thread {
            $(#[test] fn $name() { super::$name("thread") })*
        }
        mod process {
            $(#[test] fn $name() { super::$name("process") })*
        }
    };
}

both_engines!(
    favicon_requested_once_per_context,
    version_create_navigate_evaluate,
    version_fields_come_from_profile,
    emulation_device_metrics_persist_across_navigation,
    isolated_world_and_init_scripts,
    init_script_in_named_world_and_run_immediately,
    remote_objects_evaluate_call_release,
    remote_objects_errors_and_details,
    navigation_history_and_layout_metrics,
    network_events_follow_navigation,
    same_document_navigation_and_history_traversal,
    replace_state_replaces_current_history_entry,
    response_bodies_only_after_network_enable,
    dom_node_methods_describe_resolve_scroll_quads_boxmodel,
    history_from_native_snapshot_push_after_back_and_duplicates,
    native_dom_methods_by_backend_id_do_not_run_page_js,
    input_key_events_and_insert_text_native,
    input_wheel_event_scrolls_page,
    capture_screenshot_formats_clip_and_background,
    cookies_network_and_storage_methods,
    browser_contexts_isolate_cookies_and_storage_and_close_targets,
    emulation_overrides_locale_timezone_and_place_accept_profile_values_only,
    cookie_leading_dot_is_domain_cookie_and_bypass_list_is_accepted,
    storage_set_cookies_host_prefix_and_scope_reach_the_wire,
    browser_contexts_listed_in_creation_order_and_download_behavior_checks_id,
    window_for_target_per_context_with_profile_bounds,
);
