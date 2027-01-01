//! Сцены эксперимента ADR 069: те же операции, что `tests/data/canvas/scenes.html`, против PNG
//! из Chrome эталона (команда получения — в шапке `scenes.html`). Сравнение побитное: пиксели
//! (RGBA без премультипликации) и байты PNG `toDataURL`.

use std::f32::consts::PI;
use std::io::Read;

use untra_gfx::{
    Canvas2D, CanvasRaster, Color, FillRule, FontQuery, Fonts, Gradient, GradientKind, LineCap, LineJoin, Pixels, Style,
    encode_canvas_png,
};

const W: u32 = 160;
const H: u32 = 100;

fn hex(s: &str) -> Color {
    let v: Vec<u8> = if s.len() == 3 {
        s.bytes().map(|c| (c as char).to_digit(16).unwrap() as u8 * 17).collect()
    } else {
        (0..3).map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap()).collect()
    };
    Color::rgba(v[0], v[1], v[2], 1.0)
}

fn solid(c: Color) -> Style {
    Style::Color(c)
}

fn grad(kind: GradientKind, stops: &[(f32, Color)]) -> Style {
    Style::Gradient(Gradient { kind, stops: stops.to_vec() })
}

fn profile_fonts() -> untra_profile::types::Fonts {
    crate::testfonts::setup();
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json"))
        .unwrap();
    untra_profile::load(&text).unwrap().fonts
}

