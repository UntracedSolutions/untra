//! Блок внутри строчного бокса — элемент строчного потока (Blink `kBlockInInline`:
//! `LineBreaker::HandleBlockInInline`, `InlineLayoutAlgorithm::PlaceBlockInInline`): закрывает
//! строку, занимает свою во всю ширину, текст после него — с новой строки. Шрифт-заглушка: знак
//! 10 px, `ascent` 16, `descent` 4, строка `normal` — 20.

use super::forms::{parse, stable, user_agent};
use super::*;
use std::sync::Arc;
use untra_css::parse_stylesheet;
use untra_style::{Origin, StyleSheet};

fn page_in(quirks: QuirksMode, body: &str) -> (Tree, Layout) {
    let html =
        format!("<html><head><style>body {{ margin: 0 }}</style></head><body>{body}</body></html>");
    let (mut t, css) = parse(&html);
    t.quirks = quirks;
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

fn page(body: &str) -> (Tree, Layout) {
    page_in(QuirksMode::NoQuirks, body)
}

fn find(t: &Tree, id: &str) -> u32 {
    (0..t.nodes.len() as u32)
        .find(|&i| t.attribute(i, "id") == Some(id))
        .unwrap_or_else(|| panic!("нет элемента {id}"))
}

fn at(t: &Tree, l: &Layout, id: &str) -> PhysicalRect {
    bx(l, find(t, id))
}

fn height(body: &str) -> LayoutUnit {
    let (t, l) = page(body);
    at(&t, &l, "d").size.height
}

/// Строка 16 и блок 18: текст до блока — на строке предшественника, пустой строки после блока
/// нет — 34. Фрагменты `span`: текст (16 знаков слева, 11 своих), строка блока во всю ширину
/// (`InlineLayoutStateStack::OnBlockInInline`), пустая строка с закрывающим тегом.
#[test]
fn block_in_span_takes_its_own_line() {
    let body = "<div id=\"d\" style=\"width:300px;line-height:16px\">Temporal range: \
                <span id=\"s\">0.0095–0 Ma<div id=\"b\" style=\"height:18px\"></div></span></div>";
    for quirks in [QuirksMode::NoQuirks, QuirksMode::Quirks] {
        let (t, l) = page_in(quirks, body);
        assert_eq!(at(&t, &l, "d").size.height, px(34.0));
        assert_eq!(at(&t, &l, "b"), rect(0.0, 16.0, 300.0, 18.0));
        let rects = l.client_rects(&ScrollState::default(), find(&t, "s"));
        assert_eq!(
            rects,
            vec![
                rect(160.0, -2.0, 110.0, 20.0),
                rect(0.0, 16.0, 300.0, 18.0),
                rect(0.0, 34.0, 0.0, 0.0),
            ]
        );
    }
}

/// Тот же блок вне `span` (CSS 2 §9.2.1.1, анонимный блок): та же высота.
#[test]
fn block_after_span_has_the_same_height() {
    assert_eq!(
        height(
            "<div id=\"d\" style=\"width:300px;line-height:16px\">Temporal range: \
             <span>0.0095–0 Ma</span><div style=\"height:18px\"></div></div>"
        ),
        px(34.0)
    );
}

/// Текст после блока продолжает строчный контекст: `ef` из `span` и `gh` после него — на одной
/// строке.
#[test]
fn text_after_block_shares_a_line() {
    let (t, l) = page(
        "<div id=\"d\" style=\"width:300px\">ab<span>cd<div style=\"height:18px\"></div>ef</span>\
         <i id=\"i\">gh</i></div>",
    );
    assert_eq!(at(&t, &l, "i"), rect(20.0, 38.0, 20.0, 20.0));
    assert_eq!(at(&t, &l, "d").size.height, px(58.0));
}

/// Строки из одних тегов и схлопнутых пробелов места не занимают; подряд идущие блоки — в одной
/// обёртке. Пробелы вокруг блока схлопываются и рядом с текстом (WPT block-in-inline-whitespace-001).
#[test]
fn no_empty_lines_around_block() {
    let one = "<div style=\"height:18px\"></div>";
    for inner in [
        format!("<span>{one}</span>"),
        format!(" <span> {one} </span> "),
        format!("<b><span> {one} </span></b>"),
    ] {
        assert_eq!(
            height(&format!("<div id=\"d\">{inner}</div>")),
            px(18.0),
            "{inner}"
        );
    }
    assert_eq!(
        height(&format!("<div id=\"d\"><span>{one} {one}</span></div>")),
        px(36.0)
    );
    let (t, l) = page(&format!(
        "<div id=\"d\"><span>ab {one} <i id=\"i\">cd</i></span></div>"
    ));
    assert_eq!(at(&t, &l, "i").offset, rect(0.0, 38.0, 0.0, 0.0).offset);
}

/// Рамки и отступы строчного бокса: начало — только на части до блока, конец — только после; такая
/// строка имеет высоту (WPT block-in-inline-empty-001, -003).
#[test]
fn inline_padding_makes_only_its_side_line() {
    for (side, top) in [("left", 20.0), ("right", 0.0)] {
        let (t, l) = page(&format!(
            "<div id=\"d\"><span style=\"padding-{side}:10px\">\
             <div id=\"b\" style=\"height:18px\"></div></span></div>"
        ));
        assert_eq!(at(&t, &l, "b").offset.top, px(top), "{side}");
        assert_eq!(at(&t, &l, "d").size.height, px(38.0), "{side}");
    }
}

/// Рамка вложенного бокса (WPT block-in-inline-nested-002): левая до блока, правая после, на строке
/// блока не рисуется (`InlineBoxFragmentPainter`, `IsOpaque`).
#[test]
fn borders_are_sliced_around_block() {
    let (t, l) = page(
        "<div id=\"d\" style=\"width:300px\"><b>ab<span id=\"s\" style=\"border:5px solid\">\
         <div style=\"height:18px\"></div></span></b></div>",
    );
    assert_eq!(at(&t, &l, "d").size.height, px(58.0));
    let s = ScrollState::default();
    let span = find(&t, "s");
    assert_eq!(
        l.client_rects(&s, span),
        vec![
            rect(20.0, -5.0, 5.0, 30.0),
            rect(0.0, 20.0, 300.0, 18.0),
            rect(0.0, 33.0, 5.0, 30.0),
        ]
    );
    let sides: Vec<_> = l
        .paint(&t, &s)
        .into_iter()
        .filter_map(|i| match i {
            untra_layout::PaintItem::Box(b) if b.el == span => {
                Some((b.border_box, b.border.left.width, b.border.right.width))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        sides,
        vec![
            (rect(20.0, -5.0, 5.0, 30.0), px(5.0), px(0.0)),
            (rect(0.0, 33.0, 5.0, 30.0), px(0.0), px(5.0)),
        ]
    );
}

/// Поля блока: от строк текста отделяют; соседних блоков — схлопываются через пустую строку (WPT
/// block-in-inline-after-block-in-inline-with-margin-collapse); у края с рамкой — внутри
/// (margins-001), без неё — снаружи контейнера.
#[test]
fn margins_of_block() {
    let (t, l) = page(
        "<div id=\"d\">ab<span><div id=\"b\" style=\"margin:10px 0 5px;height:20px\"></div>cd</span></div>",
    );
    assert_eq!(at(&t, &l, "b").offset.top, px(30.0));
    assert_eq!(at(&t, &l, "d").size.height, px(75.0));

    let (t, l) = page(
        "<div id=\"d\"><span><div style=\"margin-bottom:50px;height:10px\"></div></span> \
         <span><div id=\"b\" style=\"margin-top:30px;height:10px\"></div></span></div>",
    );
    assert_eq!(at(&t, &l, "b").offset.top, px(60.0));
    assert_eq!(at(&t, &l, "d").size.height, px(70.0));

    let block = "<span> <div style=\"margin:10px;height:20px\"></div> </span>";
    assert_eq!(
        height(&format!(
            "<div id=\"d\" style=\"border:1px solid\">{block}</div>"
        )),
        px(42.0)
    );
    let (t, l) = page(&format!(
        "<div id=\"o\" style=\"border-top:1px solid\"><div id=\"d\">{block}</div></div>"
    ));
    assert_eq!(at(&t, &l, "d").offset.top, px(11.0));
    assert_eq!(at(&t, &l, "d").size.height, px(20.0));
    assert_eq!(at(&t, &l, "o").size.height, px(31.0));
}

/// Отрицательное поле снизу тянет следующий блок вверх (WPT block-in-inline-margins-005).
#[test]
fn negative_bottom_margin_pulls_next_block() {
    let (t, l) = page(
        "<div id=\"d\" style=\"height:200px\"><span> <div style=\"height:200px;margin-bottom:-200px\">\
         </div> </span><div id=\"b\" style=\"height:200px\"></div></div>",
    );
    assert_eq!(at(&t, &l, "b").offset.top, at(&t, &l, "d").offset.top);
}

/// Плавающий перед блоком не сдвигает его рамку (WPT block-in-inline-margins-004).
#[test]
fn float_before_block() {
    let (t, l) = page(
        "<div id=\"d\" style=\"width:100px;border:3px solid\"><span>\
         <div id=\"f\" style=\"float:left;width:10px;height:10px\"></div>\
         <div id=\"b\" style=\"height:100px\"></div></span></div>",
    );
    assert_eq!(at(&t, &l, "f"), rect(3.0, 3.0, 10.0, 10.0));
    assert_eq!(at(&t, &l, "b"), rect(3.0, 3.0, 100.0, 100.0));
    assert_eq!(at(&t, &l, "d").size.height, px(106.0));
}

/// `text-align` двигает строки и содержимое блока, но не сам блок (WPT block-in-inline-align-001).
#[test]
fn text_align_moves_lines_not_the_block() {
    let (t, l) = page(
        "<div id=\"d\" style=\"width:200px;text-align:right\"><span><b id=\"p\">abc</b>\
         <div id=\"b\" style=\"width:100px\"><b id=\"i\">abc</b></div><b id=\"n\">abc</b></span></div>",
    );
    assert_eq!(at(&t, &l, "p"), rect(170.0, 0.0, 30.0, 20.0));
    assert_eq!(at(&t, &l, "b"), rect(0.0, 20.0, 100.0, 20.0));
    assert_eq!(at(&t, &l, "i"), rect(70.0, 20.0, 30.0, 20.0));
    assert_eq!(at(&t, &l, "n"), rect(170.0, 40.0, 30.0, 20.0));
}

/// Вклад в ширину (`ComputeMinMaxContentSizeForBlockChild`): блок — отдельная строка, наибольшая
/// из строк — он или текст.
#[test]
fn block_contributes_to_intrinsic_width() {
    let width = |css: &str, inner: &str| {
        let (t, l) = page(&format!(
            "<div id=\"d\" style=\"width:{css}\"><span>ab cd{inner}ab</span></div>"
        ));
        at(&t, &l, "d").size.width
    };
    let text = "<div>abc defg</div>";
    assert_eq!(width("max-content", text), px(80.0));
    assert_eq!(width("min-content", text), px(40.0));
    assert_eq!(width("max-content", "<div>a</div>"), px(50.0));
    assert_eq!(
        width("min-content", "<div style=\"width:120px\"></div>"),
        px(120.0)
    );
}

/// Попадание: в поле блока — строчный бокс (WPT block-in-inline-hittest-margin,
/// `LayoutBlockFlow::NodeForHitTest`), в самом блоке — блок, бокс под ним.
#[test]
fn hit_test_on_block_line() {
    let (t, l) = page(
        "<a id=\"a\"><div id=\"b\" style=\"width:100px;height:100px;margin:100px\"></div></a>",
    );
    let (a, b) = (find(&t, "a"), find(&t, "b"));
    let s = ScrollState::default();
    assert_eq!(l.hit_test(&t, &s, 80.0, 150.0).first(), Some(&a));
    assert_eq!(l.hit_test(&t, &s, 150.0, 150.0)[..2], [b, a]);
}

/// Плавающий внутри блока остаётся в контексте корня: текст после блока обтекает его (Blink
/// `InlineLayoutAlgorithm::PlaceBlockInInline`, `SetExclusionSpace`; CSS 2 §9.5).
#[test]
fn float_inside_block_pushes_text_after_it() {
    let (t, l) = page(
        "<div id=\"d\" style=\"width:200px\"><span>ab<div style=\"height:20px\">\
         <div id=\"f\" style=\"float:left;width:50px;height:30px\"></div></div>\
         <i id=\"n\">cd</i></span></div>",
    );
    assert_eq!(at(&t, &l, "f"), rect(0.0, 20.0, 50.0, 30.0));
    assert_eq!(at(&t, &l, "n"), rect(50.0, 40.0, 20.0, 20.0));
    assert_eq!(at(&t, &l, "d").size.height, px(60.0));
}

/// Содержащий блок — относительный строчный бокс с блоком внутри: от первого фрагмента до
/// последнего на непустой строке (Blink `inline_containing_block_utils.cc`, `IsEmptyLineBox`).
#[test]
fn abspos_in_relative_inline_around_block() {
    let page_with = |inner: &str| {
        let (t, l) = page(&format!(
            "<div style=\"width:300px\">xx <span style=\"position:relative\">{inner}</span></div>"
        ));
        at(&t, &l, "a")
    };
    let block = "<div style=\"height:18px\"></div>";
    let fill = "<div id=\"a\" style=\"position:absolute;top:0;right:0;bottom:0;left:0\"></div>";
    // WPT css-position/position-absolute-in-inline-002: левый верх первого фрагмента, правый низ
    // третьего.
    assert_eq!(
        page_with(&format!("ab{block}{fill}cdef")),
        rect(30.0, 0.0, 10.0, 58.0)
    );
    // После блока строка пуста: конец — фрагмент на строке блока.
    assert_eq!(
        page_with(&format!("ab{block}{fill}")),
        rect(30.0, 0.0, 270.0, 38.0)
    );
    // Вынесенный из самого блока.
    assert_eq!(
        page_with(
            "ab<div style=\"height:18px\"><div id=\"a\" \
             style=\"position:absolute;top:0;left:0;width:5px;height:5px\"></div></div>"
        ),
        rect(30.0, 0.0, 5.0, 5.0)
    );
}

/// WPT css-position/position-absolute-in-inline-001: первый фрагмент — на пустой строке до блока.
#[test]
fn abspos_in_relative_inline_starting_with_block() {
    let (t, l) = page(
        "<span style=\"position:relative\"> <div style=\"width:100px;height:100px\"></div> \
         <div id=\"a\" style=\"position:absolute;left:0;top:0;width:100px;height:100px\"></div> </span>",
    );
    assert_eq!(at(&t, &l, "a"), rect(0.0, 0.0, 100.0, 100.0));
}

/// `white-space: pre`: перевод строки перед блоком пустой строки не добавляет, после него —
/// своя строка (Blink `InlineItemsBuilder::AppendBlockInInline`: блок — как принудительный разрыв).
#[test]
fn preserved_newlines_around_block() {
    let (t, l) = page(
        "<div id=\"d\" style=\"white-space:pre\"><span>ab \n<div id=\"b\" style=\"height:18px\"></div>\n\
         <i id=\"i\">cd</i></span></div>",
    );
    assert_eq!(at(&t, &l, "b").offset.top, px(20.0));
    assert_eq!(at(&t, &l, "i").offset.top, px(58.0));
    assert_eq!(at(&t, &l, "d").size.height, px(78.0));
}

/// Блок → строчный бокс → блок внутри блока из строчного бокса: у каждого уровня свой строчный
/// контекст (Blink `LayoutInline::AddChildAsBlockInInline`).
#[test]
fn nested_block_in_inline() {
    let (t, l) = page(
        "<div id=\"d\"><span>ab<div id=\"b\"><span>cd<div id=\"c\" style=\"height:18px\"></div>\
         <i id=\"i\">ef</i></span></div><i id=\"g\">gh</i></span></div>",
    );
    let b = at(&t, &l, "b");
    assert_eq!((b.offset.top, b.size.height), (px(20.0), px(58.0)));
    assert_eq!(at(&t, &l, "c").offset.top, px(40.0));
    assert_eq!(at(&t, &l, "i").offset.top, px(58.0));
    assert_eq!(at(&t, &l, "g").offset.top, px(78.0));
    assert_eq!(at(&t, &l, "d").size.height, px(98.0));
}

/// `direction: rtl`: блок и строки вокруг него — от правого края (поля — WPT
/// block-in-inline-margins-002a, CSS 2 §10.3.3).
#[test]
fn rtl_container() {
    let (t, l) = page(
        "<div style=\"direction:rtl;width:100px;border:1px solid\"><span>\
         <div id=\"b\" style=\"width:80px;height:20px;margin:10px;border:5px solid\"></div></span></div>",
    );
    assert_eq!(at(&t, &l, "b"), rect(1.0, 11.0, 90.0, 30.0));

    let (t, l) = page(
        "<div style=\"direction:rtl;width:200px\"><span><i id=\"p\">ab</i>\
         <div id=\"b\" style=\"width:100px;height:20px\"></div><i id=\"n\">cd</i></span></div>",
    );
    assert_eq!(at(&t, &l, "p"), rect(180.0, 0.0, 20.0, 20.0));
    assert_eq!(at(&t, &l, "b"), rect(100.0, 20.0, 100.0, 20.0));
    assert_eq!(at(&t, &l, "n"), rect(180.0, 40.0, 20.0, 20.0));
}

/// `clear` у блока внутри строчного бокса после строки текста: блок встаёт под float, поле поглощается
/// clearance; float другой стороны и float короче строки его не двигают. Ожидания сняты с
/// Chrome 157.0.8103.78 (Linux) на тех же телах страниц.
#[test]
fn clear_on_block_after_text() {
    let f =
        |side: &str, h: u32| format!("<div style=\"float:{side};width:10px;height:{h}px\"></div>");
    // (float, текст до span, стиль блока) → (y блока, x и y текста после него, высота контейнера)
    let cases = [
        (f("left", 50), "ab", "clear:left", (50.0, 0.0, 60.0, 80.0)),
        (f("left", 50), "ab", "clear:both", (50.0, 0.0, 60.0, 80.0)),
        (f("left", 50), "ab", "clear:right", (20.0, 10.0, 30.0, 50.0)),
        (f("right", 50), "ab", "clear:right", (50.0, 0.0, 60.0, 80.0)),
        (f("left", 50), "ab", "clear:none", (20.0, 10.0, 30.0, 50.0)),
        (f("left", 10), "ab", "clear:left", (20.0, 0.0, 30.0, 50.0)),
        (
            f("left", 50),
            "ab",
            "clear:left;margin-top:20px",
            (50.0, 0.0, 60.0, 80.0),
        ),
        (
            f("left", 50),
            "ab",
            "clear:left;margin-top:40px",
            (60.0, 0.0, 70.0, 90.0),
        ),
        (f("left", 50), "", "clear:left", (50.0, 0.0, 60.0, 80.0)),
        (
            f("left", 50) + &f("right", 80),
            "ab",
            "clear:left",
            (50.0, 0.0, 60.0, 80.0),
        ),
    ];
    for (floats, text, style, (b, nx, ny, d)) in cases {
        let (t, l) = page(&format!(
            "<div id=\"d\" style=\"width:200px\">{floats}{text}<span>\
             <div id=\"b\" style=\"{style};height:10px\"></div><i id=\"n\">cd</i></span></div>"
        ));
        let case = format!("{floats}{text} {style}");
        assert_eq!(at(&t, &l, "b"), rect(0.0, b, 200.0, 10.0), "{case}");
        assert_eq!(at(&t, &l, "n"), rect(nx, ny, 20.0, 20.0), "{case}");
        assert_eq!(at(&t, &l, "d").size.height, px(d), "{case}");
    }
}

/// Плавающий блок стоит до абзаца, `clear` — у блока в строке этого абзаца: строка уже определила
/// место абзаца, поэтому float короче неё не поднимает блок на текст. Ожидания сняты с
/// Chrome 157.0.8103.78 (Linux) на тех же телах страниц.
#[test]
fn clear_on_block_in_paragraph_after_float() {
    // (сторона и высота float, текст до span, стиль блока) → (y блока, высота контейнера)
    let cases = [
        ("left", 10, "ab", "clear:left", 20.0, 50.0),
        ("left", 10, "ab", "clear:both", 20.0, 50.0),
        ("right", 10, "ab", "clear:right", 20.0, 50.0),
        ("left", 10, "ab", "clear:right", 20.0, 50.0),
        ("left", 10, "ab", "clear:left;margin-top:5px", 25.0, 55.0),
        ("left", 50, "ab", "clear:left", 50.0, 80.0),
        ("left", 10, "", "clear:left", 10.0, 40.0),
    ];
    for (side, h, text, style, b, d) in cases {
        let (t, l) = page(&format!(
            "<div id=\"d\" style=\"width:200px\">\
             <div style=\"float:{side};width:10px;height:{h}px\"></div><div>{text}<span>\
             <div id=\"b\" style=\"{style};height:10px\"></div><i id=\"n\">cd</i></span></div></div>"
        ));
        let case = format!("{side} {h} {text} {style}");
        assert_eq!(at(&t, &l, "b"), rect(0.0, b, 200.0, 10.0), "{case}");
        assert_eq!(at(&t, &l, "n"), rect(0.0, b + 10.0, 20.0, 20.0), "{case}");
        assert_eq!(at(&t, &l, "d").size.height, px(d), "{case}");
    }
}
