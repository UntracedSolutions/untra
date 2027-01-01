//! Плоскости 3D-сцен по построению: у любого дерева из свойств, которые открывают скобки, список
//! команд экрана парный целиком и в каждом куске, а содержимое — то же и под теми же скобками, что
//! в порядке документа.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

use untra_layout::{PaintItem, ScrollState};

use super::{Tree, doc, names, run_mono};

/// Углы граней: суммы четырёх вложенных не дают плоскости с ребра — такую сцена пропускает.
const TURN: &str = "transform: rotateY(35deg)";
const BACK: &str = "transform: rotateY(180deg)";

/// Содержимое списка: у каждого бокса и текста — сколько раз он встречается, скобки вокруг него и
/// виден ли он (не под нулевой матрицей и не пуст).
type Contents = BTreeMap<String, (usize, Vec<String>, bool)>;

fn contents(items: &[PaintItem<'_>]) -> Result<Contents, String> {
    let mut open: Vec<(usize, String)> = Vec::new();
    let mut hidden = Vec::new();
    let mut found = Contents::new();
    for (at, (item, name)) in items.iter().zip(names(items)).enumerate() {
        let kind = name.as_bytes()[0];
        if name.starts_with(['X', 'C', 'P', 'O', 'L', 'F', 'M']) {
            hidden.extend(matches!(item, PaintItem::TransformBegin { matrix, .. } if **matrix == [0.0; 9]).then_some(at));
            open.push((at, name));
        } else if name.starts_with(['x', 'c', 'o', 'l', 'f', 'm']) {
            let (begin, opened) = open.pop().ok_or(format!("{at}: {name} без начала"))?;
            let pairs = match opened.as_bytes()[0] {
                b'P' => {
                    // Кусок — плоскость целиком: от скобки её матрицы до конца этой скобки.
                    let whole = names(&items[begin + 1..at]);
                    if whole.first().is_none_or(|n| !n.starts_with('X')) || whole.last().is_none_or(|n| n != "x") {
                        return Err(format!("{begin}..{at}: кусок не из одной плоскости"));
                    }
                    kind == b'c'
                }
                b'M' => name[1..] == opened[1..] && kind == b'm',
                k => k.to_ascii_lowercase() == kind,
            };
            if !pairs {
                return Err(format!("{at}: {name} закрывает {opened}"));
            }
            hidden.pop_if(|h| *h == begin);
        } else {
            let around: Vec<String> = open.iter().map(|(_, n)| n.clone()).filter(|n| !n.starts_with('P')).collect();
            // Строчный бокс без содержимого — 0×0: рисовать нечего (рамок и теней в деревьях нет).
            let empty = matches!(item, PaintItem::Box(b) if b.border_box.size.width.raw() == 0 || b.border_box.size.height.raw() == 0);
            let seen = found.entry(name).or_insert((0, around.clone(), hidden.is_empty() && !empty));
            seen.0 += 1;
            if seen.1 != around {
                return Err(format!("{at}: то же содержимое под {around:?} и {:?}", seen.1));
            }
        }
    }
    if open.is_empty() { Ok(found) } else { Err(format!("не закрыты {open:?}")) }
}

/// Узел дерева: стиль и дети.
struct Spec {
    css: String,
    kids: Vec<Spec>,
}

fn grow(t: &mut Tree, parent: u32, spec: &Spec, side: u32) {
    let el = t.el(
        parent,
        "div",
        &format!("display: block; top: 5px; left: 5px; width: {side}px; height: {side}px; background-color: rgb(1, 2, 3); {}", spec.css),
    );
    if spec.kids.is_empty() {
        t.add_text(el, "a");
    }
    for kid in &spec.kids {
        grow(t, el, kid, side - 20);
    }
}

fn describe(spec: &Spec, depth: usize, out: &mut String) {
    out.push_str(&format!("{:1$}[{2}]\n", "", depth * 2, spec.css));
    spec.kids.iter().for_each(|k| describe(k, depth + 1, out));
}

/// Проверяет деревья одним документом; число плоскостей в их сценах.
fn check(specs: &[Spec]) -> Result<u64, String> {
    let (mut t, body) = doc();
    specs.iter().for_each(|spec| grow(&mut t, body, spec, 160));
    let l = run_mono(&t);
    let s = ScrollState::default();
    let before = untra_layout::layout_counts_for_testing();
    let screen = l.paint_screen(&t, &s, None);
    let planes = untra_layout::layout_counts_for_testing().since(before).planes;
    let document = contents(&l.paint(&t, &s))?;
    let got = contents(&screen)?;
    for (name, (_, around, visible)) in &document {
        match got.get(name) {
            Some((_, a, _)) if a == around => {}
            Some((_, a, _)) => return Err(format!("{name} под {a:?}, в порядке документа под {around:?}")),
            // Плоскость без видимого содержимого площади не имеет, и сцена её пропускает.
            None if !visible => {}
            None => return Err(format!("{name} потерян")),
        }
    }
    match got.keys().find(|n| !document.contains_key(*n)) {
        Some(n) => Err(format!("{n} лишний")),
        None => Ok(planes),
    }
}

/// [`check`]; провал документа — разбор по одному дереву, чтобы назвать виновное.
fn check_all(specs: &[Spec]) -> u64 {
    let run = |s: &[Spec]| catch_unwind(AssertUnwindSafe(|| check(s))).unwrap_or(Err("паника".into()));
    run(specs).unwrap_or_else(|all| {
        for spec in specs {
            if let Err(e) = run(std::slice::from_ref(spec)) {
                let mut tree = String::new();
                describe(spec, 0, &mut tree);
                panic!("{e}\n{tree}");
            }
        }
        panic!("только вместе: {all}")
    })
}

/// По одному виду скобок на узел и сочетания, из которых складывается карточка.
const STYLES: [&str; 24] = [
    "position: absolute",
    "position: static",
    "position: absolute; transform: rotate(10deg)",
    "position: absolute; transform: rotateY(35deg)",
    "position: absolute; transform: rotateY(180deg)",
    "position: absolute; transform: rotateY(180deg); backface-visibility: hidden",
    "position: absolute; transform: rotateY(180deg); backface-visibility: hidden; opacity: 0.5",
    "position: absolute; backface-visibility: hidden",
    "position: absolute; transform-style: preserve-3d",
    "position: absolute; transform-style: preserve-3d; transform: rotateY(180deg); backface-visibility: hidden",
    "position: absolute; perspective: 400px",
    "position: absolute; opacity: 0.5",
    "position: absolute; mask-image: linear-gradient(red, red)",
    "position: absolute; mix-blend-mode: multiply",
    "position: absolute; filter: invert(1)",
    "position: absolute; isolation: isolate",
    "position: absolute; overflow-x: hidden; overflow-y: hidden",
    "position: absolute; overflow-x: hidden; overflow-y: hidden; transform: rotateY(35deg)",
    "position: absolute; overflow-x: hidden; overflow-y: hidden; opacity: 0.5",
    "position: fixed",
    "position: absolute; z-index: -1",
    "position: absolute; z-index: 1",
    "position: static; display: inline; transform-style: preserve-3d",
    "display: contents; opacity: 0.5",
];

/// Полный перебор троек: предок сцены, корень (как есть, повёрнутый, скрытый обратной стороной) и
/// грань; корень, грань и её потомок. Рядом всегда вторая грань со своей матрицей.
#[test]
fn every_small_scene_has_paired_planes() {
    let node = |css: &str, kids| Spec { css: css.into(), kids };
    let moved = STYLES[2];
    let mut planes = 0;
    for turn in ["", TURN, &format!("{BACK}; backface-visibility: hidden")] {
        for face in STYLES {
            let tree = |outer: &str, inner: &str| {
                let faces = vec![node(face, vec![node(inner, vec![])]), node(STYLES[3], vec![node(moved, vec![])])];
                node(outer, vec![node(&format!("position: absolute; transform-style: preserve-3d; {turn}"), faces)])
            };
            let outside = STYLES.map(|outer| tree(outer, moved));
            // Предок — повёрнутая карточка: на ней цепочки корня и его содержимого различались.
            let inside = STYLES.map(|inner| tree(STYLES[5], inner));
            planes += check_all(&outside) + check_all(&inside);
        }
    }
    assert!(planes > 6000, "{planes}");
}

/// Выборка больших деревьев: до четырёх уровней, на узле — любое сочетание свойств.
#[test]
fn sampled_scenes_have_paired_planes() {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 33) as usize % n
    };
    fn tree(depth: usize, below: &mut impl FnMut(usize) -> usize) -> Spec {
        let mut css = String::new();
        // Пустых значений больше, чем заданных: иначе почти каждый узел — в группе и сцен мало.
        for list in [
            &["position: static", "position: absolute", "position: absolute", "position: fixed"][..],
            &["", "transform: rotate(10deg)", TURN, BACK],
            &["", "transform-style: preserve-3d"],
            &["", "", "backface-visibility: hidden"],
            &["", "", "", "opacity: 0.5"],
            &["", "", "", "", "mask-image: linear-gradient(red, red)"],
            &["", "", "", "mix-blend-mode: multiply"],
            &["", "", "", "", "filter: invert(1)"],
            &["", "", "", "", "isolation: isolate"],
            &["", "", "", "overflow-x: hidden; overflow-y: hidden"],
            &["", "", "", "", "perspective: 400px"],
            &["", "", "z-index: -1", "z-index: 1"],
            &["", "", "", "", "display: inline", "display: contents"],
        ] {
            let own = list[below(list.len())];
            if !own.is_empty() {
                css.push_str(own);
                css.push_str("; ");
            }
        }
        let kids = if depth == 0 { 0 } else { 1 + below(3) };
        Spec { css, kids: (0..kids).map(|_| tree(depth - 1, below)).collect() }
    }
    let mut planes = 0;
    for batch in 0..120 {
        let trees: Vec<Spec> = (0..24)
            .map(|i| {
                let mut root = tree(1 + i % 3, &mut below);
                // Корень — чаще сцена, иначе половина деревьев без граней.
                if i % 4 != 0 {
                    root.css.push_str("transform-style: preserve-3d");
                }
                // Смешивание у корня заводит группу всему документу: в половине документов её нет.
                if batch % 2 == 0 {
                    root.css = root.css.replace("mix-blend-mode: multiply; ", "");
                }
                root
            })
            .collect();
        planes += check_all(&trees);
    }
    assert!(planes > 3000, "{planes}");
}

