//! Линии `text-decoration` в пикселях устройства. Ожидания — по коду Blink 157: толщина и место —
//! `TextDecorationInfo` (text_decoration_info.cc) и `TextDecorationOffset`
//! (text_decoration_offset.cc), прямоугольник линии — `DrawLineAsRect` (decoration_line_painter.cc),
//! разрывы — `TextPainter::ClipDecorationLine` (text_painter.cc). Снимки Chrome —
//! `page/tests/it/text_decoration.rs`.

use std::rc::Rc;

use untra_gfx::{
    Decoration, DisplayList, FaceDescriptors, Font, FontQuery, FontSelectionRequest, Fonts, Ink, Item, LineKind,
    LineOffset, LinePosition, LineSpec, LineStyle, LineThickness, Pixels, Rect, Rgba, Shadow, ShadowLayer, Spacing,
    WebFontQuery, rasterize,
};

const WHITE: Rgba = Rgba::new(255, 255, 255, 255);
const BLACK: Rgba = Rgba::new(0, 0, 0, 255);
const BASE: f32 = 40.0;

fn fonts() -> Fonts {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    Fonts::new(&untra_profile::load(text).unwrap().fonts).unwrap()
}

fn font(f: &Fonts, size: f32) -> Font<'_> {
    f.font(&FontQuery { families: &["DejaVu Sans"], size_px: size, weight: 400, italic: false }).unwrap()
}

fn line<'f>(font: &Font<'f>, kind: LineKind, spec: LineSpec, ink: Vec<Ink<'f>>) -> Item<'f> {
    Item::Decoration(Box::new(Decoration {
        kind,
        spec,
        color: BLACK,
        x: 10.0..70.0,
        joined: [false; 2],
        baseline: BASE,
        text_font: font.clone(),
        box_left: 10.0,
        box_baseline: BASE,
        font: font.clone(),
        antialias: false,
        ink: Rc::from(ink),
        skips: |c| c != '/',
    }))
}

fn draw(item: Item<'_>, scale: f32) -> Pixels {
    rasterize(&DisplayList { items: vec![item] }, Rect::new(0.0, 0.0, 80.0, 80.0), scale, Some(WHITE)).unwrap()
}

/// Закрашенные строки столбца `x`.
fn rows(p: &Pixels, x: u32) -> Vec<u32> {
    (0..p.height()).filter(|&y| p.pixel(x, y) != Some(WHITE)).collect()
}

#[test]
fn thickness_and_offset() {
    let fonts = fonts();
    let f = font(&fonts, 20.0);
    let under = |spec| rows(&draw(line(&f, LineKind::Underline, spec, Vec::new()), 1.0), 30);
    // auto: толщина 20/10 = 2, отступ max(1, ceil(2/2)) = 1 от базовой линии.
    let auto = LineSpec::default();
    assert_eq!(under(auto), [41, 42]);
    // Толщина 5: отступ ceil(5/2) = 3.
    assert_eq!(under(LineSpec { thickness: LineThickness::Px(5.0), ..auto }), [43, 44, 45, 46, 47]);
    // Меньше пикселя не бывает.
    assert_eq!(under(LineSpec { thickness: LineThickness::Px(0.0), ..auto }), [41]);
    // Заданный отступ отсчитывается от самой базовой линии.
    assert_eq!(under(LineSpec { offset: LineOffset::Px(0.0), ..auto }), [40, 41]);
    assert_eq!(under(LineSpec { offset: LineOffset::Px(-3.0), ..auto }), [37, 38]);
    // double: вторая линия через толщину + 1.
    assert_eq!(under(LineSpec { style: LineStyle::Double, ..auto }), [41, 42, 44, 45]);
    // under — ниже auto.
    assert!(under(LineSpec { position: LinePosition::Under, ..auto })[0] > 41);
}

