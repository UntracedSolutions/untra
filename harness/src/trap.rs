//! Сервер-ловушка: TLS (rustls, самоподписанный сертификат `untra-ref.test`) на
//! 127.0.0.1, записывает первый TLS-рекорд ClientHello и кадры HTTP/2 клиента
//! до конца первого запроса. Нормализация — в `netnorm.rs`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Сквозной номер запроса (порядок HEADERS во всех соединениях процесса): сценарии берут n-й запрос пути.
static SEQ: AtomicU64 = AtomicU64::new(0);

pub const HOST: &str = "untra-ref.test";
const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
const BODY: &str = "<!doctype html><title>untra-ref</title><p>ok";
/// Страница с подресурсами (`./x collect net --sub`): каждый путь — свой вид запроса.
pub const SUB_PAGE: &str = "/sub/";
const SUB_BODY: &str = "<!doctype html><title>untra-ref-sub</title><link rel=\"stylesheet\" href=\"/sub/c.css\"><link rel=\"stylesheet\" crossorigin href=\"/sub/cc.css\"><script src=\"/sub/s.js\"></script><script async src=\"/sub/a.js\"></script><script defer src=\"/sub/d.js\"></script><script crossorigin src=\"/sub/sc.js\"></script><script type=\"module\" src=\"/sub/m.js\"></script><style>@font-face{font-family:u;src:url(/sub/u.woff2)}b{font-family:u}</style><img src=\"/sub/i.png\"><img crossorigin src=\"/sub/ic.png\"><b>x</b><video src=\"/sub/v.mp4\"></video><audio src=\"/sub/au.mp3\"></audio><script>var o='https://cors.untra-ref.test:'+location.port;['video','audio'].forEach(function(t){var e=document.createElement(t);e.src=o+(t=='video'?'/sub/vx.mp4':'/sub/ax.mp3');document.body.appendChild(e);});fetch('/sub/f').catch(function(){});var x=new XMLHttpRequest();x.open('GET','/sub/x');x.send();fetch('https://cors.untra-ref.test:'+location.port+'/sub/p',{method:'PUT',headers:{'content-type':'application/json','x-untra':'1'},body:'{}'}).catch(function(){});</script>";
/// Сценарии пользователя (`./x collect net --scen`): навигация, ссылка, форма POST с 302, reload, iframe.
pub const SCEN_PREFIX: &str = "/scen/";
/// Второй origin ловушки (тот же порт и сертификат): кросс-доменный запрос с предварительным.
pub const CORS_HOST: &str = "cors.untra-ref.test";
/// Путь кросс-доменного запроса: `OPTIONS` (предварительный) и следующий за ним `PUT`.
pub const CORS_PATH: &str = "/sub/p";

/// Разобранный ClientHello (сырые значения, до нормализации).
#[derive(Clone, Debug, Default)]
pub struct Hello {
    pub record_version: u16,
    pub handshake_version: u16,
    pub random: Vec<u8>,
    pub session_id: Vec<u8>,
    pub ciphers: Vec<u16>,
    pub compression: Vec<u8>,
    pub extensions: Vec<(u16, Vec<u8>)>,
}

/// Запись одного соединения.
#[derive(Clone, Debug, Default)]
pub struct Rec {
    pub hello: Option<Hello>,
    pub alpn: Option<String>,
    pub h2_frames: Vec<Value>,
    pub http1: Option<Value>,
    pub complete: bool,
    /// Путь первого запроса (`:path` или строка запроса HTTP/1.1).
    pub path: Option<String>,
    /// Все запросы соединения HTTP/2 по порядку: `{method, authority, path, headers, priority?}`.
    pub requests: Vec<Value>,
    pub error: Option<String>,
}

pub struct Trap {
    pub port: u16,
    pub ca_pem: String,
    /// base64(sha256(SPKI)) для `--ignore-certificate-errors-spki-list`.
    pub spki_b64: String,
    /// Все соединения запуска по порядку приёма.
    pub log: Log,
}

pub type Log = Arc<Mutex<Vec<Rec>>>;

/// Запись соединения в общий журнал.
pub struct Sink {
    log: Log,
    idx: usize,
}

impl Sink {
    fn put(&self, r: &Rec) {
        if let Ok(mut l) = self.log.lock() {
            l[self.idx] = r.clone();
        }
    }
}

