//! Подсетка: процентные промежутки, определённая высота и проценты по строкам, вложенные подсетки,
//! наследование имён линий и его цена. Рамки — из Chrome 157 (cft, `getBoundingClientRect`,
//! ширина `body` 784).

use super::*;

/// Боксы `css` (номер строки родителя с единицы, 0 — `body`; стиль) против рамок `want`.
#[track_caller]
fn check(name: &str, css: &[(usize, &str)], want: &[[f32; 4]]) {
    let (mut t, body) = doc();
    let mut ids = vec![body];
    for &(parent, css) in css {
        ids.push(t.el(ids[parent], "div", css));
    }
    let l = run(&t);
    let got: Vec<_> = ids[1..].iter().map(|&id| bx(&l, id)).collect();
    let want: Vec<_> = want
        .iter()
        .map(|&[x, y, w, h]| rect(x + 8.0, y + 8.0, w, h))
        .collect();
    assert_eq!(got, want, "{name}");
}

/// Процентный промежуток, строки: стиль сетки, подсетки, элементов и рамки (сетка, подсетка, элементы).
#[rustfmt::skip]
#[test]
fn percent_gap_rows() {
    let cases = [
        ("авто, 20px", "display: grid; width: 400px; grid-template-rows: 100px 100px; row-gap: 20px", "display: grid; grid-row: span 2; grid-template-rows: subgrid", "display: block", [[0.0, 0.0, 400.0, 220.0], [0.0, 0.0, 400.0, 220.0], [0.0, 0.0, 400.0, 100.0], [0.0, 120.0, 400.0, 100.0]]),
        ("авто, 10%", "display: grid; width: 400px; grid-template-rows: 100px 100px; row-gap: 10%", "display: grid; grid-row: span 2; grid-template-rows: subgrid", "display: block", [[0.0, 0.0, 400.0, 200.0], [0.0, 0.0, 400.0, 220.0], [0.0, 0.0, 400.0, 100.0], [0.0, 120.0, 400.0, 100.0]]),
        ("300px, 10%", "display: grid; width: 400px; grid-template-rows: 100px 100px; height: 300px; row-gap: 10%", "display: grid; grid-row: span 2; grid-template-rows: subgrid", "display: block", [[0.0, 0.0, 400.0, 300.0], [0.0, 0.0, 400.0, 230.0], [0.0, 0.0, 400.0, 100.0], [0.0, 130.0, 400.0, 100.0]]),
        ("авто, свой 10%", "display: grid; width: 400px; grid-template-rows: 100px 100px", "display: grid; grid-row: span 2; grid-template-rows: subgrid; row-gap: 10%", "display: block", [[0.0, 0.0, 400.0, 200.0], [0.0, 0.0, 400.0, 200.0], [0.0, 0.0, 400.0, 90.0], [0.0, 110.0, 400.0, 90.0]]),
        ("авто, 10% и свой 10%", "display: grid; width: 400px; grid-template-rows: 100px 100px; row-gap: 10%", "display: grid; grid-row: span 2; grid-template-rows: subgrid; row-gap: 10%", "display: block", [[0.0, 0.0, 400.0, 200.0], [0.0, 0.0, 400.0, 220.0], [0.0, 0.0, 400.0, 99.0], [0.0, 121.0, 400.0, 99.0]]),
        ("300px, свой 10%", "display: grid; width: 400px; grid-template-rows: 100px 100px; height: 300px", "display: grid; grid-row: span 2; grid-template-rows: subgrid; row-gap: 10%", "display: block", [[0.0, 0.0, 400.0, 300.0], [0.0, 0.0, 400.0, 200.0], [0.0, 0.0, 400.0, 90.0], [0.0, 110.0, 400.0, 90.0]]),
        ("300px, 10% и свой 10%", "display: grid; width: 400px; grid-template-rows: 100px 100px; height: 300px; row-gap: 10%", "display: grid; grid-row: span 2; grid-template-rows: subgrid; row-gap: 10%", "display: block", [[0.0, 0.0, 400.0, 300.0], [0.0, 0.0, 400.0, 230.0], [0.0, 0.0, 400.0, 103.5], [0.0, 126.5, 400.0, 103.5]]),
        ("авто, 10% и свой 0", "display: grid; width: 400px; grid-template-rows: 100px 100px; row-gap: 10%", "display: grid; grid-row: span 2; grid-template-rows: subgrid; row-gap: 0px", "display: block", [[0.0, 0.0, 400.0, 200.0], [0.0, 0.0, 400.0, 220.0], [0.0, 0.0, 400.0, 110.0], [0.0, 110.0, 400.0, 110.0]]),
        ("авто, 10%, внутри не подсетка", "display: grid; width: 400px; grid-template-rows: 100px 100px; row-gap: 10%", "display: grid; grid-row: span 2; grid-template-rows: 100px 100px", "display: block", [[0.0, 0.0, 400.0, 200.0], [0.0, 0.0, 400.0, 220.0], [0.0, 0.0, 400.0, 100.0], [0.0, 100.0, 400.0, 100.0]]),
        ("auto по содержимому, 10%", "display: grid; width: 400px; grid-template-rows: auto auto; row-gap: 10%", "display: grid; grid-row: span 2; grid-template-rows: subgrid", "display: block; height: 40px", [[0.0, 0.0, 400.0, 80.0], [0.0, 0.0, 400.0, 88.0], [0.0, 0.0, 400.0, 40.0], [0.0, 48.0, 400.0, 40.0]]),
        ("auto, 10% и свой 0", "display: grid; width: 400px; grid-template-rows: auto auto; row-gap: 10%", "display: grid; grid-row: span 2; grid-template-rows: subgrid; row-gap: 0px", "display: block; height: 40px", [[0.0, 0.0, 400.0, 80.0], [0.0, 0.0, 400.0, 80.0], [0.0, 0.0, 400.0, 40.0], [0.0, 40.0, 400.0, 40.0]]),
        ("auto, свой 10%", "display: grid; width: 400px; grid-template-rows: auto auto", "display: grid; grid-row: span 2; grid-template-rows: subgrid; row-gap: 10%", "display: block; height: 40px", [[0.0, 0.0, 400.0, 80.0], [0.0, 0.0, 400.0, 80.0], [0.0, 0.0, 400.0, 40.0], [0.0, 44.0, 400.0, 40.0]]),
        ("auto, 10% и свой 10%", "display: grid; width: 400px; grid-template-rows: auto auto; row-gap: 10%", "display: grid; grid-row: span 2; grid-template-rows: subgrid; row-gap: 10%", "display: block; height: 40px", [[0.0, 0.0, 400.0, 80.0], [0.0, 0.0, 400.0, 80.0], [0.0, 0.0, 400.0, 40.0], [0.0, 44.0, 400.0, 40.0]]),
        ("max-height, 10%", "display: grid; width: 400px; grid-template-rows: 100px 100px; max-height: 150px; row-gap: 10%", "display: grid; grid-row: span 2; grid-template-rows: subgrid", "display: block", [[0.0, 0.0, 400.0, 150.0], [0.0, 0.0, 400.0, 215.0], [0.0, 0.0, 400.0, 100.0], [0.0, 115.0, 400.0, 100.0]]),
        ("min-height, 10%", "display: grid; width: 400px; grid-template-rows: 100px 100px; min-height: 300px; row-gap: 10%", "display: grid; grid-row: span 2; grid-template-rows: subgrid", "display: block", [[0.0, 0.0, 400.0, 300.0], [0.0, 0.0, 400.0, 230.0], [0.0, 0.0, 400.0, 100.0], [0.0, 130.0, 400.0, 100.0]]),
        ("max-height, auto, 10% и свой 0", "display: grid; width: 400px; grid-template-rows: auto auto; max-height: 60px; row-gap: 10%", "display: grid; grid-row: span 2; grid-template-rows: subgrid; row-gap: 0px", "display: block; height: 40px", [[0.0, 0.0, 400.0, 60.0], [0.0, 0.0, 400.0, 80.0], [0.0, 0.0, 400.0, 40.0], [0.0, 40.0, 400.0, 40.0]]),
    ];
    for (name, grid, subgrid, item, want) in cases {
        let css = [(0, grid), (1, subgrid), (2, item), (2, item)];
        check(name, &css, &want);
    }
}

