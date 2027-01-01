#![forbid(unsafe_code)]
//! Навигация кадров через загрузчик страницы (T3, ADR 036): `src`, `srcdoc`, `about:blank`,
//! `javascript:`, смена `src` с отменой прежней навигации, снятие кадра во время загрузки,
//! `load` владельца и отложенный `load` родителя, запрет показа и рекурсия — страница ошибки.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{
    Destination, LoadOptions, Page, ReferrerPolicy, Reply, Request, RequestMode, ResourceLoader, Response, RunLimits,
    RunOutcome, Url,
};

const DOC: &str = "https://a.test/dir/page.html";
/// Значок вкладки по умолчанию: браузер запрашивает после `load` главного кадра (ADR 102).
const FAVICON: &str = "https://a.test/favicon.ico";

#[derive(Clone)]
struct Route {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
    /// Задержка ответа (поток загрузчика); 0 — ответ прямо из `start`.
    delay_ms: u64,
}

fn html(body: &str, delay_ms: u64) -> Route {
    Route {
        status: 200,
        headers: vec![("content-type".into(), "text/html".into())],
        body: body.into(),
        delay_ms,
    }
}

fn with_header(mut r: Route, name: &str, value: &str) -> Route {
    r.headers.push((name.into(), value.into()));
    r
}

