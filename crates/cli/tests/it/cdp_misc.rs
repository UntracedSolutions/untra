//! `untra cdp`: малые команды начала сессии клиентов (`cdpmisc.rs`, `Target.activateTarget`, `Page.close`): последовательности
//! инициализации Puppeteer (`CdpPage#initialize`) и Playwright (`CRPage.initialize`, `CRBrowserContext`) проходят без ошибок
//! протокола; ответы и тексты ошибок — как у Chromium 157. Оба режима: поток и процесс-движок.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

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

/// Сообщение ошибки команды.
fn err(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> String {
    let (_, r) = call(s, id, sid, method, params);
    // Ошибки параметров несут текст в `data` (`CdpError::invalid_params`), прочие — в `message`.
    r["error"]["data"].as_str().or(r["error"]["message"].as_str()).unwrap_or_else(|| panic!("{method}: нет ошибки: {r}")).to_string()
}

/// Вкладка в контексте (если задан) и присоединённая сессия.
fn open(s: &mut TcpStream, ctx: Option<&str>) -> (String, String) {
    let mut params = json!({"url": "about:blank"});
    if let Some(c) = ctx {
        params["browserContextId"] = json!(c);
    }
    send(s, json!({"id": 1, "method": "Target.createTarget", "params": params}));
    let tid = loop {
        let v = recv(s);
        if v["id"] == 1 {
            break v["result"]["targetId"].as_str().unwrap_or_else(|| panic!("{v}")).to_string();
        }
    };
    send(s, json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": tid, "flatten": true}}));
    let sid = loop {
        let v = recv(s);
        if v["id"] == 2 {
            break v["result"]["sessionId"].as_str().unwrap().to_string();
        }
    };
    (tid, sid)
}

/// Последовательность `CdpPage#initialize` Puppeteer: общие вызовы `Promise.all`, затем `Runtime.runIfWaitingForDebugger`.
fn puppeteer_init(engine: &str) {
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, None);
    let calls: [(&str, Value); 12] = [
        ("Page.enable", json!({})),
        ("Performance.enable", json!({})),
        ("Log.enable", json!({})),
        ("Network.enable", json!({})),
        ("Runtime.enable", json!({})),
        ("Page.getFrameTree", json!({})),
        ("Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true})),
        ("Page.setLifecycleEventsEnabled", json!({"enabled": true})),
        ("Network.setBypassServiceWorker", json!({"bypass": false})),
        ("Emulation.setEmitTouchEventsForMouse", json!({"enabled": false})),
        ("Audits.enable", json!({})),
        ("Runtime.runIfWaitingForDebugger", json!({})),
    ];
    for (i, (m, p)) in calls.into_iter().enumerate() {
        ok(&mut s, 10 + i as i64, &sid, m, p);
    }
    // `Audits`: включение и выключение повторяются без ошибки.
    for (id, m) in [(26, "Audits.enable"), (27, "Audits.disable"), (28, "Audits.disable")] {
        assert_eq!(ok(&mut s, id, &sid, m, json!({})).1, json!({}));
    }
    // Тот же домен времени — успех, другой — ошибка Chromium; после `disable` — снова можно.
    ok(&mut s, 30, &sid, "Performance.enable", json!({"timeDomain": "timeTicks"}));
    assert_eq!(err(&mut s, 31, &sid, "Performance.enable", json!({"timeDomain": "threadTicks"})), "Cannot change time domain while performance metrics collection is enabled.");
    // При включённом домене имя не проверяется, только сверяется (`inspector_performance_agent.cc:86-91`).
    assert_eq!(err(&mut s, 29, &sid, "Performance.enable", json!({"timeDomain": "wall"})), "Cannot change time domain while performance metrics collection is enabled.");
    ok(&mut s, 32, &sid, "Performance.disable", json!({}));
    ok(&mut s, 33, &sid, "Performance.enable", json!({"timeDomain": "threadTicks"}));
    ok(&mut s, 34, &sid, "Performance.disable", json!({}));
    assert_eq!(err(&mut s, 35, &sid, "Performance.enable", json!({"timeDomain": "wall"})), "Invalid time domain specification.");
    ok(&mut s, 36, &sid, "Page.bringToFront", json!({}));
    ok(&mut s, 37, &sid, "Page.stopLoading", json!({}));
    // Очистки кэша у клиента сети нет (заявка `Client::clear_cache`): явная ошибка, не успех.
    assert!(err(&mut s, 38, &sid, "Network.clearBrowserCache", json!({})).contains("not supported"));
}

/// `Performance.getMetrics`: имена по порядку ответа и значения.
fn metrics(s: &mut TcpStream, id: i64, sid: &str) -> Vec<(String, f64)> {
    let (_, r) = ok(s, id, sid, "Performance.getMetrics", json!({}));
    r["metrics"].as_array().unwrap_or_else(|| panic!("{r}")).iter().map(|m| (m["name"].as_str().unwrap().to_string(), m["value"].as_f64().unwrap())).collect()
}

fn metric(m: &[(String, f64)], name: &str) -> f64 {
    m.iter().find(|(n, _)| n == name).unwrap_or_else(|| panic!("{name}: {m:?}")).1
}

fn names(m: &[(String, f64)]) -> Vec<&str> {
    m.iter().map(|(n, _)| n.as_str()).collect()
}

/// `n` раскладок, вынужденных чтением геометрии после правки.
fn force_layouts(s: &mut TcpStream, id: i64, sid: &str, n: u32) {
    let e = format!("for (let i = 0; i < {n}; i++) {{ document.body.append(document.createElement('p')); document.body.offsetHeight }}");
    let (_, r) = ok(s, id, sid, "Runtime.evaluate", json!({"expression": e}));
    assert!(r["exceptionDetails"].is_null(), "{r}");
}

/// Вторая сессия вкладки.
fn attach(s: &mut TcpStream, id: i64, tid: &str) -> String {
    ok_root(s, id, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}))["sessionId"].as_str().unwrap().to_string()
}