impl Trap {
    pub fn snapshot(&self) -> Vec<Rec> {
        self.log.lock().map(|l| l.clone()).unwrap_or_default()
    }
}

pub fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

pub fn start() -> Result<Trap, String> {
    let key = KeyPair::generate().map_err(|e| format!("ключ: {e}"))?;
    let params =
        CertificateParams::new(vec![HOST.to_string(), CORS_HOST.to_string()]).map_err(|e| format!("сертификат: {e}"))?;
    let cert = params
        .self_signed(&key)
        .map_err(|e| format!("сертификат: {e}"))?;
    let spki_b64 = b64(&Sha256::digest(key.subject_public_key_info()));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("rustls: {e}"))?
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
        )
        .map_err(|e| format!("rustls: {e}"))?;
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    // возобновление невозможно: ни тикетов, ни хранилища сессий
    cfg.send_tls13_tickets = 0;
    cfg.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    let cfg = Arc::new(cfg);
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    // эталон Windows (ADR 076): chrome.exe дойдёт сюда только после проброса порта WSL
    crate::collect::win_wait_listen(port)?;
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let lg = log.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(tcp) = conn else { continue };
            let cfg = cfg.clone();
            let idx = {
                let mut g = lg.lock().expect("журнал");
                g.push(Rec::default());
                g.len() - 1
            };
            let sink = Sink {
                log: lg.clone(),
                idx,
            };
            std::thread::spawn(move || serve(tcp, cfg, sink));
        }
    });
    Ok(Trap {
        port,
        ca_pem: cert.pem(),
        spki_b64,
        log,
    })
}

/// Самописец: копирует первый TLS-рекорд, который читает rustls.
struct Tap {
    inner: TcpStream,
    first: Vec<u8>,
    done: bool,
}

impl Read for Tap {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(b)?;
        if !self.done {
            self.first.extend_from_slice(&b[..n]);
            if self.first.len() >= 5 {
                let need = 5 + usize::from(u16::from_be_bytes([self.first[3], self.first[4]]));
                if self.first.len() >= need {
                    self.first.truncate(need);
                    self.done = true;
                }
            }
        }
        Ok(n)
    }
}

impl Write for Tap {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.inner.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

type Tls = StreamOwned<ServerConnection, Tap>;

fn serve(tcp: TcpStream, cfg: Arc<ServerConfig>, tx: Sink) {
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = tcp.set_nodelay(true);
    let Ok(conn) = ServerConnection::new(cfg) else {
        return;
    };
    let mut s = StreamOwned::new(
        conn,
        Tap {
            inner: tcp,
            first: Vec::new(),
            done: false,
        },
    );
    let mut rec = Rec::default();
    let mut hs = Ok(());
    while s.conn.is_handshaking() {
        if let Err(e) = s.conn.complete_io(&mut s.sock) {
            hs = Err(e.to_string());
            break;
        }
    }
    rec.hello = parse_hello(&s.sock.first).ok();
    if let Err(e) = hs {
        rec.error = Some(format!("TLS: {e}"));
        tx.put(&rec);
        return;
    }
    rec.alpn = s
        .conn
        .alpn_protocol()
        .map(|p| String::from_utf8_lossy(p).to_string());
    tx.put(&rec);
    let _ = s.sock.inner.set_read_timeout(Some(Duration::from_secs(3)));
    if rec.alpn.as_deref() == Some("h2") {
        h2(&mut s, rec, &tx);
    } else {
        http1(&mut s, rec, &tx);
    }
    s.conn.send_close_notify();
    let _ = s.flush();
}

// ---------- ClientHello ----------

pub fn parse_hello(d: &[u8]) -> Result<Hello, String> {
    let bad = || "обрезанный ClientHello".to_string();
    let mut p = Cur { d, i: 0 };
    if p.u8().ok_or_else(bad)? != 22 {
        return Err("не handshake-рекорд".into());
    }
    let mut h = Hello {
        record_version: p.u16().ok_or_else(bad)?,
        ..Hello::default()
    };
    p.u16().ok_or_else(bad)?;
    if p.u8().ok_or_else(bad)? != 1 {
        return Err("не ClientHello".into());
    }
    p.skip(3).ok_or_else(bad)?;
    h.handshake_version = p.u16().ok_or_else(bad)?;
    h.random = p.bytes(32).ok_or_else(bad)?.to_vec();
    let n = usize::from(p.u8().ok_or_else(bad)?);
    h.session_id = p.bytes(n).ok_or_else(bad)?.to_vec();
    let n = usize::from(p.u16().ok_or_else(bad)?);
    let cs = p.bytes(n).ok_or_else(bad)?;
    h.ciphers = cs
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_be_bytes(*c))
        .collect();
    let n = usize::from(p.u8().ok_or_else(bad)?);
    h.compression = p.bytes(n).ok_or_else(bad)?.to_vec();
    let n = usize::from(p.u16().ok_or_else(bad)?);
    let mut ex = Cur {
        d: p.bytes(n).ok_or_else(bad)?,
        i: 0,
    };
    while ex.i < ex.d.len() {
        let id = ex.u16().ok_or_else(bad)?;
        let n = usize::from(ex.u16().ok_or_else(bad)?);
        h.extensions
            .push((id, ex.bytes(n).ok_or_else(bad)?.to_vec()));
    }
    Ok(h)
}

