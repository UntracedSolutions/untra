//! `untra cdp`: `Emulation.setTimezoneOverride` как у Chrome 157 (`inspector_emulation_agent.cc:1068-1099`,
//! `timezone_controller.cc`): действует сразу, на кадры и воркеры страницы, переживает навигацию, снимается владельцем; соседняя
//! страница его не видит. Значения Date и Intl — из ожиданий `web_tests/**/inspector-protocol/emulation`. Оба режима: поток и
//! процесс-движок.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use serde_json::{Value, json};

use super::cdp_runtime_preview::{Cdp, call, call_raw, connect, recv, send, start};

const PAGE: &str = "<!DOCTYPE html><title>page</title><iframe id=f src=/frame></iframe><script>var w = new Worker('/w.js')</script>";
const FRAME: &str = "<!DOCTYPE html><title>frame</title><p>x";
const WORKER: &str = "onmessage = e => postMessage(eval(e.data))";

/// Date, Intl без пояса и готовый форматтер изолята на миг 2019-05-09T21:25:22Z.
const ZONE: &str = "(() => { const d = new Date(1557437122406); return [d.getTimezoneOffset(), d.getHours(), \
    Intl.DateTimeFormat().resolvedOptions().timeZone, d.toLocaleTimeString('en-GB')].join('|') })()";
const TOKYO: &str = "-540|6|Asia/Tokyo|06:25:22";
const JAMAICA: &str = "300|16|America/Jamaica|16:25:22";
const HONOLULU: &str = "600|11|Pacific/Honolulu|11:25:22";

const TZ: &str = "Emulation.setTimezoneOverride";

