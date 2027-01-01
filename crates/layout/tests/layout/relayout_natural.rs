//! Перераскладка после загрузки изображений (`relayout_natural`, Blink
//! `LayoutImage::ImageChanged`): заново раскладываются только боксы изображений, их предки и
//! участники затронутых блочных контекстов с плавающими, остальное — из прошлой раскладки.
//! Результат тот же, что у полной раскладки с подсказкой полос прошлой, и после цепочки таких
//! перераскладок; цена — по счётчикам работы.

use super::*;
use untra_layout::{
    LayoutCounts, ScrollState, ScrollbarHint, layout_counts_for_testing, layout_with_hint,
    relayout_natural,
};

const TEXT: NoTextShaping = NoTextShaping {
    line_height: LayoutUnit::from_int(20),
};

fn styles() -> Styles {
    Styles::new(
        vec![],
        Media {
            viewport_width: 800.0,
            viewport_height: 600.0,
            default_font_size: 16.0,
        },
    )
}

fn viewport() -> Viewport {
    Viewport {
        width: px(800.0),
        height: px(600.0),
    }
}

fn full(t: &Tree, hint: &ScrollbarHint) -> Layout {
    layout_with_hint(t, &mut styles(), viewport(), &TEXT, hint)
}

/// Всё, что раскладка отдаёт наружу по элементам и текстам документа `t`.
fn snapshot(t: &Tree, l: &Layout) -> String {
    let s = ScrollState::default();
    let els: Vec<_> = (0..t.nodes.len() as u32)
        .map(|e| (e, l.border_box(e), l.client_rects(&s, e), l.box_model(&s, e)))
        .collect();
    let texts: Vec<_> = (0..t.texts.len() as u32)
        .map(|i| l.text_rects(&s, i))
        .collect();
    format!(
        "{:?}\n{:?}\n{:?} {:?}\n{:?}",
        els,
        texts,
        l.viewport(),
        l.content_viewport(),
        l.scrollbar_hint()
    )
}

/// Раскладка `t`, затем шаги: новые собственные размеры изображений шага и перераскладка
/// прошлой; каждая совпадает с полной раскладкой с подсказкой полос прошлой.
fn check(name: &str, mut t: Tree, steps: &[&[(u32, NaturalSize)]]) {
    let mut prev = full(&t, &ScrollbarHint::default());
    for (i, step) in steps.iter().enumerate() {
        for &(el, n) in *step {
            t.natural.insert(el, n);
        }
        let hint = prev.scrollbar_hint().clone();
        let changed: Vec<u32> = step.iter().map(|s| s.0).collect();
        let next = relayout_natural(&mut prev, &t, &mut styles(), viewport(), &TEXT, &changed)
            .unwrap_or_else(|| panic!("{name}: шаг {i} без перераскладки"));
        let want = full(&t, &hint);
        assert_eq!(snapshot(&t, &next), snapshot(&t, &want), "{name}: шаг {i}");
        assert!(
            relayout_natural(&mut prev, &t, &mut styles(), viewport(), &TEXT, &changed).is_none(),
            "{name}: дерево прошлой раскладки уже взято"
        );
        prev = next;
    }
}

const IMG: &str = "display: inline; max-width: 100%; height: auto";

/// Лента: статьи с заголовком, абзацем с изображением в строке, flex-шапкой с аватаром и
/// grid-галереей.
fn feed(articles: usize, bars: bool) -> (Tree, Vec<u32>) {
    let (mut t, body) = doc();
    if bars {
        t.bars = LINUX_BARS;
    }
    let mut imgs = Vec::new();
    for _ in 0..articles {
        let a = t.el(body, "article", "display: block; margin: 0 0 16px; padding: 8px");
        let head = t.el(a, "div", "display: flex; align-items: center; gap: 4px");
        imgs.push(t.el(head, "img", "width: 24px; height: auto"));
        let who = t.el(head, "span", "display: block; flex: 1");
        t.add_text(who, "автор");
        let h = t.el(a, "h2", "display: block; margin: 8px 0");
        t.add_text(h, "заголовок статьи");
        let p = t.el(a, "p", "display: block; margin: 0");
        t.add_text(p, "текст до изображения");
        imgs.push(t.el(p, "img", IMG));
        t.add_text(p, "и после него");
        let g = t.el(a, "div", "display: grid; grid-template-columns: 1fr 1fr; gap: 4px");
        imgs.push(t.el(g, "img", "display: block; width: 100%; height: auto"));
        imgs.push(t.el(g, "img", "display: block; width: 100%; height: auto"));
    }
    (t, imgs)
}

