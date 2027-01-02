//! Инструменты полного режима `untra mcp` (`navigate`, `snapshot`, `evaluate`,
//! `console_messages`, `tabs`) против своего HTTP-сервера на 127.0.0.1.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

pub(super) const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
const FRAMES_PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
const LINUX_PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-chrome157-draft.json");

const PAGE: &str = "<!DOCTYPE html><title>Demo</title><body><h1>Head</h1><div id=app>loading</div>\
    <a href=\"/next\">Next page</a><img src=/i.png alt=\"Pic\">\
    <form action=/search><input name=q value=init><button>Go</button></form>\
    <div hidden>SECRET</div><script>var injected = 'inline-ran';</script><script src=/app.js></script>";

const INPUT_PAGE: &str = "<!DOCTYPE html><title>Input</title><body>\
    <a href=\"/second\">To second</a>\
    <form action=/search><input name=q id=q><button>Go</button></form>\
    <div style=\"height:4000px\">spacer</div><div id=sentinel style=height:40px>end</div><div id=out></div>\
    <script>new IntersectionObserver(function (e) { if (e[0].isIntersecting) { \
    var p = document.createElement('p'); p.textContent = 'lazy block loaded'; document.getElementById('out').appendChild(p); } \
    }).observe(document.getElementById('sentinel'));</script>";

const APP_JS: &str = "document.getElementById('app').textContent = 'rendered by script';\
    var p = document.createElement('p'); p.textContent = 'added later'; document.body.appendChild(p);\
    window.answer = {a: [1, 2], s: 'x'}; Promise.reject(new Error('rej'));";

/// HTTP/1.1 на 127.0.0.1: пути — в `match` ниже, остальное — 404.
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
                let (status, ctype, extra, body) = match path.as_str() {
                    "/page" => ("200 OK", "text/html", "", PAGE),
                    "/app.js" => ("200 OK", "text/javascript", "", APP_JS),
                    "/redir" => ("302 Found", "text/plain", "Location: /page\r\n", ""),
                    "/input" => ("200 OK", "text/html", "", INPUT_PAGE),
                    p if p.starts_with("/search") => ("200 OK", "text/html", "", "<title>Found</title><p>search result page"),
                    "/second" => ("200 OK", "text/html", "", "<title>Second</title><p>second page"),
                    _ => ("404 Not Found", "text/plain", "", "nope"),
                };
                let r = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(r.as_bytes());
            });
        }
    });
    port
}

/// Шрифты Linux из `UNTRA_TEST_FONTS_ROOT` (Mac: у хоста их нет) каталогом шрифтов запуска.
fn test_fonts() -> Option<(&'static str, std::path::PathBuf)> {
    std::env::var_os("UNTRA_TEST_FONTS_ROOT").filter(|v| !v.is_empty()).map(|r| ("UNTRA_FONTS_DIR", std::path::Path::new(&r).join("usr/share/fonts")))
}

/// [`test_fonts`] для запуска, где каталог из `UNTRA_FONTS_DIR` (ворота) главнее: без обоих — шрифты хоста.
pub(super) fn fallback_fonts() -> Option<(&'static str, std::path::PathBuf)> {
    test_fonts().filter(|_| std::env::var_os("UNTRA_FONTS_DIR").is_none_or(|v| v.is_empty()))
}

pub(super) struct Mcp {
    pub(super) child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
    id: u64,
    /// Хвост stderr сервера: причина закрытия вывода (например, `[arch-host]`).
    err: std::sync::Arc<std::sync::Mutex<String>>,
}

impl Mcp {
    fn start(profile: &str, args: &[&str]) -> Mcp {
        Mcp::start_in("thread", profile, args)
    }

    /// Сервер со страницами на потоках (`thread`) или в процессе движка (`process`).
    pub(super) fn start_in(engine: &str, profile: &str, args: &[&str]) -> Mcp {
        Mcp::start_env(engine, profile, args, &[])
    }

