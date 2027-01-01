//! `--timezone`, `--lang`, `--geo` на один запуск: страница и сервер видят значения флагов, файл профиля прежний.
//! Координаты страница не читает: у них проверяется профиль, который пишут `profile new` и `identity add`.

use crate::identity::{echo_server, run, settings, untra};
use serde_json::Value;

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
/// Пояс и языки, каких в профиле нет; `kk` в ответе сервера — `Accept-Language`.
const FLAGS: [&str; 4] = ["--timezone", "Asia/Almaty", "--lang", "kk-KZ,ru"];
const SEEN: &str = "[Intl.DateTimeFormat().resolvedOptions().timeZone, navigator.language, navigator.languages.join()].join('|')";
const WANT: &str = "Asia/Almaty|kk-KZ|kk-KZ,ru";
const ACCEPT: &str = "accept-language: kk-kz,kk;q=0.9,ru;q=0.8";

#[test]
fn run_and_fetch_show_the_flags_to_the_page_and_the_server() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let page = h.join("p.html");
    std::fs::write(&page, "<!DOCTYPE html><title>t</title>").unwrap();
    let copy = h.join("profile.json");
    std::fs::copy(PROFILE, &copy).unwrap();
    let before = std::fs::read(&copy).unwrap();
    let (page, copy) = (page.to_str().unwrap(), copy.to_str().unwrap());

    let plain = run(h, &["run", page, "--profile", copy, "--eval", SEEN]);
    assert!(plain.0 == 0 && !plain.1.contains("Almaty") && !plain.1.contains("kk"), "{plain:?}");
    let (c, out, e) = run(h, &[&["run", page, "--profile", copy, "--eval", SEEN], &FLAGS[..]].concat());
    assert!(c == 0 && out.contains(WANT), "{out} {e}");
    let (c, out, e) = run(h, &[&["fetch", page, "--profile", copy, "--eval", SEEN], &FLAGS[..]].concat());
    assert!(c == 0 && out.contains(WANT), "{out} {e}");
    let url = format!("http://127.0.0.1:{}/", echo_server());
    for mode in ["request", "page"] {
        let (c, out, e) = run(h, &[&["fetch", &url, "--profile", copy, "--allow-private", "--mode", mode], &FLAGS[..]].concat());
        assert!(c == 0 && out.contains(ACCEPT), "{mode}: {out} {e}");
    }
    assert_eq!(std::fs::read(copy).unwrap(), before);
}

/// Без `--profile` флаг `run` действует на профиль по умолчанию, а не пропадает.
#[test]
fn run_without_a_profile_uses_the_default_one() {
    let home = tempfile::tempdir().unwrap();
    let page = home.path().join("p.html");
    std::fs::write(&page, "<!DOCTYPE html>").unwrap();
    let (c, out, e) = run(home.path(), &[&["run", page.to_str().unwrap(), "--eval", SEEN], &FLAGS[..]].concat());
    assert!(c == 0 && out.contains(WANT), "{out} {e}");
}

/// Флаг сильнее записи identity, запись не меняется.
#[test]
fn a_flag_is_over_the_identity() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let (c, _, e) = run(h, &["identity", "add", "de", "--lang", "de-DE", "--timezone", "Europe/Berlin"]);
    assert_eq!(c, 0, "{e}");
    let file = settings(h).join("identities/de/profile.json");
    let before = std::fs::read(&file).unwrap();
    let page = h.join("p.html");
    std::fs::write(&page, "<!DOCTYPE html>").unwrap();
    let (c, out, e) = run(h, &["fetch", page.to_str().unwrap(), "--identity", "de", "--timezone", "Asia/Almaty", "--eval", SEEN]);
    assert!(c == 0 && out.contains("Asia/Almaty|de-DE|de-DE"), "{out} {e}");
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

/// Процесс движка получает профиль с теми же значениями, что и сеть.
#[test]
fn cdp_pages_have_the_values_in_both_engines() {
    let port = echo_server();
    for engine in if cfg!(unix) { &["thread", "process"][..] } else { &["thread"] } {
        let cdp = crate::cdp::start_args(PROFILE, engine, &FLAGS, &[]);
        let mut s = crate::cdp::connect(&cdp);
        let (_, sid) = crate::cdp::open_page(&mut s, 1);
        crate::cdp::navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/"));
        let text = crate::cdp::eval(&mut s, 11, &sid, &format!("{SEEN} + document.body.textContent")).to_string();
        assert!(text.contains(WANT) && text.contains(ACCEPT), "{engine}: {text}");
    }
}