fn scene(name: &str, c: &mut Canvas2D, fonts: &Fonts) {
    match name {
        "rects" => {
            c.set_fill_style(solid(hex("e03020")));
            c.fill_rect(10.0, 10.0, 60.0, 40.0);
            c.set_fill_style(solid(Color::rgba(20, 80, 200, 0.5)));
            c.fill_rect(40.5, 30.25, 70.0, 50.0);
            c.clear_rect(50.0, 40.0, 10.0, 10.0);
        }
        "triangle" => {
            c.begin_path();
            c.move_to(20.0, 90.0);
            c.line_to(80.0, 10.0);
            c.line_to(140.0, 90.0);
            c.close_path();
            c.set_fill_style(solid(hex("3a7")));
            c.fill(FillRule::NonZero);
            c.set_line_width(6.0);
            c.set_line_join(LineJoin::Round);
            c.set_stroke_style(solid(hex("123")));
            c.stroke();
        }
        "arcs" => {
            c.begin_path();
            c.move_to(70.0, 50.0);
            c.arc(50.0, 50.0, 30.0, 0.0, PI * 1.5, false);
            c.close_path();
            c.set_fill_style(solid(hex("f80")));
            c.fill(FillRule::NonZero);
            c.begin_path();
            c.ellipse(115.0, 50.0, 35.0, 20.0, 0.5, 0.0, PI * 2.0, false);
            c.set_line_width(3.0);
            c.stroke();
        }
        "curves" => {
            c.begin_path();
            c.move_to(10.0, 80.0);
            c.bezier_curve_to(40.0, 0.0, 100.0, 120.0, 150.0, 20.0);
            c.quadratic_curve_to(100.0, 90.0, 20.0, 30.0);
            c.set_line_width(4.0);
            c.set_line_cap(LineCap::Round);
            c.set_line_dash(&[12.0, 6.0]);
            c.set_line_dash_offset(3.0);
            c.set_stroke_style(solid(hex("a0c")));
            c.stroke();
        }
        "linear" => {
            let k = GradientKind::Linear { x0: 0.0, y0: 0.0, x1: 160.0, y1: 100.0 };
            let s = [(0.0, hex("f00")), (0.5, Color::rgba(0, 255, 0, 0.5)), (1.0, hex("00f"))];
            c.set_fill_style(grad(k, &s));
            c.fill_rect(0.0, 0.0, 160.0, 100.0);
        }
        "radial" => {
            let k = GradientKind::Radial { x0: 60.0, y0: 40.0, r0: 5.0, x1: 80.0, y1: 50.0, r1: 60.0 };
            c.set_fill_style(grad(k, &[(0.0, hex("fff")), (0.3, hex("fc0")), (1.0, hex("036"))]));
            c.fill_rect(0.0, 0.0, 160.0, 100.0);
        }
        "conic" => {
            let k = GradientKind::Conic { angle: 0.7, x: 80.0, y: 50.0 };
            let s = [(0.0, hex("f00")), (0.33, hex("0f0")), (0.66, hex("00f")), (1.0, hex("f00"))];
            c.set_fill_style(grad(k, &s));
            c.fill_rect(0.0, 0.0, 160.0, 100.0);
        }
        "blend" => {
            c.set_fill_style(solid(hex("f2f")));
            c.fill_rect(10.0, 10.0, 90.0, 60.0);
            c.set_global_alpha(0.7);
            assert!(c.set_composite("multiply"));
            c.set_fill_style(solid(Color::rgba(0, 255, 255, 1.0)));
            c.begin_path();
            c.arc(90.0, 55.0, 40.0, 0.0, PI * 2.0, true);
            c.fill(FillRule::NonZero);
            assert!(c.set_composite("xor"));
            c.set_fill_style(solid(hex("ff0")));
            c.fill_rect(70.0, 5.0, 80.0, 30.0);
        }
        "transform" => {
            c.translate(80.0, 50.0);
            c.rotate(0.4);
            c.scale(1.5, 0.8);
            c.set_fill_style(solid(hex("26a")));
            c.fill_rect(-30.0, -20.0, 60.0, 40.0);
            c.set_transform(1.0, 0.2, -0.3, 1.0, 10.0, 5.0);
            c.set_stroke_style(solid(hex("c33")));
            c.set_line_width(2.0);
            c.stroke_rect(20.0, 20.0, 50.0, 30.0);
        }
        "clip" => {
            c.begin_path();
            c.arc(80.0, 50.0, 40.0, 0.0, PI * 2.0, false);
            c.clip(FillRule::NonZero);
            c.set_fill_style(solid(hex("4b4")));
            c.fill_rect(0.0, 0.0, 160.0, 50.0);
            c.set_fill_style(solid(hex("44b")));
            c.fill_rect(0.0, 50.0, 160.0, 50.0);
        }
        "shadow" => {
            c.set_shadow(5.0, 4.0, 8.0, Color::rgba(0, 0, 0, 0.6));
            c.set_fill_style(solid(hex("e83")));
            c.fill_rect(30.0, 20.0, 80.0, 50.0);
        }
        "text" => {
            let f = fonts.font(&FontQuery { families: &["DejaVu Sans"], size_px: 18.0, weight: 400, italic: false }).unwrap();
            c.set_fill_style(solid(hex("069")));
            c.fill_text(&f, "Cwm fjordbank glyphs", 4.0, 30.0, false);
            let f = fonts.font(&FontQuery { families: &["DejaVu Serif"], size_px: 22.0, weight: 700, italic: false }).unwrap();
            c.set_stroke_style(solid(hex("f60")));
            c.fill_text(&f, "mmmmmlli", 10.0, 70.0, true);
        }
        "imagedata" => {
            c.set_fill_style(solid(Color::rgba(200, 100, 50, 0.4)));
            c.fill_rect(0.0, 0.0, 80.0, 100.0);
            let d = c.get_image_data(10, 10, 40, 40).unwrap();
            c.put_image_data(&d, 100, 30);
            let mut e = vec![0u8; 20 * 20 * 4];
            for i in (0..e.len()).step_by(4) {
                e[i] = (i % 256) as u8;
                e[i + 3] = 128;
            }
            c.put_image_data(&Pixels::new(20, 20, e).unwrap(), 120, 5);
        }
        "winding" => {
            c.set_fill_style(solid(hex("c0c")));
            c.begin_path();
            c.rect(10.0, 10.0, 80.0, 80.0);
            c.rect(30.0, 30.0, 40.0, 40.0);
            c.fill(FillRule::EvenOdd);
            c.begin_path();
            c.round_rect(100.0, 15.0, 50.0, 70.0, [(12.0, 12.0), (4.0, 4.0), (12.0, 12.0), (4.0, 4.0)]);
            c.set_fill_style(solid(hex("0aa")));
            c.fill(FillRule::NonZero);
        }
        "conic_angles" => {
            // Большие углы: варианты `RadToDeg` (во float/double) расходятся на градусы (ADR 069).
            // 3167789.8 и 2635840.8 — те же f32, что 3167789.75 и 2635840.75 в scenes.html.
            let angles = [9953376.0, 8483720.0, 7533543.5, 3167789.8, 2635840.8, 735585.25];
            for (i, a) in angles.into_iter().enumerate() {
                let (x, y) = ((i % 3) as f32 * 53.0, (i / 3) as f32 * 50.0);
                let k = GradientKind::Conic { angle: a, x: x + 27.0, y: y + 25.0 };
                c.set_fill_style(grad(k, &[(0.0, hex("000")), (1.0, hex("fff"))]));
                c.fill_rect(x, y, 53.0, 50.0);
            }
        }
        "copy" => {
            c.set_fill_style(solid(hex("d33")));
            c.fill_rect(0.0, 0.0, 160.0, 100.0);
            c.begin_path();
            c.rect(0.0, 0.0, 120.0, 100.0);
            c.clip(FillRule::NonZero);
            c.set_shadow(8.0, 6.0, 6.0, Color::rgba(0, 0, 0, 0.8));
            assert!(c.set_composite("copy"));
            c.set_global_alpha(0.8);
            c.set_fill_style(solid(hex("28c")));
            c.begin_path();
            c.arc(60.0, 50.0, 30.0, 0.0, PI * 2.0, false);
            c.fill(FillRule::NonZero);
        }
        "srcin_shadow" => {
            c.set_fill_style(solid(hex("c3c")));
            c.fill_rect(20.0, 15.0, 100.0, 60.0);
            c.set_shadow(10.0, 8.0, 4.0, Color::rgba(0, 0, 160, 0.7));
            assert!(c.set_composite("source-in"));
            c.set_fill_style(solid(hex("fc0")));
            c.begin_path();
            c.arc(90.0, 50.0, 35.0, 0.0, PI * 2.0, false);
            c.fill(FillRule::NonZero);
        }
        "multiply_shadow" => {
            c.set_fill_style(solid(hex("9e9")));
            c.fill_rect(10.0, 10.0, 110.0, 70.0);
            c.set_shadow(-6.0, 7.0, 5.0, Color::rgba(200, 0, 0, 0.6));
            assert!(c.set_composite("multiply"));
            c.set_fill_style(solid(Color::rgba(0, 120, 255, 0.8)));
            c.fill_rect(50.0, 25.0, 90.0, 55.0);
        }
        "degenerate" => {
            // Вырожденные градиенты и градиент без стопов не рисуют ничего (не чёрным).
            c.set_fill_style(solid(hex("4a8")));
            c.fill_rect(0.0, 0.0, 160.0, 100.0);
            let red_blue = [(0.0, hex("f00")), (1.0, hex("00f"))];
            let l = grad(GradientKind::Linear { x0: 30.0, y0: 30.0, x1: 30.0, y1: 30.0 }, &red_blue);
            c.set_fill_style(l.clone());
            c.fill_rect(10.0, 10.0, 60.0, 40.0);
            let r = GradientKind::Radial { x0: 100.0, y0: 50.0, r0: 10.0, x1: 100.0, y1: 50.0, r1: 10.0 };
            c.set_fill_style(grad(r, &[(0.0, hex("f00"))]));
            c.fill_rect(80.0, 10.0, 60.0, 40.0);
            c.set_fill_style(grad(GradientKind::Linear { x0: 0.0, y0: 0.0, x1: 100.0, y1: 0.0 }, &[]));
            c.fill_rect(10.0, 60.0, 60.0, 30.0);
            assert!(c.set_composite("copy"));
            c.set_fill_style(l);
            c.begin_path();
            c.rect(90.0, 60.0, 60.0, 30.0);
            c.clip(FillRule::NonZero);
            c.fill_rect(0.0, 0.0, 160.0, 100.0);
        }
        _ => unreachable!("{name}"),
    }
}

