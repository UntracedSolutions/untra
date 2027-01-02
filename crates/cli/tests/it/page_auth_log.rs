//! `Authorization`, поставленный самим клиентом (логин адреса, ответ на 401, кэш области), в сборе закрыт, а заголовок
//! страницы и CDP — как есть. Сервер — свой, на 127.0.0.1; учётка выдумана.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
const LOGIN: &str = "invented";
const PASSWORD: &str = "Nobody-Uses-5e90";
const HIDDEN: &str = "Basic ***";
const BEARER: &str = "Bearer page-own-token";
const LIMIT: Duration = Duration::from_secs(60);

/// `/again` — упреждающая отправка из кэша области, `/refused` — отвергнутая, `/bearer` — заголовок страницы.
const PAGE: &str = "<!DOCTYPE html><title>start</title><script>(async () => {
    const said = [];
    const ask = (p, headers) => fetch(location.origin + p, { headers }).then(r => said.push(r.status), e => said.push(e.message));
    await ask('/again');
    await ask('/bearer', { Authorization: 'Bearer page-own-token' });
    await ask('/refused');
    document.title = said.join(' ');
})()</script>";
const DONE: &str = "200 200 401";

/// Путь и значение `Authorization` каждого запроса.
type Seen = Arc<Mutex<Vec<(String, Option<String>)>>>;

fn token() -> String {
    crate::identity::b64(&format!("{LOGIN}:{PASSWORD}"))
}

fn serve(mut s: TcpStream, seen: &Seen) -> Option<()> {
    loop {
        let (mut head, mut b) = (Vec::new(), [0u8; 1]);
        while !head.ends_with(b"\r\n\r\n") {
            s.read_exact(&mut b).ok()?;
            head.push(b[0]);
        }
        let head = String::from_utf8(head).ok()?;
        let path = head.split(' ').nth(1)?.to_string();
        let auth = head.lines().find_map(|l| l.strip_prefix("Authorization: ")).map(String::from);
        seen.lock().unwrap().push((path.clone(), auth.clone()));
        let known = auth == Some(format!("Basic {}", token()));
        let (status, body) = match path.as_str() {
            "/bearer" => ("200 OK", ""),
            "/" if known => ("200 OK", PAGE),
            "/again" if known => ("200 OK", ""),
            "/favicon.ico" => ("404 Not Found", ""),
            _ => ("401 Unauthorized", ""),
        };
        let ask = if status.starts_with("401") { "WWW-Authenticate: Basic realm=\"own\"\r\n" } else { "" };
        write!(s, "HTTP/1.1 {status}\r\n{ask}Content-Type: text/html\r\nContent-Length: {}\r\n\r\n{body}", body.len()).ok()?;
    }
}

/// Адрес сервера без логина и всё, что он получил.
fn site() -> (String, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = l.local_addr().unwrap().to_string();
    let seen = Seen::default();
    let to = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let to = to.clone();
            std::thread::spawn(move || serve(s, &to));
        }
    });
    (origin, seen)
}

/// Сервер получил настоящие значения: первый документ — без логина, `/again` — сразу с ним, `/bearer` — страницы.
fn wire(seen: &Seen) {
    let seen = seen.lock().unwrap();
    let real = Some(format!("Basic {}", token()));
    let of = |p: &str| seen.iter().filter(|(q, _)| q == p).map(|(_, a)| a.clone()).collect::<Vec<_>>();
    assert_eq!(of("/"), [None, real.clone()]);
    assert_eq!(of("/again"), std::slice::from_ref(&real));
    assert_eq!(of("/bearer"), [Some(BEARER.to_string())]);
    assert_eq!(of("/refused").first(), Some(&real));
}

fn leaks(place: &str, text: &str) -> Vec<String> {
    let known = [("пароль", PASSWORD.to_string()), ("base64 логина и пароля", token())];
    known.iter().filter(|(_, s)| text.contains(s.as_str())).map(|(what, s)| format!("{place}: {what}, раз: {}", text.matches(s.as_str()).count())).collect()
}

/// `Authorization` записи журнала или HAR.
fn shown(request: &Value) -> Option<&str> {
    let all = request["headers"].as_array()?;
    all.iter().find(|h| h["name"] == "Authorization")?["value"].as_str()
}

const WANT: [(&str, Option<&str>); 4] = [("/", Some(HIDDEN)), ("/again", Some(HIDDEN)), ("/bearer", Some(BEARER)), ("/refused", Some(HIDDEN))];

/// `--net-log`, `--har` и вывод `run`.
#[test]
fn files_hide_own_authorization() {
    let (host, seen) = site();
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .env_remove("UNTRA_PROFILE")
        .args(["run", &format!("http://{LOGIN}:{PASSWORD}@{host}/"), "--profile", PROFILE, "--allow-private"])
        .args(["--idle-ms", "1500", "--eval", "document.title", "--net-log", "n", "--net-bodies", "--har", "h"])
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && said.contains(DONE), "{said}");
    let read = |n: &str| std::fs::read_to_string(dir.path().join(n)).unwrap();
    let (log, har) = (read("n"), read("h"));
    wire(&seen);
    let found: Vec<String> = [("--net-log", &log), ("--har", &har), ("вывод", &said)].iter().flat_map(|(n, t)| leaks(n, t)).collect();
    assert!(found.is_empty(), "{found:#?}");
    let lines: Vec<Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let har: Value = serde_json::from_str(&har).unwrap();
    for (path, want) in WANT {
        let url = json!(format!("http://{host}{path}"));
        let line = lines.iter().find(|v| v["type"] == "request" && v["url"] == url).unwrap();
        let entry = har["log"]["entries"].as_array().unwrap().iter().find(|v| v["request"]["url"] == url).unwrap();
        assert_eq!([shown(&line["request"]), shown(&entry["request"])], [want; 2], "{path}");
    }
}

