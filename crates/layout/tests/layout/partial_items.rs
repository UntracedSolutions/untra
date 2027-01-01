//! Правка детей flex- и grid-контейнера: корень пересборки — сам контейнер, предки раскладываются
//! заново. Каждый случай сверяется с полной раскладкой, и правка в нём обязана сдвинуть названный
//! элемент: иначе зависимость, ради которой случай написан, не проверена.

use super::*;

const ITEM: &str = "display: block; padding: 2px";

fn item(t: &mut Tree, at: u32, css: &str, text: &'static str) -> u32 {
    let i = t.el(at, "i", css);
    t.add_text(i, text);
    i
}

/// Вставка элемента `b` стиля `css` с текстом перед ребёнком `before` элемента `tag`.
fn insert(tag: &'static str, before: usize, css: &'static str) -> impl Fn(&mut Tree) -> Touched {
    move |t| {
        let p = nth(t, tag, 0);
        let n = t.el(p, "b", css);
        t.add_text(n, "новый");
        let kids = &mut t.nodes[p as usize].kids;
        let new = kids.pop().expect("вставленный ребёнок");
        kids.insert(before, new);
        Touched { children: vec![p], ..Touched::default() }
    }
}

/// Снятие ребёнка `child` элемента `tag`.
fn remove(tag: &'static str, child: usize) -> impl Fn(&mut Tree) -> Touched {
    move |t| {
        let p = nth(t, tag, 0);
        t.nodes[p as usize].kids.remove(child);
        Touched { children: vec![p], ..Touched::default() }
    }
}

/// Частичная раскладка равна полной, а место или размер единственного элемента `watched` — новые.
fn shifts(what: &str, page: impl Fn() -> Tree, edit: impl FnOnce(&mut Tree) -> Touched, watched: &str) {
    let mut before = page();
    compact(&mut before);
    let old = wrapped(&before, &ScrollbarHint::default());
    let (t, l) = agrees(page, edit);
    let was = format!("{:?}", old.border_box(nth(&before, watched, 0)));
    let now = format!("{:?}", l.border_box(nth(&t, watched, 0)));
    assert_ne!(was, now, "{what}: правка не сдвинула {watched}");
}

/// Размер контейнера по содержимому: от него зависят сам он, сосед в строке и следующий блок.
#[test]
fn container_size_reaches_ancestors() {
    for css in ["display: inline-flex", "display: inline-grid", "display: inline-flex; flex-direction: column"] {
        let page = || {
            let (mut t, body) = doc();
            let s = t.el(body, "div", "display: block; width: fit-content");
            let c = t.el(s, "nav", css);
            item(&mut t, c, ITEM, "элемент");
            let a = t.el(s, "a", "display: inline");
            t.add_text(a, "сосед");
            let p = t.el(body, "p", P);
            t.add_text(p, "следующий блок");
            t
        };
        let wide = insert("nav", 1, "display: block; width: 90px; height: 70px");
        shifts(css, page, &wide, "nav");
        shifts(css, page, &wide, "div");
        shifts(css, page, &wide, "a");
        shifts(css, page, &wide, "p");
    }
}

/// Базовая линия контейнера — от первого элемента; по ней стоит сосед.
#[test]
fn container_baseline_reaches_line_and_row() {
    for (outer, css) in [
        ("display: block", "display: inline-flex"),
        ("display: block", "display: inline-grid"),
        ("display: flex; align-items: baseline", "display: flex; flex-direction: column"),
        ("display: grid; grid-template-columns: auto auto; align-items: baseline", "display: grid"),
    ] {
        let page = || {
            let (mut t, body) = doc();
            let s = t.el(body, "div", outer);
            let c = t.el(s, "nav", css);
            item(&mut t, c, ITEM, "элемент");
            let a = t.el(s, "a", "display: inline-block");
            t.add_text(a, "сосед");
            t
        };
        shifts(css, page, insert("nav", 0, "display: block; padding-top: 30px"), "a");
    }
}

