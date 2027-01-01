//! Отрисовка SVG без выдуманных пределов (ADR 121 «Пределы»): глубина дерева не ограничена,
//! циклы ссылок обрываются по правилам Blink 157.

use skia_safe as sk;
use untra_gfx::Rgba;
use untra_gfx::svg::{SvgColor, SvgDocument, SvgNode};

const W: i32 = 20;

fn node(name: &str, attrs: &[(&str, &str)], children: Vec<SvgNode>) -> SvgNode {
    SvgNode { name: name.into(), attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), children }
}

fn color(s: &str) -> Option<SvgColor> {
    match s {
        "red" => Some(SvgColor::Rgba(Rgba::new(255, 0, 0, 255))),
        "blue" => Some(SvgColor::Rgba(Rgba::new(0, 0, 255, 255))),
        "lime" => Some(SvgColor::Rgba(Rgba::new(0, 255, 0, 255))),
        _ => None,
    }
}

fn svg(children: Vec<SvgNode>) -> SvgNode {
    node("svg", &[("width", "20"), ("height", "20")], children)
}

fn draw(root: &SvgNode) -> Vec<u8> {
    let doc = SvgDocument::new(root, &color).unwrap();
    let info = sk::ImageInfo::new((W, W), sk::ColorType::RGBA8888, sk::AlphaType::Unpremul, None);
    let mut s = sk::surfaces::raster(&info, None, None).unwrap();
    doc.render(s.canvas(), W as f32, W as f32);
    let mut px = vec![0u8; (W * W * 4) as usize];
    assert!(s.canvas().read_pixels(&info, &mut px, (W * 4) as usize, (0, 0)));
    px
}

fn at(px: &[u8], x: i32, y: i32) -> [u8; 4] {
    let i = ((y * W + x) * 4) as usize;
    [px[i], px[i + 1], px[i + 2], px[i + 3]]
}

fn empty(px: &[u8]) -> bool {
    px.chunks(4).all(|p| p[3] == 0)
}

/// `content` внутри `depth` вложенных `g`; у внешнего — `fill`, который наследуется вглубь.
fn nested(depth: usize, content: Vec<SvgNode>) -> SvgNode {
    let mut g = node("g", &[], content);
    for _ in 1..depth {
        g = node("g", &[], vec![g]);
    }
    let mut outer = node("g", &[("fill", "red")], vec![]);
    outer.children.push(g);
    outer
}

/// Глубина дерева не ограничена: в Blink у отрисовки SVG предела глубины нет (core/svg,
/// core/layout/svg — ни одной константы глубины), встроенный svg рисуется на любой глубине.
/// Картинка `depth` вложенных `g` совпадает с той же картинкой без вложенности; цель `use` на
/// самом дне тоже рисуется. Глубина 20 000 — на потоке теста со стеком 2 МБ.
#[test]
fn svg_deep_tree_renders_like_flat() {
    let content = || {
        vec![
            node("rect", &[("x", "2"), ("y", "3"), ("width", "9"), ("height", "7"), ("stroke", "blue"), ("stroke-width", "1.5")], vec![]),
            node("use", &[("href", "#d"), ("x", "10"), ("y", "10")], vec![]),
        ]
    };
    let defs = || node("defs", &[], vec![node("circle", &[("id", "d"), ("cx", "4"), ("cy", "4"), ("r", "3.5")], vec![])]);
    let flat = draw(&svg(vec![defs(), node("g", &[("fill", "red")], content())]));
    assert_eq!(at(&flat, 5, 6), [255, 0, 0, 255]);
    assert_eq!(at(&flat, 14, 14), [255, 0, 0, 255]);
    for depth in [49, 600, 20_000] {
        let deep = draw(&svg(vec![defs(), nested(depth, content())]));
        assert!(deep == flat, "глубина {depth}: картинка отличается от плоской");
    }
}

