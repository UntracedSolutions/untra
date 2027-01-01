//! User-Agent и клиентские подсказки, записанные `untra profile set`, читают сервер, страница и её dedicated worker —
//! одни и те же. Shared и service worker не проверены: движок их пока не запускает.
//!
//! Ожидания — Chromium 157: `third_party/blink/common/user_agent/user_agent_metadata.cc:27-57`,
//! `content/browser/client_hints/client_hints.cc:518`, `navigator_id.cc:55-59`; пустые метаданные при выключенных
//! подсказках сняты с Chrome 157 31.12.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

const WINDOWS: &str = include_str!("../../../profile/examples/windows-x64-chrome157.json");

const HINTS: [&str; 11] = [
    "sec-ch-ua",
    "sec-ch-ua-mobile",
    "sec-ch-ua-platform",
    "sec-ch-ua-platform-version",
    "sec-ch-ua-arch",
    "sec-ch-ua-bitness",
    "sec-ch-ua-model",
    "sec-ch-ua-wow64",
    "sec-ch-ua-full-version",
    "sec-ch-ua-full-version-list",
    "sec-ch-ua-form-factors",
];

const READ: &str = "async () => ({
    ua: navigator.userAgent, app: navigator.appVersion, platform: navigator.platform,
    low: navigator.userAgentData.toJSON(),
    same: JSON.stringify([navigator.userAgentData.brands, navigator.userAgentData.mobile, navigator.userAgentData.platform])
        === JSON.stringify(Object.values(navigator.userAgentData.toJSON())),
    high: await navigator.userAgentData.getHighEntropyValues(
        ['architecture', 'bitness', 'formFactors', 'fullVersionList', 'model', 'platformVersion', 'uaFullVersion', 'wow64']),
})";

type Headers = BTreeMap<String, String>;
/// Запросы по путям, в порядке прихода.
type Log = BTreeMap<String, Vec<Headers>>;

/// Что прочитали страница, воркер и сервер.
struct Seen {
    page: Value,
    worker: Value,
    vendor: Value,
    requests: Log,
}

impl Seen {
    /// Подсказки последнего запроса `path`.
    fn hints(&self, path: &str) -> Headers {
        self.requests[path].last().unwrap().iter().filter(|(n, _)| n.starts_with("sec-ch-ua")).map(|(n, v)| (n.clone(), v.clone())).collect()
    }
}

fn untra(args: &[&str]) -> Output {
    let gate = option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty());
    Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if gate { "1" } else { "0" })
        .args(args)
        .output()
        .unwrap()
}

