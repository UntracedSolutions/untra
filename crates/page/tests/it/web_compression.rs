//! `CompressionStream`/`DecompressionStream` на уровне JS (привязка `untra-dom`
//! `compression.rs`, движки `untra-web` `streams/compression.rs`). Ожидания — Chrome 157:
//! подтесты WPT `compression/` (форматы, ошибки конструктора, плохие куски, лишние и
//! усечённые данные), байты коротких выводов — zlib уровня 6 (Blink `deflate_transformer.cc`:
//! `deflateInit2(6, Z_DEFLATED, 15 / 31 / -15, 8, Z_DEFAULT_STRATEGY)`), байт ОС gzip — из
//! профиля (`OS_CODE` Windows = 10, `zutil.h`).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load() -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(profile)),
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

/// Общие помощники: прогон кусков через поток, шестнадцатеричная запись, текст ошибки.
const LIB: &str = "
    const hex = a => Array.from(a, b => b.toString(16).padStart(2, '0')).join('');
    const unhex = s => new Uint8Array(s.match(/../g).map(x => parseInt(x, 16)));
    async function pump(ts, chunks) {
        const w = ts.writable.getWriter();
        for (const c of chunks) w.write(c).catch(() => {});
        w.close().catch(() => {});
        const r = ts.readable.getReader(), parts = [];
        for (;;) {
            const { value, done } = await r.read();
            if (done) break;
            parts.push(value);
        }
        const all = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
        let at = 0;
        for (const p of parts) { all.set(p, at); at += p.length; }
        return all;
    }
    const fail = e => e.name + ': ' + e.message;
";

#[test]
fn exposed_and_shape() {
    let mut p = load();
    let got = ev(
        &mut p,
        "const c = new CompressionStream('gzip'), d = new DecompressionStream('deflate-raw');
         [String(c), String(d), c.readable instanceof ReadableStream, c.writable instanceof WritableStream,
          d.readable instanceof ReadableStream, c.readable === c.readable,
          Object.getOwnPropertyNames(CompressionStream.prototype).sort().join('|')].join()",
    );
    assert_eq!(got, "[object CompressionStream],[object DecompressionStream],true,true,true,true,constructor|readable|writable");
}

#[test]
fn constructor_errors() {
    let mut p = load();
    let cases = [
        ("new CompressionStream('brotli')", "TypeError: Failed to construct 'CompressionStream': Unsupported compression format: 'brotli'"),
        ("new DecompressionStream('a')", "TypeError: Failed to construct 'DecompressionStream': Unsupported compression format: 'a'"),
        ("new CompressionStream('GZIP')", "TypeError: Failed to construct 'CompressionStream': Unsupported compression format: 'GZIP'"),
        ("new CompressionStream()", "TypeError"),
        ("new DecompressionStream({ toString() { throw Error('x'); } })", "Error: x"),
        ("CompressionStream('gzip')", "TypeError"),
    ];
    for (src, want) in cases {
        let got = ev(&mut p, &format!("try {{ {src}; 'нет исключения' }} catch (e) {{ e.name + ': ' + e.message }}"));
        assert!(got.starts_with(want), "{src}: {got}");
    }
}

#[test]
fn short_outputs_match_zlib() {
    let mut p = load();
    let got = settle(
        &mut p,
        &format!(
            "{LIB} const enc = new TextEncoder();
             Promise.all([
                 pump(new CompressionStream('deflate'), [enc.encode('Hello')]),
                 pump(new CompressionStream('deflate'), []),
                 pump(new CompressionStream('deflate-raw'), [enc.encode('Hel'), new Uint8Array(0), enc.encode('lo')]),
                 pump(new CompressionStream('gzip'), [enc.encode('Hello')]),
                 pump(new CompressionStream('gzip'), []),
             ]).then(rs => out = rs.map(hex).join(), e => out = fail(e))"
        ),
    );
    assert_eq!(
        got,
        "789cf348cdc9c90700058c01f5,789c030000000001,f348cdc9c90700,\
         1f8b080000000000000af348cdc9c907008289d1f705000000,1f8b080000000000000a03000000000000000000"
    );
}

