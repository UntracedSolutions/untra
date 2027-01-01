//! Сертификат выписан на соседнее имя `www`: переход, как у Chrome 157 (съёмка), во всех режимах `untra`.

use std::net::TcpStream;
use std::process::Command;
use std::sync::atomic::Ordering::SeqCst;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cdp::{self, call, connect, eval, recv};
use crate::common::www::{HOSTS, Leaf, Server, serve};
use crate::mcp_pages::{Mcp, ref_of};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
/// Третье имя сертификата: страница, с которой уходят щелчок, форма и кадр.
const START: &str = "start.untra-probe.com";
const REFUSED: &str = "net::ERR_CERT_COMMON_NAME_INVALID";

struct Env {
    s: Server,
    _rt: tokio::runtime::Runtime,
    _dir: tempfile::TempDir,
    net: Vec<String>,
}

fn env(names: &[&str], status: u16) -> Env {
    slow_env(names, status, Duration::ZERO)
}

/// Проба отвечает через `delay`.
fn slow_env(names: &[&str], status: u16, delay: Duration) -> Env {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let s = rt.block_on(serve(names, Leaf::Good, status, &[], delay));
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    std::fs::write(&ca, &s.ca_pem).unwrap();
    let mut net = vec!["--allow-private".to_string(), "--ca-file".to_string(), ca.to_str().unwrap().to_string()];
    for h in [HOSTS[0], HOSTS[1], START] {
        net.extend(["--resolve".to_string(), format!("{h}:{}:127.0.0.1", s.port)]);
    }
    Env { s, _rt: rt, _dir: dir, net }
}

impl Env {
    fn url(&self, host: &str, rest: &str) -> String {
        format!("https://{host}:{}{rest}", self.s.port)
    }

    fn args(&self) -> Vec<&str> {
        self.net.iter().map(String::as_str).collect()
    }

    /// Запросы сервера `МЕТОД хост путь` без иконок.
    fn seen(&self) -> Vec<String> {
        let seen = self.s.seen.lock().unwrap();
        seen.iter().filter(|r| r.2 != "/favicon.ico").map(|(m, h, p, _)| format!("{m} {h} {p}")).collect()
    }

    fn header(&self, method: &str, host: &str, name: &str) -> Option<String> {
        let seen = self.s.seen.lock().unwrap();
        let r = seen.iter().rfind(|r| r.0 == method && r.1 == host && r.2 != "/favicon.ico").expect("запрос");
        r.3.iter().find(|h| h.0 == name).map(|h| h.1.clone())
    }

    fn cdp(&self, engine: &str) -> (cdp::Cdp, TcpStream, String) {
        let c = cdp::start_args(PROFILE, engine, &self.args(), &[]);
        let mut s = connect(&c);
        let (_, sid) = cdp::open_page(&mut s, 1);
        for (i, m) in ["Network.enable", "Runtime.enable", "Log.enable"].iter().enumerate() {
            call(&mut s, 10 + i as i64, Some(&sid), m, json!({}));
        }
        (c, s, sid)
    }

