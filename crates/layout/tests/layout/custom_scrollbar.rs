//! Толщина полос по `::-webkit-scrollbar` своя у каждой оси во всех способах раскладки. Ожидания —
//! Chrome 157.0.8103.78 win64 (`crates/page/tests/it/custom_scrollbar.tsv`, случаи `axes`,
//! `containers`, `writing`); полоса темы — 15 px.

use std::sync::Arc;

use super::pseudo::run_css;
use super::*;
use untra_css::parse_stylesheet;
use untra_layout::ImageArea;
use untra_style::{Origin, StyleSheet};

const BARS: &str = "article::-webkit-scrollbar { width: 7px; height: 11px }";

/// Бокс 120×90 с `overflow: scroll` и ребёнком на всё содержимое: рамка ребёнка от бокса.
#[test]
fn axes_have_their_own_thickness() {
    #[rustfmt::skip]
    let cases = [
        ("display: block", "height: 100%", (0., 0., 113., 79.)),
        ("display: flex", "flex: 1", (0., 0., 113., 79.)),
        ("display: grid; grid-template: 1fr / 1fr", "", (0., 0., 113., 79.)),
        ("display: block; direction: rtl", "height: 100%", (7., 0., 113., 79.)),
        ("display: block; writing-mode: vertical-rl", "inline-size: 100%; block-size: 10px", (103., 0., 10., 79.)),
        ("display: block; writing-mode: vertical-lr", "inline-size: 100%; block-size: 10px", (0., 0., 10., 79.)),
    ];
    for (own, kid, want) in cases {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let s = t.el(body, "article", &format!("width: 120px; height: 90px; overflow: scroll; {own}"));
        let k = t.el(s, "div", &format!("display: block; {kid}"));
        let l = run_css(&t, BARS);
        let (s, k) = (bx(&l, s), bx(&l, k));
        let got = (k.offset.left - s.offset.left, k.offset.top - s.offset.top, k.size.width, k.size.height);
        assert_eq!(got, (px(want.0), px(want.1), px(want.2), px(want.3)), "{own}");
    }
}

/// Размер по содержимому 30×20: 37×31.
#[test]
fn shrink_to_fit_adds_each_axis() {
    for own in ["float: left", "position: absolute", "display: inline-flex", "display: inline-grid"] {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let s = t.el(body, "article", &format!("display: block; overflow: scroll; {own}"));
        t.el(s, "div", "display: block; width: 30px; height: 20px");
        let l = run_css(&t, BARS);
        assert_eq!((bx(&l, s).size.width, bx(&l, s).size.height), (px(37.), px(31.)), "{own}");
    }
}

/// Толщина — от состояния полосы: 9×10 вместо 5×6, когда правило действует. Ожидания — случаи
/// `bars-*` той же таблицы.
#[test]
fn thickness_follows_state() {
    let (tall, wide, both) = ("width: 10px; height: 300px", "width: 300px; height: 10px", "width: 300px; height: 300px");
    #[rustfmt::skip]
    let cases = [
        (":disabled", "overflow: scroll", "", (9., 10.)),
        (":disabled", "overflow: scroll", tall, (5., 10.)),
        (":disabled", "overflow: scroll", wide, (9., 6.)),
        (":disabled", "overflow: auto", both, (5., 6.)),
        (":enabled", "overflow: scroll", "", (5., 6.)),
        (":enabled", "overflow: scroll", both, (9., 10.)),
        (":enabled", "overflow: scroll auto", tall, (9., 6.)),
        (":corner-present", "overflow: scroll", "", (9., 10.)),
        (":corner-present", "overflow: auto", both, (9., 10.)),
        (":corner-present", "overflow: auto", "width: 112px; height: 300px", (5., 0.)),
        (":corner-present", "overflow: hidden scroll", tall, (5., 0.)),
        (":corner-present", "overflow: hidden auto; resize: both", tall, (9., 0.)),
        (":corner-present", "overflow: auto hidden; resize: both", wide, (0., 10.)),
        (":not(:corner-present)", "overflow: hidden scroll", tall, (9., 0.)),
        (":not(:corner-present)", "overflow: scroll", both, (5., 6.)),
    ];
    for (state, own, kid, want) in cases {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let s = t.el(body, "article", &format!("display: block; width: 120px; height: 90px; {own}"));
        t.el(s, "div", &format!("display: block; {kid}"));
        let css = format!(
            "article::-webkit-scrollbar {{ width: 5px; height: 6px }} \
             article::-webkit-scrollbar{state} {{ width: 9px; height: 10px }}"
        );
        let l = run_css(&t, &css);
        let client = l.client_size(&t, s);
        assert_eq!((client.width, client.height), (px(120. - want.0), px(90. - want.1)), "{state} {own} {kid}");
    }
}

