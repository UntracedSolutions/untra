#![forbid(unsafe_code)]
//! Атрибуты запросов сканера предзагрузки (Blink `TokenPreloadScanner`,
//! `PreloadRequest::Start`) и забор предзагрузки основной загрузкой (Blink
//! `ResourceFetcher::MatchPreload`, `Resource::CanReuse`): `crossorigin`,
//! `referrerpolicy`, `integrity` у модулей, классических скриптов и
//! `link rel=modulepreload`; число запросов на ресурс.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{
    CredentialsMode, LoadOptions, Page, Reply, Request, RequestMode, ResourceLoader, Response, RunLimits, RunOutcome, Tainting,
    Url,
};

/// Загрузчик в памяти: каждый ответ — скрипт `body` по пути; ответ другого
/// происхождения в режиме `cors` — с пройденной проверкой CORS.
struct MemLoader {
    routes: Vec<(&'static str, &'static str)>,
    log: Mutex<Vec<Request>>,
}

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        self.log.lock().unwrap().push(request.clone());
        let body = self.routes.iter().find(|(p, _)| request.url.path() == *p).map_or("", |(_, b)| b);
        let cross = request.url.origin() != Url::parse(DOC).unwrap().origin();
        let tainting = match (cross, request.mode) {
            (false, _) => Tainting::Basic,
            (true, RequestMode::Cors) => Tainting::Cors,
            (true, _) => Tainting::Opaque,
        };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![("content-type".into(), "text/javascript".into())],
            body: body.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting,
        }));
    }
}

const DOC: &str = "https://a.test/dir/page.html";

fn page(routes: &[(&'static str, &'static str)], body: &str) -> (Page, Arc<MemLoader>) {
    let loader = Arc::new(MemLoader { routes: routes.to_vec(), log: Mutex::new(Vec::new()) });
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><body><script>globalThis.log = [];</script>{body}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits {
        max_tasks: 10_000,
        max_time: Duration::from_secs(10),
    };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    (p, loader)
}

type Seen = (String, RequestMode, CredentialsMode, Option<String>);

/// Запросы по порядку: URL, режим, учётные данные, `Referer`.
fn seen(loader: &MemLoader) -> Vec<Seen> {
    let log = loader.log.lock().unwrap();
    log.iter().map(|r| (r.url.to_string(), r.mode, r.credentials, r.referrer.clone())).collect()
}

fn s(x: &str) -> Option<String> {
    Some(x.to_string())
}

/// Значок вкладки: браузер запрашивает после `load` главного кадра как изображение документа
/// (`no-cors`, учётные данные, реферер по политике документа) — ADR 102.
fn favicon(referrer: &str) -> Seen {
    ("https://a.test/favicon.ico".into(), RequestMode::NoCors, CredentialsMode::Include, s(referrer))
}

/// Модуль: сканер строит запрос по `crossorigin` и `referrerpolicy` элемента, граф
/// забирает его ответ — ровно один запрос на модуль, модуль исполняется.
#[test]
fn module_one_request_with_attributes() {
    let (mut p, loader) = page(
        &[("/c.js", "log.push('c')"), ("/dir/r.js", "log.push('r')"), ("/n.js", "log.push('n')")],
        "<script type=module crossorigin=use-credentials src='https://b.test/c.js'></script>\
         <script type=module referrerpolicy=no-referrer src=r.js></script>\
         <script type=module crossorigin=anonymous referrerpolicy=origin src='https://b.test/n.js'></script>",
    );
    assert_eq!(
        seen(&loader),
        vec![
            ("https://b.test/c.js".into(), RequestMode::Cors, CredentialsMode::Include, s("https://a.test/")),
            ("https://a.test/dir/r.js".into(), RequestMode::Cors, CredentialsMode::SameOrigin, None),
            ("https://b.test/n.js".into(), RequestMode::Cors, CredentialsMode::SameOrigin, s("https://a.test/")),
            favicon(DOC),
        ]
    );
    assert_eq!(p.evaluate("log.join()").unwrap(), "c,r,n");
}

