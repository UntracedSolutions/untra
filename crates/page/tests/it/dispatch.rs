#![forbid(unsafe_code)]
//! Рассылка событий DOM (DOM §2.9): фазы, остановка, параметры слушателей,
//! `composedPath`, повторная рассылка, обработчики `on…`, `CustomEvent`,
//! события загрузки, `error` и `unhandledrejection`/`rejectionhandled`.

use untra_page::{Page, RunLimits};

const DOC: &[u8] = b"<!DOCTYPE html><html><head></head><body><div id=d></div></body></html>";

/// Скрипт в блоке (свои `const` у каждого вызова); результат — значение блока.
fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}"))
        .unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn page() -> Page {
    let mut p = Page::load(DOC);
    ev(
        &mut p,
        "globalThis.div = document.body.firstChild; globalThis.log = []; \
         globalThis.nm = t => t === window ? 'win' : t === document ? 'doc' : t === div ? 'div' : \
           t === document.body ? 'body' : t === document.documentElement ? 'html' : '?'; 0",
    );
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits {
        max_tasks: 1000,
        max_time: std::time::Duration::from_secs(5),
    });
}

#[test]
fn phases_and_order() {
    let mut p = page();
    let r = ev(
        &mut p,
        "for (const t of [window, document, document.documentElement, document.body, div]) { \
           t.addEventListener('x', e => log.push(nm(t) + ':c' + e.eventPhase + ':' + nm(e.currentTarget) + ':' + nm(e.target)), true); \
           t.addEventListener('x', e => log.push(nm(t) + ':b' + e.eventPhase), false); } \
         const e = new Event('x', {bubbles: true}); \
         const r = div.dispatchEvent(e); \
         log.join(' ') + ' | ' + r + ' ' + e.eventPhase + ' ' + (e.currentTarget === null) + ' ' + nm(e.target)",
    );
    assert_eq!(
        r,
        "win:c1:win:div doc:c1:doc:div html:c1:html:div body:c1:body:div div:c2:div:div div:b2 \
         body:b3 html:b3 doc:b3 win:b3 | true 0 true div"
    );
    // Не всплывающее: захват и цель.
    let r = ev(
        &mut p,
        "log = []; div.dispatchEvent(new Event('x')); log.join(' ')",
    );
    assert_eq!(
        r,
        "win:c1:win:div doc:c1:doc:div html:c1:html:div body:c1:body:div div:c2:div:div div:b2"
    );
    // Константы фаз.
    assert_eq!(
        ev(
            &mut p,
            "[Event.NONE, Event.CAPTURING_PHASE, Event.AT_TARGET, Event.BUBBLING_PHASE, new Event('a').AT_TARGET].join()"
        ),
        "0,1,2,3,2"
    );
}

#[test]
fn stop_propagation() {
    let mut p = page();
    let r = ev(
        &mut p,
        "document.body.addEventListener('x', e => { log.push('body-c'); e.stopPropagation(); }, true); \
         document.body.addEventListener('x', () => log.push('body-c2'), true); \
         div.addEventListener('x', () => log.push('div')); \
         const e = new Event('x', {bubbles: true}); div.dispatchEvent(e); \
         log.join() + ' ' + e.cancelBubble",
    );
    // Остальные слушатели той же цели вызываются; дальше по пути — нет; флаг снят.
    assert_eq!(r, "body-c,body-c2 false");
    let r = ev(
        &mut p,
        "log = []; const t = document.createElement('i'); \
         t.addEventListener('y', e => { log.push(1); e.stopImmediatePropagation(); }); \
         t.addEventListener('y', () => log.push(2)); \
         t.dispatchEvent(new Event('y')); \
         t.addEventListener('z', e => { log.push(e.cancelBubble); e.cancelBubble = false; log.push(e.cancelBubble); e.cancelBubble = true; log.push(e.cancelBubble); }); \
         document.body.appendChild(t); \
         document.body.addEventListener('z', () => log.push('up')); \
         t.dispatchEvent(new Event('z', {bubbles: true})); log.join()",
    );
    assert_eq!(r, "1,false,false,true");
}

