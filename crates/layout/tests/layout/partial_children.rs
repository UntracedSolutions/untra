//! Правка детей контейнера: боксы нетронутых элементов под корнем пересборки остаются прежними.
//! Каждая вставка, снятие и перенос на каждое место сверяются с полной раскладкой.

use super::*;

const LI: &str = "display: list-item; list-style-type: decimal; list-style-position: inside";
const INLINE: &str = "display: inline; padding: 0 2px";

/// Абзац стиля `css` с текстом.
fn para(t: &mut Tree, at: u32, css: &str, text: &'static str) -> u32 {
    let p = t.el(at, "p", css);
    t.add_text(p, text);
    p
}

/// Блоки и строки рядом: анонимные обёртки появляются и исчезают, поля схлопываются.
fn mixed() -> Tree {
    let (mut t, body) = doc();
    t.add_text(body, " ");
    para(&mut t, body, P, "первый абзац");
    t.add_text(body, "текст между блоками ");
    para(&mut t, body, INLINE, "строчный");
    t.add_text(body, " ");
    para(&mut t, body, "display: block; margin: -6px 0 20px", "второй");
    let s = t.el(body, "div", "display: block");
    para(&mut t, s, "display: block; margin: 30px 0", "вложенный с полями");
    img(&mut t, body, IMAGES[3]);
    para(&mut t, body, "display: inline-block; padding: 4px; width: 50%", "атомарный");
    t
}

/// Плавающие, `clear`, свои блочные контексты.
fn wrapping() -> Tree {
    let (mut t, body) = doc();
    para(&mut t, body, "display: block; float: left; width: 120px", "левый");
    para(&mut t, body, P, WORDS[5]);
    para(&mut t, body, "display: flow-root; padding: 5px", WORDS[5]);
    let s = t.el(body, "div", "display: block; overflow: hidden; width: 60%");
    para(&mut t, s, "display: block; float: right; width: 30%", "правый");
    para(&mut t, s, "display: block", WORDS[5]);
    para(&mut t, body, "display: block; clear: both; margin-top: 15px", "под ними");
    para(&mut t, body, "display: block; float: right; width: 30%; margin: 4px", "ещё");
    para(&mut t, body, "display: block", WORDS[5]);
    t
}

/// Вынесенные, сдвинутые, содержащий блок — сам контейнер, `display: contents`.
fn anchored() -> Tree {
    let (mut t, body) = doc();
    let s = t.el(body, "div", "display: block; position: relative; padding: 5px");
    para(&mut t, s, P, "в потоке");
    para(&mut t, s, "display: block; position: absolute; bottom: 4px; right: 10%", "снизу");
    para(&mut t, s, "display: block; position: absolute; width: 40px", "на месте");
    let c = t.el(s, "div", "display: contents");
    para(&mut t, c, P, "без обёртки");
    para(&mut t, c, INLINE, "строчный");
    para(&mut t, s, "display: block; position: relative; top: 7px", "сдвинутый");
    para(&mut t, s, "display: block; position: fixed; top: 10px; height: 25%", "к окну");
    t
}

/// Таблицы, flex, grid и прокрутка среди детей контейнера.
fn kinds() -> Tree {
    let (mut t, body) = doc();
    let f = t.el(body, "div", "display: flex; gap: 6px");
    para(&mut t, f, P, "элемент flex");
    para(&mut t, f, "display: block; flex: 1", WORDS[5]);
    let table = t.el(body, "table", "display: table; border-collapse: collapse; border: 3px solid");
    let row = t.el(table, "tr", "display: table-row");
    for css in ["display: table-cell; border: 1px solid", "display: table-cell; border: 5px solid"] {
        para(&mut t, row, css, "ячейка");
    }
    para(&mut t, body, "display: block; overflow: auto; height: 40px; width: 200px", WORDS[5]);
    let g = t.el(body, "div", "display: grid; grid-template-columns: 1fr auto");
    para(&mut t, g, P, "элемент grid");
    para(&mut t, body, "display: inline-table; width: 100px", "строчная таблица");
    t
}

