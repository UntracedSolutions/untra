#![forbid(unsafe_code)]
//! Возможность `unload` политики разрешений (ADR 036 п. 3, ADR 153): у Chrome 157 stable
//! `kDeprecateUnload` выключена, умолчание — `EnableForAll` на любом хосте;
//! заголовки `Permissions-Policy` и `Feature-Policy`, атрибут `allow` кадров. Модель — исходник
//! Chromium 157 (`GetPermissionsPolicyFeatureList`); Chrome for Testing с fieldtrial не эталон.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

/// Загрузчик одного документа: тело и заголовки ответа на любой URL.
struct One {
    headers: Vec<(String, String)>,
    body: &'static str,
}

impl ResourceLoader for One {
    fn start(&self, request: Request, reply: Reply) {
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: self.headers.clone(),
            body: self.body.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
        }));
    }
}

/// Верхний документ и кадры: свой, без `allow`, `allow` с `unload` (без списка, `'none'`,
/// `*`, `'self'`), вложенные в кадры без `allow` и с ним, кадр, чей `allow` выставлен после
/// вставки. Итог — `1`/`0` на то, принят ли `onunload`.
const MATRIX: &str = "<!doctype html><body><script>
function t(w) { w.onunload = function(){}; return typeof w.onunload === 'function' ? 1 : 0; }
function mk(doc, allow) { var f = doc.createElement('iframe'); if (allow !== null) f.setAttribute('allow', allow); doc.body.appendChild(f); return f.contentWindow; }
var r = [t(window)];
var a = mk(document, null), b = mk(document, 'unload'), c = mk(document, \"unload 'none'\"), d = mk(document, 'unload *'), e = mk(document, \"unload 'self'\");
r.push(t(a), t(b), t(c), t(d), t(e));
r.push(t(mk(b.document, null)), t(mk(b.document, 'unload')), t(mk(a.document, null)), t(mk(a.document, 'unload')));
var g = document.createElement('iframe'); document.body.appendChild(g); g.setAttribute('allow', 'unload'); r.push(t(g.contentWindow));
var result = r.join('');
</script></body>";

fn open(url: &str, headers: &[(&str, &str)], body: &'static str) -> Page {
    let headers = headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
    let opts = LoadOptions {
        virtual_time: true,
        loader: Some(Arc::new(One { headers, body })),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_url(Url::parse(url).expect("URL теста"), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn matrix(url: &str, headers: &[(&str, &str)]) -> String {
    open(url, headers, MATRIX).evaluate("result").expect("итог")
}

/// Любой хост (в том числе бывшие хосты раскатки `p6.com`, `127.0.0.1`, `web-platform.test`):
/// без заголовка `unload` открыт по умолчанию; запрещающее объявление его закрывает, а
/// разрешающее ничего не меняет.
#[test]
fn default_open_on_every_host() {
    const OPEN: &str = "11101111111";
    for scheme in ["http", "https"] {
        for host in ["p6.com:8766", "127.0.0.1:8766", "web-platform.test:8766", "a.com", "p8.com:8766"] {
            let url = format!("{scheme}://{host}/w.html");
            assert_eq!(matrix(&url, &[]), OPEN, "{url}");
        }
        let url = format!("{scheme}://p6.com:8766/w.html");
        for (name, value) in [
            ("Permissions-Policy", "unload=*"),
            ("Permissions-Policy", "unload=self"),
            ("Permissions-Policy", "unload=(self)"),
            ("Feature-Policy", "unload *"),
            ("Feature-Policy", "unload 'self'"),
        ] {
            assert_eq!(matrix(&url, &[(name, value)]), matrix(&url, &[]), "{url} {name}: {value}");
        }
        for (name, value) in [
            ("Permissions-Policy", "unload=()"),
            ("Permissions-Policy", "unload=(\"http://other.com\")"),
            ("Feature-Policy", "unload 'none'"),
        ] {
            assert_eq!(matrix(&url, &[(name, value)]), "00000000000", "{url} {name}: {value}");
        }
        // `Permissions-Policy` важнее `Feature-Policy`.
        let both = [("Permissions-Policy", "unload=*"), ("Feature-Policy", "unload 'none'")];
        assert_eq!(matrix(&url, &both), matrix(&url, &[]), "{url}");
    }
}

/// Обычный хост: `unload` открыт по умолчанию; `'none'` в `allow` и запрещающий заголовок
/// закрывают.
#[test]
fn regular_host_matrix() {
    for scheme in ["http", "https"] {
        let url = format!("{scheme}://p8.com:8766/w.html");
        assert_eq!(matrix(&url, &[]), "11101111111", "{url}");
        assert_eq!(matrix(&url, &[("Permissions-Policy", "unload=*")]), "11101111111", "{url}");
        assert_eq!(matrix(&url, &[("Permissions-Policy", "unload=()")]), "00000000000", "{url}");
    }
    // Не http(s); происхождение `file:` не выражается в списке, так что
    // `allow` без списка (`'src'`) его не пропускает, а `'self'` и `*` — пропускают.
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("file:///tmp/w.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(MATRIX.as_bytes(), opts).expect("загрузка");
    assert_eq!(p.evaluate("result").expect("итог"), "11001100101");
}

/// Закрытый `unload` не регистрирует ни `addEventListener` окна и документа, ни `onunload`:
/// снятие кадра даёт `pagehide`, но не `unload`. Закрывает его только явная политика
/// (`Permissions-Policy: unload=()` или `allow="unload 'none'"`); захват у документа
/// `unload` не получает: событие — окна.
#[test]
fn closed_unload_drops_listeners() {
    const PAGE: &str = "<!doctype html><body><script>
         var log = [];
         var f = document.createElement('iframe');
         document.body.appendChild(f);
         var w = f.contentWindow, d = w.document;
         w.addEventListener('pagehide', () => log.push('pagehide'));
         w.addEventListener('unload', () => log.push('unload'));
         d.addEventListener('unload', () => log.push('doc-unload'), true);
         w.onunload = () => log.push('onunload');
         log.push(String(w.onunload));
         f.remove();
         </script></body>";
    let mut p = open("https://p6.com/doc", &[("Permissions-Policy", "unload=()")], PAGE);
    assert_eq!(p.evaluate("log.join()").expect("журнал"), "null,pagehide");
    // Одна страница на поток: прежняя снимается до следующей.
    drop(p);
    let mut p = open("https://p8.com/doc", &[], PAGE);
    assert_eq!(
        p.evaluate("log.join()").expect("журнал"),
        "() => log.push('onunload'),pagehide,unload,onunload"
    );
}

/// Документ без окна живёт в контексте исполнения создателя (Blink `ExecutionContext` документа
/// `createHTMLDocument`): `unload` у его узлов решает политика окна-создателя, а не окна, из
/// которого вызван `addEventListener`.
#[test]
fn windowless_document_uses_creator_policy() {
    const PAGE: &str = "<!doctype html><body><script>
         var f = document.createElement('iframe');
         f.setAttribute('allow', \"unload 'none'\");
         document.body.appendChild(f);
         function count(impl) {
           var d = impl.createHTMLDocument(''), n = 0;
           d.body.addEventListener('unload', () => n++);
           d.body.dispatchEvent(new Event('unload'));
           return n;
         }
         var result = [count(document.implementation), count(f.contentWindow.document.implementation)].join();
         </script></body>";
    let mut p = open("https://p8.com/doc", &[], PAGE);
    assert_eq!(p.evaluate("result").expect("итог"), "1,0");
}
