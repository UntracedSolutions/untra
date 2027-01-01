//! Streams на уровне JS: `pipeTo`/`pipeThrough`, `TransformStream`, параметр
//! `signal` перекачки через подставную связь с `AbortSignal`
//! (`untra_web::set_abort_signals` после загрузки; настоящая — `web_abort_streams.rs`). Ожидания — поведение Chrome 157 по Streams
//! Standard и Blink `core/streams`.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use untra_js::{AnyGc, JsFunction, JsValue, Scope};
use untra_page::{LoadOptions, Page, RunLimits, Url};
use untra_web::{AbortSignals, set_abort_signals};

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    run(&mut p);
    p
}

fn run(p: &mut Page) {
    p.run_until_idle(RunLimits {
        max_tasks: 1000,
        max_time: Duration::from_millis(0),
    });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Исполняет `src` (пишет в `globalThis.out`), крутит цикл, возвращает `out`.
fn settle(p: &mut Page, src: &str) -> String {
    let started = ev(p, &format!("globalThis.out = []; {src}; 'ok'"));
    assert_eq!(started, "ok");
    run(p);
    ev(p, "JSON.stringify(out)")
}

const SINK: &str = "const sink = name => new WritableStream({
        write(c) { out.push([name, 'write', c]); },
        close() { out.push([name, 'close']); },
        abort(r) { out.push([name, 'abort', String(r)]); } });
    const source = (chunks, end) => new ReadableStream({
        start(c) { chunks.forEach(x => c.enqueue(x)); if (end === 'close') c.close();
                   if (end === 'error') c.error('boom'); },
        cancel(r) { out.push(['source', 'cancel', String(r)]); } });";

#[test]
fn pipe_to_copies_and_closes() {
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            &format!(
                "{SINK} const rs = source(['a', 'b'], 'close'); const ws = sink('w');
                 const pr = rs.pipeTo(ws); out.push([rs.locked, ws.locked, pr instanceof Promise]);
                 pr.then(v => out.push(['done', v, rs.locked, ws.locked]), e => out.push(['fail', String(e)]))"
            )
        ),
        r#"[[true,true,true],["w","write","a"],["w","write","b"],["w","close"],["done",null,false,false]]"#
    );
    // preventClose: приёмник остаётся открытым.
    assert_eq!(
        settle(
            &mut p,
            "const rs2 = source(['a'], 'close'); const ws2 = sink('w');
             rs2.pipeTo(ws2, { preventClose: true }).then(() => { const w = ws2.getWriter(); out.push('open');
                 return w.write('tail'); }).then(() => out.push('written'))"
        ),
        r#"[["w","write","a"],"open",["w","write","tail"],"written"]"#
    );
}

#[test]
fn pipe_to_propagates_errors() {
    let mut p = load();
    // Ошибка источника срывает приёмник; уже принятые куски дописываются.
    assert_eq!(
        settle(
            &mut p,
            &format!(
                "{SINK} source([], 'error').pipeTo(sink('w')).then(() => out.push('done'), e => out.push(['fail', e]))"
            )
        ),
        r#"[["w","abort","boom"],["fail","boom"]]"#
    );
    assert_eq!(
        settle(
            &mut p,
            "const ws3 = sink('w'); source([], 'error').pipeTo(ws3, { preventAbort: true })
                 .then(() => out.push('done'), e => out.push(['fail', e, ws3.locked]))"
        ),
        r#"[["fail","boom",false]]"#
    );
    // Ошибка приёмника отменяет источник.
    assert_eq!(
        settle(
            &mut p,
            "const bad = new WritableStream({ start(c) { c.error('sunk'); } });
             source(['a'], 'none').pipeTo(bad).then(() => out.push('done'), e => out.push(['fail', e]))"
        ),
        r#"[["source","cancel","sunk"],["fail","sunk"]]"#
    );
    assert_eq!(
        settle(
            &mut p,
            "const bad2 = new WritableStream({ start(c) { c.error('sunk'); } });
             source(['a'], 'none').pipeTo(bad2, { preventCancel: true })
                 .then(() => out.push('done'), e => out.push(['fail', e]))"
        ),
        r#"[["fail","sunk"]]"#
    );
    // Закрытый приёмник: источник отменяется ошибкой типа.
    assert_eq!(
        settle(
            &mut p,
            "const closed = sink('w'); const cw = closed.getWriter(); cw.close().then(() => {
                 cw.releaseLock(); return source(['a'], 'none').pipeTo(closed, { preventCancel: true }); })
                 .then(() => out.push('done'), e => out.push(['fail', e.name, e.message]))"
        ),
        r#"[["w","close"],["fail","TypeError","Destination stream closed"]]"#
    );
}

