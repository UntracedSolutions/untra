//! Кадр с отсевом побайтно равен кадру без него, а невидимое в список не попадает.

use std::sync::Arc;

use untra_gfx::{self as gfx, FilterOp, Item, Rgba};
use untra_layout::{
    Child, Color, GfxText, Images, LayoutUnit, NoFontFaces, PaintClip, PaintScrollbars, PaintSurface, PhysicalOffset, PhysicalRect, PhysicalSize,
    Radii, RectF, RoundedClip, ScrollbarAxis, TextMeasure,
};
use untra_style::ComputedStyle;

use super::*;
use crate::screenshot::{ScrollbarTheme, listed};

const W: f32 = 160.0;
const H: f32 = 120.0;
const IDENTITY: [f64; 9] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];

fn px(v: f32) -> LayoutUnit {
    LayoutUnit::from_f32(v)
}

fn area([x, y, w, h]: [f32; 4]) -> PhysicalRect {
    PhysicalRect { offset: PhysicalOffset { left: px(x), top: px(y) }, size: PhysicalSize { width: px(w), height: px(h) } }
}

fn profile() -> untra_profile::Profile {
    untra_profile::load(include_str!("../../../../profile/examples/linux-x64-cft157-ref.json")).expect("профиль")
}

fn with_measure(f: impl FnOnce(&GfxText)) {
    crate::style::testfonts::setup();
    let m = crate::style::text_measure(&Arc::new(profile()));
    f((*m).as_ref().expect("shaper Skia"));
}

/// Начальный стиль с объявлениями `css`.
fn styled(css: &[(PropertyId, &str)]) -> ComputedStyle {
    let ctx = untra_css::Context { enabled: &|_| false, ua_sheet: false, quirks: false };
    let mut s = (*ComputedStyle::initial()).clone();
    for (p, text) in css {
        for (p, v) in untra_css::parse_value(*p, text, &ctx).expect("значение") {
            s.set(p, v);
        }
    }
    s
}

/// Отрезок `text` стиля `s`: левый край и базовая линия — `at`.
fn run<'a>(m: &GfxText, s: &'a ComputedStyle, text: &'a str, at: (f32, f32)) -> PaintText<'a> {
    PaintText {
        node: Child::Text(0),
        chars: 0..text.chars().count() as u32,
        text,
        x: px(at.0),
        baseline: px(at.1),
        width: m.width(text, s),
        style: s,
        color: Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 },
        decorations: std::borrow::Cow::Borrowed(&[]),
        fixed: false,
    }
}

fn moved(m: [f64; 9], fixed: bool) -> PaintItem<'static> {
    PaintItem::TransformBegin { el: 1, matrix: Box::new(m), origin: (0.0, 0.0), surface: None, fixed }
}

fn clip(r: [f32; 4]) -> PaintItem<'static> {
    PaintItem::ClipBegin(PaintClip { el: 1, rect: area(r), rounded: None, fixed: false })
}

/// Кадр и сколько в списке команд текста и полос прокрутки.
struct Shot {
    bgra: Vec<u8>,
    texts: usize,
    bars: usize,
}

