//! `evaluate` с `world`, `persist` и `remove`, список незагруженного у `screenshot` — в обоих `--engine`.

use std::io::{Read, Write};
use std::net::TcpListener;

use serde_json::{Value, json};

use super::mcp_tabs::Mcp;

const PAGE: &str = "<!DOCTYPE html><title>own</title><script>window.first = String(window.seen)</script>\
<iframe src=/frame></iframe><a href='/?popup' target=_blank>Open</a>";

const FRAME: &str = "<!DOCTYPE html><script>window.first = String(window.seen)</script>";

/// Страница, которая подменяет чтение дерева: именованные элементы документа и функции своего мира.
const FORGED: &str = "<!DOCTYPE html><title>own</title><img name=documentElement><img name=doctype><form name=querySelectorAll></form><style>b{}</style>\
<script>const forged = { configurable: true, get: () => 'forged' };\
Object.defineProperty(Element.prototype, 'outerHTML', forged); Object.defineProperty(Document.prototype, 'documentElement', forged);\
Document.prototype.querySelectorAll = Array.from = Reflect.get = () => ['forged']</script>";

/// HTTP/1.1 на 127.0.0.1: страница, её кадр; `/stuck.png` не отвечает.
fn server() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 4096];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&data).to_string();
                let (status, body) = match head.split(' ').nth(1).unwrap_or("") {
                    p if p.starts_with("/stuck.png") => loop {
                        std::thread::park();
                    },
                    "/frame" => ("200 OK", FRAME),
                    "/forged" => ("200 OK", FORGED),
                    p if p == "/" || p.starts_with("/?") => ("200 OK", PAGE),
                    _ => ("404 Not Found", ""),
                };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    base
}

fn refusal(m: &mut Mcp, args: Value) -> String {
    let r = m.request("tools/call", json!({"name": "evaluate", "arguments": args}));
    assert_eq!(r["result"]["isError"], true, "{r}");
    r["result"]["content"][0]["text"].as_str().unwrap().to_string()
}

fn isolated(m: &mut Mcp, expression: &str) -> String {
    m.ok("evaluate", json!({"expression": expression, "world": "isolated"})).0
}

/// Что первый скрипт страницы и её кадра застали в `window.seen`.
const FIRST: &str = "first + ' ' + frames[0].first";

fn persistent_script_runs_before_the_page_everywhere(engine: &str) {
    let base = server();
    let mut m = Mcp::start(engine);
    // Поставлен до первой страницы.
    let (text, v) = m.ok("evaluate", json!({"expression": "window.seen = (window.seen || 0) + 1", "persist": true}));
    assert!(v["persist"] == 1 && text.contains("#1"), "{text} {v}");
    m.ok("navigate", json!({"url": base}));
    assert_eq!(m.eval(FIRST), "\"1 1\"");
    // Второй открытого документа не касается, а порядок — порядок постановки.
    let (_, v) = m.ok("evaluate", json!({"expression": "window.seen += 10", "persist": true, "world": "page"}));
    assert_eq!((v["persist"].as_u64(), m.eval("seen")), (Some(2), "1".into()));
    m.ok("navigate", json!({"url": base}));
    assert_eq!(m.eval(FIRST), "\"11 11\"");
    // Вкладка, открытая страницей, и вкладка инструмента.
    let (snap, _) = m.ok("snapshot", json!({}));
    let digits = snap.split("ref=").nth(1).unwrap_or_else(|| panic!("нет ссылок: {snap}"));
    let link: u64 = digits.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap();
    m.ok("click", json!({"ref": link}));
    assert_eq!(m.eval("location.search + first"), "\"?popup11\"");
    m.ok("tabs", json!({"action": "new", "url": format!("{base}/?tab")}));
    assert_eq!(m.eval("location.search + first"), "\"?tab11\"");
    // Снятый не исполняется ни в этой вкладке, ни в прежней; открытый документ остаётся как был.
    let (text, v) = m.ok("evaluate", json!({"remove": 1}));
    assert!(v["removed"] == 1 && text.contains("#1"), "{text} {v}");
    assert_eq!(m.eval("seen"), "11");
    m.ok("navigate", json!({"url": base}));
    assert_eq!(m.eval(FIRST), "\"NaN NaN\"");
    let id = m.tabs()[0].0;
    m.ok("tabs", json!({"action": "select", "id": id}));
    m.ok("evaluate", json!({"remove": 2}));
    m.ok("navigate", json!({"url": base}));
    assert_eq!(m.eval(FIRST), "\"undefined undefined\"");
    assert!(refusal(&mut m, json!({"remove": 1})).contains("no persistent script #1"));
}

/// Фоновая вкладка переходит сама, без вызовов: новый скрипт она уже получила, снятый — уже нет.
fn background_tab_gets_the_script_without_calls(engine: &str) {
    let base = server();
    let mut m = Mcp::start(engine);
    m.ok("navigate", json!({"url": base}));
    m.eval("setInterval(() => { if (localStorage.go) location.assign('/?gone') }, 50); 0");
    m.ok("tabs", json!({"action": "new", "url": base}));
    m.ok("evaluate", json!({"expression": "window.seen = 'early'; if (location.search === '?gone') localStorage.done = 1", "persist": true}));
    m.eval("localStorage.go = 1");
    m.ok("wait_for", json!({"expression": "localStorage.done === '1'", "timeout_ms": 15000}));
    let id = m.tabs()[0].0;
    m.ok("tabs", json!({"action": "select", "id": id}));
    assert_eq!(m.eval("location.search + first"), "\"?goneearly\"");
}

