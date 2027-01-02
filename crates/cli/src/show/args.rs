//! `--show` в разборе аргументов (ADR 141): можно ли открыть окно при этом запуске.

use std::path::PathBuf;

/// Каталог картинок окна вместо самого окна (для проверок, не для пользователя).
pub(super) const DUMP_ENV: &str = "UNTRA_SHOW_DUMP";
/// Каталог отметок времени показа (для замеров); где окна нет — вместо него, как и [`DUMP_ENV`].
pub(super) const TRACE_ENV: &str = "UNTRA_SHOW_TRACE";

/// Каталог из переменной; пустая — не задана.
pub(super) fn dir(env: &str) -> Option<PathBuf> {
    std::env::var_os(env).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Задан ли дисплей: по тем же переменным окно ищет сервер.
pub(super) fn display() -> bool {
    ["WAYLAND_DISPLAY", "DISPLAY"].iter().any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty()))
}

/// Ошибка — одна строка stderr и код 2, до профиля и сети. `engine_process` — `--engine process`:
/// его страницы живут в другом процессе, наблюдатель до них не достаёт.
pub fn check(engine_process: bool) -> Result<(), String> {
    if engine_process {
        return Err("--show works with pages in threads of this process (--engine thread)".into());
    }
    let linux = cfg!(target_os = "linux");
    if cfg!(windows) || (linux && display()) || dir(DUMP_ENV).is_some() || dir(TRACE_ENV).is_some() {
        return Ok(());
    }
    Err(match linux {
        true => "--show: no display: neither WAYLAND_DISPLAY nor DISPLAY is set",
        false => "--show: the window is available on Windows and Linux only",
    }
    .into())
}
