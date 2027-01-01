//! `ElementInternals` и элементы `formAssociated`: ожидания — вывод Chrome for Testing 157 Linux на том же сценарии
//! (`dom_internals.js`, строки — `dom_internals.txt`).
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

#[test]
fn element_internals_match_chrome() {
    let mut p = Page::load_with(
        b"<!DOCTYPE html><body>",
        LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT },
    )
    .expect("загрузка");
    let got = p.evaluate(include_str!("dom_internals.js")).expect("сценарий");
    let want = include_str!("dom_internals.txt").trim_end();
    let bad: Vec<String> = got
        .lines()
        .zip(want.lines())
        .filter(|(g, w)| g != w)
        .map(|(g, w)| format!("  получено: {g}\n  Chrome:   {w}"))
        .collect();
    assert!(bad.is_empty() && got.lines().count() == want.lines().count(), "расхождения:\n{}", bad.join("\n"));
}
