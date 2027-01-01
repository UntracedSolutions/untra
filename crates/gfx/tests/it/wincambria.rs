//! Cambria: встроенный растр на 13/16 px даёт целые продвижения (Skia DirectWrite GDI_CLASSIC).
//! Шрифты — из каталога `UNTRA_FONTS_DIR`.

use untra_gfx::{FontQuery, Fonts, TextAlign, TextBaseline, TextLayout};

fn width(family: &str, size: f32, text: &str) -> f32 {
    let dir =
        std::path::PathBuf::from(std::env::var_os("UNTRA_FONTS_DIR").expect("UNTRA_FONTS_DIR"));
    let profile = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/windows-x64-cft157-ref.json"
    ))
    .unwrap();
    let prof = untra_profile::load(&profile).unwrap();
    let fonts = Fonts::with_dir(&prof.fonts, &dir)
        .unwrap()
        .windows_rules(true);
    let f = fonts
        .font(&FontQuery {
            families: &[family],
            size_px: size,
            weight: 400,
            italic: false,
        })
        .unwrap();
    let layout = TextLayout {
        align: TextAlign::Start,
        baseline: TextBaseline::Alphabetic,
        rtl: false,
    };
    f.measure_text(text, layout).width as f32
}

#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn cambria_13_integer_advances() {
    assert_eq!(width("Cambria", 13.0, "iiiiiiiiii"), 40.0);
    assert_eq!(width("Cambria", 13.0, "0123456789"), 70.0);
    assert_eq!(width("Cambria", 13.0, "WWWWWWWWWW"), 120.0);
    assert_eq!(width("Cambria", 13.0, "a b  c"), 28.0);
}

#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn cambria_16_integer_advances() {
    assert_eq!(width("Cambria", 16.0, "0123456789"), 90.0);
}

#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn cambria_without_strike_and_calibri_fractional() {
    for (fam, size) in [("Cambria", 23.5), ("Cambria", 14.0), ("Calibri", 13.0)] {
        let w = width(fam, size, "0123456789");
        assert!(w.fract().abs() > 1e-3, "{fam} {size}: {w}");
    }
}
