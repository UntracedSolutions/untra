//! Журнал запросов сессии ([`untra_page::NetJournal`]) против записи сервера: что сервер прочитал из
//! сокета и что в него написал, то и в журнале — байт в байт.

use crate::netloader::NetLoader;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use untra_net::Client;
use untra_page::{Body, BodyCapture, BodyLimits, Direction, LoadOptions, NetJournal, NetRecord, NetSource, NetState, Page, ResourceLoader, RunLimits, Unread};
use url::Url;

/// Прочитанный сервером запрос: строка запроса, заголовки как пришли, тело.
#[derive(Clone, Debug)]
struct Seen {
    line: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

type Log = Arc<Mutex<Vec<Seen>>>;

/// Ответ пути: байты, которые сервер пишет в сокет; `None` — закрыть соединение без ответа.
type Route = fn(&str) -> Option<Vec<u8>>;

fn read_request(s: &mut std::net::TcpStream) -> Option<Seen> {
    let mut data = Vec::new();
    let mut b = [0u8; 4096];
    let end = loop {
        if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        match s.read(&mut b) {
            Ok(0) | Err(_) => return None,
            Ok(n) => data.extend_from_slice(&b[..n]),
        }
    };
    let head = String::from_utf8(data[..end].to_vec()).unwrap();
    let mut body = data[end + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let line = lines.next().unwrap().to_string();
    let headers: Vec<_> = lines.map(|l| l.split_once(": ").map(|(n, v)| (n.to_string(), v.to_string())).unwrap()).collect();
    let len = headers.iter().find(|h| h.0.eq_ignore_ascii_case("content-length")).map_or(0, |h| h.1.parse().unwrap());
    while body.len() < len {
        match s.read(&mut b) {
            Ok(0) | Err(_) => return None,
            Ok(n) => body.extend_from_slice(&b[..n]),
        }
    }
    Some(Seen { line, headers, body })
}

fn serve(route: Route) -> (u16, Log) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log = Log::default();
    let out = log.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let log = log.clone();
            std::thread::spawn(move || {
                let Some(r) = read_request(&mut s) else { return };
                let path = r.line.split(' ').nth(1).unwrap().to_string();
                log.lock().unwrap().push(r);
                if let Some(answer) = route(&path) {
                    let _ = s.write_all(&answer);
                }
            });
        }
    });
    (port, out)
}

