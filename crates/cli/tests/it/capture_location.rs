//! Имя и пароль в адресах из заголовков ответа (`Location`, `Content-Location`, `Refresh`, `Link`): в сборе их нет, а переход,
//! страница и CDP получают адрес, как его прислал сервер. Сервер — свой, на 127.0.0.1; учётка выдумана.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
const LOGIN: &str = "invented";
const PASSWORD: &str = "Nobody-Uses-3b17";
/// Заголовок не с адресом: сбор его не правит.
const NOTE: &str = "key:value@place";
const LIMIT: Duration = Duration::from_secs(60);

/// Ответ `/open` → `/links`: относительная ссылка раскрывается от адреса документа.
const LINKS: &str = "<!DOCTYPE html><title>links</title><p><a href=/own>own</a></p>";

/// Сюда приводит перенаправление с логином; `/own` несёт адреса в прочих заголовках, `/go` — перенаправление подресурса.
const PAGE: &str = "<!DOCTYPE html><title>start</title><link rel=icon href='data:,'><script>(async () => {
    const own = await fetch(location.origin + '/own');
    const go = await fetch(location.origin + '/go');
    document.title = [own.status, new URL(own.headers.get('Content-Location')).password.length, go.status].join(' ');
})()</script>";

fn done() -> String {
    format!("200 {} 200", PASSWORD.len())
}

/// Путь и значение `Authorization` каждого запроса.
type Seen = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// Заголовки `path`; `who` — то, что стоит перед `@` в адресах.
fn headers(path: &str, host: &str, who: &str) -> Vec<(&'static str, String)> {
    match path {
        "/" => vec![("Location", format!("http://{who}@{host}/page"))],
        "/go" => vec![("Location", format!("//{who}@{host}/end?next=http://h.test/"))],
        "/open" => vec![("Location", format!("http://{who}@{host}/links"))],
        "/missing" => vec![("Location", format!("http://{who}@{host}/none"))],
        // Адрес не разбирается: скобка IPv6 не закрыта.
        "/bad" => vec![("Location", format!("http://{who}@[/"))],
        "/own" => vec![
            ("Content-Location", format!("http://{who}@{host}/own")),
            ("Refresh", format!("9; url=http://{who}@{host}/later")),
            ("Link", format!("<http://{who}@{host}/help>; rel=help")),
            ("X-Note", NOTE.into()),
        ],
        _ => Vec::new(),
    }
}

fn serve(mut s: TcpStream, host: &str, seen: &Seen) -> Option<()> {
    let real = format!("Basic {}", crate::identity::b64(&format!("{LOGIN}:{PASSWORD}")));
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
        let (status, body) = match path.as_str() {
            "/" | "/go" | "/open" | "/missing" | "/bad" => ("302 Found", ""),
            "/links" => ("200 OK", LINKS),
            "/none" => ("404 Not Found", "none"),
            "/page" if auth.as_ref() != Some(&real) => ("401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"own\"", ""),
            "/page" => ("200 OK", PAGE),
            _ => ("200 OK", "ok"),
        };
        let more: String = headers(&path, host, &format!("{LOGIN}:{PASSWORD}")).iter().map(|(n, v)| format!("{n}: {v}\r\n")).collect();
        write!(s, "HTTP/1.1 {status}\r\n{more}Content-Type: text/html\r\nContent-Length: {}\r\n\r\n{body}", body.len()).ok()?;
    }
}

/// Адрес сервера и всё, что он получил.
fn site() -> (String, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = l.local_addr().unwrap().to_string();
    let seen = Seen::default();
    let (at, to) = (host.clone(), seen.clone());
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (at, to) = (at.clone(), to.clone());
            std::thread::spawn(move || serve(s, &at, &to));
        }
    });
    (host, seen)
}

/// Переход ушёл по настоящему адресу: логин из `Location` ответил на 401; подресурс дошёл до конца цепочки.
fn followed(seen: &Seen) {
    let seen = seen.lock().unwrap();
    assert!(seen.iter().any(|(p, a)| p == "/page" && a.is_some()), "{seen:?}");
    assert!(seen.iter().any(|(p, _)| p == "/end?next=http://h.test/"), "{seen:?}");
}

