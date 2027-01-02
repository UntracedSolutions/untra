//! `untra cdp`: домен `Log` (`Log.entryAdded` для сообщений браузера) и расхождения `Runtime` с Chrome по набору
//! Playwright (`tmp/s-pw`). Оба режима: поток и процесс-движок.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use serde_json::{Value, json};

use super::cdp_runtime_preview::{call, call_raw, connect, connect_to, navigate_wait, open_page, recv, send, start};

const BIND: &str = "<!DOCTYPE html><title>bind</title><script>window.seen = typeof tool; if (window.tool) tool('from script')</script>";
const FRAME: &str = "<!DOCTYPE html><title>f</title><iframe src=\"/bind\"></iframe>";
const HIDE: &str = "<!DOCTYPE html><title>h</title><script>addEventListener('pagehide', () => { console.log('hide'); tool('bye') })</script>";
const THROW: &str = "<!DOCTYPE html><title>t</title><script>console.log('before'); Promise.reject(new TypeError('rej'))</script>\
<script>throw new RangeError('boom')</script><script>console.log('after')</script>";
/// Разбор стоит на внешнем скрипте, `DOMContentLoaded` и `load` — после него.
const SLOW: &str = "<!DOCTYPE html><title>slow</title><script src=\"/slow.js\"></script>";
const IMG: &str = "<!DOCTYPE html><title>img</title><img src=\"/missing\">";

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
                if path == "/slow.js" {
                    std::thread::sleep(std::time::Duration::from_millis(700));
                }
                let (status, body) = match path.as_str() {
                    "/slow.js" => ("200 OK", ""),
                    "/slow" => ("200 OK", SLOW),
                    "/img" => ("200 OK", IMG),
                    "/bind" => ("200 OK", BIND),
                    "/frame" => ("200 OK", FRAME),
                    "/hide" => ("200 OK", HIDE),
                    "/throw" => ("200 OK", THROW),
                    "/blank" => ("200 OK", "<!DOCTYPE html><title>b</title>"),
                    _ => ("404 Not Found", ""),
                };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    port
}

/// События `method`, пришедшие до ответа на пробную команду (после неё очередь страницы пуста).
fn events_of(s: &mut TcpStream, id: i64, sid: &str, method: &str) -> Vec<Value> {
    let (mut evs, _) = call(s, id, sid, "Runtime.evaluate", json!({"expression": "0"}));
    let (after, _) = call(s, id + 1, sid, "Runtime.evaluate", json!({"expression": "0"}));
    evs.extend(after);
    evs.into_iter().filter(|e| e["method"] == method).map(|e| e["params"].clone()).collect()
}

/// Ошибка загрузки картинки (404) — `Log.entryAdded` источника `network` с текстом Chrome и URL ответа; в
/// `Runtime.consoleAPICalled` её нет.
fn log_entry_added_for_failed_resource(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    call(&mut s, 5, &sid, "Log.enable", json!({}));
    call(&mut s, 6, &sid, "Runtime.enable", json!({}));
    let mut evs = navigate_events(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/img"));
    for i in 0..40 {
        if !missing(&evs).is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        evs.extend(call(&mut s, 30 + i, &sid, "Runtime.evaluate", json!({"expression": "0"})).0);
    }
    assert!(of(&evs, "Runtime.consoleAPICalled").is_empty(), "{evs:?}");
    let entries: Vec<&Value> = missing(&evs).iter().map(|e| &e["params"]).collect();
    assert_eq!(entries.len(), 1, "{entries:?}");
    let e = &entries[0]["entry"];
    assert_eq!(e["source"], "network", "{e}");
    assert_eq!(e["level"], "error", "{e}");
    assert_eq!(e["text"], "Failed to load resource: the server responded with a status of 404 (Not Found)", "{e}");
    assert_eq!(e["url"], format!("http://127.0.0.1:{port}/missing"), "{e}");
    assert!(e["timestamp"].as_f64().unwrap() > 0.0, "{e}");
}

/// `Log.entryAdded` о картинке (о `favicon.ico` страница пишет свою запись).
fn missing(evs: &[Value]) -> Vec<&Value> {
    evs.iter().filter(|e| e["method"] == "Log.entryAdded" && e["params"]["entry"]["url"].as_str().is_some_and(|u| u.ends_with("/missing"))).collect()
}

/// Без `Log.enable` записей нет; включение после загрузки отдаёт накопленное.
fn log_enable_replays_buffer(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/img"));
    assert!(events_of(&mut s, 20, &sid, "Log.entryAdded").is_empty());
    let mut got = Vec::new();
    for i in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        let (evs, _) = call(&mut s, 100 + 2 * i, &sid, "Log.enable", json!({}));
        got = missing(&evs).into_iter().cloned().collect();
        if !got.is_empty() {
            break;
        }
        call(&mut s, 101 + 2 * i, &sid, "Log.disable", json!({}));
    }
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["params"]["entry"]["source"], "network");
}

fn value(s: &mut TcpStream, id: i64, sid: &str, expression: &str) -> (Vec<Value>, Value) {
    let (evs, reply) = call(s, id, sid, "Runtime.evaluate", json!({"expression": expression, "returnByValue": true}));
    (evs, reply["result"].clone())
}

fn bindings(evs: &[Value]) -> Vec<(String, String)> {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    evs.iter().filter(|e| e["method"] == "Runtime.bindingCalled").map(|e| (text(&e["params"]["name"]), text(&e["params"]["payload"]))).collect()
}

/// `Runtime.addBinding`: нативная функция в живом контексте и в следующих документах до их скриптов;
/// вызов — `Runtime.bindingCalled`; после `removeBinding` вызовы не сообщаются.
fn add_binding_calls_and_survives_navigation(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    call(&mut s, 5, &sid, "Runtime.enable", json!({}));
    call(&mut s, 6, &sid, "Runtime.addBinding", json!({"name": "tool"}));
    let (_, r) = value(&mut s, 7, &sid, "[typeof tool, String(tool), tool.name, tool.length]");
    assert_eq!(r["result"]["value"], json!(["function", "function () { [native code] }", "", 0]), "{r}");
    let (evs, r) = value(&mut s, 8, &sid, "tool('now'); 1");
    assert_eq!(bindings(&evs), [("tool".to_string(), "now".to_string())], "{r} {evs:?}");
    let (_, r) = value(&mut s, 9, &sid, "try { tool(1) } catch (e) { e.message }");
    assert_eq!(r["result"]["value"], "Invalid arguments: should be exactly one string.", "{r}");

    call(&mut s, 10, &sid, "Page.enable", json!({}));
    let (mut evs, _) = call(&mut s, 11, &sid, "Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/bind")}));
    loop {
        let e = recv(&mut s);
        let done = e["method"] == "Page.frameStoppedLoading";
        evs.push(e);
        if done {
            break;
        }
    }
    let (after, r) = value(&mut s, 20, &sid, "seen");
    assert_eq!(r["result"]["value"], "function", "{r}");
    evs.extend(after);
    assert_eq!(bindings(&evs), [("tool".to_string(), "from script".to_string())], "{evs:?}");

    call(&mut s, 21, &sid, "Runtime.removeBinding", json!({"name": "tool"}));
    let (evs, _) = value(&mut s, 22, &sid, "tool('gone'); 1");
    assert!(bindings(&evs).is_empty(), "{evs:?}");
}

