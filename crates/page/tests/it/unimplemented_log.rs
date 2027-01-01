#![forbid(unsafe_code)]
//! Журнал «вызвано, но не реализовано» страницы (ADR 035): включение
//! `LoadOptions::unimplemented_log`, выдача `Page::take_unimplemented`.

use untra_page::{LoadOptions, Page};

/// Inline-скрипт дважды вызывает член без реализации (`Window.find`).
const HTML: &[u8] = b"<!DOCTYPE html><script>find('a'); find('b')</script>";

fn load(log: bool) -> Page {
    let opts = LoadOptions {
        unimplemented_log: log,
        ..LoadOptions::DEFAULT
    };
    Page::load_with(HTML, opts).expect("загрузка")
}

#[test]
fn log_on_records_calls_from_first_script() {
    let mut p = load(true);
    assert_eq!(p.evaluate("typeof document.caretPositionFromPoint(0, 0)").unwrap(), "undefined");
    assert_eq!(
        p.take_unimplemented(),
        [("Window.find".to_string(), 2), ("Document.caretPositionFromPoint".to_string(), 1)]
    );
    assert!(p.take_unimplemented().is_empty(), "выдача очищает журнал");
}

#[test]
fn log_off_by_default_and_not_inherited() {
    // Прежняя страница потока с журналом не оставляет флаг следующей.
    drop(load(true));
    let mut p = load(false);
    p.evaluate("document.caretPositionFromPoint(0, 0)").unwrap();
    assert!(p.take_unimplemented().is_empty());
    // На потоке одна страница за раз.
    drop(p);
    let mut q = Page::load(HTML);
    assert!(q.take_unimplemented().is_empty());
}
