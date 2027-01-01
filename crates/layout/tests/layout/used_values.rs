//! Значения для `getComputedStyle`, зависящие от раскладки: признак строчного бокса, использованные
//! вставки позиционированных боксов и разрешённый `transform` (Blink `ComputedStyleUtils::
//! UsedBoxSize`, `ValueForPositionOffset`, `ResolvedTransform`). Ожидания выведены от руки.

use super::*;
use untra_layout::{UsedInsets, UsedTransform};

fn insets(l: &Layout, el: u32) -> [Option<f32>; 4] {
    let u = l.used_insets(el).expect("вставки");
    [u.top, u.right, u.bottom, u.left].map(|v| v.map(LayoutUnit::to_f32))
}

#[test]
fn inline_box_is_only_non_replaced_inline() {
    let (mut t, body) = doc();
    let span = t.el(body, "span", "display: inline");
    t.add_text(span, "ab");
    let img = t.el(body, "img", "display: inline");
    t.natural.insert(img, NaturalSize::fixed(40.0, 20.0));
    let block = t.el(body, "div", "display: inline-block; width: 30px; height: 10px");
    let div = t.el(body, "div", "display: block; height: 5px");
    let none = t.el(body, "div", "display: none");
    let l = run_mono(&t);
    // `LayoutInline` — только `span`; `img` замещённый и `inline-block` — `LayoutBox`; без бокса — нет.
    assert!(l.is_inline_box(span));
    assert!(!l.is_inline_box(img));
    assert!(!l.is_inline_box(block));
    assert!(!l.is_inline_box(div));
    assert!(!l.is_inline_box(none));
}

#[test]
fn relative_insets() {
    let (mut t, body) = doc();
    // Содержимое контейнера 400×200 (поля 10 px не входят).
    let cb = t.el(
        body,
        "div",
        "display: block; width: 400px; height: 200px; padding: 10px",
    );
    let a = t.el(
        cb,
        "div",
        "display: block; position: relative; top: auto; bottom: 10px; left: 10%; width: 50px; height: 50px",
    );
    let none = t.el(cb, "div", "display: block; position: relative; width: 50px; height: 50px");
    let v = t.el(cb, "div", "display: block; position: relative; top: 50%; width: 50px; height: 50px");
    let calc = t.el(
        cb,
        "div",
        "display: block; position: relative; right: calc(10% + 5px); width: 50px; height: 50px",
    );
    let l = run_mono(&t);
    // [top, right, bottom, left]. top: auto, bottom 10px → top = −10; bottom = 10;
    // left: 10% от 400 = 40; right: auto, left процент → −40.
    assert_eq!(insets(&l, a), [Some(-10.0), Some(-40.0), Some(10.0), Some(40.0)]);
    // Все стороны `auto` → 0.
    assert_eq!(insets(&l, none), [Some(0.0); 4]);
    // top: 50% от высоты содержимого 200 = 100; bottom: auto → −100.
    assert_eq!(insets(&l, v)[0], Some(100.0));
    assert_eq!(insets(&l, v)[2], Some(-100.0));
    // right: calc(10% + 5px) = 45; left: auto → −45.
    assert_eq!(insets(&l, calc)[1], Some(45.0));
    assert_eq!(insets(&l, calc)[3], Some(-45.0));
}

#[test]
fn absolute_insets_from_padding_box() {
    let (mut t, body) = doc();
    // Рамка 5 + поле 10 + содержимое 400×200: поле отступа 420×220 в (13, 13).
    let cb = t.el(
        body,
        "div",
        "display: block; position: relative; width: 400px; height: 200px; padding: 10px; \
         border: 5px solid",
    );
    let r = t.el(
        cb,
        "div",
        "position: absolute; right: 30px; bottom: 20px; width: 50px; height: 40px",
    );
    let all_auto = t.el(
        cb,
        "div",
        "position: absolute; width: 50px; height: 40px; margin: 3px",
    );
    let l = run_mono(&t);
    // left = 420 − 30 − 50 = 340; top = 220 − 20 − 40 = 160.
    assert_eq!(insets(&l, r), [Some(160.0), Some(30.0), Some(20.0), Some(340.0)]);
    // Статическое положение — начало содержимого (10, 10 от поля отступа) плюс поле бокса 3:
    // рамка в (13, 13), края с полями: left = 13 − 3 = 10, top = 10;
    // right = 420 − (13 + 50) − 3 = 354, bottom = 220 − (13 + 40) − 3 = 164.
    assert_eq!(
        insets(&l, all_auto),
        [Some(10.0), Some(354.0), Some(164.0), Some(10.0)]
    );
}

