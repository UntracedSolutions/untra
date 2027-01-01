//! `WorkerLocation.toString` — `stringifier` у `href` (Blink `core/workers/worker_location.idl`).
#![forbid(unsafe_code)]

use super::worker_permissions::{A, ask, load, worker};
use std::time::Duration;
use untra_page::{LoadOptions, Page, PermissionOverrides, RunLimits};

/// Итог `js` в воркере `https://a.test/w.js`.
fn in_worker(js: &str) -> String {
    let mut p = load(A, &PermissionOverrides::default());
    worker(&mut p, "w");
    ask(&mut p, "w", js)
}

/// Обычная операция прототипа, а не собственное свойство экземпляра, как у `Location`.
#[test]
fn to_string_is_a_prototype_operation() {
    let js = "(() => { const d = Object.getOwnPropertyDescriptor(WorkerLocation.prototype, 'toString'), f = d.value; \
        return [typeof f, f.name, f.length, d.writable, d.enumerable, d.configurable, 'prototype' in f, \
            Object.getOwnPropertyNames(location).length, Function.prototype.toString.call(f)].join('|') })()";
    assert_eq!(in_worker(js), "function|toString|0|true|true|true|false|0|function toString() { [native code] }");
}

#[test]
fn prototype_keys_are_in_blink_order() {
    assert_eq!(
        in_worker("Object.getOwnPropertyNames(WorkerLocation.prototype)"),
        "origin,protocol,host,hostname,port,pathname,search,hash,href,toString,constructor"
    );
}

#[test]
fn converts_to_href() {
    assert_eq!(
        in_worker("[location.toString(), String(location), location + '', location.href]"),
        ["https://a.test/w.js"; 4].join(",")
    );
}

#[test]
fn foreign_receiver_is_rejected() {
    let js = "[{}, null, WorkerLocation.prototype].map(o => { try { return WorkerLocation.prototype.toString.call(o) } \
        catch (e) { return e.name + ': ' + e.message } })";
    assert_eq!(in_worker(js), ["TypeError: Illegal invocation"; 3].join(","));
}

/// `new Worker` из страницы без URL (`about:blank`, происхождение `null`): `u` — её `blob:`; итог —
/// ответ воркера, `error` или исключение с UUID вместо идентификатора.
fn in_opaque_page(act: &str) -> String {
    let html = format!(
        "<!DOCTYPE html><script>var got = 'нет ответа'; \
         const u = URL.createObjectURL(new Blob(['postMessage([location.origin, self.origin, isSecureContext, \
             location.toString(), String(location), location.href])'], {{type: 'text/javascript'}})); \
         const run = v => {{ try {{ const w = new Worker(v); w.onerror = e => got = 'error'; \
             w.onmessage = e => got = [...e.data.slice(0, 3), ...e.data.slice(3).map(x => x === v)].join() }} \
             catch (e) {{ got = e.name + ': ' + e.message.replace(/[0-9a-f-]{{36}}/, 'UUID') }} }}; {act}</script>"
    );
    let mut p = Page::load_with(html.as_bytes(), LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT }).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 5000, max_time: Duration::from_secs(10) });
    p.evaluate("got").expect("итог")
}

/// Съёмка Chrome 157 (`about:blank`, `data:`, кадр `sandbox="allow-scripts"`): неизвестный и отозванный `blob:null/…` — исключение, а не `error`.
#[test]
fn unknown_blob_of_opaque_page_is_rejected() {
    let err = "SecurityError: Failed to construct 'Worker': Script at 'blob:null/UUID' cannot be accessed from origin 'null'.";
    assert_eq!(in_opaque_page("run('blob:null/00000000-0000-4000-8000-000000000000')"), err);
    assert_eq!(in_opaque_page("URL.revokeObjectURL(u); run(u)"), err);
}
