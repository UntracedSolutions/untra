//! Боксы `::before`, `::after` и `::marker`: текст `content` (строки, кавычки, счётчики), маркер
//! пункта списка, обёртка-clearfix, вынесенный из потока псевдоэлемент. Ожидания — по CSS
//! Generated Content 3 §2, CSS Lists 3 §3–4, CSS Pseudo 4 §4 (поведение Blink); ширина знака —
//! 10 px, строка — 20 px.

use super::*;
use std::sync::Arc;
use untra_css::parse_stylesheet;
use untra_style::{Origin, StyleSheet};

pub(super) fn run_css(t: &Tree, css: &str) -> Layout {
    run_sheets(t, css, false)
}

/// [`run_css`] с таблицами агента Linux (`forms::user_agent`).
pub(super) fn run_ua(t: &Tree, css: &str) -> Layout {
    run_sheets(t, css, true)
}

fn run_sheets(t: &Tree, css: &str, ua: bool) -> Layout {
    let author = StyleSheet::new(Origin::Author, Arc::new(parse_stylesheet(css, &CTX)));
    let sheets = if ua {
        vec![super::forms::user_agent(), author]
    } else {
        vec![author]
    };
    let mut styles = Styles::new(
        sheets,
        Media {
            viewport_width: 800.0,
            viewport_height: 600.0,
            default_font_size: 16.0,
        },
    );
    if ua {
        styles.set_features(super::forms::stable);
    }
    let viewport = Viewport {
        width: px(800.0),
        height: px(600.0),
    };
    layout(t, &mut styles, viewport, &Mono)
}

fn width(l: &Layout, el: u32) -> f32 {
    bx(l, el).size.width.to_f32()
}

#[test]
fn quotes_nest_by_tree_order() {
    let (mut t, body) = doc();
    let outer = t.el(body, "span", "display: inline-block");
    let q = t.el(outer, "q", "");
    t.add_text(q, "ab");
    let inner = t.el(q, "q", "");
    t.add_text(inner, "c");
    let none = t.el(body, "span", "display: inline-block; quotes: none");
    let q2 = t.el(none, "q", "");
    t.add_text(q2, "ab");
    let css = "q { display: inline } \
               q::before { content: open-quote } q::after { content: close-quote }";
    let l = run_css(&t, css);
    // “ab‘c’” — 7 знаков.
    assert_eq!(width(&l, outer), 70.0);
    assert_eq!(width(&l, q2), 20.0);
}

#[test]
fn clearfix_contains_floats() {
    let (mut t, body) = doc();
    let a = t.el(body, "div", "display: block");
    t.el(
        a,
        "div",
        "display: block; float: left; width: 10px; height: 50px",
    );
    let b = t.el(body, "section", "display: block");
    t.el(
        b,
        "div",
        "display: block; float: left; width: 10px; height: 30px",
    );
    let css = "div::after { content: ''; display: table; clear: both } \
               section::after { content: ''; display: block; clear: both }";
    let l = run_css(&t, css);
    assert_eq!(bx(&l, a).size.height, px(50.0));
    assert_eq!(bx(&l, b).size.height, px(30.0));
    assert_eq!(bx(&l, b).offset.top, px(58.0));
}

#[test]
fn counters_in_tree_order() {
    let (mut t, body) = doc();
    let list = t.el(body, "ol", "display: block");
    let mut items = Vec::new();
    for _ in 0..10 {
        items.push(t.el(list, "li", "display: block; float: left"));
    }
    let nested = t.el(items[9], "ol", "display: block");
    let deep = t.el(nested, "li", "display: block; float: left");
    t.el(nested, "li", "display: block; float: left");
    let deep2 = t.el(nested, "li", "display: block; float: left");
    let css = "ol { counter-reset: item } li { counter-increment: item } \
               li::before { content: counters(item, '.') } \
               ol ol li::before { content: counters(item, '.') ' ' counter(item, upper-roman) }";
    let l = run_css(&t, css);
    assert_eq!(width(&l, items[0]), 10.0);
    assert_eq!(width(&l, items[8]), 10.0);
    // «10» и плавающий вложенный список «10.1 I».
    assert_eq!(width(&l, deep), 60.0);
    // «10.3 III».
    assert_eq!(width(&l, deep2), 80.0);
}

#[test]
fn markers_inside_and_outside() {
    let (mut t, body) = doc();
    let ol = t.el(body, "ol", "display: block");
    t.attr(ol, "start", "9");
    let inside = t.el(
        ol,
        "li",
        "display: list-item; float: left; list-style-position: inside",
    );
    t.add_text(inside, "a");
    let next = t.el(
        ol,
        "li",
        "display: list-item; float: left; list-style-position: inside",
    );
    t.add_text(next, "a");
    let outside = t.el(ol, "li", "display: list-item; float: left");
    t.add_text(outside, "a");
    let ul = t.el(body, "ul", "display: block");
    let disc = t.el(
        ul,
        "li",
        "display: list-item; float: left; list-style: inside square",
    );
    t.add_text(disc, "a");
    let css = "ol { list-style-type: decimal } ul { list-style-type: disc }";
    let l = run_css(&t, css);
    // «9. a», «10. a», снаружи — только «a»; символьный: WidthOfSymbol (ascent 16: (16*2/3+1)/2+2 = 7, целое),
    // поля -1 и 1em (`InlineMarginsForInside`), текст «a»: 7 - 1 + 16 + 10 = 32.
    assert_eq!(width(&l, inside), 40.0);
    assert_eq!(width(&l, next), 50.0);
    assert_eq!(width(&l, outside), 10.0);
    assert_eq!(width(&l, disc), 32.0);
}

