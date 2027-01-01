//! Настоящая загрузка тестовых DLL (`examples/dll_*.rs`) настоящим `untra-launcher.exe`.
#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// target/<профиль>/deps/<тест>.exe -> target/<профиль>/untra-launcher.exe (cargo test собирает бинарник вместе с тестами).
fn launcher() -> PathBuf {
    let me = std::env::current_exe().unwrap();
    let exe = me.parent().unwrap().parent().unwrap().join("untra-launcher.exe");
    assert!(exe.exists(), "нет {}", exe.display());
    exe
}

fn example_dll(name: &str) -> PathBuf {
    // target/<профиль>/deps/<тест>.exe -> target/<профиль>/examples/<имя>.dll
    let me = std::env::current_exe().unwrap();
    let dll = me.parent().unwrap().parent().unwrap().join("examples").join(format!("{name}.dll"));
    assert!(dll.exists(), "нет {}: cargo test собирает примеры вместе с тестами", dll.display());
    dll
}

/// Каталог установки: копия загрузчика под именем `exe_name` (+ DLL, если задана) в уникальном подкаталоге.
fn install(parts: &[&str], exe_name: &str, dll: Option<&str>) -> (PathBuf, PathBuf) {
    let mut dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("launcher");
    for p in parts {
        dir.push(p);
    }
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let exe = dir.join(exe_name);
    fs::copy(launcher(), &exe).unwrap();
    if let Some(d) = dll {
        fs::copy(example_dll(d), dir.join("untra.dll")).unwrap();
    }
    (dir, exe)
}

