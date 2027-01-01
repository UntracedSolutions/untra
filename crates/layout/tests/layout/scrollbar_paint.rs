//! Команды полос прокрутки: Blink `BoxFragmentPainter::PaintOverflowControls`,
//! `PaintLayerScrollableArea` (`CornerRect`, `UsedColorSchemeScrollbars`).

use super::*;
use untra_css::{Sep, Value, ValueId};
use untra_layout::{PaintItem, PaintScrollbars};
use untra_style::ColorSchemeFlags;

fn found(l: &Layout, t: &Tree, s: &ScrollState) -> Vec<PaintScrollbars> {
    l.paint(t, s)
        .iter()
        .filter_map(|i| match i {
            PaintItem::Scrollbars(b) => Some(*b),
            _ => None,
        })
        .collect()
}

/// `scrollbar-color` значением: `css` свойство ещё не разбирает (ветка g/custom-scrollbar).
fn bar_color(t: &mut Tree, el: u32, thumb: ValueId, track: ValueId) {
    let list = Value::List(Sep::Space, vec![Value::Ident(thumb), Value::Ident(track)]);
    t.nodes[el as usize].style.set_value(PropertyId::ScrollbarColor, list);
}

/// Полосы — сразу после фона своего бокса, вне отсечения содержимого; оси, сторона, стиль.
#[test]
fn box_scrollbars() {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let a = t.el(
        body,
        "div",
        "display: block; width: 100px; height: 60px; overflow: auto; border: 2px solid red; scrollbar-width: thin",
    );
    bar_color(&mut t, a, ValueId::Red, ValueId::Blue);
    let a2 = t.el(a, "div", "display: block; height: 200px");
    let b = t.el(body, "div", "display: block; width: 100px; height: 60px; overflow: scroll; direction: rtl; resize: both");
    let c = t.el(
        body,
        "div",
        "display: block; width: 100px; height: 60px; overflow: auto",
    );
    let c2 = t.el(c, "div", "display: block; height: 200px");
    let d = t.el(
        body,
        "div",
        "display: block; width: 100px; height: 60px; overflow: hidden",
    );
    t.el(d, "div", "display: block; height: 200px");
    let l = run_mono(&t);
    let mut s = ScrollState::default();
    let seq = paint_seq(&l, &t, &s);
    let at = seq
        .iter()
        .position(|x| *x == format!("B{a}"))
        .expect("бокс");
    assert_eq!(seq[at + 1], format!("S{a}"));
    assert_eq!(
        seq.iter().filter(|x| x.starts_with('S')).count(),
        3,
        "{seq:?}"
    );
    assert!(seq.contains(&format!("B{a2}")) && seq.contains(&format!("B{c2}")));

    l.set_scroll_offset(&t, &mut s, a, None, Some(30.0));
    let f = found(&l, &t, &s);
    let of = |el: u32| *f.iter().find(|x| x.el == Some(el)).expect("полосы");
    let x = of(a);
    let v = x.vertical.expect("вертикальная");
    assert_eq!(
        (v.total.to_f32(), v.position, x.horizontal),
        (200.0, 30, None)
    );
    assert_eq!(
        (x.border.top.to_f32(), x.thin, x.left, x.dark, x.resizer),
        (2.0, true, false, false, false)
    );
    let (thumb, track) = x.colors.expect("scrollbar-color");
    assert_eq!(
        (thumb.r, thumb.b, track.r, track.b),
        (255.0, 0.0, 0.0, 255.0)
    );
    let x = of(b);
    assert!(
        x.left
            && x.resizer
            && x.horizontal.is_some()
            && x.vertical.is_some()
            && !x.thin
            && x.colors.is_none()
    );
    let x = of(c);
    assert!(!x.left && !x.resizer && !x.dark && x.colors.is_none());
}

