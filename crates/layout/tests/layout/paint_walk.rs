//! Обход отрисовки: порядок на смеси фаз и глубокие деревья (обход не занимает стек потока и не
//! заходит в `display: none`).

use super::*;

/// Порядок снят с рекурсивного обхода: плавающие и строчные блоки — атомарно, позиционированные
/// внутри них занимают место в слое 0 объемлющего контекста до своих потомков, `contents`
/// прозрачен, `none` нет, `order` — среди детей flex-контейнера.
#[test]
fn mixed_phases_order() {
    let (mut t, body) = doc();
    let mut names = vec![(0, "html"), (body, "body")];
    let mut el = |t: &mut Tree, name, parent, css: &str, text: Option<&'static str>| {
        let e = t.el(parent, "div", css);
        names.push((e, name));
        if let Some(text) = text {
            t.add_text(e, text);
        }
        e
    };
    let (block, small) = ("display: block", "width: 9px; height: 9px");
    let float = format!("display: block; float: left; {small}");
    let rel = "display: block; position: relative";
    let ib = format!("display: inline-block; {small}");
    el(&mut t, "a", body, block, Some("a"));
    let none = el(&mut t, "none", body, "display: none", Some("no"));
    el(&mut t, "none_abs", none, "display: block; position: absolute", Some("no"));
    let con = el(&mut t, "con", body, "display: contents", None);
    let f1 = el(&mut t, "f1", con, &float, Some("f1"));
    let p1 = el(&mut t, "p1", f1, rel, Some("p1"));
    el(&mut t, "n1", p1, "display: block; position: absolute; z-index: -1", None);
    t.add_text(con, "con");
    let ib1 = el(&mut t, "ib1", con, &ib, Some("ib1"));
    el(&mut t, "ib_f", ib1, &float, None);
    el(&mut t, "ib_p", ib1, rel, Some("ib_p"));
    let con2 = el(&mut t, "con2", con, "display: contents", None);
    el(&mut t, "b1", con2, block, Some("b1"));
    el(&mut t, "z1", con2, "display: block; position: relative; z-index: 1", None);
    let flex = el(&mut t, "flex", body, "display: flex", None);
    el(&mut t, "i1", flex, "display: block; order: 2", Some("i1"));
    let i2 = el(&mut t, "i2", flex, "display: block; order: 1", Some("i2"));
    el(&mut t, "i2_p", i2, rel, None);
    let i3 = el(&mut t, "i3", flex, "display: contents", None);
    el(&mut t, "i4", i3, "display: block; order: 3", Some("i4"));
    el(&mut t, "i5", flex, "display: none; order: -1", Some("no"));
    let r = el(&mut t, "r", body, rel, Some("r"));
    let rf = el(&mut t, "r_f", r, &float, Some("r_f"));
    el(&mut t, "r_z", rf, "display: block; position: relative; z-index: 0", Some("r_z"));
    el(&mut t, "r_r", r, rel, Some("r_r"));
    el(&mut t, "r_s", r, "display: inline", Some("r_s"));
    el(&mut t, "r_ib", r, &ib, None);
    let s = el(&mut t, "s", body, "display: inline", Some("s"));
    el(&mut t, "s_f", s, &float, None);
    let l = run_mono(&t);
    let got: Vec<String> = paint_seq(&l, &t, &ScrollState::default())
        .iter()
        .map(|c| match c.strip_prefix('B') {
            Some(e) => {
                let e: u32 = e.parse().unwrap();
                names.iter().find(|n| n.0 == e).unwrap().1.to_string()
            }
            None => format!("'{}'", t.texts[c[1..].parse::<usize>().unwrap()]),
        })
        .collect();
    assert_eq!(
        got.join(" "),
        "html n1 body a b1 flex f1 'f1' s_f 'a' 'con' ib1 ib_f 'ib1' 'b1' i4 'i4' i2 'i2' i1 'i1' \
         s 's' p1 'p1' ib_p 'ib_p' i2_p r r_f 'r_f' 'r' r_s 'r_s' r_ib r_z 'r_z' r_r 'r_r' z1"
    );
}

/// `body` > элемент `css` с текстами до и после цепочки из 20 000 таких же элементов.
fn chain(css: &str) -> Tree {
    let (mut t, body) = doc();
    let first = t.el(body, "div", css);
    t.add_text(first, "a");
    let mut p = first;
    for _ in 0..20_000 {
        p = t.el(p, "div", css);
    }
    t.add_text(p, "глубже предела боксов");
    t.add_text(first, "b");
    t
}

/// Команды отрисовки [`chain`] в потоке со стеком по умолчанию (2 МБ); раскладка — в потоке со
/// стеком сессии: она рекурсивна до предела вложенности боксов.
fn paint_chain(css: &'static str) -> Vec<String> {
    let big = std::thread::Builder::new().stack_size(64 << 20);
    let l = big.spawn(move || run_mono(&chain(css))).unwrap().join().unwrap();
    let usual = std::thread::Builder::new().stack_size(2 << 20);
    let paint = move || paint_seq(&l, &chain(css), &ScrollState::default());
    usual.spawn(paint).unwrap().join().unwrap()
}

#[test]
fn deep_contents() {
    assert_eq!(paint_chain("display: contents"), seq(&["B0", "B1", "T0", "T2"]));
}

#[test]
fn deep_none() {
    assert_eq!(paint_chain("display: none"), seq(&["B0", "B1"]));
}

/// Боксов — до предела вложенности, элементы глубже обходятся без них.
#[test]
fn deep_boxes() {
    for css in ["display: block", "display: block; position: relative"] {
        let got = paint_chain(css);
        assert!(got.len() > 1000, "{css}: {}", got.len());
        assert!(got.contains(&"T2".to_string()), "{css}");
    }
}

/// В `display: none` обход не заходит: текст с отрезками, показанный деревом ещё и внутри `none`,
/// нарисован один раз, внутри `contents` — дважды.
#[test]
fn none_is_not_walked() {
    for (css, want) in [
        ("display: none", &["B0", "B1", "T0"][..]),
        ("display: contents", &["B0", "B1", "T0", "T0"][..]),
    ] {
        let (mut t, body) = doc();
        t.add_text(body, "a");
        let e = t.el(body, "div", css);
        let l = run_mono(&t);
        t.nodes[e as usize].kids.push(Child::Text(0));
        assert_eq!(paint_seq(&l, &t, &ScrollState::default()), seq(want), "{css}");
    }
}
