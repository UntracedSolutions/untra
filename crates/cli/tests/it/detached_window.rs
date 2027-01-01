#![forbid(unsafe_code)]
//! Окно, которое кадр уже не показывает (`UIEvent.view`; после навигации — `null`, после
//! удаления `iframe` — прежний прокси): обычная обёртка по шаблону `Window` роняла процесс проверкой V8
//! (`LookupIterator::DATA`, `[CachedAccessor]` без значения). Страница исполняется в
//! дочернем процессе: падение не уносит набор тестов.

use std::process::Command;

/// `untra run` страницы: код возврата (сигнал — `Err`), stdout и stderr вместе.
fn run(name: &str, html: &str) -> (Result<i32, String>, String) {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let path = dir.join(format!("detached-{}-{name}.html", std::process::id()));
    std::fs::write(&path, html).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .arg("run")
        .arg(&path)
        .args(["--eval", "String(window.result)"])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.code().ok_or_else(|| out.status.to_string()), text)
}

/// Окно заменено навигацией `iframe`.
#[test]
fn view_of_navigated_frame() {
    let (code, text) = run("nav", include_str!("detached_window_nav.html"));
    assert_eq!(code, Ok(0), "{text}");
    assert!(text.contains("null; null; null; жив"), "{text}");
}

/// Окно снято вместе с `iframe`.
#[test]
fn view_of_removed_frame() {
    let (code, text) = run("removed", include_str!("detached_window_removed.html"));
    assert_eq!(code, Ok(0), "{text}");
    assert!(text.contains("contentWindow; [object Window]; true; true; жив"), "{text}");
}
