//! Журнал консоли (`glue::set_console_sink`): метод, тип и текст аргументов после
//! подстановок формата V8 (JS страницы исполняется там же, где у `V8ValueStringBuilder`
//! инспектора V8: сверено с Chrome 157 без DevTools); методы — как `V8Console` инспектора V8 (счётчики, таймеры,
//! аргументы по умолчанию, стек); без приёмника — ничего.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;
use untra_js_core::glue::{self, ConsoleEntry};
use untra_js_core::v8::{self, PinScope};

fn eval(scope: &mut PinScope<'_, '_>, src: &str) -> String {
    let s = v8::String::new(scope, src).unwrap();
    let v = v8::Script::compile(scope, s, None).unwrap().run(scope).unwrap();
    v.to_rust_string_lossy(scope)
}

#[test]
fn sink_gets_method_and_text() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    let log: Rc<RefCell<Vec<(String, String, String)>>> = Rc::default();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        eval(s, "console.log('до приёмника')");
        let l = log.clone();
        glue::set_console_sink(s, Some(Box::new(move |_s: &mut PinScope<'_, '_>, e: ConsoleEntry| {
            l.borrow_mut().push((e.method.into(), e.kind.into(), e.text))
        })));
        eval(
            s,
            "globalThis.touched = 0;
             const o = { toString() { touched++; return 'x'; }, valueOf() { touched++; }, get a() { touched++; } };
             const p = new Proxy({}, { get() { touched++; }, getOwnPropertyDescriptor() { touched++; } });
             const a = [1, 'b', null, [2, 3]]; a.toString = a.join = () => { touched++; return 'A'; };
             console.log('a %s b', 7, 1.5, -0, 10n, true, undefined, null, Symbol('s'));
             console.warn(o, p, a, function f() {}, new (class K {})());
             console.error(); console.info('i'); console.debug('d'); console.table('t');
             String(touched)",
        );
        assert_eq!(eval(s, "String(touched)"), "0");
        glue::set_console_sink(s, None);
        eval(s, "console.log('после')");
    });
    let got = log.borrow().clone();
    // `console.error()` без аргументов записи не даёт (V8 `reportCall`).
    let want: Vec<(String, String, String)> = [
        ("log", "log", "a %s b 7 1.5 0 10n true undefined null Symbol(s)"),
        ("warn", "warning", "[object Object] [object Proxy] 1,b,,2,3 function f() {} [object Object]"),
        ("info", "info", "i"),
        ("debug", "debug", "d"),
        ("table", "table", "t"),
    ]
    .iter()
    .map(|(m, k, t)| (m.to_string(), k.to_string(), t.to_string()))
    .collect();
    assert_eq!(got, want);
}

#[test]
fn sink_survives_full_gc() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    let n: Rc<RefCell<usize>> = Rc::default();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        let c = n.clone();
        glue::set_console_sink(s, Some(Box::new(move |_s: &mut PinScope<'_, '_>, _e: ConsoleEntry| *c.borrow_mut() += 1)));
        for _ in 0..3 {
            eval(s, "globalThis.junk = []; for (let i = 0; i < 100000; i++) junk.push({ i }); junk = null; console.log('x')");
            untra_js::testing::collect_garbage(glue::cx(s));
        }
    });
    rt.scope(untra_js::testing::collect_garbage_precise);
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        eval(s, "console.log('y')");
    });
    drop(rt);
    assert_eq!(*n.borrow(), 4);
}

/// Запись приёмника для проверки методов `V8Console`.
#[derive(Debug)]
struct Got {
    method: String,
    kind: String,
    text: String,
    /// Число аргументов и первый — объект.
    args: (usize, bool),
    size: usize,
    stack: Vec<glue::StackFrame>,
    console_context: String,
}

