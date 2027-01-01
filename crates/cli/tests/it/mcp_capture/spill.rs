//! Каталог больших тел сервера: в нём чужие куки и ответы, после выхода его нет.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

fn untra(dir: &Path, engine: &str) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", "1").env_remove("UNTRA_PROFILE").current_dir(dir);
    c.args(["mcp", "--engine", engine, "--profile", PROFILE, "--allow-private"]).stdout(Stdio::null()).stderr(Stdio::null());
    c
}

fn names(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    all.sort();
    all
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !f() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Сервер MCP со своим временным каталогом `temp`; ответ — когда каталог сессии готов.
fn mcp(engine: &str, temp: &Path) -> (Child, PathBuf) {
    let seen = names(temp);
    let mut c = untra(temp, engine);
    let child = c.env("TMPDIR", temp).env("TMP", temp).env("TEMP", temp).stdin(Stdio::piped()).spawn().unwrap();
    let mut dir = PathBuf::new();
    until("каталог сессии", || {
        let new = names(temp).into_iter().find(|n| n.starts_with("untra-mcp-") && !seen.contains(n));
        dir = temp.join(new.unwrap_or_default());
        std::fs::metadata(dir.join(".lock")).is_ok_and(|m| m.len() > 0)
    });
    (child, dir)
}

/// Каталог убитого сервера убирает следующий, каталог живого соседа цел.
fn a_killed_server_leaves_nothing(engine: &str) {
    let temp = tempfile::tempdir().unwrap();
    let (mut killed, left) = mcp(engine, temp.path());
    std::fs::write(left.join("net-1-response.body"), "secret").unwrap();
    let (mut live, kept) = mcp(engine, temp.path());
    std::fs::write(kept.join("net-1-response.body"), "mine").unwrap();
    assert!(left.join("net-1-response.body").is_file(), "первый ещё жив");
    killed.kill().unwrap();
    killed.wait().unwrap();
    assert!(left.is_dir(), "убитый за собой не убирает");
    let (mut next, own) = mcp(engine, temp.path());
    until("остаток убран", || !left.exists());
    assert!(kept.join("net-1-response.body").is_file() && own.is_dir());
    for c in [&mut live, &mut next] {
        drop(c.stdin.take());
        c.wait().unwrap();
    }
    assert!(!kept.exists() && !own.exists());
}

#[test]
fn thread_a_killed_server_leaves_nothing() {
    a_killed_server_leaves_nothing("thread");
}

#[cfg(unix)]
#[test]
fn process_a_killed_server_leaves_nothing() {
    a_killed_server_leaves_nothing("process");
}

/// Обработчики SIGINT (2) и SIGTERM (15) уже стоят: они ставятся позже каталога.
#[cfg(target_os = "linux")]
fn catches_signals(pid: u32) -> bool {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let mask = status.lines().find_map(|l| l.strip_prefix("SigCgt:")).unwrap();
    let want = 1 << (2 - 1) | 1 << (15 - 1);
    u64::from_str_radix(mask.trim(), 16).unwrap() & want == want
}

/// SIGTERM и Ctrl-C: каталог убран до выхода.
#[cfg(target_os = "linux")]
fn a_signal_removes_the_directory(engine: &str) {
    for (sig, code) in [("-TERM", 143), ("-INT", 130)] {
        let temp = tempfile::tempdir().unwrap();
        let (mut c, own) = mcp(engine, temp.path());
        // `wait` закрыл бы stdin: сервер вышел бы по концу ввода, со своим кодом.
        let _stdin = c.stdin.take();
        std::fs::write(own.join("net-1-response.body"), "secret").unwrap();
        until("обработчики сигналов", || catches_signals(c.id()));
        assert!(Command::new("kill").args([sig, &c.id().to_string()]).status().unwrap().success());
        assert_eq!(c.wait().unwrap().code(), Some(code), "{sig}");
        assert!(!own.exists(), "{sig}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn thread_a_signal_removes_the_directory() {
    a_signal_removes_the_directory("thread");
}

#[cfg(target_os = "linux")]
#[test]
fn process_a_signal_removes_the_directory() {
    a_signal_removes_the_directory("process");
}
