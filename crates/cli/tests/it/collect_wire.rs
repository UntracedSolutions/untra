//! Сбор против провода: `--net-log` и `--har` сверяются с записью сервера [`crate::capture_wire`].

use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::capture_wire::{Fields, PATHS, Site, http1, http2, unbase64};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Страница закончила все запросы (`capture_wire::RUN`).
const READY: &str = "new Promise(ok => { const t = setInterval(() => { if (document.title === 'done') { clearInterval(t); ok('done'); } }, 10); })";

fn pairs(list: &Value) -> Fields {
    let s = |v: &Value| v.as_str().unwrap().to_string();
    list.as_array().unwrap().iter().map(|h| (s(&h["name"]), s(&h["value"]))).collect()
}

/// Байты тела записи: `text` (с `encoding`) или файл по абсолютному пути.
fn content(v: &Value) -> Vec<u8> {
    assert_ne!(v["truncated"], true, "{v}");
    if let Some(f) = v["file"].as_str() {
        assert!(Path::new(f).is_absolute(), "{f}");
        return std::fs::read(f).unwrap();
    }
    let text = v["text"].as_str().unwrap_or_else(|| panic!("нет тела: {v}"));
    if v["encoding"] == "base64" { unbase64(text) } else { text.into() }
}

/// `--net-log` и `--har` команды `run`: заголовки списком в порядке провода с повторами и псевдозаголовками, тела, размеры, звенья.
fn files(site: Site) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" }).env_remove("UNTRA_PROFILE");
    c.args(["run", &site.url, "--profile", PROFILE, "--allow-private", "--net-log", "n", "--net-bodies", "--har", "h"]);
    // Окно цикла кончается раньше запросов страницы: их конца ждёт `--eval`, а не срок.
    c.args(["--idle-ms", "1", "--eval", READY]);
    let out = c.args(site.args()).current_dir(dir.path()).stdin(Stdio::null()).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "done");
    let log = std::fs::read_to_string(dir.path().join("n")).unwrap();
    let log: Vec<Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).filter(|v: &Value| v["type"] == "request").collect();
    let har: Value = serde_json::from_slice(&std::fs::read(dir.path().join("h")).unwrap()).unwrap();
    let har = har["log"]["entries"].as_array().unwrap();
    let https = site.ca.is_some();
    for path in PATHS.iter().chain(&["/worker-data"]) {
        let (url, seen) = (format!("{}{path}", site.url), site.seen(path));
        let line = log.iter().find(|v| v["url"] == url).unwrap_or_else(|| panic!("нет {path} в журнале"));
        let entry = har.iter().find(|v| v["request"]["url"] == url).unwrap_or_else(|| panic!("нет {path} в архиве"));
        for r in [line, entry] {
            assert_eq!(pairs(&r["request"]["headers"]), seen.fields, "{path}");
            assert_eq!(pairs(&r["response"]["headers"]), seen.reply, "{path}");
            assert_eq!(r["response"]["status"], seen.status, "{path}");
            if !seen.body.is_empty() {
                assert_eq!(content(&r["request"]["postData"]), seen.body, "{path}");
            }
            if seen.status == 200 {
                assert!(content(&r["response"]["content"]) == seen.plain, "{path}: тело ответа");
            }
        }
        if seen.status == 200 {
            assert_eq!((&line["encodedSize"], &line["decodedSize"]), (&json!(seen.wire.len()), &json!(seen.plain.len())), "{path}");
            assert_eq!(entry["response"]["bodySize"], seen.wire.len(), "{path}");
        }
        assert_eq!(entry["_id"], line["id"]);
        // Отправку потока HTTP/2 сеть не меряет: в архиве это сказано, а не выдано за ноль.
        let t = &entry["timings"];
        assert!(["send", "wait", "receive"].iter().all(|n| t[n].as_f64().is_some_and(|v| v >= 0.0)), "{path}: {t}");
        assert_eq!(t["comment"].as_str().is_some_and(|c| c.contains("send")), https, "{path}: {t}");
    }
    for n in ["302", "307"] {
        let get = |p: &str| log.iter().find(|v| v["url"] == format!("{}{p}{n}", site.url)).unwrap();
        assert_eq!(get("/after")["redirectFrom"], get("/r")["id"]);
    }
}

#[test]
fn files_http1() {
    files(http1());
}

#[test]
fn files_http2() {
    files(http2());
}
