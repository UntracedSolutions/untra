//! Рисование окна `--show`: свойства по пикселям и эталонные картинки (`tests/data/show`).

use untra_gfx::RasterError;
use untra_gfx::show::{Held, Marks, Painter, RawFrame, Ring, RingButton, Scene};

const PAGE: [u8; 3] = [255, 255, 255];
const VIEWPORT: (f32, f32) = (400.0, 300.0);
const EMPTY: Scene<'static> = Scene { page: None, viewport: VIEWPORT, cursor: None, trail: &[], rings: &[], page_id: 0, scale: 1.0, marks: NONE };
const NONE: Marks<'static> = Marks { status: "", typed: "", scroll: None, held: None };

fn page(width: u32, height: u32, color: impl Fn(u32, u32) -> [u8; 3]) -> RawFrame {
    let bgra = (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).flat_map(|(x, y)| {
        let [r, g, b] = color(x, y);
        [b, g, r, 255]
    });
    RawFrame { width, height, bgra: bgra.collect() }
}

fn white() -> RawFrame {
    page(400, 300, |_, _| PAGE)
}

fn px(f: &RawFrame, x: u32, y: u32) -> [u8; 3] {
    let i = (y as usize * f.width as usize + x as usize) * 4;
    assert_eq!(f.bgra[i + 3], 255, "непрозрачная ({x},{y})");
    [f.bgra[i + 2], f.bgra[i + 1], f.bgra[i]]
}

/// Пиксели, которые в двух картинках разные.
fn changed(a: &RawFrame, b: &RawFrame) -> Vec<(u32, u32)> {
    assert_eq!((a.width, a.height), (b.width, b.height));
    (0..a.height).flat_map(|y| (0..a.width).map(move |x| (x, y))).filter(|&(x, y)| px(a, x, y) != px(b, x, y)).collect()
}

fn dark(c: [u8; 3]) -> bool {
    c.iter().all(|&v| v < 90)
}

/// Размеры окна: пропорции viewport 1280x720 и близкие к ним, с дробным отношением по обеим осям.
const SIZES: [(u32, u32); 7] = [(929, 861), (928, 861), (1, 1), (2560, 1373), (1279, 719), (1281, 721), (3, 700)];

/// Кадр размером с окно — пиксели без изменений.
#[test]
fn page_of_the_window_size_is_copied() {
    let src = page(401, 299, |x, y| [(x % 256) as u8, (y % 256) as u8, 7]);
    assert_eq!(Painter::new().compose(&Scene { page: Some(&src), ..EMPTY }, 401, 299), src);
}

/// Полей нет ни при каком округлении: белая страница — белая вся картинка.
#[test]
fn white_page_leaves_no_margins() {
    for (pw, ph) in [(1280, 720), (929, 861), (400, 300), (1, 1)] {
        let src = page(pw, ph, |_, _| PAGE);
        for (w, h) in SIZES {
            let f = Painter::new().compose(&Scene { page: Some(&src), ..EMPTY }, w, h);
            assert_eq!((f.width, f.height, f.bgra.len()), (w, h, (w * h * 4) as usize));
            let other = f.bgra.as_chunks::<4>().0.iter().filter(|c| **c != [255; 4]).count();
            assert_eq!(other, 0, "{pw}x{ph} -> {w}x{h}: не белых пикселей");
        }
    }
}

/// Рамка страницы в 1 px видна с каждой стороны окна по всей длине; в углах цвета двух сторон смешаны.
#[test]
fn page_border_reaches_every_edge() {
    let src = page(1280, 720, |x, y| match (x, y) {
        (_, 0) => [255, 0, 0],
        (_, 719) => [0, 160, 0],
        (0, _) => [0, 0, 255],
        (1279, _) => [200, 0, 200],
        _ => PAGE,
    });
    for (w, h) in [(929, 861), (928, 861), (2560, 1373), (1279, 719), (1281, 721), (700, 394)] {
        let f = Painter::new().compose(&Scene { page: Some(&src), ..EMPTY }, w, h);
        // Каналы: сильный у цвета стороны (на тёмном поле мал) и слабый (на белом велик).
        let shown = |x, y, strong: usize, weak: usize| px(&f, x, y)[strong] > 150 && px(&f, x, y)[weak] < 160;
        assert!((2..w - 2).all(|x| shown(x, 0, 0, 1)), "{w}x{h} сверху");
        assert!((2..w - 2).all(|x| shown(x, h - 1, 1, 0)), "{w}x{h} снизу");
        assert!((2..h - 2).all(|y| shown(0, y, 2, 0)), "{w}x{h} слева");
        assert!((2..h - 2).all(|y| shown(w - 1, y, 0, 1)), "{w}x{h} справа");
    }
}