/// `use` → `use` по кругу (прямо и через цепочку) и `use` на себя: копия не строится, ничего не
/// рисуется (svg_use_element.cc:488 `AttachShadowTree` — при `HasCycleUseReferencing`
/// :563-578 копии нет; цель — сам `use` или `id` цели у предка через хозяина копии).
#[test]
fn svg_use_cycle_draws_nothing() {
    let pair = svg(vec![node("use", &[("id", "u1"), ("href", "#u2")], vec![]), node("use", &[("id", "u2"), ("href", "#u1")], vec![])]);
    assert!(empty(&draw(&pair)));
    let ring = svg(vec![
        node("use", &[("id", "u1"), ("href", "#u2")], vec![]),
        node("use", &[("id", "u2"), ("href", "#u3")], vec![]),
        node("use", &[("id", "u3"), ("xlink:href", "#u1")], vec![]),
    ]);
    assert!(empty(&draw(&ring)));
    let own = svg(vec![node("use", &[("id", "u"), ("href", "#u")], vec![])]);
    assert!(empty(&draw(&own)));
    // Тот же круг с фигурой рядом: фигура рисуется, круг — нет.
    let mut with_rect = pair.clone();
    with_rect.children.insert(0, node("rect", &[("width", "5"), ("height", "5"), ("fill", "red")], vec![]));
    let px = draw(&with_rect);
    assert_eq!(at(&px, 2, 2), [255, 0, 0, 255]);
    assert_eq!(at(&px, 10, 10)[3], 0);
}

/// `use` на предка: у предка `use` тот же `id`, что у цели (`HasCycleUseReferencing`,
/// svg_use_element.cc:569-575) — `use` пуст, сам предок рисуется. `use` того же `g` снаружи
/// рисует копию, а вложенный в копию `use` снова видит предка с `id` цели (копию) — пуст.
#[test]
fn svg_use_of_ancestor_is_empty() {
    let g = node(
        "g",
        &[("id", "a")],
        vec![node("rect", &[("width", "5"), ("height", "5"), ("fill", "red")], vec![]), node("use", &[("href", "#a"), ("y", "10")], vec![])],
    );
    let px = draw(&svg(vec![g.clone(), node("use", &[("href", "#a"), ("x", "10")], vec![])]));
    assert_eq!(at(&px, 2, 2), [255, 0, 0, 255], "предок рисуется");
    assert_eq!(at(&px, 2, 12)[3], 0, "use на предка пуст");
    assert_eq!(at(&px, 12, 2), [255, 0, 0, 255], "копия g через внешний use");
    assert_eq!(at(&px, 12, 12)[3], 0, "use внутри копии пуст");
}

/// Цикл через цепочку `use` → `g#b` → `use` → `g#c` → `use` → `#b`: копия `b` строится один
/// раз, `use` на `b` внутри копии `c` видит предка `b` (svg_use_element.cc:569-575) и пуст —
/// полупрозрачная фигура из `b` положена ровно один раз.
#[test]
fn svg_use_cycle_through_chain_draws_once() {
    let defs = node(
        "defs",
        &[],
        vec![
            node(
                "g",
                &[("id", "b")],
                vec![node("rect", &[("width", "10"), ("height", "10"), ("fill", "red"), ("fill-opacity", "0.5")], vec![]), node("use", &[("href", "#c")], vec![])],
            ),
            node("g", &[("id", "c")], vec![node("use", &[("href", "#b")], vec![])]),
        ],
    );
    let px = draw(&svg(vec![defs, node("use", &[("href", "#b")], vec![])]));
    let once = draw(&svg(vec![node("rect", &[("width", "10"), ("height", "10"), ("fill", "red"), ("fill-opacity", "0.5")], vec![])]));
    assert!(px == once);
    assert_ne!(at(&px, 5, 5)[3], 0);
}

fn stops() -> Vec<SvgNode> {
    vec![node("stop", &[("offset", "0"), ("stop-color", "red")], vec![]), node("stop", &[("offset", "1"), ("stop-color", "blue")], vec![])]
}

