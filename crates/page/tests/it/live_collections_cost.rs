//! Цена и верность живых списков: обход в обе стороны и запись в цикле идут по списку один раз
//! (Blink `CollectionIndexCache`), а кэш сбрасывает всё, от чего зависит состав.
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_dom::collection_steps_for_testing as total;
use untra_page::{LoadOptions, Page};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn steps(p: &mut Page, src: &str) -> u64 {
    let base = total();
    assert_eq!(ev(p, src), "1000", "{src}");
    total() - base
}

/// Последний — с корнем в документе, прочие — в `r`.
const LISTS: [&str; 6] = [
    "r.children",
    "r.childNodes",
    "r.getElementsByTagName('p')",
    "r.getElementsByTagNameNS('*', 'p')",
    "r.getElementsByClassName('a')",
    "document.getElementsByName('n')",
];

/// Обход списка `c` вперёд с правкой `write` на каждом шаге.
fn forward(c: &str, write: &str) -> String {
    format!("{{ let k = 0; const c = {c}; for (let i = 0; i < c.length; i++) {{ {write}; k++ }} k }}")
}

fn backward(c: &str) -> String {
    format!("{{ let k = 0; const c = {c}; for (let i = c.length - 1; i >= 0; i--) if (c[i]) k++; k }}")
}

#[test]
fn walks_are_linear() {
    let mut p = load("<!DOCTYPE html><body><div id=r></div>");
    ev(&mut p, "r.innerHTML = '<p class=a name=n><b>x</b></p>'.repeat(1000)");
    for c in LISTS {
        let back = steps(&mut p, &backward(c));
        // Дерево — 3000 узлов; длина и ход назад — не больше прохода каждый.
        assert!(back < 20_000, "{c}: назад {back}");
        for write in ["c[i].setAttribute('data-q', i)", "c[i].style.top = i + 'px'", "c[i].id = 'n' + i", "c[i].firstChild.firstChild.data = i"] {
            let n = steps(&mut p, &forward(c, write));
            assert!(n < 20_000, "{c}: {write}: {n}");
        }
    }
    // Смена текста не трогает списки элементов.
    for c in ["r.children", "r.getElementsByTagName('b')"] {
        let n = steps(&mut p, &forward(c, "c[i].append('y')"));
        assert!(n < 20_000, "{c}: append текста: {n}");
    }
}

/// Списки документа, таблицы и `select` атрибутов не смотрят, `links` — только `href`, `anchors` —
/// `name` (Blink `InvalidationTypeExcludingIdAndNameAttributes`).
#[test]
fn typed_lists_ignore_other_attributes() {
    let mut p = load("<!DOCTYPE html><body><div id=r></div><table id=t></table><select id=s></select>");
    ev(
        &mut p,
        "r.innerHTML = '<img><a href=q name=w>x</a><form></form>'.repeat(1000); t.innerHTML = '<tr><td>'.repeat(1000); s.innerHTML = '<option>1'.repeat(1000)",
    );
    for (c, write) in [
        ("document.images", "c[i].alt = i"),
        ("document.forms", "c[i].name = 'f' + i"),
        ("document.links", "c[i].target = '_blank'"),
        ("document.anchors", "c[i].className = 'q'"),
        ("t.rows", "c[i].className = 'q'"),
        ("s.options", "c[i].text = 'z' + i"),
    ] {
        let n = steps(&mut p, &forward(c, write));
        assert!(n < 30_000, "{c}: {write}: {n}");
    }
    for c in ["document.images", "document.links", "s.options"] {
        let n = steps(&mut p, &backward(c));
        assert!(n < 30_000, "{c}: назад {n}");
    }
}

/// Правка вне предков корня места в списке не сбрасывает (Blink
/// `ContainerNode::InvalidateNodeListCachesInAncestors`).
#[test]
fn foreign_edits_keep_place() {
    let mut p = load("<!DOCTYPE html><body><div id=r></div><div id=o><p></p></div>");
    ev(&mut p, "r.innerHTML = '<p class=a name=n><b>x</b></p>'.repeat(1000); far = document.createElement('div')");
    for c in LISTS {
        for write in [
            "far.append(document.createElement('p'))",
            "far.innerHTML = '<p class=a name=n></p>'",
            "o.append(document.createElement('p'))",
            "o.firstChild.className = 'a' + i",
            "o.lastChild.remove()",
        ] {
            if c.starts_with("document") && write.starts_with("o.") && !write.contains("className") {
                continue;
            }
            let n = steps(&mut p, &forward(c, &format!("c[i]; {write}")));
            assert!(n < 20_000, "{c}: {write}: {n}");
        }
        ev(&mut p, "o.innerHTML = '<p></p>'");
    }
}