#[test]
fn listener_options() {
    let mut p = page();
    // `once`, `capture` различает слушателей, снятие по `capture`.
    let r = ev(
        &mut p,
        "const t = document.createElement('i'); const f = e => log.push(e.eventPhase); \
         t.addEventListener('a', f, {once: true}); t.addEventListener('a', f, {once: true}); \
         t.dispatchEvent(new Event('a')); t.dispatchEvent(new Event('a')); \
         const g = () => log.push('g'); \
         t.addEventListener('b', g, true); t.addEventListener('b', g, {capture: false}); t.addEventListener('b', g); \
         t.dispatchEvent(new Event('b')); \
         t.removeEventListener('b', g, {capture: true}); t.dispatchEvent(new Event('b')); \
         t.removeEventListener('b', g, false); t.dispatchEvent(new Event('b')); \
         log.join()",
    );
    assert_eq!(r, "2,g,g,g");
    // `passive`: `preventDefault` и `returnValue = false` не действуют.
    let r = ev(
        &mut p,
        "const t = document.createElement('i'); \
         t.addEventListener('c', e => { e.preventDefault(); e.returnValue = false; log.push(e.defaultPrevented) }, {passive: true}); \
         t.addEventListener('c', e => log.push(e.defaultPrevented)); \
         const e = new Event('c', {cancelable: true}); log = []; const r = t.dispatchEvent(e); \
         log.join() + ' ' + r + ' ' + e.defaultPrevented",
    );
    assert_eq!(r, "false,false true false");
    // Пассивность по умолчанию: `wheel` у окна, документа, `body`; не у прочих.
    let r = ev(
        &mut p,
        "const res = []; for (const t of [window, document, document.body, div]) { \
           t.addEventListener('wheel', e => e.preventDefault()); \
           const e = new Event('wheel', {cancelable: true}); \
           t.dispatchEvent(e); res.push(e.defaultPrevented); } \
         res.join()",
    );
    // Окно, документ, body — пассивны (не отменено); div — отменено.
    assert_eq!(r, "false,false,false,true");
    // Порядок чтения словаря: предок (`capture`), затем свои по алфавиту.
    let r = ev(
        &mut p,
        "const seen = []; const o = new Proxy({}, { get(x, k) { seen.push(String(k)); } }); \
         document.createElement('i').addEventListener('q', () => 0, o); seen.join()",
    );
    assert_eq!(r, "capture,once,passive,signal");
    assert_eq!(
        ev(
            &mut p,
            "try { div.addEventListener('q', () => 0, {signal: 1}) } catch (e) { e.constructor.name + ': ' + e.message }"
        ),
        "TypeError: Failed to execute 'addEventListener' on 'EventTarget': Failed to read the 'signal' property from 'AddEventListenerOptions': Failed to convert value to 'AbortSignal'."
    );
    // Объединение: `null` — словарь по умолчанию, не объект — `boolean`.
    let r = ev(
        &mut p,
        "const t = document.createElement('i'); const f = e => log.push(e.eventPhase); log = []; \
         t.addEventListener('d', f, null); t.addEventListener('d', f, 'yes'); t.addEventListener('d', f, 0); \
         t.dispatchEvent(new Event('d')); log.join()",
    );
    assert_eq!(r, "2,2");
}

#[test]
fn list_changes_during_dispatch() {
    let mut p = page();
    let r = ev(
        &mut p,
        "const t = document.createElement('i'); document.body.appendChild(t); \
         const late = () => log.push('late'); const gone = () => log.push('gone'); \
         t.addEventListener('x', () => { log.push(1); t.addEventListener('x', late); t.removeEventListener('x', gone); \
           document.body.addEventListener('x', () => log.push('body-new')); }); \
         t.addEventListener('x', gone); \
         t.dispatchEvent(new Event('x', {bubbles: true})); log.push('|'); \
         t.dispatchEvent(new Event('x', {bubbles: true})); log.join()",
    );
    // Добавленный у цели во время рассылки — со следующей; у предка — в этой же.
    assert!(r.starts_with("1,body-new,|,1,late,body-new"), "{r}");
}