#[test]
fn pipe_to_rejects_locked() {
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            &format!(
                "{SINK} const a = source([], 'none'); a.getReader(); const b = sink('w'); b.getWriter();
                 a.pipeTo(sink('x')).catch(e => out.push([e.name, e.message]));
                 source([], 'none').pipeTo(b).catch(e => out.push([e.name, e.message]));
                 try {{ a.pipeThrough(new TransformStream()); }} catch (e) {{ out.push([e.name, e.message]); }}
                 const t = new TransformStream(); t.writable.getWriter();
                 try {{ source([], 'none').pipeThrough(t); }} catch (e) {{ out.push([e.name, e.message]); }}"
            )
        ),
        concat!(
            r#"[["TypeError","Failed to execute 'pipeThrough' on 'ReadableStream': Cannot pipe a locked stream"],"#,
            r#"["TypeError","Failed to execute 'pipeThrough' on 'ReadableStream': parameter 1's 'writable' is locked"],"#,
            r#"["TypeError","Failed to execute 'pipeTo' on 'ReadableStream': Cannot pipe a locked stream"],"#,
            r#"["TypeError","Failed to execute 'pipeTo' on 'ReadableStream': Cannot pipe to a locked stream"]]"#
        )
    );
}

#[test]
fn transform_stream_transforms() {
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "const ts = new TransformStream({
                 start(c) { out.push(['start', c.constructor.name, c.desiredSize]); },
                 transform(chunk, c) { c.enqueue(chunk.toUpperCase()); },
                 flush(c) { c.enqueue('END'); } });
             out.push([ts.readable instanceof ReadableStream, ts.writable instanceof WritableStream,
                 ts.readable === ts.readable]);
             const w = ts.writable.getWriter(); const r = ts.readable.getReader();
             w.write('a'); w.write('b'); w.close();
             const pump = () => r.read().then(({ value, done }) => { out.push(done ? 'done' : value);
                 if (!done) return pump(); });
             pump()"
        ),
        r#"[["start","TransformStreamDefaultController",0],[true,true,true],"A","B","END","done"]"#
    );
    // Преобразование по умолчанию и pipeThrough.
    assert_eq!(
        settle(
            &mut p,
            "const src = new ReadableStream({ start(c) { c.enqueue(1); c.enqueue(2); c.close(); } });
             const r2 = src.pipeThrough(new TransformStream())
                 .pipeThrough(new TransformStream({ transform(x, c) { c.enqueue(x * 10); } })).getReader();
             const pump2 = () => r2.read().then(({ value, done }) => { out.push(done ? 'done' : value);
                 if (!done) return pump2(); });
             pump2()"
        ),
        r#"[10,20,"done"]"#
    );
}

