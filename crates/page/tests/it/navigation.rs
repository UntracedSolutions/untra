#![forbid(unsafe_code)]
//! Навигация через загрузчик в памяти: вид документа по `Content-Type` (HTML,
//! XHTML, `text/plain`, JSON, неподдержанные типы), статус, кодировка документа (BOM,
//! `charset` ответа, `<meta>`, умолчание) и внешних скриптов, срок ожидания ответа.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

/// Ответ маршрута: статус, заголовки, тело.
type Route = (u16, Vec<(String, String)>, Vec<u8>);
/// Маршрут теста: URL, статус, заголовки, тело.
type Spec<'a> = (&'a str, u16, &'a [(&'a str, &'a str)], &'a [u8]);

/// Загрузчик в памяти: URL → (статус, заголовки, тело); нет маршрута — ручка
/// держится без ответа (зависший загрузчик).
#[derive(Default)]
struct Mem {
    routes: HashMap<String, Route>,
    held: Mutex<Vec<Reply>>,
}

impl ResourceLoader for Mem {
    fn start(&self, request: Request, reply: Reply) {
        match self.routes.get(request.url.as_str()).cloned() {
            Some((status, headers, body)) => reply.send(Ok(Response {
                nav: None,
                status,
                headers,
                body,
                url: request.url,
                redirects: vec![],
                status_text: String::new(),
                tainting: Default::default(),
            })),
            None => self.held.lock().unwrap().push(reply),
        }
    }
}

const URL: &str = "https://a.test/doc";

fn loader(routes: &[Spec]) -> Arc<Mem> {
    let routes = routes
        .iter()
        .map(|(u, s, h, b)| {
            let h = h.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
            (u.to_string(), (*s, h, b.to_vec()))
        })
        .collect();
    Arc::new(Mem { routes, held: Mutex::new(Vec::new()) })
}

/// Документ `URL` с типом `ct` (пусто — без заголовка) и телом `body`.
fn open(status: u16, ct: &str, body: &[u8]) -> Result<Page, String> {
    let headers: &[(&str, &str)] = if ct.is_empty() { &[] } else { &[("content-type", ct)] };
    open_with(loader(&[(URL, status, headers, body)]))
}

fn open_with(l: Arc<Mem>) -> Result<Page, String> {
    let opts = LoadOptions { virtual_time: true, loader: Some(l), ..LoadOptions::DEFAULT };
    let mut p = Page::load_url(Url::parse(URL).unwrap(), opts)?;
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    Ok(p)
}

fn eval(p: &mut Page, js: &str) -> String {
    p.evaluate(js).unwrap()
}

/// `text/plain` — разметка Blink `TextDocument` (сверено с Chrome 157, `blob:`
/// `text/plain` в iframe): `meta` `color-scheme`, `pre` со стилем, текст не
/// разбирается, первый перевод строки сохраняется, `\r\n` → `\n`, U+0000 → U+FFFD.
#[test]
fn text_plain_is_wrapped_like_chrome() {
    let mut p = open(200, "text/plain", b"\nfirst <b>&amp;\r\nx\0y").unwrap();
    assert_eq!(
        eval(&mut p, "document.documentElement.outerHTML"),
        "<html><head><meta name=\"color-scheme\" content=\"light dark\"></head><body><pre style=\"word-wrap: break-word; white-space: pre-wrap;\">\nfirst &lt;b&gt;&amp;amp;\nx\u{FFFD}y</pre></body></html>"
    );
    assert_eq!(eval(&mut p, "document.body.firstChild.textContent"), "\nfirst <b>&amp;\nx\u{FFFD}y");
    assert_eq!((p.content_type(), p.character_set()), ("text/plain", "windows-1252"));
    // Скрипты в тексте не исполняются.
    drop(p);
    let mut p = open(200, "text/plain; charset=utf-8", "<script>globalThis.x = 1</script>Привет".as_bytes()).unwrap();
    assert_eq!(eval(&mut p, "typeof x + ' ' + document.body.textContent"), "undefined <script>globalThis.x = 1</script>Привет");
    assert_eq!(p.character_set(), "UTF-8");
}

/// `text/…+xml` — текстовый документ (Blink `ComputeDocumentType`: `IsPlainTextMIMEType`
/// раньше `IsXMLMIMEType`), `application/…+xml` — XML; U+0000 текста — U+FFFD.
#[test]
fn plus_xml_types_and_nul() {
    let mut p = open(200, "text/foo+xml", b"<a>x\0y</a>").unwrap();
    assert_eq!(eval(&mut p, "document.querySelector('pre').textContent"), "<a>x\u{FFFD}y</a>");
    drop(p);
    let mut p = open(200, "application/foo+xml", b"<a><b/></a>").unwrap();
    assert_eq!(eval(&mut p, "document.documentElement.localName + ' ' + document.contentType"), "a application/foo+xml");
}

