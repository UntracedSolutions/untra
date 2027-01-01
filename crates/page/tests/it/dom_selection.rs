#![forbid(unsafe_code)]
//! `Selection` (Blink `DOMSelection`/`FrameSelection`): одно выделение на документ с
//! окном, диапазон выделения живой и связан с выделением в обе стороны, якорь и фокус,
//! направление, исключения и схлопнутый `selectionchange`.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(200) });
}

const PAGE: &[u8] = b"<!DOCTYPE html><body><p id=a>hello <b>big</b> world</p><p id=b>second</p>";

/// Страница с профилем: `toString` выделения — по раскладке.
fn rendered() -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    Page::load_with(PAGE, opts).expect("загрузка")
}

#[test]
fn selection_object_and_availability() {
    let mut p = Page::load(PAGE);
    assert_eq!(
        ev(&mut p, "const s = getSelection(); [s === document.getSelection(), s === getSelection(), String(s), \
            Object.prototype.toString.call(s)].join('|')"),
        "true|true||[object Selection]"
    );
    assert_eq!(
        ev(&mut p, "const s = getSelection(); [s.rangeCount, s.type, s.anchorNode, s.focusOffset, s.isCollapsed, \
            s.direction].join('|')"),
        "0|None||0|true|none"
    );
    // Документ без браузинг-контекста — `null`.
    assert_eq!(ev(&mut p, "String(document.implementation.createHTMLDocument('').getSelection())"), "null");
}

#[test]
fn add_range_and_live_updates() {
    let mut p = rendered();
    assert_eq!(
        ev(&mut p, "const s = getSelection(); const t = a.firstChild; const r = document.createRange(); \
            r.setStart(t, 1); r.setEnd(t, 4); s.addRange(r); \
            const out = [s.rangeCount, s.getRangeAt(0) === r, s.type, s.anchorNode === t, s.anchorOffset, \
              s.focusOffset, s.direction, String(s)]; \
            t.insertData(0, 'xx'); out.push(s.anchorOffset, s.focusOffset, r.startOffset); \
            const r2 = document.createRange(); r2.selectNode(b); s.addRange(r2); out.push(s.getRangeAt(0) === r); \
            s.removeAllRanges(); out.push(s.rangeCount, s.type, s.anchorNode); out.join('|')"),
        "1|true|Range|true|1|4|forward|ell|3|6|3|true|0|None|"
    );
}

#[test]
fn range_methods_drive_selection() {
    let mut p = Page::load(PAGE);
    assert_eq!(
        ev(&mut p, "const s = getSelection(); const r = document.createRange(); r.selectNodeContents(a); s.addRange(r); \
            r.setStart(b.firstChild, 2); \
            const out = [s.rangeCount, s.anchorNode === b.firstChild, s.anchorOffset, s.isCollapsed]; \
            r.setEnd(b.firstChild, 5); out.push(s.focusOffset, s.type); \
            r.setStart(document.createElement('div'), 0); out.push(s.rangeCount, s.type); out.join('|')"),
        "1|true|2|true|5|Range|0|None"
    );
}

/// Строка выделения двух абзацев снята в Chrome 157.0.8103.78 linux64, headless=new.
#[test]
fn collapse_extend_and_base_extent() {
    let mut p = rendered();
    assert_eq!(
        ev(&mut p, "const s = getSelection(); const t = b.firstChild; s.collapse(t, 3); \
            const out = [s.type, s.direction, s.anchorOffset, s.isCollapsed]; \
            s.extend(t, 1); out.push(s.type, s.direction, s.anchorOffset, s.focusOffset, \
              s.getRangeAt(0).startOffset, s.getRangeAt(0).endOffset); \
            s.setBaseAndExtent(t, 5, a, 0); out.push(s.anchorNode === t, s.focusNode === a, s.direction, String(s)); \
            s.collapseToStart(); out.push(s.anchorNode === a, s.type); \
            s.selectAllChildren(a); out.push(s.focusOffset, s.containsNode(a.childNodes[1]), s.containsNode(b, true)); \
            s.setPosition(null); out.push(s.rangeCount); out.join('|')"),
        "Caret|none|3|true|Range|backward|3|1|1|3|true|true|backward|hello big world\n\nsecon|true|Caret|3|true|false|0"
    );
}

