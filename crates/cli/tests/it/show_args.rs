//! `--show` в разборе аргументов (ADR 141): где принят, где отказ с кодом 2.

use std::{
    net::TcpListener,
    path::Path,
    process::{Command, Output, Stdio},
};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");

/// `dump` — `UNTRA_SHOW_DUMP` дочернего процесса.
fn run(home: &Path, dump: Option<&str>, args: &[&str]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.current_dir(home)
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .env_remove("UNTRA_PROFILE")
        .env_remove("UNTRA_PROXY_PASSWORD")
        .env_remove("UNTRA_SHOW_DUMP")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("APPDATA", home.join("appdata"))
        .stdin(Stdio::null());
    if let Some(d) = dump {
        c.env("UNTRA_SHOW_DUMP", d);
    }
    c.args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Код 2, пустой stdout; возвращает stderr.
fn refused(o: &Output, what: &str) -> String {
    let err = text(&o.stderr);
    assert_eq!(o.status.code(), Some(2), "{what}: {err}");
    assert!(o.stdout.is_empty(), "{what}: {}", text(&o.stdout));
    err
}

#[test]
fn every_command_with_a_page_takes_show() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join("p.html"), "<!doctype html><title>T</title><p>hello</p>").unwrap();
    let dump = Some("shots");
    let page: [&[&str]; 4] = [
        &["p.html", "--profile", PROFILE, "--dump", "text"],
        &["--dump", "text", "p.html", "--profile", PROFILE],
        &["fetch", "p.html", "--profile", PROFILE, "--headers", "--dump", "text"],
        &["run", "p.html", "--profile", PROFILE, "--eval", "document.title"],
    ];
    for args in page {
        let plain = run(d, dump, args);
        assert!(plain.status.success(), "{args:?}: {}", text(&plain.stderr));
        let with = run(d, dump, &[args, &["--show"]].concat());
        assert!(with.status.success(), "{args:?}: {}", text(&with.stderr));
        assert_eq!(text(&with.stdout), text(&plain.stdout), "{args:?}");
    }
    // Ключ первым словом — цель `fetch` за ним: значения он не берёт.
    let first = run(d, dump, &["--show", "p.html", "--profile", PROFILE, "--dump", "text"]);
    assert!(first.status.success() && text(&first.stdout).contains("hello"), "{}", text(&first.stderr));

    // Серверы ждут клиента: ключ принят, если дело дошло до чтения профиля.
    for args in [&["mcp", "--show", "--profile", "absent.json"][..], &["cdp", "--show", "--port", "0", "--profile", "absent.json"]] {
        let o = run(d, dump, args);
        assert_eq!(o.status.code(), Some(1), "{args:?}: {}", text(&o.stderr));
        assert!(text(&o.stderr).contains("absent.json"), "{args:?}: {}", text(&o.stderr));
    }
}

#[cfg(not(windows))]
#[test]
fn without_a_window_show_is_refused_before_the_profile_and_the_network() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let runs: [&[&str]; 5] = [
        &[&url, "--allow-private", "--show"],
        &["fetch", &url, "--allow-private", "--show"],
        &["run", &url, "--allow-private", "--show"],
        &["mcp", "--show"],
        &["cdp", "--show", "--port", "0"],
    ];
    for args in runs {
        // Пустое значение переменной — как её отсутствие.
        for dump in [None, Some("")] {
            let err = refused(&run(d, dump, args), &format!("{args:?} {dump:?}"));
            assert_eq!(err.lines().count(), 1, "{args:?}: {err}");
            assert!(err.contains("--show") && err.contains("Windows only"), "{args:?}: {err}");
        }
    }
    assert!(listener.accept().is_err(), "a request was sent");
    assert_eq!(std::fs::read_dir(d).unwrap().count(), 0, "the default profile was created");
}

#[cfg(unix)]
#[test]
fn show_with_the_engine_process_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    for cmd in ["mcp", "cdp"] {
        for args in [[cmd, "--show", "--engine", "process"], [cmd, "--engine", "process", "--show"]] {
            let err = refused(&run(dir.path(), Some("shots"), &args), &format!("{args:?}"));
            assert_eq!(err.lines().count(), 1, "{args:?}: {err}");
            assert!(err.contains("--show") && err.contains("--engine thread"), "{args:?}: {err}");
        }
    }
}

#[test]
fn fetch_without_a_page_does_not_take_show() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join("p.html"), "<p>x").unwrap();
    std::fs::write(d.join("list"), "http://127.0.0.1:1/\n").unwrap();
    let modes: [&[&str]; 6] = [
        &["p.html", "--no-js"],
        &["p.html", "--mode", "request"],
        &["p.html", "--dump", "original"],
        &["p.html", "--headers"],
        &["p.html", "--headers", "--json"],
        &["--file", "list"],
    ];
    for mode in modes {
        let args = [&["fetch", "--profile", PROFILE, "--show"], mode].concat();
        let err = refused(&run(d, Some("shots"), &args), &format!("{mode:?}"));
        assert!(err.contains("--show") && err.contains(if mode[0] == "--file" { "--file" } else { "needs a page" }), "{mode:?}: {err}");
    }
}

#[test]
fn the_help_and_the_client_config_name_show() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    for args in [&["--help"][..], &["--help-all"], &["fetch", "--help"], &["run", "--help"], &["mcp", "--help"], &["cdp", "--help"]] {
        assert!(text(&run(d, None, args).stdout).contains("--show"), "{args:?}");
    }
    let config = run(d, Some("shots"), &["mcp", "--show", "--allow-private", "--print-config"]);
    assert!(config.status.success(), "{}", text(&config.stderr));
    let config: serde_json::Value = serde_json::from_slice(&config.stdout).unwrap();
    assert_eq!(config["mcpServers"]["untra"]["args"], serde_json::json!(["mcp", "--show", "--allow-private"]));
}
