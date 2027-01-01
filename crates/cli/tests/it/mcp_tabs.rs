//! Вкладки `untra mcp` (инструмент `tabs`): десять вкладок одной
//! сессии — у каждой свой `window` и `sessionStorage`, cookies и `localStorage` общие.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// HTTP/1.1 на 127.0.0.1: `/set` ставит cookie `s=1`, остальные пути отвечают страницей с
/// заголовком `Cookie` запроса в `<title>`.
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
                let cookie = head
                    .lines()
                    .find_map(|l| l.strip_prefix("cookie: ").or_else(|| l.strip_prefix("Cookie: ")))
                    .unwrap_or("none")
                    .to_string();
                let extra = if path == "/set" { "Set-Cookie: s=1; Path=/\r\n" } else { "" };
                let body = format!("<!DOCTYPE html><title>{cookie}</title><p>tab page {path}");
                let r = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(r.as_bytes());
            });
        }
    });
    port
}

pub(super) struct Mcp {
    child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
    id: u64,
    /// Хвост stderr сервера: причина закрытия вывода (например, `[arch-host]`).
    err: std::sync::Arc<std::sync::Mutex<String>>,
}

impl Mcp {
    pub(super) fn start(engine: &str) -> Mcp {
        let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
            .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
            .args(["mcp", "--profile", PROFILE, "--engine", engine, "--allow-private"])
            .env_remove("UNTRA_PROFILE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let err = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let mut pipe = child.stderr.take().unwrap();
        let sink = err.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                sink.lock().unwrap().push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        });
        let mut m = Mcp { child, stdin, out, id: 1, err };
        let init = m.request("initialize", json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}));
        assert_eq!(init["result"]["serverInfo"]["name"], "untra");
        writeln!(m.stdin, "{}", json!({"jsonrpc":"2.0","method":"notifications/initialized"})).unwrap();
        m
    }

    pub(super) fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        writeln!(self.stdin, "{}", json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).unwrap();
        let mut line = String::new();
        loop {
            line.clear();
            if self.out.read_line(&mut line).unwrap() == 0 {
                std::thread::sleep(std::time::Duration::from_millis(200));
                let e = self.err.lock().unwrap();
                let tail: String = e.lines().rev().take(20).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
                panic!("сервер закрыл вывод; stderr сервера:\n{tail}");
            }
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == id {
                return v;
            }
        }
    }

    /// Успешный вызов инструмента: `(текст, structuredContent)`.
    pub(super) fn ok(&mut self, name: &str, args: Value) -> (String, Value) {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        let res = &r["result"];
        let text = res["content"][0]["text"].as_str().unwrap_or("").to_string();
        assert!(res.is_object() && res["isError"] != true, "{name}: {r}");
        (text, res["structuredContent"].clone())
    }

    pub(super) fn eval(&mut self, expr: &str) -> String {
        self.ok("evaluate", json!({"expression": expr})).0
    }

    /// `tabs` (`list`): `(id, active)` по порядку.
    pub(super) fn tabs(&mut self) -> Vec<(u64, bool)> {
        let (_, v) = self.ok("tabs", json!({"action": "list"}));
        tabs_of(&v)
    }
}

fn tabs_of(v: &Value) -> Vec<(u64, bool)> {
    v["tabs"].as_array().unwrap().iter().map(|t| (t["id"].as_u64().unwrap(), t["active"] == true)).collect()
}