fn answer(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Option<Vec<u8>> {
    let mut r = format!("HTTP/1.1 {status}\r\n");
    for (n, v) in headers {
        r += &format!("{n}: {v}\r\n");
    }
    r += &format!("content-length: {}\r\nconnection: close\r\n\r\n", body.len());
    let mut r = r.into_bytes();
    r.extend_from_slice(body);
    Some(r)
}

pub(super) fn gzip(b: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    e.write_all(b).unwrap();
    e.finish().unwrap()
}

type Open = fn(u16, &str, &NetJournal) -> Page;

/// Каждый случай — двумя путями: загрузчик в процессе страницы и загрузчик движка, чья сеть у брокера.
macro_rules! cases {
    ($($name:ident)*) => {
        $(mod $name {
            #[test]
            fn direct() {
                super::$name(super::direct)
            }

            #[test]
            fn engine() {
                super::$name(super::engine)
            }
        })*
    };
}

mod h2;
mod hpack;

cases! { records_match_the_server failure_and_abort_differ bodies_off limits redirects critical_restart timings websocket_frames eventsource_frames sources_and_initiators leaving_the_page preflights encodings cached aborted_body queued_for_a_socket refused_socket }

fn client() -> untra_net::ClientBuilder {
    let profile = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(&std::fs::read_to_string(profile).unwrap()).unwrap();
    Client::builder(profile).allow_private(true).cache_size(untra_net::CACHE_MEMORY_BYTES)
}

fn direct(port: u16, path: &str, journal: &NetJournal) -> Page {
    load(in_process(client()), &format!("http://127.0.0.1:{port}{path}"), journal)
}

fn engine(port: u16, path: &str, journal: &NetJournal) -> Page {
    load(through_broker(client()), &format!("http://127.0.0.1:{port}{path}"), journal)
}

fn in_process(client: untra_net::ClientBuilder) -> Arc<dyn ResourceLoader> {
    Arc::new(NetLoader::start(client).unwrap())
}

fn through_broker(client: untra_net::ClientBuilder) -> Arc<dyn ResourceLoader> {
    crate::engine::tests::loader_on(crate::broker::tests::engine_end_on(client))
}

fn load(loader: Arc<dyn ResourceLoader>, url: &str, journal: &NetJournal) -> Page {
    let opts = LoadOptions { loader: Some(loader), net_journal: Some(journal.clone()), ..LoadOptions::DEFAULT };
    let mut page = Page::load_url(Url::parse(url).unwrap(), opts).unwrap();
    page.run_until_idle(RunLimits::default());
    page
}

fn journal(limits: BodyLimits) -> NetJournal {
    NetJournal::new(BodyCapture::On(limits))
}

fn records(j: &NetJournal) -> Vec<Arc<NetRecord>> {
    j.changes_since(0).1
}

/// Документы записей по порядку, без повторов.
fn documents(j: &NetJournal) -> Vec<u64> {
    let mut all: Vec<u64> = records(j).iter().map(|r| r.document).collect();
    all.dedup();
    all
}

/// Запись пути `path`; ждёт её исхода (тело закрывает поток сети, не страница).
fn settled(j: &NetJournal, path: &str) -> Arc<NetRecord> {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let found = records(j).into_iter().find(|r| Url::parse(&r.url).unwrap().path() == path);
        match found {
            Some(r) if r.state != NetState::Pending => return r,
            r => assert!(Instant::now() < until, "{path}: {r:?}"),
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn bytes(b: &Body) -> &[u8] {
    match b {
        Body::Mem(b) => b,
        Body::None => b"",
        b => panic!("{b:?}"),
    }
}

const PAGE: &[u8] = b"<!DOCTYPE html><link rel=stylesheet href=/s.css><script src=/s.js></script><img src=/i.png><p>x";
const CSS: &[u8] = b"p { color: red } p { color: red } p { color: red } p { color: red } p { color: red }";
const POSTED: &[u8] = b"\x00\x01\xff posted";

fn site(path: &str) -> Option<Vec<u8>> {
    match path {
        "/" => answer("200 OK", &[("content-type", "text/html"), ("set-cookie", "a=1"), ("set-cookie", "b=2"), ("x-last", "z")], PAGE),
        "/s.css" => answer("200 Fine", &[("content-type", "text/css"), ("content-encoding", "gzip")], &gzip(CSS)),
        "/s.js" => answer("200 OK", &[("content-type", "text/javascript")], b"globalThis.ran = 1"),
        "/i.png" => answer("404 Not Found", &[("content-type", "text/plain")], b"no image"),
        "/fetch" => answer("200 OK", &[("x-b", "2"), ("x-a", "1")], b"fetched \xf0\x9f\x98\x80"),
        "/xhr" => answer("201 Created", &[("content-type", "application/json")], b"{\"n\":1}"),
        "/empty" => answer("200 OK", &[], b""),
        _ => None,
    }
}

const SEND: &str = "Promise.all([
    fetch('/fetch', {method: 'PUT', headers: {'X-MiXed': 'v'}, body: new Uint8Array([0, 1, 255, 32, 112, 111, 115, 116, 101, 100])}).then(r => r.arrayBuffer()),
    fetch('/empty').then(r => r.text()),
    new Promise(ok => { const x = new XMLHttpRequest(); x.open('POST', '/xhr'); x.setRequestHeader('X-Q', 'q'); x.onload = ok; x.send('a=1') }),
]).then(() => 'ok')";

/// Обмен, который журнал обязан повторить: отправленное тело и полученное после распаковки.
struct Expected(&'static str, &'static str, &'static str, u16, &'static str, &'static [u8], &'static [u8]);

/// Документ, подресурсы, `fetch()` и XHR: заголовки запроса — порядок, регистр и значения сокета, тела —
/// отправленное и полученное, у сжатого — распакованное.
fn records_match_the_server(open: Open) {
    let (port, log) = serve(site);
    let j = journal(BodyLimits::default());
    let mut p = open(port, "/", &j);
    assert_eq!(p.evaluate(SEND).unwrap(), "ok");
    let expected: [Expected; 7] = [
        Expected("GET", "/", "document", 200, "OK", b"", PAGE),
        Expected("GET", "/s.css", "stylesheet", 200, "Fine", b"", CSS),
        Expected("GET", "/s.js", "script", 200, "OK", b"", b"globalThis.ran = 1"),
        Expected("GET", "/i.png", "image", 404, "Not Found", b"", b"no image"),
        Expected("PUT", "/fetch", "fetch", 200, "OK", POSTED, "fetched \u{1f600}".as_bytes()),
        Expected("GET", "/empty", "fetch", 200, "OK", b"", b""),
        Expected("POST", "/xhr", "xhr", 201, "Created", b"a=1", b"{\"n\":1}"),
    ];
    for Expected(method, path, kind, status, text, sent, got) in expected {
        let r = settled(&j, path);
        let seen = log.lock().unwrap().iter().find(|s| s.line == format!("{method} {path} HTTP/1.1")).cloned();
        let seen = seen.unwrap_or_else(|| panic!("{method} {path}: сервер не видел"));
        assert_eq!((r.method.as_str(), r.resource_type), (method, kind));
        assert!(r.headers_sent, "{path}");
        assert_eq!(r.request_headers, seen.headers, "{path}");
        assert_eq!((bytes(&r.request_body), seen.body.as_slice()), (sent, sent), "{path}");
        let reply = r.response.as_ref().unwrap();
        assert_eq!((reply.status, reply.status_text.as_str()), (status, text), "{path}");
        assert_eq!(reply.headers, written(path), "{path}");
        assert_eq!((bytes(&r.response_body), r.decoded_size), (got, got.len() as u64), "{path}");
        assert_eq!((&r.state, r.protocol.as_deref()), (&NetState::Finished, Some("HTTP/1.1")), "{path}");
        assert_eq!(r.remote.as_deref(), Some(format!("127.0.0.1:{port}").as_str()), "{path}");
        assert!(r.time_ms.is_some() && r.chain == r.id && r.redirect_from.is_none(), "{path}: {r:?}");
    }
    let css = settled(&j, "/s.css");
    assert_eq!(css.encoded_size, Some(gzip(CSS).len() as u64));
    assert!(gzip(CSS).len() < CSS.len());
}

/// Заголовки, которые сервер написал в ответ пути.
fn written(path: &str) -> Vec<(String, String)> {
    let raw = site(path).unwrap();
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(raw[..end].to_vec()).unwrap();
    head.split("\r\n").skip(1).map(|l| l.split_once(": ").map(|(n, v)| (n.into(), v.into())).unwrap()).collect()
}

/// Обрыв без ответа — ошибка с текстом; отмена страницей — отмена, не ошибка.
fn failure_and_abort_differ(open: Open) {
    fn route(path: &str) -> Option<Vec<u8>> {
        match path {
            "/" => answer("200 OK", &[("content-type", "text/html")], b"<!DOCTYPE html>"),
            "/slow" => {
                std::thread::sleep(Duration::from_secs(2));
                None
            }
            // Заявлено больше, чем отдано.
            "/cut" => Some(b"HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nhalf".to_vec()),
            _ => None,
        }
    }
    let (port, _) = serve(route);
    let j = journal(BodyLimits::default());
    let mut p = open(port, "/", &j);
    assert_eq!(p.evaluate("fetch('/drop').catch(e => e.name)").unwrap(), "TypeError");
    assert_eq!(p.evaluate("const c = new AbortController(); setTimeout(() => c.abort(), 50); fetch('/slow', {signal: c.signal}).catch(e => e.name)").unwrap(), "AbortError");
    assert_eq!(p.evaluate("fetch('/cut').then(r => r.text()).catch(e => e.name)").unwrap(), "TypeError");
    let drop = settled(&j, "/drop");
    assert!(matches!(&drop.state, NetState::Failed(e) if e.contains("ERR_EMPTY_RESPONSE")), "{drop:?}");
    assert!(drop.response.is_none() && drop.headers_sent);
    let slow = settled(&j, "/slow");
    assert_eq!((&slow.state, &slow.response), (&NetState::Cancelled, &None));
    let cut = settled(&j, "/cut");
    assert!(matches!(cut.state, NetState::Failed(_)), "{cut:?}");
    assert_eq!(bytes(&cut.response_body), b"half");
}

/// Сбор тел выключен: заголовки есть, вместо тела — [`Body::Off`], у ответа без тела — [`Body::None`].
fn bodies_off(open: Open) {
    let (port, _) = serve(site);
    let j = NetJournal::new(BodyCapture::Off);
    let mut p = open(port, "/", &j);
    assert_eq!(p.evaluate(SEND).unwrap(), "ok");
    let r = settled(&j, "/fetch");
    assert_eq!((&r.request_body, &r.response_body, r.decoded_size), (&Body::Off, &Body::Off, 12));
    assert!(r.headers_sent && r.response.is_some());
    assert_eq!(settled(&j, "/empty").response_body, Body::None);
}

/// Пределы: тело сверх `max_body` — в файл каталога целиком, без каталога — начало и полная длина; сверх
/// `max_session` вытесняются старейшие.
fn limits(open: Open) {
    let dir = tempfile::tempdir().unwrap();
    let (port, _) = serve(site);
    let j = journal(BodyLimits { max_body: 20, spill_dir: Some(dir.path().join("net")), ..BodyLimits::default() });
    open(port, "/", &j);
    let Body::File { path, len } = settled(&j, "/").response_body.clone() else { panic!("{:?}", settled(&j, "/")) };
    assert_eq!((std::fs::read(&path).unwrap().as_slice(), len), (PAGE, PAGE.len() as u64));

    let j = journal(BodyLimits { max_body: 20, ..BodyLimits::default() });
    open(port, "/", &j);
    assert_eq!(settled(&j, "/").response_body, Body::Truncated { kept: Arc::new(PAGE[..20].to_vec()), total: PAGE.len() as u64 });

    let j = journal(BodyLimits { max_session: PAGE.len() as u64 + 10, ..BodyLimits::default() });
    open(port, "/", &j);
    settled(&j, "/s.css");
    assert_eq!(settled(&j, "/").response_body, Body::Unread(Unread::Evicted));
    assert!(j.dropped().bodies >= 1);
}

/// Звенья перенаправления — отдельные записи одной цепочки: метод и тело каждого — как видел сервер.
fn redirects(open: Open) {
    fn route(path: &str) -> Option<Vec<u8>> {
        match path {
            "/" => answer("200 OK", &[("content-type", "text/html")], b"<!DOCTYPE html>"),
            "/302" => answer("302 Found", &[("location", "/307"), ("x-hop", "1")], b"moved"),
            "/307" => answer("307 Temporary Redirect", &[("location", "/end")], b""),
            "/p307" => answer("307 Temporary Redirect", &[("location", "/pend")], b""),
            "/end" | "/pend" => answer("200 OK", &[], b"end"),
            _ => None,
        }
    }
    let (port, log) = serve(route);
    let j = journal(BodyLimits::default());
    let mut p = open(port, "/", &j);
    assert_eq!(p.evaluate("fetch('/302', {method: 'POST', body: 'b=1'}).then(r => r.text())").unwrap(), "end");
    assert_eq!(p.evaluate("fetch('/p307', {method: 'POST', body: 'b=2'}).then(r => r.text())").unwrap(), "end");
    for (paths, bodies) in [(&["/302", "/307", "/end"][..], &["b=1", "", ""][..]), (&["/p307", "/pend"], &["b=2", "b=2"])] {
        let chain: Vec<_> = paths.iter().map(|p| settled(&j, p)).collect();
        for (i, r) in chain.iter().enumerate() {
            let seen = log.lock().unwrap().iter().find(|s| s.line.split(' ').nth(1) == Some(paths[i])).cloned().unwrap();
            assert_eq!(seen.line, format!("{} {} HTTP/1.1", r.method, paths[i]));
            assert_eq!((bytes(&r.request_body), seen.body.as_slice()), (bodies[i].as_bytes(), bodies[i].as_bytes()), "{}", paths[i]);
            assert_eq!(r.request_headers, seen.headers, "{}", paths[i]);
            assert_eq!((r.chain, r.redirect_from), (chain[0].id, i.checked_sub(1).map(|b| chain[b].id)));
            assert_eq!(r.state, NetState::Finished);
            let last = i + 1 == chain.len();
            assert_eq!(r.response_body == Body::Unread(Unread::Redirect), !last, "{r:?}");
        }
        assert_eq!(bytes(&chain.last().unwrap().response_body), b"end");
    }
    let first = settled(&j, "/302");
    let reply = first.response.as_ref().unwrap();
    assert_eq!((reply.status, reply.headers[1].clone()), (302, ("x-hop".to_string(), "1".to_string())));
    assert_eq!(documents(&j), [p.document_id()]);
}

/// Перезапуск навигации по `Critical-CH`: в журнале — каждый запрос, который видел сервер, со своим адресом,
/// заголовками и ответом; отброшенный ответ — тоже.
fn critical_restart(open: Open) {
    restarted("GET", b"", |port, j| open(port, "/a", j));
}

/// То же с отправкой формы: тело уходит на первое звено дважды — и в журнале оно у обоих.
#[test]
fn critical_restart_of_a_form() {
    for loader in [in_process(client()), through_broker(client())] {
        restarted("POST", b"a=1&b=2", |port, j| {
            let mut r = untra_page::Request::navigation(Url::parse(&format!("http://127.0.0.1:{port}/a")).unwrap());
            (r.method, r.body) = ("POST".into(), Some(b"a=1&b=2".to_vec()));
            r.headers.push(("Content-Type".into(), "application/x-www-form-urlencoded".into()));
            let opts = LoadOptions { loader: Some(loader.clone()), net_journal: Some(j.clone()), ..LoadOptions::DEFAULT };
            let mut page = Page::load_navigation(r, opts, Default::default()).unwrap();
            page.run_until_idle(RunLimits::default());
            page
        });
    }
}

fn restarted(method: &str, sent: &[u8], open: impl Fn(u16, &NetJournal) -> Page) {
    fn route(path: &str) -> Option<Vec<u8>> {
        match path {
            "/a" => answer("302 Found", &[("location", "/b")], b""),
            "/b" => answer("200 OK", &[("content-type", "text/html"), ("accept-ch", "sec-ch-ua-model"), ("critical-ch", "sec-ch-ua-model")], b"<!DOCTYPE html>"),
            _ => None,
        }
    }
    let (port, log) = serve(route);
    let j = journal(BodyLimits::default());
    let p = open(port, &j);
    let until = Instant::now() + Duration::from_secs(5);
    while records(&j).iter().any(|r| r.state == NetState::Pending) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    let seen: Vec<_> = log.lock().unwrap().iter().filter(|s| !s.line.contains("favicon")).cloned().collect();
    let all: Vec<_> = records(&j).into_iter().filter(|r| r.resource_type == "document").collect();
    let want = [method, "GET", method, "GET"].iter().zip(["/a", "/b", "/a", "/b"]).map(|(m, p)| format!("{m} {p} HTTP/1.1")).collect::<Vec<_>>();
    assert_eq!(seen.iter().map(|s| s.line.clone()).collect::<Vec<_>>(), want);
    assert_eq!(all.iter().map(|r| format!("{} {} HTTP/1.1", r.method, Url::parse(&r.url).unwrap().path())).collect::<Vec<_>>(), want);
    for (i, (r, s)) in all.iter().zip(&seen).enumerate() {
        assert_eq!(r.request_headers, s.headers, "{i}");
        let body = if i % 2 == 0 { sent } else { b"" };
        assert_eq!((bytes(&r.request_body), s.body.as_slice()), (body, body), "{i}");
        let reply = r.response.as_ref().unwrap();
        let named = |n: &str| reply.headers.iter().any(|h| h.0.eq_ignore_ascii_case(n));
        assert_eq!((reply.status, named("critical-ch"), named("location")), if i % 2 == 0 { (302, false, true) } else { (200, true, false) });
        assert_eq!((r.chain, r.redirect_from, &r.state), (all[0].id, i.checked_sub(1).map(|b| all[b].id), &NetState::Finished));
    }
    assert_eq!((&all[1].response_body, bytes(&all[3].response_body)), (&Body::Unread(Unread::Redirect), &b"<!DOCTYPE html>"[..]));
    assert_eq!(documents(&j), [p.document_id()]);
}

/// Этапы: задержка сервера до ответа — в `wait`, внутри тела — в `receive`.
fn timings(open: Open) {
    const STEP: Duration = Duration::from_millis(300);
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            std::thread::spawn(move || {
                let Some(r) = read_request(&mut s) else { return };
                if !r.line.starts_with("GET /slow ") {
                    let _ = s.write_all(&answer("200 OK", &[("content-type", "text/html")], b"<!DOCTYPE html>").unwrap());
                    return;
                }
                std::thread::sleep(STEP);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\nconnection: close\r\n\r\nab");
                std::thread::sleep(STEP);
                let _ = s.write_all(b"cd");
            });
        }
    });
    let j = journal(BodyLimits::default());
    let mut p = open(port, "/", &j);
    assert_eq!(p.evaluate("fetch('/slow').then(r => r.text())").unwrap(), "abcd");
    let r = settled(&j, "/slow");
    let step = STEP.as_secs_f64() * 1000.0;
    let t = r.timings;
    let near = |v: Option<f64>| v.is_some_and(|v| v >= step * 0.9 && v < step * 1.9);
    assert!(near(t.wait) && near(t.receive), "{t:?}");
    assert!(t.connect.is_some() && t.send.is_some() && t.ssl.is_none(), "{t:?}");
    let sum: f64 = [t.blocked, t.dns, t.connect, t.send, t.wait, t.receive].into_iter().flatten().sum();
    assert!(sum <= r.time_ms.unwrap() + 1.0, "{sum} {r:?}");
}

