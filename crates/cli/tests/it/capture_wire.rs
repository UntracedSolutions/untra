//! Сбор против провода: сервер записывает прочитанное и отправленное, `Network.*` сверяются с его записью.
//! Один сценарий по HTTP/1.1 и по HTTP/2 (TLS, ALPN h2; кадры и HPACK сервер разбирает сам: порядок и псевдозаголовки — как на
//! проводе). Норма `Network.*` — съёмка Chrome for Testing 157 на такой же странице.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, SanType};
use serde_json::{Value, json};
use tokio_rustls::rustls::{self, pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer}};

use crate::cdp_net_bodies::{Tab, error};

#[path = "../../src/net_journal_tests/hpack.rs"]
mod hpack;

const PAGE: &str = "<!doctype html><title>wire</title><img src=/img><iframe src=/frame.html></iframe><script crossorigin src=/cors.js></script><script src=/run.js></script>";

const RUN: &str = "const post = (u, b) => fetch(u, { method: 'POST', headers: { 'X-Probe': 'p' }, body: b }).then(r => r.text());
onload = async () => {
  await post('/echo', 'тело');
  await fetch('/unread');
  await fetch('/bin').then(r => r.arrayBuffer());
  for (const c of ['/gzip', '/br', '/zstd']) await fetch(c).then(r => r.text());
  await post('/r302', 'b302');
  await post('/r307', 'b307');
  await fetch('/big').then(r => r.arrayBuffer());
  await new Promise(ok => { new Worker('/w.js').onmessage = ok; });
  await new Promise(ok => setTimeout(ok, 300));
  document.title = 'done';
};";

const WORKER: &str = "fetch('/worker-data', { method: 'POST', body: 'from-worker' }).then(r => r.text()).then(t => postMessage(t));";

pub(crate) type Fields = Vec<(String, String)>;

/// Один обмен: что сервер прочитал и что отправил.
#[derive(Clone, Debug, Default)]
pub(crate) struct Seen {
    pub path: String,
    pub fields: Fields,
    pub body: Vec<u8>,
    pub status: u16,
    pub reply: Fields,
    /// Тело ответа на проводе и до сжатия.
    pub wire: Vec<u8>,
    pub plain: Vec<u8>,
}

type Log = Arc<Mutex<Vec<Seen>>>;

/// Ответ на запрос: заполняет `status`, `reply`, `wire`, `plain`.
fn route(s: &mut Seen, big: usize) {
    let text = "text/plain; charset=utf-8";
    let packed = "packed body ".repeat(200).into_bytes();
    let (status, mime, plain) = match s.path.as_str() {
        "/" => (200, "text/html; charset=utf-8", PAGE.into()),
        "/frame.html" => (200, "text/html; charset=utf-8", "<!doctype html><p>кадр".into()),
        "/run.js" => (200, "text/javascript; charset=utf-8", RUN.into()),
        "/cors.js" => (200, "text/javascript", b"0".to_vec()),
        "/w.js" => (200, "text/javascript", WORKER.into()),
        "/img" => (200, "image/png", vec![0x89, b'P', b'N', b'G', 0, 255]),
        "/bin" => (200, "application/octet-stream", (0..=255).collect()),
        "/unread" => (200, text, b"nobody reads this".to_vec()),
        "/gzip" | "/br" | "/zstd" => (200, text, packed.clone()),
        "/r302" => (302, text, Vec::new()),
        "/r307" => (307, text, Vec::new()),
        "/big" => (200, text, (0..big).map(|i| b'a' + (i * i / 7 % 26) as u8).collect()),
        "/echo" | "/after302" | "/after307" | "/worker-data" => (200, text, [b"got ", s.body.as_slice()].concat()),
        p if p.starts_with("/post-") => (200, text, b"ok".to_vec()),
        _ => (404, text, b"none".to_vec()),
    };
    s.wire = plain.clone();
    s.reply = vec![("content-type".into(), mime.into()), ("x-many".into(), "one".into()), ("x-many".into(), "two".into())];
    match s.path.as_str() {
        "/" => s.reply.extend(["sid=abc; Path=/", "theme=dark; Path=/"].map(|c| ("set-cookie".into(), c.into()))),
        "/r302" | "/r307" => s.reply.push(("location".into(), format!("/after{status}"))),
        "/gzip" => {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(&plain).unwrap();
            s.wire = e.finish().unwrap();
        }
        "/br" => {
            s.wire = Vec::new();
            brotli::BrotliCompress(&mut plain.as_slice(), &mut s.wire, &Default::default()).unwrap();
        }
        "/zstd" => s.wire = zstd::encode_all(plain.as_slice(), 0).unwrap(),
        _ => {}
    }
    if let c @ ("gzip" | "br" | "zstd") = &s.path[1..] {
        s.reply.push(("content-encoding".into(), c.into()));
    }
    s.reply.push(("content-length".into(), s.wire.len().to_string()));
    (s.status, s.plain) = (status, plain);
}