/// Проценты от размера, который даёт содержимое: ширина соседа — от дорожки, высота — от
/// растянутого контейнера.
#[test]
fn percentages_follow_container() {
    let width = || {
        let (mut t, body) = doc();
        let g = t.el(body, "nav", "display: grid; grid-template-columns: max-content; justify-content: start");
        item(&mut t, g, ITEM, "элемент");
        t.el(g, "a", "display: block; width: 50%; height: 10px");
        t
    };
    shifts("ширина", width, insert("nav", 0, "display: block; width: 300px"), "a");
    let height = || {
        let (mut t, body) = doc();
        let f = t.el(body, "div", "display: flex");
        let c = t.el(f, "nav", "display: flex; flex-direction: column");
        item(&mut t, c, ITEM, "элемент");
        let side = t.el(f, "section", "display: block");
        t.el(side, "a", "display: block; width: 20px; height: 50%");
        t
    };
    shifts("высота", height, insert("nav", 0, "display: block; height: 120px"), "a");
}

/// Контейнер в контейнере: правка внутреннего меняет дорожки и доли внешнего.
#[test]
fn nested_containers_share_space() {
    for outer in [
        "display: flex; width: 400px",
        "display: grid; width: 400px; grid-template-columns: auto 1fr",
    ] {
        for inner in ["display: flex", "display: grid"] {
            let page = || {
                let (mut t, body) = doc();
                let o = t.el(body, "div", outer);
                let c = t.el(o, "nav", inner);
                item(&mut t, c, ITEM, "элемент");
                let a = t.el(o, "a", "display: block; flex: 1");
                t.add_text(a, WORDS[5]);
                t
            };
            shifts(outer, page, insert("nav", 1, "display: block; width: 150px; height: 9px"), "a");
        }
    }
}

/// Дорожки внешней сетки — и от элементов подсетки: сосед в той же колонке вне подсетки.
#[test]
fn subgrid_edit_resizes_outer_tracks() {
    for levels in 1..=2 {
        let page = move || {
            let (mut t, body) = doc();
            let g = t.el(body, "div", "display: grid; grid-template-columns: auto auto; justify-content: start");
            let mut at = g;
            for level in 1..=levels {
                let tag = if level == levels { "nav" } else { "section" };
                at = t.el(at, tag, "display: grid; grid-template-columns: subgrid; grid-column: span 2");
            }
            item(&mut t, at, ITEM, "элемент");
            item(&mut t, g, ITEM, "слева");
            let a = t.el(g, "a", "display: block");
            t.add_text(a, "справа");
            t
        };
        shifts("подсетка", page, insert("nav", 0, "display: block; width: 200px"), "a");
    }
}

/// Вынесенный ребёнок: статичное место — от контейнера, а текст вокруг него — общая обёртка или две.
#[test]
fn absolute_children() {
    let out = "display: block; position: absolute";
    for css in [
        "display: flex; justify-content: center; align-items: center; height: 90px",
        "display: grid; justify-items: center; grid-template-columns: auto; height: 90px",
    ] {
        let page = || {
            let (mut t, body) = doc();
            let c = t.el(body, "nav", css);
            let a = t.el(c, "a", out);
            t.add_text(a, "вынесенный");
            t.add_text(c, "текст до ");
            t.add_text(c, "и после");
            t
        };
        agrees(page, insert("nav", 2, out));
        agrees(page, insert("nav", 1, "display: block; flex: 1"));
        agrees(page, restyle("a", 0, "display: block"));
        agrees(page, text_in("a", 0));
        shifts(css, page, restyle("a", 0, "display: block; position: absolute; padding: 9px"), "a");
        let split = || {
            let mut t = page();
            insert("nav", 2, out)(&mut t);
            t
        };
        agrees(split, remove("nav", 2));
    }
    // Содержащий блок — выше контейнера; место меняет элемент перед вынесенным.
    let above = || {
        let (mut t, body) = doc();
        let r = t.el(body, "div", "display: block; position: relative; padding: 8px");
        let c = t.el(r, "nav", "display: flex; flex-direction: column");
        item(&mut t, c, ITEM, "элемент");
        let w = t.el(c, "section", "display: block");
        let a = t.el(w, "a", out);
        t.add_text(a, "глубже");
        t
    };
    shifts("выше", above, insert("nav", 0, "display: block; height: 33px"), "a");
}

