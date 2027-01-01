//! `--show` в разборе аргументов (ADR 141): можно ли открыть окно при этом запуске.

use std::path::PathBuf;

/// Каталог картинок окна вместо самого окна (для проверок, не для пользователя).
pub(super) const DUMP_ENV: &str = "UNTRA_SHOW_DUMP";
/// Каталог отметок времени показа (для замеров); не Windows — вместо окна, как и [`DUMP_ENV`].
pub(super) const TRACE_ENV: &str = "UNTRA_SHOW_TRACE";

/// Каталог из переменной; пустая — не задана.
pub(super) fn dir(env: &str) -> Option<PathBuf> {
    std::env::var_os(env).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Ошибка — одна строка stderr и код 2, до профиля и сети. `engine_process` — `--engine process`:
/// его страницы живут в другом процессе, наблюдатель до них не достаёт.
pub fn check(engine_process: bool) -> Result<(), String> {
    if engine_process {
        return Err("--show works with pages in threads of this process (--engine thread)".into());
    }
    if cfg!(windows) || dir(DUMP_ENV).is_some() || dir(TRACE_ENV).is_some() {
        return Ok(());
    }
    Err("--show: the window is available on Windows only for now".into())
}