fn run_methods(full_stack: bool, src: &str) -> Vec<Got> {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    let log: Rc<RefCell<Vec<Got>>> = Rc::default();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        let l = log.clone();
        glue::set_console_sink(
            s,
            Some(Box::new(move |s: &mut PinScope<'_, '_>, e: ConsoleEntry| {
                let first = e.args.first().is_some_and(|a| a.get(s).is_object());
                l.borrow_mut().push(Got {
                    method: e.method.into(),
                    kind: e.kind.into(),
                    text: e.text,
                    args: (e.args.len(), first),
                    size: e.size,
                    stack: e.stack,
                    console_context: e.console_context,
                });
            })),
        );
        glue::set_console_full_stack(s, full_stack);
        eval(s, src);
    });
    log.take()
}

#[test]
fn methods_follow_v8_console() {
    let got = run_methods(
        false,
        "console.count(); console.count('a'); console.count();
         console.countReset('zz'); console.countReset('a'); console.count('a');
         console.assert(false); console.assert(false, 'm', 2); console.assert(true, 'нет');
         console.group(); console.groupCollapsed('g'); console.groupEnd();
         console.time('t'); console.time('t'); console.timeEnd('t'); console.timeEnd('t');
         console.timeLog('u'); console.time('u'); console.timeLog('u', 5);
         console.profile('p'); console.profileEnd('p'); console.timeStamp('s');
         console.log(); console.dir(); console.trace();
         const c = console.context('ctx'); c.log('c'); c.count();
         console.clear(); console.count('a');",
    );
    let brief: Vec<(&str, &str, &str)> = got.iter().map(|g| (&*g.method, &*g.kind, &*g.text)).collect();
    let timed = |i: usize, label: &str| {
        let t = &got[i].text;
        let ms = t.strip_prefix(label).and_then(|t| t.split(' ').next()).and_then(|n| n.parse::<f64>().ok());
        assert!(ms.is_some_and(|ms| ms >= 0.0) && t.ends_with(" ms"), "{t}");
    };
    timed(11, "t: ");
    let want = [
        ("count", "count", "default: 1"),
        ("count", "count", "a: 1"),
        ("count", "count", "default: 2"),
        ("countReset", "warning", "Count for 'zz' does not exist"),
        ("count", "count", "a: 1"),
        ("assert", "assert", "console.assert"),
        ("assert", "assert", "m 2"),
        ("group", "startGroup", "console.group"),
        ("groupCollapsed", "startGroupCollapsed", "g"),
        ("groupEnd", "endGroup", "console.groupEnd"),
        ("time", "warning", "Timer 't' already exists"),
    ];
    assert_eq!(brief[..11], want);
    assert_eq!((brief[11].0, brief[11].1), ("timeEnd", "timeEnd"));
    let want = [
        ("timeEnd", "warning", "Timer 't' does not exist"),
        ("timeLog", "warning", "Timer 'u' does not exist"),
    ];
    assert_eq!(brief[12..14], want);
    assert_eq!((brief[14].0, brief[14].1), ("timeLog", "log"));
    assert!(brief[14].2.starts_with("u: ") && brief[14].2.ends_with(" ms 5"), "{}", brief[14].2);
    let want = [
        ("trace", "trace", "console.trace"),
        ("log", "log", "c"),
        ("count", "count", "default: 1"),
        ("clear", "clear", "console.clear"),
        ("count", "count", "a: 1"),
    ];
    assert_eq!(brief[15..], want);
    assert_eq!(got[14].args.0, 2);
    assert!(got[16].console_context.starts_with("ctx#"), "{:?}", got[16]);
    assert_eq!(got[16].console_context, got[17].console_context);
    assert_eq!(got[0].console_context, "");
}

#[test]
fn stack_and_args() {
    let src = "function inner() { console.log({ a: 1 }, 'x'); console.trace(); }
         function outer() { inner(); }
         outer();
         //# sourceURL=page.js";
    let short = run_methods(false, src);
    assert_eq!(short.len(), 2);
    assert_eq!(short[0].args, (2, true));
    assert!(short[0].size > 0);
    let top = glue::StackFrame {
        function_name: "inner".into(),
        script_id: short[0].stack[0].script_id,
        url: "page.js".into(),
        line: 0,
        column: 27,
    };
    assert_eq!(short[0].stack, [top]);
    let names: Vec<&str> = short[1].stack.iter().map(|f| &*f.function_name).collect();
    assert_eq!(names, ["inner", "outer", ""]);
    assert_eq!(short[1].stack[2].line, 2);
    let full = run_methods(true, src);
    let names: Vec<&str> = full[0].stack.iter().map(|f| &*f.function_name).collect();
    assert_eq!(names, ["inner", "outer", ""]);
}

