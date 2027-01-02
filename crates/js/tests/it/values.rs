//! Значения уровня 3: `JsValue::undefined`/`null`/`string`/`number`/`as_bool`,
//! `JsObject::create_data_property`, `current_global`.
#![forbid(unsafe_code)]

use untra_js::{Gc, JsObject, JsValue, Trace, Wrappable, WrapperSlot, current_global};
use untra_js_core::glue::{self, cx};
use untra_js_core::v8::{self, PinScope};

#[derive(Trace)]
struct Win {
    wrapper: WrapperSlot,
    id: u32,
}

impl Wrappable for Win {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Win"
    }
}

fn eval<'s>(scope: &mut PinScope<'s, '_>, src: &str) -> v8::Local<'s, v8::Value> {
    let s = v8::String::new(scope, src).unwrap();
    v8::Script::compile(scope, s, None).unwrap().run(scope).unwrap()
}

fn text(scope: &mut PinScope<'_, '_>, src: &str) -> String {
    let v = eval(scope, src);
    v.to_rust_string_lossy(scope)
}

fn object<'s>(scope: &mut PinScope<'s, '_>, src: &str) -> JsObject<'s> {
    let v = eval(scope, src);
    glue::js_object(v.try_into().unwrap())
}

#[test]
fn values_and_data_properties() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);

        let u = JsValue::undefined(cx(s));
        let n = JsValue::null(cx(s));
        assert!(u.is_undefined() && !u.is_null());
        assert!(n.is_null() && !n.is_undefined());
        assert!(u.as_object().is_none() && n.as_object().is_none());

        // Строка и число JS; `as_bool` — только примитив `boolean`, без `ToBoolean`.
        let st = JsValue::string(cx(s), "a\u{1F600}b");
        let num = JsValue::number(cx(s), -0.5);
        let g = object(s, "globalThis");
        assert_eq!(g.create_data_property(cx(s), "st", st), Ok(true));
        assert_eq!(g.create_data_property(cx(s), "num", num), Ok(true));
        assert_eq!(text(s, "[typeof st, st.length, st.codePointAt(1), typeof num, num].join()"), "string,4,128512,number,-0.5");
        assert_eq!(JsValue::from(object(s, "[]")).as_bool(), None);
        for (src, want) in [("true", Some(true)), ("false", Some(false)), ("0", None), ("''", None), ("new Boolean(false)", None), ("undefined", None)] {
            let v = glue::js_value(eval(s, src));
            assert_eq!(v.as_bool(), want, "{src}");
        }

        // Свойство данных со всеми атрибутами, поверх аксессора — тоже данные.
        let o = object(s, "globalThis.o = { get x() { return 1 } }; o");
        let v = JsValue::from(object(s, "[7]"));
        assert_eq!(o.create_data_property(cx(s), "x", v), Ok(true));
        assert_eq!(o.create_data_property(cx(s), "y", u), Ok(true));
        assert_eq!(
            text(s, "JSON.stringify([Object.getOwnPropertyDescriptor(o, 'x'), 'y' in o, o.y])"),
            "[{\"value\":[7],\"writable\":true,\"enumerable\":true,\"configurable\":true},true,null]"
        );

        // Не определено — `Ok(false)`, без исключения.
        let f = object(s, "Object.freeze({ a: 1 })");
        assert_eq!(f.create_data_property(cx(s), "a", u), Ok(false));
        assert_eq!(f.create_data_property(cx(s), "b", u), Ok(false));

        // Ловушка прокси бросает — `Err` с исключением; следующий вызов JS работает.
        let p = object(
            s,
            "globalThis.seen = []; new Proxy({}, { defineProperty(t, k, d) { seen.push(k); throw new RangeError('trap') } })",
        );
        let err = p.create_data_property(cx(s), "k", u).unwrap_err();
        assert_eq!(err.to_string_lossy(cx(s)), "RangeError: trap");
        assert_eq!(text(s, "seen.join()"), "k");
        let q = object(s, "new Proxy({}, { defineProperty() { return false } })");
        assert_eq!(q.create_data_property(cx(s), "k", u), Ok(false));

        // Микрозадача из ловушки исполняется в контрольной точке после вызова.
        let m = object(
            s,
            "globalThis.order = []; new Proxy({}, { defineProperty(t, k, d) { Promise.resolve().then(() => order.push('micro')); order.push('trap'); return Reflect.defineProperty(t, k, d) } })",
        );
        assert_eq!(m.create_data_property(cx(s), "z", n), Ok(true));
        assert_eq!(text(s, "order.join()"), "trap,micro");
    });
}

#[test]
fn current_global_object() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let bare = glue::new_context(hs, None);
        {
            let s = &mut v8::ContextScope::new(hs, bare);
            assert!(current_global(cx(s)).is_none());
        }
        let bound = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, bound);
        let w = Gc::new(
            cx(s),
            Win {
                wrapper: WrapperSlot::new(),
                id: 3,
            },
        );
        glue::bind_global(s, bound, w);
        let g = current_global(cx(s)).and_then(|a| a.downcast::<Win>());
        assert!(g.is_some_and(|g| Gc::ptr_eq(g, w) && g.id == 3));
        untra_js::testing::collect_garbage(cx(s));
        assert!(current_global(cx(s)).is_some_and(|a| a.downcast::<Win>().is_some()));
    });
}

#[test]
fn arrays_and_freeze() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        let g = object(s, "globalThis");

        // Массив из значений: код страницы не исполняется (сеттер индекса на
        // `Array.prototype` не зовётся).
        text(s, "Object.defineProperty(Array.prototype, 0, { set() { throw 1; }, configurable: true }); 0");
        let a = JsValue::string(cx(s), "a");
        let b = JsValue::number(cx(s), 2.0);
        let arr = JsObject::array(cx(s), &[a, b]);
        let empty = JsObject::array(cx(s), &[]);
        assert_eq!(g.create_data_property(cx(s), "arr", arr.into()), Ok(true));
        assert_eq!(g.create_data_property(cx(s), "empty", empty.into()), Ok(true));
        assert_eq!(text(s, "[Array.isArray(arr), arr.length, arr[0], arr[1], empty.length, Object.isFrozen(arr)].join()"), "true,2,a,2,0,false");

        // `Object.freeze`: замороженный массив; прокси — ловушки исполняются, исключение — `Err`.
        assert_eq!(arr.freeze(cx(s)), Ok(true));
        assert_eq!(text(s, "Object.isFrozen(arr) && (arr[0] = 'x', arr[0])"), "a");
        let p = object(s, "new Proxy({}, { preventExtensions() { throw new RangeError('нет'); } })");
        let e = p.freeze(cx(s)).unwrap_err();
        assert_eq!(e.to_string_lossy(cx(s)), "RangeError: нет");
        let f = object(s, "new Proxy({}, { preventExtensions() { return false; } })");
        assert_eq!(f.freeze(cx(s)).map_err(|e| e.to_string_lossy(cx(s))), Err("TypeError: 'preventExtensions' on proxy: trap returned falsish".to_string()));
        text(s, "delete Array.prototype[0]; 0");
    });
}