pub(crate) struct Site {
    pub url: String,
    /// Корневой сертификат сайта на HTTP/2.
    pub ca: Option<tempfile::NamedTempFile>,
    pub log: Log,
}

impl Site {
    pub fn args(&self) -> Vec<&str> {
        self.ca.as_ref().map_or(vec![], |f| vec!["--ca-file", f.path().to_str().unwrap()])
    }

    /// Обмены по адресу `path`.
    pub fn seen(&self, path: &str) -> Seen {
        let log = self.log.lock().unwrap();
        let mut all = log.iter().filter(|s| s.path == path);
        let first = all.next().unwrap_or_else(|| panic!("{path}: сервер не видел"));
        assert!(all.next().is_none(), "{path}: два запроса");
        first.clone()
    }
}

pub(crate) fn http1() -> Site {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let log = Log::default();
    let out = log.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let log = log.clone();
            std::thread::spawn(move || while exchange(&s, &log).is_ok() {});
        }
    });
    Site { url, ca: None, log: out }
}

fn exchange(mut s: &TcpStream, log: &Log) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b)?;
        head.push(b[0]);
    }
    let head = String::from_utf8(head).unwrap();
    let mut lines = head.trim_end().split("\r\n");
    let path = lines.next().unwrap().split(' ').nth(1).unwrap().to_string();
    let fields: Fields = lines.map(|l| l.split_once(": ").unwrap()).map(|(n, v)| (n.into(), v.into())).collect();
    let length = fields.iter().find(|f| f.0 == "Content-Length").map_or(0, |f| f.1.parse().unwrap());
    let mut seen = Seen { path, fields, body: vec![0; length], ..Seen::default() };
    s.read_exact(&mut seen.body)?;
    route(&mut seen, 9 << 20);
    let mut out = format!("HTTP/1.1 {} X\r\n", seen.status);
    seen.reply.iter().for_each(|(n, v)| out += &format!("{n}: {v}\r\n"));
    let out = [out.as_bytes(), b"\r\n", &seen.wire].concat();
    log.lock().unwrap().push(seen);
    s.write_all(&out)
}

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const SETTINGS: u8 = 4;
const PING: u8 = 6;
const WINDOW_UPDATE: u8 = 8;
const CONTINUATION: u8 = 9;

pub(crate) fn http2() -> Site {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.distinguished_name.push(rcgen::DnType::CommonName, "untra test CA");
    let mut pem = tempfile::NamedTempFile::new().unwrap();
    pem.write_all(ca.self_signed(&ca_key).unwrap().pem().as_bytes()).unwrap();
    let key = KeyPair::generate().unwrap();
    let mut leaf = CertificateParams::new(Vec::<String>::new()).unwrap();
    leaf.subject_alt_names.push(SanType::IpAddress("127.0.0.1".parse().unwrap()));
    let cert = leaf.signed_by(&key, &Issuer::new(ca, ca_key)).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap();
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let mut cfg = cfg.with_no_client_auth().with_single_cert(vec![cert.der().clone()], key).unwrap();
    cfg.alpn_protocols = vec![b"h2".to_vec()];
    let cfg = Arc::new(cfg);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}", l.local_addr().unwrap());
    let log = Log::default();
    let out = log.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (cfg, log) = (cfg.clone(), log.clone());
            std::thread::spawn(move || frames(rustls::StreamOwned::new(rustls::ServerConnection::new(cfg).unwrap(), s), &log));
        }
    });
    Site { url, ca: Some(pem), log: out }
}

fn frame(io: &mut impl Write, kind: u8, flags: u8, stream: u32, payload: &[u8]) -> std::io::Result<()> {
    let mut f = u32::try_from(payload.len()).unwrap().to_be_bytes()[1..].to_vec();
    f.extend([kind, flags]);
    f.extend(stream.to_be_bytes());
    f.extend(payload);
    io.write_all(&f)?;
    io.flush()
}

