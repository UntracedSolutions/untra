//! Ответ без документа на переход верхнего окна — 204, 205 и загрузка файла: страница, её адрес, журнал сети и история
//! остаются, события — как у Chrome 157 (съёмка).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use serde_json::{Value, json};

use crate::cdp::{self, call, connect, eval, navigate_wait, recv};
use crate::mcp_pages::{Mcp, ref_of};
use crate::nav_about::{PROFILE, history, names, tab, untra};

/// Своя иконка: ответ `/favicon.ico` приходит после `load` и попадал в события следующего перехода.
const START: &str = "<!DOCTYPE html><title>Start</title><link rel=icon href='data:,'><a id=l href=/s204>Leave</a><form id=f method=post action=/s204><input name=q value=1></form>";

fn answer(path: &str) -> (&'static str, &'static str) {
    match path {
        "/s204" => ("204 No Content", "X-Empty: 1\r\n"),
        "/s205" => ("205 Reset Content", "Content-Length: 0\r\n"),
        "/c204" => ("204 No Content", "Set-Cookie: c=1\r\n"),
        "/a204" => ("204 No Content", "Content-Disposition: attachment; filename=\"e.bin\"\r\n"),
        "/r" => ("302 Found", "Location: /s204\r\nContent-Length: 0\r\n"),
        "/dl" => ("200 OK", "Content-Type: text/plain\r\nContent-Disposition: attachment; filename=\"f.txt\"\r\nContent-Length: 4\r\n\r\nfile"),
        _ => ("200 OK", ""),
    }
}

/// `/go` уходит на 204 скриптом и потом меняет заголовок, прочие неизвестные пути — [`START`].
fn site() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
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
                let line = String::from_utf8_lossy(&data);
                let path = line.split(' ').nth(1).unwrap_or("/");
                let _ = match answer(path) {
                    (status, "") => {
                        let go = "<!DOCTYPE html><title>Go</title><link rel=icon href='data:,'><script>location.href='/s204'; setTimeout(() => document.title = 'Stayed', 50)</script>";
                        let body = if path == "/go" { go } else { START };
                        write!(s, "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                    }
                    (status, head) => write!(s, "HTTP/1.1 {status}\r\nConnection: close\r\n{head}{}", if head.contains("\r\n\r\n") { "" } else { "\r\n" }),
                };
            });
        }
    });
    base
}

const STATE: &str = "[location.pathname, window.old, document.readyState, window.left].join()";

/// События до `frameStoppedLoading` включительно, начиная с `frameStartedNavigating`.
fn until_stopped(s: &mut TcpStream, mut evs: Vec<Value>) -> Vec<Value> {
    while !evs.iter().any(|e| e["method"] == "Page.frameStoppedLoading") {
        evs.push(recv(s));
    }
    let at = evs.iter().position(|e| e["method"] == "Page.frameStartedNavigating").unwrap_or_else(|| panic!("{evs:?}"));
    evs.split_off(at)
}

fn event<'a>(evs: &'a [Value], method: &str) -> &'a Value {
    &evs.iter().find(|e| e["method"] == method).unwrap_or_else(|| panic!("no {method}: {evs:?}"))["params"]
}

const EVENTS: [&str; 6] = [
    "Page.frameStartedNavigating",
    "Page.frameStartedLoading",
    "Network.requestWillBeSent",
    "Network.responseReceived",
    "Network.loadingFailed",
    "Page.frameStoppedLoading",
];