/// Все события по загрузку `url` и после неё.
fn navigate_events(s: &mut TcpStream, id: i64, sid: &str, url: &str) -> Vec<Value> {
    call(s, id, sid, "Page.enable", json!({}));
    let (mut evs, r) = call(s, id + 1, sid, "Page.navigate", json!({"url": url}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    loop {
        let e = recv(s);
        let done = e["method"] == "Page.frameStoppedLoading";
        evs.push(e);
        if done {
            break;
        }
    }
    for i in 0..2 {
        evs.extend(call(s, id + 2 + i, sid, "Runtime.evaluate", json!({"expression": "0"})).0);
    }
    evs
}

/// Ещё одна сессия той же вкладки (первая — от `open_page`).
fn second_session(s: &mut TcpStream) -> String {
    send(s, json!({"id": 900, "method": "Target.getTargets", "params": {}}));
    let tid = loop {
        let v = recv(s);
        if v["id"] == 900 {
            let pages = v["result"]["targetInfos"].as_array().unwrap();
            break pages.iter().find(|t| t["type"] == "page" && t["attached"] == true).unwrap()["targetId"].clone();
        }
    };
    send(s, json!({"id": 901, "method": "Target.attachToTarget", "params": {"targetId": tid, "flatten": true}}));
    loop {
        let v = recv(s);
        if v["id"] == 901 {
            break v["result"]["sessionId"].as_str().unwrap().to_string();
        }
    }
}

fn of<'a>(evs: &'a [Value], method: &str) -> Vec<&'a Value> {
    evs.iter().filter(|e| e["method"] == method).collect()
}

/// Функция привязки конструируема и имеет `prototype` (V8 `Function::New`); повторный `addBinding` функцию не
/// заменяет; неверный тип `executionContextId` — ошибка разбора.
fn binding_function_shape(engine: &str) {
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    call(&mut s, 5, &sid, "Runtime.addBinding", json!({"name": "tool"}));
    let (evs, r) = value(&mut s, 6, &sid, "window.first = tool; [typeof tool.prototype, typeof new tool('made')]");
    assert_eq!(r["result"]["value"], json!(["object", "object"]), "{r}");
    assert_eq!(bindings(&evs), [("tool".to_string(), "made".to_string())], "{evs:?}");
    call(&mut s, 7, &sid, "Runtime.addBinding", json!({"name": "tool"}));
    let (_, r) = value(&mut s, 8, &sid, "tool === first");
    assert_eq!(r["result"]["value"], true, "{r}");
    let (_, r) = call_raw(&mut s, 9, &sid, "Runtime.addBinding", json!({"name": "x", "executionContextId": "1"}));
    assert_eq!(r["error"]["code"], -32602, "{r}");
    let (_, r) = value(&mut s, 10, &sid, "typeof x");
    assert_eq!(r["result"]["value"], "undefined", "{r}");
}

