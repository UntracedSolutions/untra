//! `back`/`forward`/`reload` `untra mcp` — обход истории сеанса вкладки страницы (`PageBackend::traverse`), а не
//! журнала адресов сервера: записи от ссылок и `pushState`/фрагментов документа в ней есть, препятствие после
//! обхода — как после `navigate`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::mcp_pages::Mcp;

/// Профиль щелчков `mcp_pages` (`FRAMES_PROFILE`).
const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");

/// Запросы документов: путь и заголовки (имена в нижнем регистре).
type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// HTTP/1.1 на 127.0.0.1: `/one` (ссылка на `/two`), `/two`, `/app`, `/limited` (429, `Retry-After: 7`); остальное — 404.
fn server() -> (u16, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let log = log.clone();
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&data).to_ascii_lowercase();
                let path = head.split(' ').nth(1).unwrap_or("").to_string();
                log.lock().unwrap().push((path.clone(), head));
                let (status, extra, body) = match path.as_str() {
                    "/one" => ("200 OK", "", "<!DOCTYPE html><title>One</title><body><a href=/two>To two</a><p>page one</p>"),
                    "/app" => ("200 OK", "", "<!DOCTYPE html><title>App</title><script>window.ev = []; addEventListener('hashchange', () => ev.push('hash')); addEventListener('popstate', () => ev.push('pop'));</script><p>app</p>"),
                    "/two" => ("200 OK", "", "<!DOCTYPE html><title>Two</title><p>page two</p>"),
                    "/limited" => ("429 Too Many Requests", "Retry-After: 7\r\n", "slow down"),
                    _ => ("404 Not Found", "", "nope"),
                };
                let r = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(r.as_bytes());
            });
        }
    });
    (port, seen)
}

fn ok(m: &mut Mcp, tool: &str, args: Value) -> Value {
    let (err, text, meta) = m.call(tool, args);
    assert!(!err, "{tool}: {text}");
    meta
}

/// Заголовки последнего запроса документа `path`.
fn last_head(seen: &Seen, path: &str) -> String {
    seen.lock().unwrap().iter().rev().find(|(p, _)| p == path).map(|(_, h)| h.clone()).unwrap_or_default()
}

#[test]
fn back_forward_follow_tab_history_with_links_and_obstacle() {
    let (port, seen) = server();
    let base = format!("http://127.0.0.1:{port}");
    let mut m = Mcp::start_in("thread", PROFILE, &["--allow-private"]);
    ok(&mut m, "navigate", json!({"url": format!("{base}/limited")}));
    ok(&mut m, "navigate", json!({"url": format!("{base}/one")}));
    // Переход по ссылке — запись истории вкладки (журнал сервера его не знает).
    let (_, aria, _) = m.call("snapshot", json!({"format": "aria"}));
    let line = aria.lines().find(|l| l.contains("To two")).unwrap_or_else(|| panic!("{aria}"));
    let r: u64 = line.split("[ref=").nth(1).unwrap().split(']').next().unwrap().parse().unwrap();
    let (err, text, _) = m.call("click", json!({"ref": r, "mode": "fast"}));
    assert!(!err && text.contains("/two"), "{text}");

    let meta = ok(&mut m, "history", json!({"action": "back"}));
    assert_eq!(meta["url"], format!("{base}/one"), "{meta}");
    assert!(meta.get("obstacle").is_none(), "{meta}");
    // Запись адресной строки — с активацией пользователя, как кнопка «Назад» Chrome.
    assert!(last_head(&seen, "/one").contains("sec-fetch-user: ?1"));

    let meta = ok(&mut m, "history", json!({"action": "back"}));
    assert_eq!(meta["url"], format!("{base}/limited"), "{meta}");
    assert_eq!(meta["status"], 429);
    let o = &meta["obstacle"];
    assert_eq!((o["kind"].as_str(), o["retry_after_s"].as_u64()), (Some("rate_limited"), Some(7)), "{meta}");
    let (err, text, _) = m.call("history", json!({"action": "back"}));
    assert!(!err && text.contains("no previous page in history: stayed") && text.contains("/limited"), "{text}");

    ok(&mut m, "history", json!({"action": "forward"}));
    let meta = ok(&mut m, "history", json!({"action": "forward"}));
    assert_eq!(meta["url"], format!("{base}/two"), "{meta}");
    assert!(meta.get("obstacle").is_none(), "{meta}");
    // Запись от ссылки — без активации (`navigation_controller_impl.cc:2402`).
    assert!(!last_head(&seen, "/two").contains("sec-fetch-user"), "{}", last_head(&seen, "/two"));
    let (err, text, _) = m.call("history", json!({"action": "forward"}));
    assert!(!err && text.contains("no next page in history: stayed"), "{text}");

    // Перезагрузка — `ReloadType::NORMAL`: документ с проверкой кэша.
    let before = seen.lock().unwrap().len();
    let meta = ok(&mut m, "history", json!({"action": "reload"}));
    assert_eq!(meta["url"], format!("{base}/two"), "{meta}");
    assert_eq!(seen.lock().unwrap().len(), before + 1);
    assert!(last_head(&seen, "/two").contains("cache-control: max-age=0"), "{}", last_head(&seen, "/two"));
}

