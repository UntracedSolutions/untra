#![forbid(unsafe_code)]
//! `Window.postMessage` (HTML § 9.3.3 «window post message steps», Blink
//! `DOMWindow::postMessage` + `LocalDOMWindow::SchedulePostMessage`): обе перегрузки,
//! `targetOrigin`, перенос, отправитель — окно incumbent realm, доставка между кадрами.

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/dir/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const FRAME: &str = "<!DOCTYPE html><body><iframe></iframe>";

#[test]
fn same_window_delivers_asynchronously() {
    let mut p = load("<!DOCTYPE html><body>");
    assert_eq!(
        ev(
            &mut p,
            "window.log = [];
             onmessage = e => log.push([e.constructor.name, JSON.stringify(e.data), e.origin, e.source === window,
               e.ports.length, Object.isFrozen(e.ports), e.isTrusted, e.bubbles, e.cancelable, e.lastEventId === '',
               e.target === window, e.userActivation].join());
             postMessage({ a: 1 }, '*');
             postMessage('b', '/');
             postMessage('c', { targetOrigin: 'https://a.test/other/x?y' });
             postMessage('d');
             postMessage('e', {});
             String(log.length)"
        ),
        "0"
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join('\\n')"),
        "MessageEvent,{\"a\":1},https://a.test,true,0,true,true,false,false,true,true,\n\
         MessageEvent,\"b\",https://a.test,true,0,true,true,false,false,true,true,\n\
         MessageEvent,\"c\",https://a.test,true,0,true,true,false,false,true,true,\n\
         MessageEvent,\"d\",https://a.test,true,0,true,true,false,false,true,true,\n\
         MessageEvent,\"e\",https://a.test,true,0,true,true,false,false,true,true,"
    );
    // Значение — копия, а не тот же объект.
    assert_eq!(ev(&mut p, "window.o = { n: 1 }; onmessage = e => window.same = e.data === o; postMessage(o, '*'); 'ok'"), "ok");
    idle(&mut p);
    assert_eq!(ev(&mut p, "String(same)"), "false");
}

#[test]
fn target_origin_mismatch_is_not_delivered() {
    let mut p = load("<!DOCTYPE html><body>");
    ev(
        &mut p,
        "window.got = [];
         onmessage = e => got.push(e.data);
         postMessage(1, 'https://b.test');
         postMessage(2, 'http://a.test');
         postMessage(3, 'https://a.test:444');
         postMessage(4, { targetOrigin: 'https://b.test' });
         postMessage(5, 'https://a.test');
         postMessage(6, 'file:///x');",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "got.join()"), "5");
}

#[test]
fn invalid_target_origin_is_syntax_error() {
    let mut p = load("<!DOCTYPE html><body>");
    assert_eq!(
        ev(
            &mut p,
            "var t = f => { try { f(); return 'ok'; } catch (e) { return e.name + ': ' + e.message; } };
             [t(() => postMessage(1, 'nope')), t(() => postMessage(1, 'data:,x')), t(() => postMessage(1, 'about:blank')),
              t(() => postMessage(1, { targetOrigin: '' }))].join('\\n')"
        ),
        "SyntaxError: Failed to execute 'postMessage' on 'Window': Invalid target origin 'nope' in a call to 'postMessage'.\n\
         SyntaxError: Failed to execute 'postMessage' on 'Window': Invalid target origin 'data:,x' in a call to 'postMessage'.\n\
         SyntaxError: Failed to execute 'postMessage' on 'Window': Invalid target origin 'about:blank' in a call to 'postMessage'.\n\
         SyntaxError: Failed to execute 'postMessage' on 'Window': Invalid target origin '' in a call to 'postMessage'."
    );
    // Порядок Blink: сериализация с переносом — до разбора `targetOrigin` (буфер уже
    // отсоединён), отвязка портов — после (порт остаётся рабочим).
    assert_eq!(
        ev(
            &mut p,
            "var b = new ArrayBuffer(8); var c = new MessageChannel();
             var r = [t(() => postMessage(() => 0, 'nope')).split(':')[0], t(() => postMessage(b, 'nope', [b])).split(':')[0], b.byteLength,
                      t(() => postMessage(0, 'nope', [c.port1])).split(':')[0]];
             c.port2.onmessage = e => window.portGot = e.data;
             c.port1.postMessage('alive');
             r.join()"
        ),
        "DataCloneError,SyntaxError,0,SyntaxError"
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "portGot"), "alive");
}

#[test]
fn delegate_needs_user_activation() {
    let mut p = load("<!DOCTYPE html><body>");
    assert_eq!(
        ev(
            &mut p,
            "var t = f => { try { f(); return 'ok'; } catch (e) { return e.name + ': ' + e.message; } };
             [t(() => postMessage(1, { delegate: 'payment' })), t(() => postMessage(1, { targetOrigin: '*', delegate: 'fullscreen' })),
              t(() => postMessage(1, { delegate: 'popup' })), t(() => postMessage(1, { delegate: 'x' }))].join('\\n')"
        ),
        "NotAllowedError: Failed to execute 'postMessage' on 'Window': Delegation is not allowed without transient user activation.\n\
         NotAllowedError: Failed to execute 'postMessage' on 'Window': Delegation to target origin '*' is not allowed.\n\
         NotSupportedError: Failed to execute 'postMessage' on 'Window': Delegation of 'popup' is not supported.\n\
         NotSupportedError: Failed to execute 'postMessage' on 'Window': Delegation of 'x' is not supported."
    );
}

