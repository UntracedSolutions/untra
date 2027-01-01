//! `snapshot format=aria` длиннее `max_chars`: вторая страница по `next_cursor` — из того же снимка,
//! номера `[ref=N]` как у Playwright (`computeAriaRef`): тот же узел с той же ролью и именем — тот же
//! номер в каждом снимке, сменилось имя — новый номер; номер со второй страницы годится для `click`.

use std::io::{Read, Write};
use std::net::TcpListener;

use serde_json::{Value, json};

use super::mcp_pages::Mcp;

/// Профиль щелчков `mcp_pages` (`FRAMES_PROFILE`).
const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");

/// Длинный список ссылок, кнопка в конце документа, но в окне (`position: fixed`).
fn long_page() -> String {
    let mut b = String::from("<!DOCTYPE html><title>Long</title><body><ul>");
    let words = "alpha beta gamma delta ".repeat(8);
    for i in 0..600 {
        b.push_str(&format!("<li><a href=\"/item/{i}\">Entry {i:04} {words}</a></li>"));
    }
    b.push_str("</ul><button id=late style=\"position:fixed;top:8px;left:8px\" onclick=\"document.title = 'pressed'\">Late button</button>");
    b
}

/// HTTP/1.1 на 127.0.0.1: `/long`, `/p1`–`/p4`; остальное — 404.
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
                let (status, body) = match head.split(' ').nth(1).unwrap_or("") {
                    "/long" => ("200 OK", long_page()),
                    "/p3" | "/p4" => ("200 OK", "<!DOCTYPE html><title>P3</title><a href=\"/p2\">Go</a><button onclick=\"location.reload()\">Reload</button>".to_string()),
                    "/p1" => ("200 OK", "<!DOCTYPE html><title>P1</title><a href=\"/p2\">Go</a>".to_string()),
                    "/p2" => ("200 OK", "<!DOCTYPE html><title>P2</title><a href=\"/p1\">Go</a>".to_string()),
                    _ => ("404 Not Found", "nope".to_string()),
                };
                let r = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(r.as_bytes());
            });
        }
    });
    port
}

fn ok(m: &mut Mcp, tool: &str, args: Value) -> (String, Value) {
    let (err, text, meta) = m.call(tool, args);
    assert!(!err, "{tool}: {text}");
    (text, meta)
}

/// Весь aria-снимок постранично: тексты страниц.
fn aria_pages(m: &mut Mcp) -> Vec<String> {
    let mut pages = Vec::new();
    let mut cursor = 0;
    loop {
        let (text, meta) = ok(m, "snapshot", json!({"format": "aria", "max_chars": 100000, "cursor": cursor}));
        assert!(meta.get("cursor_reset").is_none(), "страница {}: {meta}", pages.len() + 1);
        pages.push(text);
        match meta["next_cursor"].as_u64() {
            Some(n) => cursor = n,
            None => return pages,
        }
        assert!(pages.len() < 10, "курсор не кончается");
    }
}

/// Строки со ссылкой по порядку: (строка без `[ref=N]`, N).
fn refs(pages: &[String]) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    for l in pages.iter().flat_map(|p| p.lines()) {
        let Some((a, rest)) = l.split_once(" [ref=") else { continue };
        let (n, b) = rest.split_once(']').unwrap();
        out.push((format!("{}{b}", a.trim_start()), n.parse().unwrap()));
    }
    out
}

fn ref_of(map: &[(String, u64)], needle: &str) -> u64 {
    map.iter().find(|(l, _)| l.contains(needle)).map(|(_, r)| *r).unwrap_or_else(|| panic!("{needle} нет в снимке"))
}

