//! `letter-spacing` и `word-spacing`: ширина отрезка и позиции глифов.
use untra_gfx::{DisplayList, Font, FontQuery, Fonts, Item, Pixels, Rect, Rgba, Spacing, rasterize};

const WHITE: Rgba = Rgba::new(255, 255, 255, 255);

fn fonts() -> Fonts {
    crate::testfonts::setup();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
    Fonts::new(&untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap().fonts).unwrap()
}

fn sans(fonts: &Fonts) -> Font<'_> {
    fonts.font(&FontQuery { families: &["DejaVu Sans"], size_px: 16.0, weight: 400, italic: false }).unwrap()
}

/// Сколько интервалы добавили к ширине.
fn added(f: &Font, text: &str, letter: f32, word: f32) -> f32 {
    f.width_spaced(text, Spacing::new(letter, word)) - f.width(text)
}

fn near(a: f32, b: f32, what: &str) {
    assert!((a - b).abs() < 0.01, "{what}: {a} != {b}");
}

#[test]
fn zero_spacing_is_plain_width() {
    let fonts = fonts();
    let f = sans(&fonts);
    assert!(Spacing::new(0.0, 0.0).is_zero());
    assert_eq!(f.width_spaced("office a", Spacing::default()), f.width("office a"));
    assert_eq!(f.width_spaced("", Spacing::new(3.0, 3.0)), 0.0);
}

/// Интервал — после каждого кластера, последнего тоже; отрицательный сужает.
#[test]
fn letters_and_spaces() {
    let fonts = fonts();
    let f = sans(&fonts);
    near(added(&f, "abc", 2.0, 0.0), 6.0, "letter");
    near(added(&f, "abc", -1.5, 0.0), -4.5, "отрицательный letter");
    near(added(&f, "a b\u{A0}c", 0.0, 5.0), 10.0, "word: пробел и NBSP");
    near(added(&f, "a\u{2003}b", 0.0, 5.0), 0.0, "word: em space — не разделитель слов");
    near(added(&f, "a b", 2.0, 5.0), 11.0, "вместе");
    // Повтор — из кеша ширин, свои записи у каждой пары интервалов.
    near(added(&f, "abc", 2.0, 0.0), 6.0, "повтор");
    near(added(&f, "abc", 3.0, 0.0), 9.0, "другой интервал");
}

/// Кластер — графема, как у HarfBuzz с `MONOTONE_GRAPHEMES`; символы нулевой ширины интервала не
/// получают.
#[test]
fn clusters() {
    let fonts = fonts();
    let f = sans(&fonts);
    near(added(&f, "q\u{301}\u{300}x", 4.0, 0.0), 8.0, "метки");
    near(added(&f, "a\u{200B}b\u{AD}c\u{2060}", 4.0, 0.0), 12.0, "нулевая ширина");
    near(added(&f, "a\u{200C}b", 4.0, 0.0), 8.0, "ZWNJ");
    near(added(&f, "\u{1F44D}\u{1F3FD}", 4.0, 0.0), 4.0, "модификатор эмодзи");
    near(added(&f, "\u{1F468}\u{200D}\u{1F469}", 4.0, 0.0), 4.0, "ZWJ-последовательность");
    near(added(&f, "\u{1F1E9}\u{1F1EA}\u{1F1EB}\u{1F1F7}", 4.0, 0.0), 8.0, "два флага");
    near(added(&f, "\u{10330}", 4.0, 0.0), 4.0, "суррогатная пара");
}

/// При ненулевом `letter-spacing` лигатур нет; `word-spacing` их не трогает.
#[test]
fn ligatures() {
    let fonts = fonts();
    let f = sans(&fonts);
    let letters: f32 = ["o", "f", "f", "i", "c", "e"].iter().map(|s| f.width(s)).sum();
    let w = f.width_spaced("office", Spacing::new(1.0, 0.0));
    assert!((w - letters - 6.0).abs() < 1.0, "{w} / {letters}");
    near(added(&f, "office", 0.0, 9.0), 0.0, "word");
}

/// Соединяемое письмо: интервал — только у пробелов; общие знаки прогона — его письма.
#[test]
fn cursive_scripts() {
    let fonts = fonts();
    let f = sans(&fonts);
    near(added(&f, "\u{628}\u{628}\u{628}", 5.0, 0.0), 0.0, "арабский");
    near(added(&f, "\u{628}\u{628} \u{628}.", 5.0, 0.0), 5.0, "пробел между словами");
    near(added(&f, "\u{5D0}\u{5D1}\u{5D2}", 5.0, 0.0), 15.0, "иврит");
}

fn draw(f: &Font, text: &str, spacing: Spacing, scale: f32) -> Pixels {
    let items = vec![Item::Text { font: f.clone(), text: text.into(), x: 10.0, baseline: 30.0, color: Rgba::new(0, 0, 0, 255), spacing }];
    rasterize(&DisplayList { items }, Rect::new(0.0, 0.0, 200.0, 40.0), scale, Some(WHITE)).unwrap()
}

/// Отрезки столбцов с краской: (первый, последний).
fn columns(p: &Pixels) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for x in 0..p.width() {
        if (0..p.height()).all(|y| p.pixel(x, y) == Some(WHITE)) {
            continue;
        }
        match out.last_mut() {
            Some(r) if r.1 + 1 == x => r.1 = x,
            _ => out.push((x, x)),
        }
    }
    out
}

/// Глифы стоят там, где их посчитала ширина: каждый следующий сдвинут ещё на интервал × масштаб.
#[test]
fn glyph_positions() {
    let fonts = fonts();
    let f = sans(&fonts);
    for scale in [1.0f32, 2.0] {
        let plain = columns(&draw(&f, "l l l", Spacing::default(), scale));
        let spaced = columns(&draw(&f, "l l l", Spacing::new(4.0, 6.0), scale));
        assert_eq!((plain.len(), spaced.len()), (3, 3));
        for (i, (p, s)) in plain.iter().zip(&spaced).enumerate() {
            let shift = (i as f32 * (4.0 + 4.0 + 6.0) * scale) as u32;
            assert_eq!((p.0 + shift, p.1 + shift), *s, "масштаб {scale}, буква {i}");
        }
    }
}

/// RTL: первый в визуальном порядке глиф не сдвигается, интервал — справа от каждого.
#[test]
fn rtl_positions() {
    let fonts = fonts();
    let f = sans(&fonts);
    let word = "\u{5D5}\u{5D5}\u{5D5}";
    let plain = columns(&draw(&f, word, Spacing::new(1.0, 0.0), 1.0));
    let spaced = columns(&draw(&f, word, Spacing::new(8.0, 0.0), 1.0));
    assert_eq!((plain.len(), spaced.len()), (3, 3));
    for (i, (p, s)) in plain.iter().zip(&spaced).enumerate() {
        assert_eq!(p.0 + 7 * i as u32, s.0, "глиф {i}");
    }
}
