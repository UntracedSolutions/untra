//! Переход верхнего окна на `about:` — документ без запроса, как у Chrome 157 (съёмка): `Page.navigate`, скрипт, ссылка,
//! щелчок MCP, `run` и `fetch`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;

use serde_json::{Value, json};

use crate::cdp::{self, call, connect, eval, navigate_wait, recv};
use crate::mcp_pages::{Mcp, ref_of};

pub(crate) const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
/// Своя иконка: ответ `/favicon.ico` приходит после `load` и попадал в события следующего перехода.
const LINK: &str = "<!DOCTYPE html><title>Start</title><link rel=icon href='data:,'><a id=l href='about:blank'>Leave</a>";

/// `/s.js` — скрипт, прочие пути отвечают документом: `/go` уходит на `about:blank` скриптом, остальные — [`LINK`].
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
                let (mime, body) = match () {
                    () if data.starts_with(b"GET /go ") => ("text/html", "<!DOCTYPE html><title>Go</title><script>location.href='about:blank'</script>"),
                    () if data.starts_with(b"GET /s.js ") => ("text/javascript", "window.loaded = 'script'"),
                    () => ("text/html", LINK),
                };
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    base
}

pub(crate) fn tab(engine: &str) -> (cdp::Cdp, TcpStream, String) {
    let c = cdp::start_args(PROFILE, engine, &[], &[]);
    let mut s = connect(&c);
    let (_, sid) = cdp::open_page(&mut s, 1);
    for (i, m) in ["Network.enable", "Runtime.enable"].iter().enumerate() {
        call(&mut s, 10 + i as i64, Some(&sid), m, json!({}));
    }
    call(&mut s, 12, Some(&sid), "Page.setLifecycleEventsEnabled", json!({"enabled": true}));
    (c, s, sid)
}

/// Имена событий кадра и сети по порядку; у `lifecycleEvent` — вид.
pub(crate) fn names(evs: &[Value]) -> Vec<String> {
    evs.iter()
        .filter_map(|e| {
            let m = e["method"].as_str()?;
            match m {
                "Page.lifecycleEvent" => e["params"]["name"].as_str().filter(|n| !n.starts_with("network")).map(|n| format!("life {n}")),
                _ => Some(m.to_string()).filter(|m| m.starts_with("Page.") || m.starts_with("Network.")),
            }
        })
        .collect()
}

/// События перехода после его начала (съёмка 157), без `Network.*`.
const COMMIT: [&str; 7] =
    ["life init", "Page.frameNavigated", "Page.domContentEventFired", "life DOMContentLoaded", "Page.loadEventFired", "life load", "Page.frameStoppedLoading"];

const STATE: &str = "[location.href, document.compatMode, document.readyState, document.documentElement.outerHTML.length, typeof window.old].join()";

pub(crate) fn history(s: &mut TcpStream, id: i64, sid: &str) -> Vec<String> {
    let h = call(s, id, Some(sid), "Page.getNavigationHistory", json!({})).1;
    let list = h["result"]["entries"].as_array().unwrap();
    assert_eq!(h["result"]["currentIndex"], list.len() - 1, "{h}");
    list.iter().map(|e| e["url"].as_str().unwrap().to_string()).collect()
}