#[test]
fn round_trip_all_formats() {
    let mut p = load();
    let got = settle(
        &mut p,
        &format!(
            "{LIB} const big = new Uint8Array(300000);
             for (let i = 0; i < big.length; i++) big[i] = (i * 7919) % 251 ^ (i >> 9);
             Promise.all(['deflate', 'deflate-raw', 'gzip'].map(async f => {{
                 const z = await pump(new CompressionStream(f), [big.subarray(0, 1000), big.subarray(1000)]);
                 const back = await pump(new DecompressionStream(f), [z.subarray(0, 7), z.subarray(7)]);
                 return back.length === big.length && back.every((b, i) => b === big[i]);
             }})).then(rs => out = rs.join(), e => out = fail(e))"
        ),
    );
    assert_eq!(got, "true,true,true");
}

#[test]
fn bad_chunks_error_stream() {
    let mut p = load();
    let got = settle(
        &mut p,
        &format!(
            "{LIB} Promise.all([undefined, null, 3, {{}}, [65]].map(async c => {{
                 const ts = new CompressionStream('gzip');
                 const w = ts.writable.getWriter(), r = ts.readable.getReader();
                 // Запись ждёт обратного давления (читателя), поэтому чтение запрашивается сразу.
                 const [wr, rd] = await Promise.all([w.write(c).then(() => 'ok', e => e.name),
                                                     r.read().then(() => 'ok', e => e.name)]);
                 return wr + '/' + rd;
             }})).then(rs => out = rs.join(), e => out = fail(e))"
        ),
    );
    assert_eq!(got, ["TypeError/TypeError"; 5].join(","));
}

#[test]
fn decompression_errors() {
    let mut p = load();
    let got = settle(
        &mut p,
        &format!(
            "{LIB} const ok = '789cf348cdc9c90700058c01f5';
             const tries = [ok + '00', ok.slice(0, 20), '1f8b08000000000000', 'ff00', '', '789c030000000001'];
             Promise.all(tries.map(s => pump(new DecompressionStream('deflate'), s ? [unhex(s)] : [])
                 .then(a => 'ok:' + a.length, fail)))
             .then(rs => out = rs.join('|'), e => out = fail(e))"
        ),
    );
    assert_eq!(
        got,
        "TypeError: Junk found after end of compressed data.|\
         TypeError: Compressed input was truncated.|\
         TypeError: The compressed data was not valid: incorrect header check.|\
         TypeError: The compressed data was not valid: incorrect header check.|\
         TypeError: Compressed input was truncated.|\
         ok:0"
    );
}

/// `Exposed=Worker`: в воркере оба интерфейса есть, байт ОС gzip — из профиля создателя.
#[test]
fn worker_has_streams_with_profile_os() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    let idle = |p: &mut Page| p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    idle(&mut p);
    ev(
        &mut p,
        "window.log = [];
         const src = `const c = new CompressionStream('gzip'); c.writable.getWriter().close();
             c.readable.getReader().read().then(r => postMessage(typeof DecompressionStream + ':' + r.value[9]), e => postMessage(String(e)))`;
         const w = new Worker(URL.createObjectURL(new Blob([src], {type: 'text/javascript'})));
         w.onmessage = e => log.push(e.data); w.onerror = e => log.push('error');",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "function:10", "{:?}", p.errors().messages);
}

/// Сценарий загрузчика WASM на сайтах: `blob.stream().pipeThrough(new DecompressionStream('gzip'))`.
#[test]
fn blob_stream_pipe_through_decompression() {
    let mut p = load();
    let got = settle(
        &mut p,
        "const gz = new Uint8Array([0x1f,0x8b,8,0,0,0,0,0,2,0xff,0xcb,0x48,0xcd,0xc9,0xc9,0x57,0xc8,0x40,0x90,0,0x80,0x88,0xf9,0xe5,0x11,0,0,0]);
         const s = new Blob([gz]).stream();
         const ok = s instanceof ReadableStream;
         const out2 = s.pipeThrough(new DecompressionStream('gzip'));
         const r = new Response(out2);
         r.text().then(t => { globalThis.out = ok + ':' + t; }, e => { globalThis.out = 'err ' + e; })",
    );
    assert_eq!(got, "true:hello hello hello");
    let got = settle(
        &mut p,
        "new Response(new Blob([new Uint8Array([0x1f,0x8b,8,0,0,0,0,0,2,0xff,0xcb,0x48,0xcd,0xc9,0xc9,0x57,0xc8,0x40,0x90,0,0x80,0x88,0xf9,0xe5,0x11,0,0,0])]).stream().pipeThrough(new DecompressionStream('gzip'))).arrayBuffer().then(b => { globalThis.out = b.byteLength; }, e => { globalThis.out = 'err ' + e; })",
    );
    assert_eq!(got, "17");
}
