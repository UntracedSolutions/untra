//! Кэш `HTMLCollection` корня слабый: коллекции, на которые страница не держит
//! ссылок, собираются; 10^5 разных запросов не копятся и не дают квадратичного
//! поиска; удержанная коллекция — тот же объект. Идёт под `serial()`.
#![forbid(unsafe_code)]

use std::time::Instant;
use untra_js::testing::live_of;
use untra_page::{LoadOptions, Page};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn collection_cache_is_weak_and_fast() {
    let _serial = crate::serial();
    let opts = LoadOptions { virtual_time: true, script_timeout: Some(std::time::Duration::from_secs(120)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><body><div></div>", opts).expect("загрузка");
    p.collect_garbage_precise();
    let base = live_of("HtmlCollection").0;

    let t = Instant::now();
    assert_eq!(
        ev(&mut p, "const keep = document.getElementsByClassName('keep'); let n = 0; \
            for (let i = 0; i < 100000; i++) n += document.getElementsByClassName('c' + i).length; \
            [n, keep === document.getElementsByClassName('keep'), document.children === document.children].join()"),
        "0,true,true"
    );
    assert!(t.elapsed().as_secs() < 30, "поиск кэша не линейный: {:?}", t.elapsed());
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    // Остались удержанные: `keep` (const блока — собран вместе с блоком, поэтому не больше базы + 2).
    assert!(live_of("HtmlCollection").0 <= base + 2, "коллекции собираются: {}", live_of("HtmlCollection").0);

    // Удержанная коллекция переживает сборки и остаётся тем же объектом.
    ev(&mut p, "globalThis.held = document.getElementsByTagName('div'); 0");
    p.collect_garbage_precise();
    assert_eq!(ev(&mut p, "held === document.getElementsByTagName('div') && held.length"), "1");
}