/// Процентный промежуток, колонки: стиль сетки, подсетки, элементов и рамки (сетка, подсетка, элементы).
#[rustfmt::skip]
#[test]
fn percent_gap_cols() {
    let cases = [
        ("авто, 20px", "display: grid; grid-template-columns: 100px 100px; column-gap: 20px", "display: grid; grid-column: span 2; grid-template-columns: subgrid", "height: 10px", [[0.0, 0.0, 784.0, 10.0], [0.0, 0.0, 220.0, 10.0], [0.0, 0.0, 100.0, 10.0], [120.0, 0.0, 100.0, 10.0]]),
        ("авто, 10%", "display: grid; grid-template-columns: 100px 100px; column-gap: 10%", "display: grid; grid-column: span 2; grid-template-columns: subgrid", "height: 10px", [[0.0, 0.0, 784.0, 10.0], [0.0, 0.0, 278.39062, 10.0], [0.0, 0.0, 100.0, 10.0], [178.39062, 0.0, 100.0, 10.0]]),
        ("300px, 10%", "display: grid; grid-template-columns: 100px 100px; width: 300px; column-gap: 10%", "display: grid; grid-column: span 2; grid-template-columns: subgrid", "height: 10px", [[0.0, 0.0, 300.0, 10.0], [0.0, 0.0, 230.0, 10.0], [0.0, 0.0, 100.0, 10.0], [130.0, 0.0, 100.0, 10.0]]),
        ("авто, свой 10%", "display: grid; grid-template-columns: 100px 100px", "display: grid; grid-column: span 2; grid-template-columns: subgrid; column-gap: 10%", "height: 10px", [[0.0, 0.0, 784.0, 10.0], [0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 90.0, 10.0], [110.0, 0.0, 90.0, 10.0]]),
        ("авто, 10% и свой 10%", "display: grid; grid-template-columns: 100px 100px; column-gap: 10%", "display: grid; grid-column: span 2; grid-template-columns: subgrid; column-gap: 10%", "height: 10px", [[0.0, 0.0, 784.0, 10.0], [0.0, 0.0, 278.39062, 10.0], [0.0, 0.0, 125.28125, 10.0], [153.10938, 0.0, 125.28125, 10.0]]),
        ("300px, свой 10%", "display: grid; grid-template-columns: 100px 100px; width: 300px", "display: grid; grid-column: span 2; grid-template-columns: subgrid; column-gap: 10%", "height: 10px", [[0.0, 0.0, 300.0, 10.0], [0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 90.0, 10.0], [110.0, 0.0, 90.0, 10.0]]),
        ("300px, 10% и свой 10%", "display: grid; grid-template-columns: 100px 100px; width: 300px; column-gap: 10%", "display: grid; grid-column: span 2; grid-template-columns: subgrid; column-gap: 10%", "height: 10px", [[0.0, 0.0, 300.0, 10.0], [0.0, 0.0, 230.0, 10.0], [0.0, 0.0, 103.5, 10.0], [126.5, 0.0, 103.5, 10.0]]),
        ("авто, 10% и свой 0", "display: grid; grid-template-columns: 100px 100px; column-gap: 10%", "display: grid; grid-column: span 2; grid-template-columns: subgrid; column-gap: 0px", "height: 10px", [[0.0, 0.0, 784.0, 10.0], [0.0, 0.0, 278.39062, 10.0], [0.0, 0.0, 139.20312, 10.0], [139.20312, 0.0, 139.1875, 10.0]]),
        ("авто, 10%, внутри не подсетка", "display: grid; grid-template-columns: 100px 100px; column-gap: 10%", "display: grid; grid-column: span 2; grid-template-columns: 100px 100px", "height: 10px", [[0.0, 0.0, 784.0, 10.0], [0.0, 0.0, 278.39062, 10.0], [0.0, 0.0, 100.0, 10.0], [100.0, 0.0, 100.0, 10.0]]),
        ("max-content, 10%", "display: grid; grid-template-columns: 100px 100px; width: max-content; column-gap: 10%", "display: grid; grid-column: span 2; grid-template-columns: subgrid", "height: 10px", [[0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 220.0, 10.0], [0.0, 0.0, 100.0, 10.0], [120.0, 0.0, 100.0, 10.0]]),
        ("max-content, свой 10%", "display: grid; grid-template-columns: 100px 100px; width: max-content", "display: grid; grid-column: span 2; grid-template-columns: subgrid; column-gap: 10%", "height: 10px", [[0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 90.0, 10.0], [110.0, 0.0, 90.0, 10.0]]),
        ("float, 10%", "display: grid; grid-template-columns: 100px 100px; float: left; column-gap: 10%", "display: grid; grid-column: span 2; grid-template-columns: subgrid", "height: 10px", [[0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 220.0, 10.0], [0.0, 0.0, 100.0, 10.0], [120.0, 0.0, 100.0, 10.0]]),
        ("float, 10% и свой 10%", "display: grid; grid-template-columns: 100px 100px; float: left; column-gap: 10%", "display: grid; grid-column: span 2; grid-template-columns: subgrid; column-gap: 10%", "height: 10px", [[0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 220.0, 10.0], [0.0, 0.0, 99.0, 10.0], [121.0, 0.0, 99.0, 10.0]]),
        ("float, 10% и свой 0", "display: grid; grid-template-columns: 100px 100px; float: left; column-gap: 10%", "display: grid; grid-column: span 2; grid-template-columns: subgrid; column-gap: 0px", "height: 10px", [[0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 220.0, 10.0], [0.0, 0.0, 110.0, 10.0], [110.0, 0.0, 110.0, 10.0]]),
        ("float, auto, 10%", "display: grid; grid-template-columns: auto auto; float: left; column-gap: 10%", "display: grid; grid-column: span 2; grid-template-columns: subgrid", "height: 10px; width: 100px", [[0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 220.0, 10.0], [0.0, 0.0, 100.0, 10.0], [120.0, 0.0, 100.0, 10.0]]),
        ("float, auto, 10% и свой 0", "display: grid; grid-template-columns: auto auto; float: left; column-gap: 10%", "display: grid; grid-column: span 2; grid-template-columns: subgrid; column-gap: 0px", "height: 10px; width: 100px", [[0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 100.0, 10.0], [100.0, 0.0, 100.0, 10.0]]),
        ("float, auto, свой 10%", "display: grid; grid-template-columns: auto auto; float: left", "display: grid; grid-column: span 2; grid-template-columns: subgrid; column-gap: 10%", "height: 10px; width: 100px", [[0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 100.0, 10.0], [110.0, 0.0, 100.0, 10.0]]),
        ("float, auto, calc", "display: grid; grid-template-columns: auto auto; float: left; column-gap: calc(5% + 4px)", "display: grid; grid-column: span 2; grid-template-columns: subgrid; column-gap: 0px", "height: 10px; width: 100px", [[0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 200.0, 10.0], [0.0, 0.0, 100.0, 10.0], [100.0, 0.0, 100.0, 10.0]]),
        ("float, max-width, 10%", "display: grid; grid-template-columns: 100px 100px; float: left; max-width: 150px; column-gap: 10%", "display: grid; grid-column: span 2; grid-template-columns: subgrid", "height: 10px", [[0.0, 0.0, 150.0, 10.0], [0.0, 0.0, 215.0, 10.0], [0.0, 0.0, 100.0, 10.0], [115.0, 0.0, 100.0, 10.0]]),
        ("float, rtl, 10% и свой 5%", "display: grid; grid-template-columns: 100px 100px; float: left; direction: rtl; column-gap: 10%", "display: grid; grid-column: span 2; grid-template-columns: subgrid; column-gap: 5%; direction: ltr", "height: 10px", [[0.0, 0.0, 200.0, 10.0], [-20.0, 0.0, 220.0, 10.0], [-20.0, 0.0, 104.5, 10.0], [95.5, 0.0, 104.5, 10.0]]),
    ];
    for (name, grid, subgrid, item, want) in cases {
        let css = [(0, grid), (1, subgrid), (2, item), (2, item)];
        check(name, &css, &want);
    }
}

