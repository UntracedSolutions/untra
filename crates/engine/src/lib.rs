//! `untra.dll`: командная строка `untra` за C-интерфейсом загрузчика (ADR 130; контракт — SPEC.md крейта
//! `untra-launcher`). Поставляется только в Windows; на других ОС собирается ради проверок.
#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::ffi::{OsString, c_char};

// SAFETY: имя экспорта принадлежит контракту загрузчика, других символов с ним в процессе нет.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn untra_abi_version() -> u32 {
    untra_launcher::ABI_VERSION
}

// SAFETY: то же, что у `untra_abi_version`.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn untra_version() -> *const c_char {
    untra_launcher::version_cstr().as_ptr()
}

/// Не возвращается: процесс завершает `std::process::exit` этого модуля. У exe и DLL разные копии std (статическая
/// CRT), и буфер stdout движка сбрасывает только своя; загрузчик после возврата сбросил бы лишь собственный.
///
/// # Safety
/// `argv` — `argc` указателей на NUL-терминированный UTF-16, живых до конца вызова.
// SAFETY: имя экспорта — то же, что у `untra_abi_version`.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn untra_main(argc: usize, argv: *const *const u16) -> i32 {
    // SAFETY: контракт этой функции совпадает с контрактом `run`.
    std::process::exit(unsafe { run(argc, argv) })
}

/// Тело `untra_main` до завершения процесса; паника становится кодом `EXIT_PANIC`.
///
/// # Safety
/// Как у [`untra_main`].
#[allow(unsafe_code)]
unsafe fn run(argc: usize, argv: *const *const u16) -> i32 {
    untra_launcher::catch_panic(move || {
        #[cfg(windows)]
        icu::share_with_skia();
        // SAFETY: контракт этой функции совпадает с контрактом `read_args`.
        untra_cli::main(unsafe { read_args(argc, argv) })
    })
}

/// # Safety
/// Как у [`untra_main`].
#[allow(unsafe_code)]
unsafe fn read_args(argc: usize, argv: *const *const u16) -> Vec<OsString> {
    (0..argc)
        .map(|i| {
            // SAFETY: i < argc, а указателей в `argv` ровно `argc`.
            let arg = unsafe { *argv.add(i) };
            let mut len = 0;
            // SAFETY: строка кончается NUL; чтение не заходит дальше него.
            while unsafe { *arg.add(len) } != 0 {
                len += 1;
            }
            // SAFETY: `len` знаков прочитаны выше, строка жива до конца вызова.
            os_string(unsafe { std::slice::from_raw_parts(arg, len) })
        })
        .collect()
}

/// Один пакет данных ICU на `untra.dll`, тот же, что у Chrome 157 (ADR 116): символ `icudt78_dat` определён здесь,
/// поэтому компоновщик не берёт из библиотек одноимённые данные V8 и заглушку Skia. V8 находит пакет по символу, Skia под
/// Windows — по адресу из `C_SetICU` (skia/third_party/icu/SkLoadICU.cpp), иначе ищет `icudtl.dat` рядом с программой.
/// Путь к пакету (через `/`) — `UNTRA_ICU_DATA` из `packaging/windows/env.ps1`; сумму файла и версию ICU в V8 до сборки
/// сверяет `build.ps1`.
#[cfg(windows)]
#[allow(unsafe_code)]
mod icu {
    /// Тот же файл, что в `.incbin`: здесь только для проверки ниже и пересборки при его смене, в dll не попадает.
    const PACKAGE: &[u8] =
        include_bytes!(env!("UNTRA_ICU_DATA", "нет пакета данных ICU: сборка Windows — через packaging/windows"));
    const _: () = assert!(is_icu78(PACKAGE), "UNTRA_ICU_DATA — не пакет данных ICU 78 (little-endian)");

    /// Заголовок (`ucmndata.h`): его размер, метка 0xda27, на 12 — `CmnD`; затем оглавление, имя первой записи — `icudt78l/…`.
    const fn is_icu78(d: &[u8]) -> bool {
        const fn has(d: &[u8], at: usize, want: &[u8]) -> bool {
            let mut i = 0;
            while i < want.len() {
                if at + i >= d.len() || d[at + i] != want[i] {
                    return false;
                }
                i += 1;
            }
            true
        }
        if !has(d, 2, &[0xda, 0x27]) || !has(d, 12, b"CmnD") {
            return false;
        }
        let toc = u16::from_le_bytes([d[0], d[1]]) as usize;
        if toc + 8 > d.len() {
            return false;
        }
        let name = u32::from_le_bytes([d[toc + 4], d[toc + 5], d[toc + 6], d[toc + 7]]) as usize;
        has(d, toc + name, b"icudt78l/")
    }

