//! `untra cdp`: `Page.printToPDF`, `IO.read`, `IO.close` (Chromium `headless/lib/browser/protocol/page_handler.cc`,
//! `print_to_pdf_params.cc`, `content/browser/devtools/protocol/io_handler.cc`). Оба режима: поток и процесс-движок.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use serde_json::{Value, json};

/// Профиль с частотой экрана: без неё не было бы кадров и `change` выхода из печати.
const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
const WINDOWS_PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Профиль под шрифты запуска: в каталоге шрифтов Windows (`UNTRA_FONTS_DIR` ворот, узнаётся по Segoe UI) и на самой Windows
/// нет ни одного семейства профиля linux — текст остался бы без шрифта, ссылка на листе — нулевой ширины.
fn windows_fonts() -> bool {
    let segoe = |dir| std::fs::read_dir(dir).is_ok_and(|mut d| d.any(|f| f.is_ok_and(|f| f.file_name().eq_ignore_ascii_case("segoeui.ttf"))));
    cfg!(windows) || std::env::var_os("UNTRA_FONTS_DIR").filter(|v| !v.is_empty()).is_some_and(segoe)
}

fn site() -> u16 {
    serve(|_| ())
}

/// Сайт, где ответ на `/hold` ждёт отпускания: порт, приход запроса, отпускание. Синхронный запрос слушателя держит
/// печать открытой, пока тест не отправил остальное.
fn held_site() -> (u16, Receiver<()>, Sender<()>) {
    let (here, arrived) = channel();
    let (release, go) = channel();
    let go = Mutex::new(go);
    let port = serve(move |path| {
        if path == "/hold" {
            here.send(()).unwrap();
            let _ = go.lock().unwrap().recv();
        }
    });
    (port, arrived, release)
}

/// Сайт со страницами [`page`]; `before` — перед ответом на путь.
fn serve(before: impl Fn(&str) + Send + Sync + 'static) -> u16 {
    let before = std::sync::Arc::new(before);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let before = before.clone();
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&data);
                let path = req.split_whitespace().nth(1).unwrap_or("/");
                before(path);
                let body = page(path);
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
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
    start_with(engine, &[])
}

fn start_with(engine: &str, args: &[&str]) -> Cdp {
    let windows = windows_fonts();
    let gate = option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty());
    let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if gate { "1" } else { "0" })
        .args(["cdp", "--profile", if windows { WINDOWS_PROFILE } else { PROFILE }, "--allow-private", "--port", "0", "--engine", engine])
        .args(args)
        .envs(super::mcp_pages::fallback_fonts())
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
    assert!(line.starts_with("untra cdp: ws://"), "{line}");
    let port = line.split_once("ws://").unwrap().1.split('/').next().unwrap().rsplit(':').next().unwrap().parse().unwrap_or_else(|_| panic!("{line}"));
    Cdp { child, port, _stderr: stderr }
}

