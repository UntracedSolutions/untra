//! `text-transform` меняет текст до измерения (Blink `ApplyTextTransform`): `ß` → `SS` — два знака.

use super::*;
use untra_css::ValueId as K;
use untra_layout::text_transform::transform;

fn width_of(css: &str, texts: &[&'static str]) -> f32 {
    let (mut t, body) = doc();
    let d = t.el(body, "div", &format!("display: inline-block; {css}"));
    for s in texts {
        t.add_text(d, s);
    }
    let l = run_mono(&t);
    bx(&l, d).size.width.to_f32()
}

#[test]
fn uppercase_expands_before_measure() {
    assert_eq!(width_of("text-transform: uppercase", &["ß"]), 20.0);
    assert_eq!(width_of("", &["ß"]), 10.0);
}

#[test]
fn lowercase_applies() {
    assert_eq!(width_of("text-transform: lowercase", &["İ"]), 20.0);
}

#[test]
fn capitalize_keeps_word_start_across_nodes() {
    // Инлайн и граница узлов слово не рвут; после пробела — новое слово, `ß` одним знаком.
    assert_eq!(width_of("text-transform: capitalize", &["a", "ß"]), 20.0);
    assert_eq!(width_of("text-transform: capitalize", &["a ", "ß"]), 30.0);
}

#[test]
fn capitalize_follows_blink_word_boundaries() {
    let cap = |s: &str, prev| transform(s, K::Capitalize, false, prev);
    assert_eq!(cap("can't o\u{2019}neil a.b foo_bar 1st", ' '), "Can't O\u{2019}neil A.b Foo_bar 1st");
    assert_eq!(cap("a-b/c (d) e\u{a0}f 'g", ' '), "A-B/C (D) E\u{a0}F 'G");
    assert_eq!(cap("co\u{ad}op e\u{301}t \u{df} \u{1c6} \u{10d0}", ' '), "Co\u{ad}op E\u{301}t \u{df} \u{1c5} \u{10d0}");
    assert_eq!(cap("'t", 'n'), "'t");
    assert_eq!(cap("bc", 'a'), "bc");
}

#[test]
fn capitalize_after_atomic_box_and_ideograph() {
    let cap = |s| transform(s, K::Capitalize, false, ' ');
    assert_eq!(cap("\u{65e5}\u{672c}abc \u{30ab}x"), "\u{65e5}\u{672c}Abc \u{30ab}X");
    // Ширины равны, поэтому регистр проверяется по отрезкам отрисовки.
    let (mut t, body) = doc();
    let d = t.el(body, "div", "display: block; text-transform: capitalize");
    let a = t.el(d, "span", "display: inline-block");
    t.add_text(a, "a");
    t.add_text(d, "b");
    t.el(d, "span", "display: inline-block; width: 5px");
    t.add_text(d, "c");
    let l = run_mono(&t);
    let mut runs: Vec<String> = l
        .paint(&t, &ScrollState::default())
        .into_iter()
        .filter_map(|i| match i {
            untra_layout::PaintItem::Text(t) => Some(t.text.to_owned()),
            _ => None,
        })
        .collect();
    runs.sort();
    assert_eq!(runs, ["A", "C", "b"]);
}

#[test]
fn offset_map_points_at_source_chars() {
    use untra_layout::text_transform::mapped;
    assert_eq!(mapped("a\u{df}b", K::Uppercase, ' '), ("ASSB".to_owned(), vec![0, 1, 1, 2, 3]));
    assert_eq!(mapped("\u{130}x", K::Lowercase, ' ').1, vec![0, 0, 1, 2]);
}

#[test]
fn uppercase_keeps_georgian_mkhedruli() {
    assert_eq!(transform("\u{10d0}\u{1c91}\u{df}", K::Uppercase, false, ' '), "\u{10d0}\u{10d1}SS");
}

/// Смена длины текста: отрезки отрисовки согласованы с преобразованным текстом, а не с DOM.
#[test]
fn expanded_text_runs_stay_on_char_boundaries() {
    let (mut t, body) = doc();
    let d = t.el(body, "div", "display: block; width: 45px; text-transform: uppercase");
    t.add_text(d, "a\u{df} \u{df}\u{df}  \u{149}b");
    let l = run_mono(&t);
    let runs: Vec<_> = l
        .paint(&t, &ScrollState::default())
        .into_iter()
        .filter_map(|i| match i {
            untra_layout::PaintItem::Text(t) => Some((t.text.to_owned(), t.chars)),
            _ => None,
        })
        .collect();
    let text: Vec<&str> = runs.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(text, ["ASS", "SSSS", "\u{2bc}NB"]);
    for (s, chars) in &runs {
        assert_eq!(s.chars().count(), chars.len());
    }
}
