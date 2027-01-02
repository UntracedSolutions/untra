//! Скругления: радиусы и области команд отрисовки, отсечения, попадание точки. Точки попадания
//! сняты с Chrome 157.0.8103.78 linux64 (`elementFromPoint` на тех же боксах).

use super::*;
use untra_layout::{ImageArea, PaintBox, PaintClip, PaintItem};

fn boxes<'a>(l: &'a Layout, t: &Tree, el: u32) -> Vec<PaintBox<'a>> {
    l.paint(t, &ScrollState::default())
        .into_iter()
        .filter_map(|i| match i {
            PaintItem::Box(b) if b.el == el => Some(b),
            _ => None,
        })
        .collect()
}

fn clip(l: &Layout, t: &Tree, el: u32) -> PaintClip {
    l.paint(t, &ScrollState::default())
        .into_iter()
        .find_map(|i| match i {
            PaintItem::ClipBegin(c) if c.el == el => Some(c),
            _ => None,
        })
        .expect("отсечение")
}

/// Длины, пары, проценты (по ширине и высоте рамки бокса) и `calc()`; без скруглений — нули.
#[test]
fn radii_values() {
    let (mut t, body) = doc();
    let base = "display: block; background-color: red; width: 80px; height: 40px; border: 10px solid; border-radius: ";
    for (css, expect) in [
        ("10px", [[10.0, 10.0]; 4]),
        ("50%", [[50.0, 30.0]; 4]),
        ("30px / 10%", [[30.0, 6.0]; 4]),
        ("calc(10% + 3px)", [[13.0, 9.0]; 4]),
        (
            "1px 2px 3px 4px",
            [[1.0, 1.0], [2.0, 2.0], [3.0, 3.0], [4.0, 4.0]],
        ),
        ("0", [[0.0, 0.0]; 4]),
        // Не сужаются: это дело растеризатора.
        ("999px", [[999.0, 999.0]; 4]),
    ] {
        let el = t.el(body, "div", &format!("{base}{css}"));
        let l = run(&t);
        assert_eq!(boxes(&l, &t, el)[0].radii.0, expect, "{css}");
    }
}

/// `background-clip` нижнего слоя — область цвета фона; поле содержимого — без рамки и отступа.
#[test]
fn background_clip_area() {
    let (mut t, body) = doc();
    let base = "display: block; background-color: red; width: 80px; height: 40px; border: 4px solid; padding: 5px; ";
    for (css, expect) in [
        ("", ImageArea::Border),
        ("background-clip: padding-box", ImageArea::Padding),
        ("background-clip: content-box", ImageArea::Content),
        // Один слой картинок — лишние значения списка не действуют.
        (
            "background-clip: content-box, padding-box",
            ImageArea::Content,
        ),
        (
            "background-image: url(a.png), url(b.png); background-clip: content-box, padding-box",
            ImageArea::Padding,
        ),
    ] {
        let el = t.el(body, "div", &format!("{base}{css}"));
        let l = run(&t);
        let b = &boxes(&l, &t, el)[0];
        assert_eq!(b.background_clip, expect, "{css}");
        assert_eq!(b.content_box.size, rect(0.0, 0.0, 80.0, 40.0).size);
        assert_eq!(
            b.content_box.offset.left,
            b.border_box.offset.left + px(9.0)
        );
        assert_eq!(b.content_box.offset.top, b.border_box.offset.top + px(9.0));
    }
}

/// Строчный бокс на трёх строках: левые углы — у первого фрагмента, правые — у последнего.
#[test]
fn inline_fragments() {
    let (mut t, body) = doc();
    let p = t.el(body, "div", "display: block; width: 50px");
    let span = t.el(
        p,
        "span",
        "display: inline; background-color: red; border-radius: 8px",
    );
    for _ in 0..3 {
        t.el(
            span,
            "span",
            "display: inline-block; width: 40px; height: 10px",
        );
    }
    let l = run(&t);
    let radii: Vec<_> = boxes(&l, &t, span).iter().map(|b| b.radii.0).collect();
    let (on, off) = ([8.0; 2], [0.0; 2]);
    assert_eq!(radii, [[on, off, off, on], [off; 4], [off, on, on, off]]);
}

