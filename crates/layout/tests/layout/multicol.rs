//! Многоколоночная раскладка (CSS Multicol 1, Blink `ColumnLayoutAlgorithm`): число и ширина
//! колонок, балансировка, разрывы между блоками и строками, `column-span: all`,
//! `column-fill: auto`. Текст — `Mono` (10 px на знак, строка 20 px).

use super::*;

const COLS: &str = "display: block; column-count: 2; column-gap: 20px; width: 220px";

/// `column-width: 150px` при ширине 700 и промежутке 1em (14 px): 4 колонки по 164.5; семь
/// неделимых блоков по 60 px с полем 6 px — высота 126 после балансировки.
#[test]
fn column_width_and_balance() {
    let (mut t, body) = doc();
    let mc = t.el(
        body,
        "div",
        "display: block; column-width: 150px; font-size: 14px; width: 700px",
    );
    let kids: Vec<u32> = (0..7)
        .map(|_| {
            t.el(
                mc,
                "div",
                "display: block; break-inside: avoid; height: 60px; margin-bottom: 6px",
            )
        })
        .collect();
    let l = run_mono(&t);
    assert_eq!(bx(&l, mc), rect(8.0, 8.0, 700.0, 126.0));
    let want = [
        (8.0, 8.0),
        (8.0, 74.0),
        (186.5, 8.0),
        (186.5, 74.0),
        (365.0, 8.0),
        (365.0, 74.0),
        (543.5, 8.0),
    ];
    for (&k, (x, y)) in kids.iter().zip(want) {
        assert_eq!(bx(&l, k), rect(x, y, 164.5, 60.0), "{k}");
    }
}

/// Семь строк по 20 px в двух колонках: 4 и 3.
#[test]
fn blocks_balance_into_two_columns() {
    let (mut t, body) = doc();
    let mc = t.el(body, "div", COLS);
    let kids: Vec<u32> = (0..7)
        .map(|_| {
            let li = t.el(mc, "div", "display: block");
            t.add_text(li, "x");
            li
        })
        .collect();
    let l = run_mono(&t);
    assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, 80.0));
    assert_eq!(bx(&l, kids[3]), rect(8.0, 68.0, 100.0, 20.0));
    assert_eq!(bx(&l, kids[4]), rect(128.0, 8.0, 100.0, 20.0));
    assert_eq!(bx(&l, kids[6]), rect(128.0, 48.0, 100.0, 20.0));
}

/// Абзац из четырёх строк рвётся между второй и третьей (сироты и вдовы — по 2): два
/// фрагмента, `getBoundingClientRect` — их объединение.
#[test]
fn paragraph_breaks_between_lines() {
    let (mut t, body) = doc();
    let mc = t.el(body, "div", COLS);
    let p = t.el(mc, "p", "display: block; margin: 0");
    t.add_text(p, "aaaa bbbb cccc dddd eeee ffff gggg hhhh");
    let l = run_mono(&t);
    let s = ScrollState::default();
    assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, 40.0));
    assert_eq!(
        l.client_rects(&s, p),
        vec![rect(8.0, 8.0, 100.0, 40.0), rect(128.0, 8.0, 100.0, 40.0)]
    );
    assert_eq!(
        l.bounding_client_rect(&s, p),
        rect(8.0, 8.0, 220.0, 40.0)
    );
    assert_eq!(
        l.text_rects(&s, 0),
        vec![
            rect(8.0, 8.0, 90.0, 20.0),
            rect(8.0, 28.0, 90.0, 20.0),
            rect(128.0, 8.0, 90.0, 20.0),
            rect(128.0, 28.0, 90.0, 20.0),
        ]
    );
}

