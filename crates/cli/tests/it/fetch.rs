//! `untra fetch` против своего HTTPS-сервера (HTTP/2) на 127.0.0.1.

use crate::common;

use std::process::Command;

fn untra() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", "1");
    c
}

#[test]
fn fetch_https_h2_body_to_stdout() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let tls = common::tls();
    let addr = rt.block_on(common::https_server(tls.acceptor));
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    std::fs::write(&ca, &tls.ca_pem).unwrap();
    let profile = dir.path().join("profile.json");
    std::fs::write(&profile, common::PROFILE).unwrap();
    let url = format!("https://target.test:{}/echo", addr.port());
    let out = untra()
        .args(["fetch", &url, "--mode", "request", "--profile"])
        .arg(&profile)
        .arg("--ca-file")
        .arg(&ca)
        .args([
            "--resolve",
            &format!("target.test:{}:127.0.0.1", addr.port()),
            "--allow-private",
            "--headers",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stdout.starts_with("version: HTTP/2.0\nmethod: GET\npath: /echo\n"), "{stdout}");
    assert!(stdout.contains("h: priority: u=0, i\n"), "{stdout}");
    // профиль без `screen.refresh_rate` даёт одно предупреждение раньше строки статуса
    let stderr = stderr.strip_prefix("untra: warning:").map_or(&*stderr, |r| r.split_once('\n').map_or(r, |x| x.1));
    assert!(stderr.starts_with("HTTP/2.0 200\n"), "{stderr}");
    assert!(stderr.contains("content-type: text/plain\n"), "{stderr}");

    // -o пишет тело в файл, stdout пуст.
    let file = dir.path().join("body.txt");
    let out = untra()
        .args(["fetch", &url, "--mode", "request", "--profile"])
        .arg(&profile)
        .arg("--ca-file")
        .arg(&ca)
        .args(["--resolve", &format!("target.test:{}:127.0.0.1", addr.port())])
        .arg("--allow-private")
        .arg("-o")
        .arg(&file)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
    assert!(std::fs::read_to_string(&file).unwrap().starts_with("version: HTTP/2.0\n"));
}

#[test]
fn fetch_refuses_private_without_flag_and_uses_default_profile() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile.json");
    std::fs::write(&profile, common::PROFILE).unwrap();
    let out = untra()
        .args(["fetch", "http://127.0.0.1:8099/", "--mode", "request", "--profile"])
        .arg(&profile)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("private address blocked"));
    // Без --profile — профиль по умолчанию (во временном каталоге настроек); частный адрес всё так же отказ.
    let out = untra()
        .args(["fetch", "http://127.0.0.1:8099/", "--mode", "request"])
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("APPDATA", dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("private address blocked"));
}

#[test]
fn fetch_json_reports_metadata_and_errors() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let tls = common::tls();
    let addr = rt.block_on(common::https_server(tls.acceptor));
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    std::fs::write(&ca, &tls.ca_pem).unwrap();
    let profile = dir.path().join("profile.json");
    std::fs::write(&profile, common::PROFILE).unwrap();
    let url = format!("https://target.test:{}/echo", addr.port());
    let out = untra()
        .args(["fetch", &url, "--mode", "request", "--json", "--profile"])
        .arg(&profile)
        .arg("--ca-file")
        .arg(&ca)
        .args(["--resolve", &format!("target.test:{}:127.0.0.1", addr.port()), "--allow-private"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["status"], 200);
    assert!(v["body"].as_str().unwrap().starts_with("version: HTTP/2.0\n"));
    assert!(v["headers"].as_array().unwrap().iter().any(|h| h[0] == "content-type"));

    // Ошибка — JSON с `error` и код 1.
    let out = untra()
        .args(["fetch", "http://127.0.0.1:8099/", "--mode", "request", "--json", "--profile"])
        .arg(&profile)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["error"].as_str().unwrap().contains("private address blocked"));
}
