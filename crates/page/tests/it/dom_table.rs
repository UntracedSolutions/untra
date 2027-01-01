//! Члены таблиц: ожидания — вывод Chrome for Testing 157 Linux на том же сценарии
//! (`dom_table.js`, строки — `dom_table.txt`).
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

#[test]
fn table_members_match_chrome() {
    let mut p = Page::load_with(
        b"<!DOCTYPE html><body>",
        LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT },
    )
    .expect("загрузка");
    let got = p.evaluate(include_str!("dom_table.js")).expect("сценарий");
    let want = include_str!("dom_table.txt").trim_end();
    let bad: Vec<String> = got
        .lines()
        .zip(want.lines())
        .filter(|(g, w)| g != w)
        .map(|(g, w)| format!("  получено: {g}\n  Chrome:   {w}"))
        .collect();
    assert!(bad.is_empty() && got.lines().count() == want.lines().count(), "расхождения:\n{}", bad.join("\n"));
}
