//! `Network.setExtraHTTPHeaders` и `Network.webSocket*` режима `untra cdp` на странице потока и процесса движка. Ожидания сняты
//! с Chrome for Testing 157 (Linux, `--headless=new`, тот же сервер и страница): заменяет одноимённый заголовок, действует на
//! навигацию, подресурсы, `fetch()` и предварительный запрос CORS (`Access-Control-Request-Headers`), пустой объект снимает,
//! `Network.disable` сбрасывает; у сокета — `webSocketCreated`, кадры (`opcode` 1/2, `mask` у отправленных, двоичные в base64,
//! пустые с пустой нагрузкой), `webSocketFrameError` у отказа рукопожатия, затем `webSocketClosed`.
//! Рукопожатие (`webSocketWillSendHandshakeRequest`, `webSocketHandshakeResponseReceived`) — после `webSocketCreated`, по
//! заголовкам, которые отдала сеть; у отказа рукопожатия есть только первое.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

struct Cdp {
    child: Child,
    port: u16,
    _stderr: BufReader<std::process::ChildStderr>,
}

impl Drop for Cdp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(engine: &str) -> Cdp {
    let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .args(["cdp", "--profile", PROFILE, "--allow-private", "--port", "0", "--engine", engine])
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    while stderr.read_line(&mut line).unwrap() > 0 && line.starts_with("untra: warning:") {
        line.clear();
    }
    assert!(line.starts_with("untra cdp: ws://"), "{line}");
    let port = line.split_once("ws://").unwrap().1.split('/').next().unwrap().rsplit(':').next().unwrap().parse().unwrap_or_else(|_| panic!("{line}"));
    Cdp { child, port, _stderr: stderr }
}

fn connect(cdp: &Cdp) -> TcpStream {
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    write!(s, "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", cdp.port).unwrap();
    let mut r = String::new();
    s.read_to_string(&mut r).unwrap();
    let v: Value = serde_json::from_str(r.split_once("\r\n\r\n").unwrap().1).unwrap();
    let ws = v["webSocketDebuggerUrl"].as_str().unwrap().to_string();
    let path = ws.split_once(&format!("127.0.0.1:{}", cdp.port)).unwrap().1.to_string();
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", cdp.port).unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    s
}

fn send(s: &mut TcpStream, v: Value) {
    let p = v.to_string().into_bytes();
    let mask = [1u8, 2, 3, 4];
    let mut f = vec![0x81];
    match p.len() {
        n if n < 126 => f.push(0x80 | n as u8),
        n => {
            f.push(0x80 | 126);
            f.extend_from_slice(&(n as u16).to_be_bytes());
        }
    }
    f.extend_from_slice(&mask);
    f.extend(p.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    s.write_all(&f).unwrap();
}

fn recv(s: &mut TcpStream) -> Value {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).unwrap();
    let len = match h[1] & 0x7F {
        126 => {
            let mut l = [0u8; 2];
            s.read_exact(&mut l).unwrap();
            u16::from_be_bytes(l) as usize
        }
        127 => {
            let mut l = [0u8; 8];
            s.read_exact(&mut l).unwrap();
            u64::from_be_bytes(l) as usize
        }
        n => n as usize,
    };
    let mut p = vec![0u8; len];
    s.read_exact(&mut p).unwrap();
    serde_json::from_slice(&p).unwrap()
}

fn call(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> (Vec<Value>, Value) {
    send(s, json!({"id": id, "method": method, "params": params, "sessionId": sid}));
    let mut events = Vec::new();
    loop {
        let v = recv(s);
        if v["id"] == id {
            return (events, v);
        }
        events.push(v);
    }
}

fn ok(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> Vec<Value> {
    let (evs, r) = call(s, id, sid, method, params);
    assert!(r["error"].is_null(), "{method}: {r}");
    evs
}

fn err(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> String {
    let (_, r) = call(s, id, sid, method, params);
    r["error"]["data"].as_str().or(r["error"]["message"].as_str()).unwrap_or_else(|| panic!("{method}: нет ошибки: {r}")).to_string()
}

fn open(s: &mut TcpStream) -> String {
    send(s, json!({"id": 1, "method": "Target.createTarget", "params": {"url": "about:blank"}}));
    let tid = loop {
        let v = recv(s);
        if v["id"] == 1 {
            break v["result"]["targetId"].as_str().unwrap_or_else(|| panic!("{v}")).to_string();
        }
    };
    send(s, json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": tid, "flatten": true}}));
    loop {
        let v = recv(s);
        if v["id"] == 2 {
            return v["result"]["sessionId"].as_str().unwrap().to_string();
        }
    }
}

/// События до `Page.frameStoppedLoading` после `Page.navigate`.
fn navigate(s: &mut TcpStream, id: i64, sid: &str, url: &str) -> Vec<Value> {
    let (mut evs, r) = call(s, id, sid, "Page.navigate", json!({"url": url}));
    assert!(r["error"].is_null() && r["result"]["errorText"].is_null(), "{r}");
    loop {
        let e = recv(s);
        let done = e["method"] == "Page.frameStoppedLoading";
        evs.push(e);
        if done {
            return evs;
        }
    }
}

fn eval(s: &mut TcpStream, id: i64, sid: &str, expr: &str) -> Value {
    let (_, r) = call(s, id, sid, "Runtime.evaluate", json!({"expression": expr, "returnByValue": true, "awaitPromise": true}));
    assert!(r["error"].is_null() && r["result"]["exceptionDetails"].is_null(), "{r}");
    r["result"]["result"]["value"].clone()
}

/// Запрос сервера: путь, метод и заголовки по порядку с исходным регистром.
type Seen = Arc<Mutex<Vec<(String, String, Vec<(String, String)>)>>>;

type Head = (String, String, Vec<(String, String)>);

fn read_head(s: &mut TcpStream) -> Option<Head> {
    let mut data = Vec::new();
    let mut b = [0u8; 1];
    while !data.ends_with(b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(0) | Err(_) => return None,
            Ok(_) => data.push(b[0]),
        }
    }
    let text = String::from_utf8_lossy(&data).to_string();
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path) = (first.next()?.to_string(), first.next()?.to_string());
    let headers = lines.filter_map(|l| l.split_once(": ")).map(|(n, v)| (n.to_string(), v.to_string())).collect();
    Some((method, path, headers))
}

fn frame(op: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![0x80 | op, payload.len() as u8];
    f.extend_from_slice(payload);
    f
}

/// Кадр клиента (маска обязательна): `(opcode, нагрузка)`.
fn read_client_frame(s: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).ok()?;
    assert!(h[1] & 0x80 != 0);
    let mut len = [0u8; 8];
    let n = match h[1] & 0x7F {
        126 => 2,
        127 => 8,
        n => {
            len[7] = n;
            0
        }
    };
    s.read_exact(&mut len[8 - n..]).ok()?;
    let mut mask = [0u8; 4];
    s.read_exact(&mut mask).ok()?;
    let mut p = vec![0u8; u64::from_be_bytes(len) as usize];
    s.read_exact(&mut p).ok()?;
    p.iter_mut().enumerate().for_each(|(i, b)| *b ^= mask[i % 4]);
    Some((h[0] & 15, p))
}

pub(crate) fn accept(key: &str) -> String {
    // Ключ страницы случаен, ответ вычисляется: SHA-1 по FIPS 180-4.
    let mut data = key.as_bytes().to_vec();
    data.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64(&sha1(&data))
}

fn sha1(msg: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut m = msg.to_vec();
    m.push(0x80);
    while m.len() % 64 != 56 {
        m.push(0);
    }
    m.extend_from_slice(&((msg.len() as u64) * 8).to_be_bytes());
    for c in m.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(c[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut cc, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & cc) | (!b & d), 0x5A827999),
                20..=39 => (b ^ cc ^ d, 0x6ED9EBA1),
                40..=59 => ((b & cc) | (b & d) | (cc & d), 0x8F1BBCDC),
                _ => (b ^ cc ^ d, 0xCA62C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            (e, d, cc, b, a) = (d, cc, b.rotate_left(30), a, t);
        }
        for (x, y) in h.iter_mut().zip([a, b, cc, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

/// Сообщения сокета `?big`, каждое больше кадра связи с движком (64 МиБ): текст, у которого граница двухбайтной буквы не
/// совпадает с круглой длиной, и двоичное.
fn big_messages() -> [(u8, Vec<u8>); 2] {
    let text = format!("a{}", "я".repeat(BIG / 2));
    let mut binary = vec![7; BIG];
    binary[BIG - 1] = 9;
    [(1, text.into_bytes()), (2, binary)]
}

const BIG: usize = 65 << 20;

/// Сервер: `/` — страница (скрипт по `?` в запросе), `/sock` — эхо-сокет (после четырёх кадров клиента шлёт четыре свои; с
/// `?srvclose` затем закрывает сам, иначе ждёт закрытия клиента; с `?big` шлёт [`big_messages`] и Close 1000; с `?sum` отвечает длиной и суммой байт сообщения), `/nope` — отказ рукопожатия 404, `/redir?x` —
/// редирект на `/to?x`, `/w.js` — воркер, остальное — `ok`.
fn site(page: &'static str) -> (u16, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let log = log.clone();
            std::thread::spawn(move || {
                while let Some((method, path, headers)) = read_head(&mut s) {
                    if method == "POST" {
                        let n = header(&headers, "content-length").first().and_then(|v| v.parse().ok()).unwrap_or(0);
                        if s.read_exact(&mut vec![0; n]).is_err() {
                            return;
                        }
                    }
                    log.lock().unwrap().push((method.clone(), path.clone(), headers.clone()));
                    if path.starts_with("/sock") || path.starts_with("/nope") {
                        if path.starts_with("/nope") {
                            let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                            return;
                        }
                        let key = headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("sec-websocket-key")).map(|(_, v)| v.clone()).unwrap_or_default();
                        // `?dup` — повтор имени в ответе, `?cookie` — `Set-Cookie` в ответе.
                        let mut more = String::new();
                        if path.contains("dup") {
                            more += "X-Dup: a\r\nX-Dup: b\r\n";
                        }
                        if path.contains("cookie") {
                            more += "Set-Cookie: wsck=9; HttpOnly\r\nSet-Cookie: wsvis=8\r\n";
                        }
                        let _ = write!(s, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n{more}\r\n", accept(&key));
                        if path.contains("big") {
                            for (op, body) in big_messages() {
                                let mut f = vec![0x80 | op, 127];
                                f.extend_from_slice(&(body.len() as u64).to_be_bytes());
                                let _ = s.write_all(&f).and_then(|()| s.write_all(&body));
                            }
                            let _ = s.write_all(&frame(8, &[0x03, 0xe8]));
                            let _ = read_client_frame(&mut s);
                            return;
                        }
                        if path.contains("sum") {
                            // Сообщение клиента бывает в нескольких кадрах.
                            let (mut n, mut sum) = (0, 0u64);
                            while let Some((op, body)) = read_client_frame(&mut s) {
                                if op == 8 {
                                    let _ = s.write_all(&frame(8, &[0x03, 0xe8]));
                                    return;
                                }
                                n += body.len();
                                sum += body.iter().map(|&b| u64::from(b)).sum::<u64>();
                                if n >= BIG || n == 1 {
                                    let _ = s.write_all(&frame(1, format!("{n}:{sum}").as_bytes()));
                                    (n, sum) = (0, 0);
                                }
                            }
                            return;
                        }
                        for _ in 0..4 {
                            if read_client_frame(&mut s).is_none() {
                                return;
                            }
                        }
                        for f in [frame(1, b"srvtxt"), frame(1, b""), frame(2, &[9, 0, 200]), frame(2, b"")] {
                            let _ = s.write_all(&f);
                        }
                        if path.contains("srvclose") {
                            // Своё закрытие; на ответное клиента второго не шлём, соединение закрываем.
                            let _ = s.write_all(&frame(8, &[0x03, 0xe9]));
                            let _ = read_client_frame(&mut s);
                            return;
                        }
                        while let Some((op, _)) = read_client_frame(&mut s) {
                            if op == 8 {
                                let _ = s.write_all(&frame(8, &[0x03, 0xe8]));
                                return;
                            }
                        }
                        return;
                    }
                    if let Some(q) = path.strip_prefix("/redir?") {
                        let _ = write!(s, "HTTP/1.1 302 Found\r\nLocation: /to?{q}\r\nContent-Length: 0\r\n\r\n");
                        continue;
                    }
                    let (ty, body): (&str, &[u8]) = match path.as_str() {
                        "/" => ("text/html", page.as_bytes()),
                        p if p.starts_with("/w.js") => ("text/javascript", WORKER.as_bytes()),
                        p if p.starts_with("/i.png") => ("image/png", PNG),
                        _ => ("text/plain", b"ok"),
                    };
                    let cors = if path.starts_with("/x") { "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: *\r\n" } else { "" };
                    // Одной записью: вторая ждала бы отложенного подтверждения первой (десятки мс на ответ).
                    let mut answer = format!("HTTP/1.1 200 OK\r\nContent-Type: {ty}\r\n{cors}Content-Length: {}\r\nCache-Control: no-store\r\n\r\n", body.len()).into_bytes();
                    answer.extend_from_slice(body);
                    let _ = s.write_all(&answer);
                }
            });
        }
    });
    (port, seen)
}

/// Картинка 1×1.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\0\0\0\0:~\x9bU\0\0\0\nIDATx\x9cc`\0\0\0\x02\0\x01H\xaf\xa4q\0\0\0\0IEND\xaeB`\x82";

fn header<'a>(h: &'a [(String, String)], name: &str) -> Vec<&'a str> {
    h.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).collect()
}

