//! Загрузка DLL через kernel32. Весь `unsafe` крейта — здесь.
#![allow(unsafe_code)]

use std::ffi::{CStr, OsString, c_char, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use crate::{ABI_VERSION, LaunchError, check_compat, dll_path, long_path_wide};

const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

// SAFETY: сигнатуры взяты из libloaderapi.h; kernel32 присутствует в каждом процессе Windows.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
}

type AbiFn = unsafe extern "C" fn() -> u32;
type VersionFn = unsafe extern "C" fn() -> *const c_char;
type MainFn = unsafe extern "C" fn(usize, *const *const u16) -> i32;

pub(crate) fn run() -> Result<i32, LaunchError> {
    let exe = std::env::current_exe().map_err(|e| LaunchError::ExePath(e.to_string()))?;
    let dll = dll_path(&exe).ok_or_else(|| LaunchError::ExePath(format!("no directory in {}", exe.display())))?;
    if !dll.exists() {
        return Err(LaunchError::DllMissing(dll));
    }
    let args: Vec<OsString> = std::env::args_os().collect();
    let module = load(&dll)?;
    let abi_fn = symbol(module, &dll, crate::SYM_ABI_VERSION, c"untra_abi_version")?;
    // SAFETY: контракт SPEC: `untra_abi_version` — `extern "C" fn() -> u32`; указатель получен от GetProcAddress
    // для живого модуля (мы его не выгружаем).
    let dll_abi = unsafe { std::mem::transmute::<*mut c_void, AbiFn>(abi_fn)() };
    // Версию строки читаем только при совпавшем интерфейсе: иначе сигнатура `untra_version` могла быть другой.
    if dll_abi != ABI_VERSION {
        return Err(LaunchError::Abi { path: dll, exe: ABI_VERSION, dll: dll_abi });
    }
    let ver_fn = symbol(module, &dll, crate::SYM_VERSION, c"untra_version")?;
    // SAFETY: тот же контракт: `untra_version` — `extern "C" fn() -> *const c_char`.
    let ver_ptr = unsafe { std::mem::transmute::<*mut c_void, VersionFn>(ver_fn)() };
    if ver_ptr.is_null() {
        return Err(LaunchError::BadVersionString { path: dll });
    }
    // SAFETY: контракт SPEC: указатель на статическую NUL-терминированную строку, живущую пока загружена DLL.
    let dll_version = unsafe { CStr::from_ptr(ver_ptr) }.to_str().map_err(|_| LaunchError::BadVersionString { path: dll.clone() })?;
    check_compat(&dll, dll_abi, dll_version)?;
    let main_fn = symbol(module, &dll, crate::SYM_MAIN, c"untra_main")?;

    let wide: Vec<Vec<u16>> = args.iter().map(|a| a.encode_wide().chain(std::iter::once(0)).collect()).collect();
    let mut argv: Vec<*const u16> = wide.iter().map(|w| w.as_ptr()).collect();
    argv.push(std::ptr::null());
    // SAFETY: контракт SPEC: `untra_main(argc, argv)` — argv: argc указателей на NUL-терминированный UTF-16,
    // затем NULL; массивы `wide` и `argv` живут до конца вызова. DLL не пропускает панику наружу (`catch_panic`).
    let code = unsafe { std::mem::transmute::<*mut c_void, MainFn>(main_fn)(args.len(), argv.as_ptr()) };
    Ok(code)
}

fn load(dll: &Path) -> Result<*mut c_void, LaunchError> {
    let wide: Vec<u16> = dll.as_os_str().encode_wide().collect();
    let mut full = long_path_wide(&wide);
    full.push(0);
    // SAFETY: `full` — NUL-терминированный UTF-16, живёт до возврата; file обязан быть NULL. Флаг: зависимости
    // DLL ищутся только в System32 — не в её каталоге, не в PATH и не в текущем; сама DLL задана полным путём.
    let h = unsafe { LoadLibraryExW(full.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if h.is_null() {
        let os = std::io::Error::last_os_error().to_string();
        return Err(LaunchError::Load { path: dll.to_owned(), os });
    }
    Ok(h)
}

fn symbol(module: *mut c_void, dll: &Path, name: &'static str, cname: &CStr) -> Result<*mut c_void, LaunchError> {
    // SAFETY: `module` — дескриптор из LoadLibraryExW, не выгружен; `cname` — NUL-терминированная строка.
    let p = unsafe { GetProcAddress(module, cname.as_ptr()) };
    if p.is_null() {
        let os = std::io::Error::last_os_error().to_string();
        return Err(LaunchError::Symbol { path: dll.to_owned(), name, os });
    }
    Ok(p)
}
