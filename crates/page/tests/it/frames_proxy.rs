#![forbid(unsafe_code)]
//! `WindowProxy` кадра переживает навигацию (ADR 036, решение B; Blink `LocalWindowProxy`,
//! `WindowProxyManager`): ссылка родителя на прежнее `contentWindow` после фиксации нового
//! окна — тот же объект и ведёт в новое окно; прежний глобальный объект остаётся у функций
//! прежнего документа, его задачи и таймеры сняты.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Url};

const DOC: &str = "https://a.test/dir/page.html";

/// Загрузчик в памяти: URL → HTML (ответ сразу из `start`); нет маршрута — 404.
struct Mem(HashMap<String, String>);

impl ResourceLoader for Mem {
    fn start(&self, request: Request, reply: Reply) {
        let (status, body) = match self.0.get(request.url.as_str()) {
            Some(b) => (200, b.clone()),
            None => (404, String::new()),
        };
        reply.send(Ok(Response {
            nav: None,
            status,
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: body.into_bytes(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

fn page(routes: &[(&str, &str)], body: &str) -> Page {
    let base = Url::parse(DOC).unwrap();
    let loader = Mem(routes.iter().map(|(u, b)| (base.join(u).unwrap().to_string(), b.to_string())).collect());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(base),
        loader: Some(Arc::new(loader)),
        ..LoadOptions::DEFAULT
    };
    let html = format!(
        "<!DOCTYPE html><body><script>globalThis.log = []; globalThis.$ = id => document.getElementById(id);</script>{body}"
    );
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Документ `a.html`: переменная на глобальном объекте и функции, которые родитель держит
/// после навигации.
const A: &str = "<title>A</title><script>var marker = 1; \
    parent.oldThis = function () { return this; }; parent.oldMarker = () => marker; \
    parent.arm = () => setTimeout(() => parent.log.push('old timer'), 50);</script>";

#[test]
fn navigation_keeps_window_proxy() {
    let mut p = page(
        &[("a.html", A), ("b.html", "<title>B</title>")],
        "<iframe id=f src=a.html></iframe><script>globalThis.f = $('f');</script>",
    );
    assert_eq!(ev(&mut p, "globalThis.w0 = f.contentWindow; [w0.marker, w0.document.title].join()"), "1,A");
    // Документ не начальный: новое окно (Blink `ShouldReuseDOMWindow` — нет), тот же прокси.
    ev(&mut p, "arm(); f.src = 'b.html'; 0");
    idle(&mut p);
    assert_eq!(
        ev(
            &mut p,
            "[f.contentWindow === w0, frames[0] === w0, w0.marker, w0.document.title, w0.location.href, \
              w0.closed, w0.document === f.contentDocument, w0.parent === window, w0.frameElement === f].join()"
        ),
        "true,true,,B,https://a.test/dir/b.html,false,true,true,true"
    );
    // Функции прежнего документа: `this` нестрогой — тот же прокси (уже нового окна), имена —
    // на прежнем глобальном объекте; таймер прежнего документа снят.
    assert_eq!(ev(&mut p, "[oldThis() === w0, oldMarker(), log.join()].join()"), "true,1,");
    // Прокси нового окна — снова тот же после следующей навигации.
    ev(&mut p, "f.src = 'a.html'; 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "[f.contentWindow === w0, w0.document.title, w0.marker].join()"), "true,A,1");
}

/// Другое происхождение и `javascript:` с новым документом — тот же прокси.
#[test]
fn proxy_survives_cross_origin_and_javascript_url() {
    let mut p = page(
        &[("a.html", A), ("https://b.test/c.html", "<title>C</title>"), ("b.html", "<title>B</title>")],
        "<iframe id=f src=a.html></iframe><script>globalThis.f = $('f');</script>",
    );
    ev(&mut p, "globalThis.w0 = f.contentWindow; f.src = 'https://b.test/c.html'; 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "[f.contentWindow === w0, frames[0] === w0, frames.length].join()"), "true,true,1");
    // Обратно к тому же происхождению: доступ через тот же прокси.
    ev(&mut p, "f.src = 'b.html'; 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "[f.contentWindow === w0, w0.document.title].join()"), "true,B");
    ev(&mut p, "f.src = \"javascript:'<title>J</title>'\"; 0");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "[f.contentWindow === w0, w0.document.title, w0.location.href].join()"),
        "true,J,https://a.test/dir/b.html"
    );
}

/// Кадр в кадре: ссылка на внутреннее окно и его `parent` после навигации внутреннего кадра.
#[test]
fn nested_frame_proxy() {
    let mut p = page(
        &[("outer.html", "<iframe src=a.html></iframe>"), ("a.html", A), ("b.html", "<title>B</title>")],
        "<iframe id=f src=outer.html></iframe><script>globalThis.f = $('f');</script>",
    );
    ev(&mut p, "globalThis.inner = f.contentWindow.frames[0]; f.contentDocument.querySelector('iframe').src = 'b.html'; 0");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "[f.contentWindow.frames[0] === inner, inner.document.title, inner.parent === f.contentWindow, inner.top === window].join()"),
        "true,B,true,true"
    );
}

/// Много навигаций со сборками мусора: прокси один, прежние окна не мешают.
#[test]
fn repeated_navigations_with_gc() {
    let mut p = page(
        &[("a.html", A), ("b.html", "<title>B</title>")],
        "<iframe id=f src=a.html></iframe><script>globalThis.f = $('f'); globalThis.w0 = f.contentWindow;</script>",
    );
    for i in 0..6 {
        let next = if i % 2 == 0 { "b.html" } else { "a.html" };
        ev(&mut p, &format!("f.src = '{next}'; 0"));
        idle(&mut p);
        p.collect_garbage();
        let title = if i % 2 == 0 { "B" } else { "A" };
        assert_eq!(ev(&mut p, "[f.contentWindow === w0, w0.document.title].join()"), format!("true,{title}"));
    }
}
