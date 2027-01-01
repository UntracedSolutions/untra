//! `untra identity add|list|show|remove` и `--identity` у fetch, cdp, mcp. Каталог настроек — во временном каталоге.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) fn settings(home: &Path) -> PathBuf {
    if cfg!(windows) {
        home.join("appdata")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        home.join("xdg")
    }
    .join("untra")
}

pub(crate) fn untra(home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .env_remove("UNTRA_PROFILE")
        .env_remove("UNTRA_PROXY_PASSWORD")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("APPDATA", home.join("appdata"));
    c
}

pub(crate) fn run(home: &Path, args: &[&str]) -> (i32, String, String) {
    let o = untra(home).args(args).output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

/// Сервер, возвращающий заголовки запроса телом.
pub(crate) fn echo_server() -> u16 {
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
                let body = String::from_utf8_lossy(&data).to_lowercase();
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nSet-Cookie: sid=1; Max-Age=3600; Path=/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    port
}

#[test]
fn add_list_show_remove() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let (c, out, _) = run(h, &["identity", "list"]);
    assert_eq!(c, 0);
    assert!(out.starts_with("NAME"), "{out}");
    let (c, _, e) = run(h, &["identity", "add", "work", "--proxy", "http://bob:${WORK_PW}@127.0.0.1:3128", "--proxy-bypass", "a.test"]);
    assert_eq!(c, 0, "{e}");
    let rec = settings(h).join("identities/work.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&rec).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(settings(h).join("identities/work/session").is_dir());
    assert!(std::fs::read_to_string(&rec).unwrap().contains("${WORK_PW}"));
    let (c, _, e) = run(h, &["identity", "add", "work"]);
    assert_eq!(c, 1, "{e}");
    assert!(e.contains("already exists"), "{e}");

    let (c, out, _) = run(h, &["identity", "show", "work"]);
    assert_eq!(c, 0);
    assert!(out.contains("http://***@127.0.0.1:3128") && !out.contains("bob") && !out.contains("WORK_PW"), "{out}");
    let (_, out, _) = run(h, &["identity", "list"]);
    assert!(out.contains("work") && !out.contains("bob"), "{out}");
    let (_, out, _) = run(h, &["identity", "list", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v[0]["name"], "work");
    assert!(!out.contains("bob"));

    let (c, _, e) = run(h, &["identity", "remove", "work"]);
    assert_eq!(c, 0, "{e}");
    assert!(!rec.exists());
    assert!(settings(h).join("identities/work/session").is_dir(), "сессия без --delete-session остаётся");
    let (c, _, _) = run(h, &["identity", "show", "work"]);
    assert_eq!(c, 1);

    run(h, &["identity", "add", "two"]);
    let (c, _, e) = run(h, &["identity", "remove", "two", "--delete-session"]);
    assert_eq!(c, 0, "{e}");
    assert!(!settings(h).join("identities/two").exists());
}

#[test]
fn foreign_session_is_never_deleted() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let mine = home.path().join("mine");
    std::fs::create_dir(&mine).unwrap();
    let (c, _, e) = run(h, &["identity", "add", "x", "--session", mine.to_str().unwrap()]);
    assert_eq!(c, 0, "{e}");
    let (c, _, _) = run(h, &["identity", "remove", "x", "--delete-session"]);
    assert_eq!(c, 0);
    assert!(mine.is_dir());
}

#[test]
fn bad_names_and_plain_password_are_usage_errors() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    for bad in ["../x", "A", "-a", "a/b", ""] {
        let (c, _, _) = run(h, &["identity", "add", bad]);
        assert_eq!(c, 2, "{bad}");
        let (c, _, _) = run(h, &["identity", "show", bad]);
        assert_ne!(c, 0, "{bad}");
    }
    for pass in ["hunter2", "hunter2/x", "hunter2?x", "hunter2#x", "hunter2@x", "/hunter2", "${V}/hunter2"] {
        let (c, _, e) = run(h, &["identity", "add", "p", "--proxy", &format!("http://bob:{pass}@127.0.0.1:3128")]);
        assert_eq!(c, 2, "{pass}: {e}");
        assert!(e.contains("plain text") && !e.contains("hunter2"), "{pass}: {e}");
        assert!(!settings(h).join("identities/p.json").exists(), "{pass}");
    }
    // Переменная пароля обычного запуска к записи не относится: прокси без логина принимается.
    let o = untra(h).env("UNTRA_PROXY_PASSWORD", "x").args(["identity", "add", "nologin", "--proxy", "http://127.0.0.1:3128"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    // Запись, поправленная руками, пароль тоже не показывает.
    run(h, &["identity", "add", "hand", "--proxy", "http://bob:${V}@127.0.0.1:3128"]);
    let file = settings(h).join("identities/hand.json");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("${V}"), "{text}");
    std::fs::write(&file, text.replace("${V}", "hunter2/x")).unwrap();
    for args in [vec!["identity", "show", "hand"], vec!["identity", "list"]] {
        let (_, out, e) = run(h, &args);
        assert!(!out.contains("hunter2") && !e.contains("hunter2"), "{args:?}: {out}{e}");
    }
    let (c, _, _) = run(h, &["identity", "add", "q", "--proxy-bypass", "a"]);
    assert_eq!(c, 2);
}

#[test]
fn identity_conflicts_with_explicit_flags() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    run(h, &["identity", "add", "w"]);
    for cmd in [vec!["fetch", "http://127.0.0.1:9/"], vec!["cdp"], vec!["mcp"]] {
        for flag in [["--profile", "p.json"], ["--session", "s"], ["--proxy", "http://127.0.0.1:1"], ["--proxy-auth-file", "a"], ["--proxy-bypass", "x.test"]] {
            let mut a = cmd.clone();
            a.extend(["--identity", "w"]);
            a.extend(flag);
            let (c, _, e) = run(h, &a);
            assert_eq!(c, 2, "{a:?}: {e}");
            assert!(e.contains("cannot be combined"), "{a:?}: {e}");
        }
    }
    let (c, _, e) = run(h, &["fetch", "http://127.0.0.1:9/", "--identity", "nope"]);
    assert_eq!(c, 2);
    assert!(e.contains("does not exist"), "{e}");
}

