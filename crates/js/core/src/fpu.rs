//! Режим FPU потока с семантикой NaN x86 на aarch64 (FEAT_AFP, бит FPCR.AH).
//!
//! При FPCR.AH=1 арифметика aarch64 порождает и распространяет NaN как x86
//! (умолчательный NaN `0xfff8…`, при двух NaN — первый операнд), а FNEG/FABS
//! знак NaN не меняют и FMAX/FMIN возвращают второй операнд при NaN и двух
//! нулях. V8 со сборкой `packaging/v8/arm64-ah-safe-fp.patch` на месте этих
//! инструкций выдаёт последовательности x64, верные при обоих значениях AH.
//! Бит действует только на поток, который его поставил.
//!
//! Режим процесса ([`configure`]) выбирает архитектура профиля: x86-64 на
//! хосте aarch64 с FEAT_AFP и V8 с патчем — AH=1 на каждом потоке изолята
//! (`Runtime`) и на потоках пула платформы V8; иначе FPCR не трогается.

use std::ffi::c_void;
use std::sync::{Arc, Barrier, Mutex, OnceLock, PoisonError};

/// Режим FPU страниц процесса (ADR 143).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// FPCR не трогается: профиль не x86-64 (или режим не задан), либо хост не aarch64.
    Native,
    /// Профиль x86-64 на aarch64: FPCR.AH=1 на потоках изолятов и пула V8 — NaN как у x86.
    X86Nan,
    /// Профиль x86-64 на aarch64 без FEAT_AFP: биты NaN — aarch64 (утечка).
    NoAfp,
    /// Профиль x86-64 на aarch64 с FEAT_AFP, но V8 без патча AH-безопасной
    /// кодогенерации: AH=1 нарушил бы семантику JS, биты NaN — aarch64 (утечка).
    V8Unpatched,
}

/// Режим процесса: (профиль x86-64, режим).
static MODE: OnceLock<(bool, Mode)> = OnceLock::new();
/// Потоки пула платформы V8 получили AH=1.
static ARMED: Mutex<bool> = Mutex::new(false);

/// Режим FPU процесса по архитектуре профиля (`x86_profile` — профиль x86-64).
/// Первый вызов решает на весь процесс; повтор с тем же `x86_profile` — `Ok`,
/// с другим — `Err(режим)`: один процесс — один профиль. Первый вызов — до
/// `init` (паника иначе): пул платформы V8 получает бит в `init`, до любого
/// изолята; позже его задачи с барьером могли бы ждать потоки, занятые работой
/// изолятов. Поток изолята ставит бит при создании `Runtime`.
pub fn configure(x86_profile: bool) -> Result<Mode, Mode> {
    let &(x86, mode) = MODE.get_or_init(|| {
        assert!(
            crate::runtime::platform_ptr().is_none(),
            "fpu::configure: первый вызов — до untra_js::init (пул платформы V8 получает FPCR.AH при запуске)"
        );
        (x86_profile, select(x86_profile))
    });
    if x86 != x86_profile {
        return Err(mode);
    }
    Ok(mode)
}

fn select(x86_profile: bool) -> Mode {
    if !x86_profile || !cfg!(target_arch = "aarch64") {
        Mode::Native
    } else if !afp_supported() {
        Mode::NoAfp
    } else if !v8_ah_safe() {
        Mode::V8Unpatched
    } else {
        Mode::X86Nan
    }
}

/// Режим процесса; до [`configure`] — `Native`.
pub fn mode() -> Mode {
    MODE.get().map_or(Mode::Native, |m| m.1)
}

/// Скомпонован ли V8 с `packaging/v8/arm64-ah-safe-fp.patch`: метку патча
/// находит `build.rs` в архиве `RUSTY_V8_ARCHIVE` (cfg `untra_v8_ah_safe`), а
/// сильная ссылка на неё здесь не даёт скомпоновать архив без неё.
pub fn v8_ah_safe() -> bool {
    imp::v8_ah_safe()
}

/// Поток изолята: AH=1 в режиме `X86Nan`, иначе FPCR не трогается.
pub(crate) fn enter_thread() {
    if mode() == Mode::X86Nan {
        imp::set_ah(true);
    }
}

/// Потоки пула платформы V8 (фоновая компиляция, сборщик) — AH=1 в режиме
/// `X86Nan`; зовёт `init_with_flags` сразу после создания платформы.
pub(crate) fn arm_platform_workers() {
    if mode() != Mode::X86Nan {
        return;
    }
    let Some(platform) = crate::runtime::platform_ptr() else { return };
    let mut armed = ARMED.lock().unwrap_or_else(PoisonError::into_inner);
    if !*armed {
        on_platform_workers(platform, || {
            imp::set_ah(true);
            true
        });
        *armed = true;
    }
}

unsafe extern "C" {
    fn untra_platform_worker_threads(platform: *mut c_void) -> std::ffi::c_int;
    fn untra_platform_post_worker_task(platform: *mut c_void, f: extern "C" fn(*mut c_void), data: *mut c_void);
}

struct Each {
    f: fn() -> bool,
    out: Mutex<Vec<bool>>,
    barrier: Barrier,
}

extern "C" fn each_trampoline(data: *mut c_void) {
    // SAFETY: `data` — `Arc::into_raw` из `on_platform_workers`, одна задача — одна ссылка.
    let each = unsafe { Arc::from_raw(data.cast::<Each>()) };
    let r = (each.f)();
    each.out.lock().unwrap_or_else(PoisonError::into_inner).push(r);
    // Поток ждёт, пока задачу не возьмут все потоки пула: второй он не возьмёт.
    each.barrier.wait();
}

