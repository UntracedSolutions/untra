//! Записи `network_request` против записи сервера: каждый запрос, который он прочитал, заголовки и тела побайтно.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::super::mcp_tabs::Mcp;
use super::{open, refusal};

type Headers = Vec<(String, String)>;

/// Запрос, как его прочитал сервер, и ответ, как он ушёл в сокет.
#[derive(Clone, Debug, Default)]
struct Hit {
    method: String,
    path: String,
    headers: Headers,
    body: Vec<u8>,
    status: u16,
    reply: Headers,
    /// Тело ответа на проводе и без сжатия.
    wire: Vec<u8>,
    plain: Vec<u8>,
    /// Когда прочитан, мкс от эпохи.
    at: u64,
    /// Сдвиг настенных часов от монотонных в тот же миг, мкс: меняется — часы подвели посреди теста.
    skew: i64,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros() as u64
}

fn skew() -> i64 {
    static ZERO: std::sync::OnceLock<(Instant, u64)> = std::sync::OnceLock::new();
    let (t, wall) = ZERO.get_or_init(|| (Instant::now(), now()));
    // Поток могли вытеснить между двумя часами: из восьми замеров берётся самый узкий.
    let one = || {
        let from = t.elapsed().as_micros() as i64;
        let wall_now = now() as i64;
        (t.elapsed().as_micros() as i64 - from, wall_now - *wall as i64 - from)
    };
    (0..8).map(|_| one()).min().unwrap().1
}

/// Кадр WebSocket: от страницы ли, вид, данные.
type WsFrame = (bool, u8, Vec<u8>);

#[derive(Clone, Default)]
struct Site {
    base: String,
    hits: Arc<Mutex<Vec<Hit>>>,
    frames: Arc<Mutex<Vec<WsFrame>>>,
    /// `/slow` отвечает, когда поднят.
    go: Arc<AtomicBool>,
}

const PAGE: &str = "<!DOCTYPE html><title>wire</title><iframe src=/frame.html></iframe><img src=/pic.gif>";
/// Без значка: запросов ровно столько, сколько сделал скрипт.
const BARE: &str = "<!DOCTYPE html><link rel=icon href='data:,'><title>bare</title>";
const GIF: &[u8] = b"GIF89a\x01\0\x01\0\x80\0\0\xff\xff\xff\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
const STREAM: &str = "event: tick\ndata: one\n\ndata: two\ndata: three\n\n";

const LEAVE: &str = "<!DOCTYPE html><meta charset=utf-8><title>leave</title><script>fetch('/early'); addEventListener('pagehide', () => { navigator.sendBeacon('/beacon', 'пока'); fetch('/kept', {method: 'POST', body: 'k', keepalive: true}); });</script>";

fn plain(path: &str, body: &[u8]) -> (u16, &'static str, Vec<u8>) {
    match path {
        "/" => (200, "text/html", PAGE.into()),
        p if p.split('?').next() == Some("/bare") => (200, "text/html", BARE.into()),
        "/cut" | "/hang" => (200, "text/plain", "part".into()),
        "/chunk" => (200, "text/plain", "4\r\npart\r\nzz\r\n".into()),
        "/cut.gif" => (200, "image/gif", GIF.into()),
        "/cut.html" => (200, "text/html", "<!DOCTYPE html><title>cut</title><p>half".into()),
        "/drop" | "/ws" => (0, "", Vec::new()),
        "/leave" => (200, "text/html", LEAVE.into()),
        "/next" => (200, "text/html", "<!DOCTYPE html><title>next</title>".into()),
        "/frame.html" => (200, "text/html", "<script>fetch('/frame-api', {method: 'POST', body: 'from frame'})</script>".into()),
        "/pic.gif" => (200, "image/gif", GIF.into()),
        "/worker.js" => {
            (200, "text/javascript", "fetch('/worker-api', {method: 'POST', body: 'from worker'}).then(r => r.text()).then(() => postMessage(1))".into())
        }
        "/bin" => (200, "application/octet-stream", body.iter().rev().copied().collect()),
        "/nine" => (200, "application/octet-stream", (0..9_000_000u32).map(|i| (i % 251) as u8).collect()),
        "/sse" => (200, "text/event-stream", STREAM.into()),
        "/r302" => (302, "", Vec::new()),
        "/r307" => (307, "", Vec::new()),
        "/favicon.ico" | "/beacon" => (204, "", Vec::new()),
        p => (200, "text/plain; charset=utf-8", [format!("ответ {p}: ").as_bytes(), body].concat()),
    }
}