/// Читатель байтов с проверкой границ (общий с нормализацией).
pub struct Cur<'a> {
    pub d: &'a [u8],
    pub i: usize,
}

impl<'a> Cur<'a> {
    pub fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.d.get(self.i..self.i.checked_add(n)?)?;
        self.i += n;
        Some(s)
    }
    pub fn skip(&mut self, n: usize) -> Option<()> {
        self.bytes(n).map(|_| ())
    }
    pub fn u8(&mut self) -> Option<u8> {
        self.bytes(1).map(|b| b[0])
    }
    pub fn u16(&mut self) -> Option<u16> {
        self.bytes(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }
}

// ---------- HTTP/2 ----------

fn frame(ty: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let n = payload.len();
    let mut v = vec![(n >> 16) as u8, (n >> 8) as u8, n as u8, ty, flags];
    v.extend_from_slice(&stream.to_be_bytes());
    v.extend_from_slice(payload);
    v
}

struct Rd<'a> {
    s: &'a mut Tls,
    buf: Vec<u8>,
}

impl Rd<'_> {
    fn take(&mut self, n: usize) -> Option<Vec<u8>> {
        while self.buf.len() < n {
            let mut b = [0u8; 16384];
            match self.s.read(&mut b) {
                Ok(0) | Err(_) => return None,
                Ok(k) => self.buf.extend_from_slice(&b[..k]),
            }
        }
        Some(self.buf.drain(..n).collect())
    }
}

fn frame_type(t: u8) -> String {
    match t {
        0 => "DATA",
        1 => "HEADERS",
        2 => "PRIORITY",
        3 => "RST_STREAM",
        4 => "SETTINGS",
        5 => "PUSH_PROMISE",
        6 => "PING",
        7 => "GOAWAY",
        8 => "WINDOW_UPDATE",
        9 => "CONTINUATION",
        _ => return format!("TYPE_{t}"),
    }
    .to_string()
}

fn setting_name(id: u16) -> String {
    match id {
        1 => "HEADER_TABLE_SIZE".into(),
        2 => "ENABLE_PUSH".into(),
        3 => "MAX_CONCURRENT_STREAMS".into(),
        4 => "INITIAL_WINDOW_SIZE".into(),
        5 => "MAX_FRAME_SIZE".into(),
        6 => "MAX_HEADER_LIST_SIZE".into(),
        8 => "ENABLE_CONNECT_PROTOCOL".into(),
        9 => "NO_RFC7540_PRIORITIES".into(),
        n => format!("ID_{n}"),
    }
}

fn flag_names(ty: u8, f: u8) -> Vec<&'static str> {
    let table: &[(u8, &str)] = match ty {
        0 => &[(1, "END_STREAM"), (8, "PADDED")],
        1 => &[
            (1, "END_STREAM"),
            (4, "END_HEADERS"),
            (8, "PADDED"),
            (0x20, "PRIORITY"),
        ],
        4 | 6 => &[(1, "ACK")],
        9 => &[(4, "END_HEADERS")],
        _ => &[],
    };
    table
        .iter()
        .filter(|(b, _)| f & b != 0)
        .map(|(_, n)| *n)
        .collect()
}

