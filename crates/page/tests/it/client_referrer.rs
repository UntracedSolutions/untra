//! Реферер `about:client` — от документа окна, которое делает запрос (Blink
//! `LocalDOMWindow::OutgoingReferrerUrl`): у непрозрачного источника его нет, у `srcdoc` — URL
//! ближайшего предка без `srcdoc`, у `about:blank` нет, у воркера — его URL.
//!
//! Ожидания всех сценариев сняты в Chrome 157 пробой с теми же кадрами и именами запросов.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};

const TOP: &str = "https://a.test/top";

/// Все виды запросов документа; `I` — приставка имён.
const ALL: &str = "const B = 'https://a.test/q/' + I; fetch(B + 'fetch.txt'); fetch(B + 'own.txt', { referrer: 'https://a.test/own' });\
    for (const sync of [0, 1]) { const x = new XMLHttpRequest(); x.open('GET', B + (sync ? 'sync.txt' : 'xhr.txt'), !sync); x.send(); }\
    new EventSource(B + 'es.txt'); navigator.sendBeacon(B + 'beacon.txt', 'x'); new Image().src = B + 'img.png';\
    import(B + 'dyn.mjs'); const s = document.createElement('script'); s.type = 'module'; s.src = B + 'module.mjs';\
    const f = document.createElement('iframe'); f.src = B + 'frame.html'; document.documentElement.append(s, f);";

#[derive(Default)]
struct Server {
    routes: Vec<(&'static str, String)>,
    seen: Mutex<Vec<Request>>,
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push(request.clone());
        let body = self.routes.iter().find(|r| r.0 == request.url.as_str()).map_or("", |r| &r.1);
        let path = request.url.path();
        let ty = if path.ends_with("js") { "text/javascript" } else { "text/html" };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![("content-type".into(), ty.into()), ("access-control-allow-origin".into(), "*".into())],
            body: body.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
        }));
    }
}

impl Server {
    /// Рефереры запросов `names` с приставкой `id`; каждый запрос — один.
    #[track_caller]
    fn check(&self, id: &str, names: &[&str], want: Option<&str>) {
        let seen = self.seen.lock().unwrap();
        for name in names {
            let path = format!("/q/{id}-{name}");
            let got: Vec<_> = seen.iter().filter(|r| r.url.path() == path).map(|r| r.referrer.as_deref()).collect();
            assert_eq!(got, [want], "{path}");
        }
    }
}

