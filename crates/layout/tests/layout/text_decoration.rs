//! Линии `text-decoration` у отрезков текста: распространение от предков и определяющий бокс.
//! Ожидания — по коду Blink 157: `ComputedStyle::AppliedTextDecorations` (computed_style.cc:2205),
//! `StopPropagateTextDecorations` (style_adjuster.cc:387), `InlinePaintContext`
//! (inline_paint_context.cc:345). Знак шириной 10, подъём шрифта 16.

use super::pseudo::run_css;
use super::*;
use std::sync::Arc;
use untra_css::parse_stylesheet;
use untra_layout::{Color, Decoration, NoFontFaces, PaintItem};
use untra_style::{Change, Origin, StyleDifference, StyleSheet};

/// Текст отрезка и его линии: `u`/`o`/`l`, края и начало определяющего бокса от начала отрезка.
type Line = (String, f32, f32, f32);

fn lines(t: &Tree, css: &str) -> Vec<(String, Vec<Line>)> {
    let l = run_css(t, &format!("div {{ display: block }} {css}"));
    let line = |d: &Decoration| {
        let kinds = [(d.underline, 'u'), (d.overline, 'o'), (d.line_through, 'l')];
        let name = kinds.iter().filter(|k| k.0).map(|k| k.1).collect();
        (name, d.left.to_f32(), d.right.to_f32(), d.box_left.to_f32())
    };
    l.paint(t, &ScrollState::default())
        .into_iter()
        .filter_map(|i| match i {
            PaintItem::Text(t) => Some((t.text.to_owned(), t.decorations.iter().map(line).collect())),
            _ => None,
        })
        .collect()
}

fn line(kind: &str, left: f32, right: f32, box_left: f32) -> Line {
    (kind.into(), left, right, box_left)
}

/// `<body><div>ab<span>cd</span></div>`.
fn tree() -> Tree {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "");
    t.add_text(div, "ab");
    let span = t.el(div, "span", "");
    t.add_text(span, "cd");
    t
}

#[test]
fn no_lines_by_default() {
    assert_eq!(lines(&tree(), ""), [("ab".into(), vec![]), ("cd".into(), vec![])]);
}

#[test]
fn accumulate_from_ancestors() {
    let got = lines(&tree(), "div { text-decoration: underline } span { text-decoration: overline line-through }");
    // Запись блока отсчитывается от начала строки, запись строчного — от его фрагмента.
    let block = line("u", 0.0, 20.0, -20.0);
    assert_eq!(got[0], ("ab".into(), vec![line("u", 0.0, 20.0, 0.0)]));
    assert_eq!(got[1], ("cd".into(), vec![block, line("ol", 0.0, 20.0, 0.0)]));
}

#[test]
fn inline_box_content_edge() {
    // Левый край определяющего бокса — после рамки и поля.
    let got = lines(&tree(), "span { text-decoration: underline; padding-left: 7px; border-left: 3px solid }");
    assert!(got[0].1.is_empty());
    assert_eq!(got[1].1, [line("u", 0.0, 20.0, 0.0)]);
}

#[test]
fn propagation_stops() {
    for stop in ["display: inline-block", "float: left", "position: absolute"] {
        let got = lines(&tree(), &format!("div {{ text-decoration: underline }} span {{ {stop} }}"));
        let cd = got.iter().find(|l| l.0 == "cd").unwrap();
        assert!(cd.1.is_empty(), "{stop}");
        // Собственная линия такого бокса остаётся.
        let own = format!("div {{ text-decoration: underline }} span {{ {stop}; text-decoration: overline }}");
        let got = lines(&tree(), &own);
        let cd = got.iter().find(|l| l.0 == "cd").unwrap();
        assert_eq!(cd.1, [line("o", 0.0, 20.0, 0.0)], "{stop}");
    }
    // Относительное положение распространение не обрывает.
    let got = lines(&tree(), "div { text-decoration: underline } span { position: relative }");
    assert_eq!(got[1].1.len(), 1);
}