/// Абзац из трёх строк, поле 8 px и абзац из одной строки при `column-count: 3` (`orphans` и
/// `widows` — 2): начальная высота 28.8 даёт нарушение, растёт до 40; разрыв после двух строк
/// идеален, так как третья переполняет колонку (`block_layout_algorithm.cc:3174-3195`).
#[test]
fn widows_shortage_breaks_after_orphans() {
    let (mut t, body) = doc();
    let mc = t.el(
        body,
        "div",
        "display: block; column-count: 3; column-gap: 20px; width: 698px",
    );
    let p = t.el(mc, "p", "display: block; margin: 0 0 8px");
    t.add_text(
        p,
        "aaaa bbbb cccc dddd eeee ffff gggg hhhh iiii jjjj kkkk llll",
    );
    let q = t.el(mc, "p", "display: block; margin: 0");
    t.add_text(q, "zzzz");
    let l = run_mono(&t);
    let s = ScrollState::default();
    assert_eq!(bx(&l, mc).size.height, px(40.0));
    let r = l.client_rects(&s, p);
    assert_eq!(r.len(), 2);
    assert_eq!((r[0].size.height, r[1].size.height), (px(40.0), px(20.0)));
    assert_eq!(l.client_rects(&s, q).len(), 1);
    assert!(l.client_rects(&s, q)[0].offset.left > px(8.0 + 2.0 * 219.0));
}

/// `column-span: all` закрывает ряд колонок (перед ним — балансировка), занимает всю ширину
/// с полями; после него — новый ряд.
#[test]
fn spanner_splits_rows() {
    let (mut t, body) = doc();
    let mc = t.el(body, "div", COLS);
    let a = t.el(mc, "div", "display: block; height: 30px");
    let b = t.el(mc, "div", "display: block; height: 30px");
    let s = t.el(
        mc,
        "div",
        "display: block; column-span: all; height: 10px; margin: 5px 0",
    );
    let c = t.el(mc, "div", "display: block; height: 30px");
    let l = run_mono(&t);
    assert_eq!(bx(&l, a), rect(8.0, 8.0, 100.0, 30.0));
    assert_eq!(bx(&l, b), rect(128.0, 8.0, 100.0, 30.0));
    assert_eq!(bx(&l, s), rect(8.0, 43.0, 220.0, 10.0));
    assert_eq!(bx(&l, c), rect(8.0, 58.0, 100.0, 30.0));
    // Ряд после spanner: блок 30 px режется по размеру на два столбца по 15 px (Blink
    // балансирует и пустой блок с `height`), высота ряда 15: 30 + 5 + 10 + 5 + 15.
    assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, 65.0));
    let s = ScrollState::default();
    assert_eq!(
        l.client_rects(&s, c),
        vec![rect(8.0, 58.0, 100.0, 15.0), rect(128.0, 58.0, 100.0, 15.0)]
    );
}

/// Три блока по 20 px (всего 60), два столбца, `height: 100px`.
///
/// `column-fill: auto` (`LayoutLine`: балансировка только при `balance`): колонка берёт весь
/// остаток высоты, все блоки в первой колонке; третий — на 8 + 40.
///
/// `balance` (`ResolveColumnAutoBlockSizeInternal`): начальная высота колонки 60 / 2 = 30, самого
/// высокого неделимого куска нет (блок без детей режется по размеру — `LayoutBox::IsMonolithic`
/// его монолитным не считает, `FinishFragmentation` обрезает блок по концу колонки). Колонка 1:
/// блок 0 и первые 10 px блока 1; колонка 2: остальные 10 px блока 1 и блок 2 — он на 8 + 10 = 18.
/// Union фрагментов блока 1 — (8, 8, 220, 30).
#[test]
fn column_fill() {
    for (fill, x, y) in [("auto", 8.0, 48.0), ("balance", 128.0, 18.0)] {
        let (mut t, body) = doc();
        let css = format!("{COLS}; height: 100px; column-fill: {fill}");
        let mc = t.el(body, "div", &css);
        let kids: Vec<u32> = (0..3)
            .map(|_| t.el(mc, "div", "display: block; height: 20px"))
            .collect();
        let l = run_mono(&t);
        let s = ScrollState::default();
        assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, 100.0));
        assert_eq!(bx(&l, kids[2]), rect(x, y, 100.0, 20.0), "{fill}");
        if fill == "balance" {
            assert_eq!(
                l.client_rects(&s, kids[1]),
                vec![rect(8.0, 28.0, 100.0, 10.0), rect(128.0, 8.0, 100.0, 10.0)]
            );
            assert_eq!(l.bounding_client_rect(&s, kids[1]), rect(8.0, 8.0, 220.0, 30.0));
        }
    }
}