/// Сервер: `/page` и `/critical` просят все подсказки, второй — с `Critical-CH`; `/w.js` — воркер, `/say` называет себя в `/said`. Возвращает адрес и журнал.
fn serve() -> (String, Arc<Mutex<Log>>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = l.local_addr().unwrap().to_string();
    let log: Arc<Mutex<Log>> = Arc::default();
    let seen = log.clone();
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let seen = seen.clone();
            std::thread::spawn(move || {
                let (mut data, mut b) = (Vec::new(), [0u8; 4096]);
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let head: String = data.iter().map(|b| char::from(*b)).collect();
                let path = head.split(' ').nth(1).unwrap_or_default().to_string();
                let headers = head.split("\r\n").skip(1).filter_map(|l| l.split_once(':'));
                let headers = headers.map(|(n, v)| (n.to_ascii_lowercase(), v.trim().to_string())).collect();
                seen.lock().unwrap().entry(path.clone()).or_default().push(headers);
                let (kind, body) = match path.as_str() {
                    "/w.js" => ("text/javascript", format!("importScripts('/i.js'); fetch('/wf').then({READ}).then(postMessage)")),
                    "/i.js" => ("text/javascript", String::new()),
                    "/say" => ("text/html", "<script>fetch('/said', { headers: { 'x-page': navigator.userAgent + navigator.userAgentData.brands.length } })</script>".into()),
                    _ => ("text/html", "<!DOCTYPE html>".into()),
                };
                let accept = match path.as_str() {
                    "/page" => format!("Accept-CH: {}\r\n", HINTS.join(", ")),
                    "/critical" => format!("Accept-CH: {}\r\nCritical-CH: sec-ch-ua-arch\r\n", HINTS.join(", ")),
                    _ => String::new(),
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n{accept}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    (at, log)
}

/// Копия профиля Windows с правками `sets`; вторая — вывод `lint` о ней.
fn edited(sets: &[&str]) -> (tempfile::TempDir, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.json").to_str().unwrap().to_string();
    std::fs::write(&file, WINDOWS).unwrap();
    if !sets.is_empty() {
        let o = untra(&[&["profile", "set", &file], sets].concat());
        assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    }
    let lint = String::from_utf8(untra(&["profile", "lint", &file]).stdout).unwrap();
    (dir, file, lint)
}

fn open(file: &str) -> Seen {
    open_at(file, "/page")
}

fn open_at(file: &str, start: &str) -> Seen {
    open_with(&["--profile", file], start).0
}

/// Второе — stderr программы.
fn open_with(args: &[&str], start: &str) -> (Seen, String) {
    let (at, log) = serve();
    let read = format!(
        "(async () => {{
            const read = {READ};
            const page = await read();
            const worker = await new Promise((done, failed) => {{
                const w = new Worker('/w.js');
                w.onmessage = e => done(e.data);
                w.onerror = e => failed(new Error('worker: ' + e.message));
            }});
            await fetch('/sub');
            await new Promise(done => {{
                const f = document.createElement('iframe');
                f.onload = done;
                f.src = '/frame';
                document.documentElement.append(f);
            }});
            await new Promise(done => {{ new WebSocket('ws://{at}/ws').onclose = done; }});
            return {{ page, worker, vendor: navigator.vendor }};
        }})()"
    );
    let o = untra(&[&["fetch", &format!("http://{at}{start}"), "--allow-private", "--eval", &read], args].concat());
    let stderr = String::from_utf8_lossy(&o.stderr).into_owned();
    assert_eq!(o.status.code(), Some(0), "{stderr}");
    let mut v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let requests = log.lock().unwrap().clone();
    let seen = Seen { page: v["page"].take(), worker: v["worker"].take(), vendor: v["vendor"].take(), requests };
    assert_eq!(seen.page["same"], json!(true), "{}", seen.page);
    assert_eq!(seen.page, seen.worker);
    // Один User-Agent у навигации, скрипта воркера, его importScripts и fetch, fetch страницы, кадра и WebSocket.
    for path in [start, "/w.js", "/i.js", "/wf", "/sub", "/frame", "/ws"] {
        for request in &seen.requests[path] {
            assert_eq!(json!(request.get("user-agent")), seen.page["ua"], "{path}");
        }
    }
    // Запросы воркера подсказок UA не несут (`page/tests/it/workers.rs`, `worker_requests_allow_only_save_data`).
    for path in ["/w.js", "/i.js", "/wf"] {
        assert_eq!(seen.hints(path), Headers::new(), "{path}");
    }
    (seen, stderr)
}

/// Список `"бренд";v="версия"` заголовка (RFC 8941) — как `userAgentData` его показывает.
fn brands(header: &str) -> Value {
    fn string(s: &mut std::str::Chars<'_>) -> String {
        assert_eq!(s.next(), Some('"'));
        let mut out = String::new();
        loop {
            match s.next().expect("строка заголовка не закрыта") {
                '"' => return out,
                '\\' => out.push(s.next().filter(|c| matches!(c, '"' | '\\')).expect("после \\ — только \" или \\")),
                c => out.push(c),
            }
        }
    }
    let (mut s, mut out) = (header.chars(), Vec::new());
    while !s.as_str().is_empty() {
        let brand = string(&mut s);
        let mut version = String::new();
        if let Some(rest) = s.as_str().strip_prefix(";v=") {
            s = rest.chars();
            version = string(&mut s);
        }
        out.push(json!({ "brand": brand, "version": version }));
        match s.as_str().strip_prefix(", ") {
            Some(rest) => s = rest.chars(),
            None => assert_eq!(s.as_str(), "", "{header}"),
        }
    }
    out.into()
}