fn connect(cdp: &Cdp) -> TcpStream {
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    write!(s, "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", cdp.port).unwrap();
    let mut r = String::new();
    s.read_to_string(&mut r).unwrap();
    let v: Value = serde_json::from_str(r.split_once("\r\n\r\n").unwrap().1).unwrap();
    let ws = v["webSocketDebuggerUrl"].as_str().unwrap().to_string();
    let path = ws.split_once(&format!("127.0.0.1:{}", cdp.port)).unwrap().1.to_string();
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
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

/// Команда сессии: события до ответа и ответ (с ошибкой или без).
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

/// Команда без ошибки: события и `result`.
fn ok(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> (Vec<Value>, Value) {
    let (evs, r) = call(s, id, sid, method, params);
    assert!(r["error"].is_null(), "{method}: {r}");
    (evs, r["result"].clone())
}

/// Вкладка на странице сайта с `Page.enable`: цель и сессия.
fn open(s: &mut TcpStream, port: u16) -> (String, String) {
    send(s, json!({"id": 1, "method": "Target.createTarget", "params": {"url": "about:blank"}}));
    let tid = loop {
        let v = recv(s);
        if v["id"] == 1 {
            break v["result"]["targetId"].as_str().unwrap().to_string();
        }
    };
    send(s, json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": tid, "flatten": true}}));
    let sid = loop {
        let v = recv(s);
        if v["id"] == 2 {
            break v["result"]["sessionId"].as_str().unwrap().to_string();
        }
    };
    ok(s, 3, &sid, "Page.enable", json!({}));
    navigate(s, 4, &sid, &format!("http://127.0.0.1:{port}/"));
    (tid, sid)
}

/// `Page.navigate` и события до `frameStoppedLoading` включительно.
fn navigate(s: &mut TcpStream, id: i64, sid: &str, url: &str) -> Vec<Value> {
    let (mut evs, r) = ok(s, id, sid, "Page.navigate", json!({"url": url}));
    assert!(r["errorText"].is_null(), "{r}");
    loop {
        let v = recv(s);
        let end = v["method"] == "Page.frameStoppedLoading";
        evs.push(v);
        if end {
            return evs;
        }
    }
}

fn b64(data: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => panic!("не base64: {c}"),
    };
    let mut out = Vec::with_capacity(data.len() / 4 * 3);
    for q in data.trim_end_matches('=').as_bytes().chunks(4) {
        let n = q.iter().fold(0u32, |n, &c| n << 6 | u32::from(val(c))) << (6 * (4 - q.len()));
        out.extend_from_slice(&n.to_be_bytes()[1..q.len()]);
    }
    out
}

/// Страницы сайта по пути.
fn page(path: &str) -> String {
    let body = match path {
        "/long" => r#"<div style="height:2500px"></div>"#,
        "/huge" => r#"<div style="height:17000000px">x</div>"#,
        "/breaklast" => r#"<div>a</div><div style="break-after:page">b</div>"#,
        "/abs" => r#"<div style="position:absolute;top:2500px">far</div>x"#,
        "/breaks" => r#"<p>a</p><p style="break-before:page">b</p><div><p style="break-before:page">c</p></div>"#,
        "/events" => {
            r#"<script>
            var log = [];
            var mq = matchMedia('print');
            var w0 = innerWidth;
            mq.addEventListener('change', e => log.push('change:' + e.matches + ':' + (innerWidth == w0) + ':' + matchMedia('(width:' + innerWidth + 'px)').matches));
            addEventListener('beforeprint', () => log.push('beforeprint:' + matchMedia('print').matches));
            addEventListener('afterprint', () => log.push('afterprint:' + matchMedia('print').matches));
            addEventListener('resize', () => log.push('resize'));
            </script><p>events</p>"#
        }
        "/hang/beforeprint" => "<script>onbeforeprint = () => { for (;;) {} }</script>x",
        "/hang/afterprint" => "<script>onafterprint = () => { for (;;) {} }</script>x",
        "/hang/change" => "<script>matchMedia('print').addEventListener('change', () => { for (;;) {} })</script>x",
        "/bars" => {
            // Величины среды печати (съёмка Chrome 157: окно без полос, у div полоса остаётся).
            r#"<style>body{margin:0}#vw{width:100vw;height:20px}#s{overflow:scroll;width:100%;height:100px}#c{width:100%;height:50px}
            @media (min-width:741px){#m{width:741px}} @media (min-width:742px){#m{width:742px}}</style>
            <div id=vw></div><div id=m></div><div id=s><div id=c></div></div><div style="height:3000px"></div>
            <script>
            var snap = () => [document.documentElement.clientWidth, vw.getBoundingClientRect().width, m.getBoundingClientRect().width, s.clientWidth, c.getBoundingClientRect().width, s.offsetWidth - s.clientWidth, innerWidth].join(' ');
            var screen0 = snap(), during = '';
            matchMedia('print').addEventListener('change', e => { if (e.matches) during = snap(); });
            </script>"#
        }
        _ => r#"<p>print <a href="https://example.test/x">link</a></p>"#,
    };
    let title = if path == "/next" { "Next" } else { "Doc" };
    format!("<!DOCTYPE html><html><head><title>{title}</title></head><body>{body}</body></html>")
}

/// Листов в PDF (`/Type /Page`, без `/Pages`).
fn pages(pdf: &[u8]) -> usize {
    let s = String::from_utf8_lossy(pdf);
    s.matches("/Type /Page").count() - s.matches("/Type /Pages").count()
}

fn has(pdf: &[u8], what: &str) -> bool {
    pdf.windows(what.len()).any(|w| w == what.as_bytes())
}

/// PDF из ответа `Page.printToPDF` (base64).
fn print(s: &mut TcpStream, id: i64, sid: &str, params: Value) -> Vec<u8> {
    let (_, r) = ok(s, id, sid, "Page.printToPDF", params);
    let pdf = b64(r["data"].as_str().unwrap());
    assert!(pdf.starts_with(b"%PDF-1."), "{}", String::from_utf8_lossy(&pdf[..pdf.len().min(20)]));
    pdf
}

/// Код и сообщение ошибки.
fn error(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> (i64, String) {
    let (_, r) = call(s, id, sid, method, params);
    (r["error"]["code"].as_i64().unwrap_or_else(|| panic!("{method}: нет ошибки: {r}")), r["error"]["message"].as_str().unwrap().to_string())
}

const INVALID: i64 = -32602;
const SERVER: i64 = -32000;

/// Размер листа, число страниц, диапазоны, принудительные разрывы и ошибки параметров — как у Chrome 157.
fn print_sheets_ranges_errors(engine: &str) {
    let cdp = start(engine);
    let port = site();
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    let pdf = print(&mut s, 10, &sid, json!({}));
    assert_eq!(pages(&pdf), 1);
    assert!(has(&pdf, "/MediaBox [0 0 612 792]"), "Letter по умолчанию");
    assert!(has(&pdf, "/Title (Doc)"));
    assert!(has(&pdf, "/URI (https://example.test/x)"), "ссылка");
    assert!(has(&print(&mut s, 11, &sid, json!({"landscape": true})), "/MediaBox [0 0 792 612]"));
    assert!(has(&print(&mut s, 12, &sid, json!({"paperWidth": 5, "paperHeight": 4})), "/MediaBox [0 0 360 288]"));
    // Лист — вверх до пунктов, затем вниз до точек 300 dpi (съёмка Chrome 157).
    assert!(has(&print(&mut s, 9, &sid, json!({"paperWidth": 8.27, "paperHeight": 11.7})), "/MediaBox [0 0 595.91998 842.88]"));
    navigate(&mut s, 13, &sid, &format!("http://127.0.0.1:{port}/long"));
    assert_eq!(pages(&print(&mut s, 14, &sid, json!({}))), 3);
    assert_eq!(pages(&print(&mut s, 15, &sid, json!({"pageRanges": " 2 ,"}))), 1);
    assert_eq!(pages(&print(&mut s, 16, &sid, json!({"pageRanges": "2-"}))), 2);
    assert_eq!(pages(&print(&mut s, 17, &sid, json!({"pageRanges": "-1, 3-9"}))), 2);
    assert_eq!(pages(&print(&mut s, 8, &sid, json!({"pageRanges": "1,99"}))), 1);
    assert_eq!(error(&mut s, 18, &sid, "Page.printToPDF", json!({"pageRanges": "4"})), (SERVER, "Page range exceeds page count".into()));
    assert_eq!(error(&mut s, 19, &sid, "Page.printToPDF", json!({"pageRanges": "x"})), (SERVER, "Page range syntax error".into()));
    assert_eq!(error(&mut s, 20, &sid, "Page.printToPDF", json!({"pageRanges": "3-2"})), (SERVER, "Page range is invalid (start > end)".into()));
    navigate(&mut s, 21, &sid, &format!("http://127.0.0.1:{port}/breaks"));
    assert_eq!(pages(&print(&mut s, 22, &sid, json!({}))), 3);
    // Съёмка Chrome 157: разрыв после последнего бокса листа не даёт, пустота до `absolute` остаётся.
    navigate(&mut s, 60, &sid, &format!("http://127.0.0.1:{port}/breaklast"));
    assert_eq!(pages(&print(&mut s, 61, &sid, json!({}))), 1);
    navigate(&mut s, 62, &sid, &format!("http://127.0.0.1:{port}/abs"));
    assert_eq!(pages(&print(&mut s, 63, &sid, json!({}))), 3);
    let bad = [
        (json!({"scale": 2.5, "marginLeft": -1}), "scale is outside of [0.1 - 2] range"),
        (json!({"marginTop": -1, "marginLeft": -1}), "left margin is negative"),
        (json!({"marginBottom": -0.1}), "bottom margin is negative"),
        (json!({"paperWidth": 0}), "paper width is zero or negative"),
        (json!({"paperHeight": -1}), "paper height is zero or negative"),
        (json!({"marginLeft": 5, "marginRight": 5}), "invalid print parameters: content area is empty"),
    ];
    for (i, (p, m)) in bad.into_iter().enumerate() {
        assert_eq!(error(&mut s, 30 + i as i64, &sid, "Page.printToPDF", p), (INVALID, m.to_string()));
    }
    let (_, r) = call(&mut s, 40, &sid, "Page.printToPDF", json!({"landscape": "yes"}));
    assert_eq!((&r["error"]["code"], &r["error"]["message"]), (&json!(INVALID), &json!("Invalid parameters")), "{r}");
    assert!(r["error"]["data"].as_str().unwrap().starts_with("Failed to deserialize params.landscape - BINDINGS: bool value expected"), "{r}");
    // Колонтитулов нет — явная ошибка, а не PDF без них.
    assert_eq!(error(&mut s, 41, &sid, "Page.printToPDF", json!({"displayHeaderFooter": true})).0, SERVER);
    for k in ["preferCSSPageSize", "generateTaggedPDF", "generateDocumentOutline"] {
        let mut p = json!({});
        p[k] = json!(true);
        assert_eq!(error(&mut s, 42, &sid, "Page.printToPDF", p).0, SERVER, "{k}");
    }
    assert_eq!(pages(&print(&mut s, 43, &sid, json!({"generateTaggedPDF": false, "transferMode": "Foo", "foo": 1}))), 3);
}

/// Пик памяти процесса `pid` и его прямых потомков, КиБ (Linux `VmHWM`).
#[cfg(target_os = "linux")]
fn peak_kib(pid: u32) -> u64 {
    let kids = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default();
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let own: u64 = status.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap().trim().trim_end_matches(" kB").parse().unwrap();
    own + kids.split_whitespace().map(|k| peak_kib(k.parse().unwrap())).sum::<u64>()
}

/// ~25 млн листов: отказ по нашему пределу (SPEC `untra-dom`, «Печать») сразу и без роста памяти; диапазон
/// печатает только свои листы; страница после отказа жива.
fn print_too_many_sheets(engine: &str) {
    let cdp = start(engine);
    let port = site();
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    navigate(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/huge"));
    let params = |ranges: &str| json!({"scale": 2, "paperWidth": 2, "paperHeight": 0.01, "marginTop": 0, "marginBottom": 0, "marginLeft": 0, "marginRight": 0, "pageRanges": ranges});
    assert_eq!(pages(&print(&mut s, 11, &sid, params("1"))), 1);
    #[cfg(target_os = "linux")]
    let before = peak_kib(cdp.child.id());
    let start = std::time::Instant::now();
    let limit = (SERVER, "Printing failed: the document has more than 500000 pages (Untra resource limit)".to_string());
    for (i, ranges) in ["", "2-", "500001"].into_iter().enumerate() {
        assert_eq!(error(&mut s, 20 + i as i64, &sid, "Page.printToPDF", params(ranges)), limit, "{ranges}");
    }
    assert_eq!(pages(&print(&mut s, 30, &sid, params("3, 100000-100001"))), 3);
    assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
    #[cfg(target_os = "linux")]
    {
        let grown = peak_kib(cdp.child.id()) - before;
        assert!(grown < 64 * 1024, "память выросла на {grown} КиБ");
    }
    assert_eq!(ok(&mut s, 40, &sid, "Runtime.evaluate", json!({"expression": "1+1"})).1["result"]["value"], 2);
}

/// `ReturnAsStream`: поток цели читается кусками base64 до `eof`, видят его все сессии цели, но не
/// сессия браузера; закрытый и неизвестный — ошибка; последняя сессия уносит потоки.
fn print_stream(engine: &str) {
    let cdp = start(engine);
    let port = site();
    let mut s = connect(&cdp);
    let (tid, sid) = open(&mut s, port);
    let whole = print(&mut s, 10, &sid, json!({}));
    let (_, r) = ok(&mut s, 11, &sid, "Page.printToPDF", json!({"transferMode": "ReturnAsStream"}));
    assert_eq!(r["data"], "", "{r}");
    let h = r["stream"].as_str().unwrap().to_string();
    let read = |s: &mut TcpStream, id: i64, sid: &str, p: Value| ok(s, id, sid, "IO.read", p).1;
    let a = read(&mut s, 12, &sid, json!({"handle": h, "size": 5}));
    assert_eq!((a["base64Encoded"].as_bool(), b64(a["data"].as_str().unwrap()), a["eof"].as_bool()), (Some(true), b"%PDF-".to_vec(), Some(false)));
    let rest = read(&mut s, 13, &sid, json!({"handle": h}));
    let mut got = b"%PDF-".to_vec();
    got.extend(b64(rest["data"].as_str().unwrap()));
    assert_eq!(got.len(), whole.len());
    assert_eq!(rest["eof"], false);
    let end = read(&mut s, 14, &sid, json!({"handle": h}));
    assert_eq!((end["data"].as_str(), end["eof"].as_bool()), (Some(""), Some(true)));
    let again = read(&mut s, 15, &sid, json!({"handle": h, "offset": 1, "size": 4}));
    assert_eq!(b64(again["data"].as_str().unwrap()), b"PDF-");
    assert_eq!(error(&mut s, 16, &sid, "IO.read", json!({"handle": h, "size": 0})), (INVALID, "Invalid max read size".into()));
    assert_eq!(error(&mut s, 17, &sid, "IO.read", json!({"handle": "nope", "size": 0})), (INVALID, "Invalid stream handle".into()));
    assert_eq!(error(&mut s, 18, &sid, "IO.read", json!({"handle": h, "size": 1.5})).0, INVALID);
    assert_eq!(error(&mut s, 50, &sid, "IO.read", json!({"handle": "blob:nope"})), (SERVER, "Read failed".into()));
    let (_, r) = call(&mut s, 51, &sid, "IO.close", json!({}));
    assert_eq!(r["error"]["data"], "Failed to deserialize params.handle - BINDINGS: mandatory field missing", "{r}");
    // Сессия браузера потоков цели не видит.
    send(&mut s, json!({"id": 19, "method": "IO.read", "params": {"handle": h}}));
    let b = loop {
        let v = recv(&mut s);
        if v["id"] == 19 {
            break v;
        }
    };
    assert_eq!(b["error"]["message"], "Invalid stream handle", "{b}");
    // Вторая сессия той же цели читает; после отсоединения первой поток жив.
    send(&mut s, json!({"id": 20, "method": "Target.attachToTarget", "params": {"targetId": tid, "flatten": true}}));
    let sid2 = loop {
        let v = recv(&mut s);
        if v["id"] == 20 {
            break v["result"]["sessionId"].as_str().unwrap().to_string();
        }
    };
    assert_eq!(b64(read(&mut s, 21, &sid2, json!({"handle": h, "offset": 0, "size": 4}))["data"].as_str().unwrap()), b"%PDF");
    let (_, r) = ok(&mut s, 22, &sid, "Page.printToPDF", json!({"transferMode": "ReturnAsStream"}));
    let h2 = r["stream"].as_str().unwrap().to_string();
    assert_ne!(h, h2);
    send(&mut s, json!({"id": 23, "method": "Target.detachFromTarget", "params": {"sessionId": sid}}));
    while recv(&mut s)["id"] != 23 {}
    assert_eq!(read(&mut s, 24, &sid2, json!({"handle": h2, "size": 4}))["eof"], false);
    ok(&mut s, 25, &sid2, "IO.close", json!({"handle": h2}));
    assert_eq!(error(&mut s, 26, &sid2, "IO.close", json!({"handle": h2})), (INVALID, "Invalid stream handle".into()));
    assert_eq!(error(&mut s, 27, &sid2, "IO.read", json!({"handle": h2})), (INVALID, "Invalid stream handle".into()));
    // Последняя сессия ушла — потоки цели освобождены.
    send(&mut s, json!({"id": 28, "method": "Target.detachFromTarget", "params": {"sessionId": sid2}}));
    while recv(&mut s)["id"] != 28 {}
    send(&mut s, json!({"id": 29, "method": "Target.attachToTarget", "params": {"targetId": tid, "flatten": true}}));
    let sid3 = loop {
        let v = recv(&mut s);
        if v["id"] == 29 {
            break v["result"]["sessionId"].as_str().unwrap().to_string();
        }
    };
    assert_eq!(error(&mut s, 30, &sid3, "IO.read", json!({"handle": h})), (INVALID, "Invalid stream handle".into()));
}

/// `beforeprint` и `afterprint`, `matchMedia('print')` во время и после печати; после печати —
/// экранная среда без лишних `resize`.
fn print_events(engine: &str) {
    let cdp = start(engine);
    let port = site();
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    navigate(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/events"));
    let (code, _) = error(&mut s, 9, &sid, "Page.printToPDF", json!({"scale": 5}));
    assert_eq!(code, INVALID);
    // Текст диапазонов разбирается до событий.
    for (i, r) in ["x", "3-2", "1,x"].into_iter().enumerate() {
        assert_eq!(error(&mut s, 20 + i as i64, &sid, "Page.printToPDF", json!({"pageRanges": r})).0, SERVER, "{r}");
    }
    print(&mut s, 11, &sid, json!({}));
    let eval = |s: &mut TcpStream, id: i64, e: &str| ok(s, id, &sid, "Runtime.evaluate", json!({"expression": e, "returnByValue": true, "awaitPromise": true})).1["result"]["value"].clone();
    let log = eval(&mut s, 12, "new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => r(log.join(',')))))");
    // Ошибка параметров — без событий; печать — `change` входа до `afterprint`, выхода после;
    // `innerWidth` прежний, медиа — по листу; `resize` нет.
    assert_eq!(log, "beforeprint:false,change:true:true:false,afterprint:false,change:false:true:true");
    assert_eq!(eval(&mut s, 13, "matchMedia('print').matches"), false);
}

/// Печать раскладывает по листу без полос окна (`documentElement.clientWidth` — вся область
/// 742 px), полоса `overflow: scroll` у div остаётся; медиа и `vw` — 741 (вниз от 741.33);
/// `innerWidth` прежний. После печати — экранные величины как до неё.
fn print_scrollbars(engine: &str) {
    let cdp = start(engine);
    let port = site();
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    navigate(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/bars"));
    print(&mut s, 11, &sid, json!({}));
    let eval = |s: &mut TcpStream, id: i64, e: &str| ok(s, id, &sid, "Runtime.evaluate", json!({"expression": e, "returnByValue": true})).1["result"]["value"].as_str().unwrap().to_string();
    let screen0 = eval(&mut s, 12, "screen0");
    let n: Vec<u32> = screen0.split(' ').map(|v| v.parse().unwrap()).collect();
    let (bar, inner) = (n[5], n[6]);
    assert!(bar > 0 && n[0] == inner - bar, "у профиля полосы занимают место: {screen0}");
    assert_eq!(eval(&mut s, 13, "during"), format!("742 741 741 {} {} {bar} {inner}", 742 - bar, 742 - bar));
    assert_eq!(eval(&mut s, 14, "snap()"), screen0);
}

/// Ошибка диапазона после раскладки (страниц меньше) возвращает прокрутку окна и контейнера, как и
/// удачная печать.
fn print_keeps_scroll(engine: &str) {
    let cdp = start(engine);
    let port = site();
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    navigate(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/long"));
    let eval = |s: &mut TcpStream, id: i64, e: &str| ok(s, id, &sid, "Runtime.evaluate", json!({"expression": e, "returnByValue": true, "awaitPromise": true})).1["result"]["value"].clone();
    let pos = "[scrollY, box.scrollTop].join()";
    let set = "document.body.insertAdjacentHTML('beforeend', '<div id=box style=\"height:50px;overflow:scroll\"><div style=\"height:900px\"></div></div>'); box.scrollTop = 70; scrollTo(0, 500);";
    assert_eq!(eval(&mut s, 11, &format!("{set} {pos}")), "500,70");
    assert_eq!(error(&mut s, 12, &sid, "Page.printToPDF", json!({"pageRanges": "99"})), (SERVER, "Page range exceeds page count".into()));
    assert_eq!(eval(&mut s, 13, pos), "500,70");
    print(&mut s, 14, &sid, json!({"pageRanges": "2"}));
    assert_eq!(eval(&mut s, 15, &format!("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => r({pos}))))")), "500,70");
}

/// Зависший слушатель печати прерывает сторож: PDF отдан, страница дальше исполняет код.
fn print_hung_listeners(engine: &str) {
    let cdp = start_with(engine, &["--script-timeout-ms", "500"]);
    let port = site();
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    for (i, what) in ["beforeprint", "afterprint", "change"].into_iter().enumerate() {
        let id = 10 * (i as i64 + 1);
        navigate(&mut s, id, &sid, &format!("http://127.0.0.1:{port}/hang/{what}"));
        assert_eq!(pages(&print(&mut s, id + 1, &sid, json!({}))), 1, "{what}");
        let (_, r) = ok(&mut s, id + 2, &sid, "Runtime.evaluate", json!({"expression": "[1 + 1, matchMedia('print').matches].join()"}));
        assert_eq!(r["result"]["value"], "2,false", "{what}");
    }
}

fn post(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) {
    send(s, json!({"id": id, "method": method, "params": params, "sessionId": sid}));
}

/// Сообщения до первого подходящего включительно.
fn until(s: &mut TcpStream, hit: impl Fn(&Value) -> bool) -> Vec<Value> {
    let mut got = Vec::new();
    loop {
        got.push(recv(s));
        if hit(&got[got.len() - 1]) {
            return got;
        }
    }
}

/// Ещё одна сессия цели.
fn attach(s: &mut TcpStream, id: i64, tid: &str) -> String {
    send(s, json!({"id": id, "method": "Target.attachToTarget", "params": {"targetId": tid, "flatten": true}}));
    until(s, |v| v["id"] == id).pop().unwrap()["result"]["sessionId"].as_str().unwrap().to_string()
}

/// Тексты `console.log` сессии по порядку.
fn logs<'a>(evs: &'a [Value], sid: &str) -> Vec<&'a str> {
    evs.iter().filter(|v| v["sessionId"] == sid && v["method"] == "Runtime.consoleAPICalled").map(|v| v["params"]["args"][0]["value"].as_str().unwrap()).collect()
}

/// Обещание, завершённое слушателем печати: его сообщение консоли и ответ `awaitPromise` — раньше ответа печати,
/// удачной и нет, и когда слушатель после этого завис. Chrome: события рендерера и итог `PrintWithParams` идут одним
/// каналом (`DevToolsAgent` и `PrintRenderFrame` — associated); итог отправлен до `afterprint`, но ответ ждёт ещё
/// сборки PDF (`PrintCompositeClient`).
fn print_settles_promise(engine: &str) {
    let cdp = start_with(engine, &["--script-timeout-ms", "500"]);
    let port = site();
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    ok(&mut s, 5, &sid, "Runtime.enable", json!({}));
    let whens = [
        ("beforeprint", "addEventListener('beforeprint', hit, {once: true})"),
        ("change", "matchMedia('print').addEventListener('change', hit, {once: true})"),
        ("afterprint", "addEventListener('afterprint', hit, {once: true})"),
    ];
    let mut id = 10;
    for (what, listen) in whens {
        for (hang, params) in [("", json!({})), ("", json!({"pageRanges": "99"})), ("for (;;) {}", json!({}))] {
            for round in 0..if hang.is_empty() { 5 } else { 1 } {
                id += 2;
                let body = format!("new Promise(r => {{ const hit = () => {{ console.log('{what}'); r('{what}'); {hang} }}; {listen} }})");
                post(&mut s, id, &sid, "Runtime.evaluate", json!({"expression": body, "awaitPromise": true, "returnByValue": true}));
                let (evs, r) = call(&mut s, id + 1, &sid, "Page.printToPDF", params.clone());
                let case = format!("{what} {params} {hang} {round}: {evs:?}");
                assert_eq!(r["error"].is_null(), params == json!({}), "{case}");
                let answer = evs.iter().position(|v| v["id"] == id).unwrap_or_else(|| panic!("нет ответа до печати: {case}"));
                assert_eq!(evs[answer]["result"]["result"]["value"], what, "{case}");
                assert_eq!(logs(&evs[..answer], &sid), [what], "{case}");
            }
        }
    }
}

/// Последняя сессия цели отсоединилась, пока печатала в поток: следующей сессии не достаётся ни он, ни прежние.
fn print_stream_detached(engine: &str) {
    let cdp = start(engine);
    let (port, arrived, release) = held_site();
    let mut s = connect(&cdp);
    let (tid, sid) = open(&mut s, port);
    let stream = json!({"transferMode": "ReturnAsStream"});
    let (_, r) = ok(&mut s, 10, &sid, "Page.printToPDF", stream.clone());
    let first: u64 = r["stream"].as_str().unwrap().parse().unwrap();
    ok(&mut s, 12, &sid, "Runtime.evaluate", json!({"expression": HOLD}));
    post(&mut s, 13, &sid, "Page.printToPDF", stream);
    arrived.recv().unwrap();
    // Отсоединение страницу не ждёт: ответ приходит, пока она держит печать.
    send(&mut s, json!({"id": 14, "method": "Target.detachFromTarget", "params": {"sessionId": sid}}));
    until(&mut s, |v| v["id"] == 14);
    release.send(()).unwrap();
    let next = attach(&mut s, 15, &tid);
    // Команда цели начинается после конца печати.
    ok(&mut s, 16, &next, "Runtime.evaluate", json!({"expression": "0"}));
    for (id, n) in [(17, first), (18, first + 1)] {
        assert_eq!(error(&mut s, id, &next, "IO.read", json!({"handle": n.to_string()})), (INVALID, "Invalid stream handle".into()), "{n}");
    }
}

/// Слушатель `beforeprint` с синхронным запросом, который держит сайт ([`held_site`]).
const HOLD: &str = "addEventListener('beforeprint', () => { console.log('before'); const x = new XMLHttpRequest(); x.open('GET', '/hold', false); x.send(); console.log('after') }, {once: true});\
    addEventListener('afterprint', () => console.log('end'), {once: true})";

/// `Runtime.enable` второй сессии посреди долгой команды первой: сначала контекст — один раз, — затем накопленные
/// сообщения, каждое по разу и по порядку в обеих сессиях (`V8RuntimeAgentImpl::enable`).
fn second_runtime(engine: &str, listen: &str, (method, params): (&str, Value), all: &[&str]) {
    let cdp = start(engine);
    let (port, arrived, release) = held_site();
    let mut s = connect(&cdp);
    let (tid, sid) = open(&mut s, port);
    ok(&mut s, 5, &sid, "Runtime.enable", json!({}));
    let sid2 = attach(&mut s, 6, &tid);
    ok(&mut s, 7, &sid, "Runtime.evaluate", json!({"expression": listen}));
    post(&mut s, 10, &sid, method, params);
    arrived.recv().unwrap();
    post(&mut s, 11, &sid2, "Runtime.enable", json!({}));
    // Соединение разбирает сообщения по порядку: ответ браузера — `Runtime.enable` уже принят.
    send(&mut s, json!({"id": 12, "method": "Browser.getVersion", "params": {}}));
    let mut got = until(&mut s, |v| v["id"] == 12);
    release.send(()).unwrap();
    let mut left = vec![10, 11];
    while !left.is_empty() {
        let v = recv(&mut s);
        if let Some(id) = v["id"].as_i64() {
            assert!(v["error"].is_null(), "{v}");
            left.retain(|&n| n != id);
        }
        got.push(v);
    }
    for (id, sid) in [(20, &sid), (21, &sid2), (22, &sid), (23, &sid2)] {
        got.extend(ok(&mut s, id, sid, "Runtime.evaluate", json!({"expression": "0"})).0);
    }
    assert_eq!((logs(&got, &sid), logs(&got, &sid2)), (all.to_vec(), all.to_vec()), "{got:?}");
    let place = |method: &str| -> Vec<usize> { got.iter().enumerate().filter(|(_, v)| v["sessionId"] == sid2.as_str() && v["method"] == method).map(|(i, _)| i).collect() };
    let (contexts, messages) = (place("Runtime.executionContextCreated"), place("Runtime.consoleAPICalled"));
    assert_eq!(contexts.len(), 1, "{got:?}");
    assert!(contexts[0] < messages[0], "контекст — раньше накопленных сообщений: {got:?}");
}

fn print_second_runtime(engine: &str) {
    second_runtime(engine, HOLD, ("Page.printToPDF", json!({})), &["before", "after", "end"]);
}

fn evaluate_second_runtime(engine: &str) {
    let body = "console.log('before'); const x = new XMLHttpRequest(); x.open('GET', '/hold', false); x.send(); console.log('after')";
    second_runtime(engine, "0", ("Runtime.evaluate", json!({"expression": body})), &["before", "after"]);
}

/// `location.href` в `beforeprint`: запрос навигации объявлен раньше ответа (`FrameLoader::StartNavigation` шлёт
/// `frameRequestedNavigation` сразу), печатается прежний документ — печать идёт той же задачей, — затем открывается
/// новый. Порядок фиксации нового документа и ответа Chrome не задаёт (сборка PDF в другом процессе).
fn print_navigates(engine: &str) {
    let cdp = start(engine);
    let port = site();
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    ok(&mut s, 10, &sid, "Runtime.evaluate", json!({"expression": "addEventListener('beforeprint', () => { location.href = '/next' }, {once: true}); 0"}));
    let (mut got, r) = ok(&mut s, 11, &sid, "Page.printToPDF", json!({}));
    let asked: Vec<&Value> = got.iter().filter(|v| v["method"] == "Page.frameRequestedNavigation").collect();
    assert_eq!(asked.len(), 1, "{got:?}");
    assert_eq!(asked[0]["params"]["url"], format!("http://127.0.0.1:{port}/next"));
    assert_eq!(asked[0]["params"]["reason"], "scriptInitiated");
    assert!(has(&b64(r["data"].as_str().unwrap()), "/Title (Doc)"), "печатается прежний документ");
    if !got.iter().any(|v| v["method"] == "Page.frameStoppedLoading") {
        got.extend(until(&mut s, |v| v["method"] == "Page.frameStoppedLoading"));
    }
    let opened: Vec<&Value> = got.iter().filter(|v| v["method"] == "Page.frameNavigated").map(|v| &v["params"]["frame"]["url"]).collect();
    assert_eq!(opened, [&json!(format!("http://127.0.0.1:{port}/next"))], "{got:?}");
    assert!(has(&print(&mut s, 12, &sid, json!({})), "/Title (Next)"));
}

/// `alert()` в `beforeprint` держит печать до ответа клиента (`LocalDOMWindow::alert` печать не проверяет).
#[test]
fn print_alert_thread() {
    let cdp = start("thread");
    let port = site();
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    ok(&mut s, 5, &sid, "Runtime.enable", json!({}));
    ok(&mut s, 10, &sid, "Runtime.evaluate", json!({"expression": "addEventListener('beforeprint', () => { alert('wait'); console.log('closed') }, {once: true})"}));
    post(&mut s, 11, &sid, "Page.printToPDF", json!({}));
    let got = until(&mut s, |v| v["method"] == "Page.javascriptDialogOpening" || v["id"] == 11);
    let open = &got[got.len() - 1]["params"];
    assert_eq!((&open["type"], &open["message"]), (&json!("alert"), &json!("wait")), "{got:?}");
    post(&mut s, 12, &sid, "Page.handleJavaScriptDialog", json!({"accept": true}));
    let got = until(&mut s, |v| v["id"] == 11);
    assert!(got.iter().any(|v| v["id"] == 12 && v["error"].is_null()), "{got:?}");
    assert!(got.iter().any(|v| v["method"] == "Page.javascriptDialogClosed"), "{got:?}");
    assert_eq!(logs(&got, &sid), ["closed"], "{got:?}");
    assert!(b64(got[got.len() - 1]["result"]["data"].as_str().unwrap()).starts_with(b"%PDF-1."));
}

macro_rules! both_engines {
    ($($name:ident),* $(,)?) => {
        mod thread {
            $(#[test] fn $name() { super::$name("thread") })*
        }
        mod process {
            $(#[test] fn $name() { super::$name("process") })*
        }
    };
}

both_engines!(print_sheets_ranges_errors, print_too_many_sheets, print_stream, print_events, print_scrollbars, print_keeps_scroll, print_hung_listeners, print_settles_promise, print_stream_detached, print_second_runtime, evaluate_second_runtime, print_navigates);