/// `column-fill: auto` без `height`: одна колонка по содержимому (без балансировки), `max-height`
/// ограничивает колонку, остальное уходит во вторую.
#[test]
fn column_fill_auto_without_height() {
    let (mut t, body) = doc();
    let mc = t.el(body, "div", &format!("{COLS}; column-fill: auto"));
    let kids: Vec<u32> = (0..4)
        .map(|_| {
            let d = t.el(mc, "div", "display: block");
            t.add_text(d, "x");
            d
        })
        .collect();
    let l = run_mono(&t);
    assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, 80.0));
    assert_eq!(bx(&l, kids[3]), rect(8.0, 68.0, 100.0, 20.0));

    let (mut t, body) = doc();
    let mc = t.el(body, "div", &format!("{COLS}; column-fill: auto; max-height: 40px"));
    let kids: Vec<u32> = (0..4)
        .map(|_| {
            let d = t.el(mc, "div", "display: block");
            t.add_text(d, "x");
            d
        })
        .collect();
    let l = run_mono(&t);
    assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, 40.0));
    assert_eq!(bx(&l, kids[2]), rect(128.0, 8.0, 100.0, 20.0));
}

/// `column-fill: auto` с `height`: ряд перед `column-span: all` всё равно балансируется
/// (`column_layout_algorithm.cc:1118`): начальная высота 40/2 = 20, `b` во второй колонке.
#[test]
fn column_fill_auto_before_spanner() {
    let (mut t, body) = doc();
    let mc = t.el(body, "div", &format!("{COLS}; height: 100px; column-fill: auto"));
    let a = t.el(mc, "div", "display: block; height: 20px");
    let b = t.el(mc, "div", "display: block; height: 20px");
    t.el(mc, "div", "display: block; column-span: all; height: 10px");
    let l = run_mono(&t);
    assert_eq!(bx(&l, a), rect(8.0, 8.0, 100.0, 20.0));
    assert_eq!(bx(&l, b), rect(128.0, 8.0, 100.0, 20.0));
}

/// `column-fill: auto` без `height`: колонка — самый высокий участок между принудительными
/// разрывами, а не весь поток: 20 | 10 + 10 даёт 20, не 40.
#[test]
fn column_fill_auto_tallest_forced_run() {
    let (mut t, body) = doc();
    let mc = t.el(body, "div", &format!("{COLS}; column-fill: auto"));
    t.el(mc, "div", "display: block; height: 20px");
    t.el(mc, "div", "display: block; height: 10px; break-before: column");
    t.el(mc, "div", "display: block; height: 10px");
    let l = run_mono(&t);
    assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, 20.0));
}

/// Огромное `column-count` ограничено `uint16_t` (`ClampTo<uint16_t>`): раскладка не зависает.
#[test]
fn huge_column_count_is_clamped() {
    let (mut t, body) = doc();
    let mc = t.el(body, "div", "display: block; column-count: 1000000000; column-gap: 0px; width: 700px");
    let d = t.el(mc, "div", "display: block");
    t.add_text(d, "x");
    let l = run_mono(&t);
    assert_eq!(bx(&l, mc).size.width, px(700.0));
    assert_eq!(bx(&l, d).size.height, px(20.0));
}

/// `break-before: column` у первого ребёнка второго блока поднимается к границе блоков
/// (`InitialBreakBefore`): второй блок начинает колонку.
#[test]
fn break_before_of_first_child_propagates() {
    let (mut t, body) = doc();
    let mc = t.el(body, "div", COLS);
    let a = t.el(mc, "div", "display: block; height: 20px");
    let wrap = t.el(mc, "div", "display: block");
    let inner = t.el(wrap, "div", "display: block; height: 20px; break-before: column");
    let l = run_mono(&t);
    assert_eq!(bx(&l, a), rect(8.0, 8.0, 100.0, 20.0));
    assert_eq!(bx(&l, wrap), rect(128.0, 8.0, 100.0, 20.0));
    assert_eq!(bx(&l, inner), rect(128.0, 8.0, 100.0, 20.0));
}

