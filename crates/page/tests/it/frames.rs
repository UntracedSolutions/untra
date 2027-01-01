//! Вложенные кадры `<iframe>` без загрузки `src` (ADR 036): `about:blank`-кадр при
//! подключении, синхронный `load`, `contentWindow`/`contentDocument`, `parent`/`top`/
//! `frameElement`/`length`, снятие при удалении. Ожидания сверены с Chrome 157 (`./x chrome`).
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load_html(html: &str) -> Page {
    load_with_timeout(html, untra_page::SCRIPT_TIMEOUT)
}

/// Страница со сроком сторожа `timeout`: тысяча контекстов V8 в отладочной сборке —
/// секунды.
fn load_with_timeout(html: &str, timeout: Duration) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        script_timeout: Some(timeout),
        url: Some(Url::parse("https://a.test/dir/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits {
        max_tasks: 1000,
        max_time: Duration::from_secs(5),
    });
    p
}

fn load() -> Page {
    load_html("<!DOCTYPE html><body>")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn sync_load_and_identity() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var log = [];
             var f = document.createElement('iframe');
             log.push(String(f.contentWindow), String(f.contentDocument));
             f.onload = () => log.push('load:' + (f.contentWindow ? 'w' : '-'));
             document.body.appendChild(f);
             log.push('after');
             var w = f.contentWindow, d = f.contentDocument;
             [log.join(), w === f.contentWindow, d === f.contentDocument, d.defaultView === w,
              w.document === d, w.parent === window, w.top === window, w.frameElement === f,
              window.length, frames.length, w.length, w.closed, w.self === w, w.window === w,
              w.frames === w, String(window.frameElement), window.parent === window,
              window.top === window].join('|')"
        ),
        "null,null,load:w,after|true|true|true|true|true|true|true|1|1|0|false|true|true|true|null|true|true"
    );
}

#[test]
fn frame_realm() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var f = document.createElement('iframe');
             document.body.appendChild(f);
             var w = f.contentWindow, d = f.contentDocument;
             [w.Array !== Array, new w.Array() instanceof Array, Array.isArray(new w.Array()),
              d.body instanceof w.HTMLElement, d instanceof w.Document, typeof w.HTMLElement,
              w.eval('1 + 1'), w.Object.getPrototypeOf(w) === w.Window.prototype,
              w.eval('parent.Document') === Document, w.Document !== Document,
              w.eval('Document') === w.Document,
              w.eval('document instanceof Document && !(document instanceof parent.Document)')].join('|')"
        ),
        "true|false|true|true|true|function|2|true|true|true|true|true"
    );
}

#[test]
fn frame_document() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var f = document.createElement('iframe');
             document.body.appendChild(f);
             var w = f.contentWindow, d = f.contentDocument;
             [d.readyState, d.compatMode, d.characterSet, d.contentType, d.URL,
              d.documentElement.outerHTML, d.visibilityState, d.hidden, d.referrer, d.title,
              d.domain, d.baseURI, w.origin, w.location.href, w.location.origin,
              w.isSecureContext, w.name].join('|')"
        ),
        "complete|BackCompat|UTF-8|text/html|about:blank|<html><head></head><body></body></html>|\
         visible|false|https://a.test/dir/page.html||a.test|https://a.test/dir/page.html|\
         https://a.test|about:blank|null|true|"
    );
}

#[test]
fn src_and_srcdoc() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var n = [];
             for (const [attr, value] of [['src', ''], ['srcdoc', '<p>x'], ['src', 'about:blank']]) {
               var f = document.createElement('iframe');
               f.setAttribute(attr, value);
               var c = 0;
               f.onload = () => c++;
               document.body.appendChild(f);
               n.push(c + ':' + (f.contentWindow !== null));
             }
             n.join()"
        ),
        "1:true,0:true,1:true"
    );
}

/// Узел, впервые тронутый из чужого realm, получает обёртку в realm получателя (ADR 039,
/// Blink `V8SetReturnValue(info, value, receiver)`): геттер родителя на документе кадра
/// даёт узел с прототипом кадра, геттер кадра на узле родителя — с прототипом родителя.
/// Текущий realm колбэка — realm функции, поэтому чужие функции вызываются через `.call`.
#[test]
fn node_wrapper_in_receiver_realm() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var f = document.createElement('iframe');
             document.body.appendChild(f);
             var w = f.contentWindow, d = f.contentDocument;
             var get = (C, m, o) => Object.getOwnPropertyDescriptor(C.prototype, m).get.call(o);
             var b = get(Document, 'body', d);
             var h = d.head;
             document.body.insertAdjacentHTML('beforeend', '<i></i>');
             var i = get(w.Node, 'lastChild', document.body);
             [b instanceof w.Node, b instanceof Node, Object.getPrototypeOf(b) === w.HTMLBodyElement.prototype,
              h instanceof w.Node, h instanceof Node,
              i instanceof Node, i instanceof w.Node, i.localName,
              get(Node, 'childNodes', b) instanceof w.NodeList,
              get(Document, 'body', d) === b].join()"
        ),
        "true,false,true,true,false,true,false,i,true,true"
    );
}

