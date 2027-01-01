//! `--dnt` и `--gpc` и поля `privacy.*` профиля: одно и то же видят сервер, страница, журнал сети и события CDP; без них
//! не видит никто. Имена и значения — Chromium 157 (`loader_constants.cc:9-10`).

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Строки заголовков запросов по путям, в порядке прихода.
type Log = Arc<Mutex<BTreeMap<String, Vec<Vec<String>>>>>;

/// Сервер: `/page` называет увиденное страницей заголовком `X-Page` запроса `/said`.
fn serve() -> (String, Log) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    let log = Log::default();
    let seen = log.clone();
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let seen = seen.clone();
            std::thread::spawn(move || {
                let (mut data, mut b) = (Vec::new(), [0u8; 4096]);
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&data).into_owned();
                let path = head.split(' ').nth(1).unwrap_or_default().to_string();
                let lines = head.split("\r\n").skip(1).filter(|l| !l.is_empty()).map(str::to_string).collect();
                seen.lock().unwrap().entry(path.clone()).or_default().push(lines);
                let (kind, body) = match path.as_str() {
                    "/page" => ("text/html", "<!DOCTYPE html><script src='/s.js'></script>"),
                    "/s.js" => ("text/javascript", "fetch('/said', { headers: { 'X-Page': navigator.doNotTrack + ' ' + navigator.globalPrivacyControl } })"),
                    _ => ("text/plain", ""),
                };
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    (at, log)
}

