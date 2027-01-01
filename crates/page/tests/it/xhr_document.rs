#![forbid(unsafe_code)]
//! `responseXML`, `responseType = "document"`, `overrideMimeType` и порядок
//! `getAllResponseHeaders` (Blink xml_http_request.cc: `InitResponseDocument`, `responseXML`,
//! `overrideMimeType`, `FinalResponseMIMETypeInternal`, `FinalResponseCharset`).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

struct Loader;

impl ResourceLoader for Loader {
    fn start(&self, request: Request, reply: Reply) {
        let (headers, body): (Vec<(&str, &str)>, Vec<u8>) = match request.url.path() {
            "/xml" => (vec![("Content-Type", "application/xml")], b"<a><b>t</b></a>".to_vec()),
            "/bad" => (vec![("Content-Type", "text/xml")], b"<a><b></a>".to_vec()),
            "/html" => (vec![("Content-Type", "text/html")], b"<!doctype html><title>T</title><p id=x>h".to_vec()),
            "/plain" => (vec![("Content-Type", "text/plain")], b"<a/>".to_vec()),
            "/svg" => (vec![("Content-Type", "image/svg+xml")], b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec()),
            "/cp1252" => (vec![("Content-Type", "text/plain;charset=windows-1252")], vec![0xC2, 0xF0]),
            "/headers" => (vec![("__custom", "token"), ("foo-test", "1"), ("Also-Here", "Mr. PB")], Vec::new()),
            "/echo" => {
                let ct = request.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("content-type"));
                (vec![("Content-Type", "text/plain")], ct.map(|(_, v)| v.as_bytes().to_vec()).unwrap_or_default())
            }
            _ => (vec![("Content-Type", "text/plain")], Vec::new()),
        };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: "OK".into(),
            headers: headers
                .into_iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .chain([("Content-Length".to_string(), body.len().to_string())])
                .collect(),
            body,
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

/// Запрос `path` с подготовкой `setup` (после `open`); итог — `read` в `onload`, в JSON.
fn get(path: &str, setup: &str, read: &str) -> String {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/p.html").unwrap()),
        loader: Some(Arc::new(Loader)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    let run = |p: &mut Page| p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    run(&mut p);
    p.evaluate(&format!(
        "globalThis.r = 'pending'; const x = new XMLHttpRequest(); x.open('GET', '{path}'); {setup}; \
         x.onload = () => {{ try {{ globalThis.r = JSON.stringify({read}); }} catch (e) {{ globalThis.r = e.name; }} }}; \
         x.send(); 0"
    ))
    .expect("запрос");
    run(&mut p);
    p.evaluate("globalThis.r").expect("итог")
}

/// `Content-Type` запроса `POST /echo` с заголовком автора `ct` (пусто — без него) и телом `body`.
fn sent_type(ct: &str, body: &str) -> String {
    let header = if ct.is_empty() { String::new() } else { format!("x.setRequestHeader('Content-Type', '{ct}')") };
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/p.html").unwrap()),
        loader: Some(Arc::new(Loader)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    let run = |p: &mut Page| p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    run(&mut p);
    p.evaluate(&format!(
        "globalThis.r = 'pending'; const x = new XMLHttpRequest(); x.open('POST', '/echo'); {header}; \
         x.onload = () => {{ globalThis.r = x.responseText; }}; x.send({body}); 0"
    ))
    .expect("запрос");
    run(&mut p);
    p.evaluate("globalThis.r").expect("итог")
}

#[test]
fn author_charset_replaced_with_utf8() {
    assert_eq!(sent_type("text/plain;charset=latin1", "'t'"), "text/plain;charset=UTF-8");
    // Как Chrome 157: уже записанный `utf-8` тоже переписывается, регистр — `UTF-8`.
    assert_eq!(sent_type("text/plain;charset=utf-8", "'t'"), "text/plain;charset=UTF-8");
    assert_eq!(sent_type("text/x-thepiano;charset= waddup", "'t'"), "text/x-thepiano;charset= UTF-8");
    assert_eq!(
        sent_type("text/plain;charset=utf-8;charset=waddup", "'t'"),
        "text/plain;charset=UTF-8;charset=UTF-8"
    );
    assert_eq!(sent_type("", "'t'"), "text/plain;charset=UTF-8");
}

#[test]
fn author_charset_replaced_for_url_search_params() {
    assert_eq!(
        sent_type("application/x-www-form-urlencoded;charset=ascii", "new URLSearchParams('a=1')"),
        "application/x-www-form-urlencoded;charset=UTF-8"
    );
    assert_eq!(
        sent_type("", "new URLSearchParams('a=1')"),
        "application/x-www-form-urlencoded;charset=UTF-8"
    );
    // Blob: заголовок автора не трогается.
    assert_eq!(sent_type("text/plain;charset=latin1", "new Blob(['t'])"), "text/plain;charset=latin1");
}

#[test]
fn response_xml_before_done_is_null() {
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    assert_eq!(p.evaluate("String(new XMLHttpRequest().responseXML)").unwrap(), "null");
}

#[test]
fn response_xml_parses_xml() {
    let read = "[x.responseXML.documentElement.localName, x.responseXML.contentType, x.responseXML.URL, \
                x.responseXML === x.responseXML, x.responseXML instanceof XMLDocument]";
    assert_eq!(get("/xml", "", read), r#"["a","application/xml","https://a.test/xml",true,true]"#);
    assert_eq!(get("/svg", "", "x.responseXML.documentElement.localName"), r#""svg""#);
}

#[test]
fn response_xml_null_for_ill_formed_or_non_xml() {
    assert_eq!(get("/bad", "", "x.responseXML"), "null");
    assert_eq!(get("/plain", "", "x.responseXML"), "null");
    // `text/html` — только при `responseType = "document"`.
    assert_eq!(get("/html", "", "x.responseXML"), "null");
}

#[test]
fn response_type_document_html() {
    let read = "[x.response.title, x.response.getElementById('x').textContent, x.response.contentType, \
                x.response === x.responseXML, x.response instanceof HTMLDocument]";
    assert_eq!(get("/html", "x.responseType = 'document'", read), r#"["T","h","text/html",true,true]"#);
}

#[test]
fn response_xml_throws_for_other_types() {
    assert_eq!(get("/xml", "x.responseType = 'json'", "x.responseXML"), r#"InvalidStateError"#);
    assert_eq!(get("/xml", "x.responseType = 'text'", "x.responseXML"), r#"InvalidStateError"#);
}

#[test]
fn override_mime_type_forces_xml_and_charset() {
    assert_eq!(get("/plain", "x.overrideMimeType('text/xml')", "x.responseXML.documentElement.localName"), r#""a""#);
    assert_eq!(get("/cp1252", "x.overrideMimeType('text/plain;charset=UTF-8')", "x.responseText"), r#""��""#);
    // Неизвестная метка тоже перебивает `charset` ответа: UTF-8.
    assert_eq!(get("/cp1252", "x.overrideMimeType('text/plain;charset=342')", "x.responseText"), r#""��""#);
    assert_eq!(get("/cp1252", "x.overrideMimeType('text/xml')", "x.responseText"), r#""Âð""#);
}

#[test]
fn override_mime_type_blob_type() {
    assert_eq!(get("/plain", "x.responseType = 'blob'; x.overrideMimeType('Text/HTML;charset=gbk')", "x.response.type"), r#""text/html""#);
    assert_eq!(get("/plain", "x.responseType = 'blob'; x.overrideMimeType('bogus')", "x.response.type"), r#""application/octet-stream""#);
    // Blink `ParsedContentType::IsValid`: параметр без `=` или пустой — недопустимый тип.
    for bad in ["text/html;charset", "text/html; x=", "text/html;"] {
        let setup = format!("x.responseType = 'blob'; x.overrideMimeType('{bad}')");
        assert_eq!(get("/plain", &setup, "x.response.type"), r#""application/octet-stream""#, "{bad}");
    }
    assert_eq!(get("/headers", "x.responseType = 'blob'", "x.response.type"), r#""text/xml""#);
}

#[test]
fn override_mime_type_throws_when_done() {
    assert_eq!(get("/plain", "", "x.overrideMimeType('text/xml')"), "InvalidStateError");
}

#[test]
fn all_response_headers_sorted_upper() {
    assert_eq!(
        get("/headers", "", "x.getAllResponseHeaders()"),
        r#""also-here: Mr. PB\r\ncontent-length: 0\r\nfoo-test: 1\r\n__custom: token\r\n""#
    );
}
