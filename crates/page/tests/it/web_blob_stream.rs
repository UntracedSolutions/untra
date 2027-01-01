//! `Blob.prototype.stream()`: байтовый `ReadableStream` (Blink `BodyStreamBuffer` над
//! `BlobBytesConsumer`, Chromium 157): тип потока, отметка 0, куски, BYOB, отмена.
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
    run(&mut p);
    p
}

fn run(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Исполняет `src` (пишет в `globalThis.out`), крутит цикл, возвращает `out`.
fn settle(p: &mut Page, src: &str) -> String {
    assert_eq!(ev(p, &format!("globalThis.out = []; {src}; 'ok'")), "ok");
    run(p);
    ev(p, "JSON.stringify(out)")
}

#[test]
fn shape() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "const b = new Blob(['abc']); const s = b.stream();
             [Blob.prototype.stream.length, Blob.prototype.stream.name, s instanceof ReadableStream, s.locked,
              b.stream() === s, Object.getPrototypeOf(s.getReader()) === ReadableStreamDefaultReader.prototype,
              Object.getOwnPropertyDescriptor(Blob.prototype, 'stream').enumerable].join()"
        ),
        "0,stream,true,false,false,true,true"
    );
    // Байтовый поток: BYOB-читатель берётся, обычный источник — нет.
    assert_eq!(
        ev(&mut p, "const r = new Blob(['x']).stream().getReader({mode: 'byob'}); r.constructor.name"),
        "ReadableStreamBYOBReader"
    );
    assert_eq!(ev(&mut p, "Blob.prototype.stream.call({})"), "ошибка: Uncaught TypeError: Illegal invocation");
    // File наследует stream().
    assert_eq!(ev(&mut p, "new File(['a'], 'f').stream() instanceof ReadableStream"), "true");
}

#[test]
fn reads_whole_blob_as_uint8array_chunks() {
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "const r = new Blob(['ab', new Uint8Array([99, 100])]).stream().getReader();
             (async () => { for (;;) { const x = await r.read();
               out.push([x.done, x.value && x.value.constructor.name, x.value && [...x.value]]); if (x.done) break; } })()"
        ),
        r#"[[false,"Uint8Array",[97,98,99,100]],[true,null,null]]"#
    );
}

#[test]
fn empty_blob_closes_on_first_read() {
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "const s = new Blob([]).stream(); const r = s.getReader();
             r.read().then(x => out.push(['read', x.done, x.value]));
             r.closed.then(() => out.push('closed'))"
        ),
        r#"["closed",["read",true,null]]"#
    );
}

#[test]
fn nothing_is_read_before_the_first_pull() {
    // Отметка 0: без `read()` поток не открывает канал и остаётся читаемым.
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "const s = new Blob([]).stream(); const r = s.getReader();
             let done = false; r.closed.then(() => done = true); setTimeout(() => out.push(done), 10)"
        ),
        "[false]"
    );
}

#[test]
fn first_chunk_arrives_after_channel_latency() {
    // Как `Blob.text()`: после таймера 0 мс, до таймера 1 мс.
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "const r = new Blob(['a']).stream().getReader();
             setTimeout(() => out.push('t0'), 0); setTimeout(() => out.push('t1'), 1);
             r.read().then(() => out.push('read'))"
        ),
        r#"["t0","read","t1"]"#
    );
}

#[test]
fn large_blob_is_split_into_chunks_of_pipe_capacity() {
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "const r = new Blob([new Uint8Array(150000).fill(7)]).stream().getReader();
             (async () => { for (;;) { const x = await r.read(); if (x.done) break; out.push(x.value.length); } })()"
        ),
        "[65536,65536,18928]"
    );
}

#[test]
fn byob_reader_fills_own_buffer() {
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "const r = new Blob([new Uint8Array([1,2,3,4,5])]).stream().getReader({mode: 'byob'});
             (async () => {
               let x = await r.read(new Uint8Array(new ArrayBuffer(8), 2, 3));
               out.push([x.done, x.value.constructor.name, x.value.byteOffset, [...x.value]]);
               x = await r.read(new Uint8Array(4));
               out.push([x.done, [...x.value]]);
               x = await r.read(new Uint8Array(4));
               out.push([x.done, x.value.length]);
             })()"
        ),
        r#"[[false,"Uint8Array",2,[1,2,3]],[false,[4,5]],[true,0]]"#
    );
}

#[test]
fn slice_and_tee_and_text() {
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "const b = new Blob(['hello world']).slice(6);
             const [a, c] = b.stream().tee();
             const all = async s => { const r = s.getReader(); let n = [];
               for (;;) { const x = await r.read(); if (x.done) return String.fromCharCode(...n); n.push(...x.value); } };
             Promise.all([all(a), all(c)]).then(v => out.push(v))"
        ),
        r#"[["world","world"]]"#
    );
    // Поток не зависит от последующих изменений: байты блоба неизменны, потоков несколько.
    assert_eq!(
        settle(
            &mut p,
            "const b2 = new Blob(['xy']); const f = async () => { const r = b2.stream().getReader(); const x = await r.read(); return x.value.length; };
             Promise.all([f(), f()]).then(v => out.push(v))"
        ),
        "[[2,2]]"
    );
}

#[test]
fn cancel_closes_and_releases() {
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "const s = new Blob(['abc']).stream(); const r = s.getReader();
             r.cancel('why').then(v => { out.push(['cancel', v]); return r.read(); })
               .then(x => out.push(['read', x.done, x.value]))"
        ),
        r#"[["cancel",null],["read",true,null]]"#
    );
}

#[test]
fn closes_after_last_chunk_without_another_read() {
    // `DataPipeBytesConsumer::Notify` -> `OnStateChange` -> `Close`: после последнего куска
    // `reader.closed` исполняется без повторного `read()`.
    let mut p = load();
    assert_eq!(
        settle(
            &mut p,
            "const r = new Blob(['abc']).stream().getReader();
             r.read().then(x => out.push(['read', x.done]));
             r.closed.then(() => out.push('closed'))"
        ),
        r#"[["read",false],"closed"]"#
    );
}
