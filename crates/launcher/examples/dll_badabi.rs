//! Тестовая DLL: чужая версия интерфейса; `untra_version` у неё нет (сигнатура могла быть другой).
#![allow(unsafe_code)]

#[unsafe(no_mangle)]
pub extern "C" fn untra_abi_version() -> u32 {
    untra_launcher::ABI_VERSION + 1
}

#[unsafe(no_mangle)]
pub extern "C" fn untra_main(_argc: usize, _argv: *const *const u16) -> i32 {
    0
}
