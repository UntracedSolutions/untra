//! Журнал по HTTP/2: истина — кадры, которые прочитал и записал сервер (TLS, ALPN h2). Он разбирает и пишет
//! их сам: порядок полей, псевдозаголовки и повторы — как на проводе.

use super::*;
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, SanType};
use tokio_rustls::rustls::{self, pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer}};

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const RST_STREAM: u8 = 3;
const SETTINGS: u8 = 4;
const PING: u8 = 6;
const CONTINUATION: u8 = 9;
const END_STREAM: u8 = 0x1;
const END_HEADERS: u8 = 0x4;

type Fields = Vec<(String, String)>;
/// Поля ответа, как их пишет сервер.
type Written<'a> = &'a [(&'a str, &'a str)];

/// Запрос, как его прочитал сервер.
#[derive(Clone, Debug, Default)]
struct Got {
    conn: usize,
    stream: u32,
    /// Вес потока из HEADERS, 1–256.
    weight: u16,
    fields: Fields,
    body: Vec<u8>,
    /// Клиент сбросил поток.
    reset: bool,
}

impl Got {
    fn path(&self) -> &str {
        &self.fields.iter().find(|f| f.0 == ":path").unwrap().1
    }

    /// Поля для сравнения с записью: крошки `cookie` — одним полем (RFC 9113, 8.2.3).
    fn joined(&self) -> Fields {
        let mut out = Fields::new();
        for (n, v) in &self.fields {
            match out.last_mut() {
                Some((last, value)) if n == "cookie" && last == n => *value += &format!("; {v}"),
                _ => out.push((n.clone(), v.clone())),
            }
        }
        out
    }
}

type Seen2 = Arc<Mutex<Vec<Got>>>;
type Io = rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>;

struct Conn {
    io: Io,
}

impl Conn {
    fn write(&mut self, kind: u8, flags: u8, stream: u32, payload: &[u8]) -> std::io::Result<()> {
        let len = u32::try_from(payload.len()).unwrap().to_be_bytes();
        let mut f = vec![len[1], len[2], len[3], kind, flags];
        f.extend_from_slice(&stream.to_be_bytes());
        f.extend_from_slice(payload);
        self.io.write_all(&f)?;
        self.io.flush()
    }

    /// Блок HPACK из литералов без таблицы: порядок и повторы — ровно `fields`.
    fn head(&mut self, stream: u32, end: bool, fields: Written) -> std::io::Result<()> {
        let mut block = Vec::new();
        for (n, v) in fields {
            block.push(0);
            for s in [n, v] {
                assert!(s.len() < 127, "{s}");
                block.push(s.len() as u8);
                block.extend_from_slice(s.as_bytes());
            }
        }
        self.write(HEADERS, END_HEADERS | if end { END_STREAM } else { 0 }, stream, &block)
    }

    fn data(&mut self, stream: u32, end: bool, bytes: &[u8]) -> std::io::Result<()> {
        self.write(DATA, if end { END_STREAM } else { 0 }, stream, bytes)
    }
}

/// Ответы сервера: вызывается на каждый прочитанный до конца запрос.
type Answer = fn(&mut Conn, &Got, &[Got]) -> std::io::Result<()>;

fn serve_h2(answer: Answer) -> (u16, Vec<u8>, Seen2) {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.distinguished_name.push(rcgen::DnType::CommonName, "untra test CA");
    let pem = ca.self_signed(&ca_key).unwrap().pem().into_bytes();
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
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Seen2::default();
    let out = seen.clone();
    std::thread::spawn(move || {
        for (conn, tcp) in l.incoming().flatten().enumerate() {
            let (cfg, seen) = (cfg.clone(), seen.clone());
            std::thread::spawn(move || {
                tcp.set_nodelay(true)?;
                let tls = rustls::ServerConnection::new(cfg).unwrap();
                session(Conn { io: rustls::StreamOwned::new(tls, tcp) }, conn, &seen, answer)
            });
        }
    });
    (port, pem, out)
}