/// Первый и последний ребёнок оформлены иначе, у контейнера есть `::before` и `::after`.
fn edges() -> Tree {
    let (mut t, body) = doc();
    let s = t.el(body, "div", "display: block; width: 240px");
    t.attr(s, "class", "head tail");
    for word in ["один", "два", "три"] {
        let p = para(&mut t, s, "display: block", word);
        t.attr(p, "class", "edge");
    }
    t
}

/// Списки, счётчики и кавычки рядом с обычными блоками.
fn numbered() -> Tree {
    let (mut t, body) = doc();
    para(&mut t, body, P, "вступление");
    let ol = t.el(body, "ol", "display: block; padding-left: 40px");
    for _ in 0..2 {
        let li = t.el(ol, "li", LI);
        para(&mut t, li, P, "в пункте");
    }
    // Пункт без списка: продолжает счёт соседа `ol`.
    para(&mut t, body, LI, "одинокий пункт");
    let s = t.el(body, "div", "display: block; counter-reset: c");
    for class in ["count", "quote", "count"] {
        let p = para(&mut t, s, P, "со счётчиком");
        t.attr(p, "class", class);
    }
    let r = t.el(body, "ol", "display: block");
    t.attr(r, "reversed", "");
    for _ in 0..2 {
        para(&mut t, r, LI, "обратный");
    }
    t
}

