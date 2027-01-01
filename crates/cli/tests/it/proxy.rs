//! `--proxy`, `--proxy-auth-file`, `--proxy-bypass`, `UNTRA_PROXY_PASSWORD` во всех режимах
//! (`fetch`, `run`, `mcp`) против локальных прокси-ловушек на 127.0.0.1; цель — `target.test`,
//! имя разрешает только прокси.

use crate::common::{self, ProxyLog};

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use serde_json::json;

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
const SECRET: &str = "S3cr3tPw-9f2c";

fn untra() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", "1");
    c.env_remove("UNTRA_PROXY_PASSWORD").env_remove("UNTRA_PROFILE");
    c
}

struct Env {
    rt: tokio::runtime::Runtime,
    dir: tempfile::TempDir,
    ca: PathBuf,
    target: SocketAddr,
}

fn env() -> Env {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let tls = common::tls();
    let target = rt.block_on(common::https_server(tls.acceptor));
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    std::fs::write(&ca, &tls.ca_pem).unwrap();
    Env { rt, dir, ca, target }
}

impl Env {
    fn http_proxy(&self) -> (SocketAddr, Arc<Mutex<ProxyLog>>) {
        self.rt.block_on(common::http_proxy(HashMap::from([("target.test".to_string(), self.target)])))
    }

    fn socks_proxy(&self) -> (SocketAddr, Arc<Mutex<ProxyLog>>) {
        self.rt.block_on(common::socks5_proxy(HashMap::from([("target.test".to_string(), self.target)])))
    }

    fn url(&self) -> String {
        format!("https://target.test:{}/echo", self.target.port())
    }

    fn fetch(&self, extra: &[&str]) -> Command {
        let mut c = untra();
        c.args(["fetch", &self.url(), "--mode", "request", "--profile", PROFILE, "--ca-file"]).arg(&self.ca).args(extra);
        c
    }
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn proxy_url(scheme: &str, user: &str, pass: &str, p: SocketAddr) -> String {
    format!("{scheme}://{user}:{pass}@127.0.0.1:{}", p.port())
}

/// Туннели, открытые с верными учётными данными: первый CONNECT без них — 407, повтор с `Proxy-Authorization`
/// (так делает Chrome), поэтому `targets` и `auth_ok` содержат по записи на каждую попытку.
fn via(log: &Arc<Mutex<ProxyLog>>) -> usize {
    log.lock().unwrap().auth_ok.iter().filter(|ok| **ok).count()
}

fn uniq(log: &Arc<Mutex<ProxyLog>>) -> Vec<String> {
    let mut t = log.lock().unwrap().targets.clone();
    t.dedup();
    t
}

fn mcp_fetch(e: &Env, args: &[&str]) -> String {
    let mut a = vec!["--profile", PROFILE, "--ca-file", e.ca.to_str().unwrap()];
    a.extend_from_slice(args);
    // Сервер с битым прокси может закрыть вывод раньше — это законно, пустой ответ проверяют вызывающие.
    let (r, err) = crate::mcp::session_until_close(
        &a,
        vec![json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"fetch","arguments":{"url":e.url()}}})],
        &[],
    );
    assert!(!err.contains(SECRET), "секрет в stderr сервера: {err}");
    r.get(1).map(|v| serde_json::to_string(v).unwrap()).unwrap_or_default()
}

#[test]
fn fetch_through_http_and_socks_proxies() {
    let e = env();
    let (p, log) = e.http_proxy();
    let out = e.fetch(&["--proxy", &proxy_url("http", "user", "pass", p)]).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert!(String::from_utf8_lossy(&out.stdout).contains("path: /echo"));
    assert_eq!(uniq(&log), [format!("target.test:{}", e.target.port())]);
    assert_eq!(log.lock().unwrap().auth_ok, [false, true]);

    // The same through the engine, which is the default mode.
    let (p, log) = e.http_proxy();
    let out = untra().args(["fetch", &e.url(), "--profile", PROFILE, "--ca-file"]).arg(&e.ca).args(["--proxy", &proxy_url("http", "user", "pass", p)]).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert!(String::from_utf8_lossy(&out.stdout).contains("path: /echo"), "{}", text(&out));
    assert!(via(&log) >= 1 && uniq(&log) == [format!("target.test:{}", e.target.port())]);

    let (p, log) = e.socks_proxy();
    let out = e.fetch(&["--proxy", &proxy_url("socks5h", "user", "pass", p)]).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    // socks5h: имя уходит прокси как есть.
    assert_eq!(uniq(&log), [format!("domain:target.test:{}", e.target.port())]);
}

