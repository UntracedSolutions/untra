//! Загрузчик `untra.exe`: грузит `untra.dll` из каталога собственного exe и отдаёт ей управление (ADR 130).
//! Контракт с DLL — `SPEC.md`. Без внешних зависимостей: размер exe — единственная причина существования крейта.
#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::ffi::CStr;
use std::fmt;
use std::path::{Path, PathBuf};

#[cfg(windows)]
mod win;

/// Версия двоичного интерфейса exe <-> dll. Растёт при любом изменении имён или сигнатур экспортов.
pub const ABI_VERSION: u32 = 1;
/// Имя DLL движка; ищется только рядом с exe.
pub const DLL_NAME: &str = "untra.dll";
/// Код процесса, если до передачи управления что-то не так (нет DLL, символа, версия не та).
pub const EXIT_LAUNCH_FAILED: i32 = 127;
/// Код, который `catch_panic` возвращает вместо паники (как у Rust-процесса, упавшего паникой).
pub const EXIT_PANIC: i32 = 101;

/// Имена экспортов DLL (NUL-терминированные не нужны: добавляет загрузчик).
pub const SYM_ABI_VERSION: &str = "untra_abi_version";
pub const SYM_VERSION: &str = "untra_version";
pub const SYM_MAIN: &str = "untra_main";

const BUILD_ID: &str = match option_env!("UNTRA_BUILD_ID") {
    Some(id) if !id.is_empty() => id,
    _ => "dev",
};

/// Строка версии сборки: `<версия пакета>+<UNTRA_BUILD_ID на момент компиляции, иначе dev>`.
/// exe и dll обязаны получить её одним значением `UNTRA_BUILD_ID` (build.ps1 задаёт его для обеих сборок).
pub fn version() -> &'static str {
    version_cstr().to_str().expect("версия — UTF-8")
}

/// Та же строка для экспорта `untra_version` (статическая, NUL-терминированная).
pub fn version_cstr() -> &'static CStr {
    // black_box: без него сравнение с константой свернулось бы в код, и метки в файле не осталось бы.
    let stamp: &'static [u8] = std::hint::black_box(&STAMP);
    CStr::from_bytes_with_nul(&stamp[STAMP_PREFIX.len()..]).expect("версия без NUL")
}

/// Метка сборки в самом файле: `untra-build:<версия>\0`. Её ищет `packaging/build_archive.sh`: он собирает архив
/// на Linux и не может спросить версию у exe и dll запуском.
const STAMP_PREFIX: &str = "untra-build:";
const STAMP_PARTS: [&str; 5] = [STAMP_PREFIX, env!("CARGO_PKG_VERSION"), "+", BUILD_ID, "\0"];
static STAMP: [u8; stamp_len()] = stamp();

const fn stamp_len() -> usize {
    let (mut n, mut i) = (0, 0);
    while i < STAMP_PARTS.len() {
        n += STAMP_PARTS[i].len();
        i += 1;
    }
    n
}

const fn stamp() -> [u8; stamp_len()] {
    let mut out = [0; stamp_len()];
    let (mut n, mut i) = (0, 0);
    while i < STAMP_PARTS.len() {
        let part = STAMP_PARTS[i].as_bytes();
        let mut k = 0;
        while k < part.len() {
            out[n] = part[k];
            n += 1;
            k += 1;
        }
        i += 1;
    }
    out
}

/// Сторона DLL: выполняет `f` и не пропускает панику через границу FFI — вместо неё `EXIT_PANIC`
/// (сообщение паники уже выведено обработчиком по умолчанию в stderr).
pub fn catch_panic(f: impl FnOnce() -> i32 + std::panic::UnwindSafe) -> i32 {
    std::panic::catch_unwind(f).unwrap_or(EXIT_PANIC)
}

/// Путь DLL по пути exe: тот же каталог, полный путь, без поиска.
pub fn dll_path(exe: &Path) -> Option<PathBuf> {
    Some(exe.parent()?.join(DLL_NAME))
}

/// Всё, что может помешать передать управление DLL.
#[derive(Debug)]
pub enum LaunchError {
    ExePath(String),
    DllMissing(PathBuf),
    Load { path: PathBuf, os: String },
    Symbol { path: PathBuf, name: &'static str, os: String },
    BadVersionString { path: PathBuf },
    Abi { path: PathBuf, exe: u32, dll: u32 },
    Version { path: PathBuf, exe: String, dll: String },
}

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExePath(e) => write!(f, "untra: cannot determine the path of untra.exe: {e}"),
            Self::DllMissing(p) => write!(f, "untra: {} not found next to untra.exe (the engine is looked up only there)", p.display()),
            Self::Load { path, os } => write!(f, "untra: cannot load {}: {os} (a dependency of the engine may be missing)", path.display()),
            Self::Symbol { path, name, os } => write!(f, "untra: {} has no export `{name}`: {os} (not an untra engine, or a different build)", path.display()),
            Self::BadVersionString { path } => write!(f, "untra: {} returned an invalid version string", path.display()),
            Self::Abi { path, exe, dll } => write!(f, "untra: interface version mismatch: untra.exe speaks {exe}, {} speaks {dll}; reinstall both files from one archive", path.display()),
            Self::Version { path, exe, dll } => write!(f, "untra: version mismatch: untra.exe is {exe}, {} is {dll}; reinstall both files from one archive", path.display()),
        }
    }
}

