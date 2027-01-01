//! Сдерживание раскладки и отрисовки (CSS Containment 2 §3.2, §3.4; Blink
//! `LayoutBlockFlow::CreatesNewFormattingContext`, `LayoutObject::ShouldApplyLayoutContainment`,
//! `ShouldApplyPaintContainment`): `contain` и `content-visibility`. Шрифт-заглушка `Mono`: знак
//! 10 px, `ascent` 16, `descent` 4, строка 20.

use super::*;

/// Сдерживание и раскладки, и отрисовки или одного из них — корень контекста форматирования.
const CONTEXT: [&str; 7] = [
    "contain: layout",
    "contain: paint",
    "contain: strict",
    "contain: content",
    "contain: layout style",
    "content-visibility: auto",
    "content-visibility: hidden",
];
/// Контекста форматирования не создают (`EffectiveContainment` без `kContainsLayout` и
/// `kContainsPaint`; `will-change: contain` — только содержащий блок).
const PLAIN: [&str; 5] = [
    "contain: none",
    "contain: style",
    "contain: inline-size",
    "content-visibility: visible",
    "will-change: contain",
];

/// Верхнее поле ребёнка остаётся внутри, снаружи бокс не сдвигает; без сдерживания схлопывается
/// с полем `body` (большее из 8 и 16, CSS 2 §8.3.1).
#[test]
fn child_margins_stay_inside() {
    let top = |css: &str| {
        let (mut t, body) = doc();
        let c = t.el(body, "div", &format!("display: block; height: 60px; {css}"));
        t.el(c, "div", "display: block; height: 10px; margin: 16px 0");
        bx(&run_mono(&t), c).offset.top
    };
    for css in CONTEXT {
        assert_eq!(top(css), px(8.0), "{css}");
    }
    for css in PLAIN {
        assert_eq!(top(css), px(16.0), "{css}");
    }
}

/// Нижнее поле последнего ребёнка входит в высоту `auto` (docsrs: `details.toggle` с
/// `contain: layout` и `ul` с полем 1em).
#[test]
fn last_child_margin_counts_into_height() {
    for (css, h) in [
        ("contain: layout", 36.0),
        ("contain: paint", 36.0),
        ("contain: content", 36.0),
        ("contain: none", 20.0),
    ] {
        let (mut t, body) = doc();
        let c = t.el(body, "div", &format!("display: block; {css}"));
        t.el(
            c,
            "div",
            "display: block; height: 20px; margin-bottom: 16px",
        );
        let next = t.el(body, "div", "display: block; height: 5px");
        let l = run_mono(&t);
        assert_eq!(bx(&l, c).size.height, px(h), "{css}");
        assert_eq!(bx(&l, next).offset.top, px(8.0 + 36.0), "{css}");
    }
}

/// Плавающий ребёнок входит в высоту, `clear` внутри не видит плавающих снаружи, а сам бокс
/// встаёт рядом с соседним плавающим.
#[test]
fn floats_do_not_cross() {
    for (css, root) in [
        ("contain: layout", true),
        ("contain: paint", true),
        ("contain: none", false),
    ] {
        let (mut t, body) = doc();
        let c = t.el(body, "div", &format!("display: block; {css}"));
        t.el(
            c,
            "div",
            "display: block; float: left; width: 10px; height: 30px",
        );
        let h = bx(&run_mono(&t), c).size.height;
        assert_eq!(h, px(if root { 30.0 } else { 0.0 }), "{css}");

        let (mut t, body) = doc();
        t.el(
            body,
            "div",
            "display: block; float: left; width: 100px; height: 50px",
        );
        let c = t.el(body, "div", &format!("display: block; {css}"));
        let k = t.el(c, "div", "display: block; clear: left; height: 10px");
        let l = run_mono(&t);
        if root {
            assert_eq!(bx(&l, c), rect(108.0, 8.0, 684.0, 10.0), "{css}");
            assert_eq!(bx(&l, k), rect(108.0, 8.0, 684.0, 10.0), "{css}");
        } else {
            assert_eq!(bx(&l, k), rect(8.0, 58.0, 784.0, 10.0), "{css}");
        }
    }
}

