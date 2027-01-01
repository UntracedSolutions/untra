//! `@import` таблицы запрашивает только её владелец (Blink `LinkStyle::NotifyFinished`,
//! `StyleRuleImport`): не предзагрузка и не `link`, снятый или сменивший адрес до ответа; взаимные
//! импорты многих таблиц грузятся по разу.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};

/// Ответы по пути; пути из `held` ждут [`Server::release`].
#[derive(Default)]
struct Server {
    routes: HashMap<String, String>,
    held: Vec<&'static str>,
    seen: Mutex<Vec<String>>,
    waiting: Mutex<Vec<(Request, Reply)>>,
}

impl Server {
    fn answer(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_owned();
        let body = self.routes.get(&path).cloned().unwrap_or_default();
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![("content-type".into(), if path.ends_with(".css") { "text/css" } else { "text/html" }.into())],
            body: body.into_bytes(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
        }));
    }

    fn release(&self) {
        for (request, reply) in std::mem::take(&mut *self.waiting.lock().unwrap()) {
            self.answer(request, reply);
        }
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().iter().filter(|p| *p != "/").cloned().collect()
    }
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_owned();
        self.seen.lock().unwrap().push(path.clone());
        if self.held.contains(&path.as_str()) {
            self.waiting.lock().unwrap().push((request, reply));
        } else {
            self.answer(request, reply);
        }
    }
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 100_000, max_time: Duration::from_secs(20) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn load(html: &str, routes: &[(&str, &str)], held: &[&'static str]) -> (Page, Arc<Server>) {
    let mut all: HashMap<String, String> = routes.iter().map(|(p, b)| ((*p).to_owned(), (*b).to_owned())).collect();
    all.insert("/".into(), html.into());
    let server = Arc::new(Server { routes: all, held: held.to_vec(), ..Server::default() });
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        loader: Some(server.clone()),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_url(Url::parse("https://a.test/").unwrap(), opts).expect("загрузка");
    settle(&mut p, &server);
    (p, server)
}

/// До простоя, если нет удержанных запросов: с ними цикл ждёт сеть до предела времени.
fn settle(p: &mut Page, s: &Server) {
    if s.waiting.lock().unwrap().is_empty() {
        idle(p);
    }
}

fn run(p: &mut Page, s: &Server, src: &str) {
    p.evaluate(src).unwrap_or_else(|e| panic!("{src}: {e}"));
    settle(p, s);
}

const SHEET: &[(&str, &str)] = &[("/s.css", "@import '/dep.css';")];

/// Предзагрузка таблицы импортов не запрашивает, `link` с тем же адресом — запрашивает.
#[test]
fn preload_does_not_import() {
    let (mut p, s) = load("<!DOCTYPE html><link rel=preload as=style href=/s.css>", SHEET, &[]);
    // Значок вкладки — браузер после `load` (ADR 102).
    assert_eq!(s.seen(), ["/s.css", "/favicon.ico"]);
    run(&mut p, &s, "var l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '/s.css'; document.head.append(l)");
    assert_eq!(s.seen(), ["/s.css", "/favicon.ico", "/dep.css"]);
}

/// `link`, снятый или сменивший `href` до ответа, импортов не запрашивает; вернувшийся — да.
#[test]
fn abandoned_link_does_not_import() {
    for (src, want) in [
        // Без значка: `load` здесь не наступает (готовность остаётся «interactive») — долг dom,
        // у Chrome `load` приходит (`Resource::DidRemoveClientOrObserver` → `ScheduleCancel`).
        ("l.remove()", vec!["/s.css"]),
        ("l.href = '/other.css'", vec!["/s.css", "/other.css", "/favicon.ico"]),
        ("l.remove(); document.head.append(l)", vec!["/s.css", "/dep.css", "/favicon.ico"]),
    ] {
        let (mut p, s) = load("<!DOCTYPE html><head><link rel=stylesheet href=/s.css></head>", SHEET, &["/s.css"]);
        run(&mut p, &s, &format!("var l = document.querySelector('link'); {src}"));
        s.release();
        idle(&mut p);
        assert_eq!(s.seen(), want, "{src}");
    }
}

/// Импортированная таблица запрашивает свои импорты, даже если `link` с тем же адресом снят до
/// ответа.
#[test]
fn import_outlives_link() {
    let html = "<!DOCTYPE html><link id=l rel=stylesheet href=/s.css><style>@import '/s.css';</style>";
    let (mut p, s) = load(html, SHEET, &["/s.css"]);
    run(&mut p, &s, "document.getElementById('l').remove()");
    s.release();
    idle(&mut p);
    // Значок вкладки — после `load` (ADR 102).
    assert_eq!(s.seen(), ["/s.css", "/dep.css", "/favicon.ico"]);
}

/// Каждая из 9 таблиц импортирует все остальные: запрос каждой — один, `load` приходит.
#[test]
fn mutual_imports_of_many_sheets() {
    let names: Vec<String> = (0..9).map(|i| format!("/m{i}.css")).collect();
    let body = |own: &str| names.iter().filter(|n| *n != own).map(|n| format!("@import '{n}';")).collect::<String>();
    let bodies: Vec<(String, String)> = names.iter().map(|n| (n.clone(), body(n))).collect();
    let routes: Vec<(&str, &str)> = bodies.iter().map(|(n, b)| (n.as_str(), b.as_str())).collect();
    let (mut p, s) = load("<!DOCTYPE html><link rel=stylesheet href=/m0.css onload=\"document.title = 'ok'\">", &routes, &[]);
    // Таблицы, затем значок вкладки после `load` (ADR 102).
    assert_eq!(s.seen(), [names.as_slice(), &["/favicon.ico".to_owned()]].concat());
    assert!(p.evaluate("if (document.title !== 'ok') throw 1").is_ok());
}