/// Страница та же и работает: её номер загрузки, сеть и таймеры.
fn still_there(s: &mut TcpStream, id: i64, sid: &str, frame: &Value, entries: &[String]) {
    let tree = call(s, id, Some(sid), "Page.getFrameTree", json!({})).1;
    assert_eq!(&tree["result"]["frameTree"]["frame"], frame);
    assert_eq!(eval(s, id + 1, sid, STATE), "/start,1,complete,");
    assert_eq!(history(s, id + 2, sid), entries);
    let fetch = json!({"expression": "fetch('/sub').then(r => new Promise(f => setTimeout(() => f(r.status), 5)))", "awaitPromise": true});
    let (mut evs, r) = call(s, id + 3, Some(sid), "Runtime.evaluate", fetch);
    assert_eq!(r["result"]["result"]["value"], 200, "{r}");
    while !evs.iter().any(|e| e["method"] == "Network.loadingFinished") {
        evs.push(recv(s));
    }
    assert_eq!(event(&evs, "Network.requestWillBeSent")["loaderId"], frame["loaderId"]);
}

fn open_start(s: &mut TcpStream, id: i64, sid: &str, base: &str) -> (Value, Vec<String>) {
    navigate_wait(s, id, sid, &format!("{base}/start"));
    eval(s, id + 1, sid, "window.old = 1; addEventListener('pagehide', () => window.left = 1); addEventListener('unload', () => window.left = 1); 0");
    let tree = call(s, id + 2, Some(sid), "Page.getFrameTree", json!({})).1;
    (tree["result"]["frameTree"]["frame"].clone(), history(s, id + 3, sid))
}

fn navigate_keeps_the_page(engine: &str) {
    let base = site();
    let (_c, mut s, sid) = tab(engine);
    let mut seen = Vec::new();
    for (i, (path, status, end)) in [("/s204", 204, "/s204"), ("/s205", 205, "/s205"), ("/r", 204, "/s204"), ("/c204", 204, "/c204")].into_iter().enumerate() {
        let id = 100 + 20 * i as i64;
        let (frame, entries) = open_start(&mut s, id, &sid, &base);
        let (before, r) = call(&mut s, id + 5, Some(&sid), "Page.navigate", json!({"url": format!("{base}{path}")}));
        assert_eq!((&r["result"]["errorText"], &r["result"]["isDownload"]), (&json!("net::ERR_ABORTED"), &json!(false)), "{path}: {r}");
        assert!(!names(&before).contains(&"Page.frameStoppedLoading".to_string()), "{path}: {before:?}");
        let evs = until_stopped(&mut s, before);
        assert_eq!(names(&evs), EVENTS, "{path}");
        let loader = r["result"]["loaderId"].clone();
        assert!(loader.is_string() && loader != frame["loaderId"] && !seen.contains(&loader), "{path}: {loader}");
        let got = event(&evs, "Network.responseReceived");
        assert_eq!((&got["loaderId"], &got["response"]["status"]), (&loader, &json!(status)), "{path}");
        assert_eq!(got["response"]["url"], format!("{base}{end}"));
        let failed = event(&evs, "Network.loadingFailed");
        assert_eq!((&failed["errorText"], &failed["canceled"], &failed["type"]), (&json!("net::ERR_ABORTED"), &json!(true), &json!("Document")));
        still_there(&mut s, id + 6, &sid, &frame, &entries);
        seen.push(loader);
    }
    assert_eq!(eval(&mut s, 300, &sid, "document.cookie"), "c=1");
}

#[test]
fn navigate_keeps_the_page_thread() {
    navigate_keeps_the_page("thread");
}

#[test]
#[cfg(unix)]
fn navigate_keeps_the_page_process() {
    navigate_keeps_the_page("process");
}

fn page_navigations_keep_the_page(engine: &str) {
    let base = site();
    let (_c, mut s, sid) = tab(engine);
    for (i, (script, method)) in
        [("location.href='/s204'", "GET"), ("location.replace('/s204')", "GET"), ("l.click()", "GET"), ("f.submit()", "POST")].into_iter().enumerate()
    {
        let id = 100 + 20 * i as i64;
        let (frame, entries) = open_start(&mut s, id, &sid, &base);
        let (evs, _) = call(&mut s, id + 5, Some(&sid), "Runtime.evaluate", json!({"expression": script, "userGesture": true}));
        let evs = until_stopped(&mut s, evs);
        assert_eq!(names(&evs), EVENTS, "{script}");
        assert_eq!(event(&evs, "Network.requestWillBeSent")["request"]["method"], method, "{script}");
        still_there(&mut s, id + 6, &sid, &frame, &entries);
    }
}