/// У полос `fieldset` одна полоса и `resize` уголка не дают: полосы — у анонимного содержимого, а
/// `resize` ему не передаётся (`LayoutFieldset::UpdateAnonymousChildStyle`, layout_fieldset.cc;
/// `IsScrollCornerVisible`, paint_layer_scrollable_area.cc, Chrome 157).
#[test]
fn fieldset_bar_has_no_resizer_corner() {
    for (tag, want) in [("fieldset", 115.), ("article", 111.)] {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let own = "display: block; width: 120px; height: 90px; overflow: hidden scroll; resize: both";
        let s = t.el(body, tag, own);
        let kid = t.el(s, "div", "display: block; height: 10px");
        let css = "::-webkit-scrollbar { width: 5px } ::-webkit-scrollbar:corner-present { width: 9px }";
        assert_eq!(bx(&run_css(&t, css), kid).size.width, px(want), "{tag}");
    }
}

/// Правило уголка само убирает полосу: итог решает порядок пересчёта осей (ответы Chrome —
/// `bars-corner-none` в `page/tests/it/custom_scrollbar.tsv`).
#[test]
fn corner_rule_removes_a_bar() {
    let both = "width: 300px; height: 300px";
    for (own, kid, want) in [
        ("overflow: auto", both, (5., 0.)),
        ("overflow: scroll", both, (0., 6.)),
        ("overflow: scroll", "", (5., 6.)),
    ] {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let s = t.el(body, "article", &format!("display: block; width: 120px; height: 90px; {own}"));
        t.el(s, "div", &format!("display: block; {kid}"));
        let l = run_css(
            &t,
            "article::-webkit-scrollbar { width: 5px; height: 6px } \
             article::-webkit-scrollbar:corner-present { display: none }",
        );
        let client = l.client_size(&t, s);
        assert_eq!((client.width, client.height), (px(120. - want.0), px(90. - want.1)), "{own} {kid}");
    }
}

/// Полоса, занявшая место в этой раскладке, состояния больше не меняет: без переполнения она
/// `:disabled` и появляется, в оставшейся ширине переполнение есть, но `:enabled` (толщина 0) уже
/// не наступает (`UpdateScrollbarEnabledState`, paint_layer_scrollable_area.cc:987).
#[test]
fn appeared_bar_keeps_state() {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let s = t.el(body, "article", "display: block; width: 120px; height: 90px; overflow: hidden scroll");
    for _ in 0..2 {
        t.el(s, "div", "display: block; float: left; width: 55px; height: 50px");
    }
    let l = run_css(
        &t,
        "article::-webkit-scrollbar { width: 16px } article::-webkit-scrollbar:enabled { width: 0 }",
    );
    assert_eq!(l.client_size(&t, s).width, px(104.));
}

/// Полосу со стилем `::-webkit-scrollbar` тема не рисует (`CustomScrollbarTheme`), ручка `resize` остаётся.
#[test]
fn theme_does_not_paint_own_bars() {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    const BOX: &str = "display: block; width: 120px; height: 90px; overflow: scroll";
    t.el(body, "article", BOX);
    let sized = t.el(body, "article", &format!("{BOX}; resize: both"));
    let theme = t.el(body, "div", BOX);
    let l = run_css(&t, BARS);
    let bars: Vec<_> = l
        .paint(&t, &ScrollState::default())
        .iter()
        .filter_map(|i| match i {
            untra_layout::PaintItem::Scrollbars(b) => {
                Some((b.el, b.horizontal.is_some(), b.vertical.is_some(), b.resizer))
            }
            _ => None,
        })
        .collect();
    assert_eq!(bars, [(Some(sized), false, false, true), (Some(theme), true, true, false)]);
}