/// `Performance.getMetrics` (`inspector_performance_agent.cc:178-276`): без `enable` — пустой список; порядок имён; значения
/// меняются от действий страницы; времена — по часам `timestamp` событий.
fn performance_metrics(engine: &str) {
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, None);
    assert!(metrics(&mut s, 10, &sid).is_empty());
    ok(&mut s, 11, &sid, "Performance.enable", json!({}));
    // Документ без запроса: начала навигации у движка нет.
    assert_eq!(names(&metrics(&mut s, 12, &sid)), ["Timestamp", "LayoutCount", "JSHeapUsedSize", "JSHeapTotalSize"]);
    ok(&mut s, 13, &sid, "Page.enable", json!({}));
    let asked = metric(&metrics(&mut s, 14, &sid), "Timestamp");
    let (mut evs, r) = ok(&mut s, 15, &sid, "Page.navigate", json!({"url": "data:text/html,<!DOCTYPE html><body><p>a</p></body>"}));
    assert!(r["errorText"].is_null(), "{r}");
    let load = loop {
        if let Some(e) = evs.iter().find(|e| e["method"] == "Page.loadEventFired") {
            break e["params"]["timestamp"].as_f64().unwrap();
        }
        evs.push(recv(&mut s));
    };
    let a = metrics(&mut s, 16, &sid);
    assert_eq!(names(&a), ["Timestamp", "LayoutCount", "JSHeapUsedSize", "JSHeapTotalSize", "NavigationStart"]);
    let times = [asked, metric(&a, "NavigationStart"), load, metric(&a, "Timestamp")];
    assert!(times.is_sorted(), "{times:?}");
    force_layouts(&mut s, 17, &sid, 50);
    let b = metrics(&mut s, 18, &sid);
    assert!(metric(&b, "LayoutCount") >= metric(&a, "LayoutCount") + 50.0, "{a:?} {b:?}");
    // Чтение геометрии без правок раскладку не повторяет.
    ok(&mut s, 19, &sid, "Runtime.evaluate", json!({"expression": "for (let i = 0; i < 100; i++) document.body.offsetHeight"}));
    let c = metrics(&mut s, 20, &sid);
    assert!(metric(&c, "LayoutCount") < metric(&b, "LayoutCount") + 50.0, "{b:?} {c:?}");
    ok(&mut s, 21, &sid, "Runtime.evaluate", json!({"expression": "window.keep = Array.from({length: 300000}, (_, i) => ({i})); 0"}));
    let d = metrics(&mut s, 22, &sid);
    assert!(metric(&d, "JSHeapUsedSize") > metric(&c, "JSHeapUsedSize") + 2e6, "{c:?} {d:?}");
    for m in [&a, &b, &c, &d] {
        assert!(metric(m, "JSHeapUsedSize") > 0.0 && metric(m, "JSHeapUsedSize") <= metric(m, "JSHeapTotalSize"), "{m:?}");
    }
    assert!(metric(&d, "Timestamp") > metric(&a, "Timestamp"));
    assert_eq!(metric(&d, "NavigationStart"), metric(&a, "NavigationStart"));
}

