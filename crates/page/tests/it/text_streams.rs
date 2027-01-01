//! `TextDecoderStream` и `TextEncoderStream` на уровне JS (привязка `untra-dom`
//! `text_streams.rs`, движки `untra-web` `streams/text_stream.rs`). Ожидания — Chrome 157:
//! Blink `modules/encoding/text_decoder_stream.cc` (RangeError конструктора),
//! `core/streams/text_decoder_transformer.cc` (TypeError «The encoded data is not valid.»),
//! подтесты WPT `encoding/streams/` (decode-*, encode-*, realms).

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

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
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(5) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Исполняет `src` (обещание кладёт итог в `globalThis.out`), крутит цикл, возвращает `out`.
fn settle(p: &mut Page, src: &str) -> String {
    assert_eq!(ev(p, &format!("globalThis.out = 'нет итога'; {src}; 'ok'")), "ok");
    run(p);
    ev(p, "String(out)")
}

/// Прогон кусков через поток: куски в `writable`, результат — склейка прочитанного; ошибка — её имя и текст.
const LIB: &str = "
    async function pump(ts, chunks) {
        const w = ts.writable.getWriter();
        w.closed.catch(() => {});
        (async () => { try { for (const c of chunks) await w.write(c); await w.close(); } catch (e) {} })();
        const r = ts.readable.getReader(), parts = [];
        try {
            for (;;) { const x = await r.read(); if (x.done) break; parts.push(x.value); }
        } catch (e) { return 'err ' + e.name + ': ' + e.message; }
        return parts;
    }
    var codes = s => s.split('').map(c => c.charCodeAt(0).toString(16)).join(',');
    var bytes = a => a.flatMap(u => Array.from(u)).join(' ');
";

fn run_lib(p: &mut Page, body: &str) -> String {
    settle(p, &format!("{{ {LIB} (async () => {{ {body} }})().then(v => {{ globalThis.out = v; }}, e => {{ globalThis.out = 'throw ' + e; }}) }}"))
}

#[test]
fn exposed_with_shape() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "[typeof TextDecoderStream, typeof TextEncoderStream, TextDecoderStream.length, TextEncoderStream.length,
              Object.prototype.toString.call(new TextDecoderStream()), Object.prototype.toString.call(new TextEncoderStream())].join()"
        ),
        "function,function,0,0,[object TextDecoderStream],[object TextEncoderStream]"
    );
    assert_eq!(
        ev(&mut p, "Object.getOwnPropertyNames(TextDecoderStream.prototype).sort().join()"),
        "constructor,encoding,fatal,ignoreBOM,readable,writable"
    );
    assert_eq!(
        ev(&mut p, "Object.getOwnPropertyNames(TextEncoderStream.prototype).sort().join()"),
        "constructor,encoding,readable,writable"
    );
    assert_eq!(ev(&mut p, "try { TextDecoderStream(); } catch (e) { e.name + ': ' + e.message }"),
        "TypeError: Failed to construct 'TextDecoderStream': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
}

#[test]
fn attributes() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "const d = new TextDecoderStream(), e = new TextEncoderStream();
             [d.encoding, d.fatal, d.ignoreBOM, d.readable instanceof ReadableStream, d.writable instanceof WritableStream,
              d.readable === d.readable, d.writable === d.writable,
              e.encoding, e.readable instanceof ReadableStream, e.writable instanceof WritableStream].join()"
        ),
        "utf-8,false,false,true,true,true,true,utf-8,true,true"
    );
    assert_eq!(
        ev(
            &mut p,
            "[new TextDecoderStream('latin1').encoding, new TextDecoderStream(' UTF-16LE ').encoding,
              new TextDecoderStream('utf-8', {fatal: true, ignoreBOM: true}).fatal,
              new TextDecoderStream('utf-8', {fatal: true, ignoreBOM: true}).ignoreBOM].join()"
        ),
        "windows-1252,utf-16le,true,true"
    );
    // Атрибуты — геттеры прототипа: подмена `this` — TypeError «Illegal invocation».
    assert_eq!(
        ev(&mut p, "try { Object.getOwnPropertyDescriptor(TextDecoderStream.prototype, 'fatal').get.call({}); } catch (e) { e.name + ': ' + e.message }"),
        "TypeError: Illegal invocation"
    );
}

#[test]
fn constructor_errors() {
    let mut p = load();
    assert_eq!(
        ev(&mut p, "try { new TextDecoderStream('nonsense'); } catch (e) { e.name + ': ' + e.message }"),
        "RangeError: Failed to construct 'TextDecoderStream': The encoding label provided ('nonsense') is invalid."
    );
    assert_eq!(
        ev(&mut p, "try { new TextDecoderStream('replacement'); } catch (e) { e.name + ': ' + e.message }"),
        "RangeError: Failed to construct 'TextDecoderStream': The encoding label provided ('replacement') is invalid."
    );
    assert_eq!(
        ev(&mut p, "try { new TextDecoderStream('hz-gb-2312'); } catch (e) { e.name }"),
        "RangeError"
    );
    assert_eq!(
        ev(&mut p, "try { new TextDecoderStream('utf-8', 1); } catch (e) { e.name }"),
        "TypeError"
    );
    assert_eq!(ev(&mut p, "new TextDecoderStream(undefined, undefined).encoding"), "utf-8");
}