#[test]
fn missing_proxy_variable_is_named() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    run(h, &["identity", "add", "w", "--proxy", "http://bob:${IDENT_TEST_UNSET_PW}@127.0.0.1:9"]);
    let (c, _, e) = run(h, &["fetch", "http://127.0.0.1:9/", "--identity", "w", "--allow-private", "--mode", "request"]);
    assert_eq!(c, 2);
    assert!(e.contains("IDENT_TEST_UNSET_PW"), "{e}");
}

#[test]
fn fetch_uses_language_and_session_of_the_identity() {
    let port = echo_server();
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let (c, _, e) = run(h, &["identity", "add", "de", "--lang", "de-DE,en-US", "--timezone", "Europe/Berlin"]);
    assert_eq!(c, 0, "{e}");
    let prof = std::fs::read_to_string(settings(h).join("identities/de/profile.json")).unwrap();
    assert!(prof.len() < 3072, "{prof}");
    let p = untra_profile::load(&prof).unwrap();
    assert_eq!(p.locale.timezone, "Europe/Berlin");
    assert_eq!(p.locale.languages[0], "de-DE");
    let (c, out, e) = run(h, &["fetch", &format!("http://127.0.0.1:{port}/"), "--identity", "de", "--allow-private", "--mode", "request"]);
    assert_eq!(c, 0, "{e}");
    assert!(out.contains("accept-language: de-de,de;q=0.9,en-us;q=0.8,en;q=0.7"), "{out}");
    let (c, _, e) = run(h, &["identity", "add", "bad", "--timezone", "Mars/Olympus"]);
    assert_eq!(c, 2, "{e}");
    assert!(!settings(h).join("identities/bad.json").exists());
}

