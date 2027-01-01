//! Кэш разобранного атрибута `style` у `el.style` (`cssom.rs`): чтение после
//! `setAttribute`/`removeAttribute`, запись через `style`, затем атрибут.
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

#[test]
fn inline_style_cache_follows_attribute() {
    let mut p = Page::load_with(b"<!DOCTYPE html><div id=d style='color: red'></div>", LoadOptions::DEFAULT).expect("загрузка");
    let got = p
        .evaluate(
            "const d = document.getElementById('d'); const s = d.style; const r = [s.color];
             d.setAttribute('style', 'color: blue; width: 3px'); r.push(s.color, s.width, s.length);
             s.width = '5px'; r.push(d.getAttribute('style'), s.width);
             d.removeAttribute('style'); r.push(s.color === '', s.length);
             s.marginTop = '1px'; r.push(d.getAttribute('style'));
             d.style.cssText = 'top: 2px'; r.push(s.marginTop === '', s.top); r.join('|')",
        )
        .expect("сценарий");
    assert_eq!(got, "red|blue|3px|2|color: blue; width: 5px;|5px|true|0|margin-top: 1px;|true|2px");
}
