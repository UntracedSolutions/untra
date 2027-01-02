//! Тени на уровне команд. Эталон боксов — `page/tests/it/box_shadow.tsv` (снимки Linux Chrome
//! 157.0.8103.78, формат — в `box_shadow.rs` там же): скругления здесь заданы контуром, без раскладки.

use untra_gfx::{
    BoxShadow, Contour, DisplayList, FontQuery, Fonts, Item, Pixels, Radii, Rect, Rgba, Shadow, ShadowLayer, Spacing, rasterize,
};

const WHITE: Rgba = Rgba::new(255, 255, 255, 255);
const FACE: Rgba = Rgba::new(0x44, 0x88, 0xcc, 255);
const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

fn draw(items: Vec<Item<'_>>, scale: f32) -> Pixels {
    rasterize(&DisplayList { items }, Rect::new(0.0, 0.0, 150.0, 120.0), scale, Some(WHITE)).unwrap()
}

fn rgb(p: &Pixels, x: u32, y: u32) -> [u8; 3] {
    let c = p.pixel(x, y).unwrap();
    [c.r, c.g, c.b]
}

fn layer(x: f32, y: f32, blur: f32, spread: f32, alpha: f32) -> ShadowLayer {
    ShadowLayer { x, y, blur, spread, color: [0.0, 0.0, 0.0, alpha] }
}

fn boxed(contour: Contour, opaque: bool, layers: Vec<ShadowLayer>) -> BoxShadow {
    BoxShadow { contour, edges: [true; 2], opaque, layers }
}

/// Линии сцены `page`/`name` при масштабе 1 или 2.
fn chrome(page: &str, name: &str, scale: u32) -> Vec<[u8; 3]> {
    let row = include_str!("../../../page/tests/it/box_shadow.tsv")
        .lines()
        .map(|l| l.split('\t').collect::<Vec<_>>())
        .find(|c| c[..2] == [page, name])
        .unwrap();
    let first = if scale == 1 { 5 } else { 8 };
    row[first..first + 3]
        .iter()
        .flat_map(|l| l.split(' '))
        .flat_map(|r| {
            let (hex, n) = r.split_once('*').map_or((r, 1), |(h, n)| (h, n.parse().unwrap()));
            let v = u32::from_str_radix(hex, 16).unwrap();
            std::iter::repeat_n([(v >> 16) as u8, (v >> 8) as u8, v as u8], n)
        })
        .collect()
}

/// Худшее отличие линий сцены от Chrome: `(отличие, x, y)`.
fn worst(p: &Pixels, want: &[[u8; 3]], scale: u32) -> (u8, u32, u32) {
    let row = (0..150 * scale).map(|x| (x, 60 * scale));
    let column = (0..120 * scale).map(|y| (75 * scale, y));
    let points: Vec<_> = row.chain(column).chain((10 * scale..130 * scale).map(|i| (i, i - 10 * scale))).collect();
    assert_eq!(points.len(), want.len());
    let off = |(x, y): (u32, u32), w: &[u8; 3]| (0..3).map(|i| rgb(p, x, y)[i].abs_diff(w[i])).max().unwrap();
    points.into_iter().zip(want).map(|(at, w)| (off(at, w), at.0, at.1)).max().unwrap()
}