/// Страница-образец и её название.
type Sample = (&'static str, fn() -> Tree);

const SAMPLES: &[Sample] = &[
    ("блоки и строки", mixed),
    ("обтекание", wrapping),
    ("вынесенные", anchored),
    ("верхний слой", top_layer),
    ("виды", kinds),
    ("края", edges),
    ("нумерация", numbered),
];

/// Элементы, чей стиль у `new` не тот, что у `old`, — номера `new`: их называет вызывающий.
fn restyled(old: &Tree, new: &Tree, numbers: &[Option<u32>]) -> Vec<u32> {
    let (mut a, mut b) = (styles(), styles());
    (0..numbers.len() as u32)
        .filter_map(|e| Some((e, numbers[e as usize]?)))
        .filter(|&(e, n)| *a.resolve(old, e) != *b.resolve(new, n))
        .map(|(_, n)| n)
        .collect()
}

/// Частичная раскладка каждой правки против полной; доля отказов.
fn each(name: &str, page: fn() -> Tree, edits: &[Edit]) -> (usize, usize) {
    let mut refused = 0;
    for &e in edits {
        let (mut old, mut t) = (page(), page());
        compact(&mut old);
        compact(&mut t);
        let mut prev = wrapped(&t, &ScrollbarHint::default());
        let (elements, texts) = (t.nodes.len(), t.texts.len());
        let mut touched = Touched::default();
        apply(&mut t, e, &mut touched);
        touched.renumber(&mut t, elements, texts);
        if t.top.len() != old.top.len() {
            // Смена списка верхнего слоя частичной не бывает (`dom`, `same_frame`).
            refused += 1;
            continue;
        }
        touched.styled.extend(restyled(&old, &t, &touched.elements));
        let want = wrapped(&t, &prev.scrollbar_hint().renumbered(&touched.elements));
        match partial(&mut prev, &t, &touched.change()) {
            Ok(l) => same(&format!("{name}: {e:?}"), &snapshot(&t, &l), &snapshot(&t, &want))
                .unwrap_or_else(|why| panic!("{why}")),
            Err(Refusal::Stale) => panic!("{name}: {e:?}: снятый бокс остался в дереве"),
            Err(_) => refused += 1,
        }
    }
    (refused, edits.len())
}

/// Число детей у элементов страницы в порядке [`live`].
fn sizes(page: fn() -> Tree) -> Vec<usize> {
    let mut t = page();
    compact(&mut t);
    let (els, ..) = live(&t);
    els.iter().map(|&e| t.nodes[e as usize].kids.len()).collect()
}

#[test]
fn insertion_at_every_place() {
    for &(name, page) in SAMPLES {
        let mut edits = Vec::new();
        for (at, n) in sizes(page).into_iter().enumerate() {
            for before in 0..=n {
                // Каждый вид — на своём месте каждого контейнера: все сочетания в четыре раза дольше.
                let parts = (0..PARTS).filter(|what| (what + before + at) % 4 == 0);
                edits.extend(parts.map(|what| Edit::Insert { at, before, what }));
            }
        }
        let (refused, all) = each(name, page, &edits);
        println!("вставка, {name}: отказов {refused} из {all}");
        assert!(refused < all, "{name}: частичный путь не сработал ни разу");
    }
}

#[test]
fn removal_and_move_of_every_child() {
    for &(name, page) in SAMPLES {
        let sizes = sizes(page);
        let mut edits = Vec::new();
        for (at, &n) in sizes.iter().enumerate() {
            for child in 0..n {
                edits.push(Edit::Remove { at, child });
                for (to, &m) in sizes.iter().enumerate() {
                    let places = m + usize::from(to != at);
                    edits.extend((0..places).map(|before| Edit::Move { at, child, to, before }));
                }
            }
        }
        let (refused, all) = each(name, page, &edits);
        println!("снятие и перенос, {name}: отказов {refused} из {all}");
        assert!(refused < all, "{name}: частичный путь не сработал ни разу");
    }
}

/// Вставки, снятия и переносы подряд на одном сохранённом дереве.
#[test]
fn series_of_children_edits() {
    fn shuffle(rng: &mut Rng) -> Edit {
        let at = rng.below(1 << 16);
        let (child, to, before) = (rng.below(1 << 16), rng.below(1 << 16), rng.below(1 << 16));
        match rng.below(6) {
            0..3 => Edit::Insert { at, before, what: rng.below(PARTS) },
            3 => Edit::Remove { at, child },
            4 => Edit::Move { at, child, to, before },
            _ => wide_edit(rng),
        }
    }
    for &(name, page) in SAMPLES {
        // Стили краёв называет `each`, а не серия.
        if name != "края" {
            check_with(name, page, shuffle);
        }
    }
}

/// Нумерация не меняется — отказа нет, меняется — отказ.
#[test]
fn numbering_decides_refusal() {
    let insert = |tag: &'static str, at: usize, css: &'static str, child: &'static str| {
        move |t: &mut Tree| {
            let to = nth(t, tag, at);
            let n = t.el(to, child, css);
            t.add_text(n, "новый");
            Touched { children: vec![to], ..Touched::default() }
        }
    };
    let remove = |tag: &'static str, at: usize| {
        move |t: &mut Tree| {
            let e = nth(t, tag, at);
            let p = t.nodes[e as usize].parent.expect("родитель");
            t.nodes[p as usize].kids.retain(|&k| k != Child::Element(e));
            Touched { children: vec![p], ..Touched::default() }
        }
    };
    agrees(numbered, insert("body", 0, "display: block", "div"));
    agrees(numbered, insert("body", 0, INLINE, "span"));
    agrees(numbered, insert("div", 0, "display: block", "div"));
    agrees(numbered, remove("p", 0));
    let generated = Some(Refusal::Generated);
    // Правка не говорит, дети сменились у `ol` или `start`.
    assert_eq!(refusal(numbered, insert("ol", 0, "display: block", "div")), generated);
    assert_eq!(refusal(numbered, insert("ol", 0, LI, "li")), generated);
    assert_eq!(refusal(numbered, insert("li", 0, "display: block", "div")), generated);
    assert_eq!(refusal(numbered, insert("body", 0, "display: block; counter-reset: c", "div")), generated);
    assert_eq!(refusal(numbered, remove("li", 0)), generated);
    // Пустой `ol` заводит счётчик, который продолжает пункт рядом с ним.
    let empty = || {
        let (mut t, body) = doc();
        para(&mut t, body, LI, "до");
        t.el(body, "ol", "display: block");
        para(&mut t, body, LI, "после");
        t
    };
    assert_eq!(refusal(empty, remove("ol", 0)), generated);
    // Обёртка с пунктом ушла из списка: порядок пунктов прежний, список другой.
    let nested = || {
        let (mut t, body) = doc();
        let s = t.el(body, "section", "display: block");
        let ol = t.el(s, "ol", "display: block");
        para(&mut t, ol, LI, "в списке");
        let w = t.el(ol, "div", "display: block");
        para(&mut t, w, LI, "в обёртке");
        t
    };
    let out = |t: &mut Tree| {
        let (s, ol, w) = (nth(t, "section", 0), nth(t, "ol", 0), nth(t, "div", 0));
        t.nodes[ol as usize].kids.retain(|&k| k != Child::Element(w));
        t.nodes[s as usize].kids.push(Child::Element(w));
        t.nodes[w as usize].parent = Some(s);
        Touched { children: vec![s, ol], ..Touched::default() }
    };
    assert_eq!(refusal(nested, out), generated);
}

