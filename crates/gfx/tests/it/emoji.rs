//! Запасной цветной эмодзи-шрифт в тексте canvas (`FontFallbackPriority::kEmojiEmoji`):
//! «😀👍🏽» формируется Segoe UI Emoji целиком, ширина не зависит от первичного шрифта.
//! Шрифты — из каталога `UNTRA_FONTS_DIR`.

use untra_gfx::{FontQuery, Fonts, TextAlign, TextBaseline, TextLayout};

fn fonts() -> Fonts {
    let dir = std::path::PathBuf::from(std::env::var_os("UNTRA_FONTS_DIR").expect("UNTRA_FONTS_DIR"));
    let profile = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/windows-x64-cft157-ref.json"
    ))
    .unwrap();
    let prof = untra_profile::load(&profile).unwrap();
    Fonts::with_dir(&prof.fonts, &dir).unwrap().windows_rules(true)
}

/// Эталон Chrome 157 (`fp.json`, `canvas_text.metrics`): `😀👍🏽` у Arial, Times New Roman,
/// Consolas — два глифа Segoe UI Emoji по 2812/2048 em (U+1F600; U+1F44D U+1F3FD — лигатура).
#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn emoji_width_does_not_depend_on_primary_font() {
    let fonts = fonts();
    let layout = TextLayout { align: TextAlign::Start, baseline: TextBaseline::Alphabetic, rtl: false };
    let text = "😀👍🏽";
    for family in ["Arial", "Times New Roman", "Consolas"] {
        let q = FontQuery { families: &[family], size_px: 16.0, weight: 400, italic: false };
        let primary = fonts.font(&q).unwrap();
        let emoji = fonts.color_emoji_font(&q).unwrap();
        assert_eq!(emoji.family(), "Segoe UI Emoji");
        let pieces = [(0..text.len(), emoji)];
        let m = primary.measure_text_pieces(text, layout, &pieces);
        assert_eq!(m.width, 43.9375, "{family}");
        assert_eq!(primary.canvas_width(text, &pieces), 43.9375, "{family}");
        // Без отрезков — .notdef первичного шрифта.
        assert_ne!(primary.measure_text(text, layout).width, 43.9375, "{family}");
    }
}

/// ZWJ-последовательность, разбитая на отрезки по символам одним шрифтом, формируется как целая:
/// `ccmp` Segoe UI Emoji склеивает «👨‍👩‍👧» в один глиф (`HarfBuzzShaper::ShapeSegment` берёт один шрифт
/// на весь сегмент), ширина не равна сумме трёх глифов.
#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn zwj_sequence_split_into_pieces_is_one_glyph() {
    let fonts = fonts();
    let layout = TextLayout { align: TextAlign::Start, baseline: TextBaseline::Alphabetic, rtl: false };
    let q = FontQuery { families: &["sans-serif"], size_px: 32.0, weight: 400, italic: false };
    let primary = fonts.font(&q).unwrap();
    for text in ["👨‍👩‍👧", "👨‍👩", "😀👍🏽🇺🇸👨‍👩‍👧"] {
        let whole = [(0..text.len(), fonts.color_emoji_font(&q).unwrap())];
        let split: Vec<_> = text.char_indices().map(|(b, c)| (b..b + c.len_utf8(), fonts.color_emoji_font(&q).unwrap())).collect();
        let w = primary.measure_text_pieces(text, layout, &whole).width;
        assert_eq!(primary.measure_text_pieces(text, layout, &split).width, w, "{text}");
        assert_eq!(f64::from(primary.canvas_width(text, &split)), w, "{text}");
    }
    let single = fonts.color_emoji_font(&q).unwrap();
    let man = primary.measure_text_pieces("👨", layout, &[(0..4, single)]).width;
    let family = "👨‍👩‍👧";
    let pieces = [(0..family.len(), fonts.color_emoji_font(&q).unwrap())];
    assert!(primary.measure_text_pieces(family, layout, &pieces).width < 2.0 * man);
}
