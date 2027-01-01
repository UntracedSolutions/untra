//! `compile_function`: функция из текста тела (обработчик атрибута разметки) —
//! области видимости, параметры, имя и `toString`, синтаксическая ошибка без
//! броска, место в стеке, `this`.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use untra_js::event_loop::{self, Uncaught};
use untra_js::{JsFunction, JsObject, JsValue, Scope, SourceOrigin, compile_function};
use untra_js_core::glue::{self, cx};
use untra_js_core::v8::{self, PinScope};

const URL: &str = "https://a.test/p.html";
const AT: SourceOrigin<'static> = SourceOrigin { url: URL, line: 4, column: 10 };

/// Сообщение, ресурс, строка, столбец, `shared_cross_origin`.
type Report = (String, String, u32, u32, bool);

thread_local! {
    static ERRORS: RefCell<Vec<Report>> = const { RefCell::new(Vec::new()) };
}

fn error_hook(_cx: &mut Scope<'_, '_>, u: &Uncaught<'_>) {
    ERRORS.with(|e| e.borrow_mut().push((u.message.clone(), u.resource.clone(), u.line, u.column, u.shared_cross_origin)));
}

fn eval<'s>(scope: &mut PinScope<'s, '_>, src: &str) -> v8::Local<'s, v8::Value> {
    let s = v8::String::new(scope, src).unwrap();
    v8::Script::compile(scope, s, None).unwrap().run(scope).unwrap()
}

fn text(scope: &mut PinScope<'_, '_>, src: &str) -> String {
    eval(scope, src).to_rust_string_lossy(scope)
}

fn object<'s>(scope: &mut PinScope<'s, '_>, src: &str) -> JsObject<'s> {
    glue::js_object(eval(scope, src).try_into().unwrap())
}

fn set<'s>(scope: &mut PinScope<'s, '_>, name: &str, v: JsValue<'s>) {
    let g = object(scope, "globalThis");
    assert_eq!(g.create_data_property(cx(scope), name, v), Ok(true));
}

fn call_text<'s>(scope: &mut PinScope<'s, '_>, f: JsFunction<'s>, this: JsValue<'s>, args: &[JsValue<'s>]) -> String {
    let r = f.call(cx(scope), this, args).unwrap_or_else(|e| panic!("исключение: {}", e.to_string_lossy(cx(scope))));
    r.to_string_lossy(cx(scope))
}

fn compile<'s>(scope: &mut PinScope<'s, '_>, name: &str, body: &str, params: &[&str], scopes: &[JsObject<'s>]) -> JsFunction<'s> {
    match compile_function(cx(scope), name, body, params, scopes, AT) {
        Ok(f) => f,
        Err(e) => panic!("ошибка компиляции: {}", e.value().to_string_lossy(cx(scope))),
    }
}

fn with_context(f: impl for<'s, 'i> FnOnce(&mut PinScope<'s, 'i>)) {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        event_loop::set_error_hook(rs, error_hook);
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        f(s);
    });
}