fn navigate_commits_about_documents(engine: &str) {
    let base = site();
    let (_c, mut s, sid) = tab(engine);
    // адрес, запись истории, URL кадра и его фрагмент
    let cases = [
        ("about:blank", "about:blank", "about:blank", Value::Null),
        ("about:blank#x", "about:blank#x", "about:blank", json!("#x")),
        ("about:blank?q", "about:blank?q", "about:blank?q", Value::Null),
        ("about:foo", "about:blank#blocked", "about:foo", Value::Null),
    ];
    for (i, (url, entry, frame_url, fragment)) in cases.into_iter().enumerate() {
        let id = 100 + 20 * i as i64;
        navigate_wait(&mut s, id, &sid, &format!("{base}/{i}"));
        eval(&mut s, id + 1, &sid, "window.old = 1");
        let (before, r) = call(&mut s, id + 2, Some(&sid), "Page.navigate", json!({"url": url}));
        assert!(r["result"]["errorText"].is_null() && r["result"]["isDownload"] == false, "{url}: {r}");
        assert_eq!(names(&before), ["Page.frameStartedNavigating", "Page.frameStartedLoading"], "{url}");
        let mut after = Vec::new();
        while !after.last().is_some_and(|e: &Value| e["method"] == "Page.frameStoppedLoading") {
            after.push(recv(&mut s));
        }
        assert_eq!(names(&after), COMMIT, "{url}");
        let frame = &after.iter().find(|e| e["method"] == "Page.frameNavigated").unwrap()["params"]["frame"];
        assert_eq!((&frame["url"], &frame["urlFragment"], &frame["loaderId"]), (&json!(frame_url), &fragment, &r["result"]["loaderId"]), "{frame}");
        let tree = call(&mut s, id + 3, Some(&sid), "Page.getFrameTree", json!({})).1;
        assert_eq!(&tree["result"]["frameTree"]["frame"], frame);
        assert_eq!(eval(&mut s, id + 4, &sid, STATE), format!("{url},BackCompat,complete,39,undefined"));
        assert_eq!(eval(&mut s, id + 5, &sid, "origin + document.referrer"), "null");
        assert_eq!(history(&mut s, id + 6, &sid).last().unwrap(), entry);
    }
    // Назад к документу из сети и снова вперёд, к `about:`.
    let h = call(&mut s, 300, Some(&sid), "Page.getNavigationHistory", json!({})).1["result"]["entries"].clone();
    let n = h.as_array().unwrap().len();
    call(&mut s, 301, Some(&sid), "Page.navigateToHistoryEntry", json!({"entryId": h[n - 2]["id"]}));
    assert_eq!(eval(&mut s, 302, &sid, "location.href"), format!("{base}/3"));
    call(&mut s, 303, Some(&sid), "Page.navigateToHistoryEntry", json!({"entryId": h[n - 1]["id"]}));
    assert_eq!(eval(&mut s, 304, &sid, "location.href"), "about:blank#blocked");
}

#[test]
fn navigate_commits_about_documents_thread() {
    navigate_commits_about_documents("thread");
}

#[test]
#[cfg(unix)]
fn navigate_commits_about_documents_process() {
    navigate_commits_about_documents("process");
}

#[test]
fn srcdoc_is_an_invalid_url_for_the_top_frame() {
    let (_c, mut s, sid) = tab("thread");
    let (evs, r) = call(&mut s, 20, Some(&sid), "Page.navigate", json!({"url": "about:srcdoc"}));
    assert_eq!((&r["result"]["errorText"], &r["result"]["isDownload"]), (&json!("net::ERR_INVALID_URL"), &json!(false)), "{r}");
    let net: Vec<_> = names(&evs).into_iter().filter(|m| m.starts_with("Network.")).collect();
    assert_eq!(net, ["Network.loadingFailed"]);
}

fn page_leaves_for_about_blank(engine: &str) {
    let base = site();
    let (_c, mut s, sid) = tab(engine);
    for (i, (script, replace)) in [("location.href='about:blank'", false), ("location.replace('about:blank')", true), ("l.click()", false)].into_iter().enumerate() {
        let id = 100 + 20 * i as i64;
        navigate_wait(&mut s, id, &sid, &format!("{base}/{i}"));
        let before = history(&mut s, id + 1, &sid);
        let (mut evs, _) = call(&mut s, id + 2, Some(&sid), "Runtime.evaluate", json!({"expression": format!("window.old = 1; {script}"), "userGesture": true}));
        while !evs.last().is_some_and(|e| e["method"] == "Page.frameStoppedLoading") {
            evs.push(recv(&mut s));
        }
        let got = names(&evs);
        let at = got.iter().position(|n| n == "Page.frameStartedNavigating").unwrap_or_else(|| panic!("{script}: {got:?}"));
        assert_eq!(got[at + 1], "Page.frameStartedLoading", "{script}");
        assert_eq!(got[at + 2..], COMMIT, "{script}");
        assert_eq!(eval(&mut s, id + 3, &sid, STATE), "about:blank,BackCompat,complete,39,undefined", "{script}");
        let after = history(&mut s, id + 4, &sid);
        assert_eq!(after.len(), before.len() + usize::from(!replace), "{script}: {after:?}");
        assert_eq!(after.last().unwrap(), "about:blank");
    }
}

#[test]
fn page_leaves_for_about_blank_thread() {
    page_leaves_for_about_blank("thread");
}

#[test]
#[cfg(unix)]
fn page_leaves_for_about_blank_process() {
    page_leaves_for_about_blank("process");
}