/// Привязка есть в iframe до его скриптов; вызов приходит с контекстом кадра после `executionContextCreated`.
fn binding_in_iframe(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    call(&mut s, 5, &sid, "Runtime.enable", json!({}));
    call(&mut s, 6, &sid, "Runtime.addBinding", json!({"name": "tool"}));
    let evs = navigate_events(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/frame"));
    assert_eq!(bindings(&evs), [("tool".to_string(), "from script".to_string())], "{evs:?}");
    let called = evs.iter().position(|e| e["method"] == "Runtime.bindingCalled").unwrap();
    let ctx = &evs[called]["params"]["executionContextId"];
    let created = evs.iter().position(|e| e["method"] == "Runtime.executionContextCreated" && &e["params"]["context"]["id"] == ctx);
    assert!(created.is_some_and(|i| i < called), "{evs:?}");
}

/// `executionContextName`: функция только в изолированном мире этого имени, и в новых документах.
fn binding_in_named_world(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    call(&mut s, 5, &sid, "Runtime.enable", json!({}));
    call(&mut s, 6, &sid, "Runtime.addBinding", json!({"name": "tool", "executionContextName": "util"}));
    call(&mut s, 7, &sid, "Page.addScriptToEvaluateOnNewDocument", json!({"source": "if (window.tool) tool('world')", "worldName": "util"}));
    let evs = navigate_events(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/blank"));
    assert_eq!(bindings(&evs), [("tool".to_string(), "world".to_string())], "{evs:?}");
    let (_, r) = value(&mut s, 20, &sid, "typeof tool");
    assert_eq!(r["result"]["value"], "undefined", "{r}");
}

/// `bindingCalled` — только добавившей сессии, даже без `Runtime.enable`; `Log` у сессий независим.
fn binding_and_log_per_session(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let a = open_page(&mut s);
    let b = second_session(&mut s);
    call(&mut s, 5, &a, "Runtime.enable", json!({}));
    call(&mut s, 6, &b, "Runtime.enable", json!({}));
    call(&mut s, 7, &a, "Runtime.addBinding", json!({"name": "tool"}));
    let (evs, _) = value(&mut s, 8, &b, "tool('mine'); 1");
    let called = of(&evs, "Runtime.bindingCalled");
    assert_eq!(called.len(), 1, "{evs:?}");
    assert_eq!(called[0]["sessionId"], a.as_str(), "{evs:?}");

    call(&mut s, 9, &a, "Log.enable", json!({}));
    call(&mut s, 10, &b, "Log.enable", json!({}));
    call(&mut s, 11, &b, "Log.disable", json!({}));
    let mut evs = navigate_events(&mut s, 20, &a, &format!("http://127.0.0.1:{port}/img"));
    for i in 0..40 {
        if !missing(&evs).is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        evs.extend(call(&mut s, 100 + i, &a, "Runtime.evaluate", json!({"expression": "0"})).0);
    }
    let entries = missing(&evs);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["sessionId"], a.as_str());
    assert!(!entries[0]["params"]["entry"]["networkRequestId"].as_str().unwrap_or("").is_empty(), "{entries:?}");
    // Включение второй сессией: повтор только ей; повторное включение — ничего.
    let (evs, _) = call(&mut s, 200, &b, "Log.enable", json!({}));
    let replay = missing(&evs);
    assert_eq!(replay.len(), 1, "{evs:?}");
    assert_eq!(replay[0]["sessionId"], b.as_str());
    let (evs, _) = call(&mut s, 201, &b, "Log.enable", json!({}));
    assert!(of(&evs, "Log.entryAdded").is_empty(), "{evs:?}");
}

/// Что снимает привязку: `removeBinding` (функция остаётся, событий нет), `Runtime.disable` и отсоединение сессии
/// (в новые документы функция не ставится).
fn binding_removal(engine: &str) {
    let port = site();
    let blank = format!("http://127.0.0.1:{port}/blank");
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let a = open_page(&mut s);
    let b = second_session(&mut s);
    call(&mut s, 5, &b, "Runtime.enable", json!({}));
    call(&mut s, 6, &b, "Runtime.addBinding", json!({"name": "gone"}));
    call(&mut s, 7, &b, "Runtime.removeBinding", json!({"name": "gone"}));
    let (evs, r) = value(&mut s, 8, &b, "gone('x'); typeof gone");
    assert_eq!(r["result"]["value"], "function", "{r}");
    assert!(bindings(&evs).is_empty(), "{evs:?}");

    call(&mut s, 9, &b, "Runtime.addBinding", json!({"name": "disabled"}));
    call(&mut s, 10, &b, "Runtime.disable", json!({}));
    call(&mut s, 11, &b, "Runtime.enable", json!({}));
    call(&mut s, 12, &b, "Runtime.addBinding", json!({"name": "detached"}));
    send(&mut s, json!({"id": 13, "method": "Target.detachFromTarget", "params": {"sessionId": b}}));
    while recv(&mut s)["id"] != 13 {}
    navigate_wait(&mut s, 20, &a, &blank);
    let (_, r) = value(&mut s, 30, &a, "[typeof gone, typeof disabled, typeof detached]");
    assert_eq!(r["result"]["value"], json!(["undefined", "undefined", "undefined"]), "{r}");
}

/// Вызов из `pagehide` уходящей страницы доходит, раньше `executionContextsCleared`.
fn binding_from_pagehide(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    call(&mut s, 5, &sid, "Runtime.enable", json!({}));
    call(&mut s, 6, &sid, "Runtime.addBinding", json!({"name": "tool"}));
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/hide"));
    let evs = navigate_events(&mut s, 20, &sid, &format!("http://127.0.0.1:{port}/blank"));
    assert_eq!(bindings(&evs), [("tool".to_string(), "bye".to_string())], "{evs:?}");
    let at = |m: &str| evs.iter().position(|e| e["method"] == m);
    assert!(at("Runtime.bindingCalled") < at("Runtime.executionContextsCleared"), "{evs:?}");
    assert!(of(&evs, "Runtime.consoleAPICalled").iter().any(|e| e["params"]["args"][0]["value"] == "hide"), "{evs:?}");
}

/// Необработанные исключение и отказ обещания — `Runtime.exceptionThrown` на своём месте между записями консоли;
/// повтор при `Runtime.enable`.
fn exception_thrown(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    call(&mut s, 5, &sid, "Runtime.enable", json!({}));
    let evs = navigate_events(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/throw"));
    let thrown = of(&evs, "Runtime.exceptionThrown");
    let detail = |text: &str| &thrown.iter().find(|e| e["params"]["exceptionDetails"]["text"] == text).unwrap_or_else(|| panic!("{evs:?}"))["params"]["exceptionDetails"];
    assert_eq!(thrown.len(), 2, "{evs:?}");
    let e = detail("Uncaught");
    assert_eq!(e["exception"]["className"], "RangeError", "{e}");
    let top = &e["stackTrace"]["callFrames"][0];
    assert_eq!((&e["lineNumber"], &e["columnNumber"]), (&top["lineNumber"], &top["columnNumber"]), "{e}");
    assert_eq!(e["url"], format!("http://127.0.0.1:{port}/throw"), "{e}");
    assert!(e["executionContextId"].as_u64().is_some() && e["exceptionId"].as_u64().is_some(), "{e}");
    assert_eq!(detail("Uncaught (in promise)")["exception"]["className"], "TypeError", "{evs:?}");
    let order: Vec<&str> = evs
        .iter()
        .filter_map(|e| match e["method"].as_str()? {
            "Runtime.consoleAPICalled" => e["params"]["args"][0]["value"].as_str(),
            "Runtime.exceptionThrown" => e["params"]["exceptionDetails"]["exception"]["className"].as_str(),
            _ => None,
        })
        .filter(|v| *v != "TypeError")
        .collect();
    assert_eq!(order, ["before", "RangeError", "after"], "{evs:?}");

    call(&mut s, 30, &sid, "Runtime.disable", json!({}));
    let evs = navigate_events(&mut s, 40, &sid, &format!("http://127.0.0.1:{port}/throw"));
    assert!(of(&evs, "Runtime.exceptionThrown").is_empty(), "{evs:?}");
    let (evs, _) = call(&mut s, 50, &sid, "Runtime.enable", json!({}));
    assert_eq!(of(&evs, "Runtime.exceptionThrown").len(), 2, "{evs:?}");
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

/// Сообщения до ответа на `id` включительно (он последний).
fn reply(s: &mut TcpStream, id: i64) -> Vec<Value> {
    until(s, |v| v["id"] == id)
}

fn post(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) {
    send(s, json!({"id": id, "method": method, "params": params, "sessionId": sid}));
}

/// `Runtime.evaluate` с `awaitPromise`, ответа не ждёт.
fn post_await(s: &mut TcpStream, id: i64, sid: &str, expression: &str) {
    post(s, id, sid, "Runtime.evaluate", json!({"expression": expression, "awaitPromise": true, "returnByValue": true}));
}

/// Ответа на `id` нет ни до, ни после двух пробных команд сессии.
fn silent(s: &mut TcpStream, probe: i64, sid: &str, id: i64) {
    for n in [probe, probe + 1] {
        let (evs, _) = value(s, n, sid, "0");
        assert!(evs.iter().all(|e| e["id"] != id), "{evs:?}");
    }
}

fn runtime_page(engine: &str) -> (super::cdp_runtime_preview::Cdp, TcpStream, String) {
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    call(&mut s, 5, &sid, "Runtime.enable", json!({}));
    (cdp, s, sid)
}

/// Пока `evaluate` или `callFunctionOn` ждёт промис, `Runtime.bindingCalled` уходит клиенту, и клиент завершает промис
/// второй командой той же сессии. Ответ на ожидавшую — раньше ответа на завершившую: реакция исполняется в её
/// контрольной точке (V8 `V8RuntimeAgentImpl::evaluate`: «Run microtasks before returning result»).
fn await_answered_through_binding(engine: &str) {
    let (_cdp, mut s, sid) = runtime_page(engine);
    call(&mut s, 6, &sid, "Runtime.addBinding", json!({"name": "tool"}));
    let (_, global) = call(&mut s, 7, &sid, "Runtime.evaluate", json!({"expression": "globalThis"}));
    let global = global["result"]["result"]["objectId"].clone();
    let body = "new Promise(r => { globalThis.done = r; tool('2,3') })";
    let function = format!("function () {{ return {body} }}");
    let ways = [
        ("Runtime.evaluate", json!({"expression": body, "awaitPromise": true, "returnByValue": true})),
        ("Runtime.callFunctionOn", json!({"functionDeclaration": function, "objectId": global, "awaitPromise": true, "returnByValue": true})),
    ];
    for (i, (method, params)) in ways.into_iter().enumerate() {
        let id = 10 + 10 * i as i64;
        post(&mut s, id, &sid, method, params);
        let got = until(&mut s, |v| v["method"] == "Runtime.bindingCalled" || v["id"] == id);
        assert_eq!(bindings(&got), [("tool".to_string(), "2,3".to_string())], "{method}: {got:?}");
        silent(&mut s, id + 1, &sid, id);
        post(&mut s, id + 3, &sid, "Runtime.evaluate", json!({"expression": "done({sum: 5}); 'sent'"}));
        let got = reply(&mut s, id + 3);
        let ids: Vec<&Value> = got.iter().map(|v| &v["id"]).filter(|v| !v.is_null()).collect();
        assert_eq!(ids, [id, id + 3], "{method}: {got:?}");
        let r = got.iter().find(|v| v["id"] == id).unwrap();
        assert_eq!(r["result"]["result"], json!({"type": "object", "value": {"sum": 5}}), "{method}: {r}");
        assert_eq!(r["sessionId"], sid.as_str(), "{r}");
    }
}

/// Два ожидания одной сессии завершаются в обратном порядке; завершённый и не промис — сразу.
fn awaits_settle_out_of_order(engine: &str) {
    let (_cdp, mut s, sid) = runtime_page(engine);
    post_await(&mut s, 10, &sid, "new Promise(r => { globalThis.a = r })");
    post_await(&mut s, 11, &sid, "new Promise(r => { globalThis.b = r })");
    silent(&mut s, 12, &sid, 10);
    post(&mut s, 14, &sid, "Runtime.evaluate", json!({"expression": "b(2)"}));
    let got = reply(&mut s, 14);
    let of_id = |got: &[Value], id: i64| got.iter().find(|v| v["id"] == id).map(|v| v["result"]["result"]["value"].clone());
    assert_eq!((of_id(&got, 10), of_id(&got, 11)), (None, Some(json!(2))), "{got:?}");
    post(&mut s, 15, &sid, "Runtime.evaluate", json!({"expression": "a(1)"}));
    let got = reply(&mut s, 15);
    assert_eq!(of_id(&got, 10), Some(json!(1)), "{got:?}");
    for (id, expression, want) in [(20, "Promise.resolve(7)", 7), (21, "8", 8), (22, "({then(f) { f(9) }})", 9)] {
        post_await(&mut s, id, &sid, expression);
        let got = reply(&mut s, id);
        assert_eq!(got[got.len() - 1]["result"]["result"]["value"], want, "{expression}: {got:?}");
    }
}

/// Ответ, который дал `fetch`, — после событий его запроса: у Chrome `Network.*` уходят по ходу запроса, а промис
/// завершается по его исходу.
fn await_after_network(engine: &str) {
    let port = site();
    let (_cdp, mut s, sid) = runtime_page(engine);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/blank"));
    call(&mut s, 12, &sid, "Network.enable", json!({}));
    for id in 20..30 {
        post_await(&mut s, id, &sid, &format!("fetch('/none{id}').then(r => r.status)"));
        let got = reply(&mut s, id);
        assert_eq!(got[got.len() - 1]["result"]["result"]["value"], 404, "{got:?}");
        let ours = |e: &Value| e.pointer("/params/request/url").or(e.pointer("/params/response/url")).and_then(Value::as_str).is_some_and(|u| u.ends_with(&format!("/none{id}")));
        for method in ["Network.requestWillBeSent", "Network.responseReceived"] {
            assert_eq!(of(&got, method).iter().filter(|e| ours(e)).count(), 1, "{method} {id}: {got:?}");
        }
    }
}

/// Место первого подходящего сообщения.
fn place(evs: &[Value], hit: impl Fn(&Value) -> bool) -> usize {
    evs.iter().position(hit).unwrap_or_else(|| panic!("{evs:?}"))
}

/// Всё, что случилось до исхода обещания, уходит раньше ответа: сообщение журнала о неудачной загрузке — при
/// ответе сервера, `fetch` завершается после него.
fn await_after_log(engine: &str) {
    let port = site();
    let (_cdp, mut s, sid) = runtime_page(engine);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/blank"));
    call(&mut s, 12, &sid, "Log.enable", json!({}));
    for id in 20..30 {
        post_await(&mut s, id, &sid, &format!("fetch('/none{id}').then(r => r.status)"));
        let got = reply(&mut s, id);
        // Своё сообщение есть и у иконки сайта: она грузится, когда ей вздумается.
        let own = |v: &&&Value| v["params"]["entry"]["url"].as_str().unwrap().ends_with(&format!("/none{id}"));
        assert_eq!(of(&got, "Log.entryAdded").iter().filter(own).count(), 1, "{id}: {got:?}");
    }
}

/// Обещание и жизненный цикл документа: `Page.domContentEventFired` и `loadEventFired` уходят после рассылки
/// события странице, так что завершённое в обработчике отвечено раньше их, завершённое следующей задачей — позже.
fn await_among_lifecycle(engine: &str) {
    let port = site();
    let (_cdp, mut s, sid) = runtime_page(engine);
    call(&mut s, 6, &sid, "Page.enable", json!({}));
    let ways = [
        ("document.addEventListener('DOMContentLoaded', () => r(1))", "Page.domContentEventFired", true),
        ("document.addEventListener('DOMContentLoaded', () => setTimeout(() => r(1)))", "Page.domContentEventFired", false),
        ("addEventListener('load', () => r(1))", "Page.loadEventFired", true),
        ("addEventListener('load', () => setTimeout(() => r(1)))", "Page.loadEventFired", false),
    ];
    for (i, (when, event, before)) in ways.into_iter().enumerate() {
        let id = 10 + 10 * i as i64;
        call(&mut s, id, &sid, "Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/slow")}));
        post_await(&mut s, id + 1, &sid, &format!("new Promise(r => {{ {when} }})"));
        let mut got = until(&mut s, |v| v["method"] == "Page.frameStoppedLoading");
        if got.iter().all(|v| v["id"] != id + 1) {
            got.extend(reply(&mut s, id + 1));
        }
        let (answer, fired) = (place(&got, |v| v["id"] == id + 1), place(&got, |v| v["method"] == event));
        assert_eq!(got[answer]["result"]["result"]["value"], 1, "{when}: {got:?}");
        assert_eq!(answer < fired, before, "{when}: {got:?}");
    }
}

