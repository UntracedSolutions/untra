//! Место полос темы у каждой оси своё. Ожидания выведены из кода Blink 157 для полосы 15 px;
//! съёмки Chrome ещё нет.

use super::*;

/// Место ребёнка от контейнера; `clientLeft`/`Top`/`Width`/`Height` контейнера.
type Place = ((f32, f32, f32, f32), (f32, f32, f32, f32));

fn place(tag: &'static str, css: &str, child: &str) -> Place {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let e = t.el(body, tag, &format!("display: block; margin: 0; padding: 0; {css}"));
    let c = t.el(e, "div", &format!("display: block; {child}"));
    let l = run(&t);
    let (r, s) = (bx(&l, e), bx(&l, c));
    let (at, size) = (l.client_position(e), l.client_size(&t, e));
    let f = LayoutUnit::to_f32;
    (
        (
            f(s.offset.left - r.offset.left),
            f(s.offset.top - r.offset.top),
            f(s.size.width),
            f(s.size.height),
        ),
        (f(at.left), f(at.top), f(size.width), f(size.height)),
    )
}

/// Место полосы вычитается до деления на колонки один раз: (300 − 15 − 15) / 2
/// (`BorderScrollbarPadding`, column_layout_algorithm.cc:327; `ResolveUsedColumnInlineSize`,
/// length_utils.cc:1323). При `rtl` полоса слева (computed_style.h:2364), первая колонка справа.
#[test]
fn columns_take_the_bar_once() {
    let css = "columns: 2; column-gap: 15px; width: 300px; height: 60px; overflow-y: scroll";
    let ltr = place("div", css, "height: 20px");
    assert_eq!(ltr, ((0.0, 0.0, 135.0, 20.0), (0.0, 0.0, 285.0, 60.0)));
    let rtl = place("div", &format!("{css}; direction: rtl"), "height: 20px");
    assert_eq!(rtl, ((165.0, 0.0, 135.0, 20.0), (15.0, 0.0, 285.0, 60.0)));
}

/// Полосы `fieldset` — у анонимного содержимого (layout_fieldset.cc:193): ребёнок уже на 15, а
/// `client*` их не вычитают (`RespectsCSSOverflow`, layout_fieldset.h:61; element.cc:2536). При `rtl`
/// полоса слева.
#[test]
fn fieldset_client_ignores_bars() {
    let css = "width: 100px; height: 60px; border: 2px solid; overflow: scroll";
    let ltr = place("fieldset", css, "height: 100%");
    assert_eq!(ltr, ((2.0, 2.0, 85.0, 45.0), (2.0, 2.0, 100.0, 60.0)));
    let rtl = place("fieldset", &format!("{css}; direction: rtl"), "height: 100%");
    assert_eq!(rtl, ((17.0, 2.0, 85.0, 45.0), (2.0, 2.0, 100.0, 60.0)));
}

/// `scrollbar-gutter` в вертикальном письме — у горизонтальной полосы (`HasScrollbarGutters`,
/// layout_box.cc:1477), снизу и, с `both-edges`, сверху (layout_box.cc:1543).
#[test]
fn vertical_gutter_is_horizontal_bar() {
    let css = "width: 100px; height: 60px; writing-mode: vertical-rl; overflow: auto";
    let both = place("div", &format!("{css}; scrollbar-gutter: stable both-edges"), "block-size: 10px");
    assert_eq!(both, ((90.0, 15.0, 10.0, 30.0), (0.0, 15.0, 100.0, 30.0)));
    let one = place("div", &format!("{css}; scrollbar-gutter: stable"), "block-size: 10px");
    assert_eq!(one, ((90.0, 0.0, 10.0, 45.0), (0.0, 0.0, 100.0, 45.0)));
}
