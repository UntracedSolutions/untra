//! `untra cdp`: долги отсоединения и навигации, снятые с Chrome 157: `Page.documentOpened` и отметки «init», команды
//! отсоединённой сессии, ответы при закрытии цели, `about:` и `javascript:` в `Page.navigate`. Оба режима: поток и
//! процесс-движок.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use serde_json::{Value, json};

use super::cdp_runtime_preview::{call, call_raw, connect, eval, open_page, recv, send, start};

/// `/opened`: документ открыт заново в своём `DOMContentLoaded`; `/kid`: скрипт пишет в кадр; `/plain`: страница как есть.
const OPENED: &str = "<!DOCTYPE html><title>opened</title><p>a<script>document.addEventListener('DOMContentLoaded', () => { \
    document.open(); document.write('<p>b'); document.close(); });</script>";
const KID: &str = "<!DOCTYPE html><title>kid</title><iframe id=k name=kn></iframe><script>const d = k.contentDocument; \
    d.open(); d.write('<p>x'); d.close();</script>";
const PLAIN: &str = "<!DOCTYPE html><title>plain</title><p>keep";
const SCRIPT: &str = "window.X = 1";
/// Запросы из обработчиков `DOMContentLoaded` и `load` и из задачи после `load`.
/// `/shown-late` ждёт скрипт: `DOMContentLoaded` наступает после ответа на `Page.navigate`.
const SHOWN: &str = "<!DOCTYPE html><title>shown</title><script>\
    document.addEventListener('DOMContentLoaded', () => { fetch('/from-dcl') }); \
    addEventListener('load', () => { fetch('/from-load'); setTimeout(() => fetch('/after-load'), 0) });</script>";

static SHOWN_LATE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| format!("{SHOWN}<script src=/late.js></script>"));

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
                let path = String::from_utf8_lossy(&data).split(' ').nth(1).unwrap_or("/").to_string();
                if path == "/drop" {
                    // Соединение закрывается без ответа: навигация кончается ошибкой.
                    return std::thread::sleep(std::time::Duration::from_millis(1500));
                }
                let (status, body) = match path.as_str() {
                    "/opened" => ("200 OK", OPENED),
                    "/kid" => ("200 OK", KID),
                    "/plain" => ("200 OK", PLAIN),
                    "/x.js" => ("200 OK", SCRIPT),
                    "/shown" => ("200 OK", SHOWN),
                    "/shown-late" => ("200 OK", SHOWN_LATE.as_str()),
                    "/slow" => {
                        std::thread::sleep(std::time::Duration::from_millis(700));
                        ("200 OK", PLAIN)
                    }
                    "/late.js" => {
                        std::thread::sleep(std::time::Duration::from_millis(400));
                        ("200 OK", "")
                    }
                    _ => ("404 Not Found", ""),
                };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    port
}

