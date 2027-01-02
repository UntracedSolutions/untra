//! `exceptionDetails` команд `Runtime.evaluate` и `Runtime.callFunctionOn`: место, скрипт и стек (V8
//! `InjectedScript::createExceptionDetails`, `ProtocolPromiseHandler::catchCallback`). Ожидания — съёмка Chrome 157
//! chrome-t1.txt, строки `on`; имя случая — в таблице. Миры, кадры и превью — съёмка
//! eval-stack (raw.json, itog.md). Чего в съёмках нет, помечено.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{ContextId, FrameId, LoadOptions, Page, Remote, RemoteError, RemoteOptions, RunLimits, Thrown, Url};

fn load(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p.set_runtime("s", true);
    p
}

/// Команда, исход которой Chrome описал.
#[derive(Clone, Copy, Debug)]
enum Do {
    Eval(&'static str),
    Call(&'static str),
}

fn thrown(p: &mut Page, ctx: ContextId, what: Do) -> Thrown {
    let opts = RemoteOptions { await_promise: matches!(what, Do::Eval(_)), ..RemoteOptions::default() };
    let r = match what {
        Do::Eval(source) => p.evaluate_remote(ctx, source, &opts),
        Do::Call(function) => p.call_on(ctx, None, function, &[], &opts),
    };
    match r {
        Err(RemoteError::Thrown(t)) => *t,
        other => panic!("{what:?}: ожидалось исключение: {other:?}"),
    }
}

/// Кадры: функция, адрес, строка, столбец.
fn frames(t: &Thrown) -> Vec<(&str, &str, u32, u32)> {
    t.stack.iter().map(|f| (f.function_name.as_str(), f.url.as_str(), f.line, f.column)).collect()
}

fn number(id: Option<&String>) -> u32 {
    id.and_then(|i| i.parse().ok()).unwrap_or_else(|| panic!("номер скрипта: {id:?}"))
}

/// Вложенный кадр и его главный мир.
fn child(p: &mut Page) -> (FrameId, ContextId) {
    p.enable_context_events().iter().find(|c| c.frame != FrameId::MAIN).map(|c| (c.frame, c.id)).expect("вложенный кадр")
}

type Case = (&'static str, Do, (i32, i32), &'static [(&'static str, &'static str, u32, u32)]);

/// Бросок и отклонение в одном скрипте: номер у каждого нового исходника новый, у места и кадров — общий.
#[test]
fn place_script_and_stack() {
    let cases: &[Case] = &[
        ("error", Do::Eval("throw new Error('беда')"), (0, 0), &[("", "", 0, 6)]),
        ("error-named", Do::Eval("\n  throw new Error('беда')\n//# sourceURL=named.js"), (1, 2), &[("", "named.js", 1, 8)]),
        ("number", Do::Eval("throw 42"), (0, 0), &[("", "", 0, 0)]),
        (
            "number-in-function",
            Do::Eval("function thrower() {\n  throw 42;\n}\nthrower();\n//# sourceURL=num.js"),
            (1, 2),
            &[("thrower", "num.js", 1, 2), ("", "num.js", 3, 0)],
        ),
        ("object", Do::Eval("throw {a: 1}"), (0, 0), &[("", "", 0, 0)]),
        ("syntax", Do::Eval("let a = ;"), (0, 8), &[]),
        ("syntax-named", Do::Eval("1;\n  let a = ;\n//# sourceURL=syn.js"), (1, 10), &[]),
        ("syntax-constructed", Do::Eval("throw new SyntaxError('своя')"), (0, 0), &[("", "", 0, 6)]),
        ("native-type", Do::Eval("null.x"), (0, 5), &[("", "", 0, 5)]),
        ("stack-changed", Do::Eval("var e2 = new Error('стёрт'); e2.stack = 'нет'; throw e2"), (0, 47), &[("", "", 0, 9)]),
        ("call-number", Do::Call("function f() { throw 42 }"), (0, 16), &[("f", "", 0, 16)]),
        ("call-syntax", Do::Call("() => { let a = ; }"), (0, 17), &[]),
        ("rejected-error", Do::Eval("Promise.reject(new RangeError('нет'))"), (1, 16), &[("", "", 0, 15)]),
        ("rejected-async", Do::Eval("(async () => { throw new Error('в async') })()"), (1, 22), &[("", "", 0, 21), ("", "", 0, 44)]),
    ];
    let mut p = load("<!DOCTYPE html><body>");
    let ctx = p.main_context();
    let mut last = 0;
    for (name, what, place, stack) in cases {
        let t = thrown(&mut p, ctx, *what);
        assert_eq!(((t.line, t.column), frames(&t).as_slice()), (*place, *stack), "{name}");
        let script = number(t.script_id.as_ref());
        assert!(script > last, "{name}: {script} после {last}");
        assert!(t.stack.iter().all(|f| f.script_id == script.to_string()), "{name}: {t:?}");
        last = script;
    }
}

/// Место — где бросили, стек — где создали: у сохранённой, вызванной и переброшенной ошибки они в разных скриптах.
#[test]
fn stack_belongs_to_the_thrown_error() {
    let mut p = load("<!DOCTYPE html><body>");
    let ctx = p.main_context();
    let define = |p: &mut Page, source: &str| {
        p.evaluate_remote(ctx, source, &RemoteOptions::default()).expect("определение");
    };
    define(&mut p, "function make() {\n  return new Error('там');\n}\nvar saved = make(); 0\n//# sourceURL=made.js");
    let t = thrown(&mut p, ctx, Do::Eval("function rethrow() {\n\n    throw saved;\n}\nrethrow();\n//# sourceURL=thrown.js"));
    assert_eq!(((t.line, t.column), frames(&t)), ((2, 4), vec![("make", "made.js", 1, 9), ("", "made.js", 3, 12)]), "thrown-saved");
    let made = number(Some(&t.stack[0].script_id));
    assert!(made < number(t.script_id.as_ref()) && t.stack[1].script_id == t.stack[0].script_id, "{t:?}");

    let t = thrown(&mut p, ctx, Do::Eval("\n throw make();\n//# sourceURL=now.js"));
    assert_eq!(((t.line, t.column), frames(&t)), ((1, 1), vec![("make", "made.js", 1, 9), ("", "now.js", 1, 7)]), "thrown-made-now");
    assert_eq!((number(Some(&t.stack[0].script_id)), Some(&t.stack[1].script_id)), (made, t.script_id.as_ref()), "{t:?}");

    define(&mut p, "function boom() { throw new Error('далеко') }\n0\n//# sourceURL=boom.js");
    let t = thrown(&mut p, ctx, Do::Eval("\n\nboom()\n//# sourceURL=calls.js"));
    assert_eq!(((t.line, t.column), frames(&t)), ((0, 18), vec![("boom", "boom.js", 0, 24), ("", "calls.js", 2, 0)]), "calls-elsewhere");
    assert_eq!(t.script_id.as_ref(), Some(&t.stack[0].script_id), "{t:?}");

    let t = thrown(&mut p, ctx, Do::Eval("try { boom() } catch (e) {\n  throw e;\n}\n//# sourceURL=again.js"));
    assert_eq!(((t.line, t.column), frames(&t)), ((1, 2), vec![("boom", "boom.js", 0, 24), ("", "again.js", 0, 6)]), "rethrown");
    assert_eq!(t.script_id.as_ref(), Some(&t.stack[1].script_id), "{t:?}");

    // Отклонение сохранённой ошибкой: и место, и скрипт — создания.
    let t = thrown(&mut p, ctx, Do::Eval("Promise.reject(saved)"));
    assert_eq!(((t.line, t.column), frames(&t)), ((2, 10), vec![("make", "made.js", 1, 9), ("", "made.js", 3, 12)]), "rejected-saved");
    assert_eq!(number(t.script_id.as_ref()), made, "{t:?}");
}

/// Скрипта нет: у встроенной функции — номер пустого скрипта V8 и место −1, у отклонения без кадров — ни номера, ни места.
#[test]
fn no_script_no_stack() {
    let mut p = load("<!DOCTYPE html><body>");
    let ctx = p.main_context();
    for f in ["Symbol.prototype.toString", "Array.prototype.reduce"] {
        let t = thrown(&mut p, ctx, Do::Call(f));
        assert_eq!((t.line, t.column, t.script_id.as_deref(), t.stack.len()), (-1, -1, Some("1"), 0), "{f}");
    }
    for source in [
        "Promise.reject(42)",
        "(async () => { throw 42 })()",
        "new Promise((_, no) => setTimeout(() => no(42), 10))",
        "Promise.resolve().then(Symbol.prototype.toString)",
    ] {
        let t = thrown(&mut p, ctx, Do::Eval(source));
        assert_eq!((t.line, t.column, t.script_id.as_deref(), t.stack.len()), (0, 0, None, 0), "{source}");
    }
}

/// Главный и изолированный миры, iframe и его изолированный мир отвечают одинаково: место, кадры и номер скрипта. Снято в
/// Chrome 157 (captures/eval-stack/itog.md, п. 1); iframe — только в том же процессе, отдельный процесс не снят. Номер
/// у одного исходника один во всех мирах и кадрах (кеш компиляции V8 общий на изолят), у синтаксической ошибки — каждый
/// раз новый. Перед каждым броском бросает главный мир: чужой стек виден по имени функции.
#[test]
fn worlds_and_frames_have_their_own_stack() {
    let cases: &[Case] = &[
        (
            "number-in-function",
            Do::Eval("function thrower() {\n  throw 42;\n}\nthrower();\n//# sourceURL=num.js"),
            (1, 2),
            &[("thrower", "num.js", 1, 2), ("", "num.js", 3, 0)],
        ),
        ("syntax", Do::Eval("let a = ;"), (0, 8), &[]),
        ("call-number", Do::Call("function f() { throw 42 }"), (0, 16), &[("f", "", 0, 16)]),
        ("rejected-error", Do::Eval("Promise.reject(new RangeError('нет'))"), (1, 16), &[("", "", 0, 15)]),
    ];
    let mut p = load("<!DOCTYPE html><body><iframe srcdoc='<p>t</p>'></iframe>");
    let main = p.main_context();
    let (frame, inner) = child(&mut p);
    let world = p.create_isolated_world(FrameId::MAIN, "util", true).expect("мир");
    let frame_world = p.create_isolated_world(frame, "util", true).expect("мир кадра");
    // Номера: предшествующий бросок, затем случаи по порядку — как их дал первый мир.
    let mut first: Vec<u32> = Vec::new();
    let mut last = 0;
    for (at, ctx) in [("главный", main), ("мир", world), ("кадр", inner), ("мир кадра", frame_world)] {
        for (i, (name, what, place, stack)) in cases.iter().enumerate() {
            let before = thrown(&mut p, main, Do::Eval("function other() { throw 1 }\n\nother()"));
            assert_eq!(frames(&before), [("other", "", 0, 19), ("", "", 2, 0)], "{at}: {name}");
            let t = thrown(&mut p, ctx, *what);
            assert_eq!(((t.line, t.column), frames(&t).as_slice()), (*place, *stack), "{at}: {name}");
            let script = number(t.script_id.as_ref());
            assert!(t.stack.iter().all(|f| f.script_id == script.to_string()), "{at}: {name}: {t:?}");
            let other = number(before.script_id.as_ref());
            if first.is_empty() {
                first.push(other);
            }
            assert_eq!(other, first[0], "{at}: {name}: предшествующий бросок");
            if ctx == main {
                assert!(!first.contains(&script), "{at}: {name}: {script} в {first:?}");
                first.push(script);
            } else if *name == "syntax" {
                assert!(script > last, "{at}: {name}: {script} после {last}");
            } else {
                assert_eq!(script, first[i + 1], "{at}: {name}");
            }
            last = last.max(script);
        }
    }
}

/// Бросок через границу кадров одного источника: стек — из скриптов обоих кадров, место и его скрипт — где брошено.
/// Снято в Chrome 157 (captures/eval-stack/itog.md, п. 2); iframe в том же процессе.
#[test]
fn throw_across_the_frame_border() {
    let mut p = load("<!DOCTYPE html><body><iframe srcdoc='<p>t</p>'></iframe>");
    let main = p.main_context();
    let (_, inner) = child(&mut p);
    let define = "function boom() { throw new Error('далеко') }\nfunction boomNumber() { throw 42 }\n0\n//# sourceURL=inner.js";
    p.evaluate_remote(inner, define, &RemoteOptions::default()).expect("определение");
    let cases: [Case; 3] = [
        (
            "error",
            Do::Eval("function call() { frames[0].boom() }\ncall()\n//# sourceURL=outer.js"),
            (0, 18),
            &[("boom", "inner.js", 0, 24), ("call", "outer.js", 0, 28), ("", "outer.js", 1, 0)],
        ),
        (
            "number",
            Do::Eval("function call() { frames[0].boomNumber() }\ncall()\n//# sourceURL=outer.js"),
            (1, 24),
            &[("boomNumber", "inner.js", 1, 24), ("call", "outer.js", 0, 28), ("", "outer.js", 1, 0)],
        ),
        (
            "rethrown",
            Do::Eval("try { frames[0].boom() } catch (e) { throw e }\n//# sourceURL=outer.js"),
            (0, 37),
            &[("boom", "inner.js", 0, 24), ("", "outer.js", 0, 16)],
        ),
    ];
    let mut of_inner = None;
    for (name, what, place, stack) in cases {
        let t = thrown(&mut p, main, what);
        assert_eq!(((t.line, t.column), frames(&t).as_slice()), (place, stack), "{name}");
        let (far, near) = (&t.stack[0].script_id, &t.stack[1].script_id);
        assert!(far != near && t.stack[1..].iter().all(|f| f.script_id == *near), "{name}: {t:?}");
        assert_eq!(t.script_id.as_ref(), Some(if name == "rethrown" { near } else { far }), "{name}: {t:?}");
        assert_eq!(of_inner.get_or_insert_with(|| far.clone()), far, "{name}: {t:?}");
    }
}

/// Превью брошенного объекта — всегда, `generatePreview` и `returnByValue` не при чём; у ошибки его нет. Снято в Chrome 157
/// (captures/eval-stack/itog.md, п. 4), кроме ошибки с `generatePreview`: она — по V8 `addExceptionToDetails`.
#[test]
fn thrown_object_has_a_preview() {
    let mut p = load("<!DOCTYPE html><body>");
    let ctx = p.main_context();
    let (plain, by_value) = (RemoteOptions::default(), RemoteOptions { return_by_value: true, ..RemoteOptions::default() });
    let object = |r: Result<Remote, RemoteError>| match r {
        Err(RemoteError::Thrown(t)) => match t.exception {
            Remote::Object(o) => o,
            other => panic!("ожидался объект: {other:?}"),
        },
        other => panic!("ожидалось исключение: {other:?}"),
    };
    for (name, r) in [
        ("evaluate", p.evaluate_remote(ctx, "throw {a: 1}", &plain)),
        ("generatePreview", p.evaluate_remote_preview(ctx, "throw {a: 1}", &plain, true)),
        ("returnByValue", p.evaluate_remote(ctx, "throw {a: 1}", &by_value)),
        ("callFunctionOn", p.call_on(ctx, None, "function f() { throw {a: 1} }", &[], &plain)),
    ] {
        let preview = object(r).preview.unwrap_or_else(|| panic!("{name}: нет превью"));
        let properties: Vec<_> = preview.properties.iter().map(|p| (p.name.as_str(), p.kind, p.value.as_deref())).collect();
        assert_eq!((preview.kind, preview.description.as_deref(), preview.overflow), ("object", Some("Object"), false), "{name}");
        assert_eq!(properties, [("a", "number", Some("1"))], "{name}");
    }
    for generate in [false, true] {
        let e = object(p.evaluate_remote_preview(ctx, "throw new Error('беда')", &plain, generate));
        assert_eq!((e.subtype, e.preview.is_none()), (Some("error"), true), "generatePreview: {generate}");
    }
}

/// Отклонение: превью `exception` — у объекта всегда, у ошибки никогда; `result` — та же причина по опциям вызова, своим
/// дескриптором. Источник — V8 `injected-script.cc`: `ProtocolPromiseHandler::catchCallback` (`wrapObject` с `*m_wrapOptions`) и
/// `addExceptionToDetails`; съёмки Chrome нет.
#[test]
fn rejected_reason_is_wrapped_twice() {
    let mut p = load("<!DOCTYPE html><body>");
    let ctx = p.main_context();
    let handle = RemoteOptions { await_promise: true, ..RemoteOptions::default() };
    let by_value = RemoteOptions { return_by_value: true, ..handle.clone() };
    let object = |r: Option<Remote>| match r {
        Some(Remote::Object(o)) => o,
        other => panic!("ожидался объект: {other:?}"),
    };
    for (source, is_error, json) in [
        ("Promise.reject({a: 1})", false, r#"{"a":1}"#),
        ("new Promise((_, r) => setTimeout(() => r({a: 1}), 5))", false, r#"{"a":1}"#),
        ("Promise.reject(new Error('беда'))", true, "{}"),
    ] {
        for (opts, generate) in [(&handle, false), (&handle, true), (&by_value, false), (&by_value, true)] {
            let name = format!("{source}, returnByValue {}, generatePreview {generate}", opts.return_by_value);
            let t = match p.evaluate_remote_preview(ctx, source, opts, generate) {
                Err(RemoteError::Thrown(t)) => *t,
                other => panic!("{name}: ожидалось исключение: {other:?}"),
            };
            let exception = object(Some(t.exception));
            assert_eq!(exception.preview.is_some(), !is_error, "{name}");
            if opts.return_by_value {
                assert_eq!(t.result, Some(Remote::Value { kind: "object", json: json.into() }), "{name}");
            } else {
                let result = object(t.result);
                assert_eq!((result.preview.is_some(), result.description), (generate, exception.description), "{name}");
                assert_ne!(result.handle, exception.handle, "{name}");
            }
        }
    }
    // Причина, которую по значению не вернуть, — отказ команды, а не исключение.
    let r = p.evaluate_remote(ctx, "Promise.reject(Symbol('нет'))", &by_value);
    assert_eq!(r, Err(RemoteError::Failed("Object couldn't be returned by value".into())));
}