    fn untra(&self, args: &[&str]) -> (bool, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_untra"))
            .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
            .env_remove("UNTRA_PROFILE")
            .args(args)
            .args(["--profile", PROFILE])
            .args(&self.net)
            .output()
            .unwrap();
        (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    }
}

fn until(s: &mut TcpStream, evs: &mut Vec<Value>, done: impl Fn(&Value) -> bool) {
    while !evs.last().is_some_and(&done) {
        evs.push(recv(s));
    }
}

fn is(method: &'static str) -> impl Fn(&Value) -> bool {
    move |e| e["method"] == method
}

/// События навигации по порядку: `метод` и `loaderId` (или запрос).
fn track(evs: &[Value]) -> Vec<(&str, &str)> {
    evs.iter()
        .filter_map(|e| {
            let p = &e["params"];
            let id = match e["method"].as_str()? {
                "Page.frameStartedNavigating" | "Network.requestWillBeSent" => &p["loaderId"],
                "Network.loadingFailed" => &p["requestId"],
                "Page.frameNavigated" => &p["frame"]["loaderId"],
                "Page.frameStartedLoading" | "Page.frameStoppedLoading" => &Value::Null,
                _ => return None,
            };
            Some((e["method"].as_str()?, id.as_str().unwrap_or("")))
        })
        .collect()
}

fn page_navigate(engine: &str) {
    for (open, name) in [(HOSTS[0], HOSTS[1]), (HOSTS[1], HOSTS[0])] {
        let e = env(&[name], 200);
        let (_c, mut s, sid) = e.cdp(engine);
        call(&mut s, 20, Some(&sid), "Network.setExtraHTTPHeaders", json!({"headers": {"x-extra": "1"}}));
        let rest = "/path/x?q=1&r=%20#frag";
        let (evs, r) = call(&mut s, 22, Some(&sid), "Page.navigate", json!({"url": e.url(open, rest)}));
        let first = r["result"]["loaderId"].as_str().unwrap().to_string();
        assert_eq!((&r["result"]["errorText"], &r["result"]["isDownload"]), (&json!("net::ERR_ABORTED"), &json!(false)), "{r}");
        assert_eq!(
            track(&evs),
            [
                ("Page.frameStartedNavigating", &*first),
                ("Page.frameStartedLoading", ""),
                ("Network.requestWillBeSent", &first),
                ("Network.loadingFailed", &first),
            ]
        );
        let failed = evs.iter().find(|e| e["method"] == "Network.loadingFailed").unwrap();
        assert_eq!((&failed["params"]["errorText"], &failed["params"]["canceled"]), (&json!(REFUSED), &json!(false)));

        let mut evs = Vec::new();
        until(&mut s, &mut evs, is("Page.frameStoppedLoading"));
        let t = track(&evs);
        let second = t[0].1;
        assert_ne!(second, first);
        assert_eq!(&t[..3], [("Page.frameStartedNavigating", second), ("Page.frameStartedLoading", ""), ("Network.requestWillBeSent", second)], "{t:?}");
        assert!(t.contains(&("Page.frameNavigated", second)), "{t:?}");
        let to = e.url(name, rest);
        // URL кадра — без фрагмента, фрагмент отдельно (`inspector_page_agent.cc:1503`, `:1522`).
        let frame = &evs.iter().find(|e| e["method"] == "Page.frameNavigated").unwrap()["params"]["frame"];
        assert_eq!((&frame["url"], &frame["urlFragment"]), (&json!(to.strip_suffix("#frag").unwrap()), &json!("#frag")));
        let sent = evs.iter().find(|e| e["method"] == "Network.requestWillBeSent").unwrap();
        assert_eq!((&sent["params"]["initiator"]["type"], &sent["params"]["hasUserGesture"]), (&json!("other"), &json!(false)));
        let notes: Vec<_> = evs.iter().filter(|e| e["method"] == "Log.entryAdded" && e["params"]["entry"]["source"] == "other").collect();
        let [note] = notes[..] else { panic!("{notes:?}") };
        let entry = &note["params"]["entry"];
        assert_eq!((&entry["level"], &entry["url"]), (&json!("info"), &json!(to)));
        assert_eq!(
            entry["text"],
            format!("Redirecting navigation {open} -> {name} because the server presented a certificate valid for {name} but not for {open}.")
        );

        assert_eq!(eval(&mut s, 30, &sid, "[location.href, document.referrer, document.title].join()"), format!("{to},,GET /path/x?q=1&r=%20"));
        let (_, h) = call(&mut s, 31, Some(&sid), "Page.getNavigationHistory", json!({}));
        let entries = h["result"]["entries"].as_array().unwrap();
        assert!(entries.iter().all(|x| x["url"] != e.url(open, rest)), "{h}");
        assert_eq!((&entries.last().unwrap()["url"], &entries.last().unwrap()["transitionType"]), (&json!(to), &json!("typed")), "{h}");
        // Запись журнала повторяется новой сессии домена.
        call(&mut s, 32, Some(&sid), "Log.disable", json!({}));
        let (evs, _) = call(&mut s, 33, Some(&sid), "Log.enable", json!({}));
        assert!(evs.iter().any(|x| x["params"]["entry"]["text"] == entry["text"]), "{evs:?}");

        let path = "/path/x?q=1&r=%20";
        assert_eq!(e.seen(), [format!("HEAD {name} {path}"), format!("GET {name} {path}")]);
        // Подмены сессии — только у перехода, не у пробы.
        assert_eq!((e.header("HEAD", name, "x-extra"), e.header("GET", name, "x-extra")), (None, Some("1".into())));
        assert_eq!(e.header("GET", name, "sec-fetch-site").as_deref(), Some("none"));
        assert_eq!(e.header("GET", name, "sec-fetch-user").as_deref(), Some("?1"));
    }
}

#[test]
fn page_navigate_thread() {
    page_navigate("thread");
}

#[cfg(unix)]
#[test]
fn page_navigate_process() {
    page_navigate("process");
}

/// Проба не ответила 200, пары в сертификате нет: ошибка имени, второй навигации нет.
#[test]
fn refused_navigation_stays_refused() {
    for (names, status, probes) in [(&[HOSTS[1]][..], 404, 1), (&[HOSTS[1]][..], 301, 1), (&["other-untra-probe.com"][..], 200, 0)] {
        let e = env(names, status);
        let (_c, mut s, sid) = e.cdp("thread");
        let (mut evs, r) = call(&mut s, 20, Some(&sid), "Page.navigate", json!({"url": e.url(HOSTS[0], "/")}));
        assert_eq!(r["result"]["errorText"], REFUSED, "{r}");
        until(&mut s, &mut evs, is("Page.frameStoppedLoading"));
        assert_eq!(evs.iter().filter(|e| e["method"] == "Page.frameStartedNavigating").count(), 1);
        assert_eq!(e.seen().len(), probes, "{:?}", e.seen());
        let (ok, text) = e.untra(&["run", &e.url(HOSTS[0], "/"), "--eval", "1"]);
        assert!(!ok && text.contains(REFUSED), "{text}");
    }
}

/// Щелчок и форма `POST` переходят (`GET` без тела и реферера), дочерний кадр — нет.
#[test]
fn page_started_navigations() {
    let e = env(&[HOSTS[1], START], 200);
    let to = e.url(HOSTS[1], "/path/x?q=1#frag");
    for (i, act) in ["document.getElementById('l').click()", "document.getElementById('f').submit()"].into_iter().enumerate() {
        let (_c, mut s, sid) = e.cdp("thread");
        cdp::navigate_wait(&mut s, 20, &sid, &e.url(START, "/start"));
        let (mut evs, _) = call(&mut s, 21, Some(&sid), "Runtime.evaluate", json!({"expression": act}));
        until(&mut s, &mut evs, |x| x["method"] == "Page.frameNavigated" && x["params"]["frame"]["url"] == to.strip_suffix("#frag").unwrap());
        until(&mut s, &mut evs, is("Page.frameStoppedLoading"));
        assert_eq!(eval(&mut s, 22, &sid, "document.title + document.referrer"), "GET /path/x?q=1");
        assert_eq!(e.seen().len(), 3 * (i + 1), "{:?}", e.seen());
        assert_eq!(e.header("GET", HOSTS[1], "sec-fetch-site").as_deref(), Some("none"));
    }
    let n = e.seen().len();
    let (_c, mut s, sid) = e.cdp("thread");
    cdp::navigate_wait(&mut s, 20, &sid, &e.url(START, "/start?frame"));
    assert_eq!(e.seen()[n..], [format!("GET {START} /start?frame")]);
}

/// Перехват в своём контексте браузера: на паузе оба запроса документа, проба не видна.
#[test]
fn interception_in_a_browser_context() {
    let e = env(&[HOSTS[1]], 200);
    let c = cdp::start_args(PROFILE, "thread", &e.args(), &[]);
    let mut s = connect(&c);
    let (_, r) = call(&mut s, 1, None, "Target.createBrowserContext", json!({}));
    let ctx = r["result"]["browserContextId"].clone();
    let (_, r) = call(&mut s, 2, None, "Target.createTarget", json!({"url": "about:blank", "browserContextId": ctx}));
    let (_, r) = call(&mut s, 3, None, "Target.attachToTarget", json!({"targetId": r["result"]["targetId"], "flatten": true}));
    let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    call(&mut s, 4, Some(&sid), "Page.enable", json!({}));
    call(&mut s, 5, Some(&sid), "Fetch.enable", json!({"patterns": [{"urlPattern": "*"}]}));
    cdp::send(&mut s, json!({"id": 6, "sessionId": sid, "method": "Page.navigate", "params": {"url": e.url(HOSTS[0], "/a")}}));
    let (mut paused, mut reply, mut id) = (Vec::new(), Value::Null, 10);
    loop {
        let v = recv(&mut s);
        if v["method"] == "Fetch.requestPaused" {
            let r = &v["params"]["request"];
            paused.push(format!("{} {}", r["method"].as_str().unwrap(), r["url"].as_str().unwrap()));
            id += 1;
            cdp::send(&mut s, json!({"id": id, "sessionId": sid, "method": "Fetch.continueRequest", "params": {"requestId": v["params"]["requestId"]}}));
        } else if v["id"] == 6 {
            reply = v;
        } else if v["method"] == "Page.loadEventFired" {
            break;
        }
    }
    assert_eq!(reply["result"]["errorText"], "net::ERR_ABORTED", "{reply}");
    paused.retain(|r| !r.ends_with("/favicon.ico"));
    assert_eq!(paused, [format!("GET {}", e.url(HOSTS[0], "/a")), format!("GET {}", e.url(HOSTS[1], "/a"))]);
    assert_eq!(e.seen(), [format!("HEAD {} /a", HOSTS[1]), format!("GET {} /a", HOSTS[1])]);
}

/// Проба, которую прерывают: её ответ — намного позже предела [`QUICK`].
const PROBE: Duration = Duration::from_millis(2500);
const QUICK: Duration = Duration::from_millis(1500);

/// `Page.navigate` (`id` 20) на отвергнутое имя, до запроса пробы.
fn probing(e: &Env, s: &mut TcpStream, sid: &str) -> Instant {
    cdp::send(s, json!({"id": 20, "sessionId": sid, "method": "Page.navigate", "params": {"url": e.url(HOSTS[0], "/a")}}));
    let start = Instant::now();
    while e.seen().is_empty() {
        assert!(start.elapsed() < Duration::from_secs(30), "пробы нет");
        std::thread::sleep(Duration::from_millis(5));
    }
    Instant::now()
}

/// Остановка во время пробы не ждёт её: навигация отменена, перехода нет (съёмка Chrome 157).
fn stop_during_the_probe(engine: &str) {
    let e = slow_env(&[HOSTS[1]], 200, PROBE);
    let (_c, mut s, sid) = e.cdp(engine);
    let start = probing(&e, &mut s, &sid);
    cdp::send(&mut s, json!({"id": 21, "sessionId": sid, "method": "Page.stopLoading"}));
    let mut evs = Vec::new();
    for _ in 0..3 {
        let done = evs.len();
        until(&mut s, &mut evs, |x| x["id"] == 20 || x["id"] == 21 || x["method"] == "Page.frameStoppedLoading");
        assert!(evs.len() > done);
        evs.push(Value::Null);
    }
    assert!(start.elapsed() < QUICK, "{:?}", start.elapsed());
    let at = |f: &dyn Fn(&Value) -> bool| evs.iter().position(f).unwrap_or_else(|| panic!("{evs:?}"));
    let (reply, stopped) = (at(&|x| x["id"] == 20), at(&|x| x["method"] == "Page.frameStoppedLoading"));
    assert_eq!((&evs[reply]["result"]["errorText"], &evs[reply]["result"]["isDownload"]), (&json!("net::ERR_ABORTED"), &json!(false)));
    assert!(reply < stopped && evs[at(&|x| x["id"] == 21)]["error"].is_null(), "{evs:?}");
    std::thread::sleep(PROBE);
    let (evs, _) = call(&mut s, 22, Some(&sid), "Runtime.evaluate", json!({"expression": "1"}));
    assert_eq!(track(&evs), []);
    assert_eq!(e.s.answered.load(SeqCst), 0, "проба не оборвана");
    assert_eq!(e.seen(), [format!("HEAD {} /a", HOSTS[1])]);
}

#[test]
fn stop_during_the_probe_thread() {
    stop_during_the_probe("thread");
}

#[cfg(unix)]
#[test]
fn stop_during_the_probe_process() {
    stop_during_the_probe("process");
}

/// Остановка ждёт в очереди сессии вместе с навигацией, ещё не начатой: ответы не ждут пробу, перехода нет.
#[test]
fn stop_sent_with_the_navigation() {
    let e = slow_env(&[HOSTS[1]], 200, PROBE);
    let (_c, mut s, sid) = e.cdp("thread");
    cdp::send(&mut s, json!({"id": 19, "sessionId": sid, "method": "Runtime.evaluate", "params": {"expression": "for (const t = Date.now(); Date.now() - t < 500;);"}}));
    let start = Instant::now();
    cdp::send(&mut s, json!({"id": 20, "sessionId": sid, "method": "Page.navigate", "params": {"url": e.url(HOSTS[0], "/a")}}));
    cdp::send(&mut s, json!({"id": 21, "sessionId": sid, "method": "Page.stopLoading"}));
    let mut evs = Vec::new();
    until(&mut s, &mut evs, |x| x["id"] == 21);
    assert!(start.elapsed() < QUICK, "{:?}", start.elapsed());
    std::thread::sleep(PROBE);
    let (late, _) = call(&mut s, 22, Some(&sid), "Runtime.evaluate", json!({"expression": "1"}));
    assert!(!evs.iter().chain(&late).any(is("Page.frameNavigated")), "{evs:?} {late:?}");
    assert!(!e.seen().iter().any(|r| r.starts_with("GET")), "{:?}", e.seen());
}

const BUSY: &str = "for (const t = Date.now(); Date.now() - t < 500;);";

/// Ещё одна сессия цели сессии `sid`, в соединении `s`.
fn attach(s: &mut TcpStream, id: i64, tid: &Value) -> String {
    let (_, r) = call(s, id, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
    r["result"]["sessionId"].as_str().unwrap_or_else(|| panic!("{r}")).to_string()
}

fn target_of(s: &mut TcpStream, id: i64, sid: &str) -> Value {
    call(s, id, Some(sid), "Page.getFrameTree", json!({})).1["result"]["frameTree"]["frame"]["id"].clone()
}

/// Навигация другой сессии прервала пробу и ждёт очереди, а сессию отсоединили (`Target.detachFromTarget`, обрыв
/// соединения): навигация исполняется, как у Chrome 157, — иначе загрузка так и не кончилась бы.
fn detach_behind_the_interruption(engine: &str) {
    for hang_up in [false, true] {
        let e = slow_env(&[HOSTS[1]], 200, PROBE);
        let (c, mut s, sid) = e.cdp(engine);
        let tid = target_of(&mut s, 15, &sid);
        let mut own = hang_up.then(|| connect(&c));
        let other = attach(own.as_mut().unwrap_or(&mut s), 16, &tid);
        probing(&e, &mut s, &sid);
        let to = own.as_mut().unwrap_or(&mut s);
        cdp::send(to, json!({"id": 30, "sessionId": other, "method": "Runtime.evaluate", "params": {"expression": BUSY}}));
        cdp::send(to, json!({"id": 31, "sessionId": other, "method": "Page.navigate", "params": {"url": e.url(HOSTS[1], "/b")}}));
        if !hang_up {
            cdp::send(to, json!({"id": 32, "method": "Target.detachFromTarget", "params": {"sessionId": other}}));
        }
        drop(own);
        let mut evs = Vec::new();
        until(&mut s, &mut evs, is("Page.frameNavigated"));
        assert_eq!(evs.last().unwrap()["params"]["frame"]["url"], e.url(HOSTS[1], "/b"));
        until(&mut s, &mut evs, is("Page.frameStoppedLoading"));
        assert!(!evs.iter().any(|x| x["id"] == 31), "{evs:?}");
        assert_eq!(e.s.answered.load(SeqCst), 0, "проба не оборвана");
    }
}

#[test]
fn detach_behind_the_interruption_thread() {
    detach_behind_the_interruption("thread");
}

#[cfg(unix)]
#[test]
fn detach_behind_the_interruption_process() {
    detach_behind_the_interruption("process");
}

/// Остановка, пришедшая от другой сессии раньше навигации, её не касается, хотя исполняется позже (съёмка Chrome 157).
fn stop_older_than_the_navigation(engine: &str) {
    let e = env(&[HOSTS[1]], 200);
    let (_c, mut s, sid) = e.cdp(engine);
    let tid = target_of(&mut s, 15, &sid);
    let other = attach(&mut s, 16, &tid);
    for id in [30, 31] {
        cdp::send(&mut s, json!({"id": id, "sessionId": other, "method": "Runtime.evaluate", "params": {"expression": BUSY}}));
    }
    cdp::send(&mut s, json!({"id": 32, "sessionId": other, "method": "Page.stopLoading"}));
    cdp::send(&mut s, json!({"id": 20, "sessionId": sid, "method": "Page.navigate", "params": {"url": e.url(HOSTS[0], "/a")}}));
    let mut evs = Vec::new();
    until(&mut s, &mut evs, |x| x["method"] == "Page.frameNavigated" || x["method"] == "Page.frameStoppedLoading");
    assert_eq!(evs.last().unwrap()["params"]["frame"]["url"], e.url(HOSTS[1], "/a"), "{evs:?}");
    until(&mut s, &mut evs, is("Page.frameStoppedLoading"));
    if !evs.iter().any(|x| x["id"] == 32) {
        until(&mut s, &mut evs, |x| x["id"] == 32);
    }
    let reply = evs.iter().find(|x| x["id"] == 32).unwrap();
    assert!(reply["error"].is_null(), "{reply}");
}

#[test]
fn stop_older_than_the_navigation_thread() {
    stop_older_than_the_navigation("thread");
}

#[cfg(unix)]
#[test]
fn stop_older_than_the_navigation_process() {
    stop_older_than_the_navigation("process");
}

/// Новая навигация во время пробы не ждёт её и отменяет переход; `frameStoppedLoading` прежней нет.
#[test]
fn navigation_during_the_probe() {
    let e = slow_env(&[HOSTS[1]], 200, PROBE);
    let (_c, mut s, sid) = e.cdp("thread");
    let start = probing(&e, &mut s, &sid);
    cdp::send(&mut s, json!({"id": 21, "sessionId": sid, "method": "Page.navigate", "params": {"url": e.url(HOSTS[1], "/b")}}));
    let mut evs = Vec::new();
    until(&mut s, &mut evs, is("Page.frameNavigated"));
    assert!(start.elapsed() < QUICK, "{:?}", start.elapsed());
    assert_eq!(evs.last().unwrap()["params"]["frame"]["url"], e.url(HOSTS[1], "/b"));
    let reply = evs.iter().find(|x| x["id"] == 20).unwrap_or_else(|| panic!("{evs:?}"));
    assert_eq!(reply["result"]["errorText"], "net::ERR_ABORTED");
    let t: Vec<_> = track(&evs).into_iter().map(|x| x.0).filter(|m| m.starts_with("Page.")).collect();
    let started = ["Page.frameStartedNavigating", "Page.frameStartedLoading"];
    assert_eq!(t, [&started[..], &started, &["Page.frameNavigated"]].concat());
    std::thread::sleep(PROBE);
    assert_eq!(eval(&mut s, 22, &sid, "location.href"), e.url(HOSTS[1], "/b"));
    assert_eq!(e.seen(), [format!("HEAD {} /a", HOSTS[1]), format!("GET {} /b", HOSTS[1])]);
}

/// Закрытие вкладки не ждёт пробу и обрывает её.
#[test]
fn close_during_the_probe() {
    let e = slow_env(&[HOSTS[1]], 200, PROBE);
    let (_c, mut s, _) = e.cdp("thread");
    let (tid, sid) = cdp::open_page(&mut s, 30);
    let start = probing(&e, &mut s, &sid);
    cdp::send(&mut s, json!({"id": 21, "method": "Target.closeTarget", "params": {"targetId": tid}}));
    let mut evs = Vec::new();
    until(&mut s, &mut evs, |x| x["id"] == 21);
    assert!(start.elapsed() < QUICK, "{:?}", start.elapsed());
    assert_eq!(evs.last().unwrap()["result"]["success"], true, "{evs:?}");
    std::thread::sleep(PROBE);
    assert_eq!(e.s.answered.load(SeqCst), 0, "проба не оборвана");
    assert_eq!(e.seen(), [format!("HEAD {} /a", HOSTS[1])]);
}

/// Отказ запроса, адрес которого подменил `Fetch.continueRequest`, — не отказ навигации: перехода нет (съёмка
/// Chrome 157), и следующей навигации на подменный адрес он не достаётся.
#[test]
fn refusal_of_a_replaced_address() {
    let e = env(&[HOSTS[1], START], 200);
    let (_c, mut s, sid) = e.cdp("thread");
    call(&mut s, 15, Some(&sid), "Fetch.enable", json!({"patterns": [{"urlPattern": "*"}]}));
    let mut open = |id: i64, url: String, method: &str, mut params: Value| {
        cdp::send(&mut s, json!({"id": id, "sessionId": sid, "method": "Page.navigate", "params": {"url": url}}));
        loop {
            let v = recv(&mut s);
            if v["method"] == "Fetch.requestPaused" {
                params["requestId"] = v["params"]["requestId"].clone();
                cdp::send(&mut s, json!({"id": id + 1, "sessionId": sid, "method": method, "params": params}));
            } else if v["id"] == id {
                return v["result"]["errorText"].clone();
            }
        }
    };
    let b = e.url(HOSTS[0], "/b");
    assert_eq!(open(20, e.url(START, "/a"), "Fetch.continueRequest", json!({"url": b})), REFUSED);
    assert_eq!(open(30, b, "Fetch.failRequest", json!({"errorReason": "ConnectionRefused"})), "net::ERR_CONNECTION_REFUSED");
    assert_eq!(e.seen(), [""; 0]);
}

/// Вкладки одного контекста с одним адресом: отказ у каждой свой, переходят все.
#[test]
fn tabs_with_the_same_address() {
    let e = slow_env(&[HOSTS[1]], 200, Duration::from_millis(300));
    let (_c, mut s, first) = e.cdp("thread");
    let mut tabs = vec![first];
    for i in 0..3 {
        tabs.push(cdp::open_page(&mut s, 100 + 10 * i).1);
    }
    for (i, sid) in tabs.iter().enumerate() {
        cdp::send(&mut s, json!({"id": 20 + i, "sessionId": sid, "method": "Page.navigate", "params": {"url": e.url(HOSTS[0], "/a")}}));
    }
    let (mut replies, mut loaded) = (0, 0);
    while replies < tabs.len() || loaded < tabs.len() {
        let v = recv(&mut s);
        if v["id"].is_number() {
            assert_eq!(v["result"]["errorText"], "net::ERR_ABORTED", "{v}");
            replies += 1;
        }
        loaded += usize::from(v["method"] == "Page.loadEventFired");
    }
    for (i, sid) in tabs.iter().enumerate() {
        assert_eq!(eval(&mut s, 50 + i as i64, sid, "location.href"), e.url(HOSTS[1], "/a"));
    }
}

#[test]
fn create_target_with_the_address() {
    let e = env(&[HOSTS[1]], 200);
    let c = cdp::start_args(PROFILE, "thread", &e.args(), &[]);
    let mut s = connect(&c);
    let (_, r) = call(&mut s, 1, None, "Target.createTarget", json!({"url": e.url(HOSTS[0], "/a")}));
    let tid = r["result"]["targetId"].as_str().unwrap_or_else(|| panic!("{r}")).to_string();
    let (_, r) = call(&mut s, 2, None, "Target.getTargetInfo", json!({"targetId": tid}));
    assert_eq!(r["result"]["targetInfo"]["url"], e.url(HOSTS[1], "/a"));
}

#[test]
fn run_and_fetch() {
    let e = env(&[HOSTS[1], START], 200);
    let (from, to) = (e.url(HOSTS[0], "/a?b#c"), e.url(HOSTS[1], "/a?b#c"));
    let (ok, text) = e.untra(&["run", &from, "--eval", "location.href + ' ' + document.title"]);
    assert!(ok && text.contains(&format!("{to} GET /a?b")), "{text}");
    let (ok, text) = e.untra(&["run", &e.url(START, "/start"), "--eval", "document.getElementById('l').click()"]);
    assert!(ok, "{text}");
    assert_eq!(e.seen().last().unwrap(), &format!("GET {} /path/x?q=1", HOSTS[1]));
    for mode in [&["--mode", "request"][..], &[]] {
        let (ok, text) = e.untra(&[&["fetch", &from], mode].concat());
        assert!(ok && text.contains("GET /a?b"), "{text}");
    }
}

fn mcp(engine: &str) {
    let e = env(&[HOSTS[1], START], 200);
    let mut m = Mcp::start_in(engine, PROFILE, &e.args());
    let (err, text, meta) = m.call("navigate", json!({"url": e.url(HOSTS[0], "/a")}));
    assert!(!err, "{text}");
    assert_eq!(meta["url"], e.url(HOSTS[1], "/a"));
    let (err, text, _) = m.call("navigate", json!({"url": e.url(START, "/start")}));
    assert!(!err, "{text}");
    let (_, snapshot, _) = m.call("snapshot", json!({}));
    let (err, text, _) = m.call("click", json!({"ref": ref_of(&snapshot, "go")}));
    assert!(!err, "{text}");
    let (_, text, _) = m.call("evaluate", json!({"expression": "location.href"}));
    assert!(text.contains(&e.url(HOSTS[1], "/path/x?q=1#frag")), "{text}");
}

#[test]
fn mcp_thread() {
    mcp("thread");
}

#[cfg(unix)]
#[test]
fn mcp_process() {
    mcp("process");
}