fn h2(s: &mut Tls, mut rec: Rec, tx: &Sink) {
    let mut rd = Rd { s, buf: Vec::new() };
    if rd.take(PREFACE.len()).as_deref() != Some(PREFACE) {
        rec.error = Some("нет преамбулы HTTP/2".into());
        tx.put(&rec);
        return;
    }
    let mut dec = hpack::Decoder::new();
    let mut sent = false;
    let mut settings_sent = false;
    // запросы сценариев с телом: ответ уходит после END_STREAM (поток -> индекс в `rec.requests`)
    let mut deferred: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
    while let Some(h) = rd.take(9) {
        let len = (usize::from(h[0]) << 16) | (usize::from(h[1]) << 8) | usize::from(h[2]);
        let (ty, flags) = (h[3], h[4]);
        let sid = u32::from_be_bytes([h[5], h[6], h[7], h[8]]) & 0x7fff_ffff;
        let Some(p) = rd.take(len) else { break };
        let mut out = vec![];
        let mut js = json!({"type": frame_type(ty), "flags": flag_names(ty, flags), "stream": sid, "len": len});
        match ty {
            4 if flags & 1 == 0 => {
                let st: Vec<String> = p
                    .as_chunks::<6>()
                    .0
                    .iter()
                    .map(|c| {
                        let id = u16::from_be_bytes([c[0], c[1]]);
                        format!(
                            "{}={}",
                            setting_name(id),
                            u32::from_be_bytes([c[2], c[3], c[4], c[5]])
                        )
                    })
                    .collect();
                js["settings"] = json!(st);
                if !settings_sent {
                    settings_sent = true;
                    out.extend(frame(4, 0, 0, &[]));
                }
                out.extend(frame(4, 1, 0, &[]));
            }
            0 if deferred.contains_key(&sid) || rec.requests.iter().any(|r| r["stream"] == sid) => {
                let (mut off, mut pad) = (0usize, 0usize);
                if flags & 8 != 0 {
                    pad = usize::from(*p.first().unwrap_or(&0));
                    off = 1;
                }
                let chunk = p.get(off..p.len().saturating_sub(pad)).unwrap_or(&[]);
                if let Some(r) = rec.requests.iter_mut().find(|r| r["stream"] == sid) {
                    let mut body = r["body"].as_str().unwrap_or("").to_string();
                    body.push_str(&String::from_utf8_lossy(chunk));
                    r["body"] = json!(body);
                }
                if flags & 1 != 0
                    && let Some(i) = deferred.remove(&sid)
                {
                    out.extend(response(sid, &rec.requests[i]));
                }
                tx.put(&rec);
            }
            8 if p.len() == 4 => {
                js["increment"] = json!(u32::from_be_bytes([p[0], p[1], p[2], p[3]]) & 0x7fff_ffff);
            }
            2 if p.len() == 5 => js["priority"] = prio(&p),
            6 if flags & 1 == 0 => out.extend(frame(6, 1, 0, &p)),
            1 => {
                let mut frag = Vec::new();
                let (mut off, mut pad) = (0usize, 0usize);
                if flags & 8 != 0 {
                    pad = usize::from(*p.first().unwrap_or(&0));
                    off = 1;
                }
                if flags & 0x20 != 0 && p.len() >= off + 5 {
                    js["priority"] = prio(&p[off..off + 5]);
                    off += 5;
                }
                frag.extend_from_slice(p.get(off..p.len().saturating_sub(pad)).unwrap_or(&[]));
                let mut cont = 0;
                let mut f = flags;
                while f & 4 == 0 {
                    let Some(ch) = rd.take(9) else { break };
                    let n =
                        (usize::from(ch[0]) << 16) | (usize::from(ch[1]) << 8) | usize::from(ch[2]);
                    let Some(cp) = rd.take(n) else { break };
                    if ch[3] != 9 {
                        break;
                    }
                    f = ch[4];
                    frag.extend(cp);
                    cont += 1;
                }
                if cont > 0 {
                    js["continuation_frames"] = json!(cont);
                }
                match dec.decode(&frag) {
                    Ok(list) => {
                        let hs: Vec<Value> = list
                            .iter()
                            .map(|(k, v)| {
                                json!([String::from_utf8_lossy(k), String::from_utf8_lossy(v)])
                            })
                            .collect();
                        js["headers"] = json!(hs);
                    }
                    Err(e) => js["hpack_error"] = json!(format!("{e:?}")),
                }
                let path = header(&js["headers"], ":path").map(str::to_string);
                let mut rq = json!({
                    "method": header(&js["headers"], ":method"),
                    "authority": header(&js["headers"], ":authority"),
                    "path": path,
                    "stream": sid,
                    "seq": SEQ.fetch_add(1, Ordering::SeqCst),
                    "headers": js["headers"],
                });
                if let Some(pr) = js.get("priority") {
                    rq["priority"] = pr.clone();
                }
                let scen_body = path.as_deref().is_some_and(|p| p.starts_with(SCEN_PREFIX)) && flags & 1 == 0;
                if scen_body {
                    deferred.insert(sid, rec.requests.len());
                } else {
                    out.extend(response(sid, &rq));
                }
                rec.requests.push(rq);
                if !sent {
                    sent = true;
                    rec.path = path;
                } else {
                    tx.put(&rec);
                }
            }
            _ => {}
        }
        if !rec.complete {
            rec.h2_frames.push(js);
        }
        if sent && !rec.complete {
            rec.complete = true;
            tx.put(&rec);
        }
        if !out.is_empty() {
            let _ = rd.s.write_all(&out);
            let _ = rd.s.flush();
        }
    }
    if !rec.complete {
        rec.error
            .get_or_insert_with(|| "соединение закрыто до конца запроса".into());
        tx.put(&rec);
    }
}

