//! Карта `id` под стрессом GC: построение, рост кусков ячеек и правки идут при сборке на
//! каждом выделении, ответы остаются верными.
#![forbid(unsafe_code)]

use untra_js::testing::set_gc_stress;
use untra_page::{InitOptions, Page};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn id_map_under_gc_stress() {
    let _serial = crate::serial();
    untra_page::init(InitOptions { stress_gc: true });
    let mut p = Page::load(b"<!DOCTYPE html><body><div id=r><i id=a></i><b id=a></b></div>");
    set_gc_stress(1);
    // 40 разных `id` — больше одного куска ячеек.
    let r = ev(
        &mut p,
        "const g = id => document.getElementById(id), r = g('r'), o = [g('a').localName]; let k = 0; \
         for (let i = 0; i < 40; i++) { const e = document.createElement('p'); e.id = 'p' + i; r.prepend(e) } \
         for (let i = 0; i < 40; i++) if (g('p' + i) === r.children[39 - i]) k++; \
         o.push(k); r.removeChild(g('a')); o.push(g('a').localName); \
         r.innerHTML = '<u id=p1><s id=a></s></u>'; o.push(g('a').localName, g('p1').localName, g('p2')); \
         r.remove(); o.push(g('a')); o.map(String).join()",
    );
    set_gc_stress(0);
    assert_eq!(r, "i,40,b,s,u,null,null");
    p.collect_garbage_precise();
}