/// Тексты записей скрипта.
fn texts(src: &str) -> Vec<String> {
    run_methods(false, src).into_iter().map(|g| g.text).collect()
}

/// Ожидания сняты с Chrome 157 (`--enable-logging`, без DevTools).
#[test]
fn text_follows_value_string_builder() {
    let got = texts(
        "const C = console.log;
         C(new TypeError('m'));
         class A extends Error { constructor(m) { super(m); this.name = 'A'; } } C(new A('q'));
         class B extends Error {} C(new B('q'));
         C(10n, Object(10n), new Number(-0), -0, new Boolean(false), new String('s'), Object(Symbol('y')), Symbol(), Symbol(''));
         C(/a/g, function f(a){return a}, class K{}, ()=>1);
         C(new (class K{}), [1,[2,[3,[4,null,undefined]]]], {}, new Map, Promise.resolve(), Object.create(null));
         const cyc = [1]; cyc.push(cyc, 2); C(cyc);
         C([1,,3]);
         C('%s|%s|%o', new Error('fmt'), { toString() { return 'ts'; } }, 1);
         C(String(new Date(0)) === 'x', new Date(NaN));
         C([new RangeError('r'), [new Error('e')]]);",
    );
    let want = [
        "TypeError: m",
        "A: q",
        "Error: q",
        "10n 10n 0 0 false s Symbol(y) Symbol() Symbol()",
        "/a/g function f(a){return a} class K{} ()=>1",
        "[object Object] 1,2,3,4,, [object Object] [object Map] [object Promise] [object Object]",
        "1,,2",
        "1,,3",
        "%s|%s|%o Error: fmt ts 1",
        "false Invalid Date",
        "RangeError: r,Error: e",
    ];
    assert_eq!(got, want);
}

/// Пределы `maxArrayItemsLimit` и `maxStackDepthLimit`: аргумент сверх предела — пусто
/// (сверено с Chrome 157).
#[test]
fn text_array_limits() {
    let got = texts(
        "console.log('b', new Array(10001), 'e');
         console.log(new Array(10000));
         let d = [1]; for (let i = 0; i < 32; i++) d = [d];
         console.log('d33', d); console.log('d34', [d]);",
    );
    assert_eq!(got, ["b  e", &",".repeat(9999), "d33 1", "d34 "]);
}

/// Сколько раз `console.error` вызывает JS страницы и какой текст даёт (Chrome 157 без
/// DevTools, счётчик страницы).
#[test]
fn page_code_runs_as_in_chrome() {
    let cases = [
        ("const e = new TypeError('m'); e.toString = () => hit('X'); return e", 1, "X"),
        ("return Object.defineProperty(new Error('m'), 'message', { get: () => hit('M') })", 1, "Error: M"),
        ("return Object.defineProperty(new Error('m'), 'name', { get: () => hit('N') })", 1, "N: m"),
        ("return Object.defineProperty(new Error('m'), 'stack', { get: () => hit('S') })", 0, "Error: m"),
        ("const e = new Error('m'); e[Symbol.toPrimitive] = () => hit('P'); return e", 1, "P"),
        ("return new (class A extends Error { toString() { return hit('A'); } })('m')", 1, "A"),
        ("const d = new Date(0); d.toString = () => hit('D'); return d", 1, "D"),
        ("const d = /a/g; d.toString = () => hit('D'); return d", 1, "D"),
        ("return Object.defineProperty(/a/g, 'source', { get: () => hit('D') })", 1, "/D/g"),
        ("const d = function () {}; d.toString = () => hit('D'); return d", 1, "D"),
        ("return { toString: () => hit('O') }", 0, "[object Object]"),
        ("return { get [Symbol.toStringTag]() { return hit('O'); } }", 1, "[object O]"),
        ("return Object.defineProperty([1], 0, { get: () => hit(1) })", 1, "1"),
        ("const a = [1]; a.toString = () => hit('A'); return a", 0, "1"),
        ("const e = new Error('m'); e.toString = () => hit('X'); return [e, [e]]", 2, "X,X"),
        ("return new Proxy({}, { get: () => hit(), getOwnPropertyDescriptor: () => hit() })", 0, "[object Proxy]"),
        ("return new Proxy([1], { get: (t, k) => hit(t[k]) })", 0, "[object Proxy]"),
        ("return new Proxy(function () {}, { get: (t, k) => hit(t[k]) })", 0, "[object Proxy]"),
        ("const n = new Number(1); n.valueOf = n.toString = () => hit('2'); return n", 0, "1"),
    ];
    for (body, calls, text) in cases {
        let got = texts(&format!(
            "let n = 0; const hit = v => {{ n++; return v; }};
             console.error((() => {{ {body} }})()); const m = n; console.log(m);"
        ));
        assert_eq!(got, [text.to_string(), calls.to_string()], "{body}");
    }
}

