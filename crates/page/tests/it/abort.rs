//! `AbortController`/`AbortSignal` (DOM §3.1–3.2): прерывание, событие `abort`,
//! причины, `AbortSignal.abort`/`timeout`/`any`, `throwIfAborted`, `signal` у
//! слушателей. Порядок и тексты сверены с Chrome 157 (`./x chrome`).
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    run(&mut p, 0);
    p
}

fn run(p: &mut Page, ms: u64) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(ms) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn controller_and_event() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "const c = new AbortController(); const s = c.signal; const log = [];
             s.addEventListener('abort', e => log.push(['l1', e.type, e.isTrusted, e.bubbles, e.cancelable,
                 e.eventPhase, s.aborted, String(s.reason), e.constructor.name, e.target === s, e.composed].join()));
             s.onabort = e => log.push('on');
             const before = [s.aborted, s.reason];
             c.abort('R'); c.abort('R2');
             JSON.stringify([before[0], String(before[1]), log, s.reason, c.signal === s, AbortController.length,
                 AbortSignal.length, s instanceof EventTarget, Object.prototype.toString.call(s)])"
        ),
        r#"[false,"undefined",["l1,abort,true,false,false,2,true,R,Event,true,false","on"],"R",true,0,0,true,"[object AbortSignal]"]"#
    );
    // Повторное прерывание из слушателя — ничего; причина — первая.
    assert_eq!(
        ev(
            &mut p,
            "const c6 = new AbortController(); const l6 = [];
             c6.signal.addEventListener('abort', () => { l6.push('1'); c6.abort('again'); });
             c6.signal.addEventListener('abort', () => l6.push('2'));
             c6.abort('first'); JSON.stringify([l6, c6.signal.reason])"
        ),
        r#"[["1","2"],"first"]"#
    );
}

#[test]
fn reasons_and_static_abort() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "const c = new AbortController(); c.abort(); const r = c.signal.reason;
             const a = AbortSignal.abort();
             const r2 = [];
             try { a.throwIfAborted(); } catch (e) { r2.push(e === a.reason); }
             const z = AbortSignal.abort('Z');
             try { z.throwIfAborted(); } catch (e) { r2.push(e); }
             new AbortController().signal.throwIfAborted();
             JSON.stringify([r instanceof DOMException, r.name, r.message, r.code, Object.getOwnPropertyNames(r),
                 a.aborted, a.reason.name, a.reason.message, r2, AbortSignal.abort(undefined).reason.name,
                 AbortSignal.abort(null).reason, AbortSignal.abort.length, AbortSignal.timeout.length,
                 AbortSignal.any.length])"
        ),
        r#"[true,"AbortError","signal is aborted without reason",20,["stack"],true,"AbortError","signal is aborted without reason",[true,"Z"],"AbortError",null,0,1,1]"#
    );
    assert_eq!(
        ev(
            &mut p,
            "const out = [];
             for (const f of [() => new AbortSignal(), () => AbortSignal.timeout(), () => AbortSignal.timeout(-1),
                              () => AbortSignal.any(5), () => AbortSignal.any([1]), () => AbortSignal.any(),
                              () => Object.getOwnPropertyDescriptor(AbortSignal.prototype, 'aborted').get.call({})]) {
               try { f(); out.push('нет'); } catch (e) { out.push(e.constructor.name + ': ' + e.message); }
             }
             out.join('\\n')"
        ),
        "TypeError: Failed to construct 'AbortSignal': Illegal constructor\n\
         TypeError: Failed to execute 'timeout' on 'AbortSignal': 1 argument required, but only 0 present.\n\
         TypeError: Failed to execute 'timeout' on 'AbortSignal': Value is outside the 'unsigned long long' value range.\n\
         TypeError: Failed to execute 'any' on 'AbortSignal': The provided value cannot be converted to a sequence.\n\
         TypeError: Failed to execute 'any' on 'AbortSignal': Failed to convert value to 'AbortSignal'.\n\
         TypeError: Failed to execute 'any' on 'AbortSignal': 1 argument required, but only 0 present.\n\
         TypeError: Illegal invocation"
    );
}

