//! Селекторы: статический `NodeList` результата держит узлы и собирается; поиск под
//! стрессом GC (полная сборка перед каждым выделением); обход глубокого дерева без
//! рекурсии. Тесты бинарника — по одному (`crate::serial`): флаги V8 и счётчики живых объектов.
#![forbid(unsafe_code)]

use untra_js::testing::{live_of, set_gc_stress};
use untra_page::{InitOptions, LoadOptions, Page};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn selector_results_are_collected_and_survive_stress() {
    let _serial = crate::serial();
    untra_page::init(InitOptions { stress_gc: true });
    let opts = LoadOptions { virtual_time: true, script_timeout: Some(std::time::Duration::from_secs(300)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><body><div id=a><p class=x></p><p></p></div>", opts).expect("загрузка");
    p.collect_garbage_precise();
    let base = live_of("Node").0;

    ev(&mut p, "globalThis.keep = (() => { const d = document.createElement('div'); d.innerHTML = '<p class=x><b></b></p>'.repeat(20); return d.querySelectorAll('p.x > b'); })(); 0");
    p.collect_garbage_precise();
    assert_eq!(ev(&mut p, "keep.length + ':' + keep[19].parentNode.className"), "20:x");
    ev(&mut p, "keep = null; 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!(live_of("Node").0, base, "результат запроса и его дерево собираются");

    set_gc_stress(1);
    let r = ev(&mut p, "[document.querySelectorAll('#a > p').length, document.querySelector('p.x').matches('div > p:first-child'), document.getElementById('a').closest('body').nodeName, document.querySelectorAll('p:not(.x)').length].join()");
    set_gc_stress(0);
    assert_eq!(r, "2,true,BODY,1");

    // Глубина 100000: обход документа и цепочка «потомок» без рекурсии по стеку.
    let r = ev(&mut p, "const root = document.createElement('div'); let c = root; for (let i = 0; i < 100000; i++) { const e = document.createElement('p'); c.appendChild(e); c = e; } c.className = 'leaf'; \
        [root.querySelectorAll('p').length, root.querySelector('.leaf') === c, root.querySelectorAll('p:last-child').length, c.closest('div') === root, c.matches('div > p')].join()");
    assert_eq!(r, "100000,true,100000,true,false");
}
