//! `src/rcp14.h` — та же функция, что берёт растр на ARM, — против команды `vrcp14ps` процессора (ADR 147).

/// FNV-1a 64 снятой таблицы.
const FNV: u64 = 0x94e7_4051_0e0e_712f;

/// Таблица снята с процессора эталона; порча любого элемента видна и там, где сверить с командой нечем.
#[test]
fn table_is_the_dumped_one() {
    let table = include_bytes!("../rcp14/rcp14-zen5.u16le");
    let fnv = table.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    assert_eq!(fnv, FNV, "таблица не та, что снята с процессора: {fnv:#018x}");
}

/// Без AVX-512 тест красный: «зелёный» значил бы, что сверка была.
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
#[test]
fn function_matches_vrcp14ps() {
    use std::process::Command;

    assert!(
        std::is_x86_feature_detected!("avx512f"),
        "СВЕРКА НЕ ВЫПОЛНЯЛАСЬ: у процессора нет AVX-512 (vrcp14ps); нужен процессор эталона, AMD Zen 5"
    );
    let exe = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("rcp14_check");
    let clang = std::env::var("CLANGCXX").unwrap_or_else(|_| "clang++".into());
    let built = Command::new(&clang)
        .args(["-std=c++20", "-O2", "-mavx512f", "-Wall", "-Wextra", "-Werror", "-Isrc", "-I", env!("OUT_DIR")])
        .args(["tests/rcp14_check.cpp", "-o"])
        .arg(&exe)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap_or_else(|e| panic!("СВЕРКА НЕ ВЫПОЛНЯЛАСЬ: {clang}: {e}"));
    assert!(built.status.success(), "СВЕРКА НЕ ВЫПОЛНЯЛАСЬ: {}", String::from_utf8_lossy(&built.stderr));
    let run = Command::new(&exe).output().expect("запуск rcp14_check");
    let report = String::from_utf8_lossy(&run.stdout);
    println!("{report}");
    assert!(run.status.success(), "расхождение с vrcp14ps этого процессора (таблица — AMD Zen 5):\n{report}");
}
