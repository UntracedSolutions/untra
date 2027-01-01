//! Процентная ширина замещаемых в контейнере с шириной по содержимому. Ожидания — по Blink
//! `ComputeMinAndMaxContentContributionForReplaced` (`length_utils.cc`): при проценте в `width` или
//! `max-width` min-content — `min-width` (без него — рамка с отступами), max-content —
//! собственная ширина; контейнер — min(max-content, max(min-content, доступная)). При раскладке
//! процент — от готовой ширины контейнера, высота — по соотношению.

use super::*;

/// Место шириной `avail`, в нём блок `fit-content` с блочным `img`; боксы блока и `img`.
fn fit(avail: f32, css: &str, natural: NaturalSize) -> (PhysicalSize, PhysicalSize) {
    let (mut t, body) = doc();
    let outer = t.el(
        body,
        "div",
        &format!("display: inline-block; width: {avail}px"),
    );
    let block = t.el(outer, "div", "display: block; width: fit-content");
    let img = t.el(block, "img", &format!("display: block; {css}"));
    t.natural.insert(img, natural);
    let l = run(&t);
    (bx(&l, block).size, bx(&l, img).size)
}

#[test]
fn percent_width_shrinks_to_available() {
    let css = "width: 80%; min-width: 150px";
    // max(150, min(200, 2539)) = 200; 80% — 160.
    let (block, img) = fit(200.0, css, NaturalSize::fixed(2539.0, 2539.0));
    assert_eq!(block, size(200.0, 160.0));
    assert_eq!(img, size(160.0, 160.0));
    // Места меньше `min-width`: блок — 150; 80% — 120, но не меньше 150.
    let (block, img) = fit(100.0, css, NaturalSize::fixed(2539.0, 2539.0));
    assert_eq!(block, size(150.0, 150.0));
    assert_eq!(img, size(150.0, 150.0));
    // Собственная меньше места: блок — 160; 80% — 128, но не меньше 150.
    let (block, img) = fit(200.0, css, NaturalSize::fixed(160.0, 160.0));
    assert_eq!(block, size(160.0, 150.0));
    assert_eq!(img, size(150.0, 150.0));
}

#[test]
fn percent_max_width_shrinks_to_available() {
    // min(200, 400) = 200; `max-width` — 100.
    let (block, img) = fit(200.0, "max-width: 50%", NaturalSize::fixed(400.0, 200.0));
    assert_eq!(block, size(200.0, 50.0));
    assert_eq!(img, size(100.0, 50.0));
    // Собственная меньше места: блок — по ней.
    let (block, img) = fit(200.0, "max-width: 50%", NaturalSize::fixed(80.0, 40.0));
    assert_eq!(block, size(80.0, 20.0));
    assert_eq!(img, size(40.0, 20.0));
}

/// Рамка с отступами по ширине — 30, поля — 20.
#[test]
fn percent_width_with_edges_and_box_sizing() {
    let edges = "width: 50%; min-width: 20px; padding: 10px; border: 5px solid; margin: 0 10px";
    let natural = NaturalSize::fixed(1000.0, 500.0);
    // max(20 + 30, min(200 − 20, 1030)) + 20 = 200; содержимое — 100×50.
    let (block, img) = fit(200.0, edges, natural);
    assert_eq!(block.width, px(200.0));
    assert_eq!(img, size(130.0, 80.0));
    // max(50, min(40 − 20, 1030)) + 20 = 70; содержимое — 35×17,5.
    let (block, img) = fit(40.0, edges, natural);
    assert_eq!(block.width, px(70.0));
    assert_eq!(img, size(65.0, 47.5));
    // `border-box`: наименьшая — max(20, 30) = 30, блок — 50; 50% — 25, но не меньше 30.
    let (block, img) = fit(40.0, &format!("{edges}; box-sizing: border-box"), natural);
    assert_eq!(block.width, px(50.0));
    assert_eq!(img, size(30.0, 30.0));
}

/// `justify-items: center` — ширина элемента `fit-content` в дорожке 200: max(150 + 24,
/// min(200, 2539 + 24)) = 200. `img` — 80% от 176 = 140,8, но не меньше 150; строчный — так же
/// (`LineBreaker::ComputeMinMaxContentSizeForBlockChild` берёт тот же вклад).
#[test]
fn percent_width_in_centered_grid_items() {
    let (mut t, body) = doc();
    let grid = t.el(
        body,
        "div",
        "display: grid; width: 600px; grid-template-columns: repeat(3, 1fr); justify-items: center",
    );
    let items = ["block", "inline", "block"].map(|display| {
        let cell = t.el(grid, "div", "display: block; padding: 12px");
        let css = format!("display: {display}; width: 80%; min-width: 150px");
        let img = t.el(cell, "img", &css);
        t.natural.insert(img, NaturalSize::fixed(2539.0, 2539.0));
        (cell, img)
    });
    let l = run(&t);
    for (i, (cell, img)) in items.into_iter().enumerate() {
        let (cell, img) = (bx(&l, cell), bx(&l, img));
        let x = 8.0 + 200.0 * i as f32;
        assert_eq!((cell.offset.left, cell.size.width), (px(x), px(200.0)));
        assert_eq!(img.offset.left, px(x + 12.0));
        assert_eq!(img.size, size(150.0, 150.0));
    }
}