/// `::before`, `::marker` и список внутри контейнера колонок: не мешают нарезке, пункты по
/// два в колонке (строка 20 px, `::before` и маркер не меняют высоту).
#[test]
fn pseudo_boxes_and_list_in_columns() {
    use std::sync::Arc;
    use untra_css::parse_stylesheet;
    use untra_style::{Origin, StyleSheet};
    let (mut t, body) = doc();
    let mc = t.el(body, "div", COLS);
    let ul = t.el(mc, "ul", "display: block; margin: 0; padding: 0");
    let items: Vec<u32> = (0..4)
        .map(|_| {
            let li = t.el(ul, "li", "display: list-item");
            t.add_text(li, "x");
            li
        })
        .collect();
    let css = "li::before { content: 'ab' } li::marker { content: '* ' }";
    let author = StyleSheet::new(Origin::Author, Arc::new(parse_stylesheet(css, &CTX)));
    let mut styles = Styles::new(
        vec![author],
        Media {
            viewport_width: 800.0,
            viewport_height: 600.0,
            default_font_size: 16.0,
        },
    );
    let viewport = Viewport {
        width: px(800.0),
        height: px(600.0),
    };
    let l = layout(&t, &mut styles, viewport, &Mono);
    assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, 40.0));
    for (k, (x, y)) in items.iter().zip([(8.0, 8.0), (8.0, 28.0), (128.0, 8.0), (128.0, 28.0)]) {
        assert_eq!(bx(&l, *k), rect(x, y, 100.0, 20.0), "{k}");
    }
}

/// Замыкающее поле не растит ряд сверх нужного содержимому: начальная высота (60 + 13) / 2 = 36.5
/// растёт на нехватку 3.5 до 40, в колонке высотой 40 поле усекается.
#[test]
fn last_child_margin_bottom_is_not_in_height() {
    let (mut t, body) = doc();
    let mc = t.el(body, "div", COLS);
    for m in ["0", "0", "13px"] {
        t.el(
            mc,
            "div",
            &format!("display: block; break-inside: avoid; height: 20px; margin-bottom: {m}"),
        );
    }
    let l = run_mono(&t);
    assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, 20.0 + 20.0));
}

/// Начальная высота (20 + 13) / 2 меньше неделимого блока 20: ряд — 20, поле усекается, нижний
/// отступ контейнера остаётся.
#[test]
fn last_child_margin_bottom_keeps_container_padding() {
    let (mut t, body) = doc();
    let mc = t.el(body, "div", &format!("{COLS}; padding-bottom: 5px"));
    t.el(
        mc,
        "div",
        "display: block; break-inside: avoid; height: 20px; margin-bottom: 13px",
    );
    let l = run_mono(&t);
    assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, 25.0));
}

/// Начальная высота колонок считается с замыкающим полем: в пробном проходе высота колонки
/// неизвестна и поле не усекается (`column_layout_algorithm.cc:1703-1722`). Одна колонка —
/// 20 + 13; `column-fill: auto` без `height` — самый высокий участок 20 + 13; две колонки —
/// (20 + 60) / 2.
#[test]
fn trailing_margin_is_in_initial_height() {
    for (css, margin, want) in [
        ("display: block; column-count: 1; width: 220px", 13, 33.0),
        (&*format!("{COLS}; column-fill: auto"), 13, 33.0),
        (COLS, 60, 40.0),
    ] {
        let (mut t, body) = doc();
        let mc = t.el(body, "div", css);
        let d = t.el(
            mc,
            "div",
            &format!("display: block; height: 20px; margin-bottom: {margin}px"),
        );
        let l = run_mono(&t);
        assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, want), "{css}");
        assert_eq!(bx(&l, d).size.height, px(20.0), "{css}");
    }
}