fn requests(seen: &Seen, path: &str) -> Vec<(String, Vec<(String, String)>)> {
    seen.lock().unwrap().iter().filter(|(_, p, _)| p == path).map(|(m, _, h)| (m.clone(), h.clone())).collect()
}

/// Воркер `/w.js?k`: `fetch` `/wf?k`, затем сокет `/sock?wk`; итог сокета — сообщением.
const WORKER: &str = "const k = location.search.slice(1); fetch('/wf?' + k).then(r => r.text()).then(() => {\
    const w = new WebSocket('ws://' + location.host + '/sock?w' + k); w.onopen = () => { w.close(); postMessage('open'); }; w.onerror = () => postMessage('err'); });";

const HEADERS_PAGE: &str = "<!DOCTYPE html><title>h</title><img src=\"/i.png\">";

fn extra_headers(engine: &str) {
    let (port, seen) = site(HEADERS_PAGE);
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    let origin = format!("http://127.0.0.1:{port}");
    ok(&mut s, 10, &sid, "Page.enable", json!({}));
    ok(&mut s, 11, &sid, "Network.enable", json!({}));
    // Без вызова метода запросы прежние.
    navigate(&mut s, 12, &sid, &format!("{origin}/"));
    eval(&mut s, 13, &sid, "fetch('/base?1').then(r => r.text())");
    let base_doc = requests(&seen, "/").pop().unwrap().1;
    let base_fetch = requests(&seen, "/base?1").pop().unwrap().1;
    assert!(header(&base_doc, "x-extra").is_empty() && header(&base_fetch, "x-extra").is_empty());

    // Проверки параметров как у `NetworkHandler::SetExtraHTTPHeaders`.
    assert_eq!(err(&mut s, 14, &sid, "Network.setExtraHTTPHeaders", json!({"headers": {"X-A": 1}})), "Invalid header value, string expected");
    assert_eq!(err(&mut s, 15, &sid, "Network.setExtraHTTPHeaders", json!({"headers": {"bad name": "1"}})), "Invalid header name");
    assert_eq!(err(&mut s, 16, &sid, "Network.setExtraHTTPHeaders", json!({"headers": {"X-A": "a\nb"}})), "Invalid header value");

    ok(&mut s, 17, &sid, "Network.setExtraHTTPHeaders", json!({"headers": {"X-Extra": "one", "accept-language": "xx", "Referer": "http://r.example/", "X-B": "2"}}));
    navigate(&mut s, 18, &sid, &format!("{origin}/"));
    eval(&mut s, 19, &sid, &format!("Promise.all([fetch('/f').then(r => r.text()), fetch('http://localhost:{port}/x').then(r => r.text())])"));
    let doc = requests(&seen, "/").pop().unwrap().1;
    let img = requests(&seen, "/i.png").pop().unwrap().1;
    let fetched = requests(&seen, "/f").pop().unwrap().1;
    for (what, h) in [("документ", &doc), ("картинка", &img), ("fetch", &fetched)] {
        assert_eq!(header(h, "x-extra"), ["one"], "{what}: {h:?}");
        assert_eq!(header(h, "x-b"), ["2"], "{what}");
        // Одноимённый заголовок заменён, а не продублирован.
        assert_eq!(header(h, "accept-language"), ["xx"], "{what}");
        assert_eq!(header(h, "referer"), ["http://r.example/"], "{what}");
    }
    // Предварительный запрос CORS видит заголовки как заголовки автора (Chrome: `Access-Control-Request-Headers: x-b,x-extra`).
    let pre = requests(&seen, "/x").into_iter().find(|(m, _)| m == "OPTIONS").expect("preflight").1;
    assert_eq!(header(&pre, "access-control-request-headers"), ["x-b,x-extra"]);
    // Рукопожатие WebSocket: те же заголовки, одноимённый заменён, заголовки рукопожатия не тронуты.
    eval(&mut s, 29, &sid, &format!("new Promise(r => {{ const w = new WebSocket('ws://127.0.0.1:{port}/sock'); w.onopen = () => {{ w.close(); r(1); }}; }})"));
    let up = requests(&seen, "/sock").pop().unwrap().1;
    assert_eq!(header(&up, "x-extra"), ["one"], "{up:?}");
    assert_eq!(header(&up, "x-b"), ["2"]);
    assert_eq!(header(&up, "accept-language"), ["xx"]);
    assert_eq!(header(&up, "upgrade"), ["websocket"]);
    // `requestWillBeSent` показывает заголовки сессии (как Chrome).
    send(&mut s, json!({"id": 30, "method": "Runtime.evaluate", "params": {"expression": "fetch('/rws').then(r => r.text())", "awaitPromise": true}, "sessionId": sid}));
    let will = loop {
        let e = recv(&mut s);
        if e["method"] == "Network.requestWillBeSent" && e["params"]["request"]["url"].as_str().is_some_and(|u| u.ends_with("/rws")) {
            break e;
        }
    };
    assert_eq!(will["params"]["request"]["headers"]["X-Extra"], "one", "{will}");
    assert_eq!(will["params"]["request"]["headers"]["Referer"], "http://r.example/");
    loop {
        if recv(&mut s)["id"] == 30 {
            break;
        }
    }
    // Перенос на следующие навигации до замены: тот же набор действует, пока сессия не заменила или не сняла.
    ok(&mut s, 20, &sid, "Network.setExtraHTTPHeaders", json!({"headers": {"X-Extra": "two"}}));
    eval(&mut s, 21, &sid, "fetch('/g').then(r => r.text())");
    let g = requests(&seen, "/g").pop().unwrap().1;
    assert_eq!(header(&g, "x-extra"), ["two"]);
    assert!(header(&g, "x-b").is_empty());
    // Пустой объект снимает: запрос побайтно как до вызова (кроме пути).
    ok(&mut s, 22, &sid, "Network.setExtraHTTPHeaders", json!({"headers": {}}));
    eval(&mut s, 23, &sid, "fetch('/base?2').then(r => r.text())");
    navigate(&mut s, 24, &sid, &format!("{origin}/"));
    let cleared = requests(&seen, "/base?2").pop().unwrap().1;
    assert_eq!(cleared, base_fetch);
    assert_eq!(requests(&seen, "/").pop().unwrap().1, base_doc);
    // `Network.disable` сбрасывает набор; следующий `enable` его не возвращает.
    ok(&mut s, 25, &sid, "Network.setExtraHTTPHeaders", json!({"headers": {"X-Extra": "three"}}));
    ok(&mut s, 26, &sid, "Network.disable", json!({}));
    ok(&mut s, 27, &sid, "Network.enable", json!({}));
    eval(&mut s, 28, &sid, "fetch('/h').then(r => r.text())");
    assert!(header(&requests(&seen, "/h").pop().unwrap().1, "x-extra").is_empty());
}