fn session(mut c: Conn, conn: usize, seen: &Seen2, answer: Answer) -> std::io::Result<()> {
    let mut preface = [0u8; 24];
    c.io.read_exact(&mut preface)?;
    assert_eq!(&preface, b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
    c.write(SETTINGS, 0, 0, &[])?;
    let mut hpack = super::hpack::Decoder::new();
    let mut open: Vec<(Got, Vec<u8>)> = Vec::new();
    loop {
        let mut head = [0u8; 9];
        c.io.read_exact(&mut head)?;
        let mut payload = vec![0u8; u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize];
        c.io.read_exact(&mut payload)?;
        let (kind, flags) = (head[3], head[4]);
        let stream = u32::from_be_bytes([head[5], head[6], head[7], head[8]]);
        match kind {
            SETTINGS if flags & 0x1 == 0 => c.write(SETTINGS, 0x1, 0, &[])?,
            PING if flags & 0x1 == 0 => c.write(PING, 0x1, 0, &payload)?,
            HEADERS => {
                assert_eq!(flags & 0x8, 0, "дополнение HEADERS");
                let skip = if flags & 0x20 != 0 { 5 } else { 0 };
                let weight = if skip == 5 { u16::from(payload[4]) + 1 } else { 0 };
                open.push((Got { conn, stream, weight, ..Got::default() }, payload[skip..].to_vec()));
            }
            CONTINUATION => open.iter_mut().find(|o| o.0.stream == stream).unwrap().1.extend(&payload),
            DATA => {
                assert_eq!(flags & 0x8, 0, "дополнение DATA");
                open.iter_mut().find(|o| o.0.stream == stream).unwrap().0.body.extend(&payload);
            }
            RST_STREAM => {
                seen.lock().unwrap().iter_mut().filter(|g| (g.conn, g.stream) == (conn, stream)).for_each(|g| g.reset = true);
                open.retain(|o| o.0.stream != stream);
                continue;
            }
            _ => continue,
        }
        let Some(at) = open.iter().position(|o| o.0.stream == stream) else { continue };
        if matches!(kind, HEADERS | CONTINUATION) && flags & END_HEADERS != 0 {
            open[at].0.fields = hpack.decode(&open[at].1);
        }
        if matches!(kind, HEADERS | DATA) && flags & END_STREAM != 0 {
            let got = open.remove(at).0;
            let all = {
                let mut seen = seen.lock().unwrap();
                seen.push(got.clone());
                seen.clone()
            };
            answer(&mut c, &got, &all)?;
        }
    }
}

type OpenH2 = fn(untra_net::ClientBuilder) -> Arc<dyn ResourceLoader>;

use super::{in_process as direct, through_broker as engine};

cases! { records_match_the_frames streams_of_one_connection phases broken_streams hops_and_cookies synchronous_loads_are_urgent }

fn open_page(open: OpenH2, port: u16, pem: Vec<u8>, j: &NetJournal) -> Page {
    load(open(client().ca_pem(pem)), &format!("https://127.0.0.1:{port}/"), j)
}

fn owned(fields: Written) -> Fields {
    // `:status` запись держит отдельно ([`untra_page::NetReply::status`]).
    fields.iter().filter(|f| f.0 != ":status").map(|(n, v)| (n.to_string(), v.to_string())).collect()
}

fn of<'a>(seen: &'a [Got], path: &str) -> &'a Got {
    seen.iter().find(|g| g.path() == path).unwrap_or_else(|| panic!("{path}: сервер не видел"))
}

const HTML: Written<'static> = &[(":status", "200"), ("content-type", "text/html")];
const EMPTY: &[u8] = b"<!DOCTYPE html>";