/// IDL-атрибут `iframe.srcdoc` отражает атрибут и грузит `about:srcdoc`.
#[test]
fn iframe_srcdoc_idl_reflects() {
    let mut p = open(200, "text/html", b"<body>").unwrap();
    eval(&mut p, "globalThis.f = document.createElement('iframe'); f.srcdoc = '<p>x'; document.body.appendChild(f); 0");
    assert_eq!(eval(&mut p, "f.getAttribute('srcdoc') + '|' + f.srcdoc"), "<p>x|<p>x");
}

/// JSON — разметка Blink `JSONDocument` (`pre` с текстом как есть и
/// `div.json-formatter-container`); кодировка — BOM, `charset` ответа, иначе UTF-8
/// (не умолчание документа), снимается один BOM.
#[test]
fn json_is_utf8_text_document() {
    let json = "{\"text\":\"\u{2603}\u{e9}\"}";
    for ct in ["application/json", "application/json; charset=utf-8", "text/json", "application/ld+json"] {
        let mut p = open(200, ct, json.as_bytes()).unwrap();
        assert_eq!(eval(&mut p, "document.body.textContent"), json, "{ct}");
        assert_eq!(p.character_set(), "UTF-8", "{ct}");
    }
    // `charset` ответа действует (как у Chrome 157).
    let mut p = open(200, "application/json; charset=windows-1251", b"\xCF").unwrap();
    assert_eq!((eval(&mut p, "document.body.textContent"), p.character_set()), ("\u{41f}".into(), "windows-1251"));
    drop(p);
    let mut p = open(200, "application/json", b"\xEF\xBB\xBF\xEF\xBB\xBF[\"<a>&\r\n\"]").unwrap();
    assert_eq!(
        eval(&mut p, "document.documentElement.outerHTML"),
        "<html><head><meta name=\"color-scheme\" content=\"light dark\"><meta charset=\"utf-8\"></head><body><pre>\u{FEFF}[\"&lt;a&gt;&amp;\r\n\"]</pre><div class=\"json-formatter-container\"></div></body></html>"
    );
    assert_eq!(p.content_type(), "application/json");
    // Типы JavaScript и прочие `text/*` — текстовый документ.
    drop(p);
    let mut p = open(200, "application/javascript", b"var a = 1 < 2;").unwrap();
    assert_eq!(eval(&mut p, "document.querySelector('pre').textContent + typeof a"), "var a = 1 < 2;undefined");
}

/// Кадр с JSON-документом получает `load`; без `charset` — UTF-8 и под родителем
/// windows-1251 того же происхождения (текстовый кадр наследует кодировку родителя).
#[test]
fn json_frame_loads() {
    let json = "{\"text\":\"\u{2603}\u{e9}\"}";
    let l = loader(&[
        (URL, 200, &[("content-type", "text/html; charset=windows-1251")], b"<body>"),
        ("https://a.test/j", 200, &[("content-type", "application/json")], json.as_bytes()),
        ("https://a.test/t", 200, &[("content-type", "text/plain")], b"\xCF"),
    ]);
    let mut p = open_with(l).unwrap();
    let js = "const out = []; for (const u of ['j', 't']) { const f = document.createElement('iframe'); \
              f.onload = () => out.push(u + ':' + f.contentDocument.characterSet + ':' + f.contentDocument.body.textContent); \
              f.src = u; document.body.appendChild(f); } 0";
    eval(&mut p, js);
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    assert_eq!(eval(&mut p, "out.join('|')"), format!("j:UTF-8:{json}|t:windows-1251:\u{41f}"));
}

#[test]
fn html_and_xhtml_and_status() {
    let mut p = open(404, "text/html", b"<title>nf</title><script>globalThis.ran = 1</script>").unwrap();
    assert_eq!(eval(&mut p, "document.title + ran"), "nf1");
    assert_eq!(p.content_type(), "text/html");
    drop(p);
    let mut p = open(500, "application/xhtml+xml", b"<?xml version='1.0'?><html xmlns='http://www.w3.org/1999/xhtml'><head><title>x</title></head></html>").unwrap();
    assert_eq!(eval(&mut p, "document.title"), "x");
    assert_eq!((p.content_type(), p.character_set()), ("application/xhtml+xml", "UTF-8"));
    // Без типа — по содержимому.
    drop(p);
    let mut p = open(200, "", b"  <!DOCTYPE html><title>s</title>").unwrap();
    assert_eq!(eval(&mut p, "document.title"), "s");
    drop(p);
    let mut p = open(200, "", b"just <b>text").unwrap();
    assert_eq!(p.content_type(), "text/plain");
    assert_eq!(eval(&mut p, "document.querySelector('pre').textContent"), "just <b>text");
}

