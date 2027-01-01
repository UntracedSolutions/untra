//! Справка, единые ключи сроков и часового пояса, прежние имена и `--version` (№109, этап 3).

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::Path,
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");

fn untra(home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.current_dir(home)
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .env_remove("UNTRA_PROFILE")
        .env_remove("UNTRA_PROXY_PASSWORD")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("APPDATA", home.join("appdata"));
    c
}

fn run(home: &Path, args: &[&str]) -> Output {
    untra(home).args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn ok(home: &Path, args: &[&str]) -> String {
    let o = run(home, args);
    assert!(o.status.success(), "{args:?}: {}", text(&o.stderr));
    text(&o.stdout)
}

/// Answers `delay` after the request; the request heads are recorded.
fn server(delay: Duration) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                seen.lock().unwrap().push(text(&buf));
                std::thread::sleep(delay);
                let body = "<!doctype html><title>T</title><body>ok";
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    (addr, requests)
}

#[test]
fn short_help_command_help_and_full_help() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let short = ok(d, &["--help"]);
    assert!(short.lines().count() <= 18, "{short}");
    assert_eq!(ok(d, &["help"]), short);
    let all = ok(d, &["--help-all"]);
    for cmd in ["fetch", "mcp", "cdp", "run", "profile", "identity", "features"] {
        assert!(short.contains(cmd) || cmd == "features", "{cmd}: {short}");
        let help = ok(d, &[cmd, "--help"]);
        assert!(help.starts_with(&format!("usage: untra {cmd}")), "{cmd}: {help}");
        assert_eq!(ok(d, &["help", cmd]), help, "{cmd}");
        // `features` is listed among the developer commands.
        let section = help.split("\ncommon options:").next().unwrap().trim_end();
        assert!(cmd == "features" || all.contains(section), "{cmd}");
    }
    for cmd in [&["profile", "new"][..], &["identity", "add"]] {
        assert!(ok(d, &[cmd, &["--help"]].concat()).starts_with(&format!("usage: untra {}", cmd[0])));
    }
    // The proxy keys are described once.
    assert_eq!(all.matches("--proxy-bypass       bypass rules").count(), 1, "{all}");
    for developer in ["features", "--stats", "--stress-gc", "--unimplemented", "--virtual-time"] {
        assert!(all.contains(developer), "{developer}");
        assert!(!short.contains(developer) && !ok(d, &["run", "--help"]).contains(developer), "{developer}");
    }
    for old in ["--mode", "--timeout-ms", "--connect-timeout-ms", "--tz "] {
        assert!(!all.contains(old), "{old}: {all}");
    }
    let o = run(d, &["help", "bogus"]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o.stderr));
}

#[test]
fn help_for_nested_commands() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    for (nested, command) in [("profile new", "profile"), ("identity add", "identity")] {
        let mut args = vec!["help"];
        args.extend(nested.split(' '));
        assert_eq!(ok(home, &args), ok(home, &[command, "--help"]), "{nested}");
    }
    assert_eq!(ok(home, &["help", "help"]), ok(home, &["help"]));
    for args in [&["help", "engine"][..], &["help", "fetch", "extra"]] {
        let out = run(home, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let err = text(&out.stderr);
        assert!(!err.contains(&format!("did you mean '{}'", args[1..].join(" "))), "{err}");
    }
}

#[test]
fn time_limits_in_seconds_and_milliseconds() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let (addr, _) = server(Duration::from_millis(1500));
    let url = format!("http://{addr}/");
    let fetch = ["fetch", url.as_str(), "--no-js", "--allow-private", "--profile", PROFILE];
    let load = ["run", url.as_str(), "--allow-private", "--profile", PROFILE];
    for command in [&fetch[..], &load] {
        // Longer than the answer: a bare number is seconds, under the former name milliseconds.
        for limit in [["--timeout", "20"], ["--timeout", "20s"], ["--timeout", "20000ms"], ["--timeout-ms", "20000"]] {
            ok(d, &[command, &limit[..], &["--connect-timeout", "20"]].concat());
        }
        for limit in [["--timeout", "100ms"], ["--timeout", "0.1"], ["--timeout", "0.1s"], ["--timeout-ms", "100"]] {
            let o = run(d, &[command, &limit[..]].concat());
            assert_eq!(o.status.code(), Some(1), "{limit:?}: {}", text(&o.stderr));
        }
        ok(d, &[command, &["--connect-timeout-ms", "20000"]].concat());
        for flag in ["--timeout", "--connect-timeout", "--timeout-ms", "--connect-timeout-ms"] {
            for bad in ["0", "0ms", "-1", "1e19", "99999999999999999999", "inf", "nan", "", "s", "5m", "1 s", "abc"] {
                let o = run(d, &[command, &[flag, bad]].concat());
                assert_eq!(o.status.code(), Some(2), "{flag} {bad:?}: {}", text(&o.stderr));
                assert!(text(&o.stderr).contains(flag), "{flag} {bad:?}: {}", text(&o.stderr));
            }
        }
    }
}

