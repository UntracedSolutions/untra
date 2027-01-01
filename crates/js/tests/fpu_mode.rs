//! Режим FPU процесса (`fpu::configure`, ADR 143): профиль x86-64 на aarch64 с FEAT_AFP и V8 с
//! патчем — FPCR.AH=1 на потоке каждого `Runtime` и на каждом потоке пула платформы V8 (задачи,
//! исполненные на пуле, читают FPCR); поток без `Runtime` не трогается. Иначе AH не ставится нигде.
//! Своя программа теста: режим — один на процесс.
#![forbid(unsafe_code)]

use untra_js_core::fpu::{self, Mode};
use untra_js_core::glue;

fn runtime_thread_ah() -> Option<bool> {
    std::thread::spawn(|| {
        let _rt = untra_js::Runtime::new();
        fpu::ah()
    })
    .join()
    .unwrap()
}

#[test]
fn x86_profile_sets_ah_on_isolate_and_platform_threads() {
    // Режим до запуска V8: пул платформы получает бит в `init`.
    let mode = fpu::configure(true).unwrap();
    let want = if !cfg!(target_arch = "aarch64") {
        Mode::Native
    } else if !fpu::afp_supported() {
        Mode::NoAfp
    } else if !fpu::v8_ah_safe() {
        Mode::V8Unpatched
    } else {
        Mode::X86Nan
    };
    assert_eq!(mode, want);
    assert_eq!(fpu::mode(), want);
    // Один процесс — один профиль.
    assert_eq!(fpu::configure(false), Err(want));
    assert_eq!(fpu::configure(true), Ok(want));
    glue::init_with_flags("");

    let on = want == Mode::X86Nan;
    if !on {
        eprintln!("ПРОПУСК FPCR.AH=1: режим {want:?} (FEAT_AFP: {}, V8 с патчем: {})", fpu::afp_supported(), fpu::v8_ah_safe());
    }
    let afp = fpu::afp_supported().then_some(on);
    let pool = untra_js::testing::platform_workers_ah();
    assert!(!pool.is_empty(), "пул платформы V8 пуст");
    assert!(pool.iter().all(|&ah| ah == on), "AH потоков пула: {pool:?}, ждали {on}");
    assert_eq!(runtime_thread_ah(), afp, "поток Runtime");
    // Поток без изолята — FPCR по умолчанию.
    assert_eq!(std::thread::spawn(fpu::ah).join().unwrap(), fpu::afp_supported().then_some(false));
}
