//! Карта `id` (`dom/src/id_map.rs`) не удерживает снятые узлы, теневые корни и документы и не
//! растёт от сменяющих друг друга `id`; удержанное дерево её сохраняет.
#![forbid(unsafe_code)]

use untra_js::testing::live_of;
use untra_page::{LoadOptions, Page};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn id_map_does_not_retain() {
    let _serial = crate::serial();
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><body><div id=r></div>", opts).expect("загрузка");
    p.run_until_idle(Default::default());
    assert_eq!(ev(&mut p, "document.getElementById('r').id"), "r");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    let base = ["Node", "IdMap", "Firsts"].map(|n| live_of(n).0);
    assert!(base[1] >= 1 && base[2] >= 1, "карта документа построена: {base:?}");

    // Снятие, вытеснение `innerHTML` и смена `id`; теневой корень и документ со своими картами.
    assert_eq!(
        ev(
            &mut p,
            "const g = id => document.getElementById(id); let k = 0; \
             for (let i = 0; i < 600; i++) { \
               const e = document.createElement('div'); e.id = 'e' + i; e.innerHTML = `<p id=p${i}></p><p id=p${i}></p>`; \
               g('r').append(e); if (g('e' + i) === e && g('p' + i) === e.firstChild) k++; \
               e.id = 'n' + i; if (g('n' + i) === e && !g('e' + i)) k++; \
               if (i % 2) e.remove(); else g('r').innerHTML = ''; \
               const h = document.createElement('div'), s = h.attachShadow({mode: 'closed'}); s.innerHTML = `<b id=s${i}></b>`; \
               if (s.getElementById('s' + i)) k++; \
               const d = document.implementation.createHTMLDocument(''); d.body.innerHTML = `<b id=d${i}></b>`; \
               if (d.getElementById('d' + i)) k++; \
             } k"
        ),
        "2400"
    );
    p.run_until_idle(Default::default());
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    let now = ["Node", "IdMap", "Firsts"].map(|n| live_of(n).0);
    assert!(now[0] <= base[0] + 30 && now[1] <= base[1] + 3 && now[2] <= base[2] + 3, "[Node, IdMap, Firsts]: {now:?} при базе {base:?}");

    // Удержанный корень сохраняет карту: сборка её не портит.
    ev(
        &mut p,
        "globalThis.s = document.createElement('div').attachShadow({mode: 'open'}); \
         s.innerHTML = '<i id=a></i><b id=a></b>'; s.getElementById('a'); 0",
    );
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!(ev(&mut p, "const o = [s.getElementById('a').localName]; s.firstChild.remove(); o.push(s.getElementById('a').localName); o.join()"), "i,b");
}

/// Редкие данные заводит только сам документ: их число не растёт ни с узлами, ни с поисками.
#[test]
fn id_map_takes_one_rare_per_document() {
    let _serial = crate::serial();
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><body><div></div>", opts).expect("загрузка");
    let mut counts = |src: &str| {
        ev(&mut p, src);
        p.run_until_idle(Default::default());
        p.collect_garbage_precise();
        p.collect_garbage_precise();
        ["IdMap", "NodeRare"].map(|n| live_of(n).0)
    };
    let before = counts("0");
    let built = counts("document.getElementById('none')");
    assert_eq!([built[0] - before[0], built[1] - before[1]], [1, 1], "{before:?} {built:?}");
    let fill = "document.body.innerHTML = Array.from({length: 1000}, (_, i) => `<p id=p${i}></p>`).join(''); 0";
    assert_eq!(counts(fill), built);
    let find = "for (let i = 0; i < 2000; i++) { document.getElementById('p' + i); typeof window['p' + i] } 0";
    assert_eq!(counts(find), built);
}