/// Запрос, ждавший места в пуле, уходит по чужому соединению: этапы подключения — только у открывшего
/// (сервер знает, кто пришёл первым), у ждавшего — ожидание. Первые шесть соединений закрываются с ответом:
/// вторая шестёрка открывает свои, когда последние два запроса уже ждут, и отдаёт их им.
fn queued_for_a_socket(open: Open) {
    const STEP: Duration = Duration::from_millis(300);
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let first = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
    let seen = first.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let seen = seen.clone();
            std::thread::spawn(move || {
                for n in 0.. {
                    let Some(r) = read_request(&mut s) else { return };
                    let path = r.line.split(' ').nth(1).unwrap().to_string();
                    if !path.starts_with("/q") {
                        let _ = s.write_all(&answer("200 OK", &[("content-type", "text/html")], b"<!DOCTYPE html>").unwrap());
                        return;
                    }
                    let count = {
                        let mut seen = seen.lock().unwrap();
                        seen.push((path, n == 0));
                        seen.len()
                    };
                    std::thread::sleep(STEP);
                    if count <= 6 {
                        let _ = s.write_all(&answer("200 OK", &[], b"x").unwrap());
                        return;
                    }
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 1\r\n\r\nx");
                }
            });
        }
    });
    let j = journal(BodyLimits::default());
    let mut p = open(port, "/", &j);
    assert_eq!(p.evaluate("Promise.all([...Array(14).keys()].map(i => fetch('/q' + i).then(r => r.text()))).then(a => a.join(''))").unwrap(), "x".repeat(14));
    let seen = first.lock().unwrap().clone();
    assert_eq!((seen.len(), seen.iter().filter(|s| !s.1).count()), (14, 2), "{seen:?}");
    for (path, opened) in seen {
        let t = settled(&j, &path).timings;
        assert_eq!(t.connect.is_some(), opened, "{path}: {t:?}");
        assert!(opened || t.blocked.is_some_and(|b| b >= STEP.as_secs_f64() * 1200.0), "{path}: {t:?}");
    }
}

