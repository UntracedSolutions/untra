//! Ловушки ворот `proxyleak`: прокси (HTTP CONNECT, HTTPS, SOCKS5; с Basic/user-pass и без), «сайты» на отдельных
//! адресах (передний адрес считает ПРЯМЫЕ соединения, настоящий сервер — за прокси), DNS и счётчик UDP.
//! Только std + rustls (+ socket2 для сырого сокета ловушки прочих выходов): потоки, без асинхронности.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rcgen::{CertificateParams, KeyPair};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

pub const USER: &str = "user";
pub const PASS: &str = "pass";
/// base64("user:pass")
pub const B64_CREDS: &str = "dXNlcjpwYXNz";
pub const SITE_A: &str = "a.proxyleak.test";
pub const SITE_B: &str = "b.proxyleak.test";
pub const SITE_PORT: u16 = 8443;
pub const DOMAIN_SUFFIX: &str = ".proxyleak.test";
/// Имя → (передний адрес для прямых соединений и ответов DNS, настоящий сервер за прокси).
pub const SITES: [(&str, [u8; 4], [u8; 4]); 2] = [(SITE_A, [127, 0, 0, 2], [127, 0, 0, 10]), (SITE_B, [127, 0, 0, 3], [127, 0, 0, 11])];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Http,
    Https,
    Socks,
}

#[derive(Clone, Debug)]
pub struct ProxyCfg {
    pub label: &'static str,
    pub kind: Kind,
    pub auth: bool,
    pub addr: SocketAddr,
    /// `false` — после ответа 200 соединение закрывается (снятие вида CONNECT у Chrome).
    pub tunnel: bool,
    /// Прокси «умирает» (закрывает всё и перестаёт слушать), когда клиенту ушло столько байт ответа.
    pub kill_after: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct Tunnel {
    pub proxy: &'static str,
    pub target: String,
    pub by_name: bool,
    pub authed: bool,
    pub head: String,
}

#[derive(Default)]
pub struct Log {
    pub tunnels: Vec<Tunnel>,
    /// Отказы прокси: 407, неверные данные, не-CONNECT.
    pub rejected: Vec<String>,
    /// (имя сайта, путь), обслуженные настоящим сервером.
    pub served: Vec<(String, String)>,
    pub reports: Vec<String>,
    /// (имя, тип) запросов к DNS-ловушке.
    pub dns: Vec<(String, u16)>,
    /// Прочие выходы, увиденные на `lo` (SYN TCP и UDP не к ловушкам): «tcp 1.2.3.4:80».
    pub other: std::collections::BTreeSet<String>,
    /// Ловушка прочих выходов перестала читать кадры: измерение недействительно.
    pub trap_dead: Option<String>,
}

pub struct World {
    pub log: Mutex<Log>,
    /// Принятые соединения на передних адресах сайтов.
    pub direct: AtomicUsize,
    /// Датаграмы UDP на адреса сайтов.
    pub udp: AtomicUsize,
    pub ca_pem: String,
    tls: Arc<ServerConfig>,
}

impl World {
    pub fn new(ips: &[&str]) -> Result<Arc<World>, String> {
        let key = KeyPair::generate().map_err(|e| format!("ключ: {e}"))?;
        let mut names: Vec<String> = SITES.iter().map(|s| s.0.to_string()).collect();
        names.extend(ips.iter().map(|s| s.to_string()));
        let cert = CertificateParams::new(names)
            .map_err(|e| format!("сертификат: {e}"))?
            .self_signed(&key)
            .map_err(|e| format!("сертификат: {e}"))?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut cfg = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("rustls: {e}"))?
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())))
            .map_err(|e| format!("rustls: {e}"))?;
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Arc::new(World {
            log: Mutex::new(Log::default()),
            direct: AtomicUsize::new(0),
            udp: AtomicUsize::new(0),
            ca_pem: cert.pem(),
            tls: Arc::new(cfg),
        }))
    }

    pub fn reset(&self) {
        *self.log.lock().expect("журнал") = Log::default();
        self.direct.store(0, Ordering::SeqCst);
        self.udp.store(0, Ordering::SeqCst);
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut Log) -> T) -> T {
        f(&mut self.log.lock().expect("журнал"))
    }
}

trait Duplex: Read + Write {}
impl Duplex for TcpStream {}
impl Duplex for StreamOwned<ServerConnection, TcpStream> {}

/// Читает заголовок запроса до пустой строки (по байту: поток может быть TLS).
pub fn read_head<R: Read>(r: &mut R) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if buf.len() > 32 * 1024 || r.read(&mut b)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf.push(b[0]);
    }
    Ok(buf)
}

pub struct Connect {
    pub host: String,
    pub port: u16,
    pub proxy_auth: Option<String>,
}

/// Разбор `CONNECT host:port HTTP/1.x` и `Proxy-Authorization`.
pub fn parse_connect(head: &str) -> Result<Connect, String> {
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut p = first.split(' ');
    if p.next() != Some("CONNECT") {
        return Err(format!("не CONNECT: {first}"));
    }
    let target = p.next().unwrap_or("");
    let (host, port) = target.rsplit_once(':').ok_or_else(|| format!("нет порта: {target}"))?;
    let port: u16 = port.parse().map_err(|_| format!("порт: {target}"))?;
    let host = host.trim_start_matches('[').trim_end_matches(']').to_string();
    let proxy_auth = lines.find_map(|l| {
        let (n, v) = l.split_once(':')?;
        n.eq_ignore_ascii_case("proxy-authorization").then(|| v.trim().to_string())
    });
    Ok(Connect { host, port, proxy_auth })
}

pub fn is_name(host: &str) -> bool {
    host.parse::<IpAddr>().is_err()
}

/// Результат согласования SOCKS5: (цель — имя?, хост, порт).
pub type SocksTarget = (bool, String, u16);

