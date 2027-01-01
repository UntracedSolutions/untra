//! Фокус и сборка мусора: сфокусированный элемент держится документом (слот в редких
//! данных), снятый — собирается; смена фокуса с событиями под стрессом GC.
//! Тесты бинарника — по одному (`crate::serial`): флаги V8 и счётчики живых объектов.
#![forbid(unsafe_code)]

use untra_js::testing::{live_of, set_gc_stress};
use untra_page::{InitOptions, Page};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn focus_state_is_collected_and_survives_stress() {
    let _serial = crate::serial();
    untra_page::init(InitOptions { stress_gc: true });
    let mut p = Page::load(b"<!DOCTYPE html><body><button id=a></button><input id=b>");
    p.collect_garbage_precise();
    let base = live_of("Node").0;

    ev(&mut p, "(() => { const e = document.createElement('button'); document.body.appendChild(e); e.focus(); })(); 0");
    p.collect_garbage_precise();
    assert_eq!(ev(&mut p, "document.activeElement.nodeName"), "BUTTON", "фокус держит элемент без ссылок страницы");
    ev(&mut p, "document.activeElement.remove(); 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!(ev(&mut p, "document.activeElement.nodeName"), "BODY");
    assert_eq!(live_of("Node").0, base, "снятый с дерева элемент собирается");

    set_gc_stress(1);
    let r = ev(&mut p, "const log = []; for (const t of ['focus', 'blur', 'focusin', 'focusout']) document.addEventListener(t, e => log.push(t + ':' + e.target.id + '>' + (e.relatedTarget && e.relatedTarget.id)), true); \
        document.getElementById('a').focus(); document.getElementById('b').focus(); document.getElementById('b').blur(); log.join(' ')");
    set_gc_stress(0);
    assert_eq!(r, "focus:a>null focusin:a>null blur:a>b focusout:a>b focus:b>a focusin:b>a blur:b>null focusout:b>null");
}
