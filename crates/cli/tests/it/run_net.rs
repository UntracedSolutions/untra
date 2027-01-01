//! `untra run` по сети (ADR 025): документ и внешние скрипты через `untra-net` с
//! локального HTTP-сервера на 127.0.0.1; подресурсы файла — только с `--allow-net`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

const PAGE: &str = "<!DOCTYPE html><title>net</title>\
    <script>globalThis.log = []; \
    document.addEventListener('load', e => log.push('load ' + e.target.id), true); \
    document.addEventListener('error', e => log.push('error ' + e.target.id), true); \
    addEventListener('load', () => log.push('win load'));</script>\
    <script id=a src=a.js></script>\
    <script id=broken src=/broken.js></script>\
    <script id=b defer src=b.js></script>";

/// Битый gzip тремя путями; исход — в `log`.
const GZIP_PAGE: &str = "<!DOCTYPE html><script>globalThis.log = [];\
    fetch('/bad.js?fetch').then(r => { log.push('fetch ' + r.status); return r.text(); })\
    .then(() => log.push('body ok'), e => log.push('body ' + e.name + ': ' + e.message));\
    const x = new XMLHttpRequest(); x.open('GET', '/bad.js?xhr');\
    for (const t of ['load', 'error', 'abort', 'loadend']) x.addEventListener(t, () => log.push('xhr ' + t + ' ' + x.status));\
    x.send();</script>\
    <script src='/bad.js?script' onload=\"log.push('script load')\" onerror=\"log.push('script error')\"></script>";

/// Образец съёмки Chrome 157 с 8 испорченными байтами в середине (случай `badmid`).
fn bad_gzip() -> Vec<u8> {
    let mut z = include_bytes!("../../../net/tests/data/content-encoding/gzip").to_vec();
    let mid = z.len() / 2;
    z[mid..mid + 8].iter_mut().for_each(|b| *b ^= 0xa5);
    z
}

/// HTTP/1.1 на 127.0.0.1: `/start` — 302 на `/dir/page`, страница, два скрипта;
/// остальное — 404. Пути запросов — в журнал.
fn server() -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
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
                let head = String::from_utf8_lossy(&data).to_string();
                let path = head.split(' ').nth(1).unwrap_or("").to_string();
                log.lock().unwrap().push(path.clone());
                let (status, ctype, extra, body) = match path.as_str() {
                    "/start" => ("302 Found", "text/plain", "Location: /dir/page\r\n", String::new()),
                    "/dir/page" => ("200 OK", "text/html", "", PAGE.to_string()),
                    "/dir/a.js" => ("200 OK", "text/javascript", "", "log.push('A ' + location.pathname)".into()),
                    "/dir/b.js" => ("200 OK", "application/javascript", "", "log.push('B ' + document.readyState)".into()),
                    "/json" => ("200 OK", "application/json", "", "{}".into()),
                    "/png" => ("200 OK", "image/png", "", "png".into()),
                    "/text" => ("404 Not Found", "text/plain; charset=utf-8", "", "нет <b>".into()),
                    "/gzip" => ("200 OK", "text/html", "", GZIP_PAGE.into()),
                    p if p.starts_with("/bad.js") => ("200 OK", "text/javascript", "Content-Encoding: gzip\r\n", String::new()),
                    _ => ("404 Not Found", "text/plain", "", "нет".into()),
                };
                let body = if path.starts_with("/bad.js") { bad_gzip() } else { body.into_bytes() };
                let r = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(&[r.as_bytes(), &body].concat());
            });
        }
    });
    (port, seen)
}

fn untra() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", "1");
    c
}

/// Страница с двумя внешними скриптами и одним битым: документ после
/// редиректа, порядок исполнения и событий, итоговый URL.
#[test]
fn run_url_loads_document_and_scripts() {
    let (port, seen) = server();
    let url = format!("http://127.0.0.1:{port}/start");
    let out = untra()
        .args(["run", &url, "--profile", PROFILE, "--allow-private", "--eval"])
        .arg("log.join() + ' | ' + document.URL + ' | ' + document.title")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(
        stdout.trim_end(),
        format!(
            "A /dir/page,load a,error broken,B interactive,load b,win load | http://127.0.0.1:{port}/dir/page | net"
        )
    );
    assert!(stderr.contains("/broken.js: status 404"), "{stderr}");
    let mut paths = seen.lock().unwrap().clone();
    paths.sort();
    // `/favicon.ico` — запрос иконки браузером после `load` (как Chrome; ADR 102).
    assert_eq!(paths, ["/broken.js", "/dir/a.js", "/dir/b.js", "/dir/page", "/favicon.ico", "/start"]);
}