/// Соединение HTTP/2. Тело ответа не длиннее окна потока у Chrome (6 МиБ): `WINDOW_UPDATE` сервер не считает.
fn frames(mut io: impl Read + Write, log: &Log) -> std::io::Result<()> {
    io.read_exact(&mut [0u8; 24])?;
    // Окна отправки клиента — наибольшие: длинное тело запроса приходит целиком без обновлений.
    frame(&mut io, SETTINGS, 0, 0, &[0, 4, 0x7f, 255, 255, 255])?;
    frame(&mut io, WINDOW_UPDATE, 0, 0, &[0x7f, 255, 0, 0])?;
    let mut hpack = hpack::Decoder::new();
    let mut open: Vec<(u32, Vec<u8>, Seen)> = Vec::new();
    loop {
        let mut h = [0u8; 9];
        io.read_exact(&mut h)?;
        let mut payload = vec![0u8; u32::from_be_bytes([0, h[0], h[1], h[2]]) as usize];
        io.read_exact(&mut payload)?;
        let (kind, flags, stream) = (h[3], h[4], u32::from_be_bytes([h[5], h[6], h[7], h[8]]));
        match kind {
            SETTINGS if flags & 1 == 0 => frame(&mut io, SETTINGS, 1, 0, &[])?,
            PING if flags & 1 == 0 => frame(&mut io, PING, 1, 0, &payload)?,
            HEADERS => open.push((stream, payload[if flags & 0x20 != 0 { 5 } else { 0 }..].to_vec(), Seen::default())),
            CONTINUATION => open.iter_mut().find(|o| o.0 == stream).unwrap().1.extend(&payload),
            DATA => open.iter_mut().find(|o| o.0 == stream).unwrap().2.body.extend(&payload),
            _ => continue,
        }
        let Some(at) = open.iter().position(|o| o.0 == stream) else { continue };
        if matches!(kind, HEADERS | CONTINUATION) && flags & 4 != 0 {
            let mut fields = Fields::new();
            for (n, v) in hpack.decode(&open[at].1) {
                match fields.last_mut() {
                    // Крошки `cookie` — одно поле (RFC 9113, 8.2.3).
                    Some((last, all)) if n == "cookie" && *last == n => *all += &format!("; {v}"),
                    _ => fields.push((n, v)),
                }
            }
            open[at].2.path = fields.iter().find(|f| f.0 == ":path").unwrap().1.clone();
            open[at].2.fields = fields;
        }
        if matches!(kind, HEADERS | DATA) && flags & 1 != 0 {
            let mut seen = open.remove(at).2;
            route(&mut seen, 3 << 20);
            let mut block = Vec::new();
            for (n, v) in std::iter::once(&(":status".to_string(), seen.status.to_string())).chain(&seen.reply) {
                block.push(0);
                for s in [n, v] {
                    assert!(s.len() < 127, "{s}");
                    block.push(s.len() as u8);
                    block.extend(s.as_bytes());
                }
            }
            let wire = seen.wire.clone();
            log.lock().unwrap().push(seen);
            frame(&mut io, HEADERS, if wire.is_empty() { 5 } else { 4 }, stream, &block)?;
            let mut rest = wire.chunks(16384).peekable();
            while let Some(c) = rest.next() {
                frame(&mut io, DATA, u8::from(rest.peek().is_none()), stream, c)?;
            }
        }
    }
}

/// Все адреса сценария; перенаправления — парами.
pub(crate) const PATHS: [&str; 17] = [
    "/", "/img", "/frame.html", "/cors.js", "/run.js", "/echo", "/unread", "/bin", "/gzip", "/br", "/zstd", "/r302", "/after302", "/r307", "/after307", "/big", "/w.js",
];

/// Объект заголовков CDP из полей провода: повторы — через перевод строки.
fn object(fields: &Fields) -> Value {
    let mut o = serde_json::Map::new();
    for (n, v) in fields {
        match o.get_mut(n) {
            Some(Value::String(all)) => *all += &format!("\n{v}"),
            _ => drop(o.insert(n.clone(), json!(v))),
        }
    }
    Value::Object(o)
}