/// Порядок `order` — по всем детям, при равном — порядок документа.
#[test]
fn order_is_kept_and_changed() {
    for css in ["display: flex", "display: grid; grid-auto-flow: column; justify-content: start"] {
        let page = || {
            let (mut t, body) = doc();
            let c = t.el(body, "nav", css);
            item(&mut t, c, "display: block; order: 2", "второй");
            let a = t.el(c, "a", "display: block; order: 1");
            t.add_text(a, "первый");
            item(&mut t, c, "display: block; order: 2", "третий");
            t
        };
        // Новый в конце документа встаёт первым.
        shifts(css, page, insert("nav", 3, "display: block; width: 50px"), "a");
        // Новый в начале документа с тем же `order` встаёт после `a`, но раньше равных.
        shifts(css, page, insert("nav", 0, "display: block; width: 50px; order: 2"), "i");
        shifts(css, page, restyle("a", 0, "display: block; order: 3"), "a");
        agrees(page, remove("nav", 0));
    }
}

/// Счётчики идут в порядке документа, а боксы стоят по `order`: перенос, который боксов не
/// переставил, номера меняет. Без счётчиков у двух элементов или с равным `order` отказа нет.
#[test]
fn counters_follow_document_order() {
    let swap = Edit::Move { at: 2, child: 1, to: 2, before: 0 };
    for css in ["display: flex", "display: grid; grid-auto-flow: column; justify-content: start"] {
        let page = |orders: [i32; 2], classes: [&'static str; 2]| {
            move || {
                let (mut t, body) = doc();
                // Номера 9 и 10 разной ширины.
                t.nodes[body as usize].style = block("display: block; counter-reset: c 8");
                let s = t.el(body, "section", "display: block");
                let c = t.el(s, "nav", css);
                for (order, class) in orders.into_iter().zip(classes) {
                    let i = t.el(c, "i", &format!("display: block; order: {order}"));
                    let p = t.el(i, "p", P);
                    t.attr(p, "class", class);
                    t.add_text(p, "абзац");
                }
                t
            }
        };
        let refused = |page: &dyn Fn() -> Tree, e: Edit| {
            let mut tally = Tally::default();
            play(page, &[e], 1, &mut tally).unwrap_or_else(|why| panic!("{css}: {e:?}: {why}"));
            assert_eq!(tally.partial + tally.refused[Refusal::Generated as usize], 1, "{css}: {e:?}");
            tally.partial == 0
        };
        let both = ["count", "count"];
        assert!(refused(&page([0, 1], both), swap), "{css}: номера сменились");
        assert!(refused(&page([1, 0], both), swap), "{css}: номера сменились");
        for (orders, classes) in [([0, 1], ["", ""]), ([0, 1], ["count", ""]), ([1, 1], ["", "count"])] {
            assert!(!refused(&page(orders, classes), swap), "{css}: {orders:?} {classes:?}");
        }
        // Контейнер не пересобран: правка внутри элемента и рядом с контейнером.
        for at in [3, 1] {
            let text = Edit::Insert { at, before: 0, what: 0 };
            assert!(!refused(&page([0, 1], both), text), "{css}: элемент {at}");
        }
    }
}

/// Контейнер — свой контекст форматирования: рядом с плавающим он помещается или уходит под него,
/// а плавающие внутри его элементов меняют высоту элемента.
#[test]
fn floats_around_and_inside() {
    for css in ["display: inline-flex", "display: flex; width: fit-content", "display: grid; width: fit-content"] {
        let page = || {
            let (mut t, body) = doc();
            let s = t.el(body, "div", "display: block; width: 300px");
            let f = t.el(s, "section", "display: block; float: left; width: 150px; height: 50px");
            t.add_text(f, "плавающий");
            let c = t.el(s, "nav", css);
            item(&mut t, c, ITEM, "элемент");
            t
        };
        shifts(css, page, insert("nav", 1, "display: block; width: 200px; height: 5px"), "nav");
        let inside = || {
            let mut t = page();
            let i = nth(&t, "i", 0);
            let f = t.el(i, "a", "display: block; float: left; width: 20px; height: 60px");
            t.add_text(f, "в");
            t
        };
        agrees(inside, text_in("nav", 0));
        agrees(inside, remove("i", 1));
    }
}

