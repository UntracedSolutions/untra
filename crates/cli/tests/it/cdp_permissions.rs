//! `untra cdp`: права `Browser.grantPermissions`, `setPermission`, `resetPermissions` доходят до страницы. Ожидания —
//! Chrome for Testing 157: живая страница видит выдачу и сброс с событием `change`, новая — до первого скрипта, замены
//! живут в своём контексте браузера и снимаются закрытием соединения, которое их ставило. Оба режима: поток и процесс-движок.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Страница: `first` — состояние для первого скрипта, `log` — события `change` статуса `st`.
const HTML: &str = "<!DOCTYPE html><script>var log = [], st; \
    var q = n => navigator.permissions.query({name: n}).then(s => s.state); var first = q('geolocation'); \
    navigator.permissions.query({name: 'geolocation'}).then(s => { st = s; s.onchange = () => log.push(s.state) })</script>";

fn serve() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{HTML}", HTML.len());
            });
        }
    });
    port
}

struct Cdp {
    child: Child,
    port: u16,
    // Читающий конец stderr живёт, пока жив сервер: закрытая труба превращает `eprintln!` сервера в панику.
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
    // предупреждения загрузки профиля идут раньше адреса
    while stderr.read_line(&mut line).unwrap() > 0 && line.starts_with("untra: warning:") {
        line.clear();
    }
    let addr = line.split_once("ws://").unwrap_or_else(|| panic!("{line}")).1.split('/').next().unwrap();
    let port = addr.rsplit(':').next().unwrap().parse().unwrap_or_else(|_| panic!("{line}"));
    Cdp { child, port, _stderr: stderr }
}

/// Соединение клиента: номер последней команды и поток.
struct Conn {
    s: TcpStream,
    id: i64,
}

fn connect(cdp: &Cdp) -> Conn {
    let tcp = || {
        let s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        s
    };
    let mut s = tcp();
    write!(s, "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", cdp.port).unwrap();
    let mut r = String::new();
    s.read_to_string(&mut r).unwrap();
    let v: Value = serde_json::from_str(r.split_once("\r\n\r\n").unwrap().1).unwrap();
    let ws = v["webSocketDebuggerUrl"].as_str().unwrap().to_string();
    let path = ws.split_once(&format!("127.0.0.1:{}", cdp.port)).unwrap().1.to_string();
    let mut s = tcp();
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", cdp.port).unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    Conn { s, id: 0 }
}

impl Conn {
    fn recv(&mut self) -> Value {
        let mut h = [0u8; 2];
        self.s.read_exact(&mut h).unwrap();
        let ext = match h[1] & 0x7F {
            126 => 2,
            127 => 8,
            _ => 0,
        };
        let mut l = [0u8; 8];
        self.s.read_exact(&mut l[8 - ext..]).unwrap();
        let len = if ext == 0 { usize::from(h[1] & 0x7F) } else { u64::from_be_bytes(l) as usize };
        let mut p = vec![0u8; len];
        self.s.read_exact(&mut p).unwrap();
        serde_json::from_slice(&p).unwrap()
    }

