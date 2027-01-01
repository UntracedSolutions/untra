//! Команды `filter` и `mix-blend-mode`: порядок групп, изоляция, отсечения снаружи, цена.

use untra_gfx::{FilterOp, Rgba};
use untra_layout::{PaintBox, PaintImages, PaintItem, PaintText, ScrollState, layout_counts_for_testing};

use super::{doc, paint_seq, run_mono, seq};

fn filters(l: &untra_layout::Layout, t: &super::Tree) -> Vec<Vec<FilterOp>> {
    l.paint(t, &ScrollState::default())
        .iter()
        .filter_map(|i| match i {
            PaintItem::FilterBegin { filter, .. } => Some(filter.to_vec()),
            _ => None,
        })
        .collect()
}

/// Отсечение предка — снаружи фильтра, смешивание с `opacity` — одним слоем снаружи него,
/// контекст смешивающегося — отдельная группа.
#[test]
fn groups_nest_like_blink() {
    let (mut t, body) = doc();
    let clip = t.el(body, "div", "display: block; height: 40px; overflow: hidden; position: relative; z-index: 0");
    let f = t.el(clip, "div", "display: block; height: 10px; filter: blur(2px)");
    let b = t.el(clip, "div", "display: block; height: 10px; mix-blend-mode: multiply; opacity: .5; filter: invert(1)");
    let l = run_mono(&t);
    let s = ScrollState::default();
    let want = [
        "B0".into(),
        format!("B{body}"),
        format!("O{clip}"),
        format!("B{clip}"),
        format!("C{clip}"),
        format!("F{f}"),
        format!("B{f}"),
        "f".into(),
        format!("L{b}"),
        format!("F{b}"),
        format!("B{b}"),
        "f".into(),
        "l".into(),
        "c".into(),
        "o".into(),
    ];
    assert_eq!(paint_seq(&l, &t, &s), want);
}

/// Значения функций: доли с пределами, угол, умолчания пустых скобок, `currentcolor` тени.
#[test]
fn functions_are_computed() {
    let (mut t, body) = doc();
    t.el(
        body,
        "div",
        "display: block; color: rgb(1, 2, 3); filter: grayscale() sepia(40%) brightness(1.5) hue-rotate(.25turn) \
         blur() drop-shadow(4.6px -3px) drop-shadow(red 1px 2px 3px)",
    );
    let l = run_mono(&t);
    let shadow = |offset, blur, color| FilterOp::DropShadow { offset, blur, color };
    let want = vec![
        FilterOp::Grayscale(1.0),
        FilterOp::Sepia(0.4),
        FilterOp::Brightness(1.5),
        FilterOp::HueRotate(90.0),
        FilterOp::Blur(0.0),
        shadow((4.6, -3.0), 0.0, Rgba::new(1, 2, 3, 255)),
        shadow((1.0, 2.0), 3.0, Rgba::new(255, 0, 0, 255)),
    ];
    assert_eq!(filters(&l, &t), vec![want]);
}

/// Страница без эффектов: ни одной новой команды и ни одного захода ради них, команды не выросли.
#[test]
fn plain_page_costs_nothing() {
    let (mut t, body) = doc();
    let a = t.el(body, "div", "display: block; height: 20px; opacity: .5");
    let b = t.el(a, "div", "display: block; position: relative; z-index: 1; height: 5px");
    let before = layout_counts_for_testing();
    let l = run_mono(&t);
    let got = paint_seq(&l, &t, &ScrollState::default());
    assert_eq!(layout_counts_for_testing().since(before).effects, 0);
    let (o, ba, bb) = (format!("O{a}"), format!("B{a}"), format!("B{b}"));
    assert_eq!(got, seq(&["B0", &format!("B{body}"), &o, &ba, &bb, "o"]));
    let old = [size_of::<PaintBox<'_>>(), size_of::<PaintText<'_>>(), size_of::<PaintImages<'_>>()];
    let largest = old.into_iter().max().expect("размеры");
    assert!(size_of::<PaintItem<'_>>() <= largest + size_of::<usize>());
}

/// Запись как задана и полная (доли, `deg`, `px`, цвет тени первым, размытие есть) — одни эффекты.
#[test]
fn both_computed_forms_are_equal() {
    let pairs = [
        ("grayscale()", "grayscale(1)"),
        ("grayscale(40%)", "grayscale(0.4)"),
        ("sepia()", "sepia(1)"),
        ("sepia(140%)", "sepia(1)"),
        ("invert()", "invert(1)"),
        ("invert(30%)", "invert(0.3)"),
        ("opacity()", "opacity(1)"),
        ("opacity(25%)", "opacity(0.25)"),
        ("brightness()", "brightness(1)"),
        ("brightness(150%)", "brightness(1.5)"),
        ("contrast()", "contrast(1)"),
        ("contrast(calc(50% + 150%))", "contrast(2)"),
        ("saturate()", "saturate(1)"),
        ("saturate(250%)", "saturate(2.5)"),
        ("hue-rotate()", "hue-rotate(0deg)"),
        ("hue-rotate(.25turn)", "hue-rotate(90deg)"),
        ("hue-rotate(100grad)", "hue-rotate(90deg)"),
        ("blur()", "blur(0px)"),
        ("blur(.5em)", "blur(10px)"),
        ("blur(calc(1em + 1px))", "blur(21px)"),
        ("drop-shadow(1em 2px)", "drop-shadow(currentcolor 20px 2px 0px)"),
        ("drop-shadow(1px 2px 3px)", "drop-shadow(rgb(1, 2, 3) 1px 2px 3px)"),
        ("drop-shadow(1px -2px red)", "drop-shadow(rgb(255, 0, 0) 1px -2px 0px)"),
        ("drop-shadow(1px 2px calc(1em + 1px) #12345680)", "drop-shadow(rgba(18, 52, 86, 0.5) 1px 2px 21px)"),
    ];
    let (mut t, body) = doc();
    for form in pairs.iter().flat_map(|(a, b)| [a, b]) {
        t.el(body, "div", &format!("display: block; font-size: 20px; color: rgb(1, 2, 3); filter: {form}"));
    }
    let got = filters(&run_mono(&t), &t);
    assert_eq!(got.len(), pairs.len() * 2);
    for ((old, new), ops) in pairs.iter().zip(got.chunks(2)) {
        assert_eq!(ops[0].len(), 1, "{old}");
        assert_eq!(ops[0], ops[1], "{old} и {new}");
    }
}