#[test]
fn decode_basic_and_split_chunks() {
    let mut p = load();
    // «€» = e2 82 ac, разрезано на куски; пустой кусок ничего не даёт.
    assert_eq!(
        run_lib(&mut p, "return codes((await pump(new TextDecoderStream(), [Uint8Array.of(0xe2), Uint8Array.of(), Uint8Array.of(0x82), Uint8Array.of(0xac, 0x41)])).join(''))"),
        "20ac,41"
    );
    // ArrayBuffer и DataView как куски.
    assert_eq!(
        run_lib(&mut p, "return (await pump(new TextDecoderStream(), [Uint8Array.of(0x68, 0x69).buffer, new DataView(Uint8Array.of(0x21).buffer)])).join('')"),
        "hi!"
    );
    // Оборванная последовательность на закрытии без fatal — U+FFFD.
    assert_eq!(
        run_lib(&mut p, "return codes((await pump(new TextDecoderStream(), [Uint8Array.of(0xe2, 0x82)])).join(''))"),
        "fffd"
    );
    // Не буферный кусок — TypeError.
    assert_eq!(
        run_lib(&mut p, "return await pump(new TextDecoderStream(), ['строка'])"),
        "err TypeError: The provided value is not of type '(ArrayBuffer or ArrayBufferView)'."
    );
}

#[test]
fn decode_fatal_and_bom() {
    let mut p = load();
    assert_eq!(
        run_lib(&mut p, "return await pump(new TextDecoderStream('utf-8', {fatal: true}), [Uint8Array.of(0xff)])"),
        "err TypeError: The encoded data is not valid."
    );
    // fatal: обрыв последовательности на закрытии — тоже ошибка.
    assert_eq!(
        run_lib(&mut p, "return await pump(new TextDecoderStream('utf-8', {fatal: true}), [Uint8Array.of(0xe2, 0x82)])"),
        "err TypeError: Failed to execute 'close' on 'WritableStreamDefaultWriter': The encoded data is not valid."
    );
    // BOM по умолчанию снимается (и когда разрезан), с ignoreBOM — остаётся.
    assert_eq!(
        run_lib(&mut p, "return codes((await pump(new TextDecoderStream(), [Uint8Array.of(0xef, 0xbb), Uint8Array.of(0xbf, 0x41)])).join(''))"),
        "41"
    );
    assert_eq!(
        run_lib(&mut p, "return codes((await pump(new TextDecoderStream('utf-8', {ignoreBOM: true}), [Uint8Array.of(0xef, 0xbb, 0xbf, 0x41)])).join(''))"),
        "feff,41"
    );
    assert_eq!(
        run_lib(&mut p, "return codes((await pump(new TextDecoderStream('utf-16le'), [Uint8Array.of(0x3d), Uint8Array.of(0xd8, 0x00), Uint8Array.of(0xde)])).join(''))"),
        "d83d,de00"
    );
}

/// Контекст вызова у ошибки есть, только когда алгоритм идёт внутри `write`/`close` страницы
/// (снято с Chrome 157).
#[test]
fn error_context_of_sync_call() {
    let mut p = load();
    let mut check = |body: &str, want: &str| {
        let js = format!(
            "const m = p => p.then(() => 'ok', e => e.name + ': ' + e.message), T = () => new Promise(r => setTimeout(r, 20));
             const cut = Uint8Array.of(0xe2, 0x82), bad = Uint8Array.of(0xff);
             const s = new TextDecoderStream('utf-8', {{fatal: true}}), q = m(s.readable.getReader().read());
             {body}"
        );
        assert_eq!(run_lib(&mut p, &js), want, "{body}");
    };
    let writer = "const w = s.writable.getWriter(); w.closed.catch(() => {}); await T();";
    let invalid = "The encoded data is not valid.";
    let both = |prefix: &str, m: &str| format!("TypeError: {prefix}{m}|TypeError: {prefix}{m}");
    let write = "Failed to execute 'write' on 'WritableStreamDefaultWriter': ";
    check(&format!("{writer} return await m(w.write(bad)) + '|' + await q;"), &both(write, invalid));
    check(
        &format!("{writer} return await m(w.write('x')) + '|' + await q;"),
        &both(write, "The provided value is not of type '(ArrayBuffer or ArrayBufferView)'."),
    );
    check(
        &format!("{writer} await w.write(cut); w.releaseLock(); return await m(s.writable.close()) + '|' + await q;"),
        &both("Failed to execute 'close' on 'WritableStream': ", invalid),
    );
    let pipe = "let c; const r = m(new ReadableStream({start(x) { c = x; }}).pipeTo(s.writable)); await T();";
    check(&format!("{pipe} c.enqueue(bad); return await r + '|' + await q;"), &both("", invalid));
    check(
        &format!("{pipe} c.enqueue(cut); await T(); c.close(); return await r + '|' + await q;"),
        &both("", invalid),
    );
}

