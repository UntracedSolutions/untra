//! Преобразования `createImageBitmap`: поворот EXIF, отражение, вырезка, растягивание, битые байты.
//! Ожидания — определение ориентаций EXIF и Blink
//! platform/graphics/static_bitmap_image_transform.cc, image_orientation.cc.

use untra_gfx::{
    BitmapImage, DisplayList, Filter, Image, IntRect, Item, Orientation, Pixels, Rect, Rgba, Sampling, encode_jpeg, encode_png, rasterize,
};

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];
/// Плитка исходного растра: ширина и высота различны, чтобы поворот был виден в размере.
const TILE: (u32, u32) = (32, 16);

/// Растр `w`×`h` из функции цвета пикселя.
fn pixels(w: u32, h: u32, color: impl Fn(u32, u32) -> [u8; 4]) -> Pixels {
    let data = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).flat_map(|(x, y)| color(x, y)).collect();
    Pixels::new(w, h, data).expect("растр")
}

/// JPEG из плиток `R G / B W` с тегом ориентации EXIF.
fn tiles(orientation: u8) -> Vec<u8> {
    let px = pixels(TILE.0 * 2, TILE.1 * 2, |x, y| [[RED, GREEN], [BLUE, WHITE]][(y / TILE.1) as usize][(x / TILE.0) as usize]);
    let jpeg = encode_jpeg(&px, 100).expect("JPEG");
    // APP1: TIFF с одной записью 0x0112 (SHORT).
    let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
    exif.extend([orientation, 0, 0, 0, 0, 0, 0]);
    let mut out = jpeg[..2].to_vec();
    out.extend([0xff, 0xe1]);
    out.extend((exif.len() as u16 + 2).to_be_bytes());
    out.extend(exif);
    out.extend(&jpeg[2..]);
    out
}

/// Буква цвета пикселя; `.` — прозрачный.
fn letter(px: &Pixels, x: u32, y: u32) -> char {
    let c = px.pixel(x, y).expect("пиксель");
    let on = |v: u8| v > 127;
    match (on(c.r), on(c.g), on(c.b), c.a) {
        (false, false, false, 0) => '.',
        (true, false, false, 255) => 'R',
        (false, true, false, 255) => 'G',
        (false, false, true, 255) => 'B',
        (true, true, true, 255) => 'W',
        _ => '?',
    }
}

