//! Преобразования в командах отрисовки и стековые контексты. Ожидания — по коду Blink:
//! `FragmentPaintPropertyTreeBuilder` (paint_property_tree_builder.cc:713, :746, :1627),
//! `CalculateIsStackingContextWithoutContainment` (computed_style.cc:2900).

use super::*;

const BOX: &str =
    "display: block; position: absolute; left: 50px; top: 40px; width: 80px; height: 50px";

fn with(css: &str) -> String {
    format!("{BOX}; {css}")
}

fn paint(t: &Tree) -> Vec<String> {
    paint_seq(&run_mono(t), t, &ScrollState::default())
}

/// `parent` и его ребёнок `child` в `body`: команды.
fn pair(parent: &str, child: &str) -> Vec<String> {
    let (mut t, body) = doc();
    let a = t.el(body, "div", &with(parent));
    let k = t.el(a, "div", &with(child));
    assert_eq!((a, k), (2, 3));
    paint(&t)
}

/// Создаёт ли элемент `tag` со стилем `css` стековый контекст: ребёнок с `z-index: -1` тогда выше
/// его фона, иначе ниже.
fn creates(tag: &'static str, css: &str) -> bool {
    let (mut t, body) = doc();
    let a = t.el(body, tag, css);
    let k = t.el(
        a,
        "div",
        "display: inline-block; position: relative; z-index: -1; width: 10px; height: 10px",
    );
    let seq = paint(&t);
    let at = |el: u32| {
        let name = format!("B{el}");
        seq.iter()
            .position(|s| *s == name)
            .unwrap_or_else(|| panic!("{css}: нет {name} в {seq:?}"))
    };
    at(a) < at(k)
}

#[test]
fn clips_nest_inside_and_outside_of_transform() {
    assert_eq!(
        pair(
            "overflow: hidden",
            "transform: rotate(5deg); overflow: hidden"
        ),
        seq(&["B0", "B1", "B2", "C2", "X3", "B3", "x", "c"])
    );
    assert_eq!(
        pair("transform: rotate(5deg); overflow: hidden", "left: 1px"),
        seq(&["B0", "B1", "X2", "B2", "C2", "B3", "c", "x"])
    );
}

#[test]
fn groups_open_inside_of_transform() {
    assert_eq!(
        pair("transform: rotate(5deg); opacity: 0.5", "left: 1px"),
        seq(&["B0", "B1", "X2", "O2", "B2", "B3", "o", "x"])
    );
    assert_eq!(
        pair("opacity: 0.5", "transform: rotate(5deg)"),
        seq(&["B0", "B1", "O2", "B2", "X3", "B3", "x", "o"])
    );
}

/// Под `preserve-3d` матрица ребёнка включает матрицу родителя: скобка одна.
#[test]
fn preserve_3d_is_one_matrix() {
    let child = "transform: translateZ(40px)";
    assert_eq!(
        pair(
            "transform: rotateY(30deg); transform-style: preserve-3d",
            child
        ),
        seq(&["B0", "B1", "X2", "B2", "x", "X3", "B3", "x"])
    );
    assert_eq!(
        pair("transform: rotateY(30deg)", child),
        seq(&["B0", "B1", "X2", "B2", "X3", "B3", "x", "x"])
    );
}

/// Скрытая обратная сторона — вторая, нулевая матрица; двумерный потомок её наследует, трёхмерный
/// по записи — нет, свой `hidden` сверяется со своим 3D-контекстом.
#[test]
fn hidden_backface() {
    let back = "transform: rotateY(180deg); backface-visibility: hidden";
    assert_eq!(
        pair(
            "transform: rotateY(20deg); backface-visibility: hidden",
            "left: 1px"
        ),
        seq(&["B0", "B1", "X2", "B2", "B3", "x"])
    );
    assert_eq!(
        pair(back, "left: 1px"),
        seq(&["B0", "B1", "X2", "X2", "B2", "B3", "x", "x"])
    );
    assert_eq!(
        pair(back, "transform: translate(1px, 0)"),
        seq(&[
            "B0", "B1", "X2", "X2", "B2", "x", "X3", "X3", "B3", "x", "x", "x"
        ])
    );
    assert_eq!(
        pair(back, "transform: rotateX(0deg)"),
        seq(&["B0", "B1", "X2", "X2", "B2", "x", "X3", "B3", "x", "x"])
    );
    assert_eq!(
        pair("transform: rotateY(180deg)", "backface-visibility: hidden"),
        seq(&["B0", "B1", "X2", "B2", "X3", "B3", "x", "x"])
    );
    assert_eq!(
        pair(
            "transform: rotateY(180deg); transform-style: preserve-3d",
            "backface-visibility: hidden"
        ),
        seq(&["B0", "B1", "X2", "B2", "x", "X3", "X3", "B3", "x", "x"])
    );
}

