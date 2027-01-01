//! Строчный ruby на шрифте-заглушке: знак шириной в `font-size`, подъём 0.8 и спуск 0.2 размера
//! (em-бокс совпадает с метриками, `line-height: normal` — размер шрифта). Таблицы агента — Blink
//! (`ruby > rt`: `font-size: 50%`). Ожидания выведены из правил Blink 157 в комментариях:
//! ширина колонки — `LineBreaker::HandleRubyColumn`, растяжения — `ApplyRubyAlign` и
//! `ApplyLeftAndRightExpansion`, высоты — `RubyBlockPositionCalculator`,
//! `ComputeAnnotationOverflow`, `SetAnnotationOverflow`.

use super::forms::{parse, stable, user_agent};
use super::*;
use std::sync::Arc;
use untra_css::parse_stylesheet;
use untra_layout::{FontMetrics, TextMeasure};
use untra_style::{ComputedStyle, Origin, StyleSheet};

pub(super) struct Mono;

fn font_size(style: &ComputedStyle) -> f32 {
    let size =
        untra_style::computed_text(style, PropertyId::from_name("font-size").unwrap(), None).unwrap();
    size.strip_suffix("px").unwrap().parse().unwrap()
}

impl TextMeasure for Mono {
    fn width(&self, text: &str, style: &ComputedStyle) -> LayoutUnit {
        let n = text.chars().filter(|&c| !matches!(c, '\u{200B}' | '\u{200C}')).count();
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

const PAGE: &str = r#"<html><head><style>body { margin: 0; font-size: 20px } div { width: 400px }</style></head><body>
<div id="d1"><ruby id="r1">AB<rt id="a1">CDEFGH</rt></ruby></div>
<div id="d2"><ruby id="r2">ABCD<rt id="a2">C</rt></ruby></div>
<div id="d3"><ruby id="r3">ABCDEFGH<rt id="a3">漢<span id="s3">字</span></rt></ruby></div>
<div id="d4" style="width: 50px"><ruby id="r4">漢<rt id="a4">a</rt>字<rt>b</rt>漢<rt id="c4">c</rt></ruby></div>
<div id="d5">X<span id="x5" style="display: ruby-text">ab</span></div>
<div id="d6"><span id="ib" style="display: inline-block">X<ruby>Y<rt>y</rt></ruby></span></div>
<div id="d7"><ruby id="r7">A<rt id="a7" style="font-size: 30px">b</rt></ruby></div>
</body></html>"#;

fn page() -> (Tree, Layout) {
    lay(PAGE)
}

fn lay(html: &str) -> (Tree, Layout) {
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
    let l = layout(&t, &mut styles, viewport, &Mono);
    (t, l)
}

fn id(t: &Tree, name: &str) -> u32 {
    (0..t.nodes.len() as u32)
        .find(|&i| t.attribute(i, "id") == Some(name))
        .unwrap()
}

/// Прямоугольники строчного бокса по строкам.
fn rects(t: &Tree, l: &Layout, name: &str) -> Vec<PhysicalRect> {
    l.client_rects(&ScrollState::default(), id(t, name))
}

/// Аннотация шире базы. Колонка — 60 (`CDEFGH` 6 × 10 против `AB` 2 × 20). База без
/// возможностей растяжения — по 10 с краёв. Em базы (16, 4), аннотации (8, 2): базовая линия
/// аннотации на 16 + 2 выше строки, её подъём над строкой 16 + 2 + 8 = 26 при подъёме строки 16 —
/// строка опускается на 10 (`padding-top` 0). Базовая линия 10 + 16, `rt` — от 26 − 18 − 8 = 0.
#[test]
fn annotation_wider_than_base() {
    let (t, l) = page();
    assert_eq!(rects(&t, &l, "r1"), vec![rect(0.0, 10.0, 60.0, 20.0)]);
    assert_eq!(rects(&t, &l, "a1"), vec![rect(0.0, 0.0, 60.0, 10.0)]);
    assert_eq!(bx(&l, id(&t, "d1")), rect(0.0, 0.0, 400.0, 30.0));
}

/// База шире аннотации: `rt` (`text-align: start` — `space-around`) без возможностей растяжения
/// получает по (80 − 10) / 2 с краёв, его бокс — во всю колонку.
#[test]
fn base_wider_than_annotation() {
    let (t, l) = page();
    assert_eq!(rects(&t, &l, "r2"), vec![rect(0.0, 40.0, 80.0, 20.0)]);
    assert_eq!(rects(&t, &l, "a2"), vec![rect(0.0, 30.0, 80.0, 10.0)]);
}

/// Идеограммы аннотации: возможность после `漢` (после последнего знака — снята). Место 160 − 20,
/// отступ 140 / 2 = 70 ограничен двумя размерами шрифта аннотации (20) — по 10 с краёв, остальные
/// 120 — возможности. `漢` занимает 10 + 10 + 120, `span` с `字` — с 140, 10 + 10.
#[test]
fn annotation_opportunities_are_capped() {
    let (t, l) = page();
    assert_eq!(rects(&t, &l, "a3"), vec![rect(0.0, 60.0, 160.0, 10.0)]);
    assert_eq!(rects(&t, &l, "s3"), vec![rect(140.0, 60.0, 20.0, 10.0)]);
}

/// Колонки неделимы, строка рвётся между ними (между идеограммами базы): в 50 входят две
/// колонки по 20, `rt` с растяжением по 5 — во всю колонку. Каждая строка опускается на 10; место под первой строкой — 0, вторая тоже
/// опускается: её `rt` — 30 + 10 + 16 − 18 − 8 = 30 ниже начала блока.
#[test]
fn lines_break_between_columns() {
    let (t, l) = page();
    assert_eq!(rects(&t, &l, "r4").len(), 2);
    assert_eq!(rects(&t, &l, "a4"), vec![rect(0.0, 90.0, 20.0, 10.0)]);
    assert_eq!(rects(&t, &l, "c4"), vec![rect(0.0, 120.0, 20.0, 10.0)]);
    assert_eq!(bx(&l, id(&t, "d4")).size.height, px(60.0));
}

/// `display: ruby-text` вне `ruby` — колонка с пустой базой (Blink оборачивает анонимным ruby).
/// `font-size` не уменьшен (`ruby > rt` не подходит): аннотация 40 шириной и 20 высотой. Em баз
/// пуст — берутся метрики строки (16, 4): подъём аннотации 16 + 4 + 16 = 36, строка опускается на
/// 20, `span` — от 20 + 16 − 20 − 16 = 0.
#[test]
fn ruby_text_outside_ruby() {
    let (t, l) = page();
    assert_eq!(rects(&t, &l, "x5"), vec![rect(20.0, 150.0, 40.0, 20.0)]);
    assert_eq!(bx(&l, id(&t, "d5")).size.height, px(40.0));
}

/// `ruby` в `inline-block`: место под аннотацией — внутри его строки (10 + 20), базовая линия
/// блока — 26; внешняя строка без ruby не опускается.
#[test]
fn ruby_inside_inline_block() {
    let (t, l) = page();
    assert_eq!(bx(&l, id(&t, "ib")), rect(0.0, 190.0, 40.0, 30.0));
    assert_eq!(bx(&l, id(&t, "d6")).size.height, px(30.0));
}

/// Свой `font-size` у `rt` (30): колонка 30, em аннотации (24, 6) — строка опускается на
/// 16 + 6 + 24 − 16 = 30.
#[test]
fn annotation_font_size() {
    let (t, l) = page();
    assert_eq!(rects(&t, &l, "a7"), vec![rect(0.0, 220.0, 30.0, 30.0)]);
    assert_eq!(rects(&t, &l, "r7"), vec![rect(0.0, 250.0, 30.0, 20.0)]);
}

/// Плавающий в колонке: стиль снимает `float` и делает бокс строчным (`StyleAdjuster`,
/// `InlinifiesChildren`), он занимает место в колонке как `inline-block` 30×10 на базовой линии.
/// База: `AB` 40 и бокс 30, строка опущена на 10, как в `annotation_wider_than_base`. Аннотация:
/// бокс 30 и `C` 10 на базу 40, её подъём 10, верх на 16 + 2 + 10 — строка опущена на 12.
/// Плавающий `rt` — сам `inline-block` в базе (Chrome 157: `rt_float` в `ruby_float.cft.txt`
/// крейта `page`), колонки аннотации нет; `F` внутри него — обычный плавающий, бокс 40×10
/// стоит на базовой линии текстом (8, 2): верх 16 − 8.
#[test]
fn float_in_column_is_atomic_inline() {
    const F: &str = r#"<i id="f" style="float: left; width: 30px; height: 10px"></i>"#;
    let run = |ruby: &str| {
        let html = r#"<html><head><style>body { margin: 0; font-size: 20px } div { width: 400px }</style></head><body>
<div id="d">RUBY</div></body></html>"#
            .replace("RUBY", &ruby.replace("F!", F));
        let (t, l) = lay(&html);
        let r = ["f", "r", "a"].map(|n| rects(&t, &l, n)[0]);
        (r, bx(&l, id(&t, "d")).size.height)
    };
    let base = (
        [rect(40.0, 16.0, 30.0, 10.0), rect(0.0, 10.0, 70.0, 20.0), rect(0.0, 0.0, 70.0, 10.0)],
        px(30.0),
    );
    let text = (
        [rect(0.0, 0.0, 30.0, 10.0), rect(0.0, 12.0, 40.0, 20.0), rect(0.0, 2.0, 40.0, 10.0)],
        px(32.0),
    );
    let atomic = (
        [rect(40.0, 8.0, 30.0, 10.0), rect(0.0, 0.0, 80.0, 20.0), rect(40.0, 8.0, 40.0, 10.0)],
        px(20.0),
    );
    for (ruby, want) in [
        (r#"<ruby id="r">ABF!<rt id="a">C</rt></ruby>"#, &base),
        (r#"<ruby id="r">AB<span>F!</span><rt id="a">C</rt></ruby>"#, &base),
        (r#"<ruby id="r">AB<b style="display: contents">F!</b><rt id="a">C</rt></ruby>"#, &base),
        (
            r#"<span id="r" style="display: ruby">ABF!<span id="a" style="display: ruby-text; font-size: 50%">C</span></span>"#,
            &base,
        ),
        (r#"<ruby id="r">AB<rt id="a">F!C</rt></ruby>"#, &text),
        (r#"<ruby id="r">AB<rt id="a" style="float: right">F!C</rt></ruby>"#, &atomic),
    ] {
        assert_eq!(&run(ruby), want, "{ruby}");
    }
}

const NESTED: &str = r#"<html><head><style>body { margin: 0; font-size: 20px } div { width: 400px }</style></head><body>
<div id="d1"><ruby id="r1"><ruby id="q1">AB<rt id="s1">c</rt></ruby><rt id="t1">d</rt></ruby>X</div>
<div id="d2"><ruby id="r2">AB<rt id="t2"><ruby>c<rt id="s2">d</rt></ruby></rt></ruby></div>
<div id="d3"><ruby><ruby>A<rt id="u3"><ruby><ruby>b<rt id="c3">c</rt></ruby><rt id="s3">d</rt></ruby></rt></ruby><rt id="t3">e</rt></ruby></div>
<div id="d4"><ruby><ruby>A<rt id="s4">BCD</rt></ruby>E<rt id="t4">f</rt></ruby><span id="x4">Y</span></div>
<div id="d5"><ruby><ruby>A<rt id="s5">b</rt></ruby><span style="font-size: 40px">E</span><rt id="t5">f</rt></ruby></div>
<div style="width: 30px"><ruby id="r6">漢<rt><ruby>a<rt>b</rt></ruby>（</rt>字<rt>c</rt></ruby></div>
<div style="width: 30px"><ruby id="r7"><ruby>A<rt>b</rt></ruby>漢字<rt>c</rt></ruby></div>
</body></html>"#;

/// Ruby в базе (`HandleRubyLine`): номер строки аннотации внешней колонки на один больше, чем у
/// вложенной. Em базы (16, 4), аннотаций (8, 2): базовые линии на 16 + 2 = 18 и 18 + 8 + 2 = 28 выше
/// строки, подъём 36 при 16 — строка опускается на 20.
#[test]
fn ruby_in_base_stacks_annotations() {
    let (t, l) = lay(NESTED);
    assert_eq!(rects(&t, &l, "r1"), vec![rect(0.0, 20.0, 40.0, 20.0)]);
    assert_eq!(rects(&t, &l, "q1"), vec![rect(0.0, 20.0, 40.0, 20.0)]);
    assert_eq!(rects(&t, &l, "s1"), vec![rect(0.0, 10.0, 40.0, 10.0)]);
    assert_eq!(rects(&t, &l, "t1"), vec![rect(0.0, 0.0, 40.0, 10.0)]);
    assert_eq!(bx(&l, id(&t, "d1")), rect(0.0, 0.0, 400.0, 40.0));
}

/// Ruby в аннотации: строка вложенной аннотации (em 5px — 4 и 1) — над строкой внешней
/// (`ComputeRelativeOffsets`): 18 + 8 + 1 = 27 выше строки, подъём 31 — строка опускается на 15.
/// Вложенная колонка (10) стоит посередине внешней (40), её `rt` — во всю её ширину.
#[test]
fn ruby_in_annotation_stacks_above_it() {
    let (t, l) = lay(NESTED);
    assert_eq!(rects(&t, &l, "r2"), vec![rect(0.0, 55.0, 40.0, 20.0)]);
    assert_eq!(rects(&t, &l, "t2"), vec![rect(0.0, 45.0, 40.0, 10.0)]);
    assert_eq!(rects(&t, &l, "s2"), vec![rect(15.0, 40.0, 10.0, 5.0)]);
    assert_eq!(bx(&l, id(&t, "d2")).size.height, px(35.0));
}

/// Номера строк в аннотации свои: две строки над `u3` (27 и 32 выше строки) не поднимают номер
/// внешней колонки, но `t3` стоит над ними: 32 + 4 + 2 = 38, подъём 46.
#[test]
fn levels_inside_annotation_are_its_own() {
    let (t, l) = lay(NESTED);
    let y = |n| rects(&t, &l, n)[0].offset.top;
    assert_eq!([y("t3"), y("s3"), y("c3"), y("u3")].map(|v| v - px(75.0)), [0.0, 10.0, 15.0, 20.0].map(px));
    assert_eq!(bx(&l, id(&t, "d3")).size.height, px(50.0));
}

/// Ширина внешней колонки считается по готовой вложенной: `BCD` (30) шире `A` (20), база — 30 + 20.
#[test]
fn outer_column_holds_inner_width() {
    let (t, l) = lay(NESTED);
    assert_eq!(rects(&t, &l, "s4"), vec![rect(0.0, 135.0, 30.0, 10.0)]);
    assert_eq!(rects(&t, &l, "t4"), vec![rect(0.0, 125.0, 50.0, 10.0)]);
    assert_eq!(rects(&t, &l, "x4"), vec![rect(50.0, 145.0, 20.0, 20.0)]);
}

/// Em-бокс базы — только у колонок первой строки (`MaybeRecordBaseIndexes`): `E` 40px стоит в базе
/// внешней, и строки аннотаций — на 18 и 28 выше базовой линии, как без него. Подъём 36 при 32 —
/// строка опускается на 4.
#[test]
fn base_em_box_comes_from_first_level() {
    let (t, l) = lay(NESTED);
    let top = bx(&l, id(&t, "d5")).offset.top;
    let y = |n| rects(&t, &l, n)[0].offset.top - top;
    assert_eq!([y("t5"), y("s5")], [px(0.0), px(10.0)]);
    assert_eq!(bx(&l, id(&t, "d5")).size.height, px(44.0));
}

/// Разрыв между колонками — по тексту без аннотаций (`CanBreakAfterRubyColumn`) и после ruby внутри
/// `rt`: `（` запрещает разрыв после себя, но стоит в аннотации. Колонка с ruby в базе неделима.
#[test]
fn breaks_around_nested_columns() {
    let (t, l) = lay(NESTED);
    assert_eq!(rects(&t, &l, "r6").len(), 2);
    assert_eq!(rects(&t, &l, "r7").len(), 1);
}

/// Бокс без своего фрагмента (culled inline) состоит из содержимого, и аннотации вложенных ruby — его
/// рамки (`CulledInlineTraversal`); своя аннотация у ruby не в счёт (`IsInChildRubyText`), а у
/// `span` вокруг ruby — в счёт.
#[test]
fn culled_box_includes_inner_annotations() {
    let (t, l) = lay(r#"<html><head><style>body { margin: 0; font-size: 20px } rt { font-size: 20px }</style></head><body>
<div><span id="o"><ruby id="r"><ruby id="q">AB<rt id="s">c</rt></ruby><rt id="t">d</rt></ruby></span></div></body></html>"#);
    let [o, r, q, s, a] = ["o", "r", "q", "s", "t"].map(|n| rects(&t, &l, n));
    let base = rect(0.0, 40.0, 40.0, 20.0);
    assert_eq!((q, &s, &a), (vec![base], &vec![rect(0.0, 20.0, 40.0, 20.0)], &vec![rect(0.0, 0.0, 40.0, 20.0)]));
    assert_eq!(r, vec![base, s[0]]);
    assert_eq!(o, vec![base, s[0], a[0]]);
}

/// Когда у вложенного ruby свой фрагмент (`ComputeInitialShouldCreateBoxFragment`,
/// `ShouldCreateBoxFragmentForChild`, атомарный или пустой бокс), внешний берёт его рамку, без
/// аннотации.
#[test]
fn box_with_own_fragment_hides_annotation() {
    for (q, s, body, n) in [
        ("color: red", "color: red", "AB", 2),
        ("", "", "<span>AB</span>", 2),
        ("background: red", "", "AB", 1),
        ("padding-left: 1px", "", "AB", 1),
        ("border-left: 1px solid", "", "AB", 1),
        ("margin-left: 1px", "", "AB", 1),
        ("position: relative", "", "AB", 1),
        ("filter: blur(1px)", "", "AB", 1),
        ("opacity: 0.5", "", "AB", 1),
        ("outline: 1px solid", "", "AB", 1),
        ("box-shadow: 0 0 1px red", "", "AB", 1),
        ("vertical-align: 1px", "", "AB", 1),
        ("", "margin-left: 1px", "AB", 1),
        ("", "vertical-align: 1px", "AB", 1),
        ("", "font-size: 10px", "AB", 1),
        ("", "", r#"AB<b style="display: inline-block"></b>"#, 1),
        ("", "", r#"<span style="font-size: 10px">AB</span>"#, 1),
    ] {
        let (t, l) = lay(&format!(
            r#"<html><head><style>rt {{ font-size: 20px }}</style></head><body style="font-size: 20px">
<div><ruby id="r"><ruby style="{q}">{body}<rt style="{s}">c</rt></ruby><rt>d</rt></ruby></div></body></html>"#
        ));
        assert_eq!(rects(&t, &l, "r").len(), n, "{q} | {s} | {body}");
    }
    let (t, l) = lay(r#"<html><head></head><body><ruby id="r"><ruby><rt style="font-size: 100%"></rt></ruby>A<rt>d</rt></ruby></body></html>"#);
    assert_eq!(rects(&t, &l, "r").len(), 1);
}