#[test]
fn composed_path_and_redispatch() {
    let mut p = page();
    let r = ev(
        &mut p,
        "let path; div.addEventListener('x', e => { path = e.composedPath().map(nm).join('>'); }); \
         const e = new Event('x'); div.dispatchEvent(e); \
         path + ' ' + e.composedPath().length",
    );
    assert_eq!(r, "div>body>html>doc>win 0");
    assert_eq!(
        ev(
            &mut p,
            "const i = document.createElement('i'); let n; i.addEventListener('x', e => n = e.composedPath().length); i.dispatchEvent(new Event('x')); n"
        ),
        "1"
    );
    let r = ev(
        &mut p,
        "const e = new Event('x'); let out; \
         div.addEventListener('x', () => { try { div.dispatchEvent(e) } catch (x) { out = x.name + ':' + x.message } }, {once: true}); \
         div.dispatchEvent(e); out + ' ' + div.dispatchEvent(e)",
    );
    assert_eq!(
        r,
        "InvalidStateError:Failed to execute 'dispatchEvent' on 'EventTarget': The event is already being dispatched. true"
    );
}

#[test]
fn cancel_and_return_values() {
    let mut p = page();
    let r = ev(
        &mut p,
        "const t = document.createElement('i'); \
         t.addEventListener('x', e => e.preventDefault()); \
         const a = new Event('x', {cancelable: true}), b = new Event('x'); \
         [t.dispatchEvent(a), a.defaultPrevented, a.returnValue, t.dispatchEvent(b), b.defaultPrevented].join()",
    );
    assert_eq!(r, "false,true,false,true,false");
    // `on…`: возврат `false` отменяет, `this` — текущая цель при всплытии.
    let r = ev(
        &mut p,
        "document.body.onclick = function (e) { log.push(this === document.body, e.target === div, e.currentTarget === this); return false; }; \
         div.onclick = () => true; \
         const e = new Event('click', {bubbles: true, cancelable: true}); \
         const r = div.dispatchEvent(e); log.join() + ' ' + r",
    );
    assert_eq!(r, "true,true,true false");
    // `window.event` — событие на время вызова.
    assert_eq!(
        ev(
            &mut p,
            "let w; const e = new Event('x'); div.addEventListener('x', () => w = window.event === e); div.dispatchEvent(e); w + ' ' + window.event"
        ),
        "true undefined"
    );
}

#[test]
fn event_object() {
    let mut p = page();
    let r = ev(
        &mut p,
        "const e = new Event('x', {bubbles: 1, cancelable: 'y', composed: true}); \
         [e.type, e.bubbles, e.cancelable, e.composed, e.isTrusted, e.target, e.srcElement, e.eventPhase, e.defaultPrevented, e.returnValue, \
          Object.getOwnPropertyNames(e).join('+')].join()",
    );
    assert_eq!(r, "x,true,true,true,false,,,0,false,true,isTrusted");
    assert_eq!(
        ev(&mut p, "try { new Event('x', 5) } catch (e) { e.message }"),
        "Failed to construct 'Event': The provided value is not of type 'EventInit'."
    );
    assert_eq!(
        ev(&mut p, "try { new Event() } catch (e) { e.message }"),
        "Failed to construct 'Event': 1 argument required, but only 0 present."
    );
    // `initEvent`: сбрасывает флаги и цель; во время рассылки — ничего.
    let r = ev(
        &mut p,
        "const e = new Event('a', {cancelable: true}); e.preventDefault(); div.dispatchEvent(e); \
         const before = [e.defaultPrevented, e.target === div]; e.initEvent('b', true); \
         let during; div.addEventListener('b', () => { e.initEvent('c'); during = e.type; }); div.dispatchEvent(e); \
         before.join() + ' ' + [e.type, e.bubbles, e.cancelable, e.defaultPrevented, during].join()",
    );
    assert_eq!(r, "true,true b,true,false,false,b");
    // `timeStamp`: от начала навигации, шаг 0,1 мс, не убывает.
    let r = ev(
        &mut p,
        "const a = new Event('a').timeStamp, b = new Event('b').timeStamp; \
         [a >= 0, b >= a, Math.abs(Math.round(a * 10) - a * 10) < 1e-9, typeof a].join()",
    );
    assert_eq!(r, "true,true,true,number");
}

#[test]
fn custom_event() {
    let mut p = page();
    let r = ev(
        &mut p,
        "const d = {a: 1}; const e = new CustomEvent('c', {detail: d, bubbles: true}); \
         let got; document.body.addEventListener('c', e => got = e.detail); div.dispatchEvent(e); \
         [got === d, new CustomEvent('c').detail, e instanceof Event, String(e), e.bubbles].join()",
    );
    assert_eq!(r, "true,,true,[object CustomEvent],true");
    assert_eq!(ev(&mut p, "String(new CustomEvent('c').detail)"), "null");
    let r = ev(
        &mut p,
        "const e = new CustomEvent('a'); e.initCustomEvent('b', true, false, 5); [e.type, e.bubbles, e.detail].join()",
    );
    assert_eq!(r, "b,true,5");
    // Значение переживает сборку мусора.
    ev(
        &mut p,
        "globalThis.ce = new CustomEvent('k', {detail: {deep: [1, 2, 3]}}); 0",
    );
    p.collect_garbage();
    assert_eq!(ev(&mut p, "ce.detail.deep.join()"), "1,2,3");
}