#[test]
fn unsupported_types_are_errors() {
    for ct in ["image/png", "application/octet-stream", "application/pdf"] {
        let e = open(200, ct, b"{}").err().unwrap();
        assert!(e.contains(&format!("unsupported document type '{ct}'")), "{e}");
    }
    let e = open(200, "", b"\x89PNG\r\n\x1a\n\0\0\0").err().unwrap();
    assert!(e.contains("unsupported document type 'application/octet-stream'"), "{e}");
    // Текстовые типы, которые Chrome загружает, а не показывает.
    let e = open(200, "text/csv", b"a,b").err().unwrap();
    assert!(e.contains("Chrome downloads responses of type 'text/csv'"), "{e}");
    let l = loader(&[(URL, 200, &[("content-type", "text/html"), ("content-disposition", "attachment; filename=a.html")], b"<p>")]);
    let e = open_with(l).err().unwrap();
    assert!(e.contains("Content-Disposition: attachment"), "{e}");
}

/// HTML «encoding sniffing algorithm»: BOM, `charset` ответа, `<meta>` в
/// первых 1024 байтах, умолчание windows-1252.
#[test]
fn document_encoding() {
    let cases: &[(&str, &[u8], &str, &str)] = &[
        ("text/html; charset=windows-1251", b"<p>\xCF\xF0", "windows-1251", "Пр"),
        ("text/html", b"<meta charset=koi8-r><p>\xF0\xD2", "KOI8-R", "Пр"),
        ("text/html", b"<meta http-equiv=content-type content='text/html;charset=windows-1251'><p>\xCF\xF0", "windows-1251", "Пр"),
        ("text/html; charset=windows-1251", b"\xEF\xBB\xBF<p>\xD0\x9F", "UTF-8", "П"),
        ("text/html; charset=bogus", b"<p>\xCF\xF0", "windows-1252", "Ïð"),
        ("text/html", "<p>Пр".as_bytes(), "windows-1252", "ÐŸÑ€"),
        ("text/plain", b"<meta charset=windows-1251>\xCF", "windows-1252", "<meta charset=windows-1251>Ï"),
    ];
    for (ct, body, enc, text) in cases {
        let mut p = open(200, ct, body).unwrap();
        assert_eq!(p.character_set(), *enc, "{ct}");
        let got = eval(&mut p, "document.body.textContent");
        assert_eq!(got, *text, "{ct}");
    }
}

/// Классический скрипт: BOM, `charset` ответа, иначе кодировка документа.
#[test]
fn script_encoding() {
    let l = loader(&[
        (URL, 200, &[("content-type", "text/html; charset=windows-1251")], b"<script src=a.js></script><script src=b.js></script><script src=c.js></script>"),
        ("https://a.test/a.js", 200, &[("content-type", "text/javascript")], b"globalThis.a = '\xCF\xF0'"),
        ("https://a.test/b.js", 200, &[("content-type", "text/javascript; charset=utf-8")], "globalThis.b = 'Пр'".as_bytes()),
        ("https://a.test/c.js", 200, &[("content-type", "text/javascript; charset=windows-1251")], "\u{FEFF}globalThis.c = 'Пр'".as_bytes()),
    ]);
    let mut p = open_with(l).unwrap();
    assert_eq!(eval(&mut p, "[a, b, c].join()"), "Пр,Пр,Пр");
}

/// Файл (без транспорта): BOM, `<meta>`, иначе UTF-8.
#[test]
fn load_with_sniffs_meta() {
    let p = Page::load_with(b"<meta charset=windows-1251><title>\xCF\xF0</title>", LoadOptions::DEFAULT).unwrap();
    assert_eq!(p.character_set(), "windows-1251");
    drop(p);
    let mut p = Page::load_with("<title>Пр</title>".as_bytes(), LoadOptions::DEFAULT).unwrap();
    assert_eq!((p.character_set(), eval(&mut p, "document.title").as_str()), ("UTF-8", "Пр"));
}

/// Загрузчик не отвечает: навигация — ошибка по сроку, а не вечное ожидание.
#[test]
fn navigation_timeout() {
    let opts = LoadOptions {
        loader: Some(loader(&[])),
        navigation_timeout: Some(Duration::from_millis(200)),
        ..LoadOptions::DEFAULT
    };
    let started = std::time::Instant::now();
    let e = Page::load_url(Url::parse(URL).unwrap(), opts).err().unwrap();
    assert!(e.contains("the page did not load within 200 ms"), "{e}");
    assert!(started.elapsed() < Duration::from_secs(5));
}
