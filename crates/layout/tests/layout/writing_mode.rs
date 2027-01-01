//! Вертикальные режимы письма на страницах `data/writing-mode*.html`. Прямоугольники в
//! комментарии конца страницы сняты Chrome 157.0.8103.78 linux64 (tools/chrome):
//! `chrome --headless --hide-scrollbars --window-size=800,600 --dump-dom` (страницы `writing-mode-view*`,
//! `writing-mode-oof` — `--window-size=800,687`: окно headless на 87 px ниже, внутри 800×600) со скриптом,
//! выводящим `getBoundingClientRect` всех `[id]`; пересняты и сверены 05.12 (51 из 51
//! совпали). Полосы окна нулевые, потому что `--hide-scrollbars` (без флага у окна полоса 15 px,
//! ширина `html` 765 вместо 780); поэтому тесты не берут 15/11 px из `forms`. Числа не вычислены
//! нами. Тесты ниже страниц (`vertical_rl_overflow_goes_left`, `sideways_rl_in_vertical_rl_is_a_root`,
//! `pseudo_boxes_in_vertical_block`) — ожидания выведены из исходников Blink (ссылки в
//! комментариях), эталона Chrome для них нет.

use super::forms::check_with_bars;
use untra_layout::ScrollbarWidths;

/// Эталон снят в headless Chrome: полосы прокрутки окна нулевой ширины.
fn check_within(page: &str, error: f32) {
    check_with_bars(page, error, ScrollbarWidths::default());
}

#[test]
fn boxes_in_every_writing_mode() {
    check_within(include_str!("../data/writing-mode.html"), 0.0);
}

/// Секция `.up` (`up1`): `text-orientation: upright` — продвижение знака по строке
/// `lroundf(ascent) + lroundf(descent)` (`HarfBuzzGetGlyphVerticalAdvance` без `vmtx`), 19 px у
/// DejaVu Sans 16 px; 15 знаков при высоте 200 px — две колонки (w = 2 × 19 + 2 = 40).
#[test]
fn text_in_vertical_flow() {
    check_within(include_str!("../data/writing-mode-text.html"), 0.0);
}

/// `writing-mode` окна — от `body` (`PropagateStyleToViewport`), стиль раскладки `html` получает режим
/// окна (`LayoutStyleForElement`): `html` и `body` — параллельный поток, блочная ось окна справа
/// налево, оба прижаты вправо.
#[test]
fn window_mode_from_body() {
    check_within(include_str!("../data/writing-mode-view-body.html"), 0.0);
    check_within(include_str!("../data/writing-mode-view-body-lr.html"), 0.0);
}

/// Режим `html` переходит на `body` наследованием; при горизонтальном `body` окно горизонтальное, а
/// вертикальный `html` по значению при горизонтальном окне — корень режима только по своему значению.
#[test]
fn window_mode_from_html() {
    check_within(include_str!("../data/writing-mode-view-html.html"), 0.0);
    check_within(include_str!("../data/writing-mode-view-html-body-h.html"), 0.0);
}

/// Вынесенные боксы с содержащим блоком в другой системе осей: вставки физические, статические
/// позиции переводятся физически (`OutOfFlowLayoutPart`: `ConvertToPhysical`/`ConvertToLogical`).
#[test]
fn out_of_flow_across_writing_modes() {
    // 0.01: Chrome отдаёт 622.05, у LayoutUnit ближайшее 622.046875 (шаг 1/64).
    check_within(include_str!("../data/writing-mode-oof.html"), 0.01);
}

/// Оба края вставки заданы, проценты, `margin: auto` у вынесенных боксов в обоих направлениях
/// смены систем; `fixed` и `absolute` с `auto`-вставками в вертикальном окне. Какой край берётся,
/// решает система содержащего блока (Blink `ComputeInsetModifiedContainingBlock`).
#[test]
fn out_of_flow_insets_across_writing_modes() {
    check_within(include_str!("../data/writing-mode-oof-insets.html"), 0.0);
    check_within(include_str!("../data/writing-mode-view-fixed.html"), 0.0);
}

/// `::marker`/`::before`/`::after` внутри вертикального блока: раскладка не падает,
/// боксы хозяев получают ненулевые физические размеры.
#[test]
fn pseudo_boxes_in_vertical_block() {
    for mode in ["vertical-rl", "vertical-lr", "sideways-lr"] {
        let (mut t, body) = super::doc();
        let v = t.el(body, "div", "display: block");
        let li = t.el(v, "li", "display: list-item");
        t.add_text(li, "ab");
        let span = t.el(v, "span", "display: inline");
        t.add_text(span, "cd");
        let css = format!(
            "div {{ writing-mode: {mode}; height: 200px }} \
             li::marker {{ content: '*' }} \
             li::before, span::before {{ content: 'x' }} \
             li::after, span::after {{ content: 'y' }}"
        );
        let l = super::pseudo::run_css(&t, &css);
        let r = super::bx(&l, v);
        assert!(r.size.width.to_f32() > 0.0 && r.size.height.to_f32() > 0.0, "{mode}");
        assert!(super::bx(&l, li).size.width.to_f32() > 0.0, "{mode}");
    }
}

/// Колонки `vertical-rl`, вылезшие за блок, уходят влево (блочная ось смотрит влево) и
/// область прокрутки окна вправо не растят (Blink `ScrollableOverflowCalculator`: переполнение
/// в логических осях, затем `WritingModeConverter`).
#[test]
fn vertical_rl_overflow_goes_left() {
    let (mut t, body) = super::doc();
    let v = t.el(body, "div", "display: block; margin-left: 700px");
    for _ in 0..3 {
        t.el(v, "p", "display: block; width: 40px; height: 100px");
    }
    let css = "div { writing-mode: vertical-rl; width: 50px; height: 100px }";
    let l = super::pseudo::run_css(&t, css);
    assert_eq!(l.scroll_size(&t, 0).width.to_f32(), 800.0);
}

/// Корень режима определяет само значение `writing-mode`: `sideways-rl` в `vertical-rl` — корень
/// (новый контекст форматирования, поля потомков с его полями не схлопываются), как
/// `IsWritingModeRoot` (layout_box.h:797).
#[test]
fn sideways_rl_in_vertical_rl_is_a_root() {
    let (mut t, body) = super::doc();
    let p = t.el(body, "div", "display: block");
    let g = t.el(p, "div", "display: block");
    t.el(g, "div", "display: block; width: 40px; height: 30px; margin-right: 20px");
    let css = "div { writing-mode: vertical-rl } div div { writing-mode: sideways-rl }";
    let l = super::pseudo::run_css(&t, css);
    assert_eq!(super::bx(&l, g).size.width.to_f32(), 60.0);
}