/// Подсетка в подсетке: элементы внутренней участвуют в колонках корня с полями и половинами
/// разницы промежутков обоих уровней, имена линий и области проходят через уровень.
#[rustfmt::skip]
#[test]
fn nested_subgrid_columns() {
    check("nested_columns", &[
        (0, "display: grid; width: 600px; column-gap: 10px; grid-template-columns: [a] auto [b] auto [c] auto [d] 100px [e]"),
        (1, "display: grid; grid-column: b / e; grid-template-columns: subgrid [x] [y]; padding-left: 5px; column-gap: 20px"),
        (2, "display: grid; grid-column: y / e; grid-template-columns: subgrid [z]; padding: 3px; margin-right: 7px"),
        (3, "grid-column: z; width: 120px; height: 10px"),
        (3, "grid-column: d / e; height: 10px"),
        (3, "grid-column: c / e; height: 5px"),
        (2, "grid-column: x; width: 60px; height: 10px"),
        (1, "grid-column: a; width: 30px; height: 10px"),
        (1, "grid-column: b / d; height: 4px"),
    ], &[
        [0.0, 0.0, 600.0, 41.0],
        [119.0, 0.0, 481.0, 31.0],
        [283.0, 0.0, 310.0, 21.0],
        [286.0, 3.0, 120.0, 10.0],
        [505.0, 3.0, 85.0, 10.0],
        [286.0, 13.0, 304.0, 5.0],
        [124.0, 21.0, 60.0, 10.0],
        [0.0, 31.0, 30.0, 10.0],
        [119.0, 31.0, 371.0, 4.0],
    ]);
    check("nested_rtl", &[
        (0, "display: grid; width: 600px; column-gap: 10px; grid-template-columns: [a] auto [b] 50px [c] auto [d] 100px [e]"),
        (1, "display: grid; direction: rtl; grid-column: a / e; grid-template-columns: subgrid; padding-left: 5px; column-gap: 21px"),
        (2, "display: grid; direction: ltr; grid-column: 2 / 5; grid-template-columns: subgrid; padding: 3px; column-gap: 4px"),
        (3, "grid-column: a / b; width: 120px; height: 10px"),
        (3, "grid-column: 3; width: 40px; height: 10px"),
        (3, "grid-column: b / d; height: 5px"),
        (2, "grid-column: 1; width: 60px; height: 10px"),
        (1, "grid-column: a; width: 30px; height: 10px"),
    ], &[
        [0.0, 0.0, 600.0, 41.0],
        [0.0, 0.0, 600.0, 31.0],
        [5.0, 0.0, 479.5, 21.0],
        [8.0, 3.0, 120.0, 10.0],
        [316.75, 3.0, 40.0, 10.0],
        [256.75, 13.0, 224.75, 5.0],
        [540.0, 21.0, 60.0, 10.0],
        [0.0, 31.0, 30.0, 10.0],
    ]);
    check("nested_both", &[
        (0, "display: grid; width: 300px; gap: 10px; grid-template: 'h h h' auto 'n m m' auto 'n f f' 30px / 50px 1fr 1fr"),
        (1, "display: grid; grid-area: 2 / 1 / 4 / 4; grid-template: subgrid / subgrid; padding: 4px"),
        (2, "display: grid; grid-area: 1 / 2 / 3 / 4; grid-template: subgrid / subgrid; gap: 0px; border: solid 2px"),
        (3, "grid-area: m; height: 35px"),
        (3, "grid-area: f"),
        (2, "grid-area: n; height: 20px; align-self: start"),
        (1, "grid-area: h; height: 15px"),
    ], &[
        [0.0, 0.0, 300.0, 101.0],
        [0.0, 25.0, 300.0, 76.0],
        [60.0, 29.0, 236.0, 68.0],
        [62.0, 31.0, 232.0, 35.0],
        [62.0, 66.0, 232.0, 29.0],
        [4.0, 29.0, 46.0, 20.0],
        [0.0, 0.0, 300.0, 15.0],
    ]);
}