#[test]
fn encode_basic_and_surrogates() {
    let mut p = load();
    assert_eq!(run_lib(&mut p, "return bytes(await pump(new TextEncoderStream(), ['A€']))"), "65 226 130 172");
    // Пара суррогатов на границе кусков — один символ в 4 байта.
    assert_eq!(
        run_lib(&mut p, "return bytes(await pump(new TextEncoderStream(), ['\\ud83d', '\\ude00']))"),
        "240 159 152 128"
    );
    // Одинокий старший суррогат на закрытии — U+FFFD; одинокий младший — U+FFFD.
    assert_eq!(run_lib(&mut p, "return bytes(await pump(new TextEncoderStream(), ['\\ud83d']))"), "239 191 189");
    assert_eq!(run_lib(&mut p, "return bytes(await pump(new TextEncoderStream(), ['\\ude00']))"), "239 191 189");
    // Старший суррогат, затем обычный символ: U+FFFD и символ.
    assert_eq!(run_lib(&mut p, "return bytes(await pump(new TextEncoderStream(), ['\\ud83d', 'a']))"), "239 191 189 97");
    // Не строка приводится к строке.
    assert_eq!(run_lib(&mut p, "return bytes(await pump(new TextEncoderStream(), [123]))"), "49 50 51");
}

#[test]
fn pipe_through_chain() {
    let mut p = load();
    let got = settle(
        &mut p,
        "const rs = new ReadableStream({ start(c) { c.enqueue('héllo '); c.enqueue('wörld'); c.close(); } });
         new Response(rs.pipeThrough(new TextEncoderStream())).text().then(t => { globalThis.out = t; }, e => { globalThis.out = 'err ' + e; })",
    );
    assert_eq!(got, "héllo wörld");
    let got = run_lib(
        &mut p,
        "const rs = new ReadableStream({ start(c) { c.enqueue('€'); c.close(); } })
             .pipeThrough(new TextEncoderStream()).pipeThrough(new TextDecoderStream());
         const r = rs.getReader(); let s = ''; for (;;) { const x = await r.read(); if (x.done) break; s += x.value; } return s;",
    );
    assert_eq!(got, "€");
}

/// Сценарий живых сайтов: `response.body.pipeThrough(new TextDecoderStream())`.
#[test]
fn response_body_pipe_through_decoder() {
    let mut p = load();
    let got = run_lib(
        &mut p,
        "const body = new Response(new Blob([Uint8Array.of(0xd0, 0x9f, 0xd1), Uint8Array.of(0x80, 0xd0, 0xb8)])).body;
         const r = body.pipeThrough(new TextDecoderStream()).getReader(); let s = '';
         for (;;) { const x = await r.read(); if (x.done) break; s += x.value; } return s;",
    );
    assert_eq!(got, "При");
    let got = run_lib(
        &mut p,
        "const b = new Response('a\\nb\\n').body.pipeThrough(new TextDecoderStream()).pipeThrough(new TransformStream({
             transform(ch, c) { for (const l of ch.split('\\n')) if (l) c.enqueue(l); } }));
         const r = b.getReader(); const o = []; for (;;) { const x = await r.read(); if (x.done) break; o.push(x.value); } return o.join('+');",
    );
    assert_eq!(got, "a+b");
    // Ошибка fatal-декодера отменяет исходный поток и отклоняет чтение.
    let got = run_lib(
        &mut p,
        "const body = new Response(Uint8Array.of(0xff, 0xfe, 0xfd)).body;
         const r = body.pipeThrough(new TextDecoderStream('utf-8', {fatal: true})).getReader();
         try { await r.read(); return 'нет ошибки'; } catch (e) { return e.name + ': ' + e.message; }",
    );
    assert_eq!(got, "TypeError: The encoded data is not valid.");
}

/// `Exposed=Worker`: оба интерфейса есть и работают в воркере.
#[test]
fn worker_has_text_streams() {
    let opts = LoadOptions { url: Some(Url::parse("https://a.test/").expect("URL теста")), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    let idle = |p: &mut Page| p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    idle(&mut p);
    ev(
        &mut p,
        "window.log = [];
         const src = `(async () => {
             const t = typeof TextDecoderStream + ',' + typeof TextEncoderStream;
             const s = new Response('héllo').body.pipeThrough(new TextDecoderStream());
             const r = s.getReader(); let o = ''; for (;;) { const x = await r.read(); if (x.done) break; o += x.value; }
             postMessage(t + ':' + o);
         })().catch(e => postMessage('err ' + e))`;
         const w = new Worker(URL.createObjectURL(new Blob([src], {type: 'text/javascript'})));
         w.onmessage = e => log.push(e.data); w.onerror = e => log.push('error');",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "function,function:héllo", "{:?}", p.errors().messages);
}