/// Базовой линии нет только при сдерживании раскладки (`allow_baseline`,
/// physical_box_fragment.cc:442): `inline-block` и flex-элемент стоят нижним краем. При одном
/// сдерживании отрисовки базовая линия — своя.
#[test]
fn only_layout_containment_suppresses_baseline() {
    for (css, none) in [
        ("contain: layout", true),
        ("contain: content", true),
        ("content-visibility: auto", true),
        ("contain: paint", false),
        ("contain: none", false),
    ] {
        let (mut t, body) = doc();
        let line = t.el(body, "div", "display: block");
        t.add_text(line, "a");
        let ib = t.el(
            line,
            "div",
            &format!("display: inline-block; height: 30px; {css}"),
        );
        t.add_text(ib, "xy");
        let l = run_mono(&t);
        let h = if none { 34.0 } else { 30.0 };
        assert_eq!(bx(&l, line).size.height, px(h), "{css}");

        for inner in ["block", "flex", "grid"] {
            let (mut t, body) = doc();
            let row = t.el(body, "div", "display: flex; align-items: baseline");
            t.el(row, "div", "display: block; width: 10px; height: 50px");
            let item = t.el(row, "div", &format!("display: {inner}; {css}"));
            t.add_text(item, "xy");
            let l = run_mono(&t);
            let y = if none { 30.0 } else { 34.0 };
            assert_eq!(bx(&l, item).offset.top, px(8.0 + y), "{inner}; {css}");
        }
    }
}

/// Блочный ребёнок со сдерживанием раскладки базовой линии `inline-block` не даёт (Blink
/// `PropagateBaselineFromBlockChild`).
#[test]
fn contained_child_gives_no_baseline_to_inline_block() {
    for (css, h) in [("contain: layout", 34.0), ("contain: paint", 30.0)] {
        let (mut t, body) = doc();
        let line = t.el(body, "div", "display: block");
        t.add_text(line, "a");
        let ib = t.el(line, "div", "display: inline-block");
        let k = t.el(ib, "div", &format!("display: block; height: 30px; {css}"));
        t.add_text(k, "xy");
        assert_eq!(bx(&run_mono(&t), line).size.height, px(h), "{css}");
    }
}

/// К строчному боксу, строкам, группам строк и колонкам таблицы сдерживание не применяется
/// (`IsEligibleForPaintOrLayoutContainment`).
#[test]
fn inline_and_table_parts_are_not_contained() {
    let inline = |css: &str| {
        let (mut t, body) = doc();
        let d = t.el(body, "div", "display: block");
        t.add_text(d, "ab");
        let s = t.el(d, "span", &format!("display: inline; {css}"));
        t.add_text(s, "cd");
        t.el(s, "div", "display: block; height: 10px; margin: 16px 0");
        let l = run_mono(&t);
        (bx(&l, d), l.client_rects(&ScrollState::default(), s))
    };
    assert_eq!(inline("contain: content"), inline("contain: none"));

    for part in [0, 1] {
        let table = |css: &str| {
            let css = |i| if i == part { css } else { "contain: none" };
            let (mut t, body) = doc();
            let line = t.el(body, "div", "display: block");
            t.add_text(line, "a");
            let table = t.el(line, "div", "display: inline-table; border-spacing: 0px");
            let group = t.el(
                table,
                "div",
                &format!("display: table-row-group; {}", css(0)),
            );
            let row = t.el(group, "div", &format!("display: table-row; {}", css(1)));
            let cell = t.el(row, "div", "display: table-cell; height: 50px");
            t.add_text(cell, "xy");
            let l = run_mono(&t);
            [line, table, row, cell].map(|e| bx(&l, e))
        };
        assert_eq!(table("contain: content"), table("contain: none"), "{part}");
    }
}

/// Ячейка со сдерживанием раскладки выравнивается нижним краем содержимого
/// (table_layout_utils.cc:1618), соседняя — по своей строке.
#[test]
fn contained_cell_aligns_by_content_edge() {
    for (css, h) in [
        ("contain: layout", 24.0),
        ("contain: paint", 20.0),
        ("contain: none", 20.0),
    ] {
        let (mut t, body) = doc();
        let table = t.el(body, "div", "display: table; border-spacing: 0px");
        let row = t.el(table, "div", "display: table-row");
        for css in [css, "contain: none"] {
            let cell = t.el(
                row,
                "div",
                &format!("display: table-cell; vertical-align: baseline; {css}"),
            );
            t.add_text(cell, "xy");
        }
        assert_eq!(bx(&run_mono(&t), row).size.height, px(h), "{css}");
    }
}