/// Подсетка в подсетке по строкам при `height`, `max-height` и процентах.
#[rustfmt::skip]
#[test]
fn nested_subgrid_rows() {
    check("rows_nested_height", &[
        (0, "display: grid; width: 200px; height: 300px; grid-template-rows: auto 1fr 25%"),
        (1, "display: grid; grid-row: 1 / 4; grid-template-rows: subgrid; padding: 5px; row-gap: 6px"),
        (2, "display: grid; grid-row: 1 / 3; grid-template-rows: subgrid; margin-top: 7px"),
        (3, "height: 40px"),
        (3, "display: block;"),
        (2, "display: block;"),
    ], &[
        [0.0, 0.0, 200.0, 300.0],
        [0.0, 0.0, 200.0, 300.0],
        [5.0, 12.0, 190.0, 210.0],
        [5.0, 12.0, 190.0, 40.0],
        [5.0, 58.0, 190.0, 164.0],
        [5.0, 228.0, 190.0, 67.0],
    ]);
    check("rows_nested_max_height_percent", &[
        (0, "display: grid; width: 200px; max-height: 150px; grid-template-rows: auto 1fr 30%; row-gap: 10%"),
        (1, "display: grid; grid-row: 1 / 4; grid-template-rows: subgrid; padding: 5px"),
        (2, "display: grid; grid-row: 1 / 3; grid-template-rows: subgrid; row-gap: 0px"),
        (3, "height: 40px"),
        (3, "height: 80px"),
        (2, "display: block;"),
    ], &[
        [0.0, 0.0, 200.0, 130.0],
        [0.0, 0.0, 200.0, 177.0],
        [5.0, 5.0, 190.0, 120.0],
        [5.0, 5.0, 190.0, 40.0],
        [5.0, 45.0, 190.0, 80.0],
        [5.0, 138.0, 190.0, 34.0],
    ]);
}

