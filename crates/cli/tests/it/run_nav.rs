//! `untra run` исполняет навигацию верхнего окна, запрошенную страницей (щелчок из скрипта по ссылке),
//! как CDP-путь: итоговый документ — последний, запрос нового документа — навигация с `Referer` по политике.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Журнал запросов: путь и `Referer`. Значок `/favicon.ico` (ADR 102) не в счёт: считаются запросы документов.
type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// Сервер на 127.0.0.1: `/p` отвечает документом `body()`; в журнал — пути и `Referer`.
fn server(body: impl Fn() -> String + Send + Sync + 'static) -> (u16, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let body = Arc::new(body);
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let (log, body) = (log.clone(), body.clone());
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
                let referer = head
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().starts_with("referer:").then(|| l[8..].trim().to_string()))
                    .unwrap_or_default();
                log.lock().unwrap().push((path.clone(), referer));
                let (status, text) = if path == "/p" { ("200 OK", body()) } else { ("404 Not Found", String::new()) };
                let r = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
                let _ = s.write_all(r.as_bytes());
            });
        }
    });
    (port, seen)
}

/// Запросы документов (`/p`) из журнала.
fn docs(seen: &Seen) -> Vec<(String, String)> {
    seen.lock().unwrap().iter().filter(|(p, _)| p == "/p").cloned().collect()
}

fn untra() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", "1");
    c
}

const B: &str = "<!DOCTYPE html><title>B</title><p id=b>doc B</p>";

/// Страница A на одном источнике щёлкает ссылку на страницу B другого источника: итог — документ B.
#[test]
fn run_follows_script_click_to_other_origin() {
    let (port_b, seen_b) = server(|| B.to_string());
    let (port_a, seen_a) = server(move || {
        format!("<!DOCTYPE html><title>A</title><a id=l href='http://127.0.0.1:{port_b}/p'>go</a>")
    });
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port_a}/p"), "--profile", PROFILE, "--allow-private", "--eval"])
        .arg("document.querySelector('a').click(); document.title")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    // Результат `--eval` получен до навигации и печатается как раньше.
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "A");
    assert_eq!(docs(&seen_a).len(), 1);
    // Запрос B: между источниками — `Referer` только с источником (`strict-origin-when-cross-origin`).
    assert_eq!(docs(&seen_b), [("/p".to_string(), format!("http://127.0.0.1:{port_a}/"))]);
}

/// Документ после навигации — тот, к которому относятся дальнейшие действия запуска.
#[test]
fn run_script_navigation_from_page_script_yields_last_document() {
    let (port_b, seen_b) = server(|| B.to_string());
    let (port_a, _) = server(move || {
        format!("<!DOCTYPE html><title>A</title><a href='http://127.0.0.1:{port_b}/p'>go</a><script>document.querySelector('a').click()</script>")
    });
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port_a}/p"), "--profile", PROFILE, "--allow-private", "--eval", "document.title"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    // Навигация, запрошенная скриптом страницы, исполнена до `--eval`: он видит документ B.
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "B");
    assert_eq!(docs(&seen_b).len(), 1);
}

/// Без запрошенной навигации поведение прежнее: один документ, один запрос.
#[test]
fn run_without_navigation_loads_one_document() {
    let (port, seen) = server(|| "<!DOCTYPE html><title>A</title><a href='http://127.0.0.1:1/x'>go</a>".to_string());
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port}/p"), "--profile", PROFILE, "--allow-private", "--eval", "document.title"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "A");
    assert_eq!(docs(&seen).len(), 1);
}

/// Первая страница не доходит до простоя (бесконечный таймер, малый `--idle-ms`): навигация из `--eval`
/// всё равно исполняется — у цепочки после `--eval` свой бюджет.
#[test]
fn run_follows_eval_click_after_first_page_hit_idle_limit() {
    let (port_b, seen_b) = server(|| B.to_string());
    let (port_a, _) = server(move || {
        format!("<!DOCTYPE html><title>A</title><a href='http://127.0.0.1:{port_b}/p'>go</a><script>setInterval(() => {{}}, 1)</script>")
    });
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port_a}/p"), "--profile", PROFILE, "--allow-private", "--idle-ms", "100", "--eval"])
        .arg("document.querySelector('a').click(); document.title")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("event loop did not go idle"), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "A");
    assert_eq!(docs(&seen_b).len(), 1, "{stderr}");
}