#[test]
fn load_events() {
    let mut p = Page::load(
        b"<!DOCTYPE html><body><script>globalThis.log = []; \
          for (const t of [window, document]) for (const ty of ['DOMContentLoaded', 'load', 'readystatechange']) \
            t.addEventListener(ty, e => log.push([t === window ? 'win' : 'doc', ty, e.target === document, e.eventPhase, e.isTrusted, e.bubbles].join(':')));\
          </script>",
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join(' ')"),
        "doc:readystatechange:true:2:true:false doc:DOMContentLoaded:true:2:true:true \
         win:DOMContentLoaded:true:3:true:true doc:readystatechange:true:2:true:false \
         win:load:true:2:true:false"
    );
}

#[test]
fn error_events() {
    let mut p = Page::load(
        b"<!DOCTYPE html><body><script>globalThis.log = []; \
          window.onerror = function (m, f, l, c, e) { log.push(['onerror', m, l, c, e && e.message, arguments.length, this === window].join(':')); return m.includes('cancel'); }; \
          addEventListener('error', e => log.push(['listener', e.constructor.name, e.message, e.isTrusted, e.cancelable, e.defaultPrevented].join(':')));\
          </script><script>\nthrow new Error('inline')</script>",
    );
    assert_eq!(
        ev(&mut p, "log.join(' | ')"),
        "onerror:Uncaught Error: inline:2:1:inline:5:true | listener:ErrorEvent:Uncaught Error: inline:true:true:false"
    );
    // Ошибка таймера; `return true` у onerror — отмена.
    ev(
        &mut p,
        "log = []; setTimeout(() => { throw new Error('cancel me') }); 0",
    );
    idle(&mut p);
    assert_eq!(
        ev(
            &mut p,
            "log.map(x => x.split(':')).map(x => x[0] + ':' + x[x.length - 1]).join(' | ')"
        ),
        "onerror:true | listener:true"
    );
    // Ошибка в обработчике `error` не порождает нового события.
    ev(
        &mut p,
        "log = []; window.onerror = null; addEventListener('error', () => { log.push('h'); throw new Error('inner') }); setTimeout(() => { throw 1 }); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.filter(x => x === 'h').length"), "1");
    // Сконструированный `ErrorEvent`.
    let r = ev(
        &mut p,
        "const e = new ErrorEvent('error', {message: 'm', filename: 'f', lineno: 3, colno: 4, error: 7}); \
         [e.message, e.filename, e.lineno, e.colno, e.error, new ErrorEvent('x').error, new ErrorEvent('x', {error: undefined}).error, e.isTrusted].join()",
    );
    assert_eq!(r, "m,f,3,4,7,,,false");
    // Chrome 157: без `error` и с `undefined` — `undefined`, `null` — `null`.
    assert_eq!(
        ev(&mut p, "[new ErrorEvent('x').error, new ErrorEvent('x', {error: undefined}).error, new ErrorEvent('x', {error: null}).error].map(String).join()"),
        "undefined,undefined,null"
    );
    // Брошенное значение — как есть; `message` — текст V8 (`Uncaught undefined`).
    ev(
        &mut p,
        "globalThis.got = []; window.onerror = (m, f, l, c, e) => { got.push(m + '|' + String(e) + '|' + (e === undefined)); return true; };\
         setTimeout(() => { throw undefined; }); setTimeout(() => { throw null; }); setTimeout(() => { throw 5; }); 0",
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "got.join(' ')"),
        "Uncaught undefined|undefined|true Uncaught null|null|false Uncaught 5|5|false"
    );
    // Строковый таймер: номер выдаётся, ошибка разбора — при срабатывании, 1:9 (Chrome 157).
    ev(
        &mut p,
        "got = []; window.onerror = (m, f, l, c) => { got.push(m + '|' + l + ':' + c); return true; }; globalThis.id = setTimeout({}); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "(id > 0) + ' ' + got.join()"), "true Uncaught SyntaxError: Unexpected identifier 'Object'|1:9");
}