/// `height`, `min-height` и `max-height` сетки с подсеткой по строкам.
#[rustfmt::skip]
#[test]
fn subgrid_rows_with_definite_height() {
    check("rows_height_fr", &[
        (0, "display: grid; width: 200px; height: 300px; grid-template-rows: 1fr 2fr"),
        (1, "display: grid; grid-row: span 2; grid-template-rows: subgrid; padding: 5px"),
        (2, "height: 40px"),
        (2, "height: 20px"),
    ], &[
        [0.0, 0.0, 200.0, 300.0],
        [0.0, 0.0, 200.0, 300.0],
        [5.0, 5.0, 190.0, 40.0],
        [5.0, 100.0, 190.0, 20.0],
    ]);
    check("rows_height_auto_fr", &[
        (0, "display: grid; width: 200px; height: 300px; grid-template-rows: auto 1fr"),
        (1, "display: grid; grid-row: span 2; grid-template-rows: subgrid; padding: 5px"),
        (2, "height: 40px"),
        (2, "height: 20px"),
    ], &[
        [0.0, 0.0, 200.0, 300.0],
        [0.0, 0.0, 200.0, 300.0],
        [5.0, 5.0, 190.0, 40.0],
        [5.0, 45.0, 190.0, 20.0],
    ]);
    check("rows_height_auto", &[
        (0, "display: grid; width: 200px; height: 300px; grid-template-rows: auto auto"),
        (1, "display: grid; grid-row: span 2; grid-template-rows: subgrid; padding: 5px"),
        (2, "height: 40px"),
        (2, "height: 20px"),
    ], &[
        [0.0, 0.0, 200.0, 300.0],
        [0.0, 0.0, 200.0, 300.0],
        [5.0, 5.0, 190.0, 40.0],
        [5.0, 160.0, 190.0, 20.0],
    ]);
    check("rows_height_center", &[
        (0, "display: grid; width: 200px; height: 300px; grid-template-rows: auto auto; align-content: space-between; row-gap: 10px"),
        (1, "display: grid; grid-row: span 2; grid-template-rows: subgrid; padding: 5px"),
        (2, "height: 40px"),
        (2, "height: 20px"),
    ], &[
        [0.0, 0.0, 200.0, 300.0],
        [0.0, 0.0, 200.0, 300.0],
        [5.0, 5.0, 190.0, 40.0],
        [5.0, 275.0, 190.0, 20.0],
    ]);
    check("rows_max_height_fr", &[
        (0, "display: grid; width: 200px; max-height: 150px; grid-template-rows: 1fr 2fr"),
        (1, "display: grid; grid-row: span 2; grid-template-rows: subgrid; padding: 5px"),
        (2, "height: 40px"),
        (2, "height: 20px"),
    ], &[
        [0.0, 0.0, 200.0, 135.0],
        [0.0, 0.0, 200.0, 135.0],
        [5.0, 5.0, 190.0, 40.0],
        [5.0, 45.0, 190.0, 20.0],
    ]);
    check("rows_max_height_small", &[
        (0, "display: grid; width: 200px; max-height: 50px; grid-template-rows: auto auto"),
        (1, "display: grid; grid-row: span 2; grid-template-rows: subgrid; padding: 5px"),
        (2, "height: 40px"),
        (2, "height: 20px"),
    ], &[
        [0.0, 0.0, 200.0, 50.0],
        [0.0, 0.0, 200.0, 70.0],
        [5.0, 5.0, 190.0, 40.0],
        [5.0, 45.0, 190.0, 20.0],
    ]);
    check("rows_min_height", &[
        (0, "display: grid; width: 200px; min-height: 120px; grid-template-rows: auto 1fr"),
        (1, "display: grid; grid-row: span 2; grid-template-rows: subgrid; padding: 5px"),
        (2, "height: 40px"),
        (2, "height: 20px"),
    ], &[
        [0.0, 0.0, 200.0, 120.0],
        [0.0, 0.0, 200.0, 120.0],
        [5.0, 5.0, 190.0, 40.0],
        [5.0, 45.0, 190.0, 20.0],
    ]);
}

