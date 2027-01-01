//! Веб-шрифты: ширины и высоты строк против Chrome 157 (`data/webfont/chrome157.json`, снято
//! `getBoundingClientRect` у `<span>` со шрифтом из `@font-face` с `data:` URL; ADR 085).

use untra_gfx::{
    FaceDescriptors, FontQuery, FontSelectionCapabilities, FontSelectionRange, FontSelectionRequest, Fonts, MetricsOverride,
    WebFontError, WebFontQuery,
};

fn profile_fonts() -> untra_profile::types::Fonts {
    crate::testfonts::setup();
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/linux-x64-cft157-ref.json"
    ))
    .unwrap();
    untra_profile::load(&text).unwrap().fonts
}

fn data(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/webfont/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Ширина текста в раскладке Blink: `LayoutUnit::FromFloatCeil` (шаг 1/64).
fn layout_width(w: f32) -> f64 {
    (f64::from(w) * 64.0).ceil() / 64.0
}

/// Грани страницы замера: файл и дескрипторы `@font-face`.
fn face(family: &str) -> (&'static str, FaceDescriptors) {
    let plain = FaceDescriptors::default();
    match family {
        "roboto" => ("roboto-regular.woff2", plain),
        "katex" => ("KaTeX_Main-Regular.woff2", plain),
        "katexttf" => ("KaTeX_Main-Regular.ttf", plain),
        "katexwoff" => ("KaTeX_Main-Regular.woff", plain),
        "inter" => (
            "Inter-VF.subset.ttf",
            FaceDescriptors {
                capabilities: FontSelectionCapabilities {
                    weight: FontSelectionRange::new(100.0, 900.0),
                    ..FontSelectionCapabilities::default()
                },
                ..plain
            },
        ),
        "robotoadj" => (
            "roboto-regular.woff2",
            FaceDescriptors {
                size_adjust: Some(0.9),
                metrics_override: MetricsOverride { ascent: Some(0.8), descent: Some(0.2), line_gap: Some(0.1) },
                ..plain
            },
        ),
        _ => unreachable!("{family}"),
    }
}

#[test]
fn widths_and_heights_match_chrome() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let cases: Vec<serde_json::Value> =
        serde_json::from_str(&String::from_utf8(data("chrome157.json")).unwrap()).unwrap();
    let mut checked = 0;
    let mut worst = 0.0f64;
    for c in &cases {
        let family = c["family"].as_str().unwrap();
        // Open Sans и Merriweather — только в замере ADR (лицензия файлов не указана).
        if family == "opensans" || family == "merri" {
            continue;
        }
        let (file, desc) = face(family);
        let web = fonts.web_typeface(&data(file)).unwrap();
        let size = c["size"].as_f64().unwrap() as f32;
        let weight = c["weight"].as_f64().unwrap() as f32;
        let style = c["style"].as_str().unwrap();
        let slope = match style {
            "normal" => 0.0,
            "italic" => 14.0,
            "oblique 10deg" => 10.0,
            _ => unreachable!("{style}"),
        };
        let q = WebFontQuery {
            computed_size: size,
            specified_size: size,
            request: FontSelectionRequest::new(weight, 100.0, slope),
            italic_keyword: style == "italic",
            synthesis_weight: true,
            synthesis_style: true,
            optical_sizing: true,
            variation_settings: &[],
        };
        let font = fonts.web_font(&web, &desc, &q);
        let text = c["text"].as_str().unwrap();
        // Символы без глифа в гарнитуре Blink шейпит запасным шрифтом того же веса и наклона (у страницы замера
        // `font-family` — одно семейство, то есть стандартный шрифт профиля) отдельными прогонами
        // (`FontFallbackIterator`).
        let fallback = fonts
            .font(&FontQuery { families: &["-webkit-standard"], size_px: size, weight: weight as u16, italic: style == "italic" })
            .unwrap();
        let mut sum = 0.0f32;
        let mut run = String::new();
        let mut run_covered = true;
        for ch in text.chars() {
            let covered = web.has_glyph(ch);
            if covered != run_covered && !run.is_empty() {
                sum += if run_covered { font.width(&run) } else { fallback.width(&run) };
                run.clear();
            }
            run_covered = covered;
            run.push(ch);
        }
        sum += if run_covered { font.width(&run) } else { fallback.width(&run) };
        let width = layout_width(sum);
        let expected = c["width"].as_f64().unwrap();
        worst = worst.max((width - expected).abs());
        // FreeType против Fontations Chrome: расхождение advance не больше 1/64 px на строку
        // (замер ADR 085).
        assert!((width - expected).abs() <= 1.0 / 64.0, "{c}: ширина {width}");
        let m = font.metrics();
        let height = f64::from(m.ascent + m.descent);
        assert_eq!(height, c["height"].as_f64().unwrap(), "{c}: высота");
        checked += 1;
    }
    assert_eq!(checked, 64);
    eprintln!("наибольшее расхождение ширины: {worst}");
}