/// `Date` уровня 3: создание по миллисекундам и чтение значения времени без
/// исполнения кода страницы.
#[test]
fn dates() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        let g = object(s, "globalThis");
        let d = JsObject::date(cx(s), 5.0).expect("Date");
        let bad = JsObject::date(cx(s), 2f64.powi(62)).expect("Date");
        let nan = JsObject::date(cx(s), f64::NAN).expect("Date");
        assert_eq!(g.create_data_property(cx(s), "d", d.into()), Ok(true));
        assert_eq!(g.create_data_property(cx(s), "bad", bad.into()), Ok(true));
        assert_eq!(g.create_data_property(cx(s), "nan", nan.into()), Ok(true));
        assert_eq!(
            text(s, "[d instanceof Date, Object.getPrototypeOf(d) === Date.prototype, d.getTime(), String(bad), String(nan)].join()"),
            "true,true,5,Invalid Date,Invalid Date"
        );
        assert_eq!(JsObject::date(cx(s), 8.64e15).and_then(JsObject::date_value), Some(8.64e15));
        assert!(JsObject::date(cx(s), 8.64e15 + 1.0).and_then(JsObject::date_value).is_some_and(f64::is_nan));
        // Чтение: `valueOf` и `Symbol.toPrimitive` не вызываются; не `Date` — `None`.
        let w = object(s, "(() => { const x = new Date(7); x.valueOf = () => { throw 1; }; x[Symbol.toPrimitive] = () => { throw 2; }; return x; })()");
        assert_eq!(w.date_value(), Some(7.0));
        assert!(object(s, "new Date(NaN)").date_value().is_some_and(f64::is_nan));
        assert_eq!(object(s, "({ valueOf() { throw 3; } })").date_value(), None);
        assert_eq!(object(s, "Object.create(Date.prototype)").date_value(), None);
    });
}

/// `ToNumber` с исключениями: `valueOf`/`toString`/`@@toPrimitive` исполняются,
/// `BigInt` и `Symbol` — `TypeError`, исключение страницы — `Err`, микрозадачи
/// преобразования — после него.
#[test]
fn to_number() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        let num = |s: &mut PinScope<'_, '_>, src: &str| {
            let v = glue::js_value(eval(s, src));
            v.to_number(cx(s)).map_err(|e| e.to_string_lossy(cx(s)))
        };
        assert_eq!(num(s, "' 12.5 '"), Ok(12.5));
        assert_eq!(num(s, "true"), Ok(1.0));
        assert_eq!(num(s, "null"), Ok(0.0));
        assert!(num(s, "undefined").unwrap().is_nan());
        assert!(num(s, "'x'").unwrap().is_nan());
        assert_eq!(num(s, "({ valueOf() { return 4; }, toString() { return '5'; } })"), Ok(4.0));
        assert_eq!(num(s, "({ valueOf() { return {}; }, toString() { return '5'; } })"), Ok(5.0));
        assert_eq!(num(s, "({ [Symbol.toPrimitive](h) { return h === 'number' ? 6 : 0; } })"), Ok(6.0));
        assert_eq!(num(s, "[7]"), Ok(7.0));
        assert_eq!(num(s, "10n"), Err("TypeError: Cannot convert a BigInt value to a number".into()));
        assert_eq!(num(s, "Symbol('s')"), Err("TypeError: Cannot convert a Symbol value to a number".into()));
        assert_eq!(num(s, "({ valueOf() { throw new RangeError('v'); } })"), Err("RangeError: v".into()));
        assert_eq!(
            num(s, "var log = []; ({ valueOf() { Promise.resolve().then(() => log.push('m')); return 1; } })"),
            Ok(1.0)
        );
        assert_eq!(text(s, "log.join()"), "m");
    });
}

