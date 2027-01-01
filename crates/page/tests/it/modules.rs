#![forbid(unsafe_code)]
//! Модульные скрипты окна (HTML «fetch a module script graph», Blink
//! `ScriptLoader` для `type=module`, `DocumentModulatorImpl`): порядок исполнения,
//! граф и карта модулей, карты импорта, `import()` из классических, `import.meta`,
//! запросы модулей, ошибки загрузки, разбора и связывания.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{
    CredentialsMode, Destination, LoadOptions, Page, Reply, Request, RequestMode, ResourceLoader, Response, RunLimits, RunOutcome,
    Url,
};

/// Ответ загрузчика в памяти.
#[derive(Clone)]
struct Route {
    status: u16,
    mime: &'static str,
    body: String,
    /// Задержка ответа (поток загрузчика); 0 — ответ прямо из `start`.
    delay_ms: u64,
}

fn js(body: &str, delay_ms: u64) -> Route {
    Route { status: 200, mime: "text/javascript", body: body.into(), delay_ms }
}

#[derive(Default)]
struct MemLoader {
    routes: HashMap<String, Route>,
    log: Mutex<Vec<Request>>,
}

impl MemLoader {
    fn urls(&self) -> Vec<String> {
        self.log.lock().unwrap().iter().map(|r| r.url.to_string()).collect()
    }

    fn request(&self, url: &str) -> Request {
        let url = Url::parse(DOC).unwrap().join(url).unwrap();
        self.log.lock().unwrap().iter().find(|r| r.url == url).cloned().expect("запрос")
    }
}

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        self.log.lock().unwrap().push(request.clone());
        let route = self.routes.get(request.url.as_str()).cloned().unwrap_or(Route {
            status: 404,
            mime: "text/html",
            body: String::new(),
            delay_ms: 0,
        });
        let send = move || {
            reply.send(Ok(Response {
                nav: None,
                status: route.status,
                headers: vec![("content-type".into(), route.mime.into())],
                body: route.body.into_bytes(),
                url: request.url.clone(),
                redirects: vec![],
                status_text: String::new(),
                tainting: Default::default(),
            }));
        };
        if route.delay_ms == 0 {
            send();
        } else {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(route.delay_ms));
                send();
            });
        }
    }
}

const DOC: &str = "https://a.test/dir/page.html";

/// Журнал: `log(x)`; события `load`/`error` элементов — слушатели захвата на
/// документе, готовность и события окна, ошибки окна.
const PRELUDE: &str = "<script>globalThis.log = []; \
    document.addEventListener('load', e => log.push('load ' + e.target.id), true); \
    document.addEventListener('error', e => log.push('error ' + e.target.id), true); \
    document.addEventListener('readystatechange', () => log.push('rs ' + document.readyState)); \
    document.addEventListener('DOMContentLoaded', () => log.push('DCL')); \
    addEventListener('load', () => log.push('win load')); \
    onerror = (m, f, l, c, e) => { log.push('onerror ' + m + ' @' + f + ':' + l + ':' + c + ' ' + (e && e.constructor.name)); };</script>";

fn page(routes: &[(&str, Route)], body: &str) -> (Page, Arc<MemLoader>) {
    let loader = Arc::new(MemLoader {
        routes: routes
            .iter()
            .map(|(u, r)| (Url::parse(DOC).unwrap().join(u).unwrap().to_string(), r.clone()))
            .collect(),
        log: Mutex::new(Vec::new()),
    });
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><body>{PRELUDE}{body}");
    (Page::load_with(html.as_bytes(), opts).expect("загрузка"), loader)
}