/// Заголовки приватности последнего запроса `path` и то, что назвала страница (`/said`).
fn sent(log: &Log, path: &str) -> Vec<String> {
    let start = Instant::now();
    loop {
        if let Some(lines) = log.lock().unwrap().get(path).and_then(|l| l.last()) {
            let ours = |l: &&String| ["dnt:", "sec-gpc:", "x-page:"].iter().any(|n| l.to_ascii_lowercase().starts_with(n));
            return lines.iter().filter(ours).cloned().collect();
        }
        assert!(start.elapsed() < Duration::from_secs(60), "нет запроса {path}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Запросы документа, скрипта и `fetch` страницы несут `headers`, страница видит `page`.
fn check(log: &Log, headers: &[&str], page: &str, what: &str) {
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    for path in ["/page", "/s.js"] {
        assert_eq!(sorted(sent(log, path)), headers, "{what}: {path}");
    }
    let said = sorted(headers.iter().map(|h| h.to_string()).chain([format!("X-Page: {page}")]).collect());
    let got = sent(log, "/said").into_iter().map(|l| match l.to_ascii_lowercase().starts_with("x-page:") {
        true => format!("X-Page: {}", l[7..].trim()),
        false => l,
    });
    assert_eq!(sorted(got.collect()), said, "{what}: /said");
    log.lock().unwrap().clear();
}

/// Программа без настроек хозяина: свой домашний каталог `home`.
fn untra(home: &std::path::Path, args: &[&str]) -> Command {
    let gate = option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty());
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", if gate { "1" } else { "0" }).env_remove("UNTRA_PROFILE");
    c.env("HOME", home).env("XDG_CONFIG_HOME", home.join("xdg")).env("APPDATA", home.join("appdata")).args(args);
    c
}

fn ok(mut c: Command) -> String {
    let o = c.output().unwrap();
    assert_eq!(o.status.code(), Some(0), "{c:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

const BOTH: [&str; 2] = ["DNT: 1", "Sec-GPC: 1"];

#[test]
fn fetch_takes_the_flags_and_the_fields() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let file = h.join("p.json").to_str().unwrap().to_string();
    std::fs::copy(PROFILE, &file).unwrap();
    let before = std::fs::read(&file).unwrap();
    let net = h.join("n.ndjson").to_str().unwrap().to_string();
    let (at, log) = serve();
    let url = format!("{at}/page");
    let open = |more: &[&str]| {
        ok(untra(h, &[&["fetch", &url, "--allow-private", "--profile", &file, "--wait-until", "networkidle0", "--net-log", &net][..], more].concat()));
        std::fs::read_to_string(&net).unwrap()
    };
    let (dnt, gpc) = (r#"{"name":"DNT","value":"1"}"#, r#"{"name":"Sec-GPC","value":"1"}"#);

    let journal = open(&[]).to_ascii_lowercase();
    check(&log, &[], "null undefined", "умолчание");
    assert!(!journal.contains(r#""dnt""#) && !journal.contains(r#""sec-gpc""#), "{journal}");
    let journal = open(&["--dnt", "--gpc"]);
    check(&log, &BOTH, "1 true", "оба ключа");
    assert!(journal.contains(dnt) && journal.contains(gpc), "{journal}");
    open(&["--gpc"]);
    check(&log, &BOTH[1..], "null true", "--gpc");
    assert_eq!(std::fs::read(&file).unwrap(), before, "ключ файла не меняет");

    ok(untra(h, &["profile", "set", &file, "privacy.do_not_track=0", "privacy.global_privacy_control=true"]));
    open(&[]);
    check(&log, &["DNT: 0", "Sec-GPC: 1"], "0 true", "поля");
    open(&["--dnt"]);
    check(&log, &BOTH, "1 true", "ключ поверх поля");
}

#[test]
fn run_takes_the_flags_without_a_profile() {
    let home = tempfile::tempdir().unwrap();
    let page = home.path().join("p.html");
    std::fs::write(&page, "<!DOCTYPE html>").unwrap();
    let out = ok(untra(home.path(), &["run", page.to_str().unwrap(), "--dnt", "--gpc", "--eval", "navigator.doNotTrack + ' ' + navigator.globalPrivacyControl"]));
    assert!(out.contains("1 true"), "{out}");
}

const ENGINES: &[&str] = if cfg!(unix) { &["thread", "process"] } else { &["thread"] };

/// Профиль процесса движка — с ключами запуска: страница называет себя сама.
#[test]
fn mcp_takes_the_flags() {
    let home = tempfile::tempdir().unwrap();
    let (at, log) = serve();
    for engine in ENGINES {
        let mut mcp = untra(home.path(), &["mcp", "--profile", PROFILE, "--allow-private", "--engine", engine, "--dnt", "--gpc"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = mcp.stdin.take().unwrap();
        for m in [
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": "t", "version": "0" } } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "navigate", "arguments": { "url": format!("{at}/page") } } }),
        ] {
            writeln!(stdin, "{m}").unwrap();
        }
        sent(&log, "/said");
        drop(stdin);
        mcp.wait().unwrap();
        check(&log, &BOTH, "1 true", engine);
    }
    let config: Value = serde_json::from_str(&ok(untra(home.path(), &["mcp", "--print-config", "--dnt", "--gpc", "--allow-private"]))).unwrap();
    assert_eq!(config["mcpServers"]["untra"]["args"], json!(["mcp", "--dnt", "--gpc", "--allow-private"]));
}

#[test]
fn cdp_takes_the_flags_and_shows_the_headers() {
    let (at, log) = serve();
    for engine in ENGINES {
        for on in [true, false] {
            let (flags, headers, page): (&[&str], &[&str], &str) = if on { (&["--dnt", "--gpc"], &BOTH, "1 true") } else { (&[], &[], "null undefined") };
            let cdp = crate::cdp::start_args(PROFILE, engine, flags, &[]);
            let mut s = crate::cdp::connect(&cdp);
            let (_, sid) = crate::cdp::open_page(&mut s, 1);
            crate::cdp::call(&mut s, 10, Some(&sid), "Network.enable", json!({}));
            let events = crate::cdp::navigate_wait(&mut s, 11, &sid, &format!("{at}/page"));
            for path in ["/page", "/s.js"] {
                let url = format!("{at}{path}");
                let request = events
                    .iter()
                    .filter(|e| e["method"] == "Network.requestWillBeSent")
                    .map(|e| &e["params"]["request"])
                    .find(|r| r["url"] == url)
                    .unwrap_or_else(|| panic!("нет {path}: {events:?}"));
                let want = |n: &str| headers.iter().find_map(|h| h.strip_prefix(n)?.strip_prefix(": ")).map_or(Value::Null, |v| json!(v));
                assert_eq!((&request["headers"]["DNT"], &request["headers"]["Sec-GPC"]), (&want("DNT"), &want("Sec-GPC")), "{engine} {path}");
            }
            check(&log, headers, page, engine);
        }
    }
}
