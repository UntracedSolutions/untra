//! Дерево DOM и сборка мусора: поддерево с живыми коллекциями, `Attr` и `classList`
//! собирается целиком, когда страница его отпустила; под стрессом GC (полная сборка
//! перед каждым выделением) вставки, перемещения и коллекции не ломаются. Тесты
//! бинарника — по одному (`crate::serial`): флаги V8 и счётчики живых объектов.
#![forbid(unsafe_code)]

use untra_js::testing::{live_of, set_gc_stress};
use untra_page::{InitOptions, Page};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn counts() -> [usize; 6] {
    ["Node", "NodeRare", "HtmlCollection", "NodeList", "NamedNodeMap", "DomTokenList"].map(|n| live_of(n).0)
}

#[test]
fn subtrees_with_live_collections_are_collected_and_survive_stress() {
    let _serial = crate::serial();
    untra_page::init(InitOptions { stress_gc: true });
    let mut p = Page::load(b"<!DOCTYPE html><body><div></div>");
    // Карта `id` документа — его постоянные редкие данные (одна запись, `gc/id_map_gc.rs`), а
    // строит её и поиск глобального имени: пусть будет до отсчёта.
    ev(&mut p, "document.getElementById('none')");
    p.collect_garbage_precise();
    let base = counts();

    ev(
        &mut p,
        "globalThis.keep = (() => { const a = document.createElement('div'); \
           a.innerHTML = '<p class=x id=y>t</p>'.repeat(20); a.setAttribute('k', 'v'); \
           return [a.children, a.childNodes, a.getElementsByTagName('p'), a.getElementsByClassName('x'), \
                   a.attributes, a.classList, a.getAttributeNode('k'), a.firstChild.firstChild]; })(); 0",
    );
    p.collect_garbage_precise();
    let held = counts();
    assert!(held[0] > base[0] && held[2] >= base[2] + 3 && held[3] > base[3] && held[4] > base[4] && held[5] > base[5], "{base:?} {held:?}");
    // Коллекции держат корень; обёртка потомка держит всё дерево.
    assert_eq!(
        ev(&mut p, "[keep[0].length, keep[1].length, keep[2].length, keep[3].length, keep[4].length, keep[5].length, keep[6].value, keep[7].parentNode.parentNode.nodeName].join()"),
        "20,20,20,20,1,0,v,DIV"
    );
    // Тождество переживает сборки.
    assert_eq!(ev(&mut p, "keep[0] === keep[7].parentNode.parentNode.children && keep[1] === keep[0][0].parentNode.childNodes"), "true");

    ev(&mut p, "keep = null; 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!(counts(), base, "поддерево, коллекции и Attr собираются");

    // Цикл «элемент ↔ узел Attr ↔ коллекции ↔ слушатель» собирается.
    ev(
        &mut p,
        "(() => { const a = document.createElement('div'); a.id = 'q'; const at = a.getAttributeNode('id'); \
           const c = a.children; a.addEventListener('x', () => [a, at, c]); a.onclick = () => [a, at, c]; \
           a.classList.add('z'); a.append(document.createElement('i')); })(); 0",
    );
    p.collect_garbage_precise();
    assert_eq!(counts(), base, "цикл через слушатели и коллекции");

    // Стресс: полная сборка перед каждым выделением.
    set_gc_stress(1);
    let r = ev(
        &mut p,
        "const root = document.createElement('div'); const live = root.getElementsByTagName('*'); \
         const kids = root.childNodes; let n = 0; \
         for (let i = 0; i < 15; i++) { const e = document.createElement('p'); e.className = 'c' + i; \
           e.setAttribute('data-i', i); e.append('t' + i, document.createComment('c')); \
           root.appendChild(e); n += live.length; } \
         root.insertBefore(root.lastChild, root.firstChild); root.firstChild.after(root.lastChild); \
         const moved = root.cloneNode(true); root.innerHTML = '<b><i>x</i></b>'; \
         [n, live.length, kids.length, moved.childNodes.length, moved.children[3].classList.value, \
          root.outerHTML, document.body.appendChild(root) === root, document.getElementsByTagName('i').length].join()",
    );
    set_gc_stress(0);
    assert_eq!(r, "120,2,1,15,c1,<div><b><i>x</i></b></div>,true,1");
    p.collect_garbage_precise();
}
