//! Скруглённые рамки, фоны под ними и отсечения внутренним контуром. Точки и цвета с пометкой
//! «CfT» сняты с Chrome for Testing 157 (Linux, плотность 1); бокс начинается в (10, 8).

use untra_gfx::{
    Border, BorderContour, BorderStyle, Contour, DisplayList, FilterOp, InnerContour, Item, Pixels, Radii, Rect, Rgba, rasterize,
};

const WHITE: Rgba = Rgba::new(255, 255, 255, 255);
const RED: Rgba = Rgba::new(204, 0, 51, 255);
const BLUE: Rgba = Rgba::new(0, 102, 204, 255);
const DARK: Rgba = Rgba::new(51, 51, 51, 255);
const NONE: Rgba = Rgba::new(0, 0, 0, 0);

fn draw(items: Vec<Item<'_>>) -> Pixels {
    rasterize(&DisplayList { items }, Rect::new(0.0, 0.0, 100.0, 70.0), 1.0, Some(WHITE)).unwrap()
}

fn all(r: f32) -> Radii {
    Radii([[r, r]; 4])
}

fn ring(rect: Rect, widths: [f32; 4], colors: [Rgba; 4], styles: [BorderStyle; 4], radii: Radii) -> Item<'static> {
    let border = Border { rect, widths, colors, styles };
    Item::BorderContour(Box::new(BorderContour { border, radii, clipped: false }))
}

fn fill(rect: Rect, radii: Radii, color: Rgba) -> Item<'static> {
    Item::FillContour { contour: Box::new(Contour { rect, radii, insets: [0.0; 4] }), color }
}

fn inner(rect: Rect, radii: Radii, widths: f32, padding: f32) -> InnerContour {
    InnerContour { outer: Contour { rect, radii, insets: [widths; 4] }, part: 1.0, padding: [padding; 4] }
}

fn check(name: &str, p: &Pixels, points: &[(u32, u32, Rgba)]) {
    for &(x, y, c) in points {
        assert_eq!(p.pixel(x, y).unwrap(), c, "{name} ({x}, {y})");
    }
}

/// CfT: `border: 6px solid; border-radius: 12px` на 72×52. Под непрозрачной рамкой фон отступает на
/// половину её ширины (`BackgroundContouredRectAdjustedForBleedAvoidance`) и из-под края не виден.
#[test]
fn uniform_ring() {
    let rect = Rect::new(10.0, 8.0, 72.0, 52.0);
    let solid = [BorderStyle::Solid; 4];
    let under = InnerContour { part: 0.5, ..inner(rect, all(12.0), 6.0, 0.0) };
    let p = draw(vec![Item::FillInner { contour: Box::new(under), color: RED }, ring(rect, [6.0; 4], [BLUE; 4], solid, all(12.0))]);
    check("s6", &p, &[(10, 8, WHITE), (12, 11, WHITE), (14, 12, BLUE), (30, 10, BLUE), (40, 30, RED)]);
}

/// CfT: ширины 2/8/12/4, радиус 14, один цвет — кольцо между двумя контурами.
#[test]
fn uneven_widths() {
    let rect = Rect::new(10.0, 8.0, 72.0, 54.0);
    let solid = [BorderStyle::Solid; 4];
    let p = draw(vec![fill(rect, all(14.0), RED), ring(rect, [2.0, 8.0, 12.0, 4.0], [BLUE; 4], solid, all(14.0))]);
    check(
        "uneven",
        &p,
        &[
            (11, 9, WHITE),
            (13, 11, WHITE),
            (40, 8, BLUE),
            (11, 30, BLUE),
            (78, 30, BLUE),
            (40, 55, BLUE),
            (75, 14, BLUE),
            (40, 30, RED),
        ],
    );
}