#[test]
fn removal_detaches_frame() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var f = document.createElement('iframe');
             document.body.appendChild(f);
             var w = f.contentWindow, d = w.document;
             f.remove();
             [f.contentWindow, f.contentDocument, w.parent, w.top, w.frameElement, w.closed,
              w.length, d.defaultView, typeof w.document, window.length, w.location.href,
              w.origin].map(String).join('|')"
        ),
        "null|null|null|null|null|true|0|null|object|0|about:blank|https://a.test"
    );
}

#[test]
fn move_recreates_frame() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var a = document.createElement('div'), b = document.createElement('div');
             document.body.append(a, b);
             var f = document.createElement('iframe');
             var c = 0;
             f.onload = () => c++;
             a.appendChild(f);
             var w = f.contentWindow;
             b.appendChild(f);
             [c, f.contentWindow !== w, f.contentWindow !== null, w.closed, w.parent,
              window.length].map(String).join('|')"
        ),
        "2|true|true|true|null|1"
    );
}

#[test]
fn fragment_post_connection_order() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var fr = document.createDocumentFragment();
             var a = document.createElement('iframe'), b = document.createElement('iframe');
             fr.append(a, b);
             var s = '';
             a.onload = () => { s += 'a:' + b.isConnected + ',' + (b.contentWindow === null); };
             b.onload = () => { s += ';b:' + (a.contentWindow !== null); };
             document.body.appendChild(fr);
             s + '|' + window.length"
        ),
        "a:true,true;b:true|2"
    );
}

#[test]
fn documents_without_window_have_no_frames() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var pd = new DOMParser().parseFromString('<iframe></iframe>', 'text/html');
             var hd = document.implementation.createHTMLDocument('');
             var f = hd.createElement('iframe');
             var c = 0;
             f.onload = () => c++;
             hd.body.appendChild(f);
             [pd.querySelector('iframe').contentWindow, f.contentWindow, f.contentDocument, c,
              window.length].map(String).join('|')"
        ),
        "null|null|null|0|0"
    );
}

#[test]
fn nested_frames() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var f = document.createElement('iframe');
             document.body.appendChild(f);
             var w = f.contentWindow;
             var g = w.document.createElement('iframe');
             w.document.body.appendChild(g);
             var gw = g.contentWindow;
             var r = [w.length, gw.parent === w, gw.top === window, window.length,
                      gw.frameElement === g, gw.origin];
             f.remove();
             r.push(g.contentWindow, w.length, gw.closed, gw.parent);
             r.map(String).join('|')"
        ),
        "1|true|true|1|true|https://a.test|null|0|true|null"
    );
}

#[test]
fn parser_inserted_frame() {
    let mut p = load_html(
        "<!DOCTYPE html><script>var log = [];\
         document.addEventListener('load', e => log.push(e.target.localName + ':' + e.eventPhase), true);\
         addEventListener('load', e => log.push('w' + e.target.nodeName), true);</script>\
         <iframe></iframe>\
         <script>log.push(window.length + ':' + document.querySelector('iframe').contentDocument.readyState);</script>",
    );
    assert_eq!(ev(&mut p, "log.join()"), "iframe:1,1:complete,w#document");
}

