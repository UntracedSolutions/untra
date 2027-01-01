//! `untra cdp`: `Input.dispatchTouchEvent` — тап и две точки доходят до страницы, ошибки параметров и их порядок — как у
//! Chrome for Testing 157.0.8103.78 (съёмка той же команды).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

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

fn start(engine: &str) -> Cdp {
    start_with(engine, &[])
}

fn start_with(engine: &str, extra: &[&str]) -> Cdp {
    let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .args(["cdp", "--profile", PROFILE, "--allow-private", "--port", "0", "--engine", engine])
        .args(extra)
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    // предупреждения загрузки профиля идут раньше адреса
    while stderr.read_line(&mut line).unwrap() > 0 && line.starts_with("untra: warning:") {
        line.clear();
    }
    assert!(line.starts_with("untra cdp: ws://"), "{line}");
    let port = line.split_once("ws://").unwrap().1.split('/').next().unwrap().rsplit(':').next().unwrap().parse().unwrap_or_else(|_| panic!("{line}"));
    Cdp { child, port, _stderr: stderr }
}

fn connect(cdp: &Cdp) -> TcpStream {
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    write!(s, "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", cdp.port).unwrap();
    let mut r = String::new();
    s.read_to_string(&mut r).unwrap();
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

/// Команда сессии и ответ (с ошибкой или без).
fn call(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> Value {
    send(s, json!({"id": id, "method": method, "params": params, "sessionId": sid}));
    loop {
        let v = recv(s);
        if v["id"] == id {
            return v;
        }
    }
}

/// Страница с журналом событий у кнопки `a` (0, 0, 100×60) и блока `b` (150, 0).
fn open(s: &mut TcpStream) -> String {
    open_target(s).1
}

/// `open`: номер цели и сессия.
fn open_target(s: &mut TcpStream) -> (String, String) {
    let r = root(s, 1, "Target.createTarget", json!({"url": "about:blank"}));
    let target = r["targetId"].as_str().unwrap().to_string();
    let r = root(s, 2, "Target.attachToTarget", json!({"targetId": target, "flatten": true}));
    let sid = r["sessionId"].as_str().unwrap().to_string();
    fill(s, &sid);
    (target, sid)
}

/// Содержимое и журнал текущего документа.
fn fill(s: &mut TcpStream, sid: &str) {
    let page = r#"document.body.innerHTML = '<style>body{margin:0}button,div{position:absolute;top:0;width:100px;height:60px}</style>'
        + '<button id=a style="left:0"></button><div id=b style="left:150px"></div>';
        var L = [];
        for (const t of ['pointerdown', 'pointerup', 'touchstart', 'touchmove', 'touchend', 'touchcancel', 'mousedown', 'mouseup', 'click'])
            addEventListener(t, e => L.push(t + '@' + e.target.id + (e.changedTouches ? [...e.changedTouches].map(t => t.identifier).join('+') : '')
                + (e.shiftKey ? '^' : '')), true)"#;
    let r = ok(s, 3, sid, "Runtime.evaluate", json!({"expression": page}));
    assert!(r["exceptionDetails"].is_null(), "{r}");
}

fn root(s: &mut TcpStream, id: i64, method: &str, params: Value) -> Value {
    send(s, json!({"id": id, "method": method, "params": params}));
    loop {
        let v = recv(s);
        if v["id"] == id {
            assert!(v["error"].is_null(), "{method}: {v}");
            return v["result"].clone();
        }
    }
}

fn ok(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> Value {
    let v = call(s, id, sid, method, params);
    assert!(v["error"].is_null(), "{method}: {v}");
    v["result"].clone()
}

fn touch(s: &mut TcpStream, sid: &str, ty: &str, points: Value) -> Value {
    call(s, 10, sid, "Input.dispatchTouchEvent", json!({"type": ty, "touchPoints": points, "modifiers": 8}))
}

fn log(s: &mut TcpStream, sid: &str) -> String {
    let e = json!({"expression": "L.splice(0).join(' ')", "returnByValue": true});
    ok(s, 11, sid, "Runtime.evaluate", e)["result"]["value"].as_str().unwrap().to_string()
}

fn tap_and_points(engine: &str) {
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    assert_eq!(touch(&mut s, &sid, "touchStart", json!([{"x": 20, "y": 20}]))["result"], json!({}));
    assert_eq!(touch(&mut s, &sid, "touchEnd", json!([]))["result"], json!({}));
    assert_eq!(log(&mut s, &sid), "pointerdown@a^ touchstart@a0^ pointerup@a^ touchend@a0^ mousedown@a^ mouseup@a^ click@a^");
    let points = |x: i32| json!([{"x": x, "y": 20, "id": 1}, {"x": x + 150, "y": 20, "id": 2}]);
    for (ty, p) in [("touchStart", points(20)), ("touchMove", points(22)), ("touchCancel", json!([]))] {
        assert_eq!(touch(&mut s, &sid, ty, p)["result"], json!({}), "{ty}");
    }
    let want = "pointerdown@a^ touchstart@a1^ pointerdown@b^ touchstart@b2^ touchmove@a1+2^ touchmove@b1+2^ touchcancel@a1+2^ touchcancel@b1+2^";
    assert_eq!(log(&mut s, &sid), want);
}

fn errors(engine: &str) {
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    let one = json!([{"x": 1, "y": 1}]);
    let many: Vec<Value> = (0..17).map(|x| json!({"x": x, "y": 300})).collect();
    for (ty, points, code, message) in [
        ("touchEnd", json!([]), -32602, "Must send a TouchStart first to start a new touch."),
        ("touchMove", one.clone(), -32602, "Must send a TouchStart first to start a new touch."),
        ("touchStart", json!([]), -32602, "TouchStart and TouchMove must have at least one touch point."),
        ("touchCancel", one.clone(), -32602, "TouchCancel must not have any touch points."),
        ("touchFoo", one, -32602, "Unexpected event type 'touchFoo'"),
        ("touchStart", json!([{"x": 1, "y": 1, "force": 2}]), -32602, "'force' should be in the range of [0,1]"),
        ("touchStart", json!([{"x": 1, "y": 1, "tiltX": 91}]), -32602, "'tilt_x' should be in the range of [-90,90]"),
        ("touchStart", json!([{"x": 1, "y": 1, "twist": 360}]), -32602, "'twist' should be in the range of [0,359]"),
        ("touchStart", json!([{"x": 1, "y": 1, "id": 1}, {"x": 2, "y": 2}]), -32602, "All or none of the provided TouchPoints must supply ids."),
        ("touchStart", json!([{"y": 1}]), -32602, "Invalid parameters"),
    ] {
        let e = touch(&mut s, &sid, ty, points)["error"].clone();
        assert_eq!((&e["code"], &e["message"]), (&json!(code), &json!(message)), "{ty}");
    }
    let e = touch(&mut s, &sid, "touchStart", json!([{"y": 1}]))["error"]["data"].clone();
    let data = e.as_str().unwrap_or_default();
    assert!(data.starts_with("Failed to deserialize params.touchPoints.x - BINDINGS: mandatory field missing"), "{data}");
    assert_eq!(log(&mut s, &sid), "", "ошибочная команда не доходит до страницы");
    let e = touch(&mut s, &sid, "touchStart", json!(many))["error"].clone();
    assert_eq!((&e["code"], &e["message"]), (&json!(-32000), &json!("Exceeded maximum touch points limit of 16")));
}

/// Нажатые точки — сессии (`InputHandler::Disable`): новая о них не знает, и прежняя последовательность ей не видна.
fn points_belong_to_session(engine: &str) {
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (target, sid) = open_target(&mut s);
    assert_eq!(touch(&mut s, &sid, "touchStart", json!([{"x": 20, "y": 20}]))["result"], json!({}));
    let other = root(&mut s, 21, "Target.attachToTarget", json!({"targetId": target, "flatten": true}))["sessionId"].as_str().unwrap().to_string();
    let refused = |r: Value| {
        let e = &r["error"];
        assert_eq!((&e["code"], &e["message"]), (&json!(-32602), &json!("Must send a TouchStart first to start a new touch.")), "{r}");
    };
    refused(touch(&mut s, &other, "touchEnd", json!([])));
    root(&mut s, 22, "Target.detachFromTarget", json!({"sessionId": sid}));
    refused(touch(&mut s, &other, "touchEnd", json!([])));
    // Отключение клиента закрывает его сессии.
    assert_eq!(touch(&mut s, &other, "touchStart", json!([{"x": 170, "y": 20, "id": 5}]))["result"], json!({}));
    drop(s);
    let mut s = connect(&cdp);
    let sid = root(&mut s, 23, "Target.attachToTarget", json!({"targetId": target, "flatten": true}))["sessionId"].as_str().unwrap().to_string();
    refused(touch(&mut s, &sid, "touchEnd", json!([])));
}

/// Сервер одной страницы; порт.
fn serve() -> u16 {
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let mut c = BufReader::new(c.unwrap());
            let mut line = String::new();
            while c.read_line(&mut line).unwrap_or(0) > 2 {
                line.clear();
            }
            let _ = c.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 4\r\nConnection: close\r\n\r\n<p>x");
        }
    });
    port
}