/// Обратная сторона карточки со своей сценой внутри: сцена та же, что без карточки, — две плоскости
/// граней и бокс корня, дальняя грань раньше.
#[test]
fn scene_inside_of_hidden_backface_is_sorted() {
    for card in ["", BACK, "transform: rotateY(180deg); backface-visibility: hidden"] {
        for moved in ["", "transform: translate(1px, 0)"] {
            let (mut t, body) = doc();
            let place = "display: block; position: absolute; top: 0; left: 0; width: 100px; height: 100px; background-color: rgb(1, 2, 3)";
            let card = t.el(body, "div", &format!("{place}; {card}"));
            let root = t.el(card, "div", &format!("{place}; transform-style: preserve-3d"));
            let [near, far] = [20, -20].map(|z| {
                let face = t.el(root, "div", &format!("{place}; transform: translateZ({z}px)"));
                t.el(face, "div", &format!("{place}; {moved}"));
                face
            });
            let l = run_mono(&t);
            let before = untra_layout::layout_counts_for_testing();
            let items = names(&l.paint_screen(&t, &ScrollState::default(), None));
            assert_eq!(untra_layout::layout_counts_for_testing().since(before).planes, 3, "{items:?}");
            let at = |el: u32| items.iter().position(|i| *i == format!("B{el}")).expect("бокс");
            assert!(at(far) < at(root) && at(root) < at(near), "{items:?}");
        }
    }
}

/// Строчные листы под одним преобразованием прячут одной и той же обратной стороной: сколько бы их
/// ни было вокруг, у каждого из боксов внутри она запомнена один раз.
#[test]
fn nested_inline_leaves_hide_by_one_backface() {
    const BOXES: u64 = 5;
    for leaves in [1, 40] {
        let (mut t, body) = doc();
        let place = "display: block; position: absolute; top: 0; left: 0; width: 100px; height: 100px";
        let mut at = t.el(body, "div", &format!("{place}; {BACK}; backface-visibility: hidden"));
        for _ in 0..leaves {
            let scene = t.el(at, "span", "display: inline; transform-style: preserve-3d");
            at = t.el(scene, "span", "display: inline");
        }
        for _ in 0..BOXES {
            t.el(at, "div", &format!("{place}; {TURN}"));
        }
        let before = untra_layout::layout_counts_for_testing();
        run_mono(&t);
        assert_eq!(untra_layout::layout_counts_for_testing().since(before).escapes, BOXES, "{leaves}");
    }
}
