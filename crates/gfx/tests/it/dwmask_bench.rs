//! Стоимость отрисовки текстовой страницы профилем Windows (маска глифа DirectWrite):
//! `UNTRA_FONTS_DIR=... cargo test --release -p untra-gfx --test it dwmask_bench -- --ignored --nocapture`.

use std::time::Instant;
use untra_gfx::{DisplayList, FontQuery, Fonts, Item, Rect, Rgba, Spacing, rasterize};

const TEXT: &str = "The quick brown fox jumps over the lazy dog while an encyclopedia article describes \
history, geography, economy and culture of a region in several sections with references 1-234.";

#[test]
#[ignore = "замер; нужен UNTRA_FONTS_DIR"]
fn text_page_raster_cost() {
    let dir = std::path::PathBuf::from(std::env::var_os("UNTRA_FONTS_DIR").expect("UNTRA_FONTS_DIR"));
    let profile = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json"))
        .unwrap();
    let fonts = Fonts::with_dir(&untra_profile::load(&profile).unwrap().fonts, &dir).unwrap().windows_rules(true);
    let font = |fam: &'static str, px: f32| {
        fonts.font(&FontQuery { families: &[fam], size_px: px, weight: 400, italic: false }).unwrap()
    };
    let faces = [font("Arial", 14.0), font("Times New Roman", 16.0), font("Arial", 13.0), font("Georgia", 15.0)];
    let mut items = Vec::new();
    let mut y = 20.0;
    for line in 0..150 {
        let f = &faces[line % faces.len()];
        let start = (line * 7) % 40;
        items.push(Item::Text {
            font: f.clone(),
            text: TEXT[start..].to_string(),
            x: 8.0 + (line % 4) as f32 * 0.25,
            baseline: y,
            color: Rgba::new(32, 33, 34, 255),
            spacing: Spacing::default(),
        });
        y += 19.0;
    }
    let list = DisplayList { items };
    let clip = Rect::new(0.0, 0.0, 1000.0, y + 10.0);
    let t = Instant::now();
    rasterize(&list, clip, 1.0, Some(Rgba::new(255, 255, 255, 255))).unwrap();
    let cold = t.elapsed();
    let n = 20;
    let t = Instant::now();
    for _ in 0..n {
        rasterize(&list, clip, 1.0, Some(Rgba::new(255, 255, 255, 255))).unwrap();
    }
    let warm = t.elapsed() / n;
    println!("BENCH text page 150 lines: cold {:.2} ms, warm {:.2} ms", cold.as_secs_f64() * 1e3, warm.as_secs_f64() * 1e3);
}
