//! `untra mcp --handoff`: передача проверки человеку. Страница-проверка — свой HTTP-сервер на 127.0.0.1; «человек» —
//! клиент окна просмотра: те же HTTP-маршруты и WebSocket CDP, что у страницы просмотра. Ничего не обходится.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");

/// Проверка: поле и кнопка (в id — слово captcha, малый текст, форма); слово `human` ставит cookie и ведёт назад.
const CHECK: &str = "<!DOCTYPE html><title>Check</title><body style=\"margin:0\"><p>One more step</p>\
    <form id=captcha-form action=/verify method=get style=\"margin:0\">\
    <input id=captcha-word name=w style=\"position:absolute;left:10px;top:60px;width:200px;height:30px;box-sizing:border-box\">\
    <button id=captcha-go style=\"position:absolute;left:10px;top:110px;width:100px;height:30px\">ok</button></form>";
const TARGET: &str = "<!DOCTYPE html><title>Target</title><body><h1>Welcome target</h1><p>The real page with enough text to be a page and not a check. \
    Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. \
    Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat. \
    Duis aute irure dolor in reprehenderit in voluptate velit esse cillum dolore eu fugiat nulla pariatur. \
    Excepteur sint occaecat cupidatat non proident, sunt in culpa qui officia deserunt mollit anim id est laborum.</p>";

fn server() -> u16 {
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
                let head = String::from_utf8_lossy(&data).to_string();
                let path = head.split(' ').nth(1).unwrap_or("").to_string();
                let cookie_ok = head.lines().any(|l| l.to_ascii_lowercase().starts_with("cookie:") && l.contains("ok=1"));
                let (status, extra, body) = match path.as_str() {
                    "/gate" if cookie_ok => ("200 OK", "", TARGET),
                    "/gate" => ("200 OK", "", CHECK),
                    "/verify?w=human" => ("302 Found", "Location: /gate\r\nSet-Cookie: ok=1; Path=/\r\n", ""),
                    p if p.starts_with("/verify") => ("302 Found", "Location: /gate\r\n", ""),
                    _ => ("404 Not Found", "", "nope"),
                };
                let r = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(r.as_bytes());
            });
        }
    });
    port
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
    id: u64,
}

