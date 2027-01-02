use untra_gfx::{
    Border, BorderStyle, Contour, DisplayList, FontQuery, Fonts, Item, MAX_SIDE, Pixels, Radii, RasterError, Rect, Rgba,
    Spacing, Surface, encode_jpeg, encode_png, rasterize,
};

const WHITE: Rgba = Rgba::new(255, 255, 255, 255);
const BLACK: Rgba = Rgba::new(0, 0, 0, 255);
const RED: Rgba = Rgba::new(255, 0, 0, 255);
const GREEN: Rgba = Rgba::new(0, 255, 0, 255);
const BLUE: Rgba = Rgba::new(0, 0, 255, 255);
const YELLOW: Rgba = Rgba::new(255, 255, 0, 255);

fn profile_fonts() -> untra_profile::types::Fonts {
    crate::testfonts::setup();
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/linux-x64-cft157-ref.json"
    ))
    .unwrap();
    untra_profile::load(&text).unwrap().fonts
}

fn list(items: Vec<Item<'_>>) -> DisplayList<'_> {
    DisplayList { items }
}

fn draw(items: Vec<Item<'_>>, w: f32, h: f32, scale: f32) -> Pixels {
    rasterize(&list(items), Rect::new(0.0, 0.0, w, h), scale, Some(WHITE)).unwrap()
}

fn px(p: &Pixels, x: u32, y: u32) -> Rgba {
    p.pixel(x, y).unwrap()
}

fn border(rect: Rect, widths: [f32; 4], colors: [Rgba; 4], styles: [BorderStyle; 4]) -> Item<'static> {
    Item::Border(Border { rect, widths, colors, styles })
}

#[test]
fn fill_and_size() {
    let p = draw(vec![Item::Fill { rect: Rect::new(2.0, 2.0, 4.0, 4.0), color: RED }], 10.0, 10.0, 1.0);
    assert_eq!((p.width(), p.height(), p.data().len()), (10, 10, 400));
    for (x, y, c) in [(2, 2, RED), (5, 5, RED), (1, 2, WHITE), (6, 5, WHITE), (5, 6, WHITE), (0, 0, WHITE)] {
        assert_eq!(px(&p, x, y), c, "({x},{y})");
    }
    assert!(p.pixel(10, 0).is_none());
    let p = rasterize(&DisplayList::default(), Rect::new(3.0, 4.0, 10.4, 7.6), 2.0, None).unwrap();
    assert_eq!((p.width(), p.height()), (21, 15));
    assert!(p.data().iter().all(|&b| b == 0), "прозрачный фон");
}

#[test]
fn clip_area_offset() {
    // Область снимка сдвигает координаты страницы.
    let items = vec![Item::Fill { rect: Rect::new(100.0, 50.0, 2.0, 2.0), color: BLUE }];
    let p = rasterize(&list(items), Rect::new(99.0, 49.0, 4.0, 4.0), 1.0, Some(WHITE)).unwrap();
    assert_eq!(px(&p, 1, 1), BLUE);
    assert_eq!(px(&p, 2, 2), BLUE);
    assert_eq!(px(&p, 0, 0), WHITE);
    assert_eq!(px(&p, 3, 3), WHITE);
}

#[test]
fn limits_and_errors() {
    let empty = DisplayList::default();
    let r = |w, h| Rect::new(0.0, 0.0, w, h);
    assert_eq!(rasterize(&empty, r(0.0, 10.0), 1.0, None), Err(RasterError::Empty));
    assert_eq!(rasterize(&empty, r(0.4, 10.0), 1.0, None), Err(RasterError::Empty));
    assert_eq!(rasterize(&empty, r(f32::NAN, 10.0), 1.0, None), Err(RasterError::Empty));
    assert_eq!(rasterize(&empty, r(10.0, 10.0), 0.0, None), Err(RasterError::BadScale));
    assert_eq!(rasterize(&empty, r(10.0, 10.0), f32::INFINITY, None), Err(RasterError::BadScale));
    let side = MAX_SIDE as f32;
    assert!(matches!(rasterize(&empty, r(side + 1.0, 1.0), 1.0, None), Err(RasterError::TooLarge { .. })));
    assert!(matches!(rasterize(&empty, r(side / 2.0 + 1.0, 1.0), 2.0, None), Err(RasterError::TooLarge { .. })));
    assert!(matches!(rasterize(&empty, r(10000.0, 10000.0), 1.0, None), Err(RasterError::TooLarge { .. })));
    assert_eq!(rasterize(&empty, r(side, 1.0), 1.0, None).unwrap().width(), MAX_SIDE);
    let bad = list(vec![Item::PopClip]);
    assert_eq!(rasterize(&bad, r(4.0, 4.0), 1.0, None), Err(RasterError::Unbalanced));
    let bad = list(vec![Item::PushClip(r(1.0, 1.0)), Item::PopOpacity]);
    assert_eq!(rasterize(&bad, r(4.0, 4.0), 1.0, None), Err(RasterError::Unbalanced));
}

#[test]
fn solid_border_uniform() {
    let s = [BorderStyle::Solid; 4];
    let p = draw(vec![border(Rect::new(0.0, 0.0, 20.0, 20.0), [2.0; 4], [BLACK; 4], s)], 20.0, 20.0, 1.0);
    for (x, y) in [(0, 0), (1, 10), (19, 10), (10, 18), (19, 19)] {
        assert_eq!(px(&p, x, y), BLACK, "({x},{y})");
    }
    for (x, y) in [(2, 2), (10, 10), (17, 17)] {
        assert_eq!(px(&p, x, y), WHITE, "({x},{y})");
    }
    // Полупрозрачная рамка не темнеет в углах.
    let half = Rgba::new(0, 0, 0, 128);
    let p = draw(vec![border(Rect::new(0.0, 0.0, 20.0, 20.0), [2.0; 4], [half; 4], s)], 20.0, 20.0, 1.0);
    assert_eq!(px(&p, 0, 0), px(&p, 10, 0));
    assert!(px(&p, 0, 0).r > 100 && px(&p, 0, 0).r < 160);
}

#[test]
fn border_sides_widths_colors_and_miters() {
    let s = [BorderStyle::Solid; 4];
    // верх 4 красный, право 2 зелёный, низ 6 синий, лево 8 жёлтый.
    let b = border(Rect::new(0.0, 0.0, 40.0, 40.0), [4.0, 2.0, 6.0, 8.0], [RED, GREEN, BLUE, YELLOW], s);
    let p = draw(vec![b], 40.0, 40.0, 1.0);
    for (x, y, c) in [
        (20, 0, RED),
        (20, 3, RED),
        (20, 4, WHITE),
        (39, 20, GREEN),
        (38, 20, GREEN),
        (37, 20, WHITE),
        (20, 39, BLUE),
        (20, 34, BLUE),
        (20, 33, WHITE),
        (0, 20, YELLOW),
        (7, 20, YELLOW),
        (8, 20, WHITE),
        // Стык по диагонали от внешнего угла (0,0) к внутреннему (8,4).
        (7, 0, RED),
        (0, 3, YELLOW),
        // Угол (40,40)-(38,34): узкая правая сторона и широкий низ.
        (39, 34, GREEN),
        (38, 39, BLUE),
    ] {
        assert_eq!(px(&p, x, y), c, "({x},{y})");
    }
}