fn run(exe: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(exe).args(args).current_dir(cwd).output().unwrap()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn loads_dll_and_returns_its_code() {
    let (dir, exe) = install(&["ok"], "untra.exe", Some("dll_ok"));
    assert_eq!(run(&exe, &dir, &["exit=7"]).status.code(), Some(7));
    assert_eq!(run(&exe, &dir, &["exit=0"]).status.code(), Some(0));
}

#[test]
fn unicode_arguments_reach_the_dll() {
    let (dir, exe) = install(&["args"], "untra.exe", Some("dll_ok"));
    let o = run(&exe, &dir, &["echo", "привет мир", "日本語", "a b"]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "argc=5 привет мир|日本語|a b");
}

#[test]
fn panic_in_dll_is_a_code_not_a_crash() {
    let (dir, exe) = install(&["panic"], "untra.exe", Some("dll_ok"));
    let o = run(&exe, &dir, &["panic"]);
    assert_eq!(o.status.code(), Some(untra_launcher::EXIT_PANIC), "{}", err(&o));
}

/// Движок завершает процесс сам: буфер stdout его копии std сбрасывает только он (у exe — своя статическая CRT и std).
#[test]
fn exit_inside_the_dll_keeps_output_and_code() {
    let (dir, exe) = install(&["leave"], "untra.exe", Some("dll_ok"));
    let o = run(&exe, &dir, &["leave"]);
    assert_eq!(o.status.code(), Some(6), "{}", err(&o));
    assert_eq!(String::from_utf8_lossy(&o.stdout), "без перевода строки");
}

#[test]
fn missing_dll_is_clear_error() {
    let (dir, exe) = install(&["nodll"], "untra.exe", None);
    let o = run(&exe, &dir, &[]);
    assert_eq!(o.status.code(), Some(untra_launcher::EXIT_LAUNCH_FAILED));
    assert!(err(&o).contains("untra.dll") && err(&o).contains("not found"), "{}", err(&o));
}

#[test]
fn missing_symbol_is_clear_error() {
    let (dir, exe) = install(&["nosym"], "untra.exe", Some("dll_nomain"));
    let o = run(&exe, &dir, &[]);
    assert_eq!(o.status.code(), Some(untra_launcher::EXIT_LAUNCH_FAILED));
    assert!(err(&o).contains("untra_main"), "{}", err(&o));
}

#[test]
fn foreign_version_is_refused_before_main() {
    let (dir, exe) = install(&["badver"], "untra.exe", Some("dll_badver"));
    let o = run(&exe, &dir, &[]);
    assert_eq!(o.status.code(), Some(untra_launcher::EXIT_LAUNCH_FAILED));
    assert!(err(&o).contains("version mismatch") && err(&o).contains("foreign-build"), "{}", err(&o));
}

#[test]
fn foreign_abi_is_refused() {
    let (dir, exe) = install(&["badabi"], "untra.exe", Some("dll_badabi"));
    let o = run(&exe, &dir, &[]);
    assert_eq!(o.status.code(), Some(untra_launcher::EXIT_LAUNCH_FAILED));
    assert!(err(&o).contains("interface version mismatch"), "{}", err(&o));
}

#[test]
fn garbage_file_is_clear_error() {
    let (dir, exe) = install(&["garbage"], "untra.exe", None);
    fs::write(dir.join("untra.dll"), b"not a pe file").unwrap();
    let o = run(&exe, &dir, &[]);
    assert_eq!(o.status.code(), Some(untra_launcher::EXIT_LAUNCH_FAILED));
    assert!(err(&o).contains("cannot load"), "{}", err(&o));
}

#[test]
fn cyrillic_path_with_space() {
    let (dir, exe) = install(&["Каталог с пробелом", "вложенный"], "untra.exe", Some("dll_ok"));
    let o = run(&exe, &dir, &["exit=5"]);
    assert_eq!(o.status.code(), Some(5), "{}", err(&o));
}

#[test]
fn dll_path_longer_than_max_path() {
    // Каталог 252 знака: exe (`u.exe`) — 258, ещё запускается без поддержки длинных путей, а `untra.dll` рядом — 262.
    let wide_len = |p: &Path| std::os::windows::ffi::OsStrExt::encode_wide(p.as_os_str()).count();
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("launcher").join("long");
    let mut remaining = 252usize.checked_sub(wide_len(&base)).filter(|r| *r > 2).expect("каталог сборки слишком глубок для теста");
    let mut parts = vec!["long".to_string()];
    while remaining >= 2 {
        let n = (remaining - 1).min(100);
        parts.push("д".repeat(n));
        remaining -= n + 1;
    }
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    let (dir, exe) = install(&refs, "u.exe", Some("dll_ok"));
    assert_eq!(wide_len(&dir), 252 - remaining);
    assert!(wide_len(&dir.join("untra.dll")) > 260 && wide_len(&exe) < 260, "длины: dll {}, exe {}", wide_len(&dir.join("untra.dll")), wide_len(&exe));
    let o = run(&exe, &dir, &["exit=9"]);
    assert_eq!(o.status.code(), Some(9), "{}", err(&o));
}

#[test]
fn dll_in_current_dir_is_not_picked_up() {
    let (dir, exe) = install(&["cwd", "app"], "untra.exe", None);
    let (other, _) = install(&["cwd", "elsewhere"], "other.exe", Some("dll_ok"));
    let o = run(&exe, &other, &["exit=3"]);
    assert_eq!(o.status.code(), Some(untra_launcher::EXIT_LAUNCH_FAILED), "{}", err(&o));
    assert!(err(&o).contains("not found"), "{}", err(&o));
    let _ = dir;
}

#[test]
fn dll_on_path_is_not_picked_up() {
    let (_, exe) = install(&["path", "app"], "untra.exe", None);
    let (other, _) = install(&["path", "elsewhere"], "other.exe", Some("dll_ok"));
    let path = format!("{};{}", other.display(), std::env::var("PATH").unwrap_or_default());
    let o = Command::new(&exe).env("PATH", path).current_dir(&other).output().unwrap();
    assert_eq!(o.status.code(), Some(untra_launcher::EXIT_LAUNCH_FAILED), "{}", err(&o));
}

/// Движок зависит только от системных DLL. Подложенная рядом с `untra.dll` библиотека с системным именем не
/// загружается: у неё нет нужной функции, и её загрузка дала бы отказ.
#[test]
fn planted_system_dll_is_not_picked_up() {
    let (dir, exe) = install(&["dep"], "untra.exe", Some("dll_dep"));
    let o = run(&exe, &dir, &[]);
    assert_eq!(o.status.code(), Some(4), "без подложенной: {}", err(&o));
    fs::copy(example_dll("dll_ok"), dir.join("dbghelp.dll")).unwrap();
    let o = run(&exe, &dir, &[]);
    assert_eq!(o.status.code(), Some(4), "с подложенной: {}", err(&o));
}

/// Запас стека главного потока берётся из заголовка exe: у untra.exe 1 МиБ (link.exe по умолчанию); загрузчик
/// не должен его уменьшить (движок работает на главном потоке).
#[test]
fn stack_reserve_is_one_mib() {
    let b = fs::read(launcher()).unwrap();
    let pe = u32::from_le_bytes(b[0x3c..0x40].try_into().unwrap()) as usize;
    let opt = pe + 24;
    assert_eq!(u16::from_le_bytes(b[opt..opt + 2].try_into().unwrap()), 0x20b, "не PE32+");
    let reserve = u64::from_le_bytes(b[opt + 72..opt + 80].try_into().unwrap());
    assert_eq!(reserve, 1 << 20);
}
