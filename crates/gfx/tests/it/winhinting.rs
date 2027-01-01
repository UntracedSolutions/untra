//! Границы глифов `measureText` (`actualBoundingBox*`) Windows против эталона Chrome 157
//! (`fp.json`, `canvas_text.metrics`, 16px). Шрифты — из каталога `UNTRA_FONTS_DIR`.

use untra_gfx::{Canvas2D, CanvasRaster, FontQuery, Fonts, TextAlign, TextBaseline, TextLayout};

const NAMES: [&str; 7] = [
    "width",
    "actualBoundingBoxAscent",
    "actualBoundingBoxDescent",
    "actualBoundingBoxLeft",
    "actualBoundingBoxRight",
    "fontBoundingBoxAscent",
    "fontBoundingBoxDescent",
];

/// Расхождения с эталоном: (ключ, поле, получено, ждали).
fn mismatches() -> (usize, Vec<(String, &'static str, f64, f64)>) {
    let dir = std::path::PathBuf::from(std::env::var_os("UNTRA_FONTS_DIR").expect("UNTRA_FONTS_DIR"));
    let profile = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/windows-x64-cft157-ref.json"
    ))
    .unwrap();
    let prof = untra_profile::load(&profile).unwrap();
    let fonts = Fonts::with_dir(&prof.fonts, &dir).unwrap().windows_rules(true);
    let base = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/windows-x64/chrome-157.0.8103.78/fp.json");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(base).unwrap()).unwrap();
    let metrics = v["components"]["canvas_text"]["metrics"].as_object().unwrap();
    let standard = prof.fonts.defaults.standard.as_str();
    let layout = TextLayout { align: TextAlign::Start, baseline: TextBaseline::Alphabetic, rtl: false };
    let (mut total, mut bad) = (0, Vec::new());
    for (k, want) in metrics {
        let (font, text) = k.split_once('|').unwrap();
        let family = font.strip_prefix("16px ").unwrap().trim_matches('"');
        // Нет в каталоге (DejaVu Sans): Chrome берёт стандартный шрифт `fonts.defaults.standard`.
        let f = fonts
            .font(&FontQuery { families: &[family, standard], size_px: 16.0, weight: 400, italic: false })
            .unwrap();
        let m = f.measure_text(text, layout);
        let got = [
            m.width,
            m.actual_bounding_box_ascent,
            m.actual_bounding_box_descent,
            m.actual_bounding_box_left,
            m.actual_bounding_box_right,
            m.font_bounding_box_ascent,
            m.font_bounding_box_descent,
        ];
        for (i, g) in got.iter().enumerate() {
            let w = want[i].as_f64().unwrap();
            total += 1;
            if *g != w {
                bad.push((k.clone(), NAMES[i], *g, w));
            }
        }
    }
    (total, bad)
}

/// Печатает все расхождения (`--nocapture`); для снятия базы.
#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn windows_ink_probe() {
    let (total, bad) = mismatches();
    for (k, f, g, w) in &bad {
        println!("MISMATCH {k} {f}: {g} != {w}");
    }
    println!("MISMATCH-TOTAL {} из {total}", bad.len());
}

/// Вертикальные границы глифов (`actualBoundingBoxAscent/Descent`) текста с латиницей: профиль
/// Windows (hinting medium, subpixel_positioning — `font_render_params_win.cc:82,88`) даёт значения
/// эталона. Эмодзи (цветной Segoe UI Emoji) и горизонтальные границы (на 1px шире у ClearType в
/// DirectWrite, `ink_bounds`) в проверку не входят.
#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn windows_ink_vertical_matches_reference() {
    let (_, bad) = mismatches();
    let bad: Vec<_> = bad
        .iter()
        .filter(|(k, f, ..)| !k.contains('😀') && f.starts_with("actualBoundingBox") && (f.ends_with("Ascent") || f.ends_with("Descent")))
        .collect();
    assert!(bad.is_empty(), "{bad:?}");
}

