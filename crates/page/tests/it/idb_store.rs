//! IndexedDB: записи, ключи, диапазоны, индексы и курсоры (Blink `idb_object_store.cc`,
//! `idb_index.cc`, `idb_cursor.cc`). Ожидания — поведение Chrome 157 по WPT
//! `IndexedDB/idbobjectstore_*.any.js`, `idbindex_*.any.js`, `idbcursor-*.any.js`, `idbkeyrange*.any.js`.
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

/// Сценарий получает `db` (после апгрейда `setup`) и пишет журнал в `log`; результат —
/// журнал через `|`.
fn run(p: &mut Page, setup: &str, script: &str) -> String {
    p.evaluate(&format!(
        "globalThis.log = []; onerror = m => {{ log.push('uncaught: ' + m) }}; \
         {{ const open = indexedDB.open('t' + (globalThis.n = (globalThis.n || 0) + 1), 1); \
         open.onupgradeneeded = () => {{ const db = open.result; const tx = open.transaction; {setup} }}; \
         open.onsuccess = () => {{ const db = open.result; {script} }}; }} 0"
    ))
    .expect("сценарий");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(5) });
    p.evaluate("log.join('|')").expect("журнал")
}

#[test]
fn put_get_count_delete() {
    let mut p = page();
    let got = run(
        &mut p,
        "db.createObjectStore('s');",
        "const s = db.transaction('s', 'readwrite').objectStore('s'); \
         s.put({a: 1}, 1); s.put({a: 2}, 2); s.add('x', 'k'); \
         const dup = s.add('y', 1); dup.onerror = e => { log.push('dup', dup.error.name); e.preventDefault(); }; \
         s.get(2).onsuccess = e => log.push(e.target.result.a); \
         s.get(9).onsuccess = e => log.push(String(e.target.result)); \
         s.getKey(IDBKeyRange.lowerBound(1, true)).onsuccess = e => log.push(e.target.result); \
         s.count().onsuccess = e => log.push('n', e.target.result); \
         s.getAllKeys().onsuccess = e => log.push(e.target.result.join()); \
         s.getAll(null, 2).onsuccess = e => log.push(e.target.result.map(v => v.a).join()); \
         s.delete(IDBKeyRange.bound(1, 2)).onsuccess = e => log.push('del', String(e.target.result)); \
         s.count().onsuccess = e => log.push('n', e.target.result); \
         const g = s.get(1); log.push(g.source === s, g.readyState); \
         s.transaction.oncomplete = () => log.push('complete');",
    );
    assert_eq!(got, "true|pending|dup|ConstraintError|2|undefined|2|n|3|1,2,k|1,2|del|undefined|n|1|complete");
}

#[test]
fn key_generator_and_inline_keys() {
    let mut p = page();
    let got = run(
        &mut p,
        "db.createObjectStore('g', {keyPath: 'id', autoIncrement: true}); db.createObjectStore('o', {autoIncrement: true});",
        "const tx = db.transaction(['g', 'o'], 'readwrite'); const g = tx.objectStore('g'); const o = tx.objectStore('o'); \
         g.put({v: 'a'}).onsuccess = e => log.push(e.target.result); \
         g.put({id: 10, v: 'b'}).onsuccess = e => log.push(e.target.result); \
         g.put({v: 'c'}).onsuccess = e => log.push(e.target.result); \
         g.get(11).onsuccess = e => log.push(e.target.result.id, e.target.result.v); \
         try { g.put({v: 1}, 5) } catch (e) { log.push(e.name) } \
         try { g.put(5) } catch (e) { log.push(e.name) } \
         try { g.put({id: {}}) } catch (e) { log.push(e.name) } \
         o.add('x').onsuccess = e => log.push('o', e.target.result); \
         try { o.put('y', {}) } catch (e) { log.push(e.name) } \
         try { db.transaction('g').objectStore('g').put({}) } catch (e) { log.push(e.name) }",
    );
    assert_eq!(got, "DataError|DataError|DataError|DataError|ReadOnlyError|1|10|11|11|c|o|1");
}

#[test]
fn key_range_api() {
    let mut p = page();
    let got = run(
        &mut p,
        "",
        "const kr = IDBKeyRange.bound(1, 5, true, false); \
         log.push(kr.lower, kr.upper, kr.lowerOpen, kr.upperOpen, kr.includes(1), kr.includes(5), kr.includes(3)); \
         const o = IDBKeyRange.only('a'); log.push(o.lower, o.upper, o.includes('a')); \
         try { IDBKeyRange.bound(5, 1) } catch (e) { log.push(e.name) } \
         try { IDBKeyRange.only({}) } catch (e) { log.push(e.name) } \
         log.push(String(IDBKeyRange.upperBound(3).lower), Object.prototype.toString.call(o));",
    );
    assert_eq!(got, "1|5|true|false|false|true|true|a|a|true|DataError|DataError|undefined|[object IDBKeyRange]");
}