#[test]
fn mcp_click_leaves_for_about_blank_and_back() {
    let base = site();
    let mut m = Mcp::start_in("thread", PROFILE, &["--allow-private"]);
    let (err, text, _) = m.call("navigate", json!({"url": format!("{base}/a")}));
    assert!(!err, "{text}");
    let (_, aria, _) = m.call("snapshot", json!({"format": "aria"}));
    let (err, text, _) = m.call("click", json!({"ref": ref_of(&aria, "Leave"), "mode": "fast"}));
    assert!(!err && text.contains("about:blank"), "{text}");
    assert_eq!(m.call("evaluate", json!({"expression": "location.href"})).1, "\"about:blank\"");
    let (err, text, meta) = m.call("history", json!({"action": "back"}));
    assert!(!err, "{text}");
    assert_eq!(meta["url"], format!("{base}/a"));
}

pub(crate) fn untra(args: &[&str]) -> (String, String, Option<i32>) {
    let o = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .args(args)
        .output()
        .unwrap();
    (String::from_utf8_lossy(&o.stdout).trim_end().to_string(), String::from_utf8_lossy(&o.stderr).into_owned(), o.status.code())
}

#[test]
fn run_ends_on_about_blank_and_fetch_refuses_it() {
    let go = format!("{}/go", site());
    for args in [
        &["run", &go, "--profile", PROFILE, "--allow-private", "--eval", "location.href"][..],
        &["run", "about:blank", "--profile", PROFILE, "--eval", "location.href"],
    ] {
        let (out, err, code) = untra(args);
        assert_eq!((out.trim_matches('"'), code), ("about:blank", Some(0)), "{args:?}: {err}");
    }
    let (_, err, code) = untra(&["fetch", "about:blank", "--profile", PROFILE]);
    assert!(code == Some(1) || code == Some(2), "{code:?}");
    assert!(err.contains("http or https"), "{err}");
}

/// Параметры первого подходящего события; чего ещё нет, того ждёт.
fn until(s: &mut TcpStream, evs: &mut Vec<Value>, what: impl Fn(&Value) -> bool) -> Value {
    loop {
        if let Some(e) = evs.iter().find(|e| what(e)) {
            return e["params"].clone();
        }
        evs.push(recv(s));
    }
}

/// `setContent` Playwright и Puppeteer: `document.write` в открытый заново документ.
fn set_content(s: &mut TcpStream, id: i64, sid: &str, html: &str) -> Vec<Value> {
    let js = format!("document.open(); document.write({}); document.close()", json!(html).to_string().replace("</", "<\\/"));
    call(s, id, Some(sid), "Runtime.evaluate", json!({"expression": js})).0
}

/// Документ `about:blank` пришёл без сети, но сеть у него есть: подресурсы, `fetch()`, `Network.*` и перехват `Fetch`.
fn about_blank_keeps_the_network(engine: &str) {
    let base = site();
    let (_c, mut s, sid) = tab(engine);
    navigate_wait(&mut s, 100, &sid, &format!("{base}/a"));
    for (i, script) in [None, Some("location.href='about:blank'")].into_iter().enumerate() {
        let id = 200 + 50 * i as i64;
        let mut evs = match script {
            None => call(&mut s, id, Some(&sid), "Page.navigate", json!({"url": "about:blank"})).0,
            Some(js) => {
                navigate_wait(&mut s, id + 1, &sid, &format!("{base}/b"));
                call(&mut s, id, Some(&sid), "Runtime.evaluate", json!({"expression": js})).0
            }
        };
        until(&mut s, &mut evs, |e| e["method"] == "Page.frameStoppedLoading");
        let loader = until(&mut s, &mut evs, |e| e["method"] == "Page.frameNavigated")["frame"]["loaderId"].clone();
        let mut evs = set_content(&mut s, id + 2, &sid, &format!("<iframe src='{base}/frame'></iframe><script src='{base}/s.js'></script><p>set</p>"));
        // Порядок — съёмка 157 (20 повторов из 20 на обоих путях): документ кадра, затем скрипт. `frameId`, `loaderId`, `requestId` и
        // `initiator` у документа кадра в Chrome другие, здесь они не закреплены: долг до 02.01.2027, `SPEC.md`, `cdpnet.rs`.
        let frame = format!("{base}/frame");
        let sent = until(&mut s, &mut evs, |e| e["method"] == "Network.requestWillBeSent");
        assert_eq!((&sent["request"]["url"], &sent["type"], &sent["documentURL"]), (&json!(frame), &json!("Document"), &json!(frame)));
        // Равный `loaderId` главного Playwright и Puppeteer приняли бы за переход самой страницы.
        assert_ne!(sent["requestId"], loader);
        let first = sent["requestId"].clone();
        let sent = until(&mut s, &mut evs, |e| e["method"] == "Network.requestWillBeSent" && e["params"]["requestId"] != first);
        assert_eq!((&sent["request"]["url"], &sent["type"], &sent["documentURL"]), (&json!(format!("{base}/s.js")), &json!("Script"), &json!("about:blank")));
        assert_eq!(sent["loaderId"], loader);
        // `requestId` = `loaderId` только у запроса документа (`identifiers_factory.cc`, `RequestId`), а его не было.
        assert_ne!(sent["requestId"], loader);
        until(&mut s, &mut evs, |e| e["method"] == "Network.loadingFinished" && e["params"]["requestId"] == sent["requestId"]);
        let body = call(&mut s, id + 3, Some(&sid), "Network.getResponseBody", json!({"requestId": sent["requestId"]})).1;
        assert_eq!(body["result"]["body"], "window.loaded = 'script'", "{body}");
        // Исполнение — после исхода в сети, отдельной задачей.
        let ready = json!({"expression": "new Promise(f => { const t = () => window.loaded ? f(loaded + document.querySelector('p').textContent) : setTimeout(t, 1); t(); })", "awaitPromise": true});
        assert_eq!(call(&mut s, id + 4, Some(&sid), "Runtime.evaluate", ready).1["result"]["result"]["value"], "scriptset");
        let fetch = json!({"expression": format!("fetch('{base}/x').then(r => r.status)"), "awaitPromise": true});
        let (mut evs, r) = call(&mut s, id + 5, Some(&sid), "Runtime.evaluate", fetch);
        assert_eq!(r["result"]["result"]["value"], 200, "{r}");
        let sent = until(&mut s, &mut evs, |e| e["method"] == "Network.requestWillBeSent");
        assert_eq!((&sent["type"], &sent["loaderId"]), (&json!("Fetch"), &loader));
        until(&mut s, &mut evs, |e| e["method"] == "Network.loadingFinished" && e["params"]["requestId"] == sent["requestId"]);
    }
}