#[test]
fn dashed_dotted_double() {
    let none = BorderStyle::None;
    let row = |p: &Pixels, y: u32| (0..p.width()).map(|x| px(p, x, y)).collect::<Vec<_>>();
    for style in [BorderStyle::Dashed, BorderStyle::Dotted] {
        let b = border(Rect::new(0.0, 0.0, 100.0, 10.0), [2.0, 0.0, 0.0, 0.0], [BLACK; 4], [style, none, none, none]);
        let p = draw(vec![b], 100.0, 10.0, 1.0);
        let top = row(&p, 0);
        let dark = top.iter().filter(|c| c.r < 128).count();
        assert!(dark > 20 && dark < 80, "{style:?}: {dark}");
        assert_eq!(top[0], BLACK, "{style:?}: начало штриха");
        assert_eq!(top[99], BLACK, "{style:?}: конец штриха");
        assert!(row(&p, 2).iter().all(|&c| c == WHITE), "{style:?}");
    }
    let b = border(Rect::new(0.0, 0.0, 40.0, 40.0), [6.0; 4], [BLACK; 4], [BorderStyle::Double; 4]);
    let p = draw(vec![b], 40.0, 40.0, 1.0);
    let col: Vec<Rgba> = (0..8).map(|y| px(&p, 20, y)).collect();
    assert_eq!(col, [BLACK, BLACK, WHITE, WHITE, BLACK, BLACK, WHITE, WHITE]);
    // double тоньше 3 px — сплошная.
    let b = border(Rect::new(0.0, 0.0, 10.0, 10.0), [2.0; 4], [BLACK; 4], [BorderStyle::Double; 4]);
    let p = draw(vec![b], 10.0, 10.0, 1.0);
    assert_eq!((px(&p, 5, 0), px(&p, 5, 1), px(&p, 5, 2)), (BLACK, BLACK, WHITE));
}

#[test]
fn clip_and_opacity() {
    let all = Rect::new(0.0, 0.0, 10.0, 10.0);
    let p = draw(
        vec![Item::PushClip(Rect::new(0.0, 0.0, 5.0, 10.0)), Item::Fill { rect: all, color: RED }, Item::PopClip],
        10.0,
        10.0,
        1.0,
    );
    assert_eq!((px(&p, 4, 5), px(&p, 5, 5)), (RED, WHITE));
    // После PopClip клип снят.
    let p = draw(
        vec![Item::PushClip(Rect::new(0.0, 0.0, 5.0, 10.0)), Item::PopClip, Item::Fill { rect: all, color: RED }],
        10.0,
        10.0,
        1.0,
    );
    assert_eq!(px(&p, 9, 5), RED);
    // Непрозрачность группы: перекрытие внутри группы не накапливается.
    let half = vec![
        Item::PushOpacity(0.5),
        Item::Fill { rect: all, color: BLACK },
        Item::Fill { rect: Rect::new(0.0, 0.0, 5.0, 5.0), color: BLACK },
        Item::PopOpacity,
    ];
    let p = draw(half.clone(), 10.0, 10.0, 1.0);
    let c = px(&p, 2, 2);
    // Слой N32 с альфой .5 над белым — 126 и у CfT 157 (`page/tests/it/opacity_paint.rs`).
    assert_eq!(c, Rgba::new(126, 126, 126, 255));
    assert_eq!(c, px(&p, 7, 7));
    let p = rasterize(&list(half), all, 1.0, None).unwrap();
    let c = px(&p, 2, 2);
    assert!((127..=128).contains(&c.a) && c.r == 0, "{c:?}");
}

/// Группа из одной заливки — альфа в краске, из двух — слой: цвета сняты с CfT 157 (ячейка `opacity`
/// в `page/tests/it/transform_paint.tsv`, плитка с одной и с двумя командами группы).
#[test]
fn lone_fill_takes_group_opacity() {
    let all = Rect::new(0.0, 0.0, 10.0, 10.0);
    let fill = Item::Fill { rect: all, color: Rgba::new(0x0a, 0x6c, 0xd6, 255) };
    let p = draw(vec![Item::PushOpacity(0.5), fill.clone(), Item::PopOpacity], 10.0, 10.0, 1.0);
    assert_eq!(px(&p, 5, 5), Rgba::new(0x84, 0xb5, 0xea, 255));
    let p = draw(vec![Item::PushOpacity(0.5), fill.clone(), fill, Item::PopOpacity], 10.0, 10.0, 1.0);
    assert_eq!(px(&p, 5, 5), Rgba::new(0x83, 0xb4, 0xea, 255));
}

#[test]
fn scale_two() {
    let items = vec![Item::Fill { rect: Rect::new(1.0, 1.0, 2.0, 2.0), color: RED }];
    let p = draw(items, 5.0, 5.0, 2.0);
    assert_eq!((p.width(), p.height()), (10, 10));
    for (x, y, c) in [(2, 2, RED), (5, 5, RED), (1, 1, WHITE), (6, 6, WHITE), (6, 2, WHITE)] {
        assert_eq!(px(&p, x, y), c, "({x},{y})");
    }
    let b = border(Rect::new(0.0, 0.0, 5.0, 5.0), [1.0; 4], [BLACK; 4], [BorderStyle::Solid; 4]);
    let p = draw(vec![b], 5.0, 5.0, 2.0);
    assert_eq!((px(&p, 5, 1), px(&p, 5, 2)), (BLACK, WHITE));
}

/// Ограничивающий прямоугольник непустых (не белых) пикселей.
fn ink(p: &Pixels) -> Option<(u32, u32, u32, u32)> {
    let mut b: Option<(u32, u32, u32, u32)> = None;
    for y in 0..p.height() {
        for x in 0..p.width() {
            if px(p, x, y) != WHITE {
                b = Some(match b {
                    None => (x, y, x, y),
                    Some((l, t, r, bt)) => (l.min(x), t.min(y), r.max(x), bt.max(y)),
                });
            }
        }
    }
    b
}

#[test]
fn text_inside_expected_box() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let font = fonts
        .font(&FontQuery { families: &["DejaVu Sans"], size_px: 16.0, weight: 400, italic: false })
        .unwrap();
    let (m, w) = (font.metrics(), font.width("Hello"));
    let text = |f| Item::Text { font: f, text: "Hello".into(), x: 10.0, baseline: 30.0, color: BLACK, spacing: Spacing::default() };
    for scale in [1.0f32, 2.0] {
        let p = draw(vec![text(font.clone())], 100.0, 50.0, scale);
        let (l, t, r, b) = ink(&p).expect("текст нарисован");
        let s = |v: f32| v * scale;
        assert!(l as f32 >= s(10.0) - 1.0 && (r as f32) <= s(10.0 + w) + 1.0, "{scale}: x {l}..{r}, w {w}");
        assert!(t as f32 >= s(30.0 - m.ascent) - 1.0 && (b as f32) <= s(30.0 + m.descent) + 1.0, "{scale}: y {t}..{b}");
        // «H» начинается у x и поднимается выше середины ascent; «l» тянется почти до ascent.
        assert!((l as f32) < s(12.0) && (t as f32) < s(30.0 - m.ascent / 2.0), "{scale}: {l},{t}");
        // Чернила темнее середины: текст не размыт до серого.
        assert!(p.data().chunks(4).any(|c| c[0] < 64), "{scale}");
    }
    assert!(ink(&draw(vec![text(font.clone())], 10.0, 50.0, 1.0)).is_none(), "вне области — пусто");
    let empty = Item::Text { font, text: String::new(), x: 0.0, baseline: 10.0, color: BLACK, spacing: Spacing::default() };
    assert!(ink(&draw(vec![empty], 20.0, 20.0, 1.0)).is_none());
}

