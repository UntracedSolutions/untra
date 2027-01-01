//! Сбор сессии командами `fetch` и `run`: `--net-log`, `--net-bodies`, `--har`, `--console-log`, поля `requests` и
//! `console` у `--json`, `--save-page`. Страницы — с локального сервера самого теста.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

const PAGE: &str = "<!doctype html><title>Capture</title><link rel=stylesheet href=/s.css><body><div id=root></div>
<script src=/app.js></script></body>";

const APP: &str = "document.getElementById('root').textContent = 'rendered by script';
console.log('hello', 42);
console.warn('careful');
function boom() { throw new Error('late'); }
setTimeout(boom, 0);
Promise.reject(new TypeError('lost'));
const post = u => fetch(u, { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Probe': 'p' }, body: '{\"n\":1}' }).then(r => r.text());
globalThis.done = Promise.all([post('/api/ok'), post('/api/missing'), fetch('/go').then(r => r.text())])
  .then(all => { console.info(all.join('|')); document.body.dataset.done = '1'; });";

/// Путь → (статус, заголовки, тело).
const CUT: &str = "<!DOCTYPE html><script>const c = new AbortController(); fetch('/hang', {signal: c.signal}).then(r => r.body.getReader().read()).then(() => c.abort())</script>";

/// Поток событий: закрывает его страница, прочитав первое.
const EVENTS: &str = "<!DOCTYPE html><script>const e = new EventSource('/events'); e.onmessage = () => e.close()</script>";

/// Уходит сама: сбор ведёт оба документа.
const AWAY: &str = "<!DOCTYPE html><script>console.log('leaving'); location.href = '/'</script>";

/// Бросает и отклоняет ошибки с геттерами трёх видов и обычный объект. Счёт вызовов — в тексте документа и в консоли: спустя
/// время, за которое сбор прочёл записи.
const GETTERS: &str = "<!DOCTYPE html><body><script>
const n = { error: 0, plain: 0 };
for (const k of ['name', 'message', 'stack']) Object.defineProperty(Error.prototype, k, { configurable: true, get() { n.error++; return k; } });
class E extends Error { get message() { n.error++; return 'own'; } }
const own = () => Object.defineProperty(new Error(), 'message', { get() { n.error++; return 'own'; } });
const plain = () => ({ get name() { n.plain++; return 'n'; }, get message() { n.plain++; return 'm'; }, get stack() { n.plain++; return 's'; }, toString() { n.plain++; return 'plain'; } });
for (const make of [() => new Error(), () => new E(), own, plain]) { setTimeout(() => { throw make(); }, 0); setTimeout(() => { Promise.reject(make()); }, 0); }
setTimeout(() => { document.body.innerHTML = `<p id=done>error ${n.error} plain ${n.plain}`; console.log(document.body.textContent); }, 400);
</script>";

/// Начинает загрузку файла и остаётся. Своя иконка — чтобы в консоли не было 404 от `/favicon.ico`.
const LOADS: &str = "<!DOCTYPE html><title>stays</title><link rel=icon href='data:,'><script>console.log('asks'); location.href = '/file'</script><p>still here";

/// Объекты в `console.dir` и `console.table`; геттер объекта сказал бы о чтении.
const DIRS: &str = "<!DOCTYPE html><link rel=icon href='data:,'><script>
let read = 0;
console.dir({ get a() { read++; return 1; } });
console.dir([7]);
console.table([{ x: 1 }]);
console.dir('text');
console.log({}, 'after');
setTimeout(() => console.log('read ' + read), 200);
</script>";

/// Элементы с именами `doctype` и `documentElement`. В Chrome они заменяют свойства `document` только в основном мире
/// (`html_document.cc`, `AddNamedItem`), а разметку сбор читает из изолированного.
const NAMED: &str = "<!DOCTYPE html><html lang=en><head><title>named</title></head><body><form name=doctype></form><img name=documentElement><p>kept</p></body></html>";

/// Консоль и ошибка первого скрипта документа; с `/early` страница тут же уходит на такую же.
const EARLY: &str = "<!DOCTYPE html><script>if (location.pathname === '/early') location.href = '/early/next';
function deep(n) { n ? deep(n - 1) : console.log('deep'); }
function said() { console.error('said'); }
function start() { deep(30); said(); throw new Error('early'); }
start();</script>";

fn answer(path: &str) -> (&'static str, &'static str, &'static str) {
    match path {
        "/" | "/two" => ("200 OK", "Content-Type: text/html; charset=utf-8\r\nSet-Cookie: sid=secret; Path=/\r\n", PAGE),
        "/s.css" => ("200 OK", "Content-Type: text/css\r\n", "body{margin:0}"),
        "/app.js" => ("200 OK", "Content-Type: text/javascript\r\n", APP),
        "/api/ok" => ("200 OK", "Content-Type: application/json\r\n", "{\"ok\":true}"),
        "/go" => ("302 Found", "Location: /landed\r\n", ""),
        "/cut" => ("200 OK", "Content-Type: text/html\r\n", CUT),
        "/getters" => ("200 OK", "Content-Type: text/html\r\n", GETTERS),
        "/named" => ("200 OK", "Content-Type: text/html\r\n", NAMED),
        "/loads" => ("200 OK", "Content-Type: text/html\r\n", LOADS),
        "/dirs" => ("200 OK", "Content-Type: text/html\r\n", DIRS),
        "/file" => ("200 OK", "Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=f.bin\r\n", "file body"),
        "/early" | "/early/next" => ("200 OK", "Content-Type: text/html\r\n", EARLY),
        "/away" => ("200 OK", "Content-Type: text/html\r\n", AWAY),
        "/stream" => ("200 OK", "Content-Type: text/html\r\n", EVENTS),
        "/landed" => ("200 OK", "Content-Type: text/plain\r\n", "landed"),
        _ => ("404 Not Found", "Content-Type: text/plain\r\n", "nothing here"),
    }
}

fn server() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            std::thread::spawn(move || serve(s));
        }
    });
    url
}