/// Углы `viewport` — углы картинки: дуга кольца пересекает края на одном расстоянии от каждого угла.
#[test]
fn viewport_corners_are_picture_corners() {
    let (w, h) = (929, 861);
    let src = page(w, h, |_, _| PAGE);
    let plain = Scene { page: Some(&src), viewport: (1280.0, 720.0), ..EMPTY };
    let mut p = Painter::new();
    let base = p.compose(&plain, w, h);
    let mut reach = |x: f32, y: f32| {
        let ring = [Ring { x, y, age: 0.5, button: RingButton::Left }];
        let drawn = changed(&base, &p.compose(&Scene { rings: &ring, ..plain }, w, h));
        let (cx, cy) = (if x == 0.0 { 0 } else { w - 1 }, if y == 0.0 { 0 } else { h - 1 });
        let along = |on_edge: fn(&(u32, u32)) -> u32, across: fn(&(u32, u32)) -> u32, edge: u32, corner: u32| {
            drawn.iter().filter(|d| on_edge(d) == edge).map(|d| across(d).abs_diff(corner)).max().unwrap()
        };
        [along(|d| d.1, |d| d.0, cy, cx), along(|d| d.0, |d| d.1, cx, cy)]
    };
    let corners = [reach(0.0, 0.0), reach(1280.0, 0.0), reach(0.0, 720.0), reach(1280.0, 720.0)];
    // Радиус 14.5 и половина линии 1.5 (белая кайма на белом не видна): пиксели 0..=15 от угла.
    assert_eq!(corners, [[15, 15]; 4]);
    let tip = p.compose(&Scene { cursor: Some((0.0, 0.0)), ..plain }, w, h);
    assert!(dark(px(&tip, 0, 0)));
}

/// По каждой оси своё отношение: точка страницы — там же, где её пиксель.
#[test]
fn marks_follow_the_page_on_both_axes() {
    let src = page(400, 300, |x, y| if (200..204).contains(&x) && (60..64).contains(&y) { [255, 0, 0] } else { PAGE });
    let plain = Scene { page: Some(&src), ..EMPTY };
    let mut p = Painter::new();
    let (w, h) = (800, 300);
    let base = p.compose(&plain, w, h);
    assert_eq!(px(&base, 403, 61), [255, 0, 0]);
    let f = p.compose(&Scene { cursor: Some((201.0, 61.0)), ..plain }, w, h);
    let drawn = changed(&base, &f);
    assert!(dark(px(&f, 402, 61)) && drawn.iter().all(|&(x, y)| x >= 401 && y >= 60));
}

/// Остриё — в пикселе точки: он тёмный, а слева и выше курсор ничего не рисует.
#[test]
fn cursor_tip_is_at_the_point() {
    let src = white();
    let plain = Scene { page: Some(&src), ..EMPTY };
    for (w, h, scale) in [(400, 300, 1.0), (200, 150, 0.5), (800, 600, 2.0)] {
        for (x, y) in [(100.0, 80.0), (101.0, 33.0), (240.0, 200.0)] {
            let mut p = Painter::new();
            let base = p.compose(&plain, w, h);
            let f = p.compose(&Scene { cursor: Some((x, y)), ..plain }, w, h);
            let tip = ((x * scale) as u32, (y * scale) as u32);
            assert!(dark(px(&f, tip.0, tip.1)), "{scale} {tip:?}: {:?}", px(&f, tip.0, tip.1));
            let drawn = changed(&base, &f);
            // Сглаживание обводки задевает соседний пиксель, не дальше.
            assert!(drawn.iter().all(|&(px, py)| px + 1 >= tip.0 && py + 1 >= tip.1), "{scale} {tip:?}");
            assert_eq!(px(&f, tip.0 + 3, tip.1 + 9), PAGE, "внутри белый");
            // Размер стрелки от масштаба страницы не зависит.
            let far = (drawn.iter().map(|d| d.0).max().unwrap() - tip.0, drawn.iter().map(|d| d.1).max().unwrap() - tip.1);
            assert!((14..=17).contains(&far.0) && (22..=25).contains(&far.1), "{scale} {far:?}");
        }
    }
}

