//! Значения JS, которые событие несёт между мирами (Blink `WorldSafeV8Reference`,
//! world_safe_v8_reference.cc): `CustomEvent.detail`, `MessageEvent.data`, `PopStateEvent.state` в
//! чужом мире — клон в его realm (не клонируется — `null`), примитивы — как есть;
//! `PromiseRejectionEvent` слушателям чужого мира не рассылается. Ожидания сняты с Chrome for
//! Testing 157 (`Page.createIsolatedWorld`), кроме чтения `NavigateEvent.info` и
//! `AbortSignal.reason` чужим миром: там процесс страницы Chrome падает, у нас — клон
//! (Blink `ScriptValue::V8ValueFor`).
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{ContextId, LoadOptions, Page, RunLimits, Url};

const PAGE: &str = r#"<!DOCTYPE html><body><p id=t></p></body>"#;

/// В каждом мире: журнал и описание значения.
const HELP: &str = r#"var log = [], own = []; var T = document.getElementById('t');
function d(v) { if (v === null) return 'null'; const t = typeof v; if (t !== 'object' && t !== 'function') return t + ':' + String(v);
  return Object.prototype.toString.call(v).slice(8, -1) + ':' + (v instanceof Object) + ':' + (t === 'function' ? 'fn' : JSON.stringify(v)); }
0"#;

/// Слушатели получателя: вид значения и тождество при повторном чтении.
const RECV: &str = r#"for (const n of ['obj', 'arr', 'fn', 'node', 'withfn', 'date', 'map', 'err', 'sym', 'str', 'num', 'undef', 'nul', 'thrower', 'init'])
  T.addEventListener('c-' + n, e => log.push(n + '=' + d(e.detail) + '=' + (e.detail === e.detail)));
T.addEventListener('m', e => log.push('m=' + d(e.data) + '=' + (e.data === e.data)));
T.addEventListener('minit', e => log.push('minit=' + d(e.data) + '=' + (e.data === e.data)));
T.addEventListener('p', e => log.push('p=' + d(e.state) + '=' + (e.state === e.state)));
T.addEventListener('r', e => log.push('r=' + d(e.reason)));
0"#;

/// Отправитель: рассылка и своё значение после неё.
const SEND: &str = r#"var calls = 0;
{ const vals = { obj: { a: 1, n: { b: 2 } }, arr: [1, [2]], fn: function () {}, node: document.body, withfn: { f() {} }, date: new Date(0),
  map: new Map([[1, 2]]), err: new TypeError('x'), sym: Symbol.iterator, str: 's', num: 1.5, undef: undefined, nul: null,
  thrower: { get a() { calls++; throw new Error('getter'); } } };
  for (const n in vals) { const e = new CustomEvent('c-' + n, { detail: vals[n] }); T.dispatchEvent(e); if (e.detail !== (vals[n] ?? null)) own.push(n); }
  const o = { a: 1 }, i = new CustomEvent('zz', { detail: 5 }); i.initCustomEvent('c-init', false, false, o); T.dispatchEvent(i); if (i.detail !== o) own.push('init');
  const m = new MessageEvent('m', { data: o }); T.dispatchEvent(m); if (m.data !== o) own.push('m');
  const mi = new MessageEvent('zz'); mi.initMessageEvent('minit', false, false, o); T.dispatchEvent(mi); if (mi.data !== o) own.push('minit');
  const p = new PopStateEvent('p', { state: o }); T.dispatchEvent(p); if (p.state !== o) own.push('p');
  const r = new PromiseRejectionEvent('r', { promise: Promise.resolve(), reason: o }); T.dispatchEvent(r); if (r.reason !== o) own.push('r');
}
0"#;

/// События агента: `message` окна (объект и объект с портом), отклонённый промис, `popstate`.
const AGENT_RECV: &str = r#"addEventListener('message', e => { const v = e.data; log.push('msg=' + (v && v instanceof Object) + ':' + (v && v.port ? v.port instanceof MessagePort && v.port === e.ports[0] : d(v)) + ':' + (e.data === v)); if (v) v.seen = 1; });
addEventListener('unhandledrejection', e => { log.push('rej=' + d(e.reason) + ':' + (e.promise instanceof Promise)); e.preventDefault(); });
addEventListener('popstate', e => { const v = e.state; log.push('pop=' + d(v) + ':' + (e.state === v) + ':' + (history.state === v)); if (v) v.seen = 1; });
0"#;
const POST: &str = r#"postMessage({ a: 1 }, '*'); { const c = new MessageChannel(); postMessage({ port: c.port1 }, '*', [c.port1]); } 0"#;
const REJECT: &str = r#"Promise.reject({ a: 1 }); 0"#;
const PUSH: &str = r#"history.pushState({ a: 1 }, ''); history.pushState({ a: 2 }, ''); 0"#;
const BACK: &str = r#"history.back(); 0"#;

