//! Структурное клонирование со списком переноса (`Serialized::serialize_transfer`,
//! `deserialize_transfer`): `ArrayBuffer` отсоединяются и переходят в клон,
//! платформенные объекты переносимых типов (`Transferable`) пишутся номером;
//! тексты `DataCloneError` — Blink 157.
#![forbid(unsafe_code)]

use untra_js::{Error, Gc, JsObject, Scope, Serialized, Trace, Transferable, Wrappable, WrapperSlot};
use untra_js_core::glue::{self, cx};
use untra_js_core::v8::{self, FunctionCallbackArguments, Local, PinScope, Value};

/// Переносимый тип (как `ReadableStream`): `locked` — отказ проверки при записи.
#[derive(Trace)]
struct Stream {
    wrapper: WrapperSlot,
    locked: bool,
    panics: bool,
}

impl Wrappable for Stream {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Stream"
    }
}

impl Transferable for Stream {
    fn transfer_check(&self, _cx: &mut Scope<'_, '_>) -> Result<(), String> {
        assert!(!self.panics, "сбой проверки");
        if self.locked { Err("A Stream could not be cloned because it was locked".into()) } else { Ok(()) }
    }
}

/// Переносимый тип с именем на гласную.
#[derive(Trace)]
struct Orb {
    wrapper: WrapperSlot,
}

impl Wrappable for Orb {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Orb"
    }
}

impl Transferable for Orb {}

/// Платформенный тип без отметки переносимости.
#[derive(Trace)]
struct Plain {
    wrapper: WrapperSlot,
}

impl Wrappable for Plain {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Plain"
    }
}

fn noop_cb<'s>(_s: &mut PinScope<'s, '_>, _a: FunctionCallbackArguments<'s>) -> untra_js::Fallible<Option<Local<'s, Value>>> {
    Ok(None)
}

fn eval<'s>(scope: &mut PinScope<'s, '_>, src: &str) -> Local<'s, Value> {
    let s = v8::String::new(scope, src).unwrap();
    v8::Script::compile(scope, s, None).unwrap().run(scope).unwrap()
}

fn text(scope: &mut PinScope<'_, '_>, src: &str) -> String {
    let v = eval(scope, src);
    v.to_rust_string_lossy(scope)
}

fn object<'s>(scope: &mut PinScope<'s, '_>, src: &str) -> JsObject<'s> {
    glue::js_object(eval(scope, src).try_into().unwrap())
}

fn set<'s>(scope: &mut PinScope<'s, '_>, key: &str, v: untra_js::JsValue<'s>) {
    let g = object(scope, "globalThis");
    assert_eq!(g.create_data_property(cx(scope), key, v), Ok(true));
}

/// Шаблоны `Stream`, `Orb`, `Plain`; на глобальном — обёртки `s1`, `s2`, `r1`, `r2`
/// (`Stream`), `locked`, `bad` (проверка паникует), `orb`, `plain`.
fn page(s: &mut PinScope<'_, '_>) {
    for name in ["Stream", "Orb", "Plain"] {
        let t = glue::function_template(s, noop_cb, 0, None);
        t.set_class_name(v8::String::new(s, name).unwrap());
        glue::register_interface(s, name, t);
    }
    untra_js::register_transferable::<Stream>(cx(s));
    untra_js::register_transferable::<Orb>(cx(s));
    for (key, locked, panics) in
        [("s1", false, false), ("s2", false, false), ("r1", false, false), ("r2", false, false), ("locked", true, false), ("bad", false, true)]
    {
        let g = Gc::new(cx(s), Stream { wrapper: WrapperSlot::new(), locked, panics });
        let o = untra_js::to_js(cx(s), g);
        set(s, key, o.into());
    }
    let orb = Gc::new(cx(s), Orb { wrapper: WrapperSlot::new() });
    let o = untra_js::to_js(cx(s), orb);
    set(s, "orb", o.into());
    let plain = Gc::new(cx(s), Plain { wrapper: WrapperSlot::new() });
    let o = untra_js::to_js(cx(s), plain);
    set(s, "plain", o.into());
}

fn list<'s>(scope: &mut PinScope<'s, '_>, names: &[&str]) -> Vec<JsObject<'s>> {
    names.iter().map(|n| object(scope, n)).collect()
}

