//! Сервер ворот `capture`: отдаёт страницы сценария и записывает, что на самом деле получил и отдал. Эта запись — истина.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::proxyleak::traps::{base64, sha1};

pub type Headers = Vec<(String, String)>;

pub const CON_JS: &str = include_str!("../../pages/capture/console.js");

/// Тело длиннее предела журнала в памяти (8 МБ) и короче предела `Network.getResponseBody` у Chrome.
const BIG: usize = 9_000_000;

/// Чем кончился обмен.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Ответ отдан целиком.
    Done,
    /// Клиент закрыл соединение, не дождавшись ответа.
    Aborted,
    /// Поток событий или веб-сокет: содержимое — в кадрах.
    Frames,
    /// Обмен ещё идёт.
    Open,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// Послала страница (иначе — сервер).
    pub sent: bool,
    /// `text`/`binary` у сокета, имя события у потока событий.
    pub kind: String,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Truth {
    pub method: String,
    pub url: String,
    pub headers: Headers,
    pub body: Vec<u8>,
    pub status: Option<u16>,
    pub resp_headers: Headers,
    /// Байт в строке статуса и заголовках ответа.
    pub head_len: usize,
    /// Тело, как ушло по проводу, и до сжатия.
    pub wire: Vec<u8>,
    pub plain: Vec<u8>,
    pub frames: Vec<Frame>,
    /// Поток событий закрыла страница, а не сервер.
    pub gone: bool,
    /// Данные кадра закрытия, который прислала страница: код и причина. `None` — кадра не было.
    pub close: Option<Vec<u8>>,
    pub end: End,
}

impl Truth {
    pub fn path(&self) -> &str {
        path_of(&self.url)
    }
    pub fn header(&self, n: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|h| h.0.eq_ignore_ascii_case(n))
            .map(|h| h.1.as_str())
    }
}

/// Путь без адреса сервера и без запроса.
pub fn path_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |x| x.1);
    let path = rest.find('/').map_or("/", |i| &rest[i..]);
    path.split('?').next().unwrap_or(path)
}

pub struct Server {
    pub port: u16,
    log: Arc<Mutex<Vec<Truth>>>,
    /// `/slow` держится, пока не отпустит `release`.
    go: Arc<AtomicBool>,
}

impl Server {
    pub fn start() -> Result<Server, String> {
        let l = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("порт сервера: {e}"))?;
        let port = l.local_addr().map_err(|e| e.to_string())?.port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let go = Arc::new(AtomicBool::new(false));
        let (shared, gate) = (log.clone(), go.clone());
        std::thread::spawn(move || {
            for c in l.incoming().map_while(Result::ok) {
                let conn = Conn {
                    port,
                    log: shared.clone(),
                    go: gate.clone(),
                };
                std::thread::spawn(move || conn.serve(c));
            }
        });
        Ok(Server { port, log, go })
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub fn log(&self) -> Vec<Truth> {
        self.log.lock().map(|l| l.clone()).unwrap_or_default()
    }

    /// Отпускает ответ `/slow`.
    pub fn release(&self) {
        self.go.store(true, Ordering::SeqCst);
    }

    /// Ждёт завершённого запроса `path`.
    pub fn wait(&self, path: &str, limit: Duration) -> bool {
        self.wait_for(limit, |t| t.path() == path && t.end != End::Open)
    }

    /// Ждёт пришедшего запроса `path`, пусть и без ответа.
    pub fn arrived(&self, path: &str, limit: Duration) -> bool {
        self.wait_for(limit, |t| t.path() == path)
    }