/// Заголовки самих `requestWillBeSent` и `responseReceived` — отдельно от `ExtraInfo`: состав имён снят с Chrome 157, значения —
/// из записи сервера. Имена без учёта регистра: `fetch()` и сеть HTTP/1.1 приводят их к строчным (долг).
fn main_events(path: &str, hop: usize, seen: &Seen, request: &Value, response: &Value) {
    let document = matches!(path, "/" | "/frame.html");
    let mut names = vec!["user-agent"];
    if path == "/w.js" {
        names = vec!["accept"];
    } else if hop == 0 {
        names.extend(["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"]);
        names.extend(document.then_some("upgrade-insecure-requests"));
        names.extend((path == "/cors.js").then_some("origin"));
        if !seen.body.is_empty() {
            names.extend(["x-probe", "content-type"]);
        }
    }
    if !matches!(path, "/" | "/w.js") {
        names.push("referer");
    }
    let lower = |v: &Value| -> Value { v.as_object().unwrap().iter().map(|(n, v)| (n.to_ascii_lowercase(), v.clone())).collect::<serde_json::Map<_, _>>().into() };
    let sent = |n: &str| seen.fields.iter().find(|f| f.0.eq_ignore_ascii_case(n)).unwrap_or_else(|| panic!("{path}: на проводе нет {n}")).1.clone();
    let want: serde_json::Map<_, _> = names.iter().map(|n| (n.to_string(), json!(sent(n)))).collect();
    assert_eq!(lower(&request["headers"]), Value::Object(want), "{path}: requestWillBeSent, звено {hop}");
    let mut want = object(&seen.reply.iter().filter(|f| f.0 != "set-cookie").cloned().collect());
    want["x-many"] = json!(if document { "one\ntwo" } else { "one, two" });
    assert_eq!(lower(&response["headers"]), want, "{path}: ответ звена {hop}");
}

/// `Network.getRequestPostData` и тело в событии против прочитанного сервером: обычное, двоичное, длинное, пустое и его отсутствие.
fn post_data(engine: &str, site: Site) {
    let mut t = Tab::at(engine, &site.args(), &site.url);
    t.navigate("/frame.html");
    let bytes = "Uint8Array.from({length: 300000}, (_, i) => i * 7 & 255)";
    let bodies = [
        ("text", "'a=тело\\0\\n'"), ("bin", "new Uint8Array([255, 0, 128, 10])"), ("utf8", "new TextEncoder().encode('да')"), ("long", "'д'.repeat(150000)"),
        ("long-bin", bytes), ("form", "new URLSearchParams({a: '1', b: 'д'})"), ("blob", "new Blob([new Uint8Array([254])])"), ("empty", "''"),
    ];
    for (name, body) in bodies {
        let path = format!("/post-{name}");
        assert_eq!(t.eval(&format!("fetch('{path}', {{method: 'POST', body: {body}}}).then(r => r.text())")), "ok");
        let body = site.seen(&path).body;
        assert_eq!(body.len(), match name { "text" => 12, "bin" | "utf8" => 4, "form" => 12, "blob" => 1, "empty" => 0, _ => 300_000 }, "{name}");
        let sent = t.request(&path).0.remove(0);
        let r = t.ok("Network.getRequestPostData", json!({"requestId": sent["requestId"]}));
        let data = r["postData"].as_str().unwrap();
        let text = std::str::from_utf8(&body).ok().filter(|b| !b.is_empty());
        assert_eq!(r["base64Encoded"], text.is_none(), "{name}");
        assert!(text.map_or_else(|| unbase64(data), |_| data.as_bytes().to_vec()) == body, "{name}: ответ команды");
        let shown = &sent["request"];
        assert_eq!(shown["hasPostData"], true, "{name}");
        // Не UTF-8 событие показывает как Latin-1.
        let want = text.map_or_else(|| body.iter().map(|&b| char::from(b)).collect(), String::from);
        assert!(shown.get("postData").map_or("", |v| v.as_str().unwrap()) == want, "{name}: postData события");
        assert_eq!(shown.get("postData").is_some(), !body.is_empty(), "{name}");
        assert!(unbase64(shown["postDataEntries"][0]["bytes"].as_str().unwrap()) == body, "{name}: postDataEntries события");
    }
    for (path, init) in [("/post-none", "{method: 'POST'}"), ("/post-get", "{}")] {
        assert_eq!(t.eval(&format!("fetch('{path}', {init}).then(r => r.text())")), "ok");
        let sent = t.request(path).0.remove(0);
        assert!(["hasPostData", "postData", "postDataEntries"].iter().all(|n| sent["request"].get(n).is_none()), "{path}: {sent}");
        let r = t.call("Network.getRequestPostData", json!({"requestId": sent["requestId"]}));
        assert_eq!(error(&r), (-32000, "No post data available for the request"), "{path}");
    }
}