/// События кадров, контекстов, адреса, консоли и привязок: случившееся до исхода обещания — раньше ответа,
/// случившееся после него — позже, хотя всё это одна задача страницы.
fn await_splits_events(engine: &str) {
    let port = site();
    let (_cdp, mut s, sid) = runtime_page(engine);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/blank"));
    call(&mut s, 12, &sid, "Runtime.addBinding", json!({"name": "tool"}));
    call(&mut s, 13, &sid, "Network.enable", json!({}));
    let acts = "const act = n => { console.log(n); tool(n); history.pushState(0, '', '/' + n); fetch('/x' + n);\
        document.documentElement.append(Object.assign(document.createElement('iframe'), {name: n})) };";
    // Реакция обещания — микрозадача, `act('late')` — следующая за ней в той же контрольной точке.
    let body = format!("{acts} new Promise(r => setTimeout(() => {{ act('early'); r(1); queueMicrotask(() => queueMicrotask(() => act('late'))) }}))");
    post_await(&mut s, 20, &sid, &body);
    let mut got = reply(&mut s, 20);
    let answer = got.len() - 1;
    let late = |v: &Value| v["method"] == "Network.requestWillBeSent" && v["params"]["request"]["url"].as_str().unwrap().ends_with("/xlate");
    if !got.iter().any(late) {
        got.extend(until(&mut s, late));
    }
    for id in [30, 31] {
        got.extend(call(&mut s, id, &sid, "Runtime.evaluate", json!({"expression": "0"})).0);
    }
    type Pick = fn(&Value) -> Option<String>;
    let kinds: [(&str, Pick); 4] = [
        ("Runtime.consoleAPICalled", |p| p["args"][0]["value"].as_str().map(str::to_string)),
        ("Runtime.bindingCalled", |p| p["payload"].as_str().map(str::to_string)),
        ("Page.navigatedWithinDocument", |p| p["url"].as_str()?.rsplit('/').next().map(str::to_string)),
        ("Network.requestWillBeSent", |p| p["request"]["url"].as_str()?.rsplit("/x").next().map(str::to_string)),
    ];
    for (method, name) in kinds {
        let at = |n: &str| place(&got, |v| v["method"] == method && name(&v["params"]).as_deref() == Some(n));
        assert!(at("early") < answer && answer < at("late"), "{method}: {} {answer} {}: {got:?}", at("early"), at("late"));
    }
    for method in ["Page.frameAttached", "Runtime.executionContextCreated"] {
        let at: Vec<usize> = (0..got.len()).filter(|i| got[*i]["method"] == method).collect();
        assert_eq!(at.iter().map(|i| *i < answer).collect::<Vec<_>>(), [true, false], "{method}: {got:?}");
    }
}