    fn wait_for(&self, limit: Duration, ok: impl Fn(&Truth) -> bool) -> bool {
        let end = Instant::now() + limit;
        loop {
            let hit = self.log.lock().is_ok_and(|l| l.iter().any(&ok));
            if hit || Instant::now() > end {
                return hit;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Детерминированный текст: одинаков в каждом прогоне, без длинных повторов.
fn filler(n: usize) -> Vec<u8> {
    let mut x = 1u32;
    (0..n)
        .map(|i| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            if i % 80 == 79 {
                b'\n'
            } else {
                b'a' + ((x >> 24) % 26) as u8
            }
        })
        .collect()
}

fn story() -> Vec<u8> {
    let mut v = "сжатый ответ ✓\n".repeat(40).into_bytes();
    v.extend(filler(4000));
    v
}

struct Reply {
    status: u16,
    headers: Headers,
    wire: Vec<u8>,
    plain: Vec<u8>,
}

fn reply(status: u16, mime: &str, plain: &[u8]) -> Reply {
    Reply {
        status,
        headers: vec![("Content-Type".into(), mime.into())],
        wire: plain.to_vec(),
        plain: plain.to_vec(),
    }
}

fn packed(enc: &str) -> io::Result<Reply> {
    let plain = story();
    let wire = match enc {
        "gzip" => {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(&plain)?;
            e.finish()?
        }
        "br" => {
            let mut out = Vec::new();
            brotli::CompressorWriter::new(&mut out, 4096, 5, 22).write_all(&plain)?;
            out
        }
        _ => zstd::encode_all(&plain[..], 3)?,
    };
    let mut r = reply(200, "text/plain; charset=utf-8", &plain);
    r.headers.push(("Content-Encoding".into(), enc.into()));
    r.wire = wire;
    Ok(r)
}

fn route(path: &str, body: &[u8]) -> io::Result<Reply> {
    const HTML: &str = "text/html; charset=utf-8";
    const JS: &str = "text/javascript; charset=utf-8";
    const TEXT: &str = "text/plain; charset=utf-8";
    let page = |mime, s: &str| Ok(reply(200, mime, s.as_bytes()));
    match path {
        "/" => {
            let mut r = reply(200, HTML, include_bytes!("../../pages/capture/index.html"));
            // повтор имени: слияние двух строк в одну — потеря
            r.headers
                .push(("Set-Cookie".into(), "sid=abc; Path=/".into()));
            r.headers
                .push(("Set-Cookie".into(), "theme=dark; Path=/".into()));
            Ok(r)
        }
        "/con.js" => page(JS, CON_JS),
        "/run.js" => page(JS, include_str!("../../pages/capture/run.js")),
        "/w.js" => page(JS, include_str!("../../pages/capture/worker.js")),
        "/probe.js" => page(JS, include_str!("../../pages/capture/probe.js")),
        "/frame.html" => page(HTML, include_str!("../../pages/capture/frame.html")),
        "/bye" => page(HTML, include_str!("../../pages/capture/bye.html")),
        "/world" => page(HTML, include_str!("../../pages/capture/world.html")),
        "/probe" => page(HTML, include_str!("../../pages/capture/probe.html")),
        "/a.js" => page(JS, "window.fromA = 7;\n"),
        "/s.css" => page("text/css", "h1 { color: #c00; }\n"),
        "/img.png" => Ok(reply(200, "image/png", crate::proxyleak::traps::PNG)),
        "/xhr" => {
            let mut r = reply(200, "application/json", "{\"xhr\":\"ответ\"}".as_bytes());
            r.headers.push(("x-lower-case".into(), "1".into()));
            r.headers.push(("X-Many".into(), "one".into()));
            r.headers.push(("X-Many".into(), "two".into()));
            Ok(r)
        }
        "/echo" => Ok(reply(
            200,
            "application/json",
            &[b"{\"got\":", body, b"}"].concat(),
        )),
        "/missing" => Ok(reply(404, TEXT, b"no such page")),
        "/unread" => Ok(reply(200, TEXT, b"nobody reads this")),
        "/bin" => Ok(reply(
            200,
            "application/octet-stream",
            &body.iter().rev().copied().collect::<Vec<_>>(),
        )),
        "/gzip" | "/br" | "/zstd" => packed(&path[1..]),
        "/r302" | "/r307" => {
            let code = if path == "/r302" { 302 } else { 307 };
            let mut r = reply(code, TEXT, b"");
            r.headers.push(("Location".into(), format!("/after{code}")));
            Ok(r)
        }
        "/after302" | "/after307" => Ok(reply(200, TEXT, &[b"landed ", body].concat())),
        "/frame-data" | "/worker-data" => Ok(reply(200, TEXT, &[b"data ", body].concat())),
        "/big" => Ok(reply(200, "text/plain", &filler(BIG))),
        "/beacon" | "/keepalive" | "/beacon-now" | "/keepalive-now" | "/report" => {
            Ok(reply(204, TEXT, b""))
        }
        "/end" => Ok(reply(200, TEXT, b"end")),
        "/slow" => Ok(reply(200, TEXT, b"slow")),
        _ => Ok(reply(404, TEXT, b"unknown path")),
    }
}

pub fn reason(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        204 => "No Content",
        302 => "Found",
        307 => "Temporary Redirect",
        _ => "Not Found",
    }
}

struct Conn {
    port: u16,
    log: Arc<Mutex<Vec<Truth>>>,
    go: Arc<AtomicBool>,
}

impl Conn {
    fn edit(&self, i: usize, f: impl FnOnce(&mut Truth)) {
        if let Ok(mut l) = self.log.lock() {
            f(&mut l[i]);
        }
    }

    fn serve(&self, tcp: TcpStream) {
        let _ = tcp.set_nodelay(true);
        let Ok(read) = tcp.try_clone() else { return };
        let (mut r, mut w) = (BufReader::new(read), tcp);
        while let Ok(Some((i, body))) = self.request(&mut r) {
            let Ok(true) = self.respond(i, &body, &mut r, &mut w) else {
                return;
            };
        }
    }

    /// Читает запрос и заводит запись: заголовки — дословно, в порядке прихода.
    fn request(&self, r: &mut BufReader<TcpStream>) -> io::Result<Option<(usize, Vec<u8>)>> {
        let mut line = Vec::new();
        r.read_until(b'\n', &mut line)?;
        let first = String::from_utf8_lossy(&line).trim_end().to_string();
        let mut p = first.split(' ');
        let (Some(method), Some(target)) = (p.next().filter(|m| !m.is_empty()), p.next()) else {
            return Ok(None);
        };
        let mut headers = Headers::new();
        loop {
            line.clear();
            r.read_until(b'\n', &mut line)?;
            let l = String::from_utf8_lossy(&line)
                .trim_end_matches(['\r', '\n'])
                .to_string();
            let Some((n, v)) = l.split_once(':') else {
                break;
            };
            headers.push((n.to_string(), v.trim().to_string()));
        }
        let get = |n: &str| {
            headers
                .iter()
                .find(|h| h.0.eq_ignore_ascii_case(n))
                .map(|h| h.1.clone())
        };
        let mut body = Vec::new();
        if get("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
            loop {
                line.clear();
                r.read_until(b'\n', &mut line)?;
                let n = usize::from_str_radix(String::from_utf8_lossy(&line).trim(), 16)
                    .map_err(io::Error::other)?;
                let at = body.len();
                body.resize(at + n, 0);
                r.read_exact(&mut body[at..])?;
                r.read_until(b'\n', &mut Vec::new())?;
                if n == 0 {
                    break;
                }
            }
        } else {
            body.resize(
                get("content-length")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
                0,
            );
            r.read_exact(&mut body)?;
        }
        let scheme = if get("upgrade").is_some() {
            "ws"
        } else {
            "http"
        };
        let t = Truth {
            method: method.into(),
            url: format!("{scheme}://127.0.0.1:{}{target}", self.port),
            headers,
            body: body.clone(),
            status: None,
            resp_headers: Vec::new(),
            head_len: 0,
            wire: Vec::new(),
            plain: Vec::new(),
            frames: Vec::new(),
            gone: false,
            close: None,
            end: End::Open,
        };
        let mut l = self.log.lock().map_err(|_| io::Error::other("журнал"))?;
        l.push(t);
        Ok(Some((l.len() - 1, body)))
    }

    fn head(&self, i: usize, status: u16, headers: Headers, w: &mut TcpStream) -> io::Result<()> {
        let mut h = format!("HTTP/1.1 {status} {}\r\n", reason(status));
        for (n, v) in &headers {
            h.push_str(&format!("{n}: {v}\r\n"));
        }
        h.push_str("\r\n");
        self.edit(i, |t| {
            (t.status, t.resp_headers, t.head_len) = (Some(status), headers, h.len())
        });
        w.write_all(h.as_bytes())
    }

    /// Ответ; `false` — соединение больше не годится.
    fn respond(
        &self,
        i: usize,
        body: &[u8],
        r: &mut BufReader<TcpStream>,
        w: &mut TcpStream,
    ) -> io::Result<bool> {
        let t = self
            .log()
            .get(i)
            .cloned()
            .ok_or_else(|| io::Error::other("запись"))?;
        match t.path() {
            "/hang" => {
                // ответа не будет: ждём, пока клиент закроет соединение
                w.set_read_timeout(Some(Duration::from_secs(15)))?;
                let gone = match r.read(&mut [0u8; 1]) {
                    Ok(n) => n == 0,
                    Err(e) => !matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ),
                };
                self.edit(i, |t| t.end = if gone { End::Aborted } else { End::Open });
                Ok(false)
            }
            "/ws" => {
                self.edit(i, |t| t.end = End::Frames);
                let key = t.header("sec-websocket-key").unwrap_or("");
                let accept = base64(&sha1(
                    format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
                ));
                let h = [
                    ("Upgrade", "websocket"),
                    ("Connection", "Upgrade"),
                    ("Sec-WebSocket-Accept", &accept),
                ];
                self.head(
                    i,
                    101,
                    h.map(|(a, b)| (a.to_string(), b.to_string())).to_vec(),
                    w,
                )?;
                self.websocket(i, r, w)?;
                Ok(false)
            }
            "/sse" => {
                self.edit(i, |t| t.end = End::Frames);
                self.head(
                    i,
                    200,
                    vec![
                        ("Content-Type".into(), "text/event-stream".into()),
                        ("Connection".into(), "close".into()),
                    ],
                    w,
                )?;
                for (kind, data, raw) in [
                    ("message", "первое", "data: первое\n\n"),
                    ("tick", "two", "event: tick\nid: 7\ndata: two\n\n"),
                    (
                        "message",
                        "three\nlines",
                        ": comment\ndata: three\ndata: lines\n\n",
                    ),
                    ("tick", "{\"n\":4}", "event: tick\ndata: {\"n\":4}\n\n"),
                ] {
                    self.edit(i, |t| {
                        t.frames.push(Frame {
                            sent: false,
                            kind: kind.into(),
                            data: data.into(),
                        });
                        t.wire.extend(raw.as_bytes());
                        t.plain.extend(raw.as_bytes());
                    });
                    w.write_all(raw.as_bytes())?;
                    std::thread::sleep(Duration::from_millis(20));
                }
                w.set_read_timeout(Some(Duration::from_secs(15)))?;
                let gone = match r.read(&mut [0u8; 1]) {
                    Ok(n) => n == 0,
                    Err(e) => e.kind() == io::ErrorKind::ConnectionReset,
                };
                self.edit(i, |t| t.gone = gone);
                Ok(false)
            }
            path => {
                let end = Instant::now() + Duration::from_secs(20);
                while path == "/slow" && !self.go.load(Ordering::SeqCst) && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(10));
                }
                let mut a = route(path, body)?;
                if a.status != 204 {
                    a.headers
                        .push(("Content-Length".into(), a.wire.len().to_string()));
                }
                self.edit(i, |t| (t.wire, t.plain) = (a.wire.clone(), a.plain));
                self.head(i, a.status, a.headers, w)?;
                w.write_all(&a.wire)?;
                self.edit(i, |t| t.end = End::Done);
                Ok(true)
            }
        }
    }

    fn log(&self) -> Vec<Truth> {
        self.log.lock().map(|l| l.clone()).unwrap_or_default()
    }

    /// На каждое сообщение страницы — своё: текст на текст, двоичное на двоичное.
    fn websocket(&self, i: usize, r: &mut impl Read, w: &mut impl Write) -> io::Result<()> {
        let (mut msg, mut kind) = (Vec::new(), 0);
        loop {
            let (fin, op, data) = read_frame(r)?;
            match op {
                8 => {
                    self.edit(i, |t| t.close = Some(data.clone()));
                    write_frame(w, 8, &data, false)?;
                    return Ok(());
                }
                9 => write_frame(w, 10, &data, false)?,
                10 => {}
                _ => {
                    if op != 0 {
                        kind = op;
                    }
                    msg.extend(data);
                    if fin {
                        let got = std::mem::take(&mut msg);
                        let back = if kind == 1 {
                            [b"server:", &got[..]].concat()
                        } else {
                            got.iter().rev().copied().collect()
                        };
                        self.edit(i, |t| {
                            t.frames.push(Frame {
                                sent: true,
                                kind: kind_name(kind).into(),
                                data: got,
                            });
                            t.frames.push(Frame {
                                sent: false,
                                kind: kind_name(kind).into(),
                                data: back.clone(),
                            });
                        });
                        write_frame(w, kind, &back, false)?;
                    }
                }
            }
        }
    }
}