/// Переполнение содержимого наружу не прокручивается
/// (`ScrollableOverflowCalculator::ScrollableOverflowForPropagation`); сам бокс — прокручивается.
#[test]
fn overflow_of_contents_is_not_scrollable() {
    for (css, size) in [
        ("contain: layout", 120.0),
        ("contain: paint", 120.0),
        ("contain: none", 200.0),
    ] {
        for outer in ["block", "flex", "grid"] {
            let (mut t, body) = doc();
            let o = t.el(
                body,
                "div",
                &format!("display: {outer}; overflow: auto; width: 100px; height: 100px"),
            );
            let c = t.el(
                o,
                "div",
                &format!("display: block; flex: none; width: 120px; height: 120px; {css}"),
            );
            t.el(c, "div", "display: block; width: 200px; height: 200px");
            let l = run_mono(&t);
            let want = PhysicalSize {
                width: px(size),
                height: px(size),
            };
            assert_eq!(l.scroll_size(&t, o), want, "{outer}; {css}");
        }
    }
}

/// Разрыв колонки перед первым ребёнком из бокса со сдерживанием раскладки не поднимается
/// (layout_result.cc:98); сдерживание отрисовки ему не мешает.
#[test]
fn breaks_do_not_propagate_through_layout_containment() {
    for (css, second) in [
        ("contain: layout", false),
        ("contain: paint", true),
        ("contain: none", true),
    ] {
        let (mut t, body) = doc();
        let mc = t.el(
            body,
            "div",
            "display: block; column-count: 2; column-gap: 20px; width: 220px; height: 100px; \
             column-fill: auto",
        );
        t.el(mc, "div", "display: block; height: 20px");
        let c = t.el(mc, "div", &format!("display: block; {css}"));
        t.el(
            c,
            "div",
            "display: block; break-before: column; height: 20px",
        );
        let want = if second {
            rect(128.0, 8.0, 100.0, 20.0)
        } else {
            rect(8.0, 28.0, 100.0, 20.0)
        };
        assert_eq!(bx(&run_mono(&t), c), want, "{css}");
    }
}

/// Бокс `::before` сдерживается так же, как бокс элемента: без базовой линии он стоит в
/// flex-строке нижним краем (высота строки 50 вместо 54).
#[test]
fn generated_box_is_contained() {
    for (css, h) in [
        ("contain: layout", 50.0),
        ("contain: paint", 54.0),
        ("contain: none", 54.0),
    ] {
        let (mut t, body) = doc();
        let row = t.el(body, "section", "display: flex; align-items: baseline");
        t.el(row, "div", "display: block; width: 10px; height: 50px");
        let l = pseudo::run_css(
            &t,
            &format!("section::before {{ content: \"xy\"; display: block; {css} }}"),
        );
        assert_eq!(bx(&l, row).size.height, px(h), "{css}");
    }
}

/// `scrollWidth`×`scrollHeight` прокрутчика 100×100 (`s`), необязательной обёртки (`m`) и бокса
/// 50×50 (`b`) с содержимым 300×400 (`k`).
struct Sizes {
    scroller: (f32, f32),
    wrapper: Option<(f32, f32)>,
    boxed: (f32, f32),
}

fn clip_margin_sizes(s: &str, m: Option<&str>, b: &str, k: &str) -> Sizes {
    let (mut t, body) = doc();
    let scroller = t.el(
        body,
        "div",
        &format!("display: block; width: 100px; height: 100px; overflow: auto; {s}"),
    );
    let wrapper = m.map(|m| t.el(scroller, "div", &format!("display: block; {m}")));
    let boxed = t.el(
        wrapper.unwrap_or(scroller),
        "div",
        &format!("display: block; width: 50px; height: 50px; {b}"),
    );
    t.el(
        boxed,
        "div",
        &format!("display: block; width: 300px; height: 400px; {k}"),
    );
    let l = run_mono(&t);
    let size = |e| {
        let s = l.scroll_size(&t, e);
        (s.width.to_f32(), s.height.to_f32())
    };
    Sizes {
        scroller: size(scroller),
        wrapper: wrapper.map(size),
        boxed: size(boxed),
    }
}

