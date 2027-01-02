//! Пауза вкладки, открытой страницей (`Target.setAutoAttach {waitForDebuggerOnStart}`): её первый документ не
//! запрашивается, пока каждая ждущая сессия не пришлёт `Runtime.runIfWaitingForDebugger` или не закроется
//! (`RequestThrottle`, `content/browser/devtools/protocol/target_handler.cc`; отличия — SPEC).

use std::net::TcpStream;
use std::time::Duration;

use serde_json::{Value, json};

use super::cdp::{Cdp, call, connect, eval, recv, send, start_args};
use super::cdp_target_changed::{CHANGED, PROFILE, Site, open_windows, opener, popup, settle, until};

const ATTACHED: &str = "Target.attachedToTarget";
const RUN: &str = "Runtime.runIfWaitingForDebugger";
const PAUSED: &str = "Fetch.requestPaused";

#[track_caller]
fn asked(site: &Site, path: &str) {
    assert!(site.wait(Duration::from_secs(20), |s| s.asked.iter().any(|p| p == path)), "{path} не запрошен");
}

/// Запроса нет и за полсекунды: все стороны успели бы его начать.
#[track_caller]
fn not_asked(site: &Site, path: &str, when: &str) {
    assert!(!site.wait(Duration::from_millis(500), |s| s.asked.iter().any(|p| p == path)), "{path} запрошен: {when}");
}

fn auto_attach(s: &mut TcpStream, id: i64, on: bool, wait: bool) -> Vec<Value> {
    let (evs, r) = call(s, id, None, "Target.setAutoAttach", json!({"autoAttach": on, "waitForDebuggerOnStart": wait, "flatten": true}));
    assert!(r["error"].is_null(), "{r}");
    evs
}

/// Сессия, автоприсоединённая к вкладке `id`.
#[track_caller]
fn attached(s: &mut TcpStream, evs: &mut Vec<Value>, id: &str, waiting: bool) -> String {
    let to = |e: &Value| e["method"] == ATTACHED && e["params"]["targetInfo"]["targetId"] == id;
    until(s, evs, to);
    let p = &evs.iter().find(|e| to(e)).unwrap()["params"];
    assert_eq!(p["waitingForDebugger"], waiting, "{p}");
    p["sessionId"].as_str().unwrap().to_string()
}

/// Соединение открывателя с автоприсоединением и ссылка `_blank` на `path`, нажатая в нём: (соединение, сессия
/// открывателя, вкладка, её сессия).
fn paused_popup(cdp: &Cdp, site: &Site, path: &str) -> (TcpStream, String, String, String) {
    let (mut s, tid, sid) = opener(cdp, site, "/links");
    auto_attach(&mut s, 10, true, true);
    let mut evs = open_windows(&mut s, 20, &sid, &[(path, "noopener")]);
    until(&mut s, &mut evs, |e| e["method"] == "Target.targetCreated");
    let id = popup(&evs, &tid);
    let own = attached(&mut s, &mut evs, &id, true);
    (s, sid, id, own)
}

fn ok(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> Vec<Value> {
    let (evs, r) = call(s, id, Some(sid), method, params);
    assert!(r["error"].is_null(), "{method}: {r}");
    evs
}

/// Настройки сессии, сделанные на паузе, действуют на первый документ; второй `setAutoAttach` без паузы стоящую вкладку не
/// отпускает.
fn document_waits_for_run(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, sid, id, own) = paused_popup(&cdp, &site, "/about");
    not_asked(&site, "/about", "на паузе");
    ok(&mut s, 30, &own, "Network.enable", json!({}));
    ok(&mut s, 31, &own, "Network.setExtraHTTPHeaders", json!({"headers": {"x-q": "1"}}));
    ok(&mut s, 32, &own, "Page.addScriptToEvaluateOnNewDocument", json!({"source": "window.ini = (window.ini || 0) + 1"}));
    auto_attach(&mut s, 33, true, false);
    not_asked(&site, "/about", "второй setAutoAttach");
    assert_eq!(eval(&mut s, 34, &sid, "1 + 1"), 2);
    let mut evs = ok(&mut s, 35, &own, RUN, json!({}));
    asked(&site, "/about");
    until(&mut s, &mut evs, |e| e["method"] == CHANGED && e["params"]["targetInfo"]["targetId"] == id);
    let heads: Vec<String> = site.shared.0.lock().unwrap().heads.iter().filter(|h| h.starts_with("get /about ")).cloned().collect();
    assert!(heads.len() == 1 && heads[0].contains("\r\nx-q: 1\r\n"), "{heads:?}");
    settle(&mut s, 36, &own);
    assert_eq!(eval(&mut s, 37, &own, "[location.pathname, window.ini].join()"), "/about,1");
}