#[test]
fn page_navigations_keep_the_page_thread() {
    page_navigations_keep_the_page("thread");
}

#[test]
#[cfg(unix)]
fn page_navigations_keep_the_page_process() {
    page_navigations_keep_the_page("process");
}

fn downloads_keep_the_page(engine: &str) {
    let base = site();
    let (_c, mut s, sid) = tab(engine);
    for (i, (path, status, name)) in [("/dl", 200, "f.txt"), ("/a204", 204, "e.bin")].into_iter().enumerate() {
        let id = 100 + 20 * i as i64;
        let (frame, entries) = open_start(&mut s, id, &sid, &base);
        let (evs, r) = call(&mut s, id + 5, Some(&sid), "Page.navigate", json!({"url": format!("{base}{path}")}));
        assert_eq!((&r["result"]["errorText"], &r["result"]["isDownload"]), (&json!("net::ERR_ABORTED"), &json!(true)), "{path}: {r}");
        let evs = until_stopped(&mut s, evs);
        assert_eq!(event(&evs, "Page.downloadWillBegin")["suggestedFilename"], name);
        assert_eq!(event(&evs, "Network.responseReceived")["response"]["status"], status, "{path}");
        still_there(&mut s, id + 6, &sid, &frame, &entries);
    }
}

#[test]
fn downloads_keep_the_page_thread() {
    downloads_keep_the_page("thread");
}

#[test]
#[cfg(unix)]
fn downloads_keep_the_page_process() {
    downloads_keep_the_page("process");
}

/// Подменённый 204 и отмена запроса (`Fetch.failRequest` `Aborted`) страницу оставляют. У процесса движка перехвата нет.
#[test]
fn intercepted_navigation() {
    let base = site();
    let (_c, mut s, sid) = tab("thread");
    let (frame, entries) = open_start(&mut s, 100, &sid, &base);
    let cases = [
        ("Fetch.fulfillRequest", json!({"responseCode": 204, "responseHeaders": [{"name": "X-A", "value": "b"}]})),
        ("Fetch.failRequest", json!({"errorReason": "Aborted"})),
    ];
    for (i, (method, mut params)) in cases.into_iter().enumerate() {
        let id = 200 + 20 * i as i64;
        call(&mut s, id, Some(&sid), "Fetch.enable", json!({}));
        cdp::send(&mut s, json!({"id": id + 1, "sessionId": sid, "method": "Page.navigate", "params": {"url": format!("{base}/other")}}));
        let mut evs = Vec::new();
        while !evs.last().is_some_and(|e: &Value| e["method"] == "Fetch.requestPaused") {
            evs.push(recv(&mut s));
        }
        params["requestId"] = evs.last().unwrap()["params"]["requestId"].clone();
        cdp::send(&mut s, json!({"id": id + 2, "sessionId": sid, "method": method, "params": params}));
        while !evs.iter().any(|e| e["id"] == id + 1) {
            evs.push(recv(&mut s));
        }
        let r = evs.iter().find(|e| e["id"] == id + 1).unwrap();
        assert_eq!((&r["result"]["errorText"], &r["result"]["isDownload"]), (&json!("net::ERR_ABORTED"), &json!(false)), "{method}: {r}");
        let evs = until_stopped(&mut s, evs);
        let net: Vec<_> = names(&evs).into_iter().filter(|m| m.starts_with("Network.")).collect();
        let want = if method == "Fetch.fulfillRequest" { &EVENTS[2..5] } else { &[EVENTS[2], EVENTS[4]][..] };
        assert_eq!(net, want, "{method}");
        call(&mut s, id + 3, Some(&sid), "Fetch.disable", json!({}));
        still_there(&mut s, id + 4, &sid, &frame, &entries);
    }
}