/// Окно в длинном документе: строки вне окна не рисуются (отсечение), строки на краях окна —
/// пиксель в пиксель как в снимке всего документа, вырезанном по окну.
#[test]
fn window_of_long_text_matches_full_document() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let font = fonts
        .font(&FontQuery { families: &["DejaVu Sans"], size_px: 16.0, weight: 400, italic: false })
        .unwrap();
    let line = |i: usize| Item::Text {
        font: font.clone(),
        text: format!("Line {i} jgpqy ÁÉÍ"),
        x: 4.0,
        baseline: 14.0 + i as f32 * 7.0,
        color: BLACK,
        spacing: Spacing::default(),
    };
    let (w, h) = (160.0, 1400.0);
    let full = rasterize(&list((0..200).map(line).collect()), Rect::new(0.0, 0.0, w, h), 1.0, Some(WHITE)).unwrap();
    for top in [0.0f32, 3.0, 500.0, 703.0, 1300.0] {
        let win = rasterize(&list((0..200).map(line).collect()), Rect::new(0.0, top, w, 90.0), 1.0, Some(WHITE)).unwrap();
        for y in 0..win.height() {
            for x in 0..win.width() {
                let at = top as u32 + y;
                if at < full.height() {
                    assert_eq!(px(&win, x, y), px(&full, x, at), "окно {top}: ({x},{y})");
                }
            }
        }
        assert!(ink(&win).is_some(), "окно {top}: текст есть");
    }
}

/// Окно, у края которого строки со стопками меток (сдвиги GPOS выше габарита гарнитуры: строка
/// ниже окна дотягивается до него) и арабский текст запасного шрифта с огласовками, — пиксель в
/// пиксель как вырезка из снимка всего документа (путь Skia; путь масок DirectWrite — юнит-тест
/// `raster::tests::dwmask_window_edge_mark_stacks_and_fallback_match_full_document`).
#[test]
fn window_edge_mark_stacks_and_fallback_match_full_document() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    // Основной шрифт без арабского: прогон арабского идёт запасной гарнитурой.
    let q = FontQuery { families: &["DejaVu Serif"], size_px: 16.0, weight: 400, italic: false };
    let font = fonts.font(&q).unwrap();
    assert!(!font.has_glyph('\u{0628}'), "основной шрифт не покрывает арабский");
    // Запасной шрифт арабского по таблице профиля для `serif`.
    let fallback = fonts
        .fallback_for_char('\u{0628}', &FontQuery { families: &["serif"], ..q })
        .expect("запасной шрифт для арабского");
    assert!(fallback.has_glyph('\u{0628}'));
    assert_ne!(fallback.family(), font.family());
    let stack = format!("a{}", "\u{301}\u{300}\u{302}\u{303}".repeat(6));
    let items = || {
        let mut v = Vec::new();
        for i in 0..30 {
            let baseline = 30.0 + i as f32 * 45.0;
            v.push(Item::Text { font: font.clone(), text: format!("L{i} {stack}"), x: 4.0, baseline, color: BLACK, spacing: Spacing::default() });
            let text = "\u{0628}\u{0651}\u{0650}\u{0628}".to_string();
            v.push(Item::Text { font: fallback.clone(), text, x: 120.0, baseline, color: BLACK, spacing: Spacing::default() });
        }
        list(v)
    };
    let (w, h) = (160.0, 1400.0);
    let full = rasterize(&items(), Rect::new(0.0, 0.0, w, h), 1.0, Some(WHITE)).unwrap();
    for top in [0.0f32, 7.0, 300.0, 512.0, 1000.0] {
        let win = rasterize(&items(), Rect::new(0.0, top, w, 40.0), 1.0, Some(WHITE)).unwrap();
        for y in 0..win.height() {
            for x in 0..win.width() {
                assert_eq!(px(&win, x, y), px(&full, x, top as u32 + y), "окно {top}: ({x},{y})");
            }
        }
    }
}

#[test]
fn deterministic_png() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let font = fonts
        .font(&FontQuery { families: &["DejaVu Sans"], size_px: 13.0, weight: 700, italic: false })
        .unwrap();
    let make = || {
        let items = vec![
            Item::Fill { rect: Rect::new(0.0, 0.0, 30.0, 20.0), color: Rgba::new(10, 120, 200, 255) },
            border(Rect::new(1.5, 2.5, 25.0, 15.0), [1.0, 3.0, 2.0, 4.0], [RED, GREEN, BLUE, BLACK], [
                BorderStyle::Solid,
                BorderStyle::Dashed,
                BorderStyle::Dotted,
                BorderStyle::Double,
            ]),
            Item::PushOpacity(0.7),
            Item::Text { font: font.clone(), text: "Wy".into(), x: 4.25, baseline: 14.5, color: WHITE, spacing: Spacing::default() },
            Item::PopOpacity,
        ];
        rasterize(&list(items), Rect::new(0.0, 0.0, 33.0, 21.0), 1.5, None).unwrap()
    };
    let (a, b) = (make(), make());
    assert_eq!(a, b);
    let (pa, pb) = (encode_png(&a).unwrap(), encode_png(&b).unwrap());
    assert_eq!(pa, pb);
    assert_eq!(&pa[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&pa[12..16], b"IHDR");
    let be = |i: usize| u32::from_be_bytes(pa[i..i + 4].try_into().unwrap());
    assert_eq!((be(16), be(20)), (a.width(), a.height()));
    assert_eq!((a.width(), a.height()), (50, 32));
    // Без времени, текста и профиля; `sBIT` (8 бит на канал) пишет сам `SkPngEncoder`.
    let mut i = 8;
    let mut kinds = Vec::new();
    while i + 8 <= pa.len() {
        let len = be(i) as usize;
        kinds.push(String::from_utf8_lossy(&pa[i + 4..i + 8]).into_owned());
        i += 12 + len;
    }
    assert!(kinds.iter().all(|k| ["IHDR", "sBIT", "IDAT", "IEND"].contains(&k.as_str())), "{kinds:?}");
}

#[test]
fn pixel_snapping() {
    // ToPixelSnappedRect: x 0.4 -> 0, ширина round(0.4+2.2)-round(0.4) = 3; y 0.6 -> 1, высота 2.
    let p = draw(vec![Item::Fill { rect: Rect::new(0.4, 0.6, 2.2, 2.2), color: RED }], 6.0, 6.0, 1.0);
    for (x, y, c) in [(0, 1, RED), (2, 2, RED), (3, 1, WHITE), (0, 0, WHITE), (0, 3, WHITE)] {
        assert_eq!(px(&p, x, y), c, "({x},{y})");
    }
    // Клип снапается так же.
    let all = Rect::new(0.0, 0.0, 6.0, 6.0);
    let p = draw(
        vec![Item::PushClip(Rect::new(0.6, 0.0, 1.8, 6.0)), Item::Fill { rect: all, color: RED }, Item::PopClip],
        6.0,
        6.0,
        1.0,
    );
    assert_eq!((px(&p, 0, 3), px(&p, 1, 3), px(&p, 2, 3)), (WHITE, RED, WHITE));
}