fn serve(mut s: TcpStream) {
    let mut data = Vec::new();
    let mut b = [0u8; 4096];
    let head = loop {
        if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break String::from_utf8_lossy(&data[..i]).to_string();
        }
        match s.read(&mut b) {
            Ok(n) if n > 0 => data.extend_from_slice(&b[..n]),
            _ => return,
        }
    };
    let length = head.lines().filter_map(|l| l.split_once(':')).find(|(n, _)| n.eq_ignore_ascii_case("content-length"));
    let length: usize = length.map_or(0, |(_, v)| v.trim().parse().unwrap());
    while data.len() < head.len() + 4 + length {
        match s.read(&mut b) {
            Ok(n) if n > 0 => data.extend_from_slice(&b[..n]),
            _ => return,
        }
    }
    if head.starts_with("GET /hang ") {
        // Дальше четырёх байтов тело не идёт: соединение рвёт клиент.
        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 1000\r\n\r\npart");
        let _ = s.read(&mut b);
        return;
    }
    if head.starts_with("GET /events ") {
        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: a\n\n");
        let _ = s.read(&mut b);
        return;
    }
    let (status, headers, body) = answer(head.split(' ').nth(1).unwrap_or(""));
    let _ = write!(s, "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
}

fn untra() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" });
    c.env_remove("UNTRA_PROFILE").stdin(Stdio::null());
    c
}

fn run(args: &[&str]) -> Output {
    untra().args(args).output().unwrap()
}

/// `fetch` страницы до конца её запросов.
fn fetch(url: &str, more: &[&str]) -> Output {
    let mut a = vec!["fetch", url, "--profile", PROFILE, "--allow-private", "--wait-until", "networkidle0"];
    a.extend(more);
    let out = run(&a);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    out
}

