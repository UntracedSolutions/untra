//! `WindowProxy` и `Location` другого происхождения (ADR 058, HTML «CrossOriginProperties»).
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Url};

struct MemLoader {
    routes: HashMap<String, String>,
}

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        let (status, body) = match self.routes.get(request.url.as_str()) {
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
    let loader = Arc::new(MemLoader { routes: routes.iter().map(|(u, b)| (u.to_string(), b.to_string())).collect() });
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/dir/page.html").expect("URL теста")),
        loader: Some(loader),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><body><script>globalThis.log = [];</script>{body}");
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

const F: &str = "<!doctype html><iframe></iframe><script>parent.postMessage('hi', '*'); \
    try { parent.document } catch (e) { parent.postMessage(e.name + ':' + e.message, '*') }</script>";
const G: &str = "<!doctype html><script>parent.postMessage('g:' + location.href, '*')</script>";

/// Кадр `https://b.test/f.html` (в нём — свой кадр) в странице `https://a.test`; журнал
/// сообщений родителя: `origin|source — окно кадра|data`; помощники `w`, `t` (исход или
/// `имя: текст` исключения), `d` (дескриптор).
fn framed() -> Page {
    let mut p = page(
        &[("https://b.test/f.html", F), ("https://b.test/g.html", G), ("https://b.test/g.html?r", G)],
        "<iframe id=f src='https://b.test/f.html'></iframe><script>var w = document.getElementById('f').contentWindow; \
         addEventListener('message', e => log.push(e.origin + '|' + (e.source === w) + '|' + e.data)); \
         var t = g => { try { return String(g()) } catch (e) { return e.name + ': ' + e.message } }; \
         var d = (o, k) => { var x = Object.getOwnPropertyDescriptor(o, k); return Object.keys(x).map(n => n + '=' + \
           (typeof x[n] == 'function' ? 'fn ' + x[n].name + '/' + x[n].length : String(x[n]))).join(',') };</script>",
    );
    idle(&mut p);
    p
}

const BLOCKED: &str = "Blocked a frame with origin \"https://a.test\" from accessing a cross-origin frame.";

/// `parent.postMessage` из кадра другого происхождения: `origin` — происхождение кадра,
/// `source` — его окно; прочие свойства родителя — `SecurityError` с текстом Blink.
#[test]
fn frame_posts_to_parent() {
    let mut p = framed();
    assert_eq!(
        ev(&mut p, "log.join('\\n')"),
        "https://b.test|true|hi\n\
         https://b.test|true|SecurityError:Failed to read a named property 'document' from 'Window': \
         Blocked a frame with origin \"https://b.test\" from accessing a cross-origin frame."
    );
}

/// HTML «CrossOriginProperties» `WindowProxy`: индексы кадров, атрибуты (порядок IDL),
/// операции (порядок Blink — по имени), `then`; дескрипторы — аксессоры и данные без
/// записи, неперечислимые и настраиваемые; функции — свои, одни на контекст.
#[test]
fn window_proxy_properties() {
    let mut p = framed();
    let r = ev(
        &mut p,
        "[JSON.stringify(Object.getOwnPropertyNames(w)), Object.getOwnPropertySymbols(w).length, Object.keys(w).join(),
          d(w, 'location'), d(w, 'window'), d(w, 'postMessage'), d(w, 'then'),
          [w.self === w, w.window === w, w.frames === w, w.top === window, w.parent === window, w.opener, w.closed, w.length].join(),
          t(() => w[0].parent === w), t(() => w.postMessage === w.postMessage), t(() => w.postMessage === window.postMessage),
          t(() => w.then), t(() => w[Symbol.toStringTag]), t(() => Object.getPrototypeOf(w)), t(() => 'closed' in w)].join('\\n')",
    );
    assert_eq!(
        r,
        "[\"0\",\"window\",\"self\",\"location\",\"closed\",\"frames\",\"length\",\"top\",\"opener\",\"parent\",\
         \"blur\",\"close\",\"focus\",\"postMessage\",\"then\"]\n\
         3\n0\n\
         get=fn get location/0,set=fn set location/1,enumerable=false,configurable=true\n\
         get=fn get window/0,set=undefined,enumerable=false,configurable=true\n\
         value=fn postMessage/1,writable=false,enumerable=false,configurable=true\n\
         value=undefined,writable=false,enumerable=false,configurable=true\n\
         true,true,true,true,true,,false,1\n\
         true\ntrue\nfalse\nundefined\nundefined\nnull\ntrue"
    );
}

/// Прочее — `SecurityError`: у перехватчика — с местом отказа (Blink
/// `ExceptionMessages::AddContextToMessage`), без перехватчика (`in`, `delete`,
/// `defineProperty`, `setPrototypeOf`, вызов члена с чужим получателем) — без него.
#[test]
fn window_proxy_denials() {
    let mut p = framed();
    let r = ev(
        &mut p,
        "[t(() => w.document), t(() => { w.foo = 1 }), t(() => w[1]), t(() => w[Symbol.iterator]), t(() => 'document' in w),
          t(() => delete w.closed), t(() => Object.defineProperty(w, 'x', {value: 1})), t(() => Object.setPrototypeOf(w, {})),
          t(() => EventTarget.prototype.addEventListener.call(w, 'x', () => 0)),
          t(() => Object.getOwnPropertyDescriptor(window, 'name').get.call(w)),
          t(() => Object.getOwnPropertyDescriptor(window, 'closed').get.call(w))].join('\\n')",
    );
    let named = |what: &str, n: &str| format!("SecurityError: Failed to {what} a named property '{n}' {} 'Window': {BLOCKED}", if what == "set" { "on" } else { "from" });
    let bare = format!("SecurityError: {BLOCKED}");
    let expected = [
        named("read", "document"),
        named("set", "foo"),
        format!("SecurityError: Failed to read an indexed property [1] from 'Window': {BLOCKED}"),
        named("read", "[Symbol.iterator]"),
        bare.clone(),
        bare.clone(),
        bare.clone(),
        bare.clone(),
        bare.clone(),
        bare,
        "false".into(),
    ];
    assert_eq!(r, expected.join("\n"));
}

/// `Location` другого происхождения: сеттер `href` и `replace`; `location` окна — с
/// сеттером (`[PutForwards=href]`); чтение — `SecurityError`. Навигации доходят до кадра.
#[test]
fn location_cross_origin() {
    let mut p = framed();
    let r = ev(
        &mut p,
        "var l = w.location;
         [t(() => l.href), t(() => l.toString()), t(() => l.replace.name), t(() => Object.getOwnPropertyNames(l).join()),
          t(() => l === w.location), t(() => d(l, 'href'))].join('\\n')",
    );
    assert_eq!(
        r,
        format!(
            "SecurityError: Failed to read a named property 'href' from 'Location': {BLOCKED}\n\
             SecurityError: Failed to read a named property 'toString' from 'Location': {BLOCKED}\n\
             replace\nhref,replace,then\ntrue\n\
             get=undefined,set=fn set href/1,enumerable=false,configurable=true"
        )
    );
    ev(&mut p, "log = []; w.location = 'https://b.test/g.html'");
    idle(&mut p);
    ev(&mut p, "w.location.replace('https://b.test/g.html?r')");
    idle(&mut p);
    ev(&mut p, "w.location.href = 'https://b.test/g.html#x'");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join('\\n')"),
        "https://b.test|true|g:https://b.test/g.html\n\
         https://b.test|true|g:https://b.test/g.html?r\n\
         https://b.test|true|g:https://b.test/g.html#x"
    );
}