/// Порядок и свойства событий выгрузки (сверено `./x chrome`). `unload` разрешён по умолчанию
/// на любом хосте (у stable `kDeprecateUnload` выключена, ADR 153); запрет — только явной
/// политикой, см. `unload_policy.rs`.
#[test]
fn removal_events_pre_order() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var log = [];
             var div = document.createElement('div');
             document.body.appendChild(div);
             var a = document.createElement('iframe');
             div.appendChild(a);
             var aw = a.contentWindow;
             var b = aw.document.createElement('iframe');
             aw.document.body.appendChild(b);
             var bw = b.contentWindow;
             var c = document.createElement('iframe');
             div.appendChild(c);
             var cw = c.contentWindow;
             for (const [n, w] of [['a', aw], ['b', bw], ['c', cw]]) {
               const d = w.document;
               w.addEventListener('pagehide', e => log.push(n + ':pagehide:' + e.constructor.name
                 + ':' + d.visibilityState + ':' + e.persisted + ':' + e.bubbles + ':'
                 + e.cancelable + ':' + e.isTrusted + ':' + e.composed + ':' + e.eventPhase
                 + ':' + (e.target === d) + ':' + w.closed));
               w.addEventListener('unload', e => log.push(n + ':unload:' + e.constructor.name + ':' + e.bubbles + ':'
                 + e.cancelable + ':' + e.isTrusted + ':' + e.eventPhase + ':' + (e.target === d) + ':'
                 + d.visibilityState + ':' + w.closed));
               w.onunload = () => log.push(n + ':onunload');
               for (const t of ['visibilitychange', 'webkitvisibilitychange'])
                 d.addEventListener(t, e => log.push(n + ':' + t + ':' + d.visibilityState
                   + ':' + d.hidden + ':' + e.bubbles + ':' + e.constructor.name));
             }
             div.remove();
             log.push('after:' + aw.closed + bw.closed + cw.closed + ':' + aw.document.visibilityState
               + ':' + String(aw.onunload) + ':' + document.visibilityState);
             log.join('\\n')"
        ),
        "a:pagehide:PageTransitionEvent:visible:false:true:true:true:false:2:true:false\n\
         a:visibilitychange:hidden:true:true:Event\n\
         a:webkitvisibilitychange:hidden:true:true:Event\n\
         a:unload:Event:false:false:true:2:true:hidden:false\n\
         a:onunload\n\
         b:pagehide:PageTransitionEvent:visible:false:true:true:true:false:2:true:false\n\
         b:visibilitychange:hidden:true:true:Event\n\
         b:webkitvisibilitychange:hidden:true:true:Event\n\
         b:unload:Event:false:false:true:2:true:hidden:false\n\
         b:onunload\n\
         c:pagehide:PageTransitionEvent:visible:false:true:true:true:false:2:true:false\n\
         c:visibilitychange:hidden:true:true:Event\n\
         c:webkitvisibilitychange:hidden:true:true:Event\n\
         c:unload:Event:false:false:true:2:true:hidden:false\n\
         c:onunload\n\
         after:truetruetrue:hidden:null:visible"
    );
}

#[test]
fn nested_removal_keeps_tree_during_events() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var log = [];
             var f = document.createElement('iframe');
             document.body.appendChild(f);
             var w = f.contentWindow;
             var g = w.document.createElement('iframe');
             w.document.body.appendChild(g);
             var gw = g.contentWindow;
             w.onpagehide = e => log.push('f-pagehide:' + w.length + ':' + (gw.parent === w)
               + ':' + f.isConnected + ':' + window.length);
             w.document.onvisibilitychange = () => log.push('f-vis');
             gw.onpagehide = () => log.push('g-pagehide:' + (gw.parent === w) + ':' + w.closed
               + ':' + gw.document.visibilityState + ':' + w.document.visibilityState);
             gw.document.onvisibilitychange = () => log.push('g-vis');
             f.remove();
             log.join(' | ')"
        ),
        "f-pagehide:1:true:true:1 | f-vis | g-pagehide:true:false:visible:hidden | g-vis"
    );
}

#[test]
fn removal_moved_by_handler_throws_and_disables_loading() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var log = [];
             var a = document.createElement('div'), b = document.createElement('div');
             document.body.append(a, b);
             var f = document.createElement('iframe');
             a.appendChild(f);
             var w = f.contentWindow;
             var once = true;
             w.onpagehide = () => {
               if (once) { once = false; b.appendChild(f); log.push('moved:' + (f.contentWindow !== null)); }
             };
             try { a.removeChild(f); log.push('no-throw'); } catch (e) { log.push(e.name); }
             log.push(String(f.parentNode === b), String(f.contentWindow === null), String(w.closed),
                      String(window.length));
             var f2 = document.createElement('iframe');
             a.appendChild(f2);
             var w2 = f2.contentWindow;
             w2.onpagehide = () => {
               var x = document.createElement('iframe');
               a.appendChild(x);
               log.push('x:' + (x.contentWindow !== null));
               var y = w2.document.createElement('iframe');
               w2.document.body.appendChild(y);
               log.push('y:' + (y.contentWindow !== null));
             };
             a.textContent = '';
             log.push(String(a.childNodes.length), String(window.length));
             log.join(' | ')"
        ),
        "moved:false | NotFoundError | true | true | true | 0 | x:false | y:false | 0 | 0"
    );
}

/// Отклонения промисов снятого кадра — ни `unhandledrejection`, ни «Uncaught (in promise)»
/// (Blink `RejectedPromises`: контекст недействителен), и отклонённые до снятия, и после.
#[test]
fn removed_frame_rejections_are_not_reported() {
    let mut p = load();
    ev(
        &mut p,
        "var log = [];
         var f = document.createElement('iframe');
         document.body.appendChild(f);
         var w = f.contentWindow, P = w.Promise;
         w.addEventListener('unhandledrejection', e => log.push('frame:' + e.reason));
         addEventListener('unhandledrejection', e => log.push('top:' + e.reason));
         P.reject('early');
         f.remove();
         P.reject('late');
         Promise.reject('mine');
         'ok'",
    );
    p.run_until_idle(RunLimits {
        max_tasks: 1000,
        max_time: Duration::from_secs(5),
    });
    let e = p.errors();
    assert_eq!(ev(&mut p, "log.join()"), "top:mine", "{e:?}");
    assert_eq!(e.total, 1, "{e:?}");
    assert!(e.messages[0].contains("Uncaught (in promise) mine"), "{e:?}");
}