/// Рамка части полосы и красный канал её фона.
type Part = ([f32; 4], Option<u8>);

/// Боксы частей полос элемента `el` (без его собственного): рамка от угла элемента и красный канал
/// фона; и есть ли у него команда темы.
fn own_parts(t: &Tree, css: &str, el: u32) -> (Vec<Part>, bool) {
    let l = run_css(t, css);
    let at = bx(&l, el).offset;
    let mut theme = false;
    let mut parts = Vec::new();
    for item in l.paint(t, &ScrollState::default()).iter() {
        match item {
            untra_layout::PaintItem::Box(b) if b.el == el => {
                let (o, s) = (b.border_box.offset, b.border_box.size);
                let rect = [o.left - at.left, o.top - at.top, s.width, s.height].map(|v| v.to_f32());
                parts.push((rect, b.background.map(|c| c.r.round() as u8)));
            }
            untra_layout::PaintItem::Scrollbars(b) => theme |= b.el == Some(el),
            _ => {}
        }
    }
    parts.remove(0);
    (parts, theme)
}

/// Кнопки, дорожка с полями, ползунок и уголок обеих полос: `CustomScrollbar::ButtonRect`, `TrackRect`
/// (custom_scrollbar.cc:287, 328), `CalculateScrollbarThumbLength` (scroll_utils.cc:66), порядок —
/// `PaintTrackBackgroundAndButtons` (custom_scrollbar_theme.cc:155), Chrome 157.
#[test]
fn own_bar_parts_geometry() {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let own = "display: block; width: 120px; height: 90px; border: 2px solid; overflow: scroll";
    let s = t.el(body, "article", own);
    t.el(s, "div", "display: block; width: 300px; height: 300px");
    let css = "::-webkit-scrollbar { width: 10px; height: 8px; background: rgb(10, 0, 0) } \
               ::-webkit-scrollbar-button { width: 6px; height: 6px; background: rgb(20, 0, 0) } \
               ::-webkit-scrollbar-track { margin: 3px; background: rgb(30, 0, 0) } \
               ::-webkit-scrollbar-thumb { background: rgb(40, 0, 0) } \
               ::-webkit-scrollbar-corner { background: rgb(50, 0, 0) }";
    let (parts, theme) = own_parts(&t, css, s);
    let want = [
        ([2., 84., 110., 8.], Some(10)),
        ([2., 84., 6., 8.], Some(20)),
        ([106., 84., 6., 8.], Some(20)),
        ([11., 84., 92., 8.], Some(30)),
        // round(110 / 300 · 92)
        ([11., 84., 34., 8.], Some(40)),
        ([112., 2., 10., 82.], Some(10)),
        ([112., 2., 10., 6.], Some(20)),
        ([112., 78., 10., 6.], Some(20)),
        ([112., 11., 10., 64.], Some(30)),
        // round(82 / 300 · 64), не меньше 17
        ([112., 11., 10., 17.], Some(40)),
        ([112., 84., 10., 8.], Some(50)),
    ];
    assert_eq!(parts, want);
    assert!(!theme);
}

