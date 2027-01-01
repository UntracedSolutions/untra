//! `untra mcp` по stdio против своего HTTPS-сервера на 127.0.0.1 (полный сценарий — `./x course`).

use crate::common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn untra() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", "1");
    c
}

pub fn session(args: &[&str], calls: Vec<Value>) -> Vec<Value> {
    session_env(args, calls, &[])
}

/// Сеанс, в котором нужны все ответы: если сервер закрыл вывод раньше, паника с хвостом его stderr.
pub fn session_env(args: &[&str], calls: Vec<Value>, envs: &[(&str, &str)]) -> Vec<Value> {
    let n = calls.len();
    let (res, err) = session_until_close(args, calls, envs);
    if res.len() < n + 1 {
        let tail: String = err.lines().rev().take(20).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
        panic!("сервер закрыл вывод после {} из {} ответов; stderr сервера:\n{tail}", res.len(), n + 1);
    }
    res
}

/// Сеанс до закрытия вывода сервером: ответы, что успели прийти, и весь stderr сервера.
pub fn session_until_close(args: &[&str], calls: Vec<Value>, envs: &[(&str, &str)]) -> (Vec<Value>, String) {
    let mut child = untra()
        .arg("mcp")
        .args(args)
        .envs(envs.iter().copied())
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let err = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut stderr, &mut s);
        s
    });
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut send = |v: Value| writeln!(stdin, "{v}").unwrap();
    send(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}),
    );
    send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let n = calls.len();
    for c in calls {
        send(c);
    }
    let mut res = Vec::new();
    let mut line = String::new();
    while res.len() < n + 1 {
        line.clear();
        if out.read_line(&mut line).unwrap() == 0 {
            break;
        }
        res.push(serde_json::from_str(&line).unwrap());
    }
    drop(stdin);
    let _ = child.wait();
    (res, err.join().unwrap_or_default())
}

#[test]
fn mcp_lists_tools_and_fetches() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let tls = common::tls();
    let addr = rt.block_on(common::https_server(tls.acceptor));
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    std::fs::write(&ca, &tls.ca_pem).unwrap();
    let profile = dir.path().join("profile.json");
    std::fs::write(&profile, common::PROFILE).unwrap();
    let resolve = format!("target.test:{}:127.0.0.1", addr.port());
    let args = [
        "--profile",
        profile.to_str().unwrap(),
        "--ca-file",
        ca.to_str().unwrap(),
        "--resolve",
        &resolve,
        "--allow-private",
    ];
    let url = format!("https://target.test:{}/echo", addr.port());
    let r = session(
        &args,
        vec![
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"fetch","arguments":{"url":url}}}),
        ],
    );
    assert_eq!(r[0]["result"]["serverInfo"]["name"], "untra");
    let tools = r[1]["result"]["tools"].as_array().unwrap();
    // Без полевого слоя признаков платформы профиля — только `fetch`; с ним (есть эталон
    // платформы, ADR 023) — ещё инструменты страницы.
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"fetch"), "{names:?}");
    assert!(names.len() == 1 || names.contains(&"navigate"), "{names:?}");
    let call = &r[2]["result"];
    assert_eq!(call["structuredContent"]["status"], 200, "{call}");
    assert!(
        call["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("path: /echo")
    );
}

#[test]
fn mcp_refuses_private() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile.json");
    std::fs::write(&profile, common::PROFILE).unwrap();
    let r = session(
        &["--profile", profile.to_str().unwrap()],
        vec![
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"fetch","arguments":{"url":"http://127.0.0.1:8099/"}}}),
        ],
    );
    assert_eq!(r[1]["result"]["isError"], true);
    assert!(
        r[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("not allowed")
    );
}

/// `fetch` переводит ответ в главном потоке: глубокая разметка не должна ронять весь сервер.
#[test]
fn mcp_fetch_of_deep_markup_keeps_the_server() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(s) = stream else { continue };
            let mut s = BufReader::new(s);
            let (mut path, mut line) = (String::new(), String::new());
            while s.read_line(&mut line).is_ok_and(|n| n > 2) {
                if path.is_empty() {
                    path = line.split(' ').nth(1).unwrap_or("/").to_string();
                }
                line.clear();
            }
            let depth = if path == "/deep" { 20_000 } else { 1 };
            let body = format!("<!doctype html><title>Page {path}</title>{}bottom of {path}{}", "<i>".repeat(depth), "</i>".repeat(depth));
            let _ = write!(s.get_mut(), "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile.json");
    std::fs::write(&profile, common::PROFILE).unwrap();
    let call = |id: u32, path: &str, format: &str| {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"fetch","arguments":{"url":format!("http://{addr}{path}"),"format":format}}})
    };
    let calls = vec![call(2, "/deep", "text"), call(3, "/deep", "markdown"), call(4, "/deep", "html"), call(5, "/next", "text")];
    let r = session(&["--profile", profile.to_str().unwrap(), "--allow-private"], calls);
    for (id, path) in [(2, "/deep"), (3, "/deep"), (4, "/deep"), (5, "/next")] {
        let a = r.iter().find(|a| a["id"] == id).unwrap_or_else(|| panic!("нет ответа {id}"));
        let head: String = a.to_string().chars().take(600).collect();
        assert_eq!(a["result"]["structuredContent"]["status"], 200, "{head}");
        assert_eq!(a["result"]["structuredContent"]["title"], format!("Page {path}"), "{head}");
        if id != 4 {
            assert!(a["result"]["content"][0]["text"].as_str().unwrap().contains(&format!("bottom of {path}")), "{id}: {head}");
        }
    }
}