fn clone_error(r: untra_js::Fallible<Serialized>) -> String {
    match r {
        Err(Error::Dom { name: "DataCloneError", message }) => message,
        other => panic!("ожидалась DataCloneError: {other:?}"),
    }
}

/// `ArrayBuffer` из списка: исходный отсоединён (с представлениями), в клоне —
/// новый объект над тем же хранилищем (байты, растяжимость); хранилище забирает
/// первая десериализация, вторая — `null`.
#[test]
fn array_buffers_move() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        let v = object(
            s,
            "globalThis.ab = new ArrayBuffer(8); globalThis.u = new Uint8Array(ab); u[0] = 7; u[7] = 9; \
             globalThis.rz = new ArrayBuffer(4, { maxByteLength: 16 }); \
             globalThis.kept = new ArrayBuffer(2); ({ ab, u, again: ab, rz, kept })",
        );
        let transfer = list(s, &["ab", "rz"]);
        let ser = Serialized::serialize_transfer(cx(s), v.into(), &transfer).expect("клон");
        assert_eq!(text(s, "[ab.detached, ab.byteLength, u.length, rz.detached, kept.detached].join()"), "true,0,0,true,false");
        let copy = ser.deserialize(cx(s));
        set(s, "c", copy);
        assert_eq!(
            text(s, "[c.ab !== ab, c.ab.byteLength, c.u[0], c.u[7], c.u.buffer === c.ab, c.again === c.ab, c.rz.resizable, c.rz.maxByteLength, c.kept !== kept].join()"),
            "true,8,7,9,true,true,true,16,true"
        );
        // Хранилища уже забраны: повторная десериализация — `null`.
        assert!(ser.clone().deserialize(cx(s)).is_null());
    });
}

/// Ошибки списка переноса (Blink `ExtractTransferables`,
/// `TransferArrayBufferContents`); при ошибке ничего не отсоединено.
#[test]
fn transfer_list_errors() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        page(s);
        eval(
            s,
            "globalThis.a = new ArrayBuffer(4); globalThis.b = new ArrayBuffer(4); \
             globalThis.gone = new ArrayBuffer(4); gone.transfer(); \
             globalThis.sab = new SharedArrayBuffer(4); globalThis.mem = new WebAssembly.Memory({ initial: 1 }).buffer",
        );
        let v = object(s, "({ a })");
        let cases: [(&[&str], &str); 7] = [
            (&["a", "b", "a"], "ArrayBuffer at index 2 is a duplicate of an earlier ArrayBuffer."),
            (&["a", "({})"], "Value at index 1 does not have a transferable type."),
            (&["sab"], "Value at index 0 does not have a transferable type."),
            (&["plain"], "Value at index 0 does not have a transferable type."),
            (&["s1", "a", "s1"], "Stream at index 2 is a duplicate of an earlier Stream."),
            (&["a", "gone"], "ArrayBuffer at index 1 is already detached."),
            (&["b", "s1", "gone"], "ArrayBuffer at index 1 is already detached."),
        ];
        for (names, want) in cases {
            let transfer = list(s, names);
            assert_eq!(clone_error(Serialized::serialize_transfer(cx(s), v.into(), &transfer)), want, "{names:?}");
            assert_eq!(text(s, "[a.detached, b.detached].join()"), "false,false", "{names:?}");
        }
        // Память WebAssembly не отсоединяется: `TypeError`, номер — среди `ArrayBuffer`.
        let transfer = list(s, &["s1", "mem"]);
        let r = Serialized::serialize_transfer(cx(s), v.into(), &transfer);
        assert!(
            matches!(&r, Err(Error::Type(m)) if m == "ArrayBuffer at index 0 is not detachable and could not be transferred."),
            "{r:?}"
        );
        // Отказ записи значения — буферы списка не отсоединены.
        let f = object(s, "({ a, f() {} })");
        let transfer = list(s, &["a"]);
        assert_eq!(clone_error(Serialized::serialize_transfer(cx(s), f.into(), &transfer)), "f() {} could not be cloned.");
        assert_eq!(text(s, "a.detached"), "false");
        // Общая память без межсайтовой изоляции: ошибка записи значения раньше неё
        // (буферы не тронуты), а её отказ — после переноса буферов (Blink
        // `Serialize`: после `FinalizeTransfer`), буфер списка уже отсоединён.
        let v = object(s, "[sab, function g() {}]");
        let transfer = list(s, &["a"]);
        assert_eq!(clone_error(Serialized::serialize_transfer(cx(s), v.into(), &transfer)), "function g() {} could not be cloned.");
        assert_eq!(text(s, "a.detached"), "false");
        let v = object(s, "({ sab, a })");
        let transfer = list(s, &["a"]);
        assert_eq!(
            clone_error(Serialized::serialize_transfer(cx(s), v.into(), &transfer)),
            "SharedArrayBuffer transfer requires self.crossOriginIsolated."
        );
        assert_eq!(text(s, "[a.detached, b.detached].join()"), "true,false");
        let v = object(s, "({ sab })");
        assert_eq!(clone_error(Serialized::serialize(cx(s), v.into(), true)), "A SharedArrayBuffer can not be serialized for storage.");
    });
}