#[test]
fn dependent_signals() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "const r = {}; const log = [];
             const c = new AbortController(); const d = AbortSignal.any([c.signal]); const dd = AbortSignal.any([d]);
             const t = new EventTarget();
             document.addEventListener('x', () => log.push('x'), {signal: c.signal});
             c.signal.addEventListener('abort', () => { log.push(['c', d.aborted, d.reason, dd.aborted]);
                                                        document.dispatchEvent(new Event('x')); });
             d.addEventListener('abort', () => log.push(['d', d.reason]));
             dd.addEventListener('abort', () => log.push(['dd']));
             c.abort('R'); document.dispatchEvent(new Event('x')); r.a = log;
             const ab = AbortSignal.abort('Z'); const e = AbortSignal.any([ab]); r.b = [e.aborted, e.reason, e === ab];
             const l2 = []; document.addEventListener('y', () => l2.push('y'), {signal: ab});
             document.dispatchEvent(new Event('y')); r.c = l2;
             const c2 = new AbortController(); const e2 = AbortSignal.any([c2.signal, c2.signal]); r.d = [e2.aborted];
             const l3 = []; c2.signal.onabort = () => l3.push('src'); e2.onabort = () => l3.push('dep');
             c2.abort(); r.e = [l3, e2.reason === c2.signal.reason];
             const c3 = new AbortController(), c4 = new AbortController();
             const e3 = AbortSignal.any([c3.signal, c4.signal]); c4.abort('four'); c3.abort('three'); r.f = e3.reason;
             r.g = AbortSignal.any([]).aborted;
             JSON.stringify(r)"
        ),
        r#"{"a":[["c",true,"R",true],["d","R"],["dd"]],"b":[true,"Z",false],"c":[],"d":[false],"e":[["src","dep"],true],"f":"four","g":false}"#
    );
}

#[test]
fn listener_signal() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "const c = new AbortController(); const log = [];
             const f = () => log.push('f');
             document.addEventListener('x', f, {signal: c.signal});
             document.addEventListener('x', () => log.push('g'), {signal: c.signal, once: true});
             document.dispatchEvent(new Event('x'));
             c.abort();
             document.dispatchEvent(new Event('x'));
             // Снятие во время рассылки: следующий слушатель того же события не вызывается.
             const c2 = new AbortController();
             document.addEventListener('z', () => { log.push('z1'); c2.abort(); });
             document.addEventListener('z', () => log.push('z2'), {signal: c2.signal});
             document.dispatchEvent(new Event('z'));
             // Слушатель на самом сигнале с его же сигналом снимается до события.
             const c3 = new AbortController();
             c3.signal.addEventListener('abort', () => log.push('self'), {signal: c3.signal});
             c3.abort();
             // Повторная регистрация того же слушателя с сигналом — ничего (Chrome 157).
             const c4 = new AbortController(); const h = () => log.push('h');
             document.addEventListener('w', h);
             document.addEventListener('w', h, {signal: c4.signal});
             c4.abort(); document.dispatchEvent(new Event('w'));
             log.join()"
        ),
        "f,g,z1,h"
    );
}

#[test]
fn timeout_with_virtual_clock() {
    let mut p = load();
    ev(
        &mut p,
        "globalThis.log = []; globalThis.t = AbortSignal.timeout(100);
         t.onabort = () => log.push(['abort', t.reason.name, t.reason.message, t.reason.code,
             Object.getOwnPropertyNames(t.reason).join(), performance.now()]);
         setTimeout(() => log.push(['t50']), 50);
         setTimeout(() => log.push(['t100']), 100);
         globalThis.z = AbortSignal.timeout(0); z.onabort = () => log.push(['z']); 0",
    );
    assert_eq!(ev(&mut p, "JSON.stringify([t.aborted, log])"), "[false,[]]");
    run(&mut p, 60);
    assert_eq!(ev(&mut p, "JSON.stringify(log)"), r#"[["z"],["t50"]]"#);
    run(&mut p, 1000);
    assert_eq!(
        ev(&mut p, "JSON.stringify(log.slice(2))"),
        r#"[["abort","TimeoutError","signal timed out",23,"stack",100],["t100"]]"#
    );
}