#[test]
fn concurrent_add_leaves_one_intact_record() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    // Профиль по умолчанию создаётся заранее: гонка — только за имя.
    assert_eq!(run(h, &["identity", "add", "warm", "--lang", "de-DE"]).0, 0);
    let langs = ["de-DE", "fr-FR", "es-ES", "it-IT", "pt-BR", "nl-NL"];
    let results: Vec<(i32, String)> = std::thread::scope(|s| {
        let hs: Vec<_> = langs.iter().map(|l| s.spawn(move || { let (c, _, e) = run(h, &["identity", "add", "race", "--lang", l]); (c, e) })).collect();
        hs.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(results.iter().filter(|r| r.0 == 0).count(), 1, "{results:?}");
    for (c, e) in &results {
        assert!(*c == 0 || (*c == 1 && (e.contains("already exists") || e.contains("another process"))), "{c} {e}");
    }
    let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(settings(h).join("identities/race.json")).unwrap()).unwrap();
    let prof = untra_profile::load(&std::fs::read_to_string(settings(h).join("identities/race/profile.json")).unwrap()).unwrap();
    assert_eq!(prof.locale.languages[0], rec["lang"].as_str().unwrap());
}

#[test]
fn failed_add_leaves_nothing_and_can_be_repeated() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    assert_eq!(run(h, &["identity", "add", "warm"]).0, 0);
    let (c, _, _) = run(h, &["identity", "add", "bad", "--timezone", "Mars/Olympus"]);
    assert_eq!(c, 2);
    assert!(!settings(h).join("identities/bad").exists() && !settings(h).join("identities/bad.json").exists());
    assert_eq!(run(h, &["identity", "add", "bad", "--timezone", "Europe/Berlin"]).0, 0);
    // профиль: нет файла и неразбираемый — сразу ошибка
    let junk = h.join("junk.json");
    std::fs::write(&junk, "{}").unwrap();
    for p in [h.join("none.json"), junk] {
        let (c, _, _) = run(h, &["identity", "add", "p", "--profile", p.to_str().unwrap()]);
        assert_eq!(c, 2, "{p:?}");
    }
    assert!(!settings(h).join("identities/p.json").exists());
}

#[test]
fn windows_device_names_are_refused_everywhere() {
    let home = tempfile::tempdir().unwrap();
    for n in ["con", "prn", "aux", "nul", "com1", "com9", "lpt1", "lpt9"] {
        assert_eq!(run(home.path(), &["identity", "add", n]).0, 2, "{n}");
    }
}

#[cfg(unix)]
#[test]
fn directories_are_private_and_remove_can_be_repeated_after_failure() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    assert_eq!(run(h, &["identity", "add", "r"]).0, 0);
    for d in ["identities", "identities/r", "identities/r/session"] {
        assert_eq!(std::fs::metadata(settings(h).join(d)).unwrap().permissions().mode() & 0o777, 0o700, "{d}");
    }
    let sub = settings(h).join("identities/r/session/sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("f"), "x").unwrap();
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o500)).unwrap();
    let (c, _, _) = run(h, &["identity", "remove", "r", "--delete-session"]);
    let restricted = c != 0;
    if restricted {
        assert!(settings(h).join("identities/r.json").exists(), "запись остаётся после сбоя");
    }
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (c, _, e) = run(h, &["identity", "remove", "r", "--delete-session"]);
    assert!(c == 0 || !restricted, "{e}");
    assert!(!settings(h).join("identities/r.json").exists());
}

#[cfg(unix)]
#[test]
fn symlinked_identity_directory_is_not_followed() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    assert_eq!(run(h, &["identity", "add", "ln"]).0, 0);
    let outside = h.join("outside");
    std::fs::create_dir_all(outside.join("session")).unwrap();
    std::fs::write(outside.join("session/keep"), "x").unwrap();
    std::fs::write(outside.join("profile.json"), "x").unwrap();
    let own = settings(h).join("identities/ln");
    std::fs::remove_dir_all(&own).unwrap();
    std::os::unix::fs::symlink(&outside, &own).unwrap();
    let (c, _, e) = run(h, &["identity", "remove", "ln", "--delete-session"]);
    assert_eq!(c, 0, "{e}");
    assert!(outside.join("session/keep").exists() && outside.join("profile.json").exists());
    assert!(!settings(h).join("identities/ln.json").exists());
}

pub(crate) fn b64(s: &str) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in s.as_bytes().chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            out.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