#[test]
fn scope_chain_document_form_element() {
    with_context(|s| {
        eval(s, "var a = 'global', g = 'g'; var doc = {a: 'doc', d: 'd', x: 'doc'}; var form = {a: 'form', f: 'f', x: 'form'}; var el = {a: 'el'};");
        let doc = object(s, "doc");
        let form = object(s, "form");
        let el = object(s, "el");
        let undef = JsValue::undefined(cx(s));

        // Ближе всех — последний: элемент, затем форма, затем документ, затем глобальная.
        let f = compile(s, "onclick", "return [a, x, d, f, g, typeof event].join()", &["event"], &[doc, form, el]);
        assert_eq!(call_text(s, f, undef, &[]), "el,form,d,f,g,undefined");

        // Области живые: свойство, добавленное после компиляции, видно; удалённое — нет.
        let fx = compile(s, "onclick", "return x", &["event"], &[doc, form, el]);
        eval(s, "el.x = 'el'; delete form.f; form.f2 = 'f2'");
        let f2 = compile(s, "onclick", "return [x, typeof f, f2].join()", &["event"], &[doc, form, el]);
        assert_eq!(call_text(s, f2, undef, &[]), "el,undefined,f2");
        assert_eq!(call_text(s, fx, undef, &[]), "el");

        // Присваивание идёт в ближайший объект со свойством (`with`), иначе — в глобальную.
        let w = compile(s, "onclick", "d = 'd2'; a = 'a2'; fresh = 1", &["event"], &[doc, form, el]);
        call_text(s, w, undef, &[]);
        assert_eq!(text(s, "[doc.d, el.a, form.a, a, fresh, 'fresh' in el].join()"), "d2,a2,form,global,1,false");

        // Без областей — только глобальная; параметр затеняет свойство области.
        let only = compile(s, "onload", "return a", &["event"], &[]);
        assert_eq!(call_text(s, only, undef, &[]), "global");
        let shadow = compile(s, "onclick", "return a", &["a"], &[el]);
        let v = JsValue::string(cx(s), "param");
        assert_eq!(call_text(s, shadow, undef, &[v]), "param");

        // Функция — текущего контекста: обычная, не стрелочная и не метод.
        set(s, "h", only.into());
        assert_eq!(text(s, "[Object.getPrototypeOf(h) === Function.prototype, 'prototype' in h, typeof new h()].join()"), "true,true,object");
    });
}

#[test]
fn params_name_and_to_string() {
    with_context(|s| {
        let undef = JsValue::undefined(cx(s));
        let one = compile(s, "onload", "return event", &["event"], &[]);
        let ev = JsValue::string(cx(s), "ev");
        assert_eq!(call_text(s, one, undef, &[ev]), "ev");
        set(s, "one", one.into());
        assert_eq!(text(s, "[one.name, one.length, String(one)].join('|')"), "onload|1|function onload(event) {\nreturn event\n}");

        let body = "return [event, source, lineno, colno, error, arguments.length].join()";
        let five = compile(s, "onerror", body, &["event", "source", "lineno", "colno", "error"], &[]);
        let args: Vec<JsValue> = ["m", "u", "3", "4", "e"].iter().map(|a| JsValue::string(cx(s), a)).collect();
        assert_eq!(call_text(s, five, undef, &args), "m,u,3,4,e,5");
        set(s, "five", five.into());
        assert_eq!(
            text(s, "[five.name, five.length, String(five)].join('|')"),
            format!("onerror|5|function onerror(event, source, lineno, colno, error) {{\n{body}\n}}")
        );

        // Без параметров и без имени.
        let none = compile(s, "", "return arguments.length", &[], &[]);
        let a = JsValue::number(cx(s), 1.0);
        assert_eq!(call_text(s, none, undef, &[a, a]), "2");
        set(s, "none", none.into());
        assert_eq!(text(s, "[JSON.stringify(none.name), none.length].join()"), "\"\",0");
    });
}