#[test]
fn rejection_events() {
    let mut p = Page::load(b"<!DOCTYPE html><body>");
    ev(
        &mut p,
        "globalThis.log = []; \
         addEventListener('unhandledrejection', e => { log.push(['un', e.reason, e.promise === globalThis.p, e.cancelable, e.isTrusted, e.constructor.name].join(':')); e.preventDefault(); }); \
         addEventListener('rejectionhandled', e => log.push(['handled', e.reason, e.promise === globalThis.p, e.cancelable].join(':'))); \
         globalThis.p = Promise.reject('why'); 0",
    );
    idle(&mut p);
    ev(&mut p, "p.catch(() => {}); 0");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join(' ')"),
        "un:why:true:true:true:PromiseRejectionEvent handled:why:true:false"
    );
    let r = ev(
        &mut p,
        "const q = Promise.resolve(1); const e = new PromiseRejectionEvent('x', {promise: q, reason: 2}); \
         [e.promise === q, e.reason, new PromiseRejectionEvent('x', {promise: 5}).promise instanceof Promise, \
          new PromiseRejectionEvent('x', {promise: q}).reason].join()",
    );
    assert_eq!(r, "true,2,true,");
    assert_eq!(
        ev(
            &mut p,
            "try { new PromiseRejectionEvent('x', {}) } catch (e) { e.message }"
        ),
        "Failed to construct 'PromiseRejectionEvent': Failed to read the 'promise' property from 'PromiseRejectionEventInit': Required member is undefined."
    );
}

/// Место ошибки — точка броска (сообщение V8 `TryCatch`), а не вызова: слушатель,
/// `handleEvent` (и его геттер), обработчик `on…`, таймер, слушатель при
/// `dispatchEvent` из таймера, inline-скрипт. Исключение без кадра JS — места нет (0|0).
#[test]
fn error_location_is_throw_site() {
    let mut p = Page::load(
        br#"<!DOCTYPE html><body><script>globalThis.log = [];
addEventListener('error', e => log.push([e.message, JSON.stringify(e.filename), e.lineno, e.colno].join('|')));
addEventListener('load', () => {
  throw 5 });
addEventListener('load', { handleEvent() {
    throw new Error('obj') } });
addEventListener('load', { get handleEvent() {
     throw 9 } });
window.onload = function () {
 throw 6 };
setTimeout(() => {
   throw 8 });
setTimeout(() => document.body.dispatchEvent(new Event('x')));
document.body.addEventListener('x', () => {
      throw 7 });
addEventListener('load', Function.prototype.call);
  throw 4</script>"#,
    );
    idle(&mut p);
    let mut log: Vec<String> = ev(&mut p, "log.join('\\n')").lines().map(str::to_owned).collect();
    log.sort();
    assert_eq!(
        log,
        [
            "Uncaught 4|\"about:blank\"|17|3",
            "Uncaught 5|\"about:blank\"|4|3",
            "Uncaught 6|\"about:blank\"|10|2",
            "Uncaught 7|\"about:blank\"|15|7",
            "Uncaught 8|\"about:blank\"|12|4",
            "Uncaught 9|\"about:blank\"|8|6",
            "Uncaught Error: obj|\"about:blank\"|6|5",
            "Uncaught TypeError: Function.prototype.call was called on #<Window>, which is an object and not a function|\"\"|0|0",
        ]
    );
}

/// Строки ошибок inline-скриптов — строки документа (происхождение скрипта со
/// смещением элемента `script`), в `ErrorEvent` и в `error.stack`; имя ресурса —
/// URL документа (без `LoadOptions::url` — `about:blank`).
#[test]
fn inline_script_lines_are_document_lines() {
    let mut p = Page::load(
        br#"<!DOCTYPE html><body><script>globalThis.log = [];
addEventListener('error', e => log.push([e.lineno, e.colno, e.error.stack.split('\n')[1].trim()].join('|')));
</script>
<p>text</p><script>var a = 1;
</script>
<script
  type="text/javascript">var b = 2;
  throw new Error('third')</script>
<script>
  (() => {
    throw new Error('fourth') })()</script>"#,
    );
    assert_eq!(
        ev(&mut p, "log.join(' ')"),
        "8|3|at about:blank:8:9 11|5|at about:blank:11:11"
    );
}
