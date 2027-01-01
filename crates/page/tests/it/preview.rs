//! Превью и свойства удалённых объектов (CDP `Runtime.ObjectPreview`, `Runtime.getProperties`), аргументы
//! `console.*` с превью (`V8ConsoleMessage::wrapArguments`) и выключенные скрипты (`Emulation.setScriptExecutionDisabled`).
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{
    Emulation, LoadOptions, ObjectPreview, Page, PropertyPreview, PropertyQuery, Remote, RemoteError, RemoteObject, RemoteOptions,
    RunLimits, Url,
};

fn opts() -> LoadOptions {
    LoadOptions { virtual_time: true, url: Some(Url::parse("https://a.test/page.html").expect("URL теста")), ..LoadOptions::DEFAULT }
}

fn load_with(html: &str, o: LoadOptions) -> Page {
    let mut p = Page::load_with(html.as_bytes(), o).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn object(r: Result<Remote, RemoteError>) -> RemoteObject {
    match r {
        Ok(Remote::Object(o)) => o,
        other => panic!("ожидался объект: {other:?}"),
    }
}

fn preview_of(p: &mut Page, src: &str) -> ObjectPreview {
    let ctx = p.main_context();
    *object(p.evaluate_remote_preview(ctx, src, &RemoteOptions::default(), true)).preview.expect("превью")
}

fn prop(name: &str, kind: &'static str, value: &str) -> PropertyPreview {
    PropertyPreview { name: name.into(), kind, value: Some(value.into()), value_preview: None, subtype: None }
}

/// Строки длиннее 100 единиц сокращаются посередине, свойства-геттеры встроенных объектов (`synthetic`) идут
/// значением, `length` массива — нет; символы-ключи и функции.
#[test]
fn object_preview_rules() {
    let mut p = load_with("<!DOCTYPE html>", opts());
    let long = preview_of(&mut p, "({s: 'a'.repeat(60) + 'b'.repeat(60)})");
    let v = long.properties[0].value.as_deref().unwrap();
    assert_eq!(v.encode_utf16().count(), 100, "{v}");
    assert!(v.starts_with("aaaa") && v.ends_with("bbbb") && v.contains('…'), "{v}");
    let arr = preview_of(&mut p, "[1, 'x']");
    assert_eq!(arr.description.as_deref(), Some("Array(2)"));
    assert_eq!(arr.properties, vec![prop("0", "number", "1"), prop("1", "string", "x")]);
    let f = preview_of(&mut p, "({f() {}, [Symbol('k')]: 1})");
    assert_eq!(f.properties, vec![prop("f", "function", ""), prop("Symbol(k)", "number", "1")]);
    // Обёртка строки: индексы и `length` не дублируются в превью (`skipIndex`/`blocklist` V8).
    let s = preview_of(&mut p, "new String('ab')");
    assert!(s.properties.iter().all(|q| q.name != "0" && q.name != "length"), "{s:?}");
    let set = preview_of(&mut p, "new Set([1, 2, 3, 4, 5, 6])");
    let entries = set.entries.expect("записи Set");
    assert_eq!((entries.len(), set.overflow), (5, true));
    assert!(entries.iter().all(|e| e.key.is_none()));
}

/// Правила `value-mirror.cc`: `constructor` в превью не входит (блок-лист `getPropertiesForPreview`), Promise
/// даёт `[[PromiseState]]`/`[[PromiseResult]]`, прочие объекты — без внутренних свойств, записи коллекции
/// тратят те же счётчики, что их владелец.
#[test]
fn preview_blocklist_internal_and_shared_limits() {
    let mut p = load_with("<!DOCTYPE html>", opts());
    let c = preview_of(&mut p, "({constructor: 1, x: 2})");
    assert_eq!(c.properties, vec![prop("x", "number", "2")]);
    let pr = preview_of(&mut p, "Promise.resolve(7)");
    let names: Vec<&str> = pr.properties.iter().map(|q| q.name.as_str()).collect();
    assert_eq!(names, ["[[PromiseState]]", "[[PromiseResult]]"], "{pr:?}");
    let m = preview_of(&mut p, "new Map([[1, {a: 1, b: 2, c: 3, d: 4, e: 5, f: 6}]])");
    let entries = m.entries.clone().expect("записи");
    let e = &entries[0];
    // `size` (встроенный геттер) уже занял один из 5 счётчиков имён.
    assert_eq!(e.value.properties.len(), 4, "{m:?}");
    assert!(e.value.overflow);
}

/// Свойства по цепочке прототипов, аксессоры, исключение геттера — не значение, внутренние свойства прокси.
#[test]
fn get_properties_chain_and_internal() {
    let mut p = load_with("<!DOCTYPE html>", opts());
    let ctx = p.main_context();
    let h = object(p.evaluate_remote(ctx, "Object.create({inherited: 1}, {own: {value: 2, enumerable: true}})", &RemoteOptions::default())).handle;
    let all = p.get_properties(h, PropertyQuery::default()).unwrap();
    let names: Vec<&str> = all.result.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(&names[..2], ["own", "inherited"], "{names:?}");
    assert!(names.contains(&"hasOwnProperty") && names.contains(&"__proto__"), "{names:?}");
    let own = &all.result[0];
    assert_eq!((own.writable, own.configurable, own.enumerable, own.is_own), (Some(false), false, true, true));
    let own_only = p.get_properties(h, PropertyQuery { own: true, ..PropertyQuery::default() }).unwrap();
    assert_eq!(own_only.result.len(), 1);
    let proto: Vec<&str> = own_only.internal.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(proto, ["[[Prototype]]"]);

    let px = object(p.evaluate_remote(ctx, "new Proxy({a: 1}, {})", &RemoteOptions::default())).handle;
    let props = p.get_properties(px, PropertyQuery { own: true, ..PropertyQuery::default() }).unwrap();
    assert!(props.result.is_empty(), "{:?}", props.result);
    // `[[Handler]]` — долг (SPEC): `v8::Proxy::GetHandler` не выведен крейтом `untra-js-core`.
    let names: Vec<&str> = props.internal.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["[[Target]]", "[[IsRevoked]]"]);
    assert_eq!(props.internal[1].value, Remote::Value { kind: "boolean", json: "false".into() });
}