/// `history.state` с тем же правилом: у каждого мира свой объект, один и тот же при повторном чтении.
const STATE_SET: &str = r#"history.replaceState({ a: 1 }, ''); 0"#;
const STATE_GET: &str = r#"[d(history.state), history.state === history.state].join(';')"#;

/// Событие `navigate`: `info` и `signal.reason` отменённой навигации.
const NAV_RECV: &str = r#"var sig = null; navigation.addEventListener('navigate', e => { sig = e.signal; log.push('nav=' + d(e.info) + ':' + (e.info === e.info)); }); 0"#;
const NAV: &str = r##"navigation.addEventListener('navigate', e => e.preventDefault()); navigation.navigate('#z', { info: { a: 1 } }).committed.catch(() => {}); 0"##;
const SIG_RECV: &str = r#"var sig = null; navigation.addEventListener('navigate', e => { sig = e.signal; }); 0"#;
const SIG: &str = r#"[sig.aborted, d(sig.reason), sig.reason === sig.reason, sig.reason && sig.reason.name].join(';')"#;

/// Отменённая навигация: `navigateerror`, причина сигнала, `throwIfAborted`, `fetch`.
const ABORT_RECV: &str = r#"var sig = null, nerr = [], out = []; navigation.addEventListener('navigate', e => { sig = e.signal; });
navigation.addEventListener('navigateerror', e => nerr.push([e.error === sig.reason, d(e.error), e.error && e.error.name].join(';'))); 0"#;
const ABORT_NAV: &str = r##"navigation.addEventListener('navigate', e => e.preventDefault());
navigation.navigate('#z').committed.catch(x => log.push('rej=' + (x instanceof DOMException) + ':' + x.name)); 0"##;
const ABORT_USE: &str = r#"{ const r = sig.reason; out.push('same=' + (r === sig.reason), 'dom=' + (r instanceof DOMException), 'nerr=' + nerr.join('|'));
  try { sig.throwIfAborted(); } catch (x) { out.push('throw=' + (x === r) + ':' + (x instanceof DOMException)); }
  fetch('/x', { signal: sig }).catch(x => out.push('fetch=' + (x === r) + ':' + (x instanceof DOMException))); } 0"#;
const ABORT_GET: &str = r#"out.join('\n')"#;

/// `fetch`, начатый до отмены с сигналом навигации: отказ — значение своего realm.
const FLIGHT: &str = r#"navigation.addEventListener('navigate', e => { fetch('/x', { signal: e.signal }).catch(x => log.push('flight=' + (x instanceof DOMException) + ':' + x.name)); }); 0"#;

/// Обещания перехваченной навигации — у начавшего её мира.
const INTERCEPT_RECV: &str = r#"navigation.addEventListener('navigate', e => e.intercept({ handler: async () => {} })); 0"#;
const INTERCEPT_NAV: &str = r##"{ const r = navigation.navigate('#y'), say = n => v => log.push(n + (v instanceof NavigationHistoryEntry) + ':' + (v === navigation.currentEntry));
  r.committed.then(say('committed=')); r.finished.then(say('finished=')); } 0"##;

/// Запись истории сменилась во время `popstate`: первый слушатель портит своё значение.
const SPOIL: &str = r#"var hits = 0; addEventListener('popstate', e => { const v = e.state; Object.defineProperty(v, 'a', { enumerable: true, get() { hits++; return 9; } }); v.f = () => {}; history.replaceState({ b: 1 }, ''); }); 0"#;
const SPOIL_READ: &str = r#"addEventListener('popstate', e => log.push('pop=' + d(e.state) + ':' + (e.state === e.state) + ':' + (e.state === history.state))); 0"#;
/// То же в одном мире: первое чтение `state` — после замены записи.
const LATE: &str = r#"addEventListener('popstate', e => { const h = history.state; history.replaceState({ b: 1 }, ''); log.push('late=' + d(e.state) + ':' + (e.state === h) + ':' + (e.state === e.state)); }); 0"#;