#[test]
fn extra_headers_thread() {
    extra_headers("thread");
}

#[test]
fn extra_headers_process() {
    extra_headers("process");
}

const WS_PAGE: &str = "<!DOCTYPE html><title>w</title>";

/// Сокет страницы; `client_close` — закрывает страница, `path` — адрес на сервере.
fn socket_events(s: &mut TcpStream, sid: &str, port: u16, path: &str, client_close: bool) -> Vec<Value> {
    let script = format!(
        "window.n = 0; window.ws = new WebSocket('ws://127.0.0.1:{port}{path}'); ws.binaryType = 'arraybuffer';\
         ws.onopen = () => {{ ws.send('txt'); ws.send(''); ws.send(new Uint8Array([1, 2, 255])); ws.send(new Uint8Array([])); }};\
         ws.onmessage = () => {{ if (++n == 4 && {client_close}) ws.close(1000, 'bye'); }}; 1"
    );
    let (pre, r) = call(s, 40, sid, "Runtime.evaluate", json!({"expression": script, "returnByValue": true}));
    assert!(r["error"].is_null(), "{r}");
    let mut out: Vec<Value> = pre.into_iter().filter(|e| e["method"].as_str().unwrap_or("").starts_with("Network.webSocket")).collect();
    if out.last().is_some_and(|e| e["method"] == "Network.webSocketClosed") {
        return out;
    }
    loop {
        let e = recv(s);
        let m = e["method"].as_str().unwrap_or("").to_string();
        if m.starts_with("Network.webSocket") {
            let last = m == "Network.webSocketClosed";
            out.push(e);
            if last {
                return out;
            }
        }
    }
}

fn names(evs: &[Value]) -> Vec<String> {
    evs.iter().map(|e| e["method"].as_str().unwrap().trim_start_matches("Network.").to_string()).collect()
}

fn frames(evs: &[Value], method: &str) -> Vec<(u64, bool, String)> {
    evs.iter().filter(|e| e["method"] == method).map(|e| (e["params"]["response"]["opcode"].as_u64().unwrap(), e["params"]["response"]["mask"].as_bool().unwrap(), e["params"]["response"]["payloadData"].as_str().unwrap().to_string())).collect()
}

fn websocket(engine: &str) {
    let (port, _seen) = site(WS_PAGE);
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 10, &sid, "Page.enable", json!({}));
    navigate(&mut s, 11, &sid, &format!("http://127.0.0.1:{port}/"));
    // До `Network.enable` событий нет, сокет работает.
    assert_eq!(eval(&mut s, 12, &sid, &format!("new Promise(r => {{ const w = new WebSocket('ws://127.0.0.1:{port}/sock'); w.onopen = () => {{ w.send('a'); w.send(''); w.send('b'); w.send('c'); }}; w.onmessage = e => {{ w.close(); r(e.data); }}; }})")), "srvtxt");
    ok(&mut s, 13, &sid, "Network.enable", json!({}));

    // Закрытие клиентом: форма и порядок Chrome (без кадров закрытия).
    let evs = socket_events(&mut s, &sid, port, "/sock", true);
    let n = names(&evs);
    assert_eq!(n.first().map(String::as_str), Some("webSocketCreated"), "{n:?}");
    assert_eq!(n.last().map(String::as_str), Some("webSocketClosed"), "{n:?}");
    assert_eq!(evs[0]["params"]["url"], format!("ws://127.0.0.1:{port}/sock"));
    assert_eq!(evs[0]["params"]["initiator"]["type"], "script");
    assert_eq!(n.iter().filter(|m| *m == "webSocketCreated" || *m == "webSocketClosed").count(), 2);
    // Рукопожатие: сразу после создания, значения из настоящего обмена.
    assert_eq!(n[1], "webSocketWillSendHandshakeRequest", "{n:?}");
    assert_eq!(n[2], "webSocketHandshakeResponseReceived", "{n:?}");
    let req = &evs[1]["params"]["request"]["headers"];
    assert_eq!(req["Upgrade"], "websocket");
    assert_eq!(req["Host"], format!("127.0.0.1:{port}"));
    assert!(req["Sec-WebSocket-Key"].as_str().is_some_and(|k| k.len() == 24), "{req}");
    assert!(evs[1]["params"]["wallTime"].is_f64());
    let res = &evs[2]["params"]["response"];
    assert_eq!((res["status"].as_u64(), res["statusText"].as_str()), (Some(101), Some("Switching Protocols")));
    assert_eq!(hget(&res["headers"], "upgrade"), "websocket");
    assert!(hget(&res["headers"], "sec-websocket-accept").as_str().is_some_and(|k| !k.is_empty()));
    assert_eq!(res["requestHeaders"], *req);
    assert!(res["headersText"].as_str().unwrap().starts_with("HTTP/1.1 101 Switching Protocols\r\n"));
    assert!(res["requestHeadersText"].as_str().unwrap().starts_with(&format!("GET ws://127.0.0.1:{port}/sock HTTP/1.1\r\nHost: ")));
    assert!(!n.contains(&"webSocketFrameError".to_string()), "{n:?} {evs:?}");
    assert_eq!(frames(&evs, "Network.webSocketFrameSent"), [(1, true, "txt".into()), (1, true, "".into()), (2, true, "AQL/".into()), (2, true, "".into())]);
    assert_eq!(frames(&evs, "Network.webSocketFrameReceived"), [(1, false, "srvtxt".into()), (1, false, "".into()), (2, false, "CQDI".into()), (2, false, "".into())]);
    let last_sent = n.iter().rposition(|m| m == "webSocketFrameSent").unwrap();
    let first_received = n.iter().position(|m| m == "webSocketFrameReceived").unwrap();
    assert!(last_sent < first_received, "{n:?}");
    let id = evs[0]["params"]["requestId"].clone();
    assert!(evs.iter().all(|e| e["params"]["requestId"] == id));
    assert!(evs[1..].iter().all(|e| e["params"]["timestamp"].is_f64()));

    // Закрытие сервером: только `webSocketClosed`, без ошибки.
    let evs = socket_events(&mut s, &sid, port, "/sock?srvclose", false);
    let n = names(&evs);
    assert_eq!(n.first().map(String::as_str), Some("webSocketCreated"));
    assert_eq!(n.last().map(String::as_str), Some("webSocketClosed"));
    assert!(!n.contains(&"webSocketFrameError".to_string()), "{n:?} {evs:?}");
    assert_eq!(frames(&evs, "Network.webSocketFrameReceived").len(), 4);

    // Отказ рукопожатия (как у Chrome 157): запрос рукопожатия, ошибка с текстом Chrome, закрытие; ответа нет.
    let evs = socket_events(&mut s, &sid, port, "/nope", false);
    assert_eq!(names(&evs), ["webSocketCreated", "webSocketWillSendHandshakeRequest", "webSocketFrameError", "webSocketClosed"]);
    assert_eq!(evs[2]["params"]["errorMessage"], "Error during WebSocket handshake: Unexpected response code: 404");

    // `Network.disable`: событий нет.
    ok(&mut s, 14, &sid, "Network.disable", json!({}));
    assert_eq!(eval(&mut s, 15, &sid, &format!("new Promise(r => {{ const w = new WebSocket('ws://127.0.0.1:{port}/nope'); w.onclose = () => r('closed'); }})")), "closed");
    ok(&mut s, 16, &sid, "Network.enable", json!({}));
    let (evs, r) = call(&mut s, 17, &sid, "Runtime.evaluate", json!({"expression": "1"}));
    assert!(r["error"].is_null());
    assert!(evs.iter().all(|e| !e["method"].as_str().unwrap_or("").starts_with("Network.webSocket")), "{evs:?}");
}

#[test]
fn websocket_thread() {
    websocket("thread");
}

#[test]
fn websocket_process() {
    websocket("process");
}