/// Аргументы записи консоли: с превью и без; `console.table` с объектом — один аргумент, столбцы по второму.
#[test]
fn console_args_with_preview_and_table() {
    let mut p = load_with("<!DOCTYPE html><script>console.log('t', {a: 1}); console.table({r: {a: 1, b: 2}}, 'b')</script>", opts());
    let log = p.console_log();
    let (plain, table) = (log[0].seq, log[1].seq);
    let args = p.console_args_preview(plain, true).unwrap();
    assert_eq!(args[0], Remote::Value { kind: "string", json: "\"t\"".into() });
    let Remote::Object(o) = &args[1] else { panic!("{args:?}") };
    assert_eq!(o.preview.as_ref().unwrap().properties, vec![prop("a", "number", "1")]);
    let Remote::Object(o) = &p.console_args(plain).unwrap()[1] else { panic!() };
    assert!(o.preview.is_none());
    let args = p.console_args_preview(table, true).unwrap();
    assert_eq!(args.len(), 1, "{args:?}");
    let Remote::Object(t) = &args[0] else { panic!("{args:?}") };
    let row = &t.preview.as_ref().unwrap().properties[0];
    assert_eq!(row.name, "r");
    assert_eq!(row.value_preview.as_ref().unwrap().properties, vec![prop("b", "number", "2")]);
    // Без превью у `console.table` — оба аргумента как есть.
    assert_eq!(p.console_args(table).unwrap().len(), 2);
}