/// Ручка (`LayoutBox::CanResize`, layout_box.cc:1469) — у контейнера прокрутки с `resize`, и без полос;
/// без них она толщиной `auto` (`CornerRect`, paint_layer_scrollable_area.cc:347). Ожидания — из кода
/// Blink 157, съёмки Chrome ещё нет.
#[test]
fn resizer_needs_scroll_container() {
    let hidden = "overflow: hidden; resize: both";
    #[rustfmt::skip]
    let cases = [
        // Стиль; есть ли полосы; есть ли ручка.
        ("div", "overflow: auto; scrollbar-width: none; resize: both", false, true),
        ("div", "overflow: auto; scrollbar-width: thin; resize: both", false, true),
        ("div", hidden, false, true),
        ("div", "overflow: scroll; resize: none", true, false),
        ("div", "overflow: hidden; resize: none", false, false),
        ("div", "overflow: visible; resize: both", false, false),
        // `IsScrollContainer`: `clip` прокрутки не даёт (layout_object.h:1606).
        ("div", "overflow: clip; resize: both", false, false),
        // `LayoutFieldset::RespectsCSSOverflow` (layout_fieldset.h:61); содержимому `resize` не
        // передаётся (layout_fieldset.cc:193).
        ("fieldset", hidden, false, false),
        ("fieldset", "overflow: scroll; resize: both", true, false),
        // `AdjustOverflow` оставляет таблице только `hidden` (style_adjuster.cc:667).
        ("div", "display: table; overflow: hidden; resize: both", false, true),
        ("div", "display: table; overflow: scroll; resize: both", false, false),
    ];
    for (tag, css, bars, resizer) in cases {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let el = t.el(body, tag, &format!("display: block; width: 100px; height: 60px; {css}"));
        let l = run_mono(&t);
        let f = found(&l, &t, &ScrollState::default());
        let got = f.iter().find(|x| x.el == Some(el)).map(|x| {
            assert!(!x.thin, "{tag} {css}");
            (x.horizontal.is_some() && x.vertical.is_some(), x.resizer)
        });
        assert_eq!(got, (bars || resizer).then_some((bars, resizer)), "{tag} {css}");
    }
}

/// Полосы окна — отдельно от команд документа, от начала окна.
#[test]
fn window_scrollbars_item() {
    let mut t = Tree::new("display: block");
    t.bars = LINUX_BARS;
    let body = t.el(0, "body", "display: block; margin: 0");
    t.el(body, "div", "display: block; height: 2000px");
    let l = run_mono(&t);
    let mut s = ScrollState::default();
    l.scroll_window(&mut s, None, Some(70.0));
    assert!(found(&l, &t, &s).is_empty());
    let w = l.window_scrollbars(&s, None).expect("полосы окна");
    let v = w.vertical.expect("вертикальная");
    assert_eq!(
        (v.total.to_f32(), v.position, w.horizontal, w.el, w.fixed),
        (2000.0, 70, None, None, true)
    );
    assert_eq!(w.border_box.offset.top.to_f32(), 0.0);
    assert!(w.system_scheme && !w.dark);
}

/// Схему полос окна выбирает система, только пока схем нет ни у корня, ни у `<meta>`; у бокса —
/// всегда используемая схема.
#[test]
fn window_scrollbars_scheme() {
    let of = |root: &str, page: ColorSchemeFlags| {
        let mut t = Tree::new(&format!("display: block; {root}"));
        t.bars = LINUX_BARS;
        let body = t.el(0, "body", "display: block; margin: 0");
        t.el(body, "div", "display: block; height: 2000px");
        let media = Media { viewport_width: 800.0, viewport_height: 600.0, default_font_size: 16.0 };
        let mut styles = Styles::new(vec![], media);
        styles.set_page_color_schemes(page);
        let l = layout(&t, &mut styles, Viewport { width: px(800.0), height: px(600.0) }, &Mono);
        let w = l.window_scrollbars(&ScrollState::default(), None).expect("полосы окна");
        (w.system_scheme, w.dark, l.dark_root())
    };
    let none = ColorSchemeFlags::default();
    let (light, dark) = (ColorSchemeFlags { light: true, ..none }, ColorSchemeFlags { dark: true, ..none });
    assert_eq!(of("", none), (true, false, false));
    assert_eq!(of("", light), (false, false, false));
    assert_eq!(of("", dark), (false, true, true));
    assert_eq!(of("color-scheme: normal", dark), (false, true, true));
    assert_eq!(of("color-scheme: light", dark), (false, false, false));
    assert_eq!(of("color-scheme: dark", none), (false, true, true));
}

