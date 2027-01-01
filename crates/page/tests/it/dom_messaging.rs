#![forbid(unsafe_code)]
//! Каналы сообщений (HTML §9.4–9.5): `MessageChannel`, `MessagePort`, `MessageEvent`,
//! перенос в `structuredClone` — `ArrayBuffer`, портов и потоков (перекачка потока
//! идёт сообщениями сцеплённых портов).

use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

const VIRTUAL: LoadOptions = LoadOptions {
    virtual_time: true,
    ..LoadOptions::DEFAULT
};

fn page() -> Page {
    Page::load_with(b"<!DOCTYPE html><body>", VIRTUAL).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn idle(p: &mut Page) {
    assert_eq!(p.run_until_idle(RunLimits::default()), RunOutcome::Idle);
}

#[test]
fn channel_and_ports() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "const c = new MessageChannel();\
             [c.port1 instanceof MessagePort, c.port1 === c.port1, c.port1 !== c.port2,\
              c.port1 instanceof EventTarget, typeof c.port1.onmessage, c.port1.onmessage,\
              Object.prototype.toString.call(c)].join()"
        ),
        "true,true,true,true,object,,[object MessageChannel]"
    );
    assert_eq!(
        ev(&mut p, "try { new MessagePort() } catch (e) { e.name + ': ' + e.message }"),
        "TypeError: Failed to construct 'MessagePort': Illegal constructor"
    );
    // `close` и `start` повторно — без исключений.
    assert_eq!(
        ev(&mut p, "const d = new MessageChannel(); d.port1.start(); d.port1.start(); d.port1.close(); d.port1.close(); 'ok'"),
        "ok"
    );
}

#[test]
fn message_event() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "const c = new MessageChannel();\
             const e = new MessageEvent('message', { data: { a: 1 }, origin: 'https://x', lastEventId: '7', source: c.port1, ports: [c.port2] });\
             [e.data.a, e.origin, e.lastEventId, e.source === c.port1, e.ports.length, e.ports[0] === c.port2,\
              Object.isFrozen(e.ports), e.bubbles, e.isTrusted].join()"
        ),
        "1,https://x,7,true,1,true,true,false,false"
    );
    assert_eq!(
        ev(&mut p, "const f = new MessageEvent('m'); [f.data, f.origin, f.lastEventId, f.source, f.ports.length].join('|')"),
        "||||0"
    );
    assert_eq!(ev(&mut p, "new MessageEvent('m').data === null"), "true");
    // `undefined` словаря — нет данных; у `initMessageEvent` `undefined` — значение
    // по умолчанию аргумента (`optional any data = null`, WebIDL), иное — как есть.
    assert_eq!(
        ev(
            &mut p,
            "const u = new MessageEvent('m', { data: undefined }); const v = new MessageEvent('m', { data: 0 });\
             v.initMessageEvent('m', false, false, undefined); const w = v.data; v.initMessageEvent('m', false, false, 'x');\
             [u.data === null, w === null, v.data].join()"
        ),
        "true,true,x"
    );
    assert_eq!(ev(&mut p, "new MessageEvent('m', { source: window }).source === window"), "true");
    assert_eq!(
        ev(&mut p, "try { new MessageEvent('m', { source: document }) } catch (e) { e.name + ': ' + e.message }"),
        "TypeError: Failed to construct 'MessageEvent': The optional 'source' property is neither a Window nor MessagePort."
    );
    assert_eq!(
        ev(
            &mut p,
            "const g = document.createEvent('MessageEvent');\
             g.initMessageEvent('x', true, false, 5, 'o', 'id', window);\
             [g instanceof MessageEvent, g.type, g.bubbles, g.data, g.origin, g.lastEventId, g.source === window, g.ports.length].join()"
        ),
        "true,x,true,5,o,id,true,0"
    );
}

/// `[CachedAttribute]` `data` и `ports` (Blink `IsDataDirty`/`isPortsDirty`): между чтениями —
/// те же значения, после `initMessageEvent` — новые.
#[test]
fn message_event_data_and_ports_cached_until_init() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "const c = new MessageChannel(); const o = { a: 1 };\
             const e = new MessageEvent('m', { data: o, ports: [c.port1] });\
             const p1 = e.ports, d1 = e.data; const same = p1 === e.ports && d1 === e.data && d1 === o;\
             e.initMessageEvent('m', false, false, { b: 2 }, '', '', null, [c.port2]);\
             const p2 = e.ports, d2 = e.data;\
             [same, p2 !== p1, p2.length, p2[0] === c.port2, p2 === e.ports, d2.b, d2 === e.data, Object.isFrozen(p2)].join()"
        ),
        "true,true,1,true,true,2,true,true"
    );
    // Во время рассылки `initMessageEvent` ничего не меняет: значения те же.
    assert_eq!(
        ev(
            &mut p,
            "const f = new MessageEvent('m', { data: 1 }); let r;\
             addEventListener('m', ev => { const p = ev.ports; ev.initMessageEvent('m', false, false, 2); r = [ev.data, ev.ports === p].join(); });\
             dispatchEvent(f); r"
        ),
        "1,true"
    );
}