#[test]
fn removed_frame_timers_do_not_fire() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var log = [];
             var f = document.createElement('iframe');
             document.body.appendChild(f);
             var w = f.contentWindow;
             w.setTimeout(() => log.push('early'), 10);
             w.setInterval(() => log.push('interval'), 5);
             w.addEventListener('pagehide', () => {
               log.push('t:' + (w.setTimeout(() => log.push('FIRED'), 0) > 0));
             });
             f.remove();
             log.push('st:' + w.setTimeout(() => log.push('FIRED2'), 0) + ':'
               + w.setInterval(() => {}, 0));
             setTimeout(() => log.push('parent'), 20);
             'ok'"
        ),
        "ok"
    );
    p.run_until_idle(RunLimits {
        max_tasks: 1000,
        max_time: Duration::from_secs(5),
    });
    assert_eq!(ev(&mut p, "log.join()"), "t:true,st:0:0,parent");
}

#[test]
fn frame_limit_is_1000() {
    let mut p = load_with_timeout("<!DOCTYPE html><body>", Duration::from_secs(300));
    assert_eq!(
        ev(
            &mut p,
            "var b = document.createElement('div');
             document.body.appendChild(b);
             for (let i = 0; i < 1001; i++) b.appendChild(document.createElement('iframe'));
             var fs = b.children;
             var r = [window.length, fs[999].contentWindow !== null, fs[1000].contentWindow,
                      fs[1000].contentDocument];
             b.remove();
             var g = document.createElement('iframe');
             document.body.appendChild(g);
             r.push(window.length, g.contentWindow !== null);
             r.map(String).join('|')"
        ),
        "1000|true|null|null|1|true"
    );
}

#[test]
fn deep_nesting_removes_without_recursion() {
    let mut p = load_with_timeout("<!DOCTYPE html><body>", Duration::from_secs(300));
    assert_eq!(
        ev(
            &mut p,
            "var d = document, ws = [], hides = 0;
             for (let i = 0; i < 1001; i++) {
               const f = d.createElement('iframe');
               d.body.appendChild(f);
               if (!f.contentWindow) break;
               ws.push(f.contentWindow);
               f.contentWindow.onpagehide = () => hides++;
               d = f.contentDocument;
             }
             var depth = ws.length, isTop = ws[ws.length - 1].top === window;
             document.body.firstChild.remove();
             [depth, isTop, hides, ws.every(w => w.closed), window.length].join('|')"
        ),
        "1000|true|1000|true|0"
    );
}

#[test]
fn sandboxed_frame_is_cross_origin() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var t = f => { try { return String(f()); } catch (e) { return 'throws'; } };
             var a = document.createElement('iframe');
             a.setAttribute('sandbox', 'allow-scripts');
             var loaded = 0;
             a.onload = () => loaded++;
             document.body.appendChild(a);
             var w = a.contentWindow;
             var r = [loaded, a.contentDocument, w !== null, window.length, a.contentWindow === w,
                      t(() => w.document), t(() => w.origin)];
             var b = document.createElement('iframe');
             b.setAttribute('sandbox', 'ALLOW-SAME-ORIGIN allow-scripts');
             document.body.appendChild(b);
             r.push(b.contentDocument !== null, b.contentWindow.origin);
             var c = document.createElement('iframe');
             c.setAttribute('sandbox', '');
             document.body.appendChild(c);
             r.push(c.contentDocument);
             var d = document.createElement('iframe');
             document.body.appendChild(d);
             d.setAttribute('sandbox', '');
             r.push(d.contentDocument !== null, d.contentWindow.origin);
             r.map(String).join('|')"
        ),
        "1|null|true|1|true|throws|throws|true|https://a.test|null|true|https://a.test"
    );
}

/// `[CheckSecurity=ReturnValue]` (Blink `BindingSecurity::ShouldAllowAccessTo`): доступ
/// решает окно вызывающего — realm функции геттера, а не получатель. Геттер из кадра того же
/// происхождения отдаёт документ своего кадра и `null` для кадра в песочнице.
#[test]
fn check_security_uses_accessing_window() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var a = document.createElement('iframe');
             a.setAttribute('sandbox', 'allow-scripts');
             document.body.appendChild(a);
             var b = document.createElement('iframe');
             document.body.appendChild(b);
             var bw = b.contentWindow;
             var doc = bw.eval(\"Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, 'contentDocument').get\");
             var fe = bw.eval(\"Object.getOwnPropertyDescriptor(window, 'frameElement').get\");
             [doc.call(a), doc.call(b) === b.contentDocument, fe.call(bw) === b,
              bw.eval('frameElement') === b, bw.eval('parent.document.body.lastChild') === b,
              String(fe.call(window))].map(String).join('|')"
        ),
        "null|true|true|true|true|null"
    );
}