/// `kind` (`typeof`, `null` отдельно) и `ToString` с исключением: `Symbol` —
/// `TypeError`, бросающий `toString` — проброс, `@@toPrimitive` с подсказкой
/// `string`, одиночный суррогат — U+FFFD; микрозадачи преобразования.
#[test]
fn kinds_and_to_string() {
    use untra_js::ValueKind as K;
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        for (src, want) in [
            ("undefined", K::Undefined),
            ("null", K::Null),
            ("false", K::Boolean),
            ("NaN", K::Number),
            ("1n", K::BigInt),
            ("''", K::String),
            ("Symbol()", K::Symbol),
            ("(() => 0)", K::Function),
            ("(class {})", K::Function),
            ("new Proxy(function () {}, {})", K::Function),
            ("({})", K::Object),
            ("new Proxy({}, {})", K::Object),
            ("new String('s')", K::Object),
            ("Object(Symbol())", K::Object),
        ] {
            let v = glue::js_value(eval(s, src));
            let k = v.kind(cx(s));
            assert_eq!(k, want, "{src}");
            assert_eq!(k.type_of(), text(s, &format!("typeof ({src})")), "{src}");
        }
        let string = |s: &mut PinScope<'_, '_>, src: &str| {
            let v = glue::js_value(eval(s, src));
            v.to_string(cx(s)).map_err(|e| e.to_string_lossy(cx(s)))
        };
        assert_eq!(string(s, "-0"), Ok("0".into()));
        assert_eq!(string(s, "12n"), Ok("12".into()));
        assert_eq!(string(s, "null"), Ok("null".into()));
        assert_eq!(string(s, "[1, [2, 3]]"), Ok("1,2,3".into()));
        assert_eq!(string(s, "'a\\uD800b'"), Ok("a\u{FFFD}b".into()));
        assert_eq!(string(s, "({ toString() { return 't'; }, valueOf() { return 'v'; } })"), Ok("t".into()));
        assert_eq!(string(s, "({ [Symbol.toPrimitive](h) { return h; } })"), Ok("string".into()));
        assert_eq!(string(s, "Symbol('s')"), Err("TypeError: Cannot convert a Symbol value to a string".into()));
        assert_eq!(string(s, "({ toString() { throw new RangeError('t'); } })"), Err("RangeError: t".into()));
        assert_eq!(string(s, "({ toString: null, valueOf() { return {}; } })"), Err("TypeError: Cannot convert object to primitive value".into()));
        // Подмена `String`/`Object.prototype.toString` страницей не влияет на примитивы.
        assert_eq!(string(s, "String = null; Symbol.prototype.toString = () => 'x'; 5"), Ok("5".into()));
        assert_eq!(
            string(s, "var log = []; ({ toString() { Promise.resolve().then(() => log.push('m')); return 'o'; } })"),
            Ok("o".into())
        );
        assert_eq!(text(s, "log.join()"), "m");
        // UTF-16 без потери: одиночные суррогаты как есть, исключения — как у `to_string`.
        let utf16 = |s: &mut PinScope<'_, '_>, src: &str| {
            let v = glue::js_value(eval(s, src));
            v.to_string_utf16(cx(s)).map_err(|e| e.to_string_lossy(cx(s)))
        };
        assert_eq!(utf16(s, "'a\\uD800b\\uDC00'"), Ok(vec![0x61, 0xD800, 0x62, 0xDC00]));
        assert_eq!(utf16(s, "'\\uD83D\\uDE00x'"), Ok(vec![0xD83D, 0xDE00, 0x78]));
        assert_eq!(utf16(s, "'я'"), Ok(vec![0x44F]));
        assert_eq!(utf16(s, "''"), Ok(vec![]));
        assert_eq!(utf16(s, "({ toString() { return '\\uDBFF'; } })"), Ok(vec![0xDBFF]));
        assert_eq!(utf16(s, "[1, 2]"), Ok(vec![0x31, 0x2C, 0x32]));
        assert_eq!(utf16(s, "Symbol('s')"), Err("TypeError: Cannot convert a Symbol value to a string".into()));
        assert_eq!(utf16(s, "({ toString() { throw new RangeError('u'); } })"), Err("RangeError: u".into()));
    });
}