#[test]
fn border_width_rules() {
    let s = [BorderStyle::Solid; 4];
    // ClampLineWidth: 0 < w < 1 -> 1 px; иначе вниз до целого.
    let p = draw(vec![border(Rect::new(0.0, 0.0, 10.0, 10.0), [0.3; 4], [BLACK; 4], s)], 10.0, 10.0, 1.0);
    assert_eq!((px(&p, 5, 0), px(&p, 5, 1)), (BLACK, WHITE));
    let p = draw(vec![border(Rect::new(0.0, 0.0, 10.0, 10.0), [1.7; 4], [BLACK; 4], s)], 10.0, 10.0, 1.0);
    assert_eq!((px(&p, 5, 0), px(&p, 5, 1)), (BLACK, WHITE));
    let p = draw(vec![border(Rect::new(0.0, 0.0, 10.0, 10.0), [1.5; 4], [BLACK; 4], s)], 10.0, 10.0, 2.0);
    assert_eq!((px(&p, 10, 2), px(&p, 10, 3)), (BLACK, WHITE));
    // ClampWidth: сторона шире бокса обрезается по нему.
    let none = BorderStyle::None;
    let b = border(Rect::new(2.0, 2.0, 6.0, 6.0), [20.0, 0.0, 0.0, 0.0], [BLUE; 4], [BorderStyle::Solid, none, none, none]);
    let p = draw(vec![b], 10.0, 10.0, 1.0);
    assert_eq!((px(&p, 2, 2), px(&p, 7, 7), px(&p, 8, 8), px(&p, 1, 1)), (BLUE, BLUE, WHITE, WHITE));
}

#[test]
fn mixed_miters() {
    // Верх полупрозрачный красный (мягкий скос к другим цветам), лево и право — непрозрачные.
    let half_red = Rgba::new(255, 0, 0, 128);
    let b = border(Rect::new(0.0, 0.0, 30.0, 30.0), [6.0; 4], [half_red, GREEN, GREEN, BLUE], [BorderStyle::Solid; 4]);
    let p = draw(vec![b], 30.0, 30.0, 1.0);
    let tinted = px(&p, 15, 2);
    assert!(tinted.r == 255 && (120..=135).contains(&tinted.g), "{tinted:?}");
    // Углы делятся по диагонали внешний -> внутренний угол.
    assert_eq!(px(&p, 1, 4), BLUE);
    assert_eq!(px(&p, 4, 1), tinted);
    assert_eq!(px(&p, 28, 4), GREEN);
    assert_eq!(px(&p, 25, 1), tinted);
    // Низ и право одного цвета и стиля: стык без шва.
    assert_eq!(px(&p, 27, 27), GREEN);
    assert_eq!(px(&p, 15, 15), WHITE);
}

/// Ширина и высота из маркера SOF0 JPEG.
fn jpeg_size(j: &[u8]) -> (u32, u32) {
    let i = j.windows(2).position(|w| w == [0xFF, 0xC0]).expect("SOF0");
    let be = |k: usize| u32::from(u16::from_be_bytes([j[k], j[k + 1]]));
    (be(i + 7), be(i + 5))
}

#[test]
fn jpeg_quality() {
    let items = || {
        let mut v = vec![Item::Fill { rect: Rect::new(0.0, 0.0, 40.0, 30.0), color: Rgba::new(30, 90, 160, 255) }];
        for i in 0..10 {
            let c = Rgba::new(25 * i as u8, 255 - 20 * i as u8, 40, 255);
            v.push(Item::Fill { rect: Rect::new(i as f32 * 4.0, (i % 3) as f32 * 7.0, 3.0, 9.0), color: c });
        }
        v
    };
    let p = draw(items(), 40.0, 30.0, 1.0);
    let hi = encode_jpeg(&p, 95).unwrap();
    let lo = encode_jpeg(&p, 10).unwrap();
    for j in [&hi, &lo] {
        assert_eq!(&j[..2], [0xFF, 0xD8], "SOI");
        assert_eq!(&j[j.len() - 2..], [0xFF, 0xD9], "EOI");
        assert_eq!(jpeg_size(j), (40, 30));
    }
    assert!(lo.len() < hi.len(), "{} < {}", lo.len(), hi.len());
    assert_eq!(hi, encode_jpeg(&draw(items(), 40.0, 30.0, 1.0), 95).unwrap(), "детерминизм");
    assert!(encode_jpeg(&p, 0).is_ok());
    assert_eq!(encode_jpeg(&p, 101), Err(RasterError::BadQuality));
}

#[test]
fn extreme_coordinates_saturate() {
    let s = [BorderStyle::Solid; 4];
    let nan = f32::NAN;
    let inf = f32::INFINITY;
    let items = vec![
        Item::Fill { rect: Rect::new(3e9, 3e9, 5.0, 5.0), color: RED },
        Item::Fill { rect: Rect::new(nan, inf, -inf, nan), color: RED },
        Item::Fill { rect: Rect::new(-3e9, 0.0, 6e9, 4.0), color: RED },
        border(Rect::new(0.0, 0.0, 6.0, 6.0), [1e12; 4], [BLACK; 4], s),
        border(Rect::new(3e9, -3e9, 1e12, 1e12), [1e12, nan, inf, 1.0], [BLACK; 4], s),
        border(Rect::new(nan, nan, inf, inf), [nan; 4], [BLACK; 4], s),
        Item::PushOpacity(nan),
        Item::Fill { rect: Rect::new(0.0, 0.0, 10.0, 10.0), color: BLUE },
        Item::PopOpacity,
    ];
    let p = draw(items, 10.0, 10.0, 1.0);
    // Непрозрачность NaN — 0: синяя заливка не видна.
    assert_ne!(px(&p, 9, 9), BLUE);
}

/// Без радиусов и отступов контур — тот же прямоугольник, что `Fill` и `PushClip`.
#[test]
fn square_contour_equals_rect() {
    let rect = Rect::new(1.4, 0.6, 5.2, 4.7);
    let contour = Contour { rect, ..Contour::default() };
    let all = Rect::new(0.0, 0.0, 10.0, 10.0);
    let fill = |i| draw(vec![i], 10.0, 10.0, 1.5);
    assert_eq!(fill(Item::FillContour { contour: Box::new(contour), color: RED }), fill(Item::Fill { rect, color: RED }));
    let clip = |i| draw(vec![i, Item::Fill { rect: all, color: RED }, Item::PopClip], 10.0, 10.0, 1.5);
    assert_eq!(clip(Item::PushClipContour(Box::new((all, contour)))), clip(Item::PushClip(rect)));
}