/// Ожидания Chrome 157 для `WindowProxy` кадра другого происхождения (HTML §7.2.3):
/// разрешённые свойства и `SecurityError` с текстом Blink (ADR 058).
#[test]
fn sandboxed_frame_window_proxy_like_chrome() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var t = f => { try { return String(f()); } catch (e) { return e.constructor.name + ':' + e.message; } };
             var a = document.createElement('iframe');
             a.setAttribute('sandbox', 'allow-scripts');
             document.body.appendChild(a);
             var w = a.contentWindow;
             [t(() => w.document), t(() => w.closed), t(() => w.parent === window),
              t(() => w.top === window), typeof w.postMessage, t(() => Object.keys(w).length),
              t(() => { w.foo = 1; return w.foo; })].join('\\n')"
        ),
        "DOMException:Failed to read a named property 'document' from 'Window': Blocked a frame with origin \"https://a.test\" from accessing a cross-origin frame.\n\
         false\n\
         true\n\
         true\n\
         function\n\
         0\n\
         DOMException:Failed to set a named property 'foo' on 'Window': Blocked a frame with origin \"https://a.test\" from accessing a cross-origin frame."
    );
}

#[test]
fn frame_name_and_content_type() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var f = document.createElement('iframe');
             f.name = 'kid';
             document.body.appendChild(f);
             [f.contentWindow.name, f.contentDocument.contentType, f.contentDocument.characterSet === document.characterSet]
               .join('|')"
        ),
        "kid|text/html|true"
    );
}

/// Обработчик выгрузки удаляемого кадра меняет дерево: вставка/замена/удаление/усыновление
/// перепроверяются, как Blink `RecheckNodeInsertionStructuralPrereq` и `RemoveChild` (цикл
/// a↔f не создаётся, перенесённый узел — `NotFoundError`). Сверено `./x chrome`.
#[test]
fn reentrant_mutation_by_unload_handler_is_rechecked() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            r#"var log = [];
              function setup(h) {
                var a = document.createElement('div'), b = document.createElement('div');
                document.body.append(a, b);
                var f = document.createElement('iframe'); b.appendChild(f);
                var once = true;
                f.contentWindow.onpagehide = () => { if (once) { once = false; h(a, b, f); } };
                return [a, b, f];
              }
              function t(name, h, act) {
                var [a, b, f] = setup(h);
                var r;
                try { act(a, b, f); r = 'ok'; } catch (e) { r = e.name + ':' + e.message; }
                log.push(name + '=' + r + ':' + (a.parentNode === f) + (f.parentNode === a) + (f.parentNode === b)
                  + (a.isConnected ? 1 : 0) + (f.isConnected ? 1 : 0));
              }
              t('append-cycle', (a, b, f) => f.appendChild(a), (a, b, f) => a.appendChild(f));
              t('append-moved', (a, b, f) => document.body.appendChild(f), (a, b, f) => a.appendChild(f));
              t('insertBefore-ref-moved', (a, b, f) => { b.appendChild(a.firstChild); },
                (a, b, f) => { var x = document.createElement('p'); a.appendChild(x); a.insertBefore(f, x); });
              t('replace-cycle', (a, b, f) => f.appendChild(a),
                (a, b, f) => { var x = document.createElement('p'); a.appendChild(x); a.replaceChild(f, x); });
              t('replace-old-reinsert', (a, b, f) => { a.appendChild(a.n); },
                (a, b, f) => { a.n = document.createElement('p'); document.body.appendChild(a.n); b.replaceChild(a.n, f); log.push('n-in-a:' + (a.n.parentNode === a) + ':' + b.childNodes.length); });
              t('remove-moved', (a, b, f) => a.appendChild(f), (a, b, f) => f.remove());
              t('adopt-moved', (a, b, f) => a.appendChild(f), (a, b, f) => document.adoptNode(f));
              t('range-cycle', (a, b, f) => f.appendChild(a),
                (a, b, f) => { var r = document.createRange(); r.selectNodeContents(a); r.insertNode(f); });
              t('frag-replaceChildren', (a, b, f) => f.appendChild(a), (a, b, f) => a.replaceChildren(f));
             log.join('\n')"#
        ),
        "append-cycle=HierarchyRequestError:Failed to execute 'appendChild' on 'Node': The new child element contains the parent.:truefalsefalse00\n\
         append-moved=NotFoundError:Failed to execute 'appendChild' on 'Node': The node to be removed is no longer a child of this node. Perhaps it was moved in response to a mutation?:falsefalsefalse11\n\
         insertBefore-ref-moved=NotFoundError:Failed to execute 'insertBefore' on 'Node': The node before which the new node is to be inserted is not a child of this node.:falsefalsefalse10\n\
         replace-cycle=HierarchyRequestError:Failed to execute 'replaceChild' on 'Node': The new child element contains the parent.:truefalsefalse00\n\
         n-in-a:false:1\n\
         replace-old-reinsert=ok:falsefalsefalse10\n\
         remove-moved=NotFoundError:Failed to execute 'remove' on 'Element': The node to be removed is no longer a child of this node. Perhaps it was moved in response to a mutation?:falsetruefalse11\n\
         adopt-moved=NotFoundError:Failed to execute 'adoptNode' on 'Document': The node to be removed is no longer a child of this node. Perhaps it was moved in response to a mutation?:falsetruefalse11\n\
         range-cycle=HierarchyRequestError:Failed to execute 'insertNode' on 'Range': The new child element contains the parent.:truefalsefalse00\n\
         frag-replaceChildren=HierarchyRequestError:Failed to execute 'replaceChildren' on 'Element': The new child element contains the parent.:truefalsefalse00"
    );
}

