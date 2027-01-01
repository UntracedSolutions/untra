//! Профиль по умолчанию: `fetch`, `run <url>`, `mcp`, `cdp` без `--profile` на чистом каталоге настроек.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
                let body = "<!DOCTYPE html><title>default</title><body>hello-default";
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    port
}

/// Окружение дочернего процесса с каталогом настроек внутри `home`; путь файла по умолчанию.
fn envs(home: &Path) -> (Vec<(&'static str, PathBuf)>, PathBuf) {
    let e = vec![("HOME", home.to_path_buf()), ("XDG_CONFIG_HOME", home.join("xdg")), ("APPDATA", home.join("appdata"))];
    let file = if cfg!(windows) {
        home.join("appdata")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        home.join("xdg")
    }
    .join("untra/profile.json");
    (e, file)
}

fn untra(home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .env_remove("UNTRA_PROFILE");
    for (k, v) in envs(home).0 {
        c.env(k, v);
    }
    c
}

fn fetch(home: &Path, port: u16) -> std::process::Output {
    untra(home).args(["fetch", &format!("http://127.0.0.1:{port}/"), "--allow-private", "--mode", "request"]).output().unwrap()
}

fn run_url(home: &Path, port: u16) -> std::process::Output {
    untra(home).args(["run", &format!("http://127.0.0.1:{port}/"), "--allow-private", "--idle-ms", "100"]).output().unwrap()
}

fn mcp_init(home: &Path) -> serde_json::Value {
    let e: Vec<(&str, String)> = envs(home).0.into_iter().map(|(k, v)| (k, v.display().to_string())).collect();
    let e: Vec<(&str, &str)> = e.iter().map(|(k, v)| (*k, v.as_str())).collect();
    crate::mcp::session_env(&[], vec![], &e).remove(0)
}

fn cdp_version(home: &Path) -> String {
    let mut child = untra(home)
        .args(["cdp", "--allow-private", "--port", "0"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    let mut seen = String::new();
    let res = loop {
        line.clear();
        if err.read_line(&mut line).unwrap() == 0 {
            break Err(seen);
        }
        seen += &line;
        if line.starts_with("untra cdp: ws://") {
            break Ok(line.clone());
        }
    };
    let out = res.map(|line| {
        let port: u16 = line.split_once("ws://").unwrap().1.split('/').next().unwrap().rsplit(':').next().unwrap().parse().unwrap();
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
        write!(s, "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").unwrap();
        let mut o = String::new();
        s.read_to_string(&mut o).unwrap();
        o
    });
    let _ = child.kill();
    let _ = child.wait();
    out.unwrap_or_else(|seen| panic!("cdp не запустился: {seen}"))
}

#[test]
fn all_four_modes_start_without_profile_and_share_one_file() {
    let port = server();
    let mut prev: Option<Vec<u8>> = None;
    for step in 0..4 {
        let home = tempfile::tempdir().unwrap();
        let file = envs(home.path()).1;
        assert!(!file.exists());
        match step {
            0 => {
                let o = fetch(home.path(), port);
                assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
                assert!(String::from_utf8_lossy(&o.stdout).contains("hello-default"));
                assert!(String::from_utf8_lossy(&o.stderr).contains("created default profile"));
            }
            1 => {
                let o = run_url(home.path(), port);
                assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            }
            2 => {
                let r = mcp_init(home.path());
                assert!(r["result"]["serverInfo"].is_object(), "{r}");
            }
            _ => assert!(cdp_version(home.path()).contains("\"Browser\": \"Chrome/"), "version"),
        }
        let bytes = std::fs::read(&file).unwrap_or_else(|e| panic!("шаг {step}: файл по умолчанию не создан: {e}"));
        assert!(!bytes.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(bytes.len() < 3072 && bytes.iter().filter(|b| **b == b'\n').count() < 100, "короткий файл: {} байт", bytes.len());
        // второй запуск (другим режимом) берёт тот же файл и не меняет его
        let o = fetch(home.path(), port);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert!(!String::from_utf8_lossy(&o.stderr).contains("created default profile"));
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        let o = run_url(home.path(), port);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        // у каждого чистого каталога своё зерно
        if let Some(p) = prev.replace(bytes.clone()) {
            assert_ne!(p, bytes, "зерно должно браться у ОС при создании");
        }
    }
}

#[test]
fn explicit_profile_does_not_create_default() {
    let port = server();
    let home = tempfile::tempdir().unwrap();
    let profile = home.path().join("explicit.json");
    std::fs::write(&profile, include_str!("../../../profile/examples/windows-x64-chrome157.json")).unwrap();
    let o = untra(home.path())
        .args(["fetch", &format!("http://127.0.0.1:{port}/"), "--allow-private", "--profile"])
        .arg(&profile)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(!envs(home.path()).1.exists());
    assert!(!envs(home.path()).1.parent().unwrap().exists());
}

/// Полный файл, созданный прежней версией, читается и не переписывается в короткий.
#[test]
fn full_default_file_is_used_and_not_rewritten() {
    let port = server();
    let home = tempfile::tempdir().unwrap();
    let file = envs(home.path()).1;
    let full = include_str!("../../../profile/examples/windows-x64-chrome157.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, full).unwrap();
    let o = fetch(home.path(), port);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), full);
}

#[test]
fn corrupt_default_file_is_an_error_with_path() {
    let port = server();
    let home = tempfile::tempdir().unwrap();
    let file = envs(home.path()).1;
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{ not json").unwrap();
    // коды те же, что при явном --profile: fetch — 1 (ошибка запроса), run — 2 (ошибка запуска)
    for (o, code) in [(fetch(home.path(), port), 1), (run_url(home.path(), port), 2)] {
        assert_eq!(o.status.code(), Some(code), "{}", String::from_utf8_lossy(&o.stderr));
        assert!(String::from_utf8_lossy(&o.stderr).contains(&file.display().to_string()), "{}", String::from_utf8_lossy(&o.stderr));
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ not json");
}
