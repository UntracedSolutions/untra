//! `navigator.serviceWorker` и `caches` без воркеров и хранилища (`untra-dom`,
//! `service_worker.rs`, `cache_storage.rs`): ответы приходят, отказы — тексты Blink 157
//! (`service_worker_container.cc`, `cache_storage.cc`).
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load_at(url: &str, html: &str) -> Page {
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref-amd-graphite.json")).expect("профиль");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn load(html: &str) -> Page {
    load_at("https://example.test/dir/page", html)
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

/// Исход промиса `expr`: `ok:<значение>`, `<конструктор> <имя>: <текст>` или `ждёт`.
fn outcome(p: &mut Page, expr: &str) -> String {
    p.evaluate(&format!(
        "window.r = 'ждёт'; ({expr}).then(v => r = 'ok:' + (Array.isArray(v) ? JSON.stringify(v) : v), \
         e => r = e.constructor.name + ' ' + e.name + ': ' + e.message); 0"
    ))
    .unwrap_or_else(|e| panic!("{expr}: {e}"));
    idle(p);
    p.evaluate("String(window.r)").expect("чтение")
}

#[test]
fn container_without_registrations() {
    let mut p = load("");
    let got = p
        .evaluate(
            "const sw = navigator.serviceWorker; [sw === navigator.serviceWorker, sw instanceof EventTarget, \
             Object.prototype.toString.call(sw), sw.controller, sw.ready === sw.ready, sw.startMessages(), \
             sw.onmessage, sw.oncontrollerchange, sw.onmessageerror].map(String).join('|')",
        )
        .expect("контейнер");
    assert_eq!(got, "true|true|[object ServiceWorkerContainer]|null|true|undefined|null|null|null");
    assert_eq!(outcome(&mut p, "navigator.serviceWorker.getRegistration()"), "ok:undefined");
    assert_eq!(outcome(&mut p, "navigator.serviceWorker.getRegistrations()"), "ok:[]");
    assert_eq!(outcome(&mut p, "navigator.serviceWorker.ready"), "ждёт");
}

/// Форма контейнера: `controller` и обработчики — `null`, не `undefined` (съёмка Chrome 157).
#[test]
fn container_shape() {
    let mut p = load("");
    let got = p
        .evaluate(
            "const c = navigator.serviceWorker; [...['controller', 'oncontrollerchange', 'onmessage', 'onmessageerror']\
             .map(k => c[k] === null ? 'null' : typeof c[k]), typeof c.ready, c.ready instanceof Promise, String(c)].join()",
        )
        .expect("форма");
    assert_eq!(got, "null,null,null,null,object,true,[object ServiceWorkerContainer]");
}

/// Изолированный мир того же окна (инструменты автоматизации ждут `getRegistrations()` в нём).
#[test]
fn registrations_are_answered_in_isolated_world() {
    let mut p = load("");
    let frame = p.main_frame();
    let w = p.create_isolated_world(frame, "util", false).expect("мир");
    let got = p
        .evaluate_in_world(
            w,
            "(async () => { const c = navigator.serviceWorker; const l = await c.getRegistrations(); \
             return [Array.isArray(l), l.length, await c.getRegistration(), c.controller].map(String).join() })()",
        )
        .expect("ответ");
    assert_eq!(got, "true,0,undefined,null");
}

#[test]
fn container_events_reach_handler_and_listener() {
    let mut p = load("");
    let got = p
        .evaluate(
            "let n = []; navigator.serviceWorker.oncontrollerchange = e => n.push('on ' + e.type); \
             navigator.serviceWorker.addEventListener('controllerchange', () => n.push('listener')); \
             navigator.serviceWorker.dispatchEvent(new Event('controllerchange')); n.join()",
        )
        .expect("события");
    assert_eq!(got, "on controllerchange,listener");
}

#[test]
fn register_rejects_with_blink_texts() {
    let mut p = load("");
    let origin = "does not match the current origin ('https://example.test').";
    for (args, want) in [
        ("'https://other.test/sw.js'", format!("DOMException SecurityError: Failed to register a ServiceWorker: The origin of the provided scriptURL ('https://other.test') {origin}")),
        ("'/sw.js', {scope: 'https://other.test/'}", format!("DOMException SecurityError: Failed to register a ServiceWorker: The origin of the provided scope ('https://other.test') {origin}")),
        ("'http://['", "TypeError TypeError: Failed to register a ServiceWorker: The URL protocol of the script ('http://[/') is not supported.".into()),
        ("'data:text/javascript,1#x'", "TypeError TypeError: Failed to register a ServiceWorker: The URL protocol of the script ('data:text/javascript,1') is not supported.".into()),
        ("'/sw.js', {scope: 'data:x'}", "TypeError TypeError: Failed to register a ServiceWorker: The URL protocol of the scope ('data:x') is not supported.".into()),
        ("'/a%2Fsw.js'", "TypeError TypeError: Failed to register a ServiceWorker: The provided scope ('https://example.test/') or scriptURL ('https://example.test/a%2Fsw.js') includes a disallowed escape character.".into()),
        ("'sw.js', {scope: 'a%5cb'}", "TypeError TypeError: Failed to register a ServiceWorker: The provided scope ('https://example.test/dir/a%5cb') or scriptURL ('https://example.test/dir/sw.js') includes a disallowed escape character.".into()),
    ] {
        assert_eq!(outcome(&mut p, &format!("navigator.serviceWorker.register({args})")), want, "{args}");
    }
}

/// Скрипт, прошедший проверки: отказ Chrome «воркер не запустился» (`kErrorStartWorkerFailed`)
/// ответом браузера, а не вечное ожидание.
#[test]
fn register_of_valid_script_fails_to_start() {
    let mut p = load("");
    for (args, scope, script) in [
        ("'/sw.js?a=%2f#x'", "https://example.test/", "https://example.test/sw.js?a=%2f"),
        ("'sw.js', {scope: 'a/#y'}", "https://example.test/dir/a/", "https://example.test/dir/sw.js"),
    ] {
        assert_eq!(
            outcome(&mut p, &format!("navigator.serviceWorker.register({args})")),
            format!("TypeError TypeError: Failed to register a ServiceWorker for scope ('{scope}') with script ('{script}'): ServiceWorker cannot be started"),
            "{args}"
        );
    }
    assert_eq!(outcome(&mut p, "navigator.serviceWorker.getRegistrations()"), "ok:[]");
    let order = p
        .evaluate(
            "(async () => { const l = []; const r = navigator.serviceWorker.register('/sw.js').catch(e => l.push(e instanceof TypeError)); \
             await null; await null; l.push('микрозадачи'); await r; return l.join() })()",
        )
        .expect("порядок");
    assert_eq!(order, "микрозадачи,true");
}

#[test]
fn register_respects_csp() {
    let mut p = load("<meta http-equiv=\"Content-Security-Policy\" content=\"worker-src 'none'\">");
    assert_eq!(
        outcome(&mut p, "navigator.serviceWorker.register('/sw.js')"),
        "DOMException SecurityError: Failed to register a ServiceWorker: The provided scriptURL ('https://example.test/sw.js') violates the Content Security Policy."
    );
}

#[test]
fn get_registration_of_other_origin() {
    let mut p = load("");
    assert_eq!(
        outcome(&mut p, "navigator.serviceWorker.getRegistration('https://other.test/a')"),
        "DOMException SecurityError: Failed to get a ServiceWorkerRegistration: The origin of the provided documentURL ('https://other.test') does not match the current origin ('https://example.test')."
    );
}

#[test]
fn caches_are_empty() {
    let mut p = load("");
    assert_eq!(p.evaluate("[caches === caches, String(caches)].join()").expect("caches"), "true,[object CacheStorage]");
    for (expr, want) in [
        ("caches.keys()", "ok:[]"),
        ("caches.has('a')", "ok:false"),
        ("caches.delete('a')", "ok:false"),
        ("caches.match('/x')", "ok:undefined"),
        ("caches.match(new Request('/x', {method: 'POST'}))", "ok:undefined"),
        ("caches.match('http://[')", "TypeError TypeError: Failed to execute 'match' on 'CacheStorage': Failed to parse URL from http://["),
        ("caches.open('a')", "DOMException UnknownError: Failed to execute 'open' on 'CacheStorage': Unexpected internal error."),
    ] {
        assert_eq!(outcome(&mut p, expr), want, "{expr}");
    }
}

/// Кадр в песочнице без `allow-same-origin`: геттеры бросают `SecurityError`.
#[test]
fn sandboxed_frame_is_denied() {
    let mut p = load(
        "<script>window.r = 'нет'; onmessage = e => r = e.data;</script><iframe sandbox=allow-scripts srcdoc=\"<script>\
         const t = f => { try { f(); return 'ok' } catch (e) { return e.name + ': ' + e.message } };\
         parent.postMessage([t(() => navigator.serviceWorker), t(() => caches)].join('\\n'), '*')</script>\"></iframe>",
    );
    idle(&mut p);
    assert_eq!(
        p.evaluate("r").expect("ответ кадра"),
        "SecurityError: Failed to read the 'serviceWorker' property from 'Navigator': Service worker is disabled because the context is sandboxed and lacks the 'allow-same-origin' flag.\n\
         SecurityError: Failed to read the 'caches' property from 'Window': Cache storage is disabled because the context is sandboxed and lacks the 'allow-same-origin' flag."
    );
}

#[test]
fn insecure_context_has_no_members() {
    let mut p = load_at("http://example.test/", "");
    let got = p.evaluate("['serviceWorker' in navigator, 'caches' in window, typeof ServiceWorkerContainer, typeof CacheStorage].join()").expect("форма");
    assert_eq!(got, "false,false,undefined,undefined");
}

/// `caches` в воркере: пустое хранилище, как у окна (съёмка Chrome 157; `open` — ответ при
/// недоступном хранилище).
#[test]
fn worker_caches_are_empty() {
    use super::worker_permissions::{A, ask, worker};
    let mut p = super::worker_permissions::load(A, &Default::default());
    worker(&mut p, "w");
    let got = ask(
        &mut p,
        "w",
        "(async () => { const t = async f => { try { const v = await f(); return Array.isArray(v) ? JSON.stringify(v) : String(v) } \
            catch (e) { return e.name + ': ' + e.message } }; \
          return [String(caches), caches === self.caches, caches instanceof CacheStorage, await t(() => caches.keys()), \
            await t(() => caches.has('v')), await t(() => caches.delete('v')), await t(() => caches.match('/x')), \
            await t(() => caches.has()), await t(() => caches.open('v'))].join('|') })()",
    );
    assert_eq!(
        got,
        "[object CacheStorage]|true|true|[]|false|false|undefined|\
         TypeError: Failed to execute 'has' on 'CacheStorage': 1 argument required, but only 0 present.|\
         UnknownError: Failed to execute 'open' on 'CacheStorage': Unexpected internal error."
    );
}

/// Воркер `data:`: отказ, в песочнице — её текст (съёмка Chrome 157).
#[test]
fn data_worker_caches_are_denied() {
    const RUN: &str = "const run = send => { const w = new Worker('data:text/javascript,' + encodeURIComponent(\
         'try { caches; postMessage(`ok`) } catch (e) { postMessage(e.name + `: ` + e.message) }')); w.onmessage = e => send(e.data) };";
    let mut p = load(&format!("<script>window.r = 'нет'; {RUN} run(v => r = v)</script>"));
    idle(&mut p);
    assert_eq!(
        p.evaluate("r").expect("ответ"),
        "SecurityError: Failed to read the 'caches' property from 'WorkerGlobalScope': Cache storage is disabled inside 'data:' URLs."
    );
    drop(p);
    let mut p = load(&format!(
        "<script>window.r = 'нет'; onmessage = e => r = e.data;</script>\
         <iframe sandbox=allow-scripts srcdoc=\"<script>{RUN} run(v => parent.postMessage(v, '*'))</script>\"></iframe>"
    ));
    idle(&mut p);
    assert_eq!(
        p.evaluate("r").expect("ответ кадра"),
        "SecurityError: Failed to read the 'caches' property from 'WorkerGlobalScope': Cache storage is disabled because the context is sandboxed and lacks the 'allow-same-origin' flag."
    );
}