/// Вид и данные кадров, как их прочитал сервер.
type Frames = Arc<Mutex<Vec<(u8, Vec<u8>)>>>;

/// Сервер WebSocket: рукопожатие, затем каждое сообщение — обратно; кадры клиента — в запись.
fn serve_ws() -> (u16, Log, Frames) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (log, frames) = (Log::default(), Arc::new(Mutex::new(Vec::new())));
    let out = (port, log.clone(), frames.clone());
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let (log, frames) = (log.clone(), frames.clone());
            std::thread::spawn(move || {
                let Some(r) = read_request(&mut s) else { return };
                let key = r.headers.iter().find(|h| h.0.eq_ignore_ascii_case("sec-websocket-key")).map(|h| h.1.clone());
                log.lock().unwrap().push(r);
                let Some(key) = key else {
                    let _ = s.write_all(&answer("200 OK", &[("content-type", "text/html")], b"<!DOCTYPE html>").unwrap());
                    return;
                };
                let accept = crate::cdpnet::base64(&crate::netloader::tests::sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()));
                let head = format!("HTTP/1.1 101 Any phrase\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n");
                let _ = s.write_all(head.as_bytes());
                while let Some((opcode, data)) = client_frame(&mut s) {
                    frames.lock().unwrap().push((opcode, data.clone()));
                    let mut f = vec![0x80 | opcode, u8::try_from(data.len()).unwrap()];
                    f.extend_from_slice(&data);
                    let _ = s.write_all(&f);
                    if opcode == 8 {
                        return;
                    }
                }
            });
        }
    });
    out
}