/// Сбор MCP ведётся только при `--engine thread` (SPEC `untra-cli`, «Сбор MCP»; SPEC `untra-mcp`, `NO_CAPTURE`): в `process`
/// список запросов — без номеров и заголовков, остальное — отказ с подсказкой.
const NOT_COLLECTED: &str = "is not collected by this page backend: start the server with --engine thread";

fn mcp(engine: &str) {
    let (host, seen) = site();
    let mut m = crate::mcp_pages::Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    let mut all = String::new();
    let mut ask = |name: &str, args: Value| {
        let (refused, text, v) = m.call(name, args);
        all.push_str(&format!("{text}\n{v}\n"));
        (refused, text, v)
    };
    ask("navigate", json!({"url": format!("http://{LOGIN}:{PASSWORD}@{host}/")}));
    let start = Instant::now();
    while !ask("evaluate", json!({"expression": "document.title"})).1.contains(DONE) {
        assert!(start.elapsed() < LIMIT, "страница не закончила");
        std::thread::sleep(Duration::from_millis(100));
    }
    let (refused, text, v) = ask("network_requests", json!({}));
    let list = v["requests"].as_array().unwrap().clone();
    let (mut got, mut refusals) = (Vec::new(), Vec::new());
    if engine == "process" {
        refusals.push((ask("network_requests", json!({"since": 0})), "since: the request log with numbers"));
        refusals.push((ask("console_messages", json!({"since": 0})), "since: the console log with numbers"));
        refusals.push((ask("page_source", json!({})), "the original HTML"));
        refusals.extend((1..=list.len()).map(|id| (ask("network_request", json!({"id": id})), "the request log with bodies")));
    } else {
        got.extend(list.iter().map(|r| (r["url"].clone(), ask("network_request", json!({"id": r["id"], "max_chars": 100_000})).2)));
    }
    wire(&seen);
    // Утечки — раньше текста отказов: учётка в отказе должна называться утечкой, а не другим текстом.
    assert_eq!([leaks("mcp", &all), leaks("stderr", &m.stderr())].concat(), Vec::<String>::new());
    if engine == "process" {
        assert!(!refused && text.ends_with("\n[request numbers, headers and bodies are not collected]"), "{text}");
        assert!(list.len() >= WANT.len() && list.iter().all(|r| r["id"].is_null() && r.get("headers").is_none()), "{v}");
        for (got, what) in refusals {
            assert_eq!(got, (true, format!("{what} {NOT_COLLECTED}"), Value::Null));
        }
        return;
    }
    for (path, want) in WANT {
        let (_, v) = got.iter().find(|(u, _)| *u == json!(format!("http://{host}{path}"))).unwrap();
        assert_eq!(shown(&v["request"]), want, "{path}: {v}");
    }
}

#[test]
fn thread_mcp_hides_own_authorization() {
    mcp("thread");
}

#[test]
fn process_mcp_hides_own_authorization() {
    mcp("process");
}

/// CDP отдаёт заголовок как ушёл: `requestWillBeSentExtraInfo` у Chrome — сырые заголовки соединения.
fn cdp(engine: &str) {
    let (host, seen) = site();
    let cdp = crate::cdp::start_args(PROFILE, engine, &["--allow-private"], &[]);
    let mut s = crate::cdp::connect(&cdp);
    let (_, sid) = crate::cdp::open_page(&mut s, 1);
    let mut all = crate::cdp::call(&mut s, 10, Some(&sid), "Network.enable", json!({})).0;
    all.extend(crate::cdp::navigate_wait(&mut s, 11, &sid, &format!("http://{LOGIN}:{PASSWORD}@{host}/")));
    let start = Instant::now();
    for id in 12.. {
        let (events, r) = crate::cdp::call(&mut s, id, Some(&sid), "Runtime.evaluate", json!({"expression": "document.title"}));
        all.extend(events);
        if r["result"]["result"]["value"] == DONE {
            break;
        }
        assert!(start.elapsed() < LIMIT, "страница не закончила: {r}");
        std::thread::sleep(Duration::from_millis(100));
    }
    wire(&seen);
    let real = format!("Basic {}", token());
    let url = format!("http://{host}/again");
    let id = &all.iter().find(|e| e["method"] == "Network.requestWillBeSent" && e["params"]["request"]["url"] == url).unwrap()["params"]["requestId"];
    let extra: Vec<&Value> = all.iter().filter(|e| e["method"] == "Network.requestWillBeSentExtraInfo").map(|e| &e["params"]).collect();
    let of = |v: &str| extra.iter().filter(|p| p["headers"]["Authorization"] == v).count();
    assert!(extra.iter().any(|p| &p["requestId"] == id && p["headers"]["Authorization"] == real), "{extra:?}");
    assert_eq!((of(BEARER), of(HIDDEN)), (1, 0), "{extra:?}");
}

#[test]
fn thread_cdp_keeps_authorization() {
    cdp("thread");
}

#[test]
fn process_cdp_keeps_authorization() {
    cdp("process");
}