/// Дети через `display: contents`, псевдоэлементы контейнера и пробелы между элементами.
#[test]
fn contents_pseudos_and_spaces() {
    for css in ["display: flex; gap: 5px", "display: grid; grid-template-columns: auto auto auto"] {
        let page = || {
            let (mut t, body) = doc();
            let c = t.el(body, "nav", css);
            t.attr(c, "class", "head tail");
            t.add_text(c, " ");
            item(&mut t, c, ITEM, "элемент");
            let w = t.el(c, "section", "display: contents");
            t.add_text(w, "голый текст");
            let a = t.el(w, "a", "display: inline");
            t.add_text(a, "строчный");
            t
        };
        shifts(css, page, insert("section", 0, "display: block; width: 40px"), "a");
        agrees(page, text_in("section", 0));
        agrees(page, text_in("a", 0));
        agrees(page, text_in("nav", 0));
        agrees(page, remove("section", 1));
        agrees(page, restyle("section", 0, "display: none"));
        agrees(page, restyle("section", 0, "display: inline"));
    }
}

/// Пункт списка среди детей собран заново и нумеруется без соседей; `-webkit-box` не перенесён.
#[test]
fn remaining_refusals() {
    let list = || {
        let (mut t, body) = doc();
        let c = t.el(body, "nav", "display: flex");
        for _ in 0..2 {
            item(&mut t, c, "display: list-item; list-style-type: decimal", "пункт");
        }
        t
    };
    assert_eq!(refusal(list, insert("nav", 0, "display: block")), Some(Refusal::Generated));
    for css in ["display: -webkit-box", "display: -webkit-inline-box"] {
        let page = || {
            let (mut t, body) = doc();
            let c = t.el(body, "nav", css);
            item(&mut t, c, ITEM, "элемент");
            t
        };
        assert_eq!(refusal(page, insert("nav", 0, "display: block")), Some(Refusal::Items), "{css}");
    }
}

/// `fieldset`, `button` и `details` с раскладкой flex и grid: своя сборка содержимого.
#[test]
fn form_containers() {
    for css in ["display: flex; gap: 3px", "display: inline-flex; flex-direction: column", "display: grid"] {
        for (tag, first) in [("fieldset", "legend"), ("button", "span"), ("details", "summary")] {
            let page = || {
                let (mut t, body) = doc();
                let c = t.el(body, tag, css);
                t.attr(c, "open", "");
                let head = t.el(c, first, "display: block");
                t.add_text(head, "первый");
                item(&mut t, c, ITEM, "элемент");
                t.add_text(c, "голый текст");
                let a = t.el(body, "a", "display: block");
                t.add_text(a, "после");
                t
            };
            shifts(tag, page, insert(tag, 1, "display: block; width: 60px; height: 70px"), "a");
            agrees(page, insert(tag, 3, "display: block; order: -1"));
            agrees(page, remove(tag, 1));
            agrees(page, remove(tag, 0));
            agrees(page, text_in(tag, 0));
        }
    }
}

/// Таблица внутри элемента и сама элементом: её части — отказ, правка рядом — нет.
#[test]
fn tables_inside_items() {
    for css in ["display: flex; align-items: baseline", "display: grid; grid-template-columns: auto 1fr"] {
        for wrapped_in in [true, false] {
            let page = || {
                let (mut t, body) = doc();
                let c = t.el(body, "nav", css);
                let at = if wrapped_in { t.el(c, "section", "display: block") } else { c };
                let table = t.el(at, "table", "display: table; border-spacing: 2px");
                let row = t.el(table, "tr", "display: table-row");
                for data in ["ячейка", WORDS[5]] {
                    let d = t.el(row, "td", "display: table-cell; padding: 1px");
                    t.add_text(d, data);
                }
                t
            };
            shifts(css, page, insert("nav", 0, "display: block; width: 90px; padding-top: 30px"), "table");
            agrees(page, text_in("nav", 0));
            agrees(page, remove("nav", 0));
            assert_eq!(refusal(page, text_in("td", 0)), Some(Refusal::Table));
        }
    }
}