/// Кадр клиента: короткая длина, маска.
fn client_frame(s: &mut std::net::TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut h = [0u8; 6];
    s.read_exact(&mut h).ok()?;
    let mut data = vec![0u8; usize::from(h[1] & 0x7f)];
    s.read_exact(&mut data).ok()?;
    data.iter_mut().enumerate().for_each(|(i, b)| *b ^= h[2 + i % 4]);
    Some((h[0] & 15, data))
}

/// WebSocket: рукопожатие и кадры обоих направлений — те же, что на сервере.
fn websocket_frames(open: Open) {
    let (port, log, frames) = serve_ws();
    let j = journal(BodyLimits::default());
    let mut p = open(port, "/", &j);
    let run = "new Promise(ok => {
        const w = new WebSocket(`ws://${location.host}/ws`); w.binaryType = 'arraybuffer'; let n = 0;
        w.onopen = () => { w.send('text \u{1f600}'); w.send(new Uint8Array([0, 255, 7])) };
        w.onmessage = () => { if (++n == 2) w.close(3001, 'bye') };
        w.onclose = e => ok(e.code + e.reason);
    })";
    assert_eq!(p.evaluate(run).unwrap(), "3001bye");
    let r = settled(&j, "/ws");
    let seen = log.lock().unwrap().iter().find(|s| s.line == "GET /ws HTTP/1.1").cloned().unwrap();
    assert_eq!((r.resource_type, &r.state, &r.request_headers), ("websocket", &NetState::Finished, &seen.headers));
    let shake = r.response.as_ref().unwrap();
    assert_eq!((shake.status, shake.status_text.as_str(), r.document), (101, "Any phrase", p.document_id()));
    assert_eq!(r.encoded_size, Some(0));
    assert!(j.frames(r.id, 0).iter().all(|(_, f)| f.event.is_none()));
    let all: Vec<_> = j.frames(r.id, 0).into_iter().map(|(_, f)| (f.direction, f.opcode, bytes(&f.data).to_vec())).collect();
    let side = |d| all.iter().filter(|f| f.0 == d).map(|f| (f.1, f.2.clone())).collect::<Vec<_>>();
    let server = frames.lock().unwrap().clone();
    assert_eq!(server.len(), 3);
    assert_eq!((side(Direction::Send), side(Direction::Receive), r.frames), (server.clone(), server, 6));
}