/// Прямые соединения с точкой `/devtools/page/<id>` — разные сессии: закрытие одного не снимает ни ожиданий,
/// ни привязок, ни `Log` другого.
fn page_connections_do_not_share(engine: &str) {
    let (cdp, mut s, _sid) = runtime_page(engine);
    send(&mut s, json!({"id": 50, "method": "Target.getTargets", "params": {}}));
    let got = reply(&mut s, 50);
    let infos = got[got.len() - 1]["result"]["targetInfos"].as_array().unwrap().clone();
    let page = infos.iter().find(|t| t["type"] == "page" && t["attached"] == true).unwrap();
    let path = format!("/devtools/page/{}", page["targetId"].as_str().unwrap());
    let run = |s: &mut TcpStream, id: i64, method: &str, params: Value| {
        send(s, json!({"id": id, "method": method, "params": params}));
        let got = reply(s, id);
        assert!(got[got.len() - 1]["error"].is_null(), "{method}: {got:?}");
        got
    };
    let forever = json!({"expression": "new Promise(r => { globalThis.done = r })", "awaitPromise": true});
    let (mut one, mut two) = (connect_to(&cdp, &path), connect_to(&cdp, &path));
    for (c, name) in [(&mut one, "first"), (&mut two, "second")] {
        run(c, 1, "Runtime.enable", json!({}));
        run(c, 2, "Log.enable", json!({}));
        run(c, 3, "Runtime.addBinding", json!({"name": name}));
    }
    send(&mut one, json!({"id": 4, "method": "Runtime.evaluate", "params": {"expression": "new Promise(() => {})", "awaitPromise": true}}));
    send(&mut two, json!({"id": 4, "method": "Runtime.evaluate", "params": forever}));
    assert!(run(&mut two, 5, "Runtime.evaluate", json!({"expression": "0"})).iter().all(|v| v["id"] != 4));
    run(&mut one, 5, "Runtime.evaluate", json!({"expression": "0"}));
    drop(one);
    // Закрытие первого обработано, когда его привязка снята с рассылки: второе её не видело никогда.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let got = run(&mut two, 6, "Runtime.evaluate", json!({"expression": "second('x'); done(5)"}));
    assert_eq!(bindings(&got), [("second".to_string(), "x".to_string())], "{got:?}");
    let answer = got.iter().find(|v| v["id"] == 4).unwrap_or_else(|| panic!("{got:?}"));
    assert_eq!(answer["result"]["result"]["value"], 5, "{answer}");
}

/// Отказ промиса: `exceptionDetails` с текстом и местом V8 (`ProtocolPromiseHandler::catchCallback`); необработанным
/// он не считается.
fn await_rejection(engine: &str) {
    let (_cdp, mut s, sid) = runtime_page(engine);
    post_await(&mut s, 10, &sid, "new Promise((_, r) => { globalThis.fail = r })");
    silent(&mut s, 11, &sid, 10);
    post(&mut s, 13, &sid, "Runtime.evaluate", json!({"expression": "\n  fail(new TypeError('no'))"}));
    let mut got = reply(&mut s, 13);
    let r = got.iter().find(|v| v["id"] == 10).unwrap_or_else(|| panic!("{got:?}")).clone();
    let d = &r["result"]["exceptionDetails"];
    assert_eq!(d["text"], "Uncaught (in promise) TypeError: no", "{r}");
    // Место — номер верхнего кадра + 1 (V8 `topLineNumber`); съёмка Chrome 157: chrome-t1.txt, on later-error.
    assert_eq!((&d["lineNumber"], &d["columnNumber"]), (&json!(2), &json!(8)), "{r}");
    assert_eq!(d["stackTrace"]["callFrames"][0]["lineNumber"], 1, "{r}");
    assert_eq!(d["exception"]["className"], "TypeError", "{r}");
    post_await(&mut s, 14, &sid, "Promise.reject('plain')");
    got.extend(reply(&mut s, 14));
    let r = &got[got.len() - 1];
    assert_eq!(r["result"]["exceptionDetails"]["text"], "Uncaught (in promise)", "{r}");
    assert_eq!(r["result"]["exceptionDetails"]["exception"]["value"], "plain", "{r}");
    got.extend(value(&mut s, 15, &sid, "0").0);
    assert!(of(&got, "Runtime.exceptionThrown").is_empty(), "{got:?}");
}

