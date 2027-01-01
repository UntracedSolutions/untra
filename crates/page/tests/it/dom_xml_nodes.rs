//! `CDATASection`, `ProcessingInstruction`, конструктор `Document` и `createNSResolver`:
//! ожидания — по алгоритмам Blink (`document.cc`, `text.cc`, `range.cc`, `markup_accumulator.cc`).
#![forbid(unsafe_code)]

use untra_page::Page;

fn page() -> Page {
    Page::load(b"<!DOCTYPE html><body><p id=p></p></body>")
}

fn ev(p: &mut Page, js: &str) -> String {
    p.evaluate(js).expect("evaluate")
}

#[test]
fn document_constructor_creates_plain_xml_document() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "var d = new Document(); [Object.prototype.toString.call(d), d.contentType, d.URL, \
             d.childNodes.length, d.createElement('aB').localName, String(d.createElement('x').namespaceURI), \
             d instanceof XMLDocument, String(d.defaultView)].join('|')"
        ),
        "[object Document]|application/xml|about:blank|0|aB|null|false|null"
    );
}

#[test]
fn cdata_section_creation_and_errors() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "var x = new Document(); var c = x.createCDATASection('a<b'); \
             [Object.prototype.toString.call(c), c.nodeType, c.nodeName, c.data, c.nodeValue, c.length, \
             c instanceof Text, c.ownerDocument === x].join('|')"
        ),
        "[object CDATASection]|4|#cdata-section|a<b|a<b|3|true|true"
    );
    assert_eq!(
        ev(
            &mut p,
            "var r = []; try { document.createCDATASection('x') } catch (e) { r.push(e.name, e.message) } \
             try { new Document().createCDATASection('a]]>b') } catch (e) { r.push(e.name, e.message) } r.join('|')"
        ),
        "NotSupportedError|Failed to execute 'createCDATASection' on 'Document': This operation is not supported for HTML documents.|\
         InvalidCharacterError|Failed to execute 'createCDATASection' on 'Document': String cannot contain ']]>' since that is the end delimiter of a CData section."
    );
}

#[test]
fn processing_instruction_creation_and_errors() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "var pi = document.createProcessingInstruction('xml-stylesheet', 'href=\"a\"'); \
             [Object.prototype.toString.call(pi), pi.nodeType, pi.nodeName, pi.target, pi.data, pi.length, \
             pi instanceof CharacterData, document.createProcessingInstruction('a:b\\u00b7c', '').target].join('|')"
        ),
        "[object ProcessingInstruction]|7|xml-stylesheet|xml-stylesheet|href=\"a\"|8|true|a:b\u{b7}c"
    );
    assert_eq!(
        ev(
            &mut p,
            "var r = []; for (const [t, d] of [['1a', ''], ['', ''], ['a b', ''], ['\\u00b7a', ''], ['x', 'a?>b']]) \
             { try { document.createProcessingInstruction(t, d); r.push('ok') } catch (e) { r.push(e.name + ':' + e.message) } } r.join('\\n')"
        ),
        "InvalidCharacterError:Failed to execute 'createProcessingInstruction' on 'Document': The target provided ('1a') is not a valid name.\n\
         InvalidCharacterError:Failed to execute 'createProcessingInstruction' on 'Document': The target provided ('') is not a valid name.\n\
         InvalidCharacterError:Failed to execute 'createProcessingInstruction' on 'Document': The target provided ('a b') is not a valid name.\n\
         InvalidCharacterError:Failed to execute 'createProcessingInstruction' on 'Document': The target provided ('\u{b7}a') is not a valid name.\n\
         InvalidCharacterError:Failed to execute 'createProcessingInstruction' on 'Document': The data provided ('a?>b') contains '?>'."
    );
}