fn lines(text: &[u8]) -> Vec<Value> {
    let text = std::str::from_utf8(text).unwrap();
    text.lines().map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}"))).collect()
}

fn file_lines(p: &Path) -> Vec<Value> {
    lines(&std::fs::read(p).unwrap())
}

/// Консоль страницы [`PAGE`]: сообщения, исключение и отклонение, места с 1.
fn check_console(items: &[Value], url: &str) {
    let text = |t: &str| items.iter().find(|v| v["text"] == t).unwrap_or_else(|| panic!("нет «{t}»: {items:#?}"));
    let hello = text("hello 42");
    assert_eq!((&hello["type"], &hello["level"]), (&json!("console"), &json!("log")));
    assert_eq!((&hello["url"], &hello["line"], &hello["column"]), (&json!(format!("{url}/app.js")), &json!(2), &json!(9)));
    assert_eq!(text("careful")["level"], "warning");
    let boom = text("Uncaught Error: late");
    assert_eq!((&boom["type"], &boom["line"], &boom["column"]), (&json!("exception"), &json!(4), &json!(25)));
    assert_eq!(boom["stack"][0]["function"], "boom");
    let lost = text("Uncaught (in promise) TypeError: lost");
    assert_eq!((&lost["type"], &lost["url"], &lost["line"], &lost["column"]), (&json!("unhandledrejection"), &json!(format!("{url}/app.js")), &json!(6), &json!(16)));
    assert_eq!(text("{\"ok\":true}|nothing here|landed")["level"], "info");
    let hellos = items.iter().filter(|v| v["text"] == "hello 42").count();
    assert_eq!(hellos, 1, "каждая запись — один раз");
}

fn find<'a>(items: &'a [Value], url: &str) -> &'a Value {
    items.iter().find(|v| v["type"] == "request" && v["url"] == url).unwrap_or_else(|| panic!("нет {url}: {items:#?}"))
}

/// Журнал сети страницы [`PAGE`] с телами.
fn check_net(items: &[Value], url: &str) {
    let post = find(items, &format!("{url}/api/ok"));
    assert_eq!((&post["method"], &post["request"]["postData"]["text"]), (&json!("POST"), &json!("{\"n\":1}")));
    assert_eq!((&post["response"]["status"], &post["response"]["content"]["text"]), (&json!(200), &json!("{\"ok\":true}")));
    let sent = post["request"]["headers"].as_array().unwrap();
    assert!(sent.iter().any(|h| h["name"].as_str().unwrap().eq_ignore_ascii_case("x-probe") && h["value"] == "p"), "{sent:?}");
    assert!(sent.iter().any(|h| h["name"].as_str().unwrap().eq_ignore_ascii_case("cookie") && h["value"] == "sid=secret"), "{sent:?}");
    let missing = find(items, &format!("{url}/api/missing"));
    assert_eq!((&missing["response"]["status"], &missing["response"]["content"]["text"]), (&json!(404), &json!("nothing here")));
    let (from, to) = (find(items, &format!("{url}/go")), find(items, &format!("{url}/landed")));
    assert_eq!((&from["response"]["status"], &to["redirectFrom"], &from["redirectFrom"]), (&json!(302), &from["id"], &Value::Null));
    assert_eq!(find(items, &format!("{url}/"))["resourceType"], "Document");
    assert_eq!(find(items, &format!("{url}/s.css"))["response"]["content"]["text"], "body{margin:0}");
}

#[test]
fn fetch_writes_the_console() {
    let (url, dir) = (server(), tempfile::tempdir().unwrap());
    let file = dir.path().join("c.ndjson");
    let out = fetch(&url, &["--console-log", file.to_str().unwrap(), "--dump", "text"]);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "rendered by script", "вывод команды прежний");
    check_console(&file_lines(&file), &url);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn fetch_json_has_the_console() {
    let url = server();
    let v = lines(&fetch(&url, &["--json"]).stdout).remove(0);
    check_console(v["console"].as_array().unwrap(), &url);
    let raw = lines(&fetch(&url, &["--json"]).stdout).remove(0);
    assert_eq!(raw["status"], 200);
}