#[test]
fn transfer_array_buffer() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "const b = new Uint8Array([1, 2, 3]).buffer;\
             const c = structuredClone({ b }, { transfer: [b] });\
             [b.byteLength, b.detached, c.b.byteLength, new Uint8Array(c.b).join('-')].join()"
        ),
        "0,true,3,1-2-3"
    );
    assert_eq!(
        ev(&mut p, "const d = new ArrayBuffer(1); try { structuredClone(d, { transfer: [d, d] }) } catch (e) { e.name + ': ' + e.message }"),
        "DataCloneError: Failed to execute 'structuredClone' on 'Window': ArrayBuffer at index 1 is a duplicate of an earlier ArrayBuffer."
    );
}

#[test]
fn transfer_port() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "const c = new MessageChannel();\
             const q = structuredClone(c.port1, { transfer: [c.port1] });\
             [q instanceof MessagePort, q !== c.port1].join()"
        ),
        "true,true"
    );
    // Перенесённый порт — «neutered».
    assert_eq!(
        ev(&mut p, "try { structuredClone(c.port1, { transfer: [c.port1] }) } catch (e) { e.name + ': ' + e.message }"),
        "DataCloneError: Failed to execute 'structuredClone' on 'Window': Port at index 0 is already neutered."
    );
    assert_eq!(
        ev(&mut p, "try { structuredClone(1, { transfer: [c.port2, c.port2] }) } catch (e) { e.name + ': ' + e.message }"),
        "DataCloneError: Failed to execute 'structuredClone' on 'Window': Message port at index 1 is a duplicate of an earlier port."
    );
    assert_eq!(
        ev(&mut p, "try { structuredClone(c.port2) } catch (e) { e.name + ': ' + e.message }"),
        "DataCloneError: Failed to execute 'structuredClone' on 'Window': A MessagePort could not be cloned because it was not transferred."
    );
    // Закрытый порт переносим (не «neutered»).
    assert_eq!(
        ev(&mut p, "c.port2.close(); structuredClone(c.port2, { transfer: [c.port2] }) instanceof MessagePort"),
        "true"
    );
}

/// Перенесённый `ReadableStream`: исходный заперт, куски и закрытие приходят
/// сообщениями порта по порядку.
#[test]
fn transfer_readable_stream() {
    let mut p = page();
    ev(
        &mut p,
        "globalThis.rs = new ReadableStream({ start(c) { c.enqueue('a'); c.enqueue({ n: 2 }); c.enqueue('c'); c.close(); } });\
         globalThis.r2 = structuredClone(rs, { transfer: [rs] });\
         globalThis.got = [];\
         (async () => { const r = r2.getReader(); for (;;) { const { value, done } = await r.read(); if (done) break; got.push(typeof value === 'object' ? value.n : value); } got.push('done'); })();\
         0",
    );
    assert_eq!(ev(&mut p, "[rs.locked, r2 instanceof ReadableStream, r2 !== rs].join()"), "true,true,true");
    assert_eq!(
        ev(&mut p, "try { structuredClone(rs, { transfer: [rs] }) } catch (e) { e.name + ': ' + e.message }"),
        "DataCloneError: Failed to execute 'structuredClone' on 'Window': A ReadableStream could not be cloned because it was locked"
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "got.join()"), "a,2,c,done");
}

