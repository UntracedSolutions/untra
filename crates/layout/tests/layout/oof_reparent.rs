//! Перенос предшествующего плавающего или вынесенного бокса в анонимный блок: Blink
//! `LayoutBlockFlow::AddChild` (layout_block_flow.cc:248-273) создаёт анонимный блок для
//! строчного ребёнка и переносит в него ровно одного предшествующего соседа
//! (`ReparentPrecedingFloatingOrOutOfFlow`, :117-125). Шрифт-заглушка: знак шириной в `font-size`,
//! строка — `font-size`; `rt` — `font-size: 50%` (UA).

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
        px(text.chars().count() as f32 * font_size(style))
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

/// `div#c` шириной 400 в нулевых полях; `p` без полей высотой в строку (20).
fn page(body: &str) -> (Tree, Layout) {
    let html = format!(
        "<html><head><style>body {{ margin: 0; font-size: 20px }} \
         div#c {{ width: 400px }} p {{ margin: 0 }}</style></head><body><div id=\"c\">{body}</div></body></html>"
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

fn id(t: &Tree, name: &str) -> u32 {
    (0..t.nodes.len() as u32)
        .find(|&i| t.attribute(i, "id") == Some(name))
        .unwrap()
}

fn b(t: &Tree, l: &Layout, name: &str) -> PhysicalRect {
    bx(l, id(t, name))
}

fn rects(t: &Tree, l: &Layout, name: &str) -> Vec<PhysicalRect> {
    l.client_rects(&ScrollState::default(), id(t, name))
}

const ABS: &str = "position:absolute;display:block;width:10px;height:5px";

/// `p` (0..20), затем вынесенный бокс и `ruby`. Строчный `ruby` создаёт анонимный блок, `o`
/// уходит в него первым; строка опускается на 10 под аннотацию (как `r1` в ruby.rs), статическая
/// позиция блочного `o` — верх строки: 20 + 10 = 30. Без переноса было бы 20 (верх блока).
#[test]
fn abspos_before_ruby_moves_into_anonymous_block() {
    let (t, l) = page(&format!(
        "<p>P</p><i id=\"o\" style=\"{ABS}\"></i><ruby>AB<rt>CDEFGH</rt></ruby>"
    ));
    assert_eq!(b(&t, &l, "o"), rect(0.0, 30.0, 10.0, 5.0));
}

/// Переносится ровно один непосредственный предшественник: `o1` остаётся блочным соседом
/// (верх блока 20), `o2` — в анонимном блоке (30).
#[test]
fn only_one_preceding_box_moves() {
    let (t, l) = page(&format!(
        "<p>P</p><i id=\"o1\" style=\"{ABS}\"></i><i id=\"o2\" style=\"{ABS}\"></i>\
         <ruby>AB<rt>CDEFGH</rt></ruby>"
    ));
    assert_eq!(b(&t, &l, "o1").offset.top, px(20.0));
    assert_eq!(b(&t, &l, "o2").offset.top, px(30.0));
}

/// Плавающий перед текстом после блока: до переноса `f` — соседний блок, после — первый в
/// анонимном блоке. Результат тот же: `f` в (0, 20), строка (30, 20) правее него, анонимный блок
/// высотой 20 (плавающий в высоту не входит), `div#c` — 40.
#[test]
fn float_before_text_keeps_geometry() {
    let (t, l) = page(
        "<p>P</p><i id=\"f\" style=\"float:left;width:30px;height:5px\"></i><span id=\"s\">AB</span>",
    );
    assert_eq!(b(&t, &l, "f"), rect(0.0, 20.0, 30.0, 5.0));
    assert_eq!(rects(&t, &l, "s"), vec![rect(30.0, 20.0, 40.0, 20.0)]);
    assert_eq!(b(&t, &l, "c"), rect(0.0, 0.0, 400.0, 40.0));
}

/// Поле под `p` схлопывается с нулевым полем анонимного блока: NG разрешает BFC-смещение
/// блока (и плавающего в нём) с учётом накопленного отступа 10, `f` и строка — на 20 + 10 = 30,
/// как соседний плавающий, у которого отступ разрешается тем же путём (`HandleFloat` →
/// `ResolveBfcBlockOffset` с пеньком отступов). `div#c` = 30 + 20.
#[test]
fn float_before_text_after_margin() {
    let (t, l) = page(
        "<p style=\"margin-bottom:10px\">P</p>\
         <i id=\"f\" style=\"float:left;width:30px;height:5px\"></i><span id=\"s\">AB</span>",
    );
    assert_eq!(b(&t, &l, "f"), rect(0.0, 30.0, 30.0, 5.0));
    assert_eq!(rects(&t, &l, "s"), vec![rect(30.0, 30.0, 40.0, 20.0)]);
    assert_eq!(b(&t, &l, "c"), rect(0.0, 0.0, 400.0, 50.0));
}

/// `clear: left` у переносимого плавающего: левый `f0` (0..50) стоит перед `p`; `f` очищается от
/// него — верх 50; строка текста по-прежнему на 20 правее `f0` (x = 30), `f` её не сдвигает.
#[test]
fn cleared_float_before_text() {
    let (t, l) = page(
        "<i id=\"f0\" style=\"float:left;width:30px;height:50px\"></i><p>P</p>\
         <i id=\"f\" style=\"float:left;clear:left;width:30px;height:5px\"></i><span id=\"s\">AB</span>",
    );
    assert_eq!(b(&t, &l, "f0"), rect(0.0, 0.0, 30.0, 50.0));
    assert_eq!(b(&t, &l, "f").offset.top, px(50.0));
    assert_eq!(rects(&t, &l, "s")[0].offset.top, px(20.0));
}

/// Вынесенный бокс первым, дальше текст и `p`: блочных детей до текста нет, отрезок
/// (`GetInlineRun`) целиком уходит в анонимный блок — переноса нет, верх строки 0 + 10 (ruby).
#[test]
fn abspos_first_child_stays_in_run() {
    let (t, l) = page(&format!(
        "<i id=\"o\" style=\"{ABS}\"></i><ruby>AB<rt>CDEFGH</rt></ruby><p>P</p>"
    ));
    assert_eq!(b(&t, &l, "o"), rect(0.0, 10.0, 10.0, 5.0));
}

/// Вынесенный бокс после `p` без текста дальше остаётся блочным соседом: 20.
#[test]
fn abspos_after_block_without_text() {
    let (t, l) = page(&format!("<p>P</p><i id=\"o\" style=\"{ABS}\"></i>"));
    assert_eq!(b(&t, &l, "o"), rect(0.0, 20.0, 10.0, 5.0));
}

/// Анонимный блок уже есть (`p`, текст, вынесенный бокс): `o` дописывается в него, после
/// строки текста (20 + 20 = 40 — блочный `o` в строчном контексте после содержимого).
#[test]
fn abspos_after_anonymous_block_is_appended() {
    let (t, l) = page(&format!("<p>P</p>AB<i id=\"o\" style=\"{ABS}\"></i>"));
    assert_eq!(b(&t, &l, "o"), rect(0.0, 40.0, 10.0, 5.0));
}