/// Отступ и толщина больше `LayoutUnit` насыщаются (`ClampTo<int>`, `LayoutUnit::FromFloatRound`):
/// линия уходит в свою сторону, знак не переворачивается.
#[test]
fn huge_lengths_saturate() {
    let fonts = fonts();
    let f = font(&fonts, 20.0);
    let styles = [LineStyle::Solid, LineStyle::Double, LineStyle::Dotted, LineStyle::Dashed, LineStyle::Wavy];
    for scale in [1.0, 2.0] {
        for px in [1e9, -1e9, 1e30, -1e30] {
            for position in [LinePosition::Auto, LinePosition::FromFont, LinePosition::Under] {
                for style in styles {
                    let spec = LineSpec { style, position, offset: LineOffset::Px(px), ..LineSpec::default() };
                    let item = line(&f, LineKind::Underline, spec, Vec::new());
                    let Item::Decoration(d) = &item else { unreachable!() };
                    let y = d.bounds(scale).y;
                    assert!(y * px.signum() > 1e7, "{position:?} {style:?} {px} x{scale}: {y}");
                    assert_eq!(rows(&draw(item, scale), 30), [0; 0], "{position:?} {style:?} {px} x{scale}");
                }
            }
        }
        // Толщина: под `auto` отступ растёт с ней, `overline` и `line-through` уходят вверх.
        for kind in [LineKind::Underline, LineKind::Overline, LineKind::LineThrough] {
            for (style, px) in styles.into_iter().flat_map(|s| [1e6, 33_554_428.0, 1e9].map(|px| (s, px))) {
                let spec = LineSpec { style, thickness: LineThickness::Px(px), ..LineSpec::default() };
                let item = line(&f, kind, spec, Vec::new());
                let Item::Decoration(d) = &item else { unreachable!() };
                let b = d.bounds(scale);
                assert!([b.y, b.height].iter().all(|v| v.is_finite()), "{kind:?} {style:?} {px}: {b:?}");
                assert!(b.height >= 0.99 * px && b.height < 3.0 * px, "{kind:?} {style:?} {px}: {b:?}");
                if style == LineStyle::Solid {
                    assert_eq!(b.y > 0.0, kind == LineKind::Underline, "{kind:?}: {b:?}");
                }
                draw(item, scale);
            }
        }
    }
}

/// KaTeX с правкой записи таблицы `post`.
fn patched_post(patch: impl Fn(&mut Vec<u8>, usize)) -> Vec<u8> {
    let mut data = include_bytes!("../data/webfont/KaTeX_Main-Regular.ttf").to_vec();
    let tables = usize::from(u16::from_be_bytes([data[4], data[5]]));
    let entry = (0..tables).map(|i| 12 + 16 * i).find(|&e| &data[e..e + 4] == b"post").unwrap();
    patch(&mut data, entry);
    data
}

fn from_font_rows(f: &Font<'_>) -> Vec<u32> {
    let spec = LineSpec { position: LinePosition::FromFont, thickness: LineThickness::FromFont, ..LineSpec::default() };
    rows(&draw(line(f, LineKind::Underline, spec, Vec::new()), 1.0), 30)
}

/// `from-font` берёт значение таблицы `post` и тогда, когда оно нулевое
/// (`ComputeUnderlineOffsetFromFont` проверяет наличие, text_decoration_offset.cc:40).
#[test]
fn from_font_zero_is_a_value() {
    let fonts = fonts();
    // `underlinePosition` и `underlineThickness` — в долях 1000.
    let rows_of = |position: i16, thickness: i16| {
        let data = patched_post(|data, entry| {
            let at = u32::from_be_bytes(data[entry + 8..entry + 12].try_into().unwrap()) as usize;
            data[at + 8..at + 10].copy_from_slice(&position.to_be_bytes());
            data[at + 10..at + 12].copy_from_slice(&thickness.to_be_bytes());
        });
        let web = fonts.web_typeface(&data).unwrap();
        let q = WebFontQuery {
            computed_size: 40.0,
            specified_size: 40.0,
            request: FontSelectionRequest::new(400.0, 100.0, 0.0),
            italic_keyword: false,
            synthesis_weight: true,
            synthesis_style: true,
            optical_sizing: true,
            variation_settings: &[],
        };
        from_font_rows(&fonts.web_font(&web, &FaceDescriptors::default(), &q))
    };
    assert_eq!(rows_of(-100, 50), [44, 45]);
    assert_eq!(rows_of(0, 50), [40, 41]);
}