/// Сдерживание отрисовки с `overflow-clip-margin` передаёт предку переполнение в пределах поля
/// обрезки (`ScrollableOverflowForPropagation`, `ShouldApplyOverflowClipMargin`), сдерживание
/// раскладки (и `content`, `strict`, `content-visibility`) — ничего. Ответы CfT 157.
#[test]
fn clip_margin_lets_overflow_reach_the_scroller() {
    for (css, want) in [
        ("", (300.0, 400.0)),
        ("contain: paint", (100.0, 100.0)),
        ("contain: paint; overflow-clip-margin: 20px", (100.0, 100.0)),
        ("contain: paint; overflow-clip-margin: 80px", (130.0, 130.0)),
        (
            "contain: content; overflow-clip-margin: 80px",
            (100.0, 100.0),
        ),
        (
            "contain: strict; overflow-clip-margin: 80px",
            (100.0, 100.0),
        ),
        (
            "contain: layout; overflow-clip-margin: 80px",
            (100.0, 100.0),
        ),
        ("overflow: clip", (100.0, 100.0)),
        ("overflow: clip; overflow-clip-margin: 80px", (130.0, 130.0)),
        (
            "overflow-x: clip; overflow-clip-margin: 80px",
            (100.0, 400.0),
        ),
        (
            "contain: paint; overflow: hidden; overflow-clip-margin: 80px",
            (100.0, 100.0),
        ),
        (
            "contain: paint; overflow-x: clip; overflow-clip-margin: 80px",
            (130.0, 130.0),
        ),
        (
            "contain: paint; overflow: clip; overflow-clip-margin: 80px",
            (130.0, 130.0),
        ),
    ] {
        let got = clip_margin_sizes("", None, css, "");
        assert_eq!(got.scroller, want, "{css}");
        assert_eq!(got.boxed, (300.0, 400.0), "{css}");
    }
}

/// Поле отсчёта `overflow-clip-margin` (`PhysicalBoxFragment::OverflowClipMarginOutsets`). Ответы
/// CfT 157.
#[test]
fn clip_margin_reference_box() {
    for (margin, want) in [
        ("content-box 80px", 142.0),
        ("80px", 149.0),
        ("padding-box 80px", 149.0),
        ("border-box 80px", 154.0),
        ("content-box", 100.0),
    ] {
        let css = format!(
            "contain: paint; border: 5px solid; padding: 7px; overflow-clip-margin: {margin}"
        );
        let got = clip_margin_sizes("", None, &css, "");
        assert_eq!(got.scroller, (want, want), "{margin}");
        assert_eq!(got.boxed, (307.0, 407.0), "{margin}");
    }
}

/// Переполнение в пределах поля идёт через обычных предков, обрезается их `clip`, сдерживанием и
/// их собственным полем. Ответы CfT 157.
#[test]
fn clip_margin_overflow_passes_through_wrappers() {
    const M: &str = "contain: paint; overflow-clip-margin: 80px";
    for (wrapper, scroller, own) in [
        ("", (130.0, 130.0), (130.0, 130.0)),
        (
            "border: 3px solid; padding: 4px; width: 60px; height: 60px",
            (137.0, 137.0),
            (134.0, 134.0),
        ),
        (
            "overflow-x: clip; width: 60px; height: 60px",
            (100.0, 130.0),
            (130.0, 130.0),
        ),
        (
            "contain: layout; width: 60px; height: 60px",
            (100.0, 100.0),
            (130.0, 130.0),
        ),
        (
            "contain: paint; width: 60px; height: 60px",
            (100.0, 100.0),
            (130.0, 130.0),
        ),
        (
            "contain: paint; overflow-clip-margin: 20px; width: 60px; height: 60px",
            (100.0, 100.0),
            (130.0, 130.0),
        ),
        (
            "contain: paint; overflow-clip-margin: 200px; width: 60px; height: 60px",
            (130.0, 130.0),
            (130.0, 130.0),
        ),
    ] {
        let got = clip_margin_sizes("", Some(wrapper), M, "");
        assert_eq!(got.scroller, scroller, "{wrapper}");
        assert_eq!(got.wrapper, Some(own), "{wrapper}");
    }
    let bordered = "contain: paint; border: 5px solid; padding: 7px; overflow-clip-margin: 80px";
    let got = clip_margin_sizes(
        "",
        Some("border: 3px solid; width: 60px; height: 60px"),
        bordered,
        "",
    );
    assert_eq!(got.scroller, (152.0, 152.0));
    assert_eq!(got.wrapper, Some((149.0, 149.0)));
}

