//! Текст полей-листов (`input`, `select`-меню) в командах отрисовки: значение, подсказка
//! стилем `::placeholder`, точки пароля, надпись выбранного пункта. Blink: текст редактора
//! (`TextControlInnerEditorElement`) от начала поля отступа на базовой линии поля
//! (`HandleTextControlPlaceholder`, block_layout_algorithm.cc:4045), пароль — U+2022
//! (`-webkit-text-security: disc`, html.css:720, layout_text.cc:892), надпись меню —
//! `MenuListSelectType::UpdateTextStyleInternal` (select_type.cc:1034). Ширина знака — 10 px,
//! подъём 16 px.

use super::*;
use untra_layout::{Control, FieldState, PaintItem, control_by_element, control_with};

/// Отрезки текста элемента `el`: текст, x, базовая линия, ширина, цвет.
fn field_runs(l: &Layout, t: &Tree, el: u32) -> Vec<(String, f32, f32, f32, String)> {
    l.paint(t, &ScrollState::default())
        .iter()
        .filter_map(|i| match i {
            PaintItem::Text(x) if x.node == untra_layout::Child::Element(el) => Some((
                x.text.to_string(),
                x.x.to_f32(),
                x.baseline.to_f32(),
                x.width.to_f32(),
                format!("{:?}", x.color),
            )),
            _ => None,
        })
        .collect()
}

const FIELD: &str = "display: inline-block; width: 100px; border: 1px solid; padding: 1px 2px";

#[test]
fn input_value_and_password_paint_from_content_edge() {
    let (mut t, body) = doc();
    let d = t.el(body, "div", "display: block");
    let text = t.el(d, "input", FIELD);
    t.attr(text, "value", "ab");
    let pass = t.el(d, "input", FIELD);
    t.attr(pass, "type", "PassWord");
    t.attr(pass, "value", "abc");
    let empty = t.el(d, "input", FIELD);
    let l = super::pseudo::run_css(&t, "");
    for (el, s, w) in [(text, "ab", 20.0), (pass, "\u{2022}\u{2022}\u{2022}", 30.0)] {
        let b = bx(&l, el);
        let runs = field_runs(&l, &t, el);
        assert_eq!(runs.len(), 1, "{el}");
        let (got, x, baseline, width, _) = &runs[0];
        assert_eq!(got, s);
        // Начало поля отступа: рамка 1 + отступ 2; базовая линия — подъём от верха содержимого.
        assert_eq!(*x, b.offset.left.to_f32() + 3.0);
        assert_eq!(*baseline, b.offset.top.to_f32() + 2.0 + 16.0);
        assert_eq!(*width, w);
    }
    // Пустое поле без подсказки текста не рисует.
    assert!(field_runs(&l, &t, empty).is_empty());
}

#[test]
fn placeholder_uses_placeholder_style() {
    let (mut t, body) = doc();
    let d = t.el(body, "div", "display: block; color: rgb(0, 0, 0)");
    let std = t.el(d, "input", FIELD);
    t.attr(std, "placeholder", "h\ni");
    t.attr(std, "class", "std");
    let webkit = t.el(d, "input", FIELD);
    t.attr(webkit, "placeholder", "hi");
    t.attr(webkit, "class", "webkit");
    let filled = t.el(d, "input", FIELD);
    t.attr(filled, "placeholder", "hi");
    t.attr(filled, "value", "v");
    t.attr(filled, "class", "std");
    let area = t.el(d, "textarea", "display: inline-block");
    t.attr(area, "placeholder", "hint");
    t.attr(area, "class", "std");
    let l = super::pseudo::run_css(
        &t,
        ".std::placeholder { color: rgb(1, 2, 3) } \
         .webkit::-webkit-input-placeholder { color: rgb(4, 5, 6) }",
    );
    let color = |el| {
        let runs = field_runs(&l, &t, el);
        assert_eq!(runs.len(), 1, "{el}");
        (runs[0].0.clone(), runs[0].4.clone())
    };
    let black = color(filled).1;
    // Подсказка `input` без переводов строк.
    let (s, c) = color(std);
    assert_eq!(s, "hi");
    assert_ne!(c, black);
    let (s, c2) = color(webkit);
    assert_eq!(s, "hi");
    assert_ne!(c2, black);
    assert_ne!(c2, c);
    // Значение — цветом поля.
    assert_eq!(color(filled).0, "v");
    let (s, c3) = color(area);
    assert_eq!(s, "hint");
    assert_eq!(c3, c);
}

#[test]
fn live_state_overrides_attributes() {
    let (mut t, body) = doc();
    let input = t.el(body, "input", "");
    t.attr(input, "value", "attr");
    t.attr(input, "placeholder", "hint");
    let text = |c: Option<Control>| match c {
        Some(Control::Text { text, placeholder, .. }) => (text, placeholder),
        c => panic!("{c:?}"),
    };
    assert_eq!(text(control_by_element(&t, input)), ("attr".into(), false));
    assert_eq!(text(control_with(&t, input, FieldState::Value("typed"))), ("typed".into(), false));
    assert_eq!(text(control_with(&t, input, FieldState::Value(""))), ("hint".into(), true));

    let select = t.el(body, "select", "");
    let a = t.el(select, "option", "");
    t.add_text(a, "  a ");
    let group = t.el(select, "optgroup", "");
    let b = t.el(group, "option", "");
    t.add_text(b, "b");
    t.attr(b, "selected", "");
    let label = |c: Option<Control>| match c {
        Some(Control::Menu { label, .. }) => label,
        c => panic!("{c:?}"),
    };
    assert_eq!(label(control_by_element(&t, select)), "b");
    assert_eq!(label(control_with(&t, select, FieldState::Selected(&[a]))), "a");
    assert_eq!(label(control_with(&t, select, FieldState::Selected(&[]))), "");
    t.attr(select, "multiple", "");
    t.attr(select, "size", "1");
    assert_eq!(label(control_with(&t, select, FieldState::Selected(&[a, b]))), "2 selected");
}

