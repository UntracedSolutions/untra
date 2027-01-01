//! Ответ документа удержан сервером: закрытие вкладки, вторая навигация, отсоединение сессии и срок не вешают страницу и
//! не теряют команд. Ответ держит сервер теста, а не время: запрос `/hold` приходит в канал вместе с соединением.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, channel};

use serde_json::{Value, json};

use crate::cdp::{self, call, connect, eval, navigate_wait, recv, send};
use crate::nav_about::{PROFILE, tab, untra};

fn reply(s: &mut TcpStream, status: &str, title: &str) {
    let body = if status.starts_with("204") { String::new() } else { format!("<!DOCTYPE html><title>{title}</title>") };
    let len = if body.is_empty() { String::new() } else { format!("Content-Type: text/html\r\nContent-Length: {}\r\n", body.len()) };
    let _ = write!(s, "HTTP/1.1 {status}\r\n{len}Connection: close\r\n\r\n{body}");
}

/// Соединения запросов `/hold*` — в канал без ответа; `/go` уходит на `/hold` скриптом, прочие пути — документ `page`.
fn site() -> (String, Receiver<TcpStream>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                if data.starts_with(b"GET /hold") {
                    let _ = tx.send(s);
                } else if data.starts_with(b"GET /go ") {
                    reply(&mut s, "200 OK", "go</title><script>location.href='/hold'</script><title>");
                } else {
                    reply(&mut s, "200 OK", "page");
                }
            });
        }
    });
    (base, rx)
}

fn navigate(s: &mut TcpStream, id: i64, sid: &str, url: &str) {
    send(s, json!({"id": id, "sessionId": sid, "method": "Page.navigate", "params": {"url": url}}));
}

/// Ответы на команды `ids` в любом порядке.
fn answers(s: &mut TcpStream, ids: &[i64]) -> Vec<Value> {
    let mut got = vec![Value::Null; ids.len()];
    while got.iter().any(Value::is_null) {
        let v = recv(s);
        if let Some(i) = ids.iter().position(|id| v["id"] == *id) {
            got[i] = v;
        }
    }
    got
}

const HREF: &str = "location.pathname + ' ' + document.title";

fn closing_the_tab(engine: &str) {
    let (base, held) = site();
    let (_c, mut s, other) = tab(engine);
    let (tid, sid) = cdp::open_page(&mut s, 30);
    navigate_wait(&mut s, 40, &sid, &format!("{base}/a"));
    navigate(&mut s, 41, &sid, &format!("{base}/hold"));
    let mut conn = held.recv().unwrap();
    // Ответа ещё нет: закрытие его не ждёт, соединение запроса обрывается.
    let (_, r) = call(&mut s, 42, None, "Target.closeTarget", json!({"targetId": tid}));
    assert_eq!(r["result"]["success"], true, "{r}");
    assert_eq!(conn.read(&mut [0u8; 1]).unwrap_or(0), 0);
    let targets = call(&mut s, 43, None, "Target.getTargets", json!({})).1;
    assert!(targets["result"]["targetInfos"].as_array().unwrap().iter().all(|t| t["targetId"] != tid.as_str()), "{targets}");
    navigate_wait(&mut s, 44, &other, &format!("{base}/b"));
    assert_eq!(eval(&mut s, 45, &other, HREF), "/b page");
}

#[test]
fn closing_the_tab_thread() {
    closing_the_tab("thread");
}

#[test]
#[cfg(unix)]
fn closing_the_tab_process() {
    closing_the_tab("process");
}

/// Поверх удержанного перехода — второй и команда странице: все получают ответ, документ — от второго.
fn second_navigation(engine: &str) {
    let (base, held) = site();
    let (_c, mut s, sid) = tab(engine);
    for (i, status) in ["200 OK", "204 No Content"].into_iter().enumerate() {
        let id = 100 + 20 * i as i64;
        navigate_wait(&mut s, id, &sid, &format!("{base}/a"));
        navigate(&mut s, id + 1, &sid, &format!("{base}/hold"));
        let mut conn = held.recv().unwrap();
        navigate(&mut s, id + 2, &sid, &format!("{base}/b"));
        send(&mut s, json!({"id": id + 3, "sessionId": sid, "method": "Runtime.evaluate", "params": {"expression": HREF}}));
        reply(&mut conn, status, "held");
        let got = answers(&mut s, &[id + 1, id + 2, id + 3]);
        assert!(got[1]["result"]["errorText"].is_null() && got[1]["result"]["loaderId"].is_string(), "{status}: {got:?}");
        assert_eq!(got[2]["result"]["result"]["value"], "/b page", "{status}");
        assert_eq!(eval(&mut s, id + 4, &sid, HREF), "/b page", "{status}");
    }
}