fn load(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn ev(p: &mut Page, ctx: Option<ContextId>, src: &str) -> String {
    let r = match ctx {
        Some(c) => p.evaluate_in_world(c, src),
        None => p.evaluate(src),
    };
    r.unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Страница со служебным миром и `HELP` в обоих; миры — в порядке «отправитель, другой».
fn worlds(from_world: bool) -> (Page, Option<ContextId>, Option<ContextId>) {
    let mut p = load(PAGE);
    let main = p.main_frame();
    let w = p.create_isolated_world(main, "util", true).expect("мир");
    for c in [None, Some(w)] {
        assert_eq!(ev(&mut p, c, HELP), "0");
    }
    if from_world { (p, Some(w), None) } else { (p, None, Some(w)) }
}

/// Слушатели `recv` в обоих мирах, `steps` в мире отправителя; журналы отправителя и другого мира.
fn run(recv: &str, steps: &[&str], from_world: bool) -> (String, String, String) {
    let (mut p, from, to) = worlds(from_world);
    for c in [None, if from_world { from } else { to }] {
        assert_eq!(ev(&mut p, c, recv), "0");
    }
    for s in steps {
        assert_eq!(ev(&mut p, from, s), "0");
    }
    idle(&mut p);
    (ev(&mut p, from, "log.join('\\n')"), ev(&mut p, to, "log.join('\\n')"), ev(&mut p, from, "own.join() + '#' + (globalThis.calls ?? '')"))
}

const SAME: &str = r#"obj=Object:true:{"a":1,"n":{"b":2}}=true
arr=Array:true:[1,[2]]=true
fn=Function:true:fn=true
node=HTMLBodyElement:true:{}=true
withfn=Object:true:{}=true
date=Date:true:"1970-01-01T00:00:00.000Z"=true
map=Map:true:{}=true
err=Error:true:{}=true
sym=symbol:Symbol(Symbol.iterator)=true
str=string:s=true
num=number:1.5=true
undef=null=true
nul=null=true
init=Object:true:{"a":1}=true
m=Object:true:{"a":1}=true
minit=Object:true:{"a":1}=true
p=Object:true:{"a":1}=true
r=Object:true:{"a":1}"#;

const ACROSS: &str = r#"obj=Object:true:{"a":1,"n":{"b":2}}=false
arr=Array:true:[1,[2]]=false
fn=null=true
node=null=true
withfn=null=true
date=Date:true:"1970-01-01T00:00:00.000Z"=false
map=Map:true:{}=false
err=Error:true:{}=false
sym=symbol:Symbol(Symbol.iterator)=true
str=string:s=true
num=number:1.5=true
undef=null=true
nul=null=true
thrower=null=true
init=Object:true:{"a":1}=false
m=Object:true:{"a":1}=true
minit=Object:true:{"a":1}=true
p=Object:true:{"a":1}=true"#;

#[test]
fn event_values_are_cloned_for_other_world() {
    for from_world in [false, true] {
        let (same, across, own) = run(RECV, &[SEND], from_world);
        let (own, calls) = own.split_once('#').expect("own#calls");
        assert_eq!(same, SAME, "свой мир, из служебного: {from_world}");
        assert_eq!(across, ACROSS, "чужой мир, из служебного: {from_world}");
        assert_eq!(own, "", "у отправителя — исходное значение");
        assert_eq!(calls, "4", "геттер: свой слушатель — раз, чужой — при каждом чтении");
    }
}

/// Каждый мир читает своё значение сообщения: метка `seen` другого не видна; порт в данных — тот
/// же, что `ports[0]`.
#[test]
fn window_message_data_in_each_world() {
    for from_world in [false, true] {
        let (same, across, _) = run(AGENT_RECV, &[POST], from_world);
        let want = "msg=true:Object:true:{\"a\":1}:true\nmsg=true:true:true";
        assert_eq!((same.as_str(), across.as_str()), (want, want), "из служебного: {from_world}");
    }
}

#[test]
fn rejection_stays_in_its_world() {
    for from_world in [false, true] {
        let (same, across, _) = run(AGENT_RECV, &[REJECT], from_world);
        assert_eq!((same.as_str(), across.as_str()), ("rej=Object:true:{\"a\":1}:true", ""), "из служебного: {from_world}");
    }
}

#[test]
fn history_state_in_each_world() {
    for from_world in [false, true] {
        let (same, across, _) = run(AGENT_RECV, &[PUSH, BACK], from_world);
        let want = "pop=Object:true:{\"a\":1}:true:true";
        assert_eq!((same.as_str(), across.as_str()), (want, want), "из служебного: {from_world}");
    }
}

#[test]
fn history_state_attribute_in_each_world() {
    for from_world in [false, true] {
        let (mut p, from, to) = worlds(from_world);
        assert_eq!(ev(&mut p, from, STATE_SET), "0");
        for c in [from, to] {
            assert_eq!(ev(&mut p, c, STATE_GET), "Object:true:{\"a\":1};true", "из служебного: {from_world}");
        }
    }
}

/// Свой мир — как в Chrome 157; чтение чужим миром Chrome не переживает, клон — наш выбор.
#[test]
fn navigate_info_is_cloned_for_other_world() {
    for from_world in [false, true] {
        let (same, across, _) = run(NAV_RECV, &[NAV], from_world);
        assert_eq!(same, "nav=Object:true:{\"a\":1}:true", "свой мир, из служебного: {from_world}");
        assert_eq!(across, "nav=Object:true:{\"a\":1}:false", "чужой мир, из служебного: {from_world}");
    }
}

/// `AbortSignal.reason` отменённой навигации создаётся в главном мире, кто бы её ни начал: там —
/// один объект (сверено с Chrome 157), служебному миру — клон при каждом чтении (Chrome падает).
#[test]
fn abort_reason_is_cloned_for_other_world() {
    for from_world in [false, true] {
        let (mut p, from, to) = worlds(from_world);
        for c in [from, to] {
            assert_eq!(ev(&mut p, c, SIG_RECV), "0");
        }
        assert_eq!(ev(&mut p, from, NAV), "0");
        let (main, world) = if from_world { (to, from) } else { (from, to) };
        assert_eq!(ev(&mut p, main, SIG), "true;DOMException:true:{};true;AbortError", "главный, из служебного: {from_world}");
        assert_eq!(ev(&mut p, world, SIG), "true;DOMException:true:{};false;AbortError", "служебный, из служебного: {from_world}");
    }
}

/// Отмена навигации, начатой любым миром, для страницы одинакова: `navigateerror` приходит,
/// причина сигнала, исключение `throwIfAborted` и отказ `fetch` — один объект её realm.
#[test]
fn aborted_navigation_belongs_to_main_world() {
    for from_world in [false, true] {
        let (mut p, from, to) = worlds(from_world);
        for c in [from, to] {
            assert_eq!(ev(&mut p, c, ABORT_RECV), "0");
        }
        assert_eq!(ev(&mut p, from, ABORT_NAV), "0");
        let (main, world) = if from_world { (to, from) } else { (from, to) };
        assert_eq!(ev(&mut p, main, ABORT_USE), "0");
        idle(&mut p);
        assert_eq!(
            ev(&mut p, main, ABORT_GET),
            "same=true\ndom=true\nnerr=true;DOMException:true:{};AbortError\nthrow=true:true\nfetch=true:true",
            "из служебного: {from_world}"
        );
        assert_eq!(ev(&mut p, world, "nerr.length"), "0", "служебному миру `navigateerror` не приходит");
        assert_eq!(ev(&mut p, from, "log.join()"), "rej=true:AbortError", "отказ — в realm начавшего");
        assert_eq!(ev(&mut p, to, "log.join()"), "");
    }
}

/// В Chrome не проверено.
#[test]
fn fetch_in_flight_is_rejected_in_its_world() {
    for from_world in [false, true] {
        let (mut p, from, to) = worlds(from_world);
        for c in [from, to] {
            assert_eq!(ev(&mut p, c, FLIGHT), "0");
        }
        assert_eq!(ev(&mut p, from, ABORT_NAV), "0");
        idle(&mut p);
        assert_eq!(ev(&mut p, to, "log.join()"), "flight=true:AbortError", "из служебного: {from_world}");
        let mut own: Vec<_> = ev(&mut p, from, "log.join()").split(',').map(str::to_owned).collect();
        own.sort();
        assert_eq!(own, ["flight=true:AbortError", "rej=true:AbortError"], "из служебного: {from_world}");
    }
}

/// Навигация из служебного мира сверена с Chrome 157; обратный случай (обработчик `intercept()`
/// служебного мира) Chrome не переживает.
#[test]
fn intercepted_navigation_promises_stay_in_their_world() {
    for from_world in [false, true] {
        let (mut p, from, to) = worlds(from_world);
        assert_eq!(ev(&mut p, to, INTERCEPT_RECV), "0");
        assert_eq!(ev(&mut p, from, INTERCEPT_NAV), "0");
        idle(&mut p);
        assert_eq!(ev(&mut p, from, "log.join()"), "committed=true:true,finished=true:true", "из служебного: {from_world}");
    }
}

/// `popstate` после смены записи: чужой мир читает состояние самой записи, а не объект первого
/// мира — геттер первого мира не срабатывает.
#[test]
fn popstate_state_survives_replaced_entry() {
    for from_world in [false, true] {
        let (mut p, from, to) = worlds(from_world);
        assert_eq!(ev(&mut p, from, SPOIL), "0");
        assert_eq!(ev(&mut p, to, SPOIL_READ), "0");
        assert_eq!(ev(&mut p, from, PUSH), "0");
        assert_eq!(ev(&mut p, from, BACK), "0");
        idle(&mut p);
        assert_eq!(ev(&mut p, to, "log.join()"), "pop=Object:true:{\"a\":1}:true:false", "из служебного: {from_world}");
        assert_eq!(ev(&mut p, from, "hits"), "0", "геттер первого мира");
    }
}

#[test]
fn popstate_state_first_read_after_replace() {
    let (mut p, from, _) = worlds(false);
    for s in [LATE, PUSH, BACK] {
        assert_eq!(ev(&mut p, from, s), "0");
    }
    idle(&mut p);
    assert_eq!(ev(&mut p, from, "log.join()"), "late=Object:true:{\"a\":1}:false:true");
}

/// Обработчик страницы отклоняет навигацию служебного мира объектом с геттером: `committed` уже
/// исполнен, значение клонируется один раз — для `finished` (Blink `PrepareToResolveOrReject`).
#[test]
fn settled_committed_does_not_clone_rejection() {
    let (mut p, from, _) = worlds(true);
    ev(
        &mut p,
        None,
        "var hits = 0; navigation.addEventListener('navigate', e => e.intercept({ handler() { const r = {}; Object.defineProperty(r, 'a', { enumerable: true, get() { hits++; return 1; } }); return Promise.reject(r); } })); 0",
    );
    ev(
        &mut p,
        from,
        "{ const r = navigation.navigate('#x'); r.committed.then(() => log.push('committed'), () => log.push('c-отказ')); r.finished.then(() => log.push('finished'), v => log.push('f=' + d(v))); } 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, from, "log.join(';')"), r#"committed;f=Object:true:{"a":1}"#);
    assert_eq!(ev(&mut p, None, "String(hits)"), "1");
}

/// Обработчик `intercept()` снял свой фрейм: исключение и возвращённый отказ доходят до
/// `navigateerror` и `finished` (Blink `CallbackInvokeHelper::Call` — отклонённый промис).
#[test]
fn handler_outcome_survives_removed_frame() {
    for (kind, body) in [
        ("handler", "throw 'boom'"),
        ("handler", "return P.Promise.reject('boom')"),
        ("precommitHandler", "throw 'boom'"),
    ] {
        let mut p = load(PAGE);
        ev(&mut p, None, HELP);
        let src = format!(
            r#"{{ const f = document.createElement('iframe'); document.body.append(f);
const h = new f.contentWindow.Function("const P = parent; P.document.querySelector('iframe').remove(); {body}");
for (const n of ['navigateerror', 'navigatesuccess']) navigation.addEventListener(n, e => log.push(n + '=' + e.error));
navigation.addEventListener('navigate', e => e.intercept({{ {kind}: h }}));
const r = navigation.navigate('#x'); r.committed.catch(() => {{}}); r.finished.then(() => log.push('finished'), v => log.push('отказ=' + v)); }} 0"#
        );
        assert_eq!(ev(&mut p, None, &src), "0");
        idle(&mut p);
        assert_eq!(ev(&mut p, None, "log.join(';')"), "navigateerror=boom;отказ=boom", "{kind}: {body}");
    }
}