/// Горизонтальные границы глифов (`actualBoundingBoxLeft/Right`) текста с латиницей — целый `RECT`
/// текстуры DirectWrite (`SkScalerContext_DW::generateDWMetrics`), как в эталоне.
#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn windows_ink_horizontal_matches_reference() {
    let (_, bad) = mismatches();
    let bad: Vec<_> = bad
        .iter()
        .filter(|(k, f, ..)| !k.contains('😀') && (f.ends_with("Left") || f.ends_with("Right")))
        .collect();
    assert!(bad.is_empty(), "{bad:?}");
}

/// Маска DirectWrite `NATURAL` строится по контуру с инструкциями TrueType (ADR 152): строки
/// чернил Times New Roman 14px при базе 70 — как в эталоне Chrome 157 (`fp-pixels` nogpu,
/// `canvas_text` image, строка 14px serif): x-height «m»/«ж» 63..69, прописные и выносные
/// «M»/«l» 60..69, «Å» 58..69 (без хинтинга — 64/61/59).
#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn windows_mask_rows_follow_hinting() {
    let dir = std::path::PathBuf::from(std::env::var_os("UNTRA_FONTS_DIR").expect("UNTRA_FONTS_DIR"));
    let profile = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/windows-x64-cft157-ref.json"
    ))
    .unwrap();
    let prof = untra_profile::load(&profile).unwrap();
    let fonts = Fonts::with_dir(&prof.fonts, &dir).unwrap().windows_rules(true);
    let f = fonts
        .font(&FontQuery { families: &["Times New Roman"], size_px: 14.0, weight: 400, italic: false })
        .unwrap();
    let mut got = Vec::new();
    for (ch, top) in [("m", 63), ("M", 60), ("l", 60), ("Å", 58), ("ж", 63)] {
        let mut c = Canvas2D::with_raster(40, 80, CanvasRaster::Cpu, true).unwrap();
        c.fill_text(&f, ch, 10.0, 70.0, false);
        let p = c.snapshot().unwrap();
        let rows: Vec<u32> = (0..80).filter(|&y| (0..40).any(|x| p.pixel(x, y).unwrap().a > 0)).collect();
        got.push((ch, rows.first().copied(), rows.last().copied(), top));
    }
    assert!(got.iter().all(|&(_, a, b, top)| a == Some(top) && b == Some(69)), "{got:?}");
}


/// Рамка чернил: (x мин, x макс, y мин, y макс).
type Ink = Option<(u32, u32, u32, u32)>;

/// Альфа холста 160x80 с текстом `text` чёрным в (x, y): строки — суммы по строке, рамка чернил.
fn sym_render(f: &untra_gfx::Font<'_>, text: &str, x: f32, y: f32) -> (Vec<u32>, Ink) {
    let mut c = Canvas2D::with_raster(160, 80, CanvasRaster::Cpu, true).unwrap();
    c.fill_text(f, text, x, y, false);
    let p = c.snapshot().unwrap();
    let a = |x: u32, y: u32| u32::from(p.pixel(x, y).unwrap().a);
    let rows: Vec<u32> = (0..80).map(|y| (0..160).map(|x| a(x, y)).sum()).collect();
    let ink: Vec<(u32, u32)> = (0..80).flat_map(|y| (0..160).map(move |x| (x, y))).filter(|&(x, y)| a(x, y) > 0).collect();
    let bbox = (!ink.is_empty()).then(|| {
        let xs = ink.iter().map(|p| p.0);
        let ys = ink.iter().map(|p| p.1);
        (xs.clone().min().unwrap(), xs.max().unwrap(), ys.clone().min().unwrap(), ys.max().unwrap())
    });
    (rows, bbox)
}