#[test]
fn block_child_of_decorated_block() {
    let got = lines(&tree(), "div { text-decoration: underline } span { display: block }");
    // У вложенного блока линию определяет он сам: отсчёт — от начала его строки.
    assert_eq!(got[1], ("cd".into(), vec![line("u", 0.0, 20.0, 0.0)]));
}

/// Бокс верхнего слоя — ребёнок окна: линии предков по дереву в него не входят, свои — остаются.
#[test]
fn top_layer_stops_propagation() {
    let (mut t, body) = doc();
    let up = t.el(body, "div", "text-decoration: underline");
    t.add_text(up, "ab");
    let top = t.el(up, "dialog", "display: block; text-decoration: overline");
    t.add_text(top, "cd");
    let popover = t.el(top, "p", "display: inline");
    t.add_text(popover, "ef");
    t.top = vec![top, popover];
    let got = lines(&t, "");
    assert_eq!(got, [
        ("ab".into(), vec![line("u", 0.0, 20.0, 0.0)]),
        ("cd".into(), vec![line("o", 0.0, 20.0, 0.0)]),
        ("ef".into(), vec![]),
    ]);
}

/// Строчный предок в блоке внутри него не открыт: линию там определяет блок.
#[test]
fn block_in_decorated_inline() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "");
    let span = t.el(div, "span", "");
    t.add_text(span, "ab");
    let p = t.el(span, "p", "");
    t.add_text(p, "cd");
    let em = t.el(p, "em", "");
    t.add_text(em, "ef");
    let got = lines(&t, "span { text-decoration: underline; padding-left: 7px } p { display: block; margin: 0 }");
    assert_eq!(got, [
        ("ab".into(), vec![line("u", 0.0, 20.0, 0.0)]),
        ("cd".into(), vec![line("u", 0.0, 20.0, 0.0)]),
        ("ef".into(), vec![line("u", 0.0, 20.0, -20.0)]),
    ]);
}

/// Готовая раскладка `<div><span>ab</span></div>`, перекрашенная после смены стиля `div`, против
/// новой раскладки: `None` — перекрасить нельзя. `top` — `div` в верхнем слое, внутри предка с линией.
fn repainted(css: &str, from: &str, to: &str, top: bool) -> Option<()> {
    let (mut t, mut up) = doc();
    if top {
        up = t.el(up, "p", "display: block; text-decoration: line-through");
    }
    let div = t.el(up, "div", from);
    if top {
        t.top = vec![div];
    }
    let span = t.el(div, "span", "");
    t.add_text(span, "ab");
    let sheet = |css: &str| StyleSheet::new(Origin::Author, Arc::new(parse_stylesheet(css, &CTX)));
    let media = Media { viewport_width: 800.0, viewport_height: 600.0, default_font_size: 16.0 };
    let viewport = Viewport { width: px(800.0), height: px(600.0) };
    let new = || Styles::new(vec![sheet(&format!("div {{ display: block }} {css}"))], media);
    let mut styles = new();
    let l = layout(&t, &mut styles, viewport, &Mono);
    styles.baseline();
    t.nodes[div as usize].style = block(to);
    styles.invalidate(div, Change::Own);
    assert_eq!(styles.refresh(&t), StyleDifference::Paint, "{from} -> {to}");
    let fresh = l.repaint(&t, &styles)?;
    let seen = |items: Vec<PaintItem<'_>>| -> Vec<(bool, bool, Color)> {
        let texts = items.into_iter().filter_map(|i| if let PaintItem::Text(t) = i { Some(t) } else { None });
        texts.flat_map(|t| t.decorations.iter().map(|d| (d.underline, d.overline, d.color)).collect::<Vec<_>>()).collect()
    };
    let state = ScrollState::default();
    let again = layout(&t, &mut new(), viewport, &Mono);
    let want = seen(again.paint_screen(&t, &state, None));
    assert_eq!(seen(l.paint_screen(&t, &state, Some(&fresh))), want, "{from} -> {to}");
    assert_ne!(seen(l.paint_screen(&t, &state, None)), want, "{from} -> {to}: смены не видно");
    Some(())
}

