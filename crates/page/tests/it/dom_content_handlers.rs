#![forbid(unsafe_code)]
//! Обработчики событий из атрибутов разметки (HTML «event handler content attributes»,
//! Blink `JSEventHandlerForContentAttribute`), `onbeforeunload`, U+FEFF в тексте разметки и
//! кодировка документа без окна.

use untra_page::{LoadOptions, Page};
use url::Url;

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Пары «выражение → результат» на одной странице.
fn check(p: &mut Page, cases: &[(&str, &str)]) {
    for (src, want) in cases {
        assert_eq!(ev(p, src), *want, "{src}");
    }
}

fn at(html: &str, url: &str) -> Page {
    let opts = LoadOptions { url: Some(Url::parse(url).expect("URL")), ..LoadOptions::default() };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

#[test]
fn body_onload_is_window_handler() {
    let mut p = Page::load(b"<!DOCTYPE html><body onload=\"globalThis.loaded = (globalThis.loaded || 0) + 1\">");
    check(
        &mut p,
        &[
            ("typeof window.onload", "function"),
            ("window.onload.name", "onload"),
            ("document.body.onload === window.onload", "true"),
            ("window.onload.length", "1"),
            ("String(globalThis.loaded)", "1"),
            // `onclick` у `body` — свой, не окна.
            ("document.body.setAttribute('onclick', '1'); typeof document.body.onclick + ':' + window.onclick", "function:null"),
            // Снятый атрибут снимает обработчик окна.
            ("document.body.removeAttribute('onload'); String(window.onload)", "null"),
        ],
    );
}

#[test]
fn compiled_function_and_scopes() {
    let mut p = Page::load(
        b"<!DOCTYPE html><body><form id=f action=/x><input id=i onclick=\"globalThis.r = [id, typeof submit, typeof createElement, typeof event].join()\"></form>\
          <img id=m onerror=\"1\"><div id=d onclick=\"return 1\"></div>",
    );
    check(
        &mut p,
        &[
            ("d.onclick.toString()", "function onclick(event) {\nreturn 1\n}"),
            ("d.onclick === d.onclick", "true"),
            // Элемент, форма-владелец и документ — в цепочке областей видимости.
            ("i.click(); r", "i,function,function,object"),
            // У элемента `onerror` — один параметр.
            ("m.onerror.length", "1"),
            // SVG: параметр `evt`.
            (
                "const s = document.createElementNS('http://www.w3.org/2000/svg', 'rect'); \
                 s.setAttribute('onclick', 'globalThis.sv = typeof evt'); \
                 s.dispatchEvent(new Event('click')); sv",
                "object",
            ),
            // Клон получает обработчик (Blink `CloneAttributesFrom`).
            ("typeof d.cloneNode().onclick", "function"),
            // Документ без окна: обработчик не компилируется.
            (
                "const x = document.implementation.createHTMLDocument('').createElement('div'); \
                 x.setAttribute('onclick', '1'); String(x.onclick)",
                "null",
            ),
        ],
    );
}

#[test]
fn order_replace_and_removal() {
    let mut p = Page::load(b"<!DOCTYPE html><body>");
    check(
        &mut p,
        &[
            (
                "globalThis.log = []; globalThis.e = document.createElement('i'); \
                 e.addEventListener('click', () => log.push('a')); \
                 e.setAttribute('onclick', \"log.push('h1')\"); \
                 e.addEventListener('click', () => log.push('b')); \
                 e.dispatchEvent(new Event('click')); log.join()",
                "a,h1,b",
            ),
            // Новый текст заменяет значение на месте.
            (
                "log = []; e.setAttribute('onclick', \"log.push('h2')\"); \
                 e.dispatchEvent(new Event('click')); log.join()",
                "a,h2,b",
            ),
            // Свойство заменяет текст; атрибут — снова свойство.
            (
                "log = []; e.onclick = () => log.push('p'); e.dispatchEvent(new Event('click')); \
                 e.setAttribute('onclick', \"log.push('h3')\"); e.dispatchEvent(new Event('click')); log.join()",
                "a,p,b,a,h3,b",
            ),
            // Снятие атрибута снимает обработчик.
            (
                "log = []; e.removeAttribute('onclick'); e.dispatchEvent(new Event('click')); \
                 String(e.onclick) + ':' + log.join()",
                "null:a,b",
            ),
            // `return false` отменяет событие.
            (
                "e.setAttribute('onclick', 'return false'); \
                 e.dispatchEvent(new Event('click', {cancelable: true}))",
                "false",
            ),
        ],
    );
}

#[test]
fn window_onerror_has_five_arguments() {
    let mut p = Page::load(
        b"<!DOCTYPE html><body onerror=\"globalThis.args = [source, lineno, colno, error, typeof event].join(); return true\">",
    );
    check(
        &mut p,
        &[
            ("window.onerror.length", "5"),
            (
                "window.dispatchEvent(new ErrorEvent('error', {message: 'm', filename: 'f', lineno: 2, colno: 3, error: 7, cancelable: true}))",
                "false",
            ),
            ("args", "f,2,3,7,string"),
        ],
    );
}

#[test]
fn syntax_error_is_reported_with_position() {
    let mut p = at("<!DOCTYPE html><body>\n\n<div id=z onclick=\"}\"></div>", "https://a.test/page");
    check(
        &mut p,
        &[
            (
                "globalThis.se = []; addEventListener('error', e => se.push(e.message.includes('SyntaxError'), e.filename, e.lineno)); \
                 String(z.onclick)",
                "null",
            ),
            ("se.join()", "true,https://a.test/page,3"),
            // Ошибка компиляции — один раз; слушатель остаётся без значения.
            ("String(z.onclick) + ':' + se.length", "null:3"),
        ],
    );
}

#[test]
fn onbeforeunload_return_is_string_and_does_not_cancel() {
    let mut p = Page::load(b"<!DOCTYPE html><body>");
    check(
        &mut p,
        &[
            (
                "window.onbeforeunload = () => false; \
                 window.dispatchEvent(new Event('beforeunload', {cancelable: true}))",
                "true",
            ),
            (
                "globalThis.errs = []; addEventListener('error', e => errs.push(e.error && e.error.message)); \
                 window.onbeforeunload = () => ({toString() { throw new Error('x'); }}); \
                 window.dispatchEvent(new Event('beforeunload', {cancelable: true})) + ':' + errs.join()",
                "true:x",
            ),
        ],
    );
}

#[test]
fn second_bom_is_text() {
    // Первый BOM снимает декодер, второй — символ документа.
    let mut p = Page::load(b"\xEF\xBB\xBF\xEF\xBB\xBFx");
    check(
        &mut p,
        &[
            ("document.body.textContent.length", "2"),
            ("document.body.textContent.charCodeAt(0)", "65279"),
            ("const d = document.createElement('div'); d.innerHTML = '\\uFEFFy'; d.textContent.length", "2"),
        ],
    );
}

#[test]
fn cloned_document_keeps_encoding() {
    let mut p = at("<!DOCTYPE html><meta charset=windows-1251><body>", "http://a.test/");
    check(
        &mut p,
        &[
            ("document.characterSet", "windows-1251"),
            ("globalThis.c = document.cloneNode(); c.characterSet", "windows-1251"),
            // HTML «encoding-parsing a URL» — кодировкой документа узла.
            ("const a = c.createElement('a'); a.href = 'http://b.test/?\\u0436'; a.search", "?%E6"),
            (
                "const b = document.implementation.createHTMLDocument('').createElement('a'); \
                 b.href = 'http://b.test/?\\u0436'; b.search",
                "?%D0%B6",
            ),
        ],
    );
}

#[test]
fn handler_of_frame_element_runs_in_frame_realm() {
    // Blink `JSEventHandlerForContentAttribute::GetCompiledHandler`: компиляция — в контексте
    // окна документа цели, не в текущем (рассылка и чтение — из главного окна).
    let mut p = at("<!DOCTYPE html><body>", "https://a.test/");
    check(
        &mut p,
        &[
            (
                "globalThis.f = document.createElement('iframe'); document.body.appendChild(f); \
                 globalThis.w = f.contentWindow; w.mark = 'inner'; globalThis.mark = 'outer'; \
                 globalThis.b = w.document.createElement('b'); \
                 b.setAttribute('onclick', 'globalThis.r = [this, window, mark, Function, typeof event]'); \
                 b.dispatchEvent(new Event('click')); typeof globalThis.r",
                "undefined",
            ),
            ("w.r[0] === b && w.r[1] === w && w.r[3] === w.Function", "true"),
            ("w.r[2] + ':' + w.r[4]", "inner:object"),
            ("Object.getPrototypeOf(b.onclick) === w.Function.prototype", "true"),
            // Первое чтение — из главного окна: функция realm кадра.
            (
                "const c = w.document.createElement('i'); c.setAttribute('onclick', 'return mark'); \
                 [Object.getPrototypeOf(c.onclick) === w.Function.prototype, c.onclick()].join()",
                "true,inner",
            ),
        ],
    );
}

#[test]
fn handler_position_comes_from_window_document_parser() {
    // Blink `ScriptController::EventHandlerPosition`: разборщик фрагмента позиции не даёт,
    // без активного разборщика документа окна — строка 0.
    let mut p = at("<!DOCTYPE html><body>", "https://a.test/page");
    check(
        &mut p,
        &[
            (
                "globalThis.se = []; addEventListener('error', e => se.push(e.lineno)); \
                 const d = document.createElement('div'); d.innerHTML = '\\n\\n<b onclick=\"}\"></b>'; \
                 String(d.firstElementChild.onclick) + ':' + se.join()",
                "null:1",
            ),
        ],
    );
}
