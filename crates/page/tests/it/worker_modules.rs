//! Модули в выделенном воркере: `new Worker(url, {type: 'module'})`, граф и его запросы, `import()` в
//! классическом и модульном воркере, `import.meta.url`, `importScripts`, ошибки загрузки и исполнения,
//! порядок сообщений. Ожидания — поведение Chrome 157.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use untra_page::{
    CredentialsMode, Destination, LoadOptions, Page, Reply, Request, RequestMode, ResourceLoader, Response, RunLimits, Url,
};

const JS: &str = "content-type: text/javascript";

/// Ответ: заголовки (`имя: значение`), `location: URL` — ответ по другому URL цепочки; тело.
type Route = (&'static [&'static str], &'static str);

#[derive(Default)]
struct MemLoader {
    routes: HashMap<String, Route>,
    log: Mutex<Vec<Request>>,
    /// Запросы на `…/hold/…` ждут ответа теста.
    held: Mutex<Vec<Reply>>,
}

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        self.log.lock().unwrap().push(request.clone());
        if request.url.path().contains("/hold/") {
            self.held.lock().unwrap().push(reply);
            return;
        }
        let (status, headers, body) = match self.routes.get(request.url.as_str()) {
            Some((h, b)) => (200, *h, *b),
            None => (404, &[JS][..], "postMessage('404 executed')"),
        };
        let headers: Vec<(String, String)> =
            headers.iter().filter_map(|h| h.split_once(": ")).map(|(n, v)| (n.to_string(), v.to_string())).collect();
        let moved = headers.iter().find(|(n, _)| n == "location").map(|(_, u)| Url::parse(u).expect("URL"));
        reply.send(Ok(Response {
            nav: None,
            status,
            redirects: moved.iter().map(|_| request.url.clone()).collect(),
            url: moved.unwrap_or(request.url),
            headers,
            // Байты Latin-1: тело не в UTF-8 задаётся символами U+0080–U+00FF.
            body: body.chars().flat_map(|c| u8::try_from(u32::from(c)).map_or_else(|_| c.to_string().into_bytes(), |b| vec![b])).collect(),
            status_text: String::new(),
            tainting: Default::default(),
        }));
    }
}

impl MemLoader {
    fn request(&self, url: &str) -> Request {
        self.log.lock().unwrap().iter().find(|r| r.url.as_str() == url).cloned().unwrap_or_else(|| panic!("нет запроса {url}"))
    }
}

