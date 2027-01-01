//! Статус препятствия (`obstacle`) у `fetch --json`, `untra run` и MCP (`fetch`, `navigate`) против своего
//! HTTP-сервера на 127.0.0.1: 429 с `Retry-After`, 403 со страницей-проверкой общего вида, обычная 200.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

const CHECK: &str = "<!DOCTYPE html><title>Check</title><body><p>Please verify you are human</p>\
    <form action=/v><div class=captcha></div></form>";
const OK: &str = "<!DOCTYPE html><title>Fine</title><body><h1>Hello</h1><p>An ordinary page with enough text to be \
    clearly a document and nothing to do with any check of the visitor: a paragraph, then another paragraph of prose, \
    then a third one so that the visible text is well past the small-text threshold of the classifier.</p>";

/// `/limited` — 429 + `Retry-After: 7`; `/check` — 403 со страницей-проверкой; `/refresh` — 200 с meta refresh на себя;
/// `/ok` — обычная 200.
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
                let refresh = "<!DOCTYPE html><meta http-equiv=refresh content=\"0; url=/refresh\">".to_string();
                let (status, extra, body) = match path.as_str() {
                    "/limited" => ("429 Too Many Requests", "Retry-After: 7\r\n", "slow down".to_string()),
                    "/check" => ("403 Forbidden", "", CHECK.to_string()),
                    "/refresh" => ("200 OK", "", refresh),
                    "/ok" => ("200 OK", "", OK.to_string()),
                    _ => ("404 Not Found", "", "nope".to_string()),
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

fn untra() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", "1");
    c
}

/// `untra fetch --json`: `(код выхода, JSON stdout)`.
fn fetch_json(port: u16, path: &str) -> (Option<i32>, Value) {
    let out = untra()
        .args(["fetch", &format!("http://127.0.0.1:{port}{path}"), "--profile", PROFILE, "--allow-private", "--mode", "request", "--json"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
    (out.status.code(), v)
}

#[test]
fn fetch_json_429_retry_after() {
    let port = server();
    let (code, v) = fetch_json(port, "/limited");
    assert_eq!(code, Some(1));
    let o = &v["obstacle"];
    assert_eq!(o["kind"], "rate_limited", "{v}");
    assert_eq!(o["status"], 429);
    assert_eq!(o["retry_after_s"], 7);
    assert_eq!(o["needs_human"], false);
    assert_eq!(o["url"], format!("http://127.0.0.1:{port}/limited"));
    assert!(o["target_id"].is_null() && o["tab"].is_null());
    assert!(o["reason"].as_str().is_some_and(|r| !r.is_empty()));
}

#[test]
fn fetch_json_403_check_page_is_challenge() {
    let port = server();
    let (code, v) = fetch_json(port, "/check");
    assert_eq!(code, Some(1));
    assert_eq!(v["obstacle"]["kind"], "challenge", "{v}");
    assert_eq!(v["obstacle"]["needs_human"], true);
    assert!(v["obstacle"]["retry_after_s"].is_null());
}

#[test]
fn fetch_json_plain_200_and_meta_refresh_self() {
    let port = server();
    let (code, v) = fetch_json(port, "/ok");
    assert_eq!(code, Some(0));
    assert!(v.get("obstacle").is_none(), "{v}");
    let (code, v) = fetch_json(port, "/refresh");
    assert_eq!(code, Some(0));
    assert_eq!(v["obstacle"]["kind"], "challenge", "{v}");
    assert_eq!(v["obstacle"]["status"], 200);
}

#[test]
fn run_prints_obstacle_line_to_stderr_and_keeps_exit_code() {
    let port = server();
    let run = |path: &str| {
        untra()
            .args(["run", &format!("http://127.0.0.1:{port}{path}"), "--profile", PROFILE, "--allow-private", "--eval", "1+1"])
            .output()
            .unwrap()
    };
    let out = run("/limited");
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("obstacle: rate_limited status 429 retry_after 7s"), "{err}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "2");
    let out = run("/ok");
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{err}");
    assert!(!err.contains("obstacle:"), "{err}");
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
    id: u64,
    /// Хвост stderr сервера: причина закрытия вывода (например, `[arch-host]`).
    err: std::sync::Arc<std::sync::Mutex<String>>,
}

impl Mcp {
    fn start(engine: &str) -> Mcp {
        let mut child = untra()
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
            while let Ok(n) = std::io::Read::read(&mut pipe, &mut buf) {
                if n == 0 {
                    break;
                }
                sink.lock().unwrap().push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        });
        let mut m = Mcp { child, stdin, out, id: 1, err };
        m.request("initialize", json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}));
        writeln!(m.stdin, "{}", json!({"jsonrpc":"2.0","method":"notifications/initialized"})).unwrap();
        m
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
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

    /// `(isError, текст, structuredContent)`.
    fn call(&mut self, name: &str, args: Value) -> (bool, String, Value) {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        let res = &r["result"];
        assert!(res.is_object(), "{r}");
        (res["isError"] == true, res["content"][0]["text"].as_str().unwrap_or("").to_string(), res["structuredContent"].clone())
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn navigate_reports_obstacle(engine: &str) {
    let port = server();
    let mut m = Mcp::start(engine);
    let (err, text, meta) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/limited")}));
    assert!(!err, "{text}");
    assert_eq!(meta["status"], 429);
    assert!(text.contains("obstacle: rate_limited status 429 retry_after 7s"), "{text}");
    let o = &meta["obstacle"];
    assert_eq!((o["kind"].as_str(), o["retry_after_s"].as_u64(), o["needs_human"].as_bool()), (Some("rate_limited"), Some(7), Some(false)), "{meta}");
    assert!(o["tab"].is_u64(), "{meta}");
    let (_, text, meta) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/check")}));
    assert_eq!(meta["obstacle"]["kind"], "challenge", "{text}");
    assert_eq!(meta["obstacle"]["needs_human"], true);
    // Обычная страница — без поля, в том числе после препятствия.
    let (_, text, meta) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/ok")}));
    assert_eq!(meta["status"], 200);
    assert!(meta.get("obstacle").is_none() && !text.contains("obstacle:"), "{text}");
    // Перезагрузка тоже несёт статус.
    m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/limited")}));
    let (_, text, meta) = m.call("history", json!({"action": "reload"}));
    assert_eq!(meta["obstacle"]["status"], 429, "{text}");
}

#[test]
fn mcp_navigate_obstacle_thread() {
    navigate_reports_obstacle("thread");
}

#[test]
fn mcp_navigate_obstacle_process() {
    navigate_reports_obstacle("process");
}

#[test]
fn mcp_fetch_obstacle_is_a_result_not_a_bare_error() {
    let port = server();
    let mut m = Mcp::start("thread");
    let (err, text, meta) = m.call("fetch", json!({"url": format!("http://127.0.0.1:{port}/limited")}));
    assert!(err, "{text}");
    assert!(text.starts_with("HTTP 429") && text.contains("obstacle: rate_limited status 429 retry_after 7s"), "{text}");
    assert_eq!(meta["obstacle"]["retry_after_s"], 7, "{meta}");
    assert!(meta["obstacle"]["target_id"].is_null() && meta["obstacle"]["tab"].is_null());
    let (err, text, meta) = m.call("fetch", json!({"url": format!("http://127.0.0.1:{port}/ok")}));
    assert!(!err, "{text}");
    assert!(meta.get("obstacle").is_none(), "{meta}");
}