/// Список сменил родителя, порядок боксов прежний: счётчик `ol` стал виден пункту после `div`.
#[test]
fn moved_list_renumbers_following_item() {
    let page = || {
        let (mut t, body) = doc();
        let d = t.el(body, "div", "display: block");
        let ol = t.el(d, "ol", "display: block");
        t.attr(ol, "start", "5");
        para(&mut t, body, LI, "пункт");
        t
    };
    let out = |t: &mut Tree| {
        let (body, d, ol) = (nth(t, "body", 0), nth(t, "div", 0), nth(t, "ol", 0));
        t.nodes[d as usize].kids.clear();
        t.nodes[body as usize].kids.insert(1, Child::Element(ol));
        t.nodes[ol as usize].parent = Some(body);
        Touched { children: vec![d, body], ..Touched::default() }
    };
    // Полная раскладка: правка меняет номер пункта, прежний бокс не годится.
    let (before, mut after) = (page(), page());
    out(&mut after);
    let hint = ScrollbarHint::default();
    let number = |t: &Tree| snapshot(t, &wrapped(t, &hint));
    assert!(number(&before) != number(&after), "номер пункта от списка не зависит");
    assert_eq!(refusal(page, out), Some(Refusal::Generated));
}

/// Вставка в конец `body` с сотнями боксов: раскладываются только новый бокс и предки, номера
/// снятых боксов занимают новые — без этого 600 правок упёрлись бы в отказ `Garbage`.
#[test]
fn append_does_not_lay_out_siblings() {
    let (mut t, body) = doc();
    for _ in 0..8 {
        let s = t.el(body, "section", "display: block; padding: 4px");
        for _ in 0..24 {
            para(&mut t, s, P, "абзац из нескольких слов");
        }
        let ul = t.el(s, "ul", "display: block");
        para(&mut t, ul, LI, "пункт");
    }
    compact(&mut t);
    let mut prev = wrapped(&t, &ScrollbarHint::default());
    let last = t.nodes[body as usize].kids.len();
    for step in 0..600 {
        let (elements, texts) = (t.nodes.len(), t.texts.len());
        if step % 2 == 0 {
            para(&mut t, body, P, "в конце");
        } else {
            t.nodes[body as usize].kids.truncate(last);
        }
        let mut touched = Touched { children: vec![body], ..Touched::default() };
        touched.renumber(&mut t, elements, texts);
        let before = layout_counts_for_testing();
        prev = partial(&mut prev, &t, &touched.change()).expect("вставка и снятие без отказа");
        let work = layout_counts_for_testing().since(before);
        assert!(work.performs < 20, "шаг {step}: раскладок {}", work.performs);
        assert!(work.prepares < 4, "шаг {step}: строчных контекстов {}", work.prepares);
        if step % 100 < 2 {
            let want = wrapped(&t, prev.scrollbar_hint());
            same(&format!("шаг {step}"), &snapshot(&t, &prev), &snapshot(&t, &want)).unwrap();
        }
    }
}

/// Прежний бокс берётся, только если он и правда прежний: стиль сменился без упоминания,
/// элемент стал замещаемым.
#[test]
fn stale_boxes_are_not_kept() {
    agrees(mixed, |t| {
        let (body, p) = (nth(t, "body", 0), nth(t, "p", 0));
        t.nodes[p as usize].style = block("display: block; padding: 11px");
        t.add_text(body, "в конце");
        Touched { children: vec![body], ..Touched::default() }
    });
    agrees(mixed, |t| {
        let (body, p) = (nth(t, "body", 0), nth(t, "p", 4));
        t.natural.insert(p, NaturalSize::fixed(55.0, 25.0));
        t.add_text(body, "в конце");
        Touched { children: vec![body], images: vec![p], ..Touched::default() }
    });
}

