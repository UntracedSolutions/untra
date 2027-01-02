//! Страница не замечает `--show`: с кадрами и без них — те же события по порядку, DOM и запросы.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

use crate::cdp::{call, connect, navigate_wait, open_page, start_args};
use crate::mcp_pages::{PROFILE, fallback_fonts};
use crate::show_dump::{pictures, serve};

const HTML: &str = include_str!("show_unseen.html");
/// PNG 1×1.
const DOT: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 218, 99, 100, 248, 207, 80, 15, 0, 3, 134,
    1, 128, 90, 52, 125, 107, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

const FONT: &[u8] = include_bytes!("../../../gfx/tests/data/webfont/Inter-VF.subset.ttf");

/// Журнал страницы, её DOM и пути запросов; `visit` открывает адрес и отдаёт значение промиса `done`.
fn observe(visit: impl FnOnce(&str) -> Value) -> (Vec<String>, String, Vec<String>) {
    let (port, asked) = serve(|path| match path {
        "/" => Some(("text/html", HTML.as_bytes())),
        "/font.ttf" => Some(("font/ttf", FONT)),
        p if p.ends_with(".png") => Some(("image/png", DOT)),
        _ => None,
    });
    let v = visit(&format!("http://127.0.0.1:{port}/"));
    let log = v["log"].as_array().unwrap_or_else(|| panic!("{v}")).iter().map(|l| l.as_str().unwrap().to_string()).collect();
    (log, v["dom"].as_str().unwrap().replace(&port.to_string(), "PORT"), asked.try_iter().collect())
}

/// Страница в `untra cdp`; `dump` — с окном.
fn over_cdp(url: &str, dump: Option<&Path>) -> Value {
    let envs: Vec<_> = dump.map(|d| ("UNTRA_SHOW_DUMP", d.to_str().unwrap())).into_iter().collect();
    let cdp = start_args(&profile_60hz(), "thread", if dump.is_some() { &["--show"] } else { &[] }, &envs);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    navigate_wait(&mut s, 10, &sid, url);
    let (_, mut r) = call(&mut s, 11, Some(&sid), "Runtime.evaluate", json!({"expression": "done", "awaitPromise": true, "returnByValue": true}));
    match r["result"]["result"]["value"].take() {
        Value::Null => panic!("{r}"),
        v => v,
    }
}

/// Страница в `untra mcp`; `trace` — с окном и отметками времени. Конец ввода завершает и команду, и показ, поэтому ни
/// срока, ни сна тут нет.
fn over_mcp(url: &str, trace: Option<&Path>) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
        .args(["mcp", "--profile", &profile_60hz(), "--engine", "thread", "--allow-private"])
        .args(trace.map(|_| "--show"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .env_remove("UNTRA_PROFILE")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .envs(fallback_fonts())
        .envs(trace.map(|d| ("UNTRA_SHOW_TRACE", d)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut send = |message: Value| writeln!(stdin, "{message}").unwrap();
    let mut reply = |id: u32| -> Value {
        loop {
            let line = lines.next().expect("сервер закрыл вывод").unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == id {
                return v;
            }
        }
    };
    let hello = json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}});
    send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": hello}));
    reply(1);
    send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let tool = |id: u32, name: &str, arguments: Value| json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
    send(tool(2, "navigate", json!({"url": url})));
    let r = reply(2);
    assert!(r["result"]["isError"] != true, "{r}");
    send(tool(3, "evaluate", json!({"expression": "done", "await_promise": true, "max_chars": 100_000})));
    let r = reply(3);
    let text = r["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{r}"));
    let v = serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}: {text}"));
    let file = trace.map(|d| d.join(format!("show-{}.tsv", child.id())));
    assert!(file.as_ref().is_none_or(|f| !f.exists()), "показ кончился раньше страницы");
    drop(stdin);
    assert!(child.wait().unwrap().success());
    if let Some(f) = file {
        let text = std::fs::read_to_string(&f).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
        assert!(text.contains("\n# page frames on screen\t"), "файл без итога: {text}");
        for mark in ["seen", "ask", "taken", "raster", "composed", "sent"] {
            let n = text.lines().filter(|l| l.split('\t').nth(1) == Some(mark)).count();
            assert!(n > 1, "{mark} — {n}: {text}");
        }
    }
    v
}

/// Копия профиля с частотой кадров: в примере её нет, а без неё нет кадров.
pub(crate) fn profile_60hz() -> String {
    let mut p: Value = serde_json::from_str(&std::fs::read_to_string(PROFILE).unwrap()).unwrap();
    p["screen"]["refresh_rate"] = json!(60);
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("show-60hz-{}.json", std::process::id()));
    if !path.exists() {
        std::fs::write(&path, p.to_string()).unwrap();
    }
    path.to_str().unwrap().into()
}

#[test]
fn the_page_lives_the_same_with_and_without_the_window() {
    let plain = observe(|url| over_cdp(url, None));
    assert!(plain.0.last().is_some_and(|l| l == "end"), "{:?}", plain.0);
    let dir = tempfile::tempdir().unwrap();
    let shown = observe(|url| over_cdp(url, Some(dir.path())));
    std::thread::sleep(Duration::from_millis(300));
    assert!(pictures(dir.path()).len() > 3, "съём не шёл");
    assert_eq!(shown.0, plain.0, "события");
    assert_eq!(shown.1, plain.1, "DOM");
    assert_eq!(shown.2, plain.2, "запросы");
}

/// То же с отметками времени (`UNTRA_SHOW_TRACE`): показ идёт до конца команды, файл появляется после него.
#[test]
fn the_page_lives_the_same_with_and_without_a_trace() {
    let plain = observe(|url| over_mcp(url, None));
    assert!(plain.0.last().is_some_and(|l| l == "end"), "{:?}", plain.0);
    let dir = tempfile::tempdir().unwrap();
    let traced = observe(|url| over_mcp(url, Some(dir.path())));
    assert_eq!(traced.0, plain.0, "события");
    assert_eq!(traced.1, plain.1, "DOM");
    assert_eq!(traced.2, plain.2, "запросы");
}
