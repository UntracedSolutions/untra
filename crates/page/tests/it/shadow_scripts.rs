#![forbid(unsafe_code)]
//! Скрипты, `iframe`, пользовательские элементы и таблицы стилей в теневых деревьях: узел в тени
//! подключённого хозяина — подключён (Blink `Node::isConnected`, `ScriptLoader::PrepareScript`,
//! `HTMLFrameOwnerElement`, `ContainerNode::NotifyNodeInsertedInternal` — обход с учётом теней),
//! `document.currentScript` в тени — `null` (Blink `HTMLScriptElement::AsV8HTMLOrSVGScriptElement`).
//! Сценарии — по `shadow-dom/Document-prototype-currentScript.html` (WPT); весь вывод сверен с
//! Chrome 157 linux (`--headless --dump-dom`).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};

const SYNC: &str = r####"(() => { const d = document, out = []; const t = (n, f) => { try { out.push(n + ': ' + f()) } catch (e) { out.push(n + ': !' + e.name) } };
window.log = [];
const h1 = d.createElement('div'); const r1 = h1.attachShadow({mode: 'open'});
const s1 = d.createElement('script'); s1.textContent = "log.push('s1 ' + document.currentScript)"; r1.appendChild(s1);
t('detached', () => log.join());
d.body.appendChild(h1);
t('connected', () => log.join() + '|' + s1.isConnected);
const s2 = d.createElement('script'); s2.textContent = "log.push('s2 ' + document.currentScript)"; r1.appendChild(s2);
t('direct', () => log.join());
log.length = 0;
const h3 = d.createElement('div'); const r3 = h3.attachShadow({mode: 'closed'}); const inner = d.createElement('span'); r3.appendChild(inner);
const s3 = d.createElement('script'); s3.textContent = "log.push('inner shadow')"; inner.attachShadow({mode: 'open'}).appendChild(s3);
const s3s = d.createElement('script'); s3s.textContent = "log.push('shadow')"; r3.appendChild(s3s);
const s3l = d.createElement('script'); s3l.textContent = "log.push('light')"; h3.appendChild(s3l);
d.body.appendChild(h3);
t('order', () => log.join());
log.length = 0;
const h4 = d.createElement('div'); const r4 = h4.attachShadow({mode: 'open'}); const f = d.createElement('iframe');
let le = null; f.onload = e => { le = e; log.push('iframe load ' + e.target.nodeName); };
r4.appendChild(f);
t('iframe detached', () => [f.contentWindow, f.contentDocument, log.join()].join());
d.body.appendChild(h4);
t('iframe', () => [f.contentWindow !== null, f.contentDocument && f.contentDocument.URL, log.join(), window.length, window[0] === f.contentWindow].join());
t('load event after', () => [le.target, le.currentTarget, le.eventPhase].join());
h4.remove();
t('iframe removed', () => [f.contentWindow, window.length].join());
log.length = 0;
class XA extends HTMLElement { connectedCallback() { log.push('conn ' + this.id) } disconnectedCallback() { log.push('disc ' + this.id) } }
const h5 = d.createElement('div'); const r5 = h5.attachShadow({mode: 'open'}); const xa = d.createElement('x-shb'); xa.id = 'a'; r5.appendChild(xa);
const xb = d.createElement('x-shb'); xb.id = 'b'; h5.appendChild(xb);
d.body.appendChild(h5);
customElements.define('x-shb', XA);
t('upgrade', () => [xa instanceof XA, xb instanceof XA, log.join()].join());
log.length = 0;
h5.remove(); d.body.appendChild(h5);
const xc = d.createElement('x-shb'); xc.id = 'c'; r5.appendChild(xc);
t('ce', () => log.join());
const div = d.createElement('div'); const ev = new Event('load'); div.dispatchEvent(ev);
const ev2 = new Event('foo'); div.dispatchEvent(ev2);
t('load target', () => [ev.target, ev2.target === div, ev.currentTarget, ev.eventPhase].join());
const doc2 = new Event('load'); d.body.appendChild(div); div.dispatchEvent(doc2);
t('load target connected', () => [doc2.target].join());
return out.join('\n') })()"####;

/// Вставка: обход с учётом теней (хозяин, его тень, затем дети), кадры и пользовательские элементы
/// в тени; цель события `load` узла после рассылки — `null` (и без теней).
#[test]
fn shadow_connected_sync() {
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", LoadOptions::DEFAULT).expect("загрузка");
    let out = p.evaluate(SYNC).expect("сценарий");
    assert_eq!(
        out,
        "detached: 
connected: s1 null|true
direct: s1 null,s2 null
order: inner shadow,shadow,light
iframe detached: ,,
iframe: true,about:blank,iframe load IFRAME,0,false
load event after: ,,0
iframe removed: ,0
upgrade: true,true,conn a,conn b
ce: disc a,disc b,conn a,conn b,conn c
load target: ,true,,0
load target connected: "
    );
}