/// Радиусы сужаются одним множителем: 40 px на боксе 20×20 — круг; внутренний контур — внешний
/// радиус минус ширина рамки.
#[test]
fn contour_rounds_and_insets() {
    let rect = Rect::new(0.0, 0.0, 20.0, 20.0);
    let radii = |r: f32| Radii([[r, r]; 4]);
    let fill = |c: Contour| draw(vec![Item::FillContour { contour: Box::new(c), color: RED }], 20.0, 20.0, 1.0);
    let circle = fill(Contour { rect, radii: radii(40.0), insets: [0.0; 4] });
    assert_eq!(circle, fill(Contour { rect, radii: radii(10.0), insets: [0.0; 4] }));
    assert_eq!(circle.pixel(0, 0).unwrap(), WHITE);
    assert_eq!(circle.pixel(10, 10).unwrap(), RED);
    // Тесно только по одной оси: множитель от неё, и он общий для обеих.
    for rect in [Rect::new(0.0, 0.0, 10.0, 20.0), Rect::new(0.0, 0.0, 20.0, 10.0)] {
        let c = |r| fill(Contour { rect, radii: radii(r), insets: [0.0; 4] });
        assert_eq!(c(8.0), c(5.0));
        assert_ne!(c(5.0), c(4.0));
    }
    let inner = fill(Contour { rect, radii: radii(10.0), insets: [4.0; 4] });
    let own = fill(Contour { rect: Rect::new(4.0, 4.0, 12.0, 12.0), radii: radii(6.0), insets: [0.0; 4] });
    assert_eq!(inner, own);
    // Рамка толще радиуса — внутренний угол прямой.
    let square = fill(Contour { rect, radii: radii(3.0), insets: [4.0; 4] });
    assert_eq!(square.pixel(4, 4).unwrap(), RED);
}

/// Матрица задана в координатах страницы: начало области и масштаб её не меняют.
#[test]
fn transform_is_in_page_coordinates() {
    let r = Rect::new(100.0, 50.0, 4.0, 2.0);
    // Поворот на 90° вокруг точки (100, 50): (x, y) → (150 − y, x − 50).
    let turn = Box::new([0.0, -1.0, 150.0, 1.0, 0.0, -50.0, 0.0, 0.0, 1.0]);
    let items = |v| list(v);
    let area = Rect::new(95.0, 45.0, 10.0, 10.0);
    let a = rasterize(
        &items(vec![Item::PushTransform(turn, (0.0, 0.0)), Item::Fill { rect: r, color: RED }, Item::PopTransform, Item::Fill { rect: Rect::new(103.0, 53.0, 1.0, 1.0), color: BLUE }]),
        area,
        2.0,
        Some(WHITE),
    )
    .unwrap();
    let b = rasterize(
        &items(vec![Item::Fill { rect: Rect::new(98.0, 50.0, 2.0, 4.0), color: RED }, Item::Fill { rect: Rect::new(103.0, 53.0, 1.0, 1.0), color: BLUE }]),
        area,
        2.0,
        Some(WHITE),
    )
    .unwrap();
    assert_eq!(a, b);
    let bad = list(vec![Item::PushTransform(Box::new([0.0; 9]), (0.0, 0.0)), Item::PopClip]);
    assert_eq!(rasterize(&bad, area, 1.0, None), Err(RasterError::Unbalanced));
}

/// Под матрицей края заливок и отсечений сглажены (paint_chunks_to_cc_layer.cc:572), без неё и под
/// целым переносом — по целым пикселям; под вырожденной не рисуется ничего.
#[test]
fn edges_are_smooth_only_under_transform() {
    let r = Rect::new(2.0, 2.0, 4.0, 4.0);
    let shift = |x: f64| Item::PushTransform(Box::new([1.0, 0.0, x, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]), (0.0, 0.0));
    let fill = |x: f64| draw(vec![shift(x), Item::Fill { rect: r, color: BLUE }, Item::PopTransform], 10.0, 10.0, 1.0);
    let clip = |x: f64| {
        let all = Item::Fill { rect: Rect::new(-5.0, -5.0, 30.0, 30.0), color: BLUE };
        draw(vec![shift(x), Item::PushClip(r), all, Item::PopClip, Item::PopTransform], 10.0, 10.0, 1.0)
    };
    assert_eq!(fill(1.0), draw(vec![Item::Fill { rect: Rect::new(3.0, 2.0, 4.0, 4.0), color: BLUE }], 10.0, 10.0, 1.0));
    assert_eq!(clip(1.0), fill(1.0));
    for p in [fill(0.5), clip(0.5)] {
        assert_eq!((px(&p, 1, 3), px(&p, 3, 3), px(&p, 7, 3)), (px(&p, 0, 0), BLUE, px(&p, 0, 0)));
        for x in [2, 6] {
            assert!(px(&p, x, 3) != BLUE && px(&p, x, 3) != px(&p, 0, 0), "край {x}: {:?}", px(&p, x, 3));
        }
    }
    let flat = Item::PushTransform(Box::new([0.0, 0.0, 3.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]), (0.0, 0.0));
    let none = draw(vec![flat, Item::Fill { rect: r, color: BLUE }, Item::PopTransform], 10.0, 10.0, 1.0);
    assert_eq!(none, draw(vec![], 10.0, 10.0, 1.0));
}

/// Обратимая в `f64`, но не вместившаяся в `f32` Skia матрица — своя или вместе с внешней — не рисует
/// ничего и соседей не задевает.
#[test]
fn transform_beyond_f32_draws_nothing() {
    let scale = |x: f64, y: f64| Item::PushTransform(Box::new([x, 0.0, 0.0, 0.0, y, 0.0, 0.0, 0.0, 1.0]), (0.0, 0.0));
    let fill = |color| Item::Fill { rect: Rect::new(0.0, 0.0, 10.0, 10.0), color };
    let next = || Item::Fill { rect: Rect::new(2.0, 2.0, 4.0, 4.0), color: RED };
    let want = draw(vec![next()], 10.0, 10.0, 1.0);
    for (x, y) in [(1e100, 1e-100), (1e39, 1.0), (1e39, 1e-39), (f64::INFINITY, 1.0), (f64::NAN, 1.0)] {
        let got = draw(vec![scale(x, y), fill(BLUE), Item::PopTransform, next()], 10.0, 10.0, 1.0);
        assert!(got == want, "{x}, {y}");
    }
    let nested = vec![scale(1e30, 1e30), scale(1e30, 1e30), Item::PushOpacity(0.5), fill(BLUE), fill(GREEN), Item::PopOpacity, Item::PopTransform, Item::PopTransform, next()];
    assert!(draw(nested, 10.0, 10.0, 1.0) == want);
}

const IDENTITY: [f64; 9] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];

/// Плоскость `r` под матрицей `matrix`, начало сетки — угол `r`.
fn plane(matrix: [f64; 9], scale: Option<(f32, f32)>, r: Rect) -> Item<'static> {
    let straight = [1, 3, 6, 7].iter().all(|&i| matrix[i] == 0.0) && matrix[8] == 1.0;
    let scale = scale.map(|(x, y)| (x, y, straight));
    Item::PushSurface(Box::new(Surface { matrix, scale, origin: (r.x, r.y), rect: r, reach: r, layer: false }))
}

