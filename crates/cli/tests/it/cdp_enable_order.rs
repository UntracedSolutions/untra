//! `untra cdp`: что приходит сессии, включившей домен после другой, и в каком порядке: накопленное — целиком, один раз,
//! только ей и раньше ответа (`V8RuntimeAgentImpl::enable`, `InspectorLogAgent::enable`,
//! `InspectorPageAgent::setLifecycleEventsEnabled`). Оба режима: поток и процесс-движок.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use serde_json::{Value, json};

use super::cdp_runtime_preview::{call, connect, open_page, recv, send, start};

/// Страница с сообщениями консоли; картинки нет (404) — запись `Log`.
const PAGE: &str = "<!DOCTYPE html><title>p</title><script>console.log('one'); console.log('two')</script><img src=\"/missing\">";

fn site() -> u16 {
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
                let (status, body) = if data.starts_with(b"GET / ") { ("200 OK", PAGE) } else { ("404 Not Found", "") };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    port
}

/// Вторая сессия той же вкладки.
fn second_session(s: &mut TcpStream) -> String {
    let mut browser = |id: i64, method: &str, params: Value| {
        send(s, json!({"id": id, "method": method, "params": params}));
        loop {
            let v = recv(s);
            if v["id"] == id {
                return v["result"].clone();
            }
        }
    };
    let all = browser(900, "Target.getTargets", json!({}));
    let tid = all["targetInfos"].as_array().unwrap().iter().find(|t| t["type"] == "page" && t["attached"] == true).unwrap()["targetId"].clone();
    browser(901, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}))["sessionId"].as_str().unwrap().to_string()
}

/// События по порядку: сессия и суть — сообщение консоли, `context`, адрес записи `Log`, имя вехи.
fn told(evs: &[Value]) -> Vec<(String, String)> {
    let what = |e: &Value| {
        let p = &e["params"];
        Some(match e["method"].as_str()? {
            "Runtime.consoleAPICalled" => p["args"][0]["value"].as_str()?.to_string(),
            "Runtime.executionContextCreated" => "context".to_string(),
            "Log.entryAdded" => format!("/{}", p["entry"]["url"].as_str()?.rsplit('/').next()?),
            "Page.lifecycleEvent" => p["name"].as_str()?.to_string(),
            _ => return None,
        })
    };
    evs.iter().filter_map(|e| Some((e["sessionId"].as_str()?.to_string(), what(e)?))).collect()
}

fn of(sid: &str, what: &[&str]) -> Vec<(String, String)> {
    what.iter().map(|w| (sid.to_string(), w.to_string())).collect()
}

/// Вкладка с загруженной страницей: первая сессия всё включила заранее и видела вживую `(сессии, её события)`.
fn loaded(s: &mut TcpStream, port: u16) -> (String, String, Vec<(String, String)>) {
    let sid = open_page(s);
    for (id, m, p) in [(5, "Page.enable", json!({})), (6, "Runtime.enable", json!({})), (7, "Log.enable", json!({})), (8, "Page.setLifecycleEventsEnabled", json!({"enabled": true}))] {
        call(s, id, &sid, m, p);
    }
    let sid2 = second_session(s);
    let (mut evs, r) = call(s, 9, &sid, "Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/")}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    // Тишина сети бывает и у прежнего `about:blank`: ждать вехи этого документа.
    let loader = r["result"]["loaderId"].clone();
    let own = |evs: &[Value], name: &str| evs.iter().any(|e| e["params"]["name"] == name && e["params"]["loaderId"] == loader);
    let has = |evs: &[Value], hit: &dyn Fn(&Value) -> bool| evs.iter().any(hit);
    while !(has(&evs, &|e| e["method"] == "Log.entryAdded" && e["params"]["entry"]["url"].as_str().is_some_and(|u| u.ends_with("/missing"))) && own(&evs, "load") && own(&evs, "networkIdle")) {
        evs.push(recv(s));
    }
    // `load` держит картинка, а её запрос — в счёте тишины (`IdlenessDetector::OnDidLoadResource` — в той же задаче, что
    // ведёт к `load`): «networkIdle» позже. Раньше `load` у Chrome она бывает, когда его держит не запрос кадра
    // (навигация `<iframe>`), — здесь такого нет.
    let at = |name: &str| evs.iter().position(|e| e["params"]["name"] == name && e["params"]["loaderId"] == loader);
    assert!(at("load") < at("networkIdle"), "{:?}", told(&evs));
    (sid, sid2, told(&evs))
}

/// Команда второй сессии: события до её ответа. Следом пробная команда первой: ей из повтора не досталось ничего.
fn enable(s: &mut TcpStream, id: i64, sid: &str, sid2: &str, method: &str, params: Value) -> Vec<(String, String)> {
    let (evs, _) = call(s, id, sid2, method, params);
    let (late, _) = call(s, id + 1, sid, "Runtime.evaluate", json!({"expression": "0"}));
    assert_eq!(told(&late), [], "{method}: после ответа");
    told(&evs)
}