#[test]
fn back_forward_walk_fragment_entries_of_the_document() {
    let (port, _) = server();
    let base = format!("http://127.0.0.1:{port}");
    let mut m = Mcp::start_in("thread", PROFILE, &["--allow-private"]);
    ok(&mut m, "navigate", json!({"url": format!("{base}/one")}));
    // Записи документа (фрагмент, `pushState`) — в истории вкладки.
    let (err, text, _) = m.call("evaluate", json!({"expression": "location.hash = 'a'; history.pushState(null, '', '/one#b'); history.length"}));
    assert!(!err && text.contains('3'), "{text}");
    ok(&mut m, "navigate", json!({"url": format!("{base}/two")}));
    let meta = ok(&mut m, "history", json!({"action": "back"}));
    assert_eq!(meta["url"], format!("{base}/one#b"), "{meta}");
    let meta = ok(&mut m, "history", json!({"action": "back"}));
    assert_eq!(meta["url"], format!("{base}/one#a"), "{meta}");
    let meta = ok(&mut m, "history", json!({"action": "back"}));
    assert_eq!(meta["url"], format!("{base}/one"), "{meta}");
    let meta = ok(&mut m, "history", json!({"action": "forward"}));
    assert_eq!(meta["url"], format!("{base}/one#a"), "{meta}");
    // Новая запись документа отбрасывает записи впереди.
    let (err, text, _) = m.call("evaluate", json!({"expression": "location.hash = 'c'; location.href"}));
    assert!(!err && text.contains("#c"), "{text}");
    let (err, text, _) = m.call("history", json!({"action": "forward"}));
    assert!(!err && text.contains("no next page in history: stayed"), "{text}");
    let meta = ok(&mut m, "history", json!({"action": "back"}));
    assert_eq!(meta["url"], format!("{base}/one#a"), "{meta}");
}

fn count(seen: &Seen, path: &str) -> usize {
    seen.lock().unwrap().iter().filter(|(p, _)| p == path).count()
}

#[test]
fn back_in_document_does_not_reload_and_fires_events() {
    let (port, seen) = server();
    let base = format!("http://127.0.0.1:{port}");
    let mut m = Mcp::start_in("thread", PROFILE, &["--allow-private"]);
    ok(&mut m, "navigate", json!({"url": format!("{base}/app")}));
    let (err, text, _) = m.call("evaluate", json!({"expression": "location.hash = 'f'; history.pushState(null, '', '/app?p=1'); history.length"}));
    assert!(!err && text.contains('3'), "{text}");
    let (_, text, _) = m.call("evaluate", json!({"expression": "location.href"}));
    assert!(text.contains("/app?p=1"), "{text}");
    // Назад внутри документа: события `popstate`/`hashchange`, без новой загрузки.
    let meta = ok(&mut m, "history", json!({"action": "back"}));
    assert_eq!(meta["url"], format!("{base}/app#f"), "{meta}");
    let (err, text, _) = m.call("evaluate", json!({"expression": "ev.join()"}));
    // Фрагмент (`location.hash`): `pop`, `hash`; обход `?p=1` -> `#f`: адреса различаются не только фрагментом — `hashchange` нет (Blink).
    assert!(!err && text.trim().trim_matches('"') == "pop,hash,pop", "{text}");
    let meta = ok(&mut m, "history", json!({"action": "back"}));
    assert_eq!(meta["url"], format!("{base}/app"), "{meta}");
    assert_eq!(meta["title"], "App", "{meta}");
    let meta = ok(&mut m, "history", json!({"action": "forward"}));
    assert_eq!(meta["url"], format!("{base}/app#f"), "{meta}");
    assert_eq!(count(&seen, "/app"), 1, "документ запрошен один раз: {:?}", seen.lock().unwrap());
}

#[test]
fn back_across_document_boundary_still_loads() {
    let (port, seen) = server();
    let base = format!("http://127.0.0.1:{port}");
    let mut m = Mcp::start_in("thread", PROFILE, &["--allow-private"]);
    ok(&mut m, "navigate", json!({"url": format!("{base}/app")}));
    ok(&mut m, "evaluate", json!({"expression": "location.hash = 'f'"}));
    ok(&mut m, "navigate", json!({"url": format!("{base}/two")}));
    let meta = ok(&mut m, "history", json!({"action": "back"}));
    assert_eq!(meta["url"], format!("{base}/app#f"), "{meta}");
    assert_eq!(count(&seen, "/app"), 2, "{:?}", seen.lock().unwrap());
}
