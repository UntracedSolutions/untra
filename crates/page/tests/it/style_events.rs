#![forbid(unsafe_code)]
//! `load` и `error` элемента `<style>` (Blink `StyleElement::Process` →
//! `HTMLStyleElement::NotifyLoadedSheetAndAllCriticalSubresources`): ожидания сняты в Chrome 157.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadError, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Tainting, Url};
use untra_profile::Profile;

/// Ответы по пути; `/held*` — ответ за тестом ([`release`]), `/reset.css` — ошибка сети.
#[derive(Default)]
struct Server {
    held: Mutex<Vec<(Request, Reply)>>,
    seen: Mutex<Vec<String>>,
}

fn respond(request: Request, reply: Reply) {
    let (status, ty, body) = match request.url.path() {
        "/reset.css" => return reply.send(Err(LoadError("net::ERR_CONNECTION_RESET".into()))),
        "/404.css" => (404, "text/css", "i{}"),
        "/mime.css" => (200, "text/plain", "i{}"),
        "/nest.css" => (200, "text/css", "@import 'ok.css';b{}"),
        "/nest404.css" => (200, "text/css", "@import '404.css';b{}"),
        "/frame.html" => (200, "text/html", "<!DOCTYPE html><body>"),
        _ => (200, "text/css", "i{}"),
    };
    reply.send(Ok(Response {
        nav: None,
        status,
        headers: vec![("content-type".into(), ty.into())],
        body: body.as_bytes().to_vec(),
        url: request.url,
        redirects: vec![],
        status_text: String::new(),
        tainting: Tainting::Basic,
    }));
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push(request.url.path().to_owned());
        if request.url.path().starts_with("/held") {
            self.held.lock().unwrap().push((request, reply));
        } else {
            respond(request, reply);
        }
    }
}

const HEAD: &str = "<!DOCTYPE html><html><head><script>
    var log = [];
    const note = e => { if (e.target.localName === 'style') log.push((e.target.id || 'style') + ':' + e.type); };
    document.addEventListener('load', note, true);
    document.addEventListener('error', note, true);
    document.addEventListener('DOMContentLoaded', () => log.push('DCL'));
    addEventListener('load', () => log.push('window'));
    const put = (text, id = 's') => {
      const s = document.createElement('style');
      s.id = id;
      if (text !== undefined) s.textContent = text;
      document.head.append(s);
      return s;
    };</script>";

fn page(body: &str) -> (Page, Arc<Server>) {
    load(&format!("{HEAD}{body}"))
}

fn load(html: &str) -> (Page, Arc<Server>) {
    let server = Arc::new(Server::default());
    let profile: Profile =
        untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        loader: Some(server.clone()),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    (p, server)
}

/// До простоя; придержанный ответ — предел времени.
fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(300) });
}

fn log(p: &mut Page) -> String {
    p.evaluate("log.splice(0).join(' ')").unwrap()
}

/// Журнал после скрипта `src` на загруженной странице.
fn after(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }} void 0")).unwrap_or_else(|e| panic!("{src}: {e}"));
    idle(p);
    log(p)
}

fn release(server: &Server, p: &mut Page) {
    for (request, reply) in std::mem::take(&mut *server.held.lock().unwrap()) {
        respond(request, reply);
    }
    idle(p);
}

