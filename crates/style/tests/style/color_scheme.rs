//! `color-scheme`: используемая схема, схемы страницы и предпочтение, системные цвета,
//! `light-dark()`. Ожидания — снимок Chrome 157.0.8103.78 win64 (`getComputedStyle`), кроме
//! [`change_equals_fresh`]: там сравниваются свои же свежие стили.

use super::*;
use untra_style::ColorSchemeFlags;

const LD: &str = "light-dark(rgb(1, 1, 1), rgb(2, 2, 2))";

fn scheme(prefers: ColorScheme) -> MediaEnv {
    MediaEnv { color_scheme: prefers, ..env(800.0, "screen") }
}

fn page(names: &str) -> ColorSchemeFlags {
    let has = |n: &str| names.split(' ').any(|w| w == n);
    ColorSchemeFlags { light: has("light"), dark: has("dark"), only: has("only") }
}

fn document(css: &str, meta: &str, prefers: ColorScheme) -> Styles {
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    st.set_media_env(scheme(prefers));
    st.set_page_color_schemes(page(meta));
    st
}

/// Слова `color-scheme` элемента, схемы страницы и предпочтение → тёмная ли схема, `normal` ли она.
#[test]
fn used_scheme() {
    use ColorScheme::{Dark, Light};
    let t = animations::tree(vec![]);
    for (own, meta, prefers, dark, normal) in [
        ("normal", "", Dark, false, true),
        ("light", "", Dark, false, false),
        ("dark", "", Light, true, false),
        ("light dark", "", Light, false, false),
        ("light dark", "", Dark, true, false),
        ("dark light", "", Light, false, false),
        ("light only", "", Dark, false, false),
        ("dark only", "", Light, true, false),
        ("sepia", "", Dark, false, true),
        ("sepia", "dark", Dark, false, true),
        ("sepia dark", "", Light, true, false),
        ("normal", "dark", Light, true, false),
        ("normal", "light dark", Dark, true, false),
        ("normal", "light dark", Light, false, false),
        ("normal", "light", Dark, false, false),
        ("initial", "dark", Light, true, false),
        ("unset", "dark", Light, true, false),
        ("light", "dark", Dark, false, false),
    ] {
        let css = format!(".t {{ color-scheme: {own}; color: {LD} }}");
        let s = document(&css, meta, prefers).resolve(&t, 2);
        let what = format!("{own} / meta {meta:?} / {prefers:?}");
        assert_eq!((s.dark_scheme(), s.normal_scheme()), (dark, normal), "{what}");
        assert_eq!(text(&s, "color"), if dark { "rgb(2, 2, 2)" } else { "rgb(1, 1, 1)" }, "{what}");
    }
}

/// Схема наследуется, `normal` её снимает; цвет наследник получает готовым.
#[test]
fn inheritance() {
    let t = animations::tree(vec![]);
    let css = |own: &str| format!(".p {{ color-scheme: dark; color: canvastext }} .t {{ {own}; background-color: canvas }}");
    for (own, color, back) in [
        ("top: 0", "rgb(255, 255, 255)", "rgb(18, 18, 18)"),
        ("color-scheme: light", "rgb(255, 255, 255)", "rgb(255, 255, 255)"),
        ("color-scheme: normal", "rgb(255, 255, 255)", "rgb(255, 255, 255)"),
        ("color-scheme: light; color: initial", "rgb(0, 0, 0)", "rgb(255, 255, 255)"),
        ("color: initial", "rgb(255, 255, 255)", "rgb(18, 18, 18)"),
        ("color-scheme: light; color: currentcolor", "rgb(255, 255, 255)", "rgb(255, 255, 255)"),
    ] {
        let s = document(&css(own), "", ColorScheme::Light).resolve(&t, 2);
        assert_eq!((text(&s, "color"), text(&s, "background-color")), (color.into(), back.into()), "{own}");
    }
}

/// Цвет корня без своего `color` — начальный по его схеме; `unset` и `inherit` берут чёрный цвет
/// стиля документа.
#[test]
fn root_color() {
    let t = animations::tree(vec![]);
    for (own, meta, want) in [
        ("", "", "rgb(0, 0, 0)"),
        ("color-scheme: dark", "", "rgb(255, 255, 255)"),
        ("", "dark", "rgb(255, 255, 255)"),
        ("color-scheme: light", "dark", "rgb(0, 0, 0)"),
        ("color-scheme: dark; color: initial", "", "rgb(255, 255, 255)"),
        ("color-scheme: dark; color: revert", "", "rgb(255, 255, 255)"),
        ("color-scheme: dark; color: unset", "", "rgb(0, 0, 0)"),
        ("color-scheme: dark; color: inherit", "", "rgb(0, 0, 0)"),
    ] {
        let mut st = document(&format!("html {{ {own} }}"), meta, ColorScheme::Light);
        for idx in [0, 3] {
            assert_eq!(text(&st.resolve(&t, idx), "color"), want, "{own} / meta {meta:?} / {idx}");
        }
    }
}