/// Значение заголовка по имени без учёта регистра: имена ответа на прямом пути приходят от сети строчными
/// (написание сервера отдаёт только туннель через прокси; см. SPEC).
fn hget(h: &Value, name: &str) -> Value {
    h.as_object().and_then(|o| o.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())).unwrap_or(Value::Null)
}

const OPEN_SOCKET: &str = "window.n = 0; window.ws = new WebSocket('ws://127.0.0.1:PORT/sock'); ws.onmessage = () => { window.n++; };\
    new Promise(r => { ws.onopen = () => { ws.send('a'); r(1); }; })";

/// Сокет, открытый до `Network.enable`, как у Chrome 157 (съёмка `pre`): `webSocketCreated` и рукопожатия нет, кадры после
/// включения идут, прежние не отдаются, после `disable` ничего не копится, закрытие — одно.
fn live_socket(engine: &str) {
    let (port, _seen) = site(WS_PAGE);
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 10, &sid, "Page.enable", json!({}));
    navigate(&mut s, 11, &sid, &format!("http://127.0.0.1:{port}/"));
    eval(&mut s, 12, &sid, &OPEN_SOCKET.replace("PORT", &port.to_string()));
    ok(&mut s, 13, &sid, "Network.enable", json!({}));
    // `a` ушёл до включения; три кадра после — события, ответ сервера на четыре — тоже.
    let (evs, r) = call(&mut s, 14, &sid, "Runtime.evaluate", json!({"expression": "ws.send('b'); ws.send('c'); ws.send('d'); 1"}));
    assert!(r["error"].is_null());
    let mut evs: Vec<Value> = evs.into_iter().filter(|e| e["method"].as_str().unwrap_or("").starts_with("Network.webSocket")).collect();
    while evs.iter().filter(|e| e["method"] == "Network.webSocketFrameReceived").count() < 4 {
        evs.push(recv(&mut s));
        evs.retain(|e| e["method"].as_str().unwrap_or("").starts_with("Network.webSocket"));
    }
    let n = names(&evs);
    assert!(!n.contains(&"webSocketCreated".to_string()) && !n.contains(&"webSocketWillSendHandshakeRequest".to_string()), "{n:?}");
    assert_eq!(frames(&evs, "Network.webSocketFrameSent").iter().map(|f| f.2.as_str()).collect::<Vec<_>>(), ["b", "c", "d"]);
    // `disable`: сокет жив, кадры не копятся; после повторного `enable` старых нет.
    ok(&mut s, 15, &sid, "Network.disable", json!({}));
    eval(&mut s, 16, &sid, "ws.send('e'); 1");
    ok(&mut s, 17, &sid, "Network.enable", json!({}));
    let (evs, r) = call(&mut s, 18, &sid, "Runtime.evaluate", json!({"expression": "ws.send('f'); 1"}));
    assert!(r["error"].is_null());
    let sent: Vec<String> = evs.iter().filter(|e| e["method"] == "Network.webSocketFrameSent").map(|e| e["params"]["response"]["payloadData"].as_str().unwrap().to_string()).collect();
    assert_eq!(sent, ["f"], "{evs:?}");
    // Закрытие страницей: ровно один `webSocketClosed`.
    send(&mut s, json!({"id": 19, "method": "Runtime.evaluate", "params": {"expression": "ws.close(1000, 'b'); 1"}, "sessionId": sid}));
    let mut closed = 0;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < end {
        s.set_read_timeout(Some(std::time::Duration::from_millis(400))).unwrap();
        let Some(e) = try_recv(&mut s) else { continue };
        closed += usize::from(e["method"] == "Network.webSocketClosed");
    }
    assert_eq!(closed, 1);
}

fn try_recv(s: &mut TcpStream) -> Option<Value> {
    let mut b = [0u8; 1];
    match s.peek(&mut b) {
        Ok(n) if n > 0 => Some(recv(s)),
        _ => None,
    }
}

#[test]
fn live_socket_thread() {
    live_socket("thread");
}

#[test]
fn live_socket_process() {
    live_socket("process");
}

/// Рукопожатие при включённом `Network` (съёмка `cookie`): `Cookie` запроса и `Set-Cookie` ответа (в том числе `HttpOnly`)
/// видны, повтор имени ответа склеен через `\n`.
fn handshake_details(engine: &str) {
    let (port, _seen) = site(WS_PAGE);
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 10, &sid, "Page.enable", json!({}));
    navigate(&mut s, 11, &sid, &format!("http://127.0.0.1:{port}/"));
    eval(&mut s, 12, &sid, "document.cookie = 'vis=2; path=/'; 1");
    ok(&mut s, 13, &sid, "Network.enable", json!({}));
    let evs = socket_events(&mut s, &sid, port, "/sock?cookie&dup", true);
    let req = &evs[1]["params"]["request"]["headers"];
    assert_eq!(hget(req, "cookie"), "vis=2", "{req}");
    let res = &evs[2]["params"]["response"];
    assert_eq!(hget(&res["headers"], "set-cookie"), "wsck=9; HttpOnly\nwsvis=8", "{res}");
    assert_eq!(hget(&res["headers"], "x-dup"), "a\nb", "{res}");
}

#[test]
fn handshake_details_thread() {
    handshake_details("thread");
}

#[test]
fn handshake_details_process() {
    handshake_details("process");
}

/// Не-ASCII значение заголовка сессии не ломает навигацию, `fetch` и рукопожатие: на провод идут байты UTF-8.
fn extra_non_ascii(engine: &str) {
    let (port, seen) = site(HEADERS_PAGE);
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 10, &sid, "Page.enable", json!({}));
    ok(&mut s, 11, &sid, "Network.enable", json!({}));
    ok(&mut s, 12, &sid, "Network.setExtraHTTPHeaders", json!({"headers": {"X-U": "héllo", "X-W": "中"}}));
    navigate(&mut s, 13, &sid, &format!("http://127.0.0.1:{port}/"));
    eval(&mut s, 14, &sid, "fetch('/f').then(r => r.text())");
    eval(&mut s, 15, &sid, &format!("new Promise(r => {{ const w = new WebSocket('ws://127.0.0.1:{port}/sock'); w.onopen = () => {{ w.close(); r(1); }}; }})"));
    // Документ и рукопожатие — байты UTF-8; `fetch` — `ByteString` Blink: Latin-1, прочее `?` (съёмка Chrome 157).
    for h in [requests(&seen, "/").pop().unwrap().1, requests(&seen, "/sock").pop().unwrap().1] {
        assert_eq!(header(&h, "x-u"), ["héllo"], "{h:?}");
        assert_eq!(header(&h, "x-w"), ["中"], "{h:?}");
    }
    let f = requests(&seen, "/f").pop().unwrap().1;
    assert_eq!(header(&f, "x-u"), ["h\u{fffd}llo"], "{f:?}");
    assert_eq!(header(&f, "x-w"), ["?"], "{f:?}");
}

#[test]
fn extra_non_ascii_thread() {
    extra_non_ascii("thread");
}

#[test]
fn extra_non_ascii_process() {
    extra_non_ascii("process");
}

/// Порядок имён рукопожатия Chrome 157 (съёмка `plain`): без команды, при `Network.enable` и после `{}` одинаков.
const HANDSHAKE: [&str; 12] = [
    "Host", "Connection", "Pragma", "Cache-Control", "User-Agent", "Upgrade", "Origin", "Sec-WebSocket-Version", "Accept-Encoding", "Accept-Language",
    "Sec-WebSocket-Key", "Sec-WebSocket-Extensions",
];

fn header_names(h: &[(String, String)]) -> Vec<&str> {
    h.iter().map(|(n, _)| n.as_str()).collect()
}

/// Открывает и закрывает сокет страницы, итог — `open` или `err`.
fn open_once(port: u16, path: &str) -> String {
    format!("new Promise(r => {{ const w = new WebSocket('ws://127.0.0.1:{port}{path}'); w.onopen = () => {{ w.close(); r('open'); }}; w.onerror = () => r('err'); }})")
}

fn websocket_unchanged(engine: &str) {
    let (port, seen) = site(WS_PAGE);
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 10, &sid, "Page.enable", json!({}));
    navigate(&mut s, 11, &sid, &format!("http://127.0.0.1:{port}/"));
    assert_eq!(eval(&mut s, 12, &sid, &open_once(port, "/sock")), "open");
    ok(&mut s, 13, &sid, "Network.enable", json!({}));
    assert_eq!(eval(&mut s, 14, &sid, &open_once(port, "/sock")), "open");
    ok(&mut s, 15, &sid, "Network.setExtraHTTPHeaders", json!({"headers": {}}));
    assert_eq!(eval(&mut s, 16, &sid, &open_once(port, "/sock")), "open");
    let all = requests(&seen, "/sock");
    assert_eq!(all.len(), 3);
    for (what, (_, h)) in ["без команды", "enable", "{}"].iter().zip(&all) {
        assert_eq!(header_names(h), HANDSHAKE, "{what}");
        assert_eq!((header(h, "connection"), header(h, "upgrade"), header(h, "sec-websocket-version")), (vec!["Upgrade"], vec!["websocket"], vec!["13"]), "{what}");
        assert_eq!((header(h, "pragma"), header(h, "cache-control")), (vec!["no-cache"], vec!["no-cache"]), "{what}");
        assert_eq!(header(h, "sec-websocket-extensions"), ["permessage-deflate; client_max_window_bits"], "{what}");
    }
    // Заголовки сессии — за `User-Agent` по байтам имён; заданный сессией `User-Agent` — среди них.
    for (i, (set, block)) in [
        (json!({"X-Ok": "1", "Cookie": "k=v", "Via": "v"}), &["User-Agent", "Cookie", "X-Ok"][..]),
        (json!({"X-B": "2", "accept-language": "xx", "x-A": "1", "Cookie": "k=v", "User-Agent": "ua/1"}), &["Cookie", "User-Agent", "X-B", "accept-language", "x-A"][..]),
    ]
    .into_iter()
    .enumerate()
    {
        let id = 20 + 10 * i as i64;
        ok(&mut s, id, &sid, "Network.setExtraHTTPHeaders", json!({"headers": set}));
        assert_eq!(eval(&mut s, id + 1, &sid, &open_once(port, &format!("/sock?{i}"))), "open");
        let own = |n: &&str| !n.eq_ignore_ascii_case("user-agent") && !block.iter().any(|b| b.eq_ignore_ascii_case(n));
        let mut want: Vec<&str> = HANDSHAKE[..4].to_vec();
        want.extend(block);
        want.extend(HANDSHAKE[4..].iter().filter(|n| own(n)));
        assert_eq!(header_names(&requests(&seen, &format!("/sock?{i}")).pop().unwrap().1), want);
    }
}

