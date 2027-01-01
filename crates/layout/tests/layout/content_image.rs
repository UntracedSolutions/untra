//! Изображения в `content` псевдоэлементов: на каждое — анонимный замещаемый бокс в детях бокса
//! псевдоэлемента (Blink `ImageContentData::CreateLayoutObject`), без размера — 0×0
//! (`LayoutImage::UpdateNaturalSizeIfNeeded`). Ожидания: WPT css/css-content/
//! pseudo-element-inline-box.html и css/CSS2/generated-content/before-after-images-001.xht —
//! совпадение с эталонной страницей; остальное — Chrome 157.0.8103.78 linux64
//! (`getBoundingClientRect`). Шрифт-заглушка: знак шириной в `font-size`, подъём 0,75 и спуск
//! 0,25 `font-size`, `line-height: normal` — `font-size`.

use super::forms::{parse, stable, user_agent};
use super::*;
use std::sync::Arc;
use untra_css::parse_stylesheet;
use untra_layout::{FontMetrics, TextMeasure};
use untra_style::{ComputedStyle, Origin, StyleSheet};

struct Mono;

fn font_size(style: &ComputedStyle) -> f32 {
    let size = untra_style::computed_text(style, PropertyId::from_name("font-size").unwrap(), None)
        .unwrap();
    size.strip_suffix("px").unwrap().parse().unwrap()
}

impl TextMeasure for Mono {
    fn width(&self, text: &str, style: &ComputedStyle) -> LayoutUnit {
        px(text.chars().count() as f32 * font_size(style))
    }
    fn metrics(&self, style: &ComputedStyle) -> FontMetrics {
        let s = font_size(style);
        FontMetrics {
            ascent: px(0.75 * s),
            descent: px(0.25 * s),
            line_spacing: px(s),
        }
    }
}

/// SVG 19×18 (`--clipboard-image` docs.rs).
const SVG: &str = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='19' height='18'/>";