/// Процентные дорожки: от размера сетки, а при неопределённом — `auto` и вторым проходом
/// от получившегося.
#[rustfmt::skip]
#[test]
fn subgrid_with_percent_tracks() {
    check("cols_percent_float", &[
        (0, "display: grid; float: left; grid-template-columns: 50% 30% auto"),
        (1, "display: grid; grid-column: span 3; grid-template-columns: subgrid; padding: 0 5px"),
        (2, "width: 40px; height: 10px"),
        (2, "width: 20px"),
        (2, "width: 30px"),
    ], &[
        [0.0, 0.0, 100.0, 10.0],
        [0.0, 0.0, 115.0, 10.0],
        [5.0, 0.0, 40.0, 10.0],
        [50.0, 0.0, 20.0, 10.0],
        [80.0, 0.0, 30.0, 10.0],
    ]);
    check("rows_percent_nested", &[
        (0, "display: grid; width: 200px; grid-template-rows: 50% 20% auto; row-gap: 10%"),
        (1, "display: grid; grid-row: span 3; grid-template-rows: subgrid; padding: 5px"),
        (2, "display: grid; grid-row: span 2; grid-template-rows: subgrid; row-gap: 0"),
        (3, "height: 40px"),
        (3, "height: 20px"),
        (2, "height: 30px"),
    ], &[
        [0.0, 0.0, 200.0, 100.0],
        [0.0, 0.0, 200.0, 125.0],
        [5.0, 5.0, 190.0, 75.0],
        [5.0, 5.0, 190.0, 40.0],
        [5.0, 55.0, 190.0, 20.0],
        [5.0, 90.0, 190.0, 30.0],
    ]);
    check("rows_percent", &[
        (0, "display: grid; width: 200px; height: 200px; grid-template-rows: 25% 50%"),
        (1, "display: grid; grid-row: span 2; grid-template-rows: subgrid; padding: 5px"),
        (2, "height: 40px"),
        (2, "height: 20px"),
    ], &[
        [0.0, 0.0, 200.0, 200.0],
        [0.0, 0.0, 200.0, 150.0],
        [5.0, 5.0, 190.0, 40.0],
        [5.0, 50.0, 190.0, 20.0],
    ]);
    check("rows_percent_auto_height", &[
        (0, "display: grid; width: 200px; grid-template-rows: 25% auto"),
        (1, "display: grid; grid-row: span 2; grid-template-rows: subgrid; padding: 5px"),
        (2, "height: 40px"),
        (2, "height: 20px"),
    ], &[
        [0.0, 0.0, 200.0, 70.0],
        [0.0, 0.0, 200.0, 70.0],
        [5.0, 5.0, 190.0, 40.0],
        [5.0, 17.5, 190.0, 20.0],
    ]);
    check("rows_percent_auto_height_min", &[
        (0, "display: grid; width: 200px; min-height: 100px; grid-template-rows: 25% minmax(10%, auto)"),
        (1, "display: grid; grid-row: span 2; grid-template-rows: subgrid; padding: 5px"),
        (2, "height: 40px"),
        (2, "height: 20px"),
    ], &[
        [0.0, 0.0, 200.0, 100.0],
        [0.0, 0.0, 200.0, 100.0],
        [5.0, 5.0, 190.0, 40.0],
        [5.0, 25.0, 190.0, 20.0],
    ]);
    check("rows_percent_max_height", &[
        (0, "display: grid; width: 200px; max-height: 80px; grid-template-rows: 50% 50%"),
        (1, "display: grid; grid-row: span 2; grid-template-rows: subgrid; padding: 5px"),
        (2, "height: 40px"),
        (2, "height: 20px"),
    ], &[
        [0.0, 0.0, 200.0, 70.0],
        [0.0, 0.0, 200.0, 70.0],
        [5.0, 5.0, 190.0, 40.0],
        [5.0, 35.0, 190.0, 20.0],
    ]);
}