/// Исключение JS страницы: аргумент пуст, остальные на месте, страница его не видит; обход
/// идёт дальше, как у V8 (Chrome 157).
#[test]
fn page_exception_empties_argument() {
    let got = texts(
        "const C = console.log; let k = 0;
         const thr = new Error('m'); thr.toString = () => { throw 1; };
         C('a', thr, 'c'); C('a', [7, thr, 8], 'c');
         const cnt = new Error('z'); cnt.toString = () => { k++; return 'Z'; };
         const g = [0, cnt, cnt]; Object.defineProperty(g, 0, { get() { throw 1; } });
         C('g', g); C(k);
         k = 0; C('o', { get [Symbol.toStringTag]() { throw 1; }, toString() { k++; return 'f'; } }); C(k);
         const s = new Error('s'); s.toString = () => Symbol('x'); C('sym', s);
         const n = new Error('n'); n.toString = () => { C('inner'); return 'outer'; }; C(n);",
    );
    assert_eq!(got, ["a  c", "a  c", "g ", "1", "o ", "1", "sym ", "inner", "outer"]);
}

/// Бесконечная рекурсия `toString` → `console.log`: переполнение стека гасит построитель
/// текста, ни `toString`, ни вызвавший `console.log` его не видят, консоль работает дальше
/// (Chrome 157; глубина и там зависит от свободного стека).
#[test]
fn endless_recursion_is_not_visible() {
    let got = texts(
        "let n = 0, inside = 0, escaped = 0;
         const e = new Error('m');
         e.toString = () => { n++; try { console.log(e); } catch { inside++; } return 'R'; };
         try { console.log(e); } catch { escaped++; }
         console.log(n > 10, inside, escaped);
         const z = new Error('z'); z.toString = () => 'alive'; console.log(z);",
    );
    assert_eq!(got[got.len() - 2..], ["true 0 0", "alive"]);
    assert_eq!(got[got.len() - 3], "R");
}

/// Прерывание скрипта внутри `toString` (`TerminateExecution`, как у сторожа): текст
/// аргумента пуст, запись есть, изолят после снятия прерывания исполняет JS и консоль.
#[test]
fn termination_inside_to_string() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    let log: Rc<RefCell<Vec<String>>> = Rc::default();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        let l = log.clone();
        glue::set_console_sink(
            s,
            Some(Box::new(move |s: &mut PinScope<'_, '_>, e: ConsoleEntry| {
                if e.text == "in" {
                    s.terminate_execution();
                }
                l.borrow_mut().push(e.text);
            })),
        );
        let src = "const e = new Error('m'); e.toString = () => { console.log('in'); for (;;) {} }; console.log('a', e);";
        let src = v8::String::new(s, src).unwrap();
        let script = v8::Script::compile(s, src, None).unwrap();
        // Завершился ли сам скрипт, решает V8: прерывание поглощает `TryCatch` текста.
        let _ = script.run(s);
        s.cancel_terminate_execution();
        assert_eq!(eval(s, "console.log(new TypeError('после')); String(6 * 7)"), "42");
    });
    assert_eq!(*log.borrow(), ["in", "a ", "TypeError: после"]);
}
