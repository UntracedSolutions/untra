//! Время жизни окна снятого кадра (ADR 039): после удаления iframe и точной сборки
//! окно и контекст кадра освобождаются. Идёт под `serial()`: счётчики `live_of` общие.

use untra_js::testing::{live_context_states, live_of};
use untra_page::{LoadOptions, Page, Url};

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn removed_frame_window_and_context_are_freed() {
    let _serial = crate::serial();
    let mut p = load();
    p.collect_garbage_precise();
    let (windows, contexts) = (live_of("Window").0, live_context_states());
    assert_eq!(windows, 1, "до кадров живо только верхнее окно");

    assert_eq!(
        ev(
            &mut p,
            "for (var i = 0; i < 5; i++) {
               var f = document.createElement('iframe');
               document.body.appendChild(f);
               f.contentWindow.document.body;
               f.remove();
             }
             f = null; window.length"
        ),
        "0"
    );
    p.collect_garbage_precise();
    assert_eq!(live_of("Window").0, windows, "окна снятых кадров освобождены");
    assert_eq!(live_context_states(), contexts, "контексты снятых кадров освобождены");

    // Сохранённое окно снятого кадра живо, пока на него есть ссылка, и отвечает как
    // закрытое; после снятия ссылки освобождается.
    assert_eq!(
        ev(
            &mut p,
            "var f = document.createElement('iframe');
             document.body.appendChild(f);
             var w = f.contentWindow;
             f.remove(); f = null;
             String(w.closed)"
        ),
        "true"
    );
    p.collect_garbage_precise();
    assert_eq!(live_of("Window").0, windows + 1, "сохранённое окно живо");
    assert_eq!(ev(&mut p, "[w.closed, w.length, w.parent].map(String).join('|')"), "true|0|null");
    assert_eq!(ev(&mut p, "w = null; 'ok'"), "ok");
    p.collect_garbage_precise();
    assert_eq!(live_of("Window").0, windows, "окно освобождено после снятия ссылки");
    assert_eq!(live_context_states(), contexts);
}
