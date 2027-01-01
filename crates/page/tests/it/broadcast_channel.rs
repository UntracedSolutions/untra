#![forbid(unsafe_code)]
//! `BroadcastChannel` (HTML §9.6, Blink `broadcast_channel.cc`): конструктор и ошибки
//! (WPT `webmessaging/broadcastchannel/interface.any.js`), событие, порядок доставки и
//! закрытие (`basics.any.js`), окно и кадры одного происхождения, снятый кадр
//! (`detached-iframe.html`), кадр другого происхождения и непрозрачное происхождение
//! (`cross-origin.html`, `sandbox.html`). Ожидания — Chrome 157 (все подтесты PASS).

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

#[test]
fn interface() {
    let mut p = page(&[], "");
    assert_eq!(
        ev(
            &mut p,
            "[new BroadcastChannel(null).name, new BroadcastChannel(undefined).name, new BroadcastChannel('fooBar').name,\
              new BroadcastChannel(123).name, new BroadcastChannel('') instanceof EventTarget,\
              Object.prototype.toString.call(new BroadcastChannel('')), new BroadcastChannel('').onmessage,\
              new BroadcastChannel('').onmessageerror].map(String).join()"
        ),
        "null,undefined,fooBar,123,true,[object BroadcastChannel],null,null"
    );
    let err = |p: &mut Page, src: &str| ev(p, &format!("try {{ {src}; 'нет исключения' }} catch (e) {{ e.name + ': ' + e.message }}"));
    assert_eq!(
        err(&mut p, "new BroadcastChannel()"),
        "TypeError: Failed to construct 'BroadcastChannel': 1 argument required, but only 0 present."
    );
    assert_eq!(
        err(&mut p, "BroadcastChannel('')"),
        "TypeError: Failed to construct 'BroadcastChannel': Please use the 'new' operator, this DOM object constructor cannot be called as a function."
    );
    assert_eq!(
        err(&mut p, "new BroadcastChannel('').postMessage()"),
        "TypeError: Failed to execute 'postMessage' on 'BroadcastChannel': 1 argument required, but only 0 present."
    );
    assert_eq!(err(&mut p, "new BroadcastChannel('').postMessage(null)"), "нет исключения");
    assert_eq!(err(&mut p, "const c = new BroadcastChannel(''); c.close(); c.close()"), "нет исключения");
    assert_eq!(
        err(&mut p, "const c = new BroadcastChannel(''); c.close(); c.postMessage('')"),
        "InvalidStateError: Failed to execute 'postMessage' on 'BroadcastChannel': Channel is closed"
    );
    assert_eq!(
        err(&mut p, "new BroadcastChannel('').postMessage(Symbol())"),
        "DataCloneError: Failed to execute 'postMessage' on 'BroadcastChannel': Symbol() could not be cloned."
    );
    assert_eq!(
        err(&mut p, "const c = new BroadcastChannel(''); c.close(); c.postMessage(Symbol())"),
        "InvalidStateError: Failed to execute 'postMessage' on 'BroadcastChannel': Channel is closed"
    );
}