#[test]
fn proxy_password_comes_from_the_variable_and_stays_out_of_errors() {
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let pport = proxy.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for conn in proxy.incoming() {
            let Ok(mut s) = conn else { continue };
            let mut data = Vec::new();
            let mut b = [0u8; 1024];
            while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut b) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => data.extend_from_slice(&b[..n]),
                }
            }
            let req = String::from_utf8_lossy(&data).to_lowercase();
            let authed = req.contains("proxy-authorization:");
            let _ = tx.send(req);
            if !authed {
                let _ = write!(s, "HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                continue;
            }
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 9\r\nConnection: close\r\n\r\nvia-proxy");
        }
    });
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let url = format!("http://bob:${{IDENT_TEST_PW}}@127.0.0.1:{pport}");
    assert_eq!(run(h, &["identity", "add", "px", "--proxy", &url]).0, 0);
    let o = untra(h)
        .args(["fetch", "http://ident.test/", "--identity", "px", "--allow-private", "--mode", "request"])
        .env("IDENT_TEST_PW", "p@ss")
        .env("UNTRA_PROXY_PASSWORD", "other")
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(out.contains("via-proxy"), "{out} {err}");
    let seen: String = rx.try_iter().collect::<Vec<_>>().join("\n");
    assert!(seen.contains(&format!("proxy-authorization: basic {}", b64("bob:p@ss").to_lowercase())), "{seen}");
    // недоступный прокси: пароля в ошибке нет
    let dead = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    assert_eq!(run(h, &["identity", "add", "dead", "--proxy", &format!("http://bob:${{IDENT_TEST_PW}}@127.0.0.1:{dead}")]).0, 0);
    let o = untra(h).args(["fetch", "http://ident.test/", "--identity", "dead", "--allow-private", "--mode", "request"]).env("IDENT_TEST_PW", "p@ss").output().unwrap();
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!err.contains("p@ss") && !err.contains("p%40ss"), "{err}");
}

#[test]
fn session_is_applied_by_fetch() {
    let port = echo_server();
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    assert_eq!(run(h, &["identity", "add", "s"]).0, 0);
    let sess = settings(h).join("identities/s/session");
    assert_eq!(std::fs::read_dir(&sess).unwrap().count(), 0);
    let (c, _, e) = run(h, &["fetch", &format!("http://127.0.0.1:{port}/"), "--identity", "s", "--allow-private", "--mode", "request"]);
    assert_eq!(c, 0, "{e}");
    assert!(std::fs::read_dir(&sess).unwrap().count() > 0, "сессия записи не использована");
}

fn bogus_env_profile(h: &Path) -> PathBuf {
    let p = h.join("bogus.json");
    std::fs::write(&p, "{}").unwrap();
    p
}

#[test]
fn cdp_and_mcp_use_the_identity_profile_not_untra_profile() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    let port = echo_server();
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    assert_eq!(run(h, &["identity", "add", "de", "--lang", "de-DE,en-US"]).0, 0);
    let bogus = bogus_env_profile(h);
    // cdp
    let mut child = untra(h)
        .args(["cdp", "--identity", "de", "--allow-private", "--port", "0"])
        .env("UNTRA_PROFILE", &bogus)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let (mut line, mut seen) = (String::new(), String::new());
    let ok = loop {
        line.clear();
        if err.read_line(&mut line).unwrap() == 0 {
            break false;
        }
        seen += &line;
        if line.starts_with("untra cdp: ws://") {
            break true;
        }
    };
    if !ok {
        let _ = child.wait();
        panic!("cdp не запустился с UNTRA_PROFILE и --identity: {seen}");
    }
    let addr = line.split_once("ws://").unwrap().1.split('/').next().unwrap();
    let cdp = crate::cdp::Cdp { child, port: addr.rsplit(':').next().unwrap().parse().unwrap(), _stderr: err };
    let mut s = crate::cdp::connect(&cdp);
    let (_, sid) = crate::cdp::open_page(&mut s, 1);
    crate::cdp::navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/"));
    let text = crate::cdp::eval(&mut s, 11, &sid, "document.body.textContent + '|' + navigator.languages").to_string();
    assert!(text.contains("accept-language: de-de,de;q=0.9,en-us;q=0.8,en;q=0.7"), "{text}");
    assert!(text.contains("|de-DE,en-US\""), "{text}");
    drop(cdp);
    // mcp: инструмент fetch идёт с языком профиля записи
    let mut child = untra(h)
        .args(["mcp", "--identity", "de", "--allow-private"])
        .env("UNTRA_PROFILE", &bogus)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;
    let call = format!(r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"fetch","arguments":{{"url":"http://127.0.0.1:{port}/"}}}}}}"#);
    writeln!(stdin, "{init}\n{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}}\n{call}").unwrap();
    let mut text = String::new();
    for _ in 0..2 {
        let mut l = String::new();
        out.read_line(&mut l).unwrap();
        text += &l;
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(text.to_lowercase().contains("accept-language: de-de,de;q=0.9,en-us;q=0.8,en;q=0.7"), "{text}");
}