/// Имена линий родителя внутри авто-повтора (Blink нумерует их по-своему,
/// grid_line_resolver.cc:129-200) и авто-повтор имён самой подсетки, в том числе без повторов.
#[rustfmt::skip]
#[test]
fn inherited_names_with_auto_repeat() {
    check("auto_repeat", &[
        (0, "display: grid; width: 400px; grid-template-columns: [s] 50px repeat(auto-fill, [a] 40px [b] 30px) [e] 20px [a]"),
        (1, "display: grid; grid-column: 2 / -1; grid-template-columns: subgrid [k]"),
        (2, "grid-column: a; height: 10px"),
        (2, "grid-column: a 2; height: 10px"),
        (2, "grid-column: b 2 / a 5; height: 10px"),
        (2, "grid-column: k / e; height: 10px"),
        (2, "display: grid; grid-column: 3 / -2; grid-template-columns: subgrid repeat(auto-fill, [q] [r])"),
        (7, "grid-column: a; height: 10px"),
        (7, "grid-column: b 3; height: 10px"),
        (7, "grid-column: r 2; height: 10px"),
        (7, "grid-column: q 2 / -1; height: 10px"),
    ], &[
        [0.0, 0.0, 400.0, 50.0],
        [50.0, 0.0, 300.0, 50.0],
        [50.0, 0.0, 40.0, 10.0],
        [90.0, 0.0, 30.0, 10.0],
        [120.0, 0.0, 70.0, 10.0],
        [50.0, 10.0, 300.0, 10.0],
        [120.0, 20.0, 210.0, 30.0],
        [120.0, 20.0, 40.0, 10.0],
        [300.0, 20.0, 30.0, 10.0],
        [230.0, 30.0, 30.0, 10.0],
        [190.0, 40.0, 140.0, 10.0],
    ]);
    check("auto_repeat_rtl2", &[
        (0, "display: grid; width: 400px; grid-template-columns: [s] 50px repeat(auto-fill, [a] 40px [b] 30px) [e] 20px [a]"),
        (1, "display: grid; direction: rtl; grid-column: 2 / -1; grid-template-columns: subgrid [k]"),
        (2, "grid-column: a; height: 10px"),
        (2, "grid-column: b 2; height: 10px"),
    ], &[
        [0.0, 0.0, 400.0, 20.0],
        [50.0, 0.0, 300.0, 20.0],
        [160.0, 0.0, 30.0, 10.0],
        [160.0, 10.0, 30.0, 10.0],
    ]);
    check("auto_fill_none", &[
        (0, "display: grid; width: 400px; grid-template-columns: [s] 50px [m] 60px [e] 70px"),
        (1, "display: grid; grid-column: 1 / 3; grid-template-columns: subgrid [k] repeat(auto-fill, [q] [r] [t] [u]) [w]"),
        (2, "grid-column: k; height: 10px"),
        (2, "grid-column: w; height: 10px"),
        (2, "grid-column: m; height: 10px"),
    ], &[
        [0.0, 0.0, 400.0, 20.0],
        [0.0, 0.0, 110.0, 20.0],
        [0.0, 0.0, 50.0, 10.0],
        [50.0, 0.0, 60.0, 10.0],
        [50.0, 10.0, 60.0, 10.0],
    ]);
}