/// Контейнеры и направления письма: flex, grid, строка, вынесенный бокс, RTL, вертикальный режим.
/// Ответы CfT 157.
#[test]
fn clip_margin_overflow_in_every_formatting_context() {
    const M: &str = "contain: paint; overflow-clip-margin: 80px";
    for (s, b, k, want) in [
        ("display: flex", "flex: none", "", (130.0, 130.0)),
        ("display: grid", "", "", (130.0, 130.0)),
        (
            "",
            "display: inline-block; vertical-align: top",
            "",
            (130.0, 130.0),
        ),
        (
            "position: relative",
            "position: absolute; left: 30px; top: 10px",
            "",
            (160.0, 140.0),
        ),
        (
            "",
            "",
            "position: absolute; left: 0; top: 0",
            (130.0, 130.0),
        ),
        ("", "", "width: 90px; height: 110px", (100.0, 110.0)),
        (
            "",
            "",
            "position: relative; left: 1000px; width: 10px; height: 10px",
            (130.0, 100.0),
        ),
        ("direction: rtl", "", "", (130.0, 130.0)),
        (
            "direction: rtl",
            "border: 0 solid; border-left-width: 5px; border-right-width: 9px; \
             padding: 0 3px 0 11px; overflow-clip-margin: content-box 80px",
            "",
            (142.0, 130.0),
        ),
        ("", "direction: rtl", "", (100.0, 130.0)),
        ("writing-mode: vertical-lr", "", "", (130.0, 130.0)),
    ] {
        let got = clip_margin_sizes(s, None, &format!("{M}; {b}"), k);
        assert_eq!(got.scroller, want, "{s} | {b} | {k}");
    }
}

/// К `fieldset` и строкам таблицы поле не применяется (`RespectsCSSOverflow`), к таблице —
/// применяется; сдерживание строки таблицы не действует вовсе. Ответы CfT 157.
#[test]
fn clip_margin_needs_a_box_that_respects_overflow() {
    const M: &str = "contain: paint; overflow-clip-margin: 80px";
    for (tag, table, row, want) in [
        ("fieldset", None, "", (100.0, 100.0)),
        ("div", Some(M), "", (130.0, 130.0)),
        ("div", Some(""), M, (300.0, 400.0)),
    ] {
        let (mut t, body) = doc();
        let s = t.el(
            body,
            "div",
            "display: block; width: 100px; height: 100px; overflow: auto",
        );
        let small = "display: block; width: 50px; height: 50px";
        let holder = if let Some(css) = table {
            let table = t.el(
                s,
                "div",
                &format!("display: table; border-spacing: 0px; {css}"),
            );
            let row = t.el(table, "div", &format!("display: table-row; {row}"));
            let cell = t.el(row, "div", "display: table-cell");
            t.el(cell, "div", small)
        } else {
            t.el(s, tag, &format!("{small}; {M}"))
        };
        t.el(holder, "div", "display: block; width: 300px; height: 400px");
        let got = run_mono(&t).scroll_size(&t, s);
        let want = PhysicalSize {
            width: px(want.0),
            height: px(want.1),
        };
        assert_eq!(got, want, "{tag}; {table:?}; {row}");
    }
}

