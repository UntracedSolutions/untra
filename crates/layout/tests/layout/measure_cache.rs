//! Запомненные замеры Taffy (`Cache`): раскладка с ними — та же, что с замером каждый раз заново
//! (`taffy::tree::without_cached_measurements`), на случайных деревьях (зерно фиксировано), а вложенность
//! не умножает работу: замеры элемента flex с его `width` и без неё запоминаются оба.

use super::*;
use untra_layout::layout_counts_for_testing;

/// Линейный конгруэнтный генератор: зерно — номер дерева.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % n
    }
    fn pick(&mut self, of: &[&'static str]) -> &'static str {
        of[self.below(of.len())]
    }
}

const DISPLAY: &[&str] = &[
    "display: block",
    "display: block",
    "display: flow-root",
    "display: flex",
    "display: flex; flex-direction: column",
    "display: flex; flex-wrap: wrap",
    "display: flex; align-items: flex-start",
    "display: inline-block",
    "display: inline-block",
    "display: inline-flex",
    "display: grid",
    "display: grid; grid-template-columns: auto 1fr",
    "display: grid; grid-template-columns: min-content max-content",
    "display: block; float: left",
    "display: block; float: right; clear: left",
    "display: inline",
    "display: inline-grid",
    "display: table",
    "display: inline-block; aspect-ratio: 2",
    "display: block; position: absolute; top: 5px; right: 10%",
];

const REST: &[&str] = &[
    "",
    "",
    "",
    "margin: 7px 0",
    "margin: 3px 5px 11px",
    "margin-top: -4px",
    "margin: 5%",
    "padding: 2px 6px",
    "padding: 3%",
    "border: 1px solid",
    "width: 120px",
    "width: 50%",
    "width: min-content",
    "width: max-content",
    "height: 40px",
    "height: 50%",
    "min-width: 30px",
    "min-height: 25px",
    "max-width: 90px",
    "flex: 1",
    "flex: none",
    "flex-basis: 60px",
    "min-width: 0",
    "overflow: hidden",
    "align-self: center",
    "clear: both",
    "position: relative; top: 3px",
    "vertical-align: top",
    "white-space: nowrap",
    "min-width: 40%",
    "max-width: 60%; max-height: 90px",
    "flex: 1 1 0; min-width: min-content",
    "justify-self: end; align-self: stretch",
];

/// Элементы flex с собственными размерами: одни и те же замеры со своей шириной и без неё.
const FLEX: &[&str] = &[
    "display: flex",
    "display: flex",
    "display: flex; flex-direction: column",
    "display: flex; flex-wrap: wrap",
    "display: inline-flex",
    "display: block",
];

const SIZES: &[&str] = &[
    "",
    "width: 120px",
    "width: 20px",
    "width: 50%",
    "width: max-content",
    "max-width: 90px",
    "max-width: 40px",
    "min-width: 0",
    "min-width: min-content",
    "flex: 1",
    "flex: 1 1 content",
    "flex: none",
    "height: 15px",
    "max-height: 30px",
    "margin: 3px 5px",
];

const TEXT: &[&str] = &["a", "lorem ipsum", "dolor sit amet consectetur", "x y z", "incomprehensibility"];

fn grow(t: &mut Tree, r: &mut Rng, parent: u32, depth: usize, [display, rest]: [&[&'static str]; 2]) {
    for _ in 0..1 + r.below(3) {
        if depth == 0 || r.below(4) == 0 {
            t.add_text(parent, r.pick(TEXT));
            continue;
        }
        let css = format!("{}; {}; {}", r.pick(display), r.pick(rest), r.pick(rest));
        let el = t.el(parent, "div", &css);
        grow(t, r, el, depth - 1, [display, rest]);
    }
}

/// Геометрия и прокрутка элементов, места текстов и команды отрисовки.
fn snapshot(t: &Tree, l: &Layout) -> Vec<String> {
    let s = ScrollState::default();
    let mut out: Vec<String> = (0..t.nodes.len() as u32)
        .map(|e| {
            format!(
                "элемент {e}: {:?} {:?} прокрутка {:?} сетка {:?}",
                l.border_box(e),
                l.client_rects(&s, e),
                l.scroll_size(t, e),
                l.grid_tracks(e),
            )
        })
        .collect();
    out.extend((0..t.texts.len() as u32).map(|i| format!("текст {i}: {:?}", l.text_rects(&s, i))));
    out.extend(l.paint(t, &s).iter().map(|i| format!("отрисовка: {i:?}")));
    out
}

#[test]
fn cached_measurements_match_measuring_anew() {
    compare([DISPLAY, REST]);
}

#[test]
fn cached_flex_measurements_match_measuring_anew() {
    compare([FLEX, SIZES]);
}

fn compare(pools: [&[&'static str]; 2]) {
    let mut saved = 0;
    for seed in 0..600 {
        let (mut t, body) = doc();
        grow(&mut t, &mut Rng(seed), body, 2 + seed as usize % 3, pools);
        let count = |f: &dyn Fn() -> Layout| {
            let before = layout_counts_for_testing();
            let l = f();
            (snapshot(&t, &l), layout_counts_for_testing().since(before).uncached)
        };
        let (got, work) = count(&|| run_mono(&t));
        let (want, full) = count(&|| taffy::tree::without_cached_measurements(|| run_mono(&t)));
        for (g, w) in got.iter().zip(&want) {
            assert_eq!(g, w, "зерно {seed}");
        }
        assert_eq!(got.len(), want.len(), "зерно {seed}");
        saved += full.saturating_sub(work);
    }
    assert!(saved > 0, "замеры из кэша не берутся");
}

/// Вычислений боксов без кэша у `depth` вложенных боксов со стилем `css` и текстом внутри.
fn work(depth: usize, css: &str) -> u64 {
    let (mut t, mut at) = doc();
    for _ in 0..depth {
        at = t.el(at, "div", css);
    }
    t.add_text(at, "lorem ipsum dolor");
    let before = layout_counts_for_testing();
    run_mono(&t);
    layout_counts_for_testing().since(before).uncached
}

/// Замеры элемента flex с его `width` и без неё не стирают друг друга: уровень вложенности стоит не
/// больше 8 вычислений (со сбросом кэша при смене режима — 10). Вложенные `inline-block` здесь не
/// проверяются: `BoxTree::size_child` меряет их по обеим осям, и работа растёт как квадрат глубины.
#[test]
fn flex_measurements_with_and_without_own_width_are_both_kept() {
    for css in ["display: flex; margin: 3px 0", "display: flex", "display: inline-flex"] {
        let (a, b) = (work(10, css), work(20, css));
        assert!(b - a <= 8 * 10, "{css}: {a} вычислений при глубине 10, {b} при 20");
    }
}
