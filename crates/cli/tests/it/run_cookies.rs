//! `untra run` по сети: cookies документа и подресурсов — одно хранилище
//! (ADR 029): `Set-Cookie` ответа документа уходит с запросом скрипта;
//! скрипт — запросом подресурса (ADR 030), а не навигации.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

#[test]
fn script_request_carries_document_cookies() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let heads_log = heads.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let mut data = Vec::new();
            let mut b = [0u8; 1024];
            while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut b) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => data.extend_from_slice(&b[..n]),
                }
            }
            let head = String::from_utf8_lossy(&data).to_string();
            let path = head.split(' ').nth(1).unwrap_or("").to_string();
            let cookie = head
                .lines()
                .find_map(|l| l.strip_prefix("cookie: ").or_else(|| l.strip_prefix("Cookie: ")))
                .unwrap_or("-")
                .to_string();
            log.lock().unwrap().push(format!("{path} {cookie}"));
            heads_log.lock().unwrap().push(head.clone());
            let (extra, ctype, body) = match path.as_str() {
                "/" => (
                    "Set-Cookie: d=1\r\nSet-Cookie: h=2; HttpOnly\r\n",
                    "text/html",
                    "<script src=/a.js></script>",
                ),
                _ => ("Set-Cookie: s=3\r\n", "text/javascript", "globalThis.ok = 1"),
            };
            let r = format!(
                "HTTP/1.1 200 OK\r\n{extra}Content-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(r.as_bytes());
        }
    });
    let out = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .args(["run", &format!("http://127.0.0.1:{port}/"), "--profile", PROFILE, "--allow-private", "--eval", "ok"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "1");
    // После `load` браузер сам запрашивает `/favicon.ico` (как Chrome; ADR 102), с cookies сессии.
    assert_eq!(*seen.lock().unwrap(), ["/ -", "/a.js d=1; h=2", "/favicon.ico d=1; h=2; s=3"]);
    let script = heads.lock().unwrap()[1].clone();
    for line in [
        "Sec-Fetch-Site: same-origin",
        "Sec-Fetch-Mode: no-cors",
        "Sec-Fetch-Dest: script",
        &format!("Referer: http://127.0.0.1:{port}/"),
    ] {
        assert!(script.contains(&format!("\r\n{line}\r\n")), "{line}: {script}");
    }
    for absent in ["Upgrade-Insecure-Requests", "Sec-Fetch-User", "text/html"] {
        assert!(!script.contains(absent), "{absent}: {script}");
    }
}
