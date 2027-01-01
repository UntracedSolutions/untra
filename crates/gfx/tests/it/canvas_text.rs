//! `measureText` (`TextMetrics` Blink 157) против Chrome эталона: `tests/data/canvas/metrics.json`
//! (команда получения — в шапке `metrics.html`). Сравнение точное.

use untra_gfx::{Canvas2D, CanvasRaster, Color, FontQuery, Fonts, TextAlign, TextBaseline, TextLayout, TextMetrics};

fn profile_fonts() -> untra_profile::types::Fonts {
    crate::testfonts::setup();
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json"))
        .unwrap();
    untra_profile::load(&text).unwrap().fonts
}

/// Сокращённая запись CSS `font` из `metrics.html`: `[italic] [вес] <px>px <семейство>`.
fn parse_font(s: &str) -> (bool, u16, f32, String) {
    let (mut italic, mut weight) = (false, 400);
    let mut rest = s;
    loop {
        let (word, tail) = rest.split_once(' ').unwrap();
        match word {
            "italic" => italic = true,
            "bold" => weight = 700,
            w if w.ends_with("px") => {
                let size = w.trim_end_matches("px").parse().unwrap();
                return (italic, weight, size, tail.trim_matches('"').to_string());
            }
            w => weight = w.parse().unwrap(),
        }
        rest = tail;
    }
}

fn layout(align: &str, baseline: &str, dir: &str) -> TextLayout {
    TextLayout {
        align: match align {
            "start" => TextAlign::Start,
            "end" => TextAlign::End,
            "left" => TextAlign::Left,
            "right" => TextAlign::Right,
            "center" => TextAlign::Center,
            a => panic!("{a}"),
        },
        baseline: match baseline {
            "top" => TextBaseline::Top,
            "hanging" => TextBaseline::Hanging,
            "middle" => TextBaseline::Middle,
            "alphabetic" => TextBaseline::Alphabetic,
            "ideographic" => TextBaseline::Ideographic,
            "bottom" => TextBaseline::Bottom,
            b => panic!("{b}"),
        },
        rtl: dir == "rtl",
    }
}

fn fields(m: &TextMetrics) -> [f64; 12] {
    [
        m.width,
        m.actual_bounding_box_left,
        m.actual_bounding_box_right,
        m.font_bounding_box_ascent,
        m.font_bounding_box_descent,
        m.actual_bounding_box_ascent,
        m.actual_bounding_box_descent,
        m.em_height_ascent,
        m.em_height_descent,
        m.hanging_baseline,
        m.alphabetic_baseline,
        m.ideographic_baseline,
    ]
}

/// Записи `metrics.json` (по одной на строку, формат `pre.py`): ключ и числа. Числа разбираются
/// `str::parse::<f64>` — точное округление; `serde_json` без `float_roundtrip` ошибается в
/// последнем разряде (например, `18.599998474121094` -> `18.599998474121097`).
fn items(json: &str) -> Vec<(String, Vec<f64>)> {
    json.lines()
        .filter(|l| l.starts_with("  \""))
        .map(|l| {
            let l = l.trim().trim_end_matches(',');
            let (key, nums) = l.rsplit_once(": [").expect(l);
            let key: String = serde_json::from_str(key).expect(key);
            let nums = nums.trim_end_matches(']').split(", ").map(|n| n.parse().expect(n)).collect();
            (key, nums)
        })
        .collect()
}

/// Поля `actualBoundingBoxAscent`/`actualBoundingBoxDescent`: вертикальные границы глифов
/// зависят от хинтинга FreeType (`slight`), а он у системной FreeType и у FreeType, собранной в
/// Chrome, на части глифов расходится (см. SPEC, долги «Текст canvas 2D»).
const INK_Y: [usize; 2] = [5, 6];

/// Формулы `TextMetrics`, ширины, горизонтальные границы глифов, метрики и базовые линии шрифта:
/// 10 полей из 12, все 1440 замеров.
#[test]
fn measure_text_matches_chrome() {
    compare(|i| !INK_Y.contains(&i));
}

