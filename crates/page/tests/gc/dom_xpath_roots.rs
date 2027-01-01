//! XPath не копит ссылки в стеке корней: `//*[count(//*)>0]` на 10 000 элементах перебирает
//! 10 000 × 10 000 узлов, и каждая ссылка `Gc`, взятая при переборе, отпускается во
//! вложенной области. Иначе стек корней вырос бы на сотни миллионов записей (гигабайты):
//! пик памяти процесса (`VmHWM`) за вызов это показывает. Идёт под `serial()`.
#![forbid(unsafe_code)]

use untra_js::testing::root_count;
use untra_page::{LoadOptions, Page};

/// Пик резидентной памяти процесса, КБ (Linux `VmHWM`).
#[cfg(target_os = "linux")]
fn peak_kb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("/proc/self/status");
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .expect("VmHWM")
}

#[test]
fn xpath_keeps_root_stack_flat() {
    let _serial = crate::serial();
    let opts = LoadOptions { script_timeout: Some(std::time::Duration::from_secs(600)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", opts).expect("загрузка");
    let built = p
        .evaluate("(() => { const d = document, b = d.body; for (let i = 0; i < 9997; i++) b.appendChild(d.createElement('i')); return d.getElementsByTagName('*').length })()")
        .expect("дерево");
    assert_eq!(built, "10000");
    #[cfg(target_os = "linux")]
    let before = peak_kb();
    let roots = root_count();
    let out = p
        .evaluate("document.evaluate('//*[count(//*)>0]', document, null, 6, null).snapshotLength")
        .expect("xpath");
    assert_eq!(out, "10000");
    assert_eq!(root_count(), roots);
    // `id()`: каждый из 10 000 идентификаторов ищется обходом дерева, повторы убираются.
    let out = p
        .evaluate("(() => { const ids = []; let i = 0; for (const e of document.getElementsByTagName('*')) ids.push(e.id = 'n' + i++); const s = ids.concat(ids[0], ids[9999]).join(' '); return document.evaluate('count(id(\"' + s + '\"))', document, null, 1, null).numberValue })()")
        .expect("id()");
    assert_eq!(out, "10000");
    assert_eq!(root_count(), roots);
    #[cfg(target_os = "linux")]
    {
        let grown = peak_kb().saturating_sub(before);
        assert!(grown < 256 * 1024, "пик памяти вырос на {grown} КБ");
    }
}
