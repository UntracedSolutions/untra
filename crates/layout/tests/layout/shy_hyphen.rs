//! Ширина дефиса мягкого переноса входит в ширину строки один раз: Blink
//! `LineBreaker::AddHyphen` (line_breaker.cc:741-753) прибавляет `hyphen.InlineSize()` к последнему
//! `InlineItemResult` строки, `hyphen_index_` — одна на строку. Шрифт-заглушка: знак шириной в
//! `font-size`, U+00AD — нулевой ширины (как у настоящих шрифтов), дефис `-` — `font-size`.

use super::forms::{parse, stable, user_agent};
use super::*;
use std::sync::Arc;
use untra_css::parse_stylesheet;
use untra_layout::{FontMetrics, TextMeasure};
use untra_style::{ComputedStyle, Origin, StyleSheet};

struct Mono;

fn font_size(style: &ComputedStyle) -> f32 {
    let size =
        untra_style::computed_text(style, PropertyId::from_name("font-size").unwrap(), None).unwrap();
    size.strip_suffix("px").unwrap().parse().unwrap()
}

impl TextMeasure for Mono {
    fn width(&self, text: &str, style: &ComputedStyle) -> LayoutUnit {
        let n = text.chars().filter(|&c| c != '\u{AD}').count();
        px(n as f32 * font_size(style))
    }
    fn metrics(&self, style: &ComputedStyle) -> FontMetrics {
        let s = font_size(style);
        FontMetrics {
            ascent: px(0.8 * s),
            descent: px(0.2 * s),
            line_spacing: px(s),
        }
    }
}

fn page(width: u32, body: &str) -> (Tree, Layout) {
    let html = format!(
        "<html><head><style>body {{ margin: 0 }} div {{ width: {width}px; font-size: 10px; \
         text-align: right }}</style></head><body><div id=\"d\">{body}</div></body></html>"
    );
    let (t, css) = parse(&html);
    let author = StyleSheet::new(Origin::Author, Arc::new(parse_stylesheet(&css, &CTX)));
    let mut styles = Styles::new(
        vec![user_agent(), author],
        Media {
            viewport_width: 800.0,
            viewport_height: 600.0,
            default_font_size: 16.0,
        },
    );
    styles.set_features(stable);
    let viewport = Viewport {
        width: px(800.0),
        height: px(600.0),
    };
    let l = layout(&t, &mut styles, viewport, &Mono);
    (t, l)
}

fn first_line(t: &Tree, l: &Layout, name: &str) -> PhysicalRect {
    let i = (0..t.nodes.len() as u32)
        .find(|&i| t.attribute(i, "id") == Some(name))
        .unwrap();
    l.client_rects(&ScrollState::default(), i)[0]
}

/// Три группы смежных отрезков одного узла (`aa␠`, `bb`, `␠cc`): `aa bb cc-` — 9 знаков = 90,
/// в 95 `dd` не входит (`aa bb ccdd` = 100). Выравнивание вправо: `aa` на 95 − 90 = 5.
#[test]
fn hyphen_counted_once_with_several_groups() {
    let (t, l) = page(95, "<i id=\"a\">aa</i> <b>bb</b> cc\u{AD}dd");
    assert_eq!(first_line(&t, &l, "a").offset.left, px(5.0));
}

/// Дефис — единственный отрезок своей группы (`cc­` в `b`): `aa cc-` = 60, в 65 `dd` не входит
/// (`aa ccdd` = 70), `aa` на 65 − 60 = 5.
#[test]
fn hyphen_counted_once_in_single_piece_group() {
    let (t, l) = page(65, "<i id=\"a\">aa</i> <b>cc\u{AD}</b>dd");
    assert_eq!(first_line(&t, &l, "a").offset.left, px(5.0));
}
