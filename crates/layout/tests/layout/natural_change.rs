//! Смена собственного размера изображения без перераскладки (Blink
//! `LayoutImage::NeedsLayoutOnNaturalSizeChange`, layout_image.cc:224): `Layout::sized_without_natural`
//! истинно только у боксов фиксированного размера вне flex и grid в горизонтальном письме, и у них
//! раскладка с другим собственным размером та же.

use super::*;

/// Раскладка документа с `img` стиля `css` в родителе стиля `parent` при собственном размере
/// `natural`; признак и рамки всех элементов.
fn img(parent: &str, css: &str, natural: NaturalSize) -> (bool, Vec<Option<PhysicalRect>>) {
    let (mut t, body) = doc();
    let p = t.el(body, "div", parent);
    t.add_text(p, "до");
    let i = t.el(p, "img", css);
    t.natural.insert(i, natural);
    t.add_text(p, "после");
    t.el(body, "div", "display: block; height: 10px");
    let l = run(&t);
    let rects = (0..t.nodes.len() as u32).map(|e| l.border_box(e)).collect();
    (l.sized_without_natural(i), rects)
}

fn check(parent: &str, css: &str, free: bool) {
    let (a, before) = img(parent, css, NaturalSize::fixed(0.0, 0.0));
    let (b, after) = img(parent, css, NaturalSize::fixed(200.0, 100.0));
    assert_eq!((a, b), (free, free), "{parent} / {css}");
    if free {
        assert_eq!(before, after, "{parent} / {css}");
    }
}

#[test]
fn fixed_size_ignores_natural_size() {
    let block = "display: block";
    check(block, "display: inline; width: 50px; height: 40px", true);
    check(block, "display: block; width: 50px; height: 40px; padding: 3px; box-sizing: border-box", true);
    check(block, "display: inline; width: 50px; height: 40px; min-width: 10px; max-width: 30px", true);
    check("display: block; float: left", "display: inline; width: 50px; height: 40px", true);
    check(block, "display: inline-block; width: calc(10px + 2em); height: 40px", true);
}

#[test]
fn natural_size_matters_otherwise() {
    let block = "display: block";
    check(block, "display: inline", false);
    check(block, "display: inline; width: 50px", false);
    check(block, "display: inline; width: 50%; height: 40px", false);
    check(block, "display: inline; width: 50px; height: 40px; min-width: 10%", false);
    check(block, "display: inline; width: 50px; height: 40px; max-width: 100%", false);
    check("display: flex", "width: 50px; height: 40px", false);
    check("display: grid", "width: 50px; height: 40px", false);
    check(block, "display: inline; width: 50px; height: 40px; writing-mode: vertical-rl", false);
    check(block, "display: none; width: 50px; height: 40px", false);
}