/// Принудительный разрыв перед последним блоком: поле входит в участок и до разрыва, и после
/// него — самый высокий участок 20 + 13 в обоих случаях.
#[test]
fn trailing_margin_around_forced_break() {
    for (before, after) in [(13, 0), (0, 13)] {
        let (mut t, body) = doc();
        let mc = t.el(body, "div", COLS);
        t.el(
            mc,
            "div",
            &format!("display: block; height: 20px; margin-bottom: {before}px"),
        );
        let b = t.el(
            mc,
            "div",
            &format!("display: block; height: 20px; break-before: column; margin-bottom: {after}px"),
        );
        let l = run_mono(&t);
        assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, 33.0), "{before} {after}");
        assert_eq!(bx(&l, b), rect(128.0, 8.0, 100.0, 20.0), "{before} {after}");
    }
}

/// Принудительный разрыв внутри вложенного блока: поле перед разрывом уходит из блока и
/// отбрасывается, раз он разорван (`block_layout_algorithm.cc:3074-3091`), — участок 20; с нижним
/// отступом поле остаётся внутри блока (`FinishLayout`) — участок 20 + 13.
#[test]
fn trailing_margin_before_nested_forced_break() {
    for (padding, want) in [(0, 20.0), (5, 33.0)] {
        let (mut t, body) = doc();
        let mc = t.el(body, "div", COLS);
        let wrap = t.el(
            mc,
            "div",
            &format!("display: block; padding-bottom: {padding}px"),
        );
        t.el(wrap, "div", "display: block; height: 20px; margin-bottom: 13px");
        t.el(wrap, "div", "display: block; height: 20px; break-before: column");
        let l = run_mono(&t);
        assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, want), "{padding}");
    }
}

/// Ряд перед `column-span: all`: замыкающее поле блока (20 + 13) и плавающий с полем (50 + 7,
/// `ClearanceOffset` в `FinishLayout`) входят в высоту ряда.
#[test]
fn trailing_margin_and_float_before_spanner() {
    for (float, want) in [(false, 33.0), (true, 57.0)] {
        let (mut t, body) = doc();
        let mc = t.el(body, "div", "display: block; column-count: 1; width: 220px");
        if float {
            t.el(
                mc,
                "div",
                "display: block; float: left; width: 30px; height: 50px; margin-bottom: 7px",
            );
        }
        t.el(mc, "div", "display: block; height: 20px; margin-bottom: 13px");
        let s = t.el(mc, "div", "display: block; column-span: all; height: 10px");
        let l = run_mono(&t);
        assert_eq!(bx(&l, s), rect(8.0, 8.0 + want, 220.0, 10.0), "{float}");
        assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, want + 10.0), "{float}");
    }
}

/// Карта сайта vuejs.org: восемь неделимых блоков с полем 32 в двух колонках. Начальная высота
/// (1124 + 8 * 32) / 2 = 690 растёт до 718 — низ пятого блока второй колонки без его поля (размеры
/// и места блоков сняты в Chrome).
#[test]
fn trailing_margin_does_not_stretch_tallest_column() {
    let (mut t, body) = doc();
    let mc = t.el(body, "div", COLS);
    let kids: Vec<u32> = [253, 203, 78, 178, 103, 78, 103, 128]
        .iter()
        .map(|h| {
            t.el(
                mc,
                "div",
                &format!("display: block; break-inside: avoid; height: {h}px; margin-bottom: 32px"),
            )
        })
        .collect();
    let l = run_mono(&t);
    assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, 718.0));
    assert_eq!(bx(&l, kids[2]), rect(8.0, 528.0, 100.0, 78.0));
    assert_eq!(bx(&l, kids[3]), rect(128.0, 8.0, 100.0, 178.0));
    assert_eq!(bx(&l, kids[7]), rect(128.0, 598.0, 100.0, 128.0));
}