/// Страницам `fetch` журнал сессии передаёт `fullpage.rs`.
#[test]
fn fetch_json_has_the_requests() {
    let url = server();
    let v = lines(&fetch(&url, &["--json"]).stdout).remove(0);
    let list = v["requests"].as_array().unwrap();
    let get = |p: &str| list.iter().find(|r| r["url"] == format!("{url}{p}")).unwrap_or_else(|| panic!("нет {p}: {list:?}"));
    assert_eq!((&get("/")["status"], &get("/")["id"]), (&json!(200), &json!(1)));
    assert_eq!((&get("/api/missing")["status"], &get("/api/missing")["method"]), (&json!(404), &json!("POST")));
    assert_eq!(get("/landed")["redirectFrom"], get("/go")["id"]);
}

/// Страницам `fetch` журнал сессии передаёт `fullpage.rs`.
#[test]
fn fetch_writes_the_net_log_and_the_archive() {
    let (url, dir) = (server(), tempfile::tempdir().unwrap());
    let (net, har) = (dir.path().join("n.ndjson"), dir.path().join("p.har"));
    fetch(&url, &["--net-log", net.to_str().unwrap(), "--net-bodies", "--har", har.to_str().unwrap()]);
    check_net(&file_lines(&net), &url);
    let v: Value = serde_json::from_slice(&std::fs::read(&har).unwrap()).unwrap();
    let entries = v["log"]["entries"].as_array().unwrap();
    let post = entries.iter().find(|e| e["request"]["url"] == format!("{url}/api/ok")).expect("нет POST в архиве");
    assert_eq!((&post["request"]["postData"]["text"], &post["response"]["content"]["text"]), (&json!("{\"n\":1}"), &json!("{\"ok\":true}")));
}

/// Страницам `fetch` журнал сессии передаёт `fullpage.rs`.
#[test]
fn fetch_saves_the_page() {
    let (url, dir) = (server(), tempfile::tempdir().unwrap());
    let to = dir.path().join("page");
    fetch(&url, &["--save-page", to.to_str().unwrap()]);
    check_saved(&to, &url);
}

fn check_saved(to: &Path, url: &str) {
    let read = |n: &str| std::fs::read_to_string(to.join(n)).unwrap();
    assert!(read("document.rendered.html").contains("<div id=\"root\">rendered by script</div>"));
    let m: Value = serde_json::from_str(&read("manifest.json")).unwrap();
    let file = |p: &str| {
        let list = m["resources"].as_array().unwrap();
        let r = list.iter().find(|r| r["url"] == format!("{url}{p}")).unwrap_or_else(|| panic!("нет {p}: {m:#}"));
        r["file"].as_str().unwrap_or_else(|| panic!("{r}")).to_string()
    };
    assert_eq!(read(&file("/s.css")), "body{margin:0}");
    assert_eq!(read(&file("/api/missing")), "nothing here");
    assert_eq!(read("document.original.html"), PAGE);
}

