#![forbid(unsafe_code)]
//! Порты и потоки между окном и выделенными воркерами (HTML §9.4, ADR 043 п. 5): перенос в обе
//! стороны, через порт, между воркерами, ошибки переноса, закрытие, порядок задач. Ожидания
//! сняты с Chrome for Testing 157 (тело случая — async-функция страницы, результат — строка).

use std::time::{Duration, Instant};
use untra_page::{LoadOptions, Page, RunLimits, Url};

const PRELUDE: &str = r"const W = src => new Worker(URL.createObjectURL(new Blob([src], {type: 'text/javascript'})));
const wait = ms => new Promise(r => setTimeout(r, ms));
const next = t => new Promise(r => t.addEventListener('message', r, {once: true}));
const log = [];
const err = f => { try { f(); return 'нет исключения' } catch (e) { return e.name + ': ' + e.message } };";

fn run(body: &str) -> String {
    let opts = LoadOptions { url: Some(Url::parse("https://a.test/").expect("URL")), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    let src = format!(
        "window.result = null; (async () => {{ {PRELUDE}\n{body} }})().then(v => result = String(v), e => result = 'ОТКАЗ ' + e); 0"
    );
    p.evaluate(&src).expect("запуск случая");
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(10) {
        p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(200) });
        if p.evaluate("result !== null").as_deref() == Ok("true") {
            return p.evaluate("result").expect("результат");
        }
    }
    format!("нет ответа: {:?}", p.errors().messages)
}

macro_rules! cases {
    ($($name:ident: $body:expr => $want:expr;)*) => {
        $(#[test]
        fn $name() {
            assert_eq!(run($body), $want);
        })*
    };
}