/// Перехват, включённый на паузе, получает запрос документа — после неё.
fn fetch_enabled_on_pause_gets_document() {
    let (site, cdp) = (Site::start(), start_args(PROFILE, "thread", &[], &[]));
    let (mut s, _, _, own) = paused_popup(&cdp, &site, "/about");
    let mut evs = ok(&mut s, 30, &own, "Fetch.enable", json!({}));
    std::thread::sleep(Duration::from_millis(500));
    evs.extend(settle(&mut s, 31, &own));
    assert!(!evs.iter().any(|e| e["method"] == PAUSED), "перехвачен на паузе: {evs:#?}");
    let mut evs = ok(&mut s, 32, &own, RUN, json!({}));
    until(&mut s, &mut evs, |e| e["method"] == PAUSED);
    let p = &evs.iter().find(|e| e["method"] == PAUSED).unwrap()["params"];
    assert_eq!((p["request"]["url"].clone(), p["resourceType"].as_str()), (json!(site.url("/about")), Some("Document")), "{p}");
    not_asked(&site, "/about", "запрос перехвачен");
    ok(&mut s, 33, &own, "Fetch.continueRequest", json!({"requestId": p["requestId"]}));
    asked(&site, "/about");
}

/// Ждать некого: автоприсоединения нет или оно без паузы.
fn without_pause_loads_at_once(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, tid, sid) = opener(&cdp, &site, "/links");
    open_windows(&mut s, 20, &sid, &[("/alone", "noopener")]);
    asked(&site, "/alone");
    auto_attach(&mut s, 30, true, false);
    let mut evs = open_windows(&mut s, 31, &sid, &[("/free", "noopener")]);
    let id = popup(&evs, &tid);
    attached(&mut s, &mut evs, &id, false);
    asked(&site, "/free");
}

/// Ждущий клиент ушёл, не сняв паузы: вкладка грузится.
fn disconnect_releases_window(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, tid, sid) = opener(&cdp, &site, "/links");
    let mut other = connect(&cdp);
    auto_attach(&mut other, 1, true, true);
    let mut evs = open_windows(&mut s, 20, &sid, &[("/about", "noopener")]);
    let id = popup(&evs, &tid);
    attached(&mut other, &mut Vec::new(), &id, true);
    not_asked(&site, "/about", "клиент ещё здесь");
    drop(other);
    asked(&site, "/about");
    until(&mut s, &mut evs, |e| e["method"] == CHANGED && e["params"]["targetInfo"]["url"] == site.url("/about"));
}

/// `autoAttach: false` отсоединяет ждущую сессию и тем снимает паузу.
fn auto_attach_off_releases_window(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, _, _, own) = paused_popup(&cdp, &site, "/about");
    not_asked(&site, "/about", "на паузе");
    let evs = auto_attach(&mut s, 30, false, false);
    assert!(evs.iter().any(|e| e["method"] == "Target.detachedFromTarget" && e["params"]["sessionId"] == own), "{evs:#?}");
    asked(&site, "/about");
}

/// Две ждущие сессии разных клиентов: нужны обе.
fn both_waiting_sessions_must_run(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let mut other = connect(&cdp);
    auto_attach(&mut other, 1, true, true);
    let (mut s, _, id, own) = paused_popup(&cdp, &site, "/about");
    let second = attached(&mut other, &mut Vec::new(), &id, true);
    ok(&mut s, 30, &own, RUN, json!({}));
    not_asked(&site, "/about", "вторая сессия ждёт");
    ok(&mut other, 2, &second, RUN, json!({}));
    asked(&site, "/about");
}

