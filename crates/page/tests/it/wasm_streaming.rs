//! `WebAssembly.compileStreaming`/`instantiateStreaming` страницы и воркера (Blink
//! `v8_wasm_response_extensions.cc`, `StreamFromResponseCallback`): ответ `fetch()` и `Response`
//! страницы, проверки по порядку Blink и их тексты, тело помечается прочитанным.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{BodySink, LoadError, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

/// Модуль: `(func (export "f") (result i32) i32.const 42)`.
const MODULE: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7f, 0x03, 0x02, 0x01, 0x00,
    0x07, 0x05, 0x01, 0x01, 0x66, 0x00, 0x00, 0x0a, 0x06, 0x01, 0x04, 0x00, 0x41, 0x2a, 0x0b,
];

/// Маршруты: путь → (статус, `Content-Type`, тело). Потоковые: `/broken.wasm` — первые 9 байт
/// модуля, затем обрыв сети; `/slow.wasm` — первые 9 байт, остальное не приходит (тело держит
/// загрузчик).
struct Routes(Vec<(&'static str, u16, &'static str, Vec<u8>)>, Mutex<Vec<BodySink>>);

impl ResourceLoader for Routes {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_string();
        if path == "/broken.wasm" || path == "/slow.wasm" {
            let mut sink = reply.stream(Response {
                nav: None,
                status: 200,
                headers: vec![("Content-Type".into(), "application/wasm".into())],
                body: Vec::new(),
                url: request.url,
                redirects: vec![],
                status_text: String::new(),
                tainting: Default::default(),
            });
            sink.push(MODULE[..9].to_vec());
            if path == "/broken.wasm" {
                sink.finish(Err(LoadError("обрыв".into())));
            } else {
                self.1.lock().expect("тела").push(sink);
            }
            return;
        }
        let (status, ct, body) = self
            .0
            .iter()
            .find(|r| r.0 == request.url.path())
            .map(|r| (r.1, r.2, r.3.clone()))
            .unwrap_or((404, "text/html", Vec::new()));
        reply.send(Ok(Response {
            nav: None,
            status,
            headers: vec![("Content-Type".into(), ct.into())],
            body,
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
        }));
    }
}

