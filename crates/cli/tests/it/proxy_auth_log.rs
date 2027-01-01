//! Учётные данные прокси не попадают в сбор: `http://` через прокси с `Basic` несёт `Proxy-Authorization` в самом
//! запросе страницы, и наблюдатель сети видит его. Прокси — свой, на 127.0.0.1, он же отвечает за сайты; учётка выдумана.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
const LOGIN: &str = "invented";
const PASSWORD: &str = "Nobody-Uses-7c41";
const HIDDEN: &str = "Basic ***";
const LIMIT: Duration = Duration::from_secs(60);
const SITE: &str = "http://site.test";

/// Перенаправление на `/page`; она — 407 с принятыми раньше данными, обрыв, обрыв preflight, отказ туннеля и WebSocket.
const PAGE: &str = "<!DOCTYPE html><title>start</title><script>(async () => {
    const said = [];
    const ask = (u, o) => fetch(u, o).then(r => said.push(r.status), e => { said.push('failed'); console.error(e.message); });
    await ask('/denied');
    await ask('/drop');
    await ask('http://api.test/', { headers: { 'X-Own': '1' } });
    await ask('https://closed.test/');
    await new Promise(done => {
        const w = new WebSocket('ws://site.test/ws');
        w.onopen = () => { said.push('open'); w.close(); done(); };
        w.onerror = () => { said.push('no socket'); done(); };
    });
    document.title = said.join(' ');
})()</script>";
const DONE: &str = "407 failed failed failed open";

type Heads = Arc<Mutex<Vec<String>>>;

fn token() -> String {
    crate::identity::b64(&format!("{LOGIN}:{PASSWORD}"))
}

/// Голова запроса; `None` — соединение закрыто.
fn head(s: &mut TcpStream) -> Option<String> {
    let (mut out, mut b) = (Vec::new(), [0u8; 1]);
    while !out.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).ok()?;
        out.push(b[0]);
    }
    String::from_utf8(out).ok()
}

fn serve(mut s: TcpStream, heads: &Heads) -> Option<()> {
    let authed = format!("\r\nProxy-Authorization: Basic {}\r\n", token());
    let mut tunnel = false;
    loop {
        let h = head(&mut s)?;
        heads.lock().unwrap().push(h.clone());
        if tunnel {
            let key = h.lines().find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))?;
            let accept = crate::cdp_net_extras::accept(key);
            write!(s, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").ok()?;
            let _ = s.read_to_end(&mut Vec::new());
            return None;
        }
        let target = h.split(' ').nth(1)?;
        let (status, extra, body) = match target.strip_prefix(SITE).unwrap_or(target) {
            _ if !h.contains(&authed) => ("407 Proxy Authentication Required", "Proxy-Authenticate: Basic realm=\"own\"\r\n", "need"),
            "/denied" => ("407 Proxy Authentication Required", "Proxy-Authenticate: Basic realm=\"own\"\r\n", "denied"),
            "/drop" | "http://api.test/" => return None,
            "site.test:80" => {
                tunnel = true;
                s.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").ok()?;
                continue;
            }
            "closed.test:443" => ("502 Bad Gateway", "", ""),
            "/" => ("302 Found", "Location: /page\r\n", ""),
            "/page" => ("200 OK", "Content-Type: text/html\r\n", PAGE),
            _ => ("404 Not Found", "", ""),
        };
        write!(s, "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\n\r\n{body}", body.len()).ok()?;
    }
}

/// Прокси с `Basic`: адрес с учёткой и всё, что он получил.
fn proxy() -> (String, Heads) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{LOGIN}:{PASSWORD}@{}", l.local_addr().unwrap());
    let heads = Heads::default();
    let seen = heads.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let seen = seen.clone();
            std::thread::spawn(move || serve(s, &seen));
        }
    });
    (url, heads)
}

/// Прокси получил настоящий заголовок в каждом виде запроса; заголовки `/page`, как они ушли, но со скрытым значением.
fn wire(heads: &Heads) -> Vec<(String, String)> {
    let heads = heads.lock().unwrap();
    let real = format!("Proxy-Authorization: Basic {}", token());
    for start in ["GET http://site.test/ ", "GET http://site.test/page ", "GET http://site.test/denied ", "GET http://site.test/drop ", "OPTIONS http://api.test/ ", "CONNECT site.test:80 ", "CONNECT closed.test:443 "] {
        assert!(heads.iter().any(|h| h.starts_with(start) && h.lines().any(|l| l == real)), "{start}: {heads:?}");
    }
    let page = heads.iter().rfind(|h| h.starts_with("GET http://site.test/page ")).unwrap();
    let fields = page.lines().skip(1).filter_map(|l| l.split_once(": "));
    fields.map(|(n, v)| (n.into(), if n == "Proxy-Authorization" { HIDDEN.into() } else { v.into() })).collect()
}

fn pairs(headers: &Value) -> Vec<(String, String)> {
    let text = |v: &Value| v.as_str().unwrap().to_string();
    headers.as_array().unwrap().iter().map(|h| (text(&h["name"]), text(&h["value"]))).collect()
}

