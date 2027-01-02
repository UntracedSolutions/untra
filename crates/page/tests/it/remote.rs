//! Удалённые объекты (CDP `Runtime.evaluate`/`callFunctionOn`/`releaseObject`): дескриптор держит
//! тот же объект между вызовами, аргументы-дескрипторы и `this`, значения по значению как у V8
//! inspector, группы и снятие с контекстом (навигация кадра), изолированный мир.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{
    CallArg, ContextId, FrameId, LoadOptions, Page, Remote, RemoteError, RemoteId, RemoteObject, RemoteOptions, RunLimits,
    Url,
};

fn opts() -> LoadOptions {
    LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    }
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn load(html: &str) -> Page {
    let mut p = Page::load_with(html.as_bytes(), opts()).expect("загрузка");
    idle(&mut p);
    p
}

fn by_value() -> RemoteOptions {
    RemoteOptions { return_by_value: true, ..RemoteOptions::default() }
}

fn grouped(g: &str) -> RemoteOptions {
    RemoteOptions { group: Some(g.into()), ..RemoteOptions::default() }
}

fn object(r: Result<Remote, RemoteError>) -> RemoteObject {
    match r {
        Ok(Remote::Object(o)) => o,
        other => panic!("ожидался объект: {other:?}"),
    }
}

fn handle(p: &mut Page, ctx: ContextId, src: &str, o: &RemoteOptions) -> RemoteId {
    object(p.evaluate_remote(ctx, src, o)).handle
}

fn json(kind: &'static str, text: &str) -> Result<Remote, RemoteError> {
    Ok(Remote::Value { kind, json: text.into() })
}

fn failed(text: &str) -> Result<Remote, RemoteError> {
    Err(RemoteError::Failed(text.into()))
}

fn call(p: &mut Page, ctx: ContextId, this: Option<RemoteId>, f: &str, args: &[CallArg]) -> Result<Remote, RemoteError> {
    p.call_on(ctx, this, f, args, &by_value())
}

#[test]
fn same_object_between_calls() {
    let mut p = load("<!DOCTYPE html><body>");
    let ctx = p.main_context();
    let o = object(p.evaluate_remote(ctx, "({a: 1})", &RemoteOptions::default()));
    assert_eq!((o.kind, o.subtype, o.class_name.as_deref(), o.description.as_deref()), ("object", None, Some("Object"), Some("Object")));
    let h = o.handle;
    assert_eq!(call(&mut p, ctx, Some(h), "function (o) { return this === o && this.a }", &[CallArg::Handle(h)]), json("number", "1"));
    assert_eq!(
        call(&mut p, ctx, None, "function (o) { o.a++; window.kept = o; return this === window }", &[CallArg::Handle(h)]),
        json("boolean", "true")
    );
    assert_eq!(p.evaluate("kept.a").unwrap(), "2");
    assert_eq!(call(&mut p, ctx, None, "function (o) { return o === kept }", &[CallArg::Handle(h)]), json("boolean", "true"));
    // Держит дескриптор, не страница.
    let h = handle(&mut p, ctx, "(() => { const o = {v: 7}; window.wr = new WeakRef(o); return o })()", &RemoteOptions::default());
    p.collect_garbage_precise();
    assert_eq!(p.evaluate("String(wr.deref() && wr.deref().v)").unwrap(), "7");
    assert!(p.release(h));
    assert!(!p.release(h));
    p.collect_garbage_precise();
    assert_eq!(p.evaluate("String(wr.deref())").unwrap(), "undefined");
    assert_eq!(call(&mut p, ctx, Some(h), "function () { return 1 }", &[]), failed("Could not find object with given id"));
}

/// Движок в `untra-cli` живёт на потоке со стеком 64 МиБ (`tabs.rs::STACK`); глубина 1000 у
/// `toProtocolValue` в debug-сборке не умещается в 2 МиБ потока теста (на macOS кадры крупнее).
#[test]
fn call_arguments_and_values() {
    std::thread::Builder::new().stack_size(64 << 20).spawn(call_arguments_and_values_body).expect("поток").join().unwrap();
}

