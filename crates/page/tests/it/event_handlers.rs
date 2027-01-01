#![forbid(unsafe_code)]
//! Обработчики событий (`on…`, HTML «event handler IDL attributes») и простые
//! атрибуты `Window`: поведение, а не только тип значения.

use untra_page::Page;

fn page() -> Page {
    Page::load(b"<!DOCTYPE html><body>")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Пары «выражение → результат» на одной странице.
fn check(p: &mut Page, cases: &[(&str, &str)]) {
    for (src, want) in cases {
        assert_eq!(ev(p, src), *want, "{src}");
    }
}

#[test]
fn order_of_handler_and_listeners() {
    let mut p = page();
    check(
        &mut p,
        &[
            // Слушатель обработчика встаёт на место первой установки.
            (
                "globalThis.log = []; globalThis.e = document.createElement('i'); \
              e.addEventListener('click', () => log.push('a')); \
              e.onclick = () => log.push('h1'); \
              e.addEventListener('click', () => log.push('b')); \
              e.dispatchEvent(new Event('click')); log.join()",
                "a,h1,b",
            ),
            (
                "log = []; e.addEventListener('click', () => log.push('c')); \
              e.dispatchEvent(new Event('click')); log.join()",
                "a,h1,b,c",
            ),
            // Замена значения порядок не меняет.
            (
                "log = []; e.onclick = () => log.push('h2'); \
              e.dispatchEvent(new Event('click')); log.join()",
                "a,h2,b,c",
            ),
            // `null` снимает слушателя; новая установка — в конец.
            (
                "log = []; e.onclick = null; e.dispatchEvent(new Event('click')); \
              String(e.onclick) + ':' + log.join()",
                "null:a,b,c",
            ),
            (
                "log = []; e.onclick = () => log.push('h3'); \
              e.dispatchEvent(new Event('click')); log.join()",
                "a,b,c,h3",
            ),
            // Не объект снимает так же, как `null`.
            (
                "log = []; e.onclick = 0; e.dispatchEvent(new Event('click')); log.join()",
                "a,b,c",
            ),
        ],
    );
}

#[test]
fn handler_values_and_invocation() {
    let mut p = page();
    check(
        &mut p,
        &[
            (
                "globalThis.e = document.createElement('i'); String(e.onclick)",
                "null",
            ),
            // Не объект — null; объект хранится как есть.
            ("e.onclick = 5; String(e.onclick)", "null"),
            ("e.onclick = 'alert(1)'; String(e.onclick)", "null"),
            // Невызываемый объект хранится и не вызывается.
            (
                "globalThis.o = { handleEvent() { throw new Error('нельзя') } }; \
              e.onclick = o; e.onclick === o",
                "true",
            ),
            ("e.dispatchEvent(new Event('click'))", "true"),
            // `this` — цель, аргумент — событие; исключение не прерывает рассылку.
            (
                "globalThis.got = []; globalThis.x = new Event('click'); \
              e.onclick = function (a) { got.push(this === e, a === x, arguments.length); throw new Error('h'); }; \
              e.addEventListener('click', () => got.push('next')); \
              e.dispatchEvent(x); got.join()",
                "true,true,1,next",
            ),
            // Имя события — без `on`; другие типы обработчик не вызывают.
            (
                "got = []; e.dispatchEvent(new Event('onclick')); e.dispatchEvent(new Event('Click')); got.join()",
                "",
            ),
            // Обработчики разных целей и имён независимы.
            (
                "String(document.createElement('b').onclick) + String(e.onkeydown)",
                "nullnull",
            ),
        ],
    );
}

#[test]
fn window_document_element_handlers() {
    let mut p = page();
    check(
        &mut p,
        &[
            (
                "globalThis.log = []; window.onload = function (ev) { log.push(this === window, ev.type) }; \
              window.dispatchEvent(new Event('load')); log.join()",
                "true,load",
            ),
            ("onload === window.onload && typeof onload", "function"),
            (
                "log = []; document.onclick = function () { log.push(this === document) }; \
              document.dispatchEvent(new Event('click')); log.join()",
                "true",
            ),
            (
                "log = []; const p = document.body.appendChild(document.createElement('p')); \
              p.onfocus = () => log.push('f'); p.dispatchEvent(new Event('focus')); \
              document.dispatchEvent(new Event('focus')); log.join()",
                "f",
            ),
            // `body.onfocus` — обработчик окна (HTML «Window-reflecting body element event
            // handler set», Chrome 157: `f|true`).
            (
                "log = []; document.body.onfocus = () => log.push('f'); \
              document.body.dispatchEvent(new Event('focus')); document.dispatchEvent(new Event('focus')); \
              window.dispatchEvent(new Event('focus')); log.join() + '|' + (window.onfocus === document.body.onfocus)",
                "f|true",
            ),
            // Свой обработчик `Window` (не из миксина) и `Document`.
            (
                "String(window.onpagereveal) + String(document.onreadystatechange)",
                "nullnull",
            ),
            // Получатель проверяется.
            (
                "try { Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'onclick').get.call(document) } \
              catch (e) { e.constructor.name + ':' + e.message }",
                "TypeError:Illegal invocation",
            ),
            // `[LegacyLenientThis]`: чужой получатель — `undefined`, не ошибка.
            (
                "(d => String(d.get.call({})) + String(d.get.call(document.body)) \
                 + String(d.set.call(window, () => 0)))\
                 (Object.getOwnPropertyDescriptor(Document.prototype, 'onreadystatechange'))",
                "undefinedundefinedundefined",
            ),
            ("String(document.onreadystatechange)", "null"),
            (
                "(f => (document.body.onmouseenter = f, document.body.onmouseenter === f))(() => 0)",
                "true",
            ),
        ],
    );
}

#[test]
fn window_attributes() {
    let mut p = page();
    check(
        &mut p,
        &[
            (
                "[window, self, frames, parent, top].every(w => w === globalThis)",
                "true",
            ),
            ("[length, closed, frameElement].join()", "0,false,"),
            ("String(frameElement)", "null"),
            ("JSON.stringify([name, status])", "[\"\",\"\"]"),
            (
                "name = 42; status = 'ok'; JSON.stringify([name, window.name, status])",
                "[\"42\",\"42\",\"ok\"]",
            ),
        ],
    );
}

#[test]
fn replaceable_window_attributes() {
    let mut p = page();
    check(
        &mut p,
        &[
            // WebIDL §3.7.6: сеттер `[Replaceable]` — собственное свойство данных.
            ("window.self = 1; window.self === 1", "true"),
            (
                "JSON.stringify(Object.getOwnPropertyDescriptor(window, 'self'))",
                "{\"value\":1,\"writable\":true,\"enumerable\":true,\"configurable\":true}",
            ),
            // Член `[Global]` — на самом объекте: после `delete` свойства нет.
            (
                "delete window.self; String(Object.getOwnPropertyDescriptor(window, 'self'))",
                "undefined",
            ),
            ("length = 'x'; length", "x"),
            (
                "parent = null; String(parent) + (top === window)",
                "nulltrue",
            ),
            // `top` — `[LegacyUnforgeable]` без `[Replaceable]`: присваивание не действует.
            ("top = 1; top === window", "true"),
        ],
    );
}