/// Кадр закрытия веб-сокета: в журнале он бывает, в записи сервера это `Truth::close`.
pub const CLOSE: &str = "кадр закрытия";

pub fn kind_name(op: u8) -> &'static str {
    match op {
        1 => "text",
        8 => CLOSE,
        9.. => "служебный кадр",
        _ => "binary",
    }
}

/// Кадр веб-сокета (RFC 6455): последний ли, код, данные без маски.
pub fn read_frame(r: &mut impl Read) -> io::Result<(bool, u8, Vec<u8>)> {
    let mut h = [0u8; 2];
    r.read_exact(&mut h)?;
    let n = match h[1] & 127 {
        126 => {
            let mut b = [0u8; 2];
            r.read_exact(&mut b)?;
            u64::from(u16::from_be_bytes(b))
        }
        127 => {
            let mut b = [0u8; 8];
            r.read_exact(&mut b)?;
            u64::from_be_bytes(b)
        }
        n => u64::from(n),
    };
    let mut mask = [0u8; 4];
    if h[1] & 128 != 0 {
        r.read_exact(&mut mask)?;
    }
    let mut data = vec![0u8; usize::try_from(n).map_err(io::Error::other)?];
    r.read_exact(&mut data)?;
    data.iter_mut()
        .zip(mask.iter().cycle())
        .for_each(|(b, m)| *b ^= m);
    Ok((h[0] & 128 != 0, h[0] & 15, data))
}