/// Переход между нажатием и отпусканием: команда удаётся, новому документу событий нет, точка снята (съёмка).
fn touch_end_after_navigation(engine: &str) {
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 30, &sid, "Page.enable", json!({}));
    let url = format!("http://127.0.0.1:{}/", serve());
    assert_eq!(touch(&mut s, &sid, "touchStart", json!([{"x": 20, "y": 20}]))["result"], json!({}));
    send(&mut s, json!({"id": 31, "method": "Page.navigate", "params": {"url": url}, "sessionId": sid}));
    let (mut answered, mut loaded) = (false, false);
    while !(answered && loaded) {
        let v = recv(&mut s);
        assert!(v["error"].is_null() && v["result"]["errorText"].is_null(), "{v}");
        answered |= v["id"] == 31;
        loaded |= v["method"] == "Page.loadEventFired";
    }
    fill(&mut s, &sid);
    assert_eq!(touch(&mut s, &sid, "touchEnd", json!([]))["result"], json!({}));
    assert_eq!(log(&mut s, &sid), "");
    assert_eq!(touch(&mut s, &sid, "touchEnd", json!([]))["error"]["code"], json!(-32602));
    assert_eq!(touch(&mut s, &sid, "touchStart", json!([{"x": 20, "y": 20}]))["result"], json!({}));
    assert_eq!(touch(&mut s, &sid, "touchEnd", json!([]))["result"], json!({}));
    assert_eq!(log(&mut s, &sid), "pointerdown@a^ touchstart@a0^ pointerup@a^ touchend@a0^ mousedown@a^ mouseup@a^ click@a^");
}