const SCENES: [&str; 19] = [
    "rects", "triangle", "arcs", "curves", "linear", "radial", "conic", "blend", "transform", "clip", "shadow", "text",
    "imagedata", "winding", "conic_angles", "copy", "srcin_shadow", "multiply_shadow", "degenerate",
];

/// Разбор PNG Chrome: IDAT -> inflate -> снятие фильтра `Up` (другие Chrome не пишет).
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

/// Сцены, ещё не совпадающие с Chrome побитно (ADR 069, «Открыто»): `linear` — полупрозрачный стоп
/// (до 2 единиц), `text` — растр глифов. Проверяются отдельным тестом `open_scenes_match_chrome`.
const OPEN: [&str; 2] = ["linear", "text"];

fn compare(names: &[&str]) -> Vec<String> {
    crate::x86_raster();
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/canvas");
    let mut bad = Vec::new();
    for &name in names {
        let want_png = std::fs::read(format!("{dir}/{name}.png")).unwrap();
        let want = decode(&want_png);
        let mut c = Canvas2D::new(W, H).unwrap();
        scene(name, &mut c, &fonts);
        let got = c.snapshot().unwrap();
        let diff: Vec<usize> = (0..want.len()).filter(|&i| want[i] != got.data()[i]).collect();
        let max = diff.iter().map(|&i| want[i].abs_diff(got.data()[i])).max().unwrap_or(0);
        let png_same = encode_canvas_png(&got).unwrap() == want_png;
        if !diff.is_empty() || !png_same {
            bad.push(format!("{name}: байтов {} (макс. {max}), png {png_same}", diff.len()));
        }
    }
    bad
}