#[test]
fn event_and_order() {
    let mut p = page(&[], "");
    // `basics.any.js`: «postMessage results in correct event», «messages are delivered in port
    // creation order»; доставка — задачей, не себе.
    assert_eq!(
        ev(
            &mut p,
            "const c1 = new BroadcastChannel('order'), c2 = new BroadcastChannel('order'), c3 = new BroadcastChannel('order');\
             const other = new BroadcastChannel('other');\
             other.onmessage = () => log.push('other');\
             const h = e => log.push([[c1, c2, c3].indexOf(e.target) + 1, e.data].join(':'));\
             c1.onmessage = h; c2.onmessage = h; c3.addEventListener('message', h);\
             c2.addEventListener('message', e => { if (e.data === 'from c1') log.push([e instanceof MessageEvent, e.type,\
               e.origin, e.source, e.ports.length, Object.isFrozen(e.ports), e.lastEventId === '', e.isTrusted,\
               e.bubbles, e.cancelable].join()) });\
             c1.postMessage('from c1'); c3.postMessage('from c3'); c2.postMessage('done');\
             String(log.length)"
        ),
        "0"
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join('|')"),
        "2:from c1|true,message,https://a.test,,0,true,true,true,false,false|3:from c1|1:from c3|2:from c3|1:done|3:done"
    );
    // Значение — копия.
    assert_eq!(
        ev(
            &mut p,
            "log = []; window.o = { n: [1, 2] }; c2.onmessage = e => log.push(e.data !== o, JSON.stringify(e.data));\
             c1.onmessage = null; c3.postMessage(o); 'ok'"
        ),
        "ok"
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join('|')"), "true|{\"n\":[1,2]}");
}

#[test]
fn close() {
    let mut p = page(&[], "");
    // `basics.any.js`: закрытый не получает, в том числе закрытый после `postMessage` и в
    // обработчике (уже поставленные задачи), новый канал во время доставки работает.
    ev(
        &mut p,
        "const a1 = new BroadcastChannel('closed'), a2 = new BroadcastChannel('closed'), a3 = new BroadcastChannel('closed');\
         a2.onmessage = () => log.push('a2'); a3.onmessage = e => log.push('a3:' + e.data);\
         a2.close(); a1.postMessage('x');\
         const b1 = new BroadcastChannel('closed-after'), b2 = new BroadcastChannel('closed-after'), b3 = new BroadcastChannel('closed-after');\
         b2.onmessage = () => log.push('b2'); b3.onmessage = e => log.push('b3:' + e.data);\
         b1.postMessage('y'); b2.close();\
         const c1 = new BroadcastChannel('close-in-onmessage'), c2 = new BroadcastChannel('close-in-onmessage'),\
           c3 = new BroadcastChannel('close-in-onmessage');\
         c2.onmessage = e => log.push('c2:' + e.data); c3.onmessage = e => log.push('c3:' + e.data);\
         c2.addEventListener('message', () => c2.close());\
         c1.postMessage('first'); c1.postMessage('done');\
         const d1 = new BroadcastChannel('create-in-onmessage'), d2 = new BroadcastChannel('create-in-onmessage');\
         d1.onmessage = e => log.push('d1:' + e.data);\
         d2.onmessage = e => { log.push('d2:' + e.data); d2.close();\
           const d3 = new BroadcastChannel('create-in-onmessage'); d3.onmessage = e => log.push('d3:' + e.data);\
           d1.postMessage('done') };\
         d1.postMessage('first'); d2.postMessage('second');",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join('|')"), "a3:x|b3:y|c2:first|c3:first|c3:done|d2:first|d1:second|d3:done");
}

#[test]
fn same_origin_frames() {
    let mut p = page(&[], "<iframe></iframe>");
    // Окно и кадр одного происхождения: доставка в обе стороны, не себе; значение — в realm
    // получателя, `origin` — его происхождение.
    ev(
        &mut p,
        "const w = frames[0];\
         const top1 = new BroadcastChannel('bridge'), inner = new w.BroadcastChannel('bridge');\
         top1.onmessage = e => log.push('top:' + e.data.v + ':' + (e.data instanceof Object) + ':' + e.origin);\
         inner.onmessage = e => log.push('frame:' + e.data.v + ':' + (e.data instanceof w.Object) + ':' + e.origin +\
           ':' + (e instanceof w.MessageEvent));\
         inner.postMessage({ v: 'up' }); top1.postMessage({ v: 'down' });",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join('|')"), "top:up:true:https://a.test|frame:down:true:https://a.test:true");
}

#[test]
fn detached_frame() {
    // `detached-iframe.html`: каналы снятого кадра молча не шлют и не получают — созданные до
    // и после снятия.
    let mut p = page(&[], "<iframe></iframe>");
    ev(
        &mut p,
        "const w = frames[0], C = w.BroadcastChannel;\
         window.before = new C('d'); window.before2 = new C('d');\
         before.onmessage = e => log.push('before:' + e.data); before2.onmessage = e => log.push('before2:' + e.data);\
         window.top1 = new BroadcastChannel('d'); top1.onmessage = e => log.push('top:' + e.data);\
         document.querySelector('iframe').remove();\
         window.after = new C('d'); after.onmessage = e => log.push('after:' + e.data);",
    );
    assert_eq!(
        ev(
            &mut p,
            "before.postMessage('b'); after.postMessage('a'); top1.postMessage('t');\
             [before.name, after.name].join()"
        ),
        "d,d"
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join('|')"), "");
    // Закрытие явное — исключение и у канала снятого кадра.
    assert_eq!(
        ev(&mut p, "after.close(); try { after.postMessage(1); 'нет' } catch (e) { e.name }"),
        "InvalidStateError"
    );
}

const CROSS: &str = "<!doctype html><script>new BroadcastChannel('x').postMessage('cross');\
    parent.postMessage('cross sent', '*')</script>";
const SAME: &str = "<!doctype html><script>new BroadcastChannel('x').postMessage('same');\
    parent.postMessage('same sent', '*')</script>";
const SANDBOXED: &str = "<!doctype html><script>const a = new BroadcastChannel('x'), b = new BroadcastChannel('x');\
    b.onmessage = e => parent.postMessage('sandbox got ' + e.data + ' ' + e.origin, '*');\
    a.postMessage('own'); parent.postMessage('sandbox sent', '*')</script>";

#[test]
fn origins() {
    // `cross-origin.html`: другое происхождение не слышно; `sandbox.html`/`opaque-origin.html`:
    // непрозрачное происхождение — канал работает только внутри себя, `origin` — `null`.
    let mut p = page(
        &[("https://b.test/c.html", CROSS), ("https://a.test/s.html", SAME), ("https://a.test/sb.html", SANDBOXED)],
        "<script>const c = new BroadcastChannel('x'); c.onmessage = e => log.push('got ' + e.data);\
         onmessage = e => log.push(e.data);</script>\
         <iframe src='https://b.test/c.html'></iframe><iframe sandbox='allow-scripts' src='https://a.test/sb.html'></iframe>\
         <iframe src='https://a.test/s.html'></iframe>",
    );
    idle(&mut p);
    let mut got: Vec<String> = ev(&mut p, "log.join('|')").split('|').map(String::from).collect();
    got.sort();
    assert_eq!(got, ["cross sent", "got same", "same sent", "sandbox got own null", "sandbox sent"]);
}

#[test]
fn third_party_frame_is_partitioned() {
    // Ключ хранения (`CalculateStorageKey`): `a.test` внутри `b.test` — межсайтовая цепочка
    // предков, верхнее окно `a.test` её не слышит (`cross-partition.https.tentative.html`).
    let mut p = page(
        &[
            ("https://b.test/mid.html", "<!doctype html><iframe src='https://a.test/deep.html'></iframe>"),
            (
                "https://a.test/deep.html",
                "<!doctype html><script>new BroadcastChannel('x').postMessage('deep');\
                 top.postMessage('deep sent', '*')</script>",
            ),
        ],
        "<script>const c = new BroadcastChannel('x'); c.onmessage = e => log.push('got ' + e.data);\
         onmessage = e => log.push(e.data);</script><iframe src='https://b.test/mid.html'></iframe>",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join('|')"), "deep sent");
}

#[test]
fn frame_detached_while_serializing() {
    let mut p = page(&[], "<iframe></iframe>");
    ev(
        &mut p,
        "const inner = new frames[0].BroadcastChannel('g'), top1 = new BroadcastChannel('g');\
         top1.onmessage = e => log.push('top');\
         inner.postMessage({ get v() { document.querySelector('iframe').remove(); return 1; } });",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join('|')"), "");
}
