//! `Target.targetInfoChanged` и окна, открытые страницей: порядок и состав событий целей — по съёмке Chrome 157
//! (`target_handler.cc:1007-1014`), медленное окно открывателя не держит.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::cdp::{Cdp, call, connect, eval, open_page, recv, send, start_args};

pub(super) const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
pub(super) const CHANGED: &str = "Target.targetInfoChanged";
const CREATED: &str = "Target.targetCreated";

#[derive(Default)]
pub(super) struct Shared {
    /// Пришедшие запросы и отданные ответы, по путям.
    pub(super) asked: Vec<String>,
    served: Vec<String>,
    /// Заголовки пришедших запросов, в порядке `asked`.
    pub(super) heads: Vec<String>,
    released: bool,
}

/// Сайт теста: `/slow…` и `/held` ждут [`Site::release`] (страховка — 3 с и 60 с), остальное отвечает сразу.
pub(super) struct Site {
    port: u16,
    pub(super) shared: Arc<(Mutex<Shared>, Condvar)>,
}

impl Site {
    pub(super) fn start() -> Site {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let shared: Arc<(Mutex<Shared>, Condvar)> = Arc::default();
        let of = shared.clone();
        std::thread::spawn(move || {
            for conn in l.incoming().flatten() {
                let of = of.clone();
                std::thread::spawn(move || serve(conn, &of));
            }
        });
        Site { port, shared }
    }

    pub(super) fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    /// Адрес для показа: без схемы.
    fn title(&self, path: &str) -> String {
        format!("127.0.0.1:{}{path}", self.port)
    }

    pub(super) fn release(&self) {
        self.shared.0.lock().unwrap().released = true;
        self.shared.1.notify_all();
    }

    pub(super) fn served(&self, path: &str) -> bool {
        self.shared.0.lock().unwrap().served.iter().any(|p| p == path)
    }

    /// Ждёт запрос `path`; `false` — не пришёл за 2 с (раньше страховки сервера).
    pub(super) fn asked(&self, path: &str) -> bool {
        self.wait(Duration::from_secs(2), |s| s.asked.iter().any(|p| p == path))
    }

    fn wait_served(&self, path: &str) {
        assert!(self.wait(Duration::from_secs(20), |s| s.served.iter().any(|p| p == path)), "{path} не отдан");
    }

    pub(super) fn wait(&self, limit: Duration, done: impl Fn(&Shared) -> bool) -> bool {
        let s = self.shared.0.lock().unwrap();
        done(&self.shared.1.wait_timeout_while(s, limit, |s| !done(s)).unwrap().0)
    }
}

fn serve(mut s: TcpStream, shared: &(Mutex<Shared>, Condvar)) {
    let mut data = Vec::new();
    let mut b = [0u8; 1024];
    while !data.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(0) | Err(_) => return,
            Ok(n) => data.extend_from_slice(&b[..n]),
        }
    }
    let path = String::from_utf8_lossy(&data).split(' ').nth(1).unwrap_or("/").to_string();
    let mut state = shared.0.lock().unwrap();
    state.asked.push(path.clone());
    state.heads.push(String::from_utf8_lossy(&data).to_ascii_lowercase());
    shared.1.notify_all();
    if path.starts_with("/slow") || path == "/held" {
        let limit = Duration::from_secs(if path == "/held" { 60 } else { 3 });
        state = shared.1.wait_timeout_while(state, limit, |s| !s.released).unwrap().0;
    }
    state.served.push(path.clone());
    drop(state);
    let (status, extra, body) = match path.as_str() {
        "/moved" => ("302 Found", "Location: /about\r\n", String::new()),
        "/204" => ("204 No Content", "", String::new()),
        "/file" => ("200 OK", "Content-Disposition: attachment; filename=\"f.bin\"\r\n", "content".into()),
        "/links" => (
            "200 OK",
            "Content-Type: text/html\r\n",
            "<!DOCTYPE html><title>Links</title><body style=\"margin:0\"><a href=\"/slow\" target=_blank style=\"display:block;width:200px;height:50px\">slow</a>\
<a href=\"/about\" target=_blank style=\"display:block;width:200px;height:50px\">about</a>".into(),
        ),
        p => ("200 OK", "Content-Type: text/html\r\n", format!("<!DOCTYPE html><title>T{p}</title><body>{p}")),
    };
    let _ = write!(s, "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    shared.1.notify_all();
}