/// Весь буфер достаётся каждой сессии: сначала контекст, потом сообщения; повторное включение молчит, после
/// выключения всё повторяется.
fn runtime_replays_to_each_session(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (sid, sid2, _) = loaded(&mut s, port);
    let all = of(&sid2, &["context", "one", "two"]);
    assert_eq!(enable(&mut s, 20, &sid, &sid2, "Runtime.enable", json!({})), all);
    assert_eq!(enable(&mut s, 22, &sid, &sid2, "Runtime.enable", json!({})), []);
    // Живое сообщение — обеим по разу.
    let (evs, _) = call(&mut s, 24, &sid, "Runtime.evaluate", json!({"expression": "console.log('three')"}));
    let (late, _) = call(&mut s, 25, &sid, "Runtime.evaluate", json!({"expression": "0"}));
    let mut live = told(&[evs, late].concat());
    live.sort();
    let mut both = [of(&sid, &["three"]), of(&sid2, &["three"])].concat();
    both.sort();
    assert_eq!(live, both);
    call(&mut s, 26, &sid2, "Runtime.disable", json!({}));
    assert_eq!(enable(&mut s, 27, &sid, &sid2, "Runtime.enable", json!({})), [all, of(&sid2, &["three"])].concat());
}

/// То же у `Log`: записи — каждой сессии, повторное включение молчит.
fn log_replays_to_each_session(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (sid, sid2, _) = loaded(&mut s, port);
    let first = enable(&mut s, 20, &sid, &sid2, "Log.enable", json!({}));
    assert_eq!(first.iter().filter(|e| e.1 == "/missing").count(), 1, "{first:?}");
    assert!(first.iter().all(|e| e.0 == sid2), "{first:?}");
    assert_eq!(enable(&mut s, 22, &sid, &sid2, "Log.enable", json!({})), []);
    call(&mut s, 24, &sid2, "Log.disable", json!({}));
    assert_eq!(enable(&mut s, 25, &sid, &sid2, "Log.enable", json!({})), first);
}

/// Наступившие вехи повторяются только включившей сессии и раньше ответа; порядок — `inspector_page_agent.cc:591-625`.
fn lifecycle_replays_to_own_session(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (sid, sid2, live) = loaded(&mut s, port);
    assert!(live.iter().all(|e| e.0 == sid), "{live:?}");
    let got = enable(&mut s, 20, &sid, &sid2, "Page.setLifecycleEventsEnabled", json!({"enabled": true}));
    assert!(got.iter().all(|e| e.0 == sid2), "{got:?} после {live:?}");
    let names: Vec<&str> = got.iter().map(|e| e.1.as_str()).collect();
    assert_eq!(&names[..3], ["commit", "DOMContentLoaded", "load"], "{names:?}");
    for n in &names {
        assert_eq!(names.iter().filter(|m| *m == n).count(), 1, "{names:?}");
        // «commit» живьём не шлётся — только повтором (`inspector_page_agent.cc:601`).
        assert_eq!(live.iter().any(|e| e.1 == *n), *n != "commit", "{n}: {live:?}");
    }
}

/// `load` новой вкладки, случившийся до `Page.enable` (отметка раньше `Timestamp`, спрошенного до неё), сессии не идёт: повтора у `Page` нет, а до включения агент
/// страницу не слушает (`InspectorPageAgent::enable`, `inspector_page_agent.cc:557`).
fn page_enable_skips_earlier_load(engine: &str) {
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let first = open_page(&mut s);
    for i in 0..40 {
        let id = 100 + i * 10;
        let mut root = |id: i64, method: &str, params: Value| {
            send(&mut s, json!({"id": id, "method": method, "params": params}));
            loop {
                let v = recv(&mut s);
                if v["id"] == id {
                    return v["result"].clone();
                }
            }
        };
        let tid = root(id, "Target.createTarget", json!({"url": "about:blank"}))["targetId"].clone();
        let sid = root(id + 1, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}))["sessionId"].as_str().unwrap().to_string();
        call(&mut s, id + 5, &sid, "Performance.enable", json!({}));
        let (_, r) = call(&mut s, id + 6, &sid, "Performance.getMetrics", json!({}));
        let before = r["result"]["metrics"].as_array().unwrap().iter().find(|m| m["name"] == "Timestamp").unwrap()["value"].as_f64().unwrap();
        let (mut evs, _) = call(&mut s, id + 2, &sid, "Page.enable", json!({}));
        evs.extend(call(&mut s, id + 3, &sid, "Runtime.evaluate", json!({"expression": "0"})).0);
        evs.extend(call(&mut s, id + 4, &first, "Runtime.evaluate", json!({"expression": "0"})).0);
        let early: Vec<&Value> = evs.iter().filter(|e| e["sessionId"] == *sid && e["method"] == "Page.loadEventFired" && e["params"]["timestamp"].as_f64().unwrap() < before).collect();
        assert!(early.is_empty(), "круг {i}: до {before}: {early:?}");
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

both_engines!(runtime_replays_to_each_session, log_replays_to_each_session, lifecycle_replays_to_own_session, page_enable_skips_earlier_load);
