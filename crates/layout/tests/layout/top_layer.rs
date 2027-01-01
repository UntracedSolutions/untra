//! Боксы верхнего слоя (`LayoutTree::top_layer`) — дети окна: рамки, порядок отрисовки и попадания.
//! Сверка со страницами Chrome — `page`, `top_layer.rs`.

use super::*;
use std::sync::Arc;
use untra_css::parse_stylesheet;
use untra_style::{Origin, StyleSheet};

const BACKDROP: &str = "::backdrop { display: block; position: fixed; inset: 0; background-color: navy }";

/// Раскладка с таблицей стилей `css`.
fn styled(t: &Tree, css: &str) -> Layout {
    let sheet = StyleSheet::new(Origin::Author, Arc::new(parse_stylesheet(css, &CTX)));
    let media = Media { viewport_width: 800.0, viewport_height: 600.0, default_font_size: 16.0 };
    let viewport = Viewport { width: px(800.0), height: px(600.0) };
    layout(t, &mut Styles::new(vec![sheet], media), viewport, &Mono)
}

/// Предок с преобразованием, обрезкой, группой и своим содержащим блоком.
const UP: &str = "display: block; position: relative; left: 70px; transform: translateX(-9000px); overflow: hidden; \
    opacity: 0.5; width: 100px; height: 10px";

/// Проценты и отступы — от окна, `position` — `absolute` или `fixed`, `contents` — бокс.
#[test]
fn box_is_a_child_of_the_viewport() {
    for css in [
        "display: block; position: absolute",
        "display: block; position: fixed",
        "display: block; position: static",
        "display: block; position: relative",
        "display: block; position: sticky",
        "display: contents; position: static",
    ] {
        let (mut t, body) = doc();
        let up = t.el(body, "div", UP);
        let el = t.el(up, "dialog", &format!("{css}; left: 10%; top: 10%; width: 50%; height: 50%"));
        t.top = vec![el];
        let l = styled(&t, "");
        assert_eq!(l.client_rects(&ScrollState::default(), el), [rect(80.0, 60.0, 400.0, 300.0)], "{css}");
        assert_eq!(l.border_box(up).unwrap().size, size(100.0, 10.0), "{css}");
    }
}

/// Верхний слой — после всего корня по списку, `z-index` и порядок документа не важны; группы и
/// обрезки предка его не касаются. `::backdrop` — прямо перед своим элементом под его номером.
#[test]
fn painted_after_the_root_in_list_order() {
    let (mut t, body) = doc();
    let up = t.el(body, "div", UP);
    let a = t.el(up, "dialog", "display: block; position: fixed; z-index: 5; width: 9px; height: 9px");
    let b = t.el(a, "div", "display: block; position: fixed; z-index: -1; width: 9px; height: 9px");
    let after = t.el(body, "div", "display: block; position: fixed; z-index: 9; width: 9px; height: 9px");
    let s = ScrollState::default();
    for (list, want) in [([a, b], [a, a, b, b]), ([b, a], [b, b, a, a])] {
        t.top = list.to_vec();
        let got = paint_seq(&styled(&t, BACKDROP), &t, &s);
        let tail: Vec<String> = [after].iter().chain(&want).map(|e| format!("B{e}")).collect();
        assert_eq!(got[got.len() - 5..], tail, "{got:?}");
        assert_eq!(got.iter().filter(|c| **c == format!("B{a}")).count(), 2, "{got:?}");
    }
    let got = paint_seq(&styled(&t, "::backdrop { display: none }"), &t, &s);
    assert_eq!(got[got.len() - 3..], [after, b, a].map(|e| format!("B{e}")), "{got:?}");
}

/// Обрезка и преобразование предка попаданию не мешают, верхний слой — над `z-index` страницы.
#[test]
fn hit_over_the_page() {
    let (mut t, body) = doc();
    let up = t.el(body, "div", UP);
    let a = t.el(up, "dialog", "display: block; position: fixed; inset: 0");
    let over = t.el(body, "div", "display: block; position: fixed; inset: 0; z-index: 9");
    let s = ScrollState::default();
    t.top = vec![a];
    assert_eq!(styled(&t, BACKDROP).hit_test(&t, &s, 400.0, 300.0)[..2], [a, over]);
    t.top.clear();
    assert_eq!(styled(&t, BACKDROP).hit_test(&t, &s, 400.0, 300.0)[0], over);
}