/// Битый gzip (съёмка Chrome 157, `badmid`): заголовки ответа приходят, тело обрывается ошибкой, а консоль получает
/// по сообщению с именем ошибки сети на каждый запрос.
#[test]
fn run_url_damaged_gzip_console() {
    let (port, _) = server();
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port}/gzip"), "--profile", PROFILE, "--allow-private", "--eval"])
        .arg("log.sort().join()")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim_end(),
        "body TypeError: Failed to fetch,fetch 200,script error,xhr error 0,xhr loadend 0"
    );
    let failed: Vec<_> = stderr.lines().filter(|l| l.contains("Failed to load resource") && !l.contains("404")).collect();
    assert_eq!(failed, ["browser.error: Failed to load resource: net::ERR_CONTENT_DECODING_FAILED"; 3], "{stderr}");
}

/// Вид документа по типу ответа: `text/plain` (и при 404) — текстовый
/// документ, JSON — тип не поддержан, код 1.
#[test]
fn run_url_document_type() {
    let (port, _) = server();
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port}/text"), "--profile", PROFILE, "--allow-private", "--eval"])
        .arg("document.querySelector('pre').textContent")
        .output()
        .unwrap();
    // Ответ 404: страница исполнена, код 1.
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "нет <b>");
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port}/json"), "--profile", PROFILE, "--allow-private", "--eval"])
        .arg("document.body.textContent")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "{}");
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port}/png"), "--profile", PROFILE, "--allow-private"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("unsupported document type 'image/png'"), "{stderr}");
}

/// Без `--allow-private` loopback запрещён: навигация — ошибка, код 1.
#[test]
fn run_url_private_address_forbidden() {
    let (port, _) = server();
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port}/dir/page"), "--profile", PROFILE])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stderr));
}

/// `--url` с URL, флаги сети без сети — код 2. Сетевой запуск без `--profile` — не ошибка использования:
/// берётся профиль по умолчанию (каталог настроек — временный), дальше обычные правила сети.
#[test]
fn run_url_usage_errors() {
    let code = |args: &[&str]| untra().args(args).output().unwrap().status.code();
    let home = tempfile::tempdir().unwrap();
    let no_profile = |args: &[&str]| {
        let out = untra()
            .args(args)
            .env_remove("UNTRA_PROFILE")
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path())
            .env("APPDATA", home.path())
            .output()
            .unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    // Частный адрес без `--allow-private` — отказ сети (код 1), как с явным профилем.
    let (c, err) = no_profile(&["run", "http://127.0.0.1:9/"]);
    assert_eq!(c, Some(1), "{err}");
    assert!(home.path().join("untra/profile.json").exists() || cfg!(target_os = "macos"), "профиль по умолчанию создан: {err}");
    assert_eq!(code(&["run", "http://127.0.0.1:9/", "--profile", PROFILE, "--url", "https://a.test/"]), Some(2));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.html");
    std::fs::write(&file, "<p>").unwrap();
    let file = file.to_str().unwrap();
    assert_eq!(code(&["run", file, "--allow-private"]), Some(2));
    let (c, err) = no_profile(&["run", file, "--allow-net"]);
    assert_eq!(c, Some(0), "сеть без --profile — профиль по умолчанию: {err}");
    assert_eq!(code(&["run", file, "--allow-net", "--profile", PROFILE, "--resolve", "плохо"]), Some(2));
}

/// Файл: подресурсы по умолчанию не загружаются (событие `error`), с
/// `--allow-net` — загружаются через сеть.
#[test]
fn run_file_subresources_need_allow_net() {
    let (port, seen) = server();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.html");
    std::fs::write(&file, PAGE).unwrap();
    let base = format!("http://127.0.0.1:{port}/dir/page");
    let run = |extra: &[&str]| {
        let out = untra()
            .arg("run")
            .arg(&file)
            .args(["--url", &base, "--eval", "log.join()"])
            .args(extra)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim_end().to_string()
    };
    assert_eq!(run(&[]), "error a,error broken,error b,win load");
    assert!(seen.lock().unwrap().is_empty(), "без --allow-net сети нет");
    assert_eq!(
        run(&["--allow-net", "--profile", PROFILE, "--allow-private"]),
        "A /dir/page,load a,error broken,B interactive,load b,win load"
    );
}

/// `--after-eval-ms`: запрос из обработчика кадра, наступающего после `--eval`, и из таймера успевает уйти;
/// без флага `run` выходит сразу после результата.
#[test]
fn after_eval_tail_runs_next_frame() {
    let eval = "requestAnimationFrame(() => fetch('/json')); setTimeout(() => fetch('/text'), 100); 'ok'";
    let hits = |extra: &[&str]| {
        let (port, seen) = server();
        let url = format!("http://127.0.0.1:{port}/start");
        let out = untra()
            .args(["run", &url, "--allow-private", "--profile", PROFILE])
            .args(extra)
            .args(["--eval", eval])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "ok");
        let n = |p: &str| seen.lock().unwrap().iter().filter(|x| *x == p).count();
        (n("/json"), n("/text"))
    };
    assert_eq!(hits(&["--after-eval-ms", "500"]), (1, 1), "хвост по часам: кадр наступил, таймер сработал");
    assert_eq!(hits(&[]), (0, 0), "без флага выход сразу после --eval");
    let out = untra().args(["run", "x.html", "--after-eval-ms", "z"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}