/// Длина `childNodes` переживает вставку и удаление (Blink `ChildNodeList::ChildrenChanged`), а
/// последний узел берётся с конца.
#[test]
fn child_nodes_keep_length() {
    let mut p = load("<!DOCTYPE html><body><div id=r></div>");
    for (src, what) in [
        ("{ let k = 0; while (r.childNodes.length < 1000) { r.append(k % 2 ? 'x' : document.createElement('p')); k++ } k }", "вставка"),
        ("{ let k = 0; while (r.childNodes.length) { r.removeChild(r.childNodes[r.childNodes.length - 1]); k++ } k }", "удаление с конца"),
    ] {
        let n = steps(&mut p, src);
        assert!(n < 5_000, "{what}: {n}");
    }
    ev(&mut p, "r.innerHTML = '<p></p>'.repeat(1000)");
    let n = steps(&mut p, "{ let k = 0; while (r.childNodes.length) { r.removeChild(r.childNodes[0]); k++ } k }");
    assert!(n < 5_000, "удаление с начала: {n}");
}

/// Прямой обход дерева и сверка с ним списков `lists` (имя, список, ожидание).
const CHECK: &str = r#"
    walk = (n, out = []) => { for (let c = n.firstChild; c; c = c.nextSibling) { out.push(c); walk(c, out) } return out };
    els = n => walk(n).filter(e => e.nodeType == 1);
    tags = (n, t) => els(n).filter(e => e.localName == t);
    kids = n => walk(n).filter(c => c.parentNode == n);
    attr = (e, n) => e.getAttribute(n);
    words = e => (attr(e, 'class') ?? '').split(/\s+/);
    same = () => {
        const bad = [];
        for (const [name, list, plain] of lists) {
            const want = plain(), n = want.length, mid = n >> 1;
            const order = [mid, n - 1, 0, n, n - 1, ...want.keys(), ...[...want.keys()].reverse(), mid];
            const direct = order.every(i => (list[i] ?? null) === (want[i] ?? null));
            const len = list.length == n;
            const known = order.every(i => (list[i] ?? null) === (want[i] ?? null)) && list.item(n) === null;
            if (!direct || !len || !known) bad.push(name);
        }
        return bad.join() || 'ok';
    };
"#;

fn follow(p: &mut Page, edits: &[&str]) {
    assert_eq!(ev(p, "same()"), "ok");
    for e in edits {
        let done = ev(p, &format!("{{ {e}; 1 }}"));
        assert_eq!(done, "1", "{e}");
        assert_eq!(ev(p, "same()"), "ok", "{e}");
    }
}

/// Список после каждой правки совпадает с прямым обходом дерева, с какой стороны ни читать; перед
/// правкой кэш прогрет, при чтении не сбрасывается.
#[test]
fn lists_follow_every_change() {
    let mut p = load(
        "<!DOCTYPE html><body><form id=f></form><div id=r><p class='a b' id=x><i class=a>1</i></p>t<!--c--><p name=n>2</p><b class=a>3</b><a href=q name=n>4</a></div>",
    );
    ev(&mut p, CHECK);
    ev(
        &mut p,
        r#"
        lists = [
            ['childNodes', r.childNodes, () => walk(r).filter(n => n.parentNode == r)],
            ['children', r.children, () => els(r).filter(n => n.parentNode == r)],
            ['p', r.getElementsByTagName('p'), () => els(r).filter(e => e.localName == 'p')],
            ['*', r.getElementsByTagName('*'), () => els(r)],
            ['ns', r.getElementsByTagNameNS('*', 'i'), () => els(r).filter(e => e.localName == 'i')],
            ['.a', r.getElementsByClassName('a'), () => els(r).filter(e => words(e).includes('a'))],
            ['.b.a', document.getElementsByClassName('b a'), () => els(document).filter(e => words(e).includes('a') && words(e).includes('b'))],
            ['name', document.getElementsByName('n'), () => els(document).filter(e => attr(e, 'name') == 'n')],
            ['links', document.links, () => els(document).filter(e => e.localName == 'a' && e.hasAttribute('href'))],
            ['elements', f.elements, () => els(f).filter(e => e.localName == 'input')],
        ];
        "#,
    );
    let edits = [
        "r.append(document.createElement('p'))",
        "r.prepend('text')",
        "r.firstChild.remove()",
        "r.insertBefore(document.createComment('z'), r.children[1])",
        "x.className = 'c'",
        "x.classList.add('a')",
        "x.setAttribute('class', 'b a')",
        "x.getAttributeNode('class').value = 'b'",
        "x.removeAttribute('class')",
        "x.toggleAttribute('class'); x.classList = 'a b'",
        "x.attributes.class.nodeValue = 'q'",
        "x.id = 'x2'; x2.id = 'x'",
        "r.lastElementChild.setAttribute('name', 'n')",
        "document.querySelector('[name=n]').removeAttribute('name')",
        "document.links[0].removeAttribute('href')",
        "document.querySelector('a').href = 'w'",
        "f.append(document.createElement('input'), document.createElement('input'))",
        "f.firstChild.remove()",
        "r.append(x)",
        "x.replaceWith(...x.childNodes)",
        r#"r.children[0].outerHTML = '<p class="a b"><i></i><i class=a></i></p>'"#,
        "g = document.createDocumentFragment(); g.append(document.createElement('i'), 'k', document.createElement('p')); r.prepend(g)",
        "document.body.append(r.children[0])",
        "r.append('a', 'b', ''); r.normalize()",
        "s = document.createElementNS('http://www.w3.org/2000/svg', 'g'); r.append(s); s.className.baseVal = 'a b'",
        "s.className.baseVal = ''",
        "o = document.implementation.createHTMLDocument(''); o.body.append(r.firstElementChild)",
        "r.append(o.body.firstElementChild)",
        "r.textContent = 'z'",
        r#"r.innerHTML = '<p class=a><p class=b><i class="b a">'"#,
        "r.replaceChildren()",
    ];
    follow(&mut p, &edits);
}

