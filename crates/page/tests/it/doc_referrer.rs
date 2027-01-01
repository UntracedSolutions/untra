//! Политика реферера документа как в Chrome 157: заголовок `Referrer-Policy` ответа, затем
//! `<meta name=referrer>`; её берёт каждый запрос без своей политики в момент запроса (Blink
//! `resource_request_utils.cc SetReferrer`, `FrameLoadRequest`); документы без ответа копируют её у
//! создателя или инициатора; у воркера — своя, из ответа его скрипта; заголовок ответа модуля меняет
//! политику его потомков и `import()` (`ModuleScriptLoader::NotifyFetchFinishedSuccess`).

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, ReferrerPolicy, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};

const DOC: &str = "https://a.test/dir/page.html";
const ORIGIN: Option<&str> = Some("https://a.test/");
const FULL: Option<&str> = Some(DOC);

/// Ответ пути: тип, `Referrer-Policy`, тело.
type Route = (&'static str, &'static str, Option<&'static str>, &'static str);

struct Server {
    routes: Vec<Route>,
    seen: Mutex<Vec<(String, Option<String>)>>,
    /// Политики запросов: путь и политика.
    policies: Mutex<Vec<(String, ReferrerPolicy)>>,
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push((request.url.to_string(), request.referrer.clone()));
        let path = request.url.path().to_owned();
        self.policies.lock().unwrap().push((path.clone(), request.referrer_policy));
        let route = self.routes.iter().find(|r| r.0 == path);
        let (ty, policy, body) = match route {
            Some(r) => (r.1, r.2, r.3),
            None if path.ends_with(".js") => ("text/javascript", None, ""),
            None if path.ends_with(".css") => ("text/css", None, ""),
            None if path.ends_with(".png") => ("image/png", None, ""),
            None => ("text/html", None, ""),
        };
        let mut headers = vec![("content-type".to_owned(), ty.to_owned())];
        headers.extend(policy.map(|p| ("referrer-policy".to_owned(), p.to_owned())));
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers,
            body: body.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
        }));
    }
}

impl Server {
    /// Рефереры запросов пути `path` по порядку.
    fn referrers(&self, path: &str) -> Vec<Option<String>> {
        let url = |u: &str| Url::parse(u).unwrap().path() == path;
        self.seen.lock().unwrap().iter().filter(|(u, _)| url(u)).map(|(_, r)| r.clone()).collect()
    }

    /// Запрос пути — один, с политикой `want` (у документа `about:` реферера нет при любой).
    #[track_caller]
    fn check_policy(&self, path: &str, want: ReferrerPolicy) {
        let all = self.policies.lock().unwrap();
        let got: Vec<_> = all.iter().filter(|(p, _)| p == path).map(|(_, r)| *r).collect();
        assert_eq!(got, [want], "{path}");
    }