fn prio(p: &[u8]) -> Value {
    json!({
        "exclusive": p[0] & 0x80 != 0,
        "depends_on": u32::from_be_bytes([p[0], p[1], p[2], p[3]]) & 0x7fff_ffff,
        "weight": u32::from(p[4]) + 1,
    })
}

/// Значение заголовка из списка `[[имя, значение], …]`.
fn header<'a>(hs: &'a Value, name: &str) -> Option<&'a str> {
    hs.as_array()?
        .iter()
        .find(|h| h[0] == name)
        .and_then(|h| h[1].as_str())
}

/// Имя хоста из `:authority` записи запроса (без порта).
pub fn host_of(rq: &Value) -> &str {
    let a = rq["authority"].as_str().unwrap_or("");
    a.rsplit_once(':').map_or(a, |(h, _)| h)
}

/// HPACK: литерал без индексации с новым именем (имя и значение короче 127 байт).
fn literal(hb: &mut Vec<u8>, name: &str, value: &str) {
    hb.extend([0x00, name.len() as u8]);
    hb.extend_from_slice(name.as_bytes());
    hb.push(value.len() as u8);
    hb.extend_from_slice(value.as_bytes());
}

/// Страница сценария: (статус, дополнительные заголовки, тело). Доступна на обоих origin.
type Page = (&'static str, Vec<(&'static str, String)>, String);

fn scen_page(rq: &Value) -> Option<Page> {
    let path = rq["path"].as_str()?;
    let auth = rq["authority"].as_str().unwrap_or("");
    let port = auth.rsplit_once(':').map_or("", |(_, p)| p);
    let big = "style=\"display:block;width:200px;height:60px;margin:20px\"";
    let html = |t: &str, b: String| format!("<!doctype html><title>{t}</title>{b}");
    let ok = |b: String| Some(("200", vec![], b));
    match path {
        // первый ответ просит устаревшие подсказки сети: со следующего запроса они в заголовках
        "/scen/start" => Some(("200", vec![("accept-ch", "rtt, downlink, ect".into())], html("start", "<p>start".into()))),
        "/scen/second" | "/scen/target" | "/scen/after" | "/scen/after_mp" | "/scen/reload" | "/scen/frame" => ok(html("scen", "<p>ok".into())),
        "/scen/links" => ok(html("links", format!("<a id=go href=\"/scen/target\" {big}>go</a>"))),
        "/scen/form" => ok(html(
            "form",
            format!("<form method=post action=\"/scen/post\"><input type=hidden name=a value=1><button id=go type=submit {big}>go</button></form>"),
        )),
        "/scen/form_mp" => ok(html(
            "form_mp",
            format!("<form method=post enctype=\"multipart/form-data\" action=\"/scen/post_mp\"><input type=hidden name=a value=1><textarea name=t>x</textarea><button id=go type=submit {big}>go</button></form>"),
        )),
        "/scen/post" => Some(("302", vec![("location", "/scen/after".into())], String::new())),
        "/scen/post_mp" => Some(("302", vec![("location", "/scen/after_mp".into())], String::new())),
        "/scen/iframe" => ok(html(
            "iframe",
            format!("<iframe src=\"/scen/frame\"></iframe><iframe src=\"https://{CORS_HOST}:{port}/scen/frame\"></iframe>"),
        )),
        // проба user-activation: пишет, был ли щелчок доверенным и активна ли активация
        "/scen/probe" => ok(html(
            "probe",
            format!("<button id=go {big}>go</button><script>document.getElementById('go').addEventListener('click',function(e){{window.__p={{trusted:e.isTrusted,active:navigator.userActivation.isActive,been:navigator.userActivation.hasBeenActive,type:e.type,detail:e.detail}};}});</script>"),
        )),
        _ => None,
    }
}