/// Вертикальные границы глифов: расходятся на 228 значениях из 2880 (2px/3.5px DejaVu Sans,
/// точка `j` у DejaVu Serif 10.5px и bold 22px) — хинтинг системной FreeType против Chrome.
#[test]
#[ignore = "хинтинг системной FreeType расходится с Chrome (SPEC, долги «Текст canvas 2D»)"]
fn measure_text_ink_y_matches_chrome() {
    compare(|i| INK_Y.contains(&i));
}

fn compare(check: impl Fn(usize) -> bool) {
    let json = include_str!("../data/canvas/metrics.json");
    let head: serde_json::Value =
        serde_json::from_str(&format!("{}}}", json.split(", \"items\"").next().unwrap())).expect("metrics.json");
    let names: Vec<&str> = head["fields"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let mut bad = Vec::new();
    let items = items(json);
    assert_eq!(items.len(), 1440);
    for (key, want) in &items {
        let parts: Vec<&str> = key.split('|').collect();
        let [font, text, align, baseline, dir] = parts[..] else { panic!("{key}") };
        let (italic, weight, size, family) = parse_font(font);
        let fams = [family.as_str()];
        let f = fonts.font(&FontQuery { families: &fams, size_px: size, weight, italic }).expect(font);
        let got = fields(&f.measure_text(text, layout(align, baseline, dir)));
        assert_eq!(want.len(), names.len(), "{key}");
        for (i, &w) in want.iter().enumerate() {
            if check(i) && got[i] != w {
                bad.push(format!("{key} {}: {} != {w}", names[i], got[i]));
            }
        }
    }
    // Сводка по шрифту и полю — чтобы видеть классы расхождений, а не первые 40 строк.
    let mut groups = std::collections::BTreeMap::<String, usize>::new();
    for b in &bad {
        let font = b.split('|').next().unwrap_or_default();
        let field = b.rsplit(' ').nth(3).unwrap_or_default().trim_end_matches(':');
        *groups.entry(format!("{font} {field}")).or_default() += 1;
    }
    let summary: Vec<String> = groups.iter().map(|(k, n)| format!("{n:5} {k}")).collect();
    assert!(
        bad.is_empty(),
        "{} расхождений из {}:\n{}\n---\n{}",
        bad.len(),
        items.len() * (0..names.len()).filter(|&i| check(i)).count(),
        summary.join("\n"),
        bad[..bad.len().min(40)].join("\n")
    );
}

/// `fillText` (`DrawTextInternal`): `textAlign` сдвигает начало на ширину `measureText` (или её
/// половину), `textBaseline` — на `-alphabeticBaseline` того же замера; итог совпадает попиксельно
/// с текстом `left`/`alphabetic`, нарисованным от сдвинутой точки. `maxWidth` уже текста сжимает его
/// по x, не шире — ничего не меняет.
#[test]
fn draw_text_aligns_like_measure_text() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let fams = ["DejaVu Serif"];
    let f = fonts.font(&FontQuery { families: &fams, size_px: 17.0, weight: 400, italic: false }).unwrap();
    let draw = |text: &str, x: f64, y: f64, l: TextLayout, max: Option<f64>| {
        let mut c = Canvas2D::new(240, 80).unwrap();
        c.draw_text(&f, text, x, y, l, max, false);
        c.snapshot().unwrap()
    };
    let (x, y) = (120.25, 40.5);
    for (text, rtl) in [("Hello, fjord", false), ("Hello", true)] {
        let base = TextLayout { rtl, ..TextLayout::default() };
        for align in [TextAlign::Start, TextAlign::End, TextAlign::Left, TextAlign::Right, TextAlign::Center] {
            for baseline in [
                TextBaseline::Top,
                TextBaseline::Hanging,
                TextBaseline::Middle,
                TextBaseline::Alphabetic,
                TextBaseline::Ideographic,
                TextBaseline::Bottom,
            ] {
                let l = TextLayout { align, baseline, rtl };
                let m = f.measure_text(text, l);
                let dx = match (align, rtl) {
                    (TextAlign::Center, _) => m.width / 2.0,
                    (TextAlign::Right, _) | (TextAlign::Start, true) | (TextAlign::End, false) => m.width,
                    _ => 0.0,
                };
                let left = TextLayout { align: TextAlign::Left, ..base };
                let want = draw(text, f64::from((x - dx) as f32), f64::from(y as f32) - m.alphabetic_baseline, left, None);
                assert_eq!(draw(text, x, y, l, None), want, "{text} {l:?}");
            }
        }
        let l = TextLayout { align: TextAlign::Left, ..base };
        let w = f.measure_text(text, l).width;
        let full = draw(text, x / 2.0, y, l, None);
        assert_eq!(draw(text, x / 2.0, y, l, Some(w)), full, "{text}: maxWidth = ширине");
        assert_ne!(draw(text, x / 2.0, y, l, Some(w / 2.0)), full, "{text}: maxWidth сжимает");
        let empty = Canvas2D::new(240, 80).unwrap().snapshot().unwrap();
        assert_eq!(draw(text, x, y, l, Some(0.0)), empty);
        assert_eq!(draw(text, f64::NAN, y, l, None), empty);
    }
}