/// Цикл `href` градиентов a → b → a: цепочка обрывается на уже посещённом
/// (`CollectGradientAttributes`, svg_linear_gradient_element.cc:131-134), стопы — первого в
/// цепочке, у кого они есть (svg_gradient_element.cc:162-164), — у `b`. Так же градиент со
/// ссылкой на себя. Геометрия линейного не берётся у радиального в цепочке
/// (svg_linear_gradient_element.cc:91-92): `x2="0"` у радиального не делает градиент сплошным.
#[test]
fn svg_gradient_href_cycle() {
    let rect = |fill: &str| node("rect", &[("width", "20"), ("height", "20"), ("fill", fill)], vec![]);
    let check = |px: &[u8]| {
        let (l, r) = (at(px, 1, 10), at(px, 18, 10));
        assert!(l[0] > 200 && l[2] < 55 && l[3] == 255, "слева красный: {l:?}");
        assert!(r[2] > 200 && r[0] < 55 && r[3] == 255, "справа синий: {r:?}");
    };
    let pair = svg(vec![
        node(
            "defs",
            &[],
            vec![
                node("linearGradient", &[("id", "a"), ("href", "#b")], vec![]),
                node("linearGradient", &[("id", "b"), ("href", "#a")], stops()),
            ],
        ),
        rect("url(#a)"),
    ]);
    check(&draw(&pair));
    let own = svg(vec![node("defs", &[], vec![node("linearGradient", &[("id", "s"), ("href", "#s")], stops())]), rect("url(#s)")]);
    check(&draw(&own));
    let kinds = svg(vec![
        node(
            "defs",
            &[],
            vec![
                node("linearGradient", &[("id", "l"), ("href", "#r")], stops()),
                node("radialGradient", &[("id", "r"), ("href", "#l"), ("x2", "0")], vec![]),
            ],
        ),
        rect("url(#l)"),
    ]);
    check(&draw(&kinds));
}

fn clip(id: &str, clip_path: Option<&str>, rect: (&str, &str, &str, &str)) -> SvgNode {
    let mut attrs = vec![("id", id)];
    if let Some(c) = clip_path {
        attrs.push(("clip-path", c));
    }
    let (x, y, w, h) = rect;
    node("clipPath", &attrs, vec![node("rect", &[("x", x), ("y", y), ("width", w), ("height", h)], vec![])])
}

/// `clip-path` у самого `clipPath` — следующее звено, области пересекаются
/// (clip_path_clipper.cc:602-622). `clipPath` со ссылкой на себя: обратное ребро даёт null
/// (`SVGResource::FindCycle` svg_resource.cc:221-223, `ResourceContainer` :177-179), звено не
/// обрезает (clip_path_clipper.cc:581-583), сам `clipPath` обрезает.
#[test]
fn svg_clip_path_self_cycle_clips_once() {
    let target = node("rect", &[("width", "20"), ("height", "20"), ("fill", "red"), ("clip-path", "url(#s)")], vec![]);
    let px = draw(&svg(vec![node("defs", &[], vec![clip("s", Some("url(#s)"), ("0", "0", "10", "10"))]), target]));
    assert_eq!(at(&px, 5, 5), [255, 0, 0, 255]);
    assert_eq!(at(&px, 15, 5)[3], 0);
    assert_eq!(at(&px, 5, 15)[3], 0);
}

/// Круг a → b → a: от элемента Blink проверяет a, затем b, обратное ребро b → a — null
/// (svg_resource.cc:196-208, :221-223): обрезают a и b, пересечение — верхняя левая четверть.
/// Порядок первых проверок в Blink кэшируется на пару «ресурс — клиент»; ожидание выведено для
/// первой проверки от элемента — проба на стенде Chrome в отчёте.
#[test]
fn svg_clip_path_mutual_cycle_intersects() {
    let target = node("rect", &[("width", "20"), ("height", "20"), ("fill", "red"), ("clip-path", "url(#a)")], vec![]);
    let defs = node("defs", &[], vec![clip("a", Some("url(#b)"), ("0", "0", "20", "10")), clip("b", Some("url(#a)"), ("0", "0", "10", "20"))]);
    let px = draw(&svg(vec![defs, target]));
    assert_eq!(at(&px, 5, 5), [255, 0, 0, 255]);
    assert_eq!(at(&px, 15, 5)[3], 0);
    assert_eq!(at(&px, 5, 15)[3], 0);
    assert_eq!(at(&px, 15, 15)[3], 0);
}
