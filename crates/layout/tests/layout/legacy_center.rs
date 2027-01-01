//! `text-align: -webkit-left/-right/-center` у родителя сдвигает блочных детей вдоль строчной
//! оси (Blink `WebkitTextAlignAndJustifySelfOffset`, `block_layout_algorithm.cc`): действует,
//! только если у ребёнка нет `auto`-полей и `justify-self` не задан; учитывает `direction`.
//! Контейнер — body без полей шириной 800. Обычный `text-align: center` блоки не двигает.

use super::forms::{parse, stable, user_agent};
use super::*;
use std::sync::Arc;
use untra_css::parse_stylesheet;
use untra_style::{Origin, StyleSheet};

fn page(html: &str) -> (Tree, Layout) {
    let (t, css) = parse(html);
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
    let l = layout(&t, &mut styles, viewport, &NoTextShaping { line_height: px(20.0) });
    (t, l)
}

fn x_of(html: &str, name: &str) -> LayoutUnit {
    let (t, l) = page(html);
    let i = (0..t.nodes.len() as u32)
        .find(|&i| t.attribute(i, "id") == Some(name))
        .unwrap();
    bx(&l, i).offset.left
}

const HEAD: &str = "<html><body style=\"margin:0\">";

/// Свободное место 800 − 200 = 600; `-webkit-center` → x = 300.
#[test]
fn center_block_with_width() {
    let h = format!("{HEAD}<div style=\"text-align:-webkit-center\"><div id=\"a\" style=\"width:200px;height:10px\"></div></div></body></html>");
    assert_eq!(x_of(&h, "a"), px(300.0));
}

/// `-webkit-right`: x = 800 − 200 = 600; `-webkit-left` — 0.
#[test]
fn right_and_left() {
    let r = format!("{HEAD}<div style=\"text-align:-webkit-right\"><div id=\"a\" style=\"width:200px;height:10px\"></div></div></body></html>");
    assert_eq!(x_of(&r, "a"), px(600.0));
    let l = format!("{HEAD}<div style=\"text-align:-webkit-left\"><div id=\"a\" style=\"width:200px;height:10px\"></div></div></body></html>");
    assert_eq!(x_of(&l, "a"), px(0.0));
}

/// `margin-left: auto` решает сам: поле берёт всё место (x = 600), сдвиг не добавляется.
#[test]
fn auto_margin_wins() {
    let h = format!("{HEAD}<div style=\"text-align:-webkit-center\"><div id=\"a\" style=\"width:200px;height:10px;margin-left:auto\"></div></div></body></html>");
    assert_eq!(x_of(&h, "a"), px(600.0));
}

/// rtl: блок прижат к правому краю (x = 600); `-webkit-center` — по центру (300);
/// `-webkit-left` в rtl уводит к левому краю (0).
#[test]
fn rtl() {
    let c = format!("{HEAD}<div style=\"direction:rtl;text-align:-webkit-center\"><div id=\"a\" style=\"width:200px;height:10px\"></div></div></body></html>");
    assert_eq!(x_of(&c, "a"), px(300.0));
    let l = format!("{HEAD}<div style=\"direction:rtl;text-align:-webkit-left\"><div id=\"a\" style=\"width:200px;height:10px\"></div></div></body></html>");
    assert_eq!(x_of(&l, "a"), px(0.0));
    let r = format!("{HEAD}<div style=\"direction:rtl;text-align:-webkit-right\"><div id=\"a\" style=\"width:200px;height:10px\"></div></div></body></html>");
    assert_eq!(x_of(&r, "a"), px(600.0));
}

/// `<center><table width:50%>`: таблица 400, x = (800 − 400) / 2 = 200.
#[test]
fn table_in_center() {
    let h = format!("{HEAD}<center><table id=\"a\" style=\"width:50%\"><tr><td>x</td></tr></table></center></body></html>");
    assert_eq!(x_of(&h, "a"), px(200.0));
}

/// Блок без ширины заполняет контейнер: свободного места нет, x = 0.
#[test]
fn fill_block_not_shifted() {
    let h = format!("{HEAD}<div style=\"text-align:-webkit-center\"><div id=\"a\" style=\"height:10px\"></div></div></body></html>");
    assert_eq!(x_of(&h, "a"), px(0.0));
}

/// Обычный `text-align: center` блочных детей не двигает.
#[test]
fn plain_center_does_not_move() {
    let h = format!("{HEAD}<div style=\"text-align:center\"><div id=\"a\" style=\"width:200px;height:10px\"></div></div></body></html>");
    assert_eq!(x_of(&h, "a"), px(0.0));
}