#[test]
fn out_of_flow_and_empty_inline() {
    let (mut t, body) = doc();
    let abs = t.el(body, "div", "display: block; position: relative");
    let empty = t.el(body, "p", "display: block");
    t.el(empty, "span", "display: inline");
    let contents = t.el(body, "b", "display: inline-block");
    let css = "div::before { content: 'xyz'; position: absolute } \
               span::before { content: '' } \
               b::before { content: 'ab'; display: contents }";
    let l = run_css(&t, css);
    assert_eq!(bx(&l, abs).size.height, px(0.0));
    assert_eq!(bx(&l, empty).size.height, px(0.0));
    assert_eq!(width(&l, contents), 20.0);
}

#[test]
fn reversed_list_counts_list_item_boxes() {
    // `InitialCounterForReversedOrderedList`: боксы `list-item` любого тега; `li` с
    // `display: block`, вложенный список и `display: none` не считаются.
    let (mut t, body) = doc();
    let ol = t.el(body, "ol", "display: block");
    t.attr(ol, "reversed", "");
    let item = "display: list-item; float: left; list-style-position: inside";
    let first = t.el(ol, "div", item);
    t.add_text(first, "a");
    for _ in 0..8 {
        t.el(ol, "div", item);
    }
    t.el(ol, "li", item);
    t.el(ol, "li", "display: block");
    t.el(ol, "li", "display: none");
    let nested = t.el(ol, "ol", "display: block");
    t.el(nested, "li", item);
    let l = run_css(&t, "ol { list-style-type: decimal }");
    // Десять пунктов: первый — «10. a».
    assert_eq!(width(&l, first), 50.0);
}

/// Группы, матрицы и 3D-сцены бокса псевдоэлемента — те же, что у ребёнка-элемента с тем же стилем
/// (`NeedsEffectFor2DScaleTransform`, paint_property_tree_builder.cc:1865, — по `LayoutObject`).
#[test]
fn pseudo_box_paints_like_child_element() {
    const BOX: &str = "display: block; width: 20px; height: 10px; background-color: rgb(1, 2, 3)";
    for css in [
        "transform: scale(2)",
        "transform: scale(2); opacity: 0.5",
        "transform: scale(1, 3); mix-blend-mode: multiply",
        "transform: perspective(200px) rotateY(35deg)",
        "transform: translate(3px, 2px); transform-style: preserve-3d",
        "transform-style: preserve-3d",
        "overflow: hidden; border-radius: 4px; transform: scale(2)",
    ] {
        for scene in ["", "; transform-style: preserve-3d"] {
            let run = |pseudo: bool| {
                let (mut t, body) = doc();
                let host = t.el(body, "section", &format!("display: block{scene}"));
                let (kid, sheet) = if pseudo {
                    (host, format!("section::before {{ content: ''; {BOX}; {css} }}"))
                } else {
                    (t.el(host, "div", &format!("{BOX}; {css}")), String::new())
                };
                let l = run_css(&t, &sheet);
                let items = names(&l.paint_screen(&t, &ScrollState::default(), None));
                let own = |i: String| if i[1..] == kid.to_string() { format!("{}{host}", &i[..1]) } else { i };
                items.into_iter().map(own).collect::<Vec<_>>()
            };
            assert_eq!(run(true), run(false), "{css}{scene}");
        }
    }
}

/// Псевдоэлемент `preserve-3d` — лист сцены, как ребёнок-элемент (`CompositingReasonsFor3DSceneLeaf`,
/// compositing_reason_finder.cc:182): сцена даёт слой, и скруглённое отсечение группы смешивания после
/// неё повторяется (`blend-by-scene`, `blend-by-empty-scene` в `page/tests/it/border_radius.tsv`).
#[test]
fn pseudo_element_is_a_scene_leaf() {
    let leaf = "content: ''; display: block; width: 8px; height: 8px; background-color: rgb(1, 2, 3)";
    let repeated = |css: &str| {
        let (mut t, body) = doc();
        let scene = t.el(body, "section", "display: block; width: 10px; height: 10px; transform-style: preserve-3d");
        let none = t.el(scene, "p", "display: none");
        t.el(none, "div", "display: block");
        t.el(scene, "b", "display: contents");
        let frame = t.el(body, "div", "display: block; width: 60px; height: 40px; overflow: hidden; border-radius: 14px");
        t.el(frame, "div", "display: block; height: 40px; mix-blend-mode: multiply");
        let l = run_css(&t, css);
        let found = l.paint_screen(&t, &ScrollState::default(), None).into_iter().find_map(|i| match i {
            untra_layout::PaintItem::BlendBegin { clip, .. } => Some(clip.is_some()),
            _ => None,
        });
        found.expect("группа смешивания")
    };
    assert!(!repeated(""), "пустая сцена");
    for host in ["section::before", "section::after", "b::before"] {
        assert!(repeated(&format!("{host} {{ {leaf} }}")), "{host}");
    }
}
