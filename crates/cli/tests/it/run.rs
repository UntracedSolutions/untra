//! `untra run`: сторож (`--script-timeout-ms`) и код возврата.

use std::process::Command;

fn run(name: &str, html: &str, args: &[&str]) -> (i32, String, String) {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let path = dir.join(format!("run-{}-{name}.html", std::process::id()));
    std::fs::write(&path, html).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .arg("run")
        .arg(&path)
        .args(args)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn interrupted_page_script_keeps_exit_code() {
    let (code, out, err) = run(
        "page",
        "<!DOCTYPE html><script>while (true) {}</script><script>document.title = 'ok'</script>",
        &["--script-timeout-ms", "200", "--eval", "document.title"],
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "ok");
    assert!(err.contains("terminated by the watchdog"), "{err}");
}

#[test]
fn interrupted_eval_fails() {
    let (code, out, err) = run(
        "eval",
        "<!DOCTYPE html>",
        &["--script-timeout-ms", "200", "--eval", "while (true) {}"],
    );
    assert_eq!(code, 1);
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("terminated by the watchdog"), "{err}");
}

#[test]
fn zero_disables_and_bad_value_is_usage() {
    let (code, out, _) = run(
        "zero",
        "<!DOCTYPE html>",
        &["--script-timeout-ms", "0", "--eval", "6 * 7"],
    );
    assert_eq!((code, out.trim()), (0, "42"));
    let (code, _, err) = run("bad", "<!DOCTYPE html>", &["--script-timeout-ms", "x"]);
    assert_eq!(code, 2, "{err}");
}

/// `--url` — URL документа; без него — `about:blank`; неверный URL — код 2.
/// Окружение URL не задаёт.
#[test]
fn document_url_from_flag() {
    const E: &str = "location.href + ' ' + isSecureContext";
    let (code, out, err) = run("url", "", &["--url", "http://example.test/a", "--eval", E]);
    assert_eq!((code, out.trim()), (0, "http://example.test/a false"), "{err}");
    let (code, out, err) = run("blank", "", &["--eval", E]);
    assert_eq!((code, out.trim()), (0, "about:blank true"), "{err}");
    let (code, _, err) = run("bad-url", "", &["--url", "не url", "--eval", E]);
    assert_eq!(code, 2, "{err}");
}

/// `--profile`: файл загружается `untra_profile::load`; ошибка — код 2 и текст.
#[test]
fn profile_flag() {
    let example = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
    let (code, out, err) = run("profile", "", &["--profile", example, "--eval", "typeof Window"]);
    assert_eq!((code, out.trim()), (0, "function"), "{err}");
    let (code, _, err) = run("no-profile", "", &["--profile", "/нет/такого.json"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("/нет/такого.json"), "{err}");
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let bad = dir.join(format!("bad-profile-{}.json", std::process::id()));
    std::fs::write(&bad, "{\"schema\": 3}").unwrap();
    let (code, _, err) = run("bad-profile", "", &["--profile", bad.to_str().unwrap()]);
    let _ = std::fs::remove_file(&bad);
    assert_eq!(code, 2, "{err}");
    assert!(err.starts_with("untra: "), "{err}");
    // Linux: полевой слой признаков в сборке есть (reference/linux-x64, ADR 023).
    let linux = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
    let (code, out, err) = run("linux-profile", "", &["--profile", linux, "--eval", "typeof Window"]);
    assert_eq!((code, out.trim()), (0, "function"), "{err}");
    // Профиль, с которым движок не работает (отпечаток TLS другой версии Chrome), — отказ, код 2.
    // Отказ по отсутствию полевого слоя проверяет page (tests/location.rs).
    let draft = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-chrome157-draft.json")).unwrap();
    let win = dir.join(format!("windows-profile-{}.json", std::process::id()));
    std::fs::write(&win, draft.replacen("\"chrome_version\": \"157.", "\"chrome_version\": \"158.", 1)).unwrap();
    let (code, out, err) = run("windows-profile", "", &["--profile", win.to_str().unwrap(), "--eval", "typeof XSLTProcessor"]);
    let _ = std::fs::remove_file(&win);
    assert_eq!(code, 2, "{err}");
    assert!(out.is_empty(), "{out}");
    assert!(err.starts_with("untra: ") && err.contains("[tls-http2-version]"), "{err}");
}

/// `--unimplemented`: в stderr — «Интерфейс.член<TAB>число» по убыванию числа;
/// без флага журнал выключен и stderr пуст.
#[test]
fn unimplemented_log_to_stderr() {
    let html = "<!DOCTYPE html><script>find('a'); find('b')</script>";
    let args = ["--eval", "typeof document.caretPositionFromPoint(0, 0)"];
    let (code, out, err) = run("unimpl", html, &[&args[..], &["--unimplemented"]].concat());
    assert_eq!((code, out.trim()), (0, "undefined"), "{err}");
    assert_eq!(err, "Window.find\t2\nDocument.caretPositionFromPoint\t1\n");
    let (code, out, err) = run("unimpl-off", html, &args);
    assert_eq!((code, out.trim(), err.as_str()), (0, "undefined", ""));
}