/// Без таблицы `post` `from-font` — как `auto`. Веб-шрифт без неё OTS отвергает, поэтому шрифт
/// системный.
#[test]
fn from_font_without_post_is_auto() {
    let dir = std::env::temp_dir().join(format!("untra-no-post-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let data = patched_post(|data, entry| data[entry..entry + 4].copy_from_slice(b"posu"));
    std::fs::write(dir.join("Main.ttf"), data).unwrap();
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let mut settings = untra_profile::load(text).unwrap().fonts;
    settings.families.push("KaTeX_Main".into());
    let fonts = Fonts::with_dir(&settings, &dir).unwrap();
    let f = fonts.font(&FontQuery { families: &["KaTeX_Main"], size_px: 40.0, weight: 400, italic: false }).unwrap();
    // Толщина 40/10 = 4, отступ ceil(4/2) = 2.
    assert_eq!(from_font_rows(&f), [42, 43, 44, 45]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn over_and_through() {
    let fonts = fonts();
    let f = font(&fonts, 20.0);
    let top = BASE as u32 - f.metrics().ascent as u32;
    let at = |kind, style| rows(&draw(line(&f, kind, LineSpec { style, ..LineSpec::default() }, Vec::new()), 1.0), 30);
    // Нижний край `overline` — верх текста; вторая линия — выше.
    assert_eq!(at(LineKind::Overline, LineStyle::Solid), [top - 2, top - 1]);
    assert_eq!(at(LineKind::Overline, LineStyle::Double), [top - 5, top - 4, top - 2, top - 1]);
    // `line-through`: 2/3 подъёма минус половина толщины.
    let y = (top as f32 + 2.0 * f.metrics().ascent / 3.0 - 1.0 + 0.5).floor() as u32;
    assert_eq!(at(LineKind::LineThrough, LineStyle::Solid), [y, y + 1]);
}

#[test]
fn device_scale() {
    // При масштабе 2 расчёт — от кегля 40: толщина 4, отступ 2.
    let fonts = fonts();
    let f = font(&fonts, 20.0);
    let p = draw(line(&f, LineKind::Underline, LineSpec::default(), Vec::new()), 2.0);
    assert_eq!(rows(&p, 60), [82, 83, 84, 85]);
}

#[test]
fn skip_ink() {
    let fonts = fonts();
    let f = font(&fonts, 20.0);
    let holes = |kind, text: &str, x: f32| -> Vec<u32> {
        let ink = Ink { font: f.clone(), text: text.to_owned(), x, baseline: BASE, spacing: Spacing::default() };
        let p = draw(line(&f, kind, LineSpec::default(), vec![ink]), 1.0);
        let y = rows(&draw(line(&f, kind, LineSpec::default(), Vec::new()), 1.0), 30)[0];
        (10..70).filter(|&x| p.pixel(x, y) == Some(WHITE)).collect()
    };
    let gaps = |kind, text: &str| holes(kind, text, 10.0).len();
    assert_eq!(gaps(LineKind::Underline, "Hxm"), 0, "буквы над линией");
    assert!(gaps(LineKind::Underline, "pgq") > 0, "нижние выносные");
    assert_eq!(gaps(LineKind::LineThrough, "pgq"), 0, "line-through не прерывается");
    // Исключённый знак линию не прерывает, а соседние прерывают на тех же местах.
    assert_eq!(gaps(LineKind::Underline, "///"), 0, "косая черта");
    let alone = holes(LineKind::Underline, "p", 10.0 + f.width("/"));
    assert!(!alone.is_empty());
    assert_eq!(holes(LineKind::Underline, "/p/", 10.0), alone);
}

/// Пересечения с глифами ищутся от базовой линии текста, округлённой до пикселя, а линия стоит от
/// точной базовой линии бокса (`ClipDecorationLine`: `upper = bounds.y() - text_baseline`): разрывы
/// под текстом на дробной базовой линии — те же, что под текстом на округлённой.
#[test]
fn skip_ink_from_rounded_baseline() {
    let fonts = fonts();
    let f = font(&fonts, 40.0);
    let holes = |text: &str, baseline: f32, box_baseline: f32| -> Vec<u32> {
        let ink = Ink { font: f.clone(), text: text.to_owned(), x: 10.0, baseline, spacing: Spacing::default() };
        let Item::Decoration(mut d) = line(&f, LineKind::Underline, LineSpec::default(), vec![ink]) else {
            unreachable!()
        };
        (d.baseline, d.box_baseline) = (baseline, box_baseline);
        let p = draw(Item::Decoration(d), 1.0);
        // Толщина 4, отступ 2: вторая строка линии.
        (10..70).filter(|&x| p.pixel(x, BASE as u32 + 3) == Some(WHITE)).collect()
    };
    let mut moved = 0;
    for text in ["g", "j", "y", "Q", ",", ";", "ç"] {
        for shift in [-0.4, 0.4] {
            let at = BASE + shift;
            assert_eq!(holes(text, at, at), holes(text, BASE, at), "{text} {shift}");
            moved += usize::from(holes(text, BASE, at) != holes(text, BASE, BASE));
        }
    }
    assert!(moved > 0, "сдвиг линии на долю пикселя разрывов не меняет: проверка пустая");
}

#[test]
fn shadow_of_line() {
    let fonts = fonts();
    let f = font(&fonts, 20.0);
    let Item::Decoration(d) = line(&f, LineKind::Underline, LineSpec::default(), Vec::new()) else { unreachable!() };
    let layer = ShadowLayer { x: 0.0, y: 5.0, color: [1.0, 0.0, 0.0, 1.0], ..ShadowLayer::default() };
    let p = draw(Item::Shadow(Shadow::Lines { lines: vec![*d], layers: vec![layer] }), 1.0);
    // Только тень: линия (строки 41 и 42) со сдвигом, цветом тени.
    assert_eq!(rows(&p, 30), [46, 47]);
    assert_eq!(p.pixel(30, 46), Some(Rgba::new(255, 0, 0, 255)));
}