/// Повторы имён, порядок линий, встречное направление, области `-start`/`-end`, вложенная подсетка.
#[rustfmt::skip]
#[test]
fn inherited_names_order() {
    check("names_rtl", &[
        (0, "display: grid; width: 400px; grid-template-columns: repeat(4, [a] 20px [b] 30px) [c]"),
        (1, "display: grid; direction: rtl; grid-column: 2 / 8; grid-template-columns: subgrid [k] repeat(auto-fill, [p])"),
        (2, "grid-column: a 1; height: 10px"),
        (2, "grid-column: a 2; height: 10px"),
        (2, "grid-column: b 2 / a 3; height: 10px"),
        (2, "grid-column: p 3 / b -1; height: 10px"),
    ], &[
        [0.0, 0.0, 400.0, 30.0],
        [20.0, 0.0, 150.0, 30.0],
        [120.0, 0.0, 30.0, 10.0],
        [20.0, 0.0, 30.0, 10.0],
        [20.0, 10.0, 30.0, 10.0],
        [100.0, 20.0, 70.0, 10.0],
    ]);
    check("repeated_names", &[
        (0, "display: grid; width: 400px; grid-template-columns: repeat(4, [a] 20px [b] 30px [a]) [c]"),
        (1, "display: grid; grid-column: 2 / 8; grid-template-columns: subgrid [a b] [b a a] [c c]"),
        (2, "grid-column: a 2; height: 10px"),
        (2, "grid-column: b 3; height: 10px"),
        (2, "grid-column: a 3 / b 4; height: 10px"),
        (2, "grid-column: b -1; height: 10px"),
        (2, "grid-column: c / span a 2; height: 10px"),
        (2, "grid-column: span b 2 / a -1; height: 10px"),
    ], &[
        [0.0, 0.0, 400.0, 30.0],
        [20.0, 0.0, 150.0, 30.0],
        [50.0, 0.0, 20.0, 10.0],
        [70.0, 0.0, 30.0, 10.0],
        [100.0, 0.0, 20.0, 10.0],
        [150.0, 0.0, 20.0, 10.0],
        [70.0, 10.0, 80.0, 10.0],
        [70.0, 20.0, 80.0, 10.0],
    ]);
    check("implicit_area_names", &[
        (0, "display: grid; width: 400px; grid-template-columns: [m-start] 50px [x-start] 60px [m-end] 70px [x-end] 80px"),
        (1, "display: grid; grid-column: 1 / 4; grid-template-columns: subgrid [] [y-start] [] [y-end]"),
        (2, "grid-column: m; height: 10px"),
        (2, "grid-column: x; height: 10px"),
        (2, "grid-column: y; height: 10px"),
        (2, "display: grid; grid-column: 2 / 4; grid-template-columns: subgrid"),
        (6, "grid-column: x; height: 10px"),
        (6, "grid-column: m; height: 10px"),
        (6, "grid-column: y-start; height: 10px"),
    ], &[
        [0.0, 0.0, 400.0, 60.0],
        [0.0, 0.0, 180.0, 60.0],
        [0.0, 0.0, 110.0, 10.0],
        [50.0, 10.0, 130.0, 10.0],
        [50.0, 20.0, 130.0, 10.0],
        [50.0, 30.0, 130.0, 30.0],
        [50.0, 30.0, 130.0, 10.0],
        [110.0, 40.0, 70.0, 10.0],
        [50.0, 50.0, 60.0, 10.0],
    ]);
}

/// Шаги по именам линий (`taffy::subgrid_name_steps`) раскладки `n` колонок по 1 px с именами
/// `names(i)`, подсетки на все колонки и вложенной в неё. Последний элемент стоит по имени
/// последней линии.
#[cfg(debug_assertions)]
fn name_steps(n: usize, template: &str, last: &str) -> u64 {
    let (mut t, body) = doc();
    let g = t.el(
        body,
        "div",
        &format!("display: grid; grid-template-columns: {template}"),
    );
    let sub = "display: grid; grid-column: 1 / -1; grid-template-columns: subgrid";
    let outer = t.el(g, "div", sub);
    let inner = t.el(outer, "div", sub);
    let item = t.el(
        inner,
        "div",
        &format!("height: 10px; grid-column: {last} / span 1"),
    );
    let before = taffy::subgrid_name_steps();
    let l = run(&t);
    let steps = taffy::subgrid_name_steps() - before;
    assert_eq!(bx(&l, item), rect(8.0 + (n - 1) as f32, 8.0, 1.0, 10.0));
    steps
}

/// Цена имён линий растёт как число их вхождений, а не как произведение имён на линии: от 1000
/// до 10000 линий — в 10 раз. Разные имена, одно имя, авто-повтор.
#[cfg(debug_assertions)]
#[test]
fn line_names_cost_is_linear() {
    let distinct = |n: usize| {
        let names: Vec<String> = (0..n).map(|i| format!("[l{i}] 1px")).collect();
        name_steps(n, &names.join(" "), &format!("l{}", n - 1))
    };
    let same = |n: usize| name_steps(n, &format!("repeat({n}, [a] 1px)"), &format!("a {n}"));
    let auto = |n: usize| {
        let template = format!("repeat(auto-fill, [a] 1px); width: {n}px");
        name_steps(n, &template, &format!("a {n}"))
    };
    for (kind, small, large) in [
        ("разные", distinct(1000), distinct(10000)),
        ("одинаковые", same(1000), same(10000)),
        ("авто-повтор", auto(1000), auto(10000)),
    ] {
        assert!(small >= 1000, "{kind}: счётчик не считает: {small}");
        assert!(large <= small * 11, "{kind}: {small} -> {large}");
    }
}
