//! Поля вне формы (атрибут `form`), которые помнит её кэш имён: сборку мусора переживают, а с формой
//! собираются. Идёт под `serial()`.
#![forbid(unsafe_code)]

use untra_dom::form_walks_for_testing;
use untra_js::testing::live_of;
use untra_page::{LoadOptions, Page};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn outside_fields_survive_and_are_collected() {
    let _serial = crate::serial();
    let html = b"<!DOCTYPE html><body><input name=w form=g><form id=g><p id=p></p></form><input name=v form=g><div id=t></div>";
    let mut p = Page::load_with(html, LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT }).expect("загрузка");
    let names = "[...document.getElementById('g').elements].map(e => e.name).join()";
    assert_eq!(ev(&mut p, names), "w,v");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    let before = form_walks_for_testing();
    ev(&mut p, "const i = document.createElement('input'); i.name = 'in'; document.getElementById('p').append(i); 0");
    assert_eq!(ev(&mut p, names), "w,in,v");
    let after = form_walks_for_testing();
    assert_eq!([after[0] - before[0], after[1] - before[1]], [0, 1], "поля вне формы известны и после сборки");

    p.collect_garbage_precise();
    let base = live_of("Node").0;
    let made = "let n = 0; const t = document.getElementById('t'); for (let i = 0; i < 200; i++) { \
        t.innerHTML = `<form id=f${i}></form><input name=o form=f${i}>`; const f = t.firstChild; \
        if (f.o === t.lastChild && f.elements.length === 1) n++ } t.replaceChildren(); n";
    assert_eq!(ev(&mut p, made), "200");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    let live = live_of("Node").0;
    assert!(live <= base + 8, "снятые формы и их поля собираются: было {base}, стало {live}");
}

/// Списки одноимённых полей собираются, ячейки занимают списки с другими именами, а живой список остаётся тем же.
#[test]
fn collected_name_lists_free_their_slots() {
    let _serial = crate::serial();
    let mut p = Page::load_with(b"<!DOCTYPE html><body><form id=g></form>", LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT }).expect("загрузка");
    let round = "const g = document.getElementById('g'); g.textContent = ''; window.r = (window.r || 0) + 1; let k = 0; \
        for (const n of ['kept', ...Array.from({length: 100}, (_, i) => 'n' + r + '_' + i)]) for (const x of [0, 1]) \
        g.append(Object.assign(document.createElement('input'), {name: n})); window.kept = window.kept || g.kept; \
        for (let i = 0; i < 100; i++) if (g['n' + r + '_' + i].length === 2 && g.kept === kept) k++; k + ',' + kept.length";
    assert_eq!(ev(&mut p, round), "100,2");
    p.collect_garbage_precise();
    let base = live_of("RadioSlot").0;
    for _ in 0..6 {
        assert_eq!(ev(&mut p, round), "100,2");
        p.collect_garbage_precise();
    }
    let live = live_of("RadioSlot").0;
    assert!(live <= base * 3, "ячейки собранных списков заняты заново: было {base}, стало {live}");
}