/// Углы частей — ползунка, кнопок, уголка — скругляет их `border-radius`, проценты — от размера
/// самой части; картинка фона скруглена так же, `background-clip` — у каждой свой.
#[test]
fn own_parts_are_rounded_and_clipped() {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let s = t.el(body, "article", "display: block; width: 120px; height: 90px; overflow: scroll");
    t.el(s, "div", "display: block; width: 300px; height: 300px");
    let css = "::-webkit-scrollbar { width: 10px; height: 8px; background: rgb(10, 0, 0) } \
               ::-webkit-scrollbar-button { width: 6px; height: 6px; background: rgb(20, 0, 0); border-radius: 2px } \
               ::-webkit-scrollbar-thumb { background: linear-gradient(red, blue) rgb(40, 0, 0); \
                 background-clip: padding-box; border: 1px solid transparent; border-radius: 4px 50% } \
               ::-webkit-scrollbar-corner { background: rgb(50, 0, 0); border-radius: 3px }";
    let l = run_css(&t, css);
    let half = |r: untra_layout::PhysicalRect| {
        let half = [r.size.width.to_f32() / 2.0, r.size.height.to_f32() / 2.0];
        [[4.0; 2], half, [4.0; 2], half]
    };
    let (mut boxes, mut images) = ([0; 4], 0);
    for item in l.paint(&t, &ScrollState::default()).iter() {
        match item {
            untra_layout::PaintItem::Box(b) if b.el == s => {
                let Some(c) = b.background else { continue };
                let (i, radii, clip) = match c.r.round() as u8 {
                    20 => (1, [[2.0; 2]; 4], ImageArea::Border),
                    40 => (2, half(b.border_box), ImageArea::Padding),
                    50 => (3, [[3.0; 2]; 4], ImageArea::Border),
                    _ => (0, [[0.0; 2]; 4], ImageArea::Border),
                };
                assert_eq!((b.radii.0, b.background_clip), (radii, clip), "{c:?}");
                boxes[i] += 1;
            }
            untra_layout::PaintItem::Images(b) if b.el == s => {
                assert_eq!(b.radii.0, half(b.border_box));
                images += 1;
            }
            _ => {}
        }
    }
    // Полоса, две кнопки и ползунок у каждой оси, общий уголок.
    assert_eq!((boxes, images), ([2, 4, 2, 1], 2));
}

/// Куски дорожки делит середина ползунка (`ScrollbarTheme::SplitTrack`), их поля сужают и его дорожку
/// (`ConstrainTrackRectToTrackPieces`, custom_scrollbar_theme.cc:118); у выключенной полосы длина
/// ползунка 0 (scrollbar_theme.cc:208), и вся дорожка — у второго куска. Chrome 157.
#[test]
fn own_track_pieces() {
    let css = "::-webkit-scrollbar { width: 10px } ::-webkit-scrollbar-track-piece { margin: 5px; background: red }";
    let bar = ([110., 0., 10., 90.], None);
    for (height, want) in [
        (300, vec![bar, ([110., 5., 10., 12.], Some(255)), ([110., 17., 10., 68.], Some(255))]),
        (10, vec![bar, ([110., 5., 10., 80.], Some(255))]),
    ] {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let s = t.el(body, "article", "display: block; width: 120px; height: 90px; overflow: hidden scroll");
        t.el(s, "div", &format!("display: block; height: {height}px"));
        assert_eq!(own_parts(&t, css, s), (want, false), "{height}");
    }
}

/// Своя ручка: без полос — в толщину темы, с полосой — в её толщину, под ней белый уголок
/// (`PaintLayerScrollableArea::CornerRect`, paint_layer_scrollable_area.cc:317;
/// `CustomScrollbarTheme::PaintScrollCorner`, custom_scrollbar_theme.cc:137, Chrome 157).
#[test]
fn own_resizer() {
    let css = "::-webkit-scrollbar { width: 10px } ::-webkit-resizer { background: rgb(0, 9, 0) }";
    for (own, want) in [
        ("overflow: hidden", vec![([105., 75., 15., 15.], Some(0))]),
        ("overflow: hidden; direction: rtl", vec![([0., 75., 15., 15.], Some(0))]),
        (
            "overflow: hidden scroll",
            vec![
                ([110., 0., 10., 80.], None),
                ([110., 80., 10., 10.], Some(255)),
                ([110., 80., 10., 10.], Some(0)),
            ],
        ),
    ] {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let s = t.el(body, "article", &format!("display: block; width: 120px; height: 90px; resize: both; {own}"));
        assert_eq!(own_parts(&t, css, s), (want, false), "{own}");
    }
}

/// Команда полос: темы (есть ли горизонтальная, вертикальная, ручка; уголок) или часть — рамка от угла
/// бокса или окна и красный канал фона.
#[derive(Debug, PartialEq)]
enum Cmd {
    Theme(bool, bool, bool, untra_layout::ScrollCorner),
    Part([f32; 4], Option<u8>),
}