/// Страница, которой не дают простоя (таймер раз в 10 мс), запрашивает переход через 100 мс: он исполняется
/// сразу после запроса, как у Chrome, а не после исчерпания `--idle-ms`.
#[test]
fn run_follows_navigation_requested_by_page_that_never_idles() {
    let (port_b, seen_b) = server(|| B.to_string());
    let (port_a, _) = server(move || {
        format!(
            "<!DOCTYPE html><title>A</title><script>setInterval(() => {{}}, 10); \
             setTimeout(() => location.replace('http://127.0.0.1:{port_b}/p'), 100)</script>"
        )
    });
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port_a}/p"), "--profile", PROFILE, "--allow-private", "--idle-ms", "3000", "--eval", "document.title"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(!stderr.contains("not performed"), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "B", "{stderr}");
    assert_eq!(docs(&seen_b).len(), 1, "{stderr}");
}

/// `--virtual-time`: срок цикла идёт по часам цикла, а не по реальным: таймер на 5000 мс при `--idle-ms 1000`
/// не срабатывает, и страница не крутит `setInterval` реальную секунду.
#[test]
fn run_virtual_time_idle_limit_uses_loop_clock() {
    let (port, _) = server(|| {
        "<!DOCTYPE html><title>A</title><script>var n = 0, late = 0; setInterval(() => n++, 10); setTimeout(() => late = 1, 5000)</script>"
            .to_string()
    });
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port}/p"), "--profile", PROFILE, "--allow-private", "--virtual-time", "--idle-ms", "1000", "--eval", "late + ':' + (n > 50)"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("event loop did not go idle in 1000 ms"), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "0:true", "{stderr}");
}

/// Бесконечная цепочка задач обрывается по числу задач с прежним сообщением (предел один на весь прогон).
#[test]
fn run_endless_task_chain_stops_at_task_limit() {
    let (port, _) = server(|| {
        "<!DOCTYPE html><title>A</title><script>function f() { queueMicrotask(() => {}); setTimeout(f, 0); } f()</script>".to_string()
    });
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port}/p"), "--profile", PROFILE, "--allow-private", "--virtual-time", "--idle-ms", "600000", "--eval", "document.title"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("event loop did not go idle in 100000 tasks"), "{stderr}");
}

/// `window.open` с `noopener` без активации блокируется: нового документа нет, страница остаётся.
#[test]
fn run_blocked_popup_keeps_the_page() {
    let (port_b, seen_b) = server(|| B.to_string());
    let (port_a, _) = server(move || {
        format!("<!DOCTYPE html><title>A</title><script>window.open('http://127.0.0.1:{port_b}/p', '_blank', 'noopener')</script>")
    });
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port_a}/p"), "--profile", PROFILE, "--allow-private", "--eval", "document.title"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("blocked: no user activation"), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "A", "{stderr}");
    assert!(docs(&seen_b).is_empty(), "{stderr}");
}

/// Навигация своего окна, стоящая за заблокированным, исполняется.
#[test]
fn run_blocked_popup_does_not_stop_own_navigation() {
    let (port_b, _) = server(|| B.to_string());
    let (port_a, seen_a) = server(move || {
        format!("<!DOCTYPE html><title>A</title><script>window.open('/w', '_blank', 'noopener'); location.href = 'http://127.0.0.1:{port_b}/p'</script>")
    });
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port_a}/p"), "--profile", PROFILE, "--allow-private", "--eval", "document.title"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "B", "{stderr}");
    assert!(stderr.contains("blocked: no user activation"), "{stderr}");
    assert!(seen_a.lock().unwrap().iter().all(|(p, _)| p != "/w"), "{stderr}");
}

/// Новое окно (`<a target=_blank>`; `window.open` без активации блокируется) ожидание
/// открывающей страницы не прерывает: таймер на 200 мс после щелчка успевает
/// отправить запрос (в журнал сервера A попадает `/t`), и лишь затем исполняется навигация нового окна.
#[test]
fn run_new_window_does_not_stop_the_loop() {
    let (port_b, seen_b) = server(|| B.to_string());
    let (port_a, seen_a) = server(move || {
        format!(
            "<!DOCTYPE html><title>A</title><a href='http://127.0.0.1:{port_b}/p' target=_blank>x</a>\
             <script>document.querySelector('a').click(); \
             setTimeout(() => {{ new Image().src = '/t' }}, 200)</script>"
        )
    });
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port_a}/p"), "--profile", PROFILE, "--allow-private", "--eval", "document.title"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(seen_a.lock().unwrap().iter().any(|(p, _)| p == "/t"), "{stderr}");
    assert_eq!(docs(&seen_b).len(), 1, "{stderr}");
}