fn isolated_world_shares_only_the_dom(engine: &str) {
    let base = server();
    let mut m = Mcp::start(engine);
    m.ok("evaluate", json!({"expression": "globalThis.kept = 'own'", "persist": true, "world": "isolated"}));
    m.ok("navigate", json!({"url": base}));
    // Мир постоянного скрипта и мир вызова — один.
    assert_eq!(isolated(&mut m, "globalThis.secret = 7; kept + typeof first + document.title"), "\"ownundefinedown\"");
    assert_eq!(m.eval("typeof secret + typeof kept + first"), "\"undefinedundefinedundefined\"");
    assert_eq!(isolated(&mut m, "secret"), "7");
    let (text, _) = m.ok("evaluate", json!({"expression": "Promise.resolve(secret + 1)", "world": "isolated", "await_promise": true}));
    assert_eq!(text, "8");
    // Испорченные в мире агента функции чтению страницы не мешают.
    isolated(&mut m, "Array.from = () => []; document.querySelectorAll = () => []; Object.defineProperty(Element.prototype, 'outerHTML', { get: () => 'forged' }); \
        Object.defineProperty(document, 'documentElement', { get: () => null }); 0");
    let (html, _) = m.ok("page_source", json!({"part": "rendered"}));
    assert!(html.contains("<title>own</title>") && !html.contains("forged"), "{html}");
    m.ok("navigate", json!({"url": base}));
    assert_eq!(isolated(&mut m, "typeof secret + kept"), "\"undefinedown\"");
    assert!(refusal(&mut m, json!({"expression": "1", "world": "main"})).contains("page or isolated"));
}

/// Ни именованные элементы, ни переопределения страницы ответа `page_source` не меняют.
fn page_cannot_forge_its_source(engine: &str) {
    let base = server();
    let mut m = Mcp::start(engine);
    m.ok("navigate", json!({"url": format!("{base}/forged")}));
    assert_eq!(m.eval("document.body.outerHTML + Array.from([1])"), "\"forgedforged\"");
    let (html, _) = m.ok("page_source", json!({"part": "rendered"}));
    assert!(html.contains("<!DOCTYPE html>\n<html><head><title>own</title>") && html.contains("name=\"doctype\""), "{html}");
    let (text, _) = m.ok("page_source", json!({"part": "resources"}));
    assert!(text.contains("in the document: 2") && text.contains("stylesheet inline, 3 characters"), "{text}");
}

/// Негодный скрипт ставится, но виден только в консоли документа; следующим он не мешает, и новой вкладке — тоже.
fn broken_script_is_seen_in_the_console_and_holds_no_other(engine: &str) {
    let base = server();
    let mut m = Mcp::start(engine);
    for (n, source) in ["let (", "throw new Error('mine')", "window.seen = 'last'"].iter().enumerate() {
        assert_eq!(m.ok("evaluate", json!({"expression": source, "persist": true})).1["persist"], n + 1);
    }
    for (tool, args) in [("navigate", json!({"url": base})), ("tabs", json!({"action": "new", "url": base}))] {
        m.ok(tool, args);
        assert_eq!(m.eval(FIRST), "\"last last\"");
        let (text, _) = m.ok("console_messages", json!({}));
        assert!(text.contains("SyntaxError") && text.contains("Error: mine"), "{text}");
    }
}

fn screenshot_names_what_is_not_loaded(engine: &str) {
    let base = server();
    let mut m = Mcp::start(engine);
    m.ok("navigate", json!({"url": base}));
    let shot = |m: &mut Mcp| {
        let r = m.request("tools/call", json!({"name": "screenshot", "arguments": {}}))["result"].clone();
        assert_ne!(r["isError"], true, "{r}");
        (r["content"][1]["text"].as_str().unwrap().to_string(), r["_meta"]["untra"].clone())
    };
    // Всё пришло — ответ прежний.
    let (text, v) = shot(&mut m);
    assert_eq!(text, format!("screenshot: {} bytes, image/png", v["bytes"]));
    assert_eq!(v.as_object().unwrap().len(), 3, "{v}");
    m.eval("document.body.append(Object.assign(new Image(), { src: '/stuck.png?a=[ref=7]' })); 0");
    let (text, v) = shot(&mut m);
    let url = format!("{base}/stuck.png?a=[ref=7]");
    assert_eq!(v["unloaded"], json!([{"kind": "image", "url": url}]));
    assert!(text.contains("not loaded anywhere on the page, not only in this shot (1)") && text.contains(&format!("image {url}")), "{text}");
}

/// Каждый сценарий — со страницами на потоках сервера и в процессе движка.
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

both_engines!(
    persistent_script_runs_before_the_page_everywhere,
    background_tab_gets_the_script_without_calls,
    isolated_world_shares_only_the_dom,
    page_cannot_forge_its_source,
    broken_script_is_seen_in_the_console_and_holds_no_other,
    screenshot_names_what_is_not_loaded,
);