/// Навигация и события после её ответа до `frameStoppedLoading`.
fn visit(s: &mut TcpStream, id: i64, sid: &str, url: &str) -> Vec<Value> {
    let (_, r) = call(s, id, sid, "Page.navigate", json!({"url": url}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    let mut evs = Vec::new();
    while evs.last().is_none_or(|e: &Value| e["method"] != "Page.frameStoppedLoading") {
        evs.push(recv(s));
    }
    evs
}

/// События `Page.*` кадра `frame`: имя (у вехи — её вид) и параметры.
fn page_events<'a>(evs: &'a [Value], frame: &str) -> Vec<(&'a str, &'a Value)> {
    let of = |p: &Value| p["frameId"] == frame || p["frame"]["id"] == frame;
    evs.iter()
        .filter(|e| of(&e["params"]))
        .map(|e| (e["params"]["name"].as_str().unwrap_or_else(|| e["method"].as_str().unwrap()), &e["params"]))
        .collect()
}

/// `document.open()` главного кадра: `documentOpened` вплотную перед своим «init», кадр — как у `frameNavigated`; отметки вех
/// растут от «init» навигации (съёмка 157).
fn main_document_opened(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    call(&mut s, 10, &sid, "Page.enable", json!({}));
    call(&mut s, 11, &sid, "Page.setLifecycleEventsEnabled", json!({"enabled": true}));
    let evs = visit(&mut s, 12, &sid, &format!("http://127.0.0.1:{port}/opened"));
    let main = evs.iter().find(|e| e["method"] == "Page.frameNavigated").unwrap()["params"]["frame"].clone();
    let got = page_events(&evs, main["id"].as_str().unwrap());
    let names: Vec<&str> = got.iter().map(|e| e.0).filter(|n| !n.starts_with("network")).collect();
    assert_eq!(names[..4], ["init", "Page.frameNavigated", "Page.documentOpened", "init"], "{names:?}");
    assert_eq!(got.iter().find(|e| e.0 == "Page.documentOpened").unwrap().1, &json!({"frame": main}));
    let marks: Vec<f64> = got.iter().filter(|e| ["init", "DOMContentLoaded", "load"].contains(&e.0)).map(|e| e.1["timestamp"].as_f64().unwrap()).collect();
    assert!(marks.len() >= 4 && marks.is_sorted(), "{names:?}: {marks:?}");
}

/// То же у подкадра, в который пишет родитель: адрес — нынешний адрес документа (Chrome ставит ему адрес родителя, у нас
/// это долг `dom`), остальное — как у его `frameNavigated`.
fn child_document_opened(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    call(&mut s, 10, &sid, "Page.enable", json!({}));
    call(&mut s, 11, &sid, "Page.setLifecycleEventsEnabled", json!({"enabled": true}));
    let evs = visit(&mut s, 12, &sid, &format!("http://127.0.0.1:{port}/kid"));
    let url = eval(&mut s, 13, &sid, "k.contentDocument.URL");
    let kid = evs.iter().find(|e| e["method"] == "Page.frameAttached").unwrap()["params"]["frameId"].as_str().unwrap();
    let got = page_events(&evs, kid);
    let at = got.iter().position(|e| e.0 == "Page.documentOpened").unwrap_or_else(|| panic!("{got:?}"));
    assert_eq!(got[at + 1].0, "init", "{got:?}");
    let opened = &got[at].1["frame"];
    assert_eq!((&opened["url"], &opened["name"], &opened["loaderId"]), (&url, &json!("kn"), &got[at + 1].1["loaderId"]), "{opened}");
    let navigated = &got[..at].iter().rfind(|e| e.0 == "Page.frameNavigated").unwrap_or_else(|| panic!("{got:?}")).1["frame"];
    for k in ["id", "parentId", "loaderId", "name", "mimeType"] {
        assert_eq!(opened[k], navigated[k], "{k}");
    }
}

/// Событию нужен `Page.enable`, но не `setLifecycleEventsEnabled`.
fn document_opened_needs_page_only(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    call(&mut s, 10, &sid, "Page.enable", json!({}));
    visit(&mut s, 12, &sid, &format!("http://127.0.0.1:{port}/plain"));
    let mut opened = |id: i64| {
        let (mut evs, _) = call(&mut s, id, &sid, "Runtime.evaluate", json!({"expression": "document.open(); document.write('<p>z'); document.close()"}));
        evs.extend(call(&mut s, id + 1, &sid, "Page.disable", json!({})).0);
        evs.iter().filter_map(|e| e["method"].as_str().filter(|m| ["Page.documentOpened", "Page.lifecycleEvent"].contains(m)).map(str::to_string)).collect::<Vec<_>>()
    };
    assert_eq!(opened(20), ["Page.documentOpened"]);
    assert_eq!(opened(30), [""; 0]);
}

/// `about:` узнаётся по разобранному адресу: у документа нет запроса, поэтому его `loaderId` — не `requestId` ни первого
/// подресурса, ни тела (ошибка — съёмка 157 на `about:blank`). У ответа `fetch`, который страница не прочла, тела нет, у
/// скрипта есть — съёмка 157 на странице `http:`; с `about:blank` запросы к 127.0.0.1 у Chrome кончились
/// `net::ERR_FAILED`, у нас проходят (долг, SPEC.md).
fn about_has_no_request(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    call(&mut s, 10, &sid, "Page.enable", json!({}));
    call(&mut s, 11, &sid, "Network.enable", json!({}));
    for (i, url) in ["about:blank", "About:blank", " about:blank"].into_iter().enumerate() {
        let id = 100 * (i as i64 + 1);
        visit(&mut s, id, &sid, &format!("http://127.0.0.1:{port}/plain"));
        let evs = visit(&mut s, id + 1, &sid, url);
        let frame = &evs.iter().find(|e| e["method"] == "Page.frameNavigated").unwrap()["params"]["frame"];
        assert_eq!(frame["url"], "about:blank", "{url:?}");
        let loader = frame["loaderId"].clone();
        let expression = format!("fetch('http://127.0.0.1:{port}/plain', {{mode: 'no-cors'}}).then(r => r.type)");
        let (mut evs, _) = call(&mut s, id + 2, &sid, "Runtime.evaluate", json!({"expression": expression, "awaitPromise": true}));
        while !evs.iter().any(|e| e["method"] == "Network.loadingFinished") {
            evs.push(recv(&mut s));
        }
        let sent = &evs.iter().find(|e| e["method"] == "Network.requestWillBeSent").unwrap()["params"];
        assert_eq!(sent["loaderId"], loader, "{url:?}");
        assert_ne!(sent["requestId"], loader, "{url:?}");
        let (_, r) = call_raw(&mut s, id + 3, &sid, "Network.getResponseBody", json!({"requestId": loader}));
        assert_eq!(r["error"], json!({"code": -32000, "message": "No resource with given identifier found"}), "{url:?}: {r}");
        let (_, r) = call_raw(&mut s, id + 4, &sid, "Network.getResponseBody", json!({"requestId": sent["requestId"]}));
        // Документ HTML непрозрачному запросу не отдан (ORB): тело пусто (съёмка Chrome 157).
        assert_eq!(r["result"], json!({"body": "", "base64Encoded": false}), "{url:?}: {r}");
        let expression = format!(
            "new Promise(r => {{ const s = document.createElement('script'); s.src = 'http://127.0.0.1:{port}/x.js'; s.onload = r; document.head.append(s) }})"
        );
        let (mut evs, _) = call(&mut s, id + 5, &sid, "Runtime.evaluate", json!({"expression": expression, "awaitPromise": true}));
        while !evs.iter().any(|e| e["method"] == "Network.loadingFinished") {
            evs.push(recv(&mut s));
        }
        let script = &evs.iter().find(|e| e["method"] == "Network.requestWillBeSent").unwrap()["params"];
        let (_, r) = call(&mut s, id + 6, &sid, "Network.getResponseBody", json!({"requestId": script["requestId"]}));
        assert_eq!(r["result"], json!({"body": SCRIPT, "base64Encoded": false}), "{url:?}: {r}");
    }
}

/// Запросы среди событий жизненного цикла — по моментам: из обработчика — до события, которое он обслуживал, из задачи
/// после `load` — после `loadEventFired` (съёмка 157). Только процесс движка: на потоке запрос рассылает начавший его поток,
/// не видя события, случившегося раньше в том же отрезке цикла (долг, SPEC.md).
#[cfg(unix)]
#[test]
fn requests_among_lifecycle() {
    let port = site();
    let cdp = start("process");
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    call(&mut s, 10, &sid, "Page.enable", json!({}));
    call(&mut s, 11, &sid, "Network.enable", json!({}));
    call(&mut s, 12, &sid, "Page.setLifecycleEventsEnabled", json!({"enabled": true}));
    for (i, path) in ["/shown", "/shown-late"].into_iter().enumerate() {
        let mut evs = visit(&mut s, 20 + i as i64, &sid, &format!("http://127.0.0.1:{port}{path}"));
        let sent = |e: &Value, p: &str| e["method"] == "Network.requestWillBeSent" && e["params"]["request"]["url"].as_str().unwrap().ends_with(p);
        while !evs.iter().any(|e| sent(e, "/after-load")) {
            evs.push(recv(&mut s));
        }
        let got: Vec<&str> = evs
            .iter()
            .filter_map(|e| {
                let requests = ["/from-dcl", "/from-load", "/after-load"];
                let marks = ["Page.domContentEventFired", "Page.loadEventFired"];
                requests.into_iter().find(|p| sent(e, p)).or_else(|| marks.into_iter().find(|m| e["method"] == *m))
            })
            .collect();
        assert_eq!(got, ["/from-dcl", "Page.domContentEventFired", "/from-load", "Page.loadEventFired", "/after-load"], "{path}");
    }
}

/// `javascript:` в `Page.navigate` — не навигация: ошибка без `loaderId`; у скрипта, не вернувшего строки,
/// событий нет, документ и история прежние (съёмка 157).
fn script_address_keeps_the_page(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    call(&mut s, 10, &sid, "Page.enable", json!({}));
    call(&mut s, 11, &sid, "Network.enable", json!({}));
    let mut evs = visit(&mut s, 12, &sid, &format!("http://127.0.0.1:{port}/plain"));
    // Значок сайта грузится независимо от `load`: его события — до проверяемых адресов.
    let icon = |evs: &[Value]| {
        let of = |e: &&Value| e["method"] == "Network.requestWillBeSent" && e["params"]["request"]["url"].as_str().unwrap().ends_with("/favicon.ico");
        let id = &evs.iter().find(of)?["params"]["requestId"];
        let end = |e: &&Value| e["method"] == "Network.loadingFinished" || e["method"] == "Network.loadingFailed";
        evs.iter().filter(end).find(|e| &e["params"]["requestId"] == id).map(|_| ())
    };
    while icon(&evs).is_none() {
        evs.push(recv(&mut s));
    }
    let (_, before) = call(&mut s, 13, &sid, "Page.getNavigationHistory", json!({}));
    let (_, tree) = call(&mut s, 14, &sid, "Page.getFrameTree", json!({}));
    let frame = &tree["result"]["frameTree"]["frame"];
    for (i, url) in ["javascript:void(0)", "JavaScript:void 0", " javascript:void(0)"].into_iter().enumerate() {
        let id = 100 * (i as i64 + 1);
        let (mut evs, r) = call(&mut s, id, &sid, "Page.navigate", json!({"url": url}));
        assert_eq!(r["result"], json!({"frameId": frame["id"], "errorText": "net::ERR_ABORTED"}), "{url:?}");
        let (more, after) = call(&mut s, id + 1, &sid, "Page.getNavigationHistory", json!({}));
        evs.extend(more);
        assert!(evs.is_empty(), "{url:?}: {evs:?}");
        assert_eq!(after["result"], before["result"], "{url:?}");
        let (_, now) = call(&mut s, id + 2, &sid, "Page.getFrameTree", json!({}));
        assert_eq!(&now["result"]["frameTree"]["frame"], frame, "{url:?}");
        assert_eq!(eval(&mut s, id + 3, &sid, "document.title + document.querySelector('p').textContent"), "plainkeep", "{url:?}");
    }
}

/// Клиент оборвался, пока сервер держит ответ на его навигацию: фиксацию и `load` получает второй клиент вкладки.
fn navigation_outlives_its_client(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let (mut gone, mut s) = (connect(&cdp), connect(&cdp));
    let sid = open_page(&mut gone);
    // Ответ на `id` браузерной команды.
    let ask = |s: &mut TcpStream, id: i64, method: &str, params: Value| {
        send(s, json!({"id": id, "method": method, "params": params}));
        loop {
            let v = recv(s);
            if v["id"] == id {
                return v["result"].clone();
            }
        }
    };
    let targets = ask(&mut gone, 8, "Target.getTargets", json!({}));
    let page = targets["targetInfos"].as_array().unwrap().iter().find(|t| t["attached"] == true).unwrap()["targetId"].clone();
    let other = ask(&mut s, 2, "Target.attachToTarget", json!({"targetId": page, "flatten": true}))["sessionId"].as_str().unwrap().to_string();
    call(&mut s, 3, &other, "Page.enable", json!({}));
    let url = format!("http://127.0.0.1:{port}/slow");
    send(&mut gone, json!({"id": 9, "sessionId": sid, "method": "Page.navigate", "params": {"url": url}}));
    std::thread::sleep(std::time::Duration::from_millis(250));
    drop(gone);
    let mut evs = Vec::new();
    while evs.last().is_none_or(|e: &Value| e["method"] != "Page.loadEventFired") {
        evs.push(recv(&mut s));
    }
    let navigated = evs.iter().find(|e| e["method"] == "Page.frameNavigated").unwrap_or_else(|| panic!("{evs:?}"));
    assert_eq!(navigated["params"]["frame"]["url"], url);
}

/// Навигация `Target.createTarget` не удалась: сессия, которую к новой цели успел присоединить другой клиент, получает
/// отсоединение, а клиент, не видевший `targetCreated`, — ни его, ни `targetDestroyed`.
fn failed_create_ends_its_sessions(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let (mut a, mut b) = (connect(&cdp), connect(&cdp));
    // События до ответа на `id` и сам ответ.
    let ask = |s: &mut TcpStream, id: i64, method: &str, params: Value| {
        send(s, json!({"id": id, "method": method, "params": params}));
        let mut evs = Vec::new();
        loop {
            let v = recv(s);
            if v["id"] == id {
                return (evs, v);
            }
            evs.push(v);
        }
    };
    let ids = |r: &Value| -> Vec<String> {
        r["result"]["targetInfos"].as_array().unwrap().iter().map(|t| t["targetId"].as_str().unwrap().to_string()).collect()
    };
    ask(&mut a, 1, "Target.setDiscoverTargets", json!({"discover": true}));
    let old = ids(&ask(&mut b, 1, "Target.getTargets", json!({})).1);
    send(&mut a, json!({"id": 2, "method": "Target.createTarget", "params": {"url": format!("http://127.0.0.1:{port}/drop")}}));
    let new = loop {
        let now = ids(&ask(&mut b, 2, "Target.getTargets", json!({})).1);
        if let Some(t) = now.into_iter().find(|t| !old.contains(t)) {
            break t;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let sid = ask(&mut b, 3, "Target.attachToTarget", json!({"targetId": new, "flatten": true})).1["result"]["sessionId"].clone();
    assert!(sid.is_string(), "{sid}");
    send(&mut b, json!({"id": 4, "sessionId": sid, "method": "Runtime.evaluate", "params": {"expression": "new Promise(() => {})", "awaitPromise": true}}));
    let end = loop {
        let v = recv(&mut b);
        if v["method"] == "Target.detachedFromTarget" {
            break v;
        }
    };
    assert_eq!(end["params"], json!({"sessionId": sid, "targetId": new}));
    let mut seen = Vec::new();
    let reply = loop {
        let v = recv(&mut a);
        if v["id"] == 2 {
            break v;
        }
        seen.push(v);
    };
    assert!(reply["error"].is_object(), "{reply}");
    seen.extend(ask(&mut a, 3, "Target.getTargets", json!({})).0);
    assert!(!seen.iter().any(|e| e.to_string().contains(&new)), "{seen:?}");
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

both!(main_document_opened, child_document_opened, document_opened_needs_page_only, about_has_no_request, script_address_keeps_the_page, navigation_outlives_its_client, failed_create_ends_its_sessions);