fn active(t: &[(u64, bool)]) -> u64 {
    let a: Vec<u64> = t.iter().filter(|x| x.1).map(|x| x.0).collect();
    assert_eq!(a.len(), 1, "{t:?}");
    a[0]
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn ten_tabs_share_cookies_and_storage_but_not_window(engine: &str) {
    let port = server();
    let base = format!("http://127.0.0.1:{port}");
    let mut m = Mcp::start(engine);
    // До первого `tabs` (`new`) — одна пустая вкладка 0.
    assert_eq!(m.tabs(), [(0, true)]);
    m.ok("navigate", json!({"url": format!("{base}/set")}));
    m.eval("window.mark = 'zero'; localStorage.setItem('k', 'v'); sessionStorage.setItem('ss', 'x')");

    let mut ids = vec![0];
    for i in 1..10 {
        let (text, t) = m.ok("tabs", json!({"action": "new", "url": format!("{base}/p{i}")}));
        assert_eq!(t["active"], true, "{text}");
        // Запрос новой вкладки несёт cookie сессии, поставленную в первой.
        assert_eq!(t["title"], "s=1", "{text}");
        assert_eq!(t["url"], format!("{base}/p{i}"));
        ids.push(t["id"].as_u64().unwrap());
    }
    let list = m.tabs();
    assert_eq!(list.iter().map(|t| t.0).collect::<Vec<_>>(), ids);
    assert_eq!(active(&list), ids[9]);

    // Текущая — десятая: свой window и sessionStorage, общие cookies и localStorage.
    assert_eq!(m.eval("typeof window.mark"), "\"undefined\"");
    assert_eq!(m.eval("sessionStorage.getItem('ss')"), "null");
    assert_eq!(m.eval("localStorage.getItem('k')"), "\"v\"");
    assert_eq!(m.eval("document.cookie"), "\"s=1\"");
    m.eval("window.mark = 'nine'; document.cookie = 'js=2; path=/'");

    // Переключение: остальные инструменты действуют на выбранную вкладку.
    let (_, t) = m.ok("tabs", json!({"action": "select", "id": ids[0]}));
    assert_eq!((t["id"].as_u64(), &t["url"]), (Some(ids[0]), &json!(format!("{base}/set"))));
    assert_eq!(m.eval("window.mark"), "\"zero\"");
    assert_eq!(m.eval("sessionStorage.getItem('ss')"), "\"x\"");
    assert_eq!(m.eval("document.cookie"), "\"s=1; js=2\"");
    let (snap, _) = m.ok("snapshot", json!({}));
    assert!(snap.contains("tab page /set"), "{snap}");
    m.ok("tabs", json!({"action": "select", "id": ids[9]}));
    assert_eq!(m.eval("window.mark"), "\"nine\"");

    // Закрытие чужой вкладки текущую не меняет; закрытие текущей — соседняя справа.
    let (_, v) = m.ok("tabs", json!({"action": "close", "id": ids[5]}));
    assert_eq!((tabs_of(&v).len(), active(&tabs_of(&v))), (9, ids[9]));
    m.ok("tabs", json!({"action": "select", "id": ids[0]}));
    let (_, v) = m.ok("tabs", json!({"action": "close"}));
    assert_eq!((tabs_of(&v).len(), active(&tabs_of(&v))), (8, ids[1]));
    assert_eq!(m.eval("location.pathname"), "\"/p1\"");
    // Последняя в полосе — текущей становится левая.
    m.ok("tabs", json!({"action": "select", "id": ids[9]}));
    let (_, v) = m.ok("tabs", json!({"action": "close"}));
    assert_eq!(active(&tabs_of(&v)), ids[8]);
    let r = m.request("tools/call", json!({"name": "tabs", "arguments": {"action": "select", "id": ids[9]}}));
    assert_eq!(r["result"]["isError"], true, "{r}");

    // Закрыта последняя — вкладок нет; следующий переход открывает новую.
    for (id, _) in m.tabs() {
        m.ok("tabs", json!({"action": "close", "id": id}));
    }
    assert!(m.tabs().is_empty());
    m.ok("navigate", json!({"url": format!("{base}/again")}));
    let list = m.tabs();
    assert_eq!(list.len(), 1);
    assert!(!ids.contains(&list[0].0), "{list:?}");
    assert_eq!(m.eval("localStorage.getItem('k')"), "\"v\"");
}

#[test]
fn thread_ten_tabs_share_cookies_and_storage_but_not_window() {
    ten_tabs_share_cookies_and_storage_but_not_window("thread");
}

#[test]
fn process_ten_tabs_share_cookies_and_storage_but_not_window() {
    ten_tabs_share_cookies_and_storage_but_not_window("process");
}