#[test]
fn ring_grows_fades_and_shows_the_button() {
    let src = white();
    let plain = Scene { page: Some(&src), ..EMPTY };
    let mut p = Painter::new();
    let base = p.compose(&plain, 400, 300);
    let mut ring = |age: f32, button| {
        let f = p.compose(&Scene { rings: &[Ring { x: 200.0, y: 150.0, age, button }], ..plain }, 400, 300);
        let drawn = changed(&base, &f);
        let radius = drawn.iter().map(|d| d.0.abs_diff(200)).max().unwrap_or(0);
        // Самый тёмный из каналов на луче вправо: чем слабее кольцо, тем он светлее.
        let ink = (200..240).map(|x| px(&f, x, 150)).min_by_key(|c| c.iter().min().copied()).unwrap();
        (radius, ink)
    };
    let steps = [0.0, 0.3, 0.6, 0.9].map(|age| ring(age, RingButton::Left));
    assert!(steps.windows(2).all(|s| s[0].0 < s[1].0), "растёт: {steps:?}");
    assert!(steps.windows(2).all(|s| s[0].1.iter().min() < s[1].1.iter().min()), "гаснет: {steps:?}");
    assert_eq!(ring(1.0, RingButton::Left).0, 0);
    assert_eq!(ring(1e30, RingButton::Left).0, 0);
    let [left, right, other] = [RingButton::Left, RingButton::Right, RingButton::Other].map(|b| ring(0.2, b).1);
    assert!(left[2] > left[0] && right[0] > right[2] && other[1] > other[0] && other[1] > other[2], "{left:?} {right:?} {other:?}");
}

#[test]
fn trail_fades_linearly_between_given_points_only() {
    let src = white();
    let plain = Scene { page: Some(&src), ..EMPTY };
    let mut p = Painter::new();
    let base = p.compose(&plain, 400, 300);
    let mut green = |age: f32| {
        let trail = [(50.0, 100.5, age), (350.0, 100.5, age)];
        let f = p.compose(&Scene { trail: &trail, ..plain }, 400, 300);
        assert!(changed(&base, &f).iter().all(|&(x, y)| (49..=350).contains(&x) && (98..=102).contains(&y)), "только отрезок");
        f32::from(px(&f, 200, 100)[1])
    };
    let [full, half, gone] = [green(0.0), green(0.5), green(1.0)];
    assert_eq!(gone, 255.0);
    assert!(((full + gone) / 2.0 - half).abs() <= 2.0, "{full} {half} {gone}");
    // Одна точка следа не даёт; погасшие и нечисловые — тоже.
    for trail in [&[(50.0, 50.0, 0.0)][..], &[(0.0, 0.0, 1.0), (90.0, 90.0, 7.0)], &[(0.0, 0.0, f32::NAN), (90.0, 90.0, f32::NAN)]] {
        assert_eq!(changed(&base, &p.compose(&Scene { trail, ..plain }, 400, 300)), []);
    }
}