    /// [`Mcp::start_in`] с переменными окружения.
    pub(super) fn start_env(engine: &str, profile: &str, args: &[&str], envs: &[(&str, &str)]) -> Mcp {
        let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
            .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
            .args(["mcp", "--profile", profile, "--engine", engine])
            .args(args)
            // Как в `cdp::start_args`.
            .env_remove("WAYLAND_SOCKET")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .envs(envs.iter().copied())
            .env_remove("UNTRA_PROFILE")
            // Шрифты — системные, по профилю страницы теста; каталог шрифтов Windows ворот (ratchet) профилю linux не подходит.
            .env_remove("UNTRA_FONTS_DIR")
            .envs(test_fonts())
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

    /// Вызов инструмента: `(isError, текст, _meta.untra)`.
    pub(super) fn stderr(&self) -> String {
        self.err.lock().unwrap().clone()
    }

    pub(super) fn call(&mut self, name: &str, args: Value) -> (bool, String, Value) {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        let res = &r["result"];
        assert!(res.is_object(), "{r}");
        (
            res["isError"] == true,
            res["content"][0]["text"].as_str().unwrap_or("").to_string(),
            res["_meta"]["untra"].clone(),
        )
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn tools_list_has_page_tools_with_short_descriptions() {
    let mut m = Mcp::start(PROFILE, &[]);
    let r = m.request("tools/list", json!({}));
    let tools = r["result"]["tools"].as_array().unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "click",
            "console_messages",
            "cookies",
            "evaluate",
            "fetch",
            "fill",
            "history",
            "hover",
            "navigate",
            "network_request",
            "network_requests",
            "page_source",
            "pdf",
            "press_key",
            "screenshot",
            "scroll",
            "snapshot",
            "tabs",
            "type",
            "upload",
            "wait_for",
        ]
    );
    for t in tools {
        let d = t["description"].as_str().unwrap();
        assert!(d.chars().count() <= 400, "{d}");
        assert_eq!(t["inputSchema"]["type"], "object");
    }
}

/// Что увидит модель у клиента, который при `structuredContent` не показывает `content` (так делает Claude Code).
fn model_sees(res: &Value) -> String {
    match res.get("structuredContent") {
        Some(s) => s.to_string(),
        None => res["content"].as_array().unwrap().iter().map(|c| c["text"].as_str().or(c["data"].as_str()).unwrap_or("").to_string() + "\n").collect(),
    }
}

/// У каждого инструмента, включая ошибки, ответ доходит до клиента, читающего только `structuredContent`, и несёт всё, что
/// нужно агенту для решения: номера элементов и запросов, статус, обрезку и курсор. Новый инструмент без строки здесь — красный тест.
#[test]
fn every_tool_answer_reaches_a_client_that_prefers_structured_content() {
    let port = server();
    let at = |p: &str| format!("http://127.0.0.1:{port}{p}");
    let pdf = std::env::temp_dir().join(format!("untra-mcp-visible-{}.pdf", std::process::id()));
    let mut m = Mcp::start(PROFILE, &["--allow-private"]);
    let listed = m.request("tools/list", json!({}))["result"]["tools"].clone();
    let listed = listed.as_array().unwrap();
    assert!(listed.iter().all(|t| t.get("outputSchema").is_none()), "{listed:?}");
    let mut left: std::collections::BTreeSet<String> = listed.iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    let mut see = |name: &str, args: Value, want: &str| {
        left.remove(name);
        let r = m.request("tools/call", json!({"name": name, "arguments": args}));
        let seen = model_sees(&r["result"]);
        assert!(seen.contains(want), "{name}: нет «{want}»: {seen}");
        seen
    };
    see("snapshot", json!({}), "navigate");
    see("fetch", json!({"url": at("/second")}), "second page");
    see("fetch", json!({"url": at("/second")}), "status: 200");
    see("fetch", json!({"url": at("/second"), "max_chars": 3}), "next_cursor: 3");
    see("fetch", json!({"url": at("/none")}), "HTTP 404");
    see("navigate", json!({"url": at("/page")}), "title: Demo");
    see("navigate", json!({"url": at("/page")}), "status: 200");
    see("console_messages", json!({}), "rej");
    see("console_messages", json!({}), "next since: ");
    see("console_messages", json!({"filter": "no such words"}), "next since: ");
    see("network_requests", json!({}), "/app.js");
    let id = m_id(&see("network_requests", json!({"filter": "/app.js"}), "/app.js"), "/app.js");
    see("network_request", json!({"id": id, "part": "all"}), "rendered by script");
    see("network_request", json!({"id": id, "part": "all"}), "200");
    see("network_requests", json!({"limit": 1}), "next_cursor: 1");
    see("network_requests", json!({}), "next since: ");
    see("page_source", json!({}), "inline-ran");
    see("page_source", json!({"max_chars": 5}), "next_cursor: 5");
    see("evaluate", json!({"expression": "window.answer"}), "{\"a\":[1,2],\"s\":\"x\"}");
    see("evaluate", json!({"expression": "window.answer", "max_chars": 4}), "next_cursor: 4");
    see("wait_for", json!({"text": "no such words", "timeout_ms": 0}), "timeout");
    see("wait_for", json!({"text": "added later"}), "found");
    see("snapshot", json!({"find": "rendered"}), "rendered by script");
    see("snapshot", json!({}), "rendered by script");
    see("snapshot", json!({}), "ref=");
    see("snapshot", json!({"max_chars": 20}), "[truncated: ");
    see("snapshot", json!({"max_chars": 20}), "next_cursor: ");
    let snap = see("snapshot", json!({"format": "aria"}), "Next page");
    see("hover", json!({"ref": ref_of(&snap, "Next page"), "mode": "fast"}), "hovered");
    see("fill", json!({"ref": ref_of(&snap, "textbox"), "text": "abc", "mode": "fast"}), "no navigation");
    see("type", json!({"ref": ref_of(&snap, "textbox"), "text": "abc", "mode": "fast"}), "no navigation");
    see("press_key", json!({"key": "Tab"}), "no navigation");
    see("scroll", json!({"dy": 10, "mode": "fast"}), "scroll");
    see("evaluate", json!({"expression": "document.body.insertAdjacentHTML('beforeend', '<input type=file aria-label=pick>')"}), "");
    let pick = see("snapshot", json!({"format": "aria"}), "pick");
    see("upload", json!({"ref": ref_of(&pick, "pick"), "paths": ["Cargo.toml"], "mode": "fast"}), "chosen: Cargo.toml");
    see("screenshot", json!({}), "iVBORw0KGgo");
    see("pdf", json!({"path": pdf}), "saved: ");
    let _ = std::fs::remove_file(&pdf);
    see("cookies", json!({}), "cookies: 0");
    see("tabs", json!({"action": "list"}), "Demo");
    see("click", json!({"ref": ref_of(&snap, "button"), "mode": "fast"}), "navigated to");
    see("history", json!({"action": "back"}), "title: Demo");
    assert!(left.is_empty(), "инструменты без проверки: {left:?}");
}

/// Номер запроса из строки списка `network_requests` с `needle`.
fn m_id(list: &str, needle: &str) -> u64 {
    let line = list.lines().find(|l| l.contains(needle)).unwrap();
    line.split(|c: char| !c.is_ascii_digit()).find(|s| !s.is_empty()).unwrap().parse().unwrap()
}

/// Linux получил полевой слой признаков (эталон `reference/linux-x64`, ADR 023): профиль
/// Linux даёт страницы, а не только `fetch`.
#[test]
fn linux_profile_with_field_layer_serves_pages() {
    let mut m = Mcp::start(LINUX_PROFILE, &[]);
    let r = m.request("tools/list", json!({}));
    let names: Vec<&str> = r["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"fetch") && names.contains(&"navigate"), "{names:?}");
}

fn navigate_snapshot_evaluate_console_close(engine: &str) {
    let port = server();
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    // `fetch` и страницы делят клиент: сначала запрос, затем навигация на нём же.
    let (err, text, _) = m.call("fetch", json!({"url": format!("http://127.0.0.1:{port}/second")}));
    assert!(!err && text.contains("second page"), "{text}");
    // Без страницы все инструменты — ошибка с подсказкой.
    let (err, text, _) = m.call("snapshot", json!({}));
    assert!(err && text.contains("navigate"), "{text}");

    let (err, text, meta) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/redir")}));
    assert!(!err, "{text}");
    assert_eq!(meta["url"], format!("http://127.0.0.1:{port}/page"));
    assert_eq!(meta["status"], 200);
    assert_eq!(meta["title"], "Demo");
    assert_eq!(meta["script_errors"], 1, "{meta}");
    assert_eq!(meta["settled"], true);

    let (err, text, _) = m.call("snapshot", json!({}));
    assert!(!err, "{text}");
    assert!(text.contains("# Head"), "{text}");
    assert!(text.contains("rendered by script") && text.contains("added later"), "{text}");
    assert!(!text.contains("loading") && !text.contains("SECRET"), "{text}");
    assert!(text.contains(&format!("[Next page](http://127.0.0.1:{port}/next)")), "{text}");
    assert!(text.contains(&format!("![Pic](http://127.0.0.1:{port}/i.png)")), "{text}");
    assert!(text.contains("[input type=text name=\"q\" value=\"init\" ref="), "{text}");
    let go = text.lines().find(|l| l.contains("[button type=\"submit\" ref=")).expect("кнопка");
    assert!(go.contains("] Go"), "{text}");

    let (_, text, _) = m.call("snapshot", json!({"format": "text", "max_chars": 30}));
    assert!(text.contains("truncated") && !text.contains("](http"), "{text}");
    let (err, ..) = m.call("snapshot", json!({"format": "html"}));
    assert!(err);

    let (err, text, _) = m.call("evaluate", json!({"expression": "window.answer"}));
    assert!(!err);
    assert_eq!(text, "{\"a\":[1,2],\"s\":\"x\"}");
    assert_eq!(m.call("evaluate", json!({"expression": "1 + 1"})).1, "2");
    assert_eq!(m.call("evaluate", json!({"expression": "injected"})).1, "\"inline-ran\"");
    let (err, text, _) = m.call("evaluate", json!({"expression": "(function(){})"}));
    assert!(!err && text.contains("not JSON") && text.contains("function"), "{text}");
    let (err, text, _) = m.call("evaluate", json!({"expression": "throw new Error('kaboom')"}));
    assert!(err && text.contains("kaboom"), "{text}");
    let (err, text, _) = m.call("evaluate", json!({"expression": "new Promise(r => setTimeout(() => r(5), 10))", "await_promise": true}));
    assert!(!err, "{text}");
    assert_eq!(text, "5");

    let (err, text, meta) = m.call("console_messages", json!({}));
    assert!(!err);
    // Как в консоли Chrome: отказ промиса и ресурсы страницы с ответом 404, с их адресами.
    assert_eq!(meta["total"], 3, "{text}");
    assert!(text.contains("[error] Uncaught (in promise) Error: rej"), "{text}");
    assert!(text.contains(&format!("status of 404 (Not Found) http://127.0.0.1:{port}/i.png")), "{text}");

    // Следующий navigate заменяет страницу.
    let (err, _, meta) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/second")}));
    assert!(!err);
    assert_eq!(meta["title"], "Second");
    assert!(m.call("snapshot", json!({})).1.contains("second page"));
    assert_eq!(m.call("console_messages", json!({})).2["total"], 0);

    assert_eq!(m.call("tabs", json!({"action": "close"})).1, "no tabs");
    let (err, text, _) = m.call("tabs", json!({"action": "close"}));
    assert!(err && text.contains("no tab is open"), "{text}");
    let (err, text, _) = m.call("evaluate", json!({"expression": "1"}));
    assert!(err && text.contains("navigate"), "{text}");
    // После `tabs close` можно открыть страницу снова.
    assert!(!m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/second")})).0);
}

fn infinite_loop_is_aborted_and_session_survives(engine: &str) {
    let port = server();
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private", "--script-timeout-ms", "400"]);
    assert!(!m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/page")})).0);
    let started = std::time::Instant::now();
    let (err, text, _) = m.call("evaluate", json!({"expression": "while (true) {}"}));
    assert!(err && text.contains("terminated by the watchdog"), "{text}");
    assert!(started.elapsed().as_secs() < 8);
    // Страница и сессия работают дальше.
    assert_eq!(m.call("evaluate", json!({"expression": "6 * 7"})).1, "42");
    assert!(m.call("snapshot", json!({})).1.contains("rendered by script"));
    // Бесконечный цикл и в промисе-ожидании не ломает сессию.
    let (err, ..) = m.call("evaluate", json!({"expression": "new Promise(() => { while (true) {} })", "await_promise": true}));
    assert!(err);
    assert!(!m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/second")})).0);
}

fn navigate_refuses_private_addresses_and_other_schemes(engine: &str) {
    let port = server();
    // Без --allow-private loopback запрещён (тот же запрет, что у `fetch`).
    let mut m = Mcp::start_in(engine, PROFILE, &[]);
    let (err, text, _) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/page")}));
    assert!(err && text.contains("not allowed"), "{text}");
    for url in ["file:///etc/passwd", "ftp://example.com/", "data:text/html,hi", "javascript:1", "about:blank", "not a url", ""] {
        let (err, text, _) = m.call("navigate", json!({"url": url}));
        assert!(err, "{url}: {text}");
    }
    let (err, text, _) = m.call("navigate", json!({"url": "file:///etc/passwd"}));
    assert!(err && text.contains("http"), "{text}");
    // После отказов сессия жива.
    let (err, ..) = m.call("evaluate", json!({"expression": "1"}));
    assert!(err);
    let (err, text, _) = m.call("fetch", json!({"url": format!("http://127.0.0.1:{port}/page")}));
    assert!(err && text.contains("not allowed"), "{text}");
}

fn navigate_http_error_still_shows_page_and_dead_host_is_an_error(engine: &str) {
    let port = server();
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    let (err, text, meta) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/missing")}));
    assert!(!err, "{text}");
    assert_eq!(meta["status"], 404);
    // Порт без слушателя: ошибка соединения, сервер жив.
    let dead_port = crate::common::DeadPort::new();
    let dead = dead_port.port();
    let (err, text, _) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{dead}/")}));
    assert!(err, "{text}");
    assert!(!m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/second")})).0);
}

fn nav(m: &mut Mcp, url: String) {
    let (err, text, _) = m.call("navigate", json!({"url": url}));
    assert!(!err, "{text}");
}

pub(super) fn eval(m: &mut Mcp, expr: &str) -> String {
    let (err, text, _) = m.call("evaluate", json!({"expression": expr}));
    assert!(!err, "{text}");
    text
}

fn session_storage_survives_navigation_and_close_clears_it(engine: &str) {
    let port = server();
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    nav(&mut m, format!("http://127.0.0.1:{port}/second"));
    eval(&mut m, "sessionStorage.setItem('k', 'v'); localStorage.setItem('l', 'w')");
    nav(&mut m, format!("http://127.0.0.1:{port}/page"));
    assert_eq!(eval(&mut m, "sessionStorage.getItem('k')"), "\"v\"");
    // Другое происхождение (порт) видит пустое хранилище.
    let other = server();
    nav(&mut m, format!("http://127.0.0.1:{other}/second"));
    assert_eq!(eval(&mut m, "sessionStorage.getItem('k')"), "null");
    assert_eq!(eval(&mut m, "localStorage.getItem('l')"), "null");
    // `tabs close` — вкладки нет: sessionStorage пуст, localStorage сессии цел.
    assert_eq!(m.call("tabs", json!({"action": "close"})).1, "no tabs");
    nav(&mut m, format!("http://127.0.0.1:{port}/second"));
    assert_eq!(eval(&mut m, "sessionStorage.getItem('k')"), "null");
    assert_eq!(eval(&mut m, "localStorage.getItem('l')"), "\"w\"");
}

fn local_storage_is_shared_in_session_and_isolated_between_servers(engine: &str) {
    let port = server();
    let mut a = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    let mut b = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    nav(&mut a, format!("http://127.0.0.1:{port}/second"));
    eval(&mut a, "localStorage.setItem('x', '1')");
    nav(&mut a, format!("http://127.0.0.1:{port}/page"));
    assert_eq!(eval(&mut a, "localStorage.getItem('x')"), "\"1\"");
    nav(&mut b, format!("http://127.0.0.1:{port}/second"));
    assert_eq!(eval(&mut b, "localStorage.getItem('x')"), "null");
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

both_engines!(
    navigate_snapshot_evaluate_console_close,
    infinite_loop_is_aborted_and_session_survives,
    navigate_refuses_private_addresses_and_other_schemes,
    navigate_http_error_still_shows_page_and_dead_host_is_an_error,
    session_storage_survives_navigation_and_close_clears_it,
    local_storage_is_shared_in_session_and_isolated_between_servers,
    input_click_link_navigates,
    input_fill_press_enter_submits_form,
    input_type_submit_and_hover,
    input_scroll_triggers_intersection_observer,
);

/// Процесс движка: страница исполняется в дочернем `untra engine`, его гибель не роняет сервер.
#[cfg(target_os = "linux")]
#[test]
fn engine_process_is_a_child_and_its_death_spares_the_server() {
    let port = server();
    let mut m = Mcp::start_in("process", PROFILE, &["--allow-private"]);
    nav(&mut m, format!("http://127.0.0.1:{port}/page"));
    assert_eq!(eval(&mut m, "document.title"), "\"Demo\"");
    // `document.cookie` движка пишет и читает банку брокера (её же видит инструмент `cookies`).
    assert_eq!(eval(&mut m, "document.cookie = 'k=v1'; document.cookie"), "\"k=v1\"");
    let (err, text, _) = m.call("cookies", json!({}));
    assert!(!err && text.contains("k") && text.contains("v1"), "{text}");
    // `fetch()` — поток тела от брокера; отмена `AbortController` — `FETCH_CANCEL`.
    let (err, text, _) = m.call(
        "evaluate",
        json!({"expression": "fetch('/second').then(r => r.text())", "await_promise": true}),
    );
    assert!(!err && text.contains("second page"), "{text}");
    let (err, text, _) = m.call(
        "evaluate",
        json!({"expression": "(() => { const c = new AbortController(); const p = fetch('/second', {signal: c.signal}); c.abort(); return p.then(() => 'done', e => e.name); })()", "await_promise": true}),
    );
    assert!(!err && text.contains("AbortError"), "{text}");
    let me = m.child.id().to_string();
    let engines: Vec<u32> = std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|d| d.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            stat.rsplit(") ").next().and_then(|r| r.split(' ').nth(1)) == Some(me.as_str()) && cmd.ends_with(b"engine\0")
        })
        .collect();
    assert_eq!(engines.len(), 1, "{engines:?}");
    let pid = engines[0];
    assert!(Command::new("kill").args(["-9", &pid.to_string()]).status().unwrap().success());
    for _ in 0..100 {
        if !std::path::Path::new(&format!("/proc/{pid}/cmdline")).exists()
            || std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default().is_empty()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let (err, text, _) = m.call("evaluate", json!({"expression": "1"}));
    assert!(err && text.contains("engine"), "{text}");
    // Брокер дождался движка (`waitpid`): зомби нет.
    let reaped = (0..250).any(|_| {
        let gone = !std::path::Path::new(&format!("/proc/{pid}")).exists();
        if !gone {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        gone
    });
    let state = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    assert!(reaped, "engine {pid} not reaped: {state}");
    // Сервер жив: сеть брокера работает.
    let (err, text, _) = m.call("fetch", json!({"url": format!("http://127.0.0.1:{port}/second")}));
    assert!(!err && text.contains("second page"), "{text}");
}

/// Ссылка с `[ref=N]` строки aria-снимка, где есть `needle`.
pub(super) fn ref_of(snapshot: &str, needle: &str) -> u64 {
    let line = snapshot.lines().find(|l| l.contains(needle)).unwrap_or_else(|| panic!("{needle} not in\n{snapshot}"));
    let tail = line.split("[ref=").nth(1).unwrap_or_else(|| panic!("{line}"));
    tail.split(']').next().unwrap().parse().unwrap()
}

pub(super) fn aria(m: &mut Mcp) -> String {
    let (err, text, _) = m.call("snapshot", json!({"format": "aria"}));
    assert!(!err, "{text}");
    text
}

fn input_click_link_navigates(engine: &str) {
    let port = server();
    let mut m = Mcp::start_in(engine, FRAMES_PROFILE, &["--allow-private"]);
    m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/input")}));
    let snap = aria(&mut m);
    let r = ref_of(&snap, "To second");
    let (err, text, _) = m.call("click", json!({"ref": r}));
    assert!(!err, "{text}");
    assert!(text.contains("navigated to") && text.contains("/second"), "{text}");
    assert!(aria(&mut m).contains("second page"));
}

fn input_fill_press_enter_submits_form(engine: &str) {
    let port = server();
    let mut m = Mcp::start_in(engine, FRAMES_PROFILE, &["--allow-private"]);
    m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/input")}));
    let r = ref_of(&aria(&mut m), "textbox");
    let (err, text, _) = m.call("fill", json!({"ref": r, "text": "hello", "mode": "fast"}));
    assert!(!err && text.contains("no navigation"), "{text}");
    let (_, v, _) = m.call("evaluate", json!({"expression": "document.getElementById('q').value"}));
    assert!(v.contains("hello"), "{v}");
    let (err, text, _) = m.call("press_key", json!({"key": "Enter", "mode": "fast"}));
    assert!(!err && text.contains("navigated to") && text.contains("/search?q=hello"), "{text}");
}

fn input_type_submit_and_hover(engine: &str) {
    let port = server();
    let mut m = Mcp::start_in(engine, FRAMES_PROFILE, &["--allow-private"]);
    m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/input")}));
    let snap = aria(&mut m);
    let (err, text, _) = m.call("hover", json!({"ref": ref_of(&snap, "To second"), "mode": "fast"}));
    assert!(!err && text.contains("no navigation"), "{text}");
    let (err, text, _) = m.call("type", json!({"ref": ref_of(&snap, "textbox"), "text": "abc", "submit": true, "mode": "fast"}));
    assert!(!err && text.contains("navigated to") && text.contains("/search?q=abc"), "{text}");
}

fn input_scroll_triggers_intersection_observer(engine: &str) {
    let port = server();
    // Кадры («update the rendering») идут по частоте экрана профиля; у профилей без неё наблюдателей нет.
    let mut m = Mcp::start_in(engine, FRAMES_PROFILE, &["--allow-private"]);
    m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/input")}));
    assert!(!aria(&mut m).contains("lazy block loaded"));
    let mut y = 0.0;
    for _ in 0..8 {
        let (err, text, meta) = m.call("scroll", json!({"dy": 800, "mode": "fast"}));
        assert!(!err, "{text}");
        y = meta["y"].as_f64().unwrap_or_else(|| panic!("{meta} {text}"));
    }
    assert!(y > 0.0, "{y}");
    assert!(aria(&mut m).contains("lazy block loaded"));
}