/// Классический скрипт: `crossorigin` — `cors` с учётными данными по значению,
/// `referrerpolicy` — политика запроса; разборщик забирает предзагрузку — один
/// запрос. Ошибка скрипта другого происхождения с пройденной проверкой CORS не
/// приглушается.
#[test]
fn classic_one_request_with_attributes() {
    let (mut p, loader) = page(
        &[
            ("/u.js", "log.push('u')"),
            ("/a.js", "log.push('a')"),
            ("/dir/r.js", "log.push('r')"),
            ("/dir/i.js", "log.push('i')"),
            ("/t.js", "throw new Error('boom')"),
        ],
        "<script>onerror = (m, f) => log.push(m + ' @' + f);</script>\
         <script crossorigin=use-credentials src='https://b.test/u.js'></script>\
         <script crossorigin src='https://b.test/a.js'></script>\
         <script referrerpolicy=no-referrer src=r.js></script>\
         <script integrity='sha256-x  sha384-y' src=i.js></script>\
         <script crossorigin src='https://b.test/t.js'></script>",
    );
    let cors = RequestMode::Cors;
    assert_eq!(
        seen(&loader),
        vec![
            ("https://b.test/u.js".into(), cors, CredentialsMode::Include, s("https://a.test/")),
            ("https://b.test/a.js".into(), cors, CredentialsMode::SameOrigin, s("https://a.test/")),
            ("https://a.test/dir/r.js".into(), RequestMode::NoCors, CredentialsMode::Include, None),
            ("https://a.test/dir/i.js".into(), RequestMode::NoCors, CredentialsMode::Include, s(DOC)),
            ("https://b.test/t.js".into(), cors, CredentialsMode::SameOrigin, s("https://a.test/")),
            favicon(DOC),
        ]
    );
    assert_eq!(p.evaluate("log.join()").unwrap(), "u,a,r,i,Uncaught Error: boom @https://b.test/t.js");
}

/// `link rel=modulepreload`: запрос модуля сканером (`cors`, учётные данные по
/// `crossorigin`), элемент `link` забирает его и кладёт модуль в карту модулей (Blink
/// `ModulePreloadIfNeeded` → `FetchSingle`); повтор URL сканером не запрашивается; модуль
/// берёт запись карты по (URL, тип) при любых учётных данных — без своего запроса.
#[test]
fn modulepreload_in_scanner() {
    let (mut p, loader) = page(
        &[("/dir/m.js", "log.push('m')"), ("/dir/x.js", "log.push('x')"), ("/dir/only.js", "log.push('only')")],
        "<link rel=modulepreload crossorigin=use-credentials href=m.js>\
         <link rel=modulepreload href=x.js>\
         <link rel=modulepreload href=only.js referrerpolicy=no-referrer>\
         <link rel=modulepreload href=skip.js media='not all'>\
         <script type=module crossorigin=use-credentials src=m.js></script>\
         <script type=module crossorigin=use-credentials src=x.js></script>",
    );
    let (cors, inc, so) = (RequestMode::Cors, CredentialsMode::Include, CredentialsMode::SameOrigin);
    assert_eq!(
        seen(&loader),
        vec![
            ("https://a.test/dir/m.js".into(), cors, inc, s(DOC)),
            ("https://a.test/dir/x.js".into(), cors, so, s(DOC)),
            ("https://a.test/dir/only.js".into(), cors, so, None),
            favicon(DOC),
        ]
    );
    assert_eq!(p.evaluate("log.join()").unwrap(), "m,x");
}

/// Классические скрипты с тем же URL: сканер отсекает повтор без сверки `crossorigin`, но
/// не с непустыми метаданными целостности, отличными от первой предзагрузки URL (Blink
/// `MatchPreload`, `MustRefetchDueToIntegrityMetadata`; повтор не заменяет первую в
/// `preloads_`); разборщик забирает предзагрузку с тем же `crossorigin` и тем же
/// разобранным набором целостности (пустой у разборщика — любую), иначе — свой запрос.
#[test]
fn classic_mismatch_crossorigin_integrity() {
    let (mut p, loader) = page(
        &[("/dir/c.js", "log.push('c')"), ("/dir/i.js", "log.push('i')"), ("/dir/b.js", "log.push('b')")],
        "<script src=c.js></script>\
         <script crossorigin src=c.js></script>\
         <script src=i.js></script>\
         <script integrity='sha256-AAAA' src=i.js></script>\
         <script integrity='sha-256-AAAA=?x' src=i.js></script>\
         <script src=b.js></script>",
    );
    let (cors, no_cors, inc, so) = (RequestMode::Cors, RequestMode::NoCors, CredentialsMode::Include, CredentialsMode::SameOrigin);
    assert_eq!(
        seen(&loader),
        vec![
            ("https://a.test/dir/c.js".into(), no_cors, inc, s(DOC)),
            ("https://a.test/dir/i.js".into(), no_cors, inc, s(DOC)),
            ("https://a.test/dir/i.js".into(), no_cors, inc, s(DOC)),
            ("https://a.test/dir/i.js".into(), no_cors, inc, s(DOC)),
            ("https://a.test/dir/b.js".into(), no_cors, inc, s(DOC)),
            ("https://a.test/dir/c.js".into(), cors, so, s(DOC)),
            favicon(DOC),
        ]
    );
    assert_eq!(p.evaluate("log.join()").unwrap(), "c,c,i,i,i,b");
}

