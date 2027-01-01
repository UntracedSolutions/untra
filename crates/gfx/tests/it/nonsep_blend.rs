//! ADR 122: несепарабельные режимы и color-dodge на CPU-растре совпадают с Chrome 157 (nogpu) побитно.
//! Эталон — `getImageData` Chrome 157.0.8103.78 Windows x64 с `--disable-gpu` (PNG `tests/data/canvas/t5_*.png`).
//! Сцена: холст 200x100, фон — линейный градиент (0,0)-(200,100) из трёх остановок, поверх `fillRect` на
//! весь холст режимом `m` с источником — сплошным цветом либо градиентом (200,0)-(0,100), `globalAlpha` `a`.
//! До `skia_init` расходилось 3..95 px на сцену на ±1 (стадия `mad` без FMA).

use std::io::Read;

use untra_gfx::{Canvas2D, Color, Gradient, GradientKind, Style};

const W: u32 = 200;
const H: u32 = 100;

fn hex(r: u8, g: u8, b: u8) -> Color {
    Color::rgba(r, g, b, 1.0)
}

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
    let stride = W as usize * 4;
    let mut out = vec![0u8; stride * H as usize];
    for y in 0..H as usize {
        let r = &raw[y * (stride + 1)..(y + 1) * (stride + 1)];
        assert_eq!(r[0], 2, "фильтр строки");
        for x in 0..stride {
            let up = if y == 0 { 0 } else { out[(y - 1) * stride + x] };
            out[y * stride + x] = r[x + 1].wrapping_add(up);
        }
    }
    out
}

fn draw(mode: &str, solid: bool, alpha: f32) -> Vec<u8> {
    let mut c = Canvas2D::new(W, H).unwrap();
    let kind = |x0, y0, x1, y1| GradientKind::Linear { x0, y0, x1, y1 };
    c.set_fill_style(Style::Gradient(Gradient {
        kind: kind(0.0, 0.0, 200.0, 100.0),
        stops: vec![(0.0, hex(0xd2, 0x46, 0x1e)), (0.45, hex(0x2f, 0xa8, 0x6b)), (1.0, hex(0x2b, 0x3f, 0xc9))],
    }));
    c.fill_rect(0.0, 0.0, 200.0, 100.0);
    assert!(c.set_composite(mode));
    c.set_global_alpha(alpha);
    c.set_fill_style(if solid {
        Style::Color(hex(40, 170, 90))
    } else {
        Style::Gradient(Gradient {
            kind: kind(200.0, 0.0, 0.0, 100.0),
            stops: vec![(0.0, hex(0xf2, 0xc2, 0x30)), (1.0, hex(0x7a, 0x1f, 0xa2))],
        })
    });
    c.fill_rect(0.0, 0.0, 200.0, 100.0);
    c.get_image_data(0, 0, W, H).unwrap().data().to_vec()
}

#[test]
fn nonseparable_blend_matches_chrome_cpu() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/canvas");
    let mut bad = Vec::new();
    for m in ["luminosity", "saturation", "hue", "color", "color-dodge"] {
        for (k, a, an) in [(true, 1.0, "1"), (false, 1.0, "1"), (false, 0.665, "0_665")] {
            let name = format!("{m}_{}_{an}", if k { "s" } else { "g" });
            let want = decode(&std::fs::read(format!("{dir}/t5_{name}.png")).unwrap());
            let got = draw(m, k, a);
            let n = (0..want.len()).filter(|&i| want[i] != got[i]).count();
            if n != 0 {
                bad.push(format!("{name}: отличных байтов {n}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
