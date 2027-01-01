//! IndexedDB (Blink `modules/indexeddb`, ADR 073): `open` с апгрейдом, порядок событий,
//! `versionchange`/`blocked` между соединениями, `deleteDatabase`, `databases()`, автофиксация
//! и `abort()` транзакции апгрейда (откат схемы). Ожидания — поведение Chrome 157 по WPT
//! `IndexedDB/idbfactory_open*.any.js`, `idbversionchangeevent.any.js`, `idbdatabase_close*.any.js`.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn page() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_secs(5) });
    p
}

/// Сценарий пишет журнал в `globalThis.log` (массив); результат — журнал через `|`.
fn run(p: &mut Page, script: &str) -> String {
    p.evaluate(&format!("globalThis.log = []; onerror = m => {{ log.push('uncaught: ' + m) }}; (() => {{ {script} }})(); 0")).expect("сценарий");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(5) });
    p.evaluate("log.join('|')").expect("журнал")
}

#[test]
fn open_upgrade_success_order() {
    let mut p = page();
    let got = run(
        &mut p,
        "const r = indexedDB.open('db1', 3); \
         log.push(r.constructor.name, r.readyState); \
         try { r.result } catch (e) { log.push(e.name) } \
         r.onupgradeneeded = e => { const db = r.result; \
           log.push(e.type, e.constructor.name, e.oldVersion, e.newVersion, r.readyState, db.version, r.transaction.mode, e.bubbles, e.cancelable); \
           const s = db.createObjectStore('s', {keyPath: 'id', autoIncrement: true}); \
           log.push(s.name, s.keyPath, s.autoIncrement, [...db.objectStoreNames].join()); \
           try { db.createObjectStore('s') } catch (e) { log.push(e.name) } \
           r.transaction.oncomplete = () => log.push('complete'); }; \
         r.onsuccess = e => { const db = r.result; log.push(e.type, db.name, db.version, r.transaction, r.readyState); db.close(); };",
    );
    assert_eq!(
        got,
        "IDBOpenDBRequest|pending|InvalidStateError|upgradeneeded|IDBVersionChangeEvent|0|3|done|3|versionchange|false|false|s|id|true|s|ConstraintError|complete|success|db1|3||done"
    );
}

#[test]
fn errors_and_databases() {
    let mut p = page();
    let got = run(
        &mut p,
        "try { indexedDB.open('x', 0) } catch (e) { log.push(e.name, e.message) } \
         const r = indexedDB.open('a', 2); \
         r.onsuccess = () => { r.result.close(); \
           const lo = indexedDB.open('a', 1); \
           lo.onerror = e => { log.push(e.type, lo.error.name, lo.result === undefined, e.bubbles, e.cancelable); \
             indexedDB.databases().then(l => { log.push(JSON.stringify(l)); \
               const d = indexedDB.deleteDatabase('a'); \
               d.onsuccess = e => { log.push(e.type, e.oldVersion, e.newVersion, d.result); \
                 indexedDB.databases().then(l => log.push(l.length)); }; }); }; };",
    );
    assert_eq!(
        got,
        "TypeError|Failed to execute 'open' on 'IDBFactory': The version provided must not be 0.|error|VersionError|true|true|true|[{\"name\":\"a\",\"version\":2}]|success|2|||0"
    );
}

#[test]
fn versionchange_blocked_and_abort_rollback() {
    let mut p = page();
    let got = run(
        &mut p,
        "const r1 = indexedDB.open('v', 1); \
         r1.onsuccess = () => { const db1 = r1.result; \
           db1.onversionchange = e => log.push('vc', e.oldVersion, e.newVersion); \
           const r2 = indexedDB.open('v', 2); \
           r2.onblocked = e => { log.push('blocked', e.oldVersion, e.newVersion); db1.close(); }; \
           r2.onupgradeneeded = () => { const db2 = r2.result; db2.createObjectStore('t'); \
             const tx = r2.transaction; tx.onabort = e => log.push('abort', e.bubbles, String(tx.error), db2.version, [...db2.objectStoreNames].length); \
             tx.abort(); try { tx.abort() } catch (e) { log.push(e.name) } }; \
           r2.onerror = () => { log.push('err', r2.error.name); \
             const r3 = indexedDB.open('v'); r3.onsuccess = () => log.push('v', r3.result.version); }; };",
    );
    assert_eq!(got, "vc|1|2|blocked|1|2|InvalidStateError|abort|true|null|1|0|err|AbortError|v|1");
}

#[test]
fn transaction_checks_and_autocommit() {
    let mut p = page();
    let got = run(
        &mut p,
        "const r = indexedDB.open('t', 1); \
         r.onupgradeneeded = () => r.result.createObjectStore('s'); \
         r.onsuccess = () => { const db = r.result; \
           try { db.transaction([]) } catch (e) { log.push(e.name) } \
           try { db.transaction('nope') } catch (e) { log.push(e.name) } \
           try { db.transaction('s', 'versionchange') } catch (e) { log.push(e.name) } \
           const tx = db.transaction('s', 'readwrite', {durability: 'strict'}); \
           log.push(tx.mode, tx.durability, tx.db === db, [...tx.objectStoreNames].join(), tx.objectStore('s') === tx.objectStore('s')); \
           tx.oncomplete = () => { log.push('complete'); try { tx.objectStore('s') } catch (e) { log.push(e.name) } }; \
           db.close(); try { db.transaction('s') } catch (e) { log.push(e.name) } };",
    );
    assert_eq!(
        got,
        "InvalidAccessError|NotFoundError|TypeError|readwrite|strict|true|s|true|InvalidStateError|complete|InvalidStateError"
    );
}