#[test]
fn index_cursor_walk_and_update() {
    let mut p = page();
    let got = run(
        &mut p,
        "const s = db.createObjectStore('p', {keyPath: 'id'}); s.createIndex('by_n', 'n'); \
         s.put({id: 1, n: 'b'}); s.put({id: 2, n: 'a'}); s.put({id: 3, n: 'b'}); \
         const ix = s.createIndex('by_tag', 'tags', {multiEntry: true}); \
         s.put({id: 4, n: 'c', tags: ['x', 'y']}); \
         log.push([...s.indexNames].join(), ix.multiEntry, ix.unique, ix.keyPath, ix.objectStore === s);",
        "const tx = db.transaction('p', 'readwrite'); const s = tx.objectStore('p'); const ix = s.index('by_n'); \
         log.push(ix === s.index('by_n')); \
         ix.getAllKeys('b').onsuccess = e => log.push(e.target.result.join()); \
         s.index('by_tag').count('y').onsuccess = e => log.push('tags', e.target.result); \
         const keys = []; const c = ix.openCursor(null, 'prev'); \
         c.onsuccess = e => { const cur = e.target.result; if (!cur) { log.push(keys.join()); return; } \
           keys.push(cur.key + cur.primaryKey); \
           if (cur.primaryKey === 2) cur.update({id: 2, n: 'z'}).onsuccess = u => log.push('upd', u.target.result, u.target.source === cur); \
           cur.continue(); }; \
         tx.oncomplete = () => { const t2 = db.transaction('p'); \
           t2.objectStore('p').index('by_n').openKeyCursor().onsuccess = e => { const cur = e.target.result; if (!cur) return; \
             log.push(cur.constructor.name, cur.key, cur.direction, typeof cur.value); \
             try { cur.update({}) } catch (x) { log.push(x.name) } \
             try { cur.advance(0) } catch (x) { log.push(x.name) } }; };",
    );
    assert_eq!(
        got,
        "by_n,by_tag|true|false|tags|true|true|1,3|tags|1|upd|2|true|c4,b3,b1,a2|IDBCursor|b|next|undefined|ReadOnlyError|TypeError"
    );
}

#[test]
fn records_and_unique_index_abort() {
    let mut p = page();
    let got = run(
        &mut p,
        "const s = db.createObjectStore('u'); s.put({e: 'a'}, 1); s.put({e: 'a'}, 2); \
         s.createIndex('e', 'e', {unique: true}); \
         tx.onabort = () => log.push('abort', tx.error.name, [...db.objectStoreNames].length);",
        "",
    );
    assert_eq!(got, "abort|ConstraintError|0");
    let got = run(
        &mut p,
        "const s = db.createObjectStore('r'); s.put('v1', 'a'); s.put('v2', 'b');",
        "const s = db.transaction('r').objectStore('r'); \
         s.getAllRecords({direction: 'prev', count: 1}).onsuccess = e => { const r = e.target.result[0]; \
           log.push(e.target.result.length, r.constructor.name, r.key, r.primaryKey, r.value); }; \
         s.getAll({query: IDBKeyRange.only('a')}).onsuccess = e => log.push(e.target.result.join()); \
         try { s.getAll({count: -1}) } catch (e) { log.push(e.name) }",
    );
    assert_eq!(got, "TypeError|1|IDBRecord|b|b|v2|v1");
}

#[test]
fn factory_cmp_key_order() {
    let mut p = page();
    let got = p
        .evaluate(
            "const c = (a, b) => indexedDB.cmp(a, b); \
             const r = [c(1, 1), c(1, 2), c(2, 1), c(1, 'a'), c('a', new Date(0)), c(new Date(0), 0), \
               c(new Uint8Array([1]), 'z'), c([1], new ArrayBuffer(1)), c([1, 2], [1]), c('a', 'b')]; \
             try { c({}, 1) } catch (e) { r.push(e.name, e.message) } \
             try { c(1, NaN) } catch (e) { r.push(e.name) } \
             r.join('|')",
        )
        .expect("cmp");
    assert_eq!(got, "0|-1|1|-1|1|1|1|1|1|-1|DataError|Failed to execute 'cmp' on 'IDBFactory': The parameter is not a valid key.|DataError");
}

/// Общая память: ключ — копия байт (Blink `CreateIDBKeyFromSimpleValue`), значение не
/// клонируется для хранения (Blink `GetSharedArrayBufferId`).
#[test]
fn shared_memory_key_and_value() {
    let mut p = page();
    let got = run(
        &mut p,
        "db.createObjectStore('s');",
        "const s = db.transaction('s', 'readwrite').objectStore('s'); \
         const whole = new WebAssembly.Memory({initial: 1, maximum: 1, shared: true}).buffer; \
         const view = new Uint8Array(whole, 4, 2); view.set([7, 8]); \
         for (const v of [whole, view, {a: view}]) { \
           try { s.put(v, 1); log.push('принято'); } catch (e) { log.push(e.name, e.message); } \
         } \
         log.push(indexedDB.cmp(whole, new Uint8Array(whole).slice())); \
         s.put('v', view); \
         s.get(new Uint8Array([7, 8])).onsuccess = e => log.push(e.target.result); \
         s.getAllKeys().onsuccess = e => log.push(e.target.result.map(k => k.constructor.name + new Uint8Array(k).join('.')).join());",
    );
    let refused = "DataCloneError|Failed to execute 'put' on 'IDBObjectStore': A SharedArrayBuffer can not be serialized for storage.";
    assert_eq!(got, format!("{refused}|{refused}|{refused}|0|v|ArrayBuffer7.8"));
}
