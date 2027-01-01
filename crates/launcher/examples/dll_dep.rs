//! Тестовая DLL со статической зависимостью от `dbghelp.dll` (не из KnownDLLs), как у движка; код 4 — зависимость системная.
#![cfg(windows)]
#![allow(unsafe_code)]
use std::ffi::c_char;

// SAFETY: сигнатура из dbghelp.h; raw-dylib — обычный импорт по имени, без библиотеки импорта из SDK.
#[link(name = "dbghelp", kind = "raw-dylib")]
unsafe extern "system" {
    fn SymGetOptions() -> u32;
}

#[unsafe(no_mangle)]
pub extern "C" fn untra_abi_version() -> u32 {
    untra_launcher::ABI_VERSION
}

#[unsafe(no_mangle)]
pub extern "C" fn untra_version() -> *const c_char {
    untra_launcher::version_cstr().as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn untra_main(_argc: usize, _argv: *const *const u16) -> i32 {
    // SAFETY: функция без аргументов и предусловий, читает глобальную настройку dbghelp.
    std::hint::black_box(unsafe { SymGetOptions() });
    4
}
