//! Тестовая DLL с верным контрактом. Режимы по первому аргументу: `exit=N`, `echo`, `panic`, `leave`.
#![cfg(windows)]
#![allow(unsafe_code)]
use std::ffi::{OsString, c_char};
use std::os::windows::ffi::OsStringExt;

#[unsafe(no_mangle)]
pub extern "C" fn untra_abi_version() -> u32 {
    untra_launcher::ABI_VERSION
}

#[unsafe(no_mangle)]
pub extern "C" fn untra_version() -> *const c_char {
    untra_launcher::version_cstr().as_ptr()
}

/// # Safety
/// `argv` — `argc` указателей на NUL-терминированный UTF-16 (контракт SPEC.md).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn untra_main(argc: usize, argv: *const *const u16) -> i32 {
    let mut args = Vec::new();
    for i in 0..argc {
        // SAFETY: контракт: i < argc, каждый элемент — NUL-терминированная строка UTF-16.
        let p = unsafe { *argv.add(i) };
        // SAFETY: см. выше; длина — до NUL.
        let len = (0..).take_while(|&k| unsafe { *p.add(k) } != 0).count();
        // SAFETY: len элементов прочитаны выше.
        args.push(OsString::from_wide(unsafe { std::slice::from_raw_parts(p, len) }));
    }
    untra_launcher::catch_panic(move || {
        let mode = args.get(1).map(|a| a.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(n) = mode.strip_prefix("exit=") {
            return n.parse().unwrap_or(-1);
        }
        match mode.as_str() {
            "echo" => {
                let rest: Vec<String> = args[2..].iter().map(|a| a.to_string_lossy().into_owned()).collect();
                println!("argc={} {}", args.len(), rest.join("|"));
                0
            }
            "panic" => panic!("test panic"),
            // Как `untra_main` движка: строка без перевода ещё в буфере std этой DLL, второй поток жив, выход — отсюда.
            "leave" => {
                std::thread::spawn(|| loop {
                    std::thread::park();
                });
                print!("без перевода строки");
                std::process::exit(6)
            }
            _ => 0,
        }
    })
}