/// Окно верхнего документа — его собственная ссылка (Blink `Document::dom_window_`), а не
/// подъём от текущего контекста: геттеры и `dispatchEvent` снятого кадра на верхнем документе
/// видят окно; слушатель из снятого кадра не вызывается. Сверено `./x chrome`.
#[test]
fn top_document_window_from_removed_frame_context() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            r#"var f = document.createElement('iframe'); document.body.appendChild(f);
               var w = f.contentWindow; var D = w.Document.prototype;
               var g = n => Object.getOwnPropertyDescriptor(D, n).get;
               var dv = g('defaultView'), hid = g('hidden'), vs = g('visibilityState');
               var de = w.EventTarget.prototype.dispatchEvent;
               var mk = w.Function('return function(d, e0){ var p = 0; d.addEventListener("x", e => { p = e.composedPath().length }); d.dispatchEvent(e0); return p; }')();
               f.remove();
               var p = 0; document.addEventListener('y', e => { p = e.composedPath().length });
               de.call(document, new Event('y'));
               [w.closed, dv.call(document) === window, hid.call(document), vs.call(document),
                mk(document, new Event('x')), p].join()"#
        ),
        "true,true,false,visible,0,2"
    );
}

/// Записи `MutationObserver` от парсера (Blink `ParserAppendChild`/`ParserRemoveChild`/
/// `ParserTakeAllChildrenFrom`): вставки и удаления при перестройке (adoption agency). Сверено
/// `./x chrome`.
#[test]
fn parser_mutation_records() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            r#"var f = document.createElement('iframe'); document.body.appendChild(f);
               var d = f.contentDocument; d.open();
               var mo = new MutationObserver(() => {});
               mo.observe(d, {childList: true, subtree: true, characterData: true});
               d.write('<body><b>1<p>2<i>3</b>4</p>5');
               d.close();
               var nm = n => n ? (n.nodeName + (n.nodeType === 3 ? '"' + n.data + '"' : '')) : '-';
               mo.takeRecords().map(r => r.type[0] + ':' + nm(r.target) + ' +' + [...r.addedNodes].map(nm).join(',')
                 + ' -' + [...r.removedNodes].map(nm).join(',') + ' p=' + nm(r.previousSibling)
                 + ' n=' + nm(r.nextSibling)).join('\n') + '\n' + d.body.innerHTML"#
        ),
        "c:#document +HTML - p=- n=-\n\
         c:HTML +HEAD - p=- n=-\n\
         c:HTML +BODY - p=HEAD n=-\n\
         c:BODY +B - p=- n=-\n\
         c:B +#text\"1\" - p=- n=-\n\
         c:B +P - p=#text\"1\" n=-\n\
         c:P +#text\"2\" - p=- n=-\n\
         c:P +I - p=#text\"2\" n=-\n\
         c:I +#text\"3\" - p=- n=-\n\
         c:B + -P p=#text\"1\" n=-\n\
         c:BODY +P - p=B n=-\n\
         c:P + -#text\"2\" p=- n=I\n\
         c:P + -I p=- n=-\n\
         c:P +B - p=- n=-\n\
         c:P +I - p=B n=-\n\
         c:I +#text\"4\" - p=- n=-\n\
         c:BODY +I - p=P n=-\n\
         c:I +#text\"5\" - p=- n=-\n\
         <b>1</b><p><b>2<i>3</i></b><i>4</i></p><i>5</i>"
    );
}