/// `--human-input`: двойной щелчок в центр кнопки внутри кадра — все события в одной точке кнопки, не в центре.
fn human_click_reaches_frame_button(engine: &str) {
    let cdp = start_with(engine, &["--human-input", "--human-seed", "7"]);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    let page = r#"new Promise(done => {
        document.body.innerHTML = '';
        const f = document.createElement('iframe');
        f.style = 'position:absolute;left:100px;top:100px;width:300px;height:200px;border:0';
        f.srcdoc = '<style>body{margin:0}button{position:absolute;left:20px;top:30px;width:120px;height:60px}</style><button></button>';
        f.onload = () => {
            L = [];
            for (const t of ['mousedown', 'mouseup', 'click', 'dblclick'])
                f.contentWindow.addEventListener(t, e => L.push(t + ':' + e.target.nodeName + ':' + e.clientX + ',' + e.clientY), true);
            done();
        };
        document.body.appendChild(f);
    })"#;
    let r = ok(&mut s, 4, &sid, "Runtime.evaluate", json!({"expression": page, "awaitPromise": true}));
    assert!(r["exceptionDetails"].is_null(), "{r}");
    // Центр кнопки: кадр (100, 100) + (20 + 60, 30 + 30).
    for (ty, count) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 1), ("mousePressed", 2), ("mouseReleased", 2)] {
        let button = if count == 0 { "none" } else { "left" };
        ok(&mut s, 5, &sid, "Input.dispatchMouseEvent", json!({"type": ty, "x": 180, "y": 160, "button": button, "clickCount": count}));
    }
    let log = log(&mut s, &sid);
    let events: Vec<Vec<&str>> = log.split(' ').map(|e| e.split(':').collect()).collect();
    let types: Vec<&str> = events.iter().map(|e| e[0]).collect();
    assert_eq!(types, ["mousedown", "mouseup", "click", "mousedown", "mouseup", "click", "dblclick"], "{log}");
    assert!(events.iter().all(|e| e[1] == "BUTTON" && e[2] == events[0][2]), "{log}");
    assert_ne!(events[0][2], "80,60", "не центр кнопки: {log}");
}

/// `--human-input`: `mousedown` меняет вёрстку (`on_down`) — `mouseup` в той же точке без движения,
/// колесо после щелчка — там же, где указатель.
fn human_release_stays(engine: &str, on_down: &str) {
    let cdp = start_with(engine, &["--human-input", "--human-seed", "7"]);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    let page = format!(
        r#"document.body.innerHTML = '<button style="position:absolute;left:100px;top:100px;width:200px;height:80px"></button>';
        L = [];
        for (const t of ['mousemove', 'mousedown', 'mouseup', 'wheel'])
            addEventListener(t, e => L.push(t + ':' + e.clientX + ',' + e.clientY), true);
        document.querySelector('button').addEventListener('mousedown', e => {{ {on_down} }});"#
    );
    let r = ok(&mut s, 4, &sid, "Runtime.evaluate", json!({"expression": page}));
    assert!(r["exceptionDetails"].is_null(), "{r}");
    for (ty, button) in [("mouseMoved", "none"), ("mousePressed", "left"), ("mouseReleased", "left")] {
        ok(&mut s, 5, &sid, "Input.dispatchMouseEvent", json!({"type": ty, "x": 200, "y": 140, "button": button, "clickCount": 1}));
    }
    ok(&mut s, 6, &sid, "Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": 200, "y": 140, "deltaX": 0, "deltaY": 100}));
    let log = log(&mut s, &sid);
    // Записи с '@' — от слушателей самой тестовой страницы.
    let events: Vec<(&str, &str)> = log.split(' ').filter_map(|e| e.split_once(':')).collect();
    let down = events.iter().position(|e| e.0 == "mousedown").unwrap();
    let at = events[down].1;
    assert_ne!(at, "200,140", "не центр: {log}");
    assert_eq!(events[down + 1..], [("mouseup", at), ("wheel", at)], "{log}");
}

