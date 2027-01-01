//! `box-shadow` и `text-shadow` в командах отрисовки: порядок списка, `currentcolor`, `inset`.

use super::*;
use untra_layout::{Color, PaintItem, Shadow};

fn rgba(r: f32, g: f32, b: f32, a: f32) -> Color {
    Color { r, g, b, a }
}

fn shadow(lengths: [f32; 4], color: Color) -> Shadow {
    let [x, y, blur, spread] = lengths;
    Shadow { x, y, blur, spread, color, inset: false, inline_box: false }
}

#[test]
fn box_shadows() {
    let (mut t, body) = doc();
    let d = t.el(
        body,
        "div",
        "display: block; height: 10px; font-size: 10px; color: rgb(10, 20, 30); \
         box-shadow: 1px 2px, inset 3px -4px 5px -6px rgba(0, 0, 255, 0.4), 0 0 1em 2px red",
    );
    let inline = t.el(d, "span", "display: inline; box-shadow: 0 0 0 1px red");
    t.add_text(inline, "a");
    let img = t.el(d, "img", "display: inline; box-shadow: 0 0 0 1px red");
    t.el(body, "p", "display: block; height: 10px");
    let l = run_mono(&t);
    let of = |el: u32| {
        l.paint(&t, &ScrollState::default()).into_iter().find_map(|i| match i {
            PaintItem::Box(b) if b.el == el => Some(b.shadows.to_vec()),
            _ => None,
        })
    };
    let red = rgba(255.0, 0.0, 0.0, 1.0);
    let current = rgba(10.0, 20.0, 30.0, 1.0);
    assert_eq!(
        of(d).unwrap(),
        [
            shadow([1.0, 2.0, 0.0, 0.0], current),
            Shadow { inset: true, ..shadow([3.0, -4.0, 5.0, -6.0], rgba(0.0, 0.0, 255.0, 0.4)) },
            shadow([0.0, 0.0, 10.0, 2.0], red),
        ]
    );
    assert_eq!(of(inline).unwrap(), [Shadow { inline_box: true, ..shadow([0.0, 0.0, 0.0, 1.0], red) }]);
    assert_eq!(of(img).unwrap(), [shadow([0.0, 0.0, 0.0, 1.0], red)]);
}

/// `text-shadow` наследуется, `currentcolor` — от `color` самого текста.
#[test]
fn text_shadows() {
    let (mut t, body) = doc();
    let d = t.el(body, "div", "display: block; color: red; text-shadow: 1px 2px 3px, 4px 5px blue");
    let s = t.el(d, "span", "display: inline; color: lime");
    t.add_text(s, "a");
    let l = run_mono(&t);
    let got: Vec<_> = l
        .paint(&t, &ScrollState::default())
        .iter()
        .filter_map(|i| match i {
            PaintItem::Text(t) => Some(t.shadows().to_vec()),
            _ => None,
        })
        .collect();
    let lime = rgba(0.0, 255.0, 0.0, 1.0);
    let blue = rgba(0.0, 0.0, 255.0, 1.0);
    assert_eq!(got, [[shadow([1.0, 2.0, 3.0, 0.0], lime), shadow([4.0, 5.0, 0.0, 0.0], blue)]]);
}