fn answer(path: &str, body: &[u8]) -> (u16, Headers, Vec<u8>, Vec<u8>) {
    let (status, kind, plain) = plain(path, body);
    let mut h: Vec<(&str, String)> = vec![("Connection", "close".into()), ("Access-Control-Allow-Origin", "*".into())];
    if !kind.is_empty() {
        h.push(("Content-Type", kind.into()));
    }
    let mut wire = plain.clone();
    if let Some(e) = path.strip_prefix("/enc?") {
        wire = crate::common::compress(e, &plain);
        h.push(("Content-Encoding", e.into()));
    }
    match path {
        "/r302" | "/r307" => h.push(("Location", format!("/landed?{}", &path[2..]))),
        "/cookies" => h.extend([("Set-Cookie", "a=1".to_string()), ("Set-Cookie", "b=2; Path=/".into())]),
        "/mixed" => h.extend([("Set-Cookie", "a=1".to_string()), ("X-Mid", "m".into()), ("Set-Cookie", "b=2; Path=/".into())]),
        "/xhr" => h.extend([("X-Rep", "1".to_string()), ("x-rep", "2".into())]),
        "/cors" => h.extend([("Access-Control-Allow-Methods", "PUT".to_string()), ("Access-Control-Allow-Headers", "x-a".into())]),
        _ => {}
    }
    if path == "/chunk" {
        h.push(("Transfer-Encoding", "chunked".into()));
    } else if status != 204 {
        // `/cut` рвёт соединение, `/hang` держит: обещано больше, чем пришло.
        h.push(("Content-Length", if path.starts_with("/cut") || path == "/hang" { 1000 } else { wire.len() }.to_string()));
    }
    (status, h.into_iter().map(|(n, v)| (n.to_string(), v)).collect(), wire, plain)
}

fn read_hit(s: &mut TcpStream) -> Option<Hit> {
    let mut data = Vec::new();
    let mut b = [0u8; 4096];
    let end = loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        match s.read(&mut b) {
            Ok(0) | Err(_) => return None,
            Ok(n) => data.extend_from_slice(&b[..n]),
        }
    };
    let head = String::from_utf8(data[..end].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path) = (first.next()?.to_string(), first.next()?.to_string());
    let headers: Headers = lines.map(|l| l.split_once(": ").map(|(n, v)| (n.to_string(), v.to_string())).unwrap()).collect();
    let len = headers.iter().find(|h| h.0.eq_ignore_ascii_case("content-length")).map_or(0, |h| h.1.parse().unwrap());
    let mut body = data[end + 4..].to_vec();
    while body.len() < len {
        match s.read(&mut b) {
            Ok(0) | Err(_) => return None,
            Ok(n) => body.extend_from_slice(&b[..n]),
        }
    }
    Some(Hit { method, path, headers, body, at: now(), skew: skew(), ..Hit::default() })
}

impl Site {
    fn start() -> Site {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = Site { base: format!("http://127.0.0.1:{}", l.local_addr().unwrap().port()), ..Site::default() };
        let out = site.clone();
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(s) = conn else { continue };
                let site = site.clone();
                std::thread::spawn(move || site.serve(s));
            }
        });
        out
    }

    fn serve(&self, mut s: TcpStream) {
        let Some(mut hit) = read_hit(&mut s) else { return };
        let path = hit.path.clone();
        let key = hit.headers.iter().find(|h| h.0.eq_ignore_ascii_case("sec-websocket-key")).map(|h| h.1.clone());
        (hit.status, hit.reply, hit.wire, hit.plain) = answer(&path, &hit.body);
        if let Some(key) = &key {
            let accept = base64(&sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()));
            hit.status = 101;
            hit.reply = [("Upgrade", "websocket"), ("Connection", "Upgrade"), ("Sec-WebSocket-Accept", &accept)].map(|(n, v)| (n.to_string(), v.to_string())).into();
        }
        let mut out = format!("HTTP/1.1 {} Any\r\n", hit.status);
        hit.reply.iter().for_each(|(n, v)| out.push_str(&format!("{n}: {v}\r\n")));
        let wire = hit.wire.clone();
        self.hits.lock().unwrap().push(hit);
        if path == "/drop" {
            return;
        }
        while path == "/slow" && !self.go.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = s.write_all(&[out.as_bytes(), b"\r\n", &wire].concat());
        if path == "/hang" {
            let _ = s.read(&mut [0u8; 1]);
        }
        if key.is_some() {
            self.socket(s);
        }
    }

    /// Возвращает каждый кадр; на `hello` шлёт ещё двоичный со всеми байтами.
    fn socket(&self, mut s: TcpStream) {
        while let Some((opcode, data)) = client_frame(&mut s) {
            self.frames.lock().unwrap().push((true, opcode, data.clone()));
            let mut send = vec![(opcode, data.clone())];
            if data == b"hello" {
                send.push((2, (0..=255).collect()));
            }
            for (opcode, data) in send {
                let mut f = vec![0x80 | opcode];
                if data.len() < 126 {
                    f.push(data.len() as u8);
                } else {
                    f.push(126);
                    f.extend_from_slice(&(data.len() as u16).to_be_bytes());
                }
                f.extend_from_slice(&data);
                self.frames.lock().unwrap().push((false, opcode, data));
                let _ = s.write_all(&f);
            }
            if opcode == 8 {
                return;
            }
        }
    }

    /// Записи всех запросов к этому серверу, когда ни один уже не идёт.
    fn records(&self, m: &mut Mcp) -> Vec<Value> {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let (text, v) = m.ok("network_requests", json!({"since": 0, "limit": 200, "filter": self.base.trim_start_matches("http")}));
            let list = v["requests"].as_array().unwrap();
            let idle = list.len() >= self.hits.lock().unwrap().len() && list.iter().all(|r| !r["status"].is_null() || !r["failed"].is_null());
            let all: Vec<Value> = if idle { list.iter().map(|r| m.ok("network_request", json!({"id": r["id"], "max_chars": 100_000})).1).collect() } else { Vec::new() };
            if idle && all.iter().all(|r| r["state"] != "pending") {
                return all;
            }
            assert!(Instant::now() < until, "не завершились: {text}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Каждый прочитанный сервером запрос — ровно одна запись с теми же байтами, лишних нет.
    fn same(&self, m: &mut Mcp) -> Vec<Value> {
        let all = self.records(m);
        let hits = self.hits.lock().unwrap().clone();
        let line = |r: &Value| format!("{} {}", r["method"].as_str().unwrap(), r["url"].as_str().unwrap().trim_start_matches(&self.base));
        let mut got: Vec<String> = all.iter().map(line).collect();
        let mut want: Vec<String> = hits.iter().map(|h| format!("{} {}", h.method, h.path)).collect();
        got.sort();
        want.sort();
        assert_eq!(got, want);
        for (i, h) in hits.iter().enumerate() {
            let at = format!("{} {}", h.method, h.path);
            // Повтор того же адреса (`/favicon.ico` второго документа) — по порядку.
            let nth = hits[..i].iter().filter(|p| (&p.method, &p.path) == (&h.method, &h.path)).count();
            let r = all.iter().filter(|r| line(r) == at).nth(nth).unwrap();
            assert_eq!(headers(&r["request"]), h.headers, "{at}");
            assert_eq!(headers(&r["response"]), h.reply, "{at}");
            assert_eq!((&r["response"]["status"], &r["error"], &r["state"]), (&json!(h.status), &Value::Null, &json!("finished")), "{at}");
            assert_eq!(r["request"].get("postData").map(content).unwrap_or_default(), h.body, "{at}");
            if h.method == "OPTIONS" {
                let c = &r["response"]["content"];
                assert_eq!((&c["state"], &c["size"], &c["truncated"]), (&json!("not collected"), &json!(h.wire.len()), &json!(true)), "{at}: {c}");
                continue;
            }
            assert!(content(&r["response"]["content"]) == h.plain, "{at}: {}", r["response"]["content"].to_string().chars().take(300).collect::<String>());
            assert_eq!(r["encodedSize"], json!(h.wire.len()), "{at}");
            assert_eq!(r["decodedSize"], json!(h.plain.len()), "{at}");
        }
        all
    }
}

fn headers(v: &Value) -> Headers {
    v["headers"].as_array().unwrap().iter().map(|h| (h["name"].as_str().unwrap().to_string(), h["value"].as_str().unwrap().to_string())).collect()
}

/// Байты тела или кадра: `text`/`data`, base64 или файл; усечённое — провал.
fn content(v: &Value) -> Vec<u8> {
    assert_ne!(v["truncated"], true, "{}", v.to_string().chars().take(300).collect::<String>());
    if let Some(f) = v["file"].as_str() {
        return std::fs::read(f).unwrap();
    }
    let t = v["text"].as_str().or(v["data"].as_str()).unwrap_or_else(|| panic!("нет содержимого: {v}"));
    if v["encoding"] == "base64" { unbase64(t) } else { t.into() }
}

fn find<'a>(all: &'a [Value], end: &str) -> &'a Value {
    all.iter().find(|r| r["url"].as_str().unwrap().ends_with(end)).unwrap_or_else(|| panic!("нет {end}"))
}