#[test]
fn websocket_unchanged_thread() {
    websocket_unchanged("thread");
}

#[test]
fn websocket_unchanged_process() {
    websocket_unchanged("process");
}

/// Журнал `Network.webSocket*` до `Created` сокета `/sock?mark`: записи идут по порядку, поэтому запись о прежнем сокете,
/// если она есть, стоит раньше.
fn until_mark(s: &mut TcpStream, id: i64, sid: &str, port: u16) -> Vec<String> {
    send(s, json!({"id": id, "method": "Runtime.evaluate", "params": {"expression": open_once(port, "/sock?mark"), "awaitPromise": true}, "sessionId": sid}));
    let (mut evs, mut done, mut marked) = (Vec::new(), false, false);
    while !(done && marked) {
        let e = recv(s);
        done |= e["id"] == id;
        let m = e["method"].as_str().unwrap_or("").trim_start_matches("Network.").to_string();
        marked |= m == "webSocketCreated" && e["params"]["url"].as_str().is_some_and(|u| u.ends_with("mark"));
        if !marked && m.starts_with("webSocket") {
            evs.push(m);
        }
    }
    evs
}

/// Конец открытого сокета без закрытия страницей (съёмка `closed`): удаление кадра, переход в нём — один `webSocketClosed`; уход
/// главного документа с сокетом своим или кадра — ни одного.
fn socket_leave(engine: &str) {
    const FRAME: &str = "new Promise(r => { const f = document.createElement('iframe'); f.src = '/fr'; f.onload = () => { if (window.f) return; window.f = f;\
        const w = window.w = new f.contentWindow.WebSocket('ws://127.0.0.1:PORT/sock'); w.onopen = () => { w.send('a'); r(1); }; w.onerror = () => r('err'); }; document.body.append(f); })";
    const OWN: &str = "new Promise(r => { const w = window.w = new WebSocket('ws://127.0.0.1:PORT/sock'); w.onopen = () => { w.send('a'); r(1); }; w.onerror = () => r('err'); })";
    let (port, _seen) = site("<!DOCTYPE html><title>w</title><body></body>");
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 10, &sid, "Page.enable", json!({}));
    ok(&mut s, 11, &sid, "Network.enable", json!({}));
    let url = format!("http://127.0.0.1:{port}/");
    for (i, (what, open_it, end, closed)) in [
        ("удаление кадра", FRAME, Some("f.remove(); 1"), 1),
        ("переход в кадре", FRAME, Some("new Promise(r => { f.onload = () => r(1); f.contentWindow.location.href = '/fr?2'; })"), 1),
        ("уход главного", OWN, None, 0),
        ("уход с сокетом кадра", FRAME, None, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let id = 100 * (i as i64 + 1);
        navigate(&mut s, id, &sid, &url);
        assert_eq!(eval(&mut s, id + 1, &sid, &open_it.replace("PORT", &port.to_string())), 1, "{what}");
        let mut evs = match end {
            Some(js) => {
                let (evs, r) = call(&mut s, id + 2, &sid, "Runtime.evaluate", json!({"expression": js, "awaitPromise": true}));
                assert!(r["result"]["exceptionDetails"].is_null(), "{what}: {r}");
                names(&evs)
            }
            None => names(&navigate(&mut s, id + 2, &sid, &url)),
        };
        evs.extend(until_mark(&mut s, id + 3, &sid, port));
        assert_eq!(evs.iter().filter(|m| *m == "webSocketClosed").count(), closed, "{what}: {evs:?}");
    }
}

#[test]
fn socket_leave_thread() {
    socket_leave("thread");
}

#[test]
fn socket_leave_process() {
    socket_leave("process");
}