/// Файл с диска: исходный документ — сам файл, журнал сети для этого не нужен.
#[test]
fn run_saves_a_file_document_and_its_console() {
    let dir = tempfile::tempdir().unwrap();
    let source = "<!doctype html><p id=a>x</p><script>a.textContent='y';console.error('from a file');setTimeout(()=>{throw new Error('t')},0)</script>";
    let html = dir.path().join("a.html");
    std::fs::write(&html, source).unwrap();
    let (log, to) = (dir.path().join("c"), dir.path().join("p"));
    let out = run(&["run", html.to_str().unwrap(), "--profile", PROFILE, "--idle-ms", "200", "--console-log", log.to_str().unwrap(), "--save-page", to.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let texts: Vec<_> = file_lines(&log).iter().map(|v| (v["type"].clone(), v["level"].clone(), v["text"].clone())).collect();
    assert_eq!(texts, [(json!("console"), json!("error"), json!("from a file")), (json!("exception"), json!("error"), json!("Uncaught Error: t"))]);
    assert_eq!(std::fs::read_to_string(to.join("document.original.html")).unwrap(), source);
    assert!(std::fs::read_to_string(to.join("document.rendered.html")).unwrap().contains("<p id=\"a\">y</p>"));
}

#[test]
fn run_streams_the_console_to_stdout() {
    let url = server();
    let out = run(&["run", &url, "--profile", PROFILE, "--allow-private", "--console-log", "-"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    check_console(&lines(&out.stdout), &url);
}

#[test]
fn run_writes_the_net_log_and_saves_the_page() {
    let (url, dir) = (server(), tempfile::tempdir().unwrap());
    let (net, to) = (dir.path().join("n"), dir.path().join("p"));
    let out = run(&["run", &url, "--profile", PROFILE, "--allow-private", "--net-log", net.to_str().unwrap(), "--net-bodies", "--save-page", to.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    check_net(&file_lines(&net), &url);
    check_saved(&to, &url);
}

/// Первый скрипт документа уже пишется со стеком: у `fetch`, `run` и у страницы, на которую ушла прежняя.
#[test]
fn the_first_script_keeps_its_stack() {
    let (url, dir) = (server(), tempfile::tempdir().unwrap());
    let path = |n: &str| dir.path().join(n).to_str().unwrap().to_string();
    let early = format!("{url}/early");
    let check = |items: &[Value], pages: usize| {
        let seen: Vec<(&str, Vec<&str>)> = items
            .iter()
            // Значка у сервера нет: его 404 — запись браузера, а не скрипта, и приходит когда придёт.
            .filter(|v| v["url"] != format!("{url}/favicon.ico"))
            .map(|v| (v["text"].as_str().unwrap(), v["stack"].as_array().unwrap().iter().map(|f| f["function"].as_str().unwrap()).collect()))
            .collect();
        let page = [("deep", vec!["deep"; 10]), ("said", vec!["said", "start", ""]), ("Uncaught Error: early", vec!["start", ""])];
        assert_eq!(seen, vec![page; pages].concat());
    };
    fetch(&early, &["--console-log", &path("f")]);
    check(&file_lines(&dir.path().join("f")), 2);
    check(lines(&fetch(&early, &["--json"]).stdout)[0]["console"].as_array().unwrap(), 2);
    std::fs::write(path("a.html"), EARLY).unwrap();
    for (from, net, pages) in [(early.clone(), &["--allow-private"][..], 2), (path("a.html"), &[][..], 1)] {
        let out = run(&[&["run", &from, "--profile", PROFILE, "--console-log", "-"][..], net].concat());
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        check(&lines(&out.stdout), pages);
    }
}

/// Список адресов: у каждого свой сеанс с номерами запросов с 1, у строк консоли — тот же номер сеанса.
#[test]
fn a_list_has_a_session_per_address() {
    let (url, dir) = (server(), tempfile::tempdir().unwrap());
    let path = |n: &str| dir.path().join(n).to_str().unwrap().to_string();
    std::fs::write(path("list"), format!("{url}/\n{url}/two\n")).unwrap();
    let more = ["--wait-until", "networkidle0", "--concurrency", "1", "--net-log", &path("n"), "--console-log", &path("c"), "--har", &path("h")];
    let out = run(&[&["fetch", "--file", &path("list"), "--profile", PROFILE, "--allow-private"][..], &more].concat());
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let (net, console) = (file_lines(&dir.path().join("n")), file_lines(&dir.path().join("c")));
    for (session, first) in [(1, format!("{url}/")), (2, format!("{url}/two"))] {
        let of = |v: &[Value]| v.iter().filter(|v| v["session"] == session).cloned().collect::<Vec<_>>();
        let (net, console) = (of(&net), of(&console));
        assert_eq!(net.iter().find(|v| v["id"] == 1).unwrap()["url"], first);
        assert_eq!(console.iter().filter(|v| v["text"] == "hello 42").count(), 1, "{session}: {console:?}");
    }
    let har: Value = serde_json::from_slice(&std::fs::read(dir.path().join("h")).unwrap()).unwrap();
    assert_eq!(har["log"]["pages"].as_array().unwrap().len(), 2);
}

/// Страница ушла сама (`location.href`): в журнале, архиве и консоли — оба документа.
#[test]
fn both_documents_of_a_page_that_leaves_are_collected() {
    let url = server();
    let away = format!("{url}/away");
    let dir = tempfile::tempdir().unwrap();
    let path = |n: &str| dir.path().join(n).to_str().unwrap().to_string();
    let more = ["--net-log", &path("n"), "--net-bodies", "--har", &path("h"), "--console-log", &path("c")];
    let out = run(&[&["run", &away, "--profile", PROFILE, "--allow-private"][..], &more].concat());
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let net = file_lines(&dir.path().join("n"));
    check_net(&net, &url);
    let (first, second) = (find(&net, &away), find(&net, &format!("{url}/")));
    assert_eq!((&first["resourceType"], &first["response"]["content"]["text"]), (&json!("Document"), &json!(AWAY)));
    assert_ne!(first["document"], second["document"]);
    let har: Value = serde_json::from_slice(&std::fs::read(dir.path().join("h")).unwrap()).unwrap();
    let titles: Vec<_> = har["log"]["pages"].as_array().unwrap().iter().map(|p| p["title"].as_str().unwrap()).collect();
    assert_eq!(titles, [away.as_str(), &format!("{url}/")]);
    let console = file_lines(&dir.path().join("c"));
    assert_eq!(console[0]["text"], "leaving");
    check_console(&console, &url);
}

/// `fetch` идёт за страницей: сама она ушла или по слову `--eval`, собраны оба документа, а на диске — последний.
#[test]
fn fetch_collects_both_documents_of_a_page_that_leaves() {
    let url = server();
    let (away, last) = (format!("{url}/away"), format!("{url}/"));
    for (from, more) in [(&away, &[][..]), (&format!("{url}/dirs"), &["--eval", "location.href = '/'; 1"][..])] {
        let dir = tempfile::tempdir().unwrap();
        let path = |n: &str| dir.path().join(n).to_str().unwrap().to_string();
        let files = ["--net-log", &path("n"), "--net-bodies", "--har", &path("h"), "--console-log", &path("c"), "--save-page", &path("s")];
        fetch(from, &[more, &files].concat());
        let net = file_lines(&dir.path().join("n"));
        check_net(&net, &url);
        assert_ne!(find(&net, from)["document"], find(&net, &last)["document"]);
        let har: Value = serde_json::from_slice(&std::fs::read(dir.path().join("h")).unwrap()).unwrap();
        let titles: Vec<_> = har["log"]["pages"].as_array().unwrap().iter().map(|p| p["title"].as_str().unwrap()).collect();
        assert_eq!(titles, [from.as_str(), &last]);
        let console = file_lines(&dir.path().join("c"));
        let at = |t: &str| {
            let all: Vec<_> = (0..console.len()).filter(|&i| console[i]["text"] == t).collect();
            assert_eq!(all.len(), 1, "«{t}»: {console:#?}");
            all[0]
        };
        assert!(at(if from == &away { "leaving" } else { "text" }) < at("hello 42"));
        check_saved(&dir.path().join("s"), &url);
    }
}

/// Страница начала загрузку файла и осталась: запрос файла собран, страница и её консоль — на месте.
#[test]
fn a_started_download_is_collected() {
    let (url, dir) = (server(), tempfile::tempdir().unwrap());
    let path = |n: &str| dir.path().join(n).to_str().unwrap().to_string();
    let out = fetch(&format!("{url}/loads"), &["--net-log", &path("n"), "--har", &path("h"), "--console-log", &path("c"), "--dump", "text"]);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "still here");
    assert!(String::from_utf8_lossy(&out.stderr).contains("it started a download"), "{}", String::from_utf8_lossy(&out.stderr));
    let file = format!("{url}/file");
    let net = file_lines(&dir.path().join("n"));
    assert_eq!(find(&net, &file)["response"]["status"], 200);
    let har: Value = serde_json::from_slice(&std::fs::read(dir.path().join("h")).unwrap()).unwrap();
    assert!(har["log"]["entries"].as_array().unwrap().iter().any(|e| e["request"]["url"] == file.as_str()));
    let console = file_lines(&dir.path().join("c"));
    assert_eq!(console.iter().map(|v| &v["text"]).collect::<Vec<_>>(), ["asks"]);
}

/// Именованные элементы страницы не подменяют разметку, которую сохраняет сбор.
#[test]
fn named_elements_do_not_replace_the_saved_markup() {
    let (url, dir) = (format!("{}/named", server()), tempfile::tempdir().unwrap());
    for cmd in ["fetch", "run"] {
        let to = dir.path().join(cmd);
        let out = run(&[cmd, &url, "--profile", PROFILE, "--allow-private", "--save-page", to.to_str().unwrap()]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let html = std::fs::read_to_string(to.join("document.rendered.html")).unwrap();
        let want = NAMED.replace("<html lang=en>", "<html lang=\"en\">").replace("name=doctype", "name=\"doctype\"").replace("name=documentElement", "name=\"documentElement\"");
        assert_eq!(html, want, "{cmd}");
    }
}

/// Записи задач, исполненных после `--eval`, не теряются, когда `fetch` затем выходит с ошибкой.
#[test]
fn tasks_after_eval_are_collected_when_fetch_fails() {
    let (url, dir) = (format!("{}/dirs", server()), tempfile::tempdir().unwrap());
    let (file, shot) = (dir.path().join("c"), dir.path().join("none/shot.png"));
    let load = ["fetch", &url, "--profile", PROFILE, "--allow-private", "--wait-until", "networkidle0", "--console-log", file.to_str().unwrap()];
    let task = "setTimeout(() => console.log('task'), 0); 1";
    let leaves = "setTimeout(() => { console.log('task'); location.href = 'http://127.0.0.1:1/'; }, 0); 1";
    for more in [&["--eval", task, "--screenshot", shot.to_str().unwrap()][..], &["--eval", leaves]] {
        let out = run(&[&load[..], more].concat());
        assert!(!out.status.success(), "{more:?}");
        let items = file_lines(&file);
        assert_eq!(items.iter().filter(|v| v["text"] == "task").count(), 1, "{more:?}: {} {items:#?}", String::from_utf8_lossy(&out.stderr));
    }
}

/// `console.dir` и `console.table` — описание объекта, как в DevTools, а не `[object Object]`; сам объект не читается.
#[test]
fn objects_of_dir_and_table_are_described() {
    let (url, dir) = (format!("{}/dirs", server()), tempfile::tempdir().unwrap());
    let file = dir.path().join("c");
    let log = ["--console-log", file.to_str().unwrap()];
    for run_it in [false, true] {
        if run_it {
            let out = run(&[&["run", &url, "--profile", PROFILE, "--allow-private"][..], &log].concat());
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        } else {
            fetch(&url, &log);
        }
        let items = file_lines(&file);
        let got: Vec<_> = items.iter().map(|v| (v["level"].as_str().unwrap(), v["text"].as_str().unwrap())).collect();
        assert_eq!(got, [("dir", "Object"), ("dir", "Array(1)"), ("table", "Array(1)"), ("dir", "text"), ("log", "[object Object] after"), ("log", "read 0")], "run: {run_it}");
    }
}

/// Загрузка, прерванная страницей посреди тела: пришедшие байты посчитаны и показаны.
#[test]
fn an_aborted_body_counts_its_bytes() {
    let (url, dir) = (server(), tempfile::tempdir().unwrap());
    let net = dir.path().join("n");
    let out = run(&["run", &format!("{url}/cut"), "--idle-ms", "20000", "--profile", PROFILE, "--allow-private", "--net-log", net.to_str().unwrap(), "--net-bodies"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let items = file_lines(&net);
    let (page, cut) = (find(&items, &format!("{url}/cut")), find(&items, &format!("{url}/hang")));
    assert_eq!((&cut["error"], &cut["response"]["status"]), (&json!("net::ERR_ABORTED"), &json!(200)));
    assert_eq!((&cut["encodedSize"], &cut["decodedSize"], &cut["response"]["content"]["text"]), (&json!(4), &json!(4), &json!("part")));
    assert!(page["document"].is_u64() && cut["document"] == page["document"], "{page} {cut}");
}

/// У потока событий, который закрыла страница, — тоже байты с провода.
#[test]
fn a_closed_event_stream_counts_its_bytes() {
    let (url, dir) = (server(), tempfile::tempdir().unwrap());
    let net = dir.path().join("n");
    let out = run(&["run", &format!("{url}/stream"), "--idle-ms", "20000", "--profile", PROFILE, "--allow-private", "--net-log", net.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let items = file_lines(&net);
    let events = find(&items, &format!("{url}/events"));
    assert_eq!((&events["resourceType"], &events["encodedSize"], &events["decodedSize"]), (&json!("EventSource"), &json!(9), &json!(9)), "{events}");
}

/// Чтение исключений не исполняет JS страницы: геттеры не вызваны ни со сбором, ни без него.
#[test]
fn reading_exceptions_runs_no_page_code() {
    let (url, dir) = (format!("{}/getters", server()), tempfile::tempdir().unwrap());
    let file = dir.path().join("c.ndjson");
    let log = ["--console-log", file.to_str().unwrap()];
    let dump = ["--dump", "text", "--selector", "#done"];
    let text = |out: Output| String::from_utf8(out.stdout).unwrap().trim().to_string();
    let thrown = |items: &[Value]| items.iter().filter(|v| v["type"] != "console").count();

    let alone = text(fetch(&url, &dump));
    assert_eq!(alone, "error 0 plain 0", "без сбора");
    assert_eq!(text(fetch(&url, &[&dump[..], &log].concat())), alone, "--console-log");
    assert_eq!(thrown(&file_lines(&file)), 8);
    let v = lines(&fetch(&url, &[&dump[..], &["--json"]].concat()).stdout).remove(0);
    assert_eq!(v["dump"].as_str().unwrap().trim(), alone, "--json");
    assert_eq!(thrown(v["console"].as_array().unwrap()), 8);

    let out = run(&[&["run", &url, "--profile", PROFILE, "--allow-private"][..], &log].concat());
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let items = file_lines(&file);
    assert_eq!(thrown(&items), 8);
    assert!(items.iter().any(|v| v["text"] == alone.as_str()), "run: {items:#?}");
}

#[test]
fn contradictions_are_usage_errors() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("f");
    let f = f.to_str().unwrap();
    for args in [
        &["fetch", "http://h/", "--net-bodies"][..],
        &["fetch", "http://h/", "--net-log", f, "--no-js"],
        &["fetch", "http://h/", "--net-log", "-"],
        &["fetch", "http://h/", "--net-log", f, "--har", f],
        &["fetch", "http://h/", "--har", f, "-o", f],
        &["fetch", "--file", f, "--save-page", f],
        &["run", "http://h/", "--console-log", "-", "--eval", "1"],
        &["run", "http://h/", "--har"],
        &["run", "http://h/", "--har", "-"],
        &["run", f, "--net-log", f],
        &["fetch", "--file", f, "--har", f],
    ] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
    assert!(!Path::new(f).exists(), "отказ файлов не оставляет");
}