/// Соединение с паузой занято долгой командой и о вкладке ещё не знает: его ждут, сколько бы это ни длилось.
fn busy_connection_is_waited_for(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, tid, sid) = opener(&cdp, &site, "/links");
    let mut other = connect(&cdp);
    auto_attach(&mut other, 1, true, true);
    send(&mut other, json!({"id": 2, "method": "Target.createTarget", "params": {"url": site.url("/slow")}}));
    asked(&site, "/slow");
    let evs = open_windows(&mut s, 20, &sid, &[("/about", "noopener")]);
    let id = popup(&evs, &tid);
    not_asked(&site, "/about", "соединение о вкладке не знает");
    site.release();
    let mut evs = Vec::new();
    let second = attached(&mut other, &mut evs, &id, true);
    until(&mut other, &mut evs, |e| e["id"] == 2);
    not_asked(&site, "/about", "сессия ждёт");
    ok(&mut other, 3, &second, RUN, json!({}));
    asked(&site, "/about");
}

/// То же соединение оборвано, так и не узнав о вкладке: его больше не ждут.
fn busy_connection_gone_releases_window(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, _, sid) = opener(&cdp, &site, "/links");
    let mut other = connect(&cdp);
    auto_attach(&mut other, 1, true, true);
    send(&mut other, json!({"id": 2, "method": "Target.createTarget", "params": {"url": site.url("/held")}}));
    asked(&site, "/held");
    open_windows(&mut s, 20, &sid, &[("/about", "noopener")]);
    not_asked(&site, "/about", "соединение о вкладке не знает");
    drop(other);
    asked(&site, "/about");
    assert!(!site.served("/held"), "команда кончилась раньше");
}

/// Клиент со стоящей вкладкой оборван во время своей долгой команды: её конца вкладка не ждёт.
fn client_gone_during_its_command_releases_window(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, tid, sid) = opener(&cdp, &site, "/links");
    let mut other = connect(&cdp);
    auto_attach(&mut other, 1, true, true);
    let evs = open_windows(&mut s, 20, &sid, &[("/about", "noopener")]);
    attached(&mut other, &mut Vec::new(), &popup(&evs, &tid), true);
    send(&mut other, json!({"id": 2, "method": "Target.createTarget", "params": {"url": site.url("/held")}}));
    asked(&site, "/held");
    not_asked(&site, "/about", "клиент ещё здесь");
    drop(other);
    assert!(site.wait(Duration::from_secs(2), |s| s.asked.iter().any(|p| p == "/about")), "вкладка ждёт чужую команду");
    assert!(!site.served("/held"), "команда кончилась раньше");
}

/// Отсоединение ждущей сессии отпускает вкладку. В Chrome она стояла бы дальше (SPEC).
fn detach_releases_window(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, _, _, own) = paused_popup(&cdp, &site, "/about");
    not_asked(&site, "/about", "на паузе");
    let (evs, r) = call(&mut s, 30, None, "Target.detachFromTarget", json!({"sessionId": own}));
    assert!(r["error"].is_null(), "{r}");
    assert!(evs.iter().any(|e| e["method"] == "Target.detachedFromTarget" && e["params"]["sessionId"] == own), "{evs:#?}");
    asked(&site, "/about");
}

/// Запроса у `about:blank` нет — и ждать ему нечего: документ готов до `runIfWaitingForDebugger`.
fn blank_window_does_not_wait(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, tid, sid) = opener(&cdp, &site, "/links");
    auto_attach(&mut s, 10, true, true);
    let mut evs = open_windows(&mut s, 20, &sid, &[("about:blank", "noopener")]);
    let id = popup(&evs, &tid);
    let own = attached(&mut s, &mut evs, &id, true);
    until(&mut s, &mut evs, |e| e["method"] == CHANGED && e["params"]["targetInfo"]["targetId"] == id && e["params"]["targetInfo"]["url"] == "about:blank");
    assert_eq!(eval(&mut s, 30, &own, "location.href"), "about:blank");
    ok(&mut s, 31, &own, RUN, json!({}));
    assert_eq!(eval(&mut s, 32, &sid, "1 + 1"), 2);
}

/// Навигация клиента на паузе заменяет ждущую: адрес окна не запрашивается и после паузы.
fn navigate_on_pause_replaces_window_address(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, _, _, own) = paused_popup(&cdp, &site, "/about");
    let (_, r) = call(&mut s, 30, Some(&own), "Page.navigate", json!({"url": site.url("/next")}));
    assert!(r["error"].is_null() && r["result"]["errorText"].is_null(), "{r}");
    asked(&site, "/next");
    ok(&mut s, 31, &own, RUN, json!({}));
    not_asked(&site, "/about", "навигация его заменила");
    assert_eq!(eval(&mut s, 32, &own, "location.pathname"), "/next");
}