/// Соседние правки одного шага: корень одной поднимается к контейнеру другой, уже собранному.
#[test]
fn raised_root_covers_rebuilt_one() {
    for page in [mixed as fn() -> Tree, wrapping, anchored] {
        let count = sizes(page).len();
        for a in 1..count {
            for b in 1..count {
                for css in ["display: none", "display: inline", "display: block; float: left"] {
                    agrees(page, |t| {
                        let mut touched = Touched::default();
                        apply(t, Edit::Insert { at: a, before: 0, what: 7 }, &mut touched);
                        // Номера — до вставки: новый элемент последний.
                        apply(t, Edit::Style { at: b - 1, css }, &mut touched);
                        touched
                    });
                }
            }
        }
    }
}

/// Контейнеры с особой сборкой детей внутри контейнера правки: сами они не менялись, их боксы
/// собраны заново вместе с содержимым, и дерево годится для следующей правки.
#[test]
fn special_containers_inside_touched_one() {
    const KINDS: &[(&str, &str)] = &[
        ("div", "display: block; column-count: 2; column-gap: 10px"),
        ("div", "display: flex; gap: 4px"),
        ("div", "display: inline-flex"),
        ("div", "display: grid; grid-template-columns: 1fr auto"),
        ("div", "display: -webkit-box"),
        ("div", "display: table-cell; border: 2px solid; padding: 3px"),
        ("div", "display: table-row"),
        ("table", "display: table; border-collapse: collapse; border: 3px solid"),
        ("fieldset", "display: block; padding: 6px; border: 2px solid"),
        ("button", "display: inline-block; padding: 2px 6px"),
        ("details", "display: block"),
        ("ruby", "display: ruby"),
        ("div", "display: contents"),
        ("span", INLINE),
    ];
    for &(tag, css) in KINDS {
        for inner in ["display: block", INLINE, "display: table-cell; border: 5px solid", "display: block; float: left"] {
            let (mut t, body) = doc();
            let s = t.el(body, "section", "display: block; padding: 3px");
            para(&mut t, s, P, "до");
            let c = t.el(s, tag, css);
            t.add_text(c, "голый текст");
            for word in ["первый", "второй"] {
                let d = t.el(c, "div", inner);
                para(&mut t, d, P, word);
                para(&mut t, d, "display: block; float: right", WORDS[5]);
            }
            para(&mut t, s, P, "после");
            compact(&mut t);
            let mut prev = wrapped(&t, &ScrollbarHint::default());
            for step in 0..4 {
                let (elements, texts) = (t.nodes.len(), t.texts.len());
                let s = nth(&t, "section", 0);
                let mut touched = Touched { children: vec![s], ..Touched::default() };
                para(&mut t, s, P, "новый");
                if step % 2 == 0 {
                    t.nodes[s as usize].kids.rotate_right(1);
                }
                touched.renumber(&mut t, elements, texts);
                let want = wrapped(&t, &prev.scrollbar_hint().renumbered(&touched.elements));
                prev = partial(&mut prev, &t, &touched.change())
                    .unwrap_or_else(|why| panic!("{tag} {css}, {inner}, шаг {step}: отказ {why:?}"));
                same(&format!("{tag} {css}, {inner}, шаг {step}"), &snapshot(&t, &prev), &snapshot(&t, &want))
                    .unwrap_or_else(|why| panic!("{why}"));
            }
        }
    }
}

/// Плавающий из обычного блока выступает к соседям этого блока: снятый, он сдвигает и их.
#[test]
fn removed_float_releases_outer_siblings() {
    let page = || {
        let (mut t, body) = doc();
        let s = t.el(body, "section", "display: block");
        let d = t.el(s, "div", "display: block");
        para(&mut t, d, "display: block; float: left; width: 120px; height: 90px", "левый");
        para(&mut t, d, "display: block", "рядом");
        para(&mut t, s, "display: block", WORDS[5]);
        para(&mut t, body, "display: block", WORDS[5]);
        t
    };
    agrees(page, |t| {
        let d = nth(t, "div", 0);
        t.nodes[d as usize].kids.remove(0);
        Touched { children: vec![d], ..Touched::default() }
    });
}