/// Внутри `display: none` боксов нет, сам элемент с `display: none` не даёт и `::backdrop`.
#[test]
fn hidden_has_no_boxes() {
    for (up, own) in [("none", "block"), ("block", "none")] {
        let (mut t, body) = doc();
        let up = t.el(body, "div", &format!("display: {up}"));
        let a = t.el(up, "dialog", &format!("display: {own}; position: fixed; inset: 0"));
        t.top = vec![a];
        let l = styled(&t, BACKDROP);
        assert!(l.border_box(a).is_none());
        let got = paint_seq(&l, &t, &ScrollState::default());
        assert!(!got.contains(&format!("B{a}")), "{got:?}");
    }
}

/// Без отступов бокс стоит в начале окна, а не там, где кончается `html`.
#[test]
fn static_place_is_the_origin() {
    let (mut t, body) = doc();
    t.el(body, "div", "display: block; height: 300px");
    let up = t.el(body, "div", "display: block; padding: 5px");
    let a = t.el(up, "dialog", "display: block; position: absolute; width: 30px; height: 20px");
    let inner = t.el(a, "div", "display: block; position: absolute; margin-top: 3px; width: 1px; height: 1px");
    let s = ScrollState::default();
    for (list, x, y) in [(vec![a], 0.0, 0.0), (vec![], 13.0, 313.0)] {
        t.top = list;
        let l = styled(&t, "");
        assert_eq!(l.client_rects(&s, a), [rect(x, y, 30.0, 20.0)]);
        assert_eq!(l.client_rects(&s, inner), [rect(x, y + 3.0, 1.0, 1.0)]);
    }
}

/// В пропущенном содержимом предка бокса нет ни у элемента, ни у `::backdrop`.
#[test]
fn skipped_contents_have_no_boxes() {
    for (name, css, shown) in [
        ("div", "display: block; content-visibility: hidden", false),
        ("span", "display: inline; content-visibility: hidden", true),
        ("div", "display: block; content-visibility: auto", true),
        ("details", "display: block", false),
    ] {
        let (mut t, body) = doc();
        let up = t.el(body, name, css);
        let up = t.el(up, "div", "display: block");
        let a = t.el(up, "dialog", "display: block; position: fixed; inset: 0");
        t.top = vec![a];
        let l = styled(&t, BACKDROP);
        assert_eq!(l.border_box(a).is_some(), shown, "{name} {css}");
        let got = paint_seq(&l, &t, &ScrollState::default());
        let boxes = got.iter().filter(|c| **c == format!("B{a}")).count();
        assert_eq!(boxes, if shown { 2 } else { 0 }, "{name} {css}: {got:?}");
    }
}

/// Режим письма у бокса верхнего слоя свой, а не режим окна; место — от окна и в вертикальном окне.
#[test]
fn writing_mode_is_its_own() {
    let modes = ["horizontal-tb", "vertical-rl", "vertical-lr"];
    for (view, own) in modes.iter().flat_map(|v| modes.map(|o| (v, o))) {
        let mut t = Tree::new(&format!("display: block; writing-mode: {view}"));
        let body = t.el(0, "body", "display: block");
        let css = "display: block; position: fixed; inset: 0; margin: auto; width: 300px; height: 200px";
        let a = t.el(body, "dialog", &format!("{css}; writing-mode: {own}"));
        let child = t.el(a, "div", "display: block; width: 50px; height: 40px");
        t.top = vec![a];
        let l = styled(&t, "");
        let s = ScrollState::default();
        assert_eq!(l.client_rects(&s, a), [rect(250.0, 200.0, 300.0, 200.0)], "{view} {own}");
        let x = if own == "vertical-rl" { 500.0 } else { 250.0 };
        assert_eq!(l.client_rects(&s, child), [rect(x, 200.0, 50.0, 40.0)], "{view} {own}");
    }
}