/// `LayoutCount` — счёт сессии за время, пока домен включён: выключение его не обнуляет (`InnerEnable` сбрасывает только
/// начала замеров), сделанное при выключенном в него не входит, у другой сессии счёт свой.
fn performance_layout_count_is_per_session(engine: &str) {
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (tid, sid) = open(&mut s, None);
    ok(&mut s, 10, &sid, "Performance.enable", json!({}));
    force_layouts(&mut s, 11, &sid, 50);
    // Повторное включение счёт не начинает заново.
    ok(&mut s, 12, &sid, "Performance.enable", json!({}));
    let a = metric(&metrics(&mut s, 13, &sid), "LayoutCount");
    assert!(a >= 50.0, "{a}");
    let other = attach(&mut s, 14, &tid);
    assert!(metrics(&mut s, 15, &other).is_empty());
    ok(&mut s, 16, &other, "Performance.enable", json!({}));
    let b = metric(&metrics(&mut s, 17, &other), "LayoutCount");
    assert!(b < 50.0, "{b}");
    ok(&mut s, 18, &sid, "Performance.disable", json!({}));
    assert!(metrics(&mut s, 19, &sid).is_empty());
    force_layouts(&mut s, 20, &sid, 200);
    ok(&mut s, 21, &sid, "Performance.enable", json!({"timeDomain": "threadTicks"}));
    let c = metric(&metrics(&mut s, 22, &sid), "LayoutCount");
    assert!(c >= a && c < a + 200.0, "{a} {c}");
    let d = metric(&metrics(&mut s, 23, &other), "LayoutCount");
    assert!(d >= b + 200.0, "{b} {d}");
}