/// `JSON.parse`/`JSON.stringify` средствами V8: подмена глобального `JSON`
/// страницей не действует; ошибки — исключения текущего контекста; `toJSON`
/// и геттеры исполняются; `undefined`-результат — `None`.
#[test]
fn json() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        eval(s, "globalThis.realJSON = JSON; JSON = { parse() { throw 1 }, stringify() { throw 2 } }; 0");
        eval(s, "realJSON.parse = () => 'p'; realJSON.stringify = () => 's'; 0");
        let parsed = JsValue::parse_json(cx(s), r#"{"a": [1, "x", null, true], "b": {"c": -0.5}}"#).unwrap();
        let g = object(s, "globalThis");
        assert_eq!(g.create_data_property(cx(s), "parsed", parsed), Ok(true));
        assert_eq!(
            text(s, "[Object.getPrototypeOf(parsed) === Object.prototype, Array.isArray(parsed.a), parsed.a.join(), parsed.b.c].join()"),
            "true,true,1,x,,true,-0.5"
        );
        assert_eq!(JsValue::parse_json(cx(s), "\"s\"").unwrap().to_string(cx(s)), Ok("s".into()));
        let err = JsValue::parse_json(cx(s), "{a: 1}").unwrap_err();
        assert_eq!(g.create_data_property(cx(s), "err", err), Ok(true));
        assert_eq!(text(s, "err instanceof SyntaxError"), "true");
        assert!(JsValue::parse_json(cx(s), "").is_err());
        assert!(JsValue::parse_json(cx(s), "[1,]").is_err());

        let json = |s: &mut PinScope<'_, '_>, src: &str| {
            let v = glue::js_value(eval(s, src));
            v.to_json(cx(s)).map_err(|e| e.to_string_lossy(cx(s)))
        };
        assert_eq!(json(s, "({b: [1, 'x', null, undefined, () => 0], a: {}, u: undefined})"), Ok(Some(r#"{"b":[1,"x",null,null,null],"a":{}}"#.into())));
        assert_eq!(json(s, "'q\"'"), Ok(Some(r#""q\"""#.into())));
        assert_eq!(json(s, "'undefined'"), Ok(Some(r#""undefined""#.into())));
        assert_eq!(json(s, "undefined"), Ok(None));
        assert_eq!(json(s, "(function () {})"), Ok(None));
        assert_eq!(json(s, "Symbol()"), Ok(None));
        assert_eq!(json(s, "new Date(0)"), Ok(Some(r#""1970-01-01T00:00:00.000Z""#.into())));
        assert_eq!(json(s, "({ toJSON() { return [7]; } })"), Ok(Some("[7]".into())));
        assert_eq!(json(s, "({ get a() { return 'g'; } })"), Ok(Some(r#"{"a":"g"}"#.into())));
        assert_eq!(json(s, "1n"), Err("TypeError: Do not know how to serialize a BigInt".into()));
        assert!(json(s, "(o => (o.o = o))({})").unwrap_err().starts_with("TypeError: Converting circular structure to JSON"));
        assert_eq!(json(s, "({ toJSON() { throw new RangeError('j'); } })"), Err("RangeError: j".into()));
        assert_eq!(json(s, "({ get a() { throw 5; } })"), Err("5".into()));
        assert_eq!(json(s, "new Proxy({k: 1}, { ownKeys() { throw new Error('keys'); } })"), Err("Error: keys".into()));
        assert_eq!(
            json(s, "var log = []; ({ toJSON() { Promise.resolve().then(() => log.push('m')); return 1; } })"),
            Ok(Some("1".into()))
        );
        assert_eq!(text(s, "log.join()"), "m");
    });
}

/// Порядок объектов кучи: антисимметричен, согласован с `ptr_eq` и не меняется
/// после сборок, пока объекты живы.
#[test]
fn gc_ptr_cmp() {
    use std::cmp::Ordering;
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        let objs: Vec<Gc<Win>> = (0..20).map(|id| Gc::new(cx(s), Win { wrapper: WrapperSlot::new(), id })).collect();
        let before: Vec<Ordering> = objs.iter().flat_map(|a| objs.iter().map(|b| Gc::ptr_cmp(*a, *b))).collect();
        for _ in 0..20 {
            let _garbage = Gc::new(cx(s), Win { wrapper: WrapperSlot::new(), id: 99 });
        }
        untra_js::testing::collect_garbage(glue::cx(s));
        let after: Vec<Ordering> = objs.iter().flat_map(|a| objs.iter().map(|b| Gc::ptr_cmp(*a, *b))).collect();
        assert_eq!(before, after);
        for a in &objs {
            for b in &objs {
                assert_eq!(Gc::ptr_cmp(*a, *b), Gc::ptr_cmp(*b, *a).reverse());
                assert_eq!(Gc::ptr_cmp(*a, *b) == Ordering::Equal, Gc::ptr_eq(*a, *b));
            }
        }
        assert_eq!(objs.iter().map(|o| o.id).sum::<u32>(), 190);
    });
}

/// Структурное клонирование (`Serialized`): копия, а не тот же объект; ошибки
/// `DataCloneError`; исключение геттера снова брошено (`Error::Thrown`).
#[test]
fn structured_clone() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        let o = object(s, "globalThis.o = {a: [1, {b: 'x'}], d: new Date(5), m: new Map([[1, 2]]), u: new Uint8Array([3])}; o.self = o; o");
        let ser = untra_js::Serialized::serialize(cx(s), o.into(), true).expect("клон");
        let copy = ser.deserialize(cx(s));
        let g = object(s, "globalThis");
        assert_eq!(g.create_data_property(cx(s), "c", copy), Ok(true));
        assert_eq!(
            text(s, "[c !== o, c.self === c, c.a[1].b, c.d.getTime(), c.m.get(1), c.u[0], c.u instanceof Uint8Array].join()"),
            "true,true,x,5,2,3,true"
        );
        let cases = [
            ("(function f() {})", "function f() {} could not be cloned."),
            ("Symbol('x')", "Symbol(x) could not be cloned."),
            ("({ f() {} })", "f() {} could not be cloned."),
            // Обёртка API без объекта платформы (Blink: не `IsWrapper`).
            ("console.createTask('a')", "An object could not be cloned."),
        ];
        for (src, want) in cases {
            let v = glue::js_value(eval(s, src));
            match untra_js::Serialized::serialize(cx(s), v, true) {
                Err(untra_js::Error::Dom { name, message }) => {
                    assert_eq!((name, message.as_str()), ("DataCloneError", want), "{src}");
                }
                _ => panic!("{src}: ожидалась DataCloneError"),
            }
        }
        // Исключение геттера — снова брошено: видно внешнему `TryCatch`.
        let v = glue::js_value(eval(s, "({ get a() { throw new RangeError('boo'); } })"));
        v8::tc_scope!(let tc, s);
        let r = untra_js::Serialized::serialize(cx(tc), v, true);
        assert!(matches!(r, Err(untra_js::Error::Thrown)));
        let e = tc.exception().expect("исключение брошено");
        assert_eq!(e.to_rust_string_lossy(tc), "RangeError: boo");
    });
}

/// `JsBuffer::new`: новый `ArrayBuffer` из байт и представление нужного вида на всю
/// длину (в том числе `Float16`); длина не кратна элементу — `None`.
#[test]
fn new_buffers() {
    use untra_js::{BufferKind as K, JsBuffer};
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        let g = object(s, "globalThis");
        let cases = [
            (K::ArrayBuffer, "ArrayBuffer", 4),
            (K::DataView, "DataView", 4),
            (K::Uint8, "Uint8Array", 4),
            (K::Int16, "Int16Array", 2),
            (K::Float16, "Float16Array", 2),
            (K::Uint32, "Uint32Array", 1),
            (K::Float64, "Float64Array", 1),
            (K::BigInt64, "BigInt64Array", 1),
        ];
        for (kind, ctor, len) in cases {
            let bytes = if kind.element_size() == 8 { vec![1, 0, 0, 0, 0, 0, 0, 0] } else { vec![1, 0, 0, 0] };
            let b = JsBuffer::new(cx(s), kind, bytes.clone()).expect("буфер");
            assert_eq!(b.kind(), kind);
            assert_eq!(b.to_vec(cx(s)), bytes);
            assert_eq!(g.create_data_property(cx(s), "b", b.into()), Ok(true));
            let shape = text(s, "[b.constructor.name, b.length ?? b.byteLength, (b.buffer ?? b).byteLength].join()");
            assert_eq!(shape, format!("{ctor},{len},{}", bytes.len()), "{ctor}");
        }
        assert!(JsBuffer::new(cx(s), K::Uint16, vec![1, 2, 3]).is_none());
        let empty = JsBuffer::new(cx(s), K::Uint8, Vec::new()).expect("пустой");
        assert_eq!(empty.byte_length(cx(s)), 0);
    });
}

fn size_one<'s>(cx: &mut untra_js::Scope<'s, '_>, _: &untra_js::Args<'s>) -> untra_js::Fallible<JsValue<'s>> {
    Ok(JsValue::number(cx, 1.0))
}

/// Эхо: `[this, число аргументов, аргумент 1 (за концом — undefined), данные]`.
fn echo<'s>(cx: &mut untra_js::Scope<'s, '_>, a: &untra_js::Args<'s>) -> untra_js::Fallible<JsValue<'s>> {
    let n = JsValue::number(cx, a.len() as f64);
    Ok(JsObject::array(cx, &[a.this(), n, a.get(1), a.get(5), a.data()]).into())
}

fn fails<'s>(_: &mut untra_js::Scope<'s, '_>, a: &untra_js::Args<'s>) -> untra_js::Fallible<JsValue<'s>> {
    if a.get(0).as_bool() == Some(true) {
        panic!("тело");
    }
    Err(untra_js::Error::Type("плохо".into()))
}