/// Замена детей хозяина (`textContent`, `replaceChildren`, `innerHTML`) снимает только кадры его
/// светлых детей: Blink `ChildFrameDisconnector::Disconnect` с `kDescendantsOnly`
/// (`core/dom/child_frame_disconnector.cc:28`) обходит детей корня, его тень не трогает.
#[test]
fn shadow_frame_survives_children_replace() {
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", LoadOptions::DEFAULT).expect("загрузка");
    let out = p
        .evaluate(
            r#"(() => { const d = document, log = [], out = [];
const h = d.createElement('div'); d.body.appendChild(h);
const s = d.createElement('iframe'); h.attachShadow({mode: 'open'}).appendChild(s);
const sw = s.contentWindow, sd = s.contentDocument;
sw.addEventListener('pagehide', () => log.push('s:pagehide')); sw.addEventListener('unload', () => log.push('s:unload'));
const light = n => { const f = d.createElement('iframe'); h.append(d.createElement('span'), f); const w = f.contentWindow;
  w.onpagehide = () => log.push(n + ':pagehide'); w.onunload = () => log.push(n + ':unload'); };
for (const [n, op] of [['text', () => { h.textContent = '' }], ['replace', () => h.replaceChildren()], ['html', () => { h.innerHTML = '<b>x</b>' }]]) {
  light(n); log.length = 0; op();
  out.push(n + ': ' + log.join() + '|' + [s.contentWindow === sw, s.contentDocument === sd, sd.defaultView === sw, sw.closed, s.isConnected, h.childNodes.length].join());
}
return out.join('\n') })()"#,
        )
        .expect("сценарий");
    assert_eq!(
        out,
        "text: text:pagehide,text:unload|true,true,true,false,true,0
replace: replace:pagehide,replace:unload|true,true,true,false,true,0
html: html:pagehide,html:unload|true,true,true,false,true,1"
    );
}

/// Порядок выгрузки кадров при удалении хозяина: Blink `ChildFrameDisconnector::CollectFrameOwners`
/// (`core/dom/child_frame_disconnector.cc:42-46`) — сначала светлые потомки узла, затем его тень;
/// так же — дочерние кадры документа снимаемого кадра (`LocalFrame::DetachChildren`,
/// `core/frame/local_frame.cc:1026`): кадр выгружается раньше своих дочерних.
#[test]
fn shadow_frame_unload_order() {
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", LoadOptions::DEFAULT).expect("загрузка");
    let out = p
        .evaluate(
            r#"(() => { const log = [];
const watch = (n, f) => { const w = f.contentWindow; w.onpagehide = () => log.push(n + ':pagehide'); w.onunload = () => log.push(n + ':unload'); };
const host = (d, n) => { const h = d.createElement('div'); d.body.appendChild(h);
  const s = d.createElement('iframe'); h.attachShadow({mode: 'open'}).appendChild(s); watch(n + 's', s);
  const sp = d.createElement('span'); h.appendChild(sp); const l1 = d.createElement('iframe'); sp.appendChild(l1); watch(n + 'l1', l1);
  const l2 = d.createElement('iframe'); h.appendChild(l2); watch(n + 'l2', l2); return h; };
const h = host(document, 'h');
h.remove();
const first = log.join(); log.length = 0;
const x = document.createElement('iframe'); document.body.appendChild(x); watch('x', x);
host(x.contentDocument, 'x');
x.remove();
return first + '\n' + log.join() })()"#,
        )
        .expect("сценарий");
    assert_eq!(
        out,
        "hl1:pagehide,hl1:unload,hl2:pagehide,hl2:unload,hs:pagehide,hs:unload
x:pagehide,x:unload,xl1:pagehide,xl1:unload,xl2:pagehide,xl2:unload,xs:pagehide,xs:unload"
    );
}

/// Внешний скрипт и `link rel=stylesheet`: ответ по расширению пути.
struct Server;

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let (ty, body): (&str, &[u8]) = match request.url.path() {
            "/x.js" => ("text/javascript", b"log.push('ext ' + document.currentScript);"),
            _ => ("text/css", b"p { color: red }"),
        };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![("content-type".into(), ty.into())],
            body: body.to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
        }));
    }
}

/// Внешний скрипт в тени исполняется (`currentScript` — `null`) и даёт `load`; таблица стилей в
/// тени подключённого хозяина загружается и даёт `load`, в тени отсоединённого — нет; `load` окна
/// ждёт обе загрузки.
#[test]
fn shadow_connected_loads() {
    let html = "<!DOCTYPE html><body><script>\
        window.log = [];\
        const h = document.createElement('div'); const r = h.attachShadow({mode: 'open'});\
        const s = document.createElement('script'); s.src = 'x.js'; s.onload = () => log.push('script load'); r.appendChild(s);\
        const l = document.createElement('link'); l.rel = 'stylesheet'; l.href = 'ok.css'; l.onload = () => log.push('link load'); r.appendChild(l);\
        const d = document.createElement('link'); d.rel = 'stylesheet'; d.href = 'ok.css'; d.onload = () => log.push('detached load');\
        document.createElement('div').attachShadow({mode: 'open'}).appendChild(d);\
        document.body.appendChild(h);\
        window.onload = () => document.documentElement.setAttribute('data-out', log.sort().join());\
        </script>";
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        loader: Some(Arc::new(Server)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    let out = p.evaluate("document.documentElement.getAttribute('data-out')").expect("итог");
    assert_eq!(out, "ext null,link load,script load");
}