#[derive(Default)]
struct MemLoader {
    routes: HashMap<String, Route>,
    log: Mutex<Vec<Request>>,
    /// URL запросов, отменённых страницей до ответа.
    cancelled: Arc<Mutex<Vec<String>>>,
}

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        self.log.lock().unwrap().push(request.clone());
        let route = self.routes.get(request.url.as_str()).cloned().unwrap_or(Route {
            status: 404,
            headers: vec![],
            body: String::new(),
            delay_ms: 0,
        });
        let cancelled = self.cancelled.clone();
        let send = move || {
            if reply.is_cancelled() {
                cancelled.lock().unwrap().push(request.url.to_string());
            }
            reply.send(Ok(Response {
                nav: None,
                status: route.status,
                status_text: String::new(),
                headers: route.headers,
                body: route.body.into_bytes(),
                url: request.url,
                redirects: vec![],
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

/// Журнал `log` и слушатели `DOMContentLoaded`/`load` окна страницы.
const PRELUDE: &str = "<script>globalThis.log = []; globalThis.$ = id => document.getElementById(id); \
    globalThis.watch = () => { for (const f of document.querySelectorAll('iframe')) f.onload = () => log.push(f.id); }; \
    addEventListener('DOMContentLoaded', () => log.push('DCL')); \
    addEventListener('load', () => log.push('top'));</script>";

fn page_with(routes: &[(&str, Route)], head: &str, body: &str) -> (Page, Arc<MemLoader>) {
    let base = Url::parse(DOC).unwrap();
    let loader = Arc::new(MemLoader {
        routes: routes.iter().map(|(u, r)| (base.join(u).unwrap().to_string(), r.clone())).collect(),
        ..Default::default()
    });
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(base),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html>{head}<body>{PRELUDE}{body}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    (p, loader)
}

fn page(routes: &[(&str, Route)], body: &str) -> (Page, Arc<MemLoader>) {
    page_with(routes, "", body)
}

fn idle(p: &mut Page) {
    let lim = RunLimits {
        max_tasks: 10_000,
        max_time: Duration::from_secs(10),
    };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn requests(l: &MemLoader) -> Vec<String> {
    l.log.lock().unwrap().iter().map(|r| r.url.to_string()).collect()
}

/// `src`: запрос документа, разбор со скриптами в realm кадра, `load` окна кадра, затем
/// владельца, затем отложенный `load` родителя.
#[test]
fn src_loads_document_and_defers_parent_load() {
    let (mut p, l) = page(
        &[(
            "f.html",
            html(
                "<!doctype html><title>F</title><script>parent.log.push('frame ' + document.readyState); \
                 addEventListener('load', () => parent.log.push('frame load'));</script>",
                30,
            ),
        )],
        "<iframe id=f src='f.html#x'></iframe><script>$f = $('f'); \
         $f.onload = () => log.push('owner ' + document.readyState);</script>",
    );
    assert_eq!(ev(&mut p, "log.join()"), "DCL,frame loading,frame load,owner interactive,top");
    assert_eq!(
        ev(
            &mut p,
            "[$f.contentDocument.title, $f.contentWindow.location.href, $f.contentDocument.referrer, \
              $f.contentDocument.compatMode, $f.contentDocument.contentType, $f.contentWindow.parent === window, \
              frames[0] === $f.contentWindow, $f.contentDocument.readyState].join()"
        ),
        "F,https://a.test/dir/f.html#x,https://a.test/dir/page.html,CSS1Compat,text/html,true,true,complete"
    );
    let log = l.log.lock().unwrap();
    // Документ кадра, затем значок вкладки главного кадра после его `load` (ADR 102; у дочернего
    // кадра значка нет: `LocalFrame::UpdateFaviconURL` — только главный).
    assert_eq!(log.len(), 2);
    assert_eq!((log[1].url.as_str(), log[1].destination), (FAVICON, Destination::Favicon));
    let r = &log[0];
    assert_eq!(
        (r.destination, r.mode, r.referrer.as_deref(), r.initiator.as_deref()),
        (Destination::Iframe, RequestMode::Navigate, Some("https://a.test/dir/page.html"), Some("https://a.test"))
    );
    assert_eq!((r.referrer_policy, r.ancestors.clone()), (ReferrerPolicy::StrictOriginWhenCrossOrigin, vec!["https://a.test".to_string()]));
}

/// Запрос навигации кадра — вложенная навигация: назначение `iframe`, инициатор — родитель,
/// `Referer` и политика — по `referrerpolicy` владельца, предки — для «site for cookies».
#[test]
fn frame_request_is_nested_navigation() {
    let (_p, l) = page(
        &[
            ("f.html", html("<iframe src='https://c.test/g.html' referrerpolicy=unsafe-url></iframe>", 0)),
            ("https://c.test/g.html", html("", 0)),
            ("https://b.test/h.html", html("", 0)),
        ],
        "<iframe src=f.html></iframe><iframe src='https://b.test/h.html' referrerpolicy=ORIGIN></iframe>\
         <iframe src='https://b.test/x.html' referrerpolicy=no-referrer></iframe>\
         <iframe src='https://b.test/y.html' referrerpolicy=bogus></iframe>",
    );
    let log = l.log.lock().unwrap();
    let by = |u: &str| log.iter().find(|r| r.url.as_str() == u).unwrap_or_else(|| panic!("нет запроса {u}"));
    let view = |r: &Request| {
        (r.destination, r.mode, r.referrer.clone(), r.initiator.clone(), r.referrer_policy, r.ancestors.join(" "))
    };
    let s = |v: &str| Some(v.to_string());
    let a = "https://a.test";
    assert_eq!(
        view(by("https://b.test/h.html")),
        (Destination::Iframe, RequestMode::Navigate, s("https://a.test/"), s(a), ReferrerPolicy::Origin, a.into())
    );
    assert_eq!(view(by("https://b.test/x.html")).2, None);
    assert_eq!(view(by("https://b.test/x.html")).4, ReferrerPolicy::NoReferrer);
    assert_eq!(
        view(by("https://b.test/y.html")),
        (Destination::Iframe, RequestMode::Navigate, s("https://a.test/"), s(a), ReferrerPolicy::StrictOriginWhenCrossOrigin, a.into())
    );
    // Кадр в кадре: инициатор и реферер — документ кадра, предки — от родителя вверх.
    assert_eq!(
        view(by("https://c.test/g.html")),
        (
            Destination::Iframe,
            RequestMode::Navigate,
            s("https://a.test/dir/f.html"),
            s(a),
            ReferrerPolicy::UnsafeUrl,
            format!("{a} {a}")
        )
    );
}

/// Кадры в кадре: `load` страницы ждёт всё дерево; подресурсы кадра — тем же загрузчиком.
#[test]
fn nested_frames_and_frame_scripts() {
    let (mut p, l) = page(
        &[
            ("f.html", html(
                    "<script src=s.js></script><iframe id=g src=g.html></iframe>\
                     <script>document.getElementById('g').onload = () => parent.log.push('g owner')</script>",
                    0,
                )),
            ("g.html", html("<script>parent.parent.log.push('g ' + location.pathname)</script>", 40)),
            (
                "s.js",
                Route {
                    status: 200,
                    headers: vec![("content-type".into(), "text/javascript".into())],
                    body: "parent.log.push('s.js')".into(),
                    delay_ms: 10,
                },
            ),
        ],
        "<iframe id=f src=f.html></iframe><script>$('f').onload = () => log.push('f owner')</script>",
    );
    assert_eq!(ev(&mut p, "log.join()"), "DCL,s.js,g /dir/g.html,g owner,f owner,top");
    // Три запроса дерева кадров, последним — значок вкладки после `load` страницы (ADR 102).
    let r = requests(&l);
    assert_eq!((r.len(), r.last().map(String::as_str)), (4, Some(FAVICON)));
}

/// `srcdoc` — задачей (без синхронного `load`), URL `about:srcdoc`, происхождение —
/// родителя, `referrer` с `https` пуст (съёмка Chrome 157); кодировка UTF-8.
#[test]
fn srcdoc_commits_asynchronously() {
    let (mut p, l) = page_with(
        &[],
        "<meta charset=windows-1252>",
        "<script>var f = document.createElement('iframe'); \
         f.setAttribute('srcdoc', '<p id=p>hi</p><script>parent.log.push(\"s \" + location.href)</' + 'script>'); \
         f.onload = () => log.push('owner'); document.body.append(f); log.push('sync');</script>",
    );
    assert_eq!(ev(&mut p, "log.join()"), "sync,DCL,s about:srcdoc,owner,top");
    assert_eq!(
        ev(&mut p, "[f.contentDocument.getElementById('p').textContent, f.contentDocument.referrer, \
                    f.contentDocument.characterSet, f.contentWindow.origin].join()"),
        "hi,,UTF-8,https://a.test"
    );
    // `srcdoc` не запрашивается; единственный запрос — значок вкладки после `load` (ADR 102).
    assert_eq!(requests(&l), [FAVICON]);
}

/// Смена `src`: прежняя навигация отменяется (её ответ не фиксируется), `load` владельца —
/// один, документ последней навигации.
#[test]
fn src_change_cancels_previous_navigation() {
    let (mut p, l) = page(
        &[
            ("a.html", html("<title>A</title>", 0)),
            ("b.html", html("<title>B</title>", 200)),
            ("c.html", html("<title>C</title>", 0)),
        ],
        "<iframe id=f src=a.html></iframe><script>$f = $('f'); \
         $f.onload = () => log.push('load ' + $f.contentDocument.title);</script>",
    );
    assert_eq!(ev(&mut p, "log.join()"), "DCL,load A,top");
    ev(&mut p, "log = []; $f.src = 'b.html'; $f.src = 'c.html'; 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "[log.join(), $f.contentWindow.location.pathname].join('|')"), "load C|/dir/c.html");
    // Ответ `b.html` пришёл после отмены.
    std::thread::sleep(Duration::from_millis(300));
    idle(&mut p);
    assert_eq!(ev(&mut p, "[log.join(), $f.contentDocument.title].join('|')"), "load C|C");
    assert_eq!(*l.cancelled.lock().unwrap(), ["https://a.test/dir/b.html"]);
    // Синхронная отмена ответа, уже поставленного в очередь, и навигация к `about:blank`.
    ev(&mut p, "log = []; $f.src = 'a.html'; $f.src = 'about:blank'; 0");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "[log.join(), $f.contentWindow.location.href, $f.contentDocument.body !== null].join('|')"),
        "load |about:blank|true"
    );
}

/// Кадр, снятый во время загрузки: его ответ не нужен, `load` страницы не ждёт.
#[test]
fn removed_frame_releases_parent_load() {
    let (mut p, l) = page(
        &[("slow.html", html("<script>parent.log.push('never')</script>", 200))],
        "<iframe id=f src=slow.html></iframe><iframe id=g src=slow.html></iframe>\
         <script>watch(); addEventListener('DOMContentLoaded', () => document.getElementById('f').remove()); \
         document.getElementById('g').remove();</script>",
    );
    assert_eq!(ev(&mut p, "log.join()"), "DCL,top");
    std::thread::sleep(Duration::from_millis(300));
    idle(&mut p);
    assert_eq!(ev(&mut p, "[log.join(), frames.length].join('|')"), "DCL,top|0");
    assert_eq!(l.cancelled.lock().unwrap().len(), 2);
}

/// `javascript:` URL: строка — новый документ с URL прежнего; иначе у начального пустого
/// документа — снова `load`.
#[test]
fn javascript_urls() {
    let (mut p, _) = page(
        &[],
        "<iframe id=j src=\"javascript:'<p>js%20doc</p>'\"></iframe>\
         <iframe id=v src='javascript:void 0'></iframe>\
         <iframe id=s sandbox src=\"javascript:'x'\"></iframe><script>watch()</script>",
    );
    assert_eq!(ev(&mut p, "log.join()"), "DCL,j,v,top");
    assert_eq!(
        ev(&mut p, "[$('j').contentDocument.body.innerHTML, $('j').contentWindow.location.href, \
                    $('j').contentDocument.characterSet, $('v').contentDocument.body.innerHTML === ''].join()"),
        "<p>js doc</p>,about:blank,UTF-8,true"
    );
}

/// Запрет показа (`X-Frame-Options`, CSP `frame-ancestors`) и ошибка сети — страница ошибки
/// Chrome (своё происхождение) с `load` владельца; 204 — документ не меняется, без `load`.
#[test]
fn blocked_and_empty_responses() {
    let (mut p, _) = page(
        &[
            ("deny.html", with_header(html("<script>parent.log.push('shown')</script>", 0), "X-Frame-Options", "DENY")),
            (
                "fa.html",
                with_header(
                    with_header(html("<title>ok</title>", 0), "X-Frame-Options", "DENY"),
                    "Content-Security-Policy",
                    "frame-ancestors 'self'",
                ),
            ),
            (
                "empty.html",
                Route {
                    status: 204,
                    headers: vec![],
                    body: String::new(),
                    delay_ms: 0,
                },
            ),
        ],
        "<iframe id=d src=deny.html></iframe>\
         <iframe id=a src=fa.html></iframe>\
         <iframe id=e src=empty.html></iframe><script>watch()</script>",
    );
    assert_eq!(ev(&mut p, "log.join()"), "DCL,d,a,top");
    assert_eq!(
        ev(&mut p, "[$('d').contentDocument, $('a').contentDocument.title, $('e').contentWindow.location.href].join()"),
        ",ok,about:blank"
    );
    let errors = p.errors().messages;
    assert!(
        errors.iter().any(|m| m.contains("Refused to display 'https://a.test/dir/deny.html' in a frame")),
        "{errors:?}"
    );
}

/// Кадр с URL, который уже дважды есть среди предков, не грузится (Chromium
/// `IsSelfReferentialURL`); `file:` из документа `https:` — не грузится вовсе.
#[test]
fn recursion_and_local_resources() {
    let (mut p, l) = page(
        &[("self.html", html("<iframe id=in src=self.html></iframe><script>document.getElementById('in').onload = () => top.log.push('in')</script>", 0))],
        "<iframe id=a src=self.html></iframe>\
         <iframe id=b src=page.html></iframe>\
         <iframe id=c src='file:///etc/hosts'></iframe><script>watch()</script>",
    );
    // a → self.html → self.html → (третий — страница ошибки); b → page.html (404) — документ.
    assert_eq!(requests(&l).iter().filter(|u| u.ends_with("self.html")).count(), 2);
    assert!(requests(&l).iter().all(|u| !u.starts_with("file:")));
    assert_eq!(
        ev(
            &mut p,
            "[log.slice().sort().join(), \
              $('a').contentDocument.getElementById('in').contentDocument.getElementById('in').contentDocument].join('|')"
        ),
        "DCL,a,b,in,in,top|"
    );
}

/// Кадр того же происхождения без объявленной кодировки — кодировка родителя (объявление
/// в документе важнее).
#[test]
fn encoding_inherited_from_same_origin_parent() {
    let (mut p, _) = page_with(
        &[("same.html", html("<p>x", 0)), ("meta.html", html("<meta charset=koi8-r>", 0))],
        "<meta charset=shift_jis>",
        "<iframe id=s src=same.html></iframe><iframe id=m src=meta.html></iframe>",
    );
    assert_eq!(
        ev(&mut p, "[document.characterSet, $('s').contentDocument.characterSet, $('m').contentDocument.characterSet].join()"),
        "Shift_JIS,Shift_JIS,KOI8-R"
    );
}

/// Навигация кадра, начатая документом (Blink `FrameLoadRequest`): `location` кадра из
/// родителя — инициатор и реферер по родителю, политика — не `referrerpolicy` владельца
/// (только у атрибутов), фрагмент остаётся у документа; отправка формы `POST` в свой кадр —
/// метод, тело по `enctype` и его тип, инициатор и реферер — документ формы; `rel=noreferrer`
/// — без реферера.
#[test]
fn location_and_form_post_navigate_frame() {
    let form = "globalThis.send = (enctype, rel) => { const f = document.createElement('form'); \
        f.action = 'post.html'; f.method = 'POST'; if (enctype) f.enctype = enctype; if (rel) f.rel = rel; \
        for (const [n, v] of [['a', 'x y'], ['b', 'é']]) { const i = document.createElement('input'); \
        i.name = n; i.value = v; f.append(i); } document.body.append(f); f.submit(); }";
    let (mut p, l) = page(
        &[
            ("f.html", html("", 0)),
            ("https://b.test/n.html", html("<title>N</title>", 0)),
            ("g.html", html(&format!("<!doctype html><body><script>{form}</script>"), 0)),
            ("post.html", html("<title>P</title>", 0)),
        ],
        "<iframe id=f src=f.html referrerpolicy=no-referrer></iframe><iframe id=g src=g.html></iframe>",
    );
    ev(&mut p, "$('f').contentWindow.location = 'https://b.test/n.html#frag'");
    idle(&mut p);
    {
        let log = l.log.lock().unwrap();
        let r = log.iter().find(|r| r.url.as_str() == "https://b.test/n.html").expect("запрос n.html");
        assert_eq!(
            (r.method.as_str(), r.referrer.as_deref(), r.initiator.as_deref(), r.referrer_policy, r.destination),
            ("GET", Some("https://a.test/"), Some("https://a.test"), ReferrerPolicy::StrictOriginWhenCrossOrigin, Destination::Iframe)
        );
    }
    let posts = |l: &MemLoader| {
        l.log
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.url.path() == "/dir/post.html")
            .map(|r| {
                (
                    r.method.clone(),
                    String::from_utf8_lossy(r.body.as_deref().unwrap_or_default()).into_owned(),
                    r.headers.clone(),
                    r.referrer.clone(),
                    r.initiator.clone(),
                    r.referrer_policy,
                )
            })
            .collect::<Vec<_>>()
    };
    let ct = |v: &str| vec![("Content-Type".to_string(), v.to_string())];
    let s = |v: &str| Some(v.to_string());
    ev(&mut p, "$('g').contentWindow.send()");
    idle(&mut p);
    assert_eq!(ev(&mut p, "$('g').contentDocument.title"), "P");
    ev(&mut p, "$('g').src = 'g.html'");
    idle(&mut p);
    ev(&mut p, "$('g').contentWindow.send('TEXT/plain', 'NoReferrer')");
    idle(&mut p);
    assert_eq!(
        posts(&l),
        vec![
            (
                "POST".into(),
                "a=x+y&b=%C3%A9".into(),
                ct("application/x-www-form-urlencoded"),
                s("https://a.test/dir/g.html"),
                s("https://a.test"),
                ReferrerPolicy::StrictOriginWhenCrossOrigin
            ),
            ("POST".into(), "a=x y\r\nb=é\r\n".into(), ct("text/plain"), None, s("https://a.test"), ReferrerPolicy::NoReferrer),
        ]
    );
    // Документ другого происхождения зафиксирован в кадре.
    assert_eq!(ev(&mut p, "String($('f').contentDocument)"), "null");
}