/// SOCKS5 по RFC 1928/1929: без аутентификации или user/pass; доменное имя (ATYP 3) принимается как есть.
/// `Ok(None)` — клиента отвергли (нет подходящего метода, неверные данные), причина — в `why`.
pub fn socks5_handshake<S: Read + Write>(s: &mut S, auth: bool, why: &mut String) -> io::Result<Option<SocksTarget>> {
    let mut h = [0u8; 2];
    s.read_exact(&mut h)?;
    if h[0] != 5 {
        *why = format!("версия SOCKS {}", h[0]);
        return Ok(None);
    }
    let mut methods = vec![0u8; h[1] as usize];
    s.read_exact(&mut methods)?;
    if auth {
        if !methods.contains(&2) {
            s.write_all(&[5, 0xff])?;
            *why = format!("SOCKS5 без user/pass, методы {methods:?}");
            return Ok(None);
        }
        s.write_all(&[5, 2])?;
        let mut v = [0u8; 2];
        s.read_exact(&mut v)?;
        let mut user = vec![0u8; v[1] as usize];
        s.read_exact(&mut user)?;
        let mut pl = [0u8; 1];
        s.read_exact(&mut pl)?;
        let mut pass = vec![0u8; pl[0] as usize];
        s.read_exact(&mut pass)?;
        let ok = v[0] == 1 && user == USER.as_bytes() && pass == PASS.as_bytes();
        s.write_all(&[1, u8::from(!ok)])?;
        if !ok {
            *why = "SOCKS5: неверные user/pass".into();
            return Ok(None);
        }
    } else {
        if !methods.contains(&0) {
            s.write_all(&[5, 0xff])?;
            *why = format!("SOCKS5: нет метода «без аутентификации», методы {methods:?}");
            return Ok(None);
        }
        s.write_all(&[5, 0])?;
    }
    let mut req = [0u8; 4];
    s.read_exact(&mut req)?;
    if req[1] != 1 {
        s.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0])?;
        *why = format!("SOCKS5: команда {}", req[1]);
        return Ok(None);
    }
    let (by_name, host) = match req[3] {
        1 => {
            let mut a = [0u8; 4];
            s.read_exact(&mut a)?;
            (false, Ipv4Addr::from(a).to_string())
        }
        3 => {
            let mut n = [0u8; 1];
            s.read_exact(&mut n)?;
            let mut d = vec![0u8; n[0] as usize];
            s.read_exact(&mut d)?;
            (true, String::from_utf8_lossy(&d).into_owned())
        }
        4 => {
            let mut a = [0u8; 16];
            s.read_exact(&mut a)?;
            (false, std::net::Ipv6Addr::from(a).to_string())
        }
        t => {
            *why = format!("SOCKS5: ATYP {t}");
            return Ok(None);
        }
    };
    let mut p = [0u8; 2];
    s.read_exact(&mut p)?;
    Ok(Some((by_name, host, u16::from_be_bytes(p))))
}

/// Адрес за прокси: имена сайтов и их передние IP — на настоящий сервер, прочие IP — как есть.
/// Передний адрес — место прямых соединений; прокси на него ходить не должен (иначе сам их накрутит).
fn upstream(host: &str, port: u16) -> Option<SocketAddr> {
    if let Some(s) = SITES.iter().find(|s| s.0 == host || host.parse::<IpAddr>().is_ok_and(|ip| ip == IpAddr::from(s.1))) {
        return Some(SocketAddr::new(IpAddr::from(s.2), port));
    }
    host.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, port))
}

