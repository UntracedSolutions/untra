//! Тестовая DLL: интерфейс и версия верны, `untra_main` нет.
#![allow(unsafe_code)]
use std::ffi::c_char;

#[unsafe(no_mangle)]
pub extern "C" fn untra_abi_version() -> u32 {
    untra_launcher::ABI_VERSION
}

#[unsafe(no_mangle)]
pub extern "C" fn untra_version() -> *const c_char {
    untra_launcher::version_cstr().as_ptr()
}