fn cmds<'a>(items: impl IntoIterator<Item = &'a untra_layout::PaintItem<'a>>, at: PhysicalOffset) -> Vec<Cmd> {
    let cmd = |i: &untra_layout::PaintItem<'_>| match i {
        untra_layout::PaintItem::Box(b) => {
            let (o, s) = (b.border_box.offset, b.border_box.size);
            let rect = [o.left - at.left, o.top - at.top, s.width, s.height].map(|v| v.to_f32());
            Some(Cmd::Part(rect, b.background.map(|c| c.r.round() as u8)))
        }
        untra_layout::PaintItem::Scrollbars(b) => {
            Some(Cmd::Theme(b.horizontal.is_some(), b.vertical.is_some(), b.resizer, b.corner))
        }
        _ => None,
    };
    items.into_iter().filter_map(cmd).collect()
}

/// Свой уголок и своя ручка действуют и при полосах темы (`UpdateScrollCornerStyle`, `UpdateResizerStyle`,
/// paint_layer_scrollable_area.cc:2233, 2353), ручка темы при своих полосах — в их толщину (`CornerRect`, :317);
/// порядок — `PaintOverflowControls` (scrollable_area_painter.cc:283), Chrome 157.
#[test]
fn corner_and_resizer_with_either_bars() {
    use Cmd::{Part, Theme};
    use untra_layout::ScrollCorner::{Auto, Bare, Filled, Sized};
    const RESIZER: &str = "::-webkit-resizer { background: rgb(9, 0, 0) }";
    const CORNER: &str = "::-webkit-scrollbar-corner { background: rgb(8, 0, 0) }";
    let at = [105., 75., 15., 15.];
    let bars = "::-webkit-scrollbar { width: 10px; height: 8px }";
    let own = [110., 82., 10., 8.];
    let (h, v) = (Part([0., 82., 110., 8.], None), Part([110., 0., 10., 82.], None));
    #[rustfmt::skip]
    let cases = [
        ("overflow: scroll; resize: both", RESIZER, vec![Theme(true, true, false, Filled), Part(at, Some(9))]),
        ("overflow: hidden scroll; resize: both", RESIZER, vec![Theme(false, true, false, Filled), Part(at, Some(9))]),
        ("overflow: hidden; resize: both", RESIZER, vec![Part(at, Some(9))]),
        ("overflow: scroll", RESIZER, vec![Theme(true, true, false, Auto)]),
        ("overflow: scroll", CORNER, vec![Theme(true, true, false, Bare), Part(at, Some(8))]),
        ("overflow: scroll; resize: both", CORNER, vec![Theme(true, true, false, Bare), Part(at, Some(8)), Theme(false, false, true, Auto)]),
        // Уголка нет: полоса одна либо их нет.
        ("overflow: hidden scroll", CORNER, vec![Theme(false, true, false, Auto)]),
        ("overflow: hidden; resize: both", CORNER, vec![Theme(false, false, true, Auto)]),
        ("overflow: scroll; resize: both", bars, vec![h, v, Part(own, Some(255)), Theme(false, false, true, Sized(10., 8.))]),
    ];
    for (own, css, want) in cases {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let s = t.el(body, "article", &format!("display: block; width: 120px; height: 90px; {own}"));
        let l = run_css(&t, css);
        let items = l.paint(&t, &ScrollState::default());
        let own_items = items.iter().filter(|i| match i {
            untra_layout::PaintItem::Box(b) => b.el == s,
            untra_layout::PaintItem::Scrollbars(b) => b.el == Some(s),
            _ => false,
        });
        // Первый — сам бокс.
        assert_eq!(cmds(own_items, bx(&l, s).offset)[1..], want[..], "{own} {css}");
    }
}

/// Команды полос окна `width`×`height` с прокруткой по вертикали `y`.
fn window_cmds(t: &Tree, css: &str, (width, height): (f32, f32), y: f32) -> Vec<Cmd> {
    let sheet = StyleSheet::new(Origin::Author, Arc::new(parse_stylesheet(css, &CTX)));
    let media = Media { viewport_width: width.into(), viewport_height: height.into(), default_font_size: 16.0 };
    let viewport = Viewport { width: px(width), height: px(height) };
    let l = layout(t, &mut Styles::new(vec![sheet], media), viewport, &Mono);
    let mut s = ScrollState::default();
    l.scroll_window(&mut s, None, Some(f64::from(y)));
    cmds(&l.paint_window_scrollbars(&s, None), PhysicalOffset::default())
}

