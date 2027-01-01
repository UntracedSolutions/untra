//! `untra run --idle-from load`: окно `--idle-ms` начинается с `load` главного документа.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Ответ пути: задержка перед ним и тело; прочие пути — 404.
type Route = (&'static str, u64, &'static str);

fn server(routes: &'static [Route]) -> u16 {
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
                let path = head.split(' ').nth(1).unwrap_or("");
                let (status, delay, body) = routes
                    .iter()
                    .find(|r| r.0 == path)
                    .map_or(("404 Not Found", 0, ""), |r| ("200 OK", r.1, r.2));
                std::thread::sleep(Duration::from_millis(delay));
                let kind = if path.ends_with(".js") { "text/javascript" } else { "text/html" };
                let r = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(r.as_bytes());
            });
        }
    });
    port
}

fn untra() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" });
    c
}

/// `run` адреса `/p` сервера с ключами `args`; результат — вывод и длительность.
fn run(port: u16, args: &[&str]) -> (Output, String, String, Duration) {
    let start = Instant::now();
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port}/p"), "--profile", PROFILE, "--allow-private"])
        .args(args)
        .output()
        .unwrap();
    let took = start.elapsed();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    (out, stdout, stderr, took)
}

/// Обработчик `load` вешает отложенную работу: она успевает, только если окно открыто с `load`.
const SLOW: &[Route] = &[
    ("/p", 0, "<!DOCTYPE html><script>onload=()=>setTimeout(()=>window.f='handled',200)</script><script async src=/s.js></script>"),
    ("/s.js", 2500, ""),
];

const EVAL: [&str; 2] = ["--eval", "String(window.f)"];

#[test]
fn window_starts_at_load() {
    let port = server(SLOW);
    let (out, stdout, stderr, _) = run(port, &["--idle-ms", "1000", "--idle-from", "load", EVAL[0], EVAL[1]]);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(stdout, "handled\n", "{stderr}");
    assert!(!stderr.contains("load did not fire"), "{stderr}");
}

#[test]
fn parsed_is_the_default_and_counts_from_parsing() {
    let port = server(SLOW);
    let (_, stdout, stderr, _) = run(port, &["--idle-ms", "1000", EVAL[0], EVAL[1]]);
    assert_eq!(stdout, "undefined\n", "{stderr}");
    // Строка может быть не первой: на хосте aarch64 без режима NaN x86 раньше идёт предупреждение об архитектуре.
    assert!(stderr.lines().any(|l| l.starts_with("untra: event loop did not go idle in 1000 ms: ")), "{stderr}");
    let (_, explicit, explicit_err, _) = run(port, &["--idle-ms", "1000", "--idle-from", "parsed", EVAL[0], EVAL[1]]);
    assert_eq!((explicit, explicit_err), (stdout, stderr));
}

/// `load` не наступил за `--timeout`: строка в stderr, окно открывается с этого места. Ресурс висит до своего
/// срока, который начался позже (документ отдан с задержкой), — его ошибка и `load` приходят уже в окне.
#[test]
fn load_missing_in_time_opens_the_window() {
    const HANG: &[Route] = &[
        ("/p", 500, "<!DOCTYPE html><script>onload=()=>window.f='late'</script><script async src=/s.js></script>"),
        ("/s.js", 30_000, ""),
    ];
    let (out, stdout, stderr, _) =
        run(server(HANG), &["--timeout", "3", "--idle-ms", "1500", "--idle-from", "load", EVAL[0], EVAL[1]]);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("untra: load did not fire in 3000 ms\n"), "{stderr}");
    assert_eq!(stdout, "late\n", "{stderr}");
}

#[test]
fn navigation_before_load_waits_for_the_new_document() {
    const NAV: &[Route] = &[
        ("/p", 0, "<!DOCTYPE html><script>setTimeout(()=>location='/b',100)</script><script async src=/never.js></script>"),
        ("/never.js", 30_000, ""),
        ("/b", 0, "<!DOCTYPE html><script>onload=()=>setTimeout(()=>window.f='handled',200)</script><script async src=/s.js></script>"),
        ("/s.js", 2500, ""),
    ];
    let (out, stdout, stderr, _) = run(server(NAV), &["--idle-ms", "1000", "--idle-from", "load", EVAL[0], EVAL[1]]);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(stdout, "handled\n", "{stderr}");
}

/// Срок ожидания `load` не начинается заново на новом документе: `/b` получает остаток, а его ресурс
/// отваливается по своему сроку уже после конца окна.
#[test]
fn load_wait_is_one_for_the_navigation_chain() {
    const CHAIN: &[Route] = &[
        ("/p", 0, "<!DOCTYPE html><script>setTimeout(()=>location='/b',2500)</script><script async src=/never.js></script>"),
        ("/never.js", 30_000, ""),
        ("/b", 0, "<!DOCTYPE html><script async src=/never.js></script>"),
    ];
    let (_, stdout, stderr, _) = run(
        server(CHAIN),
        &["--timeout", "4", "--idle-ms", "500", "--idle-from", "load", "--eval", "location.pathname+document.readyState"],
    );
    assert!(stderr.contains("untra: load did not fire in 4000 ms\n"), "{stderr}");
    assert_eq!(stdout, "/binteractive\n", "{stderr}");
}

#[test]
fn wrong_value_is_a_usage_error() {
    let out = untra().args(["run", "x.html", "--idle-from", "dom"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "untra run: --idle-from: parsed or load, not \"dom\"\nsee 'untra run --help'\n"
    );
    let out = untra().args(["run", "x.html", "--idle-from"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("untra run: --idle-from needs a value\n"));
}

/// Виртуальное время: окно — по часам цикла, срок ожидания `load` — по часам хоста.
#[test]
fn virtual_time_waits_for_load_by_the_host_clock() {
    const TICKING: &[Route] = &[
        ("/p", 0, "<!DOCTYPE html><script>setInterval(()=>0,100);onload=()=>setTimeout(()=>window.f='handled',20000)</script><script async src=/s.js></script>"),
        ("/s.js", 2500, ""),
    ];
    let flags = ["--virtual-time", "--idle-ms", "30000", "--idle-from", "load", "--timeout", "10", EVAL[0], EVAL[1]];
    let (out, stdout, stderr, took) = run(server(TICKING), &flags);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(stdout, "handled\n", "{stderr}");
    assert!(!stderr.contains("load did not fire"), "{stderr}");
    assert!(took >= Duration::from_millis(2500), "{took:?}");

    const HANG: &[Route] = &[
        ("/p", 500, "<!DOCTYPE html><script>setInterval(()=>0,100)</script><script async src=/s.js></script>"),
        ("/s.js", 30_000, ""),
    ];
    let flags = ["--virtual-time", "--idle-ms", "500", "--idle-from", "load", "--timeout", "3"];
    let (out, _, stderr, took) = run(server(HANG), &flags);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("untra: load did not fire in 3000 ms\n"), "{stderr}");
    assert!(took >= Duration::from_secs(3), "{took:?}");
}