/// Кадр прокрученного на `scroll` документа; `cull` — с отсевом.
fn shot(m: &GfxText, items: &[PaintItem<'_>], scroll: (f32, f32), scale: f32, cull: bool) -> Shot {
    let faces = NoFontFaces;
    let text = m.with_selector(&faces);
    let seen = ClipRect::new(scroll.0, scroll.1, W, H);
    let cull = if cull { Cull::to(seen, scale, 1.0) } else { Cull::off() };
    let bars = ScrollbarTheme::new(&profile(), Some(m));
    let list = listed(None, items, false, seen, scroll, seen, Some(&text), &bars, &mut |_, _| None, &mut |_, _| None, cull);
    let white = Rgba::new(255, 255, 255, 255);
    let frame = gfx::record_with(&list, seen, scale, white, &mut |_, _| Ok(None)).expect("запись").raster().expect("растр");
    let count = |f: fn(&Item<'_>) -> bool| list.items.iter().filter(|i| f(i)).count();
    Shot { bgra: frame.bgra, texts: count(|i| matches!(i, Item::Text { .. })), bars: count(|i| matches!(i, Item::Scrollbars(_))) }
}

/// Кадры в масштабах 1 и 1.5 с отсевом и без равны, на них что-то есть; команд текста без отсева и с ним — `texts`.
#[track_caller]
fn same(m: &GfxText, items: &[PaintItem<'_>], scroll: (f32, f32), texts: (usize, usize)) {
    for scale in [1.0, 1.5] {
        let (all, seen) = (shot(m, items, scroll, scale, false), shot(m, items, scroll, scale, true));
        assert!(all.bgra.iter().any(|&b| b != 255), "кадр пуст, масштаб {scale}");
        assert!(all.bgra == seen.bgra, "кадры различаются, масштаб {scale}");
        assert_eq!((all.texts, seen.texts), texts, "масштаб {scale}");
    }
}

fn small() -> ComputedStyle {
    styled(&[(PropertyId::FontSize, "10px")])
}

/// Страница в 40 строк через 100 px: начало, середина, конец.
#[test]
fn scrolled_page() {
    with_measure(|m| {
        let s = small();
        let items: Vec<_> = (0..40).map(|i| PaintItem::Text(run(m, &s, "Строка", (8.0, 40.0 + 100.0 * i as f32)))).collect();
        for (top, left) in [(0.0, 5), (2000.0, 8), (3900.0, 4)] {
            same(m, &items, (0.0, top), (40, left));
        }
    });
}

/// Перо за краем кадра, а чернила в кадре: со всех сторон, шаг в пиксель.
#[test]
fn ink_past_the_edge() {
    with_measure(|m| {
        let s = styled(&[(PropertyId::FontSize, "40px"), (PropertyId::FontStyle, "italic")]);
        let mut cut = 0;
        for d in 0..40 {
            let d = d as f32;
            let w = m.width("fgÅ", &s).to_f32();
            for at in [(20.0, H + d), (20.0, d - 20.0), (W - 5.0 + d, 60.0), (5.0 - w - d, 60.0)] {
                let items = [PaintItem::Text(run(m, &s, "fgÅ", at))];
                let (all, seen) = (shot(m, &items, (0.0, 0.0), 1.0, false), shot(m, &items, (0.0, 0.0), 1.0, true));
                assert!(all.bgra == seen.bgra, "перо {at:?}");
                cut += usize::from(at.1 > H + 3.0 && all.bgra.iter().any(|&b| b != 255));
            }
        }
        assert!(cut > 10, "чернил за краем почти нет: {cut}");
    });
}

/// Тень и размытие отбрасывают в кадр текст, который сам далеко за ним.
#[test]
fn shadows_reach_the_frame() {
    with_measure(|m| {
        for (shadow, y) in [("0 -900px red", 960.0), ("0 900px 6px red", -840.0)] {
            let s = styled(&[(PropertyId::FontSize, "10px"), (PropertyId::TextShadow, shadow)]);
            let items = [PaintItem::Text(run(m, &s, "Тень", (20.0, y))), PaintItem::Text(run(m, &s, "Тень", (20.0, 5000.0)))];
            same(m, &items, (0.0, 0.0), (2, 1));
        }
    });
}

/// Знаки стоят стопкой: чем их больше, тем дальше чернила от пера.
#[test]
fn stacked_marks_reach_further() {
    with_measure(|m| {
        let s = small();
        let stack = format!("a{}", "\u{301}".repeat(20));
        let cull = Cull::to(ClipRect::new(0.0, 0.0, W, H), 1.0, 1.0);
        let at = (20.0, H + 20.0 * 330.0);
        assert!(!cull.hides_text(&run(m, &s, &stack, at), (0.0, 0.0)));
        assert!(cull.hides_text(&run(m, &s, "a", at), (0.0, 0.0)));
    });
}

/// `size-adjust` грани растит глиф.
#[test]
fn size_adjust_reaches_further() {
    with_measure(|m| {
        let s = small();
        let t = run(m, &s, "a", (20.0, H + 1000.0));
        let hidden = |adjust| Cull::to(ClipRect::new(0.0, 0.0, W, H), 1.0, adjust).hides_text(&t, (0.0, 0.0));
        assert!(hidden(1.0) && !hidden(4.0));
    });
}

/// `position: fixed` — от начала окна; у обычного содержимого — от начала документа.
#[test]
fn fixed_follows_the_scroll() {
    with_measure(|m| {
        let s = small();
        let fixed = |y| PaintItem::Text(PaintText { fixed: true, ..run(m, &s, "Шапка", (8.0, y)) });
        let plain = |y| PaintItem::Text(run(m, &s, "Текст", (8.0, y)));
        same(m, &[fixed(40.0), plain(40.0), plain(3080.0), fixed(3080.0)], (0.0, 3000.0), (4, 2));
        // Преобразование внутри `fixed` — вокруг точки окна.
        let turn = [2.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 1.0];
        same(m, &[moved(turn, true), fixed(20.0), fixed(3020.0), PaintItem::TransformEnd], (0.0, 3000.0), (2, 1));
    });
}

/// Вложенная прокрутка: отсекает предок, за скобкой видимость прежняя.
#[test]
fn nested_clips() {
    with_measure(|m| {
        let s = small();
        let t = |y| PaintItem::Text(run(m, &s, "Строка", (8.0, y)));
        let items = [
            clip([0.0, 0.0, W, 60.0]),
            t(30.0),
            clip([0.0, -4000.0, W, 3000.0]),
            t(-2000.0),
            t(30.0),
            PaintItem::ClipEnd,
            t(50.0),
            t(900.0),
            PaintItem::ClipEnd,
            t(100.0),
            clip([0.0, 900.0, W, 60.0]),
            t(100.0),
            PaintItem::ClipEnd,
        ];
        same(m, &items, (0.0, 0.0), (7, 3));
    });
}

/// Матрица приносит далёкое в кадр и уносит близкое: перенос, поворот, масштаб, вложенность.
#[test]
fn transforms() {
    with_measure(|m| {
        let s = small();
        let t = |x, y| PaintItem::Text(run(m, &s, "Строка", (x, y)));
        let end = || PaintItem::TransformEnd;
        let shift = |x, y| [1.0, 0.0, x, 0.0, 1.0, y, 0.0, 0.0, 1.0];
        same(m, &[moved(shift(0.0, -2000.0), false), t(8.0, 2060.0), t(8.0, 60.0), end(), t(8.0, 90.0)], (0.0, 0.0), (3, 2));
        // Поворот на 90°: (x, y) → (100 − y, x − 3000).
        let turn = [0.0, -1.0, 100.0, 1.0, 0.0, -3000.0, 0.0, 0.0, 1.0];
        same(m, &[moved(turn, false), t(3010.0, 40.0), t(8.0, 40.0), end()], (0.0, 0.0), (2, 1));
        let tiny = [0.05, 0.0, 0.0, 0.0, 0.05, 0.0, 0.0, 0.0, 1.0];
        let large = styled(&[(PropertyId::FontSize, "200px")]);
        let far = PaintItem::Text(run(m, &large, "Строка", (100.0, 1500.0)));
        same(m, &[moved(tiny, false), moved(shift(0.0, -500.0), false), far, end(), end()], (0.0, 0.0), (1, 1));
        // Вырожденная матрица и перспектива — без отсева.
        let flat = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        let deep = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0001, 1.0];
        same(m, &[moved(flat, false), t(8.0, 2060.0), end(), moved(deep, false), t(8.0, 60.0), t(8.0, 9000.0), end()], (0.0, 0.0), (3, 3));
    });
}

/// Скруглённое отсечение снаружи матрицы и его повтор на группе смешивания: область сужает только
/// скобка отсечения, матрица переводит её в свои координаты.
#[test]
fn repeated_clip_outside_the_matrix() {
    with_measure(|m| {
        let s = small();
        let t = |y| PaintItem::Text(run(m, &s, "Строка", (8.0, y)));
        let border_box = area([0.0, 0.0, W, 60.0]);
        let rounded = Some(RoundedClip { border_box, radii: Radii([[12.0; 2]; 4]), widths: Default::default() });
        let round = PaintClip { el: 1, rect: border_box, rounded, fixed: false };
        let blend = gfx::Blend::from_css("multiply").expect("режим");
        for (surface, left) in [(false, 4), (true, 5)] {
            let items = [
                PaintItem::ClipBegin(round),
                PaintItem::BlendBegin { el: 2, opacity: 1.0, blend, surface, clip: Some(Box::new(round)) },
                moved([1.0, 0.0, 0.0, 0.0, 1.0, -2000.0, 0.0, 0.0, 1.0], false),
                t(2030.0),
                t(30.0),
                PaintItem::TransformEnd,
                t(50.0),
                PaintItem::BlendEnd,
                t(20.0),
                PaintItem::ClipEnd,
                t(100.0),
            ];
            same(m, &items, (0.0, 0.0), (5, left));
        }
    });
}

/// Плоскость 3D-сцены и фильтр: внутри рисуется всё.
#[test]
fn surfaces_and_filters() {
    with_measure(|m| {
        let s = small();
        let t = |y| PaintItem::Text(run(m, &s, "Строка", (8.0, y)));
        let rect = RectF { x: 0.0, y: 1900.0, width: 160.0, height: 300.0 };
        let plane = PaintItem::TransformBegin {
            el: 1,
            matrix: Box::new([1.0, 0.0, 0.0, 0.0, 1.0, -2000.0, 0.0, 0.0, 1.0]),
            origin: (0.0, 0.0),
            surface: Some(Box::new(PaintSurface { scale: Some((1.0, 1.0, true)), origin: (0.0, 0.0), rect, reach: rect, layer: false })),
            fixed: false,
        };
        same(m, &[plane, t(2060.0), t(60.0), PaintItem::TransformEnd, t(5000.0)], (0.0, 0.0), (3, 2));
        let shadow: Arc<[FilterOp]> =
            Arc::new([FilterOp::DropShadow { offset: (0.0, -2000.0), blur: 1.0, color: Rgba::new(200, 0, 0, 255) }]);
        let filter = PaintItem::FilterBegin { el: 1, filter: &shadow };
        same(m, &[filter, t(2060.0), PaintItem::FilterEnd, t(5000.0)], (0.0, 0.0), (2, 1));
    });
}

/// Письмо справа налево и отрицательный интервал: чернила левее пера.
#[test]
fn leftward_text() {
    with_measure(|m| {
        let rtl = styled(&[(PropertyId::FontSize, "10px"), (PropertyId::Direction, "rtl")]);
        let text = "שלום עולם";
        let w = m.width(text, &rtl).to_f32();
        let at = |x| PaintItem::Text(run(m, &rtl, text, (x, 40.0)));
        same(m, &[at(12.0 - w), at(W - 10.0), at(W + 900.0), at(-900.0 - w)], (0.0, 0.0), (4, 2));
        // Перо уходит на 1000 px влево от начала отрезка.
        let back = styled(&[(PropertyId::FontSize, "10px"), (PropertyId::LetterSpacing, "-100px")]);
        let t = run(m, &back, "aaaaaaaaaaaa", (1060.0, 40.0));
        same(m, &[PaintItem::Text(t)], (0.0, 0.0), (1, 1));
    });
}

/// Полосы прокрутки отсев не трогает: у окна, у `fixed`, у бокса внутри прокрученного контейнера и под
/// его краем, с уголком и без; невидимый текст рядом отсеян.
#[test]
fn scrollbars_stay() {
    with_measure(|m| {
        let s = small();
        let t = |y| PaintItem::Text(run(m, &s, "Строка", (24.0, y)));
        let axis = |position| Some(ScrollbarAxis { total: px(900.0), position });
        let bars = |r: [f32; 4], horizontal, vertical, fixed: bool| {
            let (border_box, border) = (area(r), Default::default());
            let el = (!fixed).then_some(1);
            PaintItem::Scrollbars(PaintScrollbars {
                el, border_box, border, horizontal, vertical, fixed,
                left: false, thin: false, colors: None, dark: false, system_scheme: false, resizer: false, corner: Default::default(),
            })
        };
        let items = [
            clip([10.0, 3010.0, 120.0, 80.0]),
            t(3040.0),
            bars([14.0, 3014.0, 70.0, 60.0], axis(100), axis(300), false),
            bars([60.0, 3050.0, 60.0, 90.0], None, axis(800), false),
            clip([10.0, 200.0, 120.0, 80.0]),
            t(220.0),
            bars([10.0, 200.0, 120.0, 80.0], None, axis(0), false),
            PaintItem::ClipEnd,
            PaintItem::ClipEnd,
            t(8000.0),
            bars([0.0, 0.0, W, H], axis(0), axis(400), true),
        ];
        same(m, &items, (0.0, 3000.0), (3, 1));
        let (all, seen) = (shot(m, &items, (0.0, 3000.0), 1.0, false), shot(m, &items, (0.0, 3000.0), 1.0, true));
        assert_eq!((all.bars, seen.bars), (4, 4));
        let at = |x: usize, y: usize| seen.bgra[4 * (y * W as usize + x)];
        // Уголок окна, дорожка и уголок бокса в прокрученном контейнере; рядом — фон.
        assert_eq!([at(152, 112), at(70, 30), at(76, 66), at(50, 100)], [0xfc, 0xfc, 0xfc, 0xff]);
    });
}

/// Картинка мимо кадра не берётся: судят и рамка, и поле содержимого, с прокруткой `fixed`.
#[test]
fn images() {
    let cull = Cull::to(ClipRect::new(0.0, 1000.0, W, H), 1.0, 1.0);
    let images = Images::default();
    let hidden = |border: [f32; 4], content: [f32; 4], shift| {
        let (border_box, content_box) = (area(border), area(content));
        let radii = Radii::default();
        let p = PaintImages { el: 1, border_box, padding_box: border_box, content_box, radii, images: &images, obscured: [false; 4], unfixed: false, fixed: false };
        cull.hides_images(&p, shift)
    };
    let at = |x, y| hidden([x, y, 40.0, 40.0], [x, y, 40.0, 40.0], (0.0, 0.0));
    for (x, y) in [(10.0, 1020.0), (10.0, 961.0), (10.0, 1119.0), (-39.0, 1020.0), (159.0, 1020.0)] {
        assert!(!at(x, y), "({x}, {y})");
    }
    for (x, y) in [(10.0, 20.0), (10.0, 950.0), (10.0, 1130.0), (-50.0, 1020.0), (170.0, 1020.0)] {
        assert!(at(x, y), "({x}, {y})");
    }
    let (near, far) = ([10.0, 1020.0, 40.0, 40.0], [10.0, 3000.0, 40.0, 40.0]);
    assert!(!hidden(near, far, (0.0, 0.0)) && !hidden(far, near, (0.0, 0.0)));
    assert!(!hidden([10.0, 20.0, 40.0, 40.0], [10.0, 20.0, 40.0, 40.0], (0.0, 1000.0)));
}

/// Обратная матрица: область кадра в координатах содержимого.
#[test]
fn area_before_the_matrix() {
    assert_eq!(before(&IDENTITY, [1.0, 2.0, 3.0, 4.0]), Some([1.0, 2.0, 3.0, 4.0]));
    assert_eq!(before(&[2.0, 0.0, 10.0, 0.0, 4.0, 0.0, 0.0, 0.0, 1.0], [10.0, 0.0, 30.0, 8.0]), Some([0.0, 0.0, 10.0, 2.0]));
    let empty = before(&IDENTITY, [5.0, 0.0, 4.0, 9.0]).expect("пустая");
    assert!(empty[0] > empty[2]);
}