/// У корня с `display: none` стиля в Blink нет: схему холста дают одни `<meta>`.
#[test]
fn canvas_scheme_of_a_hidden_root() {
    let of = |root: &str, page: ColorSchemeFlags| {
        let mut t = Tree::new(&format!("display: none; {root}"));
        t.el(0, "body", "display: block");
        let media = Media { viewport_width: 800.0, viewport_height: 600.0, default_font_size: 16.0 };
        let mut styles = Styles::new(vec![], media);
        styles.set_page_color_schemes(page);
        layout(&t, &mut styles, Viewport { width: px(800.0), height: px(600.0) }, &Mono).dark_root()
    };
    let none = ColorSchemeFlags::default();
    assert!(!of("color-scheme: dark", none));
    assert!(of("color-scheme: light", ColorSchemeFlags { dark: true, ..none }));
}

/// `currentcolor` в `scrollbar-color` бокса и корня — по свежему стилю, без новой раскладки.
#[test]
fn repaint_takes_fresh_current_color() {
    let mut t = Tree::new("display: block; color: rgb(200 0 0)");
    t.bars = LINUX_BARS;
    let body = t.el(0, "body", "display: block; margin: 0");
    let a = t.el(body, "div", "display: block; height: 60px; overflow: auto; color: rgb(200 0 0)");
    t.el(a, "div", "display: block; height: 2000px");
    t.el(body, "div", "display: block; height: 2000px");
    for el in [0, a] {
        bar_color(&mut t, el, ValueId::Currentcolor, ValueId::Yellow);
    }
    let media = Media { viewport_width: 800.0, viewport_height: 600.0, default_font_size: 16.0 };
    let mut styles = Styles::new(vec![], media);
    let l = layout(&t, &mut styles, Viewport { width: px(800.0), height: px(600.0) }, &Mono);
    styles.baseline();
    let s = ScrollState::default();
    let thumb = |b: &PaintScrollbars| {
        let (thumb, track) = b.colors.expect("scrollbar-color");
        assert_eq!((track.r, track.g, track.b), (255.0, 255.0, 0.0));
        [thumb.r, thumb.g, thumb.b]
    };
    assert_eq!(thumb(&l.window_scrollbars(&s, None).expect("полосы окна")), [200.0, 0.0, 0.0]);
    assert_eq!(thumb(&found(&l, &t, &s)[0]), [200.0, 0.0, 0.0]);

    for (el, css) in [(0, "rgb(0 160 0)"), (a, "rgb(0 0 220)")] {
        assert!(t.nodes[el as usize].style.set(PropertyId::Color, css, false, &CTX));
        styles.invalidate(el, untra_style::Change::Own);
    }
    assert_eq!(styles.refresh(&t), untra_style::StyleDifference::Paint);
    let fresh = l.repaint(&t, &styles).expect("отрисовка без раскладки");
    assert_eq!(thumb(&l.window_scrollbars(&s, Some(&fresh)).expect("полосы окна")), [0.0, 160.0, 0.0]);
    let bars: Vec<_> = l
        .paint_screen(&t, &s, Some(&fresh))
        .iter()
        .filter_map(|i| if let PaintItem::Scrollbars(b) = i { Some(thumb(b)) } else { None })
        .collect();
    assert_eq!(bars, [[0.0, 0.0, 220.0]]);
}