fn run(m: &mut Mcp, body: &str) -> String {
    m.ok("evaluate", json!({"expression": format!("(async () => {{ {body} }})()"), "await_promise": true})).0
}

/// Документ, кадр, картинка, xhr, fetch, сжатие, перенаправления, воркер, 9 МБ, beacon, keepalive и следующая страница.
#[test]
fn every_request_matches_the_server() {
    let site = Site::start();
    let mut m = open(&site.base, "/");
    let done = run(
        &mut m,
        "await new Promise(ok => { const x = new XMLHttpRequest(); x.open('GET', '/xhr'); x.setRequestHeader('X-Rep', 'a'); x.setRequestHeader('X-Rep', 'b'); x.onloadend = ok; x.send(); });
         await fetch('/bin', {method: 'POST', body: new Uint8Array([0, 255, 254, 128, 10])}).then(r => r.arrayBuffer());
         await fetch('/unread');
         for (const e of ['gzip', 'br', 'zstd']) await fetch('/enc?' + e).then(r => r.text());
         for (const u of ['/r302', '/r307']) await fetch(u, {method: 'POST', body: 'to ' + u}).then(r => r.text());
         await new Promise(ok => { new Worker('/worker.js').onmessage = ok; });
         await fetch('/cookies').then(r => r.text());
         const n = (await fetch('/nine').then(r => r.arrayBuffer())).byteLength;
         navigator.sendBeacon('/beacon', 'last words');
         fetch('/keep', {method: 'POST', body: 'kept', keepalive: true});
         return n;",
    );
    assert_eq!(done, "9000000");
    m.ok("navigate", json!({"url": format!("{}/next", site.base)}));
    let all = site.same(&mut m);
    for (end, kind) in [
        ("/", "Document"), ("/frame.html", "Document"), ("/pic.gif", "Image"), ("/xhr", "XHR"), ("/bin", "Fetch"), ("/worker.js", "Script"), ("/beacon", "Ping"), ("/next", "Document"),
    ] {
        assert_eq!(find(&all, end)["resourceType"], kind, "{end}");
    }
    // Чей запрос: главный кадр, вложенный, воркер.
    assert_eq!((&find(&all, "/xhr")["frame"], &find(&all, "/xhr")["worker"]), (&json!(0), &Value::Null));
    assert!(find(&all, "/frame-api")["frame"].as_u64().is_some_and(|n| n > 0));
    assert!(find(&all, "/worker-api")["worker"].is_u64() && find(&all, "/worker-api")["frame"].is_null());
    // Звенья: 302 меняет метод, 307 сохраняет его и тело (тело сверено с сервером).
    for (from, to, method) in [("/r302", "/landed?302", "GET"), ("/r307", "/landed?307", "POST")] {
        let to = find(&all, to);
        assert_eq!((&to["redirectFrom"], &to["method"]), (&find(&all, from)["id"], &json!(method)), "{from}");
    }
    assert!(find(&all, "/nine")["response"]["content"]["file"].is_string());
}