/// Свои полосы окна стоят на месте, ползунок — по прокрутке и размеру окна: `CalculateScrollbarThumbLength`
/// (scroll_utils.cc:66), `ThumbPosition` (scrollbar_theme.cc:193); уголок без стиля белый
/// (custom_scrollbar_theme.cc:137), вертикальная слева — только у кадра с `direction: rtl` у `body`
/// (`LayoutView::ShouldPlaceBlockDirectionScrollbarOnLogicalLeft`), Chrome 157.
#[test]
fn window_own_bars() {
    use Cmd::Part;
    let css = "::-webkit-scrollbar { width: 8px; height: 6px } ::-webkit-scrollbar-thumb { background: rgb(40, 0, 0) }";
    let page = |kid: &str, body: &str, frame: bool| {
        let mut t = Tree::new("display: block");
        (t.bars, t.frame) = (LINUX_BARS, frame);
        let body = t.el(0, "body", &format!("display: block; margin: 0; {body}"));
        t.el(body, "div", &format!("display: block; {kid}"));
        t
    };
    let tall = page("height: 3000px", "", false);
    #[rustfmt::skip]
    let cases = [
        (&tall, (800., 600.), 0., vec![Part([792., 0., 8., 600.], None), Part([792., 0., 8., 120.], Some(40))]),
        (&tall, (800., 600.), 1200., vec![Part([792., 0., 8., 600.], None), Part([792., 240., 8., 120.], Some(40))]),
        (&tall, (400., 300.), 0., vec![Part([392., 0., 8., 300.], None), Part([392., 0., 8., 30.], Some(40))]),
        (&page("height: 3000px", "direction: rtl", true), (800., 600.), 0., vec![Part([0., 0., 8., 600.], None), Part([0., 0., 8., 120.], Some(40))]),
        (&page("height: 3000px", "direction: rtl", false), (800., 600.), 0., vec![Part([792., 0., 8., 600.], None), Part([792., 0., 8., 120.], Some(40))]),
        (&page("width: 1584px; height: 2970px", "", false), (800., 600.), 0., vec![
            Part([0., 594., 792., 6.], None), Part([0., 594., 396., 6.], Some(40)),
            // round(594 / 2970 · 594)
            Part([792., 0., 8., 594.], None), Part([792., 0., 8., 119.], Some(40)),
            Part([792., 594., 8., 6.], Some(255)),
        ]),
        (&page("height: 10px", "", false), (800., 600.), 0., vec![]),
    ];
    for (i, (t, size, y, want)) in cases.into_iter().enumerate() {
        assert_eq!(window_cmds(t, css, size, y), want, "случай {i}");
    }
}

/// Чьи стили у полос окна: `body` с боксом и своей полосой, затем `html`; стандартные свойства корня —
/// полосы темы (`ScrollbarStyleSource`, paint_layer_scrollable_area.cc:1576, Chrome 157).
#[test]
fn window_bar_style_source() {
    use Cmd::{Part, Theme};
    use untra_layout::ScrollCorner::Auto;
    let body_bar = "body::-webkit-scrollbar { width: 8px; background: rgb(1, 0, 0) }";
    let html_bar = "html::-webkit-scrollbar { width: 12px; background: rgb(2, 0, 0) }";
    let both = format!("{body_bar} {html_bar}");
    let both = both.as_str();
    let of_body = || vec![Part([792., 0., 8., 600.], Some(1))];
    let of_html = || vec![Part([788., 0., 12., 600.], Some(2))];
    let theme = || vec![Theme(false, true, false, Auto)];
    #[rustfmt::skip]
    let cases = [
        ("", "display: block", both, of_body()),
        ("", "display: block", html_bar, of_html()),
        ("", "display: inline", both, of_html()),
        ("", "display: block; scrollbar-width: thin", both, of_html()),
        ("scrollbar-width: auto", "display: block", both, of_body()),
        ("scrollbar-color: red blue", "display: block", both, theme()),
        ("", "display: block", "div::-webkit-scrollbar { width: 8px }", theme()),
        // Уголок и ручка полосам темы у окна ни от кого не достаются.
        ("", "display: block", "::-webkit-scrollbar-corner, ::-webkit-resizer { background: red }", theme()),
    ];
    for (html, body, css, want) in cases {
        let mut t = Tree::new(&format!("display: block; {html}"));
        t.bars = LINUX_BARS;
        let b = t.el(0, "body", &format!("margin: 0; {body}"));
        t.el(b, "div", "display: block; height: 3000px");
        assert_eq!(window_cmds(&t, css, (800., 600.), 0.), want, "{html} | {body} | {css}");
    }
}