/// Пустой схлопнутый блок перед принудительным разрывом: его поля и поле блока над ним — одно
/// общее поле от низа блока (`ComputeInflowPosition`): 20 + max(13, 16, нижнее поле).
#[test]
fn self_collapsing_block_before_forced_break() {
    for (bottom, want) in [(16, 36.0), (40, 60.0)] {
        let (mut t, body) = doc();
        let mc = t.el(body, "div", COLS);
        t.el(mc, "div", "display: block; height: 20px; margin-bottom: 13px");
        t.el(
            mc,
            "p",
            &format!("display: block; margin-top: 16px; margin-bottom: {bottom}px"),
        );
        let b = t.el(mc, "div", "display: block; height: 20px; break-before: column");
        let l = run_mono(&t);
        assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, want), "{bottom}");
        assert_eq!(bx(&l, b), rect(128.0, 8.0, 100.0, 20.0), "{bottom}");
    }
}

/// Пустой блок после последнего блока с полем 32 стоит под этим полем. Ниже конца колонки он
/// остаться не может (`MovePastBreakpoint`: `space_left < 0`), поэтому 690 растёт до 718, а затем
/// на нехватку 32 — до 750.
#[test]
fn self_collapsing_block_after_trailing_margin() {
    let (mut t, body) = doc();
    let mc = t.el(body, "div", COLS);
    let kids: Vec<u32> = [253, 203, 78, 178, 103, 78, 103, 128]
        .iter()
        .map(|h| {
            t.el(
                mc,
                "div",
                &format!("display: block; break-inside: avoid; height: {h}px; margin-bottom: 32px"),
            )
        })
        .collect();
    let e = t.el(mc, "div", "display: block");
    let l = run_mono(&t);
    assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, 750.0));
    assert_eq!(bx(&l, kids[3]), rect(128.0, 8.0, 100.0, 178.0));
    assert_eq!(bx(&l, e), rect(128.0, 758.0, 100.0, 0.0));
}

/// Плавающий внутри последнего блока кончается ниже блока, но в пределах его поля. Начальная
/// высота (100 + 10 + 45) / 2 = 77.5; плавающий (60 + 50 во второй колонке) не помещается и
/// открывает третью, нехватка 22.5 — высота 100.
#[test]
fn nested_float_within_trailing_margin() {
    let (mut t, body) = doc();
    let mc = t.el(body, "div", COLS);
    t.el(mc, "div", "display: block; break-inside: avoid; height: 40px");
    let b = t.el(mc, "div", "display: block; break-inside: avoid; height: 60px");
    let wrap = t.el(mc, "div", "display: block; height: 10px; margin-bottom: 45px");
    let f = t.el(wrap, "div", "display: block; float: left; width: 30px; height: 50px");
    let l = run_mono(&t);
    assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, 100.0));
    assert_eq!(bx(&l, b), rect(8.0, 48.0, 100.0, 60.0));
    assert_eq!(bx(&l, wrap), rect(128.0, 8.0, 100.0, 10.0));
    assert_eq!(bx(&l, f), rect(128.0, 8.0, 30.0, 50.0));
}

/// Пустые блоки первыми во вложенном контейнере, затем принудительный разрыв. Без верхних рамки и
/// отступа их поля выходят наружу и сдвигают сам контейнер: участок 20 + 16. С верхним отступом
/// поле остаётся внутри и у разорванного контейнера отбрасывается: 20 + 5; в своём BFC оно входит
/// в контейнер: 20 + 16.
#[test]
fn leading_self_collapsing_block_before_nested_forced_break() {
    for (css, empty, want) in [
        ("display: block", 1, 36.0),
        ("display: block", 2, 36.0),
        ("display: block; padding-top: 5px", 1, 25.0),
        ("display: flow-root", 1, 36.0),
    ] {
        let (mut t, body) = doc();
        let mc = t.el(body, "div", COLS);
        t.el(mc, "div", "display: block; height: 20px");
        let wrap = t.el(mc, "div", css);
        for _ in 0..empty {
            t.el(wrap, "p", "display: block; margin-top: 16px; margin-bottom: 16px");
        }
        t.el(wrap, "div", "display: block; height: 20px; break-before: column");
        let l = run_mono(&t);
        assert_eq!(bx(&l, mc), rect(8.0, 8.0, 220.0, want), "{css} {empty}");
    }
}