/// Договор: имена заголовков ответа — в регистре провода.
#[test]
fn response_header_names_keep_their_case() {
    let site = Site::start();
    let mut m = open(&site.base, "/bare");
    let all = site.records(&mut m);
    assert_eq!(headers(&find(&all, "/bare")["response"]), site.hits.lock().unwrap()[0].reply);
}

/// Повтор заголовка ответа остаётся на своём месте, а не рядом с первым.
#[test]
fn repeated_response_headers_keep_their_order() {
    let site = Site::start();
    let mut m = open(&site.base, "/bare");
    run(&mut m, "await fetch('/mixed').then(r => r.text())");
    let all = site.records(&mut m);
    assert_eq!(headers(&find(&all, "/mixed")["response"]), site.hits.lock().unwrap()[1].reply);
}

/// Ответ, оборванный посреди тела, назван как у Chrome.
#[test]
fn broken_body_has_its_error_name() {
    let site = Site::start();
    let mut m = open(&site.base, "/bare");
    run(&mut m, "await fetch('/cut').then(r => r.text()).catch(() => 0)");
    assert_eq!(find(&site.records(&mut m), "/cut")["error"], "net::ERR_CONTENT_LENGTH_MISMATCH");
}

/// Имя обрыва — для записи: страница по-прежнему видит безымянный отказ (съёмка CfT 157, Linux).
#[test]
fn page_sees_a_broken_body_without_its_name() {
    let site = Site::start();
    let mut m = open(&site.base, "/bare");
    for path in ["/cut", "/chunk"] {
        let seen = run(
            &mut m,
            &format!(
                "const r = await fetch('{path}'), f = await r.text().then(() => 'ok', e => `${{e.name}}: ${{e.message}}`);
                 const x = await new Promise(ok => {{ const x = new XMLHttpRequest(); x.open('GET', '{path}'); x.onloadend = e => ok(x); x.onerror = () => x.bad = 1; x.send(); }});
                 return `${{r.status}} ${{f}} / ${{x.bad}} ${{x.status}} [${{x.responseText}}]`;"
            ),
        );
        assert_eq!(seen, r#""200 TypeError: Failed to fetch / 1 0 []""#, "{path}");
    }
    let image = run(&mut m, "return await new Promise(ok => { const i = new Image(); i.onload = () => ok('load ' + i.width); i.onerror = () => ok('error'); i.src = '/cut.gif'; })");
    assert_eq!(image, r#""error""#);
    let url = format!("{}/cut.html", site.base);
    let text = refusal(&mut m, "navigate", json!({"url": url}));
    assert!(text.starts_with(&format!("the page did not change, navigation failed: {url}: ")), "{text}");
    assert_eq!(run(&mut m, "return location.pathname"), r#""/bare""#);
}

/// Размер на проводе у отменённого — сколько успело прийти.
#[test]
fn aborted_body_counts_its_bytes() {
    let site = Site::start();
    let mut m = open(&site.base, "/bare");
    run(&mut m, "const c = new AbortController(), r = await fetch('/hang', {signal: c.signal}), b = r.body.getReader(); await b.read(); c.abort(); await b.read().catch(() => 0)");
    let all = site.records(&mut m);
    assert_eq!((&find(&all, "/hang")["encodedSize"], &find(&all, "/hang")["decodedSize"]), (&json!(4), &json!(4)));
}

/// Текст статуса рукопожатия WebSocket — с провода.
#[test]
fn websocket_handshake_has_its_status_text() {
    let site = Site::start();
    let mut m = open(&site.base, "/bare");
    run(&mut m, "await new Promise(ok => { const w = new WebSocket(`ws://${location.host}/ws`); w.onopen = () => w.close(); w.onclose = ok; })");
    assert_eq!(find(&site.records(&mut m), "/ws")["response"]["statusText"], "Any");
}

/// Каждое поле полной записи — против записи сервера. Список не участвует: номера — подряд с 1, пара к записи — по порядку
/// запросов на сервере. Расхождения собираются все.
#[test]
fn full_record_matches_the_server_without_the_list() {
    let site = Site::start();
    let (before, skew_before) = (now(), skew());
    let mut m = open(&site.base, "/bare");
    let got = run(
        &mut m,
        "const out = [];
         await fetch('/get').then(r => r.text());
         await fetch('/post', {method: 'POST', body: 'тело', headers: {'X-One': '1'}}).then(r => r.text());
         await fetch('/r302', {method: 'POST', body: 'gone'}).then(r => r.text());
         await fetch('/enc?gzip').then(r => r.text());
         await fetch('/cut').then(r => r.text()).catch(e => out.push(e.name));
         await fetch('/drop').catch(e => out.push(e.name));
         const c = new AbortController(), r = await fetch('/hang', {signal: c.signal}), b = r.body.getReader();
         await b.read(); c.abort(); await b.read().catch(e => out.push(e.name));
         await new Promise(ok => { const w = new WebSocket(`ws://${location.host}/ws`); w.binaryType = 'arraybuffer'; let n = 0;
           w.onopen = () => w.send('hello'); w.onmessage = () => { ++n == 2 ? w.send(new Uint8Array([0, 255, 7])) : n == 3 && w.close(1000, 'bye'); }; w.onclose = ok; });
         return out;",
    );
    assert_eq!(got, "[\"TypeError\",\"TypeError\",\"AbortError\"]");
    let hits = site.hits.lock().unwrap().clone();
    let paths: Vec<&str> = hits.iter().map(|h| h.path.as_str()).collect();
    assert_eq!(paths, ["/bare", "/get", "/post", "/r302", "/landed?302", "/enc?gzip", "/cut", "/drop", "/hang", "/ws"]);
    let until = Instant::now() + Duration::from_secs(30);
    let all: Vec<Value> = loop {
        let all: Vec<Value> = (1..=hits.len()).map(|id| m.ok("network_request", json!({"id": id})).1).collect();
        if all.iter().all(|r| r["state"] != "pending") {
            break all;
        }
        assert!(Instant::now() < until, "не завершились: {all:?}");
        std::thread::sleep(Duration::from_millis(50));
    };
    let (after, skew_after) = (now(), skew());
    let e = super::refusal(&mut m, "network_request", json!({"id": hits.len() + 1}));
    assert!(e.contains("no request #11"), "{e}");
    let mut bad: Vec<String> = Vec::new();
    let mut last = ms(before);
    for (i, (r, h)) in all.iter().zip(&hits).enumerate() {
        let mut same = |field: &str, got: Value, want: Value| {
            if got != want {
                bad.push(format!("{} {field}: {got} вместо {want}", h.path));
            }
        };
        let ws = h.path == "/ws";
        let base = if ws { site.base.replacen("http", "ws", 1) } else { site.base.clone() };
        same("type", r["type"].clone(), json!("request"));
        same("id", r["id"].clone(), json!(i + 1));
        same("method", r["method"].clone(), json!(h.method));
        same("url", r["url"].clone(), json!(format!("{base}{}", h.path)));
        same("resourceType", r["resourceType"].clone(), json!(match h.path.as_str() { "/bare" => "Document", "/ws" => "WebSocket", _ => "Fetch" }));
        same("redirectFrom", r["redirectFrom"].clone(), if h.path == "/landed?302" { json!(i) } else { Value::Null });
        same("error", r["error"].clone(), match h.path.as_str() {
            // Имя проверяет `broken_body_has_its_error_name`.
            "/cut" if r["error"].is_string() => r["error"].clone(),
            "/drop" => json!("net::ERR_EMPTY_RESPONSE"),
            "/hang" => json!("net::ERR_ABORTED"),
            _ => Value::Null,
        });
        same("fromCache", r["fromCache"].clone(), json!(false));
        same("request.headers", json!(headers(&r["request"])), json!(h.headers));
        same("request.postData", json!(r["request"].get("postData").map(content).unwrap_or_default()), json!(h.body));
        same("request.postData.size", r["request"]["postData"]["size"].clone(), if h.body.is_empty() { Value::Null } else { json!(h.body.len()) });
        if h.path == "/drop" {
            same("response", r["response"].clone(), Value::Null);
        } else {
            let a = &r["response"];
            same("status", a["status"].clone(), json!(h.status));
            if !ws {
                same("statusText", a["statusText"].clone(), json!("Any"));
            }
            same("httpVersion", a["httpVersion"].clone(), json!("HTTP/1.1"));
            same("response.headers", json!(headers(a)), json!(h.reply));
            same("content", json!(content(&a["content"])), json!(h.plain));
            let kind = h.reply.iter().find(|x| x.0 == "Content-Type").map_or("", |x| &x.1);
            same("mimeType", a["content"]["mimeType"].clone(), json!(kind));
        }
        // У отменённого — `aborted_body_counts_its_bytes`.
        if h.path != "/hang" {
            same("encodedSize", json!(r["encodedSize"].as_u64().unwrap_or(0)), json!(h.wire.len()));
        }
        same("decodedSize", r["decodedSize"].clone(), json!(h.plain.len()));
        // Время: запрос начат после прежнего и до того, как его прочитал сервер; закончен — после.
        let start = millis(r["startedDateTime"].as_str().unwrap_or(""));
        let took = r["time"].as_f64().unwrap_or(-1.0);
        same("startedDateTime", json!(start >= last && start <= ms(h.at)), json!(true));
        let timely = took >= 0.0 && start as f64 + took + 2.0 >= ms(h.at) as f64 && start as f64 + took <= ms(after) as f64 + 2.0;
        // Числа, мс от начала теста: конец по записи раньше чтения сервером при ровном сдвиге часов — вина записи, а не часов.
        let from = |t: f64| t - before as f64 / 1000.0;
        let seen = format!(
            "начат {:.3}, длился {took:.3}, сервер прочёл {:.3}, конец теста {:.3}; сдвиг часов, мкс: {skew_before}, {}, {skew_after}",
            from(start as f64), from(h.at as f64 / 1000.0), from(after as f64 / 1000.0), h.skew
        );
        same("time", if timely { json!(true) } else { json!(seen) }, json!(true));
        last = start;
        let steps = r["timings"].as_object().unwrap();
        let sum: f64 = steps.values().filter_map(Value::as_f64).filter(|t| *t >= 0.0).sum();
        same("timings", json!(steps.values().all(|t| *t == -1 || t.as_f64().is_some_and(|t| t >= 0.0)) && sum <= took + 2.0), json!(true));
        same("timings.wait", json!(steps["wait"].as_f64().is_some_and(|t| t >= 0.0)), json!(!ws && h.path != "/drop"));
        if !ws {
            same("frames", json!(r.get("frames")), Value::Null);
            continue;
        }
        let list = r["frames"].as_array().unwrap();
        let got: Vec<(bool, u64, Vec<u8>)> = list.iter().map(|f| (f["dir"] == "send", f["opcode"].as_u64().unwrap_or(99), content(f))).collect();
        same("frames", json!(got), json!(*site.frames.lock().unwrap()));
        same("frames.id", json!(list.iter().all(|f| f["id"] == r["id"] && f["type"] == "websocket")), json!(true));
        let times: Vec<u64> = list.iter().map(|f| millis(f["time"].as_str().unwrap_or(""))).collect();
        same("frames.time", json!(times.is_sorted() && times[0] >= start && times[times.len() - 1] <= ms(after)), json!(true));
    }
    assert!(bad.is_empty(), "расхождений {}:\n{}", bad.len(), bad.join("\n"));
}

fn ms(us: u64) -> u64 {
    us / 1000
}

/// Миллисекунды от эпохи из `2026-12-30T21:05:07.042Z`; другая форма — 0.
fn millis(t: &str) -> u64 {
    let n: Vec<u64> = t.trim_end_matches('Z').split(['-', 'T', ':', '.']).filter_map(|p| p.parse().ok()).collect();
    let [year, month, day, h, m, s, ms] = n[..] else { return 0 };
    let leap = |y: u64| y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
    let days = (1970..year).map(|y| 365 + u64::from(leap(y))).sum::<u64>()
        + [31, 28 + u64::from(leap(year)), 31, 30, 31, 30, 31, 31, 30, 31, 30][..month as usize - 1].iter().sum::<u64>()
        + day
        - 1;
    (((days * 24 + h) * 60 + m) * 60 + s) * 1000 + ms
}

/// Предварительный запрос CORS — своей записью рядом с основным.
#[test]
fn preflight_is_a_record() {
    let (site, other) = (Site::start(), Site::start());
    let mut m = open(&site.base, "/next");
    run(&mut m, &format!("await fetch('{}/cors', {{method: 'PUT', headers: {{'X-A': '1'}}, body: 'put'}}).then(r => r.text())", other.base));
    let all = other.same(&mut m);
    let kinds: Vec<(&str, &str)> = all.iter().map(|r| (r["method"].as_str().unwrap(), r["resourceType"].as_str().unwrap())).collect();
    assert!(kinds.contains(&("OPTIONS", "Preflight")) && kinds.contains(&("PUT", "Fetch")) && kinds.len() == 2, "{kinds:?}");
}

/// Отмена — ошибка с именем Chrome, а пришедшее до неё остаётся.
#[test]
fn aborted_request_says_so() {
    let site = Site::start();
    let mut m = open(&site.base, "/next");
    let got = run(
        &mut m,
        "const c = new AbortController(), r = await fetch('/hang', {signal: c.signal}), b = r.body.getReader();
         const n = (await b.read()).value.length; c.abort(); return n + await b.read().catch(e => e.name);",
    );
    assert_eq!(got, "\"4AbortError\"");
    let all = site.records(&mut m);
    let r = find(&all, "/hang");
    assert_eq!((&r["error"], &r["state"], &r["response"]["content"]["text"]), (&json!("net::ERR_ABORTED"), &json!("cancelled"), &json!("part")), "{r}");
    let (_, v) = m.ok("network_requests", json!({"status": "failed", "filter": "/hang"}));
    assert_eq!(v["requests"][0]["failed"], "net::ERR_ABORTED");
}

/// Запрос шёл при первом вызове и завершился ко второму: `since` — отметка изменений, а не номер.
#[test]
fn since_returns_a_request_that_has_finished() {
    let site = Site::start();
    let mut m = open(&site.base, "/next");
    // После медленного начат и закончен другой: номер медленного — не последний.
    run(&mut m, "fetch('/slow'); await fetch('/fast').then(r => r.text())");
    let (text, v) = m.ok("network_requests", json!({"since": 0}));
    let slow = find(v["requests"].as_array().unwrap(), "/slow").clone();
    assert!(slow["status"].is_null() && slow["id"].as_u64() < find(v["requests"].as_array().unwrap(), "/fast")["id"].as_u64(), "{text}");
    site.go.store(true, Ordering::SeqCst);
    m.ok("wait_for", json!({"response_url": "/slow", "timeout_ms": 20000}));
    let (text, v) = m.ok("network_requests", json!({"since": v["next_since"]}));
    let again = find(v["requests"].as_array().unwrap(), "/slow");
    assert_eq!((&again["id"], &again["status"]), (&slow["id"], &json!(200)), "{text}");
    assert!(!text.contains("/fast"), "{text}");
    let (text, v) = m.ok("network_requests", json!({"since": v["next_since"]}));
    assert_eq!(v["requests"], json!([]), "{text}");
}

/// Кадры обоих направлений — те же байты: двоичные base64, длинный сверх `max_chars` помечен, целиком — в файле.
#[test]
fn websocket_frames_match_the_server() {
    let site = Site::start();
    let mut m = open(&site.base, "/next");
    let got = run(
        &mut m,
        "return await new Promise(ok => { const w = new WebSocket(`ws://${location.host}/ws`); w.binaryType = 'arraybuffer'; let n = 0;
           w.onopen = () => { w.send('hello'); w.send(new Uint8Array([0, 255, 7])); w.send('я'.repeat(17500)); };
           w.onmessage = () => { if (++n == 4) w.close(1000, 'bye'); }; w.onclose = e => ok(e.code + e.reason); });",
    );
    assert_eq!(got, "\"1000bye\"");
    let id = find(m.ok("network_requests", json!({})).1["requests"].as_array().unwrap(), "/ws")["id"].clone();
    let side = |frames: &[WsFrame], sent| frames.iter().filter(|f| f.0 == sent).cloned().collect::<Vec<_>>();
    let server = site.frames.lock().unwrap().clone();
    let check = |list: &[Value]| {
        let got: Vec<WsFrame> = list.iter().map(|f| (f["dir"] == "send", f["opcode"].as_u64().unwrap() as u8, content(f))).collect();
        assert!(list.iter().all(|f| f.get("event").is_none()));
        for sent in [true, false] {
            assert!(side(&got, sent) == side(&server, sent), "send={sent}: {} и {}", got.len(), server.len());
        }
        assert!(list.iter().all(|f| f["type"] == "websocket" && f["id"] == id && (f["opcode"] != 2 || f["encoding"] == "base64")));
    };
    let (_, v) = m.ok("network_request", json!({"id": id, "max_chars": 100_000}));
    assert_eq!((&v["resourceType"], &v["response"]["status"]), (&json!("WebSocket"), &json!(101)));
    check(v["frames"].as_array().unwrap());
    // Умолчание: длинные усечены и помечены, короткие целы.
    let (text, v) = m.ok("network_request", json!({"id": id}));
    let cut: Vec<&Value> = v["frames"].as_array().unwrap().iter().filter(|f| f["truncated"] == true).collect();
    assert!(cut.len() == 2 && cut.iter().all(|f| f["size"] == 35_000) && text.contains("save_to"), "{} {}", cut.len(), text.len());
    assert!(text.contains("close 1000 bye") && v["frames"].as_array().unwrap().iter().any(|f| f["control"] == "close" && f["code"] == 1000), "{text}");
    // Усечённое не пропадает: все кадры целиком — в названном файле.
    let file = v["framesFile"].as_str().unwrap();
    assert!(text.contains(file), "{text}");
    let lines: Vec<Value> = std::fs::read_to_string(file).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    check(&lines);
    let dir = tempfile::tempdir().unwrap();
    let to = dir.path().join("frames.ndjson");
    m.ok("network_request", json!({"id": id, "part": "frames", "save_to": to}));
    let lines: Vec<Value> = std::fs::read_to_string(&to).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    check(&lines);
}

/// Отправленное прежней страницей, пока её сменяла открытая, — в списке открытой; начатое до перехода — нет.
#[test]
fn requests_of_the_leaving_page_are_listed() {
    let site = Site::start();
    let mut m = open(&site.base, "/leave");
    let paths = |m: &mut Mcp| {
        let v = m.ok("network_requests", json!({})).1;
        let mut l: Vec<_> = v["requests"].as_array().unwrap().iter().map(|r| r["url"].as_str().unwrap()[site.base.len()..].to_string()).collect();
        // Значок браузер просит сам, в своё время.
        l.retain(|p| p != "/favicon.ico");
        l.sort();
        (l, v["others"].clone())
    };
    m.ok("navigate", json!({"url": format!("{}/next", site.base)}));
    m.ok("wait_for", json!({"response_url": "/kept", "timeout_ms": 20000}));
    let v = m.ok("network_requests", json!({})).1;
    let beacon = find(v["requests"].as_array().unwrap(), "/beacon")["id"].clone();
    assert_eq!(paths(&mut m), (["/beacon", "/kept", "/next"].map(String::from).into(), Value::Null));
    let v = m.ok("network_request", json!({"id": beacon})).1;
    assert_eq!((&v["method"], &v["request"]["postData"]["text"], &v["response"]["status"]), (&json!("POST"), &json!("пока"), &json!(204)));
    m.ok("navigate", json!({"url": format!("{}/bare", site.base)}));
    assert_eq!(paths(&mut m), (vec!["/bare".to_string()], Value::Null));
}

/// События EventSource — кадрами, поток — телом.
#[test]
fn eventsource_events_are_frames() {
    let site = Site::start();
    let mut m = open(&site.base, "/next");
    run(&mut m, "await new Promise(ok => { const s = new EventSource('/sse'); s.onerror = () => { s.close(); ok(); }; })");
    let all = site.same(&mut m);
    let r = find(&all, "/sse");
    let got: Vec<Value> = r["frames"].as_array().unwrap().iter().map(|f| json!([f["type"], f["dir"], f["data"]])).collect();
    assert_eq!((r["resourceType"].as_str(), got), (Some("EventSource"), vec![json!(["eventsource", "receive", "one"]), json!(["eventsource", "receive", "two\nthree"])]));
}

/// Имя события — из потока, без имени — `message`; в файле — то же.
#[test]
fn eventsource_frames_have_event_names() {
    let site = Site::start();
    let mut m = open(&site.base, "/next");
    run(&mut m, "await new Promise(ok => { const s = new EventSource('/sse'); s.onerror = () => { s.close(); ok(); }; })");
    let all = site.records(&mut m);
    let r = find(&all, "/sse");
    let names = |list: &[Value]| list.iter().map(|f| f["event"].clone()).collect::<Vec<_>>();
    assert_eq!(names(r["frames"].as_array().unwrap()), ["tick", "message"]);
    let dir = tempfile::tempdir().unwrap();
    let to = dir.path().join("events.ndjson");
    m.ok("network_request", json!({"id": r["id"], "part": "frames", "save_to": to}));
    let lines: Vec<Value> = std::fs::read_to_string(&to).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(names(&lines), ["tick", "message"]);
}

/// WebSocket и preflight — в списке своего документа; прежний документ и другая вкладка — нет, они счётом.
#[test]
fn document_list_has_its_socket_and_preflight() {
    let (site, other) = (Site::start(), Site::start());
    let list = |m: &mut Mcp| -> (Vec<String>, Value) {
        let v = m.ok("network_requests", json!({})).1;
        let line = |r: &Value| format!("{} {}", r["type"].as_str().unwrap(), r["url"].as_str().unwrap().rsplit_once('/').unwrap().1);
        (v["requests"].as_array().unwrap().iter().map(line).collect(), v["others"].clone())
    };
    let calls = format!(
        "await new Promise(ok => {{ const w = new WebSocket(`ws://${{location.host}}/ws`); w.onopen = () => w.close(); w.onclose = ok; }});
         await fetch('{}/cors', {{method: 'PUT', headers: {{'X-A': '1'}}, body: 'put'}}).then(r => r.text());",
        other.base
    );
    let mut m = open(&site.base, "/bare");
    run(&mut m, &calls);
    let (mut got, others) = list(&mut m);
    got.sort();
    assert_eq!((got, others), (["document bare", "fetch cors", "preflight cors", "websocket ws"].map(String::from).into(), Value::Null));
    m.ok("navigate", json!({"url": format!("{}/bare?2", site.base)}));
    assert_eq!(list(&mut m), (vec!["document bare?2".into()], Value::Null));
    let sent = || site.hits.lock().unwrap().len() + other.hits.lock().unwrap().len();
    let before = sent();
    m.ok("tabs", json!({"action": "new", "url": format!("{}/bare?tab", site.base)}));
    run(&mut m, &calls);
    // Столько, сколько прочитали серверы: повторный preflight может не уйти.
    let of_tab = sent() - before;
    assert!(of_tab >= 3, "{of_tab}");
    m.ok("tabs", json!({"action": "select", "id": 0}));
    assert_eq!(list(&mut m), (vec!["document bare?2".into()], json!(of_tab)));
}

/// Кадр клиента: `(вид, данные без маски)`.
fn client_frame(s: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).ok()?;
    let mut len = usize::from(h[1] & 0x7F);
    if len == 126 {
        let mut n = [0u8; 2];
        s.read_exact(&mut n).ok()?;
        len = usize::from(u16::from_be_bytes(n));
    }
    let mut mask = [0u8; 4];
    s.read_exact(&mut mask).ok()?;
    let mut data = vec![0u8; len];
    s.read_exact(&mut data).ok()?;
    data.iter_mut().enumerate().for_each(|(i, b)| *b ^= mask[i % 4]);
    Some((h[0] & 15, data))
}