fn headers(list: &[(&str, &str)]) -> Headers {
    list.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
}

/// Профиль без правок: строки записаны с программы до появления полей.
#[test]
fn the_profile_without_the_fields_answers_as_before() {
    let (_d, file, _) = edited(&[]);
    let s = open(&file);
    let brands = json!([
        { "brand": "Not-A.Brand", "version": "99" },
        { "brand": "Google Chrome", "version": "157" },
        { "brand": "Chromium", "version": "157" }
    ]);
    assert_eq!(
        s.page,
        json!({
            "ua": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/157.0.0.0 Safari/537.36",
            "app": "5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/157.0.0.0 Safari/537.36",
            "platform": "Win32",
            "low": { "brands": brands, "mobile": false, "platform": "Windows" },
            "same": true,
            "high": {
                "architecture": "x86", "bitness": "64", "brands": brands, "formFactors": ["Desktop"],
                "fullVersionList": [
                    { "brand": "Not-A.Brand", "version": "99.0.0.0" },
                    { "brand": "Google Chrome", "version": "157.0.8103.79" },
                    { "brand": "Chromium", "version": "157.0.8103.79" }
                ],
                "mobile": false, "model": "", "platform": "Windows", "platformVersion": "19.0.0",
                "uaFullVersion": "157.0.8103.79", "wow64": false
            }
        })
    );
    assert_eq!(s.vendor, json!("Google Inc."));
    let low = [
        ("sec-ch-ua", r#""Not-A.Brand";v="99", "Google Chrome";v="157", "Chromium";v="157""#),
        ("sec-ch-ua-mobile", "?0"),
        ("sec-ch-ua-platform", r#""Windows""#),
    ];
    let high = [
        ("sec-ch-ua-platform-version", r#""19.0.0""#),
        ("sec-ch-ua-arch", r#""x86""#),
        ("sec-ch-ua-bitness", r#""64""#),
        ("sec-ch-ua-model", r#""""#),
        ("sec-ch-ua-wow64", "?0"),
        ("sec-ch-ua-full-version", r#""157.0.8103.79""#),
        ("sec-ch-ua-full-version-list", r#""Not-A.Brand";v="99.0.0.0", "Google Chrome";v="157.0.8103.79", "Chromium";v="157.0.8103.79""#),
        ("sec-ch-ua-form-factors", r#""Desktop""#),
    ];
    assert_eq!(s.hints("/page"), headers(&low));
    for path in ["/sub", "/frame"] {
        assert_eq!(s.hints(path), headers(&[&low[..], &high].concat()), "{path}");
    }
}

/// Все поля свои — сервер, страница и воркер прочитали ровно их.
#[test]
fn every_field_that_was_set_is_what_a_site_reads() {
    let (_d, file, lint) = edited(&[
        "net.user_agent=Probe/9.1 (Any; OS) Engine/3",
        "navigator.platform=ProbePlatform",
        "navigator.app_version=own app version",
        "navigator.vendor=",
        "net.client_hints.platform=ProbeOS",
        "net.client_hints.platform_version=7.1",
        "net.client_hints.architecture=arm",
        "net.client_hints.bitness=32",
        "net.client_hints.model=Probe 1",
        "net.client_hints.mobile=true",
        "net.client_hints.wow64=true",
        r#"net.client_hints.brands=[{"brand":"Probe","version":"9"},{"brand":"Other","version":""}]"#,
        r#"net.client_hints.full_version_list=[{"brand":"Probe","version":"9.1.2.3"}]"#,
        "net.client_hints.full_version=9.1.2.4",
    ]);
    for field in ["client_hints.brands", "client_hints.full_version_list", "client_hints.full_version ", "navigator.platform", "navigator.app_version"] {
        assert!(lint.contains(field), "{field}: {lint}");
    }
    let s = open(&file);
    let brands = json!([{ "brand": "Probe", "version": "9" }, { "brand": "Other", "version": "" }]);
    assert_eq!(
        s.page,
        json!({
            "ua": "Probe/9.1 (Any; OS) Engine/3", "app": "own app version", "platform": "ProbePlatform",
            "low": { "brands": brands, "mobile": true, "platform": "ProbeOS" },
            "same": true,
            "high": {
                "architecture": "arm", "bitness": "32", "brands": brands, "formFactors": ["Mobile"],
                "fullVersionList": [{ "brand": "Probe", "version": "9.1.2.3" }],
                "mobile": true, "model": "Probe 1", "platform": "ProbeOS", "platformVersion": "7.1",
                "uaFullVersion": "9.1.2.4", "wow64": true
            }
        })
    );
    assert_eq!(s.vendor, json!(""));
    let low = [("sec-ch-ua", r#""Probe";v="9", "Other""#), ("sec-ch-ua-mobile", "?1"), ("sec-ch-ua-platform", r#""ProbeOS""#)];
    let high = [
        ("sec-ch-ua-platform-version", r#""7.1""#),
        ("sec-ch-ua-arch", r#""arm""#),
        ("sec-ch-ua-bitness", r#""32""#),
        ("sec-ch-ua-model", r#""Probe 1""#),
        ("sec-ch-ua-wow64", "?1"),
        ("sec-ch-ua-full-version", r#""9.1.2.4""#),
        ("sec-ch-ua-full-version-list", r#""Probe";v="9.1.2.3""#),
        ("sec-ch-ua-form-factors", r#""Mobile""#),
    ];
    assert_eq!(s.hints("/page"), headers(&low));
    for path in ["/sub", "/frame"] {
        assert_eq!(s.hints(path), headers(&[&low[..], &high].concat()), "{path}");
    }
}

/// `sent=false`: подсказок UA нет и после `Accept-CH`, `Critical-CH` навигацию не повторяет, `userAgentData` пустой;
/// `null` возвращает прежнее.
#[test]
fn hints_that_are_off_are_never_sent() {
    let (_d, file, lint) = edited(&["net.client_hints.sent=false"]);
    assert!(lint.contains("net.client_hints.sent"), "{lint}");
    let s = open(&file);
    for path in ["/page", "/sub", "/frame"] {
        assert_eq!(s.hints(path), Headers::new(), "{path}");
    }
    assert_eq!(s.page["low"], json!({ "brands": [], "mobile": false, "platform": "" }));
    assert_eq!(
        s.page["high"],
        json!({
            "architecture": "", "bitness": "", "brands": [], "formFactors": [], "fullVersionList": [], "mobile": false,
            "model": "", "platform": "", "platformVersion": "", "uaFullVersion": "", "wow64": false
        })
    );
    let s = open_at(&file, "/critical");
    assert_eq!((s.requests["/critical"].len(), s.hints("/critical")), (1, Headers::new()));
    let o = untra(&["profile", "set", &file, "net.client_hints.sent=null"]);
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(open(&file).hints("/page").len(), 3);
    let s = open_at(&file, "/critical");
    assert_eq!((s.requests["/critical"].len(), s.hints("/critical")["sec-ch-ua-arch"].as_str()), (2, r#""x86""#));
}

/// Свой User-Agent подсказок не меняет и ошибкой не считается: расхождение называет `lint`. Без `/` вся строка —
/// `appVersion`.
#[test]
fn a_user_agent_alone_changes_only_itself() {
    let (_d, file, lint) = edited(&["net.user_agent=Any browser", "meta.chrome_version=157.0.1.2"]);
    assert!(lint.contains("net.user_agent"), "{lint}");
    let s = open(&file);
    assert_eq!((&s.page["ua"], &s.page["app"]), (&json!("Any browser"), &json!("Any browser")));
    assert_eq!(s.page["high"]["uaFullVersion"], json!("157.0.1.2"));
    assert_eq!(s.hints("/sub")["sec-ch-ua-full-version"], r#""157.0.1.2""#);
    assert_eq!(s.hints("/page")["sec-ch-ua"], r#""Not-A.Brand";v="99", "Google Chrome";v="157", "Chromium";v="157""#);
}

/// Длина User-Agent не ограничена: 60 000 символов доходят до сервера и скрипта целиком.
#[test]
fn a_very_long_user_agent_is_sent_whole() {
    let ua = format!("Long/{}", "x".repeat(60_000));
    let (_d, file, _) = edited(&[&format!("net.user_agent={ua}")]);
    assert_eq!(open(&file).page["ua"], json!(ua));
}

/// Кавычка и `\` экранируются: разобранный заголовок равен `brands` и `fullVersionList` страницы и воркера.
#[test]
fn quotes_and_backslashes_are_the_same_in_the_header_and_in_script() {
    let long = "x".repeat(3000);
    let own = json!([{ "brand": "Q\"u\\o", "version": "1\"2" }, { "brand": long, "version": "\\" }]);
    for sets in [
        vec![r#"meta.browser.brand=A"B\C, "D"#.to_string()],
        vec![format!("net.client_hints.brands={own}"), format!("net.client_hints.full_version_list={own}")],
        vec!["net.client_hints.brands=[]".into(), "net.client_hints.full_version_list=[]".into()],
    ] {
        let sets = [sets, vec![r#"net.client_hints.model=a"b\c"#.into(), r#"net.client_hints.platform=P"\"#.into()]].concat();
        let (_d, file, _) = edited(&sets.iter().map(String::as_str).collect::<Vec<_>>());
        let s = open(&file);
        let h = s.hints("/sub");
        for who in [&s.page, &s.worker] {
            assert_eq!(brands(&h["sec-ch-ua"]), who["low"]["brands"]);
            assert_eq!(brands(&h["sec-ch-ua-full-version-list"]), who["high"]["fullVersionList"]);
            assert_eq!((&who["high"]["model"], &who["high"]["platform"]), (&json!(r#"a"b\c"#), &json!(r#"P"\"#)));
        }
        assert_eq!((h["sec-ch-ua-model"].as_str(), h["sec-ch-ua-platform"].as_str()), (r#""a\"b\\c""#, r#""P\"\\""#));
        assert_eq!(s.hints("/page")["sec-ch-ua"], h["sec-ch-ua"]);
    }
}

/// Отказ — только на значение, которое до сервера не дойдёт тем же: перевод строки, пустой UA, пробел по краям; файл
/// прежний.
#[test]
fn only_what_a_header_cannot_carry_is_refused() {
    let (_d, file, _) = edited(&[]);
    for set in ["net.user_agent=", "net.user_agent= a", "net.user_agent=a\t", "net.user_agent=a\nb", r#"net.client_hints.brands=[{"brand":"a\nb","version":"1"}]"#, "net.client_hints.full_version=1\r2"] {
        let o = untra(&["profile", "set", &file, set]);
        assert_ne!(o.status.code(), Some(0), "{set}");
        let field = set.split_once('=').unwrap().0;
        assert!(String::from_utf8_lossy(&o.stderr).contains(field), "{}", String::from_utf8_lossy(&o.stderr));
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), WINDOWS);
}

const FIREFOX: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:150.0) Gecko/20100101 Firefox/150.0";
const EDGE: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/157.0.0.0 Safari/537.36 Edg/157.0.3900.12";

fn notes(stderr: &str) -> usize {
    stderr.lines().filter(|l| l.contains("user agent")).count()
}

/// Чужой браузер: подсказок нет в навигации, `fetch`, кадре и воркере, в том числе после `Accept-CH` и `Critical-CH`;
/// `userAgentData` пустой; программа говорит об этом одной строкой. Файл профиля не меняется.
#[test]
fn a_flag_with_another_browser_sends_no_hints_and_says_so_once() {
    let (_d, file, _) = edited(&[]);
    for start in ["/page", "/critical"] {
        let (s, stderr) = open_with(&["--profile", &file, "--user-agent", FIREFOX], start);
        assert_eq!(s.page["ua"], json!(FIREFOX));
        assert_eq!(s.requests[start].len(), 1);
        for path in [start, "/sub", "/frame"] {
            assert_eq!(s.hints(path), Headers::new(), "{path}");
        }
        assert_eq!(s.page["low"], json!({ "brands": [], "mobile": false, "platform": "" }));
        assert_eq!(notes(&stderr), 1, "{stderr}");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), WINDOWS);
}

/// Edge ключом и `ua=` в файле — одно и то же; строка профиля возвращает прежние значения.
#[test]
fn the_flag_and_the_field_give_the_same_hints() {
    let (_d, file, _) = edited(&[]);
    let (by_flag, stderr) = open_with(&["--profile", &file, "--user-agent", EDGE], "/page");
    assert_eq!(notes(&stderr), 0, "{stderr}");
    let ua = untra_profile::load(WINDOWS).unwrap().net.user_agent;
    let (_d, file, _) = edited(&[&format!("ua={EDGE}")]);
    let by_field = open(&file);
    assert_eq!(by_flag.page, by_field.page);
    for path in ["/page", "/sub", "/frame"] {
        assert_eq!(by_flag.hints(path), by_field.hints(path), "{path}");
    }
    let h = by_flag.hints("/sub");
    assert_eq!(h["sec-ch-ua"], r#""Not-A.Brand";v="99", "Microsoft Edge";v="157", "Chromium";v="157""#);
    assert_eq!(h["sec-ch-ua-full-version-list"], r#""Not-A.Brand";v="99.0.0.0", "Microsoft Edge";v="157.0.3900.12", "Chromium";v="157.0.8103.79""#);
    assert_eq!(brands(&h["sec-ch-ua-full-version-list"]), by_flag.page["high"]["fullVersionList"]);
    let o = untra(&["profile", "set", &file, &format!("ua={ua}")]);
    assert_eq!((o.status.code(), notes(&String::from_utf8_lossy(&o.stderr))), (Some(0), 0));
    let now = untra_profile::load(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(now, untra_profile::load(WINDOWS).unwrap());
}

/// `ua=` с чужой строкой: одна строка о подсказках, поле рядом главнее.
#[test]
fn a_field_beside_the_string_wins() {
    let (_d, file, _) = edited(&[]);
    let o = untra(&["profile", "set", &file, &format!("ua={FIREFOX}")]);
    let stderr = String::from_utf8_lossy(&o.stderr).into_owned();
    assert_eq!((o.status.code(), notes(&stderr)), (Some(0), 1), "{stderr}");
    let sent = |file: &str| untra_profile::load(&std::fs::read_to_string(file).unwrap()).unwrap().net.client_hints.sent;
    assert_eq!(sent(&file), Some(false));
    let (_d, file, _) = edited(&["net.client_hints.sent=true", &format!("ua={FIREFOX}")]);
    assert_eq!(sent(&file), Some(true));
}

/// `run` (и без `--profile`), `cdp`, `mcp` и `identity` берут ту же строку; негодная — ошибка с именем ключа.
#[test]
fn every_command_takes_the_flag() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let gate = option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty());
    let command = |args: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
        c.env("UNTRA_ALLOW_ARCH_MISMATCH", if gate { "1" } else { "0" }).env_remove("UNTRA_PROFILE");
        c.env("HOME", h).env("XDG_CONFIG_HOME", h.join("xdg")).env("APPDATA", h.join("appdata")).args(args);
        c
    };
    let ok = |args: &[&str]| {
        let o = command(args).output().unwrap();
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    let page = h.join("p.html");
    std::fs::write(&page, "<!DOCTYPE html>").unwrap();
    let read = "navigator.userAgent + navigator.userAgentData.brands.length";
    let out = ok(&["run", page.to_str().unwrap(), "--user-agent", FIREFOX, "--eval", read]);
    assert!(out.contains(&format!("{FIREFOX}0")), "{out}");
    let o = command(&["run", page.to_str().unwrap(), "--user-agent", "a\nb"]).output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("--user-agent"), "{o:?}");

    let (at, log) = serve();
    let url = format!("http://{at}/page");
    let last = || log.lock().unwrap()["/page"].last().unwrap().clone();
    ok(&["identity", "add", "fox", "--user-agent", FIREFOX]);
    ok(&["fetch", &url, "--allow-private", "--identity", "fox"]);
    assert_eq!((last()["user-agent"].as_str(), last().contains_key("sec-ch-ua")), (FIREFOX, false));
    ok(&["fetch", &url, "--allow-private", "--identity", "fox", "--user-agent", EDGE]);
    assert_eq!((last()["user-agent"].as_str(), last()["sec-ch-ua"].contains("Microsoft Edge")), (EDGE, true));

    // Страница называет себя сама: её профиль — и в процессе движка — тот же, что у сети.
    let engines: &[&str] = if cfg!(unix) { &["thread", "process"] } else { &["thread"] };
    for &engine in engines {
        log.lock().unwrap().clear();
        let mut mcp = command(&["mcp", "--allow-private", "--engine", engine, "--user-agent", FIREFOX])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = mcp.stdin.take().unwrap();
        for m in [
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": "t", "version": "0" } } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "navigate", "arguments": { "url": format!("http://{at}/say") } } }),
        ] {
            writeln!(stdin, "{m}").unwrap();
        }
        let start = std::time::Instant::now();
        while !log.lock().unwrap().contains_key("/said") && start.elapsed().as_secs() < 60 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        drop(stdin);
        mcp.wait().unwrap();
        let log = log.lock().unwrap();
        assert_eq!((log["/say"][0]["user-agent"].as_str(), log["/say"][0].contains_key("sec-ch-ua")), (FIREFOX, false), "{engine}");
        assert_eq!(log["/said"][0]["x-page"], format!("{FIREFOX}0"), "{engine}");
    }

    let (_d, file, _) = edited(&[]);
    let cdp = crate::cdp::start_args(&file, "thread", &["--user-agent", FIREFOX], &[]);
    let mut s = std::net::TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    write!(s, "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", cdp.port).unwrap();
    let mut answer = String::new();
    s.read_to_string(&mut answer).unwrap();
    assert!(answer.contains(FIREFOX), "{answer}");
}

/// `--user-agent` вместе с языком, поясом, `--dnt` и `--gpc` за один запуск: действует каждый, файл прежний; копия
/// `identity add` с теми же ключами даёт то же.
#[test]
fn the_flag_works_beside_the_others() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let gate = option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty());
    let ok = |args: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
        c.env("UNTRA_ALLOW_ARCH_MISMATCH", if gate { "1" } else { "0" }).env_remove("UNTRA_PROFILE");
        c.env("HOME", h).env("XDG_CONFIG_HOME", h.join("xdg")).env("APPDATA", h.join("appdata"));
        let o = c.args(args).output().unwrap();
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        o.stdout
    };
    let (_d, file, _) = edited(&[]);
    let before = untra_profile::load(WINDOWS).unwrap().locale;
    assert!(before.timezone != "Asia/Tokyo" && before.languages[0] != "de-DE");
    let (at, log) = serve();
    let url = format!("http://{at}/page");
    let keys = ["--user-agent", FIREFOX, "--lang", "de-DE,de", "--timezone", "Asia/Tokyo"];
    ok(&[&["identity", "add", "fox", "--profile", &file][..], &keys[..]].concat());
    let read = "[navigator.userAgent, navigator.userAgentData.brands.length, navigator.languages, \
        Intl.DateTimeFormat().resolvedOptions().timeZone, navigator.doNotTrack, navigator.globalPrivacyControl]";
    for source in [[&["--profile", &file][..], &keys[..]].concat(), vec!["--identity", "fox"]] {
        let out = ok(&[&["fetch", &url, "--allow-private", "--dnt", "--gpc", "--eval", read][..], &source[..]].concat());
        let page: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(page, json!([FIREFOX, 0, ["de-DE", "de"], "Asia/Tokyo", "1", true]), "{source:?}");
        let sent = log.lock().unwrap()["/page"].last().unwrap().clone();
        let header = |n: &str| sent.get(n).map(String::as_str);
        assert_eq!(
            (header("user-agent"), header("accept-language"), header("dnt"), header("sec-gpc"), header("sec-ch-ua")),
            (Some(FIREFOX), Some("de-DE,de;q=0.9"), Some("1"), Some("1"), None),
            "{source:?}"
        );
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), WINDOWS);
}