fn idle(p: &mut Page) {
    let lim = RunLimits {
        max_tasks: 10_000,
        max_time: Duration::from_secs(10),
    };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn log(p: &mut Page) -> String {
    p.evaluate("log.join(' | ')").unwrap()
}

/// Модуль от разборщика без `async` — после разбора, вместе с `defer` по порядку
/// документа (inline тоже), до `DOMContentLoaded`; зависимости — раньше
/// зависимого; `currentScript` модуля — `null`, `load` — только у внешнего;
/// `async` и вставленные из JS («force async») — по готовности графа,
/// задерживают `load` окна. `nomodule` не
/// исполняется и не загружается.
#[test]
fn order_defer_by_default_and_async() {
    let (mut p, loader) = page(
        &[
            ("c.js", js("log.push('C ' + document.readyState)", 80)),
            ("m.js", js("import './dep.js'; log.push('M ' + document.readyState + ' ' + document.currentScript)", 0)),
            ("dep.js", js("log.push('dep')", 120)),
            ("a.js", js("log.push('A')", 400)),
            ("no.js", js("log.push('nomodule')", 0)),
            ("ins.js", js("log.push('INS')", 250)),
        ],
        "<script id=c defer src=c.js></script>\
         <script id=m type=module src=m.js></script>\
         <script id=i type=module>log.push('I ' + document.currentScript)</script>\
         <script id=a type=module async src=a.js></script>\
         <script id=n nomodule src=no.js></script>\
         <script>log.push('S'); \
           for (const [id, src] of [['ins', 'ins.js'], ['ii', '']]) { \
             const s = document.createElement('script'); s.type = 'module'; s.id = id; \
             if (src) s.src = src; else s.textContent = \"log.push('II')\"; document.head.append(s); }</script>",
    );
    idle(&mut p);
    assert_eq!(
        log(&mut p),
        "S | rs interactive | II | C interactive | load c | dep | M interactive null | load m | I null | DCL | INS | load ins \
         | A | load a | rs complete | win load"
    );
    assert!(!loader.urls().iter().any(|u| u.ends_with("no.js")), "nomodule не загружается");
}

/// Карта модулей realm: один URL — одна загрузка и одна оценка на все графы,
/// `import()` получает тот же экземпляр. Top-level await: модуль после `await`
/// дожидается промиса, `load` элемента — после начала оценки.
#[test]
fn module_map_and_top_level_await() {
    let (mut p, loader) = page(
        &[
            ("shared.js", js("globalThis.evals = (globalThis.evals || 0) + 1; export const o = {};", 50)),
            ("x.js", js("import {o} from './shared.js'; globalThis.ox = o;", 0)),
            ("y.js", js("import {o} from './shared.js'; log.push('same ' + (o === ox));", 0)),
            ("tla.js", js("log.push('tla 1'); await new Promise(r => setTimeout(r, 30)); log.push('tla 2');", 0)),
        ],
        "<script id=x type=module src=x.js></script>\
         <script id=y type=module src=y.js></script>\
         <script id=t type=module src=tla.js></script>\
         <script type=module>log.push('after tla')</script>\
         <script>import('./shared.js').then(m => globalThis.dynO = m.o);</script>",
    );
    idle(&mut p);
    let l = log(&mut p);
    assert!(l.starts_with("rs interactive | load x | same true | load y | tla 1 | load t | after tla | DCL"), "{l}");
    assert_eq!(p.evaluate("String(dynO === ox) + ' ' + evals").unwrap(), "true 1");
    assert!(l.contains("tla 2"), "{l}");
    let shared = loader.urls().iter().filter(|u| u.ends_with("/shared.js")).count();
    assert_eq!(shared, 1, "{:?}", loader.urls());
}

/// Карта импорта: «голые» ключи и ключи-префиксы, области (scopes) по URL
/// ссылающегося модуля, `import.meta.url` и `import.meta.resolve`, `import()` из
/// классического скрипта по карте и относительно базового URL документа.
#[test]
fn import_map_and_import_meta() {
    let (mut p, _) = page(
        &[
            ("lib/index.js", js("export default 'idx'", 0)),
            ("lib/y.js", js("export default 'y'", 0)),
            ("lib/alt.js", js("export default 'alt'", 0)),
            ("s/z.js", js("import a from 'lib'; export default a;", 0)),
            ("https://a.test/base/dyn.js", js("export const v = import.meta.url;", 0)),
        ],
        "<script type=importmap>{\"imports\": {\"lib\": \"./lib/index.js\", \"lib/\": \"./lib/\"},\
          \"scopes\": {\"./s/\": {\"lib\": \"./lib/alt.js\"}}}</script>\
         <script type=module>import x from 'lib'; import y from 'lib/y.js'; import z from './s/z.js';\
           log.push([x, y, z, import.meta.url, import.meta.resolve('lib/q.js')].join(','));</script>\
         <base href='/base/'>\
         <script>import('./dyn.js').then(m => log.push('dyn ' + m.v));</script>",
    );
    idle(&mut p);
    let l = log(&mut p);
    assert!(l.contains("idx,y,alt,https://a.test/dir/page.html,https://a.test/dir/lib/q.js"), "{l}");
    assert!(l.contains("dyn https://a.test/base/dyn.js"), "{l}");
}

/// Запрос модуля: назначение `script`, режим `cors`, учётные данные
/// `same-origin` (`crossorigin=use-credentials` — `include`, наследуют
/// зависимости), реферер зависимости — URL ссылающегося модуля. Приоритет
/// модуля высокий и с `async` (без `async_or_defer`, у сканера и у графа): его
/// запрос — раньше классического `defer` выше по документу.
#[test]
fn module_requests() {
    let (mut p, loader) = page(
        &[
            ("k.js", js("", 0)),
            ("m.js", js("import './d.js';", 0)),
            ("d.js", js("", 0)),
            ("am.js", js("", 0)),
            ("https://b.test/c.js", js("import './e.js';", 0)),
            ("https://b.test/e.js", js("", 0)),
        ],
        "<script defer src=k.js></script>\
         <script type=module src=m.js></script>\
         <script type=module async src=am.js></script>\
         <script type=module crossorigin=use-credentials src='https://b.test/c.js'></script>",
    );
    idle(&mut p);
    let urls = loader.urls();
    let at = |u: &str| urls.iter().position(|x| x.ends_with(u)).expect(u);
    assert!(at("/am.js") < at("/k.js"), "{urls:?}");
    assert!(loader.request("k.js").async_or_defer);
    for u in ["m.js", "d.js", "am.js", "https://b.test/c.js", "https://b.test/e.js"] {
        assert!(!loader.request(u).async_or_defer, "{u}");
    }
    let m = loader.request("m.js");
    assert_eq!((m.destination, m.mode, m.credentials), (Destination::Script, RequestMode::Cors, CredentialsMode::SameOrigin));
    assert_eq!(m.referrer.as_deref(), Some(DOC));
    let d = loader.request("d.js");
    assert_eq!((d.mode, d.credentials), (RequestMode::Cors, CredentialsMode::SameOrigin));
    assert_eq!(d.referrer.as_deref(), Some("https://a.test/dir/m.js"));
    let e = loader.request("https://b.test/e.js");
    assert_eq!((e.mode, e.credentials), (RequestMode::Cors, CredentialsMode::Include));
    assert_eq!(e.referrer.as_deref(), Some("https://b.test/c.js"));
}

/// Ошибки: тип MIME не JavaScript и неудача зависимости — `error` элемента,
/// модуль не исполняется; ошибка связывания, «голый» спецификатор без карты и
/// исключение модуля другого происхождения (`cors`) — в `onerror` без
/// приглушения; неверный JSON карты импорта — `SyntaxError` в `onerror`;
/// `import()` несуществующего — отклонение `TypeError`.
#[test]
fn module_errors() {
    let (mut p, _) = page(
        &[
            ("mime.js", Route { status: 200, mime: "text/plain", body: "log.push('mime ran')".into(), delay_ms: 0 }),
            ("bad-dep.js", js("import './missing.js'; log.push('bad-dep ran')", 0)),
            ("ok.js", js("export const yes = 1;", 0)),
            ("https://b.test/t.js", js("\nthrow new Error('boom')", 0)),
        ],
        "<script type=importmap>{oops</script>\
         <script id=mime type=module src=mime.js></script>\
         <script id=dep type=module src=bad-dep.js></script>\
         <script id=link type=module>import {nope} from './ok.js';</script>\
         <script id=bare type=module>import 'nomap';</script>\
         <script id=cross type=module src='https://b.test/t.js'></script>\
         <script>import('./missing.js').catch(e => log.push('dyn ' + e.constructor.name + ': ' + e.message));</script>",
    );
    idle(&mut p);
    let l = log(&mut p);
    let has = |s: &str| assert!(l.contains(s), "нет «{s}» в {l}");
    has("onerror Uncaught SyntaxError");
    has("error mime");
    has("error dep");
    has(
        "onerror Uncaught SyntaxError: The requested module './ok.js' does not provide an export named 'nope' \
         @https://a.test/dir/page.html:",
    );
    has("onerror Uncaught TypeError: Failed to resolve module specifier \"nomap\"");
    has("onerror Uncaught Error: boom @https://b.test/t.js:2:");
    has("load cross");
    has("dyn TypeError: Failed to fetch dynamically imported module: https://a.test/dir/missing.js");
    assert!(!l.contains("ran"), "{l}");
    assert!(!l.contains("error link") && !l.contains("error bare"), "{l}");
}