/// Перезагрузка на паузе: окно стоит дальше, затем грузит свой адрес — один раз, как перезагрузку, с реферером ссылки
/// (`NavigationControllerImpl::Reload`, `pending_entry_`).
fn reload_on_pause_keeps_window_address(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, _, _, own) = paused_popup(&cdp, &site, "/about");
    ok(&mut s, 30, &own, "Page.reload", json!({}));
    not_asked(&site, "/about", "перезагрузка на паузе");
    let mut evs = ok(&mut s, 31, &own, RUN, json!({}));
    asked(&site, "/about");
    until(&mut s, &mut evs, |e| e["method"] == CHANGED && e["params"]["targetInfo"]["url"] == site.url("/about"));
    settle(&mut s, 32, &own);
    let heads: Vec<String> = site.shared.0.lock().unwrap().heads.iter().filter(|h| h.starts_with("get /about ")).cloned().collect();
    assert_eq!(heads.len(), 1, "{heads:?}");
    for h in ["cache-control: max-age=0".to_string(), format!("referer: {}", site.url("/links"))] {
        assert!(heads[0].contains(&format!("\r\n{h}\r\n")), "нет {h}: {}", heads[0]);
    }
    assert_eq!(eval(&mut s, 33, &own, "[location.pathname, history.length].join()"), "/about,1");
}

/// Опрос записи экрана держит замок цели, пока поток страницы занят скриптом, и пауза снимается в это время: вкладка
/// грузится без новых команд.
fn screencast_does_not_lose_release(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, _, _, own) = paused_popup(&cdp, &site, "/about");
    ok(&mut s, 30, &own, "Page.startScreencast", json!({}));
    // Не сразу: нулевой таймер успел бы исполниться внутри самой команды.
    let busy = "setTimeout(() => { const t = Date.now(); while (Date.now() - t < 1500); }, 300); 0";
    assert_eq!(eval(&mut s, 31, &own, busy), 0);
    std::thread::sleep(Duration::from_millis(700));
    ok(&mut s, 32, &own, RUN, json!({}));
    asked(&site, "/about");
}

/// Вкладка закрыта на паузе: запроса не будет, открыватель и следующие вкладки работают.
fn window_closed_on_pause(engine: &str) {
    let (site, cdp) = (Site::start(), start_args(PROFILE, engine, &[], &[]));
    let (mut s, sid, id, own) = paused_popup(&cdp, &site, "/about");
    let (mut evs, r) = call(&mut s, 30, None, "Target.closeTarget", json!({"targetId": id}));
    assert_eq!(r["result"]["success"], true, "{r}");
    until(&mut s, &mut evs, |e| e["method"] == "Target.targetDestroyed" && e["params"]["targetId"] == id);
    assert!(evs.iter().any(|e| e["method"] == "Target.detachedFromTarget" && e["params"]["sessionId"] == own), "{evs:#?}");
    not_asked(&site, "/about", "вкладка закрыта");
    assert_eq!(eval(&mut s, 31, &sid, "1 + 1"), 2);
    let mut evs = open_windows(&mut s, 32, &sid, &[("/next", "noopener")]);
    while !evs.iter().any(|e| e["method"] == ATTACHED) {
        evs.push(recv(&mut s));
    }
    let next = evs.iter().find(|e| e["method"] == ATTACHED).unwrap()["params"]["sessionId"].as_str().unwrap().to_string();
    ok(&mut s, 33, &next, RUN, json!({}));
    asked(&site, "/next");
}

/// `Fetch.*` у страницы в процессе движка нет (долг, SPEC).
#[test]
fn fetch_enabled_on_pause_gets_document_thread() {
    fetch_enabled_on_pause_gets_document();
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
    document_waits_for_run,
    without_pause_loads_at_once,
    disconnect_releases_window,
    auto_attach_off_releases_window,
    both_waiting_sessions_must_run,
    busy_connection_is_waited_for,
    busy_connection_gone_releases_window,
    client_gone_during_its_command_releases_window,
    detach_releases_window,
    blank_window_does_not_wait,
    navigate_on_pause_replaces_window_address,
    reload_on_pause_keeps_window_address,
    screencast_does_not_lose_release,
    window_closed_on_pause,
);