impl Mcp {
    fn start(args: &[&str]) -> Mcp {
        let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
            .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
            .args(["mcp", "--profile", PROFILE, "--engine", "thread", "--allow-private"])
            .args(args)
            .env_remove("UNTRA_PROFILE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut m = Mcp { child, stdin, out, id: 1 };
        let id = m.send("initialize", json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}));
        assert_eq!(m.recv(id)["result"]["serverInfo"]["name"], "untra");
        writeln!(m.stdin, "{}", json!({"jsonrpc":"2.0","method":"notifications/initialized"})).unwrap();
        m
    }

    fn send(&mut self, method: &str, params: Value) -> u64 {
        self.id += 1;
        writeln!(self.stdin, "{}", json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params})).unwrap();
        self.id
    }

    fn recv(&mut self, id: u64) -> Value {
        let mut line = String::new();
        loop {
            line.clear();
            assert!(self.out.read_line(&mut line).unwrap() > 0, "сервер закрыл вывод");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == id {
                return v;
            }
        }
    }

    fn call_start(&mut self, name: &str, args: Value) -> u64 {
        self.send("tools/call", json!({"name": name, "arguments": args}))
    }

    /// `(isError, весь текст, structuredContent)`.
    fn call_end(&mut self, id: u64) -> (bool, String, Value) {
        let r = self.recv(id);
        let res = &r["result"];
        assert!(res.is_object(), "{r}");
        let text = res["content"].as_array().unwrap().iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n");
        (res["isError"] == true, text, res["structuredContent"].clone())
    }

    fn call(&mut self, name: &str, args: Value) -> (bool, String, Value) {
        let id = self.call_start(name, args);
        self.call_end(id)
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Ответ HTTP: (статус, голова, тело).
fn http(port: u16, method: &str, path: &str, extra: &str) -> (u16, String, Vec<u8>) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    write!(s, "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    let at = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&out[..at]).to_string();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head, out[at + 4..].to_vec())
}

struct Link {
    port: u16,
    target: String,
    token: String,
}

impl Link {
    fn parse(url: &str) -> Link {
        let rest = url.strip_prefix("http://127.0.0.1:").unwrap_or_else(|| panic!("{url}"));
        let (port, path) = rest.split_once('/').unwrap();
        let (target, token) = path.strip_prefix("handoff/").unwrap().split_once("?t=").unwrap();
        Link { port: port.parse().unwrap(), target: target.into(), token: token.into() }
    }
    fn path(&self, action: &str) -> String {
        format!("/handoff/{}{action}?t={}", self.target, self.token)
    }
}

fn ws_connect(l: &Link, origin: &str) -> Result<TcpStream, String> {
    let mut s = TcpStream::connect(("127.0.0.1", l.port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    write!(
        s,
        "GET /devtools/page/{}?t={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: {origin}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        l.target, l.token, l.port
    )
    .unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if s.read(&mut b).unwrap() == 0 {
            break;
        }
        head.push(b[0]);
    }
    let head = String::from_utf8_lossy(&head).to_string();
    if head.contains(" 101 ") { Ok(s) } else { Err(head) }
}

fn ws_call(s: &mut TcpStream, id: i64, method: &str, params: Value) -> Value {
    let v = ws_reply(s, id, method, params);
    assert!(v["error"].is_null(), "{v}");
    v["result"].clone()
}

/// Ответ CDP целиком (с `error`).
fn ws_reply(s: &mut TcpStream, id: i64, method: &str, params: Value) -> Value {
    let p = json!({"id": id, "method": method, "params": params}).to_string().into_bytes();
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
    loop {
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
        let mut body = vec![0u8; len];
        s.read_exact(&mut body).unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        if v["id"] == id {
            return v;
        }
    }
}

fn click(s: &mut TcpStream, id: &mut i64, x: f64, y: f64) {
    for ty in ["mousePressed", "mouseReleased"] {
        *id += 1;
        ws_call(s, *id, "Input.dispatchMouseEvent", json!({"type": ty, "x": x, "y": y, "button": "left", "clickCount": 1}));
    }
}

fn type_word(s: &mut TcpStream, id: &mut i64, word: &str) {
    for c in word.chars() {
        let key = c.to_string();
        for ty in ["keyDown", "keyUp"] {
            *id += 1;
            let mut p = json!({"type": ty, "key": key, "code": format!("Key{}", c.to_ascii_uppercase()), "windowsVirtualKeyCode": c.to_ascii_uppercase() as u32});
            if ty == "keyDown" {
                p["text"] = json!(key);
            }
            ws_call(s, *id, "Input.dispatchKeyEvent", p);
        }
    }
}

fn jpeg_size(b: &[u8]) -> (u32, u32) {
    assert_eq!(&b[..2], &[0xFF, 0xD8], "не JPEG");
    let mut i = 2;
    while i + 9 < b.len() {
        assert_eq!(b[i], 0xFF);
        let m = b[i + 1];
        let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
        if (0xC0..=0xC3).contains(&m) {
            return (u32::from(u16::from_be_bytes([b[i + 7], b[i + 8]])), u32::from(u16::from_be_bytes([b[i + 5], b[i + 6]])));
        }
        i += 2 + len;
    }
    panic!("нет SOF");
}

#[test]
fn human_passes_check_and_agent_continues() {
    let site = server();
    let dir = std::env::temp_dir().join(format!("untra-handoff-{}-{site}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let session = dir.to_str().unwrap().to_string();
    let url = format!("http://127.0.0.1:{site}/gate");
    {
        let mut m = Mcp::start(&["--handoff", "--session", &session]);
        let (err, text, meta) = m.call("navigate", json!({"url": url}));
        assert!(!err, "{text}");
        assert_eq!(meta["needs_human"], true, "{meta}");
        assert!(meta["obstacle_kind"].is_string());
        assert_eq!(meta["tab"], 0);
        assert!(text.contains("needs_human: true") && text.contains("handoff_url: http://127.0.0.1:"), "{text}");
        let link = Link::parse(meta["handoff_url"].as_str().unwrap());
        assert_eq!(link.target, meta["target_id"].as_str().unwrap());

        // Безопасность: без токена, с чужим токеном, с чужим Origin.
        let bare = format!("/handoff/{}", link.target);
        assert_eq!(http(link.port, "GET", &bare, "").0, 404);
        assert_eq!(http(link.port, "GET", &format!("{bare}?t={}", "0".repeat(32)), "").0, 404);
        assert_eq!(http(link.port, "GET", &format!("{bare}/shot"), "").0, 404);
        assert_eq!(http(link.port, "POST", &format!("{bare}/done?t=zz"), "").0, 404);
        assert_eq!(http(link.port, "GET", &link.path(""), "Origin: http://evil.example\r\n").0, 403);
        assert_eq!(http(link.port, "POST", &link.path("/done"), "Origin: http://evil.example\r\n").0, 403);
        assert!(ws_connect(&link, "http://evil.example").unwrap_err().contains(" 403 "));
        let own = format!("http://127.0.0.1:{}", link.port);
        let stranger = Link { port: link.port, target: link.target.clone(), token: "0".repeat(32) };
        assert!(ws_connect(&stranger, &own).unwrap_err().contains(" 404 "), "WS вкладки без её токена");
        assert_eq!(http(link.port, "GET", "/json/list", "").0, 404);

        // Страница просмотра и снимок.
        let (st, head, body) = http(link.port, "GET", &link.path(""), "");
        assert_eq!(st, 200);
        assert!(head.contains("text/html") && head.to_ascii_lowercase().contains("no-store"));
        assert!(String::from_utf8_lossy(&body).contains(&link.token));
        let (st, head, shot) = http(link.port, "GET", &link.path("/shot"), "");
        assert_eq!(st, 200);
        assert!(head.contains("image/jpeg"));
        let (w, h) = jpeg_size(&shot);
        let vp = head.lines().find_map(|l| l.strip_prefix("X-Viewport:")).expect("X-Viewport").trim().to_string();
        let (vw, vh) = vp.split_once('x').unwrap();
        let (vw, vh): (u32, u32) = (vw.parse().unwrap(), vh.parse().unwrap());
        assert!(vw > 0 && vh > 0 && w % vw == 0 && h % vh == 0 && w / vw == h / vh && (1..=3).contains(&(w / vw)), "jpeg {w}x{h}, окно {vp}");

        // Таймаут: человека нет — resolved=false, окно остаётся.
        let (err, text, meta) = m.call("wait_for_human", json!({"timeout_ms": 300}));
        assert!(!err, "{text}");
        assert_eq!(meta["resolved"], false, "{meta}");
        assert!(http(link.port, "GET", &link.path(""), "").0 == 200, "окно живо после таймаута");

        // Человек: клик в поле, ввод слова, клик по кнопке, «Готово».
        let wait = m.call_start("wait_for_human", json!({"timeout_ms": 120_000}));
        let mut ws = ws_connect(&link, &format!("http://127.0.0.1:{}", link.port)).unwrap();
        let mut id = 0;
        click(&mut ws, &mut id, 50.0, 75.0);
        type_word(&mut ws, &mut id, "human");
        click(&mut ws, &mut id, 50.0, 125.0);
        let (st, ..) = http(link.port, "POST", &link.path("/done"), "");
        assert_eq!(st, 200);
        let (err, text, meta) = m.call_end(wait);
        assert!(!err, "{text}");
        assert_eq!(meta["resolved"], true, "{text}\n{meta}");
        assert!(text.contains("Welcome target"), "{text}");
        assert!(meta["needs_human"].is_null());
        // После «Готово» токен недействителен.
        assert_eq!(http(link.port, "GET", &link.path(""), "").0, 404);
        assert_eq!(http(link.port, "GET", &link.path("/shot"), "").0, 404);
        assert_eq!(http(link.port, "POST", &link.path("/done"), "").0, 404);
        // Агент продолжает в той же вкладке.
        let (err, text, _) = m.call("snapshot", json!({}));
        assert!(!err && text.contains("Welcome target"), "{text}");
    }
    // Куки на диске; второй запуск с той же сессией идёт без проверки.
    let jar = std::fs::read_to_string(dir.join("cookies.json")).unwrap();
    assert!(jar.contains("\"ok\""), "{jar}");
    let mut m = Mcp::start(&["--handoff", "--session", &session]);
    let (err, text, meta) = m.call("navigate", json!({"url": url}));
    assert!(!err && meta["needs_human"].is_null(), "{text}");
    let (_, text, _) = m.call("snapshot", json!({}));
    assert!(text.contains("Welcome target"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn handoff_off_by_default_and_remote_bind_refused() {
    let site = server();
    let mut m = Mcp::start(&[]);
    let (err, text, meta) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{site}/gate")}));
    assert!(!err && meta["needs_human"].is_null() && !text.contains("handoff_url"), "{text}");
    let id = m.call_start("wait_for_human", json!({}));
    let r = m.recv(id);
    assert!(r["error"].is_object() || r["result"]["isError"] == true, "инструмента нет без --handoff: {r}");
    drop(m);
    let out = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .args(["mcp", "--profile", PROFILE, "--handoff", "--bind", "0.0.0.0"])
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--handoff-allow-remote"), "{}", String::from_utf8_lossy(&out.stderr));
}

/// Окно открыто на вкладку проверки; агент тем временем перешёл на другую — ввод человека идёт во вкладку окна.
#[test]
fn window_input_goes_to_its_tab_after_agent_switches() {
    let site = server();
    let mut m = Mcp::start(&["--handoff"]);
    let (err, text, meta) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{site}/gate")}));
    assert!(!err && meta["needs_human"] == true && meta["tab"] == 0, "{text}");
    let link = Link::parse(meta["handoff_url"].as_str().unwrap());
    let (err, text, other) = m.call("tabs", json!({"action": "new", "url": format!("http://127.0.0.1:{site}/other")}));
    assert!(!err && other["active"] == true, "{text}");
    let wait = m.call_start("wait_for_human", json!({"tab": 0, "timeout_ms": 120_000}));
    let mut ws = ws_connect(&link, &format!("http://127.0.0.1:{}", link.port)).unwrap();
    let mut id = 0;
    click(&mut ws, &mut id, 50.0, 75.0);
    type_word(&mut ws, &mut id, "human");
    click(&mut ws, &mut id, 50.0, 125.0);
    assert_eq!(http(link.port, "POST", &link.path("/done"), "").0, 200);
    let (err, text, _) = m.call_end(wait);
    assert!(!err, "{text}");
    // Текущей осталась вторая вкладка, она не тронута; проверку прошла вкладка окна.
    let (_, text, _) = m.call("snapshot", json!({}));
    assert!(text.contains("nope") && !text.contains("Welcome target"), "{text}");
    m.call("tabs", json!({"action": "select", "id": 0}));
    let (_, text, _) = m.call("snapshot", json!({}));
    assert!(text.contains("Welcome target"), "{text}");
}

/// Вкладку окна закрыли: окно её больше не видит (как цель CDP закрытой вкладки), кэш метрик не отдаётся.
#[test]
fn window_of_closed_tab_has_no_target() {
    let site = server();
    let mut m = Mcp::start(&["--handoff"]);
    let (err, text, meta) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{site}/gate")}));
    assert!(!err && meta["needs_human"] == true && meta["tab"] == 0, "{text}");
    let link = Link::parse(meta["handoff_url"].as_str().unwrap());
    let (err, text, _) = m.call("tabs", json!({"action": "new", "url": format!("http://127.0.0.1:{site}/other")}));
    assert!(!err, "{text}");
    let mut ws = ws_connect(&link, &format!("http://127.0.0.1:{}", link.port)).unwrap();
    assert!(ws_call(&mut ws, 1, "Page.getLayoutMetrics", json!({}))["cssVisualViewport"]["clientWidth"].is_number());
    let (err, text, _) = m.call("tabs", json!({"action": "close", "id": 0}));
    assert!(!err, "{text}");
    for (id, method) in [(2, "Page.getLayoutMetrics"), (3, "Input.dispatchMouseEvent")] {
        let r = ws_reply(&mut ws, id, method, json!({"type": "mouseMoved", "x": 1, "y": 1}));
        assert_eq!(r["error"]["message"], "No target with given id found", "{method}: {r}");
    }
}