/// `result` отклонения — причина по `returnByValue` и `generatePreview` запроса, `exception` — по дескриптору и у объекта всегда с
/// превью. Источник — V8 `injected-script.cc`, `ProtocolPromiseHandler::catchCallback` и `addExceptionToDetails`; съёмки Chrome нет.
fn rejected_result_follows_the_options(engine: &str) {
    let (_cdp, mut s, sid) = runtime_page(engine);
    let (_, w) = call(&mut s, 10, &sid, "Runtime.evaluate", json!({"expression": "globalThis"}));
    let window = w["result"]["result"]["objectId"].clone();
    let ways = [
        ("Runtime.evaluate", json!({"expression": "Promise.reject({a: 1})", "awaitPromise": true})),
        ("Runtime.callFunctionOn", json!({"functionDeclaration": "async () => { throw {a: 1} }", "objectId": window, "awaitPromise": true})),
    ];
    let mut n = 10;
    for (method, params) in ways {
        for (by_value, generate) in [(false, false), (false, true), (true, false), (true, true)] {
            n += 1;
            let mut params = params.clone();
            params["returnByValue"] = json!(by_value);
            params["generatePreview"] = json!(generate);
            let (_, r) = call(&mut s, n, &sid, method, params);
            let (result, exception) = (&r["result"]["result"], &r["result"]["exceptionDetails"]["exception"]);
            assert_eq!(exception["preview"]["properties"], json!([{"name": "a", "type": "number", "value": "1"}]), "{r}");
            assert!(exception["objectId"].is_string() && exception.get("value").is_none(), "{r}");
            if by_value {
                assert_eq!(*result, json!({"type": "object", "value": {"a": 1}}), "{r}");
            } else {
                assert_eq!((result.get("preview").is_some(), &result["className"]), (generate, &json!("Object")), "{r}");
                assert!(result["objectId"].is_string() && result["objectId"] != exception["objectId"], "{r}");
            }
        }
    }
}

/// `Runtime.getProperties` прокси и объекта с прокси в прототипах, чьи ловушки бросают: ловушки не исполняются,
/// `exceptionDetails` нет. Охранный: зелёный и до D2, правки не доказывает. Ожидания — съёмка Chrome 157: chrome-t1.txt, on properties*.
fn properties_of_throwing_proxy(engine: &str) {
    let (_cdp, mut s, sid) = runtime_page(engine);
    let trap = "{ ownKeys() { throw new Error('ключи') }, getOwnPropertyDescriptor() { throw new Error('дескриптор') }, getPrototypeOf() { throw new Error('прототип') } }";
    let mut properties = |n: i64, source: String, own: bool| {
        let (_, o) = call(&mut s, n, &sid, "Runtime.evaluate", json!({"expression": source}));
        let (_, r) = call(&mut s, n + 1, &sid, "Runtime.getProperties", json!({"objectId": o["result"]["result"]["objectId"], "ownProperties": own}));
        assert!(r["result"].get("exceptionDetails").is_none(), "{r}");
        r["result"]["result"].as_array().unwrap_or_else(|| panic!("{r}")).clone()
    };
    assert!(properties(10, format!("new Proxy({{}}, {trap})"), true).is_empty());
    let chain = properties(12, format!("Object.create(new Proxy({{}}, {trap}), {{ own: {{ value: 1 }} }})"), false);
    assert_eq!(chain.len(), 1, "{chain:?}");
    assert_eq!((&chain[0]["name"], &chain[0]["value"]["description"], chain[0].get("wasThrown")), (&json!("own"), &json!("1"), None), "{chain:?}");
}

/// `exceptionDetails` броска и отклонения: место, `scriptId` и стек (V8 `InjectedScript::createExceptionDetails`,
/// `ProtocolPromiseHandler::catchCallback`). Ожидания — съёмка Chrome 157: chrome-r1.txt.
fn thrown_details(engine: &str) {
    let (_cdp, mut s, sid) = runtime_page(engine);
    let (_, w) = call(&mut s, 10, &sid, "Runtime.evaluate", json!({"expression": "globalThis"}));
    let window = w["result"]["result"]["objectId"].clone();
    let mut n = 11;
    let mut details = |s: &mut TcpStream, method: &str, source: &str| {
        n += 1;
        let params = match method {
            "Runtime.evaluate" => json!({"expression": source, "awaitPromise": true}),
            _ => json!({"functionDeclaration": source, "objectId": window}),
        };
        let (_, r) = call(s, n, &sid, method, params);
        let d = r["result"]["exceptionDetails"].clone();
        let mut keys: Vec<&str> = d.as_object().unwrap_or_else(|| panic!("{source}: {r}")).keys().map(String::as_str).collect();
        keys.sort_unstable();
        let mut want = vec!["columnNumber", "exception", "exceptionId", "lineNumber", "text"];
        want.extend(d.get("scriptId").map(|_| "scriptId"));
        want.extend(d.get("stackTrace").map(|_| "stackTrace"));
        want.sort_unstable();
        assert_eq!(keys, want, "{source}: {r}");
        d
    };
    let (eval, on) = ("Runtime.evaluate", "Runtime.callFunctionOn");
    // Скрипт вызова; кадры — имя, строка, столбец.
    for (method, source, line, column, frames) in [
        (eval, "throw 42", 0, 0, json!([["", 0, 0]])),
        (eval, "function thrower() {\n  throw 42;\n}\nthrower();", 1, 2, json!([["thrower", 1, 2], ["", 3, 0]])),
        (eval, "let a = ;", 0, 8, json!([])),
        (eval, "var e2 = new Error('стёрт'); e2.stack = 'нет'; throw e2", 0, 47, json!([["", 0, 9]])),
        (on, "function f() { throw 42 }", 0, 16, json!([["f", 0, 16]])),
        (on, "() => { let a = ; }", 0, 17, json!([])),
        (eval, "Promise.reject(new RangeError('нет'))", 1, 16, json!([["", 0, 15]])),
    ] {
        let d = details(&mut s, method, source);
        assert_eq!((&d["lineNumber"], &d["columnNumber"]), (&json!(line), &json!(column)), "{source}: {d}");
        let list = d["stackTrace"]["callFrames"].as_array().cloned().unwrap_or_default();
        let got: Vec<Value> = list.iter().map(|f| json!([f["functionName"], f["lineNumber"], f["columnNumber"]])).collect();
        assert_eq!(json!(got), frames, "{source}: {d}");
        assert!(d["scriptId"].as_str().is_some_and(|i| i.parse::<u32>().is_ok_and(|i| i > 1)), "{source}: {d}");
        assert!(list.iter().all(|f| f["scriptId"] == d["scriptId"]), "{source}: {d}");
    }
    // Создана в одном скрипте, брошена в другом: место и `scriptId` — броска, стек — создания.
    call(&mut s, 60, &sid, "Runtime.evaluate", json!({"expression": "function make() {\n  return new Error('там');\n}\nvar saved = make(); 0"}));
    let d = details(&mut s, eval, "function rethrow() {\n\n    throw saved;\n}\nrethrow();");
    assert_eq!((&d["lineNumber"], &d["columnNumber"]), (&json!(2), &json!(4)), "{d}");
    let f = &d["stackTrace"]["callFrames"][0];
    assert_eq!((&f["functionName"], &f["lineNumber"], &f["columnNumber"]), (&json!("make"), &json!(1), &json!(9)), "{d}");
    assert_ne!(d["scriptId"], f["scriptId"], "{d}");
    // Сообщение без скрипта: место −1, номер — пустого скрипта V8.
    let d = details(&mut s, on, "Symbol.prototype.toString");
    assert_eq!((&d["lineNumber"], &d["columnNumber"], &d["scriptId"]), (&json!(-1), &json!(-1), &json!("1")), "{d}");
    assert!(d.get("stackTrace").is_none(), "{d}");
    // Отклонение без кадров: `scriptId` нет.
    for source in ["Promise.reject(42)", "(async () => { throw 42 })()", "Promise.resolve().then(Symbol.prototype.toString)"] {
        let d = details(&mut s, eval, source);
        assert_eq!((&d["lineNumber"], &d["columnNumber"]), (&json!(0), &json!(0)), "{source}: {d}");
        assert!(d.get("scriptId").is_none() && d.get("stackTrace").is_none(), "{source}: {d}");
    }
}