#[test]
// Сверка с эталоном Chrome x86, на хосте ARM64 — с lowp-стадиями x86 (ADR 145): без них `blend`, `copy`,
// `multiply_shadow` расходятся из-за `div255` NEON (±1 предумноженного значения).
fn scenes_match_chrome() {
    let names: Vec<&str> = SCENES.into_iter().filter(|n| !OPEN.contains(n)).collect();
    let bad = compare(&names);
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// lowp `multiply` над непрозрачным: `div255(s*d)`, s = 100, d = 200, v = 20000: у x86 `(v+255)>>8` = 79,
/// у NEON точное деление = 78 (`SkRasterPipeline_opts.h`, `div255`). Пара — `tests/neon_profile.rs`.
#[test]
fn lowp_div255_like_x86() {
    crate::x86_raster();
    let mut c = Canvas2D::new(4, 4).unwrap();
    c.set_fill_style(solid(Color::rgba(200, 200, 200, 1.0)));
    c.fill_rect(0.0, 0.0, 4.0, 4.0);
    assert!(c.set_composite("multiply"));
    c.set_fill_style(solid(Color::rgba(100, 100, 100, 1.0)));
    c.fill_rect(0.0, 0.0, 4.0, 4.0);
    assert_eq!(&c.snapshot().unwrap().data()[..4], &[79, 79, 79, 255]);
}

#[test]
#[ignore = "ADR 069: открытые расхождения с Chrome (полупрозрачный градиент, текст)"]
fn open_scenes_match_chrome() {
    let bad = compare(&OPEN);
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Кодер повторяет байты Chrome на эталонных пикселях (независимо от растра).
#[test]
fn png_encoder_matches_chrome() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/canvas");
    for name in SCENES {
        let want = std::fs::read(format!("{dir}/{name}.png")).unwrap();
        let px = Pixels::new(W, H, decode(&want)).unwrap();
        assert!(encode_canvas_png(&px).unwrap() == want, "{name}");
    }
}

#[test]
fn deterministic_and_state_stack() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let run = || {
        let mut c = Canvas2D::new(W, H).unwrap();
        scene("blend", &mut c, &fonts);
        c.snapshot().unwrap()
    };
    assert_eq!(run(), run());
    let mut c = Canvas2D::new(10, 10).unwrap();
    c.save();
    c.set_fill_style(solid(hex("f00")));
    c.translate(5.0, 0.0);
    c.restore();
    c.fill_rect(0.0, 0.0, 2.0, 2.0);
    let p = c.snapshot().unwrap();
    assert_eq!(&p.data()[..4], &[0, 0, 0, 255]);
    assert!(!c.set_composite("plus-darker"));
    c.begin_path();
    c.rect(2.0, 2.0, 4.0, 4.0);
    assert!(c.is_point_in_path(3.0, 3.0, FillRule::NonZero));
    assert!(!c.is_point_in_path(8.0, 8.0, FillRule::NonZero));
    assert!(!c.arc(0.0, 0.0, -1.0, 0.0, 1.0, false));
}