/// То же для теневого дерева, шаблона, отсоединённого и чужого документа, таблицы и `select`, в
/// том числе когда переезжает сам корень списка.
#[test]
fn lists_follow_across_trees() {
    let mut p = load(
        "<!DOCTYPE html><body><div id=h></div><div id=r><p class=a name=n>1</p><img><a name=n href=q>2</a></div><table id=t><tr><td></table><select id=s><option>1<optgroup><option>2</select>",
    );
    ev(&mut p, CHECK);
    ev(
        &mut p,
        r#"
        sh = h.attachShadow({ mode: 'open' });
        sh.innerHTML = '<div><p class=a><i></i></p></div>';
        sd = sh.firstChild;
        det = document.createElement('div');
        det.innerHTML = '<p class=a></p>x';
        tp = document.createElement('template');
        tp.innerHTML = '<p class=a><img></p>';
        o = document.implementation.createHTMLDocument('');
        P = () => r.querySelector('p') ?? r.appendChild(document.createElement('p'));
        g = document.createRange();
        lists = [
            ['sh.childNodes', sh.childNodes, () => kids(sh)],
            ['sh.children', sh.children, () => kids(sh).filter(n => n.nodeType == 1)],
            ['tp.children', tp.content.children, () => kids(tp.content).filter(n => n.nodeType == 1)],
            ['images', document.images, () => tags(document, 'img')],
            ['links', document.links, () => tags(document, 'a').filter(e => e.hasAttribute('href'))],
            ['anchors', document.anchors, () => tags(document, 'a').filter(e => e.hasAttribute('name'))],
            ['name', document.getElementsByName('n'), () => els(document).filter(e => attr(e, 'name') == 'n')],
            ['rows', t.rows, () => tags(t, 'tr')],
            ['options', s.options, () => tags(s, 'option')],
        ];
        for (const [name, root] of Object.entries({ sd, det, o, r, document })) {
            lists.push([name + ' nodes', root.childNodes, () => kids(root)]);
            lists.push([name + ' p', root.getElementsByTagName('p'), () => tags(root, 'p')]);
            lists.push([name + ' .a', root.getElementsByClassName('a'), () => els(root).filter(e => words(e).includes('a'))]);
        }
        "#,
    );
    let edits = [
        "sd.append(document.createElement('p'))",
        "sd.firstChild.className = 'b'",
        "sd.firstChild.classList.add('a')",
        "sh.prepend(document.createElement('p'), 'k')",
        "r.append(sd.firstChild)",
        "sd.append(P().cloneNode(true))",
        "sd.remove()",
        "sh.append(sd)",
        "sh.innerHTML = '<p class=a>'",
        "det.append(P())",
        "det.firstChild.remove()",
        "r.append(det)",
        "det.append(document.createElement('p')); det.lastChild.className = 'a'",
        "o.body.append(det)",
        "det.append(o.createElement('p')); det.lastChild.className = 'a b'",
        "r.append(document.importNode(det, true))",
        "document.adoptNode(det)",
        "det.lastChild.className = ''",
        "r.prepend(det)",
        "det.append('abcd'); det.lastChild.splitText(2)",
        "det.normalize()",
        "tp.content.firstChild.className = 'b'",
        "tp.content.append(document.createElement('p'))",
        "r.append(tp.content.cloneNode(true))",
        "r.append(tp.content)",
        "r.insertAdjacentHTML('afterbegin', '<p class=a name=n><img><a name=n>')",
        "k = document.createAttribute('class'); k.value = 'a'; P().setAttributeNode(k)",
        "k.value = 'q'",
        "k = document.createAttribute('class'); k.value = 'a'; P().setAttributeNode(k)",
        "P().attributes.removeNamedItem('class')",
        "P().setAttributeNS(null, 'class', 'a')",
        "P().setAttributeNS('urn:x', 'x:class', 'b')",
        "P().removeAttributeNS(null, 'class')",
        "P().setAttribute('name', 'n')",
        "document.links[0].removeAttribute('href')",
        "document.anchors[0].name = 'z'",
        "document.anchors[0].removeAttribute('name')",
        "g.selectNodeContents(P()); g.insertNode(document.createElement('img'))",
        "g.selectNode(r.querySelector('img')); g.surroundContents(document.createElement('p'))",
        "g.selectNode(P()); sh.append(g.extractContents())",
        "g.selectNode(P()); g.deleteContents()",
        "t.insertRow()",
        "t.rows[0].remove()",
        "t.deleteRow(-1)",
        "t.innerHTML = '<tr><tr><tr>'",
        "s.add(new Option('x'))",
        "s.remove(0)",
        "s.options.length = 1",
        "s.innerHTML = '<option><optgroup><option>'",
        "s.firstChild.replaceWith('x')",
        "o.body.replaceWith(o.createElement('p'))",
        "document.body.replaceChildren(r, t, s)",
    ];
    follow(&mut p, &edits);
}