    /// Команда (без сессии — корневая): ответ целиком.
    fn call(&mut self, sid: Option<&str>, method: &str, params: Value) -> Value {
        self.id += 1;
        let mut v = json!({"id": self.id, "method": method, "params": params});
        if let Some(sid) = sid {
            v["sessionId"] = json!(sid);
        }
        let p = v.to_string().into_bytes();
        let mask = [1u8, 2, 3, 4];
        let mut f = vec![0x81];
        if p.len() < 126 {
            f.push(0x80 | p.len() as u8);
        } else {
            f.push(0x80 | 126);
            f.extend_from_slice(&(p.len() as u16).to_be_bytes());
        }
        f.extend_from_slice(&mask);
        f.extend(p.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.s.write_all(&f).unwrap();
        loop {
            let v = self.recv();
            if v["id"] == self.id {
                return v;
            }
        }
    }

    fn ok(&mut self, sid: Option<&str>, method: &str, params: Value) -> Value {
        let r = self.call(sid, method, params);
        assert!(r["error"].is_null(), "{method}: {r}");
        r["result"].clone()
    }

    fn browser(&mut self, method: &str, params: Value) {
        self.ok(None, &format!("Browser.{method}"), params);
    }

    /// Сессия новой вкладки контекста (`None` — умолчательный) на `url`.
    fn open(&mut self, ctx: Option<&str>, url: &str) -> String {
        let mut params = json!({"url": "about:blank"});
        if let Some(c) = ctx {
            params["browserContextId"] = json!(c);
        }
        let tid = self.ok(None, "Target.createTarget", params)["targetId"].clone();
        let sid = self.ok(None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}))["sessionId"].as_str().unwrap().to_string();
        self.go(&sid, url);
        sid
    }

    fn go(&mut self, sid: &str, url: &str) {
        self.ok(Some(sid), "Page.navigate", json!({"url": url}));
        self.until(sid, &format!("location.href === '{url}' && document.readyState === 'complete' && !!window.st"), "true");
    }

    /// Значение выражения (промис дожидается), строкой.
    fn ev(&mut self, sid: &str, src: &str) -> String {
        let r = self.ok(Some(sid), "Runtime.evaluate", json!({"expression": format!("(async () => String(await ({src})))()"), "awaitPromise": true, "returnByValue": true}));
        r["result"]["value"].as_str().unwrap_or_else(|| panic!("{src}: {r}")).to_string()
    }

    /// Ждёт значения `want`: событие приходит странице своей задачей.
    fn until(&mut self, sid: &str, src: &str, want: &str) {
        let end = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            let r = self.call(Some(sid), "Runtime.evaluate", json!({"expression": format!("String({src})"), "returnByValue": true}));
            if r["result"]["result"]["value"] == want {
                return;
            }
            assert!(std::time::Instant::now() < end, "{src}: ждали {want}, получили {r}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn live_page(engine: &str) {
    let cdp = start(engine);
    let mut c = connect(&cdp);
    let port = serve();
    let (a, b) = (format!("http://127.0.0.1:{port}"), format!("http://localhost:{port}"));
    let sid = c.open(None, &format!("{a}/"));
    let before = c.ev(&sid, "q('geolocation')");
    assert_eq!(before, "prompt");
    // Выдача чужому источнику страницу не касается.
    c.browser("grantPermissions", json!({"permissions": ["geolocation"], "origin": b}));
    assert_eq!(c.ev(&sid, "q('geolocation')"), "prompt");
    c.browser("grantPermissions", json!({"permissions": ["geolocation"], "origin": a}));
    assert_eq!(c.ev(&sid, "Promise.all(['geolocation', 'midi', 'storage-access'].map(q))"), "granted,denied,prompt");
    c.until(&sid, "log + '/' + st.state", "granted/granted");
    c.browser("setPermission", json!({"permission": {"name": "geolocation"}, "setting": "denied", "origin": a}));
    c.until(&sid, "log + '/' + st.state", "granted,denied/denied");
    // Навигация и новая вкладка: замену видит первый скрипт.
    c.go(&sid, &format!("{a}/2"));
    assert_eq!(c.ev(&sid, "first"), "denied");
    let other = c.open(None, &format!("{b}/"));
    assert_eq!(c.ev(&other, "first"), "granted");
    c.browser("resetPermissions", json!({}));
    c.until(&sid, "log", "prompt");
    c.until(&other, "log", "prompt");
    c.go(&sid, &format!("{a}/3"));
    assert_eq!(c.ev(&sid, "first"), "prompt");
}

fn contexts_and_connections(engine: &str) {
    let cdp = start(engine);
    let (mut c, mut owner) = (connect(&cdp), connect(&cdp));
    let url = format!("http://127.0.0.1:{}/", serve());
    let ctx = c.ok(None, "Target.createBrowserContext", json!({}))["browserContextId"].as_str().unwrap().to_string();
    let plain = c.open(None, &url);
    owner.browser("grantPermissions", json!({"permissions": ["geolocation"], "browserContextId": ctx}));
    let own = c.open(Some(&ctx), &url);
    assert_eq!(c.ev(&own, "first"), "granted");
    assert_eq!(c.ev(&plain, "q('geolocation')"), "prompt");
    // Соединение, ставившее замены, закрылось: контекст возвращается к состояниям профиля.
    drop(owner);
    c.until(&own, "log + '/' + st.state", "prompt/prompt");
    // Чужое соединение замен не снимает.
    c.browser("setPermission", json!({"permission": {"name": "geolocation"}, "setting": "granted", "browserContextId": ctx}));
    let mut third = connect(&cdp);
    third.ok(None, "Browser.getVersion", json!({}));
    drop(third);
    c.until(&own, "log", "prompt,granted");
    assert_eq!(c.ev(&own, "new Promise(r => setTimeout(r, 200)).then(() => q('geolocation'))"), "granted");
    assert_eq!(c.ev(&plain, "log.length"), "0");
}

/// Playwright `grantPermissions(['clipboard-read', 'clipboard-write'])`: текст пишется и читается без активации.
fn clipboard(engine: &str) {
    let cdp = start(engine);
    let mut c = connect(&cdp);
    let url = format!("http://127.0.0.1:{}/", serve());
    let sid = c.open(None, &url);
    let pass = "navigator.clipboard.writeText('cb').then(() => navigator.clipboard.readText()).catch(e => e.name)";
    assert_eq!(c.ev(&sid, pass), "NotAllowedError");
    c.browser("grantPermissions", json!({"permissions": ["clipboardReadWrite", "clipboardSanitizedWrite"]}));
    assert_eq!(c.ev(&sid, pass), "cb");
}

#[test]
fn live_page_thread() {
    live_page("thread");
}

#[cfg(unix)]
#[test]
fn live_page_process() {
    live_page("process");
}

#[test]
fn contexts_and_connections_thread() {
    contexts_and_connections("thread");
}

#[cfg(unix)]
#[test]
fn contexts_and_connections_process() {
    contexts_and_connections("process");
}

#[test]
fn clipboard_thread() {
    clipboard("thread");
}

#[cfg(unix)]
#[test]
fn clipboard_process() {
    clipboard("process");
}