fn response(sid: u32, rq: &Value) -> Vec<u8> {
    let path = rq["path"].as_str().unwrap_or("");
    if path.starts_with(SCEN_PREFIX)
        && let Some((status, extra, body)) = scen_page(rq)
    {
        // :status — литерал без индексации с индексом имени 8; тип — как ниже
        let mut hb = vec![0x08, status.len() as u8];
        hb.extend_from_slice(status.as_bytes());
        if status == "200" {
            hb.extend([0x0f, 0x10, 9]);
            hb.extend_from_slice(b"text/html");
        }
        for (k, v) in &extra {
            literal(&mut hb, k, v);
        }
        let mut v = frame(1, 4, sid, &hb);
        v.extend(frame(0, 1, sid, body.as_bytes()));
        return v;
    }
    let cors = host_of(rq) == CORS_HOST;
    let preflight = rq["method"] == "OPTIONS";
    // :status 200 / 400; тип — литерал без индексации с именем из статической таблицы (31)
    let (status, ctype, body) = match (cors, path) {
        (false, "/") => (0x88u8, "text/html", BODY),
        (false, SUB_PAGE) => (0x88, "text/html", SUB_BODY),
        (false, "/sub/s.js" | "/sub/a.js" | "/sub/d.js" | "/sub/sc.js" | "/sub/m.js") => (0x88, "text/javascript", "void 0;"),
        (false, "/sub/c.css" | "/sub/cc.css") => (0x88, "text/css", "p{}"),
        (false, "/sub/i.png" | "/sub/ic.png") => (0x88, "image/png", ""),
        (false, "/sub/u.woff2") => (0x88, "font/woff2", ""),
        (false, "/sub/f" | "/sub/x") => (0x88, "text/plain", "ok"),
        (false, "/sub/v.mp4") | (true, "/sub/vx.mp4") => (0x88, "video/mp4", ""),
        (false, "/sub/au.mp3") | (true, "/sub/ax.mp3") => (0x88, "audio/mpeg", ""),
        (true, CORS_PATH) => (0x88, "text/plain", if preflight { "" } else { "ok" }),
        _ => (0x8c, "text/html", ""),
    };
    let mut hb = vec![status, 0x0f, 0x10, ctype.len() as u8];
    hb.extend_from_slice(ctype.as_bytes());
    if cors {
        let origin = header(&rq["headers"], "origin").unwrap_or("*");
        literal(&mut hb, "access-control-allow-origin", origin);
        if preflight {
            literal(&mut hb, "access-control-allow-methods", "PUT");
            literal(&mut hb, "access-control-allow-headers", "content-type, x-untra");
        }
    }
    let mut v = frame(1, 4, sid, &hb);
    v.extend(frame(0, 1, sid, body.as_bytes()));
    v
}

// ---------- HTTP/1.1 ----------

fn http1(s: &mut Tls, mut rec: Rec, tx: &Sink) {
    let mut data = Vec::new();
    let mut b = [0u8; 4096];
    while !data.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&b[..n]),
        }
    }
    let text = String::from_utf8_lossy(&data).to_string();
    let mut lines = text.split("\r\n");
    let request_line = lines.next().unwrap_or("").to_string();
    let hs: Vec<Value> = lines
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| json!([k, v.trim()]))
        .collect();
    rec.complete = request_line.starts_with("GET ");
    rec.path = request_line.split(' ').nth(1).map(str::to_string);
    rec.http1 = Some(json!({"request_line": request_line, "headers": hs}));
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{BODY}",
        BODY.len()
    );
    let _ = s.write_all(resp.as_bytes());
    let _ = s.flush();
    if !rec.complete {
        rec.error = Some("нет запроса GET".into());
    }
    tx.put(&rec);
}