/// Перенесённый `WritableStream`: записи доходят до исходного приёмника.
#[test]
fn transfer_writable_stream() {
    let mut p = page();
    ev(
        &mut p,
        "globalThis.sink = [];\
         const ws = new WritableStream({ write(x) { sink.push(x) }, close() { sink.push('closed') } });\
         const w2 = structuredClone(ws, { transfer: [ws] });\
         const w = w2.getWriter(); w.write(1); w.write(2); w.close(); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "sink.join()"), "1,2,closed");
}

/// `postMessage` туда и обратно: событие доверенное, не всплывает, `origin` и
/// `lastEventId` пусты, `source` — `null`; `undefined` остаётся `undefined`.
#[test]
fn post_message_round_trip() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "globalThis.c = new MessageChannel(); globalThis.log = [];\
             c.port2.onmessage = e => {\
               log.push([JSON.stringify(e.data), e.isTrusted, e.bubbles, e.target === c.port2, e.origin, e.lastEventId,\
                         String(e.source), e.ports.length, Object.isFrozen(e.ports), e instanceof MessageEvent].join('/'));\
               c.port2.postMessage(e.data.n + 1);\
             };\
             c.port1.onmessage = e => log.push('1:' + e.data);\
             c.port1.postMessage({ n: 1 });\
             [MessagePort.prototype.postMessage.length, log.length].join()"
        ),
        "1,0"
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join('|')"), "{\"n\":1}/true/false/true///null/0/true/true|1:2");
    ev(&mut p, "c.port1.onmessage = e => log.push(e.data === undefined); log.length = 0; c.port2.postMessage(undefined); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "true");
    assert_eq!(
        ev(&mut p, "try { c.port1.postMessage() } catch (e) { e.name + ': ' + e.message }"),
        "TypeError: Failed to execute 'postMessage' on 'MessagePort': 1 argument required, but only 0 present."
    );
    assert_eq!(
        ev(&mut p, "try { c.port1.postMessage(() => 1) } catch (e) { e.name + ': ' + e.message }"),
        "DataCloneError: Failed to execute 'postMessage' on 'MessagePort': () => 1 could not be cloned."
    );
}

/// Сообщения приходят по порядку отправки; до `start()` копятся в очереди
/// (`addEventListener` порт не включает, сеттер `onmessageerror` — включает).
#[test]
fn order_and_queue_before_start() {
    let mut p = page();
    ev(
        &mut p,
        "globalThis.c = new MessageChannel(); globalThis.log = [];\
         c.port2.addEventListener('message', e => log.push(e.data));\
         for (let i = 0; i < 5; i++) c.port1.postMessage(i); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.length"), "0");
    ev(&mut p, "c.port1.postMessage(5); c.port2.start(); c.port1.postMessage(6); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "0,1,2,3,4,5,6");
    // Встречные сообщения независимы, каждое — в своём порядке.
    ev(
        &mut p,
        "globalThis.d = new MessageChannel(); globalThis.seen = [];\
         d.port1.addEventListener('message', e => seen.push('1:' + e.data));\
         d.port2.addEventListener('message', e => seen.push('2:' + e.data));\
         d.port1.onmessageerror = null; d.port2.onmessageerror = () => seen.push('error');\
         d.port1.postMessage('a'); d.port2.postMessage('x'); d.port1.postMessage('b'); d.port2.postMessage('y'); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "seen.filter(s => s[0] === '1').join() + '|' + seen.filter(s => s[0] === '2').join()"), "1:x,1:y|2:a,2:b");
}

/// Список переноса — последовательностью и словарём: `ArrayBuffer` отсоединён,
/// у получателя — то же содержимое; неподходящий второй аргумент — `TypeError`.
#[test]
fn post_message_transfer_forms() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "globalThis.c = new MessageChannel(); globalThis.got = [];\
             c.port2.onmessage = e => got.push(new Uint8Array(e.data.b).join('-'));\
             const a = new Uint8Array([1, 2]).buffer, b = new Uint8Array([3, 4, 5]).buffer;\
             c.port1.postMessage({ b: a }, [a]);\
             c.port1.postMessage({ b }, { transfer: [b] });\
             c.port1.postMessage({ b: new ArrayBuffer(1) }, new Set());\
             c.port1.postMessage({ b: new ArrayBuffer(1) }, {});\
             [a.byteLength, a.detached, b.byteLength, b.detached].join()"
        ),
        "0,true,0,true"
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "got.join('|')"), "1-2|3-4-5|0|0");
    assert_eq!(
        ev(&mut p, "try { c.port1.postMessage(1, 5) } catch (e) { e.name + ': ' + e.message }"),
        "TypeError: Failed to execute 'postMessage' on 'MessagePort': Overload resolution failed."
    );
    assert_eq!(
        ev(&mut p, "const d = new ArrayBuffer(1); try { c.port1.postMessage(d, { transfer: [d, d] }) } catch (e) { e.name + ': ' + e.message }"),
        "DataCloneError: Failed to execute 'postMessage' on 'MessagePort': ArrayBuffer at index 1 is a duplicate of an earlier ArrayBuffer."
    );
}