fn call_arguments_and_values_body() {
    let mut p = load("<!DOCTYPE html><body>");
    let ctx = p.main_context();
    let args = [
        CallArg::Json(r#"{"x": [1, "s"]}"#.into()),
        CallArg::Unserializable("NaN".into()),
        CallArg::Unserializable("-0".into()),
        CallArg::Unserializable("5n".into()),
        CallArg::Undefined,
    ];
    let f = "function (j, n, z, b, u) { return [j.x[1], Number.isNaN(n), Object.is(z, -0), typeof b, b + 1n === 6n, u === undefined, arguments.length] }";
    assert_eq!(call(&mut p, ctx, None, f, &args), json("object", r#"["s",true,true,"bigint",true,true,5]"#));
    // По значению — как V8 `toProtocolValue`: без `toJSON`, `undefined` в объекте пропущен, в
    // массиве — `null`, функция — объект своих перечислимых свойств, символьные ключи мимо.
    let v = p.evaluate_remote(
        ctx,
        "({a: 1, b: [1, undefined, NaN], c: {d: undefined}, f() {}, [Symbol()]: 1, t: {toJSON() { return 1 }}, s: 'q\"'})",
        &by_value(),
    );
    assert_eq!(v, json("object", r#"{"a":1,"b":[1,null,null],"c":{},"f":{},"t":{"toJSON":{}},"s":"q\""}"#));
    assert_eq!(p.evaluate_remote(ctx, "Symbol('s')", &by_value()), failed("Object couldn't be returned by value"));
    assert_eq!(p.evaluate_remote(ctx, "({s: Symbol()})", &by_value()), failed("Object couldn't be returned by value"));
    assert_eq!(p.evaluate_remote(ctx, "(() => { const a = {}; a.a = a; return a })()", &by_value()), failed("Object reference chain is too long"));
    // Примитивы — значением и без `return_by_value`.
    let d = RemoteOptions::default();
    assert_eq!(p.evaluate_remote(ctx, "null", &d), json("object", "null"));
    assert_eq!(p.evaluate_remote(ctx, "'a\\n'", &d), json("string", "\"a\\n\""));
    assert_eq!(p.evaluate_remote(ctx, "0.5", &d), json("number", "0.5"));
    assert_eq!(p.evaluate_remote(ctx, "undefined", &d), Ok(Remote::Undefined));
    assert_eq!(p.evaluate_remote(ctx, "-0", &d), Ok(Remote::Unserializable { kind: "number", text: "-0".into() }));
    assert_eq!(p.evaluate_remote(ctx, "-Infinity", &d), Ok(Remote::Unserializable { kind: "number", text: "-Infinity".into() }));
    assert_eq!(p.evaluate_remote(ctx, "2n ** 70n", &d), Ok(Remote::Unserializable { kind: "bigint", text: "1180591620717411303424n".into() }));
    assert_eq!(call(&mut p, ctx, None, "1 + 1", &[]), failed("Given expression does not evaluate to a function"));
    assert_eq!(call(&mut p, ctx, None, "function () {}", &[CallArg::Json("{".into())]), failed("Couldn't parse value object in call argument"));
}

#[test]
fn descriptions() {
    let mut p = load("<!DOCTYPE html><body><div id=x class='a b a'></div>");
    let ctx = p.main_context();
    let d = RemoteOptions::default();
    let mut desc = |src: &str| {
        let o = object(p.evaluate_remote(ctx, src, &d));
        (o.kind, o.subtype, o.class_name, o.description)
    };
    let s = |v: &str| Some(v.to_owned());
    assert_eq!(desc("[1, 2, 3]"), ("object", Some("array"), s("Array"), s("Array(3)")));
    assert_eq!(desc("document.getElementById('x')"), ("object", Some("node"), s("HTMLDivElement"), s("div#x.a.b")));
    assert_eq!(desc("document"), ("object", Some("node"), s("HTMLDocument"), s("#document")));
    assert_eq!(desc("document.doctype"), ("object", Some("node"), s("DocumentType"), s("<!DOCTYPE html>")));
    assert_eq!(desc("document.body.childNodes"), ("object", Some("array"), s("NodeList"), s("NodeList(1)")));
    assert_eq!(desc("document.getElementById('x').classList"), ("object", Some("array"), s("DOMTokenList"), s("DOMTokenList(2)")));
    assert_eq!(desc("new Map([[1, 2]])"), ("object", Some("map"), s("Map"), s("Map(1)")));
    assert_eq!(desc("new Uint8Array(4)"), ("object", Some("typedarray"), s("Uint8Array"), s("Uint8Array(4)")));
    assert_eq!(desc("Promise.resolve()"), ("object", Some("promise"), s("Promise"), s("Promise")));
    assert_eq!(desc("new Proxy([], {})"), ("object", Some("proxy"), s("Object"), s("Proxy(Array)")));
    assert_eq!(desc("Symbol('s')"), ("symbol", None, None, s("Symbol(s)")));
    assert_eq!(desc("(function f() {})"), ("function", None, s("Function"), None));
    let (kind, subtype, class, description) = desc("new TypeError('bad')");
    assert_eq!((kind, subtype, class.as_deref()), ("object", Some("error"), Some("TypeError")));
    let description = description.expect("описание ошибки");
    assert!(description.starts_with("TypeError: bad\n    at "), "{description}");
    let (_, subtype, _, description) = desc("new DOMException('m', 'NotFoundError')");
    assert_eq!((subtype, description.as_deref().map(|d| d.lines().next())), (Some("error"), Some(Some("NotFoundError: m"))));
}

#[test]
fn node_names_and_collection_lengths() {
    // Имя элемента — `TagQName` (Blink `descriptionForValueSubtype`): регистр как в дереве, с префиксом.
    let mut p = load("<!DOCTYPE html><body><svg><foreignObject id=f class=c></foreignObject></svg><p>");
    let ctx = p.main_context();
    let d = RemoteOptions::default();
    let desc = |p: &mut Page, src: &str| object(p.evaluate_remote(ctx, src, &d)).description;
    let s = |v: &str| Some(v.to_owned());
    assert_eq!(desc(&mut p, "document.getElementById('f')"), s("foreignObject#f.c"));
    assert_eq!(desc(&mut p, "document.querySelector('P')"), s("p"));
    assert_eq!(desc(&mut p, "document.createElementNS('http://www.w3.org/2000/svg', 's:clipPath')"), s("s:clipPath"));
    assert_eq!(desc(&mut p, "document.createElementNS('urn:x', 'Up')"), s("Up"));
    // Длина коллекции — из движка: подменённый геттер `length` страницы не исполняется.
    let hook = "for (const c of [NodeList, HTMLCollection, DOMTokenList]) Object.defineProperty(c.prototype, 'length', \
                { get() { globalThis.hits = (globalThis.hits || 0) + 1; return 7; } }); undefined";
    assert_eq!(p.evaluate_remote(ctx, hook, &by_value()), Ok(Remote::Undefined));
    assert_eq!(desc(&mut p, "document.body.childNodes"), s("NodeList(2)"));
    assert_eq!(desc(&mut p, "document.body.children"), s("HTMLCollection(2)"));
    assert_eq!(desc(&mut p, "document.getElementById('f').classList"), s("DOMTokenList(1)"));
    assert_eq!(p.evaluate_remote(ctx, "globalThis.hits === undefined", &by_value()), json("boolean", "true"));
}

#[test]
fn exceptions_and_promises() {
    let mut p = load("<!DOCTYPE html><body>");
    let ctx = p.main_context();
    let Err(RemoteError::Thrown(t)) = p.evaluate_remote(ctx, "\n  throw new Error('boom')", &grouped("g")) else { panic!("исключение") };
    assert_eq!((t.text.as_str(), t.line, t.column), ("Uncaught", 1, 2));
    let Remote::Object(e) = t.exception else { panic!("ошибка по дескриптору") };
    assert_eq!(e.subtype, Some("error"));
    assert!(e.description.as_deref().is_some_and(|d| d.starts_with("Error: boom\n")), "{e:?}");
    p.release_group("g");
    assert_eq!(p.remote_context(e.handle), None);
    let Err(RemoteError::Thrown(t)) = call(&mut p, ctx, None, "function () { throw 5 }", &[]) else { panic!("исключение") };
    assert_eq!((t.text.as_str(), t.exception), ("Uncaught", Remote::Value { kind: "number", json: "5".into() }));
    let wait = RemoteOptions { await_promise: true, return_by_value: true, group: None };
    assert_eq!(p.evaluate_remote(ctx, "new Promise(r => setTimeout(() => r({a: [1]}), 10))", &wait), json("object", r#"{"a":[1]}"#));
    assert_eq!(p.evaluate_remote(ctx, "({then(r) { r(5) }})", &wait), json("number", "5"));
    assert_eq!(p.evaluate_remote(ctx, "7", &wait), json("number", "7"));
    let Err(RemoteError::Thrown(t)) = p.evaluate_remote(ctx, "Promise.reject(new RangeError('no'))", &wait) else { panic!("отклонение") };
    assert_eq!(t.text, "Uncaught (in promise) RangeError: no");
    assert!(matches!(t.exception, Remote::Object(RemoteObject { subtype: Some("error"), .. })));
    let r = p.call_on(ctx, None, "async function (x) { await null; return x * 2 }", &[CallArg::Json("21".into())], &RemoteOptions::default());
    assert!(matches!(r, Ok(Remote::Object(RemoteObject { subtype: Some("promise"), .. }))), "{r:?}");
    assert_eq!(p.call_on(ctx, None, "async function (x) { await null; return x * 2 }", &[CallArg::Json("21".into())], &wait), json("number", "42"));
    // Ни одного необработанного отклонения странице.
    assert_eq!(p.errors().total, 0, "{:?}", p.errors().messages);
}

/// Место и стек синхронного броска; ожидания — съёмка Chrome 157 (`Runtime.evaluate` и
/// `Runtime.callFunctionOn` при включённом `Runtime`).
#[test]
fn thrown_place_and_stack() {
    let mut p = load("<!DOCTYPE html><body>");
    let ctx = p.main_context();
    let thrown = |r: Result<Remote, RemoteError>| {
        let Err(RemoteError::Thrown(t)) = r else { panic!("исключение: {r:?}") };
        let frames: Vec<_> = t.stack.iter().map(|f| (f.function_name.clone(), f.url.clone(), f.line, f.column)).collect();
        assert!(t.stack.iter().all(|f| f.script_id != "0"), "{t:?}");
        ((t.line, t.column), frames)
    };
    let source = "throw new TypeError(\"беда\")";
    // Без `Runtime.enable` V8 стек сообщения не собирает.
    assert_eq!(thrown(p.evaluate_remote(ctx, source, &grouped("g"))), ((0, 0), vec![]));
    p.set_runtime("s", true);
    assert_eq!(thrown(p.evaluate_remote(ctx, source, &grouped("g"))), ((0, 0), vec![(String::new(), String::new(), 0, 6)]));
    // Функция с адресом, как у Puppeteer (перевод строки в конце): съёмка Chrome 157 eval-stack/itog.md, п. 3.
    let f = "() => { throw new TypeError(\"беда\"); }\n//# sourceURL=pptr:evaluate;x.js\n";
    assert_eq!(thrown(call(&mut p, ctx, None, f, &[])), ((0, 9), vec![(String::new(), "pptr:evaluate;x.js".into(), 0, 15)]));
}

#[test]
fn groups_and_release() {
    let mut p = load("<!DOCTYPE html><body>");
    let ctx = p.main_context();
    let a = handle(&mut p, ctx, "({n: 'a'})", &grouped("g"));
    let b = handle(&mut p, ctx, "({n: 'b'})", &grouped("g"));
    let c = handle(&mut p, ctx, "({n: 'c'})", &grouped("other"));
    let free = handle(&mut p, ctx, "({n: 'free'})", &RemoteOptions::default());
    // Группа по умолчанию у вызова на объекте — группа `this`.
    let d = object(p.call_on(ctx, Some(a), "function () { return {n: this.n + 'd'} }", &[], &RemoteOptions::default())).handle;
    assert_ne!(d, a);
    p.release_group("g");
    for h in [a, b, d] {
        assert_eq!(p.remote_context(h), None);
        assert_eq!(call(&mut p, ctx, None, "function (o) { return o }", &[CallArg::Handle(h)]), failed("Could not find object with given id"));
    }
    assert_eq!(call(&mut p, ctx, Some(c), "function () { return this.n }", &[]), json("string", "\"c\""));
    assert_eq!(call(&mut p, ctx, Some(free), "function () { return this.n }", &[]), json("string", "\"free\""));
    p.release_group("");
    assert_eq!(p.remote_context(free), Some(ctx));
    // Номера не повторяются.
    let e = handle(&mut p, ctx, "({})", &RemoteOptions::default());
    assert!(e > d);
}

#[test]
fn navigation_drops_frame_handles() {
    let mut p = load("<!DOCTYPE html><body><iframe id=f srcdoc='<p>one</p>'></iframe>");
    let frame = p.enable_context_events().into_iter().map(|c| c.frame).find(|f| *f != FrameId::MAIN).expect("кадр");
    let fctx = p.enable_context_events().into_iter().find(|c| c.frame == frame && c.world.is_none()).expect("контекст кадра").id;
    let h = handle(&mut p, fctx, "(() => { const o = {v: 1}; parent.wr = new WeakRef(o); return o })()", &RemoteOptions::default());
    let main = p.main_context();
    let top = handle(&mut p, main, "document.body", &RemoteOptions::default());
    assert_eq!(p.remote_context(h), Some(fctx));
    p.evaluate("document.getElementById('f').srcdoc = '<p>two</p>'").unwrap();
    idle(&mut p);
    assert_eq!(p.remote_context(h), None);
    assert_eq!(p.remote_context(top), Some(main));
    assert_eq!(p.call_on(fctx, None, "function () {}", &[], &by_value()), failed("Cannot find context with specified id"));
    p.collect_garbage_precise();
    assert_eq!(p.evaluate("String(wr.deref())").unwrap(), "undefined");
}

#[test]
fn isolated_world_handles() {
    let mut p = load("<!DOCTYPE html><body><p id=x>t</p>");
    let main = p.main_context();
    let w = p.create_isolated_world(FrameId::MAIN, "util", true).expect("мир");
    let wx = object(p.evaluate_remote(w, "window.mark = 1; document.getElementById('x')", &RemoteOptions::default()));
    assert_eq!((wx.subtype, wx.description.as_deref()), (Some("node"), Some("p#x")));
    let mx = handle(&mut p, main, "document.getElementById('x')", &RemoteOptions::default());
    assert_eq!(p.remote_context(wx.handle), Some(w));
    assert_eq!(
        call(&mut p, main, None, "function (o) { return o }", &[CallArg::Handle(wx.handle)]),
        failed("Argument should belong to the same JavaScript world as target object")
    );
    assert_eq!(call(&mut p, main, Some(wx.handle), "function () { return 1 }", &[]), failed("Could not find object with given id"));
    // Без `this` — глобальный объект мира; обёртки мира свои, узел тот же.
    assert_eq!(
        call(&mut p, w, Some(wx.handle), "function () { return this === document.getElementById('x') && window.mark === 1 && this.textContent }", &[]),
        json("string", "\"t\"")
    );
    assert_eq!(call(&mut p, w, None, "function () { return this.mark }", &[]), json("number", "1"));
    assert_eq!(call(&mut p, main, Some(mx), "function () { return typeof window.mark + this.id }", &[]), json("string", "\"undefinedx\""));
}