/// `JsFunction::native`: форма встроенной функции Chrome (имя, длина, `toString`,
/// без `prototype`, `new` — `TypeError`), получатель, аргументы, данные, ошибки и
/// паника тела; `realm_cached` — одна функция на realm, после сборки та же.
#[test]
fn native_functions() {
    use untra_js::JsFunction;
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        let g = object(s, "globalThis");
        let f = JsFunction::native(cx(s), size_one, "size", 0).expect("функция");
        assert_eq!(g.create_data_property(cx(s), "f", f.into()), Ok(true));
        assert_eq!(
            text(s, "[f.name, f.length, String(f), 'prototype' in f, Object.getOwnPropertyNames(f).join(':'), f(), \
                      Object.getOwnPropertyNames(Math.max).join(':'), Object.getPrototypeOf(f) === Function.prototype].join()"),
            "size,0,function size() { [native code] },false,length:name,1,length:name,true"
        );
        assert_eq!(text(s, "try { new f(); 'нет' } catch (e) { e.constructor.name + ': ' + e.message }"), "TypeError: f is not a constructor");
        let data = JsValue::string(cx(s), "d");
        let e = JsFunction::native_with_data(cx(s), echo, "echo", 2, data).expect("эхо");
        let anon = JsFunction::native(cx(s), echo, "", 0).expect("без имени");
        assert_eq!(g.create_data_property(cx(s), "e", e.into()), Ok(true));
        assert_eq!(g.create_data_property(cx(s), "anon", anon.into()), Ok(true));
        assert_eq!(text(s, "const r = e.call(globalThis, 7, 8); [r[0] === globalThis, r[1], r[2], r[3], r[4], e.length, e.name].join()"), "true,2,8,,d,2,echo");
        assert_eq!(text(s, "[anon.name === '', String(anon), anon()[4]].join()"), "true,function () { [native code] },");
        let bad = JsFunction::native(cx(s), fails, "bad", 1).expect("ошибка");
        assert_eq!(g.create_data_property(cx(s), "bad", bad.into()), Ok(true));
        assert_eq!(text(s, "try { bad(false) } catch (e) { e.constructor.name + ': ' + e.message }"), "TypeError: плохо");
        assert_eq!(text(s, "try { bad(true) } catch (e) { e.constructor.name + ': ' + e.message }"), "Error: Internal error.");

        // Одна функция на realm: тот же объект при повторе и после сборки, в другом
        // контексте — своя; ключ страница не видит.
        let a = JsFunction::realm_cached(cx(s), "size", size_one, "size", 0).expect("кэш");
        untra_js::testing::collect_garbage(cx(s));
        let b = JsFunction::realm_cached(cx(s), "size", size_one, "size", 0).expect("кэш");
        assert!(a == b);
        assert_eq!(text(s, "Object.getOwnPropertySymbols(globalThis).length + Reflect.ownKeys(globalThis).filter(k => String(k).includes('untra')).length"), "0");
        let other = glue::new_context(s, None);
        let s2 = &mut v8::ContextScope::new(s, other);
        let c = JsFunction::realm_cached(cx(s2), "size", size_one, "size", 0).expect("кэш");
        assert!(c != a);
        assert!(JsFunction::realm_cached(cx(s2), "size", size_one, "size", 0).expect("кэш") == c);
    });
}

/// Реакция: пишет в объект данных `{ok|err: value}`, возвращает `value + '!'`.
fn on_ok<'s>(cx: &mut untra_js::Scope<'s, '_>, a: &untra_js::Args<'s>) -> untra_js::Fallible<JsValue<'s>> {
    record(cx, a, "ok")
}

fn on_err<'s>(cx: &mut untra_js::Scope<'s, '_>, a: &untra_js::Args<'s>) -> untra_js::Fallible<JsValue<'s>> {
    record(cx, a, "err")
}

fn record<'s>(cx: &mut untra_js::Scope<'s, '_>, a: &untra_js::Args<'s>, key: &str) -> untra_js::Fallible<JsValue<'s>> {
    let log = a.data().as_object().expect("данные");
    let v = a.get(0);
    log.create_data_property(cx, key, v).map_err(|e| untra_js::Error::value(cx, e))?;
    let t = v.to_string_lossy(cx);
    if t == "throw" {
        return Err(untra_js::Error::Range("из реакции".into()));
    }
    Ok(JsValue::string(cx, &format!("{t}!")))
}