#[test]
fn syntax_error_is_returned_not_thrown() {
    ERRORS.with(|e| e.borrow_mut().clear());
    with_context(|s| {
        let Err(caught) = compile_function(cx(s), "onclick", "return )", &["event"], &[], AT) else {
            panic!("ошибка синтаксиса не замечена");
        };
        set(s, "err", caught.value());
        assert_eq!(text(s, "[err instanceof SyntaxError, err.message].join()"), "true,Unexpected token ')'");
        // Изолят чист: следующий скрипт исполняется.
        assert_eq!(text(s, "'next'"), "next");
        // HTML «report the exception» — место в исходном тексте с учётом `origin`.
        event_loop::report_caught(cx(s), caught);
        let errors = ERRORS.with(|e| std::mem::take(&mut *e.borrow_mut()));
        assert_eq!(
            errors,
            [("Uncaught SyntaxError: Unexpected token ')'".to_owned(), URL.to_owned(), 5, 18, true)]
        );

        // Тело не может закрыть обёртку и продолжиться за ней.
        assert!(compile_function(cx(s), "onclick", "}; (function() {", &["event"], &[], AT).is_err());
        assert!(compile_function(cx(s), "onclick", "}, function() {", &["event"], &[], AT).is_err());
        // Ранняя ошибка строгого режима.
        assert!(compile_function(cx(s), "onclick", "'use strict'; with (a) {}", &["event"], &[], AT).is_err());
        // Ошибка на второй строке: столбец без смещения первой строки.
        let Err(caught) = compile_function(cx(s), "onclick", "ok();\n  let let = 1", &["event"], &[], AT) else {
            panic!("ошибка синтаксиса не замечена");
        };
        event_loop::report_caught(cx(s), caught);
        let errors = ERRORS.with(|e| std::mem::take(&mut *e.borrow_mut()));
        assert_eq!(errors.len(), 1);
        assert_eq!((errors[0].2, errors[0].3), (6, 7), "{errors:?}");

        // Отказ V8 без исключения: имя параметра не идентификатор, прокси в областях.
        for params in [&["a b"][..], &["1x"], &["a,b"], &[""]] {
            let Err(c) = compile_function(cx(s), "f", "return 1", params, &[], AT) else {
                panic!("параметр {params:?} принят");
            };
            assert!(c.value().is_undefined());
        }
        let proxy = object(s, "new Proxy({}, {})");
        let Err(c) = compile_function(cx(s), "f", "return 1", &[], &[proxy], AT) else {
            panic!("прокси в областях принят");
        };
        assert!(c.value().is_undefined());
        assert_eq!(text(s, "'still ok'"), "still ok");
    });
}

#[test]
fn stack_position_from_origin() {
    with_context(|s| {
        let el = object(s, "({})");
        let undef = JsValue::undefined(cx(s));
        let f = compile(s, "onload", "throw new Error('x')", &["event"], &[]);
        let Err(e) = f.call(cx(s), el.into(), &[]) else { panic!("не брошено") };
        set(s, "e", e);
        let stack = text(s, "e.stack");
        assert!(stack.starts_with("Error: x\n    at Object.onload (https://a.test/p.html:5:17)"), "{stack}");

        let f = compile(s, "onclick", "\n  throw new Error('y')", &["event"], &[]);
        let Err(e) = f.call(cx(s), undef, &[]) else { panic!("не брошено") };
        set(s, "e", e);
        let stack = text(s, "e.stack");
        assert!(stack.contains("onclick (https://a.test/p.html:6:9)"), "{stack}");

        // Брошенное при вызове — место броска для `report_caught`.
        ERRORS.with(|e| e.borrow_mut().clear());
        let Err(c) = f.call_caught(cx(s), undef, &[]) else { panic!("не брошено") };
        event_loop::report_caught(cx(s), c);
        let errors = ERRORS.with(|e| std::mem::take(&mut *e.borrow_mut()));
        assert_eq!(errors, [("Uncaught Error: y".to_owned(), URL.to_owned(), 6, 3, true)]);
    });
}

#[test]
fn this_value() {
    with_context(|s| {
        eval(s, "var el = {id: 'el'}");
        let el = object(s, "el");
        let undef = JsValue::undefined(cx(s));
        let f = compile(s, "onclick", "return this === el ? 'el' : this === globalThis ? 'global' : String(this)", &["event"], &[el]);
        assert_eq!(call_text(s, f, el.into(), &[]), "el");
        // Нестрогая функция: `undefined` — глобальный объект, примитив — обёртка.
        assert_eq!(call_text(s, f, undef, &[]), "global");
        let n = JsValue::number(cx(s), 7.0);
        let boxed = compile(s, "onclick", "return typeof this", &[], &[]);
        assert_eq!(call_text(s, boxed, n, &[]), "object");
        // Строгое тело: `this` как передан.
        let strict = compile(s, "onclick", "'use strict'; return String(this)", &["event"], &[el]);
        assert_eq!(call_text(s, strict, undef, &[]), "undefined");
        // `this` не берётся из областей: свойство `this` у элемента ничего не меняет.
        eval(s, "el.this = 'prop'");
        assert_eq!(call_text(s, f, el.into(), &[]), "el");
    });
}
