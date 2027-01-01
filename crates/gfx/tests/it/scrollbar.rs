use untra_gfx::{DisplayList, Item, Pixels, Rect, Rgba, ScrollArrows, ScrollAxis, ScrollCorner, Scrollbars, rasterize};

const WHITE: Rgba = Rgba::new(255, 255, 255, 255);
const RED: Rgba = Rgba::new(255, 0, 0, 255);
const YELLOW: Rgba = Rgba::new(255, 255, 0, 255);

fn bars(w: f32, h: f32) -> Scrollbars<'static> {
    Scrollbars {
        border_box: Rect::new(0.0, 0.0, w, h),
        border: [0.0; 4],
        left: false,
        horizontal: None,
        vertical: Some(ScrollAxis { total: 3000.0, position: 0.0 }),
        thin: false,
        thumb: RED,
        track: YELLOW,
        arrows: ScrollArrows::Icons(None),
        resizer: false,
        corner: ScrollCorner::Auto,
    }
}

fn draw(b: Scrollbars<'_>, scale: f32) -> Pixels {
    let area = b.border_box;
    rasterize(&DisplayList { items: vec![Item::Scrollbars(Box::new(b))] }, area, scale, Some(WHITE)).unwrap()
}

/// Строки сплошного цвета ползунка в столбце `x`: `(первая, последняя)` каждого отрезка.
fn runs(p: &Pixels, x: u32) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    // Край дуги покрывает средний столбец не полностью, но без видимой разницы.
    let solid = |c: Rgba| c.r == 255 && c.g <= 8;
    for y in (0..p.height()).filter(|&y| p.pixel(x, y).is_some_and(solid)) {
        match out.last_mut() {
            Some(r) if r.1 + 1 == y => r.1 = y,
            _ => out.push((y, y)),
        }
    }
    out
}

/// Окно 929×861 с документом 3000: ползунок 237 px на дорожке 825 px (съёмка Chrome 157, Windows).
#[test]
fn thumb_as_in_chrome() {
    let p = draw(bars(929.0, 861.0), 1.0);
    let r = runs(&p, 921);
    assert_eq!(r[1], (18, 254));
    assert_eq!((r.len(), p.pixel(913, 100), p.pixel(914, 100)), (3, Some(WHITE), Some(YELLOW)));
    let mut b = bars(929.0, 861.0);
    b.vertical = Some(ScrollAxis { total: 3000.0, position: 700.0 });
    let r = runs(&draw(b, 1.0), 921);
    // 18 + trunc(700·(825 − 237)/(3000 − 861)) = 210.
    assert_eq!(r[1], (210, 446));
}

/// Стрелка по съёмке Chrome 157: покрытие цвета темы не дальше 0.12 от снятого.
#[test]
fn arrow_outline_matches_capture() {
    let p = draw(bars(929.0, 861.0), 1.0);
    let captured: [(u32, [f32; 5]); 7] = [
        (5, [0.0, 0.0, 0.0, 0.58, 0.83]),
        (6, [0.0, 0.0, 0.38, 1.0, 1.0]),
        (7, [0.0, 0.09, 0.95, 1.0, 1.0]),
        (8, [0.0, 0.75, 1.0, 1.0, 1.0]),
        (9, [0.45, 1.0, 1.0, 1.0, 1.0]),
        (10, [0.95, 1.0, 1.0, 1.0, 1.0]),
        (11, [0.63, 1.0, 1.0, 1.0, 1.0]),
    ];
    for (y, row) in captured {
        for (i, want) in row.into_iter().enumerate() {
            let got = 1.0 - f32::from(p.pixel(914 + 3 + i as u32, y).unwrap().g) / 255.0;
            assert!((got - want).abs() <= 0.12, "x {} y {y}: снято {want}, у нас {got}", 3 + i);
        }
    }
}

/// Короткая полоса: кнопки пополам, ни дорожки, ни ползунка (scrollbar_theme_aura.cc `ButtonSize`,
/// `TrackRect`); содержимое помещается — ползунка нет.
#[test]
fn no_thumb_without_track_or_overflow() {
    let p = draw(bars(100.0, 30.0), 1.0);
    assert_eq!(p.pixel(92, 14), Some(YELLOW));
    let mut b = bars(100.0, 100.0);
    b.vertical = Some(ScrollAxis { total: 100.0, position: 0.0 });
    let p = draw(b, 1.0);
    assert!((18..82).all(|y| p.pixel(92, y) == Some(YELLOW)));
}

/// Угол цвета дорожки, рамка отодвигает полосы, `left` — вертикальная слева; масштаб 2 — в
/// пикселях устройства.
#[test]
fn corner_border_left_and_scale() {
    let mut b = bars(100.0, 100.0);
    (b.border, b.left) = ([2.0, 3.0, 4.0, 5.0], true);
    b.horizontal = Some(ScrollAxis { total: 3000.0, position: 0.0 });
    let p = draw(b, 2.0);
    for (x, y, c) in [(9, 100, WHITE), (10, 100, YELLOW), (39, 100, YELLOW), (40, 100, WHITE), (10, 191, YELLOW), (10, 192, WHITE), (193, 180, YELLOW), (194, 180, WHITE), (100, 161, WHITE), (100, 162, YELLOW), (20, 3, WHITE), (20, 4, YELLOW)] {
        assert_eq!(p.pixel(x, y), Some(c), "{x},{y}");
    }
}

/// Ручка без полос: угол не закрашен, штрихи rgba(0,0,0,.6) и rgba(255,255,255,.6)
/// (scrollable_area_painter.cc:116).
#[test]
fn resizer_without_bars() {
    let mut b = bars(60.0, 60.0);
    (b.vertical, b.resizer) = (None, true);
    let p = draw(b, 1.0);
    let dark = |x, y| p.pixel(x, y).unwrap().r < 200;
    assert!((49..60).any(|x| (49..60).any(|y| dark(x, y))));
    assert!((0..60).all(|i| !dark(i, 45) && !dark(45, i)));
    assert_eq!(p.pixel(47, 47), Some(WHITE));
}

/// Уголок рядом со своими частями: место вычтено и при одной полосе, заливку темы он получает, только если
/// сам не нарисован; ручка темы — в размер уголка своих полос (`CornerRect`, paint_layer_scrollable_area.cc:317,
/// `PaintScrollCorner`, `PaintResizer`, scrollable_area_painter.cc:399, 43, Chrome 157).
#[test]
fn corner_shared_with_own_parts() {
    for (corner, want) in [(ScrollCorner::Filled, YELLOW), (ScrollCorner::Bare, WHITE)] {
        let mut b = bars(60.0, 60.0);
        b.corner = corner;
        let p = draw(b, 1.0);
        assert_eq!((p.pixel(46, 44), p.pixel(46, 58)), (Some(YELLOW), Some(want)), "{corner:?}");
    }
    let mut b = bars(60.0, 60.0);
    (b.vertical, b.resizer, b.corner) = (None, true, ScrollCorner::Sized(10.0, 8.0));
    let p = draw(b, 1.0);
    let marked: Vec<_> = (0..60).flat_map(|x| (0..60).map(move |y| (x, y))).filter(|&(x, y)| p.pixel(x, y) != Some(WHITE)).collect();
    assert!(!marked.is_empty() && marked.iter().all(|&(x, y)| x >= 50 && y >= 52), "{marked:?}");
}