/// Разбор: списки, прочитанные посреди документа, видят узлы разборщика, `document.write` и
/// атрибуты повторных `<html>` и `<body>`.
#[test]
fn lists_follow_parser() {
    let mut p = load(
        "<!DOCTYPE html><body><script>\
         c = document.getElementsByTagName('p'); k = document.getElementsByClassName('a'); w = document.body.childNodes; log = [];\
         f = () => log.push([c.length, k.length, w.length, c[c.length - 1]?.id, k[0]?.localName].join());\
         f()</script><p id=p1 class=a></p><script>f()</script><p id=p2></p>t<script>f(); document.write('<p id=p3 class=a></p>'); f()</script>\
         <body class=a><script>f()</script><html class=a><script>f()</script>",
    );
    // Дети `body`: `script`, `p`, `script`, `p`, текст, `script`, `p` из `write`, `script`, `script`.
    assert_eq!(ev(&mut p, "log.join(' ')"), "0,0,1,, 1,1,3,p1,p 2,1,6,p2,p 3,2,7,p3,p 3,3,8,p3,body 3,4,9,p3,html");
    drop(p);
    // Между атрибутами и чтением узлов не вставляют: сбросить списки могут только атрибуты.
    let mut p = load(
        "<!DOCTYPE html><body><script>\
         k = document.getElementsByClassName('a'); n = document.getElementsByName('a'); log = [];\
         f = () => log.push([k.length, k[0]?.localName, n.length].join()); f();\
         document.write('<body class=a name=a>'); f(); document.write('<html class=a>'); f()</script>",
    );
    assert_eq!(ev(&mut p, "log.join(' ')"), "0,,0 1,body,1 2,html,1");
}

/// Правка глубже предела подъёма к корню тоже сбрасывает списки.
#[test]
fn lists_follow_deep_edits() {
    let mut p = load("<!DOCTYPE html><body><div id=r></div>");
    ev(
        &mut p,
        "e = r; for (let i = 0; i < 300; i++) e = e.appendChild(document.createElement('div')); \
         c = r.getElementsByTagName('p'); k = r.getElementsByClassName('a'); n = document.getElementsByName('n'); \
         f = () => [c.length, k.length, n.length].join()",
    );
    assert_eq!(ev(&mut p, "f()"), "0,0,0");
    for (edit, want) in [
        ("e.append(document.createElement('p'))", "1,0,0"),
        ("e.lastChild.className = 'a'", "1,1,0"),
        ("e.lastChild.setAttribute('name', 'n')", "1,1,1"),
        ("e.lastChild.remove()", "0,0,0"),
    ] {
        assert_eq!(ev(&mut p, &format!("{edit}; f()")), want, "{edit}");
    }
}

/// `className.baseVal` у SVG пишет атрибут в обход общего пути записи.
#[test]
fn svg_base_val_resets_class_list() {
    let mut p = load("<!DOCTYPE html><body><svg id=v></svg>");
    ev(&mut p, "k = document.getElementsByClassName('a'); f = () => [k.length, k[0]?.id].join()");
    assert_eq!(ev(&mut p, "f()"), "0,");
    assert_eq!(ev(&mut p, "v.className.baseVal = 'a'; f()"), "1,v");
    assert_eq!(ev(&mut p, "v.className.baseVal = 'b'; f()"), "0,");
}
