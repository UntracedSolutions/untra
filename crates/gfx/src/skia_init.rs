//! Инициализация вариантов растровых стадий Skia под процессор хоста (ADR 122).
//!
//! `SkOpts::Init()` (skia/src/core/SkOpts.cpp:50-72) выбирает набор `ml3` (AVX2+FMA+BMI+F16C), а при
//! `SK_ENABLE_AVX512_OPTS` и на процессоре с AVX-512 — `ml4`; без вызова Skia остаётся на базовых
//! стадиях, где `mad` — раздельные умножение и сложение, а не FMA. Единственный вызов — из
//! `SkGraphics::Init()` (SkGraphics.cpp:22-31); Chrome зовёт его при старте процесса рендера
//! (content/common/skia_utils.cc:46, если нет `--disable-skia-runtime-opts`).

use std::sync::Once;

static INIT: Once = Once::new();

/// Один раз за процесс (идемпотентно и потокобезопасно): `SkGraphics::Init()`.
/// На x86-64 хост без AVX2+FMA+BMI1/2+F16C (маска `SkX64::ML3`, SkCpu.h:41) — явная ошибка:
/// растр базовых стадий отличается от растра Chrome на процессоре профиля побайтно.
pub(crate) fn ensure() {
    INIT.call_once(|| {
        #[cfg(target_arch = "x86_64")]
        assert!(
            ["avx2", "fma", "bmi1", "bmi2", "f16c"].iter().all(|f| host_has(f)),
            "untra: процессор хоста без AVX2+FMA+BMI+F16C — растр Skia не совпадёт с Chrome (ADR 122)"
        );
        skia_safe::graphics::init();
        // ADR 147: профиль не задан (библиотека без cli, тесты) — мерило Chrome x86-64; задан — ничего не
        // меняет. На других хостах растр от этого не зависит, и архитектура остаётся незаданной.
        #[cfg(target_arch = "aarch64")]
        let _ = untra_rasterarch::set_raster_arch(untra_rasterarch::Arch::X86_64);
    });
}

#[cfg(target_arch = "x86_64")]
fn host_has(feature: &str) -> bool {
    match feature {
        "avx2" => std::is_x86_feature_detected!("avx2"),
        "fma" => std::is_x86_feature_detected!("fma"),
        "bmi1" => std::is_x86_feature_detected!("bmi1"),
        "bmi2" => std::is_x86_feature_detected!("bmi2"),
        _ => std::is_x86_feature_detected!("f16c"),
    }
}