/// Слой под перспективой, выходящий далеко за холст, растрируется видимой частью: те же пиксели, что у
/// небольшого, а не рисование прямо под матрицей, — и когда начало слоя левее холста.
#[test]
fn far_reaching_layer_under_perspective_keeps_its_raster() {
    let tilt = [0.94, 0.0, 0.0, 0.0, 1.0, 0.0, 1.1e-3, 0.0, 1.0];
    let with = |begin: Item<'static>, end: Item<'static>| {
        let bar = |x: f32| Item::Fill { rect: Rect::new(x, 3.0, 3.0, 20.0), color: RED };
        draw(vec![begin, bar(4.0), bar(11.0), bar(21.0), end], 40.0, 30.0, 1.0)
    };
    let layer = |left: f32, height: f32| {
        let r = Rect::new(left, 0.0, 40.0 - left, height);
        let s = Surface { matrix: tilt, scale: None, origin: (left, 0.0), rect: r, reach: r, layer: true };
        with(Item::PushSurface(Box::new(s)), Item::PopSurface)
    };
    for left in [0.0, -10.0, -33.0, -101.0] {
        assert!(layer(left, 3e7) == layer(left, 200.0), "{left}");
    }
    assert!(layer(0.0, 200.0) != with(Item::PushTransform(Box::new(tilt), (0.0, 0.0)), Item::PopTransform));
}

/// Слой начинается за 2²⁴ от холста, где шаг `f32` больше пикселя, — выше, левее или с обеих сторон: видимая
/// часть на месте, с точностью до единицы цвета от округления матрицы у другого угла.
#[test]
fn layer_starting_far_away_keeps_its_place() {
    let tilt = [0.94, 0.0, 0.0, 0.0, 1.0, 0.0, 1.1e-3, 0.0, 1.0];
    let layer = |r: Rect| {
        let s = Surface { matrix: tilt, scale: None, origin: (r.x, r.y), rect: r, reach: r, layer: true };
        let bar = |x: f32| Item::Fill { rect: Rect::new(x, 3.0, 3.0, 20.0), color: RED };
        draw(vec![Item::PushSurface(Box::new(s)), bar(4.0), bar(11.0), bar(21.0), Item::PopSurface], 40.0, 30.0, 1.0)
    };
    let near = layer(Rect::new(0.0, 0.0, 100.0, 200.0));
    assert!(near != draw(vec![], 40.0, 30.0, 1.0));
    for r in [
        Rect::new(0.0, -FAR, 100.0, FAR + 200.0),
        Rect::new(-FAR, 0.0, FAR + 200.0, 200.0),
        Rect::new(0.0, -FAR, 100.0, 2.0 * FAR),
        Rect::new(-FAR, -FAR, 2.0 * FAR, 2.0 * FAR),
    ] {
        let far = layer(r);
        for (x, y) in (0..30).flat_map(|y| (0..40).map(move |x| (x, y))) {
            let (a, b) = (px(&near, x, y), px(&far, x, y));
            let most = [(a.r, b.r), (a.g, b.g), (a.b, b.b), (a.a, b.a)].map(|(a, b)| a.abs_diff(b)).into_iter().max();
            assert!(most <= Some(1), "{r:?} {x},{y}: {b:?}, нужно {a:?}");
        }
    }
}

/// Начало слоя, где шаг `f32` — 2 CSS-пикселя; в полтора раза больше — целое.
const FAR: f32 = 33_554_430.0;

/// Решётка полос на весь холст 120×90 в слое `r` под наклоном по обеим осям, снаружи — отсечение `clip`.
fn tilted_grid(r: Rect, scale: f32, clip: Option<Rect>) -> Pixels {
    let matrix = [0.94, 0.0, 0.0, 0.0, 0.97, 0.0, 1.1e-3, 7e-4, 1.0];
    let layer = Surface { matrix, scale: None, origin: (r.x, r.y), rect: r, reach: r, layer: true };
    let mut items: Vec<Item<'static>> = clip.map(Item::PushClip).into_iter().collect();
    items.push(Item::PushSurface(Box::new(layer)));
    for i in 0..24 {
        let at = i as f32 * 9.0 - 30.0;
        items.push(Item::Fill { rect: Rect::new(at, -40.0, 3.0, 240.0), color: if i % 2 == 0 { RED } else { BLUE } });
        items.push(Item::Fill { rect: Rect::new(-40.0, at + 2.0, 240.0, 2.0), color: GREEN });
    }
    items.push(Item::PopSurface);
    items.extend(clip.map(|_| Item::PopClip));
    draw(items, 120.0, 90.0, scale)
}

/// Слой с началом за 2²⁴ от холста — выше, левее и с обеих сторон — даёт ту же решётку, что близкий: до единицы
/// цвета, на которую расходится округление матрицы у другого угла.
fn far_start_changes_nothing(scale: f32) {
    let near = tilted_grid(Rect::new(-40.0, -40.0, 240.0, 240.0), scale, None);
    for r in [
        Rect::new(-40.0, -FAR, 240.0, FAR + 200.0),
        Rect::new(-FAR, -40.0, FAR + 200.0, 240.0),
        Rect::new(-FAR, -FAR, FAR + 200.0, FAR + 200.0),
    ] {
        let far = tilted_grid(r, scale, None);
        let most = near.data().iter().zip(far.data()).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(most <= Some(1), "{r:?}: до {most:?}");
    }
}

/// Плитки cc идут от начала слоя (`TilingData::TileBounds`): растр не зависит ни от того, как далеко слой тянется
/// вправо и вниз, ни от того, какую его часть оставило отсечение, — и за первой плиткой.
#[test]
fn far_reaching_layer_is_cut_on_its_own_grid() {
    let near = tilted_grid(Rect::new(-40.0, -40.0, 240.0, 240.0), 1.0, None);
    for (w, h) in [(240.0, 3e7), (3e7, 240.0), (3e7, 3e7)] {
        assert!(tilted_grid(Rect::new(-40.0, -40.0, w, h), 1.0, None) == near, "{w}x{h}");
    }
    let clip = Rect::new(20.0, 16.0, 64.0, 50.0);
    for r in [Rect::new(-40.0, -9000.0, 240.0, 3e7), Rect::new(-9000.0, -40.0, 3e7, 240.0)] {
        let (whole, part) = (tilted_grid(r, 1.5, None), tilted_grid(r, 1.5, Some(clip)));
        for (x, y) in (24..99).flat_map(|y| (30..126).map(move |x| (x, y))) {
            assert_eq!(px(&part, x, y), px(&whole, x, y), "{r:?} {x},{y}");
        }
    }
}

/// Видимая часть слоя ищется точнее `f32`: при масштабе 2 его шаг у такого начала — 4 пикселя, и край холста
/// остался бы без растра. Начало растра здесь представимо, сдвиг команд точен и в `f32`.
#[test]
fn far_start_keeps_the_visible_part() {
    far_start_changes_nothing(2.0);
}

/// Сдвиг команд к началу растра точнее `f32`: при масштабе 1,5 это начало в CSS-пикселях дробное, а шаг `f32` — 2.
#[test]
fn far_start_keeps_the_fractional_shift() {
    far_start_changes_nothing(1.5);
}

/// Линия схода плоскости пересекает холст (x = 83): его правый край проецируется обратно левее начала слоя, и
/// верить такой проекции нельзя. Содержимое до линии остаётся у слоя, далеко уходящего вправо, как у небольшого.
#[test]
fn far_reaching_layer_with_the_horizon_in_view_is_whole() {
    let matrix = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.012, 0.0, 1.0];
    for width in [240.0, 3e7] {
        let r = Rect::new(-40.0, -40.0, width, 240.0);
        let layer = Surface { matrix, scale: None, origin: (r.x, r.y), rect: r, reach: r, layer: true };
        let block = Item::Fill { rect: Rect::new(4.0, 2.0, 60.0, 90.0), color: RED };
        let p = draw(vec![Item::PushSurface(Box::new(layer)), block, Item::PopSurface], 120.0, 90.0, 1.0);
        for (x, y) in (4..40).flat_map(|y| (6..32).map(move |x| (x, y))) {
            assert_eq!(px(&p, x, y), RED, "{width}: {x},{y}");
        }
    }
}

