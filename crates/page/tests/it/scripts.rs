#![forbid(unsafe_code)]
//! Внешние скрипты и загрузка документа через загрузчик в памяти (ADR 025):
//! порядок обычных, `defer` и `async`, события `load`/`error` элемента и окна,
//! ошибки сети, статуса и типа, приглушение ошибок, запросы, редирект документа.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{
    CredentialsMode, Destination, LoadError, LoadOptions, Page, Reply, Request, RequestMode, ResourceLoader, Response, RunLimits,
    RunOutcome, Url,
};

/// Ответ загрузчика в памяти.
#[derive(Clone)]
struct Route {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
    /// Задержка ответа (поток загрузчика); 0 — ответ прямо из `start`.
    delay_ms: u64,
    /// Редирект на этот путь (итоговый URL ответа).
    redirect: Option<String>,
    /// Ошибка сети.
    fail: bool,
    /// Ручка отбрасывается без ответа.
    drop: bool,
}

fn js(body: &str, delay_ms: u64) -> Route {
    Route {
        status: 200,
        headers: vec![("content-type".into(), "text/javascript".into())],
        body: body.into(),
        delay_ms,
        redirect: None,
        fail: false,
        drop: false,
    }
}

#[derive(Default)]
struct MemLoader {
    routes: HashMap<String, Route>,
    log: Mutex<Vec<Request>>,
}

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        self.log.lock().unwrap().push(request.clone());
        let Some(route) = self.routes.get(request.url.as_str()).cloned() else {
            reply.send(Ok(Response {
                nav: None,
                status: 404,
                headers: vec![],
                body: vec![],
                url: request.url,
                redirects: vec![],
                status_text: String::new(),
                tainting: Default::default(),
            }));
            return;
        };
        let send = move || {
            if route.drop {
                drop(reply);
                return;
            }
            if route.fail {
                reply.send(Err(LoadError("net::ERR_CONNECTION_REFUSED".into())));
                return;
            }
            let (url, redirects) = match &route.redirect {
                Some(to) => (request.url.join(to).unwrap(), vec![request.url.clone()]),
                None => (request.url.clone(), vec![]),
            };
            reply.send(Ok(Response {
                nav: None,
                status: route.status,
                headers: route.headers,
                body: route.body.into_bytes(),
                url,
                redirects,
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
/// документе (`load` элемента до окна не доходит), готовность и события окна.
const PRELUDE: &str = "<script>globalThis.log = []; \
    document.addEventListener('load', e => log.push('load ' + e.target.id), true); \
    document.addEventListener('error', e => log.push('error ' + e.target.id), true); \
    document.addEventListener('readystatechange', () => log.push('rs ' + document.readyState)); \
    document.addEventListener('DOMContentLoaded', () => log.push('DCL')); \
    addEventListener('load', () => log.push('win load'));</script>";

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

/// Блокирующие — по порядку документа вместе с inline, `defer` — после разбора
/// до `DOMContentLoaded` по порядку, `async` — по готовности; `load` окна ждёт
/// `async` и приходит отдельной задачей после него.
#[test]
fn order_blocking_defer_async() {
    let (mut p, _) = page(
        &[
            ("a.js", js("log.push('A ' + document.readyState)", 250)),
            ("d1.js", js("log.push('D1 ' + document.readyState)", 0)),
            ("d2.js", js("log.push('D2')", 50)),
            ("x.js", js("log.push('X'); setTimeout(() => log.push('X timeout'))", 600)),
        ],
        "<script id=d1 defer src=d1.js></script>\
         <script id=a src=a.js></script>\
         <script id=x async src=x.js></script>\
         <script id=d2 defer src=d2.js></script>\
         <script id=m src=missing.js></script>\
         <script id=i2>log.push('I2 ' + document.readyState)</script>",
    );
    assert_eq!(log(&mut p), "", "до доставок исполнено только то, что не ждёт сеть");
    idle(&mut p);
    assert_eq!(
        log(&mut p),
        "A loading | load a | error m | I2 loading | rs interactive | D1 interactive | load d1 | D2 | load d2 | DCL \
         | X | load x | X timeout | rs complete | win load"
    );
}

/// `async`, загруженный раньше блокирующего перед ним, исполняется не раньше,
/// чем разборщик дойдёт до элемента (HTML «prepare the script element»), —
/// отдельной задачей (Blink `ScriptRunner`), после `DOMContentLoaded`, если
/// разбор кончился синхронно. Разбор после внешнего блокирующего продолжается
/// задачей: таймер 0 мс из него срабатывает раньше следующего скрипта.
#[test]
fn async_first_and_yield_after_external() {
    let (mut p, _) = page(
        &[
            ("a.js", js("log.push('A'); setTimeout(() => log.push('A timeout'))", 200)),
            ("x.js", js("log.push('X')", 0)),
        ],
        "<script id=a src=a.js></script>\
         <script id=x async defer src=x.js></script>\
         <script>log.push('I2'); setTimeout(() => log.push('I2 timeout'))</script>",
    );
    idle(&mut p);
    assert_eq!(
        log(&mut p),
        "A | load a | A timeout | I2 | rs interactive | DCL | X | load x | I2 timeout | rs complete | win load"
    );
}

/// Ошибки: сеть, статус не «ok», отброшенный запрос, тип `image/*`, `nosniff` с
/// не-JS типом — событие `error`, скрипт не исполняется; `text/plain` без
/// `nosniff` исполняется. Ошибки не мешают `load` окна.
#[test]
fn load_errors() {
    let with = |r: Route, f: &dyn Fn(&mut Route)| {
        let mut r = r;
        f(&mut r);
        r
    };
    let base = js("log.push('ran ' + document.currentScript)", 0);
    let (mut p, _) = page(
        &[
            ("net.js", with(base.clone(), &|r| r.fail = true)),
            ("500.js", with(base.clone(), &|r| r.status = 500)),
            ("drop.js", with(base.clone(), &|r| r.drop = true)),
            ("png.js", with(base.clone(), &|r| r.headers = vec![("Content-Type".into(), "image/png".into())])),
            (
                "sniff.js",
                with(base.clone(), &|r| {
                    r.headers = vec![
                        ("content-type".into(), "text/plain".into()),
                        ("x-content-type-options".into(), "nosniff".into()),
                    ]
                }),
            ),
            ("plain.js", with(js("log.push('plain')", 5), &|r| r.headers = vec![("content-type".into(), "text/plain".into())])),
        ],
        "<script id=net src=net.js></script>\
         <script id=500 src=500.js></script>\
         <script id=drop async src=drop.js></script>\
         <script id=png src=png.js></script>\
         <script id=sniff defer src=sniff.js></script>\
         <script id=plain src=plain.js></script>",
    );
    idle(&mut p);
    let l = log(&mut p);
    // `async` drop загружен первым, но исполняется после того, как разборщик его вставил.
    assert!(l.starts_with("error net | error 500 | error png | error drop | plain | load plain | rs interactive | error sniff | DCL"), "{l}");
    assert!(l.ends_with("rs complete | win load"), "{l}");
}

/// Типы: `text/plain`, тип с параметрами, `nomodule`, `language="vbscript"` —
/// не исполняются (и не загружаются; модули — `modules.rs`); `language`
/// JavaScript, тип с пробелами и регистром, пустой тип — исполняются. Пустой и
/// неразборный `src` — `error` задачей элемента после `load` окна (сверено с
/// Chrome 157).
#[test]
fn script_types_and_bad_src() {
    let (mut p, loader) = page(
        &[("m.js", js("log.push('module!')", 0))],
        "<script type=text/plain>log.push('plain')</script>\
         <script type='text/javascript; charset=utf-8'>log.push('params')</script>\
         <script nomodule>log.push('nomodule')</script>\
         <script nomodule src=m.js></script>\
         <script language=vbscript>log.push('vb')</script>\
         <script language=javascript>log.push('lang')</script>\
         <script type=' TEXT/JavaScript '>log.push('ws-case')</script>\
         <script type='' language=vbscript>log.push('empty type')</script>\
         <script type=text/jscript>log.push('jscript')</script>\
         <script id=e src=''></script>\
         <script id=b src='http://[bad'></script>\
         <script>setTimeout(() => log.push('timeout'))</script>",
    );
    idle(&mut p);
    assert_eq!(
        log(&mut p),
        "lang | ws-case | empty type | jscript | rs interactive | DCL | rs complete | win load | error e | error b | timeout"
    );
    // Скриптов не запрашивается (`nomodule` не загружается); единственный запрос — значок вкладки,
    // его браузер запрашивает после `load` (ADR 102).
    let paths: Vec<String> = loader.log.lock().unwrap().iter().map(|r| r.url.path().to_owned()).collect();
    assert_eq!(paths, ["/favicon.ico"], "nomodule не загружается");
}

/// Запрос скрипта: назначение, режим, `Referer` (`strict-origin-when-cross-origin`)
/// и инициатор; URL — относительно базового URL документа.
#[test]
fn requests() {
    let (mut p, loader) = page(
        &[
            ("https://a.test/base/s.js", js("", 0)),
            ("https://b.test/x.js", js("", 0)),
            ("http://c.test/y.js", js("", 0)),
        ],
        "<base href='/base/'><script src=s.js></script>\
         <script src='https://b.test/x.js'></script><script src='http://c.test/y.js'></script>",
    );
    idle(&mut p);
    let reqs = loader.log.lock().unwrap().clone();
    type Seen = (String, Destination, RequestMode, Option<String>, Option<String>);
    let got: Vec<Seen> = reqs
        .into_iter()
        .map(|r| (r.url.to_string(), r.destination, r.mode, r.referrer, r.initiator))
        .collect();
    let s = |x: &str| Some(x.to_string());
    assert_eq!(
        got,
        vec![
            ("https://a.test/base/s.js".into(), Destination::Script, RequestMode::NoCors, s(DOC), s("https://a.test")),
            ("https://b.test/x.js".into(), Destination::Script, RequestMode::NoCors, s("https://a.test/"), s("https://a.test")),
            ("http://c.test/y.js".into(), Destination::Script, RequestMode::NoCors, None, s("https://a.test")),
            // Значок вкладки — браузер после `load` (ADR 102), как изображение документа.
            ("https://a.test/favicon.ico".into(), Destination::Favicon, RequestMode::NoCors, s(DOC), s("https://a.test")),
        ]
    );
}

/// Начало загрузок: блокирующие — по порядку документа, затем `async` и
/// `defer` (тоже по порядку документа), как у Chrome; признак `async`/`defer`
/// и учётные данные классического скрипта (`include`) — в запросе.
#[test]
fn request_start_order() {
    let (mut p, loader) = page(
        &[
            ("https://a.test/d1.js", js("", 0)),
            ("https://a.test/s1.js", js("", 0)),
            ("https://a.test/a1.js", js("", 0)),
            ("https://a.test/s2.js", js("", 0)),
            ("https://a.test/d2.js", js("", 0)),
        ],
        "<script defer src=/d1.js></script><script src=/s1.js></script>\
         <script async src=/a1.js></script><script src=/s2.js></script><script defer src=/d2.js></script>",
    );
    idle(&mut p);
    let reqs = loader.log.lock().unwrap().clone();
    let got: Vec<(String, bool, CredentialsMode)> =
        reqs.into_iter().map(|r| (r.url.path().to_string(), r.async_or_defer, r.credentials)).collect();
    let inc = CredentialsMode::Include;
    assert_eq!(
        got,
        vec![
            ("/s1.js".into(), false, inc),
            ("/s2.js".into(), false, inc),
            ("/d1.js".into(), true, inc),
            ("/a1.js".into(), true, inc),
            ("/d2.js".into(), true, inc),
            // Значок вкладки — браузер после `load` (ADR 102).
            ("/favicon.ico".into(), false, inc),
        ]
    );
}

/// Имя ресурса внешнего скрипта — URL ответа (`ErrorEvent.filename`, `stack`);
/// ответ другого происхождения (и редирект через другое) — HTML «muted errors»:
/// `Script error.`, пустое имя, 0, 0, `null`.
#[test]
fn error_location_and_muted_errors() {
    let thrower = "\n\n  throw new Error('boom')";
    let mut redirected = js(thrower, 0);
    redirected.redirect = Some("https://b.test/final.js".into());
    let (mut p, _) = page(
        &[
            ("same.js", js(thrower, 0)),
            ("https://b.test/cross.js", js(thrower, 0)),
            ("hop.js", redirected),
        ],
        "<script>onerror = (m, f, l, c, e) => { log.push([m, f, l, c, e === null ? 'null' : typeof e].join(',')); };</script>\
         <script src=same.js></script>\
         <script src='https://b.test/cross.js'></script>\
         <script src=hop.js></script>",
    );
    idle(&mut p);
    let l = log(&mut p);
    let lines: Vec<&str> = l.split(" | ").filter(|x| !x.starts_with("load")).collect();
    assert_eq!(lines[0], "Uncaught Error: boom,https://a.test/dir/same.js,3,3,object", "{l}");
    assert_eq!(lines[1], "Script error.,,0,0,null", "{l}");
    assert_eq!(lines[2], "Script error.,,0,0,null", "{l}");
    // Стек ошибки — URL скрипта.
    drop(p);
    let (mut p, _) = page(
        &[("s.js", js("globalThis.st = new Error('x').stack", 0))],
        "<script src=s.js></script>",
    );
    idle(&mut p);
    assert_eq!(p.evaluate("st.split('\\n')[1].trim()").unwrap(), "at https://a.test/dir/s.js:1:17");
}

/// Без загрузчика каждый внешний скрипт — `error`; inline и `load` окна — как
/// обычно. Скрипт видит только разобранное до него. У `about:blank`
/// относительный `src` не разбирается — `error` задачей элемента после `load`.
#[test]
fn without_loader_and_visible_tree() {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(DOC).unwrap()),
        ..LoadOptions::DEFAULT
    };
    let html = format!(
        "<!DOCTYPE html><body>{PRELUDE}<script id=a src=a.js></script>\
         <script>log.push('I2 ' + !!document.getElementById('later'))</script>\
         <script id=later>log.push('later')</script><script>log.push('I3')</script>"
    );
    let mut p = Page::load_with(html.as_bytes(), opts).unwrap();
    idle(&mut p);
    assert_eq!(
        log(&mut p),
        "error a | I2 false | later | I3 | rs interactive | DCL | rs complete | win load"
    );
    drop(p);
    let mut p = Page::load_with(html.as_bytes(), LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT }).unwrap();
    idle(&mut p);
    assert_eq!(log(&mut p), "I2 false | later | I3 | rs interactive | DCL | rs complete | win load | error a");
}

/// `document.write` из внешнего блокирующего — в точку вставки сразу за ним
/// (виден до возврата); из `async` и `defer` — игнорируется (HTML
/// «ignore-destructive-writes counter»). Сверено с Chrome 157 (место `async`
/// зависит от доставки: здесь он готов раньше продолжения разбора задачей).
#[test]
fn write_from_external_scripts() {
    let (mut p, _) = page(
        &[
            (
                "as.js",
                js("document.write('<b id=aw></b>'); log.push('async wrote ' + !!document.getElementById('aw') + ' ' + document.readyState)", 0),
            ),
            (
                "e.js",
                js("log.push('E ' + !!document.getElementById('after')); document.write('<i id=w></i>'); log.push('E w ' + !!document.getElementById('w'))", 0),
            ),
            ("df.js", js("document.write('<b id=dw></b>'); log.push('defer wrote ' + !!document.getElementById('dw'))", 0)),
        ],
        "<script id=as async src=as.js></script><script id=e src=e.js></script>\
         <script>log.push('after ' + !!document.getElementById('w') + ' ' + document.getElementById('w').previousElementSibling.id)</script>\
         <p id=after></p><script id=df defer src=df.js></script>",
    );
    idle(&mut p);
    assert_eq!(
        log(&mut p),
        "E false | E w true | load e | async wrote false loading | load as | after true e | rs interactive \
         | defer wrote false | load df | DCL | rs complete | win load"
    );
    let ids = p.evaluate("[...document.body.children].slice(1).map(e => e.id || e.tagName).join()").unwrap();
    assert_eq!(ids, "as,e,w,SCRIPT,after,df");
}

/// Обработчики доставок держат элементы и окно через корни: сборки между
/// доставками ничего не теряют; страница уничтожается с незавершёнными
/// загрузками.
#[test]
fn deliveries_survive_gc_and_page_drop() {
    let (mut p, _) = page(
        &[("a.js", js("log.push('A')", 300)), ("x.js", js("log.push('X')", 50))],
        "<script id=a defer src=a.js></script><script id=x async src=x.js></script>",
    );
    for _ in 0..3 {
        p.collect_garbage();
    }
    idle(&mut p);
    p.collect_garbage();
    assert_eq!(log(&mut p), "rs interactive | X | load x | A | load a | DCL | rs complete | win load");
    drop(p);
    let (p, _) = page(&[("slow.js", js("", 300))], "<script src=slow.js></script>");
    drop(p);
}

/// Навигация: документ через загрузчик, URL документа — итоговый после
/// редиректа; подресурсы — относительно него.
#[test]
fn load_url_follows_redirect() {
    let mut doc = js("", 0);
    doc.body = "<!DOCTYPE html><title>t</title><script src=s.js></script>".into();
    doc.headers = vec![("content-type".into(), "text/html; charset=utf-8".into())];
    doc.redirect = Some("https://a.test/other/final.html".into());
    let loader = Arc::new(MemLoader {
        routes: [
            ("https://a.test/start".to_string(), doc),
            ("https://a.test/other/s.js".to_string(), js("globalThis.ok = location.href", 0)),
        ]
        .into_iter()
        .collect(),
        log: Mutex::new(Vec::new()),
    });
    let opts = LoadOptions {
        virtual_time: true,
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_url(Url::parse("https://a.test/start").unwrap(), opts).unwrap();
    idle(&mut p);
    assert_eq!(p.evaluate("ok + ' ' + document.URL + ' ' + document.title").unwrap(),
        "https://a.test/other/final.html https://a.test/other/final.html t");
    let first = loader.log.lock().unwrap()[0].clone();
    assert_eq!((first.destination, first.mode, first.referrer, first.initiator), (Destination::Document, RequestMode::Navigate, None, None));
    // Ошибка сети документа — ошибка навигации; без загрузчика — тоже.
    let mut bad = js("", 0);
    bad.fail = true;
    let loader = Arc::new(MemLoader {
        routes: [("https://a.test/x".to_string(), bad)].into_iter().collect(),
        log: Mutex::new(Vec::new()),
    });
    let opts = LoadOptions { loader: Some(loader), ..LoadOptions::DEFAULT };
    let e = Page::load_url(Url::parse("https://a.test/x").unwrap(), opts).err().unwrap();
    assert!(e.contains("ERR_CONNECTION_REFUSED"), "{e}");
    assert!(Page::load_url(Url::parse("https://a.test/x").unwrap(), LoadOptions::DEFAULT).is_err());
}
