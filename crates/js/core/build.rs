//! Сборка прослоек C++ `src/console_delegate.cc` (делегат консоли V8, ADR 057) и
//! `src/access_check.cc` (проверка доступа другого происхождения, ADR 058),
//! `src/wasm_limits.cc` (предел синхронной компиляции WebAssembly окна),
//! `src/time_zone.cc` (часовой пояс ICU по потоку изолята),
//! `src/platform.cc` (платформа V8 с часами процесса),
//! `src/v8_api.cc` и `src/cppgc_testing.cc` (экспорты V8 без привязки крейта `v8`,
//! ADR 057) против заголовков и с флагами той же сборки V8, что в готовой библиотеке
//! крейта `v8` (`librusty_v8_ptrcomp_release_<цель>.a`).

use std::path::{Path, PathBuf};

/// Версия крейта `v8` (закреплена в корневом `Cargo.toml`: `=152.2.0`).
const V8_VERSION: &str = "152.2.0";

fn main() {
    println!("cargo:rerun-if-changed=src/console_delegate.cc");
    println!("cargo:rerun-if-changed=src/access_check.cc");
    println!("cargo:rerun-if-changed=src/wasm_limits.cc");
    println!("cargo:rerun-if-changed=src/platform.cc");
    println!("cargo:rerun-if-changed=src/v8_api.cc");
    println!("cargo:rerun-if-changed=src/cppgc_testing.cc");
    println!("cargo:rerun-if-changed=src/time_zone.cc");
    println!("cargo:rerun-if-env-changed=UNTRA_V8_SRC");
    v8_ah_safe();
    let src = v8_src();
    let os = std::env::var("CARGO_CFG_TARGET_OS").expect("CARGO_CFG_TARGET_OS");
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").expect("CARGO_CFG_TARGET_ARCH");
    // Цели, для которых флаги ниже совпадают с готовой библиотекой: x64/arm64
    // (`cppgc_enable_caged_heap`); Linux/macOS и Windows MSVC (ADR 057).
    assert!(
        arch == "x86_64" || arch == "aarch64",
        "делегат консоли: флаги V8 для архитектуры {arch} не сверены"
    );
    let mut b = cc::Build::new();
    b.cpp(true)
        .std("c++20")
        .file("src/console_delegate.cc")
        .file("src/access_check.cc")
        .file("src/wasm_limits.cc")
        .file("src/platform.cc")
        .file("src/v8_api.cc")
        .file("src/time_zone.cc")
        // Как `icu_config` готовой библиотеки (`third_party/icu/BUILD.gn:39-58`).
        .define("U_USING_ICU_NAMESPACE", "0")
        .define("U_STATIC_IMPLEMENTATION", None);
    // Обёртка cppgc для `testing.rs` — только при признаке `testing`.
    if std::env::var_os("CARGO_FEATURE_TESTING").is_some() {
        b.file("src/cppgc_testing.cc");
    }
    match (os.as_str(), env.as_str()) {
        ("linux", _) => posix(&mut b, &src, "V8_TARGET_OS_LINUX"),
        ("macos", _) => posix(&mut b, &src, "V8_TARGET_OS_MACOS"),
        ("windows", "msvc") => windows(&mut b, &src),
        ("windows", _) => {
            panic!("делегат консоли: флаги V8 для Windows сверены только для MSVC, а не {env}")
        }
        _ => panic!("делегат консоли: флаги V8 для ОС {os} не сверены"),
    }
    b.compile("untra_console_delegate");
}

/// Linux и macOS: clang++, как готовая `librusty_v8_ptrcomp_release_<цель>.a`.
fn posix(b: &mut cc::Build, src: &Path, target_os: &str) {
    b.compiler("clang++");
    // Заголовки V8, abseil и libc++ Chromium — системные: их предупреждения не
    // относятся к прослойке, сама она собирается с `-Wall -Wextra` (`cc`).
    b.flag("-nostdinc++");
    for dir in [
        // libc++ Chromium (`use_custom_libcxx`, пространство `std::__Cr`), как в
        // библиотеке: `build/config/c++/BUILD.gn`, `build/config/compiler/BUILD.gn`.
        "buildtools/third_party/libc++",
        "third_party/libc++/src/include",
        "third_party/libc++abi/src/include",
        "v8",
        "v8/include",
        "",
        "third_party/abseil-cpp",
        "third_party/icu/source/common",
        "third_party/icu/source/i18n",
    ] {
        b.flag("-isystem").flag(src.join(dir));
    }
    b.define("_LIBCPP_HARDENING_MODE", "_LIBCPP_HARDENING_MODE_EXTENSIVE")
        .define("_LIBCPP_DISABLE_VISIBILITY_ANNOTATIONS", None)
        .define("_LIBCXXABI_DISABLE_VISIBILITY_ANNOTATIONS", None)
        .flag("-fno-rtti")
        .flag("-fno-exceptions");
    v8_features(b, target_os, true);
}

