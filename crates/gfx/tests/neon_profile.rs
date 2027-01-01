//! Профиль aarch64 на хосте ARM64: растр Skia остаётся родным NEON (ADR 145). Отдельный
//! бинарь — отдельный процесс: архитектура растра задаётся один раз на процесс, а `tests/it` — процесс
//! профиля x86-64.
#![cfg(target_arch = "aarch64")]

use untra_gfx::{Canvas2D, Color, Style};
use untra_profile::types::Arch;

/// lowp `multiply` над непрозрачным: `div255(s*d)`, s = 100, d = 200, v = 20000: у NEON точное деление
/// `(v+128+((v+128)>>8))>>8` = 78, у x86 `(v+255)>>8` = 79 (пара — `it::canvas::lowp_div255_like_x86`).
#[test]
fn aarch64_profile_keeps_neon_div255() {
    untra_gfx::set_raster_arch(Arch::Aarch64).unwrap();
    assert!(untra_gfx::set_raster_arch(Arch::X86_64).is_err(), "второй профиль в том же процессе");
    let mut c = Canvas2D::new(4, 4).unwrap();
    c.set_fill_style(Style::Color(Color::rgba(200, 200, 200, 1.0)));
    c.fill_rect(0.0, 0.0, 4.0, 4.0);
    assert!(c.set_composite("multiply"));
    c.set_fill_style(Style::Color(Color::rgba(100, 100, 100, 1.0)));
    c.fill_rect(0.0, 0.0, 4.0, 4.0);
    assert_eq!(&c.snapshot().unwrap().data()[..4], &[78, 78, 78, 255]);
}
