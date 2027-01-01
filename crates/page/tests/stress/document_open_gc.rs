//! Разборщик `document.open` документа без окна принадлежит документу (ADR
//! 034): незакрытые документы собираются вместе с ним, живой документ пишется
//! и закрывается как прежде. Тесты бинарника — по одному (`crate::serial`).
#![forbid(unsafe_code)]

use untra_js::testing::{live_of, set_gc_stress};
use untra_page::{InitOptions, LoadOptions, Page};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn unclosed_windowless_documents_are_collected() {
    // Цикл под стресс-сборкой: время стены зависит от загрузки машины, а сторож
    // скрипта здесь не предмет проверки (у него свои тесты) — без срока.
    let opts = LoadOptions { script_timeout: None, ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><body><div></div>", opts).expect("загрузка");
    p.collect_garbage_precise();
    let base = live_of("Node").0;
    let r = ev(
        &mut p,
        "for (let i = 0; i < 2000; i++) { \
           const d = document.implementation.createHTMLDocument(''); \
           d.open(); d.write('<p>x<b>y'); \
         } 0",
    );
    assert_eq!(r, "0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!(live_of("Node").0, base);

    // Удержанный документ: разборщик переживает сборку, запись продолжает разбор.
    ev(&mut p, "globalThis.d = document.implementation.createHTMLDocument(''); d.write('<p>q'); 0");
    p.collect_garbage_precise();
    set_gc_stress(1);
    let r = ev(&mut p, "d.write('<b>r</b>'); const s = d.readyState; d.close(); [s, d.readyState, d.body.innerHTML].join(' ')");
    set_gc_stress(0);
    assert_eq!(r, "loading complete <p>q<b>r</b></p>");
}

fn retained(p: &mut Page) {
    ev(p, "globalThis.d = document.implementation.createHTMLDocument(''); d.open(); 0");
}

fn released_parser_nodes_are_not_held_by_open_document() {
    let mut p = Page::load(b"<!DOCTYPE html><body><div></div>");
    retained(&mut p);
    p.collect_garbage_precise();
    let base = live_of("Node").0;
    // Узлы открыты и закрыты в одной порции, затем сняты с дерева: таблица не держит их.
    ev(&mut p, "d.write('<html><body>'); d.write('<p><b>x</b></p>'.repeat(200)); d.body.textContent = ''; 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert!(live_of("Node").0 <= base + 8, "{} > {}", live_of("Node").0, base);
    assert_eq!(ev(&mut p, "d.close(); d.readyState"), "complete");
}

fn reopen_write_after_close_and_number_reuse() {
    let mut p = Page::load(b"<!DOCTYPE html><body><div></div>");
    retained(&mut p);
    ev(&mut p, "d.write('<p id=a>1'); 0");
    p.collect_garbage_precise();
    // Повторный open очищает дерево и начинает новый разбор.
    let r = ev(&mut p, "d.open(); d.write('<p id=b>2'); d.close(); d.documentElement.outerHTML");
    assert_eq!(r, "<html><head></head><body><p id=\"b\">2</p></body></html>");
    p.collect_garbage_precise();
    // write после close — неявный open, дерево очищено.
    let r = ev(&mut p, "d.write('<i>3</i>'); d.close(); d.body.innerHTML");
    assert_eq!(r, "<i>3</i>");
    // Переиспользование номеров ручек: много порций, сборки между ними.
    let r = ev(
        &mut p,
        "d.open(); for (let i = 0; i < 200; i++) { d.write('<div><span>' + i + '</span></div>'); if (i % 50 == 0) d.body.textContent = ''; } \
         d.close(); d.body.querySelectorAll('span').length",
    );
    p.collect_garbage_precise();
    assert_eq!(r, "49");
    assert_eq!(ev(&mut p, "d.body.lastChild.textContent"), "199");
}

fn adopt_node_during_parsing() {
    let mut p = Page::load(b"<!DOCTYPE html><body><div></div>");
    retained(&mut p);
    ev(&mut p, "d.write('<html><body><div id=x><p id=y>1'); 0");
    p.collect_garbage_precise();
    let r = ev(
        &mut p,
        "const n = d.getElementById('y'); document.adoptNode(n); const o = n.ownerDocument === document; \
         d.write('2</p></div><b>z</b>'); d.close(); [o, n.parentNode, d.body.innerHTML].join('|')",
    );
    assert_eq!(r, "true||<div id=\"x\"></div><b>z</b>");
}

#[test]
fn document_open_gc() {
    let _serial = crate::serial();
    untra_page::init(InitOptions { stress_gc: true });
    unclosed_windowless_documents_are_collected();
    released_parser_nodes_are_not_held_by_open_document();
    reopen_write_after_close_and_number_reuse();
    adopt_node_during_parsing();
}