/// Windows MSVC: clang-cl с флагами gn Windows-сборки `rusty_v8_ptrcomp_release_<цель>.lib`
/// (`is_debug=false`, `is_component_build=false`, `use_custom_libcxx=true`); файл:строка —
/// в исходниках крейта `v8` и в ADR 057, раздел «Windows».
fn windows(b: &mut cc::Build, src: &Path) {
    // `win:default_crt` → `static_crt`: `/MT` (`build/config/win/BUILD.gn:599-618`);
    // `/Zl` — как у `src/binding.cc` крейта (`BUILD.gn:33-36`): объект без имени
    // библиотеки CRT компонуется и со статической, и с динамической CRT.
    b.compiler("clang-cl").static_crt(true).flag("-Zl");
    // libc++ Chromium через `-I`, впереди STL MSVC (`build/config/c++/BUILD.gn:48,71-80`;
    // libc++abi на Windows не используется); заголовки V8 и abseil — системные (`-imsvc`).
    b.include(src.join("buildtools/third_party/libc++"))
        .include(src.join("third_party/libc++/src/include"));
    for dir in [
        "v8",
        "v8/include",
        "",
        "third_party/abseil-cpp",
        "third_party/icu/source/common",
        "third_party/icu/source/i18n",
    ] {
        b.flag("-imsvc").flag(src.join(dir));
    }
    // `_LIBCXXABI_DISABLE_VISIBILITY_ANNOTATIONS` на Windows не задаётся (`c++/BUILD.gn:43`);
    // исключения выключены без `/EHsc` и без `_HAS_EXCEPTIONS` (`compiler/BUILD.gn:2374-2385`).
    b.define("_LIBCPP_HARDENING_MODE", "_LIBCPP_HARDENING_MODE_EXTENSIVE")
        .define("_LIBCPP_DISABLE_VISIBILITY_ANNOTATIONS", None)
        .flag("-GR-")
        // `win:compiler` (`win/BUILD.gn:62-91`), `compiler/BUILD.gn:945`.
        .flag("-utf-8")
        .flag("-Zc:twoPhase")
        .flag("-fmsc-version=1934")
        .flag("-fcomplete-member-pointers")
        .define("__WRL_ENABLE_FUNCTION_STATICS__", None);
    // `win:runtime_library` (`win/BUILD.gn:225-285`), `winver` (:293), `unicode` (:675),
    // `lean_and_mean` (:687), `nominmax` (:697), `wincrypt_use_symbol_prefix` (:708):
    // `src/base/win32-headers.h` требует `_WIN32_WINNT` из конфигурации сборки.
    for (name, value) in [
        ("__STD_C", None),
        ("_CRT_RAND_S", None),
        ("_CRT_SECURE_NO_DEPRECATE", None),
        ("_SCL_SECURE_NO_DEPRECATE", None),
        ("_ATL_NO_OPENGL", None),
        ("_WINDOWS", None),
        ("CERT_CHAIN_PARA_HAS_EXTRA_FIELDS", None),
        ("PSAPI_VERSION", Some("2")),
        ("WIN32", None),
        ("_SECURE_ATL", None),
        ("WINAPI_FAMILY", Some("WINAPI_FAMILY_DESKTOP_APP")),
        ("NTDDI_VERSION", Some("NTDDI_WIN11_GE")),
        ("_WIN32_WINNT", Some("0x0A00")),
        ("WINVER", Some("0x0A00")),
        ("_UNICODE", None),
        ("UNICODE", None),
        ("WIN32_LEAN_AND_MEAN", None),
        ("NOMINMAX", None),
        ("WINCRYPT_USE_SYMBOL_PREFIX", None),
    ] {
        b.define(name, value);
    }
    // `cppgc_enable_object_section_gcinfo = (is_linux || is_mac) && …` (`v8/gni/v8.gni:239`).
    v8_features(b, "V8_TARGET_OS_WIN", false);
}

