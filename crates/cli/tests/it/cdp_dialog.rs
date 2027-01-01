//! Простые диалоги под CDP: `Page.javascriptDialogOpening` → `Page.handleJavaScriptDialog` →
//! `Page.javascriptDialogClosed` (`page_handler.cc:624-676`, `:1792`), подавление без `Page.enable`.
//! Скрипт с диалогом исполняется в одном соединении, ответ на диалог — из второго (сервер исполняет команды
//! соединения по одной).

use std::io::{Read, Write};
use std::net::TcpStream;
use serde_json::{Value, json};
use super::cdp::{Cdp, call, connect, eval, open_page, send, start_args};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

fn start() -> Cdp {
    start_args(PROFILE, "thread", &[], &[])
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

fn wait_event(s: &mut TcpStream, method: &str) -> Value {
    loop {
        let v = recv(s);
        if v["method"] == method {
            return v;
        }
    }
}

/// Второе соединение с сессией той же цели и включённым `Page`.
fn second(cdp: &Cdp, tid: &str) -> (TcpStream, String) {
    let mut b = connect(cdp);
    let (_, r) = call(&mut b, 1, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
    let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    call(&mut b, 2, Some(&sid), "Page.enable", json!({}));
    (b, sid)
}

/// Скрипт с диалогом в соединении `a` (в своём потоке): его события и значение.
fn eval_async(mut a: TcpStream, sid: String, id: i64, expr: &'static str) -> std::thread::JoinHandle<(TcpStream, Vec<Value>, Value)> {
    std::thread::spawn(move || {
        let (evs, r) = call(&mut a, id, Some(&sid), "Runtime.evaluate", json!({"expression": expr, "returnByValue": true}));
        let v = r["result"]["result"]["value"].clone();
        (a, evs, v)
    })
}

fn names(evs: &[Value]) -> Vec<&str> {
    evs.iter().filter_map(|e| e["method"].as_str()).filter(|m| m.contains("Dialog")).collect()
}

#[test]
fn dialog_opening_handle_closed() {
    let cdp = start();
    let mut a = connect(&cdp);
    let (tid, sid) = open_page(&mut a, 10);
    let (mut b, sid_b) = second(&cdp, &tid);
    // Диалога нет — `InvalidParams` (`page_handler.cc:1800`).
    let (_, r) = call(&mut b, 3, Some(&sid_b), "Page.handleJavaScriptDialog", json!({"accept": true}));
    assert_eq!(r["error"]["code"], -32602, "{r}");
    assert_eq!(r["error"]["message"], "No dialog is showing", "{r}");
    let (_, r) = call(&mut b, 4, Some(&sid_b), "Page.handleJavaScriptDialog", json!({}));
    assert_eq!(r["error"]["code"], -32602, "{r}");

    assert_eq!(eval(&mut a, 19, &sid, "String(window.closed)"), "false");
    let job = eval_async(a, sid.clone(), 20, "String(confirm('sure?\\r\\nreally'))");
    let open = wait_event(&mut b, "Page.javascriptDialogOpening");
    assert_eq!(
        open["params"],
        json!({"url": "about:blank", "frameId": tid, "message": "sure?\nreally", "type": "confirm", "hasBrowserHandler": true, "defaultPrompt": ""})
    );
    let (evs, r) = call(&mut b, 5, Some(&sid_b), "Page.handleJavaScriptDialog", json!({"accept": true}));
    assert_eq!(r["result"], json!({}), "{r}");
    let closed = evs.iter().find(|e| e["method"] == "Page.javascriptDialogClosed").expect("javascriptDialogClosed до ответа");
    assert_eq!(closed["params"], json!({"frameId": tid, "result": true, "userInput": ""}));
    let (a, evs, v) = job.join().unwrap();
    assert_eq!(v, "true");
    assert_eq!(names(&evs), ["Page.javascriptDialogOpening", "Page.javascriptDialogClosed"]);

    // `prompt`: введённый текст; без `promptText` принятый — пустая строка; отказ — `null`.
    let job = eval_async(a, sid.clone(), 21, "prompt('name?', 'Ann')");
    let open = wait_event(&mut b, "Page.javascriptDialogOpening");
    assert_eq!(open["params"]["type"], "prompt");
    assert_eq!(open["params"]["defaultPrompt"], "Ann");
    call(&mut b, 6, Some(&sid_b), "Page.handleJavaScriptDialog", json!({"accept": true, "promptText": "Bob"}));
    let (a, _, v) = job.join().unwrap();
    assert_eq!(v, "Bob");
    let job = eval_async(a, sid.clone(), 22, "prompt('name?', 'Ann')");
    wait_event(&mut b, "Page.javascriptDialogOpening");
    call(&mut b, 7, Some(&sid_b), "Page.handleJavaScriptDialog", json!({"accept": true}));
    let (a, _, v) = job.join().unwrap();
    assert_eq!(v, "");
    let job = eval_async(a, sid.clone(), 23, "String(prompt('name?', 'Ann')) + typeof alert('x')");
    wait_event(&mut b, "Page.javascriptDialogOpening");
    call(&mut b, 8, Some(&sid_b), "Page.handleJavaScriptDialog", json!({"accept": false}));
    let open = wait_event(&mut b, "Page.javascriptDialogOpening");
    assert_eq!(open["params"]["type"], "alert");
    call(&mut b, 9, Some(&sid_b), "Page.handleJavaScriptDialog", json!({"accept": true}));
    let (mut a, _, v) = job.join().unwrap();
    assert_eq!(v, "nullundefined");
    // После ответа страница живёт дальше.
    assert_eq!(eval(&mut a, 30, &sid, "1 + 1"), 2);
}

#[test]
fn dialogs_suppressed_without_page_domain() {
    let cdp = start();
    let mut a = connect(&cdp);
    let (_, r) = call(&mut a, 1, None, "Target.createTarget", json!({"url": "about:blank"}));
    let tid = r["result"]["targetId"].as_str().unwrap().to_string();
    let (_, r) = call(&mut a, 2, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
    let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    assert_eq!(eval(&mut a, 3, &sid, "[typeof alert('x'), confirm('q'), prompt('p', 'd')].join()"), "undefined,false,");
    assert_eq!(eval(&mut a, 4, &sid, "prompt('p') === null"), true);
    // `Page.enable`, затем `Page.disable` — снова подавление.
    call(&mut a, 5, Some(&sid), "Page.enable", json!({}));
    call(&mut a, 6, Some(&sid), "Page.disable", json!({}));
    assert_eq!(eval(&mut a, 7, &sid, "confirm('q')"), false);
    // Сессия с `Page` отключена без `Page.disable` — ждать ответа не от кого.
    let (_, r) = call(&mut a, 8, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
    let other = r["result"]["sessionId"].as_str().unwrap().to_string();
    call(&mut a, 9, Some(&other), "Page.enable", json!({}));
    call(&mut a, 10, None, "Target.detachFromTarget", json!({"sessionId": other}));
    assert_eq!(eval(&mut a, 11, &sid, "confirm('q')"), false);
    let _ = a.write_all(&[0x88, 0x80, 0, 0, 0, 0]);
}

/// Сценарий Playwright: одно соединение, скрипт с диалогом и ответ на него — сообщениями одного сокета без ожидания
/// ответа на `Runtime.evaluate`. Ответ шлёт сессия `answer` того же соединения.
fn dialog_flow(same_session: bool) {
    let cdp = start();
    let mut s = connect(&cdp);
    let (tid, sid) = open_page(&mut s, 10);
    let answer = if same_session {
        sid.clone()
    } else {
        let (_, r) = call(&mut s, 13, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
        let other = r["result"]["sessionId"].as_str().unwrap().to_string();
        call(&mut s, 14, Some(&other), "Page.enable", json!({}));
        other
    };
    s.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    let cases: [(&str, Value, &str, &str, Value, Value); 3] = [
        ("String(confirm('sure?'))", json!({"accept": true}), "confirm", "", json!("true"), json!({"result": true, "userInput": ""})),
        ("prompt('name?', 'Ann')", json!({"accept": true, "promptText": "Bob"}), "prompt", "Ann", json!("Bob"), json!({"result": true, "userInput": "Bob"})),
        ("typeof alert('hi')", json!({"accept": true}), "alert", "", json!("undefined"), json!({"result": true, "userInput": ""})),
    ];
    let mut id = 20;
    for (expr, reply, kind, default, value, closed) in cases {
        let eval_id = id;
        send(&mut s, json!({"id": eval_id, "sessionId": sid, "method": "Runtime.evaluate", "params": {"expression": expr, "returnByValue": true}}));
        let open = loop {
            let v = recv(&mut s);
            assert_ne!(v["id"], eval_id, "evaluate answered before the dialog: {v}");
            if v["method"] == "Page.javascriptDialogOpening" && v["sessionId"] == json!(answer) {
                break v;
            }
        };
        assert_eq!(open["params"]["type"], kind, "{open}");
        assert_eq!(open["params"]["defaultPrompt"], default, "{open}");
        let handle_id = id + 1;
        send(&mut s, json!({"id": handle_id, "sessionId": answer, "method": "Page.handleJavaScriptDialog", "params": reply}));
        // `javascriptDialogClosed` — до обоих ответов (как `DidCloseJavaScriptDialog` до продолжения скрипта); ответы
        // `handleJavaScriptDialog` и `evaluate` друг с другом не упорядочены.
        let mut seen = Vec::new();
        while seen.len() < 3 {
            let v = recv(&mut s);
            if v["method"] == "Page.javascriptDialogClosed" && v["sessionId"] == json!(answer) {
                let mut want = closed.clone();
                want["frameId"] = json!(tid);
                assert_eq!(v["params"], want, "{v}");
                seen.push("closed");
            } else if v["id"] == handle_id {
                assert_eq!(v["result"], json!({}), "{v}");
                seen.push("handle");
            } else if v["id"] == eval_id {
                assert_eq!(v["result"]["result"]["value"], value, "{v}");
                seen.push("eval");
            }
        }
        assert_eq!(seen[0], "closed", "{seen:?}");
        id += 2;
    }
}

#[test]
fn dialog_answered_in_same_session() {
    dialog_flow(true);
}

#[test]
fn dialog_answered_in_other_session() {
    dialog_flow(false);
}