/// Платформа текста задаётся при создании холста: у Windows обводка текста строится по контуру
/// без хинтинга и маски идут с контрастом 1.0 и гаммой sRGB, поэтому пиксели отличаются от
/// свойств Skia по умолчанию; без текста холсты одинаковы.
#[test]
fn windows_text_platform_changes_text_only() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let fams = ["DejaVu Serif"];
    let f = fonts.font(&FontQuery { families: &fams, size_px: 17.0, weight: 400, italic: false }).unwrap();
    let draw = |windows: bool, text: bool| {
        let mut c = Canvas2D::with_raster(120, 40, CanvasRaster::Cpu, windows).unwrap();
        c.fill_rect(2.0, 2.0, 10.5, 30.25);
        if text {
            c.fill_text(&f, "Ab12", 20.0, 28.0, true);
        }
        c.snapshot().unwrap()
    };
    assert_eq!(draw(true, false), draw(false, false));
    assert_ne!(draw(true, true), draw(false, true));
}

/// Тень `fillText` с размытием на холсте Windows: текст с фильтром маски не идёт прямой маской
/// (SkScalerContext строит маску с фильтром), поэтому тень та же, что у холста по умолчанию.
#[test]
fn windows_fill_text_shadow_blur_kept() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let fams = ["DejaVu Sans"];
    let f = fonts.font(&FontQuery { families: &fams, size_px: 14.0, weight: 400, italic: false }).unwrap();
    let draw = |windows: bool| {
        let mut c = Canvas2D::with_raster(120, 90, CanvasRaster::Cpu, windows).unwrap();
        c.set_shadow(0.0, 45.0, 6.0, Color::rgba(0, 0, 0, 1.0));
        c.fill_text(&f, "Shadow", 10.0, 25.0, false);
        c.snapshot().unwrap()
    };
    // Строки тени (ниже 45 px): текст до 30 px, тень сдвинута на 45 px.
    let shadow = |p: &untra_gfx::Pixels| p.data()[45 * 120 * 4..].to_vec();
    let (win, base) = (draw(true), draw(false));
    assert_eq!(shadow(&win), shadow(&base));
    // Размыта: полупрозрачных пикселей больше, чем непрозрачных.
    let alpha: Vec<u8> = shadow(&win).chunks(4).map(|c| c[3]).filter(|&a| a > 0).collect();
    assert!(alpha.iter().filter(|&&a| a < 255).count() > alpha.len() / 2, "{alpha:?}");
}