/// Размер и буквы середин клеток `cols`×`rows`.
fn grid(px: &Pixels, cols: u32, rows: u32) -> String {
    let at = |i: u32, n: u32, side: u32| (2 * i + 1) * side / (2 * n);
    let line = |r| (0..cols).map(|c| letter(px, at(c, cols, px.width()), at(r, rows, px.height()))).collect::<String>();
    format!("{}x{} {}", px.width(), px.height(), (0..rows).map(line).collect::<Vec<_>>().join("/"))
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> IntRect {
    IntRect { x, y, w, h }
}

/// Вся картинка в свой размер.
fn whole(i: &BitmapImage, flip: bool, premultiply: bool) -> Pixels {
    let (w, h) = i.size();
    i.transform(rect(0, 0, w, h), (w, h), flip, premultiply, Filter::Nearest).expect("растр")
}

#[test]
fn exif_orientations() {
    let want = [
        (1, "64x32 RG/BW", "64x32 BW/RG"),
        (2, "64x32 GR/WB", "64x32 WB/GR"),
        (3, "64x32 WB/GR", "64x32 GR/WB"),
        (4, "64x32 BW/RG", "64x32 RG/BW"),
        (5, "32x64 RB/GW", "32x64 GW/RB"),
        (6, "32x64 BR/WG", "32x64 WG/BR"),
        (7, "32x64 WG/BR", "32x64 BR/WG"),
        (8, "32x64 GW/RB", "32x64 RB/GW"),
    ];
    for (orientation, plain, flipped) in want {
        let i = BitmapImage::decode(&tiles(orientation), true, true).expect("JPEG");
        assert_eq!(i.raw_size(), (64, 32), "{orientation}");
        for premultiply in [true, false] {
            assert_eq!(grid(&whole(&i, false, premultiply), 2, 2), plain, "{orientation} {premultiply}");
            assert_eq!(grid(&whole(&i, true, premultiply), 2, 2), flipped, "{orientation} flipY {premultiply}");
        }
    }
}

/// Без премультипликации отражение повёрнутой картинки не трогает последнюю строку растра
/// (`FlipSkPixmapInPlace`, static_bitmap_image_transform.cc:39): у ориентации 6 это левый столбец.
#[test]
fn unpremultiplied_flip_keeps_last_raw_row() {
    let i = BitmapImage::decode(&tiles(6), true, true).expect("JPEG");
    let column = |px: &Pixels| [16, 48].map(|y| letter(px, 0, y)).iter().collect::<String>();
    assert_eq!(column(&whole(&i, true, true)), "WB");
    assert_eq!(column(&whole(&i, true, false)), "BW");
}

/// Вырезка повёрнутой картинки: `ComputeSubsetParameters` берёт `TransformFromDefault`, у 6 и 8 —
/// противоположную сторону, у остальных — ту, что видна.
#[test]
fn exif_crop() {
    for (orientation, want) in [(5, "16x64 R/G"), (6, "16x64 R/G"), (7, "16x64 W/B"), (8, "16x64 W/B")] {
        let i = BitmapImage::decode(&tiles(orientation), true, true).expect("JPEG");
        for premultiply in [true, false] {
            let px = i.transform(rect(0, 0, 16, 64), (16, 64), false, premultiply, Filter::Nearest).expect("растр");
            assert_eq!(grid(&px, 1, 2), want, "{orientation} {premultiply}");
        }
    }
}

/// Повёрнутые пиксели с ориентацией ведут себя как исходная картинка: целиком и вырезкой.
#[test]
fn oriented_pixels_match_the_source() {
    for n in 1..=8 {
        for premultiply in [true, false] {
            let i = BitmapImage::decode(&tiles(n), premultiply, true).expect("JPEG");
            assert_eq!((i.orientation().exif(), Orientation::from_exif(n)), (n, Some(i.orientation())));
            let again = BitmapImage::from_oriented(&whole(&i, false, premultiply), premultiply, i.orientation()).expect("картинка");
            assert_eq!((again.raw_size(), again.size()), (i.raw_size(), i.size()), "{n}");
            for (r, dest) in [(rect(0, 0, i.size().0, i.size().1), i.size()), (rect(0, 0, 16, 24), (16, 24)), (rect(-4, 8, 20, 24), (20, 24))] {
                let cut = |i: &BitmapImage| i.transform(r, dest, false, premultiply, Filter::Nearest).expect("растр");
                assert!(cut(&again) == cut(&i), "{n} {premultiply} {r:?}");
            }
        }
    }
    assert!([0, 9, 255].into_iter().all(|n| Orientation::from_exif(n).is_none()));
}

/// Часть растра; выход за край и пустая — `None`.
#[test]
fn pixels_part() {
    let px = pixels(3, 2, |x, y| [x as u8, y as u8, 0, 255]);
    let part = px.part(rect(1, 1, 2, 1)).expect("часть");
    assert_eq!((part.width(), part.height(), part.data()), (2, 1, &[1, 1, 0, 255, 2, 1, 0, 255][..]));
    for bad in [rect(-1, 0, 1, 1), rect(2, 0, 2, 1), rect(0, 1, 1, 2), rect(0, 0, 0, 1)] {
        assert!(px.part(bad).is_none(), "{bad:?}");
    }
}

/// Вне картинки — прозрачный чёрный; целиком мимо — весь растр такой.
#[test]
fn crop_outside() {
    let i = BitmapImage::from_pixels(&pixels(2, 2, |x, _| if x == 0 { RED } else { GREEN }), true).expect("картинка");
    for premultiply in [true, false] {
        let cut = |r: IntRect| {
            let px = i.transform(r, (r.w, r.h), false, premultiply, Filter::Nearest).expect("растр");
            grid(&px, px.width(), px.height())
        };
        assert_eq!(cut(rect(-1, -1, 4, 3)), "4x3 ..../.RG./.RG.", "{premultiply}");
        assert_eq!(cut(rect(5, 5, 2, 1)), "2x1 ..", "{premultiply}");
        assert_eq!(cut(rect(-9, 0, 2, 1)), "2x1 ..", "{premultiply}");
    }
    assert!(i.transform(rect(0, 0, 0, 1), (1, 1), false, true, Filter::Nearest).is_none());
    assert!(i.transform(rect(0, 0, 1, 1), (0, 1), false, true, Filter::Nearest).is_none());
    // Больше `i32::MAX` байт растр не выделяется.
    assert!(i.transform(rect(0, 0, 2, 2), (40_000, 40_000), false, true, Filter::Nearest).is_none());
}

/// Ближайший сосед повторяет пиксели, остальные качества смешивают соседние.
#[test]
fn resize_filters() {
    let i = BitmapImage::from_pixels(&pixels(2, 1, |x, _| if x == 0 { RED } else { BLUE }), true).expect("картинка");
    for premultiply in [true, false] {
        let row = |f| i.transform(rect(0, 0, 2, 1), (8, 1), false, premultiply, f).expect("растр");
        assert_eq!(grid(&row(Filter::Nearest), 8, 1), "8x1 RRRRBBBB", "{premultiply}");
        for f in [Filter::Low, Filter::Medium, Filter::High] {
            let px = row(f);
            let reds: Vec<u8> = (0..8).map(|x| px.pixel(x, 0).expect("пиксель").r).collect();
            assert!(reds.is_sorted_by(|a, b| a >= b) && reds[0] > 250 && reds[7] < 5, "{f:?} {reds:?}");
            assert!(reds.iter().any(|r| (50..200).contains(r)), "{f:?} {reds:?}");
        }
    }
}

/// Полупрозрачный пиксель переживает оба пути с точностью премультипликации (WPT
/// createImageBitmap-premultiplyAlpha.html: допуск 2).
#[test]
fn alpha_round_trip() {
    const PIXEL: [u8; 4] = [64, 128, 255, 128];
    let px = pixels(3, 3, |_, _| PIXEL);
    let png = encode_png(&px).expect("PNG");
    for premultiply in [true, false] {
        let decoded = BitmapImage::decode(&png, premultiply, true).expect("PNG");
        let made = BitmapImage::from_pixels(&px, premultiply).expect("картинка");
        for i in [decoded, made] {
            let c = whole(&i, false, premultiply).pixel(1, 1).expect("пиксель");
            for (got, want) in [c.r, c.g, c.b, c.a].into_iter().zip(PIXEL) {
                assert!(got.abs_diff(want) <= 2, "{c:?} {premultiply}");
            }
        }
    }
}

/// Непрозрачная пёстрая картинка файлом без альфы.
fn opaque_file() -> Vec<u8> {
    encode_jpeg(&pixels(24, 20, |x, y| [(x * 53 + y * 7) as u8, (y * 91) as u8, (x * y * 29) as u8, 255]), 95).expect("JPEG")
}

/// Непрозрачная картинка `kOpaque` (`ImageFrame::ComputeAlphaType`, image_frame.cc:264) и `kPremul` (декод cc)
/// внутри своих границ преобразуется одинаково: альфа 1 везде, и ни умножение, ни обрезка цвета по ней не видны.
#[test]
fn opaque_source_ignores_alpha_type() {
    let file = opaque_file();
    let premul = BitmapImage::from_image(&Image::decode(&file).expect("JPEG")).expect("растр");
    for premultiply in [true, false] {
        let opaque = BitmapImage::decode(&file, premultiply, true).expect("JPEG");
        for f in [Filter::Nearest, Filter::Low, Filter::Medium, Filter::High] {
            for (from, to) in [((0, 0, 24, 20), (24, 20)), ((0, 0, 24, 20), (61, 47)), ((0, 0, 24, 20), (7, 5)), ((3, 2, 15, 11), (40, 9))] {
                for flip in [false, true] {
                    let go = |i: &BitmapImage| i.transform(rect(from.0, from.1, from.2, from.3), to, flip, premultiply, f).expect("растр");
                    assert!(go(&opaque) == go(&premul), "{premultiply} {f:?} {from:?} {to:?} {flip}");
                }
            }
        }
    }
}

/// Непрозрачная картинка рисуется как `kPremul` (декод cc, software_image_decode_cache_utils.cc:126): наклонный
/// сглаженный край смешивается, как у той же картинки с каналом альфы.
#[test]
fn opaque_image_edge_blends_as_premultiplied() {
    let file = opaque_file();
    let px = whole(&BitmapImage::decode(&file, true, true).expect("JPEG"), false, true);
    let png = encode_png(&px).expect("PNG");
    let (sin, cos) = 0.3f64.sin_cos();
    for sampling in [Sampling::Smooth, Sampling::Pixelated] {
        for (w, h) in [(20.0, 18.0), (24.0, 20.0), (48.0, 40.0)] {
            let paint = |file: &[u8]| {
                let items = vec![
                    Item::PushTransform(Box::new([cos, -sin, 0.0, sin, cos, 0.0, 0.0, 0.0, 1.0]), (0.0, 0.0)),
                    Item::Image { image: Image::decode(file).expect("картинка"), dest: Rect::new(20.0, 8.0, w, h), clip: None, sampling },
                    Item::PopTransform,
                ];
                rasterize(&DisplayList { items }, Rect::new(0.0, 0.0, 90.0, 80.0), 1.0, Some(Rgba::new(20, 120, 220, 255))).expect("растр")
            };
            let bytes = paint(&file).data().iter().zip(paint(&png).data()).filter(|(a, b)| a != b).count();
            assert_eq!(bytes, 0, "{sampling:?} {w}x{h}");
        }
    }
}

/// Не картинка, недочитанный кадр и SVG — `None`, а не часть кадра.
#[test]
fn broken_bytes() {
    let px = pixels(64, 64, |x, y| [x as u8 * 3, y as u8 * 3, (x * y) as u8, 255]);
    let (png, jpeg) = (encode_png(&px).expect("PNG"), encode_jpeg(&px, 90).expect("JPEG"));
    for good in [&png, &jpeg] {
        assert!(BitmapImage::decode(good, true, true).is_some());
        for cut in [0, 1, 8, good.len() / 2] {
            assert!(BitmapImage::decode(&good[..cut], true, true).is_none(), "{cut} из {}", good.len());
        }
    }
    let svg = b"<svg xmlns='http://www.w3.org/2000/svg' width='8' height='6'/>";
    for bad in [&b"not an image"[..], svg, b"\x89PNG\r\n\x1a\nmusor", b"\xff\xd8\xffmusor"] {
        assert!(BitmapImage::decode(bad, true, true).is_none());
    }
}