/// `--human-input`: щелчки в центр кнопки, под которым иконка, — по одному `click` кнопке, внутри её рамки и не в
/// центре.
fn human_click_on_icon_spreads_over_button(engine: &str) {
    let cdp = start_with(engine, &["--human-input", "--human-seed", "7"]);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    let place = "position:absolute;left:90px;top:30px;width:20px;height:20px";
    for icon in [format!("<span style=\"{place}\"></span>"), format!("<svg style=\"{place}\"><path d=\"M0 0h20v20H0z\"/></svg>")] {
        let page = format!(
            r#"document.body.innerHTML = '<button style="position:absolute;left:100px;top:100px;width:200px;height:80px;border:0;padding:0">{icon}</button>';
            L = [];
            document.querySelector('button').addEventListener('click', e => L.push(e.clientX + ',' + e.clientY));
            document.elementFromPoint(200, 140).nodeName"#
        );
        let r = ok(&mut s, 4, &sid, "Runtime.evaluate", json!({"expression": page}));
        assert!(r["result"]["value"].as_str().is_some_and(|n| n != "BUTTON"), "под центром иконка: {r}");
        const CLICKS: usize = 6;
        human_clicks(&mut s, &sid, CLICKS);
        let log = log(&mut s, &sid);
        let points: Vec<(f64, f64)> =
            log.split(' ').filter_map(|e| e.split_once(',')).map(|(x, y)| (x.parse().unwrap(), y.parse().unwrap())).collect();
        assert_eq!(points.len(), CLICKS, "по одному click на щелчок: {log}");
        assert!(points.iter().all(|(x, y)| (100.0..300.0).contains(x) && (100.0..180.0).contains(y)), "{log}");
        assert!(points.iter().any(|p| *p != (200.0, 140.0)), "все щелчки в центре: {log}");
        let on_icon = |(x, y): &(f64, f64)| (190.0..210.0).contains(x) && (130.0..150.0).contains(y);
        assert!(!points.iter().all(on_icon), "точка заперта в иконке: {log}");
    }
}

/// `--human-input`: в ссылке крестик, который ловит делегированный слушатель документа, — щелчки в центр ссылки
/// достаются самой ссылке.
fn human_click_avoids_delegated_cross(engine: &str) {
    let cdp = start_with(engine, &["--human-input", "--human-seed", "7"]);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    let page = r##"document.body.innerHTML = '<a href="#x" style="position:absolute;left:100px;top:100px;width:200px;height:80px"><i style="position:absolute;left:105px;top:15px;width:50px;height:50px"></i></a>';
        L = [];
        document.addEventListener('click', e => L.push('to:' + e.target.nodeName))"##;
    let r = ok(&mut s, 4, &sid, "Runtime.evaluate", json!({"expression": page}));
    assert!(r["exceptionDetails"].is_null(), "{r}");
    human_clicks(&mut s, &sid, 10);
    let log = log(&mut s, &sid);
    let targets: Vec<&str> = log.split(' ').filter_map(|e| e.strip_prefix("to:")).collect();
    assert_eq!(targets, ["A"; 10], "{log}");
}

/// `n` щелчков в (200, 140); между ними уход в сторону: на следующем подводе точка выбирается заново.
fn human_clicks(s: &mut TcpStream, sid: &str, n: usize) {
    for _ in 0..n {
        for (ty, x, y) in [("mouseMoved", 20, 20), ("mouseMoved", 200, 140), ("mousePressed", 200, 140), ("mouseReleased", 200, 140)] {
            let (button, count) = if ty == "mouseMoved" { ("none", 0) } else { ("left", 1) };
            ok(s, 5, sid, "Input.dispatchMouseEvent", json!({"type": ty, "x": x, "y": y, "button": button, "clickCount": count}));
        }
    }
}

fn human_release_after_button_removed(engine: &str) {
    human_release_stays(engine, "e.target.remove()");
}

fn human_release_after_canvas_opened(engine: &str) {
    human_release_stays(engine, "const c = document.createElement('canvas'); c.style = 'position:absolute;left:100px;top:100px;width:200px;height:80px'; document.body.appendChild(c)");
}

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

both_engines!(tap_and_points, errors, points_belong_to_session, touch_end_after_navigation, human_click_reaches_frame_button, human_click_on_icon_spreads_over_button, human_click_avoids_delegated_cross, human_release_after_button_removed, human_release_after_canvas_opened);