pub struct ProxyHandle {
    stop: Arc<AtomicBool>,
    conns: Arc<Mutex<Live>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ProxyHandle {
    /// Закрывает все соединения и перестаёт слушать (дальше — отказ в соединении).
    pub fn kill(&mut self) {
        shut(&self.stop, &self.conns);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for ProxyHandle {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Живое состояние прокси: слушающий сокет и принятые соединения под одним замком.
struct Live {
    listener: Option<TcpListener>,
    conns: Vec<TcpStream>,
}

/// Убийство прокси: слушающий сокет закрывается сразу, под тем же замком, что и `accept`, —
/// новое соединение после убийства получает отказ, а не приём с последующим сбросом.
fn shut(stop: &AtomicBool, live: &Mutex<Live>) {
    stop.store(true, Ordering::SeqCst);
    let mut l = live.lock().expect("соединения");
    l.listener = None;
    for c in l.conns.drain(..) {
        let _ = c.shutdown(std::net::Shutdown::Both);
    }
}

pub fn start_proxy(w: &Arc<World>, cfg: ProxyCfg) -> Result<(ProxyHandle, SocketAddr), String> {
    let l = TcpListener::bind(cfg.addr).map_err(|e| format!("прокси {}: {e}", cfg.addr))?;
    let addr = l.local_addr().map_err(|e| e.to_string())?;
    l.set_nonblocking(true).map_err(|e| e.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let conns: Arc<Mutex<Live>> = Arc::new(Mutex::new(Live { listener: Some(l), conns: Vec::new() }));
    let (w, st, cs) = (w.clone(), stop.clone(), conns.clone());
    let thread = std::thread::spawn(move || {
        while !st.load(Ordering::SeqCst) {
            let accepted = {
                let g = cs.lock().expect("соединения");
                let Some(l) = g.listener.as_ref() else { break };
                l.accept()
            };
            match accepted {
                Ok((tcp, _)) => {
                    let _ = tcp.set_nonblocking(false);
                    if let Ok(c) = tcp.try_clone() {
                        cs.lock().expect("соединения").conns.push(c);
                    }
                    let mine = tcp.try_clone().ok();
                    let (w, cfg, st, cs) = (w.clone(), cfg.clone(), st.clone(), cs.clone());
                    std::thread::spawn(move || {
                        let _ = session(&w, &cfg, tcp, &st, &cs);
                        // сессия кончилась: клон в conns не должен держать соединение открытым
                        if let Some(m) = mine {
                            let _ = m.shutdown(std::net::Shutdown::Both);
                            let me = m.local_addr().ok().zip(m.peer_addr().ok());
                            cs.lock().expect("соединения").conns.retain(|c| c.local_addr().ok().zip(c.peer_addr().ok()) != me);
                        }
                    });
                }
                Err(_) => std::thread::sleep(Duration::from_millis(3)),
            }
        }
    });
    Ok((ProxyHandle { stop, conns, thread: Some(thread) }, addr))
}

fn session(w: &Arc<World>, cfg: &ProxyCfg, tcp: TcpStream, stop: &AtomicBool, conns: &Mutex<Live>) -> io::Result<()> {
    tcp.set_read_timeout(Some(Duration::from_secs(10)))?;
    tcp.set_nodelay(true)?;
    let peer = tcp.try_clone()?;
    match cfg.kind {
        Kind::Http => http_session(w, cfg, Box::new(tcp), &peer, stop, conns),
        Kind::Https => {
            let mut c = ServerConnection::new(w.tls.clone()).map_err(|e| io::Error::other(e.to_string()))?;
            let mut t = tcp;
            while c.is_handshaking() {
                c.complete_io(&mut t)?;
            }
            http_session(w, cfg, Box::new(StreamOwned::new(c, t)), &peer, stop, conns)
        }
        Kind::Socks => socks_session(w, cfg, tcp, stop, conns),
    }
}

fn record(w: &World, cfg: &ProxyCfg, target: String, by_name: bool, authed: bool, head: String) {
    w.with(|l| l.tunnels.push(Tunnel { proxy: cfg.label, target, by_name, authed, head }));
}

fn http_session(w: &Arc<World>, cfg: &ProxyCfg, mut s: Box<dyn Duplex>, peer: &TcpStream, stop: &AtomicBool, conns: &Mutex<Live>) -> io::Result<()> {
    // 407 не закрывает соединение: Chrome повторяет CONNECT с учётными данными на нём же
    for _ in 0..4 {
        let head = String::from_utf8_lossy(&read_head(&mut s)?).into_owned();
        let c = match parse_connect(&head) {
            Ok(c) => c,
            Err(e) => {
                w.with(|l| l.rejected.push(e));
                s.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
                return Ok(());
            }
        };
        let authed = c.proxy_auth.as_deref() == Some(&format!("Basic {B64_CREDS}"));
        if cfg.auth && !authed {
            w.with(|l| l.rejected.push(format!("407 {}:{}", c.host, c.port)));
            record(w, cfg, format!("{}:{}", c.host, c.port), is_name(&c.host), false, head);
            s.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"proxyleak\"\r\nContent-Length: 0\r\n\r\n")?;
            continue;
        }
        record(w, cfg, format!("{}:{}", c.host, c.port), is_name(&c.host), authed, head);
        if !cfg.tunnel {
            s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
            return Ok(());
        }
        let Some(to) = upstream(&c.host, c.port) else {
            w.with(|l| l.rejected.push(format!("неизвестная цель {}", c.host)));
            s.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")?;
            return Ok(());
        };
        let Ok(up) = TcpStream::connect_timeout(&to, Duration::from_secs(5)) else {
            s.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")?;
            return Ok(());
        };
        s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
        return relay(cfg, s.as_mut(), peer, up, stop, conns);
    }
    Ok(())
}

fn socks_session(w: &Arc<World>, cfg: &ProxyCfg, mut tcp: TcpStream, stop: &AtomicBool, conns: &Mutex<Live>) -> io::Result<()> {
    let mut why = String::new();
    let Some((by_name, host, port)) = socks5_handshake(&mut tcp, cfg.auth, &mut why)? else {
        w.with(|l| l.rejected.push(why));
        return Ok(());
    };
    record(w, cfg, format!("{host}:{port}"), by_name, cfg.auth, String::new());
    let Some(to) = upstream(&host, port).filter(|_| cfg.tunnel) else {
        tcp.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])?;
        return Ok(());
    };
    let Ok(up) = TcpStream::connect_timeout(&to, Duration::from_secs(5)) else {
        tcp.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0])?;
        return Ok(());
    };
    tcp.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])?;
    let peer = tcp.try_clone()?;
    relay(cfg, &mut tcp, &peer, up, stop, conns)
}

/// Один поток гоняет оба направления короткими опросами: TLS-поток клиента нельзя разделить.
fn relay(cfg: &ProxyCfg, c: &mut dyn Duplex, peer: &TcpStream, up: TcpStream, stop: &AtomicBool, conns: &Mutex<Live>) -> io::Result<()> {
    let r = relay_loop(cfg, c, peer, &up, stop, conns);
    let _ = up.shutdown(std::net::Shutdown::Both);
    let me = up.local_addr().ok().zip(up.peer_addr().ok());
    conns.lock().expect("соединения").conns.retain(|x| x.local_addr().ok().zip(x.peer_addr().ok()) != me);
    r
}

fn relay_loop(cfg: &ProxyCfg, c: &mut dyn Duplex, peer: &TcpStream, up: &TcpStream, stop: &AtomicBool, conns: &Mutex<Live>) -> io::Result<()> {
    let mut up = up;
    if let Ok(u) = up.try_clone() {
        conns.lock().expect("соединения").conns.push(u);
    }
    peer.set_read_timeout(Some(Duration::from_millis(2)))?;
    up.set_read_timeout(Some(Duration::from_millis(2)))?;
    up.set_nodelay(true)?;
    let mut down = 0usize;
    let mut buf = vec![0u8; 16 * 1024];
    let idle = Instant::now();
    let mut last = idle;
    while !stop.load(Ordering::SeqCst) && last.elapsed() < Duration::from_secs(20) {
        let mut moved = false;
        match c.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                up.write_all(&buf[..n])?;
                moved = true;
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(_) => return Ok(()),
        }
        match up.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                c.write_all(&buf[..n])?;
                c.flush()?;
                down += n;
                moved = true;
                if cfg.kill_after.is_some_and(|k| down >= k) {
                    shut(stop, conns);
                    return Ok(());
                }
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(_) => return Ok(()),
        }
        if moved {
            last = Instant::now();
        }
    }
    Ok(())
}

// ---------- сайты ----------

/// Запускает передние адреса (счётчик прямых соединений), настоящие серверы (TLS) и счётчики UDP.
pub fn start_sites(w: &Arc<World>) -> Result<(), String> {
    for (name, front, back) in SITES {
        let fa = SocketAddr::new(IpAddr::from(front), SITE_PORT);
        let ba = SocketAddr::new(IpAddr::from(back), SITE_PORT);
        let fl = TcpListener::bind(fa).map_err(|e| format!("сайт {name} {fa}: {e}"))?;
        let bl = TcpListener::bind(ba).map_err(|e| format!("сайт {name} {ba}: {e}"))?;
        let wf = w.clone();
        std::thread::spawn(move || {
            for c in fl.incoming().flatten() {
                wf.direct.fetch_add(1, Ordering::SeqCst);
                drop(c);
            }
        });
        for a in [fa, ba] {
            let u = UdpSocket::bind(a).map_err(|e| format!("udp {a}: {e}"))?;
            let wu = w.clone();
            std::thread::spawn(move || {
                let mut b = [0u8; 2048];
                while u.recv_from(&mut b).is_ok() {
                    wu.udp.fetch_add(1, Ordering::SeqCst);
                }
            });
        }
        let wb = w.clone();
        std::thread::spawn(move || {
            for c in bl.incoming().flatten() {
                let wb = wb.clone();
                std::thread::spawn(move || {
                    let _ = site_conn(&wb, name, c);
                });
            }
        });
    }
    Ok(())
}