impl std::error::Error for LaunchError {}

/// Сверка до передачи управления: сначала интерфейс, потом версия сборки.
pub fn check_compat(path: &Path, dll_abi: u32, dll_version: &str) -> Result<(), LaunchError> {
    if dll_abi != ABI_VERSION {
        return Err(LaunchError::Abi { path: path.to_owned(), exe: ABI_VERSION, dll: dll_abi });
    }
    if dll_version != version() {
        return Err(LaunchError::Version { path: path.to_owned(), exe: version().to_owned(), dll: dll_version.to_owned() });
    }
    Ok(())
}

/// Путь для LoadLibrary в UTF-16: длиннее MAX_PATH — с префиксом `\\?\` (UNC — `\\?\UNC\`).
pub fn long_path_wide(p: &[u16]) -> Vec<u16> {
    let s = |t: &str| t.encode_utf16().collect::<Vec<u16>>();
    let (bs, q, dot) = (u16::from(b'\\'), u16::from(b'?'), u16::from(b'.'));
    let is_drive = p.len() >= 3 && p[1] == u16::from(b':') && p[2] == bs && char::from_u32(p[0].into()).is_some_and(|c| c.is_ascii_alphabetic());
    if p.len() < 248 || (p.len() >= 4 && p[0] == bs && p[1] == bs && (p[2] == q || p[2] == dot) && p[3] == bs) {
        return p.to_vec();
    }
    if is_drive {
        return [s(r"\\?\"), p.to_vec()].concat();
    }
    if p.len() >= 3 && p[0] == bs && p[1] == bs {
        return [s(r"\\?\UNC\"), p[2..].to_vec()].concat();
    }
    p.to_vec()
}

/// Точка входа процесса: код возврата — код процесса.
pub fn run() -> i32 {
    #[cfg(windows)]
    {
        match win::run() {
            Ok(code) => code,
            Err(e) => {
                eprintln!("{e}");
                EXIT_LAUNCH_FAILED
            }
        }
    }
    #[cfg(not(windows))]
    {
        eprintln!("untra-launcher: loads untra.dll and exists on Windows only");
        EXIT_LAUNCH_FAILED
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn dll_is_next_to_exe() {
        assert_eq!(dll_path(Path::new("/a/b/untra.exe")), Some(PathBuf::from("/a/b/untra.dll")));
        assert_eq!(dll_path(Path::new("")), None);
    }

    #[test]
    fn compat_checks_abi_before_version() {
        let p = Path::new("untra.dll");
        assert!(check_compat(p, ABI_VERSION, version()).is_ok());
        assert!(matches!(check_compat(p, ABI_VERSION + 1, "x"), Err(LaunchError::Abi { .. })));
        assert!(matches!(check_compat(p, ABI_VERSION, "0.0.0+other"), Err(LaunchError::Version { .. })));
    }

    #[test]
    fn version_has_build_part() {
        assert_eq!(version(), format!("{}+{BUILD_ID}", env!("CARGO_PKG_VERSION")));
        assert_eq!(STAMP, *format!("untra-build:{}\0", version()).as_bytes());
        assert_eq!(version_cstr().to_str().unwrap(), version());
    }

    #[test]
    fn short_and_verbatim_paths_unchanged() {
        assert_eq!(long_path_wide(&w(r"C:\a\untra.dll")), w(r"C:\a\untra.dll"));
        let long = format!(r"\\?\C:\{}\untra.dll", "d".repeat(300));
        assert_eq!(long_path_wide(&w(&long)), w(&long));
    }

    #[test]
    fn long_paths_get_prefix() {
        let tail = "d".repeat(300);
        assert_eq!(long_path_wide(&w(&format!(r"C:\{tail}"))), w(&format!(r"\\?\C:\{tail}")));
        assert_eq!(long_path_wide(&w(&format!(r"\\srv\sh\{tail}"))), w(&format!(r"\\?\UNC\srv\sh\{tail}")));
    }

    #[test]
    fn panic_becomes_code() {
        assert_eq!(catch_panic(|| 7), 7);
        assert_eq!(catch_panic(|| panic!("тест")), EXIT_PANIC);
    }

    #[test]
    fn messages_name_the_cause() {
        let e = LaunchError::DllMissing(PathBuf::from("x/untra.dll")).to_string();
        assert!(e.contains("untra.dll") && e.contains("not found"));
        let e = check_compat(Path::new("u.dll"), ABI_VERSION, "9.9.9+z").unwrap_err().to_string();
        assert!(e.contains("9.9.9+z") && e.contains(version()));
    }
}