/// Залипающий dither (Blink `Gradient::ApplyToFlags`, platform/graphics/gradient.cc:363;
/// `ApplyColorToFlags`, canvas_style.h:125, его не сбрасывает): fillRect 1x1 градиентом, затем
/// fillRect цветом с размытой тенью. Эталон — Chrome 157.0.8103.78 Windows `--disable-gpu`
/// (сцена `gradDestOut`, sd 0 зонда probe6.js: градиент 66,206,138 -> 176,0,209; тень 176,197,56
/// α 0.8, blur 6.985…, смещение 2,2; цвет 21,151,184), `getImageData` 120x70.
#[test]
// Сверка с эталоном Chrome x86; на хосте ARM64 без lowp-стадий x86 (ADR 145) расходятся 2367 байт (`div255` NEON).
fn sticky_dither_after_gradient_matches_chrome() {
    crate::x86_raster();
    let mut c = Canvas2D::new(120, 70).unwrap();
    let stops = [(0.0, Color::rgba(66, 206, 138, 1.0)), (1.0, Color::rgba(176, 0, 209, 1.0))];
    c.set_fill_style(grad(GradientKind::Linear { x0: 0.0, y0: 0.0, x1: 60.0, y1: 30.0 }, &stops));
    c.fill_rect(110.0, 60.0, 1.0, 1.0);
    c.set_shadow(2.0, 2.0, 6.985_430_8, Color::rgba(176, 197, 56, 0.8));
    c.set_fill_style(solid(Color::rgba(21, 151, 184, 1.0)));
    c.fill_rect(40.0, 20.0, 30.0, 20.0);
    let got = c.get_image_data(0, 0, 120, 70).unwrap();
    let want = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/canvas/sticky_dither_shadow.rgba")).unwrap();
    let diff = got.data().iter().zip(&want).filter(|(a, b)| a != b).count();
    assert_eq!(diff, 0, "расходящихся байт: {diff}");
}

/// Сцена `gradAlpha0Clip` (sd 0, probe6.js, Chrome 157 Windows `--disable-gpu`): градиент в клипе
/// 0.0001 x 0.0001 внутри `save`/`restore`, затем та же тень — dither не залипает.
#[test]
fn sticky_dither_not_set_by_clipped_gradient() {
    crate::x86_raster();
    let mut c = Canvas2D::new(120, 70).unwrap();
    let stops = [(0.0, Color::rgba(66, 206, 138, 1.0)), (1.0, Color::rgba(176, 0, 209, 1.0))];
    c.save();
    c.begin_path();
    c.rect(0.0, 0.0, 0.0001, 0.0001);
    c.clip(FillRule::NonZero);
    c.set_fill_style(grad(GradientKind::Linear { x0: 0.0, y0: 0.0, x1: 60.0, y1: 30.0 }, &stops));
    c.fill_rect(0.0, 0.0, 100.0, 100.0);
    c.restore();
    c.set_shadow(2.0, 2.0, 6.985_430_8, Color::rgba(176, 197, 56, 0.8));
    c.set_fill_style(solid(Color::rgba(21, 151, 184, 1.0)));
    c.fill_rect(40.0, 20.0, 30.0, 20.0);
    let got = c.get_image_data(0, 0, 120, 70).unwrap();
    let want = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/canvas/sticky_dither_clip0.rgba")).unwrap();
    assert_eq!(got.data().iter().zip(&want).filter(|(a, b)| a != b).count(), 0);
}

/// Тень под почти вырожденной матрицей (столбцы почти параллельны) на Graphite: слой маски
/// (`mask_blur_fill`) раздувается до `maxLayerDim` и дальше — рисование без паники и без огромного
/// выделения, обычным путём.
#[test]
fn shadow_under_near_degenerate_matrix() {
    let mut c = Canvas2D::with_raster(64, 64, CanvasRaster::Graphite, false).unwrap();
    c.set_shadow(3.0, 3.0, 5.0, Color::rgba(0, 0, 0, 0.5));
    c.set_fill_style(solid(hex("08f")));
    for (c1, d1) in [(1.0, 1e-6), (1.0, 2e-6), (1e-3, -1e-9)] {
        c.set_transform(1.0, 0.0, c1, d1, 1.0, 1.0);
        c.fill_rect(0.0, 0.0, 1e5, 1e5);
        c.fill_rect(-3e4, -3e4, 6e4, 6e4);
    }
    assert_eq!(c.snapshot().unwrap().data().len(), 64 * 64 * 4);
}