#[test]
fn former_time_zone_name_still_works() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    for (flag, file) in [("--timezone", "a.json"), ("--tz", "b.json")] {
        ok(d, &["profile", "new", "--seed", "1", flag, "Asia/Tokyo", "-o", file]);
        assert!(std::fs::read_to_string(d.join(file)).unwrap().contains("Asia/Tokyo"), "{flag}");
    }
    for (flag, name) in [("--timezone", "a"), ("--tz", "b")] {
        ok(d, &["identity", "add", name, "--profile", PROFILE, flag, "Asia/Tokyo"]);
        assert!(ok(d, &["identity", "show", name]).contains("Asia/Tokyo"), "{flag}");
    }
}

/// `untra 0.1.0 (abcdef123)`: the number and the hash, if the build had git.
#[test]
fn version_has_the_number_and_the_build_hash() {
    let dir = tempfile::tempdir().unwrap();
    let version = ok(dir.path(), &["--version"]);
    let rest = version.trim_end().strip_prefix("untra 0.1.0").unwrap_or_else(|| panic!("{version}"));
    let in_repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.git").exists();
    assert_eq!(!rest.is_empty(), in_repository, "{version}");
    if let Some(hash) = rest.strip_prefix(" (").and_then(|r| r.strip_suffix(')')) {
        let hash = hash.strip_suffix("-dirty").unwrap_or(hash);
        assert!(hash.len() >= 9 && hash.bytes().all(|b| b.is_ascii_hexdigit()), "{version}");
    } else {
        assert!(rest.is_empty(), "{version}");
    }
}

/// The number and the hash of Untra reach neither the page, nor the network, nor CDP.
#[test]
fn version_is_not_seen_by_sites_and_cdp_clients() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let version = ok(d, &["--version"]);
    let mut secrets = vec![env!("CARGO_PKG_VERSION").to_string()];
    secrets.extend(version.split_once('(').map(|(_, h)| h.trim_end().trim_end_matches(')').trim_end_matches("-dirty").to_string()));
    let (addr, requests) = server(Duration::ZERO);
    let seen_by_page = ok(
        d,
        &["fetch", &format!("http://{addr}/"), "--allow-private", "--profile", PROFILE, "--eval",
            "(async () => JSON.stringify([navigator.userAgent, navigator.appVersion, navigator.userAgentData.toJSON(), \
             await navigator.userAgentData.getHighEntropyValues(['fullVersionList', 'uaFullVersion']), document.documentElement.outerHTML]))()"],
    );
    assert!(seen_by_page.contains("Chrome/"), "{seen_by_page}");

    let mut cdp = untra(d)
        .args(["cdp", "--port", "0", "--profile", PROFILE, "--ready-file", "ready.json"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = BufReader::new(cdp.stderr.take().unwrap());
    std::thread::spawn(move || stderr.lines().map_while(Result::ok).for_each(drop));
    let deadline = Instant::now() + Duration::from_secs(60);
    let ready: serde_json::Value = loop {
        if let Some(v) = std::fs::read(d.join("ready.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
            break v;
        }
        assert!(Instant::now() < deadline, "cdp did not start");
        std::thread::sleep(Duration::from_millis(20));
    };
    let port = u16::try_from(ready["port"].as_u64().unwrap()).unwrap();
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(s, "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").unwrap();
    let mut answer = Vec::new();
    let mut chunk = [0u8; 1024];
    while !text(&answer).contains("webSocketDebuggerUrl") || !text(&answer).trim_end().ends_with('}') {
        let n = s.read(&mut chunk).unwrap();
        assert!(n > 0, "{}", text(&answer));
        answer.extend_from_slice(&chunk[..n]);
    }
    cdp.kill().unwrap();
    cdp.wait().unwrap();

    let network = requests.lock().unwrap().join("\n");
    assert!(network.to_ascii_lowercase().contains("user-agent:"), "{network}");
    for seen in [seen_by_page, network, text(&answer)] {
        for secret in &secrets {
            assert!(!seen.contains(secret.as_str()), "{secret}: {seen}");
        }
    }
}
