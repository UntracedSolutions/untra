//! Растр Skia по архитектуре профиля (ADR 143, 145, 147). См. `SPEC.md`.
//!
//! На хосте aarch64 стадии конвейера и наложение строк N32 у NEON округляют не как x86; профиль
//! x86-64 должен давать пиксели x86. [`set_raster_arch`] выбирает функции один раз на процесс.
#![deny(unsafe_code)]

use std::sync::OnceLock;

// libskia (таблицы `SkOpts`) компонуется после нашей библиотеки, только если крейт загружен.
extern crate skia_bindings as _;

/// Архитектура, чьи результаты растра нужны (берётся из профиля вызывающим).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

static CHOSEN: OnceLock<Arch> = OnceLock::new();

/// Задаёт архитектуру растра процесса; вызывать до первого рисования Skia (таблицы стадий —
/// глобальные данные Skia, их читает каждый строящийся конвейер). Повтор с той же архитектурой —
/// `Ok`, с другой — `Err(уже заданная)`: один процесс — один профиль.
///
/// Хост aarch64: `X86_64` — стадии и наложение строк с результатами x86, `Aarch64` — родные NEON.
/// Другие хосты: ничего не меняется (родные стадии x86; стадий NEON на x86 нет).
pub fn set_raster_arch(arch: Arch) -> Result<(), Arch> {
    let got = *CHOSEN.get_or_init(|| {
        install(arch);
        arch
    });
    if got == arch { Ok(()) } else { Err(got) }
}

/// Заданная архитектура растра. `None` — ещё не задана, стадии пока родные; на хосте aarch64 `gfx` перед
/// первым рисованием задаёт `X86_64` (ADR 147).
pub fn raster_arch() -> Option<Arch> {
    CHOSEN.get().copied()
}

#[cfg(target_arch = "aarch64")]
fn install(arch: Arch) {
    #[allow(unsafe_code)]
    unsafe extern "C" {
        // build.rs: src/x86_stages.cpp; пишет только указатели `SkOpts`, аргументов нет.
        fn untra_rasterarch_use_x86();
    }
    if arch == Arch::X86_64 {
        // Единственный вызов — внутри `OnceLock::get_or_init`, до рисования (контракт выше).
        #[allow(unsafe_code)]
        unsafe {
            untra_rasterarch_use_x86();
        }
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn install(_: Arch) {}