/// Отказ рукопожатия: в журнале — ответ сервера, как он пришёл, и документ страницы.
fn refused_socket(open: Open) {
    fn route(path: &str) -> Option<Vec<u8>> {
        match path {
            "/ws" => answer("403 Not Today", &[("x-why", "closed")], b""),
            _ => answer("200 OK", &[("content-type", "text/html")], b"<!DOCTYPE html>"),
        }
    }
    let (port, log) = serve(route);
    let j = journal(BodyLimits::default());
    let mut p = open(port, "/", &j);
    let run = "new Promise(ok => { new WebSocket(`ws://${location.host}/ws`).onclose = e => ok(String(e.code)) })";
    assert_eq!(p.evaluate(run).unwrap(), "1006");
    let r = settled(&j, "/ws");
    let a = r.response.as_ref().unwrap();
    assert_eq!((a.status, a.status_text.as_str()), (403, "Not Today"));
    assert!(a.headers.iter().any(|h| h.0.eq_ignore_ascii_case("x-why") && h.1 == "closed"), "{a:?}");
    let seen = log.lock().unwrap().iter().find(|s| s.line == "GET /ws HTTP/1.1").cloned().unwrap();
    assert_eq!(r.request_headers, seen.headers);
    assert!(matches!(r.state, NetState::Failed(_)), "{:?}", r.state);
    assert_eq!(r.document, settled(&j, "/").document);
}

/// Загрузка: разрешённая — с телом по обычным пределам, запрещённая тела не читала, и инструмент это говорит.
fn downloads(open: fn(untra_net::ClientBuilder, bool) -> Arc<dyn ResourceLoader>) {
    fn route(path: &str) -> Option<Vec<u8>> {
        let disposition = ("content-disposition", "attachment; filename=a.bin");
        match path {
            "/none" => answer("200 OK", &[disposition], b""),
            _ => answer("200 OK", &[disposition, ("content-encoding", "gzip")], &gzip(b"downloaded")),
        }
    }
    let (port, _) = serve(route);
    let wire = Some(gzip(b"downloaded").len() as u64);
    let get = |allowed: bool, limits: BodyLimits, path: &str| {
        let j = journal(limits);
        let opts = LoadOptions { loader: Some(open(client(), allowed)), net_journal: Some(j.clone()), ..LoadOptions::DEFAULT };
        let _ = Page::load_url(Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap(), opts);
        settled(&j, path)
    };

    let r = get(true, BodyLimits::default(), "/file");
    assert_eq!((&r.state, bytes(&r.response_body), r.decoded_size, r.encoded_size), (&NetState::Finished, &b"downloaded"[..], 10, wire));
    let r = get(true, BodyLimits { max_body: 4, ..BodyLimits::default() }, "/file");
    assert!(matches!(&r.response_body, Body::Truncated { kept, total: 10 } if ***kept == *b"down"), "{:?}", r.response_body);
    let r = get(true, BodyLimits::default(), "/none");
    assert_eq!((&r.state, r.decoded_size, r.encoded_size), (&NetState::Finished, 0, Some(0)), "пустая, но прочитана");

    let r = get(false, BodyLimits::default(), "/file");
    assert_eq!((&r.state, r.encoded_size), (&NetState::Finished, None));
    let shown = crate::pageop::capture::net_request(&r).response_body;
    assert!(matches!(shown, untra_mcp::Body::NotCollected(_)), "{shown:?}");
}

#[test]
fn downloads_direct() {
    downloads(|client, allowed| {
        let loader = NetLoader::start(client).unwrap();
        loader.allow_downloads(allowed);
        Arc::new(loader)
    })
}

#[test]
fn downloads_engine() {
    downloads(|client, allowed| {
        let loader = NetLoader::start(client).unwrap();
        loader.allow_downloads(allowed);
        crate::engine::tests::loader_on(crate::broker::tests::engine_end_of(Arc::new(loader)))
    })
}

/// EventSource: события потока — кадрами по мере прихода; тело — как пришло.
fn eventsource_frames(open: Open) {
    const STREAM: &[u8] = b"\xEF\xBB\xBFdata: one\n\n: note\nevent: e\rdata: two\r\ndata:three\r\n\r\nid: 7\n\ndata\n\ndatax: no\n\nevent: lost\n\nevent:\ndata: after\n\ndata: cut";
    fn route(path: &str) -> Option<Vec<u8>> {
        match path {
            "/" => answer("200 OK", &[("content-type", "text/html")], b"<!DOCTYPE html>"),
            "/es" => answer("200 OK", &[("content-type", "text/event-stream")], STREAM),
            _ => None,
        }
    }
    let (port, _) = serve(route);
    let j = journal(BodyLimits::default());
    let mut p = open(port, "/", &j);
    let run = "new Promise(ok => {
        const s = new EventSource('/es'), got = [], on = e => got.push(e.type, e.data); s.onmessage = on;
        s.addEventListener('e', on); s.addEventListener('lost', on); s.onerror = () => { s.close(); ok(JSON.stringify(got)) };
    })";
    let got = p.evaluate(run).unwrap();
    let r = settled(&j, "/es");
    assert_eq!((r.resource_type, bytes(&r.response_body)), ("eventsource", STREAM));
    let frames: Vec<_> = j.frames(r.id, 0).into_iter().flat_map(|(_, f)| [f.event.clone().unwrap(), String::from_utf8(bytes(&f.data).to_vec()).unwrap()]).collect();
    assert_eq!(frames, ["message", "one", "e", "two\nthree", "message", "", "message", "after"]);
    // Страница получила те же события.
    assert_eq!(got, "[\"message\",\"one\",\"e\",\"two\\nthree\",\"message\",\"\",\"message\",\"after\"]");
}