/// Что из учётных данных попало в `text`.
fn leaks(place: &str, text: &str) -> Vec<String> {
    let known = [("пароль", PASSWORD.to_string()), ("base64 логина и пароля", token()), ("base64 пароля", crate::identity::b64(PASSWORD))];
    known.iter().filter(|(_, s)| text.contains(s.as_str())).map(|(what, s)| format!("{place}: {what}, раз: {}", text.matches(s.as_str()).count())).collect()
}

/// `--net-log`, `--har` и вывод `run`.
#[test]
fn files_do_not_keep_proxy_credentials() {
    let (url, heads) = proxy();
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .env_remove("UNTRA_PROFILE")
        .env_remove("UNTRA_PROXY_PASSWORD")
        .args(["run", &format!("{SITE}/"), "--profile", PROFILE, "--proxy", &url, "--idle-ms", "1500", "--eval", "document.title"])
        .args(["--net-log", "n", "--net-bodies", "--har", "h", "--console-log", "c"])
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && said.contains(DONE), "{said}");
    let read = |n: &str| std::fs::read_to_string(dir.path().join(n)).unwrap();
    let (log, har) = (read("n"), read("h"));
    let sent = wire(&heads);
    let found: Vec<String> = [("--net-log", &log), ("--har", &har), ("--console-log", &read("c")), ("вывод", &said)].iter().flat_map(|(n, t)| leaks(n, t)).collect();
    assert!(found.is_empty(), "{found:#?}");
    let page = json!(format!("{SITE}/page"));
    let lines: Vec<Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let line = lines.iter().find(|v| v["type"] == "request" && v["url"] == page).unwrap();
    let cut = lines.iter().find(|v| v["method"] == "OPTIONS" && v["url"] == "http://api.test/").unwrap();
    assert!(!cut["error"].is_null() && pairs(&cut["request"]["headers"]).contains(&("Proxy-Authorization".into(), HIDDEN.into())), "{cut}");
    let har: Value = serde_json::from_str(&har).unwrap();
    let entry = har["log"]["entries"].as_array().unwrap().iter().find(|v| v["request"]["url"] == page).unwrap();
    for r in [line, entry] {
        assert_eq!(pairs(&r["request"]["headers"]), sent);
    }
}

#[test]
fn mcp_does_not_show_proxy_credentials() {
    let (url, heads) = proxy();
    let mut m = crate::mcp_pages::Mcp::start_in("thread", PROFILE, &["--proxy", &url]);
    let mut all = String::new();
    let mut ask = |name: &str, args: Value| {
        let (_, text, v) = m.call(name, args);
        all.push_str(&format!("{text}\n{v}\n"));
        (text, v)
    };
    ask("navigate", json!({"url": format!("{SITE}/")}));
    let start = Instant::now();
    while !ask("evaluate", json!({"expression": "document.title"})).0.contains(DONE) {
        assert!(start.elapsed() < LIMIT, "страница не закончила");
        std::thread::sleep(Duration::from_millis(100));
    }
    ask("console_messages", json!({}));
    let list = ask("network_requests", json!({})).1["requests"].as_array().unwrap().clone();
    let shown: Vec<Value> = list.iter().map(|r| ask("network_request", json!({"id": r["id"], "max_chars": 100_000})).1).collect();
    let sent = wire(&heads);
    assert_eq!(leaks("mcp", &all), Vec::<String>::new());
    assert!(shown.iter().any(|v| v["request"]["headers"].is_array() && pairs(&v["request"]["headers"]) == sent), "{sent:?}\n{all}");
}

#[test]
fn cdp_does_not_send_proxy_credentials() {
    let (url, heads) = proxy();
    let cdp = crate::cdp::start_args(PROFILE, "process", &["--proxy", &url], &[]);
    let mut s = crate::cdp::connect(&cdp);
    let (_, sid) = crate::cdp::open_page(&mut s, 1);
    let mut all = Vec::new();
    for (id, method) in [(10, "Network.enable"), (11, "Runtime.enable"), (12, "Log.enable")] {
        all.extend(crate::cdp::call(&mut s, id, Some(&sid), method, json!({})).0);
    }
    all.extend(crate::cdp::navigate_wait(&mut s, 13, &sid, &format!("{SITE}/")));
    let start = Instant::now();
    for id in 14.. {
        let (events, r) = crate::cdp::call(&mut s, id, Some(&sid), "Runtime.evaluate", json!({"expression": "document.title"}));
        all.extend(events);
        if r["result"]["result"]["value"] == DONE {
            break;
        }
        assert!(start.elapsed() < LIMIT, "страница не закончила: {r}");
        std::thread::sleep(Duration::from_millis(100));
    }
    wire(&heads);
    assert_eq!(leaks("cdp", &json!(all).to_string()), Vec::<String>::new());
    let extra: Vec<&Value> = all.iter().filter(|e| e["method"] == "Network.requestWillBeSentExtraInfo").collect();
    assert!(extra.iter().any(|e| e["params"]["headers"]["Proxy-Authorization"] == HIDDEN), "{extra:?}");
}
