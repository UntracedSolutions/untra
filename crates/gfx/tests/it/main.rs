//! Тесты untra-gfx одним бинарником: модуль — бывший файл `tests/<имя>.rs`.
//! Бинарь — процесс профиля x86-64: эталоны пикселей сняты с Chrome x86, тест со сверкой вызывает
//! [`x86_raster`] до рисования. Родной растр профиля aarch64 — отдельный бинарь `tests/neon_profile.rs`.

#[path = "../../src/testfonts.rs"]
mod testfonts;
mod bitmap;
mod canvas;
mod canvas_text;
mod decoration;
mod color;
mod dwmask_bench;
mod effects;
mod emoji;
mod fontdir;
mod fontindex_cache;
mod fp_geom;
mod gradient;
mod nonsep_blend;
mod raster;
mod robust_fonts;
mod rounded;
mod scrollbar;
mod shadow;
mod show;
mod spacing;
mod svg;
mod text;
mod webfont;
mod webp;
mod wincambria;
mod winhinting;
mod winmetrics;

/// Растр как у профиля x86-64 (ADR 145); на хосте x86-64 ничего не меняет.
pub fn x86_raster() {
    untra_gfx::set_raster_arch(untra_profile::types::Arch::X86_64).unwrap();
}