/// Источник и место в скрипте: страница, вложенный кадр, воркер.
fn sources_and_initiators(open: Open) {
    fn route(path: &str) -> Option<Vec<u8>> {
        let html = [("content-type", "text/html")];
        match path {
            "/" => answer("200 OK", &html, b"<!DOCTYPE html><img src=/p.png>\n<script>\n  fetch('/p')\n</script><iframe src=/f></iframe><script>new Worker('/w.js'); new Worker('/m.js', {type: 'module'})</script>"),
            "/f" => answer("200 OK", &html, b"<!DOCTYPE html><img src=/f.png><script>fetch('/in-frame')</script>"),
            "/w.js" => answer("200 OK", &[("content-type", "text/javascript")], b"\nfetch('/in-worker').then(() => close())"),
            "/m.js" => answer("200 OK", &[("content-type", "text/javascript")], b"import '/dep.js';\n\nawait import('/dyn.js'); close()"),
            "/dep.js" | "/dyn.js" => answer("200 OK", &[("content-type", "text/javascript")], b"1"),
            _ => answer("200 OK", &[], b"x"),
        }
    }
    let (port, _) = serve(route);
    let j = journal(BodyLimits::default());
    let p = open(port, "/", &j);
    let at = |p: &str| Some(format!("http://127.0.0.1:{port}{p}"));
    let of = |p: &str| {
        let r = settled(&j, p);
        (r.source, r.initiator.kind, r.initiator.url.clone(), r.initiator.line)
    };
    assert_eq!(of("/"), (NetSource::Page, "other", None, None));
    assert_eq!(of("/p.png"), (NetSource::Page, "parser", at("/"), None));
    assert_eq!(of("/p"), (NetSource::Page, "script", at("/"), Some(3)));
    assert_eq!(settled(&j, "/p").initiator.column, Some(3));
    let NetSource::Frame(n) = of("/f.png").0 else { panic!("{:?}", of("/f.png")) };
    assert!(n > 0);
    assert_eq!(of("/f.png"), (NetSource::Frame(n), "parser", at("/f"), None));
    assert_eq!(of("/in-frame"), (NetSource::Frame(n), "script", at("/f"), Some(1)));
    assert_eq!(of("/f"), (NetSource::Frame(n), "parser", at("/"), None));
    // Номер воркер получает с готовым скриптом: сам скрипт — запрос страницы, а порядок номеров — порядок загрузки.
    assert_eq!((of("/w.js").0, of("/m.js").0), (NetSource::Page, NetSource::Page));
    let (NetSource::Worker(w), NetSource::Worker(m)) = (of("/in-worker").0, of("/dep.js").0) else { panic!("{:?}", records(&j)) };
    assert_eq!((w.min(m), w.max(m)), (1, 2));
    assert_eq!(of("/in-worker"), (NetSource::Worker(w), "script", at("/w.js"), Some(2)));
    assert_eq!(of("/dep.js"), (NetSource::Worker(m), "script", at("/m.js"), None));
    assert_eq!(of("/dyn.js"), (NetSource::Worker(m), "script", at("/m.js"), Some(3)));
    assert_eq!(documents(&j), [p.document_id()]);
}

/// Уход со страницы закрывает её запросы отменой, `keepalive` доживает до ответа; номера — на всю сессию.
fn leaving_the_page(open: Open) {
    fn route(path: &str) -> Option<Vec<u8>> {
        if path != "/" {
            std::thread::sleep(Duration::from_millis(500));
        }
        answer("200 OK", &[("content-type", "text/html")], b"<!DOCTYPE html>")
    }
    let (port, log) = serve(route);
    let j = journal(BodyLimits::default());
    let mut p = open(port, "/", &j);
    p.evaluate("fetch('/left').catch(() => 0); fetch('/kept', {keepalive: true}); document.head.append(Object.assign(document.createElement('link'), {rel: 'stylesheet', href: '/left.css'})); 1").unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while log.lock().unwrap().len() < 4 {
        assert!(Instant::now() < until, "{:?}", log.lock().unwrap());
        std::thread::sleep(Duration::from_millis(5));
    }
    let first = p.document_id();
    drop(p);
    let state = |p: &str| records(&j).iter().find(|r| r.url.ends_with(p)).unwrap().state.clone();
    assert_eq!((state("/left"), state("/left.css"), state("/kept")), (NetState::Cancelled, NetState::Cancelled, NetState::Pending));
    let last = records(&j).last().unwrap().id;
    let q = open(port, "/?second", &j);
    let next = records(&j).into_iter().find(|r| r.url.ends_with("/?second")).unwrap();
    assert_eq!((next.id, next.state.clone()), (last + 1, NetState::Finished));
    assert_eq!((next.document, documents(&j)), (q.document_id(), vec![first, q.document_id()]));
    let kept = settled(&j, "/kept");
    assert_eq!((&kept.state, bytes(&kept.response_body)), (&NetState::Finished, &b"<!DOCTYPE html>"[..]));
}

/// CORS-preflight — отдельная запись перед запросом; после отказа сам запрос в сеть не уходит.
fn preflights(open: Open) {
    fn route(path: &str) -> Option<Vec<u8>> {
        let allow = ("access-control-allow-origin", "*");
        match path {
            "/" => answer("200 OK", &[("content-type", "text/html")], b"<!DOCTYPE html>"),
            "/yes" => answer("200 OK", &[allow, ("access-control-allow-headers", "x-q")], b"yes"),
            _ => answer("403 Forbidden", &[], b""),
        }
    }
    let (page, _) = serve(route);
    let (other, log) = serve(route);
    let j = journal(BodyLimits::default());
    let mut p = open(page, "/", &j);
    let run = format!("Promise.all(['yes', 'no'].map(u => fetch('http://127.0.0.1:{other}/' + u, {{headers: {{'x-q': '1'}}}}).then(r => r.text(), e => e.name))).then(a => a.join())");
    assert_eq!(p.evaluate(&run).unwrap(), "yes,TypeError");
    let of = |path: &str| records(&j).into_iter().filter(|r| r.url.ends_with(path)).map(|r| ((r.method.clone(), r.resource_type), r)).collect::<std::collections::HashMap<_, _>>();
    let (get, options) = (("GET".to_string(), "fetch"), ("OPTIONS".to_string(), "preflight"));
    let (yes, no) = (of("/yes"), of("/no"));
    assert_eq!((yes.len(), no.len()), (2, 2));
    let seen = |line: &str| log.lock().unwrap().iter().find(|s| s.line == format!("{line} HTTP/1.1")).map(|s| s.headers.clone());
    assert_eq!(Some(yes[&options].request_headers.clone()), seen("OPTIONS /yes"));
    assert_eq!(Some(yes[&get].request_headers.clone()), seen("GET /yes"));
    assert_eq!((yes[&options].response.as_ref().unwrap().status, &yes[&options].state), (200, &NetState::Finished));
    assert_eq!((yes[&options].initiator.kind, yes[&get].initiator.kind), ("preflight", "script"));
    assert_eq!(no[&options].response.as_ref().unwrap().status, 403);
    assert!(!no[&get].headers_sent && no[&get].response.is_none() && matches!(no[&get].state, NetState::Failed(_)), "{:?}", no[&get]);
    assert_eq!(seen("GET /no"), None);
    assert_eq!(documents(&j), [p.document_id()]);
}