/// CfT: четыре цвета по 8 px, радиус 16 — стороны делятся по диагоналям углов.
#[test]
fn side_colors() {
    let rect = Rect::new(10.0, 8.0, 76.0, 56.0);
    let [r, g, b, y] =
        [Rgba::new(204, 0, 0, 255), Rgba::new(0, 170, 0, 255), Rgba::new(0, 0, 204, 255), Rgba::new(204, 204, 0, 255)];
    let p = draw(vec![ring(rect, [8.0; 4], [r, g, b, y], [BorderStyle::Solid; 4], all(16.0))]);
    check(
        "colors",
        &p,
        &[(13, 11, WHITE), (80, 20, g), (30, 58, b), (12, 40, y), (40, 30, WHITE), (70, 12, r), (23, 14, r)],
    );
    // Многоугольник стороны заходит за внутренний край, лишнее режет контур.
    check("colors, внутри", &p, &[(40, 17, WHITE), (76, 35, WHITE), (40, 54, WHITE), (19, 35, WHITE)]);
}

/// CfT: `9px double` и `4px dashed` — фон виден между линиями и штрихами.
#[test]
fn double_and_dashed() {
    let rect = Rect::new(10.0, 8.0, 78.0, 58.0);
    let p = draw(vec![fill(rect, all(12.0), RED), ring(rect, [9.0; 4], [BLUE; 4], [BorderStyle::Double; 4], all(12.0))]);
    check("double", &p, &[(40, 9, BLUE), (40, 12, RED), (40, 14, BLUE), (40, 30, RED), (14, 12, BLUE)]);
    let rect = Rect::new(10.0, 8.0, 68.0, 48.0);
    let p = draw(vec![fill(rect, all(12.0), RED), ring(rect, [4.0; 4], [DARK; 4], [BorderStyle::Dashed; 4], all(12.0))]);
    check("dashed", &p, &[(10, 8, WHITE), (36, 10, DARK), (30, 10, RED), (12, 30, RED), (40, 30, RED)]);
}

/// CfT: стороны без рамки и с прозрачным цветом не рисуются, остальные — своей частью контура.
#[test]
fn missing_and_transparent_sides() {
    let gray = Rgba::new(204, 204, 204, 255);
    let circle = Rect::new(10.0, 8.0, 40.0, 40.0);
    let p = draw(vec![ring(circle, [4.0; 4], [BLUE, gray, gray, gray], [BorderStyle::Solid; 4], all(20.0))]);
    check("spinner", &p, &[(30, 9, BLUE), (12, 28, gray), (30, 28, WHITE), (12, 10, WHITE)]);
    let rect = Rect::new(10.0, 8.0, 68.0, 48.0);
    let top = Radii([[14.0; 2], [14.0; 2], [0.0; 2], [0.0; 2]]);
    let p = draw(vec![ring(rect, [4.0; 4], [BLUE, BLUE, NONE, BLUE], [BorderStyle::Solid; 4], top)]);
    check("tabs", &p, &[(30, 9, BLUE), (11, 30, BLUE), (40, 53, WHITE), (10, 8, WHITE)]);
    let (none, rect) = (BorderStyle::None, Rect::new(10.0, 8.0, 60.0, 44.0));
    let p = draw(vec![ring(rect, [0.0, 0.0, 4.0, 0.0], [BLUE; 4], [none, none, BorderStyle::Solid, none], all(14.0))]);
    check("one", &p, &[(40, 50, BLUE), (10, 44, WHITE), (40, 10, WHITE), (11, 46, WHITE)]);
}

/// Без радиусов скруглённая рамка — та же, что `Border`.
#[test]
fn square_ring_equals_border() {
    let rect = Rect::new(3.4, 5.6, 40.3, 30.2);
    let colors = [RED, BLUE, DARK, RED];
    for style in [BorderStyle::Solid, BorderStyle::Double, BorderStyle::Dashed, BorderStyle::Dotted] {
        let border = Border { rect, widths: [3.0, 5.0, 4.0, 6.0], colors, styles: [style; 4] };
        let round = ring(rect, border.widths, colors, [style; 4], Radii::default());
        assert_eq!(draw(vec![round]), draw(vec![Item::Border(border)]), "{style:?}");
    }
}

