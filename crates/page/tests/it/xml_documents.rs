#![forbid(unsafe_code)]
//! Документы с типом XML (Blink `DocumentInit::ComputeDocumentType`, `XMLDocumentParser`):
//! навигация верхнего уровня и кадра строит `XMLDocument` своего вида и разбирает ответ
//! разборщиком XML (`untra_dom::parse_xml_document`); кодировка — BOM, `charset`, объявление
//! XML, иначе UTF-8; ошибка разбора — блок `parsererror`; затем «the end». Скрипты XHTML и
//! SVG (`untra_dom::XmlParser`, Blink `XMLParserScriptRunner`): блокирующий внешний — разбор
//! продолжается сразу после исполнения, `defer` — как блокирующий, модуль без `async` — нет.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Url};

/// Загрузчик в памяти: URL → (тип, тело); нет маршрута — 404.
struct Mem(HashMap<String, (String, Vec<u8>)>);

impl ResourceLoader for Mem {
    fn start(&self, request: Request, reply: Reply) {
        let (status, ct, body) = match self.0.get(request.url.as_str()) {
            Some((ct, b)) => (200, ct.clone(), b.clone()),
            None => (404, "text/html".into(), Vec::new()),
        };
        reply.send(Ok(Response {
            nav: None,
            status,
            status_text: String::new(),
            headers: vec![("content-type".into(), ct)],
            body,
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

const URL: &str = "https://a.test/doc";

fn opts(routes: &[(&str, &str, &[u8])]) -> LoadOptions {
    let base = Url::parse(URL).unwrap();
    let map = routes
        .iter()
        .map(|(u, ct, b)| (base.join(u).unwrap().to_string(), (ct.to_string(), b.to_vec())))
        .collect();
    LoadOptions { virtual_time: true, loader: Some(Arc::new(Mem(map))), ..LoadOptions::DEFAULT }
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

/// Навигация верхнего уровня к документу с типом `ct`.
fn open(ct: &str, body: &[u8]) -> Page {
    let mut p = Page::load_url(Url::parse(URL).unwrap(), opts(&[(URL, ct, body)])).expect("загрузка");
    idle(&mut p);
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn xml_types_build_xml_documents() {
    let body = b"<?xml version='1.0'?><root a='1'><child>t</child><!--c--><?pi d?></root>";
    for ct in ["text/xml", "application/xml", "application/rss+xml"] {
        let mut p = open(ct, body);
        assert_eq!(p.content_type(), ct);
        assert_eq!(
            ev(
                &mut p,
                "[document instanceof XMLDocument, document.contentType, document.documentElement.nodeName, \
                  document.documentElement.namespaceURI, document.documentElement.getAttribute('a'), \
                  document.documentElement.childNodes.length, document.characterSet, document.readyState, \
                  document.body, document.URL].join()"
            ),
            format!("true,{ct},root,,1,3,UTF-8,complete,,{URL}")
        );
    }
}

/// XHTML — разбор XML: имена элементов без перевода в верхний регистр, пространство имён
/// из разметки, `title` из элемента XHTML.
#[test]
fn xhtml_is_parsed_as_xml() {
    let mut p = open(
        "application/xhtml+xml",
        b"<?xml version='1.0'?><html xmlns='http://www.w3.org/1999/xhtml'><head><title>x</title></head><body><p>a<br/>b</p></body></html>",
    );
    assert_eq!(
        ev(
            &mut p,
            "[document instanceof XMLDocument, document.contentType, document.documentElement.tagName, \
              document.title, document.body.firstChild.tagName, document.body.firstChild.childNodes.length, \
              document.documentElement.namespaceURI].join()"
        ),
        "true,application/xhtml+xml,html,x,p,3,http://www.w3.org/1999/xhtml"
    );
    // Разметка HTML без пространства имён XHTML — не HTML-элементы.
    drop(p);
    let mut p = open("application/xhtml+xml", b"<html><body/></html>");
    assert_eq!(ev(&mut p, "[document.documentElement.namespaceURI, document.body].join()"), ",");
}

/// `attr()` у HTML-элемента документа XML: регистр имени значим (Blink `LowercaseIfNecessary`
/// требует `HTMLDocument`).
#[test]
fn attr_in_xhtml_keeps_case() {
    let body = b"<html xmlns='http://www.w3.org/1999/xhtml'><head><style>p{--u:attr(DATA-A);--l:attr(data-a);--m:attr(Data-A)}</style></head>\
          <body><p data-a='1' DATA-A='2'/></body></html>";
    // Вычисленный стиль есть только у страницы с профилем.
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
    let opts = LoadOptions { profile: Some(Arc::new(profile)), ..opts(&[(URL, "application/xhtml+xml", body)]) };
    let mut p = Page::load_url(Url::parse(URL).unwrap(), opts).expect("загрузка");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "['--u', '--l', '--m'].map(n => getComputedStyle(document.querySelector('p')).getPropertyValue(n)).join(' ')"),
        r#""2" "1" ''"#
    );
}

#[test]
fn svg_document() {
    let mut p = open("image/svg+xml", b"<svg xmlns='http://www.w3.org/2000/svg' width='10'><rect id='r'/></svg>");
    assert_eq!(
        ev(
            &mut p,
            "[document instanceof XMLDocument, document.contentType, document.documentElement.localName, \
              document.documentElement.namespaceURI, document.getElementById('r').localName].join()"
        ),
        "true,image/svg+xml,svg,http://www.w3.org/2000/svg,rect"
    );
}

/// Ошибка разбора: построенное остаётся, в начало корня — блок `parsererror`.
#[test]
fn parse_error_inserts_parsererror() {
    let mut p = open("text/xml", b"<root><a>t</b></root>");
    assert_eq!(
        ev(
            &mut p,
            "const e = document.documentElement; \
             [e.nodeName, e.firstChild.localName, e.firstChild.namespaceURI, e.lastChild.nodeName, \
              document.getElementsByTagName('parsererror').length].join()"
        ),
        "root,parsererror,http://www.w3.org/1999/xhtml,a,1"
    );
}

/// Кодировка: объявление XML, `charset` ответа важнее объявления, без них — UTF-8.
#[test]
fn xml_encoding() {
    let mut p = open("text/xml", b"<?xml version='1.0' encoding='windows-1251'?><r>\xCF\xF0</r>");
    assert_eq!((p.character_set(), ev(&mut p, "document.characterSet + document.documentElement.textContent")), ("windows-1251", "windows-1251Пр".into()));
    drop(p);
    let mut p = open("text/xml; charset=koi8-r", b"<?xml version='1.0' encoding='windows-1251'?><r>\xF0\xD2</r>");
    assert_eq!(ev(&mut p, "document.characterSet + document.documentElement.textContent"), "KOI8-RПр");
    drop(p);
    let mut p = open("application/xml", "<r>Пр</r>".as_bytes());
    assert_eq!(ev(&mut p, "document.characterSet + document.documentElement.textContent"), "UTF-8Пр");
}

/// Кадр с XML-документом: `XMLDocument` в realm кадра, затем `load` владельца и родителя.
#[test]
fn frame_loads_xml_document() {
    let html = "<!DOCTYPE html><body><script>globalThis.log = []; addEventListener('load', () => log.push('top'));</script>\
                <iframe id=f src='x.xml'></iframe>\
                <script>const f = document.getElementById('f'); f.onload = () => log.push('owner');</script>";
    let mut o = opts(&[("x.xml", "text/xml", b"<doc><item n='1'/><item n='2'/></doc>")]);
    o.url = Some(Url::parse(URL).unwrap());
    let mut p = Page::load_with(html.as_bytes(), o).expect("загрузка");
    idle(&mut p);
    assert_eq!(
        ev(
            &mut p,
            "const d = f.contentDocument; \
             [log.join(' '), d instanceof f.contentWindow.XMLDocument, d instanceof XMLDocument, d.contentType, \
              d.documentElement.nodeName, d.getElementsByTagName('item').length, d.readyState, \
              f.contentWindow.location.href].join()"
        ),
        "owner top,true,false,text/xml,doc,2,complete,https://a.test/x.xml"
    );
}

const XHTML: &str = "application/xhtml+xml";

/// Журнал `log` страницы.
fn log(p: &mut Page) -> String {
    ev(p, "log.join(' ')")
}

/// Inline и внешний блокирующий: скрипт видит разобранное до себя; после внешнего разбор
/// продолжается сразу (таймер 0 мс из него — позже следующего inline, у HTML — раньше);
/// `document.write` у XML-документа — `InvalidStateError`.
#[test]
fn xhtml_inline_and_blocking_external() {
    let doc = b"<html xmlns='http://www.w3.org/1999/xhtml'><head><script>\
        globalThis.log = ['i1:' + document.getElementsByTagName('p').length + ':' + document.readyState];\
        addEventListener('DOMContentLoaded', () => log.push('dcl'));\
        </script></head><body><p/><script src='e.js'/><p/>\
        <script>log.push('i2:' + document.getElementsByTagName('p').length);\
        try { document.write('x') } catch (e) { log.push('w:' + e.name) }</script><p/></body></html>";
    let js = b"log.push('e:' + document.getElementsByTagName('p').length + ':' + document.readyState);\
        setTimeout(() => log.push('t0'), 0); Promise.resolve().then(() => log.push('m'));";
    let mut p = Page::load_url(Url::parse(URL).unwrap(), opts(&[(URL, XHTML, doc), ("e.js", "text/javascript", js)]))
        .expect("загрузка");
    idle(&mut p);
    assert_eq!(log(&mut p), "i1:0:loading e:1:loading m i2:2 w:InvalidStateError dcl t0");
    assert_eq!(ev(&mut p, "[document.getElementsByTagName('p').length, document.readyState].join()"), "3,complete");
}

/// `defer` у разбора XML — как блокирующий: исполняется до следующего скрипта, во время
/// разбора.
#[test]
fn xhtml_defer_blocks_parser() {
    let doc = b"<html xmlns='http://www.w3.org/1999/xhtml'><body><script>globalThis.log = []</script>\
        <script src='d.js' defer='defer'/><p/><script>log.push('after:' + document.getElementsByTagName('p').length)</script>\
        </body></html>";
    let js = b"log.push('d:' + document.readyState + ':' + document.getElementsByTagName('p').length)";
    let mut p = Page::load_url(Url::parse(URL).unwrap(), opts(&[(URL, XHTML, doc), ("d.js", "text/javascript", js)]))
        .expect("загрузка");
    idle(&mut p);
    assert_eq!(log(&mut p), "d:loading:0 after:1");
}

/// Модуль без `async` не исполняется (Blink: модулей у разбора XML нет); перед каждым
/// скриптом — контрольная точка микрозадач (записи `MutationObserver` о вставленном
/// разборщиком доставлены до следующего скрипта).
#[test]
fn xhtml_module_and_microtask_checkpoint() {
    let doc = b"<html xmlns='http://www.w3.org/1999/xhtml'><body><script>globalThis.log = [];\
        new MutationObserver(() => log.push('mo')).observe(document.body, { childList: true });</script>\
        <p/><script type='module'>log.push('mod')</script><script type='module' src='m.js'/>\
        <script>log.push('s')</script></body></html>";
    let mut p = Page::load_url(
        Url::parse(URL).unwrap(),
        opts(&[(URL, XHTML, doc), ("m.js", "text/javascript", b"log.push('mjs')")]),
    )
    .expect("загрузка");
    idle(&mut p);
    assert_eq!(log(&mut p), "mo mo mo s");
}

/// SVG `script`: inline, внешний по `href` и `xlink:href` (блокирующие, по порядку),
/// `async` — по доставке, после конца разбора; `load` окна — после него.
#[test]
fn svg_scripts() {
    let doc = b"<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink'>\
        <script>globalThis.log = ['inline']; addEventListener('load', () => log.push('load'))</script>\
        <script href='a.js'/><script xlink:href='b.js'/><script href='c.js' async=''/><rect id='r'/>\
        <script>log.push('end:' + !!document.getElementById('r'))</script></svg>";
    let mut p = Page::load_url(
        Url::parse(URL).unwrap(),
        opts(&[
            (URL, "image/svg+xml", doc),
            ("a.js", "text/javascript", b"log.push('a:' + document.querySelectorAll('script').length)"),
            ("b.js", "text/javascript", b"log.push('b')"),
            ("c.js", "text/javascript", b"log.push('c:' + document.readyState)"),
        ]),
    )
    .expect("загрузка");
    idle(&mut p);
    assert_eq!(log(&mut p), "inline a:2 b end:true c:interactive load");
}