/// Старые cookies связали бы две личности: оставшаяся сессия берётся только явным `--session`.
#[test]
fn leftover_session_is_not_reused_silently() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    assert_eq!(run(h, &["identity", "add", "w"]).0, 0);
    let session = settings(h).join("identities/w/session");
    std::fs::write(session.join("cookies.json"), "old").unwrap();
    let (c, _, e) = run(h, &["identity", "remove", "w"]);
    assert!(c == 0 && e.contains(session.to_str().unwrap()), "{e}");

    let (c, _, e) = run(h, &["identity", "add", "w", "--timezone", "Europe/Berlin"]);
    assert_eq!(c, 1, "{e}");
    assert!(e.contains(session.to_str().unwrap()) && e.contains("--session"), "{e}");
    assert!(!settings(h).join("identities/w.json").exists() && !settings(h).join("identities/w/profile.json").exists());
    assert_eq!(std::fs::read_to_string(session.join("cookies.json")).unwrap(), "old", "отказ ничего не удаляет");

    let (c, _, e) = run(h, &["identity", "add", "w", "--session", session.to_str().unwrap()]);
    assert_eq!(c, 0, "{e}");
    assert_eq!(run(h, &["identity", "remove", "w"]).0, 0);
    std::fs::remove_dir_all(&session).unwrap();
    let (c, _, e) = run(h, &["identity", "add", "w"]);
    assert_eq!(c, 0, "{e}");
    assert!(std::fs::read_dir(&session).unwrap().next().is_none());
}

const BAD_PROXIES: [&str; 12] = [
    "http://h.test:3128:bob:Zq7-pw",
    "http://bob:Zq7-pw%40h.test:3128",
    "http://h.test:1/bob:Zq7-pw",
    "socks5://h.test:3128:bob:Zq7-pw",
    "socks5://bob:Zq7-pw%40h.test:3128",
    "socks5://h.test:1/bob:Zq7-pw",
    "http://bob:Zq7-pw@h.test:3128:x",
    "http://bob:Zq7-pw@h.test:1/path",
    "socks5://bob:Zq9/p?w#x@h.test:1",
    "http://bob:Zq7\\ret@h.test:1",
    "http://bob:Zq7-pw@h.test:port",
    "bob:Zq7-pw@h.test:3128",
];

fn leaks(s: &str) -> bool {
    ["Zq7", "Zq9"].iter().any(|p| s.contains(p))
}

#[test]
fn malformed_proxy_is_refused_by_add_and_never_shown() {
    use std::process::Stdio;
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    for (i, bad) in BAD_PROXIES.iter().enumerate() {
        let (c, o, e) = run(h, &["identity", "add", "p", "--proxy", bad]);
        assert_eq!(c, 2, "{bad}: {e}");
        assert!(!leaks(&o) && !leaks(&e), "{bad}: {o}{e}");
        assert!(!settings(h).join("identities/p.json").exists(), "{bad}");
        // Запись, созданная раньше или исправленная руками: показ, список и запуск пароля не выдают.
        let name = format!("hand{i}");
        assert_eq!(run(h, &["identity", "add", &name]).0, 0);
        let file = settings(h).join(format!("identities/{name}.json"));
        let mut rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        rec["proxy"] = serde_json::Value::String((*bad).to_string());
        std::fs::write(&file, rec.to_string()).unwrap();
        for args in [vec!["identity", "show", &name], vec!["identity", "list"], vec!["identity", "list", "--json"]] {
            let (_, o, e) = run(h, &args);
            assert!(!leaks(&o) && !leaks(&e), "{args:?} {bad}: {o}{e}");
        }
        for mode in ["fetch", "mcp", "cdp"] {
            let mut c = untra(h);
            c.arg(mode);
            if mode == "fetch" {
                c.arg("http://127.0.0.1:1/");
            }
            let out = c.args(&["--identity", &name, "--port", "0"][..if mode == "cdp" { 4 } else { 2 }]).stdin(Stdio::null()).output().unwrap();
            let all = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(!out.status.success() && !leaks(&all), "{mode} {bad}: {all}");
        }
    }
}