/// Поле появляется и пропадает после первой раскладки: признак «есть боксы с полем» дерева боксов
/// верен и после новой сборки, и при перераскладке сохранённого дерева (`relayout_natural`).
#[test]
fn clip_margin_changes_between_layouts() {
    let (mut t, body) = doc();
    let scroller = t.el(
        body,
        "div",
        "display: block; width: 100px; height: 100px; overflow: auto",
    );
    let boxed = t.el(scroller, "div", "");
    let img = t.el(boxed, "img", "display: block");
    let viewport = Viewport {
        width: px(800.0),
        height: px(600.0),
    };
    let styles = || {
        Styles::new(
            vec![],
            Media {
                viewport_width: 800.0,
                viewport_height: 600.0,
                default_font_size: 16.0,
            },
        )
    };
    let mut hint = untra_layout::ScrollbarHint::default();
    for (css, small, large) in [
        ("contain: paint", (100.0, 100.0), (100.0, 100.0)),
        (
            "contain: paint; overflow-clip-margin: 80px",
            (110.0, 120.0),
            (130.0, 130.0),
        ),
        (
            "overflow: clip; overflow-clip-margin: 80px",
            (110.0, 120.0),
            (130.0, 130.0),
        ),
        ("overflow: clip", (100.0, 100.0), (100.0, 100.0)),
    ] {
        t.nodes[boxed as usize].style =
            block(&format!("display: block; width: 50px; height: 50px; {css}"));
        t.natural.insert(img, NaturalSize::fixed(110.0, 120.0));
        let mut first = untra_layout::layout_with_hint(&t, &mut styles(), viewport, &Mono, &hint);
        t.natural.insert(img, NaturalSize::fixed(300.0, 400.0));
        let next =
            untra_layout::relayout_natural(&mut first, &t, &mut styles(), viewport, &Mono, &[img])
                .expect("перераскладка сохранённого дерева");
        for (l, want) in [(&first, small), (&next, large)] {
            let got = l.scroll_size(&t, scroller);
            assert_eq!((got.width.to_f32(), got.height.to_f32()), want, "{css}");
        }
        hint = next.scrollbar_hint().clone();
    }
}

/// Пустой прямоугольник область прокрутки не расширяет (`AddOverflow`), поле пустого бокса
/// обрезает по-прежнему; содержимое выше бокса нулевой высоты — не пустое. Ответы CfT 157.
#[test]
fn clip_margin_of_an_empty_box() {
    const M: &str = "contain: paint; overflow-clip-margin: 80px";
    const NONE: &str = "display: none";
    const ABOVE: &str = "position: relative; top: -50px; height: 50px";
    let (zero, narrow, flat) = ("width: 0; height: 0", "width: 0", "height: 0");
    for (s, m, b, k, scroller, wrapper) in [
        (
            "",
            "",
            format!("{zero}; margin-left: 500px"),
            NONE,
            (100.0, 100.0),
            (100.0, 0.0),
        ),
        (
            "",
            "",
            format!("{narrow}; margin-left: 500px"),
            NONE,
            (100.0, 100.0),
            (100.0, 50.0),
        ),
        (
            "",
            "",
            format!("{flat}; margin-left: 500px"),
            NONE,
            (100.0, 100.0),
            (100.0, 0.0),
        ),
        (
            "position: relative",
            "",
            format!("{flat}; position: absolute; left: 500px; top: 300px"),
            NONE,
            (100.0, 100.0),
            (100.0, 0.0),
        ),
        ("", "", zero.to_string(), "", (100.0, 100.0), (100.0, 80.0)),
        (
            "",
            "",
            narrow.to_string(),
            "",
            (100.0, 130.0),
            (100.0, 130.0),
        ),
        ("", "", flat.to_string(), "", (130.0, 100.0), (130.0, 80.0)),
        (
            "",
            "",
            format!("{flat}; position: relative; left: 200px; top: 210px"),
            "",
            (330.0, 290.0),
            (330.0, 290.0),
        ),
        (
            "",
            "padding-top: 60px",
            flat.to_string(),
            ABOVE,
            (130.0, 100.0),
            (130.0, 60.0),
        ),
    ] {
        let got = clip_margin_sizes(s, Some(m), &format!("{M}; {b}"), k);
        assert_eq!(got.scroller, scroller, "{b} | {k}");
        assert_eq!(got.wrapper, Some(wrapper), "{b} | {k}");
    }
    // Прямой ребёнок без поля.
    let got = clip_margin_sizes("padding-top: 60px; height: 40px", None, flat, ABOVE);
    assert_eq!(got.scroller, (300.0, 100.0));
}