/// `ScriptPromise`: проверка «промис?», «a promise resolved/rejected with», реакции
/// Rust мимо подменённых `then`/`catch` страницы, производный промис, ошибка
/// реакции, «upon fulfillment/rejection», пометка «обработан».
#[test]
fn script_promises() {
    use untra_js::{JsPromise, ScriptPromise};
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        let g = object(s, "globalThis");
        // Проверка без исполнения кода страницы: прокси над промисом и объект с `then` — нет.
        let p = glue::js_value(eval(s, "globalThis.calls = 0; globalThis.p0 = Promise.resolve(1); p0"));
        assert!(p.as_promise().is_some());
        for src in ["new Proxy(p0, { get() { calls++ } })", "({ then() { calls++ } })", "1", "Promise"] {
            assert!(glue::js_value(eval(s, src)).as_promise().is_none(), "{src}");
        }
        assert!(ScriptPromise::resolved(cx(s), p).expect("промис") == p.as_promise().unwrap());
        let n = JsValue::number(cx(s), 5.0);
        let five = ScriptPromise::resolved(cx(s), n).expect("промис");
        let thenable = glue::js_value(eval(s, "({ then(r) { calls++; r('t') } })"));
        let tp = ScriptPromise::resolved(cx(s), thenable).expect("промис");
        let reason = JsValue::string(cx(s), "нет");
        let rej = ScriptPromise::rejected(cx(s), reason).expect("промис");
        let resolver = JsPromise::new(cx(s)).expect("резолвер");
        assert!(resolver.promise(cx(s)).object() == resolver.object(cx(s)));

        // Страница подменила `then`/`catch` и сам `then` промиса: реакции Rust их не видят.
        eval(s, "Promise.prototype.then = function () { calls += 100; throw 1 }; Promise.prototype.catch = Promise.prototype.then; 0");
        let mut logs = Vec::new();
        let mut derived = Vec::new();
        for (name, pr) in [("five", five), ("tp", tp), ("rej", rej), ("res", resolver.promise(cx(s)))] {
            let log = JsObject::object(cx(s));
            assert_eq!(g.create_data_property(cx(s), &format!("log_{name}"), log.into()), Ok(true));
            let d = pr.then(cx(s), on_ok, on_err, log.into()).expect("then");
            assert_eq!(g.create_data_property(cx(s), &format!("d_{name}"), d.into()), Ok(true));
            logs.push(log);
            derived.push(d);
        }
        let thr = JsValue::string(cx(s), "throw");
        resolver.resolve(cx(s), thr).expect("исполнен");
        glue::microtask_checkpoint(s);
        derived[3].mark_handled();
        let st = |s: &mut PinScope<'_, '_>, name: &str| {
            let d = eval(s, &format!("d_{name}"));
            let d: v8::Local<v8::Promise> = d.try_into().unwrap();
            let r = d.result(s).to_rust_string_lossy(s);
            let log = text(s, &format!("JSON.stringify(log_{name})"));
            format!("{:?} {r} {log}", d.state())
        };
        assert_eq!(st(s, "five"), "Fulfilled 5! {\"ok\":5}");
        assert_eq!(st(s, "tp"), "Fulfilled t! {\"ok\":\"t\"}");
        assert_eq!(st(s, "rej"), "Fulfilled нет! {\"err\":\"нет\"}");
        assert_eq!(st(s, "res"), "Rejected RangeError: из реакции {\"ok\":\"throw\"}");
        assert_eq!(text(s, "calls"), "1");

        // Только исполнение / только отклонение: другой исход переходит дальше как есть.
        let log = JsObject::object(cx(s));
        let reason = JsValue::string(cx(s), "r2");
        let rej2 = ScriptPromise::rejected(cx(s), reason).expect("промис");
        let a = rej2.upon_fulfillment(cx(s), on_ok, log.into()).expect("upon");
        let b = five.upon_rejection(cx(s), on_err, log.into()).expect("upon");
        let c = rej2.upon_rejection(cx(s), on_err, log.into()).expect("upon");
        a.mark_handled();
        glue::microtask_checkpoint(s);
        assert_eq!(g.create_data_property(cx(s), "lg", log.into()), Ok(true));
        assert_eq!(text(s, "JSON.stringify(lg)"), "{\"err\":\"r2\"}");
        for (pr, want) in [(a, "Rejected r2"), (b, "Fulfilled 5"), (c, "Fulfilled r2!")] {
            let l: v8::Local<v8::Promise> = glue::value_local(pr.into()).try_into().unwrap();
            let r = l.result(s).to_rust_string_lossy(s);
            assert_eq!(format!("{:?} {r}", l.state()), want);
        }

        // «Mark as handled»: \[\[PromiseIsHandled\]\] без реакций.
        let reason = JsValue::string(cx(s), "r3");
        let r3 = ScriptPromise::rejected(cx(s), reason).expect("промис");
        let l: v8::Local<v8::Promise> = glue::value_local(r3.into()).try_into().unwrap();
        assert!(!l.has_handler());
        r3.mark_handled();
        assert!(l.has_handler());
        let _ = (logs, derived);
    });
}