/// Блоки вложены вдвое глубже, внутри снят плавающий — сбросов раскладок не больше чем вдвое.
#[test]
fn removed_float_costs_linear_in_depth() {
    let resets = |depth: usize| {
        let page = move || {
            let (mut t, body) = doc();
            let mut at = t.el(body, "section", "display: block");
            for _ in 0..depth {
                at = t.el(at, "div", "display: block");
            }
            para(&mut t, at, "display: block; float: left; width: 120px; height: 90px", "левый");
            para(&mut t, at, "display: block", WORDS[5]);
            t
        };
        let edit = |t: &mut Tree| {
            let (s, last) = (nth(t, "section", 0), nth(t, "div", depth - 1));
            t.nodes[last as usize].kids.remove(0);
            t.nodes[s as usize].style = block("display: block; padding: 1px");
            Touched { children: vec![last], styled: vec![s], ..Touched::default() }
        };
        agrees(page, edit);
        let mut t = page();
        compact(&mut t);
        let mut prev = wrapped(&t, &ScrollbarHint::default());
        let (elements, texts) = (t.nodes.len(), t.texts.len());
        let mut touched = edit(&mut t);
        touched.renumber(&mut t, elements, texts);
        let before = untra_layout::layout_counts_for_testing();
        partial(&mut prev, &t, &touched.change()).expect("правка без отказа");
        untra_layout::layout_counts_for_testing().since(before).float_resets
    };
    let (n, twice) = (resets(20), resets(40));
    println!("сбросов {n} и {twice}");
    assert!(n >= 20 && twice <= 2 * n, "сбросов {n} и {twice}");
}

/// Сменился только псевдоэлемент: стиль самого элемента прежний, но бокс собирается заново.
#[test]
fn pseudo_element_change_rebuilds_kept_box() {
    agrees(edges, |t| {
        let (body, s) = (nth(t, "body", 0), nth(t, "div", 0));
        t.nodes[s as usize].attrs.retain(|(n, _)| *n != "class");
        t.attr(s, "class", "tail");
        t.add_text(body, "в конце");
        Touched { children: vec![body], styled: vec![s], ..Touched::default() }
    });
}

/// Части таблицы без таблицы: рамки ячейки в схлопнутой обёртке уже переписаны прошлой сборкой.
#[test]
fn loose_collapsed_cells_are_rebuilt() {
    let page = || {
        let (mut t, body) = doc();
        let s = t.el(body, "section", "display: block; border-collapse: collapse");
        for word in ["первая", "вторая"] {
            let c = t.el(s, "div", "display: table-cell; border-collapse: collapse; border: 6px solid");
            t.add_text(c, word);
        }
        para(&mut t, s, P, "после");
        t
    };
    agrees(page, |t| {
        let s = nth(t, "section", 0);
        para(t, s, P, "новый");
        Touched { children: vec![s], ..Touched::default() }
    });
}

/// Подпись `fieldset` запоминает его новый бокс: сборка ребёнка меняет родителя.
#[test]
fn legend_is_found_in_rebuilt_fieldset() {
    let page = || {
        let (mut t, body) = doc();
        let s = t.el(body, "section", "display: block");
        let f = t.el(s, "fieldset", "display: block; padding: 6px; border: 2px solid");
        para(&mut t, f, P, "внутри");
        let g = t.el(f, "legend", "display: block");
        t.add_text(g, "подпись");
        t
    };
    agrees(page, |t| {
        let (s, f) = (nth(t, "section", 0), nth(t, "fieldset", 0));
        para(t, s, P, "новый");
        para(t, f, P, "ещё внутри");
        Touched { children: vec![s, f], ..Touched::default() }
    });
}

/// Бокс, разорванный между колонками, помнит фрагменты; после правки он цел.
#[test]
fn boxes_in_columns_forget_fragments() {
    let page = || {
        let (mut t, body) = doc();
        let s = t.el(body, "section", "display: block");
        let c = t.el(s, "div", "display: block; column-count: 2; column-gap: 10px");
        let d = t.el(c, "div", "display: block");
        para(&mut t, d, "display: block; height: 60px", "первый");
        let b = t.el(d, "p", "display: block");
        for word in ["раз", "два", "три", "четыре", "пять"] {
            para(&mut t, b, "display: block", word);
        }
        t
    };
    agrees(page, |t| {
        let (s, d) = (nth(t, "section", 0), nth(t, "div", 1));
        para(t, s, P, "новый");
        t.nodes[d as usize].kids.remove(0);
        para(t, d, "display: block; height: 100px", "последний");
        Touched { children: vec![s, d], ..Touched::default() }
    });
}