    /// Запрос пути — один, с реферером `want`.
    #[track_caller]
    fn check(&self, path: &str, want: Option<&str>) {
        assert_eq!(self.referrers(path), [want.map(str::to_owned)], "{path}");
    }
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

/// Документ `html` с заголовком `Referrer-Policy: policy`, загружен до простоя.
fn load(policy: Option<&'static str>, html: &'static str, routes: &[Route]) -> (Page, Arc<Server>) {
    let mut all = vec![("/dir/page.html", "text/html", policy, html)];
    all.extend_from_slice(routes);
    let server = Arc::new(Server { routes: all, seen: Mutex::default(), policies: Mutex::default() });
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        loader: Some(server.clone()),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_url(Url::parse(DOC).unwrap(), opts).expect("загрузка");
    idle(&mut p);
    (p, server)
}

fn run(p: &mut Page, src: &str) {
    p.evaluate(src).unwrap_or_else(|e| panic!("{src}: {e}"));
    idle(p);
}

/// Все виды запросов документа с заголовком — по его политике; запросы сканера тоже.
#[test]
fn header_policy_on_every_path() {
    let html = "<!DOCTYPE html><link rel=stylesheet href=/s.css><script src=/c.js></script>\
        <script type=module src=/m.js></script><link rel=modulepreload href=/mp.js><img src=/i.png>\
        <script src=/own.js referrerpolicy=unsafe-url></script><iframe src=/frame.html></iframe>\
        <script>fetch('/fetch'); import('/dyn.js'); new Worker('/w.js');\
        var s = document.createElement('script'); s.src = '/inserted.js'; document.body.append(s);\
        s = document.createElement('script'); s.type = 'module'; s.src = '/inserted-m.js'; document.body.append(s);\
        var x = new XMLHttpRequest(); x.open('GET', '/xhr'); x.send()</script>";
    let (_p, s) = load(Some("no-referrer, origin, bogus"), html, &[("/m.js", "text/javascript", None, "import '/dep.js'")]);
    for path in [
        "/s.css", "/c.js", "/m.js", "/dep.js", "/mp.js", "/i.png", "/frame.html", "/fetch", "/dyn.js", "/w.js", "/inserted.js",
        "/inserted-m.js", "/xhr",
    ] {
        s.check(path, ORIGIN);
    }
    s.check("/own.js", FULL);
}

/// Заголовок с недопустимым символом и устаревшее слово — политика по умолчанию.
#[test]
fn bad_header_is_default() {
    for policy in ["origin, b@d", "never", ""] {
        let (p, s) = load(Some(policy), "<!DOCTYPE html><script src=/c.js></script>", &[]);
        s.check("/c.js", FULL);
        drop(p);
    }
}

/// Допустимый `meta` меняет политику заголовка с этого места, последний побеждает; снятие `meta`
/// ничего не меняет.
#[test]
fn meta_changes_header_policy() {
    let html = "<!DOCTYPE html><script src=/before.js></script><meta name=referrer content=always>\
        <script src=/after.js></script><meta name=referrer content='origin, never'><script src=/same.js></script>";
    let (mut p, s) = load(Some("origin"), html, &[]);
    s.check("/before.js", ORIGIN);
    s.check("/after.js", FULL);
    s.check("/same.js", FULL);
    run(
        &mut p,
        "var m = document.createElement('meta'); m.name = 'referrer'; m.content = 'none'; document.head.append(m); m.remove();\
         fetch('/fetch'); import('/dyn.js'); var f = document.createElement('iframe'); f.src = '/frame.html'; document.body.append(f); 0",
    );
    for path in ["/fetch", "/dyn.js", "/frame.html"] {
        s.check(path, None);
    }
}

/// Кадры: `srcdoc`, `about:blank` и начальный пустой документ — копия родителя, документ с ответом —
/// заголовок ответа (без него — умолчание); `referrerpolicy` кадра — с устаревшими словами;
/// `javascript:`-документ — прежняя политика.
#[test]
fn frame_documents() {
    let html = "<!DOCTYPE html><iframe srcdoc='<script src=/srcdoc.js></script>'></iframe>\
        <iframe src=/own.html></iframe><iframe src=/plain.html></iframe><iframe referrerpolicy=always src=/legacy.html></iframe>\
        <iframe id=e></iframe><iframe id=j src='javascript:`<script src=/js.js><\\/script>`'></iframe>\
        <script>var s = e.contentDocument.createElement('img'); s.src = '/empty.png'; e.contentDocument.body.append(s)</script>";
    let (mut p, s) = load(
        Some("origin"),
        html,
        &[
            ("/own.html", "text/html", Some("no-referrer"), "<script src=/own.js></script>"),
            ("/plain.html", "text/html", None, "<script src=/plain.js></script>"),
        ],
    );
    s.check("/own.html", ORIGIN);
    s.check("/legacy.html", FULL);
    s.check("/own.js", None);
    s.check("/plain.js", Some("https://a.test/plain.html"));
    // Реферер документов `about:blank` в Chrome 157 пуст; `srcdoc` там — реферер родителя (долг SPEC).
    for path in ["/empty.png", "/js.js"] {
        s.check(path, None);
        s.check_policy(path, ReferrerPolicy::Origin);
    }
    s.check_policy("/srcdoc.js", ReferrerPolicy::Origin);
    // Навигация из скрипта — политика инициатора, не атрибута кадра.
    run(&mut p, "frames[3].location = '/nav.html'; 0");
    s.check("/nav.html", ORIGIN);
    run(&mut p, "e.contentWindow.location = 'about:blank'; 0");
    run(&mut p, "var s = e.contentDocument.createElement('script'); s.src = '/blank.js'; e.contentDocument.body.append(s); 0");
    s.check("/blank.js", None);
    s.check_policy("/blank.js", ReferrerPolicy::Origin);
}

/// Ссылка и форма в кадр: `rel=noreferrer`, `referrerpolicy` ссылки (с устаревшими словами), иначе
/// политика документа; форма — политика при планировании.
#[test]
fn link_and_form_into_frame() {
    let html = "<!DOCTYPE html><iframe name=f></iframe><a id=a target=f href=/a.html>a</a>\
        <a id=b target=f href=/b.html referrerpolicy=always>b</a><a id=c target=f href=/c.html referrerpolicy=always rel=noreferrer>c</a>\
        <form id=g target=f action=/g.html></form><form id=h target=f action=/h.html rel=noreferrer></form>";
    let (mut p, s) = load(Some("origin"), html, &[]);
    for step in ["a.click()", "b.click()", "c.click()", "h.submit()"] {
        run(&mut p, &format!("{step}; 0"));
    }
    run(
        &mut p,
        "g.submit(); var m = document.createElement('meta'); m.name = 'referrer'; m.content = 'no-referrer'; document.head.append(m); 0",
    );
    s.check("/a.html", ORIGIN);
    s.check("/b.html", FULL);
    s.check("/c.html", None);
    s.check("/g.html", ORIGIN);
    s.check("/h.html", None);
}

/// Навигация верхнего уровня: `no_referrer` запроса — по итоговой политике.
#[test]
fn top_navigation_policy() {
    let html = "<!DOCTYPE html><a id=a href=/a>a</a><a id=b href=/b referrerpolicy=origin>b</a><a id=c href=/c referrerpolicy=never>c</a>";
    for (policy, want) in [(Some("no-referrer"), [true, false, true]), (None, [false, false, true])] {
        let (mut p, _s) = load(policy, html, &[]);
        for (id, want) in ["a", "b", "c"].iter().zip(want) {
            p.evaluate(&format!("{id}.click(); 0")).unwrap();
            assert_eq!(p.take_requested_navigation().expect("запрос").no_referrer, want, "{policy:?} {id}");
        }
        drop(p);
    }
}

/// `Referrer-Policy` ответа модуля — политика его потомков и `import()`; без заголовка — параметры
/// графа.
#[test]
fn module_response_policy() {
    let html = "<!DOCTYPE html><script type=module src=/m.js></script><script type=module src=/n.js referrerpolicy=origin></script>";
    let (_p, s) = load(
        None,
        html,
        &[
            ("/m.js", "text/javascript", Some("origin"), "import '/m-dep.js'; import('/m-dyn.js')"),
            ("/m-dep.js", "text/javascript", None, "import '/m-dep2.js'"),
            ("/n.js", "text/javascript", None, "import '/n-dep.js'; import('/n-dyn.js')"),
            ("/n-dep.js", "text/javascript", Some("unsafe-url"), "import '/n-dep2.js'"),
        ],
    );
    s.check("/m.js", FULL);
    for path in ["/m-dep.js", "/m-dyn.js", "/n.js", "/n-dep.js", "/n-dyn.js"] {
        s.check(path, ORIGIN);
    }
    s.check("/n-dep2.js", Some("https://a.test/n-dep.js"));
}

/// Воркер: скрипт — по политике создателя, запросы воркера — по заголовку ответа его скрипта.
#[test]
fn worker_policy() {
    let (_p, s) = load(
        Some("origin"),
        "<!DOCTYPE html><script>new Worker('/w.js'); new Worker('/v.js')</script>",
        &[
            ("/w.js", "text/javascript", Some("no-referrer"), "importScripts('/wi.js'); fetch('/wf'); new Worker('/ww.js')"),
            ("/v.js", "text/javascript", None, "importScripts('/vi.js'); fetch('/vf'); new Worker('/vv.js')"),
        ],
    );
    for path in ["/w.js", "/v.js"] {
        s.check(path, ORIGIN);
    }
    for path in ["/wi.js", "/wf", "/ww.js"] {
        s.check(path, None);
    }
    for path in ["/vi.js", "/vf", "/vv.js"] {
        s.check(path, Some("https://a.test/v.js"));
    }
}

/// Воркер `blob:` и `data:`: политика умолчания, не создателя (снято в Chrome 157: создатель
/// `same-origin`, `fetch` с `referrer` своего происхождения на чужой сервер — происхождение);
/// реферер по `client` — URL воркера локальной схемы, его нет.
#[test]
fn local_worker_policy() {
    let html = "<!DOCTYPE html><script>\
        var b = URL.createObjectURL(new Blob([\"fetch('https://a.test/bx', {referrer: 'https://a.test/custom'}); \
        fetch('https://b.test/by', {referrer: 'https://a.test/custom'}); fetch('https://a.test/bf')\"], {type: 'text/javascript'})); \
        new Worker(b); new Worker('data:text/javascript,fetch(\"https://b.test/df\")')</script>";
    let (_p, s) = load(Some("same-origin"), html, &[]);
    s.check("/bx", Some("https://a.test/custom"));
    s.check("/by", ORIGIN);
    for path in ["/bf", "/df"] {
        s.check(path, None);
    }
    s.check_policy("/by", ReferrerPolicy::StrictOriginWhenCrossOrigin);
}

/// `img` знает устаревшие слова (`none` — `no-referrer`), `script` — нет: берёт политику документа.
#[test]
fn legacy_image_policy() {
    let html = "<!DOCTYPE html><img src=/none.png referrerpolicy=none><img src=/never.png referrerpolicy=NEVER>\
        <script src=/none.js referrerpolicy=none></script>\
        <script>var i = new Image(); i.referrerPolicy = 'none'; i.src = '/idl.png'</script>";
    let (_p, s) = load(Some("unsafe-url"), html, &[]);
    for path in ["/none.png", "/never.png", "/idl.png"] {
        s.check(path, None);
    }
    s.check("/none.js", FULL);
}

/// `@import` у `<style>` берёт политику документа при создании таблицы, а `url()` в `<style>` и
/// атрибуте `style` — политику платформы по умолчанию при любой политике документа; атрибут
/// `background` — политику документа (снято в Chrome 157: страницы `/st`, `/at`).
#[test]
fn inline_style_images() {
    let html = "<!DOCTYPE html><style>@import '/a.css'; p { background-image: url(/before.png) }</style>\
        <meta name=referrer content=origin>\
        <style>@import '/b.css'; :root { --u: url(/var.png) } i { background: var(--u) } b { background: url(/after.png) }</style>\
        <body background=/hint.png><p>x</p><b>x</b><i>x</i><u style='background: url(/attr.png)'>x</u>";
    let (_p, s) = load(Some("no-referrer"), html, &[]);
    s.check("/a.css", None);
    s.check("/b.css", ORIGIN);
    for path in ["/before.png", "/var.png", "/after.png", "/attr.png"] {
        s.check(path, FULL);
    }
    s.check("/hint.png", ORIGIN);
}