#[test]
fn errors() {
    let mut p = Page::load(PAGE);
    let err = |p: &mut Page, js: &str| ev(p, &format!("try {{ {js}; 'ok' }} catch (e) {{ e.name }}"));
    assert_eq!(err(&mut p, "getSelection().collapse(a.firstChild, 99)"), "IndexSizeError");
    assert_eq!(err(&mut p, "getSelection().collapseToEnd()"), "InvalidStateError");
    assert_eq!(err(&mut p, "getSelection().extend(a, 0)"), "InvalidStateError");
    assert_eq!(err(&mut p, "getSelection().getRangeAt(0)"), "IndexSizeError");
    assert_eq!(err(&mut p, "getSelection().removeRange(document.createRange())"), "NotFoundError");
    // Узел вне документа и диапазон чужого документа выделение не меняют.
    assert_eq!(
        ev(&mut p, "const s = getSelection(); s.collapse(document.createElement('i'), 0); const d = \
            document.implementation.createHTMLDocument(''); const r = d.createRange(); r.selectNodeContents(d.body); \
            s.addRange(r); s.rangeCount"),
        "0"
    );
}

#[test]
fn selectionchange_is_coalesced() {
    let mut p = Page::load(PAGE);
    ev(&mut p, "globalThis.n = 0; document.addEventListener('selectionchange', () => n++); const s = getSelection(); \
        s.collapse(a, 0); s.extend(b, 1); s.collapse(a, 0); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "n"), "1");
    // Без изменения — без события; правка текста под точкой выделения — событие.
    ev(&mut p, "getSelection().collapse(a.firstChild, 3); 0");
    idle(&mut p);
    ev(&mut p, "getSelection().collapse(a.firstChild, 3); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "n"), "2");
    ev(&mut p, "a.firstChild.deleteData(0, 2); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "[n, getSelection().anchorOffset].join()"), "3,1");
}

#[test]
fn node_points_ignore_insertions() {
    // Blink `SelectionEditor`: вставка узла и `splitText` точки выделения не двигают (их видит
    // `extend`), события нет; `anchorOffset` читается из живого диапазона выделения (`getRangeAt`).
    let mut p = Page::load(PAGE);
    ev(&mut p, "globalThis.n = 0; document.addEventListener('selectionchange', () => n++); getSelection().collapse(a, 1); 0");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "const s = getSelection(); a.firstChild.splitText(2); const out = [s.anchorNode === a, s.anchorOffset]; \
            a.prepend(document.createElement('i')); out.push(s.anchorOffset); s.extend(a, 3); \
            out.push(s.anchorOffset, s.focusOffset); out.join()"),
        "true,2,3,1,3"
    );
    ev(&mut p, "a.prepend('tt'); getSelection().collapse(a, 1); 0");
    idle(&mut p);
    ev(&mut p, "n = 0; a.firstChild.splitText(1); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "[n, getSelection().anchorOffset].join()"), "0,2");
}

#[test]
fn frame_selection_cleared_on_detach() {
    // Blink `SelectionEditor::ContextDestroyed`: выделение кадра очищается без события;
    // недоступное выделение — `type` пустой (`DomSelection::type`: `String()`).
    let mut p = Page::load(PAGE);
    assert_eq!(
        ev(&mut p, "const f = document.createElement('iframe'); document.body.append(f); const w = f.contentWindow; \
            const s = w.getSelection(); s.collapse(w.document.documentElement, 0); const out = [s.rangeCount]; \
            f.remove(); out.push(s.anchorNode, s.anchorOffset, s.rangeCount, s.type); out.join('|')"),
        "1||0|0|"
    );
}