/// Бокс целиком до начала прокрутки по одной оси не расширяет область и по другой
/// (`AdjustOverflowForScrollOrigin`), с полем и без; у обычного предка недостижимого нет. Рамка
/// в потоке с отрицательным полем (inflow-bounds) высоту добавляет. Ответы CfT 157.
#[test]
fn unreachable_overflow_does_not_scroll() {
    const M: &str = "contain: paint; overflow-clip-margin: 80px";
    const IB: &str = "display: inline-block; vertical-align: top; position: relative";
    for (dir, before, after, margin) in [
        (
            "direction: ltr",
            "left: -500px",
            "left: 200px",
            "margin-left",
        ),
        (
            "direction: rtl",
            "left: 500px",
            "left: -200px",
            "margin-right",
        ),
    ] {
        for (clip, far) in [(M, (330.0, 330.0)), ("", (500.0, 600.0))] {
            for (place, wrapped) in [
                (format!("{before}; top: 200px"), (60.0, far.1)),
                (format!("{after}; top: -900px"), (far.0, 60.0)),
            ] {
                for (s, b) in [
                    ("", IB),
                    ("", "position: relative"),
                    ("display: flex", "flex: none; position: relative"),
                    ("position: relative", "position: absolute"),
                ] {
                    let s = format!("{dir}; {s}");
                    let b = format!("{b}; {place}; {clip}");
                    let got = clip_margin_sizes(&s, None, &b, "");
                    assert_eq!(got.scroller, (100.0, 100.0), "{s} | {b}");
                }
                for b in [IB, "position: relative"] {
                    let b = format!("{b}; {place}; {clip}");
                    let got = clip_margin_sizes(dir, Some("width: 60px; height: 60px"), &b, "");
                    let reached = (f32::max(wrapped.0, 100.0), f32::max(wrapped.1, 100.0));
                    assert_eq!(got.scroller, reached, "{dir} | {b}");
                    assert_eq!(got.wrapper, Some(wrapped), "{dir} | {b}");
                }
            }
            let b = format!("{margin}: -500px; margin-top: 200px; {clip}");
            let got = clip_margin_sizes(dir, None, &b, "");
            assert_eq!(got.scroller, (100.0, 250.0), "{dir} | {b}");
        }
    }
}

/// Строчный предок между прокрутчиком и боксом с полем; `content-visibility: auto` — сдерживание
/// раскладки. Ответы CfT 157.
#[test]
fn clip_margin_through_inline_box() {
    const M: &str = "contain: paint; overflow-clip-margin: 80px";
    let b = format!("{M}; display: inline-block; vertical-align: top");
    let got = clip_margin_sizes("line-height: 0", Some("display: inline"), &b, "");
    assert_eq!(got.scroller, (130.0, 130.0));
    let auto = "content-visibility: auto; overflow-clip-margin: 80px";
    assert_eq!(
        clip_margin_sizes("", None, auto, "").scroller,
        (100.0, 100.0)
    );
}

/// Окно: корень поля не применяет (`LayoutBlock::RespectsCSSOverflow`), `body` со сдерживанием —
/// применяет, `overflow: clip` у `body` уходит окну; недостижимое не прокручивается. Ответы CfT 157.
#[test]
fn clip_margin_of_root_and_body() {
    const M: &str = "contain: paint; overflow-clip-margin: 80px";
    let big = "display: block; width: 1000px; height: 900px";
    let out = "display: block; position: absolute; width: 50px; height: 50px";
    let clip = "overflow: clip; overflow-clip-margin: 80px";
    for (root, body, kid, want) in [
        (
            "",
            format!("width: 750px; height: 50px; {M}"),
            big.to_string(),
            (830.0, 600.0),
        ),
        (M, String::new(), big.to_string(), (800.0, 600.0)),
        (
            "",
            format!("width: 750px; height: 550px; {clip}"),
            big.to_string(),
            (1000.0, 900.0),
        ),
        (
            "",
            String::new(),
            format!("{out}; left: -900px; top: 2000px; {M}"),
            (800.0, 600.0),
        ),
        (
            "",
            String::new(),
            format!("{out}; left: 2000px; top: -900px; {M}"),
            (800.0, 600.0),
        ),
    ] {
        let size = if root.is_empty() {
            ""
        } else {
            "width: 750px; height: 550px"
        };
        let mut t = Tree::new(&format!("display: block; {size}; {root}"));
        let b = t.el(0, "body", &format!("display: block; margin: 0; {body}"));
        let kid = t.el(b, "div", &kid);
        t.el(kid, "div", "display: block; width: 300px; height: 400px");
        let got = run_mono(&t).scroll_size(&t, 0);
        assert_eq!(
            (got.width.to_f32(), got.height.to_f32()),
            want,
            "{root} | {body}"
        );
    }
}