/// Ветвь изображения выбирается при вычислении; `none` в ней — прозрачная картинка.
#[test]
fn images() {
    let t = animations::tree(vec![]);
    let gradient = format!("light-dark(none, linear-gradient({LD}, red))");
    let cases = [
        ("light-dark(url(\"data:,a\"), none)", ["url(\"data:,a\")", "image(rgba(0, 0, 0, 0))"]),
        ("light-dark(light-dark(url(\"data:,a\"), none), url(\"data:,b\"))", ["url(\"data:,a\")", "url(\"data:,b\")"]),
        ("light-dark(image-set(url(\"data:,a\") 1x), url(\"data:,a\"))", ["image-set(url(\"data:,a\") 1dppx)", "url(\"data:,a\")"]),
        (&gradient, ["image(rgba(0, 0, 0, 0))", "linear-gradient(rgb(2, 2, 2), rgb(255, 0, 0))"]),
    ];
    for prop in ["background-image", "list-style-image", "border-image-source", "mask-image"] {
        for (value, wants) in &cases {
            for (own, want) in ["light", "dark"].iter().zip(wants) {
                let css = format!(".t {{ color-scheme: {own}; {prop}: {value} }}");
                let s = document(&css, "", ColorScheme::Light).resolve(&t, 2);
                assert_eq!(text(&s, prop), *want, "{prop}: {value} / {own}");
            }
        }
    }
}

/// Анимация дискретна, и цвета считаются по схеме кадра.
#[test]
fn animation() {
    for (at, scheme, color) in [(0.0, "light", "rgb(1, 1, 1)"), (0.49, "light", "rgb(1, 1, 1)"), (0.5, "dark", "rgb(2, 2, 2)")] {
        let steps = vec![animations::anim("color-scheme", Some("light"), Some("dark"), at)];
        let s = animations::animated(&format!(".t {{ color: {LD} }}"), steps);
        assert_eq!((text(&s, "color-scheme"), text(&s, "color")), (scheme.into(), color.into()), "{at}");
    }
}

/// Системное слово в кадрах `drop-shadow()` — по схеме элемента.
#[test]
fn animated_shadow_word() {
    for (scheme, color) in [("light", "rgb(255, 255, 255)"), ("dark", "rgb(18, 18, 18)")] {
        let frame = "drop-shadow(canvas 2px 2px)";
        let steps = vec![animations::anim("filter", Some(frame), Some(frame), 0.5)];
        let s = animations::animated(&format!(".t {{ color-scheme: {scheme} }}"), steps);
        assert_eq!(text(&s, "filter"), format!("drop-shadow({color} 2px 2px 0px)"));
    }
}

/// Типизированное свойство вычисляется по схеме элемента, где задано; дальше идёт готовый цвет.
#[test]
fn registered() {
    let t = animations::tree(vec![]);
    let css = format!(
        "@property --c {{ syntax: \"<color>\"; inherits: true; initial-value: red }}
         @property --i {{ syntax: \"<image>\"; inherits: true; initial-value: light-dark(url(a), none) }}
         .p {{ --c: {LD} }}
         .t {{ color-scheme: dark; --i: light-dark(none, url(b)); color: var(--c) }}
         .c {{ --c: {LD} }}"
    );
    let mut st = document(&css, "", ColorScheme::Light);
    let mut get = |idx, name: &str| st.resolve(&t, idx).custom_property(name).map(str::to_owned);
    assert_eq!(get(1, "--c").as_deref(), Some("rgb(1, 1, 1)"));
    assert_eq!(get(2, "--c").as_deref(), Some("rgb(1, 1, 1)"));
    assert_eq!(get(3, "--c").as_deref(), Some("rgb(2, 2, 2)"));
    // Изображений в снимке нет: по `ComputeRegisteredPropertyValue`.
    assert_eq!(get(1, "--i").as_deref(), Some("url(\"a\")"));
    assert_eq!(get(2, "--i").as_deref(), Some("url(\"b\")"));
}

/// Готовые стили зависят от схем страницы и предпочтения: после их смены стиль каждого элемента и
/// псевдоэлемента тот же, что у документа, вычисленного сразу в конечном состоянии.
#[test]
fn change_equals_fresh() {
    let css = format!(
        "html {{ background-color: canvas }} .p {{ color-scheme: light dark; color: {LD} }}
         .t {{ background-color: canvas; border-color: {LD} }} .c {{ color-scheme: normal; color: canvastext }}
         .t::before {{ content: 'x'; color: {LD}; color-scheme: normal }}"
    );
    let t = animations::tree(vec![]);
    let show = |st: &mut Styles| -> Vec<String> {
        let mut all: Vec<_> = (0..4).map(|i| st.resolve(&t, i)).collect();
        all.push(st.resolve_pseudo(&t, 2, Pseudo::Before));
        all.iter()
            .map(|s| {
                let props = ["color-scheme", "color", "background-color", "border-top-color"].map(|p| text(s, p));
                format!("{props:?} {} {}", s.dark_scheme(), s.normal_scheme())
            })
            .collect()
    };
    let states = [
        ("", ColorScheme::Light),
        ("", ColorScheme::Dark),
        ("dark", ColorScheme::Dark),
        ("light dark", ColorScheme::Light),
        ("light dark", ColorScheme::Dark),
        ("light", ColorScheme::Dark),
        ("", ColorScheme::Light),
    ];
    let mut st = document(&css, "", ColorScheme::Light);
    let mut seen = std::collections::BTreeSet::new();
    for (meta, prefers) in states {
        st.set_page_color_schemes(page(meta));
        st.set_media_env(scheme(prefers));
        let got = show(&mut st);
        assert_eq!(got, show(&mut document(&css, meta, prefers)), "{meta:?} / {prefers:?}");
        seen.insert(got);
        // Новый набор таблиц того же документа схем не теряет.
        let mut after = Styles::new_after(&st, vec![sheet(Origin::Author, &css)], MEDIA);
        assert_eq!(show(&mut after), show(&mut st), "{meta:?} / {prefers:?}");
    }
    assert!(seen.len() >= 4, "состояния должны различаться: {}", seen.len());
}
