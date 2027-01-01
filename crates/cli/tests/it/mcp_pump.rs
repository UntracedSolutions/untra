//! Страница живёт между вызовами `untra mcp` (как рендерер Chrome): её цикл событий идёт сам,
//! а без работы поток страницы ждёт задание, не тратя CPU. Режимы `thread` и `process`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

use serde_json::json;

use super::mcp_pages::{Mcp, PROFILE};

/// Задержка ответа `/slow.js`.
const SLOW: Duration = Duration::from_millis(1000);

const PUMP_PAGE: &str = "<!DOCTYPE html><title>Pump</title>\
    <script>addEventListener('load', function () { window.loadedAt = performance.now(); });</script>\
    <script src=/slow.js></script>";

/// Страница с работой только в будущем: таймер через 10 минут и запрос без ответа.
const IDLE_PAGE: &str = "<!DOCTYPE html><title>Idle</title>\
    <script>setTimeout(function () { document.title = 'late'; }, 600000); fetch('/hang');</script>";

/// HTTP/1.1 на 127.0.0.1: `/pump`, `/slow.js` (ответ через [`SLOW`]), `/idle`, `/hang` (ответа нет 30 с),
/// `/plain` (страница без работы).
fn server() -> u16 {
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
                let head = String::from_utf8_lossy(&data).to_string();
                let path = head.split(' ').nth(1).unwrap_or("").to_string();
                let (ctype, body) = match path.as_str() {
                    "/pump" => ("text/html", PUMP_PAGE),
                    "/slow.js" => {
                        std::thread::sleep(SLOW);
                        ("text/javascript", "window.slowRan = true;")
                    }
                    "/idle" => ("text/html", IDLE_PAGE),
                    "/plain" => ("text/html", "<!DOCTYPE html><title>Plain</title><p>plain"),
                    "/hang" => {
                        std::thread::sleep(Duration::from_secs(30));
                        return;
                    }
                    _ => ("text/plain", "nope"),
                };
                let r = format!("HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = s.write_all(r.as_bytes());
            });
        }
    });
    port
}

fn eval(m: &mut Mcp, expr: &str) -> String {
    let (err, text, _) = m.call("evaluate", json!({"expression": expr}));
    assert!(!err, "{text}");
    text
}

/// `navigate` с `wait_ms: 0` отдаёт страницу, пока внешний скрипт ещё грузится; без других
/// вызовов страница догружается сама: `load` случился заметно раньше следующего `evaluate`.
fn page_loads_between_calls(engine: &str) {
    let port = server();
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    let (err, text, _) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/pump"), "wait_ms": 0}));
    assert!(!err, "{text}");
    std::thread::sleep(SLOW * 3);
    assert_eq!(eval(&mut m, "document.readyState"), "\"complete\"");
    assert_eq!(eval(&mut m, "window.slowRan"), "true");
    let ago: f64 = eval(&mut m, "performance.now() - window.loadedAt").parse().unwrap();
    assert!(ago > 500.0, "load {ago} ms before evaluate");
}

/// `requestIdleCallback`, поставленный из `evaluate` на странице без другой работы, срабатывает
/// сам, без следующего вызова (`evaluate` цикл не прокачивает): период простоя пускает задачу сразу.
fn idle_callback_runs_between_calls(engine: &str) {
    let port = server();
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    let (err, text, _) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/plain")}));
    assert!(!err, "{text}");
    assert_eq!(eval(&mut m, "requestIdleCallback(function () { window.idleRan = true; }) > 0"), "true");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(eval(&mut m, "window.idleRan === true"), "true");
}

/// Время CPU процесса (пользователь и ядро, в тиках).
#[cfg(target_os = "linux")]
fn cpu_ticks(pid: u32) -> u64 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let rest: Vec<&str> = stat.rsplit(") ").next().unwrap().split(' ').collect();
    rest[11].parse::<u64>().unwrap() + rest[12].parse::<u64>().unwrap()
}

/// Сервер и его дочерние процессы (движок в режиме `process`).
#[cfg(target_os = "linux")]
fn tree(pid: u32) -> Vec<u32> {
    let me = pid.to_string();
    let mut all = vec![pid];
    all.extend(
        std::fs::read_dir("/proc")
            .unwrap()
            .filter_map(|d| d.ok()?.file_name().to_str()?.parse::<u32>().ok())
            .filter(|p| {
                let stat = std::fs::read_to_string(format!("/proc/{p}/stat")).unwrap_or_default();
                stat.rsplit(") ").next().and_then(|r| r.split(' ').nth(1)) == Some(me.as_str())
            }),
    );
    all
}

/// Страница с таймером через 10 минут и запросом без ответа: работа есть, но не сейчас — поток
/// страницы спит до срока и ждёт сеть, не вращаясь (CPU сервера и движка в простое — около нуля).
#[cfg(target_os = "linux")]
fn idle_page_does_not_spin(engine: &str) {
    let port = server();
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    let (err, text, _) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/idle"), "wait_ms": 0}));
    assert!(!err, "{text}");
    assert_eq!(eval(&mut m, "document.title"), "\"Idle\"");
    std::thread::sleep(Duration::from_millis(500));
    let pids = tree(m.child.id());
    assert_eq!(pids.len(), if engine == "process" { 2 } else { 1 }, "{pids:?}");
    let before: u64 = pids.iter().map(|&p| cpu_ticks(p)).sum();
    let idle = Duration::from_secs(2);
    std::thread::sleep(idle);
    let spent: u64 = pids.iter().map(|&p| cpu_ticks(p)).sum::<u64>() - before;
    // Тиков в секунду на Linux — 100 (`USER_HZ`): вращение дало бы ~200 тиков на поток.
    assert!(spent <= 20, "{spent} CPU ticks in {idle:?} idle");
    assert_eq!(eval(&mut m, "document.title"), "\"Idle\"");
}

macro_rules! both_engines {
    ($($(#[$a:meta])* $name:ident),* $(,)?) => {
        mod thread {
            $($(#[$a])* #[test] fn $name() { super::$name("thread") })*
        }
        mod process {
            $($(#[$a])* #[test] fn $name() { super::$name("process") })*
        }
    };
}

both_engines!(
    page_loads_between_calls,
    idle_callback_runs_between_calls,
    #[cfg(target_os = "linux")]
    idle_page_does_not_spin,
);
