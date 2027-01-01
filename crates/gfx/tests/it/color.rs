//! Профили и пометки цвета PNG и JPEG против Chrome for Testing 157 (linux): `tests/data/color/*.chrome.png` —
//! вырезки из снимка страницы с теми же файлами в `img` (`README.md` рядом).

use untra_gfx::{DisplayList, Image, Item, Pixels, Rect, Rgba, Sampling, rasterize};

fn data(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/color/{name}", env!("CARGO_MANIFEST_DIR"))).expect(name)
}

fn draw(name: &str, back: u8) -> Pixels {
    let image = Image::decode(&data(name)).expect(name);
    let n = image.natural();
    let dest = Rect::new(0.0, 0.0, n.width.unwrap(), n.height.unwrap());
    let items = vec![Item::Image { image, dest, clip: None, sampling: Sampling::Smooth }];
    rasterize(&DisplayList { items }, dest, 1.0, Some(Rgba::new(back, back, back, 255))).expect("растр")
}

/// Число пикселей, отличных от снимка, и наибольшая разница канала.
fn diff(ours: &[u8], chrome: &[u8]) -> (usize, u8) {
    assert_eq!(ours.len(), chrome.len(), "размер");
    ours.chunks(4).zip(chrome.chunks(4)).filter(|(a, b)| a != b).fold((0, 0), |(n, max), (a, b)| {
        (n + 1, a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0).max(max))
    })
}

/// На белом (верх снимка) и на чёрном (низ).
#[test]
fn png_colors_match_chrome() {
    let mut bad = Vec::new();
    for name in [
        "icc-p3",       // матрица и параметрическая кривая
        "icc-spin",     // каналы переставлены
        "pal-p3",       // палитра с прозрачностью
        "gray-p3",      // профиль RGB у серой не действует
        "rgba16-p3",    // 16 бит
        "gama45",       // одна gAMA ≈ 1/2.2 не действует
        "gama55",
        "gama100",
        "gama45-p3",    // gAMA с cHRM действует и при 1/2.2
        "gama45-s",
        "chrm-p3",      // cHRM без gAMA не действует
        "gray-gama100",
        "pal-gama100",
        "srgb-gama100", // sRGB важнее gAMA
        // Из повторных пометок действует первая.
        "dup-gama45-gama100",
        "dup-gama100-gama45",
        "dup-gama45-p3-s",
        "dup-chrm-p3-s",
    ] {
        let ours = [draw(&format!("{name}.png"), 255), draw(&format!("{name}.png"), 0)];
        let ours = [ours[0].data(), ours[1].data()].concat();
        let d = diff(&ours, draw(&format!("{name}.chrome.png"), 255).data());
        if d != (0, 0) {
            bad.push((name, d));
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

/// Файлы тестов Blink с встроенным профилем.
#[test]
fn blink_files_match_chrome() {
    let mut bad = Vec::new();
    for name in [
        "small-square-with-colorspin-profile.jpg",
        "ycbcr-420-custom-color-profile.jpg",
        "palatted-color-png-gamma-one-color-profile.png",
        "color-checker-adobe-color-profile.png",
    ] {
        let d = diff(draw(name, 255).data(), draw(&format!("{name}.chrome.png"), 255).data());
        if d != (0, 0) {
            bad.push((name, d));
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}