/// Лист 3D-сцены и группа скрытой обратной стороной прячут и трёхмерных потомков, у которых своя
/// видимость (cc `EffectTree::UpdateBackfaceVisibility`); обычный предок — нет.
#[test]
fn hidden_backface_of_leaf_and_group_hides_everything() {
    const BACK: &str = "transform: rotateY(180deg); backface-visibility: hidden";
    let hides = |outer: &str, face: &str| {
        let (mut t, body) = doc();
        let a = t.el(body, "div", &with(outer));
        let b = t.el(a, "div", &with(face));
        let k = t.el(b, "div", &with("transform: translateZ(5px)"));
        let l = run_mono(&t);
        let mut open = Vec::new();
        for i in l.paint(&t, &ScrollState::default()) {
            match i {
                untra_layout::PaintItem::TransformBegin { matrix, .. } => open.push(*matrix == [0.0; 9]),
                untra_layout::PaintItem::TransformEnd => drop(open.pop()),
                untra_layout::PaintItem::Box(b) if b.el == k => return open.contains(&true),
                _ => {}
            }
        }
        panic!("потомка нет в командах")
    };
    let scene = |css: &str| format!("transform-style: preserve-3d; {css}");
    for (outer, face, want) in [
        ("", BACK, false),
        (&*scene(""), BACK, true),
        (&*scene(BACK), "", true),
        (&*scene(BACK), "transform: rotateY(180deg)", false),
        ("", &*format!("{BACK}; filter: invert(1)"), true),
        (BACK, "opacity: 0.5", true),
        (BACK, "isolation: isolate", false),
    ] {
        assert_eq!(hides(outer, face), want, "{outer} | {face}");
    }
}