/// Соединение с `setDiscoverTargets` и открытой страницей `path`: (соединение, цель, сессия).
pub(super) fn opener(cdp: &Cdp, site: &Site, path: &str) -> (TcpStream, String, String) {
    let mut s = connect(cdp);
    call(&mut s, 1, None, "Target.setDiscoverTargets", json!({"discover": true}));
    let (tid, sid) = open_page(&mut s, 2);
    let (mut evs, r) = call(&mut s, 5, Some(&sid), "Page.navigate", json!({"url": site.url(path)}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    until(&mut s, &mut evs, |e| e["method"] == "Page.frameStoppedLoading");
    settle(&mut s, 6, &sid);
    (s, tid, sid)
}

/// Дочитывает `evs`, пока в них нет события `done`; не пришло за срок соединения — отказ со всем, что пришло.
#[track_caller]
pub(super) fn until(s: &mut TcpStream, evs: &mut Vec<Value>, done: impl Fn(&Value) -> bool) {
    let (from, limit) = (Instant::now(), s.read_timeout().unwrap().expect("у соединения есть срок"));
    while !evs.iter().any(&done) {
        assert!(from.elapsed() < limit && s.peek(&mut [0]).is_ok_and(|n| n > 0), "событие не пришло: {evs:#?}");
        evs.push(recv(s));
    }
}

/// События, пришедшие к ответу двух пустых команд сессии: всё, что цель разослала до них.
pub(super) fn settle(s: &mut TcpStream, id: i64, sid: &str) -> Vec<Value> {
    let mut evs = call(s, id, Some(sid), "Runtime.evaluate", json!({"expression": "0"})).0;
    evs.extend(call(s, id + 1000, Some(sid), "Runtime.evaluate", json!({"expression": "0"})).0);
    evs
}

fn info(e: &Value) -> &Value {
    &e["params"]["targetInfo"]
}

fn changes<'a>(evs: &'a [Value], tid: &str) -> Vec<&'a Value> {
    evs.iter().filter(|e| e["method"] == CHANGED && info(e)["targetId"] == tid).map(info).collect()
}

fn at(evs: &[Value], method: &str) -> usize {
    evs.iter().position(|e| e["method"] == method).unwrap_or_else(|| panic!("нет {method}: {evs:#?}"))
}

fn target_info(s: &mut TcpStream, id: i64, tid: &str) -> Value {
    call(s, id, None, "Target.getTargetInfo", json!({"targetId": tid})).1
}

/// Скрипт страницы: события до ответа.
fn run(s: &mut TcpStream, id: i64, sid: &str, expression: &str) -> Vec<Value> {
    let (evs, r) = call(s, id, Some(sid), "Runtime.evaluate", json!({"expression": expression, "userGesture": true}));
    assert!(r["error"].is_null() && r["result"]["exceptionDetails"].is_null(), "{r}");
    evs
}

/// Скрипт щёлкает по новым ссылкам `target=_blank` с адресом и `rel`: события до ответа. `window.open` без `noopener`
/// нового окна у нас пока не открывает (ADR window.open), порядок событий у них один (съёмка: 10, 13-15).
pub(super) fn open_windows(s: &mut TcpStream, id: i64, sid: &str, links: &[(&str, &str)]) -> Vec<Value> {
    let script = format!(
        "for (const [href, rel] of {}) {{ const a = document.createElement('a'); a.href = href; a.rel = rel; a.target = '_blank'; document.body.append(a); a.click(); a.remove() }}",
        json!(links)
    );
    run(s, id, sid, &script)
}

