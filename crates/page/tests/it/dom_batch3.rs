#![forbid(unsafe_code)]
//! Третья партия правок `dom`: окно-создатель документов `createDocument`/`createHTMLDocument`
//! (из документа `DOMImplementation`, Blink `dom_implementation.cc`) и `DOMParser` (окно
//! конструктора, `dom_parser.cc`).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

struct One(&'static str);

impl ResourceLoader for One {
    fn start(&self, request: Request, reply: Reply) {
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![],
            body: self.0.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
        }));
    }
}

/// Страница с кадром `f`, закрывающим `unload` (`allow="unload 'none'"`); `cnt(doc)` — сколько
/// раз сработал `unload`-слушатель, добавленный на `doc.body` (его принимает политика окна
/// контекста исполнения документа: у верхнего окна — да, у кадра — нет).
fn page(script: &'static str) -> Page {
    let body: &'static str = Box::leak(
        format!(
            "<!doctype html><body><script>
             var f = document.createElement('iframe');
             f.setAttribute('allow', \"unload 'none'\");
             document.body.appendChild(f);
             var fw = f.contentWindow;
             function cnt(d) {{ var n = 0, t = d.body || d.documentElement; t.addEventListener('unload', () => n++); t.dispatchEvent(new Event('unload')); return n; }}
             {script}
             </script></body>"
        )
        .into_boxed_str(),
    );
    let opts = LoadOptions { virtual_time: true, loader: Some(Arc::new(One(body))), ..LoadOptions::DEFAULT };
    let mut p = Page::load_url(Url::parse("https://p8.com/doc").expect("URL"), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Окно-создатель — окно документа `DOMImplementation`, а не текущее окно вызова (`.call` функции
/// из другого кадра); у документа без окна — окно его создателя, цепочкой.
#[test]
fn implementation_creator_is_its_document_window() {
    let mut p = page("");
    let r = ev(
        &mut p,
        "const own = DOMImplementation.prototype, other = fw.DOMImplementation.prototype; \
         const viaTop = (m, impl, ...a) => cnt(m.call(impl, ...a)); \
         const d = fw.document.implementation.createHTMLDocument(''); \
         [ \
           viaTop(own.createHTMLDocument, document.implementation, ''), \
           viaTop(own.createHTMLDocument, fw.document.implementation, ''), \
           viaTop(other.createHTMLDocument, document.implementation, ''), \
           viaTop(own.createHTMLDocument, d.implementation, ''), \
           viaTop(own.createDocument, document.implementation, null, 'x'), \
           viaTop(own.createDocument, fw.document.implementation, null, 'x'), \
         ].join()",
    );
    assert_eq!(r, "1,0,1,0,1,0");
}

/// Документ без окна не имеет `defaultView`, хотя окно-создатель у него есть.
#[test]
fn creator_window_is_not_default_view() {
    let mut p = page("");
    assert_eq!(
        ev(
            &mut p,
            "const d = fw.document.implementation.createHTMLDocument(''); \
             [d.defaultView, new Document().defaultView, new DOMParser().parseFromString('', 'text/html').defaultView, \
              fw.document.defaultView === fw].join()"
        ),
        ",,,true"
    );
}

/// `DOMParser` запоминает окно в конструкторе, а не в `parseFromString`.
#[test]
fn dom_parser_remembers_constructor_window() {
    let mut p = page("");
    let r = ev(
        &mut p,
        "const parse = DOMParser.prototype.parseFromString; \
         const inFrame = new fw.DOMParser(), inTop = new DOMParser(); \
         [cnt(parse.call(inFrame, '<p>', 'text/html')), cnt(parse.call(inTop, '<p>', 'text/html')), \
          cnt(fw.DOMParser.prototype.parseFromString.call(inTop, '<p>', 'text/html')), \
          cnt(inFrame.parseFromString('<p>', 'text/html'))].join()",
    );
    assert_eq!(r, "0,1,1,0");
}
