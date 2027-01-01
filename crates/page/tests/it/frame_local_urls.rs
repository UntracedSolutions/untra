#![forbid(unsafe_code)]
//! Документы кадров по `data:` и `blob:`. Ожидания — съёмка Chrome 157 (родитель
//! `http://127.0.0.1` и `https://127.0.0.1`): происхождение, реферер, кодировка, тип, записи
//! Performance, отзыв URL, чужие и отсутствующие `blob:`, песочница, отправка форм, `frame-src`.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Url};

const DOC: &str = "http://127.0.0.1:8123/dir/page.html";
const TLS: &str = "https://127.0.0.1:8123/dir/page.html";

/// Любой `http(s)` — пустой документ, `/secure` — `SECURE`, `/removed` — `REMOVED`; журнал — запросы.
#[derive(Default)]
struct Net(Mutex<Vec<Request>>);

impl ResourceLoader for Net {
    fn start(&self, request: Request, reply: Reply) {
        self.0.lock().unwrap().push(request.clone());
        let body = match request.url.path() {
            "/secure" => format!("<script>{SECURE}</script>"),
            "/removed" => format!("<body><script>{REMOVED}</script>"),
            _ => "net".into(),
        };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: body.into_bytes(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

/// Сообщение верхнему окну: имя `N`, защищённость и интерфейс `[SecureContext]`.
const SECURE: &str = "top.postMessage([globalThis.N ?? 'net', isSecureContext, typeof crypto.subtle].join(' '), '*')";

/// Защищённость дочернего `about:blank`-кадра до снятия, сразу после и задачей позже.
const REMOVED: &str = "const f = document.body.appendChild(document.createElement('iframe')), c = f.contentWindow, r = [c.isSecureContext];
f.remove(); r.push(c.isSecureContext); setTimeout(() => top.postMessage([...r, c.isSecureContext].join(' '), '*'))";

/// `D` — `data:text/html`, `B` — `blob:` с типом, `mk` — кадр с атрибутами (его `load` — в
/// журнале `log` именем `name`), сообщения кадров — там же; `INFO` — скрипт кадра со сведениями.
const PRELUDE: &str = r#"<script>
globalThis.log = [];
globalThis.D = h => 'data:text/html,' + encodeURIComponent(h);
globalThis.B = (h, type = 'text/html') => URL.createObjectURL(new Blob([h], { type }));
globalThis.mk = (attrs, name = 'f') => {
  const f = document.createElement('iframe');
  for (const k in attrs) f.setAttribute(k, attrs[k]);
  f.onload = () => log.push(name + ' load');
  document.body.append(f);
  return f;
};
globalThis.S = body => '<script>' + body + '<\/script>';
globalThis.INFO = tag => S(`parent.postMessage([${JSON.stringify(tag)}, origin, location.origin, location.href === document.URL,
  document.baseURI === location.href, 'ref=' + document.referrer, document.characterSet, document.contentType,
  document.compatMode].join(' '), '*')`);
addEventListener('message', e => log.push(e.origin + '|' + e.data));
addEventListener('load', () => log.push('top'));
</script>"#;

fn page_at(url: &str, head: &str, body: &str) -> (Page, Arc<Net>) {
    let net = Arc::new(Net::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).unwrap()),
        loader: Some(net.clone()),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><meta charset=utf-8>{head}<body>{PRELUDE}{body}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    (p, net)
}

fn page(body: &str) -> (Page, Arc<Net>) {
    page_at(DOC, "", body)
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Журнал по строкам, упорядоченный: порядок задач разных кадров в Chrome не закреплён.
fn log(p: &mut Page) -> Vec<String> {
    ev(p, "log.slice().sort().join('\\n')").lines().map(str::to_owned).collect()
}

/// Действие `act` после загрузки страницы; журнал — только его.
fn after(p: &mut Page, act: &str) -> Vec<String> {
    ev(p, &format!("log.length = 0; {act}; 0"));
    idle(p);
    log(p)
}

/// Запросы кадров к загрузчику (без значка вкладки).
fn requests(net: &Net) -> Vec<String> {
    net.0.lock().unwrap().iter().map(|r| r.url.to_string()).filter(|u| !u.ends_with("/favicon.ico")).collect()
}

#[test]
fn data_document_is_opaque() {
    let (mut p, net) = page(
        "<script>globalThis.f = mk({ src: D(INFO('d')) }); \
         log.push('sync ' + f.contentDocument.URL + ' ' + f.contentWindow.location.href);</script>",
    );
    assert_eq!(
        log(&mut p),
        [
            "f load",
            "null|d null null true true ref=http://127.0.0.1:8123/ windows-1252 text/html BackCompat",
            "sync about:blank about:blank",
            "top"
        ]
    );
    assert_eq!(
        ev(&mut p, "let e; try { f.contentWindow.document } catch (x) { e = x.name } [f.contentDocument, e].join()"),
        ",SecurityError"
    );
    assert_eq!(ev(&mut p, "performance.getEntriesByType('resource').filter(e => !e.name.endsWith('/favicon.ico')).length"), "0");
    assert!(requests(&net).is_empty());
}

#[test]
fn data_document_storage_is_denied() {
    let t = "for (const [n, f] of [['ls', () => localStorage], ['ck', () => document.cookie]]) \
             try { f(); parent.postMessage(n + ' ok', '*') } catch (e) { parent.postMessage(n + ' ' + e.name, '*') }";
    let (mut p, _) = page(&format!("<script>mk({{ src: D(S({t:?})) }})</script>"));
    assert_eq!(log(&mut p), ["f load", "null|ck SecurityError", "null|ls SecurityError", "top"]);
}

#[test]
fn blob_document_has_creator_origin() {
    let (mut p, net) = page("<script>globalThis.u = B(INFO('b')); globalThis.f = mk({ src: u + '#frag' });</script>");
    assert_eq!(
        log(&mut p),
        [
            "f load",
            "http://127.0.0.1:8123|b http://127.0.0.1:8123 http://127.0.0.1:8123 true true \
             ref=http://127.0.0.1:8123/dir/page.html UTF-8 text/html BackCompat",
            "top"
        ]
    );
    assert_eq!(ev(&mut p, "f.contentDocument.URL === u + '#frag' && f.contentWindow.location.hash"), "#frag");
    assert_eq!(ev(&mut p, "performance.getEntriesByType('resource').filter(e => !e.name.endsWith('/favicon.ico')).length"), "0");
    assert!(requests(&net).is_empty());
}

#[test]
fn navigation_entry_of_local_document() {
    let nav = "const n = performance.getEntriesByType('navigation')[0]; \
               parent.postMessage([n.name === location.href, n.type, '[' + n.nextHopProtocol + ']', \
               n.transferSize - n.encodedBodySize, n.encodedBodySize, n.decodedBodySize, n.responseStatus, \
               n.contentType].join(), '*')";
    let (mut p, _) = page(&format!(
        "<script>globalThis.h = S({nav:?}); mk({{ src: D(h) }}, 'd'); mk({{ src: B(h) }}, 'b');</script>"
    ));
    let size = ev(&mut p, "h.length");
    let want = format!("true,navigate,[],300,{size},{size},200,text/html");
    assert_eq!(
        log(&mut p),
        ["b load".to_owned(), "d load".to_owned(), format!("http://127.0.0.1:8123|{want}"), format!("null|{want}"), "top".to_owned()]
    );
}

/// Тип документа: `contentType`, `characterSet` и текст.
#[test]
fn blob_types() {
    let cases = "[['', '<html><b>x</b></html>'], ['invalid', '<!DOCTYPE html>x'], ['text/plain', 'a<b>'], ['application/json', '{\"a\":1}'], \
                  ['text/css', 'a{}'], ['application/xml', '<a/>'], ['image/svg+xml', '<svg xmlns=\"http://www.w3.org/2000/svg\"/>'], \
                  ['text/html;charset=windows-1251', 'x']]";
    let (mut p, _) = page(&format!("<script>globalThis.fs = {cases}.map(([t, b]) => mk({{ src: B(b, t) }}));</script>"));
    let got = ev(
        &mut p,
        "fs.map(f => f.contentDocument).map(d => [d.contentType, d.characterSet, \
         d.querySelector('pre')?.textContent].join()).join('\\n')",
    );
    assert_eq!(
        got.lines().collect::<Vec<_>>(),
        [
            "text/plain,UTF-8,<html><b>x</b></html>",
            "text/plain,UTF-8,<!DOCTYPE html>x",
            "text/plain,UTF-8,a<b>",
            "application/json,UTF-8,{\"a\":1}",
            "text/css,UTF-8,a{}",
            "application/xml,UTF-8,",
            "image/svg+xml,UTF-8,",
            "text/html,windows-1251,",
        ]
    );
}

/// Скачиваемый тип: документ кадра прежний, `load` владельца нет, `load` страницы не задержан.
#[test]
fn download_types_keep_document() {
    let (mut p, _) = page(
        "<script>globalThis.fs = ['application/octet-stream', 'text/csv', 'foo/bar'].flatMap(t => \
         [mk({ src: 'data:' + t + ',x' }, 'd ' + t), mk({ src: B('x', t) }, 'b ' + t)]);</script>",
    );
    assert_eq!(log(&mut p), ["top"]);
    assert_eq!(ev(&mut p, "[...new Set(fs.map(f => f.contentDocument.URL))].join()"), "about:blank");
}

/// Неразбираемый `data:` — страница ошибки с `load` владельца.
#[test]
fn invalid_data_is_error_page() {
    let (mut p, _) = page(
        "<script>globalThis.fs = ['data:text/html', 'data:text/html;base64,@@@', 'data:'].map((u, i) => mk({ src: u }, i));</script>",
    );
    assert_eq!(log(&mut p), ["0 load", "1 load", "2 load", "top"]);
    assert_eq!(ev(&mut p, "fs.map(f => f.contentDocument).join()"), ",,");
}

/// URL `blob:` разрешается в начале навигации: отзыв сразу после неё документу не мешает,
/// до неё — страница ошибки с `load`.
#[test]
fn blob_url_resolves_at_navigation_start() {
    let (mut p, _) = page("");
    let ok = "http://127.0.0.1:8123|hi";
    let hi = "const u = B(S(\"parent.postMessage('hi', '*')\"));";
    let run = |p: &mut Page, act: &str| after(p, &format!("{{ {hi} {act} }}"));
    assert_eq!(run(&mut p, "mk({ src: u }); URL.revokeObjectURL(u)"), ["f load", ok]);
    assert_eq!(run(&mut p, "mk({ src: u + '#x' }); URL.revokeObjectURL(u)"), ["f load", ok]);
    assert_eq!(run(&mut p, "URL.revokeObjectURL(u); globalThis.e = mk({ src: u })"), ["f load"]);
    assert_eq!(ev(&mut p, "e.contentDocument"), "null");
    let detached = "const f = document.createElement('iframe'); f.onload = () => log.push('f load'); f.src = u; \
                    URL.revokeObjectURL(u); document.body.append(f)";
    assert_eq!(run(&mut p, detached), ["f load"]);
    // Строка запроса — другой URL.
    assert_eq!(run(&mut p, "mk({ src: u + '?a=1' })"), ["f load"]);
    // Навигация из скрипта.
    ev(&mut p, "globalThis.g = mk({}); 0");
    idle(&mut p);
    assert_eq!(run(&mut p, "g.contentWindow.location = u; URL.revokeObjectURL(u)"), ["f load", ok]);
    assert_eq!(run(&mut p, "g.contentWindow.location.replace(u); URL.revokeObjectURL(u)"), ["f load", ok]);
}

/// Чужой `blob:` и `blob:` без происхождения: навигации нет (Blink `CanDisplay`).
#[test]
fn foreign_blob_does_not_navigate() {
    let (mut p, _) = page("");
    for u in ["blob:nothing", "blob:", "blob:http://b.test/8f2c", "blob:null/8f2c"] {
        assert_eq!(after(&mut p, &format!("globalThis.f = mk({{ src: '{u}' }})")), [""; 0], "{u}");
        assert_eq!(ev(&mut p, "f.contentDocument.URL"), "about:blank", "{u}");
    }
    // Инициатор — непрозрачный документ песочницы: `blob:` владельца ему чужой.
    let act = "const u = B(S(\"top.postMessage('hi', '*')\")); \
               globalThis.s = mk({ sandbox: 'allow-scripts', srcdoc: S('location = ' + JSON.stringify(u)) }, 's')";
    assert_eq!(after(&mut p, &format!("{{ {act} }}")), ["s load"]);
    // А владелец открыть его в песочнице может.
    let act = "mk({ sandbox: 'allow-scripts', src: B(INFO('s')) }, 's')";
    assert_eq!(
        after(&mut p, act),
        [
            "null|s null http://127.0.0.1:8123 true true ref=http://127.0.0.1:8123/dir/page.html windows-1252 \
             text/html BackCompat",
            "s load"
        ]
    );
}

/// `blob:null`, созданный документом `data:`, открывается им же.
#[test]
fn blob_of_opaque_document() {
    let (mut p, _) = page("");
    let inner = "const f = document.createElement('iframe'); f.src = URL.createObjectURL(new Blob([\
                 '<script>top.postMessage([origin, \"ref=\" + document.referrer, document.characterSet].join(\" \"), \"*\")</' + 'script>'], \
                 { type: 'text/html' })); document.documentElement.append(f)";
    assert_eq!(after(&mut p, &format!("mk({{ src: D(S({inner:?})) }})")), ["f load", "null|null ref= windows-1252"]);
}

/// Формы: `GET` дописывает строку запроса, тело `POST` у `data:` отбрасывается, `blob:` — ошибка.
#[test]
fn form_submission() {
    let (mut p, _) = page("");
    let form = "const f = mk({ name: 'n' + Math.random() }, 'f'), form = document.createElement('form'); \
                form.innerHTML = '<input name=a value=b>'; form.target = f.name; document.body.append(form);";
    ev(&mut p, "globalThis.h = S(\"parent.postMessage(location.search, '*')\"); 0");
    let mut run = |act: &str| {
        let l = after(&mut p, &format!("{{ {form} {act}; form.submit() }}"));
        l.into_iter().filter(|s| s != "f load").collect::<Vec<_>>()
    };
    assert_eq!(run("form.action = D(h)"), ["null|?a=b"]);
    assert_eq!(run("form.method = 'post'; form.action = D(h)"), ["null|"]);
    assert_eq!(run("form.method = 'post'; form.action = B(h)"), [""; 0]);
    assert_eq!(run("form.action = B(h)"), [""; 0]);
}

/// Реферер по `referrerpolicy`: `data:` — чужое происхождение, `blob:` создателя — своё; с
/// `https` реферер прячут политики, учитывающие понижение (обе схемы — не `https`).
#[test]
fn referrer_policy_table() {
    let policies = [
        "origin", "same-origin", "strict-origin", "strict-origin-when-cross-origin", "origin-when-cross-origin",
        "no-referrer-when-downgrade", "unsafe-url", "no-referrer",
    ];
    let (o, f, n) = ("ORIGIN", "FULL", "-");
    let table = [
        (DOC, [o, n, o, o, o, f, f, n], [o, f, o, f, f, f, f, n]),
        (TLS, [o, n, n, n, o, n, f, n], [o, f, n, n, n, n, f, n]),
    ];
    for (doc, data, blob) in table {
        let (mut p, _) = page_at(doc, "", "");
        let origin = format!("{}/", Url::parse(doc).unwrap().origin().ascii_serialization());
        for (name, make, want) in [("data", "D", data), ("blob", "B", blob)] {
            for (policy, want) in policies.iter().zip(want) {
                let act = format!("mk({{ referrerpolicy: '{policy}', src: {make}(S(\"parent.postMessage(document.referrer || '-', '*')\")) }})");
                let got = after(&mut p, &act);
                let got = got.iter().find_map(|l| l.split_once('|')).map(|(_, r)| r.to_owned());
                let want = want.replace("ORIGIN", &origin).replace("FULL", doc);
                assert_eq!(got.as_deref(), Some(want.as_str()), "{doc} {name} {policy}");
            }
        }
    }
}

/// Политика реферера документа — копия инициатора; атрибут владельца её не меняет.
#[test]
fn document_policy_is_inherited() {
    let t = "fetch('http://localhost:9/e', { referrer: 'http://127.0.0.1:8123/foo/bar', mode: 'no-cors' })";
    for (head, want) in [
        ("<meta name=referrer content=unsafe-url>", "http://127.0.0.1:8123/foo/bar"),
        ("", "http://127.0.0.1:8123/"),
    ] {
        let (mut p, net) = page_at(DOC, head, "");
        after(&mut p, &format!("mk({{ referrerpolicy: 'no-referrer', src: B(S({t:?})) }})"));
        let log = net.0.lock().unwrap();
        let sent = log.iter().find(|r| r.url.as_str() == "http://localhost:9/e").expect("запрос кадра");
        assert_eq!(sent.referrer.as_deref(), Some(want), "{head}");
    }
}

/// `frame-src` родителя действует и на обе схемы; запрет — страница ошибки с `load`.
#[test]
fn frame_src_applies() {
    let hi = "S(\"parent.postMessage('hi', '*')\")";
    let act = format!("mk({{ src: D({hi}) }}, 'd'); mk({{ src: B({hi}) }}, 'b')");
    for (value, want) in [
        ("*", &["b load", "d load"][..]),
        ("'self'", &["b load", "d load"]),
        ("data: blob:", &["b load", "d load", "http://127.0.0.1:8123|hi", "null|hi"]),
    ] {
        let head = format!("<meta http-equiv=content-security-policy content=\"frame-src {value}\">");
        let (mut p, _) = page_at(DOC, &head, "");
        assert_eq!(after(&mut p, &act), want, "{value}");
    }
}

/// Рекурсия `blob:`: у третьего документа с тем же URL навигации нет, `load` владельца — тоже.
#[test]
fn recursive_blob_is_cancelled() {
    let (mut p, _) = page("");
    let t = "top.postMessage('depth', '*'); const f = document.createElement('iframe'); \
             f.onload = () => top.postMessage('inner load', '*'); f.src = location.href; document.documentElement.append(f)";
    let o = "http://127.0.0.1:8123";
    assert_eq!(
        after(&mut p, &format!("mk({{ src: B(S({t:?})) }})")),
        ["f load".to_owned(), format!("{o}|depth"), format!("{o}|depth"), format!("{o}|inner load")]
    );
}

/// Документ `data:` незащищён, и всё внутри него — тоже (Blink `SecurityContext::SetSecurityOrigin`:
/// происхождение и предки); `blob:` и `srcdoc` — по создателю, в песочнице тоже.
#[test]
fn secure_context() {
    let body = r#"<script>
const N = n => S(`N = "${n}"; SECURE`);
const child = (name, set) => S(`{ const f = document.createElement('iframe'), h = atob('${btoa(N(name))}'); ${set}; document.documentElement.append(f) }`);
mk({ src: D(N('data') + child('data-srcdoc', 'f.srcdoc = h') + child('', `f.src = '${origin}/secure'`) +
  child('data-blob', `f.src = URL.createObjectURL(new Blob([h], { type: 'text/html' }))`)) });
mk({ src: B(N('blob')) });
mk({ src: B(N('blob-sandbox')), sandbox: 'allow-scripts' });
mk({ srcdoc: N('srcdoc') });
</script>"#;
    let (mut p, _) = page(&body.replace("SECURE", SECURE));
    let mut got: Vec<_> = log(&mut p).iter().filter_map(|l| l.split_once('|').map(|(_, m)| m.to_owned())).collect();
    got.sort();
    assert_eq!(
        got,
        [
            "blob true object",
            "blob-sandbox true object",
            "data false undefined",
            "data-blob false undefined",
            "data-srcdoc false undefined",
            "net false undefined",
            "srcdoc true object",
        ]
    );
}

/// Реферер `srcdoc`: политика — атрибут владельца, иначе документа; `about:` чужой, поэтому по
/// умолчанию — происхождение, с `https` — пусто; внутри `data:` и `blob:` — пусто.
#[test]
fn srcdoc_referrer() {
    let body = r#"<script>
const R = n => S(`top.postMessage('${n} ' + document.referrer, '*')`);
const inner = (name, attrs = '') => `<iframe ${attrs} srcdoc="${R(name).replace(/"/g, '&quot;')}"></iframe>`;
for (const p of ['origin', 'same-origin', 'strict-origin', 'origin-when-cross-origin', 'no-referrer-when-downgrade', 'unsafe-url', 'no-referrer'])
  mk({ srcdoc: R(p), referrerpolicy: p });
mk({ srcdoc: R('default') + inner('nested') + inner('nested-unsafe', 'referrerpolicy=unsafe-url') });
mk({ src: D(inner('data', 'referrerpolicy=unsafe-url')) });
mk({ src: B(inner('blob', 'referrerpolicy=unsafe-url')) });
</script>"#;
    for (url, head, full, by_default, downgrade) in [
        (DOC, "", DOC, "http://127.0.0.1:8123/", DOC),
        (TLS, "", TLS, "", ""),
        (DOC, "<meta name=referrer content=unsafe-url>", DOC, DOC, DOC),
        (DOC, "<meta name=referrer content=no-referrer>", DOC, "", DOC),
    ] {
        let origin = url.strip_suffix("dir/page.html").unwrap();
        let strict = if url == TLS { "" } else { origin };
        let (mut p, _) = page_at(url, head, body);
        let mut got: Vec<_> = log(&mut p).iter().filter_map(|l| l.split_once('|').map(|(_, m)| m.to_owned())).collect();
        let mut want = vec![
            format!("origin {origin}"),
            "same-origin ".into(),
            format!("strict-origin {strict}"),
            format!("origin-when-cross-origin {origin}"),
            format!("no-referrer-when-downgrade {downgrade}"),
            format!("unsafe-url {full}"),
            "no-referrer ".into(),
            format!("default {by_default}"),
            format!("nested {by_default}"),
            format!("nested-unsafe {full}"),
            "data ".into(),
            "blob ".into(),
        ];
        got.sort();
        want.sort();
        assert_eq!(got, want, "{url} {head}");
    }
}

/// Снятие кадра во время навигации на `data:`/`blob:` — сразу, задачей и из своего скрипта: `load`
/// владельца нет, `load` страницы не задержан.
#[test]
fn removed_while_loading() {
    let own = "top.postMessage('ran', '*'); parent.document.querySelector('.self').remove()";
    let (mut p, _) = page(&format!(
        "<script>for (const src of [D('x'), B('x')]) {{
           mk({{ src }}, 'sync').remove();
           const f = mk({{ src }}, 'micro'); Promise.resolve().then(() => f.remove());
           const g = mk({{ src }}, 'again'); g.src = src; g.remove();
         }}
         mk({{ src: B(S({own:?})), class: 'self' }}, 'self');</script>"
    ));
    assert_eq!(log(&mut p), ["http://127.0.0.1:8123|ran", "top"]);
    // Прерванная навигация не мешает новой в том же элементе.
    assert_eq!(after(&mut p, "const f = mk({ src: D('x') }, 'back'); f.remove(); document.body.append(f)"), ["back load"]);
}

/// Документ снятого кадра хранит защищённость, с которой создан: предок `data:` — нет, иначе — да.
#[test]
fn secure_context_of_removed_frame() {
    let (mut p, _) = page("<script>mk({ src: D(`<iframe src='${origin}/removed'></iframe>`) }); mk({ src: '/removed' })</script>");
    let log = log(&mut p);
    let got: Vec<_> = log.iter().filter_map(|l| l.split_once('|').map(|(_, m)| m)).collect();
    assert_eq!(got, ["false false false", "true true true"]);
}

/// `Q(имя, окно)` — базовый URL документа окна и ссылка `rel` от него; `fetch` — в журнал загрузчика.
const Q: &str = r#"<script>
globalThis.Q = (name, w) => {
  const a = w.document.createElement('a');
  a.setAttribute('href', 'rel');
  w.fetch('get-' + name).catch(() => {});
  return [name, w.document.baseURI, a.href].join(' ').replaceAll(origin, '').replace(/[0-9a-f-]{36}/, 'ID');
};
</script>"#;

fn fetched(net: &Net) -> Vec<String> {
    let all = requests(net);
    all.iter().filter(|u| u.contains("/get-")).map(|u| u.trim_start_matches("http://127.0.0.1:8123").to_owned()).collect()
}

/// Базовый URL документа `http` — его текущий URL: `pushState`, `replaceState`, фрагмент, обход
/// истории; в кадре и на верхнем уровне одинаково.
#[test]
fn base_follows_document_url() {
    for make in ["mk({ src: '/dir/page.html' }).contentWindow", "window"] {
        let (mut p, net) = page(&format!("{Q}<script>globalThis.w = {make}</script>"));
        let mut step = |act: &str, name: &str| {
            ev(&mut p, &format!("{act}; 0"));
            idle(&mut p);
            let r = ev(&mut p, &format!("Q('{name}', w)"));
            idle(&mut p);
            r
        };
        assert_eq!(step("", "load"), "load /dir/page.html /dir/rel", "{make}");
        assert_eq!(step("w.history.pushState(1, '', '/p/q/')", "push"), "push /p/q/ /p/q/rel", "{make}");
        assert_eq!(step("w.history.replaceState(1, '', '/r/s/t')", "replace"), "replace /r/s/t /r/s/rel", "{make}");
        assert_eq!(step("w.history.pushState(1, '', 'u/v')", "relative"), "relative /r/s/u/v /r/s/u/rel", "{make}");
        assert_eq!(step("w.location.hash = 'h'", "hash"), "hash /r/s/u/v#h /r/s/u/rel", "{make}");
        assert_eq!(step("w.history.go(-2)", "back"), "back /r/s/t /r/s/rel", "{make}");
        let want = ["/dir/get-load", "/p/q/get-push", "/r/s/get-replace", "/r/s/u/get-relative", "/r/s/u/get-hash", "/r/s/get-back"];
        assert_eq!(fetched(&net), want, "{make}");
    }
}

/// `<base>` разрешается от URL документа при своей правке; сам `pushState` его не пересчитывает.
#[test]
fn base_element_after_push_state() {
    let (mut p, _) = page(&format!("{Q}<script>globalThis.w = mk({{ src: '/dir/page.html' }}).contentWindow</script>"));
    let got = ev(
        &mut p,
        "const b = w.document.createElement('base'), r = []; b.setAttribute('href', 'a/'); w.document.head.append(b); r.push(Q('set', w));
         w.history.pushState(1, '', '/p/q/'); r.push(Q('push', w)); b.setAttribute('href', 'c/'); r.push(Q('change', w));
         b.remove(); r.push(Q('remove', w)); r.join('\\n')",
    );
    assert_eq!(
        got.lines().collect::<Vec<_>>(),
        ["set /dir/a/ /dir/a/rel", "push /dir/a/ /dir/a/rel", "change /p/q/c/ /p/q/c/rel", "remove /p/q/ /p/q/rel"]
    );
}

/// `about:blank` и `srcdoc` хранят базовый URL создателя на момент создания: ни `pushState`
/// родителя, ни свой фрагмент его не меняют; у `blob:` база — его URL вместе с фрагментом.
#[test]
fn base_of_local_frames_is_kept() {
    let (mut p, _) = page(&format!(
        "{Q}<script>const all = () => Object.entries(fr).map(([k, f]) => Q(k, f.contentWindow)).join('\\n');
         const fr = {{ empty: mk({{}}), blank: mk({{ src: 'about:blank' }}), srcdoc: mk({{ srcdoc: 'x' }}), blob: mk({{ src: B('x') }}) }};</script>"
    ));
    let old = ["empty /dir/page.html /dir/rel", "blank /dir/page.html /dir/rel", "srcdoc /dir/page.html /dir/rel"];
    let lines = |s: String| s.lines().map(str::to_owned).collect::<Vec<_>>();
    let got = lines(ev(&mut p, "history.pushState(1, '', '/p/q/'); all()"));
    assert_eq!(got[..3], old);
    assert_eq!(got[3], "blob blob:/ID rel");
    ev(&mut p, "for (const k in fr) fr[k].contentWindow.location.hash = 'h'; 0");
    idle(&mut p);
    let got = lines(ev(&mut p, "all()"));
    assert_eq!(got[..3], old);
    assert_eq!(got[3], "blob blob:/ID#h rel");
    // Созданные после pushState — уже от нового URL, в том числе внутри http-кадра.
    ev(&mut p, "globalThis.w = mk({ src: '/dir/page.html' }).contentWindow; fr.late = mk({ srcdoc: 'x' }); 0");
    idle(&mut p);
    ev(&mut p, "w.history.pushState(1, '', '/z/y/'); const i = w.document.createElement('iframe'); w.document.body.append(i); fr.inner = i; 0");
    idle(&mut p);
    let got = lines(ev(&mut p, "history.pushState(1, '', '/top/'); w.history.pushState(1, '', '/last/'); all()"));
    assert_eq!(got[4..], ["late /p/q/ /p/q/rel", "inner /z/y/ /z/y/rel"]);
}