/// Все значения заголовка `name`.
fn values<'a>(response: &'a Value, name: &str) -> Vec<&'a str> {
    let all = response["headers"].as_array().unwrap();
    all.iter().filter(|h| h["name"] == name).map(|h| h["value"].as_str().unwrap()).collect()
}

/// В ответах записей `find(адрес)` заголовки те же, но вместо имени и пароля — `***`.
fn check<'a>(place: &str, host: &str, find: impl Fn(&str) -> &'a Value) {
    for path in ["/", "/go", "/own"] {
        let response = &find(&format!("http://{host}{path}"))["response"];
        for (name, want) in headers(path, host, "***") {
            assert_eq!(values(response, name), [want], "{place}, {path}: {name}");
        }
    }
}

/// `--net-log`, `--har` и вывод `run`.
#[test]
fn files_hide_credentials_of_header_addresses() {
    let (host, seen) = site();
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .env_remove("UNTRA_PROFILE")
        .args(["run", &format!("http://{host}/"), "--profile", PROFILE, "--allow-private", "--idle-ms", "1500", "--eval", "document.title"])
        .args(["--net-log", "n", "--net-bodies", "--har", "h"])
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && said.contains(&done()), "{said}");
    followed(&seen);
    let read = |n: &str| std::fs::read_to_string(dir.path().join(n)).unwrap();
    let (log, har) = (read("n"), read("h"));
    for (place, text) in [("--net-log", &log), ("--har", &har), ("вывод", &said)] {
        assert!(!text.contains(PASSWORD), "{place}: раз: {}", text.matches(PASSWORD).count());
    }
    let lines: Vec<Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    check("--net-log", &host, |url| lines.iter().find(|v| v["type"] == "request" && v["url"] == url).unwrap());
    let har: Value = serde_json::from_str(&har).unwrap();
    let entry = |url: &str| har["log"]["entries"].as_array().unwrap().iter().find(|v| v["request"]["url"] == url).unwrap();
    check("--har", &host, entry);
    for path in ["/", "/go"] {
        let want = headers(path, &host, "***").remove(0).1;
        assert_eq!(entry(&format!("http://{host}{path}"))["response"]["redirectURL"], want, "{path}");
    }
}

#[test]
fn mcp_hides_credentials_of_header_addresses() {
    let (host, seen) = site();
    let mut m = crate::mcp_pages::Mcp::start_in("thread", PROFILE, &["--allow-private"]);
    let mut all = String::new();
    let mut ask = |name: &str, args: Value| {
        let (_, text, v) = m.call(name, args);
        all.push_str(&format!("{text}\n{v}\n"));
        (text, v)
    };
    ask("navigate", json!({"url": format!("http://{host}/")}));
    let start = Instant::now();
    while !ask("evaluate", json!({"expression": "document.title"})).0.contains(&done()) {
        assert!(start.elapsed() < LIMIT, "страница не закончила");
        std::thread::sleep(Duration::from_millis(100));
    }
    let list = ask("network_requests", json!({})).1["requests"].as_array().unwrap().clone();
    let got: Vec<(Value, Value)> = list.iter().map(|r| (r["url"].clone(), ask("network_request", json!({"id": r["id"], "max_chars": 100_000})).1)).collect();
    followed(&seen);
    assert!(!all.contains(PASSWORD), "раз: {}", all.matches(PASSWORD).count());
    check("mcp", &host, |url| &got.iter().find(|(u, _)| u == url).unwrap().1);
}

/// Адрес открытой страницы пришёл из `Location` с логином: в ответах инструментов страницы его нет, а перезагрузка идёт с ним.
#[test]
fn mcp_hides_credentials_of_the_page_address() {
    for engine in ["thread", "process"] {
        let (host, _) = site();
        let (start, page) = (format!("http://{host}/"), format!("http://{host}/page"));
        let mut m = crate::mcp_pages::Mcp::start_in(engine, PROFILE, &["--allow-private"]);
        let mut ask = |name: &str, args: Value| {
            let (failed, text, v) = m.call(name, args);
            assert!(!failed && !format!("{text}{v}").contains(PASSWORD), "{engine}, {name}: {text}\n{v}");
            (text, v)
        };
        let (text, v) = ask("navigate", json!({"url": start}));
        assert!(text.starts_with(&format!("url: {page}\n")), "{engine}: {text}");
        assert_eq!((&v["url"], &v["status"]), (&json!(page), &json!(200)), "{engine}");
        for format in ["markdown", "aria"] {
            assert_eq!(ask("snapshot", json!({"format": format})).1["url"], page, "{engine}, {format}");
        }
        assert_eq!(ask("tabs", json!({"action": "new", "url": start})).1["url"], page, "{engine}");
        assert_eq!(ask("tabs", json!({"action": "list"})).0.matches(&page).count(), 2, "{engine}");
        let v = ask("history", json!({"action": "reload"})).1;
        assert_eq!((&v["url"], &v["status"]), (&json!(page), &json!(200)), "{engine}");
        ask("history", json!({"action": "back"}));
    }
}