/// Прочие замещаемые с `width: 100%` в `inline-block` по содержимому.
#[test]
fn percent_width_of_other_replaced() {
    // Как `svg` с одним `viewBox`: только соотношение.
    let ratio = NaturalSize {
        ratio: Some(2.0),
        ..NaturalSize::NONE
    };
    let cases = [
        // min(200, 300); высота по соотношению 2:1.
        ("canvas", None, 200.0, size(200.0, 100.0)),
        // Соотношения нет — высота по умолчанию.
        ("video", None, 200.0, size(200.0, 150.0)),
        ("img", Some(ratio), 200.0, size(200.0, 100.0)),
        // `StretchFit` без определённого места: у процента — ширина по умолчанию 300, не 500.
        ("img", Some(ratio), 500.0, size(300.0, 150.0)),
    ];
    for (tag, natural, avail, want) in cases {
        let (mut t, body) = doc();
        let outer = t.el(body, "div", &format!("display: block; width: {avail}px"));
        let wrap = t.el(outer, "div", "display: inline-block");
        let el = t.el(wrap, tag, "display: block; width: 100%");
        if let Some(n) = natural {
            t.natural.insert(el, n);
        }
        let l = run(&t);
        assert_eq!(bx(&l, wrap).size, want, "{tag} в {avail}");
        assert_eq!(bx(&l, el).size, want, "{tag} в {avail}");
    }
}

/// Ширина контейнера известна — процент от неё, вклад не участвует.
#[test]
fn percent_width_with_known_basis() {
    let (mut t, body) = doc();
    let block = t.el(body, "div", "display: block; width: 300px");
    let width = t.el(block, "img", "display: block; width: 80%; min-width: 150px");
    let max = t.el(block, "img", "display: block; max-width: 50%");
    for img in [width, max] {
        t.natural.insert(img, NaturalSize::fixed(1000.0, 500.0));
    }
    let l = run(&t);
    assert_eq!(bx(&l, width).size, size(240.0, 120.0));
    assert_eq!(bx(&l, max).size, size(150.0, 75.0));
}

/// Строчный `img` — тот же вклад (`LineBreaker::ComputeMinMaxContentSizeForBlockChild`): блок —
/// max(150, min(200, 2539)) = 200, 80% — 160.
#[test]
fn percent_width_of_inline_image() {
    let (mut t, body) = doc();
    let outer = t.el(body, "div", "display: block; width: 200px");
    let block = t.el(outer, "div", "display: block; width: fit-content");
    let img = t.el(
        block,
        "img",
        "display: inline; width: 80%; min-width: 150px",
    );
    t.natural.insert(img, NaturalSize::fixed(2539.0, 2539.0));
    let l = run(&t);
    assert_eq!(bx(&l, block).size.width, px(200.0));
    assert_eq!(bx(&l, img).size, size(160.0, 160.0));
}

/// `svg` с одним `viewBox` и `width: auto`: при расчёте вклада доступная ширина не определена,
/// `StretchFit` (`ComputeReplacedSizeInternal`) даёт рамку с отступами, `min-width` её поднимает.
/// При раскладке бокс занимает готовую ширину контейнера, высота — по соотношению 2:1.
#[test]
fn auto_width_of_ratio_only_in_fit_content() {
    let cases = [
        ("", 0.0, size(0.0, 0.0)),
        ("padding: 10px", 20.0, size(20.0, 20.0)),
        ("min-width: 50px", 50.0, size(50.0, 25.0)),
        // Высота известна — ширина по соотношению.
        ("height: 40px", 80.0, size(80.0, 40.0)),
    ];
    for outer in [
        "display: block; width: fit-content",
        "display: inline-block",
    ] {
        for (css, width, want) in cases {
            let (mut t, body) = doc();
            let place = t.el(body, "div", "display: block; width: 500px");
            let block = t.el(place, "div", outer);
            let svg = t.el(block, "svg", &format!("display: block; {css}"));
            let ratio = NaturalSize {
                ratio: Some(2.0),
                ..NaturalSize::NONE
            };
            t.natural.insert(svg, ratio);
            let l = run(&t);
            assert_eq!(bx(&l, block).size.width, px(width), "{outer}; {css}");
            assert_eq!(bx(&l, svg).size, want, "{outer}; {css}");
        }
    }
}

/// Ширина контейнера известна — бокс с одним соотношением занимает её целиком.
#[test]
fn auto_width_of_ratio_only_with_known_width() {
    let (mut t, body) = doc();
    let block = t.el(body, "div", "display: block; width: 300px");
    let svg = t.el(block, "svg", "display: block");
    let ratio = NaturalSize {
        ratio: Some(2.0),
        ..NaturalSize::NONE
    };
    t.natural.insert(svg, ratio);
    let l = run(&t);
    assert_eq!(bx(&l, svg).size, size(300.0, 150.0));
}