#[test]
fn clone_equality_and_tree_rules() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "var x = new Document(); var c = x.createCDATASection('d'); var pi = x.createProcessingInstruction('t', 'd'); \
             var k = c.cloneNode(), q = pi.cloneNode(); \
             [k.nodeType, q.target, c.isEqualNode(k), pi.isEqualNode(q), \
             pi.isEqualNode(x.createProcessingInstruction('u', 'd')), c.isEqualNode(x.createTextNode('d'))].join('|')"
        ),
        "4|t|true|true|false|false"
    );
    // Документу нельзя вставить CDATA как ребёнка (как и `Text`), PI — можно.
    assert_eq!(
        ev(
            &mut p,
            "var x = new Document(); var r = []; \
             try { x.appendChild(x.createCDATASection('a')) } catch (e) { r.push(e.name) } \
             x.appendChild(x.createProcessingInstruction('t', 'd')); r.push(x.firstChild.nodeType); r.join('|')"
        ),
        "HierarchyRequestError|7"
    );
}

/// `normalize` сливает и удаляет только исключительно `Text`: пустой CDATA остаётся.
#[test]
fn split_text_and_normalize_keep_cdata_separate() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "var x = new Document(); var e = x.createElement('e'); \
             e.append(x.createTextNode('a'), x.createCDATASection('b'), x.createTextNode('c'), x.createTextNode('d')); \
             var tail = e.childNodes[1].splitText(0); \
             var before = [tail.nodeType, e.childNodes.length].join(','); \
             e.normalize(); \
             [before, [...e.childNodes].map(n => n.nodeType + ':' + n.data).join(','), e.textContent, \
             e.childNodes[1].wholeText].join('|')"
        ),
        "4,5|3:a,4:,4:b,3:cd|abcd|abcd"
    );
}

#[test]
fn range_insert_node_into_processing_instruction_is_rejected() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "var pi = document.createProcessingInstruction('t', 'data'); document.body.appendChild(pi); \
             var r = document.createRange(); r.setStart(pi, 1); \
             try { r.insertNode(document.createTextNode('x')) } catch (e) { e.name + ':' + e.message }"
        ),
        "HierarchyRequestError:Failed to execute 'insertNode' on 'Range': Nodes of type '#text' may not be inserted inside nodes of type 't'."
    );
}

#[test]
fn serialization_in_html_and_xml() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "var p = document.getElementById('p'); p.append(document.createProcessingInstruction('t', 'a b')); \
             var x = new Document(); var e = x.createElement('e'); \
             e.append(x.createCDATASection('<&>'), x.createProcessingInstruction('t', 'd')); \
             var h = document.createElement('div'); h.append(x.createCDATASection('<&>')); \
             [p.innerHTML, new XMLSerializer().serializeToString(e), h.innerHTML].join('|')"
        ),
        "<?t a b?>|<e><![CDATA[<&>]]><?t d?></e>|&lt;&amp;&gt;"
    );
}

#[test]
fn create_ns_resolver_returns_its_argument() {
    let mut p = page();
    assert_eq!(
        ev(&mut p, "[document.createNSResolver(document.body) === document.body, typeof document.createNSResolver].join('|')"),
        "true|function"
    );
}

#[test]
fn range_insert_node_checks_pi_before_start_equals_node() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "var pi = document.createProcessingInstruction('t', 'data'); document.body.appendChild(pi); \
             var r = document.createRange(); r.setStart(pi, 0); \
             try { r.insertNode(pi) } catch (e) { e.name + ':' + e.message }"
        ),
        "HierarchyRequestError:Failed to execute 'insertNode' on 'Range': Nodes of type 't' may not be inserted inside nodes of type 't'."
    );
}

#[test]
fn parser_appends_text_to_cdata_section_left_by_script() {
    let mut p = Page::load(
        b"<!DOCTYPE html><body><script>\
          document.body.appendChild(document.adoptNode(new Document().createCDATASection('c')))\
          </script>tail",
    );
    assert_eq!(
        ev(
            &mut p,
            "[...document.body.childNodes].map(n => n.nodeType + ':' + n.data).slice(1).join('|')"
        ),
        "4:ctail"
    );
}
