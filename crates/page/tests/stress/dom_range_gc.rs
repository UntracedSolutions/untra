//! `Range` и сборка мусора: диапазон держит границы, собранные диапазоны уходят из
//! списка документа, `extractContents`/`insertNode`/`surroundContents` и живые
//! поправки границ под стрессом GC (полная сборка перед каждым выделением).
//! Тесты бинарника — по одному (`crate::serial`): флаги V8 и счётчики живых объектов.
#![forbid(unsafe_code)]

use untra_js::testing::{live_of, set_gc_stress};
use untra_page::{InitOptions, Page};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn ranges_are_collected_and_survive_stress() {
    let _serial = crate::serial();
    untra_page::init(InitOptions { stress_gc: true });
    let mut p = Page::load(b"<!DOCTYPE html><body><div></div>");
    p.collect_garbage_precise();
    let base = (live_of("Node").0, live_of("Range").0);

    ev(
        &mut p,
        "globalThis.keep = (() => { const a = document.createElement('div'); a.innerHTML = '<p>hello <b>big</b> world</p>'.repeat(5); \
           const r = document.createRange(); r.setStart(a.firstChild.firstChild, 2); r.setEnd(a.lastChild.lastChild, 3); \
           return [r, a.firstChild.firstChild]; })(); 0",
    );
    p.collect_garbage_precise();
    assert_eq!(ev(&mut p, "keep[0].startContainer === keep[1] && keep[0].toString().length > 10"), "true");
    ev(&mut p, "keep = null; 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!((live_of("Node").0, live_of("Range").0), base, "диапазон и его дерево собираются");

    // Диапазоны без ссылок не копятся в списке документа.
    ev(&mut p, "for (let i = 0; i < 300; i++) document.createRange(); 0");
    p.collect_garbage_precise();
    ev(&mut p, "document.createRange(); 0");
    p.collect_garbage_precise();
    assert!(live_of("RangeSlot").0 <= 2, "слабые ячейки очищаются: {}", live_of("RangeSlot").0);

    set_gc_stress(1);
    let r = ev(
        &mut p,
        "const a = document.createElement('div'); a.innerHTML = '<p>hello <b>big</b> world</p><i>x</i>tail'; \
         const r = document.createRange(); r.setStart(a.firstChild.firstChild, 3); r.setEnd(a.lastChild, 2); \
         const live = document.createRange(); live.setStart(a, 1); live.setEnd(a, 2); \
         const f = r.extractContents(); const out = [f.childNodes.length, a.innerHTML, live.startOffset, live.endOffset]; \
         r.insertNode(document.createElement('hr')); out.push(a.innerHTML); \
         const s = document.createRange(); s.selectNodeContents(a.firstChild); s.surroundContents(document.createElement('em')); \
         out.push(a.innerHTML); out.join('|')",
    );
    set_gc_stress(0);
    assert_eq!(r, ev(&mut p, "(() => { const a = document.createElement('div'); a.innerHTML = '<p>hello <b>big</b> world</p><i>x</i>tail'; \
         const r = document.createRange(); r.setStart(a.firstChild.firstChild, 3); r.setEnd(a.lastChild, 2); \
         const live = document.createRange(); live.setStart(a, 1); live.setEnd(a, 2); \
         const f = r.extractContents(); const out = [f.childNodes.length, a.innerHTML, live.startOffset, live.endOffset]; \
         r.insertNode(document.createElement('hr')); out.push(a.innerHTML); \
         const s = document.createRange(); s.selectNodeContents(a.firstChild); s.surroundContents(document.createElement('em')); \
         out.push(a.innerHTML); return out.join('|'); })()"), "результат под стрессом = без стресса");
    p.collect_garbage_precise();
}