#[test]
fn typo_in_add_arguments_does_not_print_the_value() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    for args in [
        vec!["identity", "add", "t", "--proxyy=http://bob:Zq7-pw@h.test:1", "x"],
        vec!["identity", "add", "t", "--proxy-passwd=Zq7-pw"],
        vec!["identity", "add", "t", "http://bob:Zq7-pw@h.test:1", "x"],
        vec!["identity", "add", "t", "--timezone", "UTC", "http://bob:Zq7-pw@h.test:1"],
    ] {
        let (c, o, e) = run(h, &args);
        assert_eq!(c, 2, "{args:?}: {e}");
        assert!(!leaks(&o) && !leaks(&e), "{args:?}: {o}{e}");
    }
    let (_, _, e) = run(h, &["identity", "add", "t", "--proxyy=1", "x"]);
    assert!(e.contains("--proxyy"), "{e}");
}

#[test]
fn remove_delete_session_refuses_while_a_process_holds_the_session() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    assert_eq!(run(h, &["identity", "add", "w", "--lang", "de-DE,en-US"]).0, 0);
    let rec = settings(h).join("identities/w.json");
    let session = settings(h).join("identities/w/session");
    // Живой процесс: mcp открывает клиент с сессией записи и держит `cookies.lock`, пока открыт stdin.
    let mut child = untra(h).args(["mcp", "--identity", "w"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    writeln!(
        stdin,
        "{}",
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}})
    )
    .unwrap();
    let mut line = String::new();
    assert!(out.read_line(&mut line).unwrap() > 0, "mcp не ответил");
    std::fs::write(session.join("cookies.json"), "keep").unwrap();

    let (c, _, e) = run(h, &["identity", "remove", "w", "--delete-session"]);
    assert_eq!(c, 1, "{e}");
    assert!(rec.exists() && session.join("cookies.json").exists(), "ни запись, ни сессия не удалены");
    assert!(settings(h).join("identities/w/profile.json").exists(), "и профиль тоже");
    // Отказ не мешает `add` того же имени вернуться к прежнему: запись на месте.
    assert_eq!(run(h, &["identity", "add", "w"]).0, 1);

    drop(stdin);
    let _ = child.wait();
    let (c, _, e) = run(h, &["identity", "remove", "w", "--delete-session"]);
    assert_eq!(c, 0, "{e}");
    assert!(!rec.exists() && !settings(h).join("identities/w").exists());
}

#[test]
fn damaged_record_can_be_removed() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    assert_eq!(run(h, &["identity", "add", "d", "--proxy", "http://bob:${V}@127.0.0.1:3128"]).0, 0);
    let rec = settings(h).join("identities/d.json");
    let session = settings(h).join("identities/d/session");
    std::fs::write(session.join("cookies.json"), "keep").unwrap();
    std::fs::write(&rec, "{ not json").unwrap();
    let (c, _, e) = run(h, &["identity", "remove", "d", "--delete-session"]);
    assert_eq!(c, 0, "{e}");
    assert!(e.contains("session"), "сообщает, что сессия не угадывалась: {e}");
    assert!(!rec.exists());
    assert!(session.join("cookies.json").exists(), "сессия по повреждённой записи не удаляется");
    // Пустая запись без пути сессии: то же.
    std::fs::write(&rec, "{}").unwrap();
    let (c, _, e) = run(h, &["identity", "remove", "d", "--delete-session"]);
    assert_eq!(c, 0, "{e}");
    assert!(session.join("cookies.json").exists());
    // Не читается совсем (каталог вместо файла) — ошибка, а не молчание.
    std::fs::create_dir(&rec).unwrap();
    let (c, _, _) = run(h, &["identity", "remove", "d"]);
    assert_ne!(c, 0);
}