#[test]
fn repaint_recolors_lines() {
    let same = |from, to| {
        assert!(repainted("", from, to, false).is_some(), "{from} -> {to}");
        assert!(repainted("div::backdrop { display: block; position: fixed }", from, to, true).is_some(), "{from} -> {to}");
    };
    same("text-decoration: underline; color: red", "text-decoration: underline; color: blue");
    same("text-decoration: underline red", "text-decoration: underline blue");
    // Другой набор и вид линий и новая линия готовой раскладке не по силам.
    for (from, to) in [
        ("", "text-decoration: underline"),
        ("text-decoration: underline", ""),
        ("text-decoration: underline", "text-decoration: overline"),
        ("text-decoration: underline", "text-decoration: underline wavy"),
        ("text-decoration: underline", "text-decoration: underline; text-decoration-skip-ink: none"),
    ] {
        assert!(repainted("", from, to, false).is_none(), "{from} -> {to}");
    }
    // Линию псевдоэлемента раскладка по элементу не узнаёт.
    let css = "div::before { content: 'x'; text-decoration: underline }";
    assert!(repainted(css, "color: red", "color: blue", false).is_none());
}

/// Верх и низ слоя под перспективой с отрезком текста и линиями `css`.
fn layer(css: &str) -> (f64, f64) {
    let (mut t, body) = doc();
    let style = "display: block; width: 80px; height: 30px; font: 20px 'DejaVu Sans'";
    let div = t.el(body, "div", &format!("{style}; transform: perspective(300px) rotateY(20deg); {css}"));
    t.add_text(div, "Hpg");
    let fonts = super::text_cost::gfx_text();
    let text = fonts.with_selector(&NoFontFaces);
    let mut styles = Styles::new(
        vec![],
        Media { viewport_width: 800.0, viewport_height: 600.0, default_font_size: 16.0 },
    );
    let l = layout(&t, &mut styles, Viewport { width: px(800.0), height: px(600.0) }, &text);
    l.paint_screen_with(&t, &ScrollState::default(), None, Some((&text, 1.0)))
        .iter()
        .find_map(|i| match i {
            PaintItem::TransformBegin { surface: Some(s), .. } => {
                Some((f64::from(s.rect.y), f64::from(s.rect.y) + f64::from(s.rect.height)))
            }
            _ => None,
        })
        .expect("поверхность")
}

/// Далёкая линия и слой. Рамки линий отрезка складываются, сумма режется пределами `LayoutUnit`
/// (`ComputeAppliedDecorationOverflow`, ink_overflow.cc:666), отступ в px — пределами длины CSS (-33554430,
/// css_primitive_value.cc:53), процент не режется.
#[test]
fn far_lines_and_the_layer() {
    const EDGE: f64 = 33_554_432.0;
    let bare = layer("");
    let at = |lines: &str, offset: &str| layer(&format!("text-decoration: {lines}; text-underline-offset: {offset}"));
    // Вниз зажатый отступ — от базовой линии и потому за пределом; проценты за ним в обе стороны.
    for offset in ["1e9px", "1e10%", "-1e10%"] {
        assert_eq!(at("underline", offset), bare, "{offset}");
    }
    // Вверх зажатый отступ — ещё в пределах.
    let (top, bottom) = at("underline", "-1e9px");
    assert!((top + EDGE).abs() < 100.0 && bottom >= bare.1, "{top}..{bottom}");
    // Вместе с близкой линией далёкая тянет область до предела.
    for offset in ["1e9px", "1e10%"] {
        let (top, bottom) = at("underline overline", offset);
        assert!((bare.0 - top).abs() < 10.0 && (bottom - EDGE).abs() < 100.0, "{offset}: {top}..{bottom}");
    }
}
