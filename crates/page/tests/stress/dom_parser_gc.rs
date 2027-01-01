//! `DOMParser`: документы, разобранные из строк, собираются целиком; разбор и
//! сериализация под стрессом GC. Тесты бинарника — по одному (`crate::serial`).
#![forbid(unsafe_code)]

use untra_js::testing::{live_of, set_gc_stress};
use untra_page::{InitOptions, Page};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn parsed_documents_are_collected() {
    let _serial = crate::serial();
    untra_page::init(InitOptions { stress_gc: true });
    let mut p = Page::load(b"<!DOCTYPE html><body><div></div>");
    p.collect_garbage_precise();
    let base = live_of("Node").0;
    ev(&mut p, "for (let i = 0; i < 20; i++) new DOMParser().parseFromString('<p class=a>x<b>y</b></p>', 'text/html'); 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!(live_of("Node").0, base);
    set_gc_stress(1);
    let r = ev(
        &mut p,
        "const x = new DOMParser().parseFromString('<p a=1>t<br></p>', 'text/html'); \
         new XMLSerializer().serializeToString(x.body)",
    );
    set_gc_stress(0);
    assert_eq!(r, "<body xmlns=\"http://www.w3.org/1999/xhtml\"><p a=\"1\">t<br /></p></body>");
}