struct Req {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Req {
    fn header(&self, n: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.0.eq_ignore_ascii_case(n)).map(|h| h.1.as_str())
    }
}

fn site_conn(w: &Arc<World>, name: &str, tcp: TcpStream) -> io::Result<()> {
    tcp.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut c = ServerConnection::new(w.tls.clone()).map_err(|e| io::Error::other(e.to_string()))?;
    let mut t = tcp;
    while c.is_handshaking() {
        c.complete_io(&mut t)?;
    }
    let mut s = StreamOwned::new(c, t);
    loop {
        let head = match read_head(&mut s) {
            Ok(h) => String::from_utf8_lossy(&h).into_owned(),
            Err(_) => return Ok(()),
        };
        let mut lines = head.split("\r\n");
        let first = lines.next().unwrap_or("");
        let mut p = first.split(' ');
        let (method, target) = (p.next().unwrap_or("").to_string(), p.next().unwrap_or("/"));
        let path = target.split('?').next().unwrap_or("/").to_string();
        let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':').map(|(a, b)| (a.to_string(), b.trim().to_string()))).collect();
        let mut req = Req { method, path, headers, body: Vec::new() };
        let n: usize = req.header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0).min(1 << 20);
        req.body = vec![0u8; n];
        s.read_exact(&mut req.body)?;
        w.with(|l| l.served.push((name.to_string(), req.path.clone())));
        if req.path == "/ws" && req.header("upgrade").is_some() {
            return websocket(&mut s, &req);
        }
        let close = respond(w, &mut s, name, &req)?;
        s.flush()?;
        if close {
            return Ok(());
        }
    }
}

fn respond<W: Write>(w: &World, s: &mut W, name: &str, req: &Req) -> io::Result<bool> {
    let cors = match req.header("origin") {
        Some(_) => "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: *\r\nAccess-Control-Allow-Methods: *\r\n",
        None => "",
    };
    if req.method == "OPTIONS" {
        s.write_all(format!("HTTP/1.1 204 No Content\r\n{cors}Content-Length: 0\r\n\r\n").as_bytes())?;
        return Ok(false);
    }
    let (status, ctype, extra, body): (&str, &str, String, Vec<u8>) = match (name, req.path.as_str()) {
        (SITE_A, "/") => ("200 OK", "text/html", String::new(), PAGE.as_bytes().to_vec()),
        (_, "/s.css") => ("200 OK", "text/css", String::new(), b"@font-face{font-family:PLF;src:url(/f.woff2)}body{font-family:PLF,serif;background:url(/bg.png)}".to_vec()),
        (_, "/s.js") => ("200 OK", "text/javascript", String::new(), b"window.PL=1;".to_vec()),
        (_, "/w.js") => ("200 OK", "text/javascript", String::new(), WORKER.as_bytes().to_vec()),
        (_, "/i.png" | "/icon.png" | "/favicon.ico" | "/bg.png") => ("200 OK", "image/png", String::new(), PNG.to_vec()),
        (_, "/f.woff2") => ("200 OK", "font/woff2", String::new(), vec![0u8; 64]),
        (_, "/sse") => ("200 OK", "text/event-stream", "Connection: close\r\n".into(), b"retry: 60000\ndata: hi\n\n".to_vec()),
        (_, "/dl") => ("200 OK", "application/octet-stream", "Content-Disposition: attachment; filename=\"x.bin\"\r\n".into(), vec![1u8; 128]),
        (_, "/redir") => ("302 Found", "text/plain", format!("Location: https://{SITE_B}:{SITE_PORT}/landed\r\n"), Vec::new()),
        (_, "/beacon") => ("204 No Content", "text/plain", String::new(), Vec::new()),
        (_, "/report") => {
            w.with(|l| l.reports.push(String::from_utf8_lossy(&req.body).into_owned()));
            ("204 No Content", "text/plain", String::new(), Vec::new())
        }
        (_, "/slow") => {
            // заголовки и начало тела, дальше — тишина: прокси умирает посреди загрузки
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 200000\r\n\r\n")?;
            s.write_all(&[b'x'; 30000])?;
            s.flush()?;
            std::thread::sleep(Duration::from_secs(4));
            return Ok(true);
        }
        _ => ("200 OK", "text/plain", String::new(), b"ok".to_vec()),
    };
    s.write_all(format!("HTTP/1.1 {status}\r\n{cors}Content-Type: {ctype}\r\n{extra}Content-Length: {}\r\n\r\n", body.len()).as_bytes())?;
    s.write_all(&body)?;
    Ok(extra.starts_with("Connection: close"))
}

fn websocket<S: Read + Write>(s: &mut S, req: &Req) -> io::Result<()> {
    let key = req.header("sec-websocket-key").unwrap_or("");
    let accept = base64(&sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()));
    s.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").as_bytes())?;
    s.write_all(&[0x81, 2, b'h', b'i'])?;
    s.flush()?;
    let mut b = [0u8; 256];
    while s.read(&mut b).unwrap_or(0) > 0 {}
    Ok(())
}

pub const PAGE: &str = r#"<!doctype html><meta charset=utf-8><title>proxyleak</title>
<link rel=stylesheet href=/s.css><link rel=icon href=/icon.png><link rel=prefetch href=/pf.txt>
<p style="font-family:PLF">x</p><img src=/i.png><script src=/s.js></script>
<script>
var R={};
function T(n,mk){return new Promise(function(done){var t=setTimeout(function(){R[n]='timeout';done();},3500);
 try{mk(function(v){clearTimeout(t);R[n]=v===undefined?1:v;done();});}catch(e){clearTimeout(t);R[n]='err:'+e;done();}});}