#[test]
fn transform_stream_errors_and_terminate() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "const errs = [];
             for (const t of [{ writableType: 'bytes' }, { readableType: 'bytes' }, { transform: 1 }, { flush: 1 },
                              { start: 1 }]) {
                 try { new TransformStream(t); errs.push('ok'); } catch (e) { errs.push(e.name + ': ' + e.message); }
             }
             JSON.stringify(errs)"
        ),
        concat!(
            r#"["RangeError: Failed to construct 'TransformStream': Invalid writableType was specified","#,
            r#""RangeError: Failed to construct 'TransformStream': Invalid readableType was specified","#,
            r#""TypeError: Failed to construct 'TransformStream': transformer.transform must be a function or undefined","#,
            r#""TypeError: Failed to construct 'TransformStream': transformer.flush must be a function or undefined","#,
            r#""TypeError: Failed to construct 'TransformStream': transformer.start must be a function or undefined"]"#
        )
    );
    // Исключение transform срывает обе стороны.
    assert_eq!(
        settle(
            &mut p,
            "const ts = new TransformStream({ transform() { throw 'bad'; } });
             const w = ts.writable.getWriter(); const r = ts.readable.getReader();
             w.write('a').then(() => out.push('written'), e => out.push(['write', e]));
             r.read().then(() => out.push('read'), e => out.push(['read', e]))"
        ),
        r#"[["read","bad"],["write","bad"]]"#
    );
    // terminate закрывает читаемую сторону и срывает записываемую.
    assert_eq!(
        settle(
            &mut p,
            "let ctl; const ts2 = new TransformStream({ start(c) { ctl = c; } });
             const w2 = ts2.writable.getWriter(); const r2 = ts2.readable.getReader();
             ctl.enqueue('x'); ctl.terminate();
             try { ctl.enqueue('y'); } catch (e) { out.push([e.name, e.message]); }
             r2.read().then(v => out.push([v.value, v.done])).then(() => r2.read())
                 .then(v => out.push([v.done])).then(() => w2.write('z'))
                 .then(() => out.push('written'), e => out.push([e.name, e.message]))"
        ),
        concat!(
            r#"[["TypeError","Failed to execute 'enqueue' on 'TransformStreamDefaultController': "#,
            r#"Cannot enqueue a chunk into a readable stream that is closed or has been requested to be closed"],"#,
            r#"["x",false],[true],["TypeError","The transform stream has been terminated"]]"#
        )
    );
    // controller.error.
    assert_eq!(
        settle(
            &mut p,
            "let c3; const ts3 = new TransformStream({ start(c) { c3 = c; } });
             c3.error('E'); out.push(c3.desiredSize);
             ts3.readable.getReader().read().catch(e => out.push(['read', e]));
             ts3.writable.getWriter().write(1).catch(e => out.push(['write', e]))"
        ),
        r#"[null,["read","E"],["write","E"]]"#
    );
}

type Log = Rc<RefCell<Vec<u64>>>;

/// Подставная связь с `AbortSignal`: сигнал либо уже сорван (причина 42), либо
/// срывается сразу после подписки (причина 7).
struct FakeSignals {
    already: bool,
    /// Срывать ли сигнал сразу после подписки.
    fire: bool,
    /// Идентификаторы выданных алгоритмов и снятых.
    added: Log,
    removed: Log,
}

impl FakeSignals {
    fn new(already: bool) -> (Self, Log, Log) {
        let added = Rc::new(RefCell::new(Vec::new()));
        let removed = Rc::new(RefCell::new(Vec::new()));
        let hook = FakeSignals {
            already,
            fire: true,
            added: added.clone(),
            removed: removed.clone(),
        };
        (hook, added, removed)
    }
}

impl AbortSignals for FakeSignals {
    fn create<'s>(&self, _: &mut Scope<'s, '_>) -> Option<JsValue<'s>> {
        None
    }

    fn abort<'s>(&self, _: &mut Scope<'s, '_>, _: JsValue<'s>, _: JsValue<'s>) {}

    fn aborted<'s>(&self, cx: &mut Scope<'s, '_>, _: AnyGc<'s>) -> Option<JsValue<'s>> {
        self.already.then(|| JsValue::number(cx, 42.0))
    }

    fn on_abort<'s>(&self, cx: &mut Scope<'s, '_>, _: AnyGc<'s>, algorithm: JsFunction<'s>) -> u64 {
        let id = self.added.borrow().len() as u64 + 1;
        self.added.borrow_mut().push(id);
        if self.fire {
            let this = JsValue::undefined(cx);
            let reason = JsValue::number(cx, 7.0);
            let _ = algorithm.call(cx, this, &[reason]);
        }
        id
    }

    fn signal_value<'s>(&self, cx: &mut Scope<'s, '_>, _: AnyGc<'s>) -> Option<JsValue<'s>> {
        Some(JsValue::undefined(cx))
    }

    fn dependent<'s>(&self, _: &mut Scope<'s, '_>, _: Vec<AnyGc<'s>>) -> Option<JsValue<'s>> {
        None
    }

    fn remove_abort<'s>(&self, _: &mut Scope<'s, '_>, _: JsValue<'s>, id: u64) {
        self.removed.borrow_mut().push(id);
    }
}

