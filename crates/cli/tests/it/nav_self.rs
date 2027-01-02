//! Переход, который страница начала сама (скрипт, таймер): `untra fetch --eval` печатает новый документ, а страница
//! `untra mcp` уходит без вызовов инструментов. Там же — значение `undefined` у `--eval`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::mcp_pages::{Mcp, PROFILE, fallback_fonts};

const START: &str = "<!DOCTYPE html><title>start</title><p>old</p><a id=a href='/N?a'>go</a><button id=b>b</button>\
    <form id=g action=/N><input name=q value=1><button id=gs>s</button></form>\
    <form id=p action=/N method=post><input name=q value=2><button id=ps>s</button></form>";

/// Работа на потом: ни таймера, ни ответа ждать не надо.
const BUSY: &str = "<!DOCTYPE html><title>busy</title><p>old</p>\
    <script>onload = () => { setTimeout(() => { location.href = '/N?late' }, 60000); fetch('/hold').then(() => { location.href = '/N?answer' }) }</script>";

/// Столько сервер молчит на `/hold` и водит по кругу; дальше — документ `NEW`: кто дождался, у того он в выводе.
const ENOUGH: Duration = Duration::from_secs(25);

/// Скрипт, занимающий поток страницы на `$1` мс.
const SPIN: &str = "const spin = ms => { const end = Date.now() + ms; while (Date.now() < end); };";

/// Запись журнала: `/hang` ответил.
const ANSWERED: &str = "answered";

type Log = Arc<Mutex<Vec<String>>>;

/// Сервер на 127.0.0.1; в журнале — запросы документов `метод путь тело`. `/hang` молчит минуту.
fn site() -> (String, Log) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let log = Log::default();
    let seen = log.clone();
    let start = Instant::now();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let log = seen.clone();
            std::thread::spawn(move || {
                let (mut data, mut b) = (Vec::new(), [0u8; 1024]);
                let (head, body) = loop {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                    let text = String::from_utf8_lossy(&data).to_string();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let len = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse().ok()));
                    if body.len() >= len.unwrap_or(0) {
                        break (head.to_string(), body.to_string());
                    }
                };
                let mut first = head.split(' ');
                let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
                let line = format!("{method} {path} {body}").trim_end().to_string();
                let page = match path.split('?').next().unwrap_or("") {
                    "/favicon.ico" => return,
                    "/" => START.to_string(),
                    "/busy" => BUSY.to_string(),
                    "/late" => format!("{START}<script>setTimeout(() => {{ location.href = '/N?late' }}, 300)</script>"),
                    "/chain" => "<!DOCTYPE html><title>chain</title><script>location.href = '/N?end'</script>".to_string(),
                    "/ping" | "/pong" | "/loop" if start.elapsed() > ENOUGH => "<!DOCTYPE html><title>new</title><p>NEW end</p>".to_string(),
                    "/ping" => "<!DOCTYPE html><title>a</title><script>location.href = '/pong'</script>".to_string(),
                    "/pong" => "<!DOCTYPE html><title>b</title><script>location.href = '/ping'</script>".to_string(),
                    "/save" => "<!DOCTYPE html><title>save</title><p>old</p><script>location.href = '/file'</script>".to_string(),
                    "/mail" => "<!DOCTYPE html><title>mail</title><p>old</p><script>location.href = 'mailto:a@example.com'</script>".to_string(),
                    "/gone" => "<!DOCTYPE html><title>c</title><script>location.href = 'http://127.0.0.1:1/x'</script>".to_string(),
                    "/loop" => "<!DOCTYPE html><title>loop</title><script>location.href = '/loop?' + (Number(location.search.slice(1)) + 1)</script>".to_string(),
                    _ => format!("<!DOCTYPE html><title>new</title><p>NEW {line}</p><a id=a href='/pressed'>next</a>"),
                };
                log.lock().unwrap().push(line);
                if path == "/hold" {
                    std::thread::sleep(ENOUGH);
                }
                let answer = match path {
                    "/hang" => {
                        std::thread::sleep(Duration::from_secs(60));
                        log.lock().unwrap().push(ANSWERED.to_string());
                        format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n{page}")
                    }
                    "/tofile" => "HTTP/1.1 302 Found\r\nLocation: file:///etc/hostname\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                    "/204" => "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_string(),
                    "/csv" => "HTTP/1.1 200 OK\r\nContent-Type: text/csv\r\nContent-Length: 3\r\nConnection: close\r\n\r\na,b".to_string(),
                    "/file" => "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"a.bin\"\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc".to_string(),
                    _ => format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len()),
                };
                let _ = s.write_all(answer.as_bytes());
            });
        }
    });
    (base, log)
}