fn load() -> Page {
    let text = |s: &str| s.as_bytes().to_vec();
    let loader = Arc::new(Routes(vec![
        ("/m.wasm", 200, "application/wasm", MODULE.to_vec()),
        ("/upper.wasm", 200, "Application/WASM", MODULE.to_vec()),
        ("/text.wasm", 200, "text/plain", MODULE.to_vec()),
        ("/param.wasm", 200, "application/wasm; charset=utf-8", MODULE.to_vec()),
        ("/missing.wasm", 404, "application/wasm", MODULE.to_vec()),
        ("/bad.wasm", 200, "application/wasm", text("not wasm")),
        (
            "/w.js",
            200,
            "text/javascript",
            text(
                "postMessage(['compileStreaming' in WebAssembly, 'instantiateStreaming' in WebAssembly].join());
                 WebAssembly.instantiateStreaming(fetch('m.wasm')).then(r => postMessage(r.instance.exports.f()),
                   e => postMessage(e.name + ': ' + e.message));
                 WebAssembly.compileStreaming(fetch('text.wasm')).catch(e => postMessage(e.name + ': ' + e.message));",
            ),
        ),
    ], Mutex::default()));
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/page.html").expect("URL")),
        loader: Some(loader),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

/// Исход выражения-промиса: значение строкой или `Имя: сообщение`.
fn outcome(p: &mut Page, expr: &str) -> String {
    let src = format!(
        "globalThis.__r = 'не завершено'; Promise.resolve().then(() => {expr}).then(v => {{ globalThis.__r = String(v); }}, \
         e => {{ globalThis.__r = e.name + ': ' + e.message; }}); 0"
    );
    p.evaluate(&src).expect("запуск");
    // Компиляция V8 идёт в фоне: цикл ждёт её задач, пока исход не готов.
    for _ in 0..200 {
        idle(p);
        let r = p.evaluate("globalThis.__r").expect("исход");
        if r != "не завершено" {
            return r;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    "не завершено".into()
}

const PREFIX: &str = "TypeError: Failed to execute 'compile' on 'WebAssembly': ";

#[test]
fn installed_with_v8_descriptors() {
    let mut p = load();
    let d = "['compileStreaming', 'instantiateStreaming'].map(n => (d => [d.value.name, d.value.length, d.writable, \
             d.enumerable, d.configurable].join())(Object.getOwnPropertyDescriptor(WebAssembly, n))).join(';')";
    assert_eq!(p.evaluate(d).unwrap(), "compileStreaming,1,true,true,true;instantiateStreaming,1,true,true,true");
}

#[test]
fn fetch_then_instantiate_streaming() {
    let mut p = load();
    assert_eq!(outcome(&mut p, "WebAssembly.instantiateStreaming(fetch('m.wasm')).then(r => r.instance.exports.f())"), "42");
    assert_eq!(
        outcome(&mut p, "fetch('upper.wasm').then(r => WebAssembly.compileStreaming(r).then(m => \
                         [m instanceof WebAssembly.Module, WebAssembly.Module.exports(m)[0].name, r.bodyUsed].join()))"),
        "true,f,true"
    );
    assert_eq!(
        outcome(&mut p, "WebAssembly.instantiateStreaming(fetch('m.wasm').then(r => r), {}).then(r => r.module instanceof WebAssembly.Module)"),
        "true"
    );
}

#[test]
fn page_responses_bytes_and_stream() {
    let mut p = load();
    let bytes = format!("new Uint8Array([{}])", MODULE.iter().map(u8::to_string).collect::<Vec<_>>().join(","));
    let h = "{headers: {'content-type': 'application/wasm'}}";
    assert_eq!(
        outcome(&mut p, &format!("WebAssembly.instantiateStreaming(new Response({bytes}, {h})).then(r => r.instance.exports.f())")),
        "42"
    );
    let stream = format!(
        "new ReadableStream({{ start(c) {{ const b = {bytes}; c.enqueue(b.subarray(0, 9)); c.enqueue(b.subarray(9)); c.close(); }} }})"
    );
    assert_eq!(
        outcome(&mut p, &format!("WebAssembly.instantiateStreaming(new Response({stream}, {h})).then(r => r.instance.exports.f())")),
        "42"
    );
    let not_bytes = "new ReadableStream({ start(c) { c.enqueue('a'); c.close(); } })";
    assert_eq!(
        outcome(&mut p, &format!("WebAssembly.compileStreaming(new Response({not_bytes}, {h}))")),
        "TypeError: WebAssembly compilation aborted: Network error: Failed to read from a ReadableStream."
    );
    // «null body»: `CreateWasmCompileError` с префиксом `ApplyContextToException`.
    assert_eq!(
        outcome(&mut p, &format!("WebAssembly.compileStreaming(new Response(null, {h}))")),
        "CompileError: Failed to execute 'compile' on 'WebAssembly': Empty WebAssembly module"
    );
    assert_eq!(
        outcome(&mut p, &format!("WebAssembly.compileStreaming(new Response(null, {h})).catch(e => e instanceof WebAssembly.CompileError)")),
        "true"
    );
    assert_eq!(
        outcome(&mut p, &format!("WebAssembly.instantiateStreaming(new Response(null, {{status: 204, {}}})).catch(e => \
                                  [e.constructor === WebAssembly.CompileError, Object.getPrototypeOf(e) === WebAssembly.CompileError.prototype, \
                                   Object.getOwnPropertyDescriptor(e, 'message').enumerable].join())", &h[1..h.len() - 1])),
        "true,true,false"
    );
}

/// Обрыв тела `fetch()` после первого куска: `AbortCompilation("Network error: " +
/// DataPipeBytesConsumer::GetError())`; ошибка потока страницы посреди чтения — своя.
#[test]
fn network_error_mid_stream() {
    let mut p = load();
    assert_eq!(
        outcome(&mut p, "WebAssembly.compileStreaming(fetch('broken.wasm'))"),
        "TypeError: WebAssembly compilation aborted: Network error: error"
    );
    let h = "{headers: {'content-type': 'application/wasm'}}";
    let stream = "new ReadableStream({ start(c) { c.enqueue(new Uint8Array([0, 97, 115, 109])); \
                  setTimeout(() => c.error(new Error('x')), 0); } })";
    assert_eq!(
        outcome(&mut p, &format!("WebAssembly.compileStreaming(new Response({stream}, {h}))")),
        "TypeError: WebAssembly compilation aborted: Network error: Failed to read from a ReadableStream."
    );
}

/// Сигнал `fetch()` срывает тело, пока компиляция читает его (`AbortFromClient`).
#[test]
fn abort_mid_stream() {
    let mut p = load();
    assert_eq!(
        outcome(
            &mut p,
            "(() => { const c = new AbortController(); return fetch('slow.wasm', {signal: c.signal}).then(r => { \
               const m = WebAssembly.compileStreaming(r); setTimeout(() => c.abort('причина'), 0); return m; }); })()"
        ),
        "AbortError: The user aborted a request."
    );
}

/// Страница закрывается посреди чтения тела: компиляция снимается без отклонения, пока изолят
/// жив; следующая страница потока компилирует как обычно.
#[test]
fn page_closed_mid_stream() {
    let mut p = load();
    p.evaluate("WebAssembly.compileStreaming(fetch('slow.wasm')); 0").expect("запуск");
    idle(&mut p);
    drop(p);
    let mut p = load();
    assert_eq!(outcome(&mut p, "WebAssembly.instantiateStreaming(fetch('m.wasm')).then(r => r.instance.exports.f())"), "42");
}


#[test]
fn errors_as_in_blink() {
    let mut p = load();
    let cases = [
        ("WebAssembly.compileStreaming()", "An argument must be provided, which must be a Response or Promise<Response> object"),
        ("WebAssembly.instantiateStreaming(Promise.resolve(1))", "An argument must be provided, which must be a Response or Promise<Response> object"),
        ("WebAssembly.compileStreaming(fetch('text.wasm'))", "Incorrect response MIME type. Expected 'application/wasm'."),
        ("WebAssembly.compileStreaming(fetch('param.wasm'))", "Incorrect response MIME type. Expected 'application/wasm'."),
        ("WebAssembly.compileStreaming(fetch('missing.wasm'))", "HTTP status code is not ok"),
        (
            "fetch('m.wasm').then(r => r.arrayBuffer().then(() => WebAssembly.compileStreaming(r)))",
            "Cannot compile WebAssembly.Module from an already read Response",
        ),
        (
            "fetch('m.wasm').then(r => { r.body.getReader(); return WebAssembly.compileStreaming(r); })",
            "Cannot compile WebAssembly.Module from an already read Response",
        ),
    ];
    for (expr, message) in cases {
        assert_eq!(outcome(&mut p, expr), format!("{PREFIX}{message}"), "{expr}");
    }
    // Статус проверяется раньше типа; не-`Response` — до всего.
    let h = "{status: 500, headers: {'content-type': 'text/plain'}}";
    assert_eq!(outcome(&mut p, &format!("WebAssembly.compileStreaming(new Response('a', {h}))")), format!("{PREFIX}HTTP status code is not ok"));
    // Ответ прочитан и после отказа проверок не трогается; ошибку тела компилирует V8.
    assert_eq!(
        outcome(&mut p, "fetch('text.wasm').then(r => WebAssembly.compileStreaming(r).catch(() => r.bodyUsed))"),
        "false"
    );
    let bad = outcome(&mut p, "WebAssembly.compileStreaming(fetch('bad.wasm'))");
    assert!(bad.starts_with("CompileError: WebAssembly.compileStreaming(): "), "{bad}");
}

#[test]
fn worker_has_streaming() {
    let mut p = load();
    p.evaluate("window.log = []; new Worker('w.js').onmessage = e => log.push(e.data); 0").unwrap();
    for _ in 0..200 {
        idle(&mut p);
        if p.evaluate("log.length").unwrap() == "3" {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let log = p.evaluate("log.slice().sort().join('|')").unwrap();
    assert_eq!(log, format!("42|{PREFIX}Incorrect response MIME type. Expected 'application/wasm'.|true,true"), "{:?}", p.errors().messages);
}