/// Последовательность `CRPage.initialize` Playwright с параметрами контекста (`bypassCSP`, `ignoreHTTPSErrors`, `hasTouch`,
/// `permissions`, шрифты headless, `route`) на созданном контексте.
fn playwright_context(engine: &str) {
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let r = ok_root(&mut s, 1, "Target.createBrowserContext", json!({"disposeOnDetach": true}));
    let ctx = r["browserContextId"].as_str().unwrap().to_string();
    // `doGrantPermissions`: Browser.grantPermissions с `browserContextId`.
    ok_root(&mut s, 3, "Browser.grantPermissions", json!({"origin": "https://example.com", "browserContextId": ctx, "permissions": ["geolocation", "notifications"]}));
    ok_root(&mut s, 4, "Browser.setPermission", json!({"permission": {"name": "midi", "sysex": true}, "setting": "granted", "origin": "https://example.com/p", "browserContextId": ctx}));
    ok_root(&mut s, 5, "Browser.grantPermissions", json!({"permissions": ["clipboardReadWrite"], "browserContextId": ctx}));
    ok_root(&mut s, 6, "Browser.resetPermissions", json!({"browserContextId": ctx}));
    let (_, sid) = open(&mut s, Some(&ctx));
    let fonts = json!({"standard": "Times New Roman", "fixed": "Consolas", "serif": "Times New Roman", "sansSerif": "Arial", "cursive": "Comic Sans MS", "fantasy": "Impact", "math": "Cambria Math"});
    let calls: [(&str, Value); 17] = [
        ("Page.enable", json!({})),
        ("Page.getFrameTree", json!({})),
        ("Log.enable", json!({})),
        ("Page.setLifecycleEventsEnabled", json!({"enabled": true})),
        ("Runtime.enable", json!({})),
        ("Page.addScriptToEvaluateOnNewDocument", json!({"source": "", "worldName": "__playwright_utility_world__"})),
        ("Network.enable", json!({})),
        ("Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true})),
        ("Emulation.setFocusEmulationEnabled", json!({"enabled": true})),
        ("Page.setBypassCSP", json!({"enabled": false})),
        ("Security.setIgnoreCertificateErrors", json!({"ignore": false})),
        ("Emulation.setTouchEmulationEnabled", json!({"enabled": false, "maxTouchPoints": 1})),
        ("Page.setFontFamilies", json!({"fontFamilies": fonts})),
        ("Emulation.setGeolocationOverride", json!({})),
        ("Emulation.setEmulatedMedia", json!({"media": "", "features": []})),
        ("Page.setInterceptFileChooserDialog", json!({"enabled": false})),
        ("Network.emulateNetworkConditions", json!({"offline": false, "latency": 0, "downloadThroughput": -1, "uploadThroughput": -1})),
    ];
    for (i, (m, p)) in calls.into_iter().enumerate() {
        ok(&mut s, 20 + i as i64, &sid, m, p);
    }
    // Значения `true` без проводки в загрузчик — явная ошибка протокола; `false` — успех.
    assert!(err(&mut s, 50, &sid, "Page.setBypassCSP", json!({"enabled": true})).contains("not supported"));
    assert!(err(&mut s, 51, &sid, "Security.setIgnoreCertificateErrors", json!({"ignore": true})).contains("not supported"));
    ok(&mut s, 52, &sid, "Security.setIgnoreCertificateErrors", json!({"ignore": false}));
    // Шрифты задаются один раз за сессию.
    assert_eq!(err(&mut s, 53, &sid, "Page.setFontFamilies", json!({"fontFamilies": fonts})), "Font families can only be set once");
    // Невозможное честно отклоняется.
    assert!(err(&mut s, 54, &sid, "Network.emulateNetworkConditions", json!({"offline": true, "latency": 0, "downloadThroughput": -1, "uploadThroughput": -1})).contains("not supported"));
    ok(&mut s, 55, &sid, "Page.setInterceptFileChooserDialog", json!({"enabled": true}));
    assert!(err(&mut s, 56, &sid, "Emulation.setCPUThrottlingRate", json!({"rate": 4})).contains("not supported"));
    ok(&mut s, 57, &sid, "Emulation.setCPUThrottlingRate", json!({"rate": 1}));
    // Параметры проверяются.
    assert!(err(&mut s, 58, &sid, "Page.setBypassCSP", json!({})).contains("enabled"));
    assert!(err(&mut s, 59, &sid, "Security.setIgnoreCertificateErrors", json!({"ignore": "yes"})).contains("ignore"));
    assert_eq!(err(&mut s, 60, &sid, "Emulation.setVisibleSize", json!({"width": -1, "height": 5})), "Width and height must be non-negative");
    ok(&mut s, 61, &sid, "Emulation.setVisibleSize", json!({"width": 800, "height": 600}));
    ok(&mut s, 62, &sid, "Emulation.setIdleOverride", json!({"isUserActive": false, "isScreenUnlocked": true}));
    ok(&mut s, 63, &sid, "Emulation.clearIdleOverride", json!({}));
    ok(&mut s, 64, &sid, "Emulation.setEmitTouchEventsForMouse", json!({"enabled": true, "configuration": "mobile"}));
    assert!(err(&mut s, 65, &sid, "Emulation.setEmitTouchEventsForMouse", json!({"enabled": true, "configuration": "tablet"})).contains("configuration"));
    ok(&mut s, 66, &sid, "Network.setBypassServiceWorker", json!({"bypass": true}));
}

/// `Browser.grantPermissions`/`setPermission`/`resetPermissions`: проверки `BrowserHandler`.
fn permissions_checks(engine: &str) {
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let ok_ = |s: &mut TcpStream, id: i64, m: &str, p: Value| ok_root(s, id, m, p);
    ok_(&mut s, 1, "Browser.grantPermissions", json!({"permissions": ["geolocation"]}));
    ok_(&mut s, 2, "Browser.grantPermissions", json!({"permissions": [], "origin": "http://localhost:8080"}));
    ok_(&mut s, 3, "Browser.setPermission", json!({"permission": {"name": "notifications"}, "setting": "denied"}));
    ok_(&mut s, 4, "Browser.setPermission", json!({"permission": {"name": "camera", "panTiltZoom": true}, "setting": "prompt", "origin": "https://a.example", "embeddedOrigin": "https://b.example"}));
    ok_(&mut s, 5, "Browser.resetPermissions", json!({}));
    let e = |s: &mut TcpStream, id: i64, m: &str, p: Value| {
        send(s, json!({"id": id, "method": m, "params": p}));
        loop {
            let v = recv(s);
            if v["id"] == id {
                return v["error"].clone();
            }
        }
    };
    let msg = |v: &Value| v["data"].as_str().unwrap_or(v["message"].as_str().unwrap_or("")).to_string();
    assert_eq!(msg(&e(&mut s, 10, "Browser.grantPermissions", json!({"permissions": ["geolocation"], "origin": "about:blank"}))), "Permission can't be granted to opaque origins.");
    assert_eq!(msg(&e(&mut s, 11, "Browser.grantPermissions", json!({"permissions": ["telepathy"]}))), "Unknown permission type: telepathy");
    assert!(msg(&e(&mut s, 12, "Browser.grantPermissions", json!({"permissions": ["geolocation"], "browserContextId": "NOPE"}))).contains("Failed to find browser context for id NOPE"));
    assert_eq!(msg(&e(&mut s, 13, "Browser.setPermission", json!({"permission": {"name": "push"}, "setting": "granted"}))), "Push Permission without userVisibleOnly:true isn't supported");
    assert_eq!(msg(&e(&mut s, 14, "Browser.setPermission", json!({"permission": {"name": "geolocation"}, "setting": "maybe"}))), "Unknown permission setting: maybe");
    assert_eq!(msg(&e(&mut s, 15, "Browser.setPermission", json!({"permission": {"name": "bogus"}, "setting": "granted"}))), "Invalid PermissionDescriptor name: bogus");
    assert!(msg(&e(&mut s, 16, "Browser.resetPermissions", json!({"browserContextId": "NOPE"}))).contains("Failed to find browser context"));
    assert!(!e(&mut s, 17, "Browser.grantPermissions", json!({})).is_null());
}

/// `Target.activateTarget` и `Page.close`: цель исчезает, сессия отсоединяется.
fn activate_and_close(engine: &str) {
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (tid, sid) = open(&mut s, None);
    ok_root(&mut s, 10, "Target.activateTarget", json!({"targetId": tid}));
    send(&mut s, json!({"id": 11, "method": "Target.activateTarget", "params": {"targetId": "FFFF"}}));
    let v = loop {
        let v = recv(&mut s);
        if v["id"] == 11 {
            break v;
        }
    };
    assert_eq!(v["error"]["code"], -32602, "{v}");
    assert_eq!(v["error"]["data"], "No target with given id found", "{v}");
    ok(&mut s, 12, &sid, "Page.enable", json!({}));
    let (evs, r) = ok(&mut s, 13, &sid, "Page.close", json!({}));
    assert_eq!(r, json!({}));
    // Ответ — раньше отсоединения (`page_handler.cc:759-768`, `render_frame_host_impl.cc:12130-12143`: закрытие — отдельной
    // задачей); отсоединение приходит в этом же соединении, затем цели нет в списке.
    assert!(evs.iter().all(|v| v["method"] != "Target.detachedFromTarget"), "{evs:?}");
    let gone = loop {
        let v = recv(&mut s);
        if v["method"] == "Target.detachedFromTarget" {
            break v;
        }
    };
    assert_eq!(gone["params"]["sessionId"], json!(sid));
    let r = ok_root(&mut s, 14, "Target.getTargets", json!({}));
    assert!(r["targetInfos"].as_array().unwrap().iter().all(|t| t["targetId"] != json!(tid)), "{r}");
}

/// Команда без сессии (браузерная): `result` без ошибки.
fn ok_root(s: &mut TcpStream, id: i64, method: &str, params: Value) -> Value {
    send(s, json!({"id": id, "method": method, "params": params}));
    loop {
        let v = recv(s);
        if v["id"] == id {
            assert!(v["error"].is_null(), "{method}: {v}");
            return v["result"].clone();
        }
    }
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

both_engines!(puppeteer_init, performance_metrics, performance_layout_count_is_per_session, playwright_context, permissions_checks, activate_and_close);