#[test]
fn long_aria_snapshot_pages_keep_refs_and_click_from_second_page() {
    let port = server();
    let mut m = Mcp::start_in("thread", PROFILE, &["--allow-private"]);
    ok(&mut m, "navigate", json!({"url": format!("http://127.0.0.1:{port}/long")}));

    let first = aria_pages(&mut m);
    assert!(first.len() >= 2, "снимок не длиннее 100000 знаков");
    // Кнопка — только на второй странице.
    assert!(!first[0].contains("Late button") && first[1..].iter().any(|p| p.contains("Late button")));
    let a = refs(&first);
    assert!(a.len() > 1200, "{}", a.len());
    let late = ref_of(&a, "button \"Late button\"");

    // Повторный снимок: те же номера тем же узлам.
    let b = refs(&aria_pages(&mut m));
    assert_eq!(a, b);

    // Номер со второй страницы годится для ввода.
    let (text, _) = ok(&mut m, "click", json!({"ref": late, "mode": "fast"}));
    assert!(text.contains("no navigation"), "{text}");
    let (v, _) = ok(&mut m, "evaluate", json!({"expression": "document.title"}));
    assert!(v.contains("pressed"), "{v}");

    // Имя сменилось — новый номер, прежний для ввода не годится; у остальных номера те же.
    ok(&mut m, "evaluate", json!({"expression": "document.getElementById('late').textContent = 'Renamed button'"}));
    let c = refs(&aria_pages(&mut m));
    let renamed = ref_of(&c, "button \"Renamed button\"");
    assert_ne!(renamed, late);
    assert!(!c.iter().any(|(_, r)| *r == late));
    let rest = |m: &[(String, u64)]| m.iter().filter(|(l, _)| !l.starts_with("- button")).cloned().collect::<Vec<_>>();
    assert_eq!(rest(&a), rest(&c));
    let (err, text, _) = m.call("click", json!({"ref": late, "mode": "fast"}));
    assert!(err && text.contains("snapshot"), "{text}");
    ok(&mut m, "evaluate", json!({"expression": "document.title = 'again'"}));
    ok(&mut m, "click", json!({"ref": renamed, "mode": "fast"}));
    let (v, _) = ok(&mut m, "evaluate", json!({"expression": "document.title"}));
    assert!(v.contains("pressed"), "{v}");
}

#[test]
fn cursor_after_page_change_reads_from_start() {
    let port = server();
    let mut m = Mcp::start_in("thread", PROFILE, &["--allow-private"]);
    ok(&mut m, "navigate", json!({"url": format!("http://127.0.0.1:{port}/long")}));
    let (_, meta) = ok(&mut m, "snapshot", json!({"format": "aria", "max_chars": 100000}));
    let next = meta["next_cursor"].as_u64().unwrap();
    ok(&mut m, "evaluate", json!({"expression": "document.getElementById('late').textContent = 'Changed'"}));
    let (text, meta) = ok(&mut m, "snapshot", json!({"format": "aria", "max_chars": 100000, "cursor": next}));
    assert_eq!((meta["cursor_reset"].as_bool(), meta["cursor"].as_u64()), (Some(true), Some(0)), "{meta}");
    assert!(text.contains("Entry 0000"), "{}", text.chars().take(300).collect::<String>());
}

fn refs_restart_when_a_click_loads_a_new_document(engine: &str) {
    let port = server();
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    ok(&mut m, "navigate", json!({"url": format!("http://127.0.0.1:{port}/p1")}));
    let a = refs(&aria_pages(&mut m));
    let go = ref_of(&a, "link \"Go\"");
    let (text, _) = ok(&mut m, "click", json!({"ref": go, "mode": "fast"}));
    assert!(!text.contains("no navigation"), "{text}");
    let b = refs(&aria_pages(&mut m));
    let go2 = ref_of(&b, "link \"Go\"");
    assert_ne!(go2, go, "в новом документе элемент с той же ролью и именем получил старый номер");
    assert!(b.iter().all(|(_, r)| a.iter().all(|(_, o)| o != r)), "номера прежнего документа переиспользованы");
}

fn refs_follow_document_identity_not_address(engine: &str) {
    let port = server();
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    ok(&mut m, "navigate", json!({"url": format!("http://127.0.0.1:{port}/p3")}));
    let a = refs(&aria_pages(&mut m));
    let (go, rl) = (ref_of(&a, "link \"Go\""), ref_of(&a, "button \"Reload\""));
    // pushState: адрес другой, документ тот же — номера те же.
    ok(&mut m, "evaluate", json!({"expression": "history.pushState({}, '', '/p4')"}));
    let b = refs(&aria_pages(&mut m));
    assert_eq!((ref_of(&b, "link \"Go\""), ref_of(&b, "button \"Reload\"")), (go, rl));
    // Перезагрузка кликом: тот же адрес, документ новый — номера новые.
    let (text, _) = ok(&mut m, "click", json!({"ref": rl, "mode": "fast"}));
    assert!(!text.contains("no navigation"), "{text}");
    let c = refs(&aria_pages(&mut m));
    assert!(c.iter().all(|(_, r)| a.iter().all(|(_, o)| o != r)), "{c:?}");
}

/// Со страницами на потоках сервера и в процессе движка (ADR 008, 070).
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

both_engines!(refs_restart_when_a_click_loads_a_new_document, refs_follow_document_identity_not_address);