/// Инструмент `fetch` идёт с языком флага.
#[test]
fn mcp_requests_have_the_language() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let home = tempfile::tempdir().unwrap();
    let mut child = untra(home.path())
        .args(["mcp", "--profile", PROFILE, "--allow-private"])
        .args(FLAGS)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;
    let call = format!(r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"fetch","arguments":{{"url":"http://127.0.0.1:{}/"}}}}}}"#, echo_server());
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{init}\n{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}}\n{call}").unwrap();
    let text: String = BufReader::new(child.stdout.take().unwrap()).lines().take(2).map(Result::unwrap).collect();
    let _ = child.kill();
    let _ = child.wait();
    assert!(text.to_lowercase().contains(ACCEPT), "{text}");
}

#[test]
fn a_wrong_value_is_exit_2_everywhere_and_names_the_flag() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let page = h.join("p.html");
    std::fs::write(&page, "<!DOCTYPE html>").unwrap();
    let page = page.to_str().unwrap();
    let commands: [&[&str]; 7] = [
        &["run", page, "--profile", PROFILE],
        &["fetch", page, "--profile", PROFILE],
        &["mcp", "--profile", PROFILE],
        &["mcp", "--print-config"],
        &["cdp", "--profile", PROFILE, "--port", "0"],
        &["identity", "add", "x", "--profile", PROFILE],
        &["profile", "new", "--seed", "1"],
    ];
    for command in commands {
        for (flag, value) in [("--geo", "91,0"), ("--geo", "auto"), ("--timezone", "Mars/Olympus"), ("--lang", "ru_RU")] {
            let (c, out, e) = run(h, &[command, &[flag, value]].concat());
            assert_eq!(c, 2, "{command:?} {flag} {value}: {out} {e}");
            assert!(e.contains(flag), "{command:?} {flag} {value}: {e}");
        }
        let (_, _, e) = run(h, &[command, &["--geo", "auto"]].concat());
        assert!(e.contains("there is no auto mode yet"), "{command:?}: {e}");
    }
    assert!(!settings(h).join("identities/x.json").exists());
}

/// Точность без третьего числа — 150 м, и об этом сказано; с ним — молча.
#[test]
fn coordinates_are_written_by_new_and_identity() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let file = h.join("p.json");
    let text = file.to_str().unwrap();
    let place = |path: &std::path::Path| untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap().geolocation.map(|g| (g.latitude, g.longitude, g.accuracy));

    let (c, _, e) = run(h, &["profile", "new", "--seed", "1", "-o", text]);
    assert!(c == 0 && place(&file).is_none(), "{e}");
    std::fs::remove_file(&file).unwrap();
    let (c, _, e) = run(h, &["profile", "new", "--seed", "1", "--geo", "-33.86,151.2", "-o", text]);
    assert!(c == 0 && e.contains("--geo: no accuracy given, 150 m is used"), "{e}");
    assert_eq!(place(&file), Some((-33.86, 151.2, 150.0)));

    let (c, _, e) = run(h, &["identity", "add", "b", "--profile", text, "--geo", "52.52,13.405,30"]);
    assert!(c == 0 && !e.contains("accuracy"), "{e}");
    assert_eq!(place(&settings(h).join("identities/b/profile.json")), Some((52.52, 13.405, 30.0)));
    assert!(run(h, &["identity", "show", "b"]).1.contains("52.52,13.405,30"));
}

#[test]
fn print_config_keeps_the_flags() {
    let home = tempfile::tempdir().unwrap();
    let (c, out, e) = run(home.path(), &[&["mcp", "--print-config", "--geo", "52.52,13.405,30"], &FLAGS[..]].concat());
    assert_eq!(c, 0, "{e}");
    let v: Value = serde_json::from_str(&out).unwrap();
    let args: Vec<&str> = v["mcpServers"]["untra"]["args"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(args, [&["mcp", "--geo", "52.52,13.405,30"], &FLAGS[..]].concat());
}