/// Обмен: отправленное тело, полученное после распаковки и его длина в кадрах DATA.
struct Exchange(&'static str, &'static str, u16, Written<'static>, &'static [u8], &'static [u8], usize);

/// Документ, сжатый стиль, `fetch()` с телом и ответ без тела: поля обеих сторон, тела и размер DATA.
fn records_match_the_frames(open: OpenH2) {
    const DOC: Written<'static> = &[(":status", "200"), ("x-z", "1"), ("content-type", "text/html"), ("x-dup", "b"), ("x-dup", "a"), ("x-a", "")];
    const STYLE: Written<'static> = &[(":status", "200"), ("content-encoding", "gzip"), ("content-type", "text/css")];
    const PUT: Written<'static> = &[(":status", "201"), ("x-b", "2"), ("x-a", "1")];
    const NONE: Written<'static> = &[(":status", "204"), ("x-none", "1")];
    fn answer(c: &mut Conn, g: &Got, _: &[Got]) -> std::io::Result<()> {
        match g.path() {
            "/" => {
                c.head(g.stream, false, DOC)?;
                // Тело документа — несколькими кадрами, последний пуст.
                PAGE.chunks(7).try_for_each(|b| c.data(g.stream, false, b))?;
                c.data(g.stream, true, b"")
            }
            "/s.css" => {
                c.head(g.stream, false, STYLE)?;
                c.data(g.stream, true, &gzip(CSS))
            }
            "/put?q=%20" => {
                c.head(g.stream, false, PUT)?;
                c.data(g.stream, true, b"stored")
            }
            "/none" => c.head(g.stream, true, NONE),
            _ => c.head(g.stream, true, &[(":status", "404")]),
        }
    }
    let (port, pem, seen) = serve_h2(answer);
    let j = journal(BodyLimits::default());
    let mut p = open_page(open, port, pem, &j);
    let run = "Promise.all([
        fetch('/put?q=%20', {method: 'PUT', headers: {'X-MiXed': 'v'}, body: 'sent bytes'}).then(r => r.text()),
        fetch('/none').then(r => r.status),
    ]).then(a => a.join())";
    assert_eq!(p.evaluate(run).unwrap(), "stored,204");
    let packed = gzip(CSS);
    let expected: [Exchange; 4] = [
        Exchange("/", "GET", 200, DOC, b"", PAGE, PAGE.len()),
        Exchange("/s.css", "GET", 200, STYLE, b"", CSS, packed.len()),
        Exchange("/put?q=%20", "PUT", 201, PUT, b"sent bytes", b"stored", 6),
        Exchange("/none", "GET", 204, NONE, b"", b"", 0),
    ];
    for Exchange(path, method, status, head, sent, got, wire) in expected {
        let r = settled(&j, path.split('?').next().unwrap());
        let g = of(&seen.lock().unwrap(), path).clone();
        let host = format!("127.0.0.1:{port}");
        let pseudo = [(":method", method), (":authority", &host), (":scheme", "https"), (":path", path)];
        assert_eq!(r.request_headers[..4], owned(&pseudo), "{path}");
        assert_eq!(r.request_headers, g.joined(), "{path}");
        assert!(r.headers_sent, "{path}");
        assert_eq!((bytes(&r.request_body), g.body.as_slice()), (sent, sent), "{path}");
        let reply = r.response.as_ref().unwrap();
        assert_eq!((reply.status, reply.status_text.as_str(), &reply.headers), (status, "", &owned(head)), "{path}");
        assert_eq!((bytes(&r.response_body), r.decoded_size, r.encoded_size), (got, got.len() as u64, Some(wire as u64)), "{path}");
        assert_eq!((&r.state, r.protocol.as_deref()), (&NetState::Finished, Some("HTTP/2.0")), "{path}");
        assert_eq!(r.remote.as_deref(), Some(host.as_str()), "{path}");
    }
}

