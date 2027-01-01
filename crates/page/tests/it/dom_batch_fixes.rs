#![forbid(unsafe_code)]
//! Правки аудитов 19 и 30: `template.content` в XHTML, удаление в `Range` при узлах, уведённых
//! обработчиком (Blink `ProcessAncestorsAndTheirSiblings`).

use untra_page::Page;

fn ev(src: &str) -> String {
    let mut p = Page::load(b"<!DOCTYPE html><body></body>");
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Blink `EnsureTemplateDocument`: у не-HTML документа — простой `Document`, не `XMLDocument`.
#[test]
fn template_document_of_xhtml_is_plain_document() {
    assert_eq!(
        ev("const d = document.implementation.createDocument('http://www.w3.org/1999/xhtml', 'html'); \
            const t = d.createElementNS('http://www.w3.org/1999/xhtml', 'template'); \
            [Object.prototype.toString.call(d), Object.prototype.toString.call(t.content.ownerDocument)].join()"),
        "[object XMLDocument],[object Document]"
    );
    assert_eq!(
        ev("Object.prototype.toString.call(document.createElement('template').content.ownerDocument)"),
        "[object HTMLDocument]"
    );
}

/// Сосед предка начала, уведённый обработчиком (`pagehide` удаляемого кадра) предыдущего соседа,
/// пропускается молча.
#[test]
fn delete_contents_skips_siblings_removed_by_handler() {
    let r = ev(
        "document.body.innerHTML = '<p id=p><span id=a><span id=a2>start</span><iframe id=g></iframe><i id=c>c</i><u id=u>u</u></span><b id=d>end</b></p>'; \
         const $ = id => document.getElementById(id); let fired = 0; \
         $('g').contentWindow.addEventListener('pagehide', () => { fired++; $('c').remove(); }); \
         const r = document.createRange(); r.setStart($('a2').firstChild, 2); r.setEnd($('d').firstChild, 1); \
         let err = 'ok'; try { r.deleteContents(); } catch (e) { err = e.name; } \
         [err, fired, $('p').innerHTML].join('|')",
    );
    assert!(r.starts_with("ok|1|"), "{r}");
    assert!(!r.contains("<i") && !r.contains("<u") && !r.contains("<iframe"), "{r}");
}

/// Blink `Range::isPointInRange`: смещение больше длины узла — `IndexSizeError`, а не `false`.
#[test]
fn is_point_in_range_throws_on_big_offset() {
    let r = ev(
        "document.body.innerHTML = 'abc'; const r = document.createRange(); r.selectNodeContents(document.body); \
         const t = document.body.firstChild; let e1 = 'none', e2 = 'none'; \
         try { r.isPointInRange(t, 4); } catch (e) { e1 = e.name; } \
         try { r.comparePoint(t, 4); } catch (e) { e2 = e.name; } \
         [e1, e2, r.isPointInRange(t, 3)].join()",
    );
    assert_eq!(r, "IndexSizeError,IndexSizeError,true");
}

/// Blink `DOMParser::parseFromString`: URL документа окна, `text/html`.
#[test]
fn dom_parser_document_gets_window_url() {
    let opts = untra_page::LoadOptions {
        url: Some(untra_page::Url::parse("https://a.test/dir/page.html").expect("URL теста")),
        ..untra_page::LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    let r = p
        .evaluate(
            "{ const d = new DOMParser().parseFromString('<p>x', 'text/html'); \
             [d.URL, d.documentURI, d.baseURI, d.body.baseURI, d.contentType, d.domain].join() }",
        )
        .expect("evaluate");
    let u = "https://a.test/dir/page.html";
    assert_eq!(r, format!("{u},{u},{u},{u},text/html,a.test"));
}

/// `baseURI` документа `DOMParser` учитывает `<base href>` разобранной разметки, иначе URL окна.
#[test]
fn dom_parser_base_uri_honors_base_element() {
    let opts = untra_page::LoadOptions {
        url: Some(untra_page::Url::parse("https://a.test/dir/page.html").expect("URL теста")),
        ..untra_page::LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    let r = p
        .evaluate(
            "{ const d = new DOMParser().parseFromString('<base href=\"/x/\"><p>x', 'text/html'); \
             [d.URL, d.baseURI, d.body.baseURI].join() }",
        )
        .expect("evaluate");
    assert_eq!(r, "https://a.test/dir/page.html,https://a.test/x/,https://a.test/x/");
}

/// Blink `ProcessContents`: исключение при обработке левой части (узел, уведённый обработчиком
/// удаления кадра) возвращает управление до схлопывания диапазона и до средних узлов.
#[test]
fn delete_contents_stops_before_collapse_and_middle_on_exception() {
    let r = ev(
        "document.body.innerHTML = '<div id=r><p id=a><iframe id=x></iframe><i id=y></i></p><p id=m></p><p id=b>t</p></div>'; \
         const $ = id => document.getElementById(id); \
         $('x').contentWindow.addEventListener('pagehide', () => document.body.appendChild($('y'))); \
         const r = document.createRange(); r.setStart($('a'), 0); r.setEnd($('b'), 1); \
         let err = 'ok'; try { r.deleteContents(); } catch (e) { err = e.name; } \
         [err, !!$('m'), r.startContainer === $('a'), r.endContainer === $('b'), r.endOffset].join()",
    );
    assert_eq!(r, "NotFoundError,true,true,true,0");
}

/// Blink `ProcessContents`: позиция схлопывания считается после обработки краёв — узел, вставленный
/// обработчиком под общим предком, сдвигает индекс частично выбранного узла.
#[test]
fn collapse_point_is_computed_after_edges() {
    for method in ["deleteContents", "extractContents"] {
        let r = ev(
            &format!(
                "document.body.innerHTML = '<div id=r><p id=a>st<iframe id=x></iframe>ar</p><p id=m></p><p id=b>end</p></div>'; \
                 const $ = id => document.getElementById(id); \
                 let fired = 0; \
                 $('x').contentWindow.addEventListener('pagehide', () => {{ fired++; $('r').insertBefore(document.createElement('hr'), $('r').firstChild); }}); \
                 const g = document.createRange(); g.setStart($('a').firstChild, 1); g.setEnd($('b').firstChild, 1); \
                 g.{method}(); \
                 [fired, g.collapsed, g.startContainer === $('r'), g.startOffset, $('r').innerHTML].join('|')"
            ),
        );
        assert_eq!(r, "1|true|true|2|<hr><p id=\"a\">s</p><p id=\"b\">nd</p>", "{method}: {r}");
    }
}
