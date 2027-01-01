//! Разрывы строк и место строки у плавающих — как у Chrome 157: ожидания сняты с Chrome for Testing
//! 157.0.8103.78 (число строк при ширине 0, координаты боксов у плавающих). Шрифт-заглушка: знак шириной
//! в `font-size` (10px), U+00AD — нулевой ширины.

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

const CSS: &str = "body { margin: 0; font-size: 10px; line-height: 20px }
    s { white-space: nowrap } u { white-space: normal }
    .w { width: 0 } .w i { width: 8px; height: 1px }
    i { display: inline-block; width: 40px; height: 30px; vertical-align: top }
    .b { display: flow-root } .b b { float: left } .b .r { float: right }
    .f { width: 50px; height: 20px } .g { clear: left; width: 100px; height: 100px }";

fn page(body: &str) -> (Tree, Layout) {
    let (t, css) = parse(&format!(
        "<html><head><style>{CSS}</style></head><body>{body}</body></html>"
    ));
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

fn rects(t: &Tree, l: &Layout, name: &str) -> Vec<PhysicalRect> {
    let i = (0..t.nodes.len() as u32)
        .find(|&i| t.attribute(i, "id") == Some(name))
        .unwrap();
    l.client_rects(&ScrollState::default(), i)
}

fn origin(t: &Tree, l: &Layout, name: &str) -> (f32, f32) {
    let r = rects(t, l, name)[0];
    (r.offset.left.to_f32(), r.offset.top.to_f32())
}

/// Число строк содержимого при ширине 0; `style` — стиль корня строк.
fn lines(style: &str, html: &str) -> f32 {
    let (t, l) = page(&format!("<div id=\"d\" class=\"w\" style=\"{style}\">{html}</div>"));
    rects(&t, &l, "d")[0].size.height.to_f32() / 20.0
}

fn check(style: &str, cases: &[(&str, u32)]) {
    let wrong: Vec<String> = cases
        .iter()
        .map(|&(html, n)| (html, n, lines(style, html)))
        .filter(|&(_, n, got)| got != n as f32)
        .map(|(html, n, got)| format!("{html}: {got} вместо {n}"))
        .collect();
    assert!(wrong.is_empty(), "{style}\n{}", wrong.join("\n"));
}

/// Рядом с атомарным боксом разрыв есть при любом соседнем знаке, а запрещает его `white-space`
/// родителя, не самого бокса.
#[test]
fn atomic_box_breaks_by_parent_white_space() {
    check(
        "",
        &[
            ("<i></i><i></i>", 2),
            ("<i style=\"white-space: nowrap\"></i><i></i>", 2),
            ("(<i></i>", 2),
            ("<i></i>)", 2),
            ("<i></i>.", 2),
            ("<i></i>\u{A0}x", 2),
            ("x\u{A0}<i></i>", 2),
            ("<i></i>\u{A0}<i></i>", 3),
            ("x\u{2060}<i></i>", 2),
            ("<i></i> x", 2),
            ("<b>(</b><i></i>", 2),
        ],
    );
    for style in ["white-space: nowrap", "white-space: pre"] {
        check(
            style,
            &[
                ("<i></i>word", 1),
                ("<i></i><span>word</span>", 1),
                ("word<i></i>", 1),
                ("<i></i><i></i>", 1),
                ("<i style=\"white-space: normal\"></i><i></i>", 1),
                ("<i></i><u>word</u>", 1),
                ("<u><i></i></u>word", 2),
            ],
        );
    }
}

/// Между знаками ASCII — таблица Blink `FillAscii` с правилом минуса перед цифрой.
#[test]
fn ascii_break_table() {
    check(
        "",
        &[
            ("978-1-7185-0044-0", 5),
            ("10.1109/tse.1986", 1),
            ("x.[166][167]", 3),
            ("a?b", 2),
            ("foo.(bar)", 2),
            ("http://a.b/c/d", 1),
            ("--x", 3),
            ("-$5", 1),
            ("-5", 1),
            ("a--b", 3),
            ("%(a)", 2),
            ("a{b}c", 1),
            ("?\"a", 1),
            ("\u{E9}-1", 1),
            ("\u{E9}-a", 2),
        ],
    );
}

/// Бокс без переноса в родителе с переносом: за его закрывающим тегом разрыв — по тексту и
/// свойствам родителя (Blink `HandleCloseTag`).
#[test]
fn break_after_closed_nowrap() {
    check(
        "",
        &[
            ("x.<s>[1]</s><s>[2]</s>", 3),
            ("<s>[1]</s><s>[2]</s>", 2),
            ("<s>[1]</s>[2]", 2),
            ("<s>ab</s>cd", 1),
            ("<s>a-</s>b", 2),
            ("<s>a?</s>b", 2),
            ("<s>a</s> b", 2),
            ("<s>a </s>b", 1),
            ("<s>a b</s><s>c d</s>", 1),
            ("<s>a b</s> <s>c d</s>", 2),
            ("<s><b>中</b></s>中", 2),
            ("<s>中</s><s>中</s>", 2),
            ("中<s>中</s>", 2),
            ("中<s>。</s>", 1),
            ("<s>中</s>。", 1),
            ("<s>a</s><i></i>", 2),
            ("<s>(</s><i></i>", 1),
            ("<i></i><s>)</s>", 2),
            ("<s>a\u{A0}</s><i></i>", 1),
            ("<s>(<i></i></s><i></i>", 2),
            ("<s><i></i>word</s><i></i>", 2),
            ("<s>a <i></i></s>b", 2),
            ("<s><i></i> </s>b", 1),
            ("<s>\u{AD}</s>a", 2),
            ("<s>中<u>中中</u>中</s>中", 4),
            ("<s style=\"word-break: break-all\">ab</s>cd", 1),
            ("<span style=\"word-break: break-all\"><s>ab</s>cd</span>", 3),
        ],
    );
}

/// Разрыв стоит за закрытым тегом, и дефиса у мягкого переноса внутри бокса без переноса нет.
#[test]
fn break_after_closed_nowrap_leaves_box_whole() {
    let (t, l) = page(
        "<div class=\"w\"><s id=\"a\">a\u{AD}</s>b</div>
         <div class=\"w\"><s id=\"b\">中<b id=\"e\"></b></s>中</div>",
    );
    for name in ["a", "b"] {
        let r = rects(&t, &l, name);
        assert_eq!((r.len(), r[0].size.width), (1, px(10.0)), "{name}");
    }
    assert_eq!(origin(&t, &l, "e").0, 10.0);
}

/// `min-content` — по тем же разрывам.
#[test]
fn min_content_uses_same_breaks() {
    let (t, l) = page(
        "<div id=\"a\" style=\"width: min-content\"><s>[1]</s><s>[22]</s></div>
         <div id=\"b\" style=\"width: min-content; white-space: nowrap\"><i></i>word</div>
         <div id=\"c\" style=\"width: min-content\">http://a.b/c-d</div>",
    );
    let width = |name| rects(&t, &l, name)[0].size.width.to_f32();
    assert_eq!((width("a"), width("b"), width("c")), (40.0, 80.0, 130.0));
}

const F: &str = "<b class=\"f\"></b>";
const G: &str = "<b class=\"g\"></b>";

fn boxes(width: u32, html: &str) -> Vec<(f32, f32)> {
    let (t, l) = page(&format!(
        "<div class=\"b\" style=\"width: {width}px\">{html}</div>"
    ));
    ["x", "y", "z"]
        .into_iter()
        .filter(|n| html.contains(&format!("id=\"{n}\"")))
        .map(|n| origin(&t, &l, n))
        .collect()
}

/// Строка выше места рядом с плавающими берёт следующее: с того же верха, но уже, или ниже.
#[test]
fn line_height_checked_against_float_opportunity() {
    let x = "<i id=\"x\"></i>";
    assert_eq!(boxes(200, &format!("{F}{G}{x}")), [(100.0, 0.0)]);
    // Рядом со вторым плавающим не помещается по ширине — под ним.
    assert_eq!(boxes(130, &format!("{F}{G}{x}")), [(0.0, 120.0)]);
    // Ровно по высоте места и на пиксель выше.
    let low = |h: u32| format!("{F}{G}<i id=\"x\" style=\"height: {h}px\"></i>");
    assert_eq!(boxes(200, &low(20)), [(50.0, 0.0)]);
    assert_eq!(boxes(200, &low(21)), [(100.0, 0.0)]);
    // Место между левым и правым — под левым.
    let l = "<b style=\"width: 100px; height: 20px\"></b><b class=\"r\" style=\"width: 100px; \
             height: 50px\"></b><i id=\"x\" style=\"width: 60px\"></i>";
    assert_eq!(boxes(160, l), [(0.0, 20.0)]);
    // Вторая строка, после отвергнутой первой попытки, — от своего верха.
    assert_eq!(
        boxes(
            200,
            &format!(
                "{F}{G}a <b id=\"x\" class=\"r\" style=\"width: 60px; height: 10px\"></b>\
                 <i id=\"y\" style=\"width: 80px; height: 15px\"></i> <i id=\"z\"></i>"
            )
        ),
        [(140.0, 20.0), (120.0, 0.0), (100.0, 20.0)]
    );
}

/// Плавающий в строке не выше размещённых до него: если они начаты ниже строки — он под ней.
#[test]
fn float_in_line_not_above_earlier_floats() {
    for (class, width, left) in [("r", 20, 180.0), ("r", 70, 130.0), ("", 20, 100.0)] {
        let html = format!(
            "{F}{G}a<b id=\"x\" class=\"{class}\" style=\"width: {width}px; height: 20px\"></b>\
             <i id=\"y\"></i>"
        );
        assert_eq!(boxes(200, &html), [(left, 30.0), (110.0, 0.0)], "{class} {width}");
    }
    // Плавающие прежнего блока; свой нижний плавающий, который место не сужает.
    let low = "<b class=\"g\" style=\"height: 20px\"></b><b class=\"f\" style=\"clear: left; height: 100px\"></b>";
    for before in [format!("<div>{F}{G}</div>"), low.to_owned()] {
        let html = format!(
            "{before}a<b id=\"x\" class=\"r\" style=\"width: 20px; height: 20px\"></b><i id=\"y\"></i>"
        );
        assert_eq!(boxes(200, &html), [(180.0, 30.0), (110.0, 0.0)], "{before}");
    }
}

/// Строка без переноса у плавающего не опускается, даже если не помещается по ширине.
#[test]
fn nowrap_line_stays_beside_float() {
    let html = |ws: &str| {
        format!("<div style=\"white-space: {ws}\">{F}<i id=\"x\" style=\"width: 100px\"></i></div>")
    };
    assert_eq!(boxes(130, &html("nowrap")), [(50.0, 0.0)]);
    assert_eq!(boxes(130, &html("normal")), [(0.0, 20.0)]);
}