#[test]
fn first_navigation_of_a_tab_may_have_no_document() {
    let base = site();
    let c = cdp::start_args(PROFILE, "thread", &[], &[]);
    let mut s = connect(&c);
    let (_, sid) = cdp::open_page(&mut s, 1);
    let (_, r) = call(&mut s, 10, Some(&sid), "Page.navigate", json!({"url": format!("{base}/s204")}));
    assert_eq!(r["result"]["errorText"], "net::ERR_ABORTED", "{r}");
    assert_eq!(eval(&mut s, 11, &sid, "location.href"), "about:blank");
}

#[test]
fn mcp_keeps_the_page() {
    let base = site();
    let mut m = Mcp::start_in("thread", PROFILE, &["--allow-private"]);
    let (err, text, _) = m.call("navigate", json!({"url": format!("{base}/start")}));
    assert!(!err, "{text}");
    m.call("evaluate", json!({"expression": "window.old = 1"}));
    let (err, text, _) = m.call("navigate", json!({"url": format!("{base}/s204")}));
    assert!(err && text.contains("the page did not change") && text.contains("204"), "{text}");
    let (_, aria, _) = m.call("snapshot", json!({"format": "aria"}));
    let (err, text, _) = m.call("click", json!({"ref": ref_of(&aria, "Leave"), "mode": "fast"}));
    assert!(!err, "{text}");
    assert_eq!(m.call("evaluate", json!({"expression": "location.pathname + window.old"})).1, "\"/start1\"");
}

/// Щелчок сработал, загрузку сервер не сохраняет: ответ говорит это и зовёт `fetch`, страница остаётся.
#[test]
fn mcp_click_that_starts_a_download_points_to_fetch() {
    let base = site();
    for engine in ["thread", "process"] {
        let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
        let (err, text, _) = m.call("navigate", json!({"url": format!("{base}/start")}));
        assert!(!err, "{engine}: {text}");
        m.call("evaluate", json!({"expression": "window.old = 1; document.body.insertAdjacentHTML('beforeend', '<a href=/dl>File</a>')"}));
        let (_, aria, _) = m.call("snapshot", json!({"format": "aria"}));
        let (err, text, _) = m.call("click", json!({"ref": ref_of(&aria, "File"), "mode": "fast"}));
        assert!(err && text.contains(&format!("{base}/dl: ")), "{engine}: {text}");
        assert!(text.contains("\nhint: the click worked") && text.contains("with fetch") && !text.contains("unavailable"), "{engine}: {text}");
        assert_eq!(m.call("fetch", json!({"url": format!("{base}/dl")})).1.lines().last(), Some("file"), "{engine}");
        assert_eq!(m.call("evaluate", json!({"expression": "location.pathname + window.old"})).1, "\"/start1\"", "{engine}");
    }
}

#[test]
fn run_keeps_the_page_and_reports_an_empty_answer() {
    let base = site();
    let (go, empty) = (format!("{base}/go"), format!("{base}/s204"));
    let (out, err, code) = untra(&["run", &go, "--profile", PROFILE, "--allow-private", "--eval", "location.pathname + document.title"]);
    assert_eq!((out.trim_matches('"'), code), ("/goStayed", Some(0)), "{err}");
    assert!(err.contains("the page did not change"), "{err}");
    let (_, err, code) = untra(&["run", &empty, "--profile", PROFILE, "--allow-private", "--eval", "1"]);
    assert!(code == Some(1) && err.contains("HTTP 204 has no document"), "{code:?}: {err}");
    let (_, err, code) = untra(&["fetch", &empty, "--profile", PROFILE, "--allow-private", "--eval", "1"]);
    assert!(code == Some(1) && err.contains("HTTP 204 has no document"), "{code:?}: {err}");
}