pub(super) fn brotli(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    brotli::CompressorWriter::new(&mut out, 4096, 5, 20).write_all(b).unwrap();
    out
}

/// Сжатый ответ: тело — распакованное, размеры — провода и распакованный.
fn encodings(open: Open) {
    fn packed(path: &str) -> (&'static str, Vec<u8>) {
        match path {
            "/gzip" => ("gzip", gzip(CSS)),
            "/br" => ("br", brotli(CSS)),
            _ => ("zstd", zstd::encode_all(CSS, 3).unwrap()),
        }
    }
    fn route(path: &str) -> Option<Vec<u8>> {
        if path == "/" {
            return answer("200 OK", &[("content-type", "text/html")], b"<!DOCTYPE html>");
        }
        let (coding, body) = packed(path);
        answer("200 OK", &[("content-type", "text/plain"), ("content-encoding", coding)], &body)
    }
    let (port, _) = serve(route);
    let j = journal(BodyLimits::default());
    let mut p = open(port, "/", &j);
    for path in ["/gzip", "/br", "/zstd"] {
        assert_eq!(p.evaluate(&format!("fetch('{path}').then(r => r.text()).then(t => t.length)")).unwrap(), CSS.len().to_string());
        let r = settled(&j, path);
        assert_eq!((bytes(&r.response_body), r.decoded_size, r.encoded_size), (CSS, CSS.len() as u64, Some(packed(path).1.len() as u64)), "{path}");
        let reply = r.response.as_ref().unwrap();
        assert!(reply.headers.contains(&("content-encoding".into(), packed(path).0.into())), "{path}: {reply:?}");
    }
}

/// Ответ из кэша: запись есть, помечена, тело то же, на сервер запрос не ушёл.
fn cached(open: Open) {
    fn route(path: &str) -> Option<Vec<u8>> {
        match path {
            "/" => answer("200 OK", &[("content-type", "text/html")], b"<!DOCTYPE html>"),
            _ => answer("200 OK", &[("cache-control", "max-age=600"), ("content-type", "text/plain")], b"kept"),
        }
    }
    let (port, log) = serve(route);
    let j = journal(BodyLimits::default());
    let mut p = open(port, "/", &j);
    let get = "fetch('/kept').then(r => r.text())";
    assert_eq!(p.evaluate(get).unwrap(), "kept");
    settled(&j, "/kept");
    assert_eq!(p.evaluate(get).unwrap(), "kept");
    let until = Instant::now() + Duration::from_secs(5);
    let both = loop {
        let all: Vec<_> = records(&j).into_iter().filter(|r| r.url.ends_with("/kept")).collect();
        if all.len() == 2 && all.iter().all(|r| r.state == NetState::Finished) {
            break all;
        }
        assert!(Instant::now() < until, "{all:?}");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(log.lock().unwrap().iter().filter(|s| s.line.contains("/kept")).count(), 1);
    assert_eq!((both[0].from_cache, both[1].from_cache), (false, true));
    assert_eq!((both[0].headers_sent, both[1].headers_sent), (true, false));
    assert_eq!((bytes(&both[0].response_body), bytes(&both[1].response_body)), (&b"kept"[..], &b"kept"[..]));
}

/// Отмена посреди тела: пришедшая часть остаётся в записи.
fn aborted_body(open: Open) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            std::thread::spawn(move || {
                let Some(r) = read_request(&mut s) else { return };
                if r.line.starts_with("GET / ") {
                    let _ = s.write_all(&answer("200 OK", &[("content-type", "text/html")], b"<!DOCTYPE html>").unwrap());
                    return;
                }
                // Значок страница ждёт до покоя: бесконечный ответ — только пути случая.
                if !r.line.starts_with("GET /long ") {
                    return;
                }
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 1000\r\n\r\npart");
                // Соединение держится до разрыва клиентом.
                let _ = s.read(&mut [0u8; 1]);
            });
        }
    });
    let j = journal(BodyLimits::default());
    let mut p = open(port, "/", &j);
    let run = "(async () => {
        const c = new AbortController(), r = await fetch('/long', {signal: c.signal}), b = r.body.getReader();
        const {value} = await b.read(); c.abort();
        return value.length + await b.read().catch(e => e.name);
    })()";
    assert_eq!(p.evaluate(run).unwrap(), "4AbortError");
    let r = settled(&j, "/long");
    assert_eq!((&r.state, r.response.as_ref().unwrap().status, bytes(&r.response_body)), (&NetState::Cancelled, 200, &b"part"[..]));
    assert_eq!(r.encoded_size, Some(4));
}