/// Порт в сообщении (обе формы переноса): у получателя — новый порт в `data` и
/// `ports`, сцеплённый с парой исходного.
#[test]
fn post_message_carries_port() {
    let mut p = page();
    ev(
        &mut p,
        "globalThis.c = new MessageChannel(); globalThis.log = [];\
         globalThis.d = new MessageChannel(); globalThis.f = new MessageChannel();\
         d.port2.onmessage = e => log.push('d2:' + e.data);\
         f.port2.onmessage = e => log.push('f2:' + e.data);\
         c.port2.onmessage = e => {\
           const q = e.ports[0];\
           log.push([e.ports.length, q === e.data.p, q instanceof MessagePort, q !== d.port1, q !== f.port1].join());\
           q.onmessage = m => log.push('q:' + m.data);\
           q.postMessage('from q');\
         };\
         d.port1.postMessage('before');\
         c.port1.postMessage({ p: d.port1 }, [d.port1]);\
         c.port1.postMessage({ p: f.port1 }, { transfer: [f.port1] });\
         d.port2.postMessage('to q'); 0",
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join('|')"),
        "d2:before|1,true,true,true,true|1,true,true,true,true|q:to q|d2:from q|f2:from q"
    );
    // Перенесённый порт — «neutered»: `postMessage` ничего не делает.
    assert_eq!(
        ev(&mut p, "const b = new ArrayBuffer(1); d.port1.postMessage(b, [b]); b.byteLength"),
        "1"
    );
}

/// Исходный порт в списке переноса — `DataCloneError` после записи значения
/// (`ArrayBuffer` уже отсоединены, порты не отвязаны); без переноса — не клонируется.
/// Сцеплённый порт переносится в свой же канал.
#[test]
fn source_port_in_message() {
    let mut p = page();
    ev(&mut p, "globalThis.c = new MessageChannel(); globalThis.d = new MessageChannel(); 0");
    assert_eq!(
        ev(&mut p, "try { c.port1.postMessage(c.port1, [c.port1]) } catch (e) { e.name + ': ' + e.message }"),
        "DataCloneError: Failed to execute 'postMessage' on 'MessagePort': Port at index 0 contains the source port."
    );
    assert_eq!(
        ev(
            &mut p,
            "const b = new ArrayBuffer(2);\
             let r; try { c.port1.postMessage(0, { transfer: [b, d.port1, c.port1] }) } catch (e) { r = e.name + ': ' + e.message }\
             [r, b.byteLength, structuredClone(d.port1, { transfer: [d.port1] }) instanceof MessagePort].join()"
        ),
        "DataCloneError: Failed to execute 'postMessage' on 'MessagePort': Port at index 1 contains the source port.,0,true"
    );
    assert_eq!(
        ev(&mut p, "try { c.port1.postMessage({ p: c.port1 }) } catch (e) { e.name + ': ' + e.message }"),
        "DataCloneError: Failed to execute 'postMessage' on 'MessagePort': A MessagePort could not be cloned because it was not transferred."
    );
    assert_eq!(
        ev(
            &mut p,
            "c.port1.postMessage(c.port2, [c.port2]);\
             try { structuredClone(c.port2, { transfer: [c.port2] }) } catch (e) { e.name + ': ' + e.message }"
        ),
        "DataCloneError: Failed to execute 'structuredClone' on 'Window': Port at index 0 is already neutered."
    );
    idle(&mut p);
}

/// `close()` доходит до пары после посланных сообщений: пара закрывается
/// (Blink `OnConnectionError`), её `postMessage` больше ничего не делает.
#[test]
fn close_reaches_peer() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "globalThis.c = new MessageChannel(); globalThis.log = [];\
             c.port2.onmessage = e => log.push(e.data);\
             c.port1.onmessage = e => log.push('back');\
             c.port1.postMessage('a'); c.port1.postMessage('b'); c.port1.close(); c.port1.postMessage('c');\
             const b = new ArrayBuffer(1); c.port2.postMessage(b, [b]); b.byteLength"
        ),
        "0"
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "a,b");
    assert_eq!(ev(&mut p, "const b2 = new ArrayBuffer(1); c.port2.postMessage(b2, [b2]); b2.byteLength"), "1");
    // Закрытый порт: `postMessage` ничего не делает и списка переноса не проверяет.
    assert_eq!(ev(&mut p, "const b3 = new ArrayBuffer(1); c.port1.postMessage(b3, [b3, b3]); b3.byteLength"), "1");
}