/// Представления над готовым `ArrayBuffer` (смещение, длина, все виды, границы),
/// `buffer`/`byte_offset`, `detach`, `transfer` (как Streams), неотсоединяемая память
/// WebAssembly.
#[test]
fn buffer_views_and_transfer() {
    use untra_js::{BufferKind as K, JsBuffer};
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        let g = object(s, "globalThis");
        let ab = JsBuffer::new(cx(s), K::ArrayBuffer, (0u8..16).collect()).expect("буфер");
        assert_eq!(g.create_data_property(cx(s), "ab", ab.into()), Ok(true));
        for (kind, ctor) in [
            (K::DataView, "DataView"),
            (K::Int8, "Int8Array"),
            (K::Uint8, "Uint8Array"),
            (K::Uint8Clamped, "Uint8ClampedArray"),
            (K::Int16, "Int16Array"),
            (K::Uint16, "Uint16Array"),
            (K::Int32, "Int32Array"),
            (K::Uint32, "Uint32Array"),
            (K::Float16, "Float16Array"),
            (K::Float32, "Float32Array"),
            (K::Float64, "Float64Array"),
            (K::BigInt64, "BigInt64Array"),
            (K::BigUint64, "BigUint64Array"),
        ] {
            let size = kind.element_size();
            let v = JsBuffer::new_view(cx(s), kind, ab, 8, 1).expect(ctor);
            assert_eq!(v.kind(), kind);
            assert_eq!((v.byte_offset(), v.byte_length(cx(s))), (8, size), "{ctor}");
            assert_eq!(v.to_vec(cx(s)), (8u8..8 + size as u8).collect::<Vec<_>>(), "{ctor}");
            assert!(JsValue::from(v.buffer(cx(s)).expect("буфер")) == JsValue::from(ab));
            // Тем же конструктором, что у исходного.
            let same = JsBuffer::new_view(cx(s), v.kind(), ab, 0, 2).expect(ctor);
            assert_eq!(g.create_data_property(cx(s), "v", same.into()), Ok(true));
            assert_eq!(text(s, "[v.constructor.name, v.buffer === ab, v.byteOffset, v.byteLength].join()"), format!("{ctor},true,0,{}", 2 * size));
            // Границы: за концом, смещение не кратно элементу, длина с переполнением.
            assert!(JsBuffer::new_view(cx(s), kind, ab, 16, 1).is_none(), "{ctor}");
            assert!(JsBuffer::new_view(cx(s), kind, ab, 16, 0).is_some(), "{ctor}");
            assert!(JsBuffer::new_view(cx(s), kind, ab, 0, usize::MAX).is_none(), "{ctor}");
            if size > 1 {
                assert!(JsBuffer::new_view(cx(s), kind, ab, 1, 1).is_none(), "{ctor}");
            }
        }
        assert!(JsBuffer::new_view(cx(s), K::ArrayBuffer, ab, 0, 1).is_none());
        let view = JsBuffer::new_view(cx(s), K::Uint8, ab, 4, 4).expect("вид");
        assert!(JsBuffer::new_view(cx(s), K::Uint8, view, 0, 1).is_none(), "над представлением — нет");
        assert_eq!(ab.byte_offset(), 0);
        assert!(JsValue::from(ab.buffer(cx(s)).expect("сам")) == JsValue::from(ab));
        // Малый массив в куче V8: `buffer` выносит его в хранилище.
        let small = glue::js_value(eval(s, "new Uint8Array([1, 2, 3]).subarray(1)")).as_buffer().expect("массив");
        assert_eq!(small.byte_offset(), 1);
        assert!(!small.is_detached(cx(s)));
        assert_eq!(small.buffer(cx(s)).expect("буфер").byte_length(cx(s)), 3);

        // Перенос: байты в новом буфере, старый и его представления отсоединены.
        assert!(!ab.is_detached(cx(s)) && !view.is_detached(cx(s)));
        let moved = ab.transfer(cx(s)).expect("перенос");
        assert!(ab.is_detached(cx(s)) && view.is_detached(cx(s)) && !moved.is_detached(cx(s)));
        assert_eq!(moved.to_vec(cx(s)), (0u8..16).collect::<Vec<_>>());
        assert_eq!((ab.byte_length(cx(s)), view.byte_length(cx(s)), view.byte_offset()), (0, 0, 0));
        assert_eq!(text(s, "[ab.byteLength, ab.detached].join()"), "0,true");
        assert!(JsBuffer::new_view(cx(s), K::Uint8, ab, 0, 0).is_none(), "над отсоединённым — нет");
        let err = |s: &mut PinScope<'_, '_>, e: untra_js::Error| {
            let v = e.into_value(cx(s)).expect("значение");
            v.to_string_lossy(cx(s))
        };
        let e = ab.transfer(cx(s)).err().expect("отсоединён");
        assert_eq!(err(s, e), "TypeError: Could not transfer ArrayBuffer");
        assert!(ab.detach(cx(s)).is_ok(), "повторное отсоединение — ничего");
        let e = view.transfer(cx(s)).err().expect("представление");
        assert_eq!(err(s, e), "TypeError: Could not transfer ArrayBuffer");
        // Отсоединение без переноса.
        let other = JsBuffer::new(cx(s), K::Uint16, vec![1, 0, 2, 0]).expect("массив");
        let ob = other.buffer(cx(s)).expect("буфер");
        ob.detach(cx(s)).expect("отсоединён");
        assert!(other.is_detached(cx(s)) && other.to_vec(cx(s)).is_empty());
        // Память WebAssembly не отсоединяется.
        let wasm = glue::js_value(eval(s, "new WebAssembly.Memory({ initial: 1 }).buffer")).as_buffer().expect("память");
        let e = wasm.transfer(cx(s)).err().expect("WebAssembly");
        assert_eq!(err(s, e), "TypeError: Could not transfer ArrayBuffer");
        let e = wasm.detach(cx(s)).expect_err("WebAssembly");
        assert_eq!(err(s, e), "TypeError: Could not transfer ArrayBuffer");
        assert!(!wasm.is_detached(cx(s)));
        // Общая память читается копией: целиком и окном представления.
        let shared = "globalThis.sab = new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true }).buffer; new Uint8Array(sab).set([1, 2, 3, 4])";
        let whole = glue::js_value(eval(s, &format!("{shared}; sab"))).as_buffer().expect("общий буфер");
        let window = glue::js_value(eval(s, "new Uint8Array(sab, 1, 3)")).as_buffer().expect("окно");
        assert!(whole.is_shared(cx(s)) && window.is_shared(cx(s)));
        let bytes = whole.to_vec(cx(s));
        assert_eq!((bytes.len(), &bytes[..5]), (65536, &[1, 2, 3, 4, 0][..]));
        assert_eq!(window.to_vec(cx(s)), [2, 3, 4]);
        // Растяжимый буфер: результат — фиксированной длины с байтами текущей длины.
        let rab = glue::js_value(eval(
            s,
            "globalThis.rab = new ArrayBuffer(2, { maxByteLength: 16 }); rab.resize(5); new Uint8Array(rab).set([1, 2, 3, 4, 5]); rab",
        ))
        .as_buffer()
        .expect("буфер");
        let fixed = rab.transfer(cx(s)).expect("перенос");
        assert_eq!(g.create_data_property(cx(s), "fixed", fixed.into()), Ok(true));
        assert_eq!(
            text(s, "[rab.detached, fixed.resizable, fixed.maxByteLength, fixed.byteLength, [...new Uint8Array(fixed)]].join()"),
            "true,false,5,5,1,2,3,4,5"
        );
    });
}