/// Отсечение, открытое у отрезка текста элемента `el`: элемент и прямоугольник.
fn clip_at_text(l: &Layout, t: &Tree, el: u32) -> Option<(u32, PhysicalRect)> {
    clip_at(l, t, untra_layout::Child::Element(el))
}

/// Отсечение, открытое у первого отрезка текста узла `node`.
fn clip_at(l: &Layout, t: &Tree, node: untra_layout::Child) -> Option<(u32, PhysicalRect)> {
    let mut open = Vec::new();
    for i in l.paint(t, &ScrollState::default()) {
        match i {
            PaintItem::ClipBegin(c) => open.push((c.el, c.rect)),
            PaintItem::ClipEnd => {
                open.pop();
            }
            PaintItem::Text(x) if x.node == node => {
                return open.last().copied();
            }
            _ => {}
        }
    }
    panic!("нет текста у {node:?}")
}

/// Длинная надпись меню режется полем содержимого `select` (html.css
/// `select:not(:-internal-list-box) { overflow: clip; overflow-clip-margin: content-box }`,
/// `LayoutBox::OverflowClipRect`; ср. Blink `PaintLayerClipperTest.ControlClipSelect`), значение
/// `input` — полем отступа (`overflow: clip; overflow-clip-margin: 0px`).
#[test]
fn field_text_clips_by_ua_overflow_clip_margin() {
    let (mut t, body) = doc();
    let style = "width: 100px; padding: 2px 20px 3px 5px; border: 1px solid";
    let select = t.el(body, "select", style);
    let o = t.el(select, "option", "");
    t.add_text(o, "abcdefghijklmnop");
    let input = t.el(body, "input", style);
    t.attr(input, "value", "abcdefghijklmnop");
    let l = super::pseudo::run_ua(&t, "");
    for (el, content) in [(select, true), (input, false)] {
        let b = bx(&l, el);
        let (inset_l, inset_r, inset_t, inset_b) = if content {
            (6.0, 21.0, 3.0, 4.0)
        } else {
            (1.0, 1.0, 1.0, 1.0)
        };
        let want = PhysicalRect {
            offset: PhysicalOffset {
                left: b.offset.left + px(inset_l),
                top: b.offset.top + px(inset_t),
            },
            size: PhysicalSize {
                width: b.size.width - px(inset_l + inset_r),
                height: b.size.height - px(inset_t + inset_b),
            },
        };
        assert_eq!(clip_at_text(&l, &t, el), Some((el, want)), "{el}");
    }
}

/// Длина `overflow-clip-margin` в `em` и `calc()` приходит из `style` в `px`: `content-box 1em`
/// при `font-size: 10px` — поле содержимого плюс 10px, `border-box calc(2px + 1em)` — рамка плюс
/// 12px (`calc()` первым токеном Blink не принимает: `OverflowClipMargin::ParseSingleValue`).
#[test]
fn overflow_clip_margin_relative_length() {
    let (mut t, body) = doc();
    let base = "width: 100px; padding: 2px 20px 3px 5px; border: 1px solid; overflow: clip; \
                font-size: 10px; overflow-clip-margin:";
    let content = t.el(body, "div", &format!("{base} content-box 1em"));
    let content_text = t.texts.len() as u32;
    t.add_text(content, "abc");
    let calc = t.el(body, "div", &format!("{base} border-box calc(2px + 1em)"));
    let calc_text = t.texts.len() as u32;
    t.add_text(calc, "abc");
    let l = super::pseudo::run_ua(&t, "");
    for (el, text, (inset_l, inset_r, inset_t, inset_b)) in [
        (content, content_text, (-4.0, 11.0, -7.0, -6.0)),
        (calc, calc_text, (-12.0, -12.0, -12.0, -12.0)),
    ] {
        let b = bx(&l, el);
        let want = PhysicalRect {
            offset: PhysicalOffset {
                left: b.offset.left + px(inset_l),
                top: b.offset.top + px(inset_t),
            },
            size: PhysicalSize {
                width: b.size.width - px(inset_l + inset_r),
                height: b.size.height - px(inset_t + inset_b),
            },
        };
        assert_eq!(clip_at(&l, &t, untra_layout::Child::Text(text)), Some((el, want)), "{el}");
    }
}

/// Цвет подсказки по умолчанию — UA html.css `::-webkit-input-placeholder { color: #757575 }`.
#[test]
fn placeholder_ua_color() {
    let (mut t, body) = doc();
    let hint = t.el(body, "input", "");
    t.attr(hint, "placeholder", "hi");
    let probe = t.el(body, "input", "color: rgb(117, 117, 117)");
    t.attr(probe, "value", "v");
    let l = super::pseudo::run_ua(&t, "");
    let color = |el| {
        let runs = field_runs(&l, &t, el);
        assert_eq!(runs.len(), 1, "{el}");
        runs[0].4.clone()
    };
    assert_eq!(color(hint), color(probe));
}

#[test]
fn menu_label_paints() {
    let (mut t, body) = doc();
    let select = t.el(body, "select", "display: inline-block; width: 100px; border: 1px solid");
    let a = t.el(select, "option", "display: block");
    t.add_text(a, "abc");
    let l = super::pseudo::run_css(&t, "");
    let runs = field_runs(&l, &t, select);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].0, "abc");
    assert_eq!(runs[0].3, 30.0);
}