/// Контейнер — область прокрутки: вставка включает полосу, липкий элемент держится за его край.
/// То же у области прокрутки внутри элемента.
#[test]
fn sticky_and_scrollers() {
    for css in ["display: flex; flex-direction: column", "display: grid; align-content: start"] {
        let page = || {
            let (mut t, body) = doc();
            t.bars = LINUX_BARS;
            let c = t.el(body, "nav", &format!("{css}; overflow: auto; width: 200px; height: 120px"));
            let a = t.el(c, "a", "display: block; flex: none; position: sticky; bottom: 5px");
            t.add_text(a, "липкий");
            let s = t.el(c, "section", "display: block; overflow: auto; flex: none; height: 40px");
            let h = t.el(s, "h2", "display: block; position: sticky; top: 0; margin: 0");
            t.add_text(h, "внутри");
            let p = t.el(s, "p", P);
            t.add_text(p, WORDS[5]);
            t
        };
        let tall = insert("nav", 0, "display: block; flex: none; height: 300px");
        shifts(css, page, &tall, "a");
        // Полоса отняла ширину.
        shifts(css, page, insert("nav", 2, "display: block; flex: none; height: 300px"), "section");
        agrees(page, insert("section", 0, "display: block; height: 50px"));
        agrees(page, remove("nav", 0));
        agrees(page, remove("nav", 1));
        let scrolled = || {
            let mut t = page();
            tall(&mut t);
            t
        };
        // Полоса снята.
        shifts(css, scrolled, remove("nav", 0), "section");
    }
}

/// `body` — сам контейнер.
#[test]
fn body_is_container() {
    for css in ["display: flex; margin: 8px", "display: grid; grid-template-columns: auto 1fr; margin: 8px"] {
        let page = || {
            let (mut t, body) = doc();
            t.nodes[body as usize].style = block(css);
            item(&mut t, body, ITEM, "элемент");
            let a = t.el(body, "a", "display: block");
            t.add_text(a, "сосед");
            t
        };
        shifts(css, page, insert("body", 0, "display: block; width: 70px"), "a");
        agrees(page, text_in("body", 0));
        agrees(page, remove("body", 0));
    }
}

/// Каждый ребёнок страниц-образцов снят и перенесён на каждое место, каждый вид вставлен на каждое
/// место: без отказов.
#[test]
fn every_child_edit_is_partial() {
    for (name, page) in [("flex", flex as fn() -> Tree), ("grid", grid), ("вложенные", nested), ("подсетки", subgrids)] {
        let mut t = page();
        compact(&mut t);
        let (els, ..) = live(&t);
        let mut edits = Vec::new();
        for (at, &e) in els.iter().enumerate() {
            let n = t.nodes[e as usize].kids.len();
            edits.extend((0..n).map(|child| Edit::Remove { at, child }));
            for (child, &moved) in t.nodes[e as usize].kids.iter().enumerate() {
                for (to, &into) in els.iter().enumerate() {
                    // В своё поддерево не переносится.
                    let mut up = std::iter::successors(Some(into), |&x| t.nodes[x as usize].parent);
                    if up.any(|x| moved == Child::Element(x)) {
                        continue;
                    }
                    let places = t.nodes[into as usize].kids.len() + usize::from(to != at);
                    edits.extend((0..places).map(|before| Edit::Move { at, child, to, before }));
                }
            }
            for before in 0..=n {
                let parts = (0..PARTS).filter(|what| (what + before + at) % 4 == 0);
                edits.extend(parts.map(|what| Edit::Insert { at, before, what }));
            }
        }
        for e in edits {
            let mut tally = Tally::default();
            play(&page, &[e], 1, &mut tally).unwrap_or_else(|why| panic!("{name}: {e:?}: {why}"));
            assert_eq!(tally.partial, 1, "{name}: {e:?}: отказ {:?}", tally.refused);
        }
    }
}

/// Содержимое нетронутых элементов отвечает запомненным.
#[test]
fn contents_of_untouched_items_are_kept() {
    for css in ["display: flex; flex-direction: column; width: 300px", "display: grid; width: 300px"] {
        let (mut t, body) = doc();
        let c = t.el(body, "nav", css);
        for _ in 0..20 {
            let i = t.el(c, "i", "display: block");
            for _ in 0..20 {
                let p = t.el(i, "p", P);
                t.add_text(p, "абзац");
            }
        }
        compact(&mut t);
        let start = layout_counts_for_testing();
        let mut prev = wrapped(&t, &ScrollbarHint::default());
        let full = layout_counts_for_testing().since(start).performs;
        let (elements, texts) = (t.nodes.len(), t.texts.len());
        let mut touched = insert("nav", 0, ITEM)(&mut t);
        touched.renumber(&mut t, elements, texts);
        let start = layout_counts_for_testing();
        partial(&mut prev, &t, &touched.change()).expect("правка без отказа");
        let edit = layout_counts_for_testing().since(start).performs;
        println!("{css}: раскладок боксов {edit} против {full}");
        assert!(edit * 4 < full, "{css}: раскладок {edit} против {full} у полной");
    }
}