function rtc(done){if(typeof RTCPeerConnection==='undefined'){return done({api:false,c:[]});}
 var fin=false,tm,c=[],pc=new RTCPeerConnection({iceServers:[]});
 function ok(v){if(fin){return;}fin=true;clearTimeout(tm);try{pc.close();}catch(e){}done(v);}
 pc.createDataChannel('x');
 pc.onicecandidate=function(e){if(e.candidate){c.push(e.candidate.candidate);}else{ok({api:true,c:c,sdp:pc.localDescription?pc.localDescription.sdp:''});}};
 pc.createOffer().then(function(o){return pc.setLocalDescription(o);}).catch(function(e){ok({api:true,err:String(e),c:c});});
 tm=setTimeout(function(){ok({api:true,c:c,partial:1});},2500);}
window.__done=Promise.all([
 T('fetch',function(ok){fetch('https://b.proxyleak.test:8443/api').then(function(r){return r.text();}).then(ok,function(e){R.fetch='err:'+e;ok('e');});}),
 T('xhr',function(ok){var x=new XMLHttpRequest();x.open('GET','/xhr');x.onloadend=function(){ok(x.status);};x.send();}),
 T('ws',function(ok){var w=new WebSocket('wss://b.proxyleak.test:8443/ws');w.onmessage=function(e){ok(e.data);w.close();};w.onerror=function(){ok('err');};}),
 T('sse',function(ok){var e=new EventSource('/sse');e.onmessage=function(m){e.close();ok(m.data);};e.onerror=function(){e.close();ok('err');};}),
 T('worker',function(ok){var w=new Worker('/w.js');w.onmessage=function(m){ok(m.data);w.terminate();};w.onerror=function(){ok('err');};}),
 T('font',function(ok){document.fonts.load('16px PLF').then(function(l){ok(l.length);},function(){ok('err');});}),
 T('beacon',function(ok){ok(navigator.sendBeacon('https://b.proxyleak.test:8443/beacon','x')?1:'false');}),
 T('redirect',function(ok){fetch('/redir').then(function(r){return r.text();}).then(ok,function(){ok('err');});}),
 T('download',function(ok){var f=document.createElement('iframe');f.src='/dl';document.body.appendChild(f);setTimeout(ok,600);}),
 T('rtc',function(ok){rtc(ok);})
]).then(function(){return fetch('/report',{method:'POST',body:JSON.stringify(R)}).catch(function(){});}).then(function(){return 'done';});
</script>"#;

const WORKER: &str = "fetch('/wf').then(function(r){return r.text();}).then(function(t){postMessage('w:'+t);},function(e){postMessage('err:'+e);});";

pub const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xff,
    0xff, 0x3f, 0, 5, 0xfe, 2, 0xfe, 0xa7, 0x35, 0x81, 0x84, 0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut m = data.to_vec();
    m.push(0x80);
    while m.len() % 64 != 56 {
        m.push(0);
    }
    m.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for ch in m.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([ch[4 * i], ch[4 * i + 1], ch[4 * i + 2], ch[4 * i + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

pub fn base64(d: &[u8]) -> String {
    crate::trap::b64(d)
}

// ---------- DNS ----------

/// Имя и тип вопроса DNS-пакета.
pub fn dns_question(p: &[u8]) -> Option<(String, u16, usize)> {
    if p.len() < 12 {
        return None;
    }
    let (mut i, mut name) = (12usize, String::new());
    loop {
        let n = *p.get(i)? as usize;
        i += 1;
        if n == 0 {
            break;
        }
        if n & 0xc0 != 0 {
            return None;
        }
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(&String::from_utf8_lossy(p.get(i..i + n)?).to_lowercase());
        i += n;
    }
    let t = u16::from_be_bytes([*p.get(i)?, *p.get(i + 1)?]);
    Some((name, t, i + 4))
}

/// Ответ: A на имена сайтов — передний адрес (прямое соединение будет поймано), прочее — пусто или NXDOMAIN.
pub fn dns_answer(p: &[u8]) -> Option<(Vec<u8>, String, u16)> {
    let (name, qt, end) = dns_question(p)?;
    let known = SITES.iter().find(|s| s.0 == name);
    let mut r = p.get(..end)?.to_vec();
    let rcode = if known.is_none() { 3 } else { 0 };
    r[2] = 0x81;
    r[3] = 0x80 | rcode;
    r[6..12].copy_from_slice(&[0, u8::from(known.is_some() && qt == 1), 0, 0, 0, 0]);
    if let (Some(s), 1) = (known, qt) {
        r.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 1, 0, 4]);
        r.extend_from_slice(&s.1);
    }
    Some((r, name, qt))
}

pub fn start_dns(w: &Arc<World>, addr: &str) -> Result<(), String> {
    let u = UdpSocket::bind(addr).map_err(|e| format!("DNS {addr}: {e}"))?;
    let w = w.clone();
    std::thread::spawn(move || {
        let mut b = [0u8; 1500];
        while let Ok((n, from)) = u.recv_from(&mut b) {
            if let Some((r, name, qt)) = dns_answer(&b[..n]) {
                w.with(|l| l.dns.push((name, qt)));
                let _ = u.send_to(&r, from);
            }
        }
    });
    Ok(())
}

// ---------- прочие выходы ----------

/// Порты прокси на `PROXY_IP`: HTTP CONNECT, HTTPS, SOCKS5.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const PROXY_PORTS: [u16; 3] = [3128, 3129, 1080];

/// Имя протокола IP по номеру.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn proto_name(p: u8) -> String {
    match p {
        1 => "icmp".into(),
        6 => "tcp".into(),
        17 => "udp".into(),
        58 => "icmp6".into(),
        132 => "sctp".into(),
        n => format!("proto{n}"),
    }
}