#[test]
fn second_navigation_thread() {
    second_navigation("thread");
}

#[test]
#[cfg(unix)]
fn second_navigation_process() {
    second_navigation("process");
}

/// Клиент отсоединился от цели (или совсем) — навигация идёт дальше, вкладка цела и отвечает новой сессии.
fn detaching_the_session(engine: &str) {
    let (base, held) = site();
    let (c, mut s, _) = tab(engine);
    let (tid, sid) = cdp::open_page(&mut s, 30);
    navigate_wait(&mut s, 40, &sid, &format!("{base}/a"));
    let attach = json!({"targetId": tid, "flatten": true});
    navigate(&mut s, 41, &sid, &format!("{base}/hold1"));
    let mut conn = held.recv().unwrap();
    let r = call(&mut s, 42, None, "Target.detachFromTarget", json!({"sessionId": sid})).1;
    assert!(r["error"].is_null(), "{r}");
    let r = call(&mut s, 43, None, "Target.attachToTarget", attach.clone()).1;
    let sid = r["result"]["sessionId"].as_str().unwrap_or_else(|| panic!("{r}")).to_string();
    reply(&mut conn, "200 OK", "one");
    assert_eq!(eval(&mut s, 44, &sid, HREF), "/hold1 one");
    navigate(&mut s, 45, &sid, &format!("{base}/hold2"));
    let mut conn = held.recv().unwrap();
    drop(s);
    let mut s = connect(&c);
    let r = call(&mut s, 1, None, "Target.attachToTarget", attach).1;
    let sid = r["result"]["sessionId"].as_str().unwrap_or_else(|| panic!("{r}")).to_string();
    reply(&mut conn, "204 No Content", "");
    assert_eq!(eval(&mut s, 2, &sid, HREF), "/hold1 one");
    call(&mut s, 3, Some(&sid), "Page.enable", json!({}));
    navigate_wait(&mut s, 4, &sid, &format!("{base}/b"));
    assert_eq!(eval(&mut s, 5, &sid, HREF), "/b page");
}

#[test]
fn detaching_the_session_thread() {
    detaching_the_session("thread");
}

#[test]
#[cfg(unix)]
fn detaching_the_session_process() {
    detaching_the_session("process");
}

/// Ответа нет вовсе: переход кончается по сроку вкладки (30 с), команда за ним не потеряна, вкладка работает.
fn deadline(engine: &str) {
    let (base, held) = site();
    let (_c, mut s, sid) = tab(engine);
    navigate_wait(&mut s, 40, &sid, &format!("{base}/a"));
    navigate(&mut s, 41, &sid, &format!("{base}/hold"));
    let _conn = held.recv().unwrap();
    send(&mut s, json!({"id": 42, "sessionId": sid, "method": "Runtime.evaluate", "params": {"expression": "1 + 1"}}));
    let got = answers(&mut s, &[41, 42]);
    // Долг: у Chrome `errorText` — код `net::`, здесь текст с адресом (`fullpage.rs`, `describe`).
    assert!(got[0]["result"]["errorText"].as_str().is_some_and(|t| t == format!("navigation timed out ({base}/hold: the page did not load within 30000 ms)")), "{got:?}");
    assert_eq!(got[1]["result"]["result"]["value"], 2, "{got:?}");
    navigate_wait(&mut s, 43, &sid, &format!("{base}/b"));
    assert_eq!(eval(&mut s, 44, &sid, HREF), "/b page");
}

#[test]
fn deadline_thread() {
    deadline("thread");
}

#[test]
#[cfg(unix)]
fn deadline_process() {
    deadline("process");
}

/// То же у `run`: код 1, в тексте — весь заданный срок.
#[test]
fn deadline_of_run() {
    let (base, _held) = site();
    let (_, err, code) = untra(&["run", &format!("{base}/go"), "--profile", PROFILE, "--allow-private", "--timeout", "4s", "--idle-ms", "20000"]);
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains(&format!("{base}/hold: the page did not load within 4000 ms")), "{err}");
}