#[test]
fn transferred_port_and_buffer() {
    let mut p = load("<!DOCTYPE html><body>");
    ev(
        &mut p,
        "window.log = [];
         var c = new MessageChannel(); var b = new ArrayBuffer(4);
         onmessage = e => { log.push([e.ports.length, e.ports[0] instanceof MessagePort, e.ports[0] !== c.port2, e.data.b.byteLength].join());
                            e.ports[0].onmessage = m => log.push('port:' + m.data); };
         postMessage({ b }, '*', [c.port2, b]);
         log.push(b.byteLength);
         var t = f => { try { f(); return 'ok'; } catch (e) { return e.name + ': ' + e.message; } };
         log.push(t(() => postMessage(0, { targetOrigin: '*', transfer: [c.port2] })));
         c.port1.postMessage('hi');",
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join('|')"),
        "0|DataCloneError: Failed to execute 'postMessage' on 'Window': Port at index 0 is already neutered.|1,true,true,4|port:hi"
    );
}

#[test]
fn parent_to_frame_and_back() {
    let mut p = load(FRAME);
    ev(
        &mut p,
        "window.w = frames[0];
         w.eval(\"window.got = []; onmessage = e => { got.push([e.data.k, e.data.constructor === Object, e.data.constructor === top.Object, \
           e.source === parent, e.origin, e instanceof MessageEvent, e instanceof top.MessageEvent].join()); \
           e.source.postMessage({ back: e.data.k + 1 }, '*'); }\");
         window.log = [];
         onmessage = e => log.push([e.data.back, e.data.constructor === Object, e.source === w, e.origin].join());
         w.postMessage({ k: 1 }, '*');",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "w.got.join('|')"), "1,true,false,true,https://a.test,true,false");
    assert_eq!(ev(&mut p, "log.join('|')"), "2,true,true,https://a.test");
    // `top` из кадра и `"/"`: происхождение у кадра `about:blank` — родителя.
    ev(&mut p, "log = []; w.eval(\"top.postMessage({ back: 7 }, '/')\");");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join('|')"), "7,true,true,https://a.test");
}

#[test]
fn port_moves_into_frame_realm() {
    let mut p = load(FRAME);
    ev(
        &mut p,
        "window.w = frames[0];
         w.eval(\"window.got = []; onmessage = e => { const q = e.ports[0]; \
           got.push([q instanceof MessagePort, q instanceof top.MessagePort].join()); \
           q.onmessage = m => { got.push(m.data); q.postMessage('pong'); }; }\");
         window.c = new MessageChannel();
         c.port1.onmessage = m => window.reply = m.data;
         w.postMessage(null, '*', [c.port2]);
         c.port1.postMessage('ping');",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "w.got.join('|') + '|' + reply"), "true,false|ping|pong");
}

#[test]
fn removed_frame_gets_nothing() {
    let mut p = load(FRAME);
    assert_eq!(
        ev(
            &mut p,
            "window.w = frames[0]; window.hits = 0; w.onmessage = () => hits++;
             w.postMessage(1, '*');
             document.querySelector('iframe').remove();
             String(w.postMessage(2, '*'))"
        ),
        "undefined"
    );
    idle(&mut p);
    // Задача кадра ушла вместе с его контекстом; после снятия сообщение не ставится.
    assert_eq!(ev(&mut p, "String(hits)"), "0");
}

/// Отправитель — окно incumbent realm (realm функции автора на вершине стека), а не
/// текущего контекста метода.
#[test]
fn source_and_origin_from_incumbent() {
    let mut p = load(FRAME);
    ev(
        &mut p,
        "window.w = frames[0];
         window.log = [];
         onmessage = e => log.push([e.data, e.source === w ? 'frame' : e.source === window ? 'top' : 'other', e.origin].join());
         w.eval(\"window.send = m => parent.postMessage(m, '*')\");
         w.send('frame-fn');
         w.eval(\"window.viaTop = f => f('top-fn-from-frame')\");
         w.viaTop(m => postMessage(m, '*'));
         w.eval(\"window.direct = () => parent.postMessage('frame-direct', '*')\");
         [1].forEach(w.direct);",
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join('|')"),
        "frame-fn,frame,https://a.test|top-fn-from-frame,top,https://a.test|frame-direct,frame,https://a.test"
    );
}

/// Сообщение из `unload` снимаемого кадра доходит до родителя: задача — у окна-получателя
/// (Blink `LocalDOMWindow::SchedulePostMessage` ставит её в `kPostedMessage` получателя), а
/// не у отправителя, чьи задачи уходят вместе с кадром.
#[test]
fn unload_of_removed_frame_posts_to_parent() {
    let mut p = load(FRAME);
    ev(
        &mut p,
        "window.w = frames[0];
         window.log = [];
         onmessage = e => log.push([e.data, e.source === w, w.closed, e.origin].join());
         w.eval(\"addEventListener('unload', () => { parent.postMessage('bye', '*'); setTimeout(() => parent.postMessage('late', '*')) })\");
         document.querySelector('iframe').remove();
         log.push('sync:' + log.length);",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join('|')"), "sync:0|bye,true,true,https://a.test");
}