/// Части наследуют стиль хозяина: его смена без раскладки отрисовку полос окна не обновит — только заново.
#[test]
fn window_host_needs_layout_to_repaint() {
    let mut t = Tree::new("display: block");
    t.bars = LINUX_BARS;
    let body = t.el(0, "body", "display: block; margin: 0");
    let div = t.el(body, "div", "display: block; height: 3000px");
    let css = "body::-webkit-scrollbar { width: 8px } body::-webkit-scrollbar-thumb { background: currentcolor }";
    for (el, want) in [(body, false), (div, true)] {
        let sheet = StyleSheet::new(Origin::Author, Arc::new(parse_stylesheet(css, &CTX)));
        let media = Media { viewport_width: 800.0, viewport_height: 600.0, default_font_size: 16.0 };
        let mut styles = Styles::new(vec![sheet], media);
        let l = layout(&t, &mut styles, Viewport { width: px(800.0), height: px(600.0) }, &Mono);
        styles.baseline();
        assert!(t.nodes[el as usize].style.set(PropertyId::Color, "rgb(0 160 0)", false, &CTX));
        styles.invalidate(el, untra_style::Change::Own);
        styles.refresh(&t);
        assert_eq!(l.repaint(&t, &styles).is_some(), want, "{el}");
    }
}

/// Смена цвета хозяина полосы пересчитывает и без раскладки между сменами: итог правила
/// `:corner-present`, само убирающего полосу, зависит от числа смен. Ожидания для нуля и одной смены —
/// случаи `dyn-corner-none-still` и `-touch-scroll` таблицы; для двух без раскладки Chrome не снят, ответ
/// взят от `-touch-twice` (раскладка между сменами), как следует из `UpdateAfterStyleChange`.
#[test]
fn restyle_without_layout_recalcs_bars() {
    let css = "article::-webkit-scrollbar { width: 5px; height: 6px } article::-webkit-scrollbar:corner-present { display: none }";
    let cases: [(&[&str], (f32, f32)); 3] =
        [(&[], (120., 84.)), (&["red"], (115., 84.)), (&["red", "blue"], (115., 90.))];
    for (colors, want) in cases {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let s = t.el(body, "article", "display: block; width: 120px; height: 90px; overflow: scroll");
        t.el(s, "div", "display: block; width: 300px; height: 300px");
        let sheet = StyleSheet::new(Origin::Author, Arc::new(parse_stylesheet(css, &CTX)));
        let media = Media { viewport_width: 800.0, viewport_height: 600.0, default_font_size: 16.0 };
        let mut styles = Styles::new(vec![sheet], media);
        let view = Viewport { width: px(800.0), height: px(600.0) };
        let mut l = layout(&t, &mut styles, view, &Mono);
        styles.baseline();
        styles.laid_out();
        for &color in colors {
            assert!(t.nodes[s as usize].style.set(PropertyId::Color, color, false, &CTX));
            styles.invalidate(s, untra_style::Change::Own);
            styles.update(&t);
            l.restyle_bars(&t, &mut styles, None);
        }
        assert_eq!(l.bars_moved(), !colors.is_empty());
        assert!(!styles.refresh(&t).needs_layout());
        let next = untra_layout::layout_with_hint(&t, &mut styles, view, &Mono, l.scrollbar_hint());
        let client = next.client_size(&t, s);
        assert_eq!((client.width, client.height), (px(want.0), px(want.1)), "{colors:?}");
    }
}