/// Тот же номер кадра в том же размере второй раз не растягивается: подменённое содержимое не видно.
#[test]
fn fitted_page_is_kept_by_page_id_and_size() {
    let (one, two) = (page(800, 600, |x, _| [x as u8, 0, 0]), page(800, 600, |_, y| [0, y as u8, 0]));
    let small = page(400, 150, |_, _| [9, 9, 9]);
    let show = |p: &mut Painter, src, page_id, w| {
        let cursor = Some((f32::from(w as u16) / 4.0, 20.0));
        p.compose(&Scene { page: Some(src), page_id, cursor, ..EMPTY }, w, 300)
    };
    let fresh = |src, w| show(&mut Painter::new(), src, 1, w);
    let mut p = Painter::new();
    assert_eq!(show(&mut p, &one, 1, 400), fresh(&one, 400));
    assert_eq!(show(&mut p, &two, 1, 400), fresh(&one, 400), "тот же номер — из кеша");
    assert_eq!(show(&mut p, &two, 2, 400), fresh(&two, 400), "другой номер");
    assert_eq!(show(&mut p, &one, 2, 300), fresh(&one, 300), "другой размер окна");
    assert_eq!(show(&mut p, &small, 2, 300), fresh(&small, 300), "другой размер кадра");
}

/// Масштаб окна меняет только отметки.
#[test]
fn window_scale_grows_marks_only() {
    let src = white();
    let mut p = Painter::new();
    // Ширина стрелки и кольца, толщина следа при масштабе.
    let mut measure = |scale: f32| {
        let plain = Scene { page: Some(&src), scale, ..EMPTY };
        let base = p.compose(&plain, 400, 300);
        assert_eq!(base, src, "страница от масштаба не зависит");
        let mut span = |scene: Scene<'_>, axis: fn(&(u32, u32)) -> u32| {
            let drawn: Vec<u32> = changed(&base, &p.compose(&scene, 400, 300)).iter().map(axis).collect();
            (drawn.iter().max().unwrap() - drawn.iter().min().unwrap() + 1) as f32
        };
        let ring = [Ring { x: 200.0, y: 150.0, age: 0.5, button: RingButton::Left }];
        let trail = [(50.0, 150.0, 0.0), (350.0, 150.0, 0.0)];
        [
            span(Scene { cursor: Some((100.0, 100.0)), ..plain }, |d| d.0),
            span(Scene { rings: &ring, ..plain }, |d| d.0),
            span(Scene { trail: &trail, ..plain }, |d| d.1),
        ]
    };
    let (one, two) = (measure(1.0), measure(2.0));
    // Вдвое — с точностью до целых пикселей: края сглажены.
    assert!(one.iter().zip(two).all(|(a, b)| (b - a * 2.0).abs() <= 3.0), "{one:?} {two:?}");
    for bad in [f32::NAN, f32::INFINITY, 0.0, -2.0] {
        assert_eq!(measure(bad), one, "{bad}");
    }
}

/// Прямоугольник изменённых пикселей: слева, сверху, справа, снизу; ничего не изменилось — `None`.
fn bounds(drawn: &[(u32, u32)]) -> Option<[u32; 4]> {
    let (x, y) = (|| drawn.iter().map(|d| d.0), || drawn.iter().map(|d| d.1));
    Some([x().min()?, y().min()?, x().max()?, y().max()?])
}

/// Место отметок `marks` на белой странице 800x600; курсор, если есть, вычтен.
fn placed(cursor: Option<(f32, f32)>, scale: f32, marks: Marks<'_>) -> Option<[u32; 4]> {
    let src = page(800, 600, |_, _| PAGE);
    let plain = Scene { page: Some(&src), viewport: (800.0, 600.0), cursor, scale, ..EMPTY };
    let mut p = Painter::new();
    let base = p.compose(&plain, 800, 600);
    bounds(&changed(&base, &p.compose(&Scene { marks, ..plain }, 800, 600)))
}