fn load(html: &str, routes: &[(&'static str, String)]) -> (Page, Arc<Server>) {
    let mut routes = routes.to_vec();
    routes.push((TOP, format!("<!DOCTYPE html><body>{html}")));
    let server = Arc::new(Server { routes, ..Default::default() });
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        loader: Some(server.clone()),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_url(Url::parse(TOP).unwrap(), opts).expect("загрузка");
    idle(&mut p);
    (p, server)
}

fn idle(p: &mut Page) {
    let outcome = p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    assert_eq!(outcome, RunOutcome::Idle);
}

fn script(id: &str) -> String {
    format!("<script>{{ const I = '{id}-'; {ALL} }}</script>")
}

const CLIENT: &[&str] =
    &["fetch.txt", "xhr.txt", "sync.txt", "es.txt", "beacon.txt", "img.png", "module.mjs", "frame.html", "dyn.mjs"];

/// [`CLIENT`] без `skip`.
fn except(skip: &[&str]) -> Vec<&'static str> {
    CLIENT.iter().copied().filter(|n| !skip.contains(n)).collect()
}

#[test]
fn own_frame_sends_its_url() {
    let url = "https://a.test/f/plain";
    let (_p, s) = load("<iframe src=/f/plain></iframe>", &[(url, script("plain"))]);
    s.check("plain", CLIENT, Some(url));
    s.check("plain", &["own.txt"], Some("https://a.test/own"));
}

/// У чужого сервера — только источник кадра, а не страницы.
#[test]
fn foreign_frame_sends_its_origin() {
    let url = "https://b.test/f/cross";
    let (_p, s) = load(&format!("<iframe src={url}></iframe>"), &[(url, script("cross"))]);
    s.check("cross", CLIENT, Some("https://b.test/"));
    s.check("cross", &["own.txt"], Some("https://b.test/"));
}

/// Непрозрачный источник — без реферера, в том числе с заданным `referrer`; у `import()` — базовый
/// URL скрипта (Blink `DynamicModuleResolver`), у `srcdoc` это URL владельца.
#[test]
fn opaque_origin_sends_none() {
    let html = format!(
        "<iframe sandbox=allow-scripts src=/f/sandbox></iframe><iframe sandbox=allow-scripts srcdoc=\"{}\"></iframe>",
        script("sandsrcdoc")
    );
    let (_p, s) = load(&html, &[("https://a.test/f/sandbox", script("sandbox"))]);
    for (id, base) in [("sandbox", "https://a.test/f/sandbox"), ("sandsrcdoc", TOP)] {
        s.check(id, &except(&["dyn.mjs"]), None);
        s.check(id, &["own.txt"], None);
        s.check(id, &["dyn.mjs"], Some(base));
    }
}

/// `srcdoc` — URL ближайшего предка с настоящим адресом, `about:blank` — ничего.
#[test]
fn about_documents() {
    let outer = "https://a.test/f/outer";
    let nested = format!("<iframe srcdoc=\"{}<iframe srcdoc='{}'></iframe>\"></iframe>", script("srcdoc"), script("nested").replace('\'', "&amp;#39;"));
    let (mut p, s) = load("<iframe src=/f/outer></iframe><iframe id=blank></iframe>", &[(outer, nested)]);
    for (id, then) in [("initial", "blank.contentWindow.location = 'about:blank'"), ("blank", "0")] {
        for script in [format!("blank.contentWindow.eval(`{{ const I = '{id}-'; {ALL} }}`); 0"), format!("{then}; 0")] {
            p.evaluate(&script).expect("скрипт");
            idle(&mut p);
        }
    }
    s.check("srcdoc", CLIENT, Some(outer));
    s.check("nested", CLIENT, Some(outer));
    s.check("blank", CLIENT, None);
    // Элементы `script` и `import()` начального документа не исполняются (долг SPEC); Chrome шлёт
    // оба запроса без реферера.
    s.check("initial", &except(&["module.mjs", "dyn.mjs"]), None);
}

/// Реферер — адрес документа в момент запроса.
#[test]
fn follows_push_state() {
    let (_p, s) = load("<script>history.pushState(null, '', '/pushed?1'); fetch('/q/push-fetch.txt')</script>", &[]);
    s.check("push", &["fetch.txt"], Some("https://a.test/pushed?1"));
}

/// Воркер кадра — свой URL; воркер из `blob:` — ничего.
#[test]
fn worker_sends_its_url() {
    let url = "https://a.test/w.js";
    let frame = "<script>new Worker('/w.js'); new Worker(URL.createObjectURL(new Blob([\"fetch('https://a.test/q/blob-fetch.txt')\"])))</script>";
    let work = "fetch('/q/worker-fetch.txt'); const x = new XMLHttpRequest(); x.open('GET', '/q/worker-xhr.txt'); x.send();";
    let (_p, s) = load("<iframe src=/f/plain></iframe>", &[("https://a.test/f/plain", frame.into()), (url, work.into())]);
    s.check("worker", &["fetch.txt", "xhr.txt"], Some(url));
    s.check("blob", &["fetch.txt"], None);
}

/// Политика — документа кадра, а не страницы.
#[test]
fn frame_policy_applies() {
    let url = "https://b.test/f/policy";
    let html = format!("<meta name=referrer content=no-referrer><iframe src={url}></iframe>");
    let frame = format!("<meta name=referrer content=unsafe-url>{}", script("policy"));
    let (_p, s) = load(&html, &[(url, frame)]);
    s.check("policy", CLIENT, Some(url));
}
