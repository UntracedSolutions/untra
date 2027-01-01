//! Цвета ключевых слов: `is_color_keyword` (`StyleColor::IsColorKeyword`) и `named_color`.

use untra_css::{Rgba, ValueId, is_color_keyword, named_color};

fn id(name: &str) -> ValueId {
    ValueId::from_name(name).unwrap_or_else(|| panic!("нет слова {name}"))
}

fn rgb(r: f64, g: f64, b: f64) -> Option<Rgba> {
    Some(Rgba { r, g, b, a: 1.0 })
}

#[test]
fn named_colors() {
    assert_eq!(named_color(id("red")), rgb(255.0, 0.0, 0.0));
    assert_eq!(named_color(id("Orange")), rgb(255.0, 165.0, 0.0));
    assert_eq!(named_color(id("grey")), rgb(128.0, 128.0, 128.0));
    assert_eq!(named_color(id("rebeccapurple")), rgb(102.0, 51.0, 153.0));
    assert_eq!(named_color(id("aliceblue")), rgb(240.0, 248.0, 255.0));
    assert_eq!(
        named_color(id("transparent")),
        Some(Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 })
    );
}

#[test]
fn context_dependent_keywords_have_no_fixed_color() {
    for k in ["currentcolor", "canvas", "canvastext", "buttonface", "menu", "-webkit-link", "-webkit-focus-ring-color", "-internal-search-color"] {
        assert!(is_color_keyword(id(k)), "{k}");
        assert_eq!(named_color(id(k)), None, "{k}");
    }
    for k in ["auto", "none", "block", "inherit"] {
        assert!(!is_color_keyword(id(k)), "{k}");
        assert_eq!(named_color(id(k)), None, "{k}");
    }
}

#[test]
fn every_css_named_color_is_a_blink_color_keyword() {
    // CSS Color 4 §6.1: 148 имён (с `grey`-вариантами и `rebeccapurple`).
    let all: Vec<_> = cssparser::color::all_named_colors().collect();
    assert_eq!(all.len(), 148);
    for (name, (r, g, b)) in all {
        let k = id(name);
        assert!(is_color_keyword(k), "{name}");
        assert_eq!(named_color(k), rgb(r.into(), g.into(), b.into()), "{name}");
    }
    // И обратно: у слов-цветов с фиксированным значением — только эти 148 и `transparent`.
    let fixed = ValueId::all().filter(|&k| named_color(k).is_some()).count();
    assert_eq!(fixed, 149);
}