#[test]
fn run_and_mcp_go_through_the_proxy() {
    let e = env();
    let (p, log) = e.http_proxy();
    let url = proxy_url("http", "user", "pass", p);
    let out = untra()
        .args(["run", &e.url(), "--profile", PROFILE, "--ca-file"])
        .arg(&e.ca)
        .args(["--proxy", &url, "--eval", "document.body.textContent.length > 0"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let n = log.lock().unwrap().targets.len();
    assert!(n >= 1 && log.lock().unwrap().targets.iter().all(|t| t == &format!("target.test:{}", e.target.port())));

    let reply = mcp_fetch(&e, &["--proxy", &url]);
    assert!(reply.contains("path: /echo"), "{reply}");
    assert!(log.lock().unwrap().targets.len() > n, "mcp не прошёл через прокси");
}

#[test]
fn auth_file_env_and_url_priority() {
    let e = env();
    let (p, log) = e.http_proxy();
    let file = e.dir.path().join("auth");
    std::fs::write(&file, "user:pass\n").unwrap();
    let wrong = proxy_url("http", "user", "wrong", p);
    // Файл побеждает неверный пароль URL.
    let out = e.fetch(&["--proxy", &wrong, "--proxy-auth-file", file.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    // Переменная побеждает пароль URL.
    let out = e.fetch(&["--proxy", &wrong]).env("UNTRA_PROXY_PASSWORD", "pass").output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    // Файл побеждает переменную.
    let out = e.fetch(&["--proxy", &wrong, "--proxy-auth-file", file.to_str().unwrap()]).env("UNTRA_PROXY_PASSWORD", "nope").output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(log.lock().unwrap().auth_ok, [false, true, false, true, false, true]);
    // Без файла и переменной — пароль из URL (неверный): 407, закрытый отказ.
    let out = e.fetch(&["--proxy", &wrong]).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(log.lock().unwrap().auth_ok.last(), Some(&false));
    // Файл без «логин:пароль» — ошибка использования, содержимое не печатается.
    let bad = e.dir.path().join("bad");
    std::fs::write(&bad, SECRET).unwrap();
    let out = e.fetch(&["--proxy", &wrong, "--proxy-auth-file", bad.to_str().unwrap()]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(!text(&out).contains(SECRET));
    // Для mcp то же самое: файл и переменная.
    let reply = mcp_fetch(&e, &["--proxy", &wrong, "--proxy-auth-file", file.to_str().unwrap()]);
    assert!(reply.contains("path: /echo"), "{reply}");
}

#[test]
fn password_never_printed_on_failure() {
    let e = env();
    let dead_port = common::DeadPort::new();
    let dead = dead_port.addr();
    let (p, _) = e.http_proxy();
    let (sp, _) = e.socks_proxy();
    let urls = [
        proxy_url("http", "user", SECRET, dead),
        proxy_url("socks5h", "user", SECRET, dead),
        // Прокси на связи, пароль неверный.
        proxy_url("http", "user", SECRET, p),
        proxy_url("socks5h", "user", SECRET, sp),
        // Неверная схема: сообщение не повторяет URL.
        format!("ftp://user:{SECRET}@127.0.0.1:9"),
    ];
    for url in &urls {
        let args = ["--proxy", url.as_str(), "--resolve", &format!("target.test:{}:127.0.0.1", e.target.port()), "--allow-private"];
        // Закрытый отказ: даже при достижимой цели напрямую ответа нет.
        let out = e.fetch(&args).arg("--json").output().unwrap();
        assert!(!out.status.success(), "{url}: {}", text(&out));
        assert!(!text(&out).contains(SECRET), "fetch {url}: {}", text(&out));
        let out = untra()
            .args(["run", &e.url(), "--profile", PROFILE, "--ca-file"])
            .arg(&e.ca)
            .args(args)
            .args(["--eval", "document.body.textContent"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "run {url}: {}", text(&out));
        assert!(!text(&out).contains(SECRET), "run {url}: {}", text(&out));
        let reply = mcp_fetch(&e, &args);
        assert!(!reply.contains(SECRET), "mcp {url}: {reply}");
        assert!(!reply.contains("path: /echo"), "mcp {url}: {reply}");
    }
}

#[test]
fn password_from_file_and_env_is_not_printed_either() {
    let e = env();
    let (p, _) = e.http_proxy();
    let file = e.dir.path().join("auth");
    std::fs::write(&file, format!("user:{SECRET}")).unwrap();
    let url = format!("http://user@127.0.0.1:{}", p.port());
    let out = e.fetch(&["--proxy", &url, "--proxy-auth-file", file.to_str().unwrap(), "--json", "--headers"]).output().unwrap();
    assert!(!out.status.success());
    assert!(!text(&out).contains(SECRET), "{}", text(&out));
    let out = e.fetch(&["--proxy", &url, "--json", "--headers"]).env("UNTRA_PROXY_PASSWORD", SECRET).output().unwrap();
    assert!(!out.status.success());
    assert!(!text(&out).contains(SECRET), "{}", text(&out));
}

/// Файл без чисел `request_time` и `response_time` записи HTTP-кеша: это микросекунды часов, и пять цифр порта
/// прокси случайно встречаются в них.
fn without_times(mut bytes: Vec<u8>) -> Vec<u8> {
    for field in [&b"\"request_time\":"[..], b"\"response_time\":"] {
        let mut from = 0;
        while let Some(at) = bytes[from..].windows(field.len()).position(|w| w == field) {
            from += at + field.len();
            let digits = bytes[from..].iter().take_while(|b| b.is_ascii_digit()).count();
            bytes.drain(from..from + digits);
        }
    }
    bytes
}

#[test]
fn session_does_not_store_proxy() {
    let e = env();
    let (p, log) = e.http_proxy();
    let session = e.dir.path().join("session");
    let url = proxy_url("http", "user", "pass", p);
    let out = e.fetch(&["--proxy", &url, "--session", session.to_str().unwrap(), "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(via(&log), 1);
    assert!(!text(&out).contains("pass@"), "{}", text(&out));
    let mut files = vec![session.clone()];
    let mut seen = 0;
    while let Some(f) = files.pop() {
        if f.is_dir() {
            files.extend(std::fs::read_dir(&f).unwrap().map(|d| d.unwrap().path()));
        } else {
            seen += 1;
            let bytes = without_times(std::fs::read(&f).unwrap());
            for needle in [&b"user:pass"[..], b"pass@", p.port().to_string().as_bytes()] {
                if let Some(at) = bytes.windows(needle.len()).position(|w| w == needle) {
                    let around = &bytes[at.saturating_sub(60)..(at + needle.len() + 60).min(bytes.len())];
                    panic!("{} хранит прокси: {}", f.display(), String::from_utf8_lossy(around));
                }
            }
        }
    }
    assert!(seen > 0, "каталог сессии пуст — проверка ничего не проверила");
}

#[test]
fn bypass_rules_skip_the_proxy_only_when_given() {
    let e = env();
    let (p, log) = e.http_proxy();
    let url = proxy_url("http", "user", "pass", p);
    let resolve = format!("target.test:{}:127.0.0.1", e.target.port());
    let direct = ["--resolve", resolve.as_str(), "--allow-private"];
    // Без списка исключений имя идёт через прокси, --resolve не используется.
    let out = e.fetch(&["--proxy", &url]).args(direct).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(via(&log), 1);
    // С правилом — напрямую (по --resolve), прокси не видит ничего.
    for rule in ["target.test", ".test", "*.test,other.test"] {
        let out = e.fetch(&["--proxy", &url, "--proxy-bypass", rule]).args(direct).output().unwrap();
        assert!(out.status.success(), "{rule}: {}", text(&out));
    }
    assert_eq!(via(&log), 1);
    // Правило на другое имя ничего не обходит.
    let out = e.fetch(&["--proxy", &url, "--proxy-bypass", "other.test"]).args(direct).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(via(&log), 2);
    // mcp и run — то же правило.
    let reply = mcp_fetch(&e, &["--proxy", &url, "--proxy-bypass", "target.test", "--resolve", &resolve, "--allow-private"]);
    assert!(reply.contains("path: /echo"), "{reply}");
    let out = untra()
        .args(["run", &e.url(), "--profile", PROFILE, "--ca-file"])
        .arg(&e.ca)
        .args(["--proxy", &url, "--proxy-bypass", "target.test", "--eval", "1"])
        .args(direct)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(via(&log), 2);
}

#[test]
fn loopback_skips_proxy_without_any_flag() {
    let e = env();
    let (p, log) = e.http_proxy();
    let url = format!("https://127.0.0.1:{}/echo", e.target.port());
    let out = untra()
        .args(["fetch", &url, "--mode", "request", "--profile", PROFILE, "--ca-file"])
        .arg(&e.ca)
        .args(["--allow-private", "--proxy", &proxy_url("http", "user", "pass", p)])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert!(log.lock().unwrap().targets.is_empty());
}

#[test]
fn proxy_flags_need_proxy_and_valid_url() {
    let e = env();
    for args in [&["--proxy-bypass", "a.test"][..], &["--proxy-auth-file", "/nonexistent"]] {
        let out = e.fetch(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    }
    let out = e.fetch(&["--proxy", "ftp://h:1"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    // Те же ключи у mcp и cdp.
    for mode in ["mcp", "cdp"] {
        let out = untra().args([mode, "--profile", PROFILE, "--proxy-bypass", "a.test"]).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{mode}: {}", text(&out));
        assert!(text(&out).contains("--proxy"), "{mode}: {}", text(&out));
    }
}

#[test]
fn mcp_env_password_gives_proxy_authorization() {
    let e = env();
    let (p, log) = e.http_proxy();
    let url = format!("http://user@127.0.0.1:{}", p.port());
    let mut a = vec!["--profile", PROFILE, "--ca-file", e.ca.to_str().unwrap(), "--proxy", url.as_str()];
    a.push("--allow-private");
    let call = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"fetch","arguments":{"url":e.url()}}});
    let r = crate::mcp::session_env(&a, vec![call], &[("UNTRA_PROXY_PASSWORD", "pass")]);
    let reply = r.get(1).map(|v| v.to_string()).unwrap_or_default();
    assert!(reply.contains("path: /echo"), "{reply}");
    let log = log.lock().unwrap();
    assert_eq!(log.auth_ok, [false, true], "первая попытка без учётных данных, повтор с ними");
}

#[test]
fn cdp_does_not_print_password_when_proxy_is_down() {
    use std::io::Read;
    let e = env();
    let dead_port = common::DeadPort::new();
    let dead = dead_port.addr();
    let mut seen = String::new();
    for scheme in ["http", "socks5h"] {
        let url = proxy_url(scheme, "user", SECRET, dead);
        let mut cdp = crate::cdp::start_args(PROFILE, "thread", &["--proxy", &url, "--ca-file", e.ca.to_str().unwrap()], &[]);
        let mut s = crate::cdp::connect(&cdp);
        let (_, sid) = crate::cdp::open_page(&mut s, 1);
        let (evs, r) = crate::cdp::call(&mut s, 10, Some(&sid), "Page.navigate", json!({"url": e.url()}));
        seen += &format!("{evs:?}{r}");
        // Закрытый отказ: страница не загружена мимо прокси.
        assert_eq!(r["result"]["errorText"], "net::ERR_PROXY_CONNECTION_FAILED", "{r}");
        let _ = cdp.child.kill();
        let _ = cdp.child.wait();
        let mut err = String::new();
        let _ = cdp._stderr.read_to_string(&mut err);
        seen += &err;
    }
    assert!(!seen.contains(SECRET), "{seen}");
}

#[test]
fn cdp_context_proxy_bypass_list_is_honoured() {
    let e = env();
    let (p, log) = e.http_proxy();
    let url = proxy_url("http", "user", "pass", p);
    let resolve = format!("target.test:{}:127.0.0.1", e.target.port());
    let cdp = crate::cdp::start_args(PROFILE, "thread", &["--ca-file", e.ca.to_str().unwrap(), "--resolve", &resolve], &[]);
    let mut s = crate::cdp::connect(&cdp);
    let mut id = 0;
    let mut open = |s: &mut std::net::TcpStream, params: serde_json::Value| {
        id += 10;
        let (_, r) = crate::cdp::call(s, id, None, "Target.createBrowserContext", params);
        let ctx = r["result"]["browserContextId"].as_str().expect("context").to_string();
        let (_, r) = crate::cdp::call(s, id + 1, None, "Target.createTarget", json!({"url": "about:blank", "browserContextId": ctx}));
        let tid = r["result"]["targetId"].as_str().unwrap().to_string();
        let (_, r) = crate::cdp::call(s, id + 2, None, "Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
        let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
        crate::cdp::call(s, id + 3, Some(&sid), "Page.enable", json!({}));
        sid
    };
    let page = e.url();
    // Список обхода называет хост цели: запрос идёт мимо прокси (по --resolve) и успешен.
    let sid = open(&mut s, json!({"proxyServer": url, "proxyBypassList": "target.test"}));
    crate::cdp::navigate_wait(&mut s, 90, &sid, &page);
    assert!(crate::cdp::eval(&mut s, 91, &sid, "document.body.textContent").to_string().contains("path: /echo"));
    assert!(log.lock().unwrap().targets.is_empty(), "{:?}", log.lock().unwrap().targets);
    // Список на другой хост — запрос идёт через прокси.
    let sid = open(&mut s, json!({"proxyServer": url, "proxyBypassList": "other.test"}));
    crate::cdp::navigate_wait(&mut s, 92, &sid, &page);
    assert_eq!(via(&log), 1);
    // Без списка — тоже через прокси.
    let sid = open(&mut s, json!({"proxyServer": url}));
    crate::cdp::navigate_wait(&mut s, 93, &sid, &page);
    assert_eq!(via(&log), 2);
}

/// Пять отказов прокси, каждый в режимах `cdp` и `mcp`, с именем ошибки Chrome 157 и без пароля.
#[derive(Clone, Copy)]
enum Fail {
    Down,
    DropsConnect,
    Auth407,
    SocksDown,
    SocksHangsUp,
}

/// Прокси отвечает на CONNECT отказом и закрывает соединение (`DoProcessResponseCode`).
fn drop_connect_proxy() -> SocketAddr {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let a = l.local_addr().unwrap();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut s = s;
            let mut b = [0u8; 1024];
            let _ = std::io::Read::read(&mut s, &mut b);
            let _ = std::io::Write::write_all(&mut s, b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
        }
    });
    a
}

/// SOCKS-прокси принимает соединение и закрывает его, не ответив на приветствие.
fn hangup_socks_proxy() -> SocketAddr {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let a = l.local_addr().unwrap();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            drop(s);
        }
    });
    a
}

type Case = (&'static str, String, &'static str, Fail);

/// Первым — «мёртвый» порт: держать до конца теста.
fn failure_cases(e: &Env) -> (common::DeadPort, Vec<Case>) {
    let dead_port = common::DeadPort::new();
    let dead = dead_port.addr();
    let (p, _) = e.http_proxy();
    let cases = vec![
        ("proxy down", proxy_url("http", "user", SECRET, dead), "net::ERR_PROXY_CONNECTION_FAILED", Fail::Down),
        ("proxy drops CONNECT", proxy_url("http", "user", SECRET, drop_connect_proxy()), "net::ERR_TUNNEL_CONNECTION_FAILED", Fail::DropsConnect),
        ("407 without credentials", format!("http://127.0.0.1:{}", p.port()), "net::ERR_TUNNEL_CONNECTION_FAILED", Fail::Auth407),
        ("socks5h down", proxy_url("socks5h", "user", SECRET, dead), "net::ERR_PROXY_CONNECTION_FAILED", Fail::SocksDown),
        ("socks5h hangs up", proxy_url("socks5h", "user", SECRET, hangup_socks_proxy()), "net::ERR_SOCKS_CONNECTION_FAILED", Fail::SocksHangsUp),
    ];
    (dead_port, cases)
}

#[test]
fn cdp_reports_chrome_error_for_proxy_failures() {
    let e = env();
    let (_dead, cases) = failure_cases(&e);
    for (name, url, chrome, _) in cases {
        let mut cdp = crate::cdp::start_args(PROFILE, "thread", &["--proxy", &url, "--ca-file", e.ca.to_str().unwrap()], &[]);
        let mut s = crate::cdp::connect(&cdp);
        let (_, sid) = crate::cdp::open_page(&mut s, 1);
        crate::cdp::call(&mut s, 2, Some(&sid), "Network.enable", json!({}));
        let (evs, r) = crate::cdp::call(&mut s, 10, Some(&sid), "Page.navigate", json!({"url": e.url()}));
        assert_eq!(r["result"]["errorText"], chrome, "{name}: {r}");
        let failed: Vec<_> = evs.iter().filter(|v| v["method"] == "Network.loadingFailed").collect();
        assert!(!failed.is_empty() && failed.iter().all(|v| v["params"]["errorText"] == chrome), "{name}: {evs:?}");
        assert!(!format!("{evs:?}{r}").contains(SECRET), "{name}");
        let _ = cdp.child.kill();
        let _ = cdp.child.wait();
    }
}

#[test]
fn mcp_reports_chrome_error_for_proxy_failures() {
    let e = env();
    let (_dead, cases) = failure_cases(&e);
    for (name, url, chrome, kind) in cases {
        for tool in ["navigate", "fetch"] {
            let r = crate::mcp::session(
                &["--profile", PROFILE, "--ca-file", e.ca.to_str().unwrap(), "--proxy", &url],
                vec![json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":tool,"arguments":{"url":e.url()}}})],
            );
            let reply = r.get(1).map(|v| v.to_string()).unwrap_or_default();
            assert!(reply.contains("\"isError\":true"), "{name} {tool}: {reply}");
            assert!(!reply.contains(SECRET) && !reply.contains("path: /echo"), "{name} {tool}: {reply}");
            if tool == "navigate" {
                assert!(reply.contains(chrome), "{name} {tool}: {reply}");
            }
            if let (Fail::Auth407, "navigate") = (kind, tool) {
                assert!(reply.contains("proxy requires authentication"), "{name} {tool}: {reply}");
            }
        }
    }
}

#[test]
fn fetch_and_run_name_the_proxy_error() {
    let e = env();
    let (_dead, cases) = failure_cases(&e);
    for (name, url, chrome, kind) in cases {
        let args = ["--proxy", url.as_str()];
        let out = e.fetch(&args).output().unwrap();
        assert!(!out.status.success() && text(&out).contains(chrome), "fetch {name}: {}", text(&out));
        if let Fail::Auth407 = kind {
            assert!(text(&out).contains("proxy requires authentication"), "fetch {name}: {}", text(&out));
        }
        assert!(!text(&out).contains(SECRET), "fetch {name}");
        let out = untra().args(["run", &e.url(), "--profile", PROFILE, "--ca-file"]).arg(&e.ca).args(args).args(["--eval", "1"]).output().unwrap();
        assert!(!out.status.success() && text(&out).contains(chrome), "run {name}: {}", text(&out));
        if let Fail::Auth407 = kind {
            assert!(text(&out).contains("proxy requires authentication"), "run {name}: {}", text(&out));
        }
        assert!(!text(&out).contains(SECRET), "run {name}");
    }
}

/// Ответ с `Content-Disposition: attachment` — загрузка: `Page.navigate` отвечает `isDownload: true`,
/// до ответа приходит `Page.downloadWillBegin` (Playwright: «Download is starting»), пароль нигде не виден.
#[test]
fn cdp_download_aborts_navigation_with_download_event() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut s = s;
            let mut b = [0u8; 2048];
            let _ = std::io::Read::read(&mut s, &mut b);
            let r = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"x.bin\"\r\nContent-Length: 4\r\nConnection: close\r\n\r\nabcd";
            let _ = std::io::Write::write_all(&mut s, r.as_bytes());
        }
    });
    let mut cdp = crate::cdp::start_args(PROFILE, "thread", &[], &[]);
    let mut s = crate::cdp::connect(&cdp);
    let (_, sid) = crate::cdp::open_page(&mut s, 1);
    crate::cdp::call(&mut s, 2, Some(&sid), "Network.enable", json!({}));
    let url = format!("http://127.0.0.1:{port}/dl");
    let (evs, r) = crate::cdp::call(&mut s, 10, Some(&sid), "Page.navigate", json!({"url": url}));
    assert_eq!(r["result"]["isDownload"], true, "{r}");
    assert_eq!(r["result"]["errorText"], "net::ERR_ABORTED", "{r}");
    let d: Vec<_> = evs.iter().filter(|v| v["method"] == "Page.downloadWillBegin").collect();
    assert_eq!(d.len(), 1, "{evs:?}");
    assert_eq!(d[0]["params"]["url"], url);
    assert_eq!(d[0]["params"]["suggestedFilename"], "x.bin");
    let _ = cdp.child.kill();
    let _ = cdp.child.wait();
}

/// Кривые адреса прокси с вложенным паролем: с `@` и без, на все схемы.
fn malformed_proxies() -> Vec<String> {
    let mut v = Vec::new();
    for scheme in ["http", "socks5"] {
        for form in [
            "h.test:3128:bob:Zq7-pw",
            "bob:Zq7-pw%40h.test:3128",
            "h.test:1/bob:Zq7-pw",
            "bob:Zq7-pw@h.test:3128:x",
            "bob:Zq7-pw@h.test:1/path",
            "bob:Zq7-pw@h.test:port",
            "bob:Zq9/p?w#x@h.test:1",
            "bob:Zq9%2Fp%3Fw%23x@h.test:1:1",
            "bob:Zq9/p?w#x%40h.test:1",
            "h.test:80?bob:Zq7-pw",
            // `\` сеть читает как `/`: хостом стал бы `bob:Zq7`.
            "bob:Zq7\\ret@h.test:1",
            "bob:Zq7\nret@h.test:1",
        ] {
            v.push(format!("{scheme}://{form}"));
        }
    }
    v.push("bob:Zq7-pw@h.test:3128:x".into());
    v
}

/// Наборы аргументов прокси для проверки: кривые адреса и значение `--proxy-auth-file`, похожее на пару логин:пароль.
fn proxy_cases() -> Vec<Vec<String>> {
    let mut v: Vec<Vec<String>> = malformed_proxies().into_iter().map(|u| vec!["--proxy".into(), u]).collect();
    v.push(["--proxy", "http://127.0.0.1:1", "--proxy-auth-file", "bob:Zq7-pw"].map(String::from).to_vec());
    v
}

fn leaks(s: &str) -> bool {
    ["Zq7", "Zq9"].iter().any(|p| s.contains(p))
}

/// `untra cdp` с кривым прокси: (слушает ли, весь stderr, весь stdout, код выхода).
fn cdp_launch(args: &[String]) -> (bool, String, String, Option<i32>) {
    use std::io::{BufRead, BufReader, Read};
    let mut child = untra()
        .args(["cdp", "--profile", PROFILE, "--port", "0", "--allow-private"])
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut errs = BufReader::new(child.stderr.take().unwrap());
    let (mut seen, mut line) = (String::new(), String::new());
    while errs.read_line(&mut line).unwrap() > 0 {
        seen += &line;
        if line.starts_with("untra cdp: ws://") {
            break;
        }
        line.clear();
    }
    let listening = seen.contains("untra cdp: ws://");
    if listening {
        let _ = child.kill();
    }
    let mut out = String::new();
    let _ = child.stdout.take().unwrap().read_to_string(&mut out);
    let _ = errs.read_to_string(&mut seen);
    let code = child.wait().unwrap().code();
    (listening, seen, out, code)
}

#[test]
fn malformed_proxy_addresses_never_leak_a_password() {
    let e = env();
    let list = e.dir.path().join("urls.txt");
    std::fs::write(&list, format!("{}\n", e.url())).unwrap();
    let ca = e.ca.to_str().unwrap();
    for case in proxy_cases() {
        let what = case.join(" ");
        let out = e.fetch(&["--allow-private"]).args(&case).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "fetch {what:?}: {}", text(&out));
        assert!(!leaks(&text(&out)), "fetch {what:?}: {}", text(&out));
        let out = untra().args(["fetch", "--file"]).arg(&list).args(["--mode", "request", "--profile", PROFILE, "--ca-file", ca, "--allow-private"]).args(&case).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "fetch --file {what:?}: {}", text(&out));
        assert!(!leaks(&text(&out)), "fetch --file {what:?}: {}", text(&out));
        let out = untra().args(["run", &e.url(), "--profile", PROFILE, "--ca-file", ca, "--allow-private", "--eval", "1"]).args(&case).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "run {what:?}: {}", text(&out));
        assert!(!leaks(&text(&out)), "run {what:?}: {}", text(&out));
        // mcp: отказ при запуске, до чтения stdin (он закрыт: живой сервер вышел бы с кодом 0).
        let out = untra().args(["mcp", "--profile", PROFILE, "--ca-file", ca, "--allow-private"]).args(&case).stdin(std::process::Stdio::null()).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "mcp {what:?}: {}", text(&out));
        assert!(!leaks(&text(&out)), "mcp {what:?}: {}", text(&out));
        // cdp: отказ при запуске, до прослушивания порта.
        let (listening, err, out, code) = cdp_launch(&case);
        assert!(!listening, "cdp {what:?}: запущен с кривым прокси: {err}");
        assert_eq!(code, Some(2), "cdp {what:?}: {err}");
        assert!(!leaks(&err) && !leaks(&out), "cdp {what:?}: {err}{out}");
    }
}