fn site() -> String {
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
                let head = String::from_utf8_lossy(&data).to_string();
                let (status, kind, body) = match head.split(' ').nth(1).unwrap_or("/") {
                    "/" | "/other" => ("200 OK", "text/html", PAGE),
                    "/frame" => ("200 OK", "text/html", FRAME),
                    "/w.js" => ("200 OK", "text/javascript", WORKER),
                    _ => ("404 Not Found", "text/plain", ""),
                };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

struct Client {
    s: TcpStream,
    id: i64,
}

impl Client {
    fn new(cdp: &Cdp) -> Client {
        Client { s: connect(cdp), id: 0 }
    }

    /// Команда сессии браузера.
    fn browser(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        send(&mut self.s, json!({"id": self.id, "method": method, "params": params}));
        loop {
            let v = recv(&mut self.s);
            if v["id"] == self.id {
                assert!(v["error"].is_null(), "{method}: {v}");
                break v["result"].clone();
            }
        }
    }

    /// Вкладка: цель и её первая сессия.
    fn page(&mut self) -> (String, String) {
        let r = self.browser("Target.createTarget", json!({"url": "about:blank"}));
        let target = r["targetId"].as_str().unwrap().to_string();
        let sid = self.attach(&target);
        (target, sid)
    }

    fn attach(&mut self, target: &str) -> String {
        let r = self.browser("Target.attachToTarget", json!({"targetId": target, "flatten": true}));
        r["sessionId"].as_str().unwrap().to_string()
    }

    fn detach(&mut self, sid: &str) {
        self.browser("Target.detachFromTarget", json!({"sessionId": sid}));
    }

    /// Навигация до конца загрузки главного кадра: событие ребёнка приходит раньше и ничего не значит.
    fn goto(&mut self, sid: &str, url: &str) {
        self.ok(sid, "Page.enable", json!({}));
        self.id += 1;
        let (events, r) = call(&mut self.s, self.id, sid, "Page.navigate", json!({"url": url}));
        assert!(r["result"]["errorText"].is_null(), "{r}");
        let stopped = |v: &Value| v["method"] == "Page.frameStoppedLoading" && v["params"]["frameId"] == r["result"]["frameId"];
        if !events.iter().any(stopped) {
            while !stopped(&recv(&mut self.s)) {}
        }
    }

    fn ok(&mut self, sid: &str, method: &str, params: Value) {
        self.id += 1;
        let (_, r) = call(&mut self.s, self.id, sid, method, params);
        assert_eq!(r["result"], json!({}), "{method}: {r}");
    }

    /// Код и текст отказа.
    fn refused(&mut self, sid: &str, method: &str, params: Value) -> (i64, String) {
        self.id += 1;
        let (_, r) = call_raw(&mut self.s, self.id, sid, method, params);
        let e = &r["error"];
        assert!(e.is_object(), "{method}: {r}");
        (e["code"].as_i64().unwrap(), e["message"].as_str().unwrap().to_string())
    }

    fn eval(&mut self, sid: &str, expr: &str) -> String {
        self.id += 1;
        let (_, r) = call(&mut self.s, self.id, sid, "Runtime.evaluate", json!({"expression": expr, "returnByValue": true, "awaitPromise": true}));
        r["result"]["result"]["value"].as_str().unwrap_or_else(|| panic!("{expr}: {r}")).to_string()
    }

    fn frame(&mut self, sid: &str, probe: &str) -> String {
        self.eval(sid, &format!("f.contentWindow.eval({})", json!(probe)))
    }

    /// Воркер, созданный страницей при загрузке. Уведомление приходит ему задачей, поэтому ответ ждут до секунды.
    fn running_worker(&mut self, sid: &str, probe: &str, want: &str) -> String {
        let expr = format!(
            "(async () => {{ for (let i = 0; ; i++) {{ \
             const r = await new Promise(d => {{ w.onmessage = e => d(e.data); w.postMessage({}) }}); \
             if (r === {} || i === 50) return r; await new Promise(d => setTimeout(d, 20)) }} }})()",
            json!(probe),
            json!(want)
        );
        self.eval(sid, &expr)
    }

    /// Воркер, созданный сейчас: значение верно с первой задачи.
    fn new_worker(&mut self, sid: &str, probe: &str) -> String {
        let expr = format!(
            "new Promise(d => {{ const n = new Worker('/w.js'); n.onmessage = e => {{ n.terminate(); d(e.data) }}; n.postMessage({}) }})",
            json!(probe)
        );
        self.eval(sid, &expr)
    }
}

fn zone(id: &str) -> Value {
    json!({"timezoneId": id})
}

fn timezone_applies_to_open_documents(engine: &str) {
    let (cdp, url) = (start(engine), site());
    let mut c = Client::new(&cdp);
    let (_, sid) = c.page();
    c.goto(&sid, &url);
    let own = c.eval(&sid, ZONE);
    assert_eq!(c.frame(&sid, ZONE), own);
    for (id, want) in [("Asia/Tokyo", TOKYO), ("America/Jamaica", JAMAICA)] {
        c.ok(&sid, TZ, zone(id));
        assert_eq!(c.eval(&sid, ZONE), want);
        assert_eq!(c.frame(&sid, ZONE), want);
    }
    c.goto(&sid, &format!("{url}/other"));
    assert_eq!(c.eval(&sid, ZONE), JAMAICA);
    assert_eq!(c.frame(&sid, ZONE), JAMAICA);
    // Другой источник: `Restore` агента возвращает переопределение.
    c.goto(&sid, &site());
    assert_eq!(c.eval(&sid, ZONE), JAMAICA);
    c.ok(&sid, TZ, zone(""));
    assert_eq!(c.eval(&sid, ZONE), own);
    assert_eq!(c.frame(&sid, ZONE), own);
}

fn override_reaches_workers(engine: &str, method: &str, (set, unset): (Value, Value), probe: &str, want: &str) {
    let (cdp, url) = (start(engine), site());
    let mut c = Client::new(&cdp);
    let (_, sid) = c.page();
    c.goto(&sid, &url);
    let own = c.eval(&sid, probe);
    assert_eq!(c.running_worker(&sid, probe, &own), own);
    c.ok(&sid, method, set);
    assert_eq!(c.running_worker(&sid, probe, want), want);
    assert_eq!(c.new_worker(&sid, probe), want);
    c.ok(&sid, method, unset);
    assert_eq!(c.running_worker(&sid, probe, &own), own);
    assert_eq!(c.new_worker(&sid, probe), own);
}

fn timezone_reaches_workers(engine: &str) {
    override_reaches_workers(engine, TZ, (zone("Asia/Tokyo"), zone("")), ZONE, TOKYO);
}

/// У Chrome страницы живут в разных процессах: переопределение одной не видно другой, даже если та ещё не читала пояс.
fn other_pages_keep_their_own(engine: &str, method: &str, probe: &str, unset: Value, first: (Value, &str), second: (Value, &str)) {
    let cdp = start(engine);
    let mut c = Client::new(&cdp);
    let ((_, a), (_, b), (_, fresh)) = (c.page(), c.page(), c.page());
    let own = c.eval(&b, probe);
    c.ok(&a, method, first.0);
    assert_eq!(c.eval(&a, probe), first.1);
    let (_, later) = c.page();
    for sid in [&b, &fresh, &later] {
        assert_eq!(c.eval(sid, probe), own);
    }
    c.ok(&b, method, second.0);
    assert_eq!(c.eval(&a, probe), first.1);
    assert_eq!(c.eval(&b, probe), second.1);
    c.ok(&a, method, unset);
    assert_eq!(c.eval(&a, probe), own);
    assert_eq!(c.eval(&b, probe), second.1);
}

fn other_pages_keep_their_timezone(engine: &str) {
    other_pages_keep_their_own(engine, TZ, ZONE, zone(""), (zone("Asia/Tokyo"), TOKYO), (zone("Pacific/Honolulu"), HONOLULU));
}

fn timezone_refusals(engine: &str) {
    let cdp = start(engine);
    let mut c = Client::new(&cdp);
    let (target, a) = c.page();
    let b = c.attach(&target);
    let own = c.eval(&a, ZONE);
    assert_eq!(c.refused(&a, TZ, json!({})).0, -32602);
    assert_eq!(c.refused(&a, TZ, zone("Foo/Bar")), (-32602, "Invalid timezone id".to_string()));
    assert_eq!(c.eval(&a, ZONE), own);
    c.ok(&a, TZ, zone("Asia/Tokyo"));
    // `TimeZoneOverride::change` ответа об ошибке не даёт: остаётся прежний пояс.
    c.ok(&a, TZ, zone("Foo/Bar"));
    assert_eq!(c.eval(&a, ZONE), TOKYO);
    assert_eq!(c.refused(&b, TZ, zone("America/Jamaica")), (-32000, "Timezone override is already in effect".to_string()));
    // Тот же пояс второй сессии — успех, но владельцем она не становится.
    c.ok(&b, TZ, zone("Asia/Tokyo"));
    c.ok(&b, TZ, zone(""));
    assert_eq!(c.eval(&b, ZONE), TOKYO);
    c.ok(&a, TZ, zone(""));
    assert_eq!(c.eval(&b, ZONE), own);
    c.ok(&b, TZ, zone("America/Jamaica"));
    assert_eq!(c.eval(&a, ZONE), JAMAICA);
}

/// Псевдоним своего пояса действующий ID не меняет (`ChangeTimeZoneOverride`, `CanonicalEquals`): вторую сессию сверяют с
/// первым ID.
fn timezone_alias_keeps_the_first_id(engine: &str) {
    let cdp = start(engine);
    let mut c = Client::new(&cdp);
    let (target, a) = c.page();
    let b = c.attach(&target);
    c.ok(&a, TZ, zone("Asia/Calcutta"));
    c.ok(&a, TZ, zone("Asia/Kolkata"));
    c.ok(&b, TZ, zone("Asia/Calcutta"));
    assert_eq!(c.refused(&b, TZ, zone("Asia/Kolkata")), (-32000, "Timezone override is already in effect".to_string()));
    c.ok(&a, TZ, zone("Asia/Tokyo"));
    c.ok(&b, TZ, zone("Asia/Tokyo"));
    assert_eq!(c.refused(&b, TZ, zone("Asia/Calcutta")).0, -32000);
    assert_eq!(c.eval(&a, ZONE), TOKYO);
}

/// `InspectorEmulationAgent::disable`: уходящая сессия снимает только своё.
fn detach_takes_its_override(engine: &str, method: &str, probe: &str, first: (Value, &str), second: (Value, &str)) {
    let cdp = start(engine);
    let mut c = Client::new(&cdp);
    let (target, a) = c.page();
    let (b, last) = (c.attach(&target), c.attach(&target));
    let own = c.eval(&last, probe);
    c.ok(&a, method, first.0);
    c.detach(&b);
    assert_eq!(c.eval(&last, probe), first.1);
    c.detach(&a);
    assert_eq!(c.eval(&last, probe), own);
    c.ok(&last, method, second.0);
    assert_eq!(c.eval(&last, probe), second.1);
}

fn detach_takes_its_timezone(engine: &str) {
    detach_takes_its_override(engine, TZ, ZONE, (zone("Asia/Tokyo"), TOKYO), (zone("America/Jamaica"), JAMAICA));
}

macro_rules! both {
    ($($name:ident),* $(,)?) => {
        mod thread {
            $(#[test] fn $name() { super::$name("thread") })*
        }
        #[cfg(unix)]
        mod process {
            $(#[test] fn $name() { super::$name("process") })*
        }
    };
}

both!(
    timezone_applies_to_open_documents,
    timezone_reaches_workers,
    other_pages_keep_their_timezone,
    timezone_refusals,
    timezone_alias_keeps_the_first_id,
    detach_takes_its_timezone,
);