/// Сообщение уничтожено без доставки (порт-получатель закрыт до `start()`):
/// перенесённый в нём порт рвёт сцепление, его пара закрывается после уже
/// посланных ей сообщений.
#[test]
fn dropped_message_disconnects_ports() {
    let mut p = page();
    ev(
        &mut p,
        "globalThis.c = new MessageChannel(); globalThis.d = new MessageChannel(); globalThis.log = [];\
         d.port2.onmessage = e => log.push(e.data);\
         d.port1.postMessage('x');\
         c.port1.postMessage(0, [d.port1]);\
         c.port2.close(); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "x");
    assert_eq!(ev(&mut p, "const b = new ArrayBuffer(1); d.port2.postMessage(b, [b]); b.byteLength"), "1");
}

/// Перенос `TransformStream` — через `structuredClone` и сообщением порта:
/// обе стороны исходного заперты, записи проходят преобразование.
#[test]
fn transfer_transform_stream() {
    let mut p = page();
    ev(
        &mut p,
        "globalThis.got = [];\
         globalThis.drain = async (t, tag) => {\
           const w = t.writable.getWriter(); w.write(1); w.write(2); w.close();\
           const r = t.readable.getReader();\
           for (;;) { const { value, done } = await r.read(); if (done) break; got.push(tag + value); }\
           got.push(tag + 'done');\
         };\
         const t = new TransformStream({ transform(x, c) { c.enqueue(x * 10) } });\
         const t2 = structuredClone(t, { transfer: [t] });\
         got.push([t.readable.locked, t.writable.locked, t2 instanceof TransformStream, t2 !== t].join());\
         drain(t2, 's');\
         const u = new TransformStream({ transform(x, c) { c.enqueue(x + 100) } });\
         globalThis.c = new MessageChannel();\
         c.port2.onmessage = e => drain(e.data, 'p');\
         c.port1.postMessage(u, [u]);\
         got.push([u.readable.locked, u.writable.locked].join()); 0",
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "got.filter(g => g[0] !== 'p').join('|') + '#' + got.filter(g => g[0] === 'p').join('|')"),
        "true,true,true,true|true,true|s10|s20|sdone#p101|p102|pdone"
    );
}

/// Сообщение в пару, которая уже закрылась (разрыв ещё не дошёл до отправителя),
/// или из порта, закрытого либо перенесённого геттером при записи: сообщение
/// уничтожено, пары перенесённых в нём портов закрываются после уже посланного.
#[test]
fn message_to_closed_peer_disconnects_ports() {
    let mut p = page();
    ev(
        &mut p,
        "globalThis.log = []; globalThis.pairs = [];\
         const send = (c, data) => {\
           const d = new MessageChannel(); pairs.push(d);\
           const k = pairs.length;\
           d.port2.onmessage = e => log.push(k + ':' + e.data);\
           d.port1.postMessage('x');\
           c.port1.postMessage(data(c), [d.port1]);\
         };\
         const a = new MessageChannel(); a.port2.close();\
         send(a, () => 0);\
         send(new MessageChannel(), c => ({ get v() { c.port1.close(); return 1 } }));\
         send(new MessageChannel(), c => ({ get v() { structuredClone(c.port1, { transfer: [c.port1] }); return 1 } }));\
         0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "1:x,2:x,3:x");
    assert_eq!(
        ev(
            &mut p,
            "pairs.map(d => { const b = new ArrayBuffer(1); d.port2.postMessage(b, [b]); return b.byteLength }).join()"
        ),
        "1,1,1"
    );
}

/// Отказ проверки портов после переноса потока (Blink: потоки — при записи
/// значения): поток уже заперт (повторный перенос из списка без значения — Blink
/// `TransferReadableStream`: `TypeError`), `ArrayBuffer` отсоединён, порт не отвязан;
/// канал перекачки рвётся вместе с сообщением (закрытие его порта странице не видно).
#[test]
fn port_check_fails_after_stream_transfer() {
    let mut p = page();
    assert_eq!(
        ev(
            &mut p,
            "const c = new MessageChannel(); const n = new MessageChannel();\
             structuredClone(0, { transfer: [n.port1] });\
             const rs = new ReadableStream({ pull(k) { k.enqueue(1) } }); const b = new ArrayBuffer(1);\
             let r; try { c.port1.postMessage(0, [b, rs, n.port1]) } catch (e) { r = e.name + ': ' + e.message }\
             let s; try { c.port1.postMessage(0, [rs]) } catch (e) { s = e.name + ': ' + e.message }\
             [r, rs.locked, b.byteLength, s].join('|')"
        ),
        "DataCloneError: Failed to execute 'postMessage' on 'MessagePort': Port at index 0 is already neutered.|true|0|\
         TypeError: Failed to execute 'postMessage' on 'MessagePort': Cannot transfer a locked stream"
    );
    idle(&mut p);
}