/// Что дошло до сервера: значение сессии, обычное значение браузера (или ничего, если браузер такого заголовка не ставит)
/// его отсутствие либо отказ с этой ошибкой.
#[derive(Clone, Copy, Debug)]
enum Sent {
    Got(&'static str),
    Usual,
    Absent,
    Refused(&'static str),
}

use Sent::{Absent, Got, Refused, Usual};

const BAD: Sent = Refused("net::ERR_INVALID_ARGUMENT");

/// Съёмка Chrome for Testing 157.0.8103.78 (`names`): имя, значение, что дошло у `fetch`/XHR/картинки, у рукопожатия и у
/// документа/кадра. Рукопожатие открывается при любом заголовке.
const NAMES: &[(&str, &str, Sent, Sent, Sent)] = &[
    ("X-Ok", "1", Got("1"), Got("1"), Got("1")),
    ("X-Empty", "", Got(""), Got(""), Got("")),
    ("X-U", "héllo", Got("h\u{fffd}llo"), Got("héllo"), Got("héllo")),
    ("X-W", "中", Got("?"), Got("中"), Got("中")),
    ("Keep-Alive", "timeout=5", BAD, Usual, BAD),
    ("Connection", "v", BAD, Usual, BAD),
    ("Connection", "Upgrade", BAD, Usual, BAD),
    ("Connection", "keep-alive", Got("keep-alive"), Usual, Got("keep-alive")),
    ("Connection", "close", Got("close"), Usual, Got("close")),
    ("Connection", "close, keep-alive", Got("close, keep-alive"), Usual, Got("close, keep-alive")),
    ("Upgrade", "v", BAD, Usual, BAD),
    ("Host", "evil.example", BAD, Usual, BAD),
    ("Content-Length", "5", BAD, Usual, BAD),
    ("Transfer-Encoding", "chunked", BAD, Usual, BAD),
    ("TE", "trailers", BAD, Usual, BAD),
    ("Trailer", "t", BAD, Usual, BAD),
    ("Via", "v", Got("v"), Usual, Got("v")),
    ("Date", "d", Got("d"), Usual, Got("d")),
    ("DNT", "1", Got("1"), Usual, Got("1")),
    ("Expect", "e", Got("e"), Usual, Got("e")),
    ("Expect", "100-continue", Got("100-continue"), Usual, Got("100-continue")),
    ("Cookie", "k=v", Got("k=v"), Got("k=v"), Got("k=v")),
    ("Cookie2", "v", BAD, Got("v"), BAD),
    ("User-Agent", "ua/1", Got("ua/1"), Got("ua/1"), Got("ua/1")),
    ("Accept-Encoding", "gzip", Got("gzip"), Usual, Got("gzip")),
    ("Accept-Encoding", "identity", Got("identity"), Usual, Got("identity")),
    ("Accept-Encoding", "v", Got("v"), Usual, Got("v")),
    ("Accept-Encoding", "dcb", BAD, Usual, BAD),
    ("Accept-Encoding", "*", BAD, Usual, BAD),
    ("Accept-Encoding", "gzip;q=1.5", BAD, Usual, BAD),
    ("Accept-Encoding", "gzip;q=x", BAD, Usual, BAD),
    ("Accept-Encoding", "", BAD, Usual, BAD),
    ("Origin", "http://o.example", BAD, Usual, Got("http://o.example")),
    ("Sec-Foo", "1", BAD, Usual, Got("1")),
    ("Sec-Fetch-Mode", "v", BAD, Usual, Got("v")),
    ("Sec-WebSocket-Key", "v", BAD, Usual, Got("v")),
    ("Sec-WebSocket-Protocol", "p", BAD, Usual, Got("p")),
    ("Sec-WebSocket-Version", "12", BAD, Usual, Got("12")),
    ("Sec-WebSocket-Extensions", "v", BAD, Usual, Got("v")),
    ("Sec-WebSocket-Foo", "v", BAD, Usual, Got("v")),
    ("Sec-CH-UA", "v", Got("v"), Usual, Got("v")),
    ("Sec-CH-Foo", "v", Got("v"), Usual, Got("v")),
    ("Sec-Purpose", "prefetch", Got("prefetch"), Usual, Got("prefetch")),
    ("Sec-GPC", "1", Got("1"), Usual, Got("1")),
    ("X-HTTP-Method", "GET", Got("GET"), Got("GET"), Got("GET")),
    ("X-HTTP-Method", "TRACE", BAD, Usual, BAD),
    ("X-HTTP-Method", "CONNECT", BAD, Usual, BAD),
    ("X-HTTP-Method", "TRACK", BAD, Usual, BAD),
    ("X-HTTP-Method", "trace", BAD, Usual, BAD),
    ("X-HTTP-Method", "GET, TRACE", BAD, Usual, BAD),
    ("X-HTTP-Method", "TRACEX", Got("TRACEX"), Got("TRACEX"), Got("TRACEX")),
    ("X-HTTP-Method-Override", "GET", Got("GET"), Got("GET"), Got("GET")),
    ("X-HTTP-Method-Override", "TRACE", BAD, Usual, BAD),
    ("X-HTTP-Method-Override", "CONNECT", BAD, Usual, BAD),
    ("X-HTTP-Method-Override", "TRACK", BAD, Usual, BAD),
    ("X-Method-Override", "GET", Got("GET"), Got("GET"), Got("GET")),
    ("X-Method-Override", "TRACE", BAD, Usual, BAD),
    ("X-Method-Override", "CONNECT", BAD, Usual, BAD),
    ("X-Method-Override", "TRACK", BAD, Usual, BAD),
    ("Proxy-Bar", "v", BAD, Usual, BAD),
    ("Set-Cookie", "a=b", BAD, Usual, BAD),
    ("Available-Dictionary", "v", BAD, Got("v"), BAD),
    ("Accept-Charset", "v", Got("v"), Usual, Got("v")),
    ("Access-Control-Request-Method", "PUT", Got("PUT"), Usual, Got("PUT")),
    ("Access-Control-Request-Headers", "x", Got("x"), Usual, Got("x")),
    ("Access-Control-Request-Private-Network", "true", Got("true"), Got("true"), Got("true")),
    ("Referer", "http://r.example/p", Got("http://r.example/p"), Usual, Refused("net::ERR_BLOCKED_BY_CLIENT")),
    ("Referer", "v", Absent, Usual, Usual),
    ("Content-Transfer-Encoding", "v", Got("v"), Got("v"), Got("v")),
    ("Accept", "v/v", Got("v/v"), Got("v/v"), Usual),
    ("Accept-Language", "xx", Got("xx"), Got("xx"), Got("xx")),
    ("Content-Type", "v/v", Got("v/v"), Got("v/v"), Got("v/v")),
    ("Cache-Control", "v", Got("v"), Got("v"), Got("v")),
    ("Pragma", "v", Got("v"), Got("v"), Got("v")),
    ("Authorization", "Basic eA==", Got("Basic eA=="), Got("Basic eA=="), Got("Basic eA==")),
    ("Range", "bytes=0-1", Got("bytes=0-1"), Got("bytes=0-1"), Got("bytes=0-1")),
    ("If-None-Match", "\"x\"", Got("\"x\""), Got("\"x\""), Got("\"x\"")),
];

/// Работа страницы без близкого срока: скрипт, после которого она остаётся. `hold` — порт, который не отвечает.
fn far_work(port: u16, hold: u16) -> [String; 4] {
    [
        "1".to_string(),
        "setTimeout(() => {}, 1e6); 1".to_string(),
        format!("fetch('http://127.0.0.1:{hold}/', {{mode: 'no-cors'}}).catch(() => {{}}); 1"),
        format!("new Promise(r => {{ window.w = new WebSocket('ws://127.0.0.1:{port}/sock'); w.onopen = () => r(1); w.onerror = () => r('ERR'); }})"),
    ]
}

/// Открытый сокет, идущая загрузка и дальний таймер ответа на команду не держат: быстрейшая из двадцати — без
/// ожидания цикла страницы (50 мс).
fn commands_do_not_wait(engine: &str) {
    let (port, _) = site("<!DOCTYPE html><title>h</title><body></body>");
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 10, &sid, "Page.enable", json!({}));
    let mut slow = Vec::new();
    let work = far_work(port, silent.local_addr().unwrap().port());
    for (i, keeps) in work.iter().enumerate() {
        let id = 100 * (i as i64 + 1);
        navigate(&mut s, id, &sid, &format!("http://127.0.0.1:{port}/"));
        assert_eq!(eval(&mut s, id + 1, &sid, keeps), json!(1), "{keeps}");
        let fastest = (2..22)
            .map(|n| {
                let t = std::time::Instant::now();
                eval(&mut s, id + n, &sid, "1");
                t.elapsed()
            })
            .min()
            .unwrap();
        if fastest >= std::time::Duration::from_millis(40) {
            slow.push((keeps, fastest));
        }
    }
    assert!(slow.is_empty(), "{slow:?}");
}

const LEAVING_PAGE: &str = "<!DOCTYPE html><title>h</title><body style='margin:0'>\
    <a id=a href='/N?a' style='display:block;width:200px;height:50px'>go</a><form id=g action=/N><input name=q value=1></form>";

/// Переход, начатый командой, объявлен до её ответа и при работе без близкого срока.
fn commands_report_their_navigation(engine: &str) {
    let (port, _) = site(LEAVING_PAGE);
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 10, &sid, "Page.enable", json!({}));
    let ways = [
        ("location.href = '/N?l'", "/N?l"),
        ("document.getElementById('a').click()", "/N?a"),
        ("document.getElementById('g').submit()", "/N?q=1"),
        ("setTimeout(() => { location.href = '/N?t' }, 0)", "/N?t"),
        ("", "/N?a"),
    ];
    let (mut id, mut wrong) = (100, Vec::new());
    for keeps in far_work(port, silent.local_addr().unwrap().port()) {
        for (js, want) in ways {
            navigate(&mut s, id, &sid, &format!("http://127.0.0.1:{port}/"));
            assert_eq!(eval(&mut s, id + 1, &sid, &keeps), json!(1), "{keeps}");
            // Пустой скрипт — щелчок мышью по ссылке.
            let evs = if js.is_empty() {
                let mouse = |ty: &str| json!({"type": ty, "x": 10, "y": 10, "button": "left", "clickCount": 1});
                ok(&mut s, id + 2, &sid, "Input.dispatchMouseEvent", mouse("mousePressed"));
                ok(&mut s, id + 3, &sid, "Input.dispatchMouseEvent", mouse("mouseReleased"))
            } else {
                ok(&mut s, id + 2, &sid, "Runtime.evaluate", json!({"expression": js}))
            };
            let url = format!("http://127.0.0.1:{port}{want}");
            if !evs.iter().any(|e| e["method"] == "Page.frameRequestedNavigation" && e["params"]["url"] == url) {
                wrong.push(format!("{keeps} | {js} | {want}"));
            }
            assert_eq!(eval(&mut s, id + 4, &sid, "location.href"), json!(url), "{keeps} | {js}");
            id += 10;
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn commands_report_their_navigation_thread() {
    commands_report_their_navigation("thread");
}

#[test]
fn commands_report_their_navigation_process() {
    commands_report_their_navigation("process");
}

#[test]
fn commands_do_not_wait_thread() {
    commands_do_not_wait("thread");
}

#[test]
fn commands_do_not_wait_process() {
    commands_do_not_wait("process");
}

/// Таблица [`NAMES`] целиком: расхождения собираются по всем строкам.
fn forbidden_headers(engine: &str) {
    let (port, seen) = site("<!DOCTYPE html><title>h</title><body></body>");
    let origin = format!("http://127.0.0.1:{port}");
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 10, &sid, "Page.enable", json!({}));
    ok(&mut s, 11, &sid, "Network.enable", json!({}));
    // Итоги страницы, `errorText` навигации и `Network.loadingFailed` (вид и ошибка).
    let probe = |s: &mut TcpStream, id: i64, i: usize, set: Value| -> (Value, Value, Vec<(String, String)>) {
        ok(s, id, &sid, "Network.setExtraHTTPHeaders", json!({"headers": {}}));
        navigate(s, id + 1, &sid, &format!("{origin}/"));
        ok(s, id + 2, &sid, "Network.setExtraHTTPHeaders", json!({"headers": set}));
        let ws = open_once(port, &format!("/sock?{i}"));
        let js = format!(
            "(async () => {{ const f = await fetch('/f?{i}').then(r => r.status, () => 'ERR');\
             const x = await new Promise(r => {{ const q = new XMLHttpRequest(); q.open('GET', '/q?{i}'); q.onload = () => r(q.status); q.onerror = () => r('ERR'); q.send(); }});\
             const m = await new Promise(r => {{ const m = new Image(); m.onload = () => r('load'); m.onerror = () => r('ERR'); m.src = '/i.png?{i}'; }});\
             const w = await {ws};\
             const d = await new Promise(r => {{ const q = document.createElement('iframe'); q.onload = () => {{ try {{ r(q.contentWindow.location.href.startsWith('http') ? 'load' : 'blank'); }} catch {{ r('ERR'); }} }};\
             q.src = '/fr?{i}'; document.body.append(q); }});\
             return [f, x, w, d, m]; }})()"
        );
        let (mut evs, r) = call(s, id + 3, &sid, "Runtime.evaluate", json!({"expression": js, "returnByValue": true, "awaitPromise": true}));
        assert!(r["error"].is_null() && r["result"]["exceptionDetails"].is_null(), "{r}");
        // События сети идут следом за ответом команды: следующая команда их собирает.
        evs.extend(ok(s, id + 5, &sid, "Runtime.evaluate", json!({"expression": "1"})));
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let fails = evs.iter().filter(|e| e["method"] == "Network.loadingFailed").map(|e| (text(&e["params"]["type"]), text(&e["params"]["errorText"]))).collect();
        let (_, nav) = call(s, id + 4, &sid, "Page.navigate", json!({"url": format!("{origin}/doc?{i}")}));
        (r["result"]["result"]["value"].clone(), nav["result"]["errorText"].clone(), fails)
    };
    let get = |path: String| requests(&seen, &path).pop().map(|(_, h)| h);
    probe(&mut s, 100, 0, json!({}));
    let mut wrong = Vec::new();
    for (i, (name, value, sub, sock, doc)) in NAMES.iter().enumerate().map(|(i, r)| (i + 1, r)) {
        let (r, nav, fails) = probe(&mut s, 100 + 10 * i as i64, i, json!({*name: value}));
        let failed = |kind: &str| fails.iter().filter(|(k, _)| k == kind).map(|(_, e)| e.as_str()).collect::<Vec<_>>();
        let mut check = |what: &str, want: Sent, kind: &str, shown: &Value, good: Value| {
            let (sent, usual) = (get(format!("/{kind}?{i}")), get(format!("/{kind}?0")).expect(kind));
            let fine = match want {
                Got(v) => sent.as_ref().is_some_and(|h| header(h, name) == [v]) && *shown == good,
                // Ключ рукопожатия случаен: сравнивается только отсутствие значения сессии.
                Usual => sent.as_ref().is_some_and(|h| if *name == "Sec-WebSocket-Key" { header(h, name) != [*value] } else { header(h, name) == header(&usual, name) }) && *shown == good,
                Absent => sent.as_ref().is_some_and(|h| header(h, name).is_empty()) && *shown == good,
                Refused(e) => {
                    sent.is_none()
                        && match what {
                            "fetch" => *shown == "ERR" && failed("Fetch") == [e],
                            "xhr" => *shown == "ERR" && failed("XHR") == [e],
                            "картинка" => *shown == "ERR" && failed("Image") == [e],
                            // Текст ошибки кадра снаружи не виден: странице доступен только чужой документ ошибки, а `Network.*` документа кадра не шлётся (долг SPEC).
                            "кадр" => *shown == "ERR",
                            _ => *shown == e,
                        }
                }
            };
            if !fine {
                wrong.push(format!("{name}: {value} [{what}] ждали {want:?}, дошло {:?}, итог {shown}, отказы {fails:?}", sent.as_ref().map(|h| header(h, name))));
            }
        };
        check("fetch", *sub, "f", &r[0], json!(200));
        check("xhr", *sub, "q", &r[1], json!(200));
        check("картинка", *sub, "i.png", &r[4], json!("load"));
        check("рукопожатие", *sock, "sock", &r[2], json!("open"));
        check("кадр", *doc, "fr", &r[3], json!("load"));
        check("документ", *doc, "doc", &nav, Value::Null);
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn forbidden_headers_thread() {
    forbidden_headers("thread");
}

#[test]
fn forbidden_headers_process() {
    forbidden_headers("process");
}

/// Порядок заголовков `fetch` с заголовками сессии (съёмки `plain` и `more`), запреты Fetch на заголовки страницы при этом в силе,
/// предварительный запрос, редирект.
fn session_path(engine: &str) {
    let (port, seen) = site(HEADERS_PAGE);
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 10, &sid, "Page.enable", json!({}));
    ok(&mut s, 11, &sid, "Network.enable", json!({}));
    navigate(&mut s, 12, &sid, &format!("http://127.0.0.1:{port}/"));
    let set = |s: &mut TcpStream, id: i64, h: Value| ok(s, id, &sid, "Network.setExtraHTTPHeaders", json!({"headers": h}));
    let last = |path: &str| requests(&seen, path).pop().unwrap().1;

    // Запреты страницы: без сессии заголовок автора отброшен, с сессией доходит только её значение.
    let author = "{headers: {Via: 'a', Date: 'a', Cookie: 'a=a', Host: 'a', 'X-Ok': 'a', 'Sec-Foo': 'a', 'Accept-Charset': 'a'}}";
    eval(&mut s, 13, &sid, &format!("fetch('/a?1', {author}).then(r => r.text())"));
    let h = last("/a?1");
    for n in ["via", "date", "cookie", "sec-foo", "accept-charset"] {
        assert!(header(&h, n).is_empty(), "{n}: {h:?}");
    }
    assert_eq!((header(&h, "x-ok"), header(&h, "host")), (vec!["a"], vec![format!("127.0.0.1:{port}").as_str()]));
    set(&mut s, 14, json!({"Via": "s", "X-Ok": "s"}));
    eval(&mut s, 15, &sid, &format!("fetch('/a?2', {author}).then(r => r.text())"));
    let h = last("/a?2");
    assert_eq!((header(&h, "via"), header(&h, "x-ok")), (vec!["s"], vec!["s"]), "{h:?}");
    for n in ["date", "cookie", "sec-foo", "accept-charset"] {
        assert!(header(&h, n).is_empty(), "{n}: {h:?}");
    }

    // Порядок на проводе.
    let full = json!({"Via": "v", "Cookie": "k=v", "User-Agent": "ua/1", "Date": "d", "X-Ok": "1", "Authorization": "Basic eA==", "Accept-Language": "xx", "Accept-Encoding": "gzip"});
    set(&mut s, 16, full);
    eval(&mut s, 17, &sid, "fetch('/o?1').then(r => r.text())");
    assert_eq!(
        header_names(&last("/o?1")),
        [
            "Host", "Connection", "sec-ch-ua-platform", "Authorization", "X-Ok", "Accept-Language", "sec-ch-ua", "Cookie", "sec-ch-ua-mobile", "Via", "Accept-Encoding",
            "User-Agent", "Date", "Accept", "Sec-Fetch-Site", "Sec-Fetch-Mode", "Sec-Fetch-Dest", "Referer",
        ]
    );
    // Редирект: у `fetch` снимается `Cookie`, у навигации ещё и `User-Agent`.
    eval(&mut s, 18, &sid, "fetch('/redir?f').then(r => r.text())");
    navigate(&mut s, 19, &sid, &format!("http://127.0.0.1:{port}/redir?d"));
    for (path, agent) in [("/to?f", true), ("/to?d", false)] {
        let h = last(path);
        assert_eq!((header(&h, "via"), header(&h, "date"), header(&h, "x-ok")), (vec!["v"], vec!["d"], vec!["1"]), "{path}: {h:?}");
        assert!(header(&h, "cookie").is_empty(), "{path}: {h:?}");
        assert_eq!(header(&h, "user-agent") == ["ua/1"], agent, "{path}: {h:?}");
    }
    navigate(&mut s, 20, &sid, &format!("http://127.0.0.1:{port}/"));
    set(&mut s, 21, json!({"X-B": "2", "accept-language": "xx", "x-A": "1", "Cookie": "k=v", "User-Agent": "ua/1"}));
    eval(&mut s, 22, &sid, "fetch('/o?2').then(r => r.text())");
    assert_eq!(
        header_names(&last("/o?2")),
        [
            "Host", "Connection", "sec-ch-ua-platform", "accept-language", "sec-ch-ua", "Cookie", "sec-ch-ua-mobile", "x-A", "User-Agent", "X-B", "Accept", "Sec-Fetch-Site",
            "Sec-Fetch-Mode", "Sec-Fetch-Dest", "Referer", "Accept-Encoding",
        ]
    );
    // `Via`, `Cookie`, `User-Agent` сессии предварительный запрос не вызывают; вызванный другим заголовком их не называет, но
    // `User-Agent` сессии несёт.
    let cross = |q: &str| format!("fetch('http://localhost:{port}/x?{q}').then(r => r.text(), () => 'ERR')");
    set(&mut s, 23, json!({"Via": "v", "Cookie": "k=v", "User-Agent": "ua/1"}));
    eval(&mut s, 24, &sid, &cross("1"));
    assert_eq!(requests(&seen, "/x?1").iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>(), ["GET"]);
    set(&mut s, 25, json!({"Via": "v", "X-Ok": "1", "User-Agent": "ua/1"}));
    eval(&mut s, 26, &sid, &cross("2"));
    let pre = requests(&seen, "/x?2").into_iter().find(|(m, _)| m == "OPTIONS").expect("preflight").1;
    assert_eq!((header(&pre, "access-control-request-headers"), header(&pre, "user-agent")), (vec!["x-ok"], vec!["ua/1"]), "{pre:?}");
    assert!(header(&pre, "via").is_empty(), "{pre:?}");
    // `data:` и `blob:` грузятся и с заголовком, который сеть отвергает.
    set(&mut s, 27, json!({"Host": "v"}));
    let local = "Promise.all([fetch('data:text/plain,abc').then(r => r.text()), fetch(URL.createObjectURL(new Blob(['b']))).then(r => r.text()), fetch('/no').then(() => 'ok', () => 'ERR')]).then(r => r.join())";
    assert_eq!(eval(&mut s, 28, &sid, local), "abc,b,ERR");
}

#[test]
fn session_path_thread() {
    session_path("thread");
}

#[test]
fn session_path_process() {
    session_path("process");
}

/// Отправка формы при `Content-Type` сессии: заголовок один, значение сессии на месте типа формы — браузер заменяет его в
/// готовом списке (`NetworkHandler::ApplyOverrides` → `HttpRequestHeaders::SetHeader`, `network_handler.cc:3867`).
fn form_content_type(engine: &str) {
    let (port, seen) = site("<!DOCTYPE html><body><form method=post><input name=a value=1></form></body>");
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 10, &sid, "Page.enable", json!({}));
    ok(&mut s, 11, &sid, "Network.enable", json!({}));
    let mut sent = |id: i64, path: &str, target: &str, set: Value| -> Vec<(String, String)> {
        ok(&mut s, id, &sid, "Network.setExtraHTTPHeaders", json!({"headers": {}}));
        navigate(&mut s, id + 1, &sid, &format!("http://127.0.0.1:{port}/"));
        ok(&mut s, id + 2, &sid, "Network.setExtraHTTPHeaders", json!({"headers": set}));
        let js = format!(
            "(() => {{ const q = document.createElement('iframe'); q.name = 'q'; document.body.append(q);\
             const f = document.forms[0]; f.action = '{path}'; f.target = '{target}'; f.submit(); return 1; }})()"
        );
        eval(&mut s, id + 3, &sid, &js);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if let Some((method, h)) = requests(&seen, path).pop() {
                assert_eq!(method, "POST", "{path}");
                return h;
            }
            assert!(std::time::Instant::now() < end, "{path}: форма не ушла");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    for (i, (what, target)) in [("doc", "_self"), ("frame", "q")].into_iter().enumerate() {
        let id = 100 + 100 * i as i64;
        let usual = sent(id, &format!("/form?{what}0"), target, json!({}));
        assert_eq!(header(&usual, "content-type"), ["application/x-www-form-urlencoded"], "{what}");
        let own = sent(id + 10, &format!("/form?{what}1"), target, json!({"Content-Type": "v/v"}));
        assert_eq!(header(&own, "content-type"), ["v/v"], "{what}");
        assert_eq!(header(&own, "content-length"), ["3"], "{what}");
        assert_eq!(header_names(&own), header_names(&usual), "{what}");
    }
}

#[test]
fn form_content_type_thread() {
    form_content_type("thread");
}

#[test]
fn form_content_type_process() {
    form_content_type("process");
}

/// Воркер (съёмки `misc`, `closed`, `wk`): заголовки сессии страницы получают главный скрипт и рукопожатие сокета, `fetch` воркера —
/// нет; скрипт с запрещённым заголовком не грузится.
fn worker_headers(engine: &str) {
    let (port, seen) = site(HEADERS_PAGE);
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 10, &sid, "Page.enable", json!({}));
    ok(&mut s, 11, &sid, "Network.enable", json!({}));
    navigate(&mut s, 12, &sid, &format!("http://127.0.0.1:{port}/"));
    let run = |s: &mut TcpStream, id: i64, k: &str, h: Value| {
        ok(s, id, &sid, "Network.setExtraHTTPHeaders", json!({"headers": h}));
        eval(s, id + 1, &sid, &format!("new Promise(r => {{ const w = new Worker('/w.js?{k}'); w.onmessage = e => r(e.data); w.onerror = () => r('onerror'); }})"))
    };
    assert_eq!(run(&mut s, 20, "a", json!({"X-Ok": "1", "Via": "v", "Referer": "http://r.example/p"})), "open");
    let last = |path: &str| requests(&seen, path).pop().unwrap_or_else(|| panic!("{path}")).1;
    let script = last("/w.js?a");
    assert_eq!((header(&script, "x-ok"), header(&script, "via")), (vec!["1"], vec!["v"]), "{script:?}");
    assert!(header(&script, "referer").iter().all(|r| r.starts_with("http://127.0.0.1")), "{script:?}");
    let at = |n: &str| header_names(&script).iter().position(|m| *m == n).unwrap_or_else(|| panic!("{n}: {script:?}"));
    assert_eq!((at("Via"), at("X-Ok")), (at("Accept") + 1, at("Accept") + 2), "{script:?}");
    let fetched = last("/wf?a");
    assert!(header(&fetched, "x-ok").is_empty() && header(&fetched, "via").is_empty(), "{fetched:?}");
    let sock = last("/sock?wa");
    assert_eq!(header(&sock, "x-ok"), ["1"], "{sock:?}");
    assert!(header(&sock, "via").is_empty(), "{sock:?}");
    assert_eq!(header_names(&sock)[4..7], ["User-Agent", "X-Ok", "Upgrade"], "{sock:?}");
    assert_eq!(run(&mut s, 30, "b", json!({"Sec-Foo": "1"})), "onerror");
    assert!(requests(&seen, "/w.js?b").is_empty());
}

#[test]
fn worker_headers_thread() {
    worker_headers("thread");
}

#[test]
fn worker_headers_process() {
    worker_headers("process");
}

/// Запрос, отпущенный после `Fetch.requestPaused`, сохраняет заголовки сессии, в том числе запрещённые странице.
#[test]
fn paused_request_keeps_session_headers() {
    let (port, seen) = site(HEADERS_PAGE);
    let cdp = start("thread");
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 10, &sid, "Page.enable", json!({}));
    ok(&mut s, 11, &sid, "Network.enable", json!({}));
    navigate(&mut s, 12, &sid, &format!("http://127.0.0.1:{port}/"));
    ok(&mut s, 13, &sid, "Network.setExtraHTTPHeaders", json!({"headers": {"Via": "v", "X-Ok": "1"}}));
    ok(&mut s, 14, &sid, "Fetch.enable", json!({"patterns": [{"urlPattern": "*/p"}]}));
    send(&mut s, json!({"id": 15, "method": "Runtime.evaluate", "params": {"expression": "fetch('/p', {headers: {Date: 'a'}}).then(r => r.status)", "awaitPromise": true}, "sessionId": sid}));
    let paused = loop {
        let e = recv(&mut s);
        if e["method"] == "Fetch.requestPaused" {
            break e["params"]["requestId"].clone();
        }
    };
    assert!(requests(&seen, "/p").is_empty());
    send(&mut s, json!({"id": 16, "method": "Fetch.continueRequest", "params": {"requestId": paused}, "sessionId": sid}));
    let r = loop {
        let e = recv(&mut s);
        if e["id"] == 15 {
            break e;
        }
    };
    assert_eq!(r["result"]["result"]["value"], 200, "{r}");
    let h = requests(&seen, "/p").pop().unwrap().1;
    assert_eq!((header(&h, "via"), header(&h, "x-ok")), (vec!["v"], vec!["1"]), "{h:?}");
    assert!(header(&h, "date").is_empty(), "{h:?}");
}

/// Сообщение больше кадра связи с движком доходит до страницы и до `Network.webSocketFrameReceived` целиком, Close сервера
/// после него — тоже.
fn big_websocket_message(engine: &str) {
    let (port, _) = site("<!doctype html>");
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 9, &sid, "Page.enable", json!({}));
    ok(&mut s, 10, &sid, "Network.enable", json!({}));
    navigate(&mut s, 11, &sid, &format!("http://127.0.0.1:{port}/"));
    let js = format!(
        "new Promise(r => {{ const out = [], w = new WebSocket('ws://127.0.0.1:{port}/sock?big'); w.binaryType = 'arraybuffer';
            w.onmessage = ({{data: d}}) => {{
                if (typeof d === 'string') return out.push(d === 'a' + 'я'.repeat({BIG} / 2));
                const b = new Uint8Array(d); out.push(b.length, b[0], b.at(-1));
            }};
            w.onclose = e => r([...out, e.code, e.wasClean].join()); }})"
    );
    let (mut events, r) = call(&mut s, 12, &sid, "Runtime.evaluate", json!({"expression": js, "awaitPromise": true}));
    assert_eq!(r["result"]["result"]["value"], format!("true,{BIG},7,9,1000,true"));
    while events.last().is_none_or(|e| e["method"] != "Network.webSocketClosed") {
        events.push(recv(&mut s));
    }
    let payloads: Vec<_> = events
        .iter()
        .filter(|e| e["method"] == "Network.webSocketFrameReceived")
        .map(|e| (e["params"]["response"]["opcode"].as_u64().unwrap(), e["params"]["response"]["payloadData"].as_str().unwrap()))
        .collect();
    let [(_, text), (_, binary)] = big_messages();
    assert!(payloads == [(1, std::str::from_utf8(&text).unwrap()), (2, &base64(&binary))], "{:?}", payloads.iter().map(|p| (p.0, p.1.len())).collect::<Vec<_>>());
}