/// Плашки: высота и отступы — целые пиксели при любом масштабе, поэтому края резкие.
#[test]
fn plates_are_sharp_at_every_scale() {
    let src = page(800, 600, |_, _| PAGE);
    for (scale, margin, high) in [(1.0, 8, 24), (1.25, 10, 30), (1.5, 12, 36), (2.0, 16, 48)] {
        let marks = Marks { status: "загрузка — https://h.test/", ..NONE };
        let [left, top, right, bottom] = placed(None, scale, marks).expect("плашка");
        assert_eq!((left, top, bottom + 1 - top), (margin, margin, high), "{scale}");
        let scene = Scene { page: Some(&src), viewport: (800.0, 600.0), scale, marks, ..EMPTY };
        let f = Painter::new().compose(&scene, 800, 600);
        let middle = (left + right) / 2;
        // Край плашки — сразу за белым пикселем страницы, без размытого между ними.
        assert_eq!(px(&f, middle, top - 1), PAGE, "{scale}");
        let edge = px(&f, middle, top);
        assert!(edge.iter().all(|&c| c < 140), "{scale} {edge:?}");
        assert_eq!(edge, px(&f, middle + 1, top), "{scale}");
        // Буквы светлые на тёмном.
        let light = (left + 4..right - 4).flat_map(|x| (top + 4..bottom - 4).map(move |y| (x, y))).filter(|&(x, y)| px(&f, x, y)[0] > 200).count();
        assert!(light > 50, "{scale}: светлых пикселей {light}");
    }
}

#[test]
fn typed_plate_stays_by_the_cursor_and_inside_the_window() {
    let typed = Marks { typed: "«привет» [Enter]", ..NONE };
    let [left, top, ..] = placed(Some((300.0, 200.0)), 1.0, typed).expect("плашка");
    assert_eq!((left, top), (300, 228));
    for at in [(799.0, 599.0), (0.0, 0.0), (799.0, 0.0), (0.0, 599.0), (5000.0, -5000.0)] {
        let [left, top, right, bottom] = placed(Some(at), 1.5, typed).expect("плашка");
        assert!(left >= 12 && top >= 12 && right < 788 && bottom < 588, "{at:?}: {left} {top} {right} {bottom}");
    }
    // Без курсора и у курсора под верхней плашкой — ниже неё.
    let both = Marks { status: "загрузка", ..typed };
    for at in [None, Some((20.0, -20.0))] {
        let [_, top, _, bottom] = placed(at, 1.0, both).expect("плашки");
        assert_eq!((top, bottom + 1), (8, 8 + 24 + 4 + 24), "{at:?}");
    }
}

/// Длинная строка не выходит за окно: у адреса видно начало, у набора — конец.
#[test]
fn long_plates_are_cut() {
    let (a, b) = ("i".repeat(400), "W".repeat(400));
    let (start, end) = (format!("{a}{b}"), format!("{b}{a}"));
    let shown = |status, typed| {
        let marks = Marks { status, typed, ..NONE };
        let [left, _, right, _] = placed(None, 1.0, marks).expect("плашка");
        assert!(left == 8 && right < 792, "{left} {right}");
        let src = page(800, 600, |_, _| PAGE);
        Painter::new().compose(&Scene { page: Some(&src), viewport: (800.0, 600.0), marks, ..EMPTY }, 800, 600)
    };
    // Видно одно и то же начало (конец) — картинки равны, хотя дальше строки разные.
    assert_eq!(shown(&start, ""), shown(&a, ""));
    assert_eq!(shown("", &end), shown("", &a));
    assert_ne!(shown(&start, ""), shown(&end, ""));
}

#[test]
fn scroll_arrow_points_the_way() {
    let src = page(800, 600, |_, _| PAGE);
    let at = |cursor, way| {
        let marks = Marks { scroll: Some(way), ..NONE };
        let place = placed(cursor, 1.0, marks);
        let scene = Scene { page: Some(&src), viewport: (800.0, 600.0), cursor, marks, ..EMPTY };
        (place, Painter::new().compose(&scene, 800, 600))
    };
    assert_eq!(at(None, (0, 0)).0, None);
    // Без курсора — посередине окна по ширине.
    for (dx, dy) in [(0, 1), (0, -1), (1, 0), (-1, 0)] {
        let (place, f) = at(None, (dx, dy));
        let [left, top, right, bottom] = place.expect("стрелка");
        assert!(left.abs_diff(388) <= 1 && right.abs_diff(411) <= 1 && top.abs_diff(300) <= 1 && bottom.abs_diff(323) <= 1, "{place:?}");
        // Впереди наконечник: в стороне от оси он светлый, позади там же — фон кружка.
        let side = |along: i32, across: i32| {
            let (x, y) = (400 + i32::from(dx) * along - i32::from(dy) * across, 312 + i32::from(dy) * along + i32::from(dx) * across);
            px(&f, x as u32, y as u32)[0]
        };
        for across in [-2, 2] {
            assert!(side(2, across) > 150 && side(-5, across * 2) < 90, "{dx} {dy}: {} {}", side(2, across), side(-5, across * 2));
        }
    }
    // У правого края — слева от курсора, целиком в окне.
    let [left, _, right, _] = at(Some((790.0, 300.0)), (0, 1)).0.expect("стрелка");
    assert!(left >= 747 && right < 790, "{left} {right}");
    let [left, _, right, _] = at(Some((300.0, 300.0)), (0, 1)).0.expect("стрелка");
    assert!(left >= 317 && right <= 342, "{left} {right}");
}