/// Под целым переносом поверхность ложится пиксель в пиксель, и вложенная тоже.
#[test]
fn surface_under_integer_move_is_exact() {
    let r = Rect::new(2.0, 3.0, 5.0, 4.0);
    let mut shift = IDENTITY;
    shift[2] = 3.0;
    let body = || vec![Item::Fill { rect: r, color: RED }, Item::Fill { rect: Rect::new(4.0, 4.0, 1.0, 2.0), color: BLUE }];
    let with = |begin: Vec<Item<'static>>, end: Vec<Item<'static>>| {
        draw(begin.into_iter().chain(body()).chain(end).collect(), 14.0, 12.0, 2.0)
    };
    let expected = with(vec![Item::PushTransform(Box::new(shift), (0.0, 0.0))], vec![Item::PopTransform]);
    assert_eq!(with(vec![plane(shift, Some((1.0, 1.0)), r)], vec![Item::PopSurface]), expected);
    let nested = vec![plane(shift, Some((1.0, 1.0)), r), plane(IDENTITY, Some((1.0, 1.0)), r)];
    assert_eq!(with(nested, vec![Item::PopSurface, Item::PopSurface]), expected);
}

/// Сжатая поверхность с целым переносом ложится ближайшим пикселем, а если viz хоть раз выбирал
/// билинейно — билинейно и она: край на границе выборки смешан пополам.
#[test]
fn squeezed_surface_keeps_the_sampling_of_the_others() {
    let r = Rect::new(0.0, 0.0, 8.0, 4.0);
    let squeeze = [0.5, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    let body = vec![
        plane(squeeze, Some((1.0, 1.0)), r),
        Item::Fill { rect: r, color: RED },
        Item::Fill { rect: Rect::new(3.0, 0.0, 5.0, 4.0), color: BLUE },
        Item::PopSurface,
    ];
    let alone = draw(body.clone(), 14.0, 12.0, 1.0).pixel(1, 1).unwrap();
    assert!(alone == RED || alone == BLUE, "{alone:?}");
    let mut half = IDENTITY;
    half[2] = 0.5;
    let other = Rect::new(9.0, 6.0, 2.0, 2.0);
    let with = [body, vec![plane(half, Some((1.0, 1.0)), other), Item::Fill { rect: other, color: RED }, Item::PopSurface]].concat();
    let p = draw(with, 14.0, 12.0, 1.0);
    let mixed = p.pixel(1, 1).unwrap();
    assert!(mixed.r.abs_diff(128) <= 2 && mixed.b.abs_diff(128) <= 2, "{mixed:?}");
    assert_eq!([p.pixel(0, 1).unwrap(), p.pixel(2, 1).unwrap()], [RED, BLUE]);
}

/// Содержимое растрируется без матрицы и переносится билинейно: сдвиг на полпикселя смешивает
/// соседние столбцы поровну, край — сглаженный прямоугольник (`DrawRenderPassQuad`). Чистый сдвиг cc
/// выравнивает (`shifted_surface_stays_on_whole_pixels`), поэтому в матрице наклон; числа — Chrome 157,
/// `matrix(1,0,.0001,1,.5,0)`: 7f 00 80 80 00 00 bf.
#[test]
fn surface_is_sampled_bilinearly() {
    let r = Rect::new(2.0, 2.0, 6.0, 4.0);
    let half = [1.0, 0.0001, 0.5, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    let items = vec![
        plane(half, Some((1.0, 1.0)), r),
        Item::Fill { rect: r, color: BLACK },
        Item::Fill { rect: Rect::new(4.0, 2.0, 1.0, 4.0), color: WHITE },
        Item::PopSurface,
    ];
    let p = draw(items, 12.0, 8.0, 1.0);
    let half = |c: Rgba| (127..=129).contains(&c.r);
    let row: Vec<Rgba> = (1..10).map(|x| px(&p, x, 3)).collect();
    assert_eq!((row[0], row[2], row[5], row[6], row[8]), (WHITE, BLACK, BLACK, BLACK, WHITE), "{row:?}");
    for i in [1, 3, 4] {
        assert!(half(row[i]), "{i}: {row:?}");
    }
    // Справа в выборку попадает и прозрачное поле картинки: половина от половины.
    assert!((190..=192).contains(&row[7].r), "{row:?}");
}

/// Поверхность под чистым сдвигом стоит на целых пикселях, доля сдвига — в её содержимом
/// (`PixelAlignmentOffset`, draw_property_utils.cc:1822): край справа не захватывает прозрачное поле.
/// Числа — Chrome 157, `translate3d(.5px,0,1px)`: 7f 00 80 80 00 00 7f.
#[test]
fn shifted_surface_stays_on_whole_pixels() {
    let r = Rect::new(2.0, 2.0, 6.0, 4.0);
    let half = [1.0, 0.0, 0.5, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    let body = [Item::Fill { rect: r, color: BLACK }, Item::Fill { rect: Rect::new(4.0, 2.0, 1.0, 4.0), color: WHITE }];
    let row = |begin: Vec<Item<'static>>| {
        let end = vec![Item::PopSurface; begin.len()];
        let p = draw([begin, body.to_vec(), end].concat(), 12.0, 8.0, 1.0);
        (1..10).map(|x| i32::from(px(&p, x, 3).r)).collect::<Vec<_>>()
    };
    let want = [255, 127, 0, 128, 128, 0, 0, 127, 255];
    let near = |got: &[i32]| got.iter().zip(want).all(|(a, b)| (a - b).abs() <= 1);
    let got = row(vec![plane(half, Some((1.0, 1.0)), r)]);
    assert!(near(&got), "{got:?}");
    // Доля внешней поверхности — в её содержимом, вложенная ложится на те же пиксели.
    let got = row(vec![plane(half, Some((1.0, 1.0)), Rect::new(0.0, 0.0, 10.0, 8.0)), plane(IDENTITY, Some((1.0, 1.0)), r)]);
    assert!(near(&got), "{got:?}");
}

/// Картинка поверхности округлена до 64 пикселей вверх (`CalculateTextureSizeForRenderPass`,
/// direct_renderer.cc:1178): прозрачного поля справа и снизу нет только у кратных 64 сторон. Числа —
/// Chrome 157 с тем же наклоном.
#[test]
fn surface_is_padded_to_64_pixels() {
    let half = [1.0, 0.0001, 0.5, 0.0, 1.0, 0.5, 0.0, 0.0, 1.0];
    let edges = |width: f32, height: f32| {
        let r = Rect::new(0.0, 0.0, width, height);
        let p = draw(vec![plane(half, Some((1.0, 1.0)), r), Item::Fill { rect: r, color: BLACK }, Item::PopSurface], 70.0, 70.0, 1.0);
        let (x, y) = (width as u32, height as u32);
        [px(&p, 0, 9), px(&p, x, 9), px(&p, 9, 0), px(&p, 9, y)].map(|c| i32::from(c.r))
    };
    let near = |got: [i32; 4], want: [i32; 4]| (0..4).all(|i| (got[i] - want[i]).abs() <= 1);
    for (size, want) in [
        ((64.0, 64.0), [128, 128, 128, 128]),
        ((63.0, 64.0), [128, 191, 128, 128]),
        ((64.0, 32.0), [128, 128, 128, 191]),
    ] {
        let got = edges(size.0, size.1);
        assert!(near(got, want), "{size:?}: {got:?}");
    }
}

/// Заливка во всю плоскость занимает целые пиксели поверхности, если она непрозрачная
/// (`RasterSource::ClearForOpaqueRaster`) или единственная (слой одного цвета); прочая — сглажена.
#[test]
fn whole_surface_fill_covers_its_edge_pixels() {
    // 5 точек в масштабе 0,5 — два с половиной пикселя, на холсте каждый — два.
    let r = Rect::new(0.0, 0.0, 5.0, 4.0);
    let edge = |body: Vec<Item<'static>>| {
        let begin = plane(IDENTITY, Some((0.5, 0.5)), r);
        let p = draw(std::iter::once(begin).chain(body).chain([Item::PopSurface]).collect(), 8.0, 8.0, 1.0);
        (px(&p, 1, 1), px(&p, 5, 1), px(&p, 6, 1))
    };
    let fill = |color| Item::Fill { rect: r, color };
    let dot = || Item::Fill { rect: Rect::new(0.0, 2.0, 2.0, 2.0), color: BLUE };
    assert_eq!(edge(vec![fill(BLACK)]), (BLACK, BLACK, WHITE));
    assert_eq!(edge(vec![fill(BLACK), dot()]), (BLACK, BLACK, WHITE));
    let glass = Rgba::new(0, 0, 0, 128);
    let (inside, last, _) = edge(vec![fill(glass)]);
    assert_eq!(inside, last);
    let (inside, last, _) = edge(vec![fill(glass), dot()]);
    assert!(last.r > inside.r + 40, "{inside:?} {last:?}");
}

/// Непрозрачность и смешивание сразу внутри плоскости — это альфа и режим самой поверхности; группа не
/// на всю плоскость остаётся внутри.
#[test]
fn group_of_the_whole_surface_applies_to_it() {
    let r = Rect::new(2.0, 2.0, 4.0, 4.0);
    let fill = |color| Item::Fill { rect: r, color };
    let p = draw(
        vec![plane(IDENTITY, Some((1.0, 1.0)), r), Item::PushOpacity(0.2), fill(BLACK), Item::PopOpacity, Item::PopSurface],
        8.0,
        8.0,
        1.0,
    );
    assert_eq!((px(&p, 3, 3), px(&p, 1, 1)), (Rgba::new(204, 204, 204, 255), WHITE));
    let p = draw(
        vec![plane(IDENTITY, Some((1.0, 1.0)), r), Item::PushOpacity(0.0), fill(BLACK), Item::PopOpacity, fill(RED), Item::PopSurface],
        8.0,
        8.0,
        1.0,
    );
    assert_eq!(px(&p, 3, 3), RED);
}

/// Группа вокруг сцены: альфа действует на поверхность целиком, вложенная плоскость её не сдвигает;
/// под поворотом группа остаётся слоем.
#[test]
fn group_surface_around_a_plane() {
    let r = Rect::new(2.0, 2.0, 4.0, 4.0);
    let group = |outer: [f64; 9], area: Rect| {
        let items = vec![
            Item::PushTransform(Box::new(outer), (0.0, 0.0)),
            Item::PushSurface(Box::new(Surface::group())),
            Item::PushOpacity(0.2),
            plane(IDENTITY, Some((1.0, 1.0)), r),
            Item::Fill { rect: r, color: BLACK },
            Item::PopSurface,
            Item::Fill { rect: Rect::new(3.0, 3.0, 1.0, 1.0), color: RED },
            Item::PopOpacity,
            Item::PopSurface,
            Item::PopTransform,
        ];
        rasterize(&list(items), area, 1.0, Some(WHITE)).unwrap()
    };
    let grey = Rgba::new(204, 204, 204, 255);
    let p = group(IDENTITY, Rect::new(0.0, 0.0, 8.0, 8.0));
    assert_eq!((px(&p, 5, 5), px(&p, 3, 3), px(&p, 6, 5)), (grey, Rgba::new(255, 204, 204, 255), WHITE));
    // Поворот на 90° вокруг (4, 4): слой Skia, его блиттер даёт на единицу меньше (долг в SPEC).
    let p = group([0.0, -1.0, 8.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0], Rect::new(0.0, 0.0, 8.0, 8.0));
    let layer = Rgba::new(203, 203, 203, 255);
    assert_eq!((px(&p, 2, 5), px(&p, 4, 3), px(&p, 6, 5)), (layer, Rgba::new(255, 203, 203, 255), WHITE));
}

/// Знаки, вышедшие за область содержимого, не теряются; прозрачный запас края не сдвигает.
#[test]
fn ink_outside_the_surface_rect_is_kept() {
    let r = Rect::new(4.0, 4.0, 4.0, 4.0);
    let reach = Rect::new(1.0, 1.0, 10.0, 10.0);
    let surface = Surface { matrix: IDENTITY, scale: Some((1.0, 1.0, true)), origin: (r.x, r.y), rect: r, reach, layer: false };
    let p = draw(
        vec![Item::PushSurface(Box::new(surface)), Item::Fill { rect: Rect::new(2.0, 4.0, 6.0, 4.0), color: RED }, Item::PopSurface],
        12.0,
        12.0,
        1.0,
    );
    assert_eq!((px(&p, 2, 5), px(&p, 7, 7), px(&p, 1, 5), px(&p, 8, 5)), (RED, RED, WHITE, WHITE));
}

#[test]
fn unpaired_surface_is_an_error() {
    let r = Rect::new(0.0, 0.0, 4.0, 4.0);
    let begin = || plane(IDENTITY, Some((1.0, 1.0)), r);
    for items in [vec![Item::PopSurface], vec![begin(), Item::PopTransform], vec![begin(), Item::PushClip(r), Item::PopSurface]] {
        assert_eq!(rasterize(&list(items), r, 1.0, None), Err(RasterError::Unbalanced));
    }
}

/// `object-fit` с выходом за поле: `clip` подрезает исходный прямоугольник вместе с `dest`
/// (image_painter.cc:246), а выборка за его край не выходит (`kClampImageToSourceRect`,
/// image_painter.cc:294): у самого подреза соседний столбец не подмешан.
#[test]
fn cut_image_keeps_scale_and_does_not_sample_past_the_cut() {
    let column = |x: f32, color| Item::Fill { rect: Rect::new(x, 0.0, 1.0, 1.0), color };
    let two = draw(vec![column(0.0, RED), column(1.0, BLUE)], 2.0, 1.0, 1.0);
    let image = untra_gfx::Image::decode(&encode_png(&two).unwrap()).unwrap();
    let (dest, clip) = (Rect::new(0.0, 0.0, 40.0, 20.0), Some(Rect::new(20.0, 0.0, 20.0, 20.0)));
    let p = draw(vec![Item::Image { image, dest, clip, sampling: untra_gfx::Sampling::Smooth }], 40.0, 20.0, 1.0);
    assert_eq!(p.pixel(19, 10), Some(WHITE));
    for x in [20, 21, 30, 39] {
        assert_eq!(p.pixel(x, 10), Some(BLUE), "x = {x}");
    }
}