/// `nomodule`: классический не запрашивается и не исполняется, модуль его не смотрит.
#[test]
fn nomodule_scripts() {
    let (mut p, loader) = page(
        &[("/dir/n.js", "log.push('n')"), ("/dir/m.js", "log.push('m')")],
        "<script nomodule src=n.js></script><script type=module nomodule src=m.js></script>",
    );
    assert_eq!(
        seen(&loader),
        vec![("https://a.test/dir/m.js".into(), RequestMode::Cors, CredentialsMode::SameOrigin, s(DOC)), favicon(DOC)]
    );
    assert_eq!(p.evaluate("log.join()").unwrap(), "m");
}

/// `link rel=modulepreload`, вставленный из JS: запрос модуля, `load` на элементе, модуль в
/// карте — `import()` и модуль с другими учётными данными берут его без запроса и исполняют
/// один раз. Недопустимый `as` — `error` без запроса; `as=json` — запрос модуля JSON, ответ
/// не JSON — `error`.
#[test]
fn modulepreload_from_script() {
    let (mut p, loader) = page(
        &[("/dir/j.js", "log.push('j')"), ("/dir/k.js", "log.push('k')")],
        "<script>\
           const add = (href, as) => {\
             const l = document.createElement('link');\
             l.rel = 'modulepreload';\
             l.href = href;\
             if (as) l.as = as;\
             l.onload = () => log.push('load ' + href);\
             l.onerror = () => log.push('error ' + href);\
             document.head.append(l);\
           };\
           add('j.js');\
           add('bad.js', 'image');\
           add('k.js', 'json');\
         </script>",
    );
    p.evaluate(
        "import('./j.js').then(() => log.push('imported'));\
         const s = document.createElement('script');\
         s.type = 'module'; s.crossOrigin = 'use-credentials'; s.src = 'j.js';\
         s.onload = () => log.push('script');\
         document.body.append(s);",
    )
    .unwrap();
    assert_eq!(
        p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) }),
        RunOutcome::Idle
    );
    let (cors, so) = (RequestMode::Cors, CredentialsMode::SameOrigin);
    assert_eq!(
        seen(&loader),
        vec![
            ("https://a.test/dir/j.js".into(), cors, so, s(DOC)),
            ("https://a.test/dir/k.js".into(), cors, so, s(DOC)),
            favicon(DOC),
        ]
    );
    assert_eq!(p.evaluate("log.join()").unwrap(), "error bad.js,load j.js,error k.js,j,imported,script");
}

/// Новая обработка `link` и его снятие отменяют события прежней (Blink `LinkLoader::Abort`),
/// запросы остаются; вставка заново — новое ожидание по записи карты, без запроса.
#[test]
fn modulepreload_abort() {
    let (mut p, loader) = page(
        &[("/dir/a.js", ""), ("/dir/b.js", ""), ("/dir/c.js", ""), ("/dir/d.js", "")],
        "<script>\
           const add = href => {\
             const l = document.createElement('link');\
             l.rel = 'modulepreload';\
             l.href = href;\
             l.onload = () => log.push('load ' + l.getAttribute('href'));\
             l.onerror = () => log.push('error ' + l.getAttribute('href'));\
             document.head.append(l);\
             return l;\
           };\
           add('a.js').href = 'b.js';\
           add('c.js').remove();\
           const d = add('d.js');\
           d.remove();\
           document.head.append(d);\
           add('a.js').as = 'image';\
         </script>",
    );
    let mut want: Vec<Seen> = ["a", "b", "c", "d"]
        .map(|n| (format!("https://a.test/dir/{n}.js"), RequestMode::Cors, CredentialsMode::SameOrigin, s(DOC)))
        .into();
    want.push(favicon(DOC));
    assert_eq!(seen(&loader), want);
    assert_eq!(p.evaluate("log.sort().join()").unwrap(), "error a.js,load b.js,load d.js");
}

/// `<meta name=referrer>` раньше ресурса — политика реферера запросов сканера без
/// `referrerpolicy` (Blink `TokenPreloadScanner`); `referrerpolicy` элемента — сильнее.
#[test]
fn meta_referrer_in_scanner() {
    let (_p, loader) = page(
        &[("/dir/a.js", ""), ("/dir/b.js", ""), ("/dir/c.js", "")],
        "<script src=a.js></script>\
         <meta name=referrer content=origin>\
         <script src=b.js></script>\
         <script referrerpolicy=unsafe-url src=c.js></script>",
    );
    let (no_cors, inc) = (RequestMode::NoCors, CredentialsMode::Include);
    assert_eq!(
        seen(&loader),
        vec![
            ("https://a.test/dir/a.js".into(), no_cors, inc, s(DOC)),
            ("https://a.test/dir/b.js".into(), no_cors, inc, s("https://a.test/")),
            ("https://a.test/dir/c.js".into(), no_cors, inc, s(DOC)),
            // Политика `origin` из `<meta>` действует и на значок после `load`.
            favicon("https://a.test/"),
        ]
    );
}