#[test]
fn feed_images_relayout_like_full_layout() {
    let (t, imgs) = feed(6, true);
    let big = NaturalSize::fixed(640.0, 480.0);
    let small = NaturalSize::fixed(32.0, 32.0);
    let first: Vec<_> = imgs.iter().step_by(3).map(|&i| (i, big)).collect();
    let second: Vec<_> = imgs.iter().skip(1).step_by(2).map(|&i| (i, small)).collect();
    let third: Vec<_> = imgs.iter().map(|&i| (i, NaturalSize::fixed(10.0, 700.0))).collect();
    check("лента", t, &[&first, &second, &third, &[(imgs[0], NaturalSize::NONE)]]);
}

#[test]
fn floats_relayout_like_full_layout() {
    let (mut t, body) = doc();
    let p = t.el(body, "div", "display: block; width: 300px");
    let f = t.el(p, "img", "float: left");
    for _ in 0..12 {
        t.add_text(p, "обтекание плавающего ");
    }
    let q = t.el(body, "div", "display: block");
    t.add_text(q, "соседний блок");
    let r = t.el(body, "div", "display: block; clear: left");
    let g = t.el(r, "img", "float: right; height: auto; max-width: 50%");
    let s = t.el(body, "div", "display: flow-root");
    t.add_text(s, "свой контекст рядом с плавающим");
    let steps: [&[(u32, NaturalSize)]; 2] = [
        &[(f, NaturalSize::fixed(120.0, 90.0))],
        &[(g, NaturalSize::fixed(900.0, 300.0)), (f, NaturalSize::fixed(20.0, 400.0))],
    ];
    check("плавающие", t, &steps);
}

#[test]
fn positioned_tables_and_scrollers_relayout_like_full_layout() {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let rel = t.el(body, "div", "display: block; position: relative; padding: 10px");
    let a = t.el(rel, "img", "display: block");
    let abs = t.el(rel, "div", "display: block; position: absolute; left: 0");
    t.add_text(abs, "статичная позиция после изображения");
    let bottom = t.el(rel, "div", "display: block; position: absolute; bottom: 0; right: 0");
    t.add_text(bottom, "у низа");
    let fixed = t.el(body, "div", "display: block; position: fixed; bottom: 0");
    t.add_text(fixed, "закреплён");
    let table = t.el(body, "table", "display: table");
    let row = t.el(table, "tr", "display: table-row");
    let c1 = t.el(row, "td", "display: table-cell");
    let b = t.el(c1, "img", "display: inline");
    let c2 = t.el(row, "td", "display: table-cell");
    t.add_text(c2, "соседняя ячейка");
    let sc = t.el(body, "div", "display: block; overflow: auto; height: 100px; width: 200px");
    let c = t.el(sc, "img", "display: block");
    let pct = t.el(body, "div", "display: block; height: 300px");
    let inner = t.el(pct, "div", "display: block; height: 50%");
    let d = t.el(inner, "img", "display: block; height: 100%");
    let steps: [&[(u32, NaturalSize)]; 3] = [
        &[(a, NaturalSize::fixed(200.0, 150.0)), (b, NaturalSize::fixed(400.0, 50.0))],
        &[(c, NaturalSize::fixed(500.0, 500.0)), (d, NaturalSize::fixed(80.0, 40.0))],
        &[(c, NaturalSize::fixed(10.0, 10.0)), (a, NaturalSize::fixed(700.0, 900.0))],
    ];
    check("вынесенные, таблица, прокрутка", t, &steps);
}

