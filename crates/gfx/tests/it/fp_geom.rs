//! Сторож сборки Skia (ADR 105): сцена geometry из `harness/collect/fp.js` (холст 122x110) против PNG
//! Chrome 157 Linux `tests/data/canvas/fp_geometry.png` (получение — в шапке `tests/data/canvas/scenes.html`
//! для сцен; этот PNG — `toDataURL` той же сцены из Chrome эталона, Windows `--disable-gpu` даёт те же
//! пиксели). Без макросов Chrome в `env.sh` (`SK_SUPPORT_LEGACY_CONIC_CHOP`) тест красный: 4 пикселя.

// Сверка с эталоном Chrome x86; на хосте ARM64 — с lowp-стадиями x86 (ADR 145). Без них на ARM64 5987 байт:
// три слоя `multiply` копят ±1 `div255` NEON (предумноженные каналы до ±2, у краёв малой альфы раздуто снятием
// предумножения); геометрия дуг совпадает.

use std::f32::consts::PI;
use std::io::Read;

use untra_gfx::{Canvas2D, Color, FillRule, Style};

fn decode(png: &[u8]) -> Vec<u8> {
    let (mut i, mut z) = (8, Vec::new());
    while i < png.len() {
        let n = u32::from_be_bytes(png[i..i + 4].try_into().unwrap()) as usize;
        if &png[i + 4..i + 8] == b"IDAT" {
            z.extend_from_slice(&png[i + 8..i + 8 + n]);
        }
        i += 12 + n;
    }
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&z[..]).read_to_end(&mut raw).unwrap();
    let stride = 122 * 4;
    let mut out = vec![0u8; stride * 110];
    for y in 0..110 {
        let r = &raw[y * (stride + 1)..(y + 1) * (stride + 1)];
        assert_eq!(r[0], 2, "фильтр строки");
        for x in 0..stride {
            let up = if y == 0 { 0 } else { out[(y - 1) * stride + x] };
            out[y * stride + x] = r[x + 1].wrapping_add(up);
        }
    }
    out
}

fn col(r: u8, g: u8, b: u8) -> Style {
    Style::Color(Color::rgba(r * 17, g * 17, b * 17, 1.0))
}

#[test]
fn fp_geometry_pixels() {
    crate::x86_raster();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/canvas");
    let want = decode(&std::fs::read(format!("{dir}/fp_geometry.png")).unwrap());
    let mut c = Canvas2D::new(122, 110).unwrap();
    assert!(c.set_composite("multiply"));
    for (s, cx, cy) in [(col(15, 2, 15), 40.0, 40.0), (col(2, 15, 15), 80.0, 40.0), (col(15, 15, 2), 60.0, 80.0)] {
        c.set_fill_style(s);
        c.begin_path();
        c.arc(cx, cy, 40.0, 0.0, PI * 2.0, true);
        c.close_path();
        c.fill(FillRule::NonZero);
    }
    c.set_fill_style(col(15, 9, 12));
    c.arc(60.0, 60.0, 60.0, 0.0, PI * 2.0, true);
    c.arc(60.0, 60.0, 20.0, 0.0, PI * 2.0, true);
    c.fill(FillRule::EvenOdd);
    let got = c.snapshot().unwrap();
    let px: Vec<(usize, usize)> = (0..want.len() / 4)
        .filter(|&i| want[i * 4..i * 4 + 4] != got.data()[i * 4..i * 4 + 4])
        .map(|i| (i % 122, i / 122))
        .collect();
    let max = (0..want.len()).map(|i| want[i].abs_diff(got.data()[i])).max().unwrap();
    println!("GEOMETRY_DIFF pixels={} max={max} {px:?}", px.len());
    assert!(px.is_empty(), "пикселей {}, макс. {max}: {px:?}", px.len());
}