/// CfT: фон по полю отступа и по полю содержимого (`background-clip`, рамка 4, отступ 5,
/// радиус 16); отсечение тем же контуром даёт те же края, что заливка.
#[test]
fn inner_fill_and_clip() {
    let rect = Rect::new(10.0, 8.0, 60.0, 40.0);
    let padding = inner(rect, all(16.0), 4.0, 0.0);
    let content = inner(rect, all(16.0), 4.0, 5.0);
    let p = draw(vec![Item::FillInner { contour: Box::new(padding), color: RED }]);
    check("padding", &p, &[(12, 28, WHITE), (16, 28, RED), (14, 12, WHITE), (40, 43, RED), (40, 44, WHITE)]);
    let p = draw(vec![Item::FillInner { contour: Box::new(content), color: RED }]);
    check("content", &p, &[(16, 28, WHITE), (20, 28, RED), (30, 28, RED), (18, 28, WHITE), (19, 28, RED)]);
    // Рамка толще радиуса — внутренний угол прямой.
    let p = draw(vec![Item::FillInner { contour: Box::new(inner(rect, all(3.0), 4.0, 0.0)), color: RED }]);
    check("square", &p, &[(14, 12, RED), (13, 12, WHITE), (14, 11, WHITE)]);
    let page = Rect::new(0.0, 0.0, 100.0, 70.0);
    let p = draw(vec![
        Item::PushClipInner(Box::new(padding)),
        Item::Fill { rect: page, color: RED },
        Item::PopClip,
        Item::Fill { rect: Rect::new(90.0, 0.0, 5.0, 5.0), color: BLUE },
    ]);
    check("clip", &p, &[(12, 28, WHITE), (16, 28, RED), (14, 12, WHITE), (40, 44, WHITE), (92, 2, BLUE)]);
}

/// Под матрицей прямой внутренний угол режет сглаженно: кромка на полпикселя видна наполовину.
#[test]
fn square_inner_clip_under_a_matrix() {
    let shift = |x: f64| Item::PushTransform(Box::new([1.0, 0.0, x, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]), (0.0, 0.0));
    let clip = Item::PushClipInner(Box::new(inner(Rect::new(10.0, 8.0, 60.0, 40.0), all(3.0), 4.0, 0.0)));
    let page = Item::Fill { rect: Rect::new(0.0, 0.0, 100.0, 70.0), color: DARK };
    let p = draw(vec![shift(0.5), clip, page, Item::PopClip, Item::PopTransform]);
    check("под матрицей", &p, &[(13, 28, WHITE), (15, 28, DARK), (65, 28, DARK), (67, 28, WHITE)]);
    for x in [14, 66] {
        let g = p.pixel(x, 28).unwrap().r;
        assert!((150..=156).contains(&g), "({x}, 28): {g}");
    }
}

/// Скобка внутреннего отсечения считается при поиске конца группы: фильтр под перспективой с ней
/// рисуется тем же путём, что с отсечением равным контуром.
#[test]
fn inner_clip_inside_a_filter_under_perspective() {
    let r = Rect::new(10.0, 8.0, 60.0, 40.0);
    let shot = |clip: Item<'static>| {
        draw(vec![
            Item::PushTransform(Box::new([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.004, 0.0, 1.0]), (0.0, 0.0)),
            Item::PushFilter([FilterOp::Blur(2.0)].into()),
            clip,
            Item::Fill { rect: r, color: RED },
            Item::PopClip,
            Item::PopFilter,
            Item::PopTransform,
        ])
    };
    let contour = Contour { rect: r, radii: all(16.0), insets: [0.0; 4] };
    let same = shot(Item::PushClipInner(Box::new(inner(r, all(16.0), 0.0, 0.0))));
    assert_eq!(same, shot(Item::PushClipContour(Box::new((r, contour)))));
    assert_eq!(same.pixel(30, 25), Some(RED));
}

/// Вырожденные размеры, ширины и радиусы не роняют растеризатор.
#[test]
fn degenerate_values() {
    let (nan, inf) = (f32::NAN, f32::INFINITY);
    let styles = [BorderStyle::Solid, BorderStyle::Dashed, BorderStyle::Dotted, BorderStyle::Double];
    for rect in [Rect::new(0.0, 0.0, 0.0, 0.0), Rect::new(nan, inf, -inf, nan), Rect::new(-3e9, 0.0, 6e9, 4.0)] {
        for v in [0.0, 0.3, 1e12, nan, inf] {
            let c = Box::new(inner(rect, all(v), v, v));
            draw(vec![
                ring(rect, [v; 4], [RED, BLUE, DARK, RED], styles, all(v)),
                Item::FillInner { contour: c.clone(), color: RED },
                Item::PushClipInner(c),
                Item::PopClip,
            ]);
        }
    }
}