    // SAFETY: только данные, выравнивание 16 — как в `make_data_assembly.py`. Не `static` с `no_mangle`: он попал бы в
    // экспорты `untra.dll`.
    std::arch::global_asm!(
        ".section .rdata$icu,\"dr\"",
        ".balign 16",
        ".globl icudt78_dat",
        "icudt78_dat:",
        concat!(".incbin \"", env!("UNTRA_ICU_DATA"), "\""),
        ".text",
        options(raw)
    );

    // SAFETY: объявления совпадают с определениями: `extern "C" void C_SetICU(const void*)` (SkLoadICU.cpp) и символ
    // выше.
    unsafe extern "C" {
        fn C_SetICU(addr: *const std::ffi::c_void);
        static icudt78_dat: u8;
    }

    /// Только запоминает адрес, ICU не трогает; звать до первого обращения к Skia: `SkLoadICU` читает его один раз.
    pub fn share_with_skia() {
        // SAFETY: данные живут всё время процесса; других потоков движка ещё нет, адрес никто не читает.
        unsafe { C_SetICU((&raw const icudt78_dat).cast()) }
    }
}

#[cfg(windows)]
fn os_string(wide: &[u16]) -> OsString {
    std::os::windows::ffi::OsStringExt::from_wide(wide)
}

#[cfg(not(windows))]
fn os_string(wide: &[u16]) -> OsString {
    String::from_utf16_lossy(wide).into()
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::*;

    /// Как `untra_main` вызывает загрузчик: массив указателей, NUL у каждой строки, NULL в конце.
    fn with_argv<T>(args: &[&str], f: impl FnOnce(usize, *const *const u16) -> T) -> T {
        let wide: Vec<Vec<u16>> = args.iter().map(|a| a.encode_utf16().chain([0]).collect()).collect();
        let mut argv: Vec<*const u16> = wide.iter().map(|w| w.as_ptr()).collect();
        argv.push(std::ptr::null());
        f(args.len(), argv.as_ptr())
    }

    fn code(args: &[&str]) -> i32 {
        // SAFETY: `with_argv` строит массив по контракту `untra_main`.
        with_argv(args, |n, p| unsafe { run(n, p) })
    }

    #[test]
    fn arguments_survive_the_boundary() {
        let args = ["untra", "", "привет мир", "日本語 😀", "a\"b\\"];
        // SAFETY: `with_argv` строит массив по контракту `untra_main`.
        let got = with_argv(&args, |n, p| unsafe { read_args(n, p) });
        assert_eq!(got, args.map(OsString::from));
        // SAFETY: при argc = 0 указатель не читается.
        assert!(unsafe { read_args(0, std::ptr::null()) }.is_empty());
    }

    #[test]
    fn exports_match_the_launcher() {
        assert_eq!(untra_abi_version(), untra_launcher::ABI_VERSION);
        // SAFETY: `untra_version` отдаёт статическую NUL-терминированную строку.
        let v = unsafe { std::ffi::CStr::from_ptr(untra_version()) };
        untra_launcher::check_compat(std::path::Path::new("untra.dll"), untra_abi_version(), v.to_str().unwrap()).unwrap();
    }

    #[test]
    fn command_line_returns_the_process_code() {
        assert_eq!(code(&["untra", "--version"]), 0);
        assert_eq!(code(&["untra"]), 2);
        assert_eq!(code(&["untra", "features", "лишнее"]), 2);
    }

    /// Данные поясов — как у Chrome 157; ту же страницу `build.ps1 -Stage check` гоняет на поставке.
    #[test]
    fn time_zones_match_chrome() {
        assert_eq!(code(&["untra", "run", concat!(env!("CARGO_MANIFEST_DIR"), "/tests/icu_tz.html"), "--eval", "check()"]), 0);
    }
}