/// Страница `body` (поле 0) с таблицами агента и `css`; `setup` — размеры изображений.
fn page(body: &str, css: &str, setup: impl FnOnce(&mut Tree)) -> (Tree, Layout) {
    let html = format!("<html><head></head><body>{body}</body></html>");
    let (mut t, _) = parse(&html);
    setup(&mut t);
    let css = format!("body {{ margin: 0 }} {css}");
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

fn b(t: &Tree, l: &Layout, name: &str) -> PhysicalRect {
    bx(l, id(t, name))
}

/// docs.rs: кнопка 34 px с `::before { content: url(svg 19×18) }` в строке 24px/30px. Строка
/// кнопки — изображение 18 по центру поля содержимого 32: базовая линия 1 + 7 + 18 = 26 (без
/// изображения — 1 + 32/2 = 17). Строка `h1`: подъём max(21, 26), спуск max(9, 34 − 26) —
/// высота 35 (Chrome: `h1` 35, кнопка на базовой линии 26), без изображения было бы 21 + 17 = 38.
#[test]
fn image_in_button_sets_baseline() {
    let css = format!(
        "h1 {{ font-size: 24px; line-height: 1.25; margin: 0 }} \
         button {{ font-size: 0; line-height: 0; height: 34px; border: 1px solid; padding: 0 }} \
         #b::before {{ content: url(\"{SVG}\") }}"
    );
    let (t, l) = page(
        "<h1 id=\"h\">Ab<button id=\"b\"></button></h1>",
        &css,
        |t| {
            t.images.insert(SVG, NaturalSize::fixed(19.0, 18.0));
        },
    );
    assert_eq!(b(&t, &l, "h").size.height, px(35.0));
    let button = b(&t, &l, "b");
    assert_eq!(button.offset.top, px(0.0));
    assert_eq!(button.size, PhysicalSize { width: px(21.0), height: px(34.0) });
}

/// То же через `var()` (docs.rs: `content: var(--clipboard-image)`).
#[test]
fn image_through_var() {
    let css = format!(
        ":root {{ --img: url(\"{SVG}\") }} \
         h1 {{ font-size: 24px; line-height: 1.25; margin: 0 }} \
         button {{ font-size: 0; line-height: 0; height: 34px; border: 1px solid; padding: 0 }} \
         #b::before {{ content: var(--img) }}"
    );
    let (t, l) = page(
        "<h1 id=\"h\">Ab<button id=\"b\"></button></h1>",
        &css,
        |t| {
            t.images.insert(SVG, NaturalSize::fixed(19.0, 18.0));
        },
    );
    assert_eq!(b(&t, &l, "h").size.height, px(35.0));
}

/// WPT css/css-content/pseudo-element-inline-box.html: изображение `::before` — под строчным
/// незамещаемым боксом псевдоэлемента (рамка 10 px вокруг картинки 100×100), как
/// `<span style="border: 10px solid blue"><img></span>` эталона.
#[test]
fn wpt_pseudo_element_inline_box() {
    const RECT: &str = "resources/rect.svg";
    let (t, l) = page(
        "<p id=\"p\">Should see a green image with a blue border</p><div id=\"d\"></div>",
        "div::before { border: 10px solid blue; content: url(resources/rect.svg); display: inline }",
        |t| {
            t.images.insert(RECT, NaturalSize::fixed(100.0, 100.0));
        },
    );
    let (rt, rl) = page(
        "<p id=\"p\">Should see a green image with a blue border</p>\
         <div id=\"d\"><span style=\"border: 10px solid blue\"><img id=\"i\" src=\"resources/rect.svg\"></span></div>",
        "",
        |t| {
            let img = id(t, "i");
            t.natural.insert(img, NaturalSize::fixed(100.0, 100.0));
        },
    );
    assert_eq!(b(&t, &l, "d"), b(&rt, &rl, "d"));
    assert_eq!(b(&t, &l, "d").size.height, b(&rt, &rl, "i").size.height + px(4.0));
}

/// WPT css/CSS2/generated-content/before-after-images-001.xht: незагруженное изображение
/// `::before` (0×0) строку не меняет — как страница без него.
#[test]
fn wpt_missing_image_before_text() {
    let div = "div { border: 1px solid green; margin: 5px }";
    let (t, l) = page(
        "<div id=\"d\">Inner</div>",
        &format!("div::before {{ content: url(missing-image.png) }} {div}"),
        |_| {},
    );
    let (rt, rl) = page("<div id=\"d\">Inner</div>", div, |_| {});
    assert_eq!(b(&t, &l, "d"), b(&rt, &rl, "d"));
}

/// Незагруженное изображение — бокс 0×0, но строка с ним не пустая: пустой `div` получает
/// высоту строки (Chrome: 19 при Arial 16px, без `::before` — 0).
#[test]
fn missing_image_makes_line() {
    let (t, l) = page(
        "<div id=\"m\"></div><div id=\"z\"></div>",
        "#m::before { content: url(missing-image.png) }",
        |_| {},
    );
    assert_eq!(b(&t, &l, "m").size.height, px(16.0));
    assert_eq!(b(&t, &l, "z").size.height, px(0.0));
}

/// Несколько элементов `content` — по ребёнку на каждый (`PseudoElement::AttachLayoutTree`):
/// 19×18, «x» и 10×40 в одной строке шириной 50. Высота — подъём картинки 40 и спуск шрифта 4
/// (Chrome: 44).
#[test]
fn image_text_image_children() {
    const TALL: &str = "tall.svg";
    let css = format!("#e {{ width: 50px }} #e::before {{ content: url(\"{SVG}\") \"x\" url(tall.svg) }}");
    let (t, l) = page("<div id=\"e\"></div>", &css, |t| {
        t.images.insert(SVG, NaturalSize::fixed(19.0, 18.0));
        t.images.insert(TALL, NaturalSize::fixed(10.0, 40.0));
    });
    assert_eq!(b(&t, &l, "e").size.height, px(44.0));
}

/// Картинка `content` псевдоэлемента при перекраске без раскладки: `currentcolor` градиента — по
/// свежему стилю, как у новой раскладки.
#[test]
fn repaint_takes_fresh_images() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block; color: red");
    let css = "div::before { content: linear-gradient(currentcolor, transparent); display: block; width: 20px; height: 20px }";
    let sheet = || vec![StyleSheet::new(Origin::Author, Arc::new(parse_stylesheet(css, &CTX)))];
    let media = Media { viewport_width: 800.0, viewport_height: 600.0, default_font_size: 16.0 };
    let viewport = Viewport { width: px(800.0), height: px(600.0) };
    let mut styles = Styles::new(sheet(), media);
    let l = layout(&t, &mut styles, viewport, &Mono);
    styles.baseline();
    t.nodes[div as usize].style = block("display: block; color: blue");
    styles.invalidate(div, untra_style::Change::Own);
    assert_eq!(styles.refresh(&t), untra_style::StyleDifference::Paint);
    let fresh = l.repaint(&t, &styles).expect("отрисовка без раскладки");
    let again = layout(&t, &mut Styles::new(sheet(), media), viewport, &Mono);
    let seen = |l: &Layout, fresh: Option<&untra_layout::Repaint>| -> Vec<untra_layout::Images> {
        let items = l.paint_screen(&t, &ScrollState::default(), fresh);
        items.into_iter().filter_map(|i| if let untra_layout::PaintItem::Images(p) = i { Some(p.images.clone()) } else { None }).collect()
    };
    let want = seen(&again, None);
    assert!(want.iter().any(|i| i.content.as_ref().is_some_and(|c| c.source.is_some())), "картинки нет");
    assert_eq!(seen(&l, Some(&fresh)), want);
    assert_ne!(seen(&l, None), want, "смены не видно");
}