/// `ParserRemoveChild`, когда обработчик выгрузки увёл узел (adoption agency переносит `<p>` с
/// кадром): записи об удалении от парсера нет (её ставит `appendChild` обработчика),
/// `ParserAppendChild` снимает узел заново; кадр перенесённого `iframe` не создаётся заново (Blink
/// `SubframeLoadingDisabler` на корне на всё время `CallTheAdoptionAgency`).
/// Сверено `./x chrome` (тот же разбор через `document.write` в кадр).
#[test]
fn parser_removal_moved_by_unload_handler() {
    let mut p = load_html(
        r#"<!DOCTYPE html><body><script>var log = [], all = [];
           var mo = new MutationObserver(rs => all.push(...rs)); mo.observe(document, {childList: true, subtree: true});
           </script><b>1<p id=p><iframe></iframe><script>var g = document.querySelector("iframe").contentWindow; var once = true; g.onpagehide = () => { if (once) { once = false; log.push("hide:" + document.getElementById("p").parentNode.nodeName); document.documentElement.appendChild(document.getElementById("p")); } };</script>2</b>3"#,
    );
    assert_eq!(
        ev(
            &mut p,
            r#"var nm = n => n ? (n.nodeName + (n.nodeType === 3 ? '"' + n.data + '"' : '')) : '-';
               var rs = all.concat(mo.takeRecords()).filter(r => r.target.nodeName !== 'SCRIPT').map(r => nm(r.target) + ' +'
                 + [...r.addedNodes].map(nm).join(',') + ' -' + [...r.removedNodes].map(nm).join(','));
               log.join() + '\n' + rs.join('\n') + '\n'
                 + document.body.innerHTML.replace(/<script>[^]*?<.script>/g, 'S') + ':' + document.querySelector('iframe').contentWindow"#
        ),
        "hide:B\n\
         BODY +B -\n\
         B +#text\"1\" -\n\
         B +P -\n\
         P +IFRAME -\n\
         P +SCRIPT -\n\
         P +#text\"2\" -\n\
         B + -P\n\
         HTML +P -\n\
         HTML + -P\n\
         BODY +P -\n\
         P + -IFRAME\n\
         P + -SCRIPT\n\
         P + -#text\"2\"\n\
         P +B -\n\
         P +#text\"3\" -\n\
         S<b>1</b><p id=\"p\"><b><iframe></iframe>S2</b>3</p>:null"
    );
}

/// Adoption agency переносит `<p>` с `iframe`: кадр снимается и под Blink
/// `SubframeLoadingDisabler` (весь `CallTheAdoptionAgency`) не создаётся заново; `iframe`
/// после усыновления кадр получает. Сверено `./x chrome` (тот же разбор через `document.write`).
#[test]
fn adoption_agency_disables_subframe_loading() {
    let mut p = load_html(
        r#"<!DOCTYPE html><body><b>1<p><iframe></iframe><script>var w1 = String(document.querySelector("iframe").contentWindow)</script></b><iframe></iframe>"#,
    );
    assert_eq!(
        ev(
            &mut p,
            "var fs = document.querySelectorAll('iframe'); w1 + ',' + fs[0].contentWindow + ',' + fs[1].contentWindow"
        ),
        "[object Window],null,[object Window]"
    );
}

/// Blink `LocalDOMWindow::FrameDestroyed`: слушатели окна и узлов документа снятого кадра
/// снимаются; обработчик, поставленный после, остаётся. Сверено `./x chrome`.
#[test]
fn removed_frame_listeners_are_cleared() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var f = document.createElement('iframe'); document.body.appendChild(f);
             var w = f.contentWindow, d = w.document;
             w.onpagehide = () => 1; w.onmessage = () => 1; d.onclick = () => 1; d.body.onclick = () => 1;
             f.remove(); w.onfocus = () => 2;
             [w.onpagehide, w.onmessage, d.onclick, d.body.onclick, w.onfocus].map(x => typeof x).join()"
        ),
        "object,object,object,object,function"
    );
}

/// Вложенные кадры снимаются в порядке дерева владельцев (Blink `ChildFrameDisconnector`
/// `CollectFrameOwners`), а не создания; владелец, перенесённый обработчиком, снимается
/// переносом, а вставка не даёт кадра. Сверено `./x chrome`.
#[test]
fn nested_frames_detach_in_tree_order() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var log = [];
             var a = document.createElement('iframe'); document.body.appendChild(a);
             var ad = a.contentDocument;
             var x = ad.createElement('iframe'); ad.body.appendChild(x);
             var y = ad.createElement('iframe'); ad.body.insertBefore(y, x);
             a.contentWindow.onpagehide = () => log.push('a');
             x.contentWindow.onpagehide = () => log.push('x');
             y.contentWindow.onpagehide = () => { log.push('y'); ad.body.insertBefore(x, y); };
             a.remove();
             log.join() + ':' + [...ad.querySelectorAll('iframe')].map(f => f === x ? 'x' : 'y').join()
               + ':' + x.contentWindow"
        ),
        "a,y,x:x,y:null"
    );
}