/// Каждое выражение — на той же странице после её загрузки.
fn check(cases: &[(&str, &str)]) {
    let (mut p, _) = page("<body>");
    log(&mut p);
    let bad: Vec<String> = cases
        .iter()
        .filter_map(|(src, want)| {
            let got = after(&mut p, src);
            (got != *want).then(|| format!("{src}\n  получено «{got}», в Chrome «{want}»"))
        })
        .collect();
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn text_and_type() {
    check(&[
        ("put()", "s:load"),
        ("put('  ')", "s:load"),
        ("put('a{')", "s:load"),
        ("put('a{}').media = 'print'", "s:load"),
        ("const s = document.createElement('style'); s.type = 'TEXT/CSS'; document.head.append(s)", "style:load"),
        ("const s = document.createElement('style'); s.type = 'text/plain'; document.head.append(s)", ""),
        ("const s = document.createElement('style'); s.type = ' text/css'; document.head.append(s)", ""),
    ]);
}

#[test]
fn imports() {
    check(&[
        ("put('@import \"ok.css\";')", "s:load"),
        ("put('@import \"ok.css?1\";a{}')", "s:load"),
        ("put('@import \"404.css\";')", "s:error"),
        ("put('@import \"404.css\";b{}')", "s:error"),
        ("put('@import \"ok.css?2\";@import \"404.css?2\";')", "s:error"),
        ("put('@import \"reset.css\";')", "s:error"),
        ("put('@import \"mime.css\";')", "s:load"),
        ("put('@import \"nest.css\";')", "s:load"),
        ("put('@import \"nest404.css\";')", "s:load"),
        ("put('@import \"http://\";')", "s:error"),
        ("put('@import \"\";')", "s:load"),
        ("put('@import \"404.css?3\" supports(foo:bar);')", "s:load"),
        ("put('a{}@import \"404.css?4\";')", "s:load"),
    ]);
}

/// Импорт с ложным `supports()` не запрашивается; негодный адрес импорта — ошибка и у `link`.
#[test]
fn import_requests() {
    let (mut p, server) = page("<body>");
    after(&mut p, "put('@import \"no.css\" supports(foo:bar);@import \"yes.css\" print;')");
    let seen: Vec<String> = server.seen.lock().unwrap().iter().filter(|p| p.ends_with(".css")).cloned().collect();
    assert_eq!(seen, ["/yes.css"]);
    let link = "const l = document.createElement('link'); l.rel = 'stylesheet';
                l.onload = l.onerror = e => log.push(e.type);
                l.href = 'data:text/css,@import \"http://\";'; document.head.append(l)";
    assert_eq!(after(&mut p, link), "error");
}

/// Событий столько, сколько обработок таблицы.
#[test]
fn edits() {
    check(&[
        ("window.s = put('a{}')", "s:load"),
        ("s.textContent = 'b{}'", "s:load s:load"),
        ("s.innerHTML = 'c{}'", "s:load s:load"),
        ("s.firstChild.data = s.firstChild.data", "s:load"),
        ("s.firstChild.appendData('d{}')", "s:load"),
        ("s.firstChild.splitText(1)", "s:load s:load"),
        ("s.normalize()", "s:load s:load"),
        ("s.replaceChildren('a{}', 'b{}')", "s:load s:load s:load"),
        ("s.append('c{}', 'd{}')", "s:load s:load"),
        ("s.textContent = ''", "s:load"),
        ("s.textContent = ''", ""),
        ("s.append(document.createComment('x'))", "s:load"),
        ("s.firstChild.data = 'y'", "s:load"),
        ("s.append(document.createElement('b'))", "s:load"),
        ("s.lastChild.append('text')", ""),
        ("const x = document.createElement('style'); x.id = 'in'; s.append(x)", "in:load s:load"),
        ("const n = put(undefined, 'n'); n.append('a{}'); n.append('b{}'); n.append('c{}')", "n:load n:load n:load n:load"),
    ]);
}

#[test]
fn attributes() {
    check(&[
        ("window.s = put('a{}')", "s:load"),
        ("s.media = 'print'; s.title = 't'; s.nonce = 'n'; s.setAttribute('blocking', 'render')", ""),
        ("s.disabled = true; s.sheet.disabled = false; s.sheet.insertRule('b{}')", ""),
        ("s.type = 'text/css'", "s:load"),
        ("s.type = 'text/css'", "s:load"),
        ("s.type = 'x'", ""),
        ("s.textContent = 'c{}'", ""),
        ("s.removeAttribute('type')", "s:load"),
    ]);
}

#[test]
fn insertion() {
    check(&[
        ("document.body.innerHTML = '<div><style id=a>a{}</style></div><style id=b></style>'", "a:load b:load"),
        ("document.body.insertAdjacentHTML('beforeend', '<style id=c></style>')", "c:load"),
        ("window.h = document.createElement('div'); document.body.append(h);
          h.attachShadow({ mode: 'open' }).innerHTML = '<style onload=\"log.push(1)\"></style>'", "1"),
        ("document.createElement('div').innerHTML = '<style></style>'", ""),
        ("document.body.innerHTML = '<template><style></style></template>'", ""),
        ("window.s = put(); s.onload = () => log.push(s.isConnected); s.remove()", "false"),
        ("s.onload = null; document.head.append(s); s.remove(); document.head.append(s)", "s:load s:load"),
        ("document.body.append(s)", "s:load"),
        ("const d = document.createElement('div'); d.append(s); document.body.append(d.cloneNode(true))", "s:load"),
    ]);
}

#[test]
fn other_documents() {
    check(&[
        ("window.d = document.implementation.createHTMLDocument('');
          window.mk = t => { const s = d.createElement('style'); s.textContent = t;
            s.onload = s.onerror = e => log.push(e.type); d.head.append(s); };
          mk('a{}')", "load"),
        ("mk('@import \"https://a.test/ok.css\";')", "error"),
        ("mk('@import \"/ok.css\";'); mk('@import \"//\";')", "load load"),
        ("mk('@import \"http://\";')", "error"),
        ("d.head.innerHTML = '<style></style>'; const c = d.cloneNode(true);
          c.querySelector('style').onload = () => log.push('clone')", "clone"),
        ("const x = new DOMParser().parseFromString('<style id=p></style>', 'text/html');
          document.head.append(x.querySelector('style'))", "p:load p:load"),
        ("window.xml = body => { const x = new DOMParser().parseFromString(
              `<html xmlns=\"http://www.w3.org/1999/xhtml\">${body}</html>`, 'application/xhtml+xml');
            for (const s of x.querySelectorAll('style')) s.onload = s.onerror = e => log.push(s.id + ':' + e.type); };
          xml('<style id=\"x\">a{}<!-- -->b{}</style><style id=\"y\"/>')", "x:load y:load"),
        ("xml('<style id=\"x\">a{}</style><style id=\"y\">a{}<b></style>')", "x:load"),
        ("window.f = document.createElement('iframe'); document.body.append(f);
          const s = f.contentDocument.createElement('style');
          s.onload = e => log.push(e instanceof f.contentWindow.Event, e.target === s);
          f.contentDocument.head.append(s)", "true true"),
        ("const s = f.contentDocument.createElement('style'); s.onload = () => log.push('нет');
          f.contentDocument.head.append(s); f.remove()", ""),
    ]);
}

#[test]
fn event_shape_and_listeners() {
    check(&[
        ("const s = put();
          s.addEventListener('load', e => log.push(e.constructor.name, e.isTrusted, e.bubbles, e.cancelable, e.composed,
            e.composedPath().includes(document), e.composedPath().includes(window)))",
         "s:load Event true false false false true false"),
        ("document.head.insertAdjacentHTML('beforeend', '<style onload=\"log.push(event.type)\"></style>')", "style:load load"),
        ("window.w = e => log.push('w:' + e.type); addEventListener('load', w, true); addEventListener('error', w, true); put()",
         "s:load"),
        ("put('@import \"404.css\";')", "w:error s:error"),
        ("removeEventListener('load', w, true); removeEventListener('error', w, true);
          const s = put(); Promise.resolve().then(() => { s.onload = () => log.push('micro'); })", "s:load micro"),
        ("const s = put(); setTimeout(() => { s.onload = () => log.push('поздно'); }, 30)", "s:load"),
    ]);
}

/// Без слушателя захвата `load` не рассылается (Blink `HasListenerType`), но слушатель, который
/// мог бы событие получить, получает его и добавленный после вставки. Признак не снимается, поэтому
/// каждый случай — на своей странице.
#[test]
fn late_listeners() {
    let cases = [
        "const s = put(); s.onload = () => log.push('got')",
        "const s = put(); s.addEventListener('load', () => log.push('got'))",
        "const s = put(); queueMicrotask(() => s.setAttribute('onload', \"log.push('got')\"))",
        "put(); document.addEventListener('load', () => log.push('got'), true)",
        "put(); document.head.addEventListener('load', () => log.push('got'), { capture: true })",
        // Признак переезжает с узлом в новый документ (Blink `MoveEventListenersToNewDocument`).
        "const d = document.implementation.createHTMLDocument(''); const h = d.createElement('div');
         h.addEventListener('load', () => log.push('got'), true); document.body.append(h);
         h.append(document.createElement('style'))",
    ];
    for src in cases {
        let (mut p, _) = load(
            "<!DOCTYPE html><head><script>var log = [];
             const put = () => document.head.appendChild(document.createElement('style'));</script></head><body>",
        );
        assert_eq!(after(&mut p, src), "got", "{src}");
    }
}

#[test]
fn order() {
    let (mut p, _) = page(
        "<style id=a></style><script>
           Promise.resolve().then(() => log.push('micro')); log.push('script');
         </script><script>log.push('next');
           document.addEventListener('DOMContentLoaded', () => put('', 'dcl'));
           addEventListener('load', () => put('', 'late'));
         </script>",
    );
    // Положение `a:load` относительно `DCL` на такой странице в Chrome 157 не снято: это поведение
    // нашей реализации. В снятых `parse-order`, `parse-ext` (скрипты с задержкой) `load` раньше DCL.
    assert_eq!(log(&mut p), "script micro next DCL a:load dcl:load window late:load");
    let src = "const c = new MessageChannel; c.port1.onmessage = () => { log.push('message'); c.port1.close(); };
               c.port2.postMessage(0); setTimeout(() => log.push('timer')); put('', 'x'); put('', 'y'); log.push('sync')";
    // Таймер без задержки — такая же задача без срока, в очереди с постановки: раньше `put` после него.
    assert_eq!(after(&mut p, src), "sync message timer x:load y:load");
}

/// Импорт держит `load` окна; правка снимает ожидание прежней таблицы, снятый элемент не ждёт.
#[test]
fn pending_import() {
    let (mut p, server) = page("<style id=a>@import 'held.css';</style><body>");
    assert_eq!(log(&mut p), "DCL");
    release(&server, &mut p);
    assert_eq!(log(&mut p), "a:load window");
    for (n, (edit, now, then)) in [
        ("s.remove()", "", ""),
        ("s.remove(); document.head.append(s)", "", "s:load"),
        ("s.textContent = 'a{}'", "s:load s:load", ""),
        ("s.replaceChildren(s.textContent)", "s:load", "s:load"),
        ("s.append('a{}')", "", "s:load"),
        ("s.type = 'x'", "", ""),
        ("s.sheet.disabled = true", "", "s:load"),
        ("s.sheet.deleteRule(0)", "", ""),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(after(&mut p, &format!("window.s = put('@import \"held{n}.css\";')")), "", "{edit}");
        assert_eq!(after(&mut p, edit), now, "{edit}: сразу");
        release(&server, &mut p);
        assert_eq!(log(&mut p), then, "{edit}: после ответа");
    }
}

/// Запрет CSP: `error` на каждую обработку, и у пустого, и при любом `type`; с `nonce` — `load`.
#[test]
fn csp() {
    let (mut p, _) = page(
        "<meta http-equiv=Content-Security-Policy content=\"style-src 'nonce-ok'\"><style id=a>a{}</style>\
         <style id=n nonce=ok>a{}</style><style id=e></style><style id=t type=text/plain>x</style><body>",
    );
    assert_eq!(log(&mut p), "DCL a:error n:load e:error t:error window");
    assert_eq!(after(&mut p, "put('a{}').append('b{}')"), "s:error s:error");
}