/// Скруглённые боксы 70×60 в `(40, 30)`: поправка углов при `spread`, вырез, размытие. Размытие
/// Skia считает целыми, поэтому допуск — 1.
#[test]
fn rounded_like_chrome() {
    let all = |r: f32| [[r; 2]; 4];
    let outer = [
        ("outset", "r-spread", all(14.0), true, layer(0.0, 0.0, 0.0, 8.0, 1.0)),
        ("outset", "r-blur", all(14.0), true, layer(0.0, 4.0, 12.0, 0.0, 0.4)),
        ("outset", "r-small", all(3.0), true, layer(0.0, 0.0, 0.0, 12.0, 1.0)),
        ("outset", "r-circle", [[35.0, 30.0]; 4], true, layer(0.0, 0.0, 6.0, 6.0, 1.0)),
        ("outset", "r-neg", all(14.0), true, layer(0.0, 18.0, 0.0, -8.0, 1.0)),
        ("outset", "r-nobg", all(14.0), false, layer(0.0, 0.0, 8.0, 3.0, 1.0)),
        ("outset", "r-mixed", [[20.0; 2], [0.0; 2], [4.0; 2], [30.0; 2]], true, layer(0.0, 0.0, 0.0, 10.0, 1.0)),
        ("edge", "neg-r", all(4.0), true, layer(0.0, 20.0, 0.0, -8.0, 1.0)),
        ("edge", "ellipse", [[30.0, 10.0]; 4], true, layer(0.0, 0.0, 0.0, 12.0, 1.0)),
        ("edge", "over-r", all(3.0), true, layer(0.0, 0.0, 0.0, 12.0, 0.5)),
    ];
    let inner = [("inset", "r", all(14.0), layer(0.0, 0.0, 0.0, 5.0, 1.0))];
    let contour = |r| Contour { rect: Rect::new(40.0, 30.0, 70.0, 60.0), radii: Radii(r), insets: [0.0; 4] };
    let face = |c| Item::FillContour { contour: Box::new(c), color: FACE };
    let outer = outer.map(|(page, name, r, bg, l)| {
        let c = contour(r);
        let mut items = vec![Item::Shadow(Shadow::Outer(boxed(c, bg, vec![l])))];
        items.extend(bg.then(|| face(c)));
        (page, name, items)
    });
    let inner = inner.map(|(page, name, r, l)| {
        let c = contour(r);
        (page, name, vec![face(c), Item::Shadow(Shadow::Inner(boxed(c, true, vec![l])))])
    });
    let mut bad = Vec::new();
    for (page, name, items) in outer.into_iter().chain(inner) {
        for scale in [1, 2] {
            let w = worst(&draw(items.clone(), scale as f32), &chrome(page, name, scale), scale);
            if w.0 > 1 {
                bad.push(format!("{name} x{scale}: {w:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "(отличие, x, y):\n{}", bad.join("\n"));
}

/// Скруглённый бокс под матрицей и клипом, с огромными и бесконечными длинами: Chrome не рисует тень,
/// чьи границы не помещаются в `f32`.
#[test]
fn rounded_under_and_limits() {
    const I: f32 = f32::INFINITY;
    let (sin, cos) = 20f64.to_radians().sin_cos();
    // Поворот вокруг середины бокса (75, 60).
    let turn = [cos, -sin, 75.0 - 75.0 * cos + 60.0 * sin, sin, cos, 60.0 - 75.0 * sin - 60.0 * cos, 0.0, 0.0, 1.0];
    let red = |x, y, blur, spread| ShadowLayer { color: RED, ..layer(x, y, blur, spread, 1.0) };
    let scenes = [
        ("under", "rotate-r", true, false, layer(0.0, 0.0, 0.0, 8.0, 1.0)),
        ("under", "rotate-r-blur", true, false, layer(4.0, 4.0, 9.0, 3.0, 1.0)),
        ("under", "rotate-inset-r", true, true, layer(0.0, 0.0, 0.0, 5.0, 1.0)),
        ("under", "modal-r", false, false, layer(0.0, 0.0, 0.0, 9999.0, 0.5)),
        ("under", "modal-rotate", true, false, layer(0.0, 0.0, 0.0, 9999.0, 0.5)),
        ("limits", "spread-r", false, false, red(0.0, 0.0, 0.0, I)),
        ("limits", "blur-r", false, false, red(0.0, 0.0, I, 0.0)),
        ("limits", "all", false, false, red(I, I, I, I)),
        ("limits", "in-blur-r", false, true, red(0.0, 0.0, I, 0.0)),
        ("limits", "in-offset-blur", false, true, red(0.0, I, 8.0, 4.0)),
        ("limits", "big-blur-r", false, false, red(0.0, 0.0, 2000.0, 100.0)),
        ("limits", "in-big-blur-r", false, true, red(0.0, 0.0, 2000.0, 10.0)),
        ("limits", "mid-blur-r", false, false, red(0.0, 0.0, 300.0, 20.0)),
        ("limits", "rotate-blur", true, false, red(0.0, 0.0, I, 10.0)),
        ("limits", "rotate-spread", true, false, red(0.0, 0.0, 0.0, I)),
        ("limits", "rotate-in-blur", true, true, red(0.0, 0.0, I, 0.0)),
    ];
    let contour = |rect, r| Contour { rect, radii: Radii([[r; 2]; 4]), insets: [0.0; 4] };
    let c = contour(Rect::new(40.0, 30.0, 70.0, 60.0), 14.0);
    let face = Item::FillContour { contour: Box::new(c), color: FACE };
    let mut all: Vec<_> = scenes
        .into_iter()
        .map(|(page, name, turned, inner, l)| {
            let b = boxed(c, true, vec![l]);
            let mut items =
                if inner { vec![face.clone(), Item::Shadow(Shadow::Inner(b))] } else { vec![Item::Shadow(Shadow::Outer(b)), face.clone()] };
            if turned {
                items.insert(0, Item::PushTransform(Box::new(turn), (0.0, 0.0)));
                items.push(Item::PopTransform);
            }
            (page, name, items)
        })
        .collect();
    let (rect, plain) = (Rect::new(30.0, 20.0, 90.0, 80.0), Contour { rect: c.rect, ..Contour::default() });
    all.push(("under", "clip-r", vec![
        Item::PushClipContour(Box::new((rect, contour(rect, 24.0)))),
        Item::Shadow(Shadow::Outer(boxed(plain, true, vec![layer(0.0, 0.0, 12.0, 6.0, 1.0)]))),
        Item::Fill { rect: plain.rect, color: FACE },
        Item::PopClip,
    ]));
    let mut bad = Vec::new();
    for (page, name, items) in all {
        for scale in [1, 2] {
            let w = worst(&draw(items.clone(), scale as f32), &chrome(page, name, scale), scale);
            if w.0 > 1 {
                bad.push(format!("{name} x{scale}: {w:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "(отличие, x, y):\n{}", bad.join("\n"));
}

/// `AdjustRectForSideClipping`, `ClipToSides`: у стороны без края фрагмента тень не выходит за
/// него и не закругляется размытием; у внутренней тени там нет кромки.
#[test]
fn open_edges() {
    let c = Contour { rect: Rect::new(40.0, 30.0, 70.0, 60.0), ..Contour::default() };
    let shadow = |edges, l| BoxShadow { edges, ..boxed(c, false, vec![l]) };
    let blur = layer(0.0, 0.0, 10.0, 0.0, 1.0);
    let p = draw(vec![Item::Shadow(Shadow::Outer(shadow([false, true], blur)))], 1.0);
    assert_eq!(rgb(&p, 39, 60), [255; 3], "слева тени нет");
    assert!(rgb(&p, 111, 60)[0] < 180, "справа есть");
    let above = [41, 60, 75].map(|x| rgb(&p, x, 28));
    assert!(above.iter().all(|v| v[0].abs_diff(above[2][0]) < 5) && above[2][0] < 180, "над левым концом не слабеет: {above:?}");
    let p = draw(vec![Item::Shadow(Shadow::Inner(shadow([true, false], layer(0.0, 0.0, 0.0, 5.0, 1.0))))], 1.0);
    let row: Vec<_> = [40, 44, 45, 104, 105, 109, 110].map(|x| rgb(&p, x, 60)[0]).into();
    assert_eq!(row, [0, 0, 255, 255, 0, 0, 255], "`spread` у открытой стороны остаётся");
    let p = draw(vec![Item::Shadow(Shadow::Inner(shadow([true, false], blur)))], 1.0);
    assert!(rgb(&p, 40, 60)[0] < 160 && rgb(&p, 109, 60)[0] > 240, "размытия у открытой стороны нет");
    // Отрицательный `spread` съел бокс: продолжение за открытую сторону тень не возвращает.
    let thin = Contour { rect: Rect::new(60.0, 10.0, 20.0, 100.0), ..Contour::default() };
    let gone = BoxShadow { edges: [false, true], ..boxed(thin, false, vec![layer(0.0, 0.0, 30.0, -12.0, 1.0)]) };
    let p = draw(vec![Item::Shadow(Shadow::Outer(gone))], 1.0);
    assert!(p.data().iter().all(|v| *v == 255), "тени нет");
}

/// Тень текста без размытия — тот же текст цветом тени со сдвигом, точка в точку; размытие видно и
/// там, где сами глифы далеко за краем области. На обоих путях глифов: Skia и маски DirectWrite.
#[test]
fn text_shadow_is_shifted_text() {
    crate::testfonts::setup();
    // Шрифт — из профиля Linux: DejaVu Sans в профиле Windows не объявлен, а путь масок выбирает
    // `windows_rules`.
    let settings = untra_profile::load(include_str!("../../../profile/examples/linux-x64-cft157-ref.json")).unwrap().fonts;
    for windows in [false, true] {
        let fonts = Fonts::new(&settings).unwrap().windows_rules(windows);
        let font = |size_px| fonts.font(&FontQuery { families: &["DejaVu Sans"], size_px, weight: 400, italic: false }).unwrap();
        let big = font(30.0);
        let layer = ShadowLayer { x: 6.0, y: 4.0, color: RED, ..ShadowLayer::default() };
        let spacing = Spacing::new(5.0, 0.0);
        for scale in [1.0, 2.0] {
            let color = Rgba::new(255, 0, 0, 255);
            let want = draw(vec![Item::Text { font: big.clone(), text: "Wg".into(), x: 26.0, baseline: 64.0, color, spacing }], scale);
            let shadow = Shadow::Text { font: big.clone(), text: "Wg".into(), x: 20.0, baseline: 60.0, spacing, layer };
            assert!(draw(vec![Item::Shadow(shadow)], scale).data() == want.data(), "windows {windows} x{scale}");
            assert!(want.data().chunks(4).any(|c| c == [255, 0, 0, 255]), "windows {windows}: текст есть");
        }
        let layer = ShadowLayer { blur: 40.0, color: RED, ..ShadowLayer::default() };
        let far = Shadow::Text { font: font(10.0), text: "M".repeat(40), x: -20.0, baseline: -20.0, spacing: Spacing::default(), layer };
        let p = draw(vec![Item::Shadow(far)], 1.0);
        assert!(rgb(&p, 75, 0)[1] < 253, "windows {windows}: {:?}", rgb(&p, 75, 0));
    }
}