const PIPE_WITH_SIGNAL: &str = "const signal = new AbortController().signal;
    const rs = source(['a'], 'none'); const ws = sink('w');
    rs.pipeTo(ws, { signal }).then(() => out.push('done'), e => out.push(['fail', e, rs.locked, ws.locked]))";

#[test]
fn pipe_to_signal_already_aborted() {
    let (hook, added, removed) = FakeSignals::new(true);
    // После загрузки: окно ставит настоящую связь `untra-dom`.
    let mut p = load();
    set_abort_signals(Rc::new(hook));
    assert_eq!(
        settle(&mut p, &format!("{SINK} {PIPE_WITH_SIGNAL}")),
        r#"[["w","abort","42"],["source","cancel","42"],["fail",42,false,false]]"#
    );
    // preventAbort и preventCancel: потоки не трогаются.
    assert_eq!(
        settle(
            &mut p,
            "const rs2 = source(['a'], 'none'); const ws2 = sink('w');
             rs2.pipeTo(ws2, { signal, preventAbort: true, preventCancel: true })
                 .then(() => out.push('done'), e => out.push(['fail', e, rs2.locked, ws2.locked]))"
        ),
        r#"[["fail",42,false,false]]"#
    );
    // Сорванный сигнал алгоритма не получает: снимать нечего.
    assert!(added.borrow().is_empty() && removed.borrow().is_empty());
}

#[test]
fn pipe_to_signal_aborts_later() {
    let (hook, added, removed) = FakeSignals::new(false);
    // После загрузки: окно ставит настоящую связь `untra-dom`.
    let mut p = load();
    set_abort_signals(Rc::new(hook));
    assert_eq!(
        settle(&mut p, &format!("{SINK} {PIPE_WITH_SIGNAL}")),
        r#"[["w","abort","7"],["source","cancel","7"],["fail",7,false,false]]"#
    );
    // Срыв в самой подписке завершил перекачку: алгоритм снят.
    assert_eq!(*added.borrow(), [1]);
    assert_eq!(*removed.borrow(), [1]);
}

#[test]
fn pipe_to_finish_removes_signal_algorithm() {
    let (mut hook, added, removed) = FakeSignals::new(false);
    hook.fire = false;
    // После загрузки: окно ставит настоящую связь `untra-dom`.
    let mut p = load();
    set_abort_signals(Rc::new(hook));
    assert_eq!(
        settle(
            &mut p,
            &format!(
                "{SINK} const signal = new AbortController().signal;
                 source(['a'], 'close').pipeTo(sink('w'), {{ signal }}).then(() => out.push('done'))"
            )
        ),
        r#"[["w","write","a"],["w","close"],"done"]"#
    );
    assert_eq!(*added.borrow(), [1]);
    assert_eq!(*removed.borrow(), [1]);
}

#[test]
fn byte_stream_default_and_byob_readers() {
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "const rs = new ReadableStream({ type: 'bytes',
                 start(c) { out.push(c.constructor.name); c.enqueue(new Uint8Array([1, 2, 3])); c.close(); } });
             const r = rs.getReader();
             r.read().then(v => { out.push([v.value.constructor.name, Array.from(v.value), v.done]); return r.read(); })
                 .then(v => out.push([v.value === undefined, v.done]))"
        ),
        r#"["ReadableByteStreamController",["Uint8Array",[1,2,3],false],[true,true]]"#
    );
    // Чтение в свой буфер: выравнивание по элементу, остаток остаётся в очереди.
    assert_eq!(
        settle(
            &mut p,
            "const rs2 = new ReadableStream({ type: 'bytes', start(c) { c.enqueue(new Uint8Array([1, 2, 3, 4, 5])); } });
             const r2 = rs2.getReader({ mode: 'byob' }); out.push(r2.constructor.name);
             r2.read(new Uint16Array(2)).then(v => {
                 out.push([v.value.constructor.name,
                     Array.from(new Uint8Array(v.value.buffer, v.value.byteOffset, v.value.byteLength)), v.done]);
                 return r2.read(new Uint8Array(4)); })
                 .then(v => out.push([Array.from(v.value), v.value.buffer.byteLength, v.done]))"
        ),
        r#"["ReadableStreamBYOBReader",["Uint16Array",[1,2,3,4],false],[[5],4,false]]"#
    );
}