/// Обрезающий бокс отдаёт рамку, радиусы и ширины сторон; без радиусов, при обрезке одной оси —
/// только прямоугольник.
#[test]
fn rounded_clip() {
    let (mut t, body) = doc();
    let base = "display: block; width: 60px; height: 60px; border: 20px solid; ";
    let kid = "display: block; height: 100px; background-color: red";
    let round = t.el(
        body,
        "div",
        &format!("{base}border-radius: 50%; overflow: hidden"),
    );
    let square = t.el(body, "div", &format!("{base}overflow: hidden"));
    let axis = t.el(
        body,
        "div",
        &format!("{base}border-radius: 50%; overflow-x: clip"),
    );
    for el in [round, square, axis] {
        t.el(el, "div", kid);
    }
    let l = run(&t);
    let c = clip(&l, &t, round).rounded.expect("контур");
    assert_eq!(c.border_box, bx(&l, round));
    assert_eq!(c.radii.0, [[50.0, 50.0]; 4]);
    assert_eq!((c.widths.top, c.widths.left), (px(20.0), px(20.0)));
    assert_eq!(clip(&l, &t, square).rounded, None);
    assert_eq!(clip(&l, &t, axis).rounded, None);
}

#[test]
fn hit_test_contours() {
    let (mut t, body) = doc();
    let mut abs = |parent, css: &str| {
        t.el(
            parent,
            "div",
            &format!("display: block; position: absolute; {css}"),
        )
    };
    let circle = abs(
        body,
        "left: 0; top: 0; width: 100px; height: 100px; border-radius: 50%",
    );
    let ell = abs(
        body,
        "left: 200px; top: 0; width: 100px; height: 60px; border-radius: 0 40px 0 0 / 0 20px 0 0",
    );
    let ring =
        "width: 60px; height: 60px; border: 20px solid; border-radius: 50%; overflow: hidden";
    let clip = abs(body, &format!("left: 0; top: 200px; {ring}"));
    let vis = abs(
        body,
        "left: 200px; top: 200px; width: 100px; height: 100px; border-radius: 50%",
    );
    let out = abs(
        body,
        "left: 400px; top: 200px; width: 100px; height: 100px; border-radius: 50%; overflow: hidden",
    );
    let kid = t.el(clip, "div", "display: block; width: 60px; height: 60px");
    let kid2 = t.el(vis, "div", "display: block; width: 100px; height: 100px");
    let kid3 = t.el(out, "div", "display: block; width: 100px; height: 100px");
    let l = run(&t);
    let s = ScrollState::default();
    for (x, y, el) in [
        (5.0, 5.0, None),
        (13.0, 13.0, None),
        (14.0, 14.0, Some(circle)),
        (50.0, 0.0, Some(circle)),
        (86.0, 86.0, None),
        (85.0, 85.0, Some(circle)),
        (14.0, 85.0, Some(circle)),
        (13.0, 86.0, None),
        (200.0, 0.0, Some(ell)),
        (298.0, 1.0, None),
        (290.0, 4.0, None),
        (285.0, 4.0, Some(ell)),
        (287.0, 5.0, Some(ell)),
        (293.0, 8.0, Some(ell)),
        (299.0, 59.0, Some(ell)),
        (13.0, 213.0, None),
        (14.0, 214.0, Some(clip)),
        (25.0, 225.0, Some(clip)),
        (28.0, 228.0, Some(kid)),
        (71.0, 229.0, Some(kid)),
        // Без обрезки потомок ловит и углы.
        (205.0, 205.0, Some(kid2)),
        (405.0, 205.0, None),
        (413.0, 213.0, None),
        (414.0, 214.0, Some(kid3)),
    ] {
        let hit = l.hit_test(&t, &s, x, y).first().copied();
        assert_eq!(hit.filter(|h| ![0, body].contains(h)), el, "({x}, {y})");
    }
}