/// Маска DirectWrite `NATURAL_SYMMETRIC` (gasp v1, флаг симметричного сглаживания) против пробы
/// Chrome 157 Windows nogpu S-SYM (logs/s-sym-probe.md, холст 160x80, `fillText(x = 10 + k/16,
/// y = 40 + k/16)`): суммы альфы по строкам у «E» (кромки хинтованы по y, стебли — фильтр каналов
/// по x, субпиксель 1/4 по x, база floor(y + 0.5)) и рамка чернил всей строки «E_—Hm».
/// У Times New Roman сверяются строки штрихов и стеблей: засечки — кривые с хинтингом DirectWrite.
#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn windows_symmetric_mask_matches_probe() {
    let dir = std::path::PathBuf::from(std::env::var_os("UNTRA_FONTS_DIR").expect("UNTRA_FONTS_DIR"));
    let profile = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/windows-x64-cft157-ref.json"
    ))
    .unwrap();
    let prof = untra_profile::load(&profile).unwrap();
    let fonts = Fonts::with_dir(&prof.fonts, &dir).unwrap().windows_rules(true);
    let arial = fonts.font(&FontQuery { families: &["Arial"], size_px: 24.0, weight: 400, italic: false }).unwrap();
    let tnr = fonts.font(&FontQuery { families: &["Times New Roman"], size_px: 22.0, weight: 400, italic: false }).unwrap();
    let pos = |k: u32| (10.0 + k as f32 / 16.0, 40.0 + k as f32 / 16.0);
    let mut bad = Vec::new();
    // (шрифт, k, первая строка, суммы по строкам с неё; 0 — строка не сверяется).
    let e_rows: [(&untra_gfx::Font<'_>, &str, u32, u32, &[u32]); 4] = [
        (&arial, "arial24", 0, 23, &[3178, 3178, 592, 592, 592, 592, 592, 3007, 3007, 592, 592, 592, 592, 592, 592, 3262, 3262, 0]),
        (&arial, "arial24", 12, 24, &[3178, 3178, 582, 582, 582, 582, 582, 3001, 3001, 582, 582, 582, 582, 582, 582, 3256, 3256, 0]),
        (&tnr, "tnr22", 0, 25, &[2830, 0, 0, 535, 535, 0, 0, 2023, 0, 0, 535, 0, 0, 0, 2873]),
        (&tnr, "tnr22", 4, 25, &[2841, 0, 0, 546, 546, 0, 0, 2030, 0, 0, 546, 0, 0, 0, 2887]),
    ];
    for (f, name, k, top, want) in e_rows {
        let (x, y) = pos(k);
        let (rows, _) = sym_render(f, "E", x, y);
        if rows[..top as usize].iter().any(|&s| s != 0) {
            bad.push(format!("{name} k{k}: чернила выше строки {top}"));
        }
        for (i, &w) in want.iter().enumerate() {
            let r = top as usize + i;
            if (w != 0 || i + 1 == want.len()) && rows[r] != w {
                bad.push(format!("{name} k{k} строка {r}: {} != {w}", rows[r]));
            }
        }
    }
    for (f, name, k, want) in [
        (&arial, "arial24", 0, (11, 99, 23, 44)),
        (&arial, "arial24", 8, (12, 100, 24, 45)),
        (&tnr, "tnr22", 0, (10, 89, 25, 44)),
        (&tnr, "tnr22", 8, (10, 90, 26, 45)),
    ] {
        let (x, y) = pos(k);
        let (_, bbox) = sym_render(f, "E_\u{2014}Hm", x, y);
        if bbox != Some(want) {
            bad.push(format!("{name} k{k} рамка {bbox:?} != {want:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

fn dwprobe(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/dwprobe/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Маска DirectWrite по синтетическому шрифту без инструкций (`data/dwprobe/sym.ttf` — без `gasp`,
/// режим `NATURAL_SYMMETRIC`; `nat.ttf` — `gasp` v1 без симметричного сглаживания, `NATURAL`) против
/// альфы Chrome 157 Windows nogpu (logs/g-dw-sym-ysamples-probe.md: холст 1000x40, `32px`,
/// `fillText(U+E000..U+E04D, 10, 30)`, строки 14..31 в `*.a8`). Глиф `j < 64` — прямоугольник с
/// кромками на `j/64` px по x и по y, глифы 64.. — полосы на отдельных строках выборки по y.
/// У `NATURAL` полосы тоньше строки не сверяются: DirectWrite включает для них dropout (долг).
#[test]
fn dw_unhinted_probe_matches_chrome() {
    let profile = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/windows-x64-cft157-ref.json"
    ))
    .unwrap();
    let prof = untra_profile::load(&profile).unwrap();
    let fonts = Fonts::new(&prof.fonts).unwrap().windows_rules(true);
    let text: String = (0..78).map(|j| char::from_u32(0xE000 + j).unwrap()).collect();
    let q = untra_gfx::WebFontQuery {
        computed_size: 32.0,
        specified_size: 32.0,
        request: untra_gfx::FontSelectionRequest::new(400.0, 100.0, 0.0),
        italic_keyword: false,
        synthesis_weight: true,
        synthesis_style: true,
        optical_sizing: true,
        variation_settings: &[],
    };
    let mut bad = Vec::new();
    for (file, want, color, cols) in [
        ("sym.ttf", "s32-black.a8", 0, 1000),
        ("sym.ttf", "s32-white.a8", 255, 1000),
        ("nat.ttf", "n32-black.a8", 0, 10 + 12 * 64),
    ] {
        let web = fonts.web_typeface(&dwprobe(file)).unwrap();
        let font = fonts.web_font(&web, &untra_gfx::FaceDescriptors::default(), &q);
        let mut c = Canvas2D::with_raster(1000, 40, CanvasRaster::Cpu, true).unwrap();
        c.set_fill_style(untra_gfx::Style::Color(untra_gfx::Color::rgba(color, color, color, 1.0)));
        c.fill_text(&font, &text, 10.0, 30.0, false);
        let p = c.snapshot().unwrap();
        let want = dwprobe(want);
        let mut n = 0;
        for y in 14..32u32 {
            for x in 0..cols {
                let (got, exp) = (p.pixel(x, y).unwrap().a, want[(y as usize - 14) * 1000 + x as usize]);
                if got != exp {
                    n += 1;
                    if bad.len() < 12 {
                        bad.push(format!("{file} {color} ({x},{y}): {got} != {exp}"));
                    }
                }
            }
        }
        if n > 0 {
            bad.push(format!("{file} {color}: {n} пикселей"));
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

/// Маска DirectWrite `NATURAL` по x против пробы Chrome 157 Windows nogpu (A2,
/// logs/g-dw-symmetric-report.md: холст 80x40, `fillText(text, 10 + k/16, 30)`, k = 0..15,
/// строки 16..33 альфы в `data/dwprobe/a2-*.a8`): Times New Roman 14px и Arial 15px «m|l».
/// Возвращает (случай, k, число расходящихся пикселей).
fn natural_x_mismatches() -> Vec<(&'static str, u32, usize)> {
    let dir = std::path::PathBuf::from(std::env::var_os("UNTRA_FONTS_DIR").expect("UNTRA_FONTS_DIR"));
    let profile = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/windows-x64-cft157-ref.json"
    ))
    .unwrap();
    let prof = untra_profile::load(&profile).unwrap();
    let fonts = Fonts::with_dir(&prof.fonts, &dir).unwrap().windows_rules(true);
    let mut out = Vec::new();
    for (name, family, size) in [("tnr14", "Times New Roman", 14.0), ("arial15", "Arial", 15.0)] {
        let f = fonts.font(&FontQuery { families: &[family], size_px: size, weight: 400, italic: false }).unwrap();
        let want = dwprobe(&format!("a2-{name}.a8"));
        for k in 0..16u32 {
            let mut c = Canvas2D::with_raster(80, 40, CanvasRaster::Cpu, true).unwrap();
            c.fill_text(&f, "m|l", 10.0 + k as f32 / 16.0, 30.0, false);
            let p = c.snapshot().unwrap();
            let n = (16..34u32)
                .flat_map(|y| (0..80u32).map(move |x| (x, y)))
                .filter(|&(x, y)| p.pixel(x, y).unwrap().a != want[(k as usize * 18 + y as usize - 16) * 80 + x as usize])
                .count();
            out.push((name, k, n));
        }
    }
    out
}

/// Сторож известного расхождения (долг SPEC: движения инструкций по x в `NATURAL`): потолки — замер
/// logs/g-dw-symmetric-t4.log и t5.log (одинаковы): на сдвиг не больше 48 пикселей у Times New
/// Roman 14px и 6 у Arial 15px, всего 812. Стало меньше — потолки опустить.
#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn windows_natural_x_probe() {
    let got = natural_x_mismatches();
    let total: usize = got.iter().map(|g| g.2).sum();
    let over: Vec<_> = got.iter().filter(|g| g.2 > if g.0 == "tnr14" { 48 } else { 6 }).collect();
    assert!(over.is_empty() && total <= 812, "всего {total}, выше потолка {over:?}: {got:?}");
}