#[test]
fn byte_stream_byob_request() {
    let mut p = load();
    // Ответ источника через byobRequest; буфер читателя передан (отсоединён).
    assert_eq!(
        settle(
            &mut p,
            "const rs = new ReadableStream({ type: 'bytes', pull(c) { const req = c.byobRequest;
                 out.push([req.constructor.name, req.view.constructor.name, req.view.byteLength, req === c.byobRequest]);
                 req.view[0] = 7; req.view[1] = 8; req.respond(2); out.push([c.byobRequest, req.view]); } });
             const r = rs.getReader({ mode: 'byob' }); const buf = new Uint8Array(4);
             r.read(buf).then(v => out.push([Array.from(v.value), buf.byteLength, v.done]))"
        ),
        r#"[["ReadableStreamBYOBRequest","Uint8Array",4,true],[null,null],[[7,8],0,false]]"#
    );
    // autoAllocateChunkSize: обычный читатель получает byobRequest.
    assert_eq!(
        settle(
            &mut p,
            "const rs2 = new ReadableStream({ type: 'bytes', autoAllocateChunkSize: 8, pull(c) {
                 const v = c.byobRequest.view; out.push(v.byteLength); v[0] = 9; c.byobRequest.respond(1); } });
             rs2.getReader().read().then(v => out.push([Array.from(v.value), v.value.buffer.byteLength, v.done]))"
        ),
        r#"[8,[[9],8,false]]"#
    );
    // respondWithNewView и закрытие с ожидающим чтением.
    assert_eq!(
        settle(
            &mut p,
            "let n = 0; const rs3 = new ReadableStream({ type: 'bytes', pull(c) { const view = c.byobRequest.view;
                 if (n++ === 0) { view[0] = 5; c.byobRequest.respondWithNewView(view.subarray(0, 1)); }
                 else { c.close(); c.byobRequest.respond(0); } } });
             const r3 = rs3.getReader({ mode: 'byob' });
             r3.read(new Uint8Array(2)).then(v => { out.push([Array.from(v.value), v.done]); return r3.read(new Uint8Array(2)); })
                 .then(v => out.push([v.value.constructor.name, v.value.byteLength, v.value.buffer.byteLength, v.done]))"
        ),
        r#"[[[5],false],["Uint8Array",0,2,true]]"#
    );
}

#[test]
fn byte_stream_errors() {
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "const t = f => { try { f(); out.push('нет'); } catch (e) { out.push([e.name, e.message]); } };
             t(() => new ReadableStream({ type: 'bytes', autoAllocateChunkSize: 0 }));
             t(() => new ReadableStream().getReader({ mode: 'byob' }));
             t(() => new ReadableStream({ type: 'bytes', start(c) { c.enqueue(new Uint8Array(0)); } }));
             const r = new ReadableStream({ type: 'bytes' }).getReader({ mode: 'byob' });
             r.read(new Uint8Array(0)).catch(e => out.push([e.name, e.message]));
             r.read(new Uint8Array(1), { min: 2 }).catch(e => out.push([e.name, e.message]));
             r.read(new Uint8Array(1)).catch(e => out.push([e.name, e.message]));
             r.releaseLock()"
        ),
        concat!(
            r#"[["TypeError","Failed to construct 'ReadableStream': autoAllocateChunkSize cannot be 0"],"#,
            r#"["TypeError","Failed to execute 'getReader' on 'ReadableStream': Cannot use a BYOB reader with a non-byte stream"],"#,
            r#"["TypeError","Failed to execute 'enqueue' on 'ReadableByteStreamController': chunk is empty"],"#,
            r#"["TypeError","Failed to execute 'read' on 'ReadableStreamBYOBReader': This readable stream reader cannot be used to read as the view has byte length equal to 0"],"#,
            r#"["RangeError","Failed to execute 'read' on 'ReadableStreamBYOBReader': min cannot be larger than view's length"],"#,
            r#"["TypeError","Releasing BYOB reader"]]"#
        )
    );
}

