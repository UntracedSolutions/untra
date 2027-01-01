#![forbid(unsafe_code)]
//! Цикл «узел ↔ обработчик события» собирается (ADR 014). Идёт под
//! `serial()`: счётчик живых объектов общий на процесс.

use untra_js::testing::live_of;
use untra_page::Page;

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn handler_cycle_is_collected() {
    let _serial = crate::serial();
    let mut p = Page::load(b"<!DOCTYPE html><body>");
    p.collect_garbage_precise();
    let n0 = live_of("Node").0;
    ev(
        &mut p,
        "(function () { const n = document.createElement('div'); \
         n.onclick = function () { return n; }; })(); void 0",
    );
    let before = live_of("Node").0;
    p.collect_garbage_precise();
    let after = live_of("Node").0;
    assert_eq!((before, after), (n0 + 1, n0), "цикл узел ↔ обработчик");
    // Узел, удержанный страницей, живёт вместе с обработчиком.
    ev(
        &mut p,
        "globalThis.keep = document.createElement('div'); globalThis.hits = 0; \
         keep.onclick = function () { hits++; return keep; }; void 0",
    );
    p.collect_garbage_precise();
    assert_eq!(
        ev(&mut p, "keep.dispatchEvent(new Event('click')); hits"),
        "1"
    );
}