/// До `Runtime.enable` V8 стека сообщениям не собирает: у броска есть место и `scriptId`, у отклонения — ни того ни другого;
/// `executionContextId` нет и тут. Съёмка Chrome 157 — строки `off` в chrome-r1.txt.
fn thrown_details_before_enable(engine: &str) {
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    let (_, w) = call(&mut s, 10, &sid, "Runtime.evaluate", json!({"expression": "globalThis"}));
    let window = w["result"]["result"]["objectId"].clone();
    let thrown = ["columnNumber", "exception", "exceptionId", "lineNumber", "scriptId", "text"];
    let rejected = ["columnNumber", "exception", "exceptionId", "lineNumber", "text"];
    let (eval, on) = ("Runtime.evaluate", "Runtime.callFunctionOn");
    for (i, (method, source, line, column, want)) in [
        (eval, "throw 42", 0, 0, &thrown[..]),
        (eval, "function thrower() {\n  throw 42;\n}\nthrower();", 1, 2, &thrown[..]),
        (eval, "let a = ;", 0, 8, &thrown[..]),
        (on, "function f() { throw 42 }", 0, 16, &thrown[..]),
        (on, "Symbol.prototype.toString", -1, -1, &thrown[..]),
        (eval, "Promise.reject(new RangeError('нет'))", 0, 0, &rejected[..]),
        (eval, "(async () => { throw new Error('в async') })()", 0, 0, &rejected[..]),
    ]
    .into_iter()
    .enumerate()
    {
        let params = match method {
            "Runtime.evaluate" => json!({"expression": source, "awaitPromise": true}),
            _ => json!({"functionDeclaration": source, "objectId": window}),
        };
        let (_, r) = call(&mut s, 20 + i as i64, &sid, method, params);
        let d = &r["result"]["exceptionDetails"];
        let mut keys: Vec<&str> = d.as_object().unwrap_or_else(|| panic!("{source}: {r}")).keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, want, "{source}: {r}");
        assert_eq!((&d["lineNumber"], &d["columnNumber"]), (&json!(line), &json!(column)), "{source}: {r}");
    }
}

