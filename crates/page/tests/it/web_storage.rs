//! `Storage` (HTML §12.2): `localStorage`/`sessionStorage` окна — методы, именованные свойства,
//! порядок ключей, квота, тождество объекта, пространства имён сессии и вкладки, `SecurityError`.
//! Ожидания таблицы — Chrome 157, сняты `./x chrome` теми же выражениями, каждое — на пустых
//! областях (`ls`/`ss` — `localStorage`/`sessionStorage`).
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, StorageNamespace, Url};

/// Страница без пространств имён: обе области свои у страницы.
fn load_at(url: &str) -> Page {
    load_in(url, None, None)
}

/// Страница с пространствами имён `localStorage` (сессии) и `sessionStorage` (вкладки).
fn load_in(url: &str, local: Option<&StorageNamespace>, session: Option<&StorageNamespace>) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL теста")),
        local_storage: local.cloned(),
        session_storage: session.cloned(),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_secs(5) });
    p
}

/// Строка JS в кавычках.
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Исход выражения на пустых областях: значение строкой или `Имя: сообщение`.
fn outcome(p: &mut Page, expr: &str) -> String {
    let src = format!(
        "(() => {{ const ls = localStorage, ss = sessionStorage; \
         for (const s of [ls, ss]) {{ for (const k of Reflect.ownKeys(s)) delete s[k]; s.clear(); }} \
         try {{ return String(eval({})); }} catch (e) {{ return e.name + ': ' + e.message; }} }})()",
        quote(expr)
    );
    p.evaluate(&src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const CASES: &[(&str, &str)] = &[
    ("(ls.setItem('a','1'), ls.setItem('b','2'), [ls.length, ls.getItem('a'), ls.getItem('z'), ls.key(0), ls.key(1), ls.key(5)].join())",
     "2,1,,a,b,"),
    ("(ls.setItem('a','1'), ls.removeItem('a'), ls.removeItem('a'), [ls.length, ls.getItem('a'), ls.key(0)].join())",
     "0,,"),
    ("(ls.setItem('a','1'), ls.clear(), [ls.length, ls.a].join())",
     "0,"),
    ("(ls.foo = 1, [typeof ls.foo, ls.foo, ls.getItem('foo'), 'foo' in ls, ls.hasOwnProperty('foo')].join())",
     "string,1,1,true,true"),
    ("(ls.foo = 1, [delete ls.foo, 'foo' in ls, ls.length, delete ls.nope].join())",
     "true,false,0,true"),
    ("(['b','a','zz','c','10','2','apple'].forEach(k => ls.setItem(k, 'v')), [Object.keys(ls).join('|'), Array.from({length: ls.length}, (_, i) => ls.key(i)).join('|')].join(' '))",
     "a|10|2|c|apple|zz|b a|10|2|c|apple|zz|b"),
    ("(ls.setItem('a','1'), (() => { const r = []; for (const k in ls) r.push(k); return r.join(); })())",
     "a,length,clear,getItem,key,removeItem,setItem"),
    // `Object.keys` с ключом `length` — в `DEBT_CASES`.
    ("(ls.setItem('getItem','2'), ls.setItem('length','5'), [typeof ls.getItem, ls.length, JSON.stringify(Object.getOwnPropertyDescriptor(ls, 'getItem')), 'getItem' in ls, Object.getOwnPropertyNames(ls).join('|')].join())",
     "function,2,,true,getItem|length"),
    ("(ls.getItem = 3, [typeof ls.getItem, Storage.prototype.getItem.call(ls, 'getItem'), ls.hasOwnProperty('getItem'), ls.length].join())",
     "number,,true,0"),
    ("(ls.length = 7, [ls.length, ls.hasOwnProperty('length'), Storage.prototype.getItem.call(ls, 'length')].join())",
     "0,false,"),
    // Дескриптор доступа у именованного сеттера: Blink — `kYes` без `false`, `TypeError` только
    // при `ShouldThrowOnError`.
    ("Object.defineProperty(ls, 'g', {get() {}}) === ls",
     "TypeError: Failed to set a named property 'g' on 'Storage': Accessor properties are not allowed."),
    ("[Reflect.defineProperty(ls, 'g', {get() {}}), Reflect.defineProperty(ls, 'h', {set(v) {}}), 'g' in ls, ls.length].join()",
     "true,true,false,0"),
    ("(Object.defineProperty(ls, 'd', {value: 4}), Reflect.defineProperty(ls, 'g', {get() {}}), [ls.getItem('d'), 'g' in ls].join())",
     "4,false"),
    ("(ls[0] = 'a', ls.setItem(1, 'b'), [ls[0], ls['1'], Object.keys(ls).join('|'), 0 in ls, ls.length].join())",
     "a,b,1|0,true,2"),
    ("(function () { 'use strict'; ls.x = 1; return [delete ls.x, delete ls.nope].join(); })()",
     "true,true"),
    ("(() => { ls.setItem('a', 'x'.repeat(5242879)); try { ls.setItem('b', ''); } catch (e) { return [e.constructor.name, e.name, e.code, e.message, e.quota, e.requested, e instanceof DOMException].join('|'); } })()",
     "QuotaExceededError|QuotaExceededError|22|Failed to execute 'setItem' on 'Storage': Setting the value of 'b' exceeded the quota.|||true"),
    ("(() => { ls.setItem('a', 'x'.repeat(5242879)); try { ls.big = 'y'; } catch (e) { return e.name + ':' + e.message; } })()",
     "QuotaExceededError:Failed to set a named property 'big' on 'Storage': Setting the value of 'big' exceeded the quota."),
    ("(() => { ls.setItem('a', 'x'.repeat(5242879)); ls.setItem('a', 'y'); ls.setItem('a', 'x'.repeat(5242879)); return ls.getItem('a').length; })()",
     "5242879"),
    ("[ls === localStorage, localStorage === window.localStorage, ss === sessionStorage, ls !== ss, Object.getPrototypeOf(ls) === Storage.prototype].join()",
     "true,true,true,true,true"),
    ("(ls.setItem('k', 'L'), ss.setItem('k', 'S'), [ls.getItem('k'), ss.getItem('k'), ls.length, ss.length].join())",
     "L,S,1,1"),
    ("ls.setItem('u')",
     "TypeError: Failed to execute 'setItem' on 'Storage': 2 arguments required, but only 1 present."),
    ("(ls.setItem('u', undefined), ls.setItem(null, null), ls.setItem({}, 1.5), [ls.u, ls.getItem('null'), ls['[object Object]'], ls.key(-1), ls.key(2 ** 32)].join())",
     "undefined,null,1.5,,null"),
    ("(ls.setItem('a', '1'), [Object.prototype.toString.call(ls), String(ls), JSON.stringify(ls), JSON.stringify(Object.getOwnPropertyDescriptor(ls, 'a'))].join(' '))",
     "[object Storage] [object Storage] {\"a\":\"1\"} {\"value\":\"1\",\"writable\":true,\"enumerable\":true,\"configurable\":true}"),
    ("(ls.setItem('a', '1'), ls.a = '2', ls.setItem('b', '3'), JSON.stringify(Object.entries(ls)))",
     "[[\"a\",\"2\"],[\"b\",\"3\"]]"),
    ("(ls.setItem('', 'e'), [ls.length, ls[''], ls.key(0) === '', '' in ls].join())",
     "1,e,true,true"),
    ("(ls.setItem('a', '1'), Object.freeze(ls))",
     "TypeError: Cannot freeze"),
    ("(ls.setItem('a', '1'), Object.isExtensible(ls) + ',' + Object.isFrozen(ls) + ',' + Object.preventExtensions(ls) === ls)",
     "TypeError: Cannot prevent extensions"),
    // Ключ `__proto__`: имя области не затеняет аксессор `Object.prototype` (видимость имён).
    ("(ls.setItem('__proto__', 'v'), [Object.keys(ls).join('|'), ls.__proto__ === Storage.prototype, ls.getItem('__proto__') + ls.length, JSON.stringify(Object.getOwnPropertyDescriptor(ls, '__proto__')), delete ls.__proto__, ls.length].join())",
     "__proto__,true,v1,,true,1"),
    ("(ls.setItem('__proto__', 'v'), JSON.stringify(ls))",
     "TypeError: Illegal invocation"),
    ("(ls.__proto__ = 1, [ls.__proto__ === Storage.prototype, ls.length, ls.getItem('__proto__'), Object.keys(ls).length].join())",
     "true,0,,0"),
    ("(() => { const p = {}; ls.__proto__ = p; const r = [Object.getPrototypeOf(ls) === p, Storage.prototype.getItem.call(ls, '__proto__'), Storage.prototype.key.call(ls, 0)].join(); Object.setPrototypeOf(ls, Storage.prototype); return r; })()",
     "true,,"),
];

/// Ожидания Chrome 157 (`./x chrome`), которых клей коллекций пока не даёт — долги в SPEC
/// `untra-web` (Storage) и `untra-js` (модуль `collection`).
const DEBT_CASES: &[(&str, &str)] = &[
    // `StorageArea::NamedPropertyQuery`: ключ `length` не свойство объекта для `Object.keys`,
    // `Object.entries`, распаковки и `JSON.stringify`.
    ("(ls.setItem('length', '5'), ls.setItem('a', '1'), [Object.keys(ls).join('|'), JSON.stringify(Object.entries(ls)), JSON.stringify({...ls}), JSON.stringify(ls)].join(' '))",
     "a [[\"a\",\"1\"]] {\"a\":\"1\"} {\"a\":\"1\"}"),
];

fn mismatches(p: &mut Page, cases: &[(&str, &str)]) -> Vec<String> {
    cases
        .iter()
        .filter_map(|(e, want)| {
            let got = outcome(p, e);
            (got != *want).then(|| format!("{e}\n  получено: {got}\n  ожидалось: {want}"))
        })
        .collect()
}

#[test]
fn storage_matches_chrome() {
    let mut p = load_at("http://storage-cases.test/");
    let bad = mismatches(&mut p, CASES);
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}

#[test]
#[ignore = "долг: SPEC untra-web (Storage) и untra-js (collection) — запрос атрибутов клея"]
fn storage_debts_match_chrome() {
    let mut p = load_at("http://storage-debts.test/");
    let bad = mismatches(&mut p, DEBT_CASES);
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}

/// `localStorage` — пространство имён сессии: общая область источника у страниц сессии (и на
/// других потоках), у другой сессии и у страницы без сессии — своя; другой источник — своя
/// область.
#[test]
fn local_storage_per_session() {
    let (a, b) = (StorageNamespace::new(), StorageNamespace::new());
    let mut p = load_in("http://storage-share.test/a", Some(&a), None);
    p.evaluate("localStorage.setItem('k', 'L')").unwrap();
    drop(p);
    let mut q = load_in("http://storage-share.test/b", Some(&a), None);
    assert_eq!(q.evaluate("localStorage.getItem('k')").unwrap(), "L");
    drop(q);
    let shared = a.clone();
    let other = std::thread::spawn(move || load_in("http://storage-share.test:80/c", Some(&shared), None).evaluate("localStorage.k").unwrap());
    assert_eq!(other.join().unwrap(), "L");
    let mut r = load_in("http://storage-share.test/", Some(&b), None);
    assert_eq!(r.evaluate("String(localStorage.getItem('k')) + localStorage.length").unwrap(), "null0");
    drop(r);
    let mut alone = load_at("http://storage-share.test/");
    assert_eq!(alone.evaluate("String(localStorage.getItem('k')) + localStorage.length").unwrap(), "null0");
    drop(alone);
    let mut s = load_in("https://storage-share.test/", Some(&a), None);
    assert_eq!(s.evaluate("String(localStorage.getItem('k')) + localStorage.length").unwrap(), "null0");
}

/// `sessionStorage` — пространство имён вкладки: значение переживает навигацию вкладки в том же
/// источнике, у другой вкладки и у другого источника — своё; `localStorage` с ним не смешан.
#[test]
fn session_storage_per_tab() {
    let (local, tab, other_tab) = (StorageNamespace::new(), StorageNamespace::new(), StorageNamespace::new());
    let mut p = load_in("http://storage-tab.test/form/1", Some(&local), Some(&tab));
    p.evaluate("sessionStorage.setItem('step', '1')").unwrap();
    drop(p);
    let mut q = load_in("http://storage-tab.test/form/2", Some(&local), Some(&tab));
    assert_eq!(q.evaluate("sessionStorage.getItem('step') + ',' + localStorage.getItem('step')").unwrap(), "1,null");
    drop(q);
    let mut r = load_in("http://storage-tab.test/form/2", Some(&local), Some(&other_tab));
    assert_eq!(r.evaluate("String(sessionStorage.getItem('step'))").unwrap(), "null");
    drop(r);
    let mut s = load_in("https://storage-tab.test/form/2", Some(&local), Some(&tab));
    assert_eq!(s.evaluate("String(sessionStorage.getItem('step'))").unwrap(), "null");
}

/// Непрозрачный источник: `SecurityError` геттера окна (тексты Blink `LocalDOMWindow`;
/// `data:` сверен с Chrome 157 в iframe `data:`).
#[test]
fn opaque_origin_throws_security_error() {
    let err = |p: &mut Page, name: &str| {
        p.evaluate(&format!("(() => {{ try {{ return String({name}); }} catch (e) {{ return e.name + ': ' + e.message; }} }})()"))
            .unwrap()
    };
    let mut d = load_at("data:text/html,x");
    assert_eq!(err(&mut d, "localStorage"), "SecurityError: Failed to read the 'localStorage' property from 'Window': Storage is disabled inside 'data:' URLs.");
    assert_eq!(err(&mut d, "sessionStorage"), "SecurityError: Failed to read the 'sessionStorage' property from 'Window': Storage is disabled inside 'data:' URLs.");
    assert_eq!(d.evaluate("'localStorage' in window && typeof Storage").unwrap(), "function");
    drop(d);
    let mut b = load_at("about:blank");
    assert_eq!(err(&mut b, "localStorage"), "SecurityError: Failed to read the 'localStorage' property from 'Window': Access is denied for this document.");
}