/// Сообщение страницы больше кадра связи с движком доходит до сервера целиком и по порядку, `bufferedAmount` убывает до нуля,
/// закрытие чистое.
fn big_websocket_send(engine: &str) {
    let (port, _) = site("<!doctype html>");
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open(&mut s);
    ok(&mut s, 9, &sid, "Page.enable", json!({}));
    navigate(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/"));
    let js = format!(
        "new Promise(r => {{ const out = [], w = new WebSocket('ws://127.0.0.1:{port}/sock?sum');
            w.onopen = () => {{ w.send('a'); w.send('я'.repeat({BIG} / 2)); w.send('b'); }};
            w.onmessage = e => {{ out.push(e.data); if (out.length == 3) rest(); }};
            const rest = () => w.bufferedAmount ? setTimeout(rest, 5) : (out.push(0), w.close(1000));
            w.onclose = e => r([...out, e.code, e.wasClean].join()); }})"
    );
    let ya: u64 = "я".bytes().map(u64::from).sum::<u64>() * (BIG as u64 / 2);
    assert_eq!(eval(&mut s, 11, &sid, &js), format!("1:97,{BIG}:{ya},1:98,0,1000,true"));
}

#[test]
fn big_websocket_send_thread() {
    big_websocket_send("thread");
}

#[test]
fn big_websocket_send_process() {
    big_websocket_send("process");
}

#[test]
fn big_websocket_message_thread() {
    big_websocket_message("thread");
}

#[test]
fn big_websocket_message_process() {
    big_websocket_message("process");
}