fn load(routes: &[(&str, Route)]) -> (Page, Arc<MemLoader>) {
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
    let loader =
        Arc::new(MemLoader { routes: routes.iter().map(|(u, r)| (u.to_string(), *r)).collect(), ..Default::default() });
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/dir/page.html").expect("URL")),
        profile: Some(Arc::new(profile)),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    idle(&mut p);
    (p, loader)
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Исполняет `create` (объявляет `w`) и возвращает сообщения воркера и события `error` у `Worker`:
/// `error` — простое событие, `error:текст:строка` — `ErrorEvent`.
fn run(p: &mut Page, create: &str) -> String {
    ev(
        p,
        &format!(
            "window.log = [];
             (() => {{
             const blob = (s, type = 'text/javascript') => URL.createObjectURL(new Blob([s], {{type}}));
             {create}
             w.onmessage = e => log.push(e.data);
             w.onerror = e => {{ log.push(e instanceof ErrorEvent ? `error:${{e.message}}:${{e.lineno}}` : 'error'); e.preventDefault(); }};
             window.w = w;
             }})()"
        ),
    );
    idle(p);
    ev(p, "log.join('|')")
}

/// Модульный воркер `w.js` с телом `main` и модулями `routes`.
fn module(main: Route, routes: &[(&str, Route)]) -> (String, Arc<MemLoader>) {
    let mut all = routes.to_vec();
    all.push(("https://a.test/dir/w.js", main));
    let (mut p, loader) = load(&all);
    (run(&mut p, "const w = new Worker('w.js', {type: 'module'});"), loader)
}

#[test]
fn module_worker_from_blob() {
    let (mut p, _) = load(&[]);
    assert_eq!(run(&mut p, "const w = new Worker(blob('postMessage(\"ok\")'), {type: 'module'});"), "ok");
}

#[test]
fn static_import_and_meta_url() {
    let (got, _) = module(
        (&[JS], "import {x} from './sub/x.js'; postMessage('got' + x); postMessage(import.meta.url + ' ' + location.href + ' ' + typeof this);"),
        &[
            ("https://a.test/dir/sub/x.js", (&[JS], "import {y} from '../y.js'; export const x = y + 2;")),
            ("https://a.test/dir/y.js", (&[JS], "export const y = 40;")),
        ],
    );
    assert_eq!(got, "got42|https://a.test/dir/w.js https://a.test/dir/w.js undefined");
}

#[test]
fn dynamic_import_in_classic_worker() {
    let (mut p, loader) = load(&[
        ("https://a.test/dir/sub/w.js", (&[JS], "import('./x.js').then(m => postMessage(m.x), e => postMessage(String(e)));")),
        ("https://a.test/dir/sub/x.js", (&[JS], "export const x = 42;")),
    ]);
    assert_eq!(run(&mut p, "const w = new Worker('sub/w.js');"), "42");
    let r = loader.request("https://a.test/dir/sub/x.js");
    assert_eq!((r.destination, r.mode, r.credentials), (Destination::Script, RequestMode::Cors, CredentialsMode::SameOrigin));
    assert_eq!((r.referrer.as_deref(), r.initiator.as_deref()), (Some("https://a.test/dir/sub/w.js"), Some("https://a.test")));
}

/// Политика заголовка ответа воркера действует на `import()` классического скрипта: своей у него нет.
#[test]
fn dynamic_import_uses_the_worker_policy() {
    let (mut p, loader) = load(&[
        ("https://a.test/dir/w.js", (&[JS, "referrer-policy: origin"], "import('./x.js').then(m => postMessage(m.x));")),
        ("https://a.test/dir/x.js", (&[JS], "export const x = 42;")),
    ]);
    assert_eq!(run(&mut p, "const w = new Worker('w.js');"), "42");
    assert_eq!(loader.request("https://a.test/dir/x.js").referrer.as_deref(), Some("https://a.test/"));
}

#[test]
fn dynamic_import_failures_reject() {
    let (mut p, _) = load(&[(
        "https://a.test/dir/w.js",
        (&[JS], "const t = s => import(s).catch(e => postMessage(`${e.name}: ${e.message}`)); t('./no.js').then(() => t('bare'));"),
    )]);
    assert_eq!(
        run(&mut p, "const w = new Worker('w.js');"),
        "TypeError: Failed to fetch dynamically imported module: https://a.test/dir/no.js|\
         TypeError: Failed to resolve module specifier 'bare'"
    );
}

/// Blink: корень — `same-origin`, зависимости — `cors` с назначением `worker`, `import()` — `script`;
/// учётные данные — `WorkerOptions.credentials`, реферер зависимости — импортирующий модуль.
#[test]
fn requests_of_the_graph() {
    for (option, mode) in [
        ("", CredentialsMode::SameOrigin),
        (", credentials: 'include'", CredentialsMode::Include),
        (", credentials: 'omit'", CredentialsMode::Omit),
    ] {
        let (mut p, loader) = load(&[
            ("https://a.test/dir/w.js", (&[JS], "import './x.js'; import('./z.js').then(() => postMessage('z'));")),
            ("https://a.test/dir/x.js", (&[JS], "import './y.js';")),
            ("https://a.test/dir/y.js", (&[JS], "")),
            ("https://a.test/dir/z.js", (&[JS], "")),
        ]);
        assert_eq!(run(&mut p, &format!("const w = new Worker('w.js', {{type: 'module'{option}}});")), "z");
        for (file, destination, request_mode, referrer) in [
            ("w.js", Destination::Worker, RequestMode::SameOrigin, "page.html"),
            ("x.js", Destination::Worker, RequestMode::Cors, "w.js"),
            ("y.js", Destination::Worker, RequestMode::Cors, "x.js"),
            ("z.js", Destination::Script, RequestMode::Cors, "w.js"),
        ] {
            let r = loader.request(&format!("https://a.test/dir/{file}"));
            assert_eq!((r.destination, r.mode, r.credentials), (destination, request_mode, mode), "{file}{option}");
            assert_eq!(r.referrer, Some(format!("https://a.test/dir/{referrer}")), "{file}{option}");
        }
        let count = loader.log.lock().unwrap().iter().filter(|r| r.url.path().ends_with("w.js")).count();
        assert_eq!(count, 1, "главный скрипт запрошен один раз");
    }
}

/// Политика реферера: заголовок ответа главного скрипта — у воркера, заголовок модуля — у его потомков.
#[test]
fn referrer_policy_of_responses() {
    const NONE: &[&str] = &[JS, "referrer-policy: no-referrer"];
    const ORIGIN: &[&str] = &[JS, "referrer-policy: origin"];
    let (got, loader) = module(
        (NONE, "import './x.js'; postMessage('ok');"),
        &[
            ("https://a.test/dir/x.js", (ORIGIN, "import './y.js';")),
            ("https://a.test/dir/y.js", (&[JS], "")),
        ],
    );
    assert_eq!(got, "ok");
    assert_eq!(loader.request("https://a.test/dir/x.js").referrer, None);
    assert_eq!(loader.request("https://a.test/dir/y.js").referrer.as_deref(), Some("https://a.test/"));
}

/// Граф конструктора идёт от имени создателя, `import()` — от имени воркера: политика реферера модулей без
/// своей.
#[test]
fn graph_uses_the_creator_policy() {
    let (mut p, loader) = load(&[
        ("https://a.test/dir/w.js", (&[JS], "import './x.js'; import('./z.js').then(() => postMessage('z'));")),
        ("https://a.test/dir/x.js", (&[JS], "")),
        ("https://a.test/dir/z.js", (&[JS], "")),
    ]);
    ev(&mut p, "document.head.innerHTML = '<meta name=referrer content=origin>'");
    assert_eq!(run(&mut p, "const w = new Worker('w.js', {type: 'module'});"), "z");
    let referrer = |file: &str| loader.request(&format!("https://a.test/dir/{file}")).referrer;
    assert_eq!(referrer("w.js").as_deref(), Some("https://a.test/"));
    assert_eq!(referrer("x.js").as_deref(), Some("https://a.test/"));
    assert_eq!(referrer("z.js").as_deref(), Some("https://a.test/dir/w.js"));
}

/// Граф не загружен, не разобран или не связан — простое событие `error`, ничего не исполнено.
#[test]
fn broken_graph_fires_plain_error() {
    const HTML: &[&str] = &["content-type: text/html"];
    for (what, main, routes) in [
        ("зависимость 404", (&[JS][..], "import './no.js'; postMessage('run');"), &[][..]),
        ("MIME зависимости", (&[JS], "import './x.js'; postMessage('run');"), &[("https://a.test/dir/x.js", (HTML, "postMessage('x')"))]),
        ("MIME главного", (HTML, "postMessage('run')"), &[]),
        ("разбор главного", (&[JS], "postMessage('run'); }"), &[]),
        ("разбор зависимости", (&[JS], "import './x.js'; postMessage('run');"), &[("https://a.test/dir/x.js", (&[JS], "}"))]),
        ("связывание", (&[JS], "import {no} from './x.js'; postMessage('run');"), &[("https://a.test/dir/x.js", (&[JS], ""))]),
        ("чужой редирект", (&[JS, "location: https://b.test/w.js"], "postMessage('run')"), &[]),
    ] {
        assert_eq!(module(main, routes).0, "error", "{what}");
    }
    let (mut p, _) = load(&[]);
    assert_eq!(run(&mut p, "const w = new Worker('gone.js', {type: 'module'});"), "error", "главный 404");
    assert_eq!(run(&mut p, "const w = new Worker(blob('postMessage(1)', ''), {type: 'module'});"), "error", "blob: без типа");
}

/// Ошибка исполнения — отчёт об исключении (`ErrorEvent`); воркер жив и получает сообщения.
#[test]
fn runtime_error_is_reported() {
    let (mut p, _) = load(&[("https://a.test/dir/w.js", (&[JS], "onmessage = e => postMessage(e.data);\nthrow new Error('boom');"))]);
    assert_eq!(
        run(&mut p, "const w = new Worker('w.js', {type: 'module'}); w.postMessage('alive');"),
        "error:Uncaught Error: boom:2|alive"
    );
}

/// Сообщения ждут исполнения графа и приходят по порядку; `await` верхнего уровня их не держит.
#[test]
fn messages_wait_for_evaluation() {
    let (mut p, _) = load(&[
        (
            "https://a.test/dir/w.js",
            (&[JS], "import './x.js'; postMessage('run'); onmessage = e => postMessage(e.data); await new Promise(r => setTimeout(r, 50)); postMessage('after');"),
        ),
        ("https://a.test/dir/x.js", (&[JS], "postMessage('x');")),
    ]);
    assert_eq!(
        run(&mut p, "const w = new Worker('w.js', {type: 'module'}); w.postMessage(1); w.postMessage(2);"),
        "x|run|1|2|after"
    );
}

/// Завершение воркера отменяет начатую загрузку графа и `import()`, ответ на неё новых запросов не вызывает.
#[test]
fn terminated_worker_cancels_the_graph() {
    for (create, main, end) in [
        ("new Worker('w.js', {type: 'module'})", "import './hold/x.js';", "w.terminate()"),
        ("new Worker('w.js')", "import('./hold/x.js');", "w.terminate()"),
        ("new Worker('w.js', {type: 'module'})", "import('./hold/x.js'); close();", ""),
    ] {
        let (mut p, loader) = load(&[("https://a.test/dir/w.js", (&[JS], main)), ("https://a.test/dir/hold/next.js", (&[JS], ""))]);
        ev(&mut p, &format!("window.w = {create};"));
        let until = |what: &str, ok: &dyn Fn(&[Reply]) -> bool| {
            let t = Instant::now();
            while !ok(&loader.held.lock().unwrap()) {
                assert!(t.elapsed() < Duration::from_secs(5), "{main} {end}: {what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        until("нет запроса", &|h| h.len() == 1);
        ev(&mut p, end);
        until("загрузка не отменена", &|h| h[0].is_cancelled());
        let reply = loader.held.lock().unwrap().remove(0);
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![("content-type".into(), "text/javascript".into())],
            body: b"import './next.js';".to_vec(),
            url: Url::parse("https://a.test/dir/hold/x.js").expect("URL"),
            redirects: Vec::new(),
            status_text: String::new(),
            tainting: Default::default(),
        }));
        idle(&mut p);
        let next = loader.log.lock().unwrap().iter().any(|r| r.url.path().ends_with("next.js"));
        assert!(!next, "{main} {end}: запрос после завершения");
    }
}

#[test]
fn import_scripts_in_module_worker_throws() {
    let (got, loader) = module(
        (&[JS], "try { importScripts('x.js'); } catch (e) { postMessage(`${e.constructor.name}: ${e.message}`); }"),
        &[("https://a.test/dir/x.js", (&[JS], "postMessage('x')"))],
    );
    assert_eq!(
        got,
        "TypeError: Failed to execute 'importScripts' on 'WorkerGlobalScope': Module scripts don't support importScripts()."
    );
    assert_eq!(loader.log.lock().unwrap().iter().filter(|r| r.url.path().ends_with("x.js")).count(), 0);
}

/// `import()` скрипта `importScripts`: база — его URL; у скрипта другого происхождения — `about:blank`.
#[test]
fn dynamic_import_from_imported_scripts() {
    const T: &str = "import('./x.js').then(m => postMessage(m.x), e => postMessage(`${e.name}: ${e.message}`));";
    for (src, want) in [
        ("importScripts('sub/i.js')", "42"),
        (
            "importScripts('https://b.test/i.js')",
            "TypeError: Failed to resolve module specifier './x.js'. The base URL is about:blank because import() is called from a CORS-cross-origin script.",
        ),
    ] {
        let (mut p, _) = load(&[
            ("https://a.test/dir/w.js", (&[JS], src)),
            ("https://a.test/dir/sub/i.js", (&[JS], T)),
            ("https://a.test/dir/sub/x.js", (&[JS], "export const x = 42;")),
            ("https://b.test/i.js", (&[JS], T)),
            ("https://b.test/x.js", (&[JS], "export const x = 'b';")),
        ]);
        assert_eq!(run(&mut p, "const w = new Worker('w.js');"), want, "{src}");
    }
}

#[test]
fn nested_module_worker() {
    let (got, loader) = module(
        (&[JS], "const w = new Worker('sub/n.js', {type: 'module'}); w.onmessage = e => postMessage('n' + e.data); w.postMessage(1);"),
        &[
            ("https://a.test/dir/sub/n.js", (&[JS], "import {x} from './x.js'; onmessage = e => postMessage(e.data + x);")),
            ("https://a.test/dir/sub/x.js", (&[JS], "export const x = 41;")),
        ],
    );
    assert_eq!(got, "n42");
    let r = loader.request("https://a.test/dir/sub/n.js");
    assert_eq!((r.destination, r.mode), (Destination::Worker, RequestMode::SameOrigin));
}

/// После редиректа `location` и `import.meta.url` — URL ответа, от него же — импорты.
#[test]
fn redirected_main_script() {
    let (got, _) = module(
        (&[JS, "location: https://a.test/new/w.js"], "import {x} from './x.js'; postMessage([x, import.meta.url, location.href].join());"),
        &[("https://a.test/new/x.js", (&[JS], "export const x = 1;"))],
    );
    assert_eq!(got, "1,https://a.test/new/w.js,https://a.test/new/w.js");
}

/// Модули `data:` и `blob:` — без сети; у воркера `data:` непрозрачное происхождение, но зависимости
/// главного скрипта запрашивает создатель.
#[test]
fn local_schemes() {
    let (mut p, loader) = load(&[("https://a.test/dir/x.js", (&[JS], "export const x = 1;"))]);
    let got = run(
        &mut p,
        "const b = blob('export const b = 2'); const d = 'data:text/javascript,export const d = 3';
         const w = new Worker(blob(`import {b} from '${b}'; import {d} from '${d}'; import {x} from 'https://a.test/dir/x.js'; postMessage([x, b, d].join());`), {type: 'module'});",
    );
    assert_eq!(got, "1,2,3");
    let r = loader.request("https://a.test/dir/x.js");
    assert_eq!((r.initiator.as_deref(), r.referrer), (Some("https://a.test"), None));
    let got = run(
        &mut p,
        "const w = new Worker('data:text/javascript,' + encodeURIComponent(`import {x} from 'https://a.test/dir/x.js'; import('https://a.test/dir/x.js?d').catch(() => postMessage(x + origin));`), {type: 'module'});",
    );
    assert_eq!(got, "1null", "у `import()` ответа нет — 404");
    let last = loader.log.lock().unwrap().iter().rfind(|r| r.url.path().ends_with("/x.js") && r.url.query().is_none()).cloned();
    assert_eq!(last.and_then(|r| r.initiator).as_deref(), Some("https://a.test"));
    assert_eq!(loader.request("https://a.test/dir/x.js?d").initiator.as_deref(), Some("null"));
}

/// `blob:` URL снят сразу после конструктора: Chrome 157 разрешает его в конструкторе и исполняет воркер.
#[test]
#[ignore = "долг web: запись реестра blob: нужна в конструкторе Worker, а чтения записи у untra-web нет (SPEC, «Долги воркеров»)"]
fn blob_url_revoked_after_the_constructor() {
    for options in ["{type: 'module'}", "{}"] {
        let (mut p, _) = load(&[]);
        let got = run(&mut p, &format!("const u = blob('postMessage(1)'); const w = new Worker(u, {options}); URL.revokeObjectURL(u);"));
        assert_eq!(got, "1", "{options}");
    }
}

/// Главный скрипт — в кодировке ответа (Blink `WorkerMainScriptLoader`), зависимости — всегда UTF-8.
#[test]
fn main_script_charset() {
    const LATIN: &[&str] = &["content-type: text/javascript; charset=windows-1252"];
    let (got, _) = module(
        (LATIN, "import {x} from './x.js'; postMessage(['\u{e9}', x].map(s => s.charCodeAt(0)).join());"),
        &[("https://a.test/dir/x.js", (LATIN, "export const x = '\u{e9}';"))],
    );
    assert_eq!(got, "233,65533");
}
