//! Инструменты `screenshot` и `fill` (`values`) полного режима `untra mcp` в обоих `--engine`:
//! у процесса движка — кадры брокера, исполнение то же, что на потоке.

use std::io::{Read, Write};
use std::net::TcpListener;

use serde_json::{Value, json};

use super::mcp_pages::Mcp;

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");

const PAGE: &str = "<!DOCTYPE html><title>Shop</title><body style=\"background:#eef\">\
    <h1>Order</h1><button id=b>Buy</button>\
    <select id=s aria-label=Fruit><option value=a>Apple</option><option value=b>Banana</option>\
    <option value=c disabled>Cherry</option></select>\
    <select id=m aria-label=Sizes multiple><option value=s>Small</option><option value=l>Large</option></select>\
    <div style=\"height:3000px;background:linear-gradient(red,blue)\">tall</div>\
    <script>var log = []; document.addEventListener('change', e => log.push(e.target.id + (e.isTrusted ? '' : '!')));</script>";

/// HTTP/1.1 на 127.0.0.1: `/` — страница, остальное — 404.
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
                let (status, body) = match head.split(' ').nth(1) {
                    Some("/") => ("200 OK", PAGE),
                    _ => ("404 Not Found", "nope"),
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

fn open(engine: &str, port: u16) -> Mcp {
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    let (err, text, _) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/")}));
    assert!(!err, "{text}");
    m
}

/// Ссылка `[ref=N]` строки aria-снимка с `needle`.
fn ref_of(m: &mut Mcp, needle: &str) -> u64 {
    let (err, snap, _) = m.call("snapshot", json!({"format": "aria"}));
    assert!(!err, "{snap}");
    let line = snap.lines().find(|l| l.contains(needle)).unwrap_or_else(|| panic!("{needle} not in\n{snap}"));
    let tail = line.split("[ref=").nth(1).unwrap_or_else(|| panic!("{line}"));
    tail.split(']').next().unwrap().parse().unwrap()
}

fn eval(m: &mut Mcp, expr: &str) -> String {
    let (err, text, _) = m.call("evaluate", json!({"expression": expr}));
    assert!(!err, "{text}");
    text
}

/// Снимок: `(байты, mime)` из `structuredContent`.
fn shot(m: &mut Mcp, args: Value) -> (u64, String) {
    let (err, text, meta) = m.call("screenshot", args);
    assert!(!err, "{text} {meta}");
    (meta["bytes"].as_u64().unwrap_or_else(|| panic!("{meta}")), meta["mime_type"].as_str().unwrap_or("").to_string())
}

fn screenshot_formats_and_full_page(engine: &str) {
    let port = server();
    let mut m = open(engine, port);
    let (png, mime) = shot(&mut m, json!({}));
    assert!(png > 0 && mime == "image/png", "{png} {mime}");
    let (jpeg, mime) = shot(&mut m, json!({"format": "jpeg", "quality": 50}));
    assert!(jpeg > 0 && mime == "image/jpeg", "{jpeg} {mime}");
    let (full, _) = shot(&mut m, json!({"full_page": true}));
    assert!(full > png, "весь документ выше окна: {full} ≤ {png}");
    let (err, text, _) = m.call("screenshot", json!({"format": "png", "quality": 50}));
    assert!(err && text.contains("jpeg only"), "{text}");
}

fn select_option_by_value_label_and_errors(engine: &str) {
    let port = server();
    let mut m = open(engine, port);
    let s = ref_of(&mut m, "Fruit");
    let (err, text, _) = m.call("fill", json!({"ref": s, "values": ["Banana"]}));
    assert!(!err && text.contains("no navigation"), "{text}");
    assert!(eval(&mut m, "s.value === 'b'").contains("true"));
    let sizes = ref_of(&mut m, "Sizes");
    let (err, text, _) = m.call("fill", json!({"ref": sizes, "values": ["s", "Large"], "mode": "fast"}));
    assert!(!err, "{text}");
    assert!(eval(&mut m, "[...m.options].filter(o => o.selected).map(o => o.value).join() === 's,l'").contains("true"));
    // Выбор вводом (ADR 015): `change` доверенный, всплывает до документа; у списка `multiple`
    // — на каждый щелчок (второй — с Control, профиль Linux).
    let log = eval(&mut m, "log.join()");
    assert!(log.contains("s,m,m"), "{log}");
    let b = ref_of(&mut m, "Buy");
    for (r, v, want) in [
        (b, "a", "Element is not a <select> element"),
        (s, "Durian", "did not find some options"),
        (s, "c", "option being selected is not enabled"),
    ] {
        let (err, text, _) = m.call("fill", json!({"ref": r, "values": [v]}));
        assert!(err && text.contains(want), "{v}: {text}");
    }
    assert!(eval(&mut m, "s.value + log.length === 'b3'").contains("true"));
}

/// Каждый сценарий — со страницами на потоках сервера и в процессе движка (ADR 008, 070).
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

both_engines!(screenshot_formats_and_full_page, select_option_by_value_label_and_errors);

/// Снимок процесса движка совпадает со снимком потока: та же страница, тот же размер файла.
#[test]
fn screenshot_same_in_both_engines() {
    let port = server();
    let mut sizes = Vec::new();
    for engine in ["thread", "process"] {
        let mut m = open(engine, port);
        sizes.push((shot(&mut m, json!({})).0, shot(&mut m, json!({"full_page": true})).0));
    }
    assert_eq!(sizes[0], sizes[1]);
}