fn cdp(engine: &str, site: Site) {
    let mut t = Tab::at(engine, &site.args(), &site.url);
    t.navigate("/");
    while t.eval("document.title") != "done" {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let https = site.ca.is_some();
    for path in PATHS.iter().filter(|p| !p.starts_with("/after")) {
        let (sent, response, end) = t.request(path);
        let id = &sent[0]["requestId"];
        let of = |m: &str| -> Vec<Value> { t.events.iter().filter(|e| e["method"] == m && e["params"]["requestId"] == *id).map(|e| e["params"].clone()).collect() };
        let (asked, answered) = (of("Network.requestWillBeSentExtraInfo"), of("Network.responseReceivedExtraInfo"));
        let hops: Vec<Seen> = match path.strip_prefix("/r") {
            Some(n) if n.len() == 3 => vec![site.seen(path), site.seen(&format!("/after{n}"))],
            _ => vec![site.seen(path)],
        };
        assert_eq!((sent.len(), asked.len(), answered.len()), (hops.len(), hops.len(), hops.len()), "{path}: {sent:#?}");
        for (i, hop) in hops.iter().enumerate() {
            assert_eq!(asked[i]["headers"], object(&hop.fields), "{path}: заголовки запроса звена {i}");
            assert_eq!(answered[i]["headers"], object(&hop.reply), "{path}: заголовки ответа звена {i}");
            assert_eq!(answered[i]["statusCode"], hop.status, "{path}");
            assert_eq!(sent[i]["request"]["url"], format!("{}{}", site.url, hop.path));
            let r = sent.get(i + 1).map_or(&response["response"], |s| &s["redirectResponse"]);
            assert_eq!(r["status"], hop.status, "{path}: статус звена {i}");
            let told = sent.get(i + 1).map_or(&response["hasExtraInfo"], |s| &s["redirectHasExtraInfo"]);
            assert_eq!(told, true, "{path}: звено {i}");
            main_events(path, i, hop, &sent[i]["request"], r);
            let post = sent[i]["request"].get("postData").map_or(Vec::new(), |v| v.as_str().unwrap().as_bytes().to_vec());
            assert_eq!(post, hop.body, "{path}: тело запроса звена {i}");
        }
        assert_eq!(response["response"]["protocol"], if https { "h2" } else { "http/1.1" }, "{path}");
        let last = hops.last().unwrap();
        // Тело после перенаправления: `302` его теряет, `307` хранит.
        let r = t.call("Network.getRequestPostData", json!({"requestId": id}));
        match std::str::from_utf8(&last.body).unwrap() {
            "" => assert_eq!(error(&r), (-32000, "No post data available for the request"), "{path}"),
            b => assert_eq!(r["result"], json!({"postData": b, "base64Encoded": false}), "{path}"),
        }
        let r = t.ok("Network.getResponseBody", json!({"requestId": id}));
        let body = r["body"].as_str().unwrap();
        let body = if r["base64Encoded"] == true { unbase64(body) } else { body.as_bytes().to_vec() };
        assert!(body == last.plain, "{path}: тело {} из {}", body.len(), last.plain.len());
        let size = end["encodedDataLength"].as_f64().unwrap();
        let head = response["response"]["encodedDataLength"].as_f64().unwrap();
        if https {
            // Размер головы HTTP/2 сеть не сообщает: в `encodedDataLength` остаётся тело (долг).
            assert!(size >= last.wire.len() as f64, "{path}: {size}");
        } else {
            // У скрипта воркера Chrome 157 считает одну голову.
            let wire = if *path == "/w.js" { 0 } else { last.wire.len() };
            let sent = format!("HTTP/1.1 {} X\r\n\r\n", last.status).len() + last.reply.iter().map(|(n, v)| n.len() + v.len() + 4).sum::<usize>();
            assert_eq!((head, size), (sent as f64, (sent + wire) as f64), "{path}: голова и всё");
        }
    }
    let frame = t.request("/frame.html").0.remove(0);
    assert_eq!((&frame["type"], &frame["documentURL"], &frame["initiator"]["type"]), (&json!("Document"), &json!(format!("{}/frame.html", site.url)), &json!("parser")));
}

pub(crate) fn unbase64(s: &str) -> Vec<u8> {
    let six = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let mut out = Vec::new();
    for q in s.as_bytes().chunks(4) {
        let n = q.iter().fold(0u32, |n, &c| n << 6 | u32::from(if c == b'=' { 0 } else { six(c) }));
        out.extend(&n.to_be_bytes()[1..4 - q.iter().filter(|&&c| c == b'=').count()]);
    }
    out
}

#[test]
fn cdp_http1_thread() {
    cdp("thread", http1());
}

#[test]
fn cdp_http1_process() {
    cdp("process", http1());
}

#[test]
fn post_data_http1_thread() {
    post_data("thread", http1());
}

#[test]
fn post_data_http1_process() {
    post_data("process", http1());
}

#[test]
fn post_data_http2_thread() {
    post_data("thread", http2());
}

#[test]
fn post_data_http2_process() {
    post_data("process", http2());
}

#[test]
fn cdp_http2_thread() {
    cdp("thread", http2());
}

#[test]
fn cdp_http2_process() {
    cdp("process", http2());
}
