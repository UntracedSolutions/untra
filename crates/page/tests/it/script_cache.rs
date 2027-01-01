//! Классические скрипты с одним адресом (Blink `ResourceFetcher::DetermineRevalidationPolicy`):
//! до конца `load` окна — один запрос, кроме `no-store`, ошибки, другого `crossorigin` и других
//! метаданных целостности. Число запросов снято в Chrome 157.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};

struct Server {
    html: &'static str,
    seen: Mutex<Vec<String>>,
    held: Mutex<Vec<(Request, Reply)>>,
}

impl Server {
    fn answer(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_owned();
        let (ty, body) = match path.as_str() {
            "/" => ("text/html", self.html.to_owned()),
            "/image.js" => ("image/png", String::new()),
            _ => ("text/javascript", format!("(globalThis.log ??= []).push('{path}')")),
        };
        let mut headers = vec![("content-type".to_owned(), ty.to_owned())];
        if path.starts_with("/ns") {
            headers.push(("cache-control".into(), "max-age=5, No-Store".into()));
        }
        reply.send(Ok(Response {
            nav: None,
            status: if path.starts_with("/bad") { 404 } else { 200 },
            headers,
            body: body.into_bytes(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
        }));
    }

    /// Запросы скриптов (и значка вкладки после `load`) по порядку.
    fn seen(&self) -> String {
        self.seen.lock().unwrap().iter().filter(|p| *p != "/").cloned().collect::<Vec<_>>().join(" ")
    }

    fn count(&self, path: &str) -> usize {
        self.seen.lock().unwrap().iter().filter(|p| *p == path).count()
    }
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_owned();
        self.seen.lock().unwrap().push(path.clone());
        if path.starts_with("/held") {
            self.held.lock().unwrap().push((request, reply));
        } else {
            self.answer(request, reply);
        }
    }
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn load(html: &'static str) -> (Page, Arc<Server>) {
    let server = Arc::new(Server { html, seen: Mutex::default(), held: Mutex::default() });
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        loader: Some(server.clone()),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_url(Url::parse("https://a.test/").unwrap(), opts).expect("загрузка");
    // С удержанным запросом цикл ждёт сеть до предела времени.
    if server.held.lock().unwrap().is_empty() {
        idle(&mut p);
    }
    (p, server)
}

#[track_caller]
fn check(p: &mut Page, src: &str) {
    p.evaluate(&format!("if (!({src})) throw Error(JSON.stringify(globalThis.log))")).unwrap_or_else(|e| panic!("{src}: {e}"));
}

/// Два одинаковых подряд: один запрос, исполняются оба, `load` у обоих; `#` адрес не различает.
#[test]
fn same_script_twice() {
    let (mut p, s) = load(
        "<!DOCTYPE html><script>var log = []</script><script src=/a.js onload=\"log.push('l1')\"></script>\
         <script src=/a.js onload=\"log.push('l2')\"></script><script src='/a.js#x' defer></script>\
         <script src=/image.js onerror=\"log.push('e1')\"></script><script src=/image.js onerror=\"log.push('e2')\"></script>",
    );
    // Последним — значок вкладки, его браузер запрашивает после `load` (ADR 102).
    assert_eq!(s.seen(), "/a.js /image.js /favicon.ico");
    check(&mut p, "log.join() === '/a.js,l1,/a.js,l2,e1,e2,/a.js'");
}

/// `no-store`, статус 404 и другой `crossorigin` — свой запрос у второго.
#[test]
fn refetched() {
    let (mut p, s) = load(
        "<!DOCTYPE html><script>var log = []</script><script src=/ns.js></script><script src=/ns.js></script>\
         <script src=/bad.js onerror=\"log.push('e1')\"></script><script src=/bad.js onerror=\"log.push('e2')\"></script>\
         <script src=/c.js></script><script src=/c.js crossorigin></script>",
    );
    for path in ["/ns.js", "/bad.js", "/c.js"] {
        assert_eq!(s.count(path), 2, "{path}");
    }
    check(&mut p, "log.join() === '/ns.js,/ns.js,e1,e2,/c.js,/c.js'");
}

/// Вставленные скриптом: загружающийся общий даже с `no-store`; целостность — новый запрос, после
/// него запрос без целостности берёт новый ресурс; другая политика реферера — тот же ресурс.
#[test]
fn inserted_scripts() {
    let (mut p, s) = load(
        "<!DOCTYPE html><script>var log = [];\
         function add(u, x) { var s = document.createElement('script'); s.src = u; Object.assign(s, x); document.head.append(s) }\
         add('/ns.js'); add('/ns.js'); add('/a.js'); add('/a.js', { referrerPolicy: 'no-referrer' });\
         add('/i.js'); add('/i.js', { integrity: 'sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=' }); add('/i.js')</script>",
    );
    // Последним — значок вкладки после `load` (ADR 102).
    assert_eq!(s.seen(), "/ns.js /a.js /i.js /i.js /favicon.ico");
    check(&mut p, "log.length === 7");
}

/// Модуль с тем же адресом занимает место классического: следующий классический — новый запрос.
#[test]
fn module_takes_the_place() {
    let (_p, s) = load(
        "<!DOCTYPE html><script src=/a.js></script><script>\
         var m = document.createElement('script'); m.type = 'module'; m.src = '/a.js';\
         m.onload = () => { var s = document.createElement('script'); s.src = '/a.js'; document.head.append(s) };\
         document.head.append(m)</script>",
    );
    assert_eq!(s.count("/a.js"), 3);
}

/// В слушателе `load` окна — ещё из кэша памяти, после него — новый запрос, загружающийся общий.
#[test]
fn after_load() {
    let (mut p, s) = load(
        "<!DOCTYPE html><script src=/a.js></script><script>\
         function add() { var s = document.createElement('script'); s.src = '/a.js'; document.head.append(s) }\
         onload = () => { add(); setTimeout(() => log.push('t'), 0) }</script>",
    );
    assert_eq!(s.count("/a.js"), 1);
    check(&mut p, "log.filter(x => x === '/a.js').length === 2");
    p.evaluate("add(); add()").unwrap();
    idle(&mut p);
    assert_eq!(s.count("/a.js"), 2);
    check(&mut p, "log.filter(x => x === '/a.js').length === 4");
}

/// `document.open` отбрасывает ждавших, но не саму загрузку: новый разбор берёт её.
#[test]
fn document_open_keeps_resource() {
    let (mut p, s) = load("<!DOCTYPE html><script>var log = []</script><script src=/held.js async></script>");
    p.evaluate("document.open(); document.write('<script src=/held.js></scr' + 'ipt>'); document.close()").unwrap();
    for (request, reply) in std::mem::take(&mut *s.held.lock().unwrap()) {
        s.answer(request, reply);
    }
    idle(&mut p);
    assert_eq!(s.count("/held.js"), 1);
    check(&mut p, "log.join() === '/held.js'");
}

/// После `load` и `document.open` загруженный до `load` — снова из кэша памяти.
#[test]
fn document_open_after_load() {
    let (mut p, s) = load("<!DOCTYPE html><script>var log = []</script><script src=/a.js></script>");
    p.evaluate("document.open(); document.write('<script src=/a.js></scr' + 'ipt>'); document.close()").unwrap();
    idle(&mut p);
    assert_eq!(s.count("/a.js"), 1);
    check(&mut p, "log.join() === '/a.js,/a.js'");
}