#[test]
fn held_button_ties_the_press_to_the_cursor() {
    let src = page(800, 600, |_, _| PAGE);
    let show = |button, cursor| {
        let marks = Marks { held: Some(Held { x: 100.0, y: 300.5, button }), ..NONE };
        Painter::new().compose(&Scene { page: Some(&src), viewport: (800.0, 600.0), cursor, marks, ..EMPTY }, 800, 600)
    };
    let [left, right] = [RingButton::Left, RingButton::Right].map(|b| show(b, Some((500.0, 300.5))));
    for x in [100, 200, 300, 480] {
        let (l, r) = (px(&left, x, 300), px(&right, x, 300));
        assert!(l[2] > l[0] && r[0] > r[2], "{x}: {l:?} {r:?}");
    }
    // Мышь на месте: точка и кольцо вокруг неё, линии нет.
    let still = show(RingButton::Left, Some((100.0, 300.5)));
    assert_eq!(px(&still, 130, 300), PAGE);
    assert_ne!(px(&still, 90, 300), PAGE);
}

#[test]
fn extremes_do_not_panic() {
    let src = white();
    let bad = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, f32::MIN, -1.0, 0.0];
    let trail: Vec<_> = bad.iter().flat_map(|&a| bad.iter().map(move |&b| (a, b, b))).collect();
    let rings: Vec<_> = trail.iter().map(|&(x, y, age)| Ring { x, y, age, button: RingButton::Other }).collect();
    let broken = RawFrame { width: 400, height: 300, bgra: vec![0; 5] };
    let mut p = Painter::new();
    for page in [None, Some(&src), Some(&broken), Some(&RawFrame::default())] {
        for viewport in [VIEWPORT, (0.0, 0.0), (f32::NAN, 1.0), (f32::INFINITY, 1.0), (1e-30, 1e30)] {
            for (w, h) in [(0, 0), (0, 50), (1, 1), (1, 500), (500, 1), (2, 89), (300, 200)] {
                let scene = Scene { page, viewport, cursor: Some((400.0, 300.0)), trail: &trail, rings: &rings, ..EMPTY };
                let f = p.compose(&scene, w, h);
                assert_eq!((f.width, f.height, f.bgra.len()), (w, h, (w * h * 4) as usize));
                assert!(f.bgra.as_chunks::<4>().0.iter().all(|c| c[3] == 255));
            }
        }
    }
    let long = "я".repeat(300);
    for scale in [f32::MIN_POSITIVE, 0.01, 1.0, 1000.0, f32::MAX] {
        for (x, y) in trail.iter().map(|p| (p.0, p.1)) {
            let marks = Marks { status: &long, typed: "\u{0}\n\u{202e}", scroll: Some((i8::MIN, i8::MAX)), held: Some(Held { x, y, button: RingButton::Other }) };
            for (w, h) in [(1, 1), (2, 89), (89, 2), (120, 60)] {
                let f = p.compose(&Scene { cursor: Some((y, x)), marks, scale, ..EMPTY }, w, h);
                assert!(f.bgra.as_chunks::<4>().0.iter().all(|c| c[3] == 255));
            }
        }
        let scene = Scene { page: Some(&src), cursor: Some((5.0, 5.0)), rings: &rings, scale, ..EMPTY };
        assert_eq!(p.compose(&scene, 300, 200).bgra.len(), 300 * 200 * 4);
    }
    assert_eq!(p.compose(&EMPTY, u32::MAX, u32::MAX), RawFrame::default());
    assert_eq!(RawFrame::default().encode_png(), Err(RasterError::Empty));
    assert_eq!(broken.encode_png(), Err(RasterError::Encode));
}