/// Платформенные объекты из списка — номер среди платформенных объектов списка;
/// на принимающей стороне — объекты вызывающего; вне списка, отказ проверки,
/// паника проверки — ошибки.
#[test]
fn host_objects_by_index() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        page(s);
        let v = object(s, "globalThis.buf = new ArrayBuffer(1); ({ x: s2, y: s1, z: [s2], buf })");
        let transfer = list(s, &["s1", "buf", "s2"]);
        let ser = Serialized::serialize_transfer(cx(s), v.into(), &transfer).expect("клон");
        let received = list(s, &["r1", "r2"]);
        let copy = ser.deserialize_transfer(cx(s), &received);
        set(s, "c", copy);
        assert_eq!(text(s, "[c.x === r2, c.y === r1, c.z[0] === r2, c.buf.byteLength, buf.detached].join()"), "true,true,true,1,true");
        // Номера нет среди полученных — `null`.
        let (v, transfer) = (object(s, "({ y: s1 })"), list(s, &["s1"]));
        let ser = Serialized::serialize_transfer(cx(s), v.into(), &transfer).expect("клон");
        assert!(ser.deserialize_transfer(cx(s), &[]).is_null());
        // Объект в списке, но не в значении — клон без него.
        let (v, transfer) = (object(s, "({ n: 1 })"), list(s, &["s1"]));
        let ser = Serialized::serialize_transfer(cx(s), v.into(), &transfer).expect("клон");
        let d = ser.deserialize(cx(s));
        set(s, "d", d);
        assert_eq!(text(s, "d.n"), "1");

        let cases: [(&str, &[&str], &str); 4] = [
            ("({ s1 })", &[], "A Stream could not be cloned because it was not transferred."),
            ("({ s1, s2 })", &["s1"], "A Stream could not be cloned because it was not transferred."),
            ("[orb]", &[], "An Orb could not be cloned because it was not transferred."),
            ("({ locked })", &["locked"], "A Stream could not be cloned because it was locked"),
        ];
        for (src, names, want) in cases {
            let v = object(s, src);
            let transfer = list(s, names);
            assert_eq!(clone_error(Serialized::serialize_transfer(cx(s), v.into(), &transfer)), want, "{src}");
        }
        // Без списка переносимый объект тоже не клонируется.
        let v = object(s, "({ s1 })");
        assert_eq!(clone_error(Serialized::serialize(cx(s), v.into(), false)), "A Stream could not be cloned because it was not transferred.");
        // Паника проверки — внутренняя ошибка, не исключение страницы.
        let v = object(s, "[bad]");
        let transfer = list(s, &["bad"]);
        let r = Serialized::serialize_transfer(cx(s), v.into(), &transfer);
        assert!(matches!(&r, Err(Error::Error(m)) if m == "Internal error."), "{r:?}");
        // Не переносимый платформенный объект без шагов сериализации — прежний текст.
        let v = object(s, "({ plain })");
        assert_eq!(clone_error(Serialized::serialize_transfer(cx(s), v.into(), &[])), "Plain object could not be cloned.");
    });
}

/// Текст паники проверки из [`host_objects_by_index`] — в stderr.
#[test]
fn check_panic_goes_to_stderr() {
    let err = crate::el::child_stderr("transfer::host_objects_by_index");
    assert!(err.contains("untra internal error: сбой проверки"), "{err}");
}