/// WOFF, WOFF2 и TTF одного шрифта дают одинаковые ширины и метрики.
#[test]
fn woff_woff2_ttf_agree() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let q = WebFontQuery {
        computed_size: 16.0,
        specified_size: 16.0,
        request: FontSelectionRequest::new(400.0, 100.0, 0.0),
        italic_keyword: false,
        synthesis_weight: true,
        synthesis_style: true,
        optical_sizing: true,
        variation_settings: &[],
    };
    let text = "The quick brown fox jumps over the lazy dog 0123456789";
    let measure = |file: &str| {
        let web = fonts.web_typeface(&data(file)).unwrap();
        let font = fonts.web_font(&web, &FaceDescriptors::default(), &q);
        (font.width(text), font.metrics(), font.x_height())
    };
    let ttf = measure("KaTeX_Main-Regular.ttf");
    assert_eq!(measure("KaTeX_Main-Regular.woff"), ttf);
    assert_eq!(measure("KaTeX_Main-Regular.woff2"), ttf);
}

#[test]
fn rejects_broken_fonts() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    assert_eq!(fonts.web_typeface(&[]).err(), Some(WebFontError::Empty));
    assert!(fonts.web_typeface(b"<!doctype html><title>404</title>").is_err());
    // Обрезанный WOFF2: Brotli не даёт объявленного объёма.
    let mut woff2 = data("KaTeX_Main-Regular.woff2");
    woff2.truncate(woff2.len() / 2);
    assert!(fonts.web_typeface(&woff2).is_err());
    // Испорченный каталог sfnt: смещение таблицы за концом файла.
    let mut ttf = data("KaTeX_Main-Regular.ttf");
    ttf[12 + 8..12 + 12].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(fonts.web_typeface(&ttf).is_err());
}

/// Вражеский WOFF2: glyf после восстановления больше заявленного `origLength` — отказ
/// (`origLength` преобразованной таблицы правим в каталоге на меньшее значение той же длины).
#[test]
fn rejects_woff2_glyf_larger_than_declared() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let mut woff2 = data("KaTeX_Main-Regular.woff2");
    assert!(fonts.web_typeface(&woff2).is_ok());
    let num_tables = usize::from(u16::from_be_bytes([woff2[12], woff2[13]]));
    fn base128_len(d: &[u8], at: usize) -> usize {
        d[at..].iter().position(|b| b & 0x80 == 0).unwrap() + 1
    }
    let mut at = 48;
    let mut patched = false;
    for _ in 0..num_tables {
        let flags = woff2[at];
        at += 1;
        let tag = flags & 0x3F;
        if tag == 0x3F {
            at += 4;
        }
        let n = base128_len(&woff2, at);
        if tag == 10 && flags >> 6 == 0 {
            assert!(n >= 2, "origLength glyf короче двух байт");
            woff2[at] = 0x81;
            for b in &mut woff2[at + 1..at + n - 1] {
                *b = 0x80;
            }
            woff2[at + n - 1] = 0;
            patched = true;
        }
        at += n;
        // Преобразованные таблицы (glyf/loca версии 0, прочие — версии не 0) несут transformLength.
        if (tag == 10 || tag == 11) == (flags >> 6 == 0) {
            at += base128_len(&woff2, at);
        }
    }
    assert!(patched);
    assert_eq!(
        fonts.web_typeface(&woff2).err(),
        Some(WebFontError::Woff2("glyf larger than declared origLength"))
    );
}

/// Веб-шрифт Roboto (подмножество) не покрывает CJK: `has_glyph` у `Font` грани — по её cmap.
#[test]
fn web_font_has_glyph_follows_cmap() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let (file, desc) = face("roboto");
    let wf = fonts.web_typeface(&data(file)).unwrap();
    let q = WebFontQuery {
        computed_size: 16.0,
        specified_size: 16.0,
        request: FontSelectionRequest::new(400.0, 100.0, 0.0),
        italic_keyword: false,
        synthesis_weight: true,
        synthesis_style: true,
        optical_sizing: true,
        variation_settings: &[],
    };
    let f = fonts.web_font(&wf, &desc, &q);
    assert!(f.has_glyph('a') && wf.has_glyph('a'));
    assert!(!f.has_glyph('日') && !wf.has_glyph('日'));
}
