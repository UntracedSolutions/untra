//! Полосы прокрутки и `scrollbar-gutter` во внутренних размерах (min-/max-content) контейнера
//! прокрутки: Blink `BlockLayoutAlgorithm::ComputeMinMaxSizes` (`sizes +=
//! BorderScrollbarPadding().InlineSum()`), `ComputeScrollbarsForNonAnonymous`,
//! `LayoutBox::ComputeScrollbarsInternal`. Ожидания — Chrome 157.0.8103.78 linux64 (полоса 15 px).

use super::*;

/// Обёртка с шириной по содержимому, в ней `pre` с прокруткой и строкой «abcdef» (60 px в
/// `Mono`): ширина рамки `pre` и обёртки, высота `pre`.
#[test]
fn scrollbar_space_in_intrinsic_width() {
    /// Стиль обёртки, стиль `pre`; ширина `pre`, ширина обёртки, высота `pre`.
    type Case = (&'static str, &'static str, f32, f32, f32);
    const GUTTER: &str = "overflow: auto; scrollbar-gutter: stable";
    #[rustfmt::skip]
    let cases: [Case; 12] = [
        ("display: flex; width: max-content", GUTTER, 75., 75., 20.),
        ("display: inline-flex", GUTTER, 75., 75., 20.),
        ("display: inline-flex; padding: 4px", "overflow: auto; scrollbar-gutter: stable; padding: 0 3px", 81., 89., 20.),
        ("display: block; float: left", GUTTER, 75., 75., 20.),
        ("display: block; position: absolute", GUTTER, 75., 75., 20.),
        ("display: inline-block", GUTTER, 75., 75., 20.),
        ("display: inline-grid", GUTTER, 75., 75., 20.),
        ("display: inline-flex", "overflow: scroll", 75., 75., 35.),
        ("display: inline-flex", "overflow: hidden; scrollbar-gutter: stable", 75., 75., 20.),
        ("display: inline-flex", "overflow: auto; scrollbar-gutter: stable both-edges", 90., 90., 20.),
        // Без полосы и без места под неё — по тексту.
        ("display: inline-flex", "overflow: auto", 60., 60., 20.),
        ("display: inline-flex", "overflow: auto; scrollbar-gutter: stable; scrollbar-width: none", 60., 60., 20.),
    ];
    for (i, (wrap, pre, pre_w, wrap_w, pre_h)) in cases.into_iter().enumerate() {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let w = t.el(body, "div", wrap);
        let p = t.el(w, "pre", &format!("display: block; margin: 0; white-space: pre; {pre}"));
        t.add_text(p, "abcdef");
        let l = run_mono(&t);
        let (rw, rp) = (bx(&l, w), bx(&l, p));
        assert_eq!(
            (rp.size.width, rw.size.width, rp.size.height),
            (px(pre_w), px(wrap_w), px(pre_h)),
            "случай {i}"
        );
    }
}

/// `pre` с блочным ребёнком (Taffy block, не строчный контекст): то же место под полосу.
#[test]
fn scrollbar_space_in_intrinsic_width_block_child() {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let w = t.el(body, "div", "display: inline-flex");
    let p = t.el(
        w,
        "pre",
        "display: block; margin: 0; overflow: auto; scrollbar-gutter: stable",
    );
    let c = t.el(p, "code", "display: block");
    t.add_text(c, "abcdef");
    let l = run_mono(&t);
    assert_eq!(
        (bx(&l, p).size.width, bx(&l, p).size.height),
        (px(75.0), px(20.0))
    );
}

/// Контейнер прокрутки — сам flex (bootstrap `.code-copy pre{display:flex; overflow:auto;
/// scrollbar-gutter:stable}`): Blink `FlexLayoutAlgorithm::ComputeMinMaxSizeOfRowContainer` и
/// колонка — `container_sizes += BorderScrollbarPadding().InlineSum()`.
#[test]
fn scrollbar_space_in_flex_container_intrinsic_width() {
    /// Стиль обёртки, стиль `pre`; ширина и высота `pre`, ширина обёртки.
    type Case = (&'static str, &'static str, f32, f32, f32);
    const GUTTER: &str = "overflow: auto; scrollbar-gutter: stable";
    #[rustfmt::skip]
    let cases: [Case; 10] = [
        ("display: inline-flex", GUTTER, 75., 20., 75.),
        ("display: flex; width: max-content", GUTTER, 75., 20., 75.),
        ("display: block; float: left", GUTTER, 75., 20., 75.),
        ("display: block; position: absolute", GUTTER, 75., 20., 75.),
        ("display: inline-flex; padding: 4px", "overflow: auto; scrollbar-gutter: stable; padding: 0 3px; border: 1px solid", 83., 22., 91.),
        ("display: inline-flex", "overflow: auto; scrollbar-gutter: stable; flex-direction: column", 75., 20., 75.),
        ("display: inline-flex", "overflow: scroll", 75., 35., 75.),
        ("display: inline-flex", "overflow: hidden; scrollbar-gutter: stable", 75., 20., 75.),
        ("display: inline-flex", "overflow: auto; scrollbar-gutter: stable both-edges", 90., 20., 90.),
        ("display: inline-flex", "overflow: auto", 60., 20., 60.),
    ];
    for (i, (wrap, pre, pre_w, pre_h, wrap_w)) in cases.into_iter().enumerate() {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let w = t.el(body, "div", wrap);
        let p = t.el(w, "pre", &format!("display: flex; margin: 0; white-space: pre; {pre}"));
        t.add_text(p, "abcdef");
        let l = run_mono(&t);
        let (rw, rp) = (bx(&l, w), bx(&l, p));
        assert_eq!(
            (rp.size.width, rp.size.height, rw.size.width),
            (px(pre_w), px(pre_h), px(wrap_w)),
            "случай {i}"
        );
    }
}
