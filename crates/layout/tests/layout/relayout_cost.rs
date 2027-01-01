//! Цена перераскладки по счётчикам работы (`layout_counts_for_testing`): сколько раз строится
//! дерево боксов, проходит раскладка от окна, собираются элементы строчных контекстов и
//! разбиваются строки. Появившаяся полоса окна не перестраивает дерево и не пересобирает
//! строчные контексты; элемент flex раскладывается один раз за проход: результат замера с
//! известной шириной годится как раскладка (Blink `LayoutBox::SetCachedLayoutResult`,
//! layout_box.cc:2512-2525).

use super::*;
use untra_layout::{LayoutCounts, ScrollbarHint, layout_counts_for_testing, layout_with_hint};

/// Раскладка окна 800×600 и работа, которую она сделала.
fn counted(t: &Tree) -> (Layout, LayoutCounts) {
    let before = layout_counts_for_testing();
    let l = run(t);
    (l, layout_counts_for_testing().since(before))
}

/// То же с полосами прошлой раскладки `hint`.
fn counted_with(t: &Tree, hint: &ScrollbarHint) -> (Layout, LayoutCounts) {
    let mut styles = Styles::new(
        vec![],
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
    let text = NoTextShaping {
        line_height: px(20.0),
    };
    let before = layout_counts_for_testing();
    let l = layout_with_hint(t, &mut styles, viewport, &text, hint);
    (l, layout_counts_for_testing().since(before))
}

/// Документ из `n` абзацев по строке в `parent` со стилем `css`.
fn paragraphs(t: &mut Tree, parent: u32, n: usize, css: &str) -> Vec<u32> {
    (0..n)
        .map(|_| {
            let p = t.el(parent, "p", css);
            t.add_text(p, "lorem ipsum");
            p
        })
        .collect()
}

/// 2000 абзацев: появилась полоса окна — проход заново в окне уже, а дерево и элементы
/// строчных контекстов те же; абзацы — по ширине окна без полосы.
#[test]
fn window_scrollbar_keeps_box_tree() {
    let mut t = Tree::new("display: block");
    t.bars = LINUX_BARS;
    let body = t.el(0, "body", "display: block; margin: 0");
    let ps = paragraphs(&mut t, body, 2000, "display: block; margin: 0");
    let (l, c) = counted(&t);
    assert_eq!(c.builds, 1, "{c:?}");
    assert_eq!(c.prepares, 2000, "{c:?}");
    assert!(c.computes <= 2, "{c:?}");
    assert_eq!(l.border_box(ps[1999]).unwrap(), rect(0., 39980., 785., 20.));
}

/// Элемент flex-строки (`flex: 1`) с абзацами: строки каждого абзаца разбиваются один раз —
/// замер высоты при известной ширине и есть раскладка.
#[test]
fn flex_row_item_lays_out_once() {
    let (mut t, body) = doc();
    let flex = t.el(body, "div", "display: flex");
    let item = t.el(flex, "div", "display: block; flex: 1");
    let ps = paragraphs(&mut t, item, 100, "display: block; margin: 0");
    let (l, c) = counted(&t);
    assert_eq!(c.computes, 1, "{c:?}");
    assert_eq!(c.line_layouts, 100, "{c:?}");
    assert_eq!(l.border_box(item).unwrap(), rect(8., 8., 784., 2000.));
    assert_eq!(l.border_box(ps[99]).unwrap(), rect(8., 1988., 784., 20.));
}

/// Flex-колонка из 200 элементов: каждый раскладывается не больше одного раза за проход.
#[test]
fn flex_column_items_lay_out_once() {
    let (mut t, body) = doc();
    let flex = t.el(body, "div", "display: flex; flex-direction: column");
    let items = paragraphs(&mut t, flex, 200, "display: block; margin: 0");
    let (l, c) = counted(&t);
    assert_eq!(c.computes, 1, "{c:?}");
    assert!(c.line_layouts <= 200, "{c:?}");
    assert_eq!(l.border_box(items[199]).unwrap(), rect(8., 3988., 784., 20.));
}

/// Высота элемента зависит от основы процентов (`height: 50%` у ребёнка): замер раскладкой не
/// годится, геометрия та же, что без него.
#[test]
fn percent_height_child_is_not_measured_by_layout() {
    let (mut t, body) = doc();
    let flex = t.el(body, "div", "display: flex; height: 300px");
    let item = t.el(flex, "div", "display: block; flex: 1");
    let half = t.el(item, "div", "display: block; height: 50%");
    t.add_text(half, "lorem ipsum");
    let (l, c) = counted(&t);
    assert_eq!(c.measures_by_layout, 0, "{c:?}");
    assert_eq!(l.border_box(item).unwrap(), rect(8., 8., 784., 300.));
    assert_eq!(l.border_box(half).unwrap(), rect(8., 8., 784., 150.));
}

/// Повторная раскладка того же документа делает ту же работу.
#[test]
fn relayout_costs_the_same() {
    let (mut t, body) = doc();
    let flex = t.el(body, "div", "display: flex; flex-wrap: wrap");
    for _ in 0..20 {
        let item = t.el(flex, "div", "display: block; width: 300px");
        paragraphs(&mut t, item, 3, "display: block");
    }
    let (a, first) = counted(&t);
    let (b, second) = counted(&t);
    assert_eq!(first, second);
    assert_eq!(a.border_box(flex), b.border_box(flex));
}

/// Повторная раскладка с полосами прошлой (`scrollbar_hint`): полоса окна уже есть — один проход,
/// геометрия та же.
#[test]
fn window_scrollbar_hint_skips_second_pass() {
    let mut t = Tree::new("display: block");
    t.bars = LINUX_BARS;
    let body = t.el(0, "body", "display: block; margin: 0");
    let ps = paragraphs(&mut t, body, 2000, "display: block; margin: 0");
    let (first, c) = counted(&t);
    assert_eq!(c.computes, 2, "{c:?}");
    let (l, c) = counted_with(&t, first.scrollbar_hint());
    assert_eq!((c.builds, c.computes, c.prepares), (1, 1, 2000), "{c:?}");
    assert_eq!(l.border_box(ps[1999]), first.border_box(ps[1999]));
    assert_eq!(l.scrollbar_hint(), first.scrollbar_hint());
}

/// Полоса окна из подсказки, а содержимое теперь помещается: полоса убирается, геометрия — как
/// у раскладки без подсказки.
#[test]
fn stale_window_scrollbar_hint_is_removed() {
    let mut long = Tree::new("display: block");
    long.bars = LINUX_BARS;
    let body = long.el(0, "body", "display: block; margin: 0");
    paragraphs(&mut long, body, 100, "display: block; margin: 0");
    let hint = run(&long).scrollbar_hint().clone();
    let mut short = Tree::new("display: block");
    short.bars = LINUX_BARS;
    let body = short.el(0, "body", "display: block; margin: 0");
    let ps = paragraphs(&mut short, body, 2, "display: block; margin: 0");
    let fresh = run(&short);
    let (l, c) = counted_with(&short, &hint);
    assert_eq!((c.builds, c.computes), (1, 2), "{c:?}");
    assert_eq!(l.border_box(ps[1]).unwrap(), rect(0., 20., 800., 20.));
    assert_eq!(l.border_box(ps[1]), fresh.border_box(ps[1]));
    assert_eq!(l.scrollbar_hint(), fresh.scrollbar_hint());
}

/// Полоса контейнера прокрутки из подсказки: проход один; ненужная — убирается.
#[test]
fn scroller_scrollbar_hint() {
    let scroller = |n| {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let e = t.el(body, "div", "display: block; overflow: auto; height: 100px");
        let ps = paragraphs(&mut t, e, n, "display: block; margin: 0");
        (t, ps)
    };
    let (t, ps) = scroller(20);
    let (first, c) = counted(&t);
    assert_eq!(c.computes, 2, "{c:?}");
    let (l, c) = counted_with(&t, first.scrollbar_hint());
    assert_eq!(c.computes, 1, "{c:?}");
    assert_eq!(l.border_box(ps[19]).unwrap(), rect(8., 388., 769., 20.));
    assert_eq!(l.border_box(ps[19]), first.border_box(ps[19]));
    let (short, ps) = scroller(2);
    let (l, c) = counted_with(&short, first.scrollbar_hint());
    assert_eq!(c.computes, 2, "{c:?}");
    assert_eq!(l.border_box(ps[1]).unwrap(), rect(8., 28., 784., 20.));
}

/// Контейнер прокрутки со сдвинутым `position: relative` ребёнком и появившейся полосой: абзацы
/// вне контейнера раскладываются один раз, заново — сдвинутый бокс, контейнер и их предки.
#[test]
fn shifted_child_in_scroller_keeps_the_rest() {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    paragraphs(&mut t, body, 500, "display: block; margin: 0");
    let s = t.el(body, "div", "display: block; overflow: auto; height: 100px");
    let moved = paragraphs(&mut t, s, 1, "display: block; margin: 0; position: relative; top: 3px");
    let ps = paragraphs(&mut t, s, 20, "display: block; margin: 0");
    let hint = run(&t).scrollbar_hint().window_only();
    let (l, c) = counted_with(&t, &hint);
    assert_eq!((c.builds, c.computes), (1, 2), "{c:?}");
    assert!(c.performs < 700, "{c:?}");
    let (want, all) = LayoutCounts::with_full_reset(|| counted_with(&t, &hint));
    assert!(all.performs > 2000, "{all:?}");
    for e in [s, moved[0], ps[0], ps[19]] {
        assert_eq!(l.border_box(e), want.border_box(e));
    }
}

/// Большая страница: в каждой из `n` частей — flex-строка с колонкой и абзацами, сетка, таблица и
/// контейнер прокрутки со сдвинутым `position: relative` ребёнком.
fn large(n: usize) -> Tree {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    for _ in 0..n {
        let s = t.el(body, "section", "display: block; margin: 8px 0");
        let row = t.el(s, "div", "display: flex; gap: 8px");
        let side = t.el(row, "div", "display: block; width: 200px");
        paragraphs(&mut t, side, 6, "display: block; margin: 0");
        let main = t.el(row, "div", "display: block; flex: 1; min-width: 0");
        paragraphs(&mut t, main, 20, "display: block; margin: 4px 0");
        let grid = t.el(s, "div", "display: grid; grid-template-columns: 1fr 1fr auto");
        paragraphs(&mut t, grid, 6, "display: block; margin: 0");
        let table = t.el(s, "table", "display: table");
        for _ in 0..3 {
            let tr = t.el(table, "tr", "display: table-row");
            paragraphs(&mut t, tr, 3, "display: table-cell; padding: 2px");
        }
        let scroller = t.el(s, "div", "display: block; overflow: auto; height: 90px");
        paragraphs(&mut t, scroller, 1, "display: block; position: relative; top: 3px; margin: 0");
        paragraphs(&mut t, scroller, 10, "display: block; margin: 0");
    }
    t
}

/// Замер руками: `performs` и время раскладки большой страницы с нуля и с подсказкой полос.
#[test]
#[ignore = "замер, не проверка"]
fn large_page_report() {
    let t = large(40);
    let (first, c) = counted(&t);
    let (_, h) = counted_with(&t, first.scrollbar_hint());
    let time = |f: &dyn Fn()| {
        let at = std::time::Instant::now();
        f();
        at.elapsed().as_secs_f64() * 1e3
    };
    let jobs: [&dyn Fn(); 4] = [
        &|| drop(counted(&t)),
        &|| LayoutCounts::with_full_reset(|| drop(counted(&t))),
        &|| drop(counted_with(&t, first.scrollbar_hint())),
        &|| LayoutCounts::with_full_reset(|| drop(counted_with(&t, first.scrollbar_hint()))),
    ];
    let mut ms = [const { Vec::new() }; 4];
    for _ in 0..15 {
        for (job, ms) in jobs.iter().zip(&mut ms) {
            ms.push(time(job));
        }
    }
    let [cold, cold_full, hinted, hinted_full] = ms.map(|mut v| {
        v.sort_by(f64::total_cmp);
        v[7]
    });
    let all = LayoutCounts::with_full_reset(|| counted(&t).1);
    println!(
        "элементов {}: с нуля performs {} проходов {} {cold:.2} мс (полный сброс {} и {cold_full:.2}); \
         с подсказкой performs {} {hinted:.2} мс (полный сброс {hinted_full:.2})",
        t.nodes.len(),
        c.performs,
        c.computes,
        all.performs,
        h.performs,
    );
}

/// Полосы окна и бокса 200×150 после двух раскладок одного документа: содержимое вышло по обеим
/// осям, затем стало размером `to`; `css` — сверх `overflow: auto`.
fn bars_after_overflow(window: bool, css: &str, to: (f32, f32)) -> (bool, bool) {
    let full = if window { (800., 600.) } else { (200., 150.) };
    let page = |(w, h): (f32, f32)| {
        let mut t = Tree::new(&format!("display: block; {}", if window { css } else { "" }));
        t.bars = LINUX_BARS;
        let body = t.el(0, "body", "display: block; margin: 0");
        let css = format!("display: block; overflow: auto; width: 200px; height: 150px; {css}");
        let host = if window { body } else { t.el(body, "div", &css) };
        t.el(host, "div", &format!("display: block; width: {w}px; height: {h}px"));
        (t, host)
    };
    let shown = |l: &Layout, t: &Tree, host: u32| {
        let c = if window { l.content_viewport() } else { let c = l.client_size(t, host); Viewport { width: c.width, height: c.height } };
        (c.height.to_f32() < full.1, c.width.to_f32() < full.0)
    };
    let (over, host) = page((full.0 + 50., full.1 + 50.));
    let first = run(&over);
    assert_eq!(shown(&first, &over, host), (true, true));
    let (back, host) = page((full.0 + to.0, full.1 + to.1));
    shown(&counted_with(&back, first.scrollbar_hint()).0, &back, host)
}

/// Полосы, нужные только друг другу, убираются вместе, если обе оси `auto`, а содержимое без
/// округления не больше бокса с ними (Blink `TryRemovingAutoScrollbars`). Ожидания — Chrome
/// 157.0.8103.78 linux64.
#[test]
fn mutual_scrollbars_are_removed() {
    for window in [true, false] {
        let after = |css, to| bars_after_overflow(window, css, to);
        assert_eq!(after("", (0., 0.)), (false, false), "окно: {window}");
        assert_eq!(after("", (-5., -5.)), (false, false), "окно: {window}");
        for over in [(1., 0.), (0., 1.), (0.4, 0.4)] {
            assert_eq!(after("", over), (true, true), "окно: {window}, {over:?}");
        }
        assert_eq!(after("overflow-y: scroll", (0., 0.)), (true, true), "окно: {window}");
        assert_eq!(after("overflow-x: scroll", (0., 0.)), (true, true), "окно: {window}");
    }
}

/// Полоса, появившаяся в этой же раскладке, не убирается, хотя содержимое, сузившись из-за неё,
/// помещается в бокс вместе с полосами (Blink `FreezeScrollbarsRootScope`).
#[test]
fn appeared_scrollbars_stay() {
    let mut t = Tree::new("display: block");
    t.bars = LINUX_BARS;
    let body = t.el(0, "body", "display: block; margin: 0");
    let s = t.el(body, "div", "display: block; overflow: auto; width: 200px; height: 150px");
    t.el(s, "div", "display: block; width: 190px; height: 92px");
    t.el(s, "div", "display: block; padding-top: 30%");
    let l = run(&t);
    let c = l.client_size(&t, s);
    assert_eq!((c.width, c.height), (px(185.), px(135.)));
}
