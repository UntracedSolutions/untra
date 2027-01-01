#![forbid(unsafe_code)]
//! CSSOM View элемента после загрузки (раскладка по требованию, Blink `UpdateStyleAndLayout`):
//! `getBoundingClientRect`, `getClientRects`, `client*`, `offset*`, `scroll*`. Окно — внутренние
//! размеры окна профиля windows-x64 (929×861; документ влезает — полос прокрутки нет).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

const HTML: &str = "<!DOCTYPE html><style>body { margin: 8px } #b { width: 100px; height: 50px; \
    border: 2px solid; padding: 3px; margin-left: 10px }</style><body><div id=b></div>\
    <div id=n style='display: none'></div>";

fn load() -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(HTML.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits {
        max_tasks: 10_000,
        max_time: Duration::from_secs(10),
    };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn element_geometry_from_layout() {
    let mut p = load();
    // Рамка: 100 + 2·3 + 2·2 = 110 по ширине, 50 + 6 + 4 = 60 по высоте; слева body 8 + 10.
    let r = ev(&mut p, "let r = b.getBoundingClientRect(); [r.constructor.name, r.x, r.y, r.width, r.height, r.right, r.bottom].join()");
    assert_eq!(r, "DOMRect,18,8,110,60,128,68");
    let s = "[b.clientWidth, b.clientHeight, b.clientLeft, b.clientTop, b.offsetWidth, b.offsetHeight, \
        b.offsetLeft, b.offsetTop, b.offsetParent === document.body, b.scrollWidth, b.scrollHeight].join()";
    assert_eq!(ev(&mut p, s), "106,56,2,2,110,60,18,8,true,106,56");
    let root = "[document.documentElement.clientWidth, innerWidth, document.documentElement.clientHeight].join()";
    assert_eq!(ev(&mut p, root), "929,929,861");
    let list = ev(&mut p, "let l = b.getClientRects(); [l.constructor.name, l.length, l[0].width, l.item(1)].join()");
    assert_eq!(list, "DOMRectList,1,110,");
    // Без бокса — нули и пустой список, `offsetParent` — `null`.
    let none = "let q = n.getBoundingClientRect(); [q.width, q.x, n.getClientRects().length, n.offsetWidth, n.clientWidth, n.offsetParent].join()";
    assert_eq!(ev(&mut p, none), "0,0,0,0,0,");
    // Дробные позиция и размер: Blink 157 — `AdjustLayoutUnit(…).Round()` без привязки к пикселю
    // по позиции (`Element::clientWidth`, `HTMLElement::AdjustedOffsetForZoom`): 10.6 → 11,
    // 8.6 → 9 (`SnapSizeToPixel` дал бы 10).
    let frac = "b.style.cssText = 'margin-left: 0.6px; width: 10.6px; height: 0; border: 0; padding: 0'; \
        [b.offsetWidth, b.clientWidth, b.scrollWidth, b.offsetLeft, b.getBoundingClientRect().left.toFixed(2)].join()";
    assert_eq!(ev(&mut p, frac), "11,11,11,9,8.59");
    // После изменения стиля — новая раскладка.
    assert_eq!(ev(&mut p, "b.style.cssText = 'width: 200px'; b.offsetWidth"), "210");
}

#[test]
fn dom_rect_interfaces() {
    let mut p = load();
    let s = "let r = new DOMRect(1, 2, -3, 4); r.x = 5; [r.x, r.left, r.right, r.top, r.bottom, JSON.stringify(r)].join(';')";
    assert_eq!(
        ev(&mut p, s),
        "5;2;5;2;6;{\"x\":5,\"y\":2,\"width\":-3,\"height\":4,\"top\":2,\"right\":5,\"bottom\":6,\"left\":2}"
    );
    let ro = "let o = DOMRectReadOnly.fromRect({width: 7}); o.x = 9; [o.constructor.name, o.x, o.width, o instanceof DOMRectReadOnly, new DOMRect() instanceof DOMRectReadOnly].join()";
    assert_eq!(ev(&mut p, ro), "DOMRectReadOnly,0,7,true,true");
    // Blink `NanSafeMin`/`NanSafeMax`: NaN в любом операнде — NaN.
    let nan = "let n = new DOMRect(1, 2, NaN, 4); [n.left, n.right, n.top, new DOMRect(Infinity, 0, -Infinity).left].join()";
    assert_eq!(ev(&mut p, nan), "NaN,NaN,2,NaN");
}