/// Запросы, кроме первого документа.
fn after(log: &Log) -> Vec<String> {
    log.lock().unwrap().iter().skip(1).cloned().collect()
}

/// Адрес, где никто не слушает.
fn closed() -> String {
    format!("http://{}/x", TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap())
}

fn fetch(url: &str, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .env_remove("UNTRA_PROFILE")
        .envs(fallback_fonts())
        .args(["fetch", url, "--allow-private", "--profile", PROFILE])
        .args(extra)
        .output()
        .unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn read(url: &str, extra: &[&str]) -> Value {
    let out = fetch(url, &[&["--json", "--dump", "text"], extra].concat());
    assert!(out.status.success(), "{extra:?}: {}", stderr(&out));
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Способ начать переход → запрос, который он даёт.
const WAYS: [(&str, &str); 6] = [
    ("document.getElementById('a').click(); 1", "GET /N?a"),
    ("document.getElementById('gs').click(); 1", "GET /N?q=1"),
    ("document.getElementById('g').submit(); 1", "GET /N?q=1"),
    ("document.getElementById('ps').click(); 1", "POST /N q=2"),
    ("location.href = '/N?l'; 1", "GET /N?l"),
    ("setTimeout(() => { location.href = '/N?t' }, 0); 1", "GET /N?t"),
];

#[test]
fn fetch_eval_goes_where_the_script_went() {
    for (js, request) in WAYS {
        let (base, log) = site();
        let v = read(&format!("{base}/"), &["--eval", js]);
        assert_eq!(after(&log), [request], "{js}");
        assert_eq!(v["eval"], 1, "{js}");
        assert_eq!(v["url"], format!("{base}{}", request.split(' ').nth(1).unwrap()), "{js}");
        assert!(v["dump"].as_str().unwrap().contains(&format!("NEW {request}")), "{js}: {v}");
    }
}

#[test]
fn fetch_eval_follows_a_chain_and_reads_the_last_document() {
    let (base, log) = site();
    let v = read(&format!("{base}/"), &["--selector", "p", "--eval", "location.href = '/chain'; 1"]);
    assert_eq!(after(&log), ["GET /chain", "GET /N?end"]);
    assert!(v["dump"].as_str().unwrap().contains("NEW GET /N?end"), "{v}");
    let out = fetch(&format!("{base}/"), &["--dump", "original", "--eval", "location.href = '/chain'; 1"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("<p>NEW GET /N?end</p>"), "{out:?}");
}

#[test]
fn fetch_eval_stays_on_a_response_without_a_document() {
    let (base, log) = site();
    let v = read(&format!("{base}/"), &["--eval", "location.href = '/204'; 1"]);
    assert_eq!(after(&log), ["GET /204"]);
    assert!(v["dump"].as_str().unwrap().contains("old"), "{v}");
}

#[test]
fn fetch_eval_names_the_address_and_the_reason_of_a_failed_navigation() {
    let (base, _) = site();
    let gone = closed();
    let out = fetch(&format!("{base}/"), &["--eval", &format!("location.href = '{gone}'; 1")]);
    assert_eq!((out.status.code(), out.stdout.len()), (Some(1), 0), "{out:?}");
    assert!(stderr(&out).contains(&format!("the page went to {gone}: ")), "{}", stderr(&out));
    for (path, asked) in [("/hold", "GET /hold"), ("/loop?0", "GET /loop?1")] {
        let (base, _, out, ms) = expired(asked, |_| ("/", format!("location.href = '{path}'; 1")));
        assert_eq!((out.status.code(), out.stdout.len()), (Some(1), 0), "{path}: {out:?}");
        let e = stderr(&out);
        assert!(e.contains(&format!("the page went to {base}{}", &path[..5])) && e.contains(&format!("timed out after {ms} ms")), "{path}: {e}");
    }
}

/// `fetch` со сроком, который кончается после запроса `asked`: на занятой машине первая загрузка съедает короткий срок, и
/// попытка повторяется с большим. `page` по сроку в мс даёт путь и `--eval`. Итог: сайт, запросы, вывод, срок.
fn expired(asked: &str, page: impl Fn(u64) -> (&'static str, String)) -> (String, Vec<String>, Output, u64) {
    for s in [2, 4, 8, 16] {
        let (base, log) = site();
        let (path, eval) = page(s * 1000);
        let out = fetch(&format!("{base}{path}"), &["--timeout", &s.to_string(), "--eval", &eval]);
        let log = after(&log);
        if log.iter().any(|l| l == asked) {
            return (base, log, out, s * 1000);
        }
    }
    panic!("{asked}: запроса не было");
}

/// Срок вышел, пока шёл `--eval`: новый запрос не уходит, а несделанное названо.
#[test]
fn fetch_eval_starts_no_navigation_after_the_timeout() {
    let late = |js: &str, ms: u64| format!("{SPIN} const x = new XMLHttpRequest(); x.open('GET', '/mark', false); x.send(); {js}; spin({ms}); 1");
    let (base, log, out, ms) = expired("GET /mark", |ms| ("/", late("location.href = '/N?x'", ms)));
    assert_eq!(log, ["GET /mark"]);
    assert_eq!((out.status.code(), out.stdout.len()), (Some(1), 0), "{out:?}");
    assert!(stderr(&out).contains(&format!("the page went to {base}/N?x: timed out after {ms} ms")), "{}", stderr(&out));
    let (_, log, out, _) = expired("GET /mark", |ms| ("/", late("document.getElementById('p').submit()", ms)));
    assert_eq!(log, ["GET /mark"]);
    assert_eq!((out.status.code(), out.stdout.as_slice()), (Some(0), b"1\n".as_slice()), "{out:?}");
    assert!(stderr(&out).contains("may be missing"), "{}", stderr(&out));
}

/// Задачи ставят друг друга без конца.
const ROUND: &str = "const r = new MessageChannel(); r.port1.onmessage = () => r.port2.postMessage(0); r.port2.postMessage(0);";

/// Переход, готовый к концу `--eval`, исполняется, что бы ни стояло перед ним и рядом.
#[test]
fn fetch_eval_runs_the_ready_tasks_to_the_navigation() {
    let port = "const c = new MessageChannel(); c.port1.onmessage = () => spin(200); c.port2.postMessage(0);";
    let submit = "document.getElementById('g').submit()";
    let go = "setTimeout(() => { spin(20); location.href = '/N?t' }, 0)";
    for (path, js, request) in [
        ("/", format!("{port} {submit}"), "GET /N?q=1"),
        ("/", format!("window.open('/pop'); {submit}"), "GET /N?q=1"),
        ("/", format!("Object.assign(document.createElement('a'), {{href: '/pop', target: '_blank'}}).click(); {submit}"), "GET /N?q=1"),
        ("/", format!("{ROUND} {submit}"), "GET /N?q=1"),
        ("/", format!("{ROUND} Promise.resolve().then(() => {{ {port} {submit} }})"), "GET /N?q=1"),
        ("/", format!("{ROUND} {go}"), "GET /N?t"),
        ("/busy", go.to_string(), "GET /N?t"),
    ] {
        let (base, log) = site();
        let v = read(&format!("{base}{path}"), &["--eval", &format!("{SPIN} {js}; 1")]);
        let log: Vec<_> = after(&log).into_iter().filter(|l| l != "GET /hold").collect();
        assert_eq!(log, [request], "{js}");
        assert!(v["dump"].as_str().unwrap().contains(&format!("NEW {request}")), "{js}: {v}");
    }
}

/// Бесконечная череда готовых задач до срока не держит: иначе было бы предупреждение о нём.
#[test]
fn fetch_eval_does_not_follow_an_endless_row_of_tasks() {
    let (base, log) = site();
    let v = read(&format!("{base}/"), &["--eval", &format!("{ROUND} 1")]);
    assert!(v["dump"].as_str().unwrap().contains("old") && after(&log).is_empty(), "{v}");
    assert_eq!((&v["eval"], &v["warnings"]), (&json!(1), &Value::Null), "{v}");
}

/// Элемент найден до `--eval`: в документе, куда увёл скрипт, его не ждут.
#[test]
fn fetch_eval_does_not_look_for_the_selector_in_the_next_document() {
    let (base, log) = site();
    let v = read(&format!("{base}/"), &["--selector", "#g", "--eval", "document.querySelector('#g').submit(); 1"]);
    assert_eq!((after(&log), &v["eval"]), (vec!["GET /N?q=1".to_string()], &json!(1)));
    assert!(v["dump"].as_str().unwrap().contains("NEW GET /N?q=1"), "{v}");
    assert!(v["warnings"][0].as_str().unwrap().contains("--selector #g"), "{v}");
}

/// Промис, который не завершится: переход исполняется; без него — прежняя ошибка.
#[test]
fn fetch_eval_goes_on_from_a_promise_that_never_settles() {
    let (base, log) = site();
    let v = read(&format!("{base}/"), &["--eval", "location.href = '/N?x'; new Promise(() => {})"]);
    assert_eq!((after(&log), &v["eval"]), (vec!["GET /N?x".to_string()], &Value::Null));
    assert!(v["dump"].as_str().unwrap().contains("NEW GET /N?x"), "{v}");
    assert!(v["warnings"][0].as_str().unwrap().contains("Promise was not settled"), "{v}");
    for js in ["location.href = '/204'; new Promise(() => {})", "new Promise(() => {})"] {
        let out = fetch(&format!("{base}/"), &["--eval", js]);
        assert_eq!((out.status.code(), out.stdout.len()), (Some(1), 0), "{js}: {out:?}");
        assert!(stderr(&out).contains("--eval: Promise was not settled"), "{js}: {}", stderr(&out));
    }
    // Исключение — ошибка скрипта, а не ожидание перехода.
    let out = fetch(&format!("{base}/"), &["--eval", "location.href = '/N?no'; throw new Error('boom')"]);
    assert_eq!((out.status.code(), log.lock().unwrap().iter().any(|l| l == "GET /N?no")), (Some(1), false), "{out:?}");
    assert!(stderr(&out).contains("boom"), "{}", stderr(&out));
}

/// Адрес для другой программы (`mailto:`) страницу не меняет, как и в Chrome.
#[test]
fn fetch_stays_on_the_page_that_opens_another_program() {
    for url in ["mailto:a@example.com", "tel:123", "foo:bar"] {
        let (base, log) = site();
        let v = read(&format!("{base}/"), &["--eval", &format!("location.href = '{url}'; 1")]);
        assert_eq!((after(&log).len(), &v["eval"]), (0, &json!(1)), "{url}");
        assert!(v["dump"].as_str().unwrap().contains("old"), "{v}");
        assert!(v["warnings"][0].as_str().unwrap().contains(url), "{v}");
    }
    let (base, _) = site();
    let v = read(&format!("{base}/mail"), &["--eval", "location.href = 'mailto:a@example.com'; 1"]);
    assert!(v["dump"].as_str().unwrap().contains("old"), "{v}");
    assert_eq!(v["warnings"].as_array().unwrap().len(), 1, "{v}");
    // Сайт перенаправляет на файл: это отказ (в Chrome — страница ошибки).
    let out = fetch(&format!("{base}/"), &["--eval", "location.href = '/tofile'; 1"]);
    assert_eq!((out.status.code(), out.stdout.len()), (Some(1), 0), "{out:?}");
}

/// Чужой источник — тот же путь; логин и пароль адреса не печатаются.
#[test]
fn fetch_eval_goes_to_another_origin_and_hides_the_password() {
    let ((base, log), (other, there)) = (site(), site());
    let with = other.replace("//", "//user:secret@");
    let v = read(&format!("{base}/"), &["--eval", &format!("location.href = '{with}/N?far'; 1")]);
    assert_eq!((after(&log).len(), there.lock().unwrap().as_slice()), (0, ["GET /N?far".to_string()].as_slice()));
    assert!(v["dump"].as_str().unwrap().contains("NEW GET /N?far") && !v["warnings"].to_string().contains("secret"), "{v}");
    let gone = closed().replace("//", "//user:secret@");
    for url in [format!("{with}/csv"), format!("{with}/file"), gone] {
        let out = fetch(&format!("{base}/"), &["--eval", &format!("location.href = '{url}'; 1")]);
        let e = stderr(&out);
        let shown = url.replace("user:secret@", "");
        assert!(e.contains(&shown) && !e.contains("secret"), "{url}: {e}");
    }
}

/// Без `--eval`: страница, которая уходит сама, — вывод с документа, где она остановилась.
#[test]
fn fetch_goes_where_the_page_goes_by_itself() {
    let (base, log) = site();
    let v = read(&format!("{base}/chain"), &[]);
    assert_eq!(after(&log), ["GET /N?end"]);
    assert_eq!(v["url"], format!("{base}/N?end"));
    assert!(v["dump"].as_str().unwrap().contains("NEW GET /N?end"), "{v}");
    // Просьба после `load`, пока команда ждёт элемент нового документа.
    let (base, log) = site();
    let v = read(&format!("{base}/late"), &["--selector", "a[href='/pressed']"]);
    assert_eq!(after(&log), ["GET /N?late"]);
    assert_eq!(v["url"], format!("{base}/N?late"));
    // Ожидание кончилось раньше просьбы: страница прежняя, лишнего ожидания нет.
    let (base, log) = site();
    let v = read(&format!("{base}/busy"), &[]);
    assert!(v["dump"].as_str().unwrap().contains("old") && !after(&log).iter().any(|l| l.contains("/N")), "{v}");
}

/// Загрузка файла страницу не меняет (съёмка Chrome 157): вывод — с неё, о файле — предупреждение.
#[test]
fn fetch_stays_on_the_page_that_starts_a_download() {
    for (path, eval) in [("/", "location.href = '/file'; 1"), ("/save", "1")] {
        let (base, log) = site();
        let v = read(&format!("{base}{path}"), &["--eval", eval]);
        assert_eq!(after(&log), ["GET /file"], "{path}");
        assert_eq!((&v["eval"], &v["url"]), (&json!(1), &json!(format!("{base}{path}"))), "{v}");
        assert!(v["dump"].as_str().unwrap().contains("old"), "{v}");
        let w = v["warnings"][0].as_str().unwrap();
        assert!(w.contains(&format!("started a download: {base}/file: not a page")) && w.contains("'a.bin'"), "{w}");
    }
    // Прежней страницы уже нет (`gate.rs`): отказ с адресом, а не вывод пустого.
    let (base, _) = site();
    let out = fetch(&format!("{base}/"), &["--eval", "location.href = '/csv'; 1"]);
    assert_eq!((out.status.code(), out.stdout.len()), (Some(1), 0), "{out:?}");
    assert!(stderr(&out).contains(&format!("the page went to {base}/csv: ")), "{}", stderr(&out));
}

/// Круг A→B→A и отказ сети: общий срок, адрес и причина.
#[test]
fn fetch_bounds_a_page_that_never_stops_going() {
    let (base, log, out, ms) = expired("GET /ping", |_| ("/ping", "1".to_string()));
    assert_eq!((out.status.code(), out.stdout.len()), (Some(1), 0), "{out:?}");
    let e = stderr(&out);
    assert!(e.contains(&format!("the page went to {base}/p")) && e.contains(&format!("timed out after {ms} ms")), "{e}");
    assert!(log.starts_with(&["GET /pong".into(), "GET /ping".into()]), "{log:?}");
    let out = fetch(&format!("{base}/gone"), &[]);
    assert_eq!((out.status.code(), out.stdout.len()), (Some(1), 0), "{out:?}");
    assert!(stderr(&out).contains("the page went to http://127.0.0.1:1/x: "), "{}", stderr(&out));
}

#[test]
fn fetch_eval_waits_for_nothing_when_the_page_stays() {
    // Дождавшийся таймера или ответа ушёл бы на `/N`.
    let (base, log) = site();
    let v = read(&format!("{base}/busy"), &["--eval", "1"]);
    assert!(v["dump"].as_str().unwrap().contains("old"), "{v}");
    assert!(!after(&log).iter().any(|l| l.contains("/N")), "{:?}", after(&log));
}

#[test]
fn fetch_eval_prints_undefined_as_null() {
    let (base, log) = site();
    let url = format!("{base}/");
    for (js, value) in [
        ("undefined", "null\n"),
        ("document.getElementById('b').remove()", "null\n"),
        ("Promise.resolve()", "null\n"),
        ("'undefined'", "\"undefined\"\n"),
    ] {
        let out = fetch(&url, &["--eval", js]);
        assert_eq!((out.status.code(), String::from_utf8_lossy(&out.stdout).as_ref()), (Some(0), value), "{js}: {}", stderr(&out));
    }
    for (js, kind) in [("(() => 1)", "(function)"), ("Symbol()", "(symbol)"), ("{ const a = {}; a.a = a; a }", "(object ")] {
        let out = fetch(&url, &["--eval", js]);
        assert_eq!((out.status.code(), out.stdout.len()), (Some(1), 0), "{js}: {out:?}");
        assert!(stderr(&out).contains(&format!("not JSON-serializable {kind}")), "{js}: {}", stderr(&out));
    }
    // Щелчок по ссылке: значения нет, переход есть.
    log.lock().unwrap().clear();
    let v = read(&url, &["--eval", "document.getElementById('a').click()"]);
    assert_eq!((&v["eval"], after(&log)), (&Value::Null, vec!["GET /N?a".to_string()]));
    assert!(v["dump"].as_str().unwrap().contains("NEW GET /N?a"), "{v}");
}

fn ok(m: &mut Mcp, tool: &str, args: Value) -> String {
    let (err, text, _) = m.call(tool, args);
    assert!(!err, "{tool}: {text}");
    text
}

fn eval(m: &mut Mcp, js: &str) -> String {
    ok(m, "evaluate", json!({"expression": js}))
}

/// Номер ссылки «go» в снимке.
fn link_ref(snapshot: &str) -> u32 {
    let tail = snapshot.split_once("[go](").and_then(|(_, t)| t.split_once("[ref=")).unwrap_or_else(|| panic!("{snapshot}")).1;
    tail.split(']').next().unwrap().parse().unwrap()
}

/// Запрос `line` приходит без вызовов инструментов.
fn arrives(log: &Log, line: &str) {
    let end = Instant::now() + Duration::from_secs(20);
    while !log.lock().unwrap().iter().any(|l| l == line) {
        assert!(Instant::now() < end, "{line}: {:?}", log.lock().unwrap());
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn mcp_goes_without_calls(engine: &str) {
    let (base, log) = site();
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    let timer = ("setTimeout(() => { location.href = '/N?t2' }, 300); 1", "GET /N?t2");
    for (js, request) in WAYS.into_iter().chain([timer]) {
        ok(&mut m, "navigate", json!({"url": format!("{base}/")}));
        log.lock().unwrap().clear();
        assert_eq!(eval(&mut m, js), "1");
        arrives(&log, request);
        assert_eq!(eval(&mut m, "document.title"), "\"new\"", "{js}");
        assert!(ok(&mut m, "snapshot", json!({})).contains(&format!("NEW {request}")), "{js}");
    }
    // Дальний таймер и загрузка без ответа перехода не задерживают.
    for (js, request) in [("location.href = '/N?l'; 1", "GET /N?l"), ("setTimeout(() => { location.href = '/N?t' }, 0); 1", "GET /N?t")] {
        ok(&mut m, "navigate", json!({"url": format!("{base}/busy")}));
        log.lock().unwrap().clear();
        assert_eq!(eval(&mut m, js), "1");
        arrives(&log, request);
        assert_eq!(eval(&mut m, "document.title"), "\"new\"", "{js}");
    }
    // Страница ушла сама после `navigate`; список вкладок и `wait_for` видят новый документ.
    ok(&mut m, "navigate", json!({"url": format!("{base}/late")}));
    ok(&mut m, "tabs", json!({"action": "list"}));
    arrives(&log, "GET /N?late");
    ok(&mut m, "wait_for", json!({"text": "NEW GET /N?late"}));
    ok(&mut m, "navigate", json!({"url": format!("{base}/")}));
    eval(&mut m, "setTimeout(() => { location.href = '/N?w' }, 300); 1");
    ok(&mut m, "tabs", json!({"action": "list"}));
    arrives(&log, "GET /N?w");
    let end = Instant::now() + Duration::from_secs(20);
    while !ok(&mut m, "tabs", json!({"action": "list"})).contains("/N?w") {
        assert!(Instant::now() < end);
    }
}

#[test]
fn mcp_goes_without_calls_thread() {
    mcp_goes_without_calls("thread");
}

#[test]
#[cfg(unix)]
fn mcp_goes_without_calls_process() {
    mcp_goes_without_calls("process");
}

/// Ссылка прежнего документа после перехода — отказ, а не щелчок по элементу нового.
fn mcp_old_refs_do_not_reach_the_new_document(engine: &str) {
    let (base, log) = site();
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    for wait in [true, false] {
        ok(&mut m, "navigate", json!({"url": format!("{base}/")}));
        log.lock().unwrap().clear();
        let text = ok(&mut m, "snapshot", json!({}));
        let r = link_ref(&text);
        eval(&mut m, "location.href = '/N?r'; 1");
        if wait {
            arrives(&log, "GET /N?r");
        }
        let (err, text, _) = m.call("click", json!({"ref": r}));
        assert!(err && text.starts_with(&format!("ref {r} is not in the document\n")) && text.contains("snapshot"), "{text}");
        assert_eq!(eval(&mut m, "document.title"), "\"new\"");
        assert_eq!(*log.lock().unwrap(), ["GET /N?r"]);
    }
}

#[test]
fn mcp_old_refs_do_not_reach_the_new_document_thread() {
    mcp_old_refs_do_not_reach_the_new_document("thread");
}

#[test]
#[cfg(unix)]
fn mcp_old_refs_do_not_reach_the_new_document_process() {
    mcp_old_refs_do_not_reach_the_new_document("process");
}

/// Сервер молчит: и свой переход, и переход после щелчка держат страницу не дольше предела навигации — ответ, который
/// приходит через минуту, её уже не застаёт, — и прежний документ остаётся.
#[test]
fn mcp_silent_server_holds_calls_no_longer_than_after_a_click() {
    let held = |by_click: bool| {
        std::thread::spawn(move || {
            let (base, log) = site();
            let mut m = Mcp::start_in("thread", PROFILE, &["--allow-private"]);
            ok(&mut m, "navigate", json!({"url": format!("{base}/")}));
            eval(&mut m, "document.getElementById('a').href = '/hang'; 1");
            let text = ok(&mut m, "snapshot", json!({}));
            if by_click {
                let (err, text, _) = m.call("click", json!({"ref": link_ref(&text)}));
                assert!(err && text.contains("timed out"), "{text}");
            } else {
                eval(&mut m, "location.href = '/hang'; 1");
                arrives(&log, "GET /hang");
            }
            assert_eq!(eval(&mut m, "document.title"), "\"start\"");
            assert!(!log.lock().unwrap().iter().any(|l| l == ANSWERED), "{by_click}");
        })
    };
    let (click, own) = (held(true), held(false));
    click.join().unwrap();
    own.join().unwrap();
}

/// Цепочка доходит до последнего документа, а ответ без документа и загрузка файла оставляют прежний.
fn mcp_follows_a_chain_and_stays_without_a_document(engine: &str) {
    let (base, log) = site();
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    for (path, requests, title) in [
        ("/chain", &["GET /chain", "GET /N?end"][..], "\"new\""),
        ("/204", &["GET /204"], "\"start\""),
        ("/file", &["GET /file"], "\"start\""),
    ] {
        ok(&mut m, "navigate", json!({"url": format!("{base}/")}));
        log.lock().unwrap().clear();
        eval(&mut m, &format!("location.href = '{path}'; 1"));
        arrives(&log, requests.last().unwrap());
        assert_eq!(eval(&mut m, "document.title"), title, "{path}");
        assert_eq!(*log.lock().unwrap(), requests, "{path}");
    }
}

#[test]
fn mcp_follows_a_chain_and_stays_without_a_document_thread() {
    mcp_follows_a_chain_and_stays_without_a_document("thread");
}

#[test]
#[cfg(unix)]
fn mcp_follows_a_chain_and_stays_without_a_document_process() {
    mcp_follows_a_chain_and_stays_without_a_document("process");
}

/// Вкладку закрывают, пока сервер молчит на её переход: остальные вкладки работают, ответа никто не ждёт.
#[test]
fn mcp_closes_a_tab_that_is_going_somewhere() {
    let (base, log) = site();
    let mut m = Mcp::start_in("thread", PROFILE, &["--allow-private"]);
    ok(&mut m, "navigate", json!({"url": format!("{base}/")}));
    ok(&mut m, "tabs", json!({"action": "new", "url": format!("{base}/")}));
    eval(&mut m, "location.href = '/hang'; 1");
    arrives(&log, "GET /hang");
    ok(&mut m, "tabs", json!({"action": "close", "id": 1}));
    ok(&mut m, "tabs", json!({"action": "select", "id": 0}));
    assert_eq!(eval(&mut m, "document.title"), "\"start\"");
    assert!(!log.lock().unwrap().iter().any(|l| l == ANSWERED));
}