/// Страница-образец: шапка, текстовые полосы, кнопка.
fn sample(width: u32, height: u32) -> RawFrame {
    page(width, height, |x, y| match (x * 400 / width, y * 300 / height) {
        (_, 0..40) => [0x24, 0x5b, 0x9e],
        (30..150, 200..235) => [0x2d, 0xa4, 0x4e],
        (30..330, y @ 60..180) if y % 20 < 9 => [0xc4, 0xc9, 0xd0],
        _ => PAGE,
    })
}

/// `None` — совпало побайтно; иначе полученное записано во временный каталог.
fn differs(name: &str, scene: &Scene<'_>, width: u32, height: u32) -> Option<String> {
    let png = Painter::new().compose(scene, width, height).encode_png().unwrap();
    let path = format!("{}/tests/data/show/{name}.png", env!("CARGO_MANIFEST_DIR"));
    if std::fs::read(&path).ok().as_deref() == Some(&png[..]) {
        return None;
    }
    let actual = std::env::temp_dir().join(format!("untra-show-{name}.png"));
    std::fs::write(&actual, &png).unwrap();
    Some(format!("{path} расходится с {}", actual.display()))
}

#[test]
fn matches_reference_pictures() {
    let trail = [(300.0, 70.0, 0.95), (260.0, 85.0, 0.75), (215.0, 120.0, 0.5), (160.0, 170.0, 0.25), (100.0, 215.0, 0.0)];
    let ring = |x, y, age, button| Ring { x, y, age, button };
    let rings = [ring(100.0, 215.0, 0.4, RingButton::Left), ring(250.0, 230.0, 0.4, RingButton::Right), ring(340.0, 230.0, 0.4, RingButton::Other)];
    let src = sample(400, 300);
    let scene = Scene { page: Some(&src), cursor: Some((100.0, 215.0)), trail: &trail, rings: &rings, ..EMPTY };
    let no_page = Scene { page: None, trail: &[], rings: &[], ..scene };
    let wrong: Vec<String> = [
        differs("full", &scene, 400, 300),
        differs("half", &scene, 200, 150),
        differs("dpi-150", &Scene { scale: 1.5, ..scene }, 600, 450),
        differs("no-page", &no_page, 400, 300),
    ]
    .into_iter()
    .flatten()
    .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Цена картинки 1920x1080: `cargo test --release -p untra-gfx --test it show::compose_cost -- --ignored --nocapture`.
#[test]
#[ignore = "замер времени"]
fn compose_cost() {
    let trail: Vec<_> = (0..64).map(|i| (100.0 + i as f32 * 5.0, 200.0 + i as f32, 1.0 - i as f32 / 64.0)).collect();
    let rings = [Ring { x: 420.0, y: 260.0, age: 0.5, button: RingButton::Left }];
    let mut p = Painter::new();
    for (name, w, h) in [("кадр по размеру", 1920, 1080), ("кадр 2560x1440", 2560, 1440), ("кадр 1280x720", 1280, 720)] {
        let src = sample(w, h);
        let viewport = (w as f32, h as f32);
        let scene = Scene { page: Some(&src), viewport, cursor: Some((415.0, 263.0)), trail: &trail, rings: &rings, ..EMPTY };
        // Новый кадр — новый номер; повтор — тот же номер, страница из кеша.
        for (kind, step) in [("новый кадр", 1), ("повтор", 0)] {
            let mut ms: Vec<f64> = (0..50)
                .map(|i| {
                    let scene = Scene { page_id: i * step, ..scene };
                    let t = std::time::Instant::now();
                    std::hint::black_box(p.compose(&scene, 1920, 1080));
                    t.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            println!("compose 1920x1080, {name}, {kind}: медиана {:.2} мс, худший {:.2} мс", ms[25], ms[49]);
        }
    }
}