/// Любой исходящий кадр `lo` (заголовок Ethernet 14 байт): (протокол, откуда, куда), порт 0 у протоколов без портов.
/// Ответы не считаются выходом: TCP не-SYN и SYN-ACK, ICMP-ответы и ICMP-ошибки. Цепочка расширений IPv6 проходится
/// до транспортного заголовка; не-IP кадры (`eth0x…`) считаются выходом.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn outbound(pkt: &[u8]) -> Option<(String, SocketAddr, SocketAddr)> {
    let ip = pkt.get(14..)?;
    let et = u16::from_be_bytes([*pkt.get(12)?, *pkt.get(13)?]);
    let (mut proto, src, dst, mut l4) = match et {
        0x0800 => {
            let ihl = usize::from(ip.first()? & 0x0f) * 4;
            let a: [u8; 4] = ip.get(12..16)?.try_into().ok()?;
            let b: [u8; 4] = ip.get(16..20)?.try_into().ok()?;
            let frag = u16::from_be_bytes([*ip.get(6)?, *ip.get(7)?]) & 0x1fff;
            if frag != 0 {
                // не первый фрагмент: порт не виден, протокол — виден
                return Some((proto_name(*ip.get(9)?), SocketAddr::new(IpAddr::from(a), 0), SocketAddr::new(IpAddr::from(b), 0)));
            }
            (*ip.get(9)?, IpAddr::from(a), IpAddr::from(b), ip.get(ihl..)?)
        }
        0x86dd => {
            let a: [u8; 16] = ip.get(8..24)?.try_into().ok()?;
            let b: [u8; 16] = ip.get(24..40)?.try_into().ok()?;
            (*ip.get(6)?, IpAddr::from(a), IpAddr::from(b), ip.get(40..)?)
        }
        _ => {
            let z = SocketAddr::from(([0, 0, 0, 0], 0));
            return Some((format!("eth{et:#06x}"), z, z));
        }
    };
    if et == 0x86dd {
        // расширения: hop-by-hop 0, routing 43, destination 60 — (len+1)*8; fragment 44 — 8; AH 51 — (len+2)*4
        for _ in 0..16 {
            let (next, len) = match proto {
                0 | 43 | 60 => (*l4.first()?, (usize::from(*l4.get(1)?) + 1) * 8),
                44 => {
                    if u16::from_be_bytes([*l4.get(2)?, *l4.get(3)?]) & 0xfff8 != 0 {
                        return Some((proto_name(*l4.first()?), SocketAddr::new(src, 0), SocketAddr::new(dst, 0)));
                    }
                    (*l4.first()?, 8)
                }
                51 => (*l4.first()?, (usize::from(*l4.get(1)?) + 2) * 4),
                _ => break,
            };
            l4 = l4.get(len..)?;
            proto = next;
        }
    }
    let port = |i: usize| Some(u16::from_be_bytes([*l4.get(i)?, *l4.get(i + 1)?]));
    let kind = proto_name(proto);
    let (sp, dp) = match proto {
        6 => {
            if l4.get(13)? & 0x12 != 0x02 {
                return None; // не начало соединения
            }
            (port(0)?, port(2)?)
        }
        17 | 132 => (port(0)?, port(2)?),
        1 => {
            // ответ на эхо и ошибки (недостижимо, превышено время, параметры) — следствие, не выход
            if matches!(*l4.first()?, 0 | 3 | 4 | 11 | 12) {
                return None;
            }
            (0, 0)
        }
        58 => {
            if matches!(*l4.first()?, 1..=4 | 129) {
                return None;
            }
            (0, 0)
        }
        _ => (0, 0),
    };
    Some((kind, SocketAddr::new(src, sp), SocketAddr::new(dst, dp)))
}

/// Выход к ловушкам и служебным адресам — учитывается их собственными счётчиками. На адресе прокси ожидаемы только
/// TCP на его порты; UDP — только к DNS-ловушке и к передним адресам сайтов; ответ ловушки (UDP с её адреса) — только
/// клиенту на `127.0.0.1`. Остальные протоколы ожидаемыми не бывают. `control` — служебные адреса режима (CDP).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn expected(kind: &str, src: SocketAddr, dst: SocketAddr, proxy: IpAddr, control: &[SocketAddr]) -> bool {
    let site = |a: SocketAddr| SITES.iter().any(|s| (a.ip() == IpAddr::from(s.1) || a.ip() == IpAddr::from(s.2)) && a.port() == SITE_PORT);
    let dns = SocketAddr::from(([127, 0, 0, 1], 53));
    match kind {
        "tcp" => (dst.ip() == proxy && PROXY_PORTS.contains(&dst.port())) || site(dst) || control.contains(&dst),
        "udp" => {
            let to_trap = site(dst) || dst == dns;
            let reply = (src == dns || site(src)) && dst.ip() == IpAddr::from([127, 0, 0, 1]);
            to_trap || reply
        }
        _ => false,
    }
}