cases! {
    to_worker: r#"const w = W("onmessage = e => { const p = e.ports[0]; p.postMessage([e.ports.length, e.data.p === p, e.data.a, e.origin, e.source, e.lastEventId, p instanceof MessagePort, Object.isFrozen(e.ports), e.constructor.name].join('|')) }");
  const c = new MessageChannel(); const got = next(c.port1); c.port1.start(); w.postMessage({a: 1, p: c.port2}, [c.port2]); return (await got).data;"# => r"1|true|1||||true|true|MessageEvent";
    to_window: r#"const w = W("const c = new MessageChannel(); c.port1.onmessage = e => c.port1.postMessage('re:' + e.data); postMessage({p: c.port2}, [c.port2])");
  const e = await next(w); const p = e.ports[0]; const got = next(p); p.start(); p.postMessage('x');
  return [e.ports.length, e.data.p === p, e.origin, e.source, e.lastEventId, p instanceof MessagePort, e.ports === e.ports, Object.isFrozen(e.ports), (await got).data].join('|');"# => r"1|true||||true|true|true|re:x";
    to_window_no_data_ref: r#"const w = W("const c = new MessageChannel(); postMessage('setup', [c.port2])"); const e = await next(w); return e.data + '|' + e.ports.length;"# => r"setup|1";
    options_form: r#"const w = W("onmessage = e => postMessage(e.ports.length, {transfer: [e.ports[0]]})"); const c = new MessageChannel(); w.postMessage(1, {transfer: [c.port1]}); const e = await next(w); return e.data + '|' + e.ports.length;"# => r"1|1";
    two_ports: r#"const w = W("onmessage = e => { e.ports[0].postMessage('a'); e.ports[1].postMessage('b') }"); const a = new MessageChannel(), b = new MessageChannel();
  a.port1.onmessage = e => log.push('a1:' + e.data); b.port1.onmessage = e => log.push('b1:' + e.data); w.postMessage(0, [b.port2, a.port2]); await wait(300); return log.sort().join();"# => r"a1:b,b1:a";
    queued_before_transfer: r#"const c = new MessageChannel(); c.port1.postMessage(1); c.port1.postMessage(2); const w = W("onmessage = e => { const p = e.ports[0]; setTimeout(() => { p.onmessage = m => postMessage(m.data) }, 50) }");
  w.onmessage = e => log.push(e.data); w.postMessage(0, [c.port2]); c.port1.postMessage(3); await wait(20); c.port1.postMessage(4); await wait(400); return log.join();"# => r"1,2,3,4";
    started_before_transfer: r#"const c = new MessageChannel(); c.port2.onmessage = e => log.push('w:' + e.data); c.port1.postMessage(1); const w = W("onmessage = e => { e.ports[0].onmessage = m => postMessage(m.data) }");
  w.onmessage = e => log.push(e.data); w.postMessage(0, [c.port2]); c.port1.postMessage(2); await wait(300); return log.join();"# => r"1,2";
    listener_needs_start: r#"const w = W("onmessage = e => { const p = e.ports[0]; p.addEventListener('message', m => postMessage(m.data)); setTimeout(() => { postMessage('start'); p.start() }, 80) }");
  const c = new MessageChannel(); w.onmessage = e => log.push(e.data); w.postMessage(0, [c.port2]); c.port1.postMessage(1); c.port1.postMessage(2); await wait(300); return log.join();"# => r"start,1,2";
    early_messages: r#"const w = W("postMessage('run'); onmessage = e => postMessage(e.data + ':' + e.ports.length)"); w.onmessage = e => log.push(e.data); const c = new MessageChannel(); w.postMessage(1); w.postMessage(2, [c.port1]); w.postMessage(3); await wait(300); return log.join();"# => r"run,1:0,2:1,3:0";
    err_duplicate: r"const w = W(''); const c = new MessageChannel(); return err(() => w.postMessage(0, [c.port1, c.port1]));" => r"DataCloneError: Failed to execute 'postMessage' on 'Worker': Message port at index 1 is a duplicate of an earlier port.";
    err_neutered: r"const w = W(''); const c = new MessageChannel(); w.postMessage(0, [c.port1]); return err(() => w.postMessage(0, [c.port1]));" => r"DataCloneError: Failed to execute 'postMessage' on 'Worker': Port at index 0 is already neutered.";
    err_neutered_second: r"const w = W(''); const c = new MessageChannel(), d = new MessageChannel(); w.postMessage(0, [c.port1]); const b = new ArrayBuffer(4); const r = err(() => w.postMessage(0, [b, d.port1, c.port1])); return r + '|' + b.byteLength + '|' + err(() => w.postMessage(0, [d.port1]));" => r"DataCloneError: Failed to execute 'postMessage' on 'Worker': Port at index 1 is already neutered.|0|нет исключения";
    err_not_transferable: r"const w = W(''); const c = new MessageChannel(); const b = new ArrayBuffer(4); const r = err(() => w.postMessage(0, [b, c.port1, {}])); return r + '|' + b.byteLength + '|' + err(() => w.postMessage(0, [c.port1]));" => r"DataCloneError: Failed to execute 'postMessage' on 'Worker': Value at index 2 does not have a transferable type.|4|нет исключения";
    err_not_in_list: r"const w = W(''); const c = new MessageChannel(); return err(() => w.postMessage({p: c.port1})) + '|' + err(() => w.postMessage(c.port1, []));" => r"DataCloneError: Failed to execute 'postMessage' on 'Worker': A MessagePort could not be cloned because it was not transferred.|DataCloneError: Failed to execute 'postMessage' on 'Worker': A MessagePort could not be cloned because it was not transferred.";
    err_source_port: r"const c = new MessageChannel(); return err(() => c.port1.postMessage(0, [c.port1])) + '|' + err(() => c.port1.postMessage(0, [c.port2]));" => r"DataCloneError: Failed to execute 'postMessage' on 'MessagePort': Port at index 0 contains the source port.|нет исключения";
    err_in_worker: r#"const w = W("const c = new MessageChannel(); const t = f => { try { f(); return 'ok' } catch (e) { return e.name + ': ' + e.message } }; const r = [t(() => postMessage(0, [c.port1, c.port1])), t(() => postMessage({p: c.port1})), t(() => c.port1.postMessage(0, [c.port1]))]; c.port1.close(); r.push(t(() => postMessage('closed', [c.port1]))); r.push(t(() => postMessage(0, [c.port1]))); postMessage(r)");
  w.onmessage = e => log.push(JSON.stringify(e.data)); await wait(300); return log.join();"# => r#""closed",["DataCloneError: Failed to execute 'postMessage' on 'DedicatedWorkerGlobalScope': Message port at index 1 is a duplicate of an earlier port.","DataCloneError: Failed to execute 'postMessage' on 'DedicatedWorkerGlobalScope': A MessagePort could not be cloned because it was not transferred.","DataCloneError: Failed to execute 'postMessage' on 'MessagePort': Port at index 0 contains the source port.","ok","DataCloneError: Failed to execute 'postMessage' on 'DedicatedWorkerGlobalScope': Port at index 0 is already neutered."]"#;
    err_source_port_worker: r#"const w = W("onmessage = e => { const p = e.ports[0]; try { p.postMessage(0, [p]); postMessage('ok') } catch (x) { postMessage(x.name + ': ' + x.message) } }"); const c = new MessageChannel(); w.postMessage(0, [c.port2]); return (await next(w)).data;"# => r"DataCloneError: Failed to execute 'postMessage' on 'MessagePort': Port at index 0 contains the source port.";
    twin_through_itself: r#"const w = W("onmessage = e => { e.ports[0].onmessage = m => postMessage('got ' + m.ports.length); postMessage('ready') }"); const c = new MessageChannel(); w.onmessage = e => log.push(e.data); w.postMessage(0, [c.port2]); await wait(100); c.port1.postMessage(1); await wait(100); const d = new MessageChannel(); c.port1.postMessage(2, [d.port1]); await wait(200); return log.join();"# => r"ready,got 0,got 1";
    neutered_is_silent: r"const w = W(''); const c = new MessageChannel(); c.port1.onmessage = e => log.push(e.data); w.postMessage(0, [c.port2]); const r = err(() => { c.port2.postMessage(1); c.port2.start(); c.port2.close(); c.port2.onmessage = () => {} }); await wait(150); return r + '|' + log.join();" => r"нет исключения|";
    closed_port_transfer: r#"const w = W("onmessage = e => { const p = e.ports[0]; p.onmessage = m => postMessage('m' + m.data); p.postMessage(5); postMessage('ports ' + e.ports.length) }"); const c = new MessageChannel(); w.onmessage = e => log.push(e.data); c.port2.onmessage = e => log.push('p2:' + e.data); c.port2.postMessage(1); c.port1.close(); const r = err(() => w.postMessage(0, [c.port1])); c.port2.postMessage(2); await wait(300); return r + '|' + log.join() + '|' + err(() => w.postMessage(0, [c.port1]));"# => r"нет исключения|ports 1|DataCloneError: Failed to execute 'postMessage' on 'Worker': Port at index 0 is already neutered.";
    close_keeps_sent: r#"const w = W("onmessage = e => { const p = e.ports[0]; setTimeout(() => { p.onmessage = m => postMessage(m.data) }, 100) }"); const c = new MessageChannel(); w.onmessage = e => log.push(e.data); w.postMessage(0, [c.port2]); c.port1.postMessage(1); c.port1.postMessage(2); c.port1.close(); c.port1.postMessage(3); await wait(400); return log.join();"# => r"1,2";
    close_drops_own: r"const c = new MessageChannel(); c.port1.onmessage = e => log.push(e.data); c.port2.postMessage(1); c.port1.close(); await wait(100); return '[' + log.join() + ']';" => r"[]";
    close_in_handler: r"const c = new MessageChannel(); c.port1.onmessage = e => { log.push(e.data); c.port1.close() }; c.port2.postMessage(1); c.port2.postMessage(2); await wait(100); return log.join();" => r"1";
    close_event: r#"const w = W("onmessage = e => { e.ports[0].close(); postMessage('closed') }"); const c = new MessageChannel(); c.port1.addEventListener('close', () => log.push('close')); c.port1.onmessage = () => {}; w.postMessage(0, [c.port2]); await next(w); await wait(200); return '[' + log.join() + ']' + ('onclose' in c.port1) + err(() => c.port1.postMessage(1)) + '|' + err(() => w.postMessage(0, [c.port1]));"# => r"[]falseнет исключения|нет исключения";
    port_over_port: r#"const w = W("onmessage = e => { const p = e.ports[0]; p.onmessage = m => { m.ports[0].postMessage('via ' + m.data); m.ports[0].onmessage = k => p.postMessage('back ' + k.data) } }"); const c = new MessageChannel(), d = new MessageChannel(); w.postMessage(0, [c.port2]);
  c.port1.onmessage = e => log.push(e.data); d.port1.onmessage = e => { log.push(e.data); d.port1.postMessage('z') }; c.port1.postMessage('q', [d.port2]); await wait(300); return log.join();"# => r"via q,back z";
    port_over_untransferred_port: r#"const c = new MessageChannel(), d = new MessageChannel(); d.port1.postMessage('deep'); c.port1.postMessage('m', [d.port2]); const w = W("onmessage = e => { e.ports[0].onmessage = m => { m.ports[0].onmessage = k => postMessage(m.data + ' ' + k.data) } }"); w.postMessage(0, [c.port2]); return (await next(w)).data;"# => r"m deep";
    worker_to_worker: r#"const a = W("const c = new MessageChannel(); c.port1.onmessage = e => postMessage('a got ' + e.data); c.port1.postMessage('from a'); postMessage('p', [c.port2])"); const b = W("onmessage = e => { const p = e.ports[0]; p.onmessage = m => { postMessage('b got ' + m.data); p.postMessage('from b') } }");
  const e = await next(a); a.onmessage = e => log.push(e.data); b.onmessage = e => log.push(e.data); b.postMessage(0, [e.ports[0]]); await wait(300); return log.sort().join();"# => r"a got from b,b got from a";
    direct_workers_one_terminated: r#"const src = "onmessage = e => { const p = e.ports[0]; p.onmessage = m => postMessage(m.data); self.p = p; p.postMessage(e.data) }"; const a = W(src), b = W(src), c = new MessageChannel(); a.onmessage = e => log.push('a' + e.data); b.onmessage = e => log.push('b' + e.data); a.postMessage('A', [c.port1]); b.postMessage('B', [c.port2]); await wait(300); a.terminate(); await wait(100); return log.sort().join();"# => r"aB,bA";
    nested_worker: r#"const w = W("const s = new Worker(URL.createObjectURL(new Blob([\"onmessage = e => e.ports[0].postMessage('nested')\"]))); onmessage = e => s.postMessage(0, [e.ports[0]])"); const c = new MessageChannel(); const got = next(c.port1); c.port1.start(); w.postMessage(0, [c.port2]); return (await got).data;"# => r"nested";
    terminate_neighbour: r#"const w = W("onmessage = e => { const p = e.ports[0]; p.onmessage = m => p.postMessage('re' + m.data); p.postMessage('ready') }"); const c = new MessageChannel(); c.port1.onmessage = e => log.push(e.data); c.port1.onmessageerror = () => log.push('messageerror'); w.postMessage(0, [c.port2]); await wait(200); w.terminate(); const r = err(() => c.port1.postMessage(1)); await wait(200); return log.join() + '|' + r + '|' + err(() => structuredClone(c.port1, {transfer: [c.port1]}));"# => r"ready|нет исключения|нет исключения";
    terminate_after_posts: r#"const w = W("onmessage = e => { const p = e.ports[0]; for (let i = 0; i < 3; i++) p.postMessage(i); postMessage('sent') }"); const c = new MessageChannel(); w.postMessage(0, [c.port2]); await next(w); w.terminate(); await wait(100); c.port1.onmessage = e => log.push(e.data); await wait(200); return log.join();"# => r"0,1,2";
    self_close: r#"const w = W("onmessage = e => { const p = e.ports[0]; p.onmessage = m => p.postMessage('re' + m.data); p.postMessage(1); self.close(); p.postMessage(2); postMessage('own'); const c = new MessageChannel(); c.port2.postMessage('in'); postMessage('port', [c.port1]) }"); const c = new MessageChannel(); c.port1.onmessage = e => log.push(e.data); w.onmessage = e => { log.push('w:' + e.data); if (e.ports[0]) e.ports[0].onmessage = m => log.push('q:' + m.data) }; w.postMessage(0, [c.port2]); await wait(200); c.port1.postMessage('x'); await wait(200); return log.sort().join();"# => r"1,2,q:in,w:own,w:port";
    close_before_read: r#"const w = W("close(); onmessage = e => postMessage(1)"); const c = new MessageChannel(); w.onmessage = e => log.push('w'); w.postMessage(0, [c.port2]); c.port1.onmessage = e => log.push(e.data); await wait(200); return '[' + log.join() + ']' + err(() => c.port1.postMessage(1));"# => r"[]нет исключения";
    clone_in_worker: r#"const w = W("const c = new MessageChannel(); c.port1.postMessage(7); const p = structuredClone({p: c.port2}, {transfer: [c.port2]}).p; p.onmessage = e => postMessage(e.data)"); return String((await next(w)).data);"# => r"7";
    readable_to_worker: r#"const w = W("onmessage = async e => { const r = e.data.getReader(); const out = []; for (;;) { const x = await r.read(); if (x.done) break; out.push(x.value) } postMessage(out.join() + '|' + e.ports.length) }"); const s = new ReadableStream({start(c) { c.enqueue(1); c.enqueue('two'); c.close() }}); w.postMessage(s, [s]); return (await next(w)).data + '|' + s.locked;"# => r"1,two|0|false";
    readable_to_window: r#"const w = W("const s = new ReadableStream({start(c) { c.enqueue(1); c.enqueue(2); c.close() }, cancel() {}}); postMessage(s, [s])"); const r = (await next(w)).data.getReader(); const out = []; for (;;) { const x = await r.read(); if (x.done) break; out.push(x.value) } return out.join();"# => r"1,2";
    readable_cancel: r#"const w = W("const s = new ReadableStream({pull(c) { c.enqueue(1) }, cancel(r) { postMessage('cancel ' + r) }}); postMessage(s, [s])"); const r = (await next(w)).data.getReader(); await r.read(); const got = next(w); r.cancel('why'); return (await got).data;"# => r"cancel why";
    readable_error: r#"const w = W("const s = new ReadableStream({start(c) { c.error(new TypeError('boom')) }}); postMessage(s, [s])"); const r = (await next(w)).data.getReader(); try { await r.read(); return 'ok' } catch (e) { return e.name + ': ' + e.message }"# => r"TypeError: boom";
    readable_worker_terminated: r#"const w = W("const s = new ReadableStream({start(c) { c.enqueue(1) }}); postMessage(s, [s])"); const r = (await next(w)).data.getReader(); const a = await r.read(); w.terminate(); const v = await Promise.race([r.read().then(x => 'done ' + x.done, e => e.name + ': ' + e.message), wait(500).then(() => 'pending')]); return a.value + '|' + v;"# => r"1|pending";
    // Место `close` среди ответов у Chrome не постоянно — случай его не пишет.
    writable_to_worker: r#"const w = W("onmessage = async e => { const k = e.data.getWriter(); await k.write('a'); await k.write('b'); await k.close(); postMessage('written') }"); const s = new WritableStream({write(x) { log.push(x) }}); w.postMessage(s, [s]); log.push((await next(w)).data); return log.join();"# => r"a,b,written";
    writable_to_window: r#"const w = W("const s = new WritableStream({write(x) { postMessage('wrote ' + x) }}); postMessage(s, [s])"); const k = (await next(w)).data.getWriter(); const got = next(w); k.write(5); return (await got).data;"# => r"wrote 5";
    transform_to_worker: r#"const w = W("onmessage = async e => { const t = e.data; const k = t.writable.getWriter(); k.write(1); k.write(2); k.close(); const r = t.readable.getReader(); const out = []; for (;;) { const x = await r.read(); if (x.done) break; out.push(x.value) } postMessage(out.join()) }"); const t = new TransformStream({transform(x, c) { c.enqueue(x * 10) }}); w.postMessage(t, [t]); return (await next(w)).data;"# => r"10,20";
    readable_locked: r"const w = W(''); const s = new ReadableStream(); s.getReader(); return err(() => w.postMessage(s, [s]));" => r"DataCloneError: Failed to execute 'postMessage' on 'Worker': A ReadableStream could not be cloned because it was locked";
    buffer_with_port: r#"const w = W("onmessage = e => postMessage(e.data.b.byteLength + '|' + e.ports.length)"); const b = new ArrayBuffer(6), c = new MessageChannel(); w.postMessage({b}, [b, c.port1]); return (await next(w)).data + '|' + b.byteLength;"# => r"6|1|0";
    order_port_first: r"const c = new MessageChannel(); c.port1.onmessage = () => log.push('port'); await wait(20); c.port2.postMessage(0); setTimeout(() => log.push('t0')); Promise.resolve().then(() => log.push('micro')); await wait(60); return log.join();" => r"micro,port,t0";
    order_window_message: r"const c = new MessageChannel(); c.port1.onmessage = () => log.push('port'); addEventListener('message', () => log.push('win')); await wait(20); postMessage(0, '*'); c.port2.postMessage(0); setTimeout(() => log.push('t0')); await wait(60); return log.join();" => r"win,port,t0";
    order_window_message_2: r"const c = new MessageChannel(); c.port1.onmessage = () => log.push('port'); addEventListener('message', () => log.push('win')); await wait(20); c.port2.postMessage(0); postMessage(0, '*'); setTimeout(() => log.push('t0')); await wait(60); return log.join();" => r"port,win,t0";
    order_two_channels: r"const a = new MessageChannel(), b = new MessageChannel(); a.port1.onmessage = e => log.push('a' + e.data); b.port1.onmessage = e => log.push('b' + e.data); await wait(20); a.port2.postMessage(1); b.port2.postMessage(1); a.port2.postMessage(2); b.port2.postMessage(2); await wait(60); return log.join();" => r"a1,b1,a2,b2";
    order_micro_between: r"const c = new MessageChannel(); c.port1.onmessage = e => { log.push(e.data); Promise.resolve().then(() => log.push('m' + e.data)) }; await wait(20); c.port2.postMessage(1); c.port2.postMessage(2); await wait(60); return log.join();" => r"1,m1,2,m2";
    order_worker_link: r#"const w = W("onmessage = e => { postMessage('s1'); e.ports[0].postMessage('p'); postMessage('s2') }"); const c = new MessageChannel(); c.port1.onmessage = e => log.push(e.data); w.onmessage = e => log.push(e.data); w.postMessage(0, [c.port2]); await wait(200); return log.join();"# => r"s1,p,s2";
    order_cloned_port: r"const c = new MessageChannel(); const p = structuredClone(c.port1, {transfer: [c.port1]}); p.onmessage = () => log.push('port'); addEventListener('message', () => log.push('win')); await wait(20); c.port2.postMessage(0); postMessage(0, '*'); setTimeout(() => log.push('t0')); await wait(60); return log.join();" => r"port,win,t0";
    order_frame_port: r#"const f = document.createElement('iframe'); f.srcdoc = "<script>onmessage = e => { self.p = e.ports[0]; p.onmessage = m => parent.log2.push('frame' + m.data) }<\/script>"; window.log2 = log; const l = new Promise(r => f.onload = r); document.documentElement.append(f); await l; const c = new MessageChannel(); c.port1.onmessage = e => log.push('port' + e.data); f.contentWindow.postMessage(0, '*', [c.port2]); await wait(50); addEventListener('message', () => log.push('win')); c.port1.postMessage(1); f.contentWindow.p.postMessage(2); postMessage(0, '*'); setTimeout(() => log.push('t0')); await wait(60); return log.join();"# => r"frame1,port2,win,t0";
    order_scheduler: r"const c = new MessageChannel(); c.port1.onmessage = () => log.push('port'); await wait(20); c.port2.postMessage(0); scheduler.postTask(() => log.push('sched')); setTimeout(() => log.push('t0')); await wait(80); return log.join();" => r"port,sched,t0";
}