/// HTML «ignore-opens-during-unload counter» (Blink `IgnoreOpensDuringUnloadCountIncrementer`
/// в `LocalFrame::DetachImpl`): пока кадр и его дочерние выгружаются, `document.open()` и
/// `document.write` без точки вставки в его документе — без действия. Сверено `./x chrome`.
#[test]
fn opens_ignored_during_unload() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "var log = [];
             var a = document.createElement('iframe'); document.body.appendChild(a);
             var ad = a.contentDocument; ad.body.innerHTML = '<p>a</p>';
             var b = ad.createElement('iframe'); ad.body.appendChild(b);
             var bd = b.contentDocument; bd.body.innerHTML = '<p>b</p>';
             a.contentWindow.onpagehide = () => { log.push(ad.open() === ad); ad.write('<i>w</i>'); log.push(ad.body.innerHTML.length); };
             bd.onvisibilitychange = () => { bd.open(); bd.write('<i>v</i>'); ad.open();
               log.push(bd.body.innerHTML + '|' + ad.body.firstChild.nodeName); };
             a.remove();
             log.join() + ':' + ad.body.firstChild.nodeName + ':' + bd.body.innerHTML"
        ),
        "true,25,<p>b</p>|P:P:<p>b</p>"
    );
}

/// Обработчики при снятии узлов (аудит 28): `deleteContents` снимает узел у прежнего родителя
/// (уведённый `pagehide` кадра — `NotFoundError`), `extractContents` забирает откуда угодно;
/// `replaceChild` берёт детей фрагмента после снятия заменяемого; `blur` при `textContent = ''`
/// не создаёт кадр под снимаемым корнем. Сверено с Chrome 157 (`./x chrome`).
#[test]
fn removal_handlers_follow_blink() {
    let mut p = load();
    let got = ev(
        &mut p,
        "var out = [];
         function del(mode) {
           var log = [];
           var d = document.createElement('div'); document.body.appendChild(d);
           d.appendChild(document.createTextNode('a'));
           var f = document.createElement('iframe'); d.appendChild(f);
           var b = document.createElement('span'); d.appendChild(b);
           f.contentWindow.addEventListener('pagehide', () => { document.body.appendChild(b); log.push('moved'); });
           var r = document.createRange(); r.setStart(d, 0); r.setEnd(d, 3);
           var fr = null;
           try { fr = r[mode](); log.push('ok'); } catch (e) { log.push(e.name); }
           log.push(b.parentNode ? b.parentNode.nodeName : 'null', d.childNodes.length, fr ? fr.childNodes.length : '-');
           return log.join(' ');
         }
         out.push(del('deleteContents'), del('extractContents'));
         (function () {
           var p = document.createElement('div'); document.body.appendChild(p);
           var f = document.createElement('iframe'); p.appendChild(f);
           var frag = document.createDocumentFragment(); frag.appendChild(document.createElement('i'));
           f.contentWindow.addEventListener('pagehide', () => frag.appendChild(document.createElement('b')));
           var mo = new MutationObserver(() => {}); mo.observe(p, {childList: true});
           p.replaceChild(frag, f);
           out.push(mo.takeRecords().map(r => [...r.addedNodes].map(n => n.nodeName).join('+') + '/'
             + [...r.removedNodes].map(n => n.nodeName).join('+')).join(',') + ' '
             + [...p.childNodes].map(n => n.nodeName).join('+'));
         })();
         (function () {
           var p = document.createElement('div'); document.body.appendChild(p);
           var inp = document.createElement('input'); p.appendChild(inp); inp.focus();
           var cw = 'noblur';
           inp.addEventListener('blur', () => { var g = document.createElement('iframe'); p.appendChild(g); cw = String(g.contentWindow); });
           p.textContent = '';
           out.push((document.activeElement === inp) + ' ' + cw + ' ' + p.childNodes.length);
         })();
         out.join(' | ')",
    );
    assert_eq!(
        got,
        "moved NotFoundError BODY 0 - | moved ok #document-fragment 0 3 | I+B/IFRAME I+B | false null 0"
    );
    // После исключения `deleteContents` снимает остальное, диапазон свёрнут (и при частичном начале).
    let got = ev(
        &mut p,
        "function rest(deep) {
           var log = [];
           var d = document.createElement('div'); document.body.appendChild(d);
           if (deep) { var s = document.createElement('p'); s.appendChild(document.createTextNode('s')); d.appendChild(s); }
           d.appendChild(document.createTextNode('a'));
           var f = document.createElement('iframe'); d.appendChild(f);
           var b = document.createElement('span'); d.appendChild(b);
           d.appendChild(document.createElement('em'));
           f.contentWindow.addEventListener('pagehide', () => { document.body.appendChild(b); log.push('moved'); });
           var r = document.createRange();
           if (deep) r.setStart(d.firstChild.firstChild, 0); else r.setStart(d, 0);
           r.setEnd(d, d.childNodes.length);
           try { r.deleteContents(); log.push('ok'); } catch (e) { log.push(e.name); }
           log.push([...d.childNodes].map(n => n.nodeName).join('+') || '-',
             r.startContainer === d ? 'd' : r.startContainer.nodeName, r.startOffset, r.collapsed);
           return log.join(' ');
         }
         rest(false) + ' | ' + rest(true)",
    );
    assert_eq!(got, "moved NotFoundError - d 0 true | moved NotFoundError P d 1 true");
}