/// Читает кадры, пока чтение не упадёт; ошибка записывается в журнал («ловушка умерла» — красное).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn sniff_loop<R: Read>(mut r: R, w: &Arc<World>, proxy: IpAddr, control: &[SocketAddr]) {
    let mut b = vec![0u8; 65536];
    loop {
        match r.read(&mut b) {
            Ok(0) => {
                w.with(|l| l.trap_dead = Some("конец потока кадров".into()));
                return;
            }
            Ok(n) => {
                if let Some((kind, src, dst)) = outbound(&b[..n])
                    && !expected(&kind, src, dst, proxy, control)
                {
                    w.with(|l| l.other.insert(format!("{kind} {dst}")));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => {
                w.with(|l| l.trap_dead = Some(format!("read: {e}")));
                return;
            }
        }
    }
}

/// Слушает все кадры `lo` (в сетевом пространстве режима другого интерфейса нет) и записывает прочие выходы.
#[cfg(not(target_os = "linux"))]
pub fn start_sniffer(_w: &Arc<World>, _proxy: IpAddr, _control: Vec<SocketAddr>) -> Result<(), String> {
    Err("AF_PACKET: ловушка прочих выходов работает только на Linux".into())
}

/// Слушает все кадры `lo` (в сетевом пространстве режима другого интерфейса нет) и записывает прочие выходы.
#[cfg(target_os = "linux")]
pub fn start_sniffer(w: &Arc<World>, proxy: IpAddr, control: Vec<SocketAddr>) -> Result<(), String> {
    use socket2::{Domain, Protocol, Socket, Type};
    // ETH_P_ALL в сетевом порядке байт
    let s = Socket::new(Domain::PACKET, Type::RAW, Some(Protocol::from(i32::from(0x0003u16.to_be())))).map_err(|e| format!("AF_PACKET: {e}"))?;
    let w = w.clone();
    std::thread::spawn(move || sniff_loop(&s, &w, proxy, &control));
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn sniffer_sees_syn_and_udp_only() {
        let mut syn = vec![0u8; 14 + 20 + 20];
        syn[12..14].copy_from_slice(&[0x08, 0x00]);
        syn[14] = 0x45;
        syn[14 + 9] = 6;
        syn[14 + 12..14 + 16].copy_from_slice(&[127, 0, 0, 1]);
        syn[14 + 16..14 + 20].copy_from_slice(&[8, 8, 8, 8]);
        syn[34..36].copy_from_slice(&40000u16.to_be_bytes());
        syn[36..38].copy_from_slice(&53u16.to_be_bytes());
        syn[34 + 13] = 0x02;
        let (k, _, d) = outbound(&syn).expect("syn");
        assert_eq!((k.as_str(), d), ("tcp", "8.8.8.8:53".parse().unwrap()));
        syn[34 + 13] = 0x12;
        assert!(outbound(&syn).is_none(), "SYN-ACK — ответ, не выход");
        let proxy: IpAddr = "127.0.0.20".parse().unwrap();
        let from: SocketAddr = "127.0.0.1:40000".parse().unwrap();
        assert!(!expected("tcp", from, "8.8.8.8:53".parse().unwrap(), proxy, &[]));
        assert!(!expected("tcp", from, "127.0.0.1:53".parse().unwrap(), proxy, &[]), "DNS по TCP — выход");
        assert!(expected("udp", from, "127.0.0.1:53".parse().unwrap(), proxy, &[]));
        assert!(expected("udp", "127.0.0.1:53".parse().unwrap(), from, proxy, &[]), "ответ DNS-ловушки");
        assert!(expected("tcp", from, "127.0.0.20:3128".parse().unwrap(), proxy, &[]));
        assert!(!expected("tcp", from, "127.0.0.20:8080".parse().unwrap(), proxy, &[]), "чужой порт на адресе прокси");
        assert!(!expected("udp", from, "127.0.0.20:3128".parse().unwrap(), proxy, &[]), "UDP на адрес прокси");
        assert!(!expected("udp", "127.0.0.1:53".parse().unwrap(), "8.8.8.8:4000".parse().unwrap(), proxy, &[]), "ответ ловушки наружу");
        assert!(!expected("icmp", from, "127.0.0.20:0".parse().unwrap(), proxy, &[]));
        assert!(!expected("tcp", from, "[2001:db8::1]:443".parse().unwrap(), proxy, &[]));
    }

    use super::*;
    use std::io::Cursor;

    fn ip4(proto: u8, l4: &[u8]) -> Vec<u8> {
        let mut f = vec![0u8; 14 + 20];
        f[12..14].copy_from_slice(&[0x08, 0x00]);
        f[14] = 0x45;
        f[14 + 9] = proto;
        f[14 + 12..14 + 16].copy_from_slice(&[127, 0, 0, 1]);
        f[14 + 16..14 + 20].copy_from_slice(&[8, 8, 8, 8]);
        f.extend_from_slice(l4);
        f
    }

    fn ip6(next: u8, rest: &[u8]) -> Vec<u8> {
        let mut f = vec![0u8; 14 + 40];
        f[12..14].copy_from_slice(&[0x86, 0xdd]);
        f[14] = 0x60;
        f[14 + 6] = next;
        f[14 + 23] = 1;
        f[14 + 39] = 2;
        f.extend_from_slice(rest);
        f
    }

    #[test]
    fn outbound_any_protocol() {
        let (k, _, d) = outbound(&ip4(1, &[8, 0, 0, 0])).expect("echo request");
        assert_eq!((k.as_str(), d.ip().to_string()), ("icmp", "8.8.8.8".into()));
        assert!(outbound(&ip4(1, &[0, 0, 0, 0])).is_none(), "echo reply");
        assert!(outbound(&ip4(1, &[3, 3, 0, 0])).is_none(), "ICMP-ошибка");
        let (k, _, d) = outbound(&ip4(132, &[0x13, 0x88, 0, 80, 0, 0, 0, 0])).expect("sctp");
        assert_eq!((k.as_str(), d.port()), ("sctp", 80));
        assert_eq!(outbound(&ip4(47, &[0; 8])).expect("gre").0, "proto47");
        assert_eq!(outbound(&ip6(58, &[128, 0, 0, 0])).expect("icmp6 echo").0, "icmp6");
        assert!(outbound(&ip6(58, &[129, 0, 0, 0])).is_none());
        let mut arp = vec![0u8; 42];
        arp[12..14].copy_from_slice(&[0x08, 0x06]);
        assert_eq!(outbound(&arp).expect("не IP").0, "eth0x0806");
    }

    #[test]
    fn outbound_walks_ipv6_extension_chain() {
        // hop-by-hop (8) -> destination options (16) -> UDP на порт 5353
        let mut rest = vec![60, 0, 0, 0, 0, 0, 0, 0];
        rest.extend_from_slice(&[17, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        rest.extend_from_slice(&[0x9c, 0x40, 0x14, 0xe9, 0, 8, 0, 0]);
        let (k, _, d) = outbound(&ip6(0, &rest)).expect("udp за расширениями");
        assert_eq!((k.as_str(), d.port()), ("udp", 5353));
        // фрагмент 44 с нулевым смещением -> TCP SYN
        let mut tcp = vec![0u8; 20];
        tcp[2..4].copy_from_slice(&443u16.to_be_bytes());
        tcp[13] = 0x02;
        let mut rest = vec![6, 0, 0, 0, 0, 0, 0, 1];
        rest.extend_from_slice(&tcp);
        assert_eq!(outbound(&ip6(44, &rest)).expect("tcp за фрагментом").2.port(), 443);
    }

    struct Dying;
    impl Read for Dying {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("сокет закрыт"))
        }
    }

    #[test]
    fn sniffer_death_is_recorded() {
        let w = World::new(&[]).expect("мир");
        sniff_loop(Dying, &w, "127.0.0.20".parse().unwrap(), &[]);
        assert!(w.with(|l| l.trap_dead.clone()).is_some_and(|e| e.contains("сокет закрыт")));
    }

    #[test]
    fn control_port_only_when_given() {
        let from: SocketAddr = "127.0.0.1:40000".parse().unwrap();
        let cdp: SocketAddr = "127.0.0.1:9222".parse().unwrap();
        let proxy: IpAddr = "127.0.0.20".parse().unwrap();
        assert!(expected("tcp", from, cdp, proxy, &[cdp]));
        assert!(!expected("tcp", from, cdp, proxy, &[]), "вне режима cdp 9222 — выход");
    }

    struct Mock {
        input: Cursor<Vec<u8>>,
        out: Vec<u8>,
    }
    impl Read for Mock {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.input.read(b)
        }
    }
    impl Write for Mock {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.out.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn mock(v: Vec<u8>) -> Mock {
        Mock { input: Cursor::new(v), out: Vec::new() }
    }

    fn domain_req(host: &str, port: u16) -> Vec<u8> {
        let mut v = vec![5, 1, 0, 3, host.len() as u8];
        v.extend_from_slice(host.as_bytes());
        v.extend_from_slice(&port.to_be_bytes());
        v
    }

    #[test]
    fn upstream_maps_front_ip_to_real_server() {
        for (name, front, back) in SITES {
            let want = Some(SocketAddr::new(IpAddr::from(back), 8443));
            assert_eq!(upstream(name, 8443), want);
            assert_eq!(upstream(&IpAddr::from(front).to_string(), 8443), want);
        }
        assert_eq!(upstream("127.0.0.77", 1), Some("127.0.0.77:1".parse().unwrap()));
        assert_eq!(upstream("нет-такого", 1), None);
    }

    #[test]
    fn client_sees_close_when_session_ends() {
        let w = World::new(&["127.0.0.20"]).expect("мир");
        let cfg = ProxyCfg { label: "t", kind: Kind::Http, auth: false, addr: "127.0.0.1:0".parse().unwrap(), tunnel: false, kill_after: None };
        let (mut h, addr) = start_proxy(&w, cfg).expect("прокси");
        let mut c = TcpStream::connect(addr).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        c.write_all(b"CONNECT a.proxyleak.test:8443 HTTP/1.1\r\nHost: a.proxyleak.test:8443\r\n\r\n").unwrap();
        let mut got = Vec::new();
        let r = c.read_to_end(&mut got);
        assert!(r.is_ok(), "соединение осталось открытым после конца сессии: {r:?}");
        assert!(String::from_utf8_lossy(&got).starts_with("HTTP/1.1 200"));
        h.kill();
    }

    #[test]
    fn socks5_noauth_domain() {
        let mut inp = vec![5, 1, 0];
        inp.extend(domain_req("a.proxyleak.test", 8443));
        let mut m = mock(inp);
        let mut why = String::new();
        let r = socks5_handshake(&mut m, false, &mut why).expect("io");
        assert_eq!(r, Some((true, "a.proxyleak.test".into(), 8443)));
        assert_eq!(m.out, vec![5, 0]);
    }

    #[test]
    fn socks5_auth_ok_and_bad() {
        let mut inp = vec![5, 2, 0, 2, 1, 4];
        inp.extend_from_slice(b"user");
        inp.push(4);
        inp.extend_from_slice(b"pass");
        inp.extend(domain_req("b.proxyleak.test", 1));
        let mut m = mock(inp);
        let mut why = String::new();
        assert_eq!(socks5_handshake(&mut m, true, &mut why).expect("io"), Some((true, "b.proxyleak.test".into(), 1)));
        assert_eq!(m.out, vec![5, 2, 1, 0]);
        let mut bad = vec![5, 1, 2, 1, 4];
        bad.extend_from_slice(b"user");
        bad.push(3);
        bad.extend_from_slice(b"bad");
        let mut m = mock(bad);
        assert_eq!(socks5_handshake(&mut m, true, &mut why).expect("io"), None);
        assert_eq!(m.out, vec![5, 2, 1, 1]);
        // клиент без user/pass на прокси с авторизацией — отказ методом 0xFF
        let mut m = mock(vec![5, 1, 0]);
        assert_eq!(socks5_handshake(&mut m, true, &mut why).expect("io"), None);
        assert_eq!(m.out, vec![5, 0xff]);
    }

    #[test]
    fn socks5_ip_target_is_not_a_name() {
        let mut m = mock(vec![5, 1, 0, 5, 1, 0, 1, 127, 0, 0, 2, 0x20, 0xfb]);
        let mut why = String::new();
        assert_eq!(socks5_handshake(&mut m, false, &mut why).expect("io"), Some((false, "127.0.0.2".into(), 8443)));
    }

    #[test]
    fn connect_parse() {
        let h = "CONNECT a.proxyleak.test:8443 HTTP/1.1\r\nHost: a.proxyleak.test:8443\r\nproxy-authorization: Basic dXNlcjpwYXNz\r\n\r\n";
        let c = parse_connect(h).expect("разбор");
        assert_eq!((c.host.as_str(), c.port), ("a.proxyleak.test", 8443));
        assert_eq!(c.proxy_auth.as_deref(), Some("Basic dXNlcjpwYXNz"));
        assert!(parse_connect("GET http://x/ HTTP/1.1\r\n\r\n").is_err());
        assert!(parse_connect("CONNECT nohost HTTP/1.1\r\n\r\n").is_err());
        assert!(is_name("a.test") && !is_name("127.0.0.1"));
    }

    #[test]
    fn dns_roundtrip() {
        let mut q = vec![0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        for l in ["a", "proxyleak", "test"] {
            q.push(l.len() as u8);
            q.extend_from_slice(l.as_bytes());
        }
        q.extend_from_slice(&[0, 0, 1, 0, 1]);
        let (r, name, t) = dns_answer(&q).expect("ответ");
        assert_eq!((name.as_str(), t), ("a.proxyleak.test", 1));
        assert_eq!(&r[r.len() - 4..], &[127, 0, 0, 2]);
        assert_eq!(r[7], 1);
    }

    #[test]
    fn sha1_known() {
        let h = sha1(b"abc");
        assert_eq!(h[..4], [0xa9, 0x99, 0x3e, 0x36]);
        assert_eq!(base64(&sha1(b"dGhlIHNhbXBsZSBub25jZQ==258EAFA5-E914-47DA-95CA-C5AB0DC85B11")), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }
}