/// Работа раскладки `f`.
fn counted<R>(f: impl FnOnce() -> R) -> (R, LayoutCounts) {
    let before = layout_counts_for_testing();
    let r = f();
    (r, layout_counts_for_testing().since(before))
}

/// Длинная лента (200 статей): загрузка одного изображения не строит дерево боксов заново и
/// раскладывает заново только цепочку его предков, а не документ.
#[test]
fn one_image_relayouts_its_chain_only() {
    let (mut t, imgs) = feed(200, true);
    let (mut prev, all) = counted(|| full(&t, &ScrollbarHint::default()));
    assert_eq!(all.builds, 1, "{all:?}");
    t.natural.insert(imgs[301], NaturalSize::fixed(640.0, 480.0));
    let (next, c) = counted(|| {
        relayout_natural(&mut prev, &t, &mut styles(), viewport(), &TEXT, &[imgs[301]])
    });
    assert!(next.is_some());
    assert_eq!((c.builds, c.relayouts, c.prepares), (0, 1, 0), "{c:?}");
    assert!(c.performs * 50 < all.performs, "{c:?} / {all:?}");
}

/// Раскладка, ушедшая на другой поток (`Layout: Send`): там она не берёт чужое дерево с тем же
/// номером (перераскладка — `None`, своя раскладка того потока перераскладывается), а её
/// дерево уходит из таблицы потока-владельца, хотя раскладка уничтожена на другом.
#[test]
fn layout_moved_to_another_thread_keeps_trees_apart() {
    let (mut t, imgs) = feed(4, false);
    let base = untra_layout::retained_trees_for_testing();
    let a = full(&t, &ScrollbarHint::default());
    assert_eq!(untra_layout::retained_trees_for_testing(), base + 1);
    t.natural.insert(imgs[1], NaturalSize::fixed(64.0, 48.0));
    let changed = [imgs[1]];
    std::thread::spawn(move || {
        let (mut t, _) = feed(4, false);
        let mut own = full(&t, &ScrollbarHint::default());
        let mut a = a;
        t.natural.insert(changed[0], NaturalSize::fixed(64.0, 48.0));
        assert!(relayout_natural(&mut a, &t, &mut styles(), viewport(), &TEXT, &changed).is_none());
        let next = relayout_natural(&mut own, &t, &mut styles(), viewport(), &TEXT, &changed);
        assert_eq!(snapshot(&t, &next.expect("своё дерево потока")), snapshot(&t, &full(&t, &own.scrollbar_hint().clone())));
        drop(a);
    })
    .join()
    .unwrap();
    assert_eq!(untra_layout::retained_trees_for_testing(), base);
    let mut b = full(&t, &ScrollbarHint::default());
    assert!(relayout_natural(&mut b, &t, &mut styles(), viewport(), &TEXT, &changed).is_some());
}

/// Номер сироты лежит в ящике потока-владельца до его следующего обращения к таблице; ящик
/// уходит вместе с потоком, и раскладка, уничтоженная после этого, номера не кладёт.
#[test]
fn orphans_go_with_owner_thread() {
    let (to_main, from_owner) = std::sync::mpsc::channel();
    let (to_owner, from_main) = std::sync::mpsc::channel::<()>();
    let owner = std::thread::spawn(move || {
        let (t, _) = feed(4, false);
        let base = untra_layout::retained_trees_for_testing();
        to_main.send((full(&t, &ScrollbarHint::default()), full(&t, &ScrollbarHint::default()))).unwrap();
        from_main.recv().unwrap();
        assert_eq!(untra_layout::retained_orphans_for_testing(), 1);
        assert_eq!(untra_layout::retained_trees_for_testing(), base + 1);
        assert_eq!(untra_layout::retained_orphans_for_testing(), 0);
    });
    let (dropped, kept) = from_owner.recv().unwrap();
    assert!(kept.retained_owner_alive_for_testing());
    drop(dropped);
    to_owner.send(()).unwrap();
    owner.join().unwrap();
    assert!(!kept.retained_owner_alive_for_testing());
    drop(kept);
    assert_eq!(untra_layout::retained_orphans_for_testing(), 0);
}