const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(b: &[u8]) -> String {
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = c.iter().chain([0, 0].iter()).take(3).fold(0u32, |n, b| n << 8 | u32::from(*b));
        (0..4).for_each(|i| out.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' }));
    }
    out
}

fn unbase64(t: &str) -> Vec<u8> {
    let six: Vec<u32> = t.trim_end_matches('=').bytes().map(|c| T.iter().position(|x| *x == c).unwrap() as u32).collect();
    six.chunks(4).flat_map(|c| ((c.iter().fold(0, |n, s| n << 6 | s) << (6 * (4 - c.len()))).to_be_bytes()[1..c.len()]).to_vec()).collect()
}

/// SHA-1 (FIPS 180-4) для ответа рукопожатия.
fn sha1(msg: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut m = msg.to_vec();
    m.push(0x80);
    m.resize(m.len().next_multiple_of(64) + if m.len() % 64 > 56 { 64 } else { 0 } - 8, 0);
    m.extend_from_slice(&((msg.len() as u64) * 8).to_be_bytes());
    for c in m.chunks(64) {
        let mut w: Vec<u32> = c.chunks(4).map(|b| u32::from_be_bytes(b.try_into().unwrap())).collect();
        (16..80).for_each(|i| w.push((w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1)));
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, w) in w.iter().enumerate() {
            let (f, k) = match i {
                0..20 => ((b & c) | (!b & d), 0x5A827999),
                20..40 => (b ^ c ^ d, 0x6ED9EBA1),
                40..60 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*w);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        h.iter_mut().zip([a, b, c, d, e]).for_each(|(x, y)| *x = x.wrapping_add(y));
    }
    let mut out = [0u8; 20];
    h.iter().enumerate().for_each(|(i, x)| out[i * 4..i * 4 + 4].copy_from_slice(&x.to_be_bytes()));
    out
}