fn click(s: &mut TcpStream, id: i64, sid: &str, x: i64, y: i64) -> Vec<Value> {
    let mut out = Vec::new();
    for (i, kind) in ["mousePressed", "mouseReleased"].into_iter().enumerate() {
        let p = json!({"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1});
        let (evs, r) = call(s, id + i as i64, Some(sid), "Input.dispatchMouseEvent", p);
        assert!(r["error"].is_null(), "{r}");
        out.extend(evs);
    }
    out
}

/// Новая цель открывателя `tid` из событий: адреса и заголовка у неё ещё нет.
pub(super) fn popup(evs: &[Value], tid: &str) -> String {
    let t = info(&evs[at(evs, CREATED)]);
    assert_eq!((t["url"].as_str(), t["title"].as_str(), t["openerId"].as_str()), (Some(""), Some(""), Some(tid)), "{t}");
    t["targetId"].as_str().unwrap().to_string()
}

fn navigation_changes_once(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, tid, sid) = opener(&cdp, &site, "/first");
    let (mut evs, r) = call(&mut s, 20, Some(&sid), "Page.navigate", json!({"url": site.url("/moved")}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    assert!(changes(&evs, &tid).is_empty(), "до ответа: {evs:#?}");
    until(&mut s, &mut evs, |e| e["method"] == "Page.frameStoppedLoading");
    evs.extend(settle(&mut s, 21, &sid));
    let got = changes(&evs, &tid);
    assert_eq!(got.len(), 1, "{evs:#?}");
    assert_eq!((got[0]["url"].clone(), got[0]["title"].clone()), (json!(site.url("/about")), json!(site.title("/about"))));
    assert_eq!((got[0]["type"].as_str(), got[0]["attached"].as_bool()), (Some("page"), Some(true)), "{}", got[0]);
    assert!(at(&evs, "Page.frameNavigated") < at(&evs, CHANGED) && at(&evs, CHANGED) < at(&evs, "Page.domContentEventFired"), "{evs:#?}");
    assert_eq!(target_info(&mut s, 22, &tid)["result"]["targetInfo"]["title"], "T/about");
    // Документ остался: событий нет, адрес прежний.
    for (id, path) in [(30, "/204"), (40, "/file")] {
        let (mut evs, r) = call(&mut s, id, Some(&sid), "Page.navigate", json!({"url": site.url(path)}));
        assert_eq!(r["result"]["errorText"], "net::ERR_ABORTED", "{r}");
        evs.extend(settle(&mut s, id + 1, &sid));
        assert!(changes(&evs, &tid).is_empty(), "{path}: {evs:#?}");
        assert_eq!(target_info(&mut s, id + 2, &tid)["result"]["targetInfo"]["url"], site.url("/about"));
    }
}

fn same_document_changes_before_navigated(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, tid, sid) = opener(&cdp, &site, "/about");
    let steps = [("location.hash = 'x'", "/about#x"), ("history.pushState(0, '', '/p')", "/p"), ("history.replaceState(0, '', '/r')", "/r")];
    for (i, (script, path)) in steps.into_iter().enumerate() {
        let id = 20 + 10 * i as i64;
        let mut evs = run(&mut s, id, &sid, script);
        evs.extend(settle(&mut s, id + 1, &sid));
        let got = changes(&evs, &tid);
        assert_eq!(got.len(), 1, "{script}: {evs:#?}");
        assert_eq!((got[0]["url"].clone(), got[0]["title"].as_str()), (json!(site.url(path)), Some("T/about")), "{script}");
        assert!(at(&evs, CHANGED) < at(&evs, "Page.navigatedWithinDocument"), "{script}: {evs:#?}");
    }
    let mut evs = run(&mut s, 60, &sid, "document.title = 'Z'");
    evs.extend(settle(&mut s, 61, &sid));
    assert!(changes(&evs, &tid).is_empty(), "{evs:#?}");
}

fn windows_get_their_address_later(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, tid, sid) = opener(&cdp, &site, "/links");
    let mut evs = open_windows(&mut s, 20, &sid, &[("/about", "opener")]);
    let id = popup(&evs, &tid);
    assert_eq!(info(&evs[at(&evs, CREATED)])["canAccessOpener"], true);
    until(&mut s, &mut evs, |e| e["method"] == CHANGED && info(e)["targetId"] == id);
    let got = changes(&evs, &id);
    assert_eq!((got.len(), got[0]["url"].clone(), got[0]["title"].clone()), (1, json!(site.url("/about")), json!(site.title("/about"))));
    // `_blank` без `rel=opener`.
    let mut evs = click(&mut s, 30, &sid, 10, 60);
    let id = popup(&evs, &tid);
    assert_eq!(info(&evs[at(&evs, CREATED)])["canAccessOpener"], false);
    until(&mut s, &mut evs, |e| e["method"] == CHANGED && info(e)["targetId"] == id);
    assert_eq!((changes(&evs, &id).len(), changes(&evs, &id)[0]["url"].clone()), (1, json!(site.url("/about"))));
    // Пустое окно. Место ответа у ссылки не снято (у `window.open` адрес — до ответа).
    let mut evs = open_windows(&mut s, 40, &sid, &[("about:blank", "opener")]);
    let id = popup(&evs, &tid);
    until(&mut s, &mut evs, |e| e["method"] == CHANGED && info(e)["targetId"] == id);
    evs.extend(settle(&mut s, 41, &sid));
    let got = changes(&evs, &id);
    assert_eq!((got.len(), got[0]["url"].as_str()), (1, Some("about:blank")), "{evs:#?}");
    // 204: у окна адреса нет.
    let evs = open_windows(&mut s, 60, &sid, &[("/204", "opener")]);
    let id = popup(&evs, &tid);
    site.wait_served("/204");
    let (mut evs, r) = call(&mut s, 61, None, "Target.attachToTarget", json!({"targetId": id, "flatten": true}));
    evs.extend(settle(&mut s, 62, r["result"]["sessionId"].as_str().unwrap()));
    assert!(changes(&evs, &id).iter().all(|t| t["url"] == ""), "{evs:#?}");
    assert_eq!(target_info(&mut s, 63, &id)["result"]["targetInfo"]["url"], "");
}

/// Окно, получившее загрузку, браузер закрывает сам, файл сохраняется.
fn window_with_download_closes(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, tid, sid) = opener(&cdp, &site, "/links");
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("window-download-{engine}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    call(&mut s, 19, None, "Browser.setDownloadBehavior", json!({"behavior": "allowAndName", "downloadPath": dir, "eventsEnabled": true}));
    for (n, rel) in [(20, "opener"), (30, "noopener")] {
        let mut evs = open_windows(&mut s, n, &sid, &[("/file", rel)]);
        let id = popup(&evs, &tid);
        until(&mut s, &mut evs, |e| e["method"] == "Target.targetDestroyed");
        assert_eq!(evs[at(&evs, "Target.targetDestroyed")]["params"]["targetId"], id);
        assert!(changes(&evs, &id).is_empty(), "{rel}: {evs:#?}");
        let begun = &evs[at(&evs, "Browser.downloadWillBegin")]["params"];
        assert_eq!(std::fs::read(dir.join(begun["guid"].as_str().unwrap())).unwrap(), b"content");
        assert!(target_info(&mut s, n + 1, &id)["error"].is_object());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Окно грузится — открыватель свободен: ответ раньше, чем сервер отдал окно, адрес — после.
fn slow_window_does_not_hold_opener(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, tid, sid) = opener(&cdp, &site, "/links");
    for by_click in [false, true] {
        let n = if by_click { 40 } else { 20 };
        let mut evs = if by_click { click(&mut s, n, &sid, 10, 10) } else { open_windows(&mut s, n, &sid, &[("/slow", "opener")]) };
        assert!(!site.served("/slow"), "ответ ждал окно");
        let id = popup(&evs, &tid);
        assert!(changes(&evs, &id).is_empty(), "{evs:#?}");
        assert!(site.asked("/slow"), "окно не грузится");
        assert_eq!(eval(&mut s, n + 5, &sid, "1 + 1"), 2);
        assert!(!site.served("/slow"), "вторая команда ждала окно");
        site.release();
        until(&mut s, &mut evs, |e| e["method"] == CHANGED && info(e)["targetId"] == id);
        assert_eq!((changes(&evs, &id).len(), changes(&evs, &id)[0]["url"].clone()), (1, json!(site.url("/slow"))));
        *site.shared.0.lock().unwrap() = Shared::default();
    }
}

fn two_slow_windows_load_together(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, _, sid) = opener(&cdp, &site, "/links");
    let evs = open_windows(&mut s, 20, &sid, &[("/slow1", "opener"), ("/slow2", "opener")]);
    assert_eq!(evs.iter().filter(|e| e["method"] == CREATED).count(), 2, "{evs:#?}");
    assert!(site.asked("/slow1") && site.asked("/slow2"), "окна грузятся по одному");
    assert!(!site.served("/slow1") && !site.served("/slow2"));
    site.release();
}

fn slow_window_closed_while_loading(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, tid, sid) = opener(&cdp, &site, "/links");
    let mut evs = open_windows(&mut s, 20, &sid, &[("/slow", "opener")]);
    let id = popup(&evs, &tid);
    assert!(site.asked("/slow"));
    let from = Instant::now();
    evs.extend(call(&mut s, 21, None, "Target.closeTarget", json!({"targetId": id})).0);
    until(&mut s, &mut evs, |e| e["method"] == "Target.targetDestroyed");
    assert!(!site.served("/slow") && from.elapsed() < Duration::from_secs(2), "закрытие ждало загрузку");
    site.release();
    site.wait_served("/slow");
    evs.extend(settle(&mut s, 22, &sid));
    assert!(changes(&evs, &id).is_empty(), "{evs:#?}");
}