/// Инструмент `fetch`: адрес после перенаправления — в строке `url`, поле, ссылках документа и ошибке — без имени и пароля.
#[test]
fn mcp_fetch_hides_credentials_of_a_redirect() {
    let (host, _) = site();
    let mut m = crate::mcp_pages::Mcp::start_in("thread", PROFILE, &["--allow-private"]);
    let mut ask = |path: &str| {
        let (failed, text, v) = m.call("fetch", json!({"url": format!("http://{host}{path}")}));
        assert!(!format!("{text}{v}").contains(PASSWORD), "{path}: {text}\n{v}");
        (failed, text, v)
    };
    let (failed, text, v) = ask("/open");
    assert!(!failed && text.contains(&format!("](http://{host}/own)")) && text.contains(&format!("url: http://{host}/links (redirects: 1)")), "{text}");
    assert_eq!(v["url"], format!("http://{host}/links"));
    let (failed, text, v) = ask("/missing");
    assert!(failed && text.starts_with(&format!("HTTP 404 from http://{host}/none")), "{text}");
    assert_eq!(v["url"], format!("http://{host}/none"));
    let (failed, text, _) = ask("/bad");
    assert!(failed && text.contains("invalid redirect: Location ***@[/"), "{text}");
}

/// CDP — инструмент того, кто ведёт браузер: у Chrome заголовки ответа в событиях сети — как пришли.
#[test]
fn cdp_keeps_header_addresses() {
    let (host, seen) = site();
    let cdp = crate::cdp::start_args(PROFILE, "process", &[], &[]);
    let mut s = crate::cdp::connect(&cdp);
    let (_, sid) = crate::cdp::open_page(&mut s, 1);
    let mut all = crate::cdp::call(&mut s, 10, Some(&sid), "Network.enable", json!({})).0;
    all.extend(crate::cdp::navigate_wait(&mut s, 11, &sid, &format!("http://{host}/")));
    let start = Instant::now();
    for id in 12.. {
        let (events, r) = crate::cdp::call(&mut s, id, Some(&sid), "Runtime.evaluate", json!({"expression": "document.title"}));
        all.extend(events);
        if r["result"]["result"]["value"] == done() {
            break;
        }
        assert!(start.elapsed() < LIMIT, "страница не закончила: {r}");
        std::thread::sleep(Duration::from_millis(100));
    }
    followed(&seen);
    let real = |path: &str| headers(path, &host, &format!("{LOGIN}:{PASSWORD}"));
    let params = |method: &str| all.iter().filter(|e| e["method"] == method).map(|e| e["params"].clone()).collect::<Vec<_>>();
    for path in ["/", "/go"] {
        let url = format!("http://{host}{path}");
        let sent = params("Network.requestWillBeSent");
        let moved = sent.iter().find(|p| p["redirectResponse"]["url"] == url).unwrap_or_else(|| panic!("{path}: {sent:?}"));
        assert_eq!(moved["redirectResponse"]["headers"]["Location"], real(path)[0].1, "{path}");
        let extra = params("Network.responseReceivedExtraInfo");
        assert!(extra.iter().any(|p| p["headers"]["Location"] == real(path)[0].1), "{path}: {extra:?}");
    }
    let got = params("Network.responseReceived");
    let own = got.iter().find(|p| p["response"]["url"] == format!("http://{host}/own")).unwrap();
    for (name, want) in real("/own") {
        assert_eq!(own["response"]["headers"][name], want, "{name}");
    }
}