/// Синхронный XHR страницы и воркера и `importScripts` уходят срочнее асинхронных, главный скрипт воркера — ниже. Съёмка
/// Chrome for Testing 157.0.8103.78, HTTP/2, Windows и Linux.
fn synchronous_loads_are_urgent(open: OpenH2) {
    fn answer(c: &mut Conn, g: &Got, _: &[Got]) -> std::io::Result<()> {
        const SCRIPT: Written<'static> = &[(":status", "200"), ("content-type", "text/javascript")];
        let (head, body): (Written, &[u8]) = match g.path() {
            "/" => (HTML, b"<!DOCTYPE html><script>
                const get = (u, a) => { const x = new XMLHttpRequest(); x.open('GET', u, a); x.send(); };
                get('/page-sync', false); get('/page-xhr', true); new Worker('/w.js');</script>"),
            "/w.js" => (SCRIPT, b"importScripts('/i.js'); get('/w-sync', false); get('/w-xhr', true);"),
            "/i.js" => (SCRIPT, b"const get = (u, a) => { const x = new XMLHttpRequest(); x.open('GET', u, a); x.send(); };"),
            _ => (HTML, EMPTY),
        };
        c.head(g.stream, false, head)?;
        c.data(g.stream, true, body)
    }
    let (port, pem, seen) = serve_h2(answer);
    let j = journal(BodyLimits::default());
    let _p = open_page(open, port, pem, &j);
    for (path, want, weight) in [
        ("/page-sync", "u=0, i", 256),
        ("/w-sync", "u=0, i", 256),
        ("/i.js", "u=0, i", 256),
        ("/page-xhr", "u=1, i", 220),
        ("/w-xhr", "u=1, i", 220),
        ("/w.js", "u=4, i", 110),
    ] {
        settled(&j, path);
        let g = of(&seen.lock().unwrap(), path).clone();
        let priority = g.fields.iter().find(|f| f.0 == "priority").map(|f| f.1.as_str());
        assert_eq!((priority, g.weight), (Some(want), weight), "{path}");
    }
}

/// Шесть запросов в одном соединении: сервер ждёт все и отвечает в обратном порядке, чередуя кадры.
fn streams_of_one_connection(open: OpenH2) {
    const N: usize = 6;
    fn answer(c: &mut Conn, g: &Got, all: &[Got]) -> std::io::Result<()> {
        if !g.path().starts_with("/m") {
            c.head(g.stream, false, HTML)?;
            return c.data(g.stream, true, EMPTY);
        }
        let mut waiting: Vec<_> = all.iter().filter(|g| g.path().starts_with("/m")).collect();
        if waiting.len() < N {
            return Ok(());
        }
        waiting.reverse();
        for g in &waiting {
            c.head(g.stream, false, &[(":status", "200"), ("x-path", g.path())])?;
        }
        for part in 0..3 {
            for g in &waiting {
                c.data(g.stream, part == 2, format!("{}:{part};", g.path()).as_bytes())?;
            }
        }
        Ok(())
    }
    let (port, pem, seen) = serve_h2(answer);
    let j = journal(BodyLimits::default());
    let mut p = open_page(open, port, pem, &j);
    let run = format!("Promise.all([...Array({N}).keys()].map(i => fetch('/m' + i, {{headers: {{'x-n': '' + i}}}}).then(r => r.text()))).then(() => 'ok')");
    assert_eq!(p.evaluate(&run).unwrap(), "ok");
    let conn = of(&seen.lock().unwrap(), "/").conn;
    for i in 0..N {
        let path = format!("/m{i}");
        let r = settled(&j, &path);
        let g = of(&seen.lock().unwrap(), &path).clone();
        assert_eq!(g.conn, conn, "{path}");
        assert_eq!(r.request_headers, g.joined());
        assert!(r.request_headers.contains(&("x-n".into(), i.to_string())), "{path}");
        assert_eq!(r.response.as_ref().unwrap().headers, owned(&[("x-path", path.as_str())]));
        let body = format!("{path}:0;{path}:1;{path}:2;");
        assert_eq!((bytes(&r.response_body), r.encoded_size), (body.as_bytes(), Some(body.len() as u64)));
        assert!(r.timings.connect.is_none() && r.timings.ssl.is_none(), "{path}: {:?}", r.timings);
    }
}

/// Этапы: соединение и TLS — у первого запроса, ожидание и приём — по паузам сервера.
fn phases(open: OpenH2) {
    const STEP: Duration = Duration::from_millis(300);
    fn answer(c: &mut Conn, g: &Got, _: &[Got]) -> std::io::Result<()> {
        if g.path() != "/slow" {
            c.head(g.stream, false, HTML)?;
            return c.data(g.stream, true, EMPTY);
        }
        std::thread::sleep(STEP);
        c.head(g.stream, false, &[(":status", "200")])?;
        c.data(g.stream, false, b"ab")?;
        std::thread::sleep(STEP);
        c.data(g.stream, true, b"cd")
    }
    let (port, pem, _) = serve_h2(answer);
    let j = journal(BodyLimits::default());
    let mut p = open_page(open, port, pem, &j);
    let doc = settled(&j, "/").timings;
    assert!(doc.connect.is_some_and(|c| c > 0.0) && doc.ssl.is_some_and(|s| s > 0.0 && s <= doc.connect.unwrap()), "{doc:?}");
    assert_eq!(p.evaluate("fetch('/slow').then(r => r.text())").unwrap(), "abcd");
    let r = settled(&j, "/slow");
    let t = r.timings;
    let step = STEP.as_secs_f64() * 1000.0;
    let near = |v: Option<f64>| v.is_some_and(|v| v >= step * 0.9 && v < step * 1.9);
    assert!(near(t.wait) && near(t.receive), "{t:?}");
    assert!(t.send.is_none() && t.connect.is_none() && t.ssl.is_none(), "{t:?}");
    let sum: f64 = [t.blocked, t.dns, t.connect, t.send, t.wait, t.receive].into_iter().flatten().sum();
    assert!(sum <= r.time_ms.unwrap() + 1.0, "{sum} {r:?}");
}

/// Сброс потока сервером — ошибка, отмена страницей — отмена (сервер видит сброс); пришедшее остаётся.
fn broken_streams(open: OpenH2) {
    fn answer(c: &mut Conn, g: &Got, _: &[Got]) -> std::io::Result<()> {
        match g.path() {
            "/reset" => {
                c.head(g.stream, false, &[(":status", "200"), ("content-type", "text/plain")])?;
                c.data(g.stream, false, b"half")?;
                // Сброс — после того как страница получила часть тела.
                std::thread::sleep(Duration::from_millis(200));
                // INTERNAL_ERROR
                c.write(RST_STREAM, 0, g.stream, &2u32.to_be_bytes())
            }
            "/long" => {
                c.head(g.stream, false, &[(":status", "200"), ("content-type", "text/plain")])?;
                c.data(g.stream, false, b"part")
            }
            _ => {
                c.head(g.stream, false, HTML)?;
                c.data(g.stream, true, EMPTY)
            }
        }
    }
    let (port, pem, seen) = serve_h2(answer);
    let j = journal(BodyLimits::default());
    let mut p = open_page(open, port, pem, &j);
    assert_eq!(p.evaluate("fetch('/reset').then(r => r.text()).catch(e => e.name)").unwrap(), "TypeError");
    let r = settled(&j, "/reset");
    assert!(matches!(r.state, NetState::Failed(_)), "{r:?}");
    assert_eq!(bytes(&r.response_body), b"half");
    let run = "(async () => {
        const c = new AbortController(), r = await fetch('/long', {signal: c.signal}), b = r.body.getReader();
        const {value} = await b.read(); c.abort();
        return value.length + await b.read().catch(e => e.name);
    })()";
    assert_eq!(p.evaluate(run).unwrap(), "4AbortError");
    let r = settled(&j, "/long");
    assert_eq!((&r.state, bytes(&r.response_body)), (&NetState::Cancelled, &b"part"[..]));
    let until = Instant::now() + Duration::from_secs(5);
    while !of(&seen.lock().unwrap(), "/long").reset {
        assert!(Instant::now() < until, "сервер не увидел сброса");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Перенаправление с куками: своя запись у каждого звена, `cookie` из нескольких пар — одно поле.
fn hops_and_cookies(open: OpenH2) {
    const FIRST: Written<'static> = &[(":status", "302"), ("location", "/to"), ("set-cookie", "a=1"), ("set-cookie", "b=2"), ("x-hop", "1")];
    fn answer(c: &mut Conn, g: &Got, _: &[Got]) -> std::io::Result<()> {
        match g.path() {
            "/from" => c.head(g.stream, true, FIRST),
            "/to" => {
                c.head(g.stream, false, &[(":status", "200")])?;
                c.data(g.stream, true, b"there")
            }
            _ => {
                c.head(g.stream, false, HTML)?;
                c.data(g.stream, true, EMPTY)
            }
        }
    }
    let (port, pem, seen) = serve_h2(answer);
    let j = journal(BodyLimits::default());
    let mut p = open_page(open, port, pem, &j);
    assert_eq!(p.evaluate("fetch('/from').then(r => r.text())").unwrap(), "there");
    let (from, to) = (settled(&j, "/from"), settled(&j, "/to"));
    let seen = seen.lock().unwrap();
    assert_eq!((to.redirect_from, to.chain), (Some(from.id), from.id));
    assert_eq!((from.response.as_ref().unwrap().status, &from.response.as_ref().unwrap().headers), (302, &owned(FIRST)));
    assert_eq!(from.request_headers, of(&seen, "/from").joined());
    assert_eq!(to.request_headers, of(&seen, "/to").joined());
    assert_eq!(of(&seen, "/to").fields.iter().filter(|f| f.0 == "cookie").count(), 2);
    assert!(to.request_headers.contains(&("cookie".into(), "a=1; b=2".into())), "{:?}", to.request_headers);
    assert_eq!(bytes(&to.response_body), b"there");
}
