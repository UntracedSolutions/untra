//! Тестовая DLL: интерфейс тот же, версия сборки чужая.
#![allow(unsafe_code)]
use std::ffi::c_char;

#[unsafe(no_mangle)]
pub extern "C" fn untra_abi_version() -> u32 {
    untra_launcher::ABI_VERSION
}

#[unsafe(no_mangle)]
pub extern "C" fn untra_version() -> *const c_char {
    c"0.0.0+foreign-build".as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn untra_main(_argc: usize, _argv: *const *const u16) -> i32 {
    0
}
