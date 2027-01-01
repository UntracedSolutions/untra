//! `MutationObserver` и сборка мусора: наблюдатель жив, пока жив наблюдаемый узел;
//! узел не удерживается наблюдателем; цикл «наблюдатель ↔ колбэк ↔ узел» собирается;
//! доставка под стрессом GC. Тесты бинарника — по одному (`crate::serial`).
#![forbid(unsafe_code)]

use untra_js::testing::{live_of, set_gc_stress};
use untra_page::{InitOptions, Page, RunLimits};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn observers_and_nodes_are_collected_correctly() {
    let _serial = crate::serial();
    untra_page::init(InitOptions { stress_gc: true });
    let mut p = Page::load(b"<!DOCTYPE html><body><div></div>");
    p.collect_garbage_precise();
    let base = (live_of("Node").0, live_of("MutationObserver").0, live_of("MutationRecord").0);

    // Наблюдатель без ссылок страницы жив, пока жив узел: доставка идёт.
    ev(
        &mut p,
        "globalThis.hits = 0; globalThis.node = document.createElement('div'); \
         (() => { new MutationObserver(r => { hits += r.length; }).observe(node, {attributes: true}); })(); 0",
    );
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    ev(&mut p, "node.setAttribute('a', '1'); node.setAttribute('a', '2'); 0");
    p.run_until_idle(RunLimits::default());
    assert_eq!(ev(&mut p, "hits"), "2", "наблюдатель пережил сборки, пока жив узел");

    // Узел не удерживается наблюдателем: отпустили узел — собрались и узел, и наблюдатель.
    ev(&mut p, "node = null; 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!((live_of("Node").0, live_of("MutationObserver").0, live_of("MutationRecord").0), base);

    // Цикл наблюдатель ↔ колбэк ↔ узел; записи в очереди удерживают цель, но собираются.
    ev(
        &mut p,
        "(() => { const n = document.createElement('p'); const mo = new MutationObserver(() => [mo, n]); \
           mo.observe(n, {childList: true, subtree: true}); n.appendChild(document.createElement('i')); })(); 0",
    );
    p.run_until_idle(RunLimits::default());
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!((live_of("Node").0, live_of("MutationObserver").0, live_of("MutationRecord").0), base);

    // `disconnect` отпускает узлы; транзитные регистрации снимаются при доставке.
    set_gc_stress(1);
    let r = ev(
        &mut p,
        "globalThis.out = []; const a = document.createElement('div'); a.innerHTML = '<i><b></b></i>'; \
         const mo = new MutationObserver(rs => out.push(rs.map(x => x.type + ':' + x.addedNodes.length + x.removedNodes.length).join())); \
         mo.observe(a, {childList: true, subtree: true, attributes: true}); \
         const i = a.firstChild, b = i.firstChild; a.removeChild(i); b.setAttribute('x', '1'); i.append('t'); \
         'queued'",
    );
    set_gc_stress(0);
    assert_eq!(r, "queued");
    p.run_until_idle(RunLimits::default());
    assert_eq!(ev(&mut p, "out.join('|')"), "childList:01,attributes:00,childList:10");
    p.collect_garbage_precise();
}

/// Долгоживущий наблюдатель короткоживущих узлов: ячейки собранных узлов не копятся и без доставки.
#[test]
fn slots_of_dead_nodes_are_swept() {
    let _serial = crate::serial();
    untra_page::init(InitOptions { stress_gc: true });
    let mut p = Page::load(b"<!DOCTYPE html><body>");
    let base = live_of("NodeSlot").0;
    ev(&mut p, "globalThis.mo = new MutationObserver(() => {}); 0");
    for _ in 0..40 {
        ev(&mut p, "for (let i = 0; i < 50; i++) mo.observe(document.createElement('i'), {attributes: true}); 0");
        p.collect_garbage_precise();
    }
    let left = live_of("NodeSlot").0 - base;
    assert!((1..=200).contains(&left), "ячеек после 2000 собранных узлов: {left}");

    // Снятие узлов без единой записи: транзитные ячейки живут до ближайшей микрозадачи.
    ev(&mut p, "mo.disconnect(); mo.observe(document.body, {attributes: true, subtree: true}); 0");
    for _ in 0..40 {
        ev(&mut p, "for (let i = 0; i < 50; i++) document.body.appendChild(document.createElement('i')).remove(); 0");
        p.run_until_idle(RunLimits::default());
    }
    p.collect_garbage_precise();
    let left = live_of("NodeSlot").0 - base;
    assert!((1..=50).contains(&left), "ячеек после 2000 снятых узлов: {left}");
}
