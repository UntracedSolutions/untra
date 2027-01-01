//! Путь события из трёх целей без узлов (DOM «get the parent»: запрос IndexedDB → транзакция →
//! соединение; Blink `IDBRequest::DispatchEventInternal` и `IDBEventDispatcher::Dispatch`):
//! фазы захвата, цели и всплытия, `stopPropagation`; `composedPath()` у цели не-узла — только
//! текущая цель (Blink `Event::composedPath`, event.cc:327). В крейте dom нет модульных
//! тестов с изолятом, поэтому тест здесь.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

#[test]
fn request_transaction_database_path() {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    p.evaluate(
        "globalThis.log = []; const r = indexedDB.open('path', 1); \
         r.onupgradeneeded = () => { const db = r.result, tx = r.transaction, n = o => o.constructor.name; \
           for (const [t, c] of [[db, true], [tx, true], [r, true], [r, false], [tx, false], [db, false]]) \
             t.addEventListener('x', e => log.push(n(e.currentTarget) + ':' + e.eventPhase + (c ? 'c' : 'b') + (e.target === r ? '' : '!')), c); \
           r.dispatchEvent(new Event('x', {bubbles: true})); \
           r.dispatchEvent(new Event('x')); \
           r.addEventListener('y', e => log.push(e.composedPath().map(n).join('/'))); \
           r.dispatchEvent(new Event('y')); \
           tx.addEventListener('z', e => { log.push('tz'); e.stopPropagation(); }, true); \
           r.addEventListener('z', () => log.push('rz')); \
           log.push(r.dispatchEvent(new Event('z'))); };",
    )
    .expect("сценарий");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    let got = p.evaluate("log.join('|')").expect("журнал");
    assert_eq!(
        got,
        "IDBDatabase:1c|IDBTransaction:1c|IDBOpenDBRequest:2c|IDBOpenDBRequest:2b|IDBTransaction:3b|IDBDatabase:3b|\
         IDBDatabase:1c|IDBTransaction:1c|IDBOpenDBRequest:2c|IDBOpenDBRequest:2b|\
         IDBOpenDBRequest|tz|true"
    );
}

fn idb_page() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка")
}

/// `close()` в `upgradeneeded` не закрывает соединение, пока идёт транзакция апгрейда (Blink
/// `IDBDatabase::close` → `CloseConnection` по концу последней транзакции): `createObjectStore`
/// работает, а `open` кончается `AbortError` (WPT keypath_invalid, общий запрос на все тесты).
#[test]
fn close_in_upgrade_keeps_connection_until_transaction_ends() {
    let mut p = idb_page();
    p.evaluate(
        "globalThis.log = []; const r = indexedDB.open('closing', 1); \
         r.onupgradeneeded = () => { const db = r.result; db.close(); \
           try { db.createObjectStore('a', {keyPath: '.yo'}); } catch (e) { log.push(e.name); } \
           log.push(db.createObjectStore('b').name); \
           try { db.transaction('b'); } catch (e) { log.push(e.message); } }; \
         r.onsuccess = () => log.push('success'); \
         r.onerror = () => log.push('error:' + r.error.name);",
    )
    .expect("сценарий");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    assert_eq!(
        p.evaluate("log.join('|')").expect("журнал"),
        "SyntaxError|b|Failed to execute 'transaction' on 'IDBDatabase': A version change transaction is running.|error:AbortError"
    );
}

/// Невызываемый `handleEvent` слушателя — `TypeError`, сообщается и прерывает транзакцию, как
/// брошенное слушателем (WebIDL «call a user object's operation», Blink
/// `CallbackInvokeHelper`; WPT fire-success-event-exception).
#[test]
fn non_callable_handle_event_aborts_transaction() {
    let mut p = idb_page();
    p.evaluate(
        "globalThis.log = []; onerror = m => { log.push(m); return true; }; \
         const r = indexedDB.open('nc', 1); \
         r.onupgradeneeded = () => r.result.createObjectStore('s'); \
         r.onsuccess = () => { const tx = r.result.transaction('s'); \
           const q = tx.objectStore('s').get(0); \
           q.addEventListener('success', {handleEvent: null}); \
           tx.oncomplete = () => log.push('complete'); \
           tx.onabort = () => log.push('abort:' + tx.error.name); };",
    )
    .expect("сценарий");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    assert_eq!(
        p.evaluate("log.join('|')").expect("журнал"),
        "Uncaught TypeError: Failed to execute 'handleEvent' on 'EventListener': The provided callback is not callable.|abort:AbortError"
    );
}

/// `composedPath()` у прочих целей не-узлов — тот же код Blink (event.cc:357): во время
/// рассылки — только текущая цель, после — пусто.
#[test]
fn composed_path_of_non_node_targets() {
    let mut p = idb_page();
    let got = p
        .evaluate(
            "const out = [], n = o => o.constructor.name; \
             for (const t of [new XMLHttpRequest(), new AbortController().signal, new EventTarget(), self]) { \
               const e = new Event('x'); t.addEventListener('x', e => out.push(e.composedPath().map(n).join('/'))); \
               t.dispatchEvent(e); out.push(e.composedPath().length); } \
             out.join('|')",
        )
        .expect("сценарий");
    assert_eq!(got, "XMLHttpRequest|0|AbortSignal|0|EventTarget|0|Window|0");
}

/// `TypeError` невызываемого `handleEvent` создаётся в realm слушателя
/// (`CallbackRelevantScriptState`, callback_invoke_helper.cc:62).
#[test]
fn non_callable_handle_event_error_in_listener_realm() {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body><iframe></iframe></body>", opts).expect("загрузка");
    p.evaluate(
        "globalThis.log = []; const w = frames[0]; \
         const rec = (m, s, l, c, err) => { log.push(err instanceof w.TypeError, err instanceof TypeError); return true; }; \
         onerror = rec; w.onerror = rec; \
         const l = new w.Object(); l.handleEvent = 1; \
         document.body.addEventListener('x', l); document.body.dispatchEvent(new Event('x'));",
    )
    .expect("сценарий");
    p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_secs(5) });
    assert_eq!(p.evaluate("log.join('|')").expect("журнал"), "true|false");
}