/// `JsValue::boolean`, `to_object` (ECMAScript `ToObject`), `as_any_gc` (объект
/// реализации без имени типа), `as_own_promise` (только свой промис `JsPromise::new`).
#[test]
fn boolean_to_object_any_gc_own_promise() {
    use untra_js::{JsPromise, ScriptPromise, ValueKind};
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        let g = object(s, "globalThis");

        // Примитив `boolean`, не объект `Boolean`.
        for b in [true, false] {
            let v = JsValue::boolean(cx(s), b);
            assert_eq!(v.as_bool(), Some(b));
            assert_eq!(v.kind(cx(s)), ValueKind::Boolean);
            assert_eq!(g.create_data_property(cx(s), "b", v), Ok(true));
            assert_eq!(text(s, "typeof b + ':' + b"), format!("boolean:{b}"));
        }

        // `ToObject`: объект — он сам; примитив — обёртка текущего контекста.
        let o = object(s, "globalThis.o1 = {}; o1");
        assert!(JsValue::from(o).to_object(cx(s)).ok() == Some(o));
        let n = JsValue::number(cx(s), 5.0);
        let st = JsValue::string(cx(s), "ab");
        let t = JsValue::boolean(cx(s), true);
        let sym = glue::js_value(eval(s, "Symbol('q')"));
        for (name, v) in [("n", n), ("st", st), ("t", t), ("sym", sym)] {
            let w = v.to_object(cx(s)).expect("объект");
            assert_eq!(g.create_data_property(cx(s), name, w.into()), Ok(true));
        }
        assert_eq!(
            text(
                s,
                "[n instanceof Number, n.valueOf(), st instanceof String, st.length, t instanceof Boolean, \
                 typeof sym, sym instanceof Symbol, sym.description].join()"
            ),
            "true,5,true,2,true,object,true,q"
        );
        for v in [JsValue::undefined(cx(s)), JsValue::null(cx(s))] {
            let e = v.to_object(cx(s)).err().expect("TypeError");
            assert_eq!(g.create_data_property(cx(s), "e", e), Ok(true));
            assert_eq!(
                text(s, "[e instanceof TypeError, e.message].join()"),
                "true,Cannot convert undefined or null to object"
            );
        }
        // Обёртка — в текущем контексте, а не в контексте значения.
        let other = glue::new_context(s, None);
        other.set_security_token(context.get_security_token(s));
        {
            let s = &mut v8::ContextScope::new(s, other);
            let w = n.to_object(cx(s)).expect("объект");
            let og = s.get_current_context().global(s);
            let k = v8::String::new(s, "w").unwrap();
            og.set(s, k.into(), glue::object_local(w).into());
        }
        let og = other.global(s);
        set(s, "other", og.into());
        assert_eq!(text(s, "[other.w instanceof other.Number, other.w instanceof Number].join()"), "true,false");

        // Объект реализации без имени типа.
        let w = Gc::new(cx(s), Win { wrapper: WrapperSlot::new(), id: 7 });
        glue::bind_global(s, context, w);
        let gv = JsValue::from(g);
        let any = gv.as_any_gc(cx(s)).expect("окно");
        assert!(any.downcast::<Win>().is_some_and(|x| Gc::ptr_eq(x, w)));
        for src in ["({})", "1", "new Proxy(globalThis, {})", "Object.create(globalThis)"] {
            let v = glue::js_value(eval(s, src));
            assert!(v.as_any_gc(cx(s)).is_none(), "{src}");
        }

        // Свой промис: из значения — резолвер того же промиса.
        let own = JsPromise::new(cx(s)).expect("резолвер");
        let pv = JsValue::from(own);
        assert_eq!(g.create_data_property(cx(s), "own", pv), Ok(true));
        // Отметка странице не видна, тождество через код страницы сохраняется.
        assert_eq!(text(s, "Reflect.ownKeys(own).length + ':' + Object.getOwnPropertySymbols(own).length"), "0:0");
        let back = glue::js_value(eval(s, "[own][0]"));
        let r = back.as_own_promise(cx(s)).expect("свой промис");
        assert!(r.object(cx(s)) == own.object(cx(s)));
        let one = JsValue::number(cx(s), 1.0);
        r.resolve(cx(s), one).expect("исполнен");
        let l: v8::Local<v8::Promise> = glue::value_local(pv).try_into().unwrap();
        assert_eq!(l.state(), v8::PromiseState::Fulfilled);
        // Чужие промисы и не промисы — `None`.
        let page = glue::js_value(eval(s, "Promise.resolve(2)"));
        let five = JsValue::number(cx(s), 5.0);
        let made = JsValue::from(ScriptPromise::resolved(cx(s), five).expect("промис"));
        let proxy = glue::js_value(eval(s, "new Proxy(own, {})"));
        let sub = glue::js_value(eval(s, "new (class extends Promise {})(() => {})"));
        for v in [page, made, proxy, sub, one, JsValue::from(g)] {
            assert!(v.as_own_promise(cx(s)).is_none());
        }
    });
}

fn set(scope: &mut PinScope<'_, '_>, n: &str, v: v8::Local<'_, v8::Value>) {
    let g = scope.get_current_context().global(scope);
    let k = v8::String::new(scope, n).unwrap();
    g.set(scope, k.into(), v);
}

/// `creation_global`: объект за глобальным объектом realm создания функции или
/// объекта (колбэк слушателя), без чтения свойств; не привязан, снят, прокси — `None`.
#[test]
fn creation_global_of_callbacks() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let main = glue::new_context(hs, None);
        let other = glue::new_context(hs, None);
        let bare = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, main);
        let token = main.get_security_token(s);
        other.set_security_token(token);
        bare.set_security_token(token);
        for (ctx, id) in [(main, 1), (other, 2)] {
            let w = Gc::new(cx(s), Win { wrapper: WrapperSlot::new(), id });
            glue::bind_global(s, ctx, w);
        }
        for (name, ctx) in [("other", other), ("bare", bare)] {
            let g = ctx.global(s);
            set(s, name, g.into());
        }
        let id_of = |s: &mut PinScope<'_, '_>, src: &str| -> Option<u32> {
            let o = object(s, src);
            untra_js::creation_global(cx(s), o).and_then(|a| a.downcast::<Win>()).map(|w| w.id)
        };
        // Колбэк из другого realm: функция и объект с `handleEvent`.
        assert_eq!(id_of(s, "other.eval('(function () {})')"), Some(2));
        assert_eq!(id_of(s, "other.eval('({ handleEvent() {} })')"), Some(2));
        assert_eq!(id_of(s, "other.Function('return 1')"), Some(2));
        assert_eq!(id_of(s, "(function () {})"), Some(1));
        assert_eq!(id_of(s, "({ handleEvent() {} })"), Some(1));
        // Подмена `constructor` и прототипа не действует, свойства не читаются.
        assert_eq!(
            id_of(
                s,
                "globalThis.reads = 0; var f = other.eval('(function () {})'); \
                 Object.defineProperty(f, 'constructor', { get() { reads++; return Function } }); \
                 Object.setPrototypeOf(f, Function.prototype); f"
            ),
            Some(2)
        );
        assert_eq!(
            id_of(s, "var o = other.eval('({})'); o.constructor = Object; Object.setPrototypeOf(o, Object.prototype); o"),
            Some(2)
        );
        assert_eq!(text(s, "reads"), "0");
        // Realm без привязки — `None`.
        assert_eq!(id_of(s, "bare.eval('(function () {})')"), None);
        // Прокси — realm создания самого прокси, не цели; ловушки не исполняются.
        let traps = "{ get() { reads++ }, getPrototypeOf() { reads++ } }";
        assert_eq!(id_of(s, &format!("new Proxy(other.eval('(function () {{}})'), {traps})")), Some(1));
        assert_eq!(id_of(s, "other.eval('new Proxy(function () {}, {})')"), Some(2));
        assert_eq!(text(s, "reads"), "0");
        // Снятый контекст — `None`.
        let f = object(s, "other.eval('(function () {})')");
        glue::detach_context(s, other);
        assert!(untra_js::creation_global(cx(s), f).is_none());
        assert_eq!(id_of(s, "(function () {})"), Some(1));
    });
}