/// Начало бокса с матрицей — на целом пикселе; остаток достаётся содержимому только под переносом.
#[test]
fn origin_snaps_to_pixel() {
    use untra_layout::PaintItem as I;
    let run = |css: &str| {
        let (mut t, body) = doc();
        let a = t.el(
            body,
            "div",
            &with(&format!("left: 50.25px; top: 40.5px; {css}")),
        );
        let l = run_mono(&t);
        let items = l.paint(&t, &ScrollState::default());
        let matrix = items.iter().find_map(|i| match i {
            I::TransformBegin { matrix, .. } => Some(**matrix),
            _ => None,
        });
        let rect = items.iter().find_map(|i| match i {
            I::Box(b) if b.el == a => Some(b.border_box),
            _ => None,
        });
        assert_eq!(
            bx(&l, a),
            super::rect(50.25, 40.5, 80.0, 50.0),
            "геометрия для JS прежняя"
        );
        (matrix.expect("матрица"), rect.expect("бокс"))
    };
    assert_eq!(
        run("transform: translate(3px, 0)"),
        (
            [1.0, 0.0, 3.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            rect(50.25, 40.5, 80.0, 50.0)
        )
    );
    // Вокруг (90, 66) — середины бокса от (50, 41).
    assert_eq!(
        run("transform: scale(1.5)"),
        (
            [1.5, 0.0, -45.0, 0.0, 1.5, -33.0, 0.0, 0.0, 1.0],
            rect(50.0, 41.0, 80.0, 50.0)
        )
    );
    assert_eq!(
        run("transform: scaleX(1.5)"),
        (
            [1.5, 0.0, -45.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            rect(50.0, 40.5, 80.0, 50.0)
        )
    );
}

#[test]
fn stacking_contexts() {
    let block = |css: &str| creates("div", &format!("display: block; {css}"));
    for css in [
        "transform: translate(0)",
        "translate: 1px",
        "rotate: 1deg",
        "scale: 2",
        "transform-style: preserve-3d",
        "transform-style: preserve-3d; overflow: hidden",
        "perspective: 10px",
        "opacity: 0.5",
        "filter: blur(1px)",
        "backdrop-filter: blur(1px)",
        "isolation: isolate",
        "mix-blend-mode: multiply",
        "contain: layout",
        "contain: paint",
        "position: sticky",
        "will-change: transform",
        "will-change: color, opacity",
        "will-change: contain",
        "will-change: position",
        "position: relative; will-change: z-index",
    ] {
        assert!(block(css), "{css}");
    }
    for css in [
        "position: relative",
        "transform: none",
        "transform-origin: 0 0",
        "backface-visibility: hidden",
        "isolation: auto",
        "mix-blend-mode: normal",
        "overflow: hidden",
        "contain: size",
        "contain: style",
        "will-change: auto",
        "will-change: scroll-position",
        "will-change: color",
        "will-change: z-index",
    ] {
        assert!(!block(css), "{css}");
    }
}

/// У строчного незамещённого бокса слой есть только при `position` или группирующем свойстве
/// (`LayoutInline::LayerTypeRequired`, layout_inline.cc:833).
#[test]
fn inline_stacking_contexts() {
    let inline = |css: &str| creates("span", &format!("display: inline; {css}"));
    for css in [
        "isolation: isolate",
        "opacity: 0.5",
        "position: relative; will-change: transform",
    ] {
        assert!(inline(css), "{css}");
    }
    for css in [
        "transform: rotate(1deg)",
        "will-change: transform",
        "contain: paint",
        "perspective: 10px",
    ] {
        assert!(!inline(css), "{css}");
    }
}

/// `background-attachment: fixed` под преобразованием (своим или предка, в том числе обещанным
/// `will-change`) действует как `scroll` (`HasBackgroundFixedToViewport`,
/// box_background_paint_context.cc:342); `perspective` и `preserve-3d` без матрицы — нет.
#[test]
fn fixed_backgrounds_under_transforms() {
    const FIXED: &str = "background-image: linear-gradient(red, blue); background-attachment: fixed";
    let unfixed = |parent: &str, child: &str| {
        let (mut t, body) = doc();
        let a = t.el(body, "div", &with(parent));
        let k = t.el(a, "div", &with(&format!("{FIXED}; {child}")));
        let l = run_mono(&t);
        l.paint(&t, &ScrollState::default())
            .iter()
            .find_map(|i| match i {
                untra_layout::PaintItem::Images(p) if p.el == k => Some(p.unfixed),
                _ => None,
            })
            .expect("картинки бокса")
    };
    for (parent, child, want) in [
        ("", "", false),
        ("transform: scaleY(-1)", "", true),
        ("", "transform: translate(0)", true),
        ("scale: 2", "position: fixed", true),
        ("will-change: transform", "", true),
        ("", "will-change: rotate", true),
        ("perspective: 100px", "", false),
        ("transform-style: preserve-3d", "", false),
        ("filter: blur(1px)", "", false),
        ("contain: paint", "", false),
        ("will-change: opacity", "", false),
        ("", "background-attachment: scroll; transform: scaleY(-1)", false),
    ] {
        assert_eq!(unfixed(parent, child), want, "{parent} | {child}");
    }
}

/// Лист сцены без своего контекста (кадр, блок) — поверхность viz, остальное под трёхмерной матрицей —
/// слой cc (`CompositingReasonsFor3DSceneLeaf`, compositing_reason_finder.cc:182).
#[test]
fn scene_leaf_without_context_is_a_surface() {
    let layer = |own: &str, child: &str| {
        let (mut t, body) = doc();
        let a = t.el(body, "div", &with(&format!("transform: rotateY(20deg); {own}")));
        t.el(a, "div", &format!("display: block; width: 80px; height: 50px; {child}"));
        let l = run_mono(&t);
        l.paint_screen(&t, &ScrollState::default(), None)
            .iter()
            .find_map(|i| match i {
                untra_layout::PaintItem::TransformBegin { surface: Some(s), .. } => Some(s.layer),
                _ => None,
            })
            .expect("поверхность")
    };
    let (green, scene) = ("background: green", "transform-style: preserve-3d");
    assert!(layer("", green));
    assert!(!layer(scene, green));
    assert!(layer(&format!("{scene}; {green}"), ""));
    assert!(layer(&format!("{scene}; border: 1px solid"), green));
}