/// `proxyServer` контекста CDP идёт мимо разбора флагов: каждый кривой адрес — `error`, пароля нет ни в ответе, ни в stdout/stderr.
#[test]
fn cdp_context_proxy_server_rejects_malformed_addresses() {
    use std::io::{BufRead, BufReader, Read};
    let e = env();
    let ca = e.ca.to_str().unwrap();
    for engine in ["thread", "process"] {
        let mut child = untra()
            .args(["cdp", "--profile", PROFILE, "--port", "0", "--allow-private", "--engine", engine, "--ca-file", ca])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        while stderr.read_line(&mut line).unwrap() > 0 && line.starts_with("untra: warning:") {
            line.clear();
        }
        assert!(line.starts_with("untra cdp: ws://"), "{engine}: {line}");
        let port = line.split_once("ws://").unwrap().1.split('/').next().unwrap().rsplit(':').next().unwrap().parse().unwrap();
        let cdp = crate::cdp::Cdp { child, port, _stderr: stderr };
        let mut s = crate::cdp::connect(&cdp);
        let mut seen = String::new();
        for (i, url) in malformed_proxies().iter().enumerate() {
            let (evs, r) = crate::cdp::call(&mut s, 10 + i as i64, None, "Target.createBrowserContext", json!({"proxyServer": url}));
            seen += &format!("{evs:?}{r}");
            assert!(r["error"].is_object(), "{engine} {url:?}: {r}");
        }
        let mut cdp = cdp;
        let _ = cdp.child.kill();
        let _ = cdp.child.wait();
        let (mut err, mut out) = (String::new(), String::new());
        let _ = cdp._stderr.read_to_string(&mut err);
        let _ = BufReader::new(stdout).read_to_string(&mut out);
        assert!(!leaks(&seen) && !leaks(&err) && !leaks(&out), "{engine}: {seen}{err}{out}");
    }
}

/// `socks4://` и `socks4a://` в `proxyServer` принимаются (сеть их поддерживает), у флагов CLI их нет.
#[test]
fn cdp_context_proxy_server_accepts_socks4() {
    let e = env();
    let cdp = crate::cdp::start_args(PROFILE, "thread", &["--ca-file", e.ca.to_str().unwrap()], &[]);
    let mut s = crate::cdp::connect(&cdp);
    for (i, url) in ["socks4://127.0.0.1:1", "socks4a://127.0.0.1:1"].iter().enumerate() {
        let (_, r) = crate::cdp::call(&mut s, 10 + i as i64, None, "Target.createBrowserContext", json!({"proxyServer": url}));
        assert!(r["result"]["browserContextId"].is_string(), "{url}: {r}");
    }
}