/// Навигация главного кадра отвечает на ожидание ошибкой Chrome (`devtools_session.cc`, `kTargetClosedMessage`), снятие
/// контекста подкадра — ошибкой V8 (`InjectedScript::discardEvaluateCallbacks`).
fn await_ends_with_context(engine: &str) {
    let port = site();
    let (_cdp, mut s, sid) = runtime_page(engine);
    let evs = navigate_events(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/frame"));
    let inner = of(&evs, "Runtime.executionContextCreated").last().unwrap_or_else(|| panic!("{evs:?}"))["params"]["context"]["id"].clone();
    let (_, r) = call(&mut s, 20, &sid, "Runtime.evaluate", json!({"expression": "self !== top", "contextId": inner}));
    assert_eq!(r["result"]["result"]["value"], true, "{r}");
    post(&mut s, 21, &sid, "Runtime.evaluate", json!({"expression": "new Promise(() => {})", "contextId": inner, "awaitPromise": true}));
    silent(&mut s, 22, &sid, 21);
    post(&mut s, 24, &sid, "Runtime.evaluate", json!({"expression": "document.querySelector('iframe').remove()"}));
    let mut got = reply(&mut s, 24);
    got.extend(value(&mut s, 25, &sid, "0").0);
    let r = got.iter().find(|v| v["id"] == 21).unwrap_or_else(|| panic!("{got:?}"));
    assert_eq!(r["error"], json!({"code": -32000, "message": "Execution context was destroyed."}), "{r}");

    for (n, how) in [(30, "Page.navigate"), (40, "Page.reload"), (50, "location")] {
        post_await(&mut s, n, &sid, "new Promise(() => {})");
        silent(&mut s, n + 1, &sid, n);
        let url = format!("http://127.0.0.1:{port}/blank?{n}");
        match how {
            "location" => post(&mut s, n + 3, &sid, "Runtime.evaluate", json!({"expression": format!("location.href = '{url}'; 0")})),
            _ => post(&mut s, n + 3, &sid, how, json!({"url": url})),
        }
        let got = reply(&mut s, n);
        let r = &got[got.len() - 1];
        assert_eq!(r["error"], json!({"code": -32000, "message": "Inspected target navigated or closed"}), "{how}: {r}");
        while !got.iter().any(|v| v["id"] == n + 3) && recv(&mut s)["id"] != n + 3 {}
        while value(&mut s, n + 4, &sid, "document.readyState").1["result"]["value"] != "complete" {}
    }
}

/// Отключённой сессии ответа нет, вторая сессия и её ожидание живут; закрытие вкладки ответа не даёт, соединение цело.
fn await_ends_with_session(engine: &str) {
    let (_cdp, mut s, sid) = runtime_page(engine);
    let other = second_session(&mut s);
    post_await(&mut s, 10, &sid, "new Promise(r => { globalThis.a = r })");
    post_await(&mut s, 11, &other, "new Promise(r => { globalThis.b = r })");
    silent(&mut s, 12, &other, 10);
    send(&mut s, json!({"id": 14, "method": "Target.detachFromTarget", "params": {"sessionId": sid}}));
    let mut got = reply(&mut s, 14);
    post(&mut s, 15, &other, "Runtime.evaluate", json!({"expression": "a(1); b(2)"}));
    got.extend(reply(&mut s, 15));
    got.extend(value(&mut s, 16, &other, "0").0);
    assert!(got.iter().all(|v| v["id"] != 10), "{got:?}");
    let r = got.iter().find(|v| v["id"] == 11).unwrap_or_else(|| panic!("{got:?}"));
    assert_eq!((&r["result"]["result"]["value"], &r["sessionId"]), (&json!(2), &json!(other)), "{r}");

    post_await(&mut s, 20, &other, "new Promise(() => {})");
    silent(&mut s, 21, &other, 20);
    send(&mut s, json!({"id": 23, "method": "Target.getTargets", "params": {}}));
    let list = reply(&mut s, 23);
    let tid = list[list.len() - 1]["result"]["targetInfos"].as_array().unwrap().iter().find(|t| t["type"] == "page").unwrap()["targetId"].clone();
    send(&mut s, json!({"id": 24, "method": "Target.closeTarget", "params": {"targetId": tid}}));
    let mut got = until(&mut s, |v| v["method"] == "Target.detachedFromTarget" || v["id"] == 24);
    send(&mut s, json!({"id": 25, "method": "Browser.getVersion", "params": {}}));
    got.extend(reply(&mut s, 25));
    assert!(got.iter().all(|v| v["id"] != 20), "{got:?}");
}

/// Пока ожидание висит, идут таймеры страницы, её события и другие команды; предела времени у него нет.
fn page_runs_while_awaiting(engine: &str) {
    let (_cdp, mut s, sid) = runtime_page(engine);
    let late = "new Promise(r => { let n = 0; const t = setInterval(() => { console.log('tick', ++n); if (globalThis.go) { clearInterval(t); r('late') } }, 20) })";
    post_await(&mut s, 10, &sid, late);
    let mut ticks = 0;
    until(&mut s, |v| v["id"] == 10 || v["params"]["args"][1]["value"] == 3);
    let (evs, r) = call(&mut s, 11, &sid, "Page.getFrameTree", json!({}));
    assert!(r["result"]["frameTree"]["frame"]["id"].is_string(), "{r}");
    ticks += of(&evs, "Runtime.consoleAPICalled").len();
    let (evs, r) = value(&mut s, 12, &sid, "6 * 7");
    assert_eq!(r["result"]["value"], 42, "{r}");
    assert!(evs.iter().all(|v| v["id"] != 10), "{evs:?}");
    post(&mut s, 13, &sid, "Runtime.evaluate", json!({"expression": "globalThis.go = true"}));
    let got = reply(&mut s, 10);
    ticks += of(&got, "Runtime.consoleAPICalled").len();
    assert!(ticks > 0, "{got:?}");
    assert_eq!(got[got.len() - 1]["result"]["result"], json!({"type": "string", "value": "late"}), "{got:?}");
}

/// `Runtime.awaitPromise`: ожидание промиса по дескриптору; не промис и снятый дескриптор — ошибки V8.
fn await_promise_command(engine: &str) {
    let (_cdp, mut s, sid) = runtime_page(engine);
    let handle = |s: &mut TcpStream, id: i64, expression: &str| {
        let (_, r) = call(s, id, &sid, "Runtime.evaluate", json!({"expression": expression, "objectGroup": "g"}));
        r["result"]["result"]["objectId"].clone()
    };
    let promise = handle(&mut s, 10, "new Promise(r => { globalThis.a = r })");
    let object = handle(&mut s, 11, "({then() {}})");
    post(&mut s, 12, &sid, "Runtime.awaitPromise", json!({"promiseObjectId": promise, "returnByValue": true}));
    silent(&mut s, 13, &sid, 12);
    post(&mut s, 15, &sid, "Runtime.evaluate", json!({"expression": "a([1])"}));
    let got = reply(&mut s, 15);
    let r = got.iter().find(|v| v["id"] == 12).unwrap_or_else(|| panic!("{got:?}"));
    assert_eq!(r["result"]["result"]["value"], json!([1]), "{r}");
    let (_, r) = call_raw(&mut s, 16, &sid, "Runtime.awaitPromise", json!({"promiseObjectId": object}));
    assert_eq!(r["error"], json!({"code": -32000, "message": "Could not find promise with given id"}), "{r}");
    call(&mut s, 17, &sid, "Runtime.releaseObjectGroup", json!({"objectGroup": "g"}));
    let (_, r) = call_raw(&mut s, 18, &sid, "Runtime.awaitPromise", json!({"promiseObjectId": promise}));
    assert_eq!(r["error"], json!({"code": -32000, "message": "Could not find object with given id"}), "{r}");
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

/// Гибель движка отвечает ждущим командам без новой команды клиента (`kTargetCrashedMessage`); сервер жив.
#[cfg(target_os = "linux")]
#[test]
fn await_ends_with_engine_death() {
    let (cdp, mut s, sid) = runtime_page("process");
    let other = second_session(&mut s);
    post_await(&mut s, 10, &sid, "new Promise(() => {})");
    post_await(&mut s, 11, &other, "new Promise(() => {})");
    silent(&mut s, 12, &sid, 10);
    silent(&mut s, 14, &other, 11);
    let engines = super::cdp::engines_of(cdp.child.id());
    assert_eq!(engines.len(), 1, "{engines:?}");
    assert!(std::process::Command::new("kill").args(["-9", &engines[0].to_string()]).status().unwrap().success());
    let crashed = |v: &Value| v["error"]["message"] == "Target crashed";
    let mut ids: Vec<i64> = (0..2).map(|_| until(&mut s, crashed).last().unwrap()["id"].as_i64().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, [10, 11]);
    send(&mut s, json!({"id": 20, "method": "Browser.getVersion", "params": {}}));
    assert!(reply(&mut s, 20).last().unwrap()["result"]["product"].is_string());
}

both_engines!(
    log_entry_added_for_failed_resource,
    log_enable_replays_buffer,
    add_binding_calls_and_survives_navigation,
    binding_function_shape,
    binding_in_iframe,
    binding_in_named_world,
    binding_and_log_per_session,
    binding_removal,
    binding_from_pagehide,
    exception_thrown,
    await_answered_through_binding,
    awaits_settle_out_of_order,
    await_after_network,
    await_after_log,
    await_among_lifecycle,
    await_splits_events,
    page_connections_do_not_share,
    await_rejection,
    rejected_result_follows_the_options,
    thrown_details,
    thrown_details_before_enable,
    properties_of_throwing_proxy,
    await_ends_with_context,
    await_ends_with_session,
    page_runs_while_awaiting,
    await_promise_command,
);