/// Blink web_tests fast/workers/worker-close-more (тест 2): обработчик порта в воркере зовёт
/// `close()` — его `postMessage` доходит, второе сообщение порта не доставляется.
#[test]
fn port_messages_stop_after_worker_close() {
    let body = r"const w = W('onmessage = e => { e.ports[0].onmessage = m => { close(); postMessage(\'echo_\' + m.data) } }');
      w.onmessage = e => log.push(e.data); const c = new MessageChannel(); w.postMessage(0, [c.port2]);
      c.port1.postMessage('ping1'); c.port1.postMessage('ping2'); await wait(300); return log.join();";
    assert_eq!(run(body), "echo_ping1");
}

/// WPT webmessaging/message-channels/worker.any.js: после `close()` воркера канал создаётся и
/// `postMessage` портов не бросает; сообщение окну уходит.
#[test]
fn wpt_channel_after_worker_close() {
    let body = r"const w = W('close(); const mc = new MessageChannel(); mc.port1.postMessage(42); mc.port2.postMessage(42); postMessage(true)');
      return String((await next(w)).data);";
    assert_eq!(run(body), "true");
}

/// WPT webmessaging/message-channels/worker-post-after-close.any.js: после `close()` воркера
/// сообщение его же канала не доставляется, `done` доходит.
#[test]
fn wpt_channel_dead_after_worker_close() {
    let body = r"const w = W('onmessage = () => { close(); const mc = new MessageChannel(); mc.port1.onmessage = () => postMessage(\'message received!\'); mc.port2.postMessage(42); postMessage(\'done\') }');
      w.onmessage = e => log.push(e.data); w.postMessage(''); await wait(300); return log.join();";
    assert_eq!(run(body), "done");
}

/// WPT workers/Worker-termination-with-port-messages.html: `terminate()` при тысяче
/// недоставленных сообщений порта в воркер — без зависания; первое эхо доходит.
#[test]
fn wpt_terminate_with_port_messages() {
    let body = r"const w = W('onmessage = e => { e.ports[0].onmessage = m => m.target.postMessage(m.data); e.ports[0].start() }');
      const c = new MessageChannel(); const got = new Promise(r => c.port2.onmessage = e => { w.terminate(); r(e.data) });
      c.port2.start(); w.postMessage('', [c.port1]); for (let i = 0; i < 1000; i++) c.port2.postMessage('message to worker');
      const d = await got; await wait(100); return d;";
    assert_eq!(run(body), "message to worker");
}
