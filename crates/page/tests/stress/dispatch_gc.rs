#![forbid(unsafe_code)]
//! События и сборка мусора: цикл «событие ↔ цель ↔ замыкание» собирается,
//! `CustomEvent.detail` и путь рассылки живут, пока нужны; рассылка под
//! стрессом GC (полная сборка перед каждым выделением). Тесты бинарника —
//! по одному (`crate::serial`): флаги V8 и счётчики живых объектов.

use untra_js::testing::{live_of, set_gc_stress};
use untra_page::{InitOptions, Page};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}"))
        .unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn dispatch_under_gc_stress() {
    let _serial = crate::serial();
    untra_page::init(InitOptions { stress_gc: true });
    let mut p = Page::load(b"<!DOCTYPE html><body><div></div>");
    p.collect_garbage_precise();
    let (nodes0, events0) = (live_of("Node").0, live_of("Event").0);

    // Цикл: узел → слушатель → замыкание → событие → detail → узел.
    ev(
        &mut p,
        "(() => { const n = document.createElement('i'); \
           const e = new CustomEvent('x', {detail: {n}}); \
           n.addEventListener('x', () => e, {capture: true}); n.onx = () => e; \
           n.dispatchEvent(e); })(); 0",
    );
    p.collect_garbage_precise();
    assert_eq!(
        (live_of("Node").0, live_of("Event").0),
        (nodes0, events0),
        "цикл событие ↔ цель ↔ замыкание"
    );

    // Под стрессом: полная сборка перед каждым выделением `Gc::new`.
    set_gc_stress(1);
    let r = ev(
        &mut p,
        "const log = []; const root = document.body.firstChild; \
         for (let i = 0; i < 30; i++) { \
           const c = document.createElement('b'); root.appendChild(c); \
           c.addEventListener('k', e => log.push(e.composedPath().length + ':' + e.detail.i), {once: i % 2 === 0}); \
           document.body.addEventListener('k', e => { if (e.target === c) log.push('up'); }); \
           c.dispatchEvent(new CustomEvent('k', {detail: {i}, bubbles: true})); \
           c.dispatchEvent(new CustomEvent('k', {detail: {i}})); } \
         log.length + ' ' + log.slice(0, 5).join()",
    );
    set_gc_stress(0);
    // Чётные (`once`): цель и всплытие; нечётные — ещё цель во второй рассылке.
    assert_eq!(r, "75 6:0,up,6:1,up,6:1");
    p.collect_garbage_precise();
    assert_eq!(
        ev(&mut p, "new CustomEvent('z', {detail: [1]}).detail[0]"),
        "1"
    );
}