/// `f` на каждом потоке пула платформы V8 ровно один раз; результаты — по потокам.
/// Ждёт, пока все потоки пула не исполнят `f`.
pub(crate) fn on_platform_workers(platform: *mut c_void, f: fn() -> bool) -> Vec<bool> {
    // SAFETY: `platform` — живая платформа процесса (`runtime::PLATFORM`, не уничтожается).
    let n = usize::try_from(unsafe { untra_platform_worker_threads(platform) }).unwrap_or(0);
    let each = Arc::new(Each { f, out: Mutex::new(Vec::with_capacity(n)), barrier: Barrier::new(n + 1) });
    for _ in 0..n {
        let data = Arc::into_raw(each.clone()).cast_mut().cast::<c_void>();
        // SAFETY: платформа жива; задача владеет одной ссылкой `Arc` и отдаёт её в `each_trampoline`.
        unsafe { untra_platform_post_worker_task(platform, each_trampoline, data) };
    }
    each.barrier.wait();
    std::mem::take(&mut *each.out.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Есть ли у хоста FEAT_AFP (на не-aarch64 — нет).
pub fn afp_supported() -> bool {
    imp::supported()
}

/// FPCR.AH текущего потока; `None` — FEAT_AFP нет.
pub fn ah() -> Option<bool> {
    imp::supported().then(imp::ah)
}

/// Ставит FPCR.AH текущего потока; `false` — FEAT_AFP нет, FPCR не тронут.
///
/// # Safety
/// `on = true` — только если V8 процесса собран с патчем AH-безопасной
/// кодогенерации: иначе его JIT и встроенные функции при AH=1 нарушают
/// семантику JS и wasm (`Math.max(NaN, 1)` — `1`). Кроме того, весь
/// машинный код потока (Rust, C++ V8) исполняется с AH=1: LLVM считает
/// FNEG/FABS побитовыми и сводит к ним и `-x`, и операции над битами знака,
/// поэтому знак NaN в таком коде может отличаться от x86. Звать до входа в
/// изолят на этом потоке; потоки платформы V8 (фоновая компиляция) бит не
/// наследуют.
pub unsafe fn set_ah(on: bool) -> bool {
    if !imp::supported() {
        return false;
    }
    imp::set_ah(on);
    true
}

#[cfg(target_arch = "aarch64")]
mod imp {
    use std::sync::OnceLock;

    const AH: u64 = 1 << 1;

    pub(super) fn supported() -> bool {
        static S: OnceLock<bool> = OnceLock::new();
        *S.get_or_init(detect)
    }

    #[cfg(target_os = "macos")]
    fn detect() -> bool {
        unsafe extern "C" {
            fn sysctlbyname(
                name: *const std::ffi::c_char,
                oldp: *mut std::ffi::c_void,
                oldlenp: *mut usize,
                newp: *mut std::ffi::c_void,
                newlen: usize,
            ) -> std::ffi::c_int;
        }
        let mut v: u32 = 0;
        let mut len = std::mem::size_of::<u32>();
        // SAFETY: имя — строка с NUL, буфер и его длина — свои переменные.
        let rc = unsafe {
            sysctlbyname(c"hw.optional.arm.FEAT_AFP".as_ptr(), (&raw mut v).cast(), &mut len, std::ptr::null_mut(), 0)
        };
        rc == 0 && v == 1
    }

    #[cfg(target_os = "linux")]
    fn detect() -> bool {
        unsafe extern "C" {
            fn getauxval(t: std::ffi::c_ulong) -> std::ffi::c_ulong;
        }
        const AT_HWCAP2: std::ffi::c_ulong = 26;
        const HWCAP2_AFP: std::ffi::c_ulong = 1 << 20;
        // SAFETY: `getauxval` без побочных действий.
        unsafe { getauxval(AT_HWCAP2) & HWCAP2_AFP != 0 }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn detect() -> bool {
        false
    }

    #[cfg(untra_v8_ah_safe)]
    pub(super) fn v8_ah_safe() -> bool {
        unsafe extern "C" {
            /// `const uint32_t` патча V8 (`macro-assembler-arm64.cc`), равна 1.
            static untra_v8_arm64_ah_safe_fp: u32;
        }
        // SAFETY: константа V8, только чтение; без неё архив не компонуется.
        unsafe { std::ptr::read_volatile(&raw const untra_v8_arm64_ah_safe_fp) == 1 }
    }

    #[cfg(not(untra_v8_ah_safe))]
    pub(super) fn v8_ah_safe() -> bool {
        false
    }

    pub(super) fn ah() -> bool {
        let v: u64;
        // SAFETY: чтение FPCR своего потока.
        unsafe { std::arch::asm!("mrs {0}, fpcr", out(reg) v, options(nomem, nostack)) };
        v & AH != 0
    }

    pub(super) fn set_ah(on: bool) {
        let mut v: u64;
        // SAFETY: FPCR своего потока; бит AH есть (FEAT_AFP проверен в `set_ah`).
        // Без `nomem`: запись FPCR не переставляется с окружающей арифметикой.
        unsafe {
            std::arch::asm!("mrs {0}, fpcr", out(reg) v, options(nostack));
            v = if on { v | AH } else { v & !AH };
            std::arch::asm!("msr fpcr, {0}", in(reg) v, options(nostack));
        }
    }
}

#[cfg(not(target_arch = "aarch64"))]
mod imp {
    pub(super) fn supported() -> bool {
        false
    }
    pub(super) fn ah() -> bool {
        false
    }
    pub(super) fn set_ah(_: bool) {}
    pub(super) fn v8_ah_safe() -> bool {
        false
    }
}