#[test]
fn closed_and_ready_promises() {
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "(async () => {
               const r = new ReadableStream({ start(c) { c.close(); } }).getReader();
               out.push(r.closed === r.closed, r.closed instanceof Promise, await r.closed);
               const r2 = new ReadableStream({ start(c) { c.error('boom'); } }).getReader();
               out.push(await r2.closed.catch(e => e));
               const r3 = new ReadableStream().getReader(); const c3 = r3.closed; r3.releaseLock();
               out.push(await c3.catch(e => e.name), r3.closed === c3);
               const w = new WritableStream().getWriter();
               out.push(w.ready === w.ready, w.closed === w.closed, await w.ready);
               w.close(); out.push(await w.closed);
               const b = new ReadableStream({ type: 'bytes', start(c) { c.close(); } })
                   .getReader({ mode: 'byob' });
               out.push(b.closed === b.closed, await b.closed);
               const t = new TransformStream();
               out.push(t.readable === t.readable, t.readable instanceof ReadableStream,
                        t.writable === t.writable, t.writable instanceof WritableStream);
               new WritableStream({ start(c) { out.push('signal' in c, c.signal instanceof AbortSignal); } });
             })()"
        ),
        r#"[true,true,null,"boom","TypeError",true,true,true,null,null,true,null,true,true,true,true,true,true]"#
    );
}

#[test]
fn tee_default_stream() {
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "(async () => {
               const rs = new ReadableStream({ start(c) { c.enqueue({ a: 1 }); c.enqueue(2); c.close(); } });
               const [a, b] = rs.tee();
               out.push(rs.locked, a instanceof ReadableStream, a !== b);
               const ra = a.getReader(), rb = b.getReader();
               const x = await ra.read(), y = await rb.read();
               out.push(x.value === y.value, (await ra.read()).value, (await rb.read()).value,
                        (await ra.read()).done, (await rb.read()).done);
               const [c, d] = new ReadableStream({ cancel(r) { out.push(['cancel', r]); return 7; } }).tee();
               const p1 = c.cancel('x'), p2 = d.cancel('y');
               out.push(await p1, await p2);
               const [e, f] = new ReadableStream({ start(c) { c.error('bad'); } }).tee();
               out.push(await e.getReader().read().catch(v => v), await f.getReader().closed.catch(v => v));
             })()"
        ),
        r#"[true,true,true,true,2,2,true,true,["cancel",["x","y"]],null,null,"bad","bad"]"#
    );
}

#[test]
fn tee_byte_stream() {
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "(async () => {
               let ctl;
               const rs = new ReadableStream({ type: 'bytes',
                   start(c) { ctl = c; c.enqueue(new Uint8Array([1, 2, 3])); } });
               const [a, b] = rs.tee();
               const ra = a.getReader({ mode: 'byob' }), rb = b.getReader();
               const x = await ra.read(new Uint8Array(8)), y = await rb.read();
               out.push([...x.value], [...y.value], x.value.buffer !== y.value.buffer,
                        y.value.constructor.name);
               ctl.enqueue(new Uint8Array([4]));
               const z = await rb.read(), w = await ra.read(new Uint8Array(2));
               out.push([...z.value], [...w.value]);
               ctl.close();
               const u = await ra.read(new Uint8Array(2)), v = await rb.read();
               out.push(u.done, u.value.byteLength, v.done);
               const [c, d] = new ReadableStream({ type: 'bytes',
                   cancel(r) { out.push(['cancel', r]); } }).tee();
               await Promise.all([c.cancel(1), d.cancel(2)]);
               const [e, f] = new ReadableStream({ type: 'bytes', start(c) { c.error('bad'); } }).tee();
               out.push(e.getReader({ mode: 'byob' }) instanceof ReadableStreamBYOBReader,
                        await f.getReader().read().catch(v => v));
             })()"
        ),
        r#"[[1,2,3],[1,2,3],true,"Uint8Array",[4],[4],true,0,true,["cancel",[1,2]],true,"bad"]"#
    );
}
