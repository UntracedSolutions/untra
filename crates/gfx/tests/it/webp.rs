//! Картинки WebP против Chrome for Testing 157 (linux): `tests/data/webp/*.png` — вырезки из снимка
//! страницы с теми же файлами в `img` на белом фоне (`README.md` рядом).

use untra_gfx::{DisplayList, Image, Item, Pixels, Rect, Rgba, Sampling, rasterize};

fn data(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/webp/{name}", env!("CARGO_MANIFEST_DIR"))).expect(name)
}

/// Картинка в натуральную величину на белом.
fn draw(bytes: &[u8]) -> Option<Pixels> {
    draw_on(bytes, Rgba::new(255, 255, 255, 255))
}

fn draw_on(bytes: &[u8], back: Rgba) -> Option<Pixels> {
    let image = Image::decode(bytes)?;
    let n = image.natural();
    let dest = Rect::new(0.0, 0.0, n.width?, n.height?);
    let items = vec![Item::Image { image, dest, clip: None, sampling: Sampling::Smooth }];
    Some(rasterize(&DisplayList { items }, dest, 1.0, Some(back)).expect("растр"))
}

/// Число пикселей, отличных от снимка Chrome, и наибольшая разница канала.
fn diff(webp: &[u8], chrome: &str) -> (usize, u8) {
    diff_on(webp, chrome, Rgba::new(255, 255, 255, 255))
}

fn diff_on(webp: &[u8], chrome: &str, back: Rgba) -> (usize, u8) {
    let (a, b) = (draw_on(webp, back).expect("WebP"), draw(&data(chrome)).expect("PNG"));
    assert_eq!((a.width(), a.height()), (b.width(), b.height()), "{chrome}: размер");
    let px = a.data().chunks(4).zip(b.data().chunks(4));
    px.filter(|(a, b)| a != b).fold((0, 0), |(n, max), (a, b)| {
        (n + 1, a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0).max(max))
    })
}

/// `RIFF` из блоков; длина в заголовке верна.
fn riff(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut body = b"WEBP".to_vec();
    for (tag, d) in chunks {
        body.extend_from_slice(*tag);
        body.extend_from_slice(&(d.len() as u32).to_le_bytes());
        body.extend_from_slice(d);
        body.resize(body.len() + (d.len() & 1), 0);
    }
    [b"RIFF".as_slice(), &(body.len() as u32).to_le_bytes(), &body].concat()
}

/// Блоки файла после `WEBP`.
fn chunks(b: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    let (mut at, mut out) = (12, Vec::new());
    while at + 8 <= b.len() {
        let size = u32::from_le_bytes(b[at + 4..at + 8].try_into().unwrap()) as usize;
        out.push((b[at..at + 4].try_into().unwrap(), b[at + 8..at + 8 + size].to_vec()));
        at += 8 + size + (size & 1);
    }
    out
}

/// `VP8X` с флагами и размером холста.
fn vp8x(flags: u8, w: u32, h: u32) -> Vec<u8> {
    let (w, h) = ((w - 1).to_le_bytes(), (h - 1).to_le_bytes());
    [&[flags, 0, 0, 0], &w[..3], &h[..3]].concat()
}

#[test]
fn matches_chrome() {
    for name in [
        "test2",                          // с потерями и ALPH
        "test3",                          // без потерь, альфа
        "red3x3-lossy",                   // VP8 без альфы
        "red3x3-lossless",                // VP8L без альфы
        "crbug.364830",                   // VP8X
        "RGB_noise_large_pixels_115x115", // VP8 нечётного размера: растяжение цветности
        "webp-animated",                  // первый кадр
        "webp-color-profile-lossy-alpha", // ICC
    ] {
        assert_eq!(diff(&data(&format!("{name}.webp")), &format!("{name}.png")), (0, 0), "{name}");
    }
}

/// Профиль ICC у анимации Chrome не применяет (`UpdateDemuxer` снимает `ICCP_FLAG`).
#[test]
fn animation_ignores_icc() {
    assert_eq!(diff(&data("webp-animated-icc-xmp.webp"), "x-f0-webp-animated-icc-xmp.png"), (0, 0));
}

/// Без флага альфы в `VP8X` Chrome не умножает цвет пикселей `VP8L` на альфу и смешивает его как уже
/// умноженный.
#[test]
fn still_alpha_follows_header_flag() {
    let src = data("test3.webp");
    let n = Image::decode(&src).unwrap().natural();
    let head = vp8x(0, n.width.unwrap() as u32, n.height.unwrap() as u32);
    let c = chunks(&src);
    let vp8l = &c.iter().find(|(t, _)| t == b"VP8L").expect("VP8L").1;
    assert_eq!(diff(&riff(&[(b"VP8X", &head), (b"VP8L", vp8l)]), "x-noflag-vp8l.png"), (0, 0));
}

/// Альфа по флагу `VP8X` на белом и на чёрном: без флага Chrome не умножает цвет ни у анимации, ни у
/// неподвижной картинки без профиля или с профилем sRGB, а перевод из другого профиля умножает; `ALPH` неподвижной
/// без флага отбрасывается, у анимации — нет.
#[test]
fn alpha_flag_animation_and_icc() {
    let mut bad = Vec::new();
    for name in [
        "anim-flag-vp8l",
        "anim-noflag-vp8l",
        "anim-noflag-vp8l-sub", // кадр меньше холста
        "anim-noflag-alph",
        "icc-srgb-noflag-vp8l",
        "icc-srgb-noflag-alph",
        "icc-gamma-noflag-vp8l",
        "icc-gamma-noflag-alph",
        "icc-p3-para-noflag",
    ] {
        for (back, c) in [("white", 255), ("black", 0)] {
            let d = diff_on(&data(&format!("{name}.webp")), &format!("{name}-{back}.png"), Rgba::new(c, c, c, 255));
            if d != (0, 0) {
                bad.push((name, back, d));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

/// Ориентацию EXIF Chrome в WebP не читает: `x-exif*` на снимке равны исходной картинке.
#[test]
fn exif_orientation_is_ignored() {
    let src = data("RGB_noise_large_pixels_115x115.webp");
    let c = chunks(&src);
    let vp8 = &c.iter().find(|(t, _)| t == b"VP8 ").expect("VP8").1;
    // TIFF с одним полем 0x0112 = 6 (поворот на 90°).
    let exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
    let file = riff(&[(b"VP8X", &vp8x(0x08, 115, 115)), (b"VP8 ", vp8), (b"EXIF", exif)]);
    assert_eq!(diff(&file, "RGB_noise_large_pixels_115x115.png"), (0, 0));
}

/// Обрезанный файл Chrome не рисует, даже если кадр цел; лишние байты и блоки — не помеха.
#[test]
fn truncated_file_is_not_drawn() {
    let src = data("RGB_noise_large_pixels_115x115.webp");
    for cut in [src.len() / 2, src.len() - 1, 30, 14, 8, 0] {
        assert!(Image::decode(&src[..cut]).is_none(), "первые {cut} байт");
    }
    let png = "RGB_noise_large_pixels_115x115.png";
    assert_eq!(diff(&[&src[..], b"tail"].concat(), png), (0, 0));
    // `RIFF` длиннее файла: за кадром лишний блок — кадр рисуется, нет его — нет.
    let mut long = src.clone();
    let size = u32::from_le_bytes(src[4..8].try_into().unwrap()) + 100;
    long[4..8].copy_from_slice(&size.to_le_bytes());
    assert!(Image::decode(&long).is_none());
    long.extend_from_slice(b"IART\x04\0\0\0abcd");
    assert_eq!(diff(&long, png), (0, 0));
}
