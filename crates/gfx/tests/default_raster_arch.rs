//! Архитектура растра без вызова `set_raster_arch` (ADR 147). Отдельный бинарь с одним тестом: архитектура
//! задаётся один раз на процесс.

use untra_gfx::Canvas2D;
use untra_profile::types::Arch;

/// Первое рисование: на хосте aarch64 задаёт x86-64 — профиль aarch64 после него отвергается; на других
/// хостах архитектура остаётся незаданной, и её по-прежнему задаёт первый вызов, любой.
#[test]
fn first_drawing_sets_x86_only_on_aarch64() {
    Canvas2D::new(4, 4).unwrap();
    if cfg!(target_arch = "aarch64") {
        assert!(untra_gfx::set_raster_arch(Arch::Aarch64).is_err());
        assert_eq!(untra_gfx::set_raster_arch(Arch::X86_64), Ok(()));
    } else {
        assert_eq!(untra_gfx::set_raster_arch(Arch::Aarch64), Ok(()));
        assert!(untra_gfx::set_raster_arch(Arch::X86_64).is_err());
    }
}