/// `masked` — кадр клиента: по RFC он обязан быть с маской; нулевая маска данные не меняет.
pub fn write_frame(w: &mut impl Write, op: u8, data: &[u8], masked: bool) -> io::Result<()> {
    let bit = if masked { 128 } else { 0 };
    let mut h = vec![128 | op];
    match data.len() {
        n @ 0..=125 => h.push(bit | n as u8),
        n @ 126..=65535 => {
            h.push(bit | 126);
            h.extend((n as u16).to_be_bytes());
        }
        n => {
            h.push(bit | 127);
            h.extend((n as u64).to_be_bytes());
        }
    }
    if masked {
        h.extend([0; 4]);
    }
    h.extend(data);
    w.write_all(&h)?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exchange(raw: &[u8]) -> (Server, Vec<u8>) {
        let s = Server::start().unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
        c.write_all(raw).unwrap();
        c.shutdown(std::net::Shutdown::Write).unwrap();
        let mut got = Vec::new();
        c.read_to_end(&mut got).unwrap();
        (s, got)
    }

    #[test]
    fn slow_waits_for_release() {
        let s = Server::start().unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
        c.write_all(b"GET /slow HTTP/1.1\r\n\r\n").unwrap();
        assert!(s.arrived("/slow", Duration::from_secs(5)));
        assert!(
            !s.wait("/slow", Duration::from_millis(200)),
            "ответ держится"
        );
        assert_eq!(s.log()[0].status, None);
        s.release();
        assert!(s.wait("/slow", Duration::from_secs(5)));
        assert_eq!(s.log()[0].status, Some(200));
    }

    #[test]
    fn record_is_what_went_over_the_wire() {
        let (s, got) = exchange(b"POST /bin?x=1 HTTP/1.1\r\nHost: h\r\nx-A: 1\r\nX-a: 2\r\nContent-Length: 3\r\n\r\n\x00\xff\x01");
        let l = s.log();
        assert_eq!(
            (l.len(), l[0].path(), l[0].url.ends_with("/bin?x=1")),
            (1, "/bin", true)
        );
        let names: Vec<&str> = l[0].headers.iter().map(|h| h.0.as_str()).collect();
        assert_eq!(
            names,
            ["Host", "x-A", "X-a", "Content-Length"],
            "порядок, регистр и повторы"
        );
        assert_eq!(
            (&l[0].body[..], &l[0].plain[..]),
            (&b"\x00\xff\x01"[..], &b"\x01\xff\x00"[..])
        );
        assert_eq!(
            got.len(),
            l[0].head_len + l[0].wire.len(),
            "размер головы и тела — как ушло"
        );
        assert!(got.ends_with(&l[0].wire));
    }

    #[test]
    fn close_code_and_page_closing_the_stream_are_recorded() {
        let s = Server::start().unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
        c.write_all(b"GET /ws HTTP/1.1\r\nUpgrade: websocket\r\n\r\n")
            .unwrap();
        write_frame(&mut c, 8, &1000u16.to_be_bytes(), true).unwrap();
        c.read_to_end(&mut Vec::new()).unwrap();
        assert_eq!(s.log()[0].close, Some(vec![3, 232]));
        let mut c = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
        c.write_all(b"GET /sse HTTP/1.1\r\n\r\n").unwrap();
        assert!(s.wait_for(Duration::from_secs(5), |t| t.frames.len() == 4));
        assert!(!s.log()[1].gone);
        drop(c);
        assert!(s.wait_for(Duration::from_secs(5), |t| t.gone));
    }

    #[test]
    fn packed_answers_unpack_to_plain() {
        for enc in ["gzip", "br", "zstd"] {
            let r = packed(enc).unwrap();
            assert!(r.wire.len() < r.plain.len(), "{enc} сжат");
            let mut out = Vec::new();
            match enc {
                "gzip" => flate2::read::GzDecoder::new(&r.wire[..])
                    .read_to_end(&mut out)
                    .unwrap(),
                "br" => brotli::Decompressor::new(&r.wire[..], 4096)
                    .read_to_end(&mut out)
                    .unwrap(),
                _ => {
                    out = zstd::decode_all(&r.wire[..]).unwrap();
                    out.len()
                }
            };
            assert_eq!(out, r.plain, "{enc}");
        }
    }

    #[test]
    fn frames_survive_every_length_form() {
        for n in [0, 125, 126, 65535, 65536] {
            for masked in [false, true] {
                let (data, mut buf) = (filler(n), Vec::new());
                write_frame(&mut buf, 2, &data, masked).unwrap();
                assert_eq!(read_frame(&mut &buf[..]).unwrap(), (true, 2, data));
            }
        }
        // чужая ненулевая маска снимается
        assert_eq!(
            read_frame(&mut &[0x81, 0x82, 1, 2, 3, 4, b'h' ^ 1, b'i' ^ 2][..])
                .unwrap()
                .2,
            b"hi"
        );
    }
}