/// Определения заголовков V8 и cppgc, общие для всех ОС.
fn v8_features(b: &mut cc::Build, target_os: &str, object_section_gcinfo: bool) {
    // `is_debug=false` (готовая библиотека — release и для отладочного профиля).
    b.define("NDEBUG", None)
        // `v8_header_features` (`v8/BUILD.gn`, `.gn` крейта `v8`):
        // `v8_enable_pointer_compression=true`, `v8_enable_sandbox=false`.
        .define("V8_COMPRESS_POINTERS", None)
        .define("V8_COMPRESS_POINTERS_IN_SHARED_CAGE", None)
        .define("V8_31BIT_SMIS_ON_64BIT_ARCH", None)
        .define("V8_ARRAY_BUFFER_INTERNAL_FIELD_COUNT", "2")
        .define("V8_ARRAY_BUFFER_VIEW_INTERNAL_FIELD_COUNT", "2")
        .define("V8_PROMISE_INTERNAL_FIELD_COUNT", "1")
        .define("V8_USE_DEFAULT_HASHER_SECRET", "false")
        .define("V8_HAVE_TARGET_OS", None)
        .define(target_os, None)
        // `cppgc_header_features`: куча в клетке со сжатием указателей и молодым
        // поколением, имена объектов, таблица `GCInfo` в секции объектов (Linux/macOS).
        .define("CPPGC_SUPPORTS_OBJECT_NAMES", None)
        .define("CPPGC_CAGED_HEAP", None)
        .define("CPPGC_YOUNG_GENERATION", None)
        .define("CPPGC_POINTER_COMPRESSION", None)
        .define("CPPGC_ENABLE_LARGER_CAGE", None);
    if object_section_gcinfo {
        b.define("CPPGC_ENABLE_OBJECT_SECTION_GCINFO", None);
    }
    b.define("CPPGC_SLIM_WRITE_BARRIER", None);
}

/// Символ-метка V8 с `packaging/v8/arm64-ah-safe-fp.patch` (`macro-assembler-arm64.cc`).
const AH_SAFE_MARKER: &str = "untra_v8_arm64_ah_safe_fp";

/// `cfg(untra_v8_ah_safe)` — цель aarch64 и архив `RUSTY_V8_ARCHIVE` (файл, тот же, что
/// компонует крейт `v8`) содержит метку патча AH-безопасной кодогенерации (ADR 143).
/// С этим cfg `fpu.rs` ссылается на метку сильно: архив без неё (крейт `v8` скопировал
/// старый файл) — ошибка компоновки, а не AH=1 на V8 без патча. Нет переменной, URL,
/// каталог, `.gz`, сборка V8 из исходников — метки нет: FPCR.AH не ставится никогда.
fn v8_ah_safe() {
    println!("cargo:rustc-check-cfg=cfg(untra_v8_ah_safe)");
    println!("cargo:rerun-if-env-changed=RUSTY_V8_ARCHIVE");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("aarch64") {
        return;
    }
    let Some(path) = std::env::var_os("RUSTY_V8_ARCHIVE").map(PathBuf::from) else { return };
    if !path.is_file() {
        return;
    }
    println!("cargo:rerun-if-changed={}", path.display());
    if contains_marker(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())) {
        println!("cargo:rustc-cfg=untra_v8_ah_safe");
    }
}

/// Метка в файле — потоком, кусками по 1 МБ с перекрытием на длину метки без байта. Поиск
/// подстроки `str` — из std (собран с оптимизацией), сценарий сборки — без неё; метка ASCII,
/// замена неверных UTF-8 её байтов не трогает.
fn contains_marker(path: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let keep = AH_SAFE_MARKER.len() - 1;
    let mut buf = vec![0u8; 1 << 20];
    let mut have = 0;
    loop {
        let n = f.read(&mut buf[have..])?;
        if n == 0 {
            return Ok(false);
        }
        have += n;
        if String::from_utf8_lossy(&buf[..have]).contains(AH_SAFE_MARKER) {
            return Ok(true);
        }
        let tail = have.min(keep);
        buf.copy_within(have - tail..have, 0);
        have = tail;
    }
}

/// Исходники крейта `v8` (заголовки V8, libc++ Chromium): `UNTRA_V8_SRC` или
/// реестр Cargo (`$CARGO_HOME/registry/src/*/v8-<версия>`). У крейта `v8` нет
/// `links`, поэтому путь не приходит через `DEP_*`.
fn v8_src() -> PathBuf {
    if let Some(p) = std::env::var_os("UNTRA_V8_SRC") {
        return PathBuf::from(p);
    }
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))
        .expect("нет CARGO_HOME и HOME");
    let registry = home.join("registry/src");
    let dir = format!("v8-{V8_VERSION}");
    std::fs::read_dir(&registry)
        .unwrap_or_else(|e| panic!("{}: {e}", registry.display()))
        .filter_map(Result::ok)
        .map(|e| e.path().join(&dir))
        .find(|p| p.join("v8/include/v8-isolate.h").is_file())
        .unwrap_or_else(|| panic!("исходники {dir} не найдены в {}", registry.display()))
}
