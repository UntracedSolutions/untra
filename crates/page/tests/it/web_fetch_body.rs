//! Тело Fetch как `ReadableStream`: `Response.body`/`Request.body`, `bodyUsed`/`locked`, `clone()` через `tee`,
//! `ReadableStream` в теле конструкторов (`duplex: 'half'`), чтение такого тела миксином Body, `textStream()`.
//! Ожидания — по Fetch Standard и Blink 157 (`body.cc`, `request.cc`, `response.cc`).
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn outcome(expr: &str) -> String {
    let opts = LoadOptions { virtual_time: true, url: Some(Url::parse("http://127.0.0.1:1/").expect("URL")), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    idle(&mut p);
    let src = format!(
        "globalThis.__r = undefined; (async () => {{ try {{ globalThis.__r = String(await (async () => {{ {expr} }})()); }} catch (e) {{ globalThis.__r = e.name + ': ' + e.message; }} }})(); 0"
    );
    p.evaluate(&src).unwrap_or_else(|e| format!("ошибка: {e}"));
    idle(&mut p);
    p.evaluate("globalThis.__r").unwrap_or_else(|e| format!("ошибка: {e}"))
}

const CASES: &[(&str, &str)] = &[
    // body: геттер, SameObject, null для отсутствующего тела.
    ("const r = new Response('abc'); return [r.body instanceof ReadableStream, r.body === r.body, r.body.locked, r.bodyUsed]", "true,true,false,false"),
    ("return [new Response().body, new Response(null).body, new Response('').body instanceof ReadableStream]", ",,true"),
    ("const q = new Request('http://a/', {method: 'POST', body: 'x'}); return [q.body instanceof ReadableStream, new Request('http://a/').body]", "true,"),
    // чтение через поток, disturbed/locked.
    ("const r = new Response('abc'); const rd = r.body.getReader(); const a = await rd.read(); const b = await rd.read(); return [a.value.join(), a.done, b.done, r.bodyUsed]", "97,98,99,false,true,true"),
    ("const r = new Response('abc'); const rd = r.body.getReader(); return [r.bodyUsed, await r.text().catch(e => e.name + ': ' + e.message)]", "false,TypeError: Failed to execute 'text' on 'Response': body stream is locked"),
    ("const r = new Response('abc'); await r.text(); return [r.bodyUsed, r.body.locked, await r.text().catch(e => e.message)]", "true,true,Failed to execute 'text' on 'Response': body stream already read"),
    ("const r = new Response('abc'); const rd = r.body.getReader(); await rd.read(); rd.releaseLock(); return [r.bodyUsed, await r.text().catch(e => e.message)]", "true,Failed to execute 'text' on 'Response': body stream already read"),
    ("const r = new Response('abc'); await r.body.cancel(); return [r.bodyUsed, await r.text().catch(e => e.message)]", "true,Failed to execute 'text' on 'Response': body stream already read"),
    // clone: tee для потока, общие байты для байтового тела.
    ("const r = new Response('abc'); const c = r.clone(); return [await r.text(), await c.text()]", "abc,abc"),
    ("const r = new Response('abc'); r.body; const c = r.clone(); return [await c.text(), await r.text()]", "abc,abc"),
    ("const r = new Response(new ReadableStream({start(c) { c.enqueue(new Uint8Array([104, 105])); c.close(); }})); const c = r.clone(); return [await r.text(), await c.text(), r.body !== c.body]", "hi,hi,true"),
    ("const r = new Response('abc'); r.body.getReader(); return (() => { try { r.clone(); } catch (e) { return e.name + ': ' + e.message; } })()", "TypeError: Failed to execute 'clone' on 'Response': Response body is already used"),
    ("const r = new Request('http://a/', {method: 'POST', body: 'abc'}); const c = r.clone(); return [await r.text(), await c.text()]", "abc,abc"),
    ("const r = new Request('http://a/', {method: 'POST', body: new ReadableStream({start(c) { c.enqueue(new Uint8Array([104])); c.close(); }}), duplex: 'half'}); const c = r.clone(); return [await r.text(), await c.text()]", "h,h"),
    // ReadableStream в теле конструкторов.
    ("const s = new ReadableStream({start(c) { c.enqueue(new Uint8Array([104, 105])); c.close(); }}); const r = new Response(s); return [r.body === s, await r.text(), s.locked, r.bodyUsed]", "true,hi,true,true"),
    ("const s = new ReadableStream({start(c) { c.enqueue(new TextEncoder().encode('{\"a\":1}')); c.close(); }}); return JSON.stringify(await new Response(s).json())", "{\"a\":1}"),
    ("const s = new ReadableStream({start(c) { c.enqueue(new Uint8Array([1, 2])); c.enqueue(new Uint8Array([3])); c.close(); }}); return [...new Uint8Array(await new Response(s).arrayBuffer())]", "1,2,3"),
    ("const s = new ReadableStream({start(c) { c.enqueue('str'); c.close(); }}); return await new Response(s).text().catch(e => e.name)", "TypeError"),
    ("const s = new ReadableStream({start(c) { c.error(new RangeError('boom')); }}); return await new Response(s).text().catch(e => e.name + ': ' + e.message)", "TypeError: Failed to fetch"),
    ("const s = new ReadableStream(); s.getReader(); return new Response(s)", "TypeError: Failed to construct 'Response': Response body object should not be disturbed or locked"),
    ("const s = new ReadableStream(); await s.cancel(); return new Response(s)", "TypeError: Failed to construct 'Response': Response body object should not be disturbed or locked"),
    ("return new Response(new ReadableStream(), {status: 204})", "TypeError: Failed to construct 'Response': Response with null body status cannot have body"),
    ("const r = new Response(new ReadableStream()); return r.headers.get('content-type')", "null"),
    ("const s = new ReadableStream(); return new Request('http://a/', {method: 'POST', body: s})", "TypeError: Failed to construct 'Request': The `duplex` member must be specified for a request with a streaming body"),
    ("const s = new ReadableStream(); const r = new Request('http://a/', {method: 'POST', body: s, duplex: 'half'}); return [r.body === s, r.duplex, r.bodyUsed]", "true,half,false"),
    ("const s = new ReadableStream(); s.getReader(); return new Request('http://a/', {method: 'POST', body: s, duplex: 'half'})", "TypeError: Failed to construct 'Request': The provided ReadableStream is locked"),
    ("const s = new ReadableStream(); await s.cancel(); return new Request('http://a/', {method: 'POST', body: s, duplex: 'half'})", "TypeError: Failed to construct 'Request': The provided ReadableStream is disturbed"),
    ("return new Request('http://a/', {method: 'GET', body: new ReadableStream(), duplex: 'half'})", "TypeError: Failed to construct 'Request': Request with GET/HEAD method cannot have body."),
    ("const s = new ReadableStream({start(c) { c.enqueue(new Uint8Array([104])); c.close(); }}); const r = new Request('http://a/', {method: 'POST', body: s, duplex: 'half'}); const r2 = new Request(r); return [r.bodyUsed, await r2.text()]", "true,h"),
    ("const s = new ReadableStream({start(c) { c.enqueue('str'); c.close(); }}); return await new Response(s).text().catch(e => e.name + ': ' + e.message)", "TypeError: Failed to fetch"),
    ("const s = new ReadableStream(); const r = new Request('http://a/', {method: 'POST', body: s, duplex: 'half'}); const r2 = new Request(r); return [r.body !== r2.body, r.body.locked, r.bodyUsed, r2.body.locked]", "true,true,true,false"),
    ("return new Request('http://a/', {method: 'POST', body: new ReadableStream(), duplex: 'half', keepalive: true})", "TypeError: Failed to construct 'Request': Keepalive request cannot have a ReadableStream body."),
    ("return new Request('http://a/', {method: 'POST', body: new ReadableStream(), duplex: 'half', mode: 'no-cors'})", "TypeError: Failed to construct 'Request': If request is made from ReadableStream, mode should be\"same-origin\" or \"cors\""),
    ("const s = new ReadableStream({start(c) { c.enqueue(new Uint8Array([1])); c.close(); }}); const r = new Request('http://a/', {method: 'POST', body: s, duplex: 'half', mode: 'same-origin'}); const b = r.body; const c = r.clone(); return [r.body !== b, c.body !== r.body, r.mode]", "true,true,same-origin"),
    ("const r = new Response(new ReadableStream()); const b = r.body; const c = r.clone(); return [r.body !== b, c.body !== r.body]", "true,true"),
    // Request из Request с телом из байт.
    ("const r = new Request('http://a/', {method: 'POST', body: 'abc'}); const r2 = new Request(r); return [r.bodyUsed, r.body.locked, await r2.text()]", "true,true,abc"),
    // Отказ fetch до сети — ошибка сети: текст без имени метода (Blink `fetch_manager.cc:314`, `ResponseResolver`).
    // Потоковое тело (Chrome требует HTTP/2), квота keepalive 64 КиБ, хост, который сеть не запросит.
    ("return await fetch(new Request('http://127.0.0.1:1/', {method: 'POST', body: new ReadableStream(), duplex: 'half'})).catch(e => e.name + ': ' + e.message)", "TypeError: Failed to fetch"),
    ("return await fetch('http://127.0.0.1:1/', {method: 'POST', keepalive: true, body: 'a'.repeat(65537)})", "TypeError: Failed to fetch"),
    ("return await fetch('http://a b/')", "TypeError: Failed to fetch"),
];

/// `clone()`: ветви `tee`, клон куска второй ветви, новый `body` у тела из байт.
const CLONE_CASES: &[(&str, &str)] = &[
    // WPT `fetch/api/response/response-clone.any.js` («structureClone for teed ReadableStreams»): первая ветвь
    // получает исходный кусок, вторая — его клон того же типа, длины и смещения.
    ("const b = new ArrayBuffer(16); const out = []; for (const v of [new Int8Array(b, 1), new Int16Array(b, 2, 2), b, new Uint8Array(b), new Float32Array(b), new DataView(b, 2, 8)]) { const r = new Response(new ReadableStream({start(c) { c.enqueue(v); c.close(); }})); const k = r.clone(); const x = (await r.body.getReader().read()).value; const y = (await k.body.getReader().read()).value; out.push(x === v && y !== v && Object.getPrototypeOf(y) === Object.getPrototypeOf(v) && y.byteLength === v.byteLength && y.byteOffset === v.byteOffset); } return out", "true,true,true,true,true,true"),
    ("const v = {a: [1]}; const r = new Request('http://a/', {method: 'POST', duplex: 'half', body: new ReadableStream({start(c) { c.enqueue(v); c.close(); }})}); const k = r.clone(); const x = (await r.body.getReader().read()).value; const y = (await k.body.getReader().read()).value; return [x === v, y === v, y.a[0]]", "true,false,1"),
    // Streams «ReadableStream.tee()»: cloneForBranch2 = false — обе ветви получают один объект.
    ("const v = new Uint8Array(1); const [a, b] = new ReadableStream({start(c) { c.enqueue(v); c.close(); }}).tee(); return [(await a.getReader().read()).value === v, (await b.getReader().read()).value === v]", "true,true"),
    // Правка куска одной копией второй не видна (следствие клона, Fetch «clone a body»).
    ("const r = new Response(new ReadableStream({start(c) { c.enqueue(new Uint8Array([97, 98])); c.close(); }})); const k = r.clone(); (await r.body.getReader().read()).value[0] = 120; return await k.text()", "ab"),
    // Blink `tee_engine.cc` (`StructuredClone`, шаг «chunk steps» 3): кусок не клонируется — обе ветви с одной
    // ошибкой `DataCloneError`, источник отменён ею же; исключение геттера страницы ею заменено.
    ("let why; const r = new Response(new ReadableStream({start(c) { c.enqueue(() => 1); }, cancel(e) { why = e; }})); const k = r.clone(); const a = await r.body.getReader().read().catch(e => e); const b = await k.body.getReader().read().catch(e => e); return [a.name, a.message, a instanceof DOMException, a === b, a === why]", "DataCloneError,chunk could not be cloned.,true,true,true"),
    ("const r = new Response(new ReadableStream({start(c) { c.enqueue({get a() { throw new RangeError('x'); }}); }})); const k = r.clone(); return await k.body.getReader().read().catch(e => e.name)", "DataCloneError"),
    // Streams «ReadableStreamDefaultTee»: копии читаются в разном темпе, каждая — целиком и по порядку.
    ("let n = 0; const r = new Response(new ReadableStream({pull(c) { if (++n > 3) c.close(); else c.enqueue(new Uint8Array([96 + n])); }}, {highWaterMark: 0})); const k = r.clone(); const a = r.body.getReader(); const b = k.body.getReader(); const out = []; for (const rd of [a, a, b, a, b, b]) out.push((await rd.read()).value[0]); out.push((await a.read()).done, (await b.read()).done, n); return out", "97,98,97,99,98,99,true,true,4"),
    ("let n = 0; const r = new Response(new ReadableStream({pull(c) { if (++n > 3) c.close(); else c.enqueue(new Uint8Array([96 + n])); }})); const k = r.clone(); return [await k.text(), await r.text()]", "abc,abc"),
    // Там же, «cancel1Algorithm»: отменена одна копия — вторая читается до конца, источник не отменён.
    ("let why = 'нет'; const r = new Response(new ReadableStream({start(c) { c.enqueue(new Uint8Array([97])); c.close(); }, cancel(e) { why = e; }})); const k = r.clone(); r.body.cancel('x'); return [r.bodyUsed, k.bodyUsed, await k.text(), why]", "true,false,a,нет"),
    ("let why = 'нет'; const r = new Response(new ReadableStream({start(c) { c.enqueue(new Uint8Array([97])); c.close(); }, cancel(e) { why = e; }})); const k = r.clone(); k.body.cancel('x'); return [r.bodyUsed, k.bodyUsed, await r.text(), why]", "false,true,a,нет"),
    // Там же: отменены обе — источник отменён массивом причин, обещания обеих отмен исполнены.
    ("let why; const r = new Response(new ReadableStream({cancel(e) { why = e; }})); const k = r.clone(); const got = await Promise.all([r.body.cancel('a'), k.body.cancel('b')]); return [Array.isArray(why), why, got.length]", "true,a,b,2"),
    ("const r = new Response(new ReadableStream({cancel() { throw new RangeError('boom'); }})); const k = r.clone(); return await Promise.all([r.body.cancel(), k.body.cancel()].map(p => p.catch(e => e.name)))", "RangeError,RangeError"),
    // Там же («reader.[[closedPromise]] rejected»): ошибка источника доходит до обеих копий тем же значением.
    ("let c; const r = new Response(new ReadableStream({start(x) { c = x; x.enqueue(new Uint8Array([1])); }})); const k = r.clone(); const a = r.body.getReader(); const b = k.body.getReader(); const got = await Promise.all([a.read(), b.read()]); const e = new RangeError('boom'); c.error(e); return [got.map(g => g.value[0]), await a.read().catch(v => v === e), await b.read().catch(v => v === e)]", "1,1,true,true"),
    // Blink `response.cc` / `request.cc` `clone`: занятое или начатое тело — `TypeError`.
    ("const r = new Response(new ReadableStream({start(c) { c.enqueue(new Uint8Array([1])); }})); const rd = r.body.getReader(); await rd.read(); rd.releaseLock(); return r.clone()", "TypeError: Failed to execute 'clone' on 'Response': Response body is already used"),
    ("const r = new Request('http://a/', {method: 'POST', body: 'abc'}); const rd = r.body.getReader(); await rd.read(); rd.releaseLock(); return r.clone()", "TypeError: Failed to execute 'clone' on 'Request': Request body is already used"),
    // Blink `BodyStreamBuffer::Tee` → `ReleaseHandle` (`CloseAndLockAndDisturb`), `response.cc` / `request.cc` `clone`:
    // тело из байт — отданный раньше поток занят и закрыт, `body` — новый поток тех же байт.
    ("const r = new Response('abc'); const old = r.body; const k = r.clone(); return [r.body !== old, old.locked, r.body === r.body, r.body.locked, r.bodyUsed, k.body !== r.body, await r.text(), await k.text()]", "true,true,true,false,false,true,abc,abc"),
    ("const r = new Request('http://a/', {method: 'POST', body: 'abc'}); const old = r.body; const k = r.clone(); return [r.body !== old, old.locked, r.body.locked, r.bodyUsed, k.body !== r.body, await r.text(), await k.text()]", "true,true,false,false,true,abc,abc"),
];

/// `textStream()` у `Response`, `Request`, `Blob`; `all(s)` — все куски потока.
const TEXT_CASES: &[(&str, &str)] = &[
    // WPT `fetch/api/body/textstream.any.js`: поток строк, `bodyUsed` — сразу.
    ("const r = new Response('hello world'); const s = r.textStream(); const t = [s instanceof ReadableStream, r.bodyUsed, r.body.locked]; const c = await all(s); return [t, c.every(v => typeof v === 'string'), c.join('')]", "true,true,true,true,hello world"),
    ("const r = new Request('http://a/', {method: 'POST', body: 'hello world'}); const s = r.textStream(); return [s instanceof ReadableStream, r.bodyUsed, (await all(s)).join('')]", "true,true,hello world"),
    // Там же: занятое и прочитанное тело — синхронный `TypeError`; тексты — Blink `Body::RejectInvalidConsumption`.
    ("const r = new Response('a'); r.text(); return r.textStream()", "TypeError: Failed to execute 'textStream' on 'Response': body stream already read"),
    ("const r = new Request('http://a/', {method: 'POST', body: 'a'}); r.text(); return r.textStream()", "TypeError: Failed to execute 'textStream' on 'Request': body stream already read"),
    ("const r = new Response('a'); r.body.getReader(); return r.textStream()", "TypeError: Failed to execute 'textStream' on 'Response': body stream is locked"),
    ("const r = new Request('http://a/', {method: 'POST', body: 'a'}); r.body.getReader(); return r.textStream()", "TypeError: Failed to execute 'textStream' on 'Request': body stream is locked"),
    ("const r = new Response('a'); r.textStream(); return r.textStream()", "TypeError: Failed to execute 'textStream' on 'Response': body stream already read"),
    // Там же: без тела — каждый раз новый закрытый поток, тело не использовано; пустое тело — ни одного куска.
    ("const r = new Response(); const a = r.textStream(); const b = r.textStream(); return [a !== b, r.bodyUsed, (await all(a)).length, (await all(b)).length]", "true,false,0,0"),
    ("const r = new Request('http://a/'); const a = r.textStream(); const b = r.textStream(); return [a !== b, r.bodyUsed, (await all(a)).length, (await all(b)).length]", "true,false,0,0"),
    ("const r = new Response(''); const s = r.textStream(); return [r.bodyUsed, (await all(s)).length]", "true,0"),
    // Там же: кодировка из `Content-Type` не читается.
    ("const r = new Response(new Uint8Array([104, 0, 105, 0]), {headers: {'Content-Type': 'text/plain; charset=utf-16le'}}); return JSON.stringify((await all(r.textStream())).join(''))", "\"h\\u0000i\\u0000\""),
    // Encoding «TextDecoderStream» (decode and enqueue a chunk): символ, разрезанный границей частей, — в части, где
    // он завершён; часть без готовых символов куска не даёт; незавершённый хвост — U+FFFD; BOM срезан.
    ("const r = new Response(new ReadableStream({start(c) { for (const b of [[97, 0xF0, 0x9F], [0x98], [0x80, 98]]) c.enqueue(new Uint8Array(b)); c.close(); }})); return (await all(r.textStream())).join('|')", "a|\u{1F600}b"),
    ("const r = new Response(new ReadableStream({start(c) { c.enqueue(new Uint8Array([97, 0xE2, 0x82])); c.close(); }})); return (await all(r.textStream())).join('|')", "a|\u{FFFD}"),
    ("const r = new Response(new ReadableStream({start(c) { c.enqueue(new Uint8Array([0xEF])); c.enqueue(new Uint8Array([0xBB, 0xBF, 97])); c.close(); }})); return (await all(r.textStream())).join('|')", "a"),
    // Streams «ReadableStreamPipeTo»: ошибка источника доходит тем же значением, отмена — до источника с причиной.
    ("const e = new RangeError('boom'); const r = new Response(new ReadableStream({start(c) { c.error(e); }})); return await all(r.textStream()).catch(v => v === e)", "true"),
    ("let why; const r = new Response(new ReadableStream({cancel(e) { why = e; }})); await r.textStream().cancel('x'); await new Promise(f => setTimeout(f, 1)); return why", "x"),
    // Blink `text_decoder_transformer.cc`: кусок — `BufferSource`, иначе `TypeError`.
    ("const r = new Response(new ReadableStream({start(c) { c.enqueue('str'); c.close(); }})); return await all(r.textStream()).catch(e => e.name)", "TypeError"),
    // Blink `Body::textStream` зовёт `pipeThrough` из C++: подмены страницы не видны.
    ("ReadableStream.prototype.pipeThrough = () => { throw 1; }; globalThis.TransformStream = globalThis.TextDecoderStream = null; return [await all(new Response('a').textStream()), await all(new Blob(['b']).textStream())]", "a,b"),
    // `clone()` и `textStream()`: копии независимы, после `textStream()` копия невозможна (`response.cc` `clone`).
    ("const r = new Response('abc'); const k = r.clone(); return [(await all(r.textStream())).join(''), k.bodyUsed, (await all(k.textStream())).join('')]", "abc,false,abc"),
    ("const r = new Response('abc'); r.textStream(); return r.clone()", "TypeError: Failed to execute 'clone' on 'Response': Response body is already used"),
    // WPT `FileAPI/blob/Blob-textStream.any.js`: новый поток на каждый вызов, `type` не читается, пустой — без кусков.
    ("const b = new Blob(['hello ', 'world']); const s = b.textStream(); const t = b.textStream(); return [s instanceof ReadableStream, s !== t, (await all(s)).join(''), (await all(t)).join('')]", "true,true,hello world,hello world"),
    ("return (await all(new Blob([]).textStream())).length", "0"),
    ("return (await all(new Blob(['\u{E9}'], {type: 'text/plain; charset=iso-8859-1'}).textStream())).join('')", "\u{E9}"),
    // Blink `request.idl:70-71`, `request.cc` `isHistoryNavigation`/`isReloadNavigation`: запрос страницы — не навигация.
    ("const q = new Request('http://a/', {cache: 'reload'}); return [q.isReloadNavigation, q.isHistoryNavigation]", "false,false"),
];

/// Blink `body.cc` `Body::formData`: `Invalid MIME type` — только без тела или без границы (тело не
/// тронуто); прочие типы и отсутствие заголовка — `CreateLoaderAsFailure`, тело дочитывается. То же
/// ждёт WPT `fetch/api/response/response-consume.html` («from stream without correct … type»).
const FORM_CASES: &[(&str, &str)] = &[
    ("const r = new Response(new ReadableStream({start(c) { c.enqueue(new Uint8Array([97, 61, 98])); c.close(); }})); const e = await r.formData().catch(e => e.name + ': ' + e.message); return [e, r.bodyUsed]", "TypeError: Failed to fetch,true"),
    ("const r = new Response(new Uint8Array([97, 61, 98])); const e = await r.formData().catch(e => e.name + ': ' + e.message); return [e, r.bodyUsed]", "TypeError: Failed to fetch,true"),
    ("const r = new Response(new ReadableStream({start(c) { c.enqueue(new Uint8Array([97, 61, 98])); c.close(); }}), {headers: {'Content-Type': 'multipart/form-data'}}); const e = await r.formData().catch(e => e.name + ': ' + e.message); return [e, r.bodyUsed]", "TypeError: Invalid MIME type,false"),
    // Граница пустая или её нет — один путь: тело из байт тоже не тронуто.
    ("const r = new Response('--\\r\\nContent-Disposition: form-data; name=\"a\"\\r\\n\\r\\nb\\r\\n----', {headers: {'Content-Type': 'multipart/form-data; boundary=\"\"'}}); const e = await r.formData().catch(e => e.name + ': ' + e.message); return [e, r.bodyUsed]", "TypeError: Invalid MIME type,false"),
    ("const r = new Response('x', {headers: {'Content-Type': 'multipart/form-data; boundary='}}); const e = await r.formData().catch(e => e.name + ': ' + e.message); return [e, r.bodyUsed]", "TypeError: Invalid MIME type,false"),
    ("const r = new Response('x', {headers: {'Content-Type': 'multipart/form-data'}}); const e = await r.formData().catch(e => e.name + ': ' + e.message); return [e, r.bodyUsed, await r.text()]", "TypeError: Invalid MIME type,false,x"),
    ("const r = new Request('http://a/', {method: 'POST', body: 'x', headers: {'Content-Type': 'multipart/form-data; boundary=\"\"'}}); const e = await r.formData().catch(e => e.name + ': ' + e.message); return [e, r.bodyUsed, await r.text()]", "TypeError: Invalid MIME type,false,x"),
    // Прочитанное тело отклоняется раньше проверки типа (`ShouldLoadBody`).
    ("const r = new Response('x', {headers: {'Content-Type': 'multipart/form-data; boundary=\"\"'}}); await r.text(); return (await r.formData().catch(e => e.message)).endsWith('body stream already read')", "true"),
    // Тела нет: форма — только у urlencoded.
    ("return new Response(null, {headers: {'Content-Type': 'multipart/form-data; boundary=B'}}).formData()", "TypeError: Invalid MIME type"),
    ("return new Request('http://a/', {headers: {'Content-Type': 'multipart/form-data; boundary=B'}}).formData()", "TypeError: Invalid MIME type"),
    ("return [...await new Response(null, {headers: {'Content-Type': 'application/x-www-form-urlencoded'}}).formData()].length", "0"),
    // Тело пустое, но есть: дочитывается и не разбирается.
    ("return new Response('', {headers: {'Content-Type': 'multipart/form-data; boundary=B'}}).formData()", "TypeError: Failed to fetch"),
];

const ALL: &str = "const all = async s => { const rd = s.getReader(); const out = []; for (;;) { const {done, value} = await rd.read(); if (done) return out; out.push(value); } };";

fn check(cases: &[(&str, &str)]) {
    let mut failed = Vec::new();
    for (expr, want) in cases {
        let got = outcome(expr);
        if got != *want {
            failed.push(format!("{expr}\n  want: {want}\n  got:  {got}"));
        }
    }
    assert!(failed.is_empty(), "{} из {}:\n{}", failed.len(), cases.len(), failed.join("\n"));
}

#[test]
fn body_streams() {
    check(CASES);
}

#[test]
fn clone_branches() {
    check(CLONE_CASES);
}

#[test]
fn text_stream() {
    let cases: Vec<(String, &str)> = TEXT_CASES.iter().map(|(expr, want)| (format!("{ALL} {expr}"), *want)).collect();
    check(&cases.iter().map(|(expr, want)| (expr.as_str(), *want)).collect::<Vec<_>>());
}

#[test]
fn form_data_type() {
    check(FORM_CASES);
}