#[test]
fn fixed_insets_from_viewport() {
    let (mut t, body) = doc();
    let f = t.el(
        body,
        "div",
        "position: fixed; right: 5px; bottom: 7px; width: 100px; height: 50px",
    );
    let l = run_mono(&t);
    // Окно 800×600: left = 800 − 5 − 100 = 695, top = 600 − 7 − 50 = 543.
    assert_eq!(insets(&l, f), [Some(543.0), Some(5.0), Some(7.0), Some(695.0)]);
}

#[test]
fn static_and_boxless_have_no_insets() {
    let (mut t, body) = doc();
    let s = t.el(body, "div", "display: block; top: 5px; height: 10px");
    let n = t.el(body, "div", "display: none; position: relative");
    let l = run_mono(&t);
    assert_eq!(l.used_insets(s), None);
    assert_eq!(l.used_insets(n), None);
}

#[test]
fn sticky_insets_only_where_constrained() {
    let (mut t, body) = doc();
    let st = t.el(
        body,
        "div",
        "display: block; position: sticky; top: 10px; height: 20px",
    );
    let l = run_mono(&t);
    // Только `top` задан: остальные стороны — вычисленное значение (`None`).
    assert_eq!(
        l.used_insets(st),
        Some(UsedInsets {
            top: Some(px(10.0)),
            ..UsedInsets::default()
        })
    );
}

#[test]
fn resolved_transform_is_percent_of_border_box() {
    let (mut t, body) = doc();
    let a = t.el(
        body,
        "div",
        "display: block; width: 200px; height: 100px; transform: translate(50%, 10px); \
         transform-origin: 0 0",
    );
    let z = t.el(
        body,
        "div",
        "display: block; width: 20px; height: 10px; transform: translateZ(5px)",
    );
    let none = t.el(body, "div", "display: block; width: 20px; height: 10px");
    let ind = t.el(
        body,
        "div",
        "display: block; width: 20px; height: 10px; translate: 10px",
    );
    let inline = t.el(body, "span", "display: inline; transform: translateX(1px)");
    t.add_text(inline, "ab");
    let pct = t.el(
        body,
        "span",
        "display: inline; transform: translate(50%, 10px)",
    );
    t.add_text(pct, "cd");
    let l = run_mono(&t);
    // translate(50%, 10px) от рамки 200×100: x = 100, y = 10; `transform-origin` не входит.
    // matrix(a, b, c, d, e, f) = (1, 0, 0, 1, 100, 10).
    assert_eq!(
        l.used_transform(a),
        Some(UsedTransform::Matrix([1.0, 0.0, 0.0, 1.0, 100.0, 10.0]))
    );
    // translateZ(5px): не плоская, столбцы единичной матрицы, четвёртый — (0, 0, 5, 1).
    let mut m = [0.0; 16];
    for i in 0..4 {
        m[i * 5] = 1.0;
    }
    m[14] = 5.0;
    assert_eq!(l.used_transform(z), Some(UsedTransform::Matrix3d(m)));
    // `none` и только отдельное свойство `translate` — `ResolvedTransform` даёт `none`.
    assert_eq!(l.used_transform(none), None);
    assert_eq!(l.used_transform(ind), None);
    // Строчный незамещённый: рамка отсчёта пустая, проценты — 0 (`ReferenceBoxForTransform`).
    // translateX(1px) → matrix(1, 0, 0, 1, 1, 0); translate(50%, 10px) → (…, 0, 10).
    assert_eq!(
        l.used_transform(inline),
        Some(UsedTransform::Matrix([1.0, 0.0, 0.0, 1.0, 1.0, 0.0]))
    );
    assert_eq!(
        l.used_transform(pct),
        Some(UsedTransform::Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 10.0]))
    );
}

#[test]
fn relative_inline_percent_stays_computed() {
    let (mut t, body) = doc();
    let p = t.el(body, "div", "display: block; width: 400px; height: 200px");
    let a = t.el(p, "span", "display: inline; position: relative; left: 10%; top: 5px");
    t.add_text(a, "ab");
    let b = t.el(p, "span", "display: inline; position: relative; right: 20px; bottom: calc(10% + 1px)");
    t.add_text(b, "cd");
    let c = t.el(p, "span", "display: inline; position: relative");
    t.add_text(c, "ef");
    let l = run_mono(&t);
    // [top, right, bottom, left]. left: 10% — как вычисленное (`None`), right: auto при
    // процентной противоположной — `None`; фиксированные длины — как у блока: top 5, bottom −5.
    assert_eq!(insets(&l, a), [Some(5.0), None, Some(-5.0), None]);
    // right: 20px → left = −20; bottom: calc с процентом — `None`, top: auto → `None`.
    assert_eq!(insets(&l, b), [None, Some(20.0), None, Some(-20.0)]);
    assert_eq!(insets(&l, c), [Some(0.0); 4]);
}