/// Навигация клиента в новом окне: его адрес в конце, поздняя загрузка окна его не заменяет.
fn client_navigation_wins_over_window(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, tid, sid) = opener(&cdp, &site, "/links");
    let evs = open_windows(&mut s, 20, &sid, &[("/slow", "opener")]);
    let id = popup(&evs, &tid);
    let (_, r) = call(&mut s, 21, None, "Target.attachToTarget", json!({"targetId": id, "flatten": true}));
    let own = r["result"]["sessionId"].as_str().unwrap().to_string();
    send(&mut s, json!({"id": 22, "sessionId": own, "method": "Page.navigate", "params": {"url": site.url("/about")}}));
    site.release();
    let mut evs = Vec::new();
    until(&mut s, &mut evs, |e| e["id"] == 22);
    settle(&mut s, 23, &own);
    assert_eq!(eval(&mut s, 24, &own, "location.pathname"), "/about");
    assert_eq!(target_info(&mut s, 25, &id)["result"]["targetInfo"]["url"], site.url("/about"));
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

both_engines!(
    navigation_changes_once,
    same_document_changes_before_navigated,
    windows_get_their_address_later,
    window_with_download_closes,
    slow_window_does_not_hold_opener,
    two_slow_windows_load_together,
    slow_window_closed_while_loading,
    client_navigation_wins_over_window,
);
