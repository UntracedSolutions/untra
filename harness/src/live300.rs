//! Проверки скриптов `harness/live300/` на готовых входных данных: без сети и без Chrome (вместо бинарников — сценарии).

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("untra-live300-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn script(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Версия Chrome, с которой разрешено сравнивать (`versions.toml`).
fn chrome_version() -> String {
    let versions: toml::Table = fs::read_to_string(crate::root().join("versions.toml")).unwrap().parse().unwrap();
    versions["chrome"]["version"].as_str().unwrap().to_owned()
}

#[test]
fn compare_columns() {
    let dir = tmp("compare");
    let untra = |url: &str, cls: &str| {
        format!(r#"{{"url":"{url}","cls":"{cls}","why":"","load":1,"load_end":1,"secs":1,"cpu_secs":1,"text_len":400,"nodes":9}}"#)
    };
    let page = r#""probe":{"st":200,"tl":400,"n":9,"media":1}"#;
    let version = chrome_version();
    let chrome = |url: &str, rest: &str| format!(r#"{{"url":"{url}","chrome_version":"{version}","secs":1,"errors":[],{rest}}}"#);
    let u = [
        untra("guard-untra.test", "challenge"),
        untra("guard-both.test", "challenge"),
        untra("slow-both.test", "timeout"),
        untra("slow-untra.test", "timeout"),
    ];
    let c = [
        chrome("guard-untra.test", page),
        chrome("guard-both.test", r#""probe":{"st":403,"tl":40,"n":3,"media":0}"#),
        chrome("slow-both.test", &format!(r#""timed_out":true,{page}"#)),
        chrome("slow-untra.test", &format!(r#""timed_out":false,{page}"#)),
    ];
    fs::write(dir.join("u.ndjson"), u.join("\n")).unwrap();
    fs::write(dir.join("c.ndjson"), c.join("\n")).unwrap();
    for name in ["guard-untra.test", "guard-both.test"] {
        fs::write(dir.join(format!("{name}.err")), format!("Uncaught TypeError: in {name}\n")).unwrap();
    }
    let o = Command::new("python3")
        .args(["-I", "-B"])
        .arg(crate::root().join("harness/live300/compare.py"))
        .args([dir.join("u.ndjson"), dir.join("c.ndjson"), dir.clone()])
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    for row in ["| проверка только у Untra | 1 |", "| проверка | 1 |", "| load не дождались оба | 1 |", "| хуже у Untra: timeout | 1 |"] {
        assert!(out.contains(row), "нет строки {row}:\n{out}");
    }
    let diff = out.split("## Расхождения").nth(1).unwrap();
    let (sites, errors) = diff.split_once("## Ошибки скриптов только у Untra").unwrap();
    assert!(["guard-untra.test", "slow-untra.test", "slow-both.test"].iter().all(|s| sites.contains(s)), "{out}");
    assert!(!sites.contains("guard-both.test"), "{out}");
    assert!(errors.contains("guard-untra.test") && !errors.contains("guard-both.test"), "{out}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn compare_refuses_other_chrome() {
    let dir = tmp("compare-version");
    let untra = r#"{"url":"a.test","cls":"ok","why":"","load":1,"load_end":1,"secs":1,"cpu_secs":1,"text_len":400,"nodes":9}"#;
    let page = r#""secs":1,"errors":[],"probe":{"st":200,"tl":400,"n":9,"media":1}"#;
    fs::write(dir.join("u.ndjson"), untra).unwrap();
    fs::write(dir.join("same.ndjson"), format!(r#"{{"url":"a.test","chrome_version":"{}",{page}}}"#, chrome_version())).unwrap();
    fs::write(dir.join("other.ndjson"), format!(r#"{{"url":"a.test","chrome_version":"1.2.3.4",{page}}}"#)).unwrap();
    fs::write(dir.join("none.ndjson"), format!(r#"{{"url":"a.test",{page}}}"#)).unwrap();
    let same = fs::read_to_string(dir.join("same.ndjson")).unwrap();
    fs::write(dir.join("mixed.ndjson"), format!(r#"{same}{}{{"url":"b.test","chrome_version":"1.2.3.4",{page}}}"#, "\n")).unwrap();
    fs::write(dir.join("empty.ndjson"), "").unwrap();
    let run = |first: &str, again: &str| {
        Command::new("python3")
            .args(["-I", "-B"])
            .arg(crate::root().join("harness/live300/compare.py"))
            .args([dir.join("u.ndjson"), dir.join(first), dir.clone(), dir.join("u.ndjson"), dir.join(again)])
            .output()
            .unwrap()
    };
    let o = run("same.ndjson", "same.ndjson");
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    // повторный проход сверяется так же, как первый
    for (first, again, what) in [
        ("other.ndjson", "same.ndjson", "1.2.3.4 — 1"),
        ("same.ndjson", "other.ndjson", "1.2.3.4 — 1"),
        ("none.ndjson", "same.ndjson", "не записана — 1"),
        ("mixed.ndjson", "same.ndjson", "1.2.3.4 — 1"),
        ("absent.ndjson", "same.ndjson", "absent.ndjson"),
        ("same.ndjson", "absent.ndjson", "absent.ndjson"),
        ("empty.ndjson", "same.ndjson", "нет строк"),
    ] {
        let o = run(first, again);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && err.contains(what) && o.stdout.is_empty(), "{first} {again}: {err}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pass_keeps_whole_stderr() {
    let dir = tmp("stderr");
    let bin = dir.join("untra");
    script(&bin, "#!/bin/sh\nhead -c 500000 /dev/zero | tr '\\0' a >&2\nprintf '\\nTypeError: tail\\n' >&2\n");
    let code = "import importlib.util, sys\n\
        s = importlib.util.spec_from_file_location('p', sys.argv[1])\n\
        p = importlib.util.module_from_spec(s)\n\
        s.loader.exec_module(p)\n\
        p.MIN_AVAIL_KB = 0\n\
        p.run_one('long.test', sys.argv[2], 'profile', 30)\n";
    let o = Command::new("python3")
        .args(["-I", "-B", "-c", code])
        .arg(crate::root().join("harness/live300/pass.py"))
        .arg(&bin)
        .env("LIVE300_ERR", &dir)
        .env("TMPDIR", &dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let err = fs::read_to_string(dir.join("long.test.err")).unwrap();
    assert!(err.ends_with("\nTypeError: tail\n"), "хвост stderr обрезан: {} байт", err.len());
    fs::remove_dir_all(dir).unwrap();
}

/// `chrome.mjs` с подставным `CHROME`: на `--version` отвечает `version`, при запуске сразу выходит.
/// `past` — уже записанные строки прохода.
fn chrome_pass(name: &str, version: &str, past: &str) -> (Output, bool) {
    let dir = tmp(name);
    let fake = dir.join("chrome");
    let started = dir.join("started");
    script(&fake, &format!("#!/bin/sh\n[ \"$1\" = --version ] && {{ echo 'Google Chrome for Testing {version}'; exit 0; }}\n: > '{}'\n", started.display()));
    fs::write(dir.join("urls.txt"), "").unwrap();
    fs::write(dir.join("out.ndjson"), past).unwrap();
    let node = std::env::var("UNTRA_NODE").unwrap_or_else(|_| crate::agent::NODE.into());
    let o = Command::new(node)
        .arg(crate::root().join("harness/live300/chrome.mjs"))
        .args([dir.join("urls.txt"), dir.join("out.ndjson"), dir.join("profile")])
        .env("CHROME", &fake)
        .output()
        .unwrap();
    let launched = started.exists();
    fs::remove_dir_all(dir).unwrap();
    (o, launched)
}

#[test]
fn chrome_pass_checks_version() {
    let want = &chrome_version();
    let (o, launched) = chrome_pass("version-other", "1.2.3.4", "");
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(2), "{err}");
    assert!(!launched && err.contains(&format!("1.2.3.4, нужна {want}")), "{err}");
    // нужная версия проходит сверку и доходит до запуска браузера
    let (o, launched) = chrome_pass("version-same", want, &format!("{{\"url\":\"a.test\",\"chrome_version\":\"{want}\"}}\n"));
    assert!(launched && o.status.code() != Some(2), "{}", String::from_utf8_lossy(&o.stderr));
    // начатый проход другой сборкой не продолжается
    let mixed = format!("{{\"url\":\"a.test\",\"chrome_version\":\"{want}\"}}\n{{\"url\":\"b.test\",\"chrome_version\":\"1.2.3.4\"}}");
    for (name, past, what) in [
        ("past-other", r#"{"url":"a.test","chrome_version":"1.2.3.4"}"#, "1.2.3.4"),
        ("past-none", r#"{"url":"a.test"}"#, "без записи о версии"),
        ("past-mixed", &mixed, "1.2.3.4"),
    ] {
        let (o, launched) = chrome_pass(name, want, past);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!launched && o.status.code() == Some(2) && err.contains(what), "{err}");
    }
}