#[test]
fn about_blank_keeps_the_network_thread() {
    about_blank_keeps_the_network("thread");
}

#[test]
#[cfg(unix)]
fn about_blank_keeps_the_network_process() {
    about_blank_keeps_the_network("process");
}

/// Перехват видит запросы нового документа, а сам переход — нет.
#[test]
fn about_blank_requests_are_intercepted() {
    let base = site();
    let (_c, mut s, sid) = tab("thread");
    navigate_wait(&mut s, 100, &sid, &format!("{base}/a"));
    call(&mut s, 101, Some(&sid), "Fetch.enable", json!({}));
    // Скрипт до документа: его запрос — первый в журнале новой загрузки и уходит, пока переход не принят.
    let early = format!("fetch('{base}/early').then(r => r.text()).then(t => window.early = t)");
    call(&mut s, 102, Some(&sid), "Page.addScriptToEvaluateOnNewDocument", json!({"source": early}));
    let (mut evs, r) = call(&mut s, 103, Some(&sid), "Page.navigate", json!({"url": "about:blank"}));
    let paused = until(&mut s, &mut evs, |e| e["method"] == "Fetch.requestPaused");
    assert_eq!((&paused["request"]["url"], &paused["resourceType"]), (&json!(format!("{base}/early")), &json!("Fetch")));
    let sent = until(&mut s, &mut evs, |e| e["method"] == "Network.requestWillBeSent");
    assert_eq!((&sent["requestId"], &sent["documentURL"], &sent["loaderId"]), (&paused["networkId"], &json!("about:blank"), &r["result"]["loaderId"]));
    assert_ne!(sent["requestId"], sent["loaderId"]);
    let answer = json!({"requestId": paused["requestId"], "responseCode": 200, "responseHeaders": [{"name": "Access-Control-Allow-Origin", "value": "*"}], "body": "aGk="});
    evs.extend(call(&mut s, 104, Some(&sid), "Fetch.fulfillRequest", answer).0);
    until(&mut s, &mut evs, |e| e["method"] == "Network.loadingFinished" && e["params"]["requestId"] == sent["requestId"]);
    let ready = json!({"expression": "new Promise(f => { const t = () => window.early ? f(early) : setTimeout(t, 1); t(); })", "awaitPromise": true});
    assert_eq!(call(&mut s, 105, Some(&sid), "Runtime.evaluate", ready).1["result"]["result"]["value"], "hi");
}