/// `console.table` по ожиданию `runtime-console-basic-functions-expected.txt` (Blink web_tests): объект с
/// примитивами — один аргумент, превью `object`, без `overflow`, свойства `a`, `b` в порядке объекта.
#[test]
fn console_table_primitives_expected() {
    let mut p = load_with("<!DOCTYPE html><script>console.table({a: 3, b: 'hello'})</script>", opts());
    let seq = p.console_log()[0].seq;
    let args = p.console_args_preview(seq, true).unwrap();
    assert_eq!(args.len(), 1, "{args:?}");
    let Remote::Object(o) = &args[0] else { panic!("{args:?}") };
    assert_eq!((o.class_name.as_deref(), o.description.as_deref()), (Some("Object"), Some("Object")));
    let pv = o.preview.as_ref().expect("превью");
    assert_eq!((pv.description.as_deref(), pv.overflow), (Some("Object"), false));
    assert_eq!(pv.properties, vec![prop("a", "number", "3"), prop("b", "string", "hello")]);
}

/// Второй аргумент `console.table` (`V8ConsoleMessage::wrapArguments`): строка — один столбец, массив —
/// столбцы по порядку массива, нестроки в массиве пропускаются, не строка и не массив — без отбора.
#[test]
fn console_table_columns_forms() {
    let src = "const t = {r: {a: 1, b: 2, c: 3}};\
        console.table(t, 'c'); console.table(t, ['c', 'a']); console.table(t, ['b', 7, null, {}]);\
        console.table(t, 5); console.table(t, {x: 1}); console.table(t, []); console.table(t, ['c', 'a', 'c']);";
    let mut p = load_with(&format!("<!DOCTYPE html><script>{src}</script>"), opts());
    let seqs: Vec<u64> = p.console_log().iter().map(|m| m.seq).collect();
    assert_eq!(seqs.len(), 7);
    let cols = |p: &mut Page, seq: u64| -> Vec<String> {
        let args = p.console_args_preview(seq, true).unwrap();
        let Remote::Object(t) = &args[0] else { panic!("{args:?}") };
        let row = &t.preview.as_ref().unwrap().properties[0];
        row.value_preview.as_ref().unwrap().properties.iter().map(|q| q.name.clone()).collect()
    };
    assert_eq!(cols(&mut p, seqs[0]), ["c"]);
    assert_eq!(cols(&mut p, seqs[1]), ["c", "a"]);
    assert_eq!(cols(&mut p, seqs[2]), ["b"]);
    assert_eq!(cols(&mut p, seqs[3]), ["a", "b", "c"]);
    assert_eq!(cols(&mut p, seqs[4]), ["a", "b", "c"]);
    assert_eq!(cols(&mut p, seqs[5]), ["a", "b", "c"]);
    // `wrapTable`: повторы имён столбцов отбрасываются (`columnSet`).
    assert_eq!(cols(&mut p, seqs[6]), ["c", "a"]);
}

/// Скрипты выключены с загрузки: скрипт разметки и обработчик-атрибут не исполняются, `noscript` — разметка;
/// включение действует на следующие скрипты.
#[test]
fn script_execution_disabled() {
    let html = "<!DOCTYPE html><body onload=\"window.loaded = 1\"><script>window.ran = 1</script><noscript><p>n</p></noscript></body>";
    let off = Emulation { script_disabled: true, ..Emulation::NONE };
    let mut p = load_with(html, LoadOptions { emulation: Some(off), ..opts() });
    let probe = "[typeof window.ran, typeof window.loaded, document.querySelector('noscript').children.length].join()";
    assert_eq!(p.evaluate(probe).unwrap(), "undefined,undefined,1");
    p.set_script_execution_disabled(false);
    p.evaluate("const s = document.createElement('script'); s.textContent = 'window.late = 2'; document.body.append(s)").unwrap();
    assert_eq!(p.evaluate("String(window.late)").unwrap(), "2");
    drop(p);
    let mut on = load_with(html, opts());
    assert_eq!(on.evaluate(probe).unwrap(), "number,number,0");
}
