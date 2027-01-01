//! `TreeWalker` и `NodeIterator` и сборка мусора: обходчик держит корень и фильтр,
//! цикл «итератор ↔ фильтр» собирается, итераторы документа — слабые ячейки (собранный
//! итератор не удерживается списком), корректировка при удалении под стрессом GC.
//! Тесты бинарника — по одному (`crate::serial`): флаги V8 и счётчики живых объектов.
#![forbid(unsafe_code)]

use untra_js::testing::{live_of, set_gc_stress};
use untra_page::{InitOptions, Page};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn counts() -> [usize; 3] {
    ["Node", "TreeWalker", "NodeIterator"].map(|n| live_of(n).0)
}

#[test]
fn walkers_and_iterators_are_collected() {
    let _serial = crate::serial();
    untra_page::init(InitOptions { stress_gc: true });
    let mut p = Page::load(b"<!DOCTYPE html><body><div></div>");
    p.collect_garbage_precise();
    let base = counts();

    // Итератор и обходчик держат корень; фильтр-замыкание держит и их (цикл).
    ev(
        &mut p,
        "globalThis.keep = (() => { const a = document.createElement('div'); a.innerHTML = '<p><b></b></p>'.repeat(10); \
           const it = document.createNodeIterator(a, 1, n => (it, w, true)); \
           const w = document.createTreeWalker(a, 1, n => (it, w, true)); it.nextNode(); w.nextNode(); \
           return [it, w]; })(); 0",
    );
    p.collect_garbage_precise();
    assert_eq!(ev(&mut p, "[keep[0].root.childNodes.length, keep[1].root === keep[0].root, keep[0].nextNode().nodeName, keep[1].nextNode().nodeName].join()"), "10,true,P,B");
    ev(&mut p, "keep = null; 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!(counts(), base, "цикл итератор/обходчик ↔ фильтр собирается");

    // Много итераторов без ссылок: список документа не растёт.
    ev(&mut p, "for (let i = 0; i < 300; i++) document.createNodeIterator(document.body, 1); 0");
    p.collect_garbage_precise();
    ev(&mut p, "document.createNodeIterator(document.body, 1); 0");
    p.collect_garbage_precise();
    assert!(live_of("IterSlot").0 <= 2, "слабые ячейки очищаются: {}", live_of("IterSlot").0);

    // Стресс: удаление узлов под итераторами.
    set_gc_stress(1);
    let r = ev(
        &mut p,
        "const a = document.createElement('div'); a.innerHTML = '<p><b></b><i></i></p>'.repeat(5); \
         const it = document.createNodeIterator(a, 1); const seen = []; let n; \
         while ((n = it.nextNode())) { seen.push(n.nodeName); if (n.nodeName == 'I' && a.firstChild) a.firstChild.remove(); } \
         [seen.join(''), a.childNodes.length, it.referenceNode.nodeName].join()",
    );
    set_gc_stress(0);
    assert_eq!(r, "DIVPBIPBIPBIPBIPBI,0,DIV");
    p.collect_garbage_precise();
}