#[test]
fn run_on_about_blank_has_the_network() {
    let base = site();
    let js = format!("fetch('{base}/x').then(r => new Promise(f => {{ const e = document.createElement('script'); e.src = '{base}/s.js'; e.onload = () => f(location.href + r.status + loaded); document.head.append(e); }}))");
    for from in [format!("{base}/go"), "about:blank".to_string()] {
        let (out, err, code) = untra(&["run", &from, "--profile", PROFILE, "--allow-private", "--eval", &js]);
        assert_eq!((out.trim_matches('"'), code), ("about:blank200script", Some(0)), "{from}: {err}");
    }
}

/// Соседние схемы и вложенный `about:blank` переходом верхнего окна на `about:` не считаются.
fn other_schemes_and_frames(engine: &str) {
    let base = site();
    let (_c, mut s, sid) = tab(engine);
    navigate_wait(&mut s, 100, &sid, &format!("{base}/a"));
    let before = history(&mut s, 101, &sid);
    // `javascript:` перехода не начинает: документ прежний (исполнения верхним окном в движке нет — долг крейта dom).
    for (i, js) in ["window.old = 1; location.href = 'javascript:void 0'", "l.href = 'javascript:void 0'; l.click()"].into_iter().enumerate() {
        call(&mut s, 102 + i as i64, Some(&sid), "Runtime.evaluate", json!({"expression": js, "userGesture": true}));
    }
    assert_eq!(eval(&mut s, 104, &sid, "location.pathname + window.old"), "/a1");
    // Вложенный кадр: документ родителя прежний, у кадра — его происхождение; навигация кадра верх не трогает.
    let frame = "const f = document.createElement('iframe'); f.src = 'about:blank'; document.body.append(f); const w = f.contentWindow; w.name = 'in'; w.fetch(origin + '/x').then(async r => { await 0; return [w.location.href, w.origin === origin, r.status, window.old].join() })";
    let r = call(&mut s, 105, Some(&sid), "Runtime.evaluate", json!({"expression": frame, "awaitPromise": true})).1;
    assert_eq!(r["result"]["result"]["value"], "about:blank,true,200,1", "{r}");
    let again = "new Promise(d => { f.onload = () => d([f.contentWindow.location.href, window.old].join()); f.contentWindow.location.replace('about:blank?again') })";
    let r = call(&mut s, 106, Some(&sid), "Runtime.evaluate", json!({"expression": again, "awaitPromise": true})).1;
    assert_eq!(r["result"]["result"]["value"], "about:blank?again,1", "{r}");
    assert_eq!(history(&mut s, 107, &sid), before);
    // `data:` — запрос документа (`requestId` = `loaderId`), дальше обычная сеть.
    let url = format!("data:text/html,<title>D</title><script src='{base}/s.js'></script>#f");
    let evs = navigate_wait(&mut s, 108, &sid, &url);
    let sent: Vec<_> = evs.iter().filter(|e| e["method"] == "Network.requestWillBeSent").map(|e| &e["params"]).collect();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!((&sent[0]["type"], &sent[0]["requestId"]), (&json!("Document"), &sent[0]["loaderId"]));
    assert_ne!(sent[1]["requestId"], sent[1]["loaderId"]);
    // `documentURL` — без фрагмента, он отдельно (`network_handler.cc:3285`, `inspector_network_agent.cc:1444`).
    let bare = json!(url.strip_suffix("#f").unwrap());
    assert_eq!((&sent[0]["documentURL"], &sent[1]["documentURL"], &sent[1]["initiator"]["url"]), (&bare, &bare, &bare));
    assert_eq!(eval(&mut s, 109, &sid, "document.title + loaded"), "Dscript");
    let evs = navigate_wait(&mut s, 110, &sid, &format!("{base}/a#f"));
    let of = |m: &str| evs.iter().find(|e| e["method"] == m).unwrap_or_else(|| panic!("{m}: {evs:?}"))["params"].clone();
    let (sent, got) = (of("Network.requestWillBeSent"), of("Network.responseReceived"));
    let bare = json!(format!("{base}/a"));
    assert_eq!((&sent["documentURL"], &sent["request"]["url"], &sent["request"]["urlFragment"], &got["response"]["url"]), (&bare, &bare, &json!("#f"), &bare));
    let all = call(&mut s, 111, None, "Target.getTargets", json!({})).1;
    let urls: Vec<_> = all["result"]["targetInfos"].as_array().unwrap().iter().filter(|t| t["type"] == "page").map(|t| &t["url"]).collect();
    assert_eq!(urls, [&json!(format!("{base}/a#f"))], "{all}");
}

#[test]
fn other_schemes_and_frames_thread() {
    other_schemes_and_frames("thread");
}

#[test]
#[cfg(unix)]
fn other_schemes_and_frames_process() {
    other_schemes_and_frames("process");
}
