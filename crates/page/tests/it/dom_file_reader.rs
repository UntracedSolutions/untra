//! `FileReader` по Blink `file_reader.cc` (Chrome 157): события задачами, `readyState`,
//! `result`, `error`, `abort()`, `InvalidStateError`; `blob:` URL — происхождение документа.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load(html: &[u8]) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("http://127.0.0.1:1/dir/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html, opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const LOG: &str = "globalThis.log = [];
    globalThis.watch = r => { for (const t of ['loadstart', 'progress', 'load', 'abort', 'error', 'loadend'])
      r.addEventListener(t, e => log.push(t + ':' + r.readyState + ':' + e.lengthComputable + '/' + e.loaded + '/' + e.total
        + ':' + (e instanceof ProgressEvent))); }; 0";

#[test]
fn events_and_results() {
    let mut p = load(b"<!DOCTYPE html><body></body>");
    ev(&mut p, LOG);
    ev(
        &mut p,
        "globalThis.r = new FileReader(); watch(r);
         r.readAsText(new Blob(['\\u{FEFF}h\u{e9}']));
         log.push('sync:' + r.readyState + ':' + r.result); 0",
    );
    assert_eq!(ev(&mut p, "log.join()"), "sync:1:null", "события — только задачами");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join()"),
        "sync:1:null,loadstart:1:true/0/6:true,progress:1:true/6/6:true,load:2:true/6/6:true,loadend:2:true/6/6:true"
    );
    assert_eq!(ev(&mut p, "r.result + ':' + r.error"), "h\u{e9}:null", "BOM снят");

    // Пустой `Blob`: без `progress`, размер известен (`lengthComputable`).
    ev(&mut p, "log.length = 0; r.readAsArrayBuffer(new Blob()); 0");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join() + '|' + (r.result instanceof ArrayBuffer) + r.result.byteLength"),
        "loadstart:1:true/0/0:true,load:2:true/0/0:true,loadend:2:true/0/0:true|true0"
    );

    ev(
        &mut p,
        "globalThis.out = [];
         const a = new FileReader(); a.onload = () => out.push(new Uint8Array(a.result).join('.'), a.result === a.result);
         a.readAsArrayBuffer(new Blob([new Uint8Array([0, 200, 255])]));
         const b = new FileReader(); b.onload = () => out.push(b.result);
         b.readAsDataURL(new Blob(['ab?'], {type: 'Text/Plain'}));
         const c = new FileReader(); c.onload = () => out.push(c.result);
         c.readAsDataURL(new Blob([]));
         const d = new FileReader(); d.onload = () => out.push([...d.result].map(x => x.charCodeAt(0)).join('.'));
         d.readAsBinaryString(new Blob([new Uint8Array([0, 200, 255])]));
         const e = new FileReader(); e.onload = () => out.push(e.result);
         e.readAsText(new Blob([new Uint8Array([0xE9])]), 'windows-1252');
         const f = new FileReader(); f.onload = () => out.push(f.result);
         f.readAsText(new Blob([new Uint8Array([0xC3, 0xA9])]), 'no-such-label'); 0",
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "out.join('|')"),
        "0.200.255|true|data:text/plain;base64,YWI/|data:application/octet-stream;base64,|0.200.255|\u{e9}|\u{e9}"
    );
}

#[test]
fn abort_and_busy() {
    let mut p = load(b"<!DOCTYPE html><body></body>");
    ev(&mut p, LOG);
    let busy = ev(
        &mut p,
        "globalThis.r = new FileReader(); watch(r); r.readAsText(new Blob(['x']));
         try { r.readAsDataURL(new Blob()); 'нет' } catch (e) { e.name + ': ' + e.message }",
    );
    assert_eq!(busy, "InvalidStateError: Failed to execute 'readAsDataURL' on 'FileReader': The object is already busy reading Blobs.");
    ev(&mut p, "r.abort(); log.push('after:' + r.readyState + ':' + r.result + ':' + r.error.name); r.abort(); 0");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join() + '|' + r.error.message"),
        "abort:2:false/0/0:true,loadend:2:false/0/0:true,after:2:null:AbortError|\
         An ongoing operation was aborted, typically with a call to abort()."
    );

    // Новое чтение из `onabort`: `loadend` прерванного не шлётся, ошибка снята.
    ev(
        &mut p,
        "log.length = 0; globalThis.q = new FileReader(); watch(q);
         q.onabort = () => q.readAsText(new Blob(['yz']));
         q.readAsText(new Blob(['x'])); q.abort(); 0",
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join() + '|' + q.result + ':' + q.error"),
        "abort:2:false/0/0:true,loadstart:1:true/0/2:true,progress:1:true/2/2:true,load:2:true/2/2:true,\
         loadend:2:true/2/2:true|yz:null"
    );
}

#[test]
fn blob_url_origin_ignores_base() {
    let mut p = load(b"<!DOCTYPE html><base href='https://other.test/x/'><body></body>");
    let url = ev(&mut p, "URL.createObjectURL(new Blob(['a']))");
    assert!(url.starts_with("blob:http://127.0.0.1:1/"), "{url}");
    ev(
        &mut p,
        &format!(
            "globalThis.t = ''; fetch('{url}').then(r => r.blob()).then(b => {{
               const f = new FileReader(); f.onload = () => t = f.result; f.readAsText(b); }}); 0"
        ),
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "t"), "a");
}

/// Blink `ReadInternal`: читатель из окна снятого кадра — `AbortError` (после проверки `LOADING`);
/// снятие кадра уничтожает контекст (`NotifyContextDestroyed`), поэтому текст — `detached`.
#[test]
fn document_detached_reader() {
    let mut p = load(b"<!DOCTYPE html><body></body>");
    let got = ev(
        &mut p,
        "const f = document.createElement('iframe'); document.body.appendChild(f);
         const w = f.contentWindow; const r = new w.FileReader(); const b = new w.Blob(['x']); f.remove();
         try { r.readAsText(b); 'нет' } catch (e) { e.name + ': ' + e.message + ':' + r.readyState }",
    );
    assert_eq!(
        got,
        "AbortError: Failed to execute 'readAsText' on 'FileReader': Reading from a detached FileReader is not supported.:0"
    );
}
