//! Вложения структурного клона (`attach_to_clone`, `clone_attachment`): в байтах клона — номер, объект
//! живёт вместе с клоном; номер действителен только в своём клоне, для хранения вложений нет.
#![forbid(unsafe_code)]

use std::sync::{Arc, Weak};
use untra_js::{Error, Gc, JsValue, Serialized, Trace, Wrappable, WrapperSlot, attach_to_clone, clone_attachment};
use untra_js_core::glue::{self, cx};
use untra_js_core::v8::{self, FunctionCallbackArguments, Local, Object, PinScope, Value};

/// Платформенный объект с внешним содержимым (как `File`).
#[derive(Trace)]
struct Held {
    wrapper: WrapperSlot,
    #[no_trace]
    content: Arc<String>,
}

impl Wrappable for Held {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Held"
    }
}

fn held<'s>(s: &mut PinScope<'s, '_>, content: Arc<String>) -> Local<'s, Object> {
    let g = Gc::new(cx(s), Held { wrapper: WrapperSlot::new(), content });
    glue::to_js(s, g)
}

/// Номер вложения или, для хранения, содержимое с отметкой.
fn write<'s>(s: &mut PinScope<'s, '_>, o: Local<'s, Object>) -> Option<Vec<u8>> {
    let content = JsValue::from(glue::js_object(o)).downcast::<Held>(cx(s))?.content.clone();
    if content.starts_with("отказ") {
        Serialized::refuse_object(&content);
    }
    Some(match attach_to_clone(content.clone()) {
        Some(id) => id.to_le_bytes().to_vec(),
        None => [b"text:", content.as_bytes()].concat(),
    })
}

fn read<'s>(s: &mut PinScope<'s, '_>, d: &[u8]) -> Option<Local<'s, Object>> {
    let content = match d.strip_prefix(b"text:") {
        Some(t) => Arc::new(String::from_utf8(t.to_vec()).ok()?),
        None => clone_attachment(u32::from_le_bytes(d.try_into().ok()?))?.downcast::<String>().ok()?,
    };
    Some(held(s, content))
}

fn noop<'s>(_s: &mut PinScope<'s, '_>, _a: FunctionCallbackArguments<'s>) -> untra_js::Fallible<Option<Local<'s, Value>>> {
    Ok(None)
}

/// Клонирует свой аргумент и возвращает копию (как `structuredClone`).
fn nested<'s>(s: &mut PinScope<'s, '_>, a: FunctionCallbackArguments<'s>) -> untra_js::Fallible<Option<Local<'s, Value>>> {
    let ser = Serialized::serialize(cx(s), glue::js_value(a.get(0)), false)?;
    let copy = ser.deserialize(cx(s));
    Ok(Some(glue::value_local(copy)))
}

fn eval<'s>(s: &mut PinScope<'s, '_>, src: &str) -> Local<'s, Value> {
    let src = v8::String::new(s, src).unwrap();
    v8::Script::compile(s, src, None).unwrap().run(s).unwrap()
}

fn set<'s>(s: &mut PinScope<'s, '_>, key: &str, v: Local<'s, Value>) {
    let g = glue::js_object(eval(s, "globalThis").try_into().unwrap());
    assert_eq!(g.create_data_property(cx(s), key, glue::js_value(v)), Ok(true));
}

/// Содержимое объекта на глобальном; не `Held` — `None`.
fn content(s: &mut PinScope<'_, '_>, src: &str) -> Option<String> {
    let o: Local<'_, Object> = eval(s, src).try_into().ok()?;
    let h = JsValue::from(glue::js_object(o)).downcast::<Held>(cx(s))?;
    Some(h.content.as_str().to_string())
}

fn page(test: impl FnOnce(&mut PinScope<'_, '_>)) {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        glue::set_host_codec(hs, glue::HostCodec { write, read });
        let context = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, context);
        let t = glue::function_template(s, noop, 0, None);
        t.set_class_name(v8::String::new(s, "Held").unwrap());
        glue::register_interface(s, "Held", t);
        test(s);
    });
}

fn serialize(s: &mut PinScope<'_, '_>, src: &str, storage: bool) -> Serialized {
    let v = glue::js_value(eval(s, src));
    Serialized::serialize(cx(s), v, storage).expect("клон")
}

/// Клон держит вложение и отпускает его вместе с последней своей копией: ни запись, ни чтение
/// ссылок не оставляют.
#[test]
fn attachment_lives_with_clone() {
    page(|s| {
        let file = Arc::new("содержимое".to_string());
        let weak: Weak<String> = Arc::downgrade(&file);
        let o = held(s, file);
        set(s, "h", o.into());
        let before = weak.strong_count();
        let ser = serialize(s, "[h, h, {h}]", false);
        assert_eq!(weak.strong_count(), before + 1, "один объект значения — одно вложение");
        let sent = ser.clone();
        drop(ser);
        assert_eq!(weak.strong_count(), before + 1, "непрочитанное сообщение держит вложение");
        let back = sent.deserialize(cx(s));
        set(s, "c", glue::value_local(back));
        assert_eq!(content(s, "c[0]").as_deref(), Some("содержимое"));
        assert_eq!(content(s, "c[0] === c[1] && c[1] === c[2].h && c[0] !== h ? c[2].h : 0").as_deref(), Some("содержимое"));
        // Копия на странице держит содержимое сама.
        drop(sent);
        assert_eq!(weak.strong_count(), before + 1);
        // Отказ записи после вложения тоже ничего не держит.
        let v = glue::js_value(eval(s, "[h, () => 1]"));
        assert!(Serialized::serialize(cx(s), v, false).is_err());
        assert_eq!(weak.strong_count(), before + 1);
        assert_eq!(clone_attachment(0).map(|_| ()), None, "вне чтения клона номеров нет");
        assert_eq!(attach_to_clone(Arc::new(0u8)), None, "вне записи клона вложить некуда");
    });
}

/// Номер чужого клона — отказ (`null`), а не другой объект.
#[test]
fn foreign_number_is_refused() {
    page(|s| {
        let (a, b) = (held(s, Arc::new("a".into())), held(s, Arc::new("b".into())));
        set(s, "a", a.into());
        set(s, "b", b.into());
        let two = serialize(s, "[a, b]", false);
        let bytes = two.to_bytes().expect("байты").to_vec();
        assert!(!bytes.windows(5).any(|w| w == b"text:"), "содержимого в байтах нет");
        // Те же байты без вложений: номера есть, объектов нет.
        assert!(Serialized::from_bytes(bytes).deserialize(cx(s)).is_null());
        let copy = two.deserialize(cx(s));
        set(s, "c", glue::value_local(copy));
        assert_eq!((content(s, "c[0]"), content(s, "c[1]")), (Some("a".into()), Some("b".into())));
    });
}

/// Клон внутри клона (геттер страницы зовёт `structuredClone`): у каждого свой список и номера.
#[test]
fn nested_clone_has_own_numbers() {
    page(|s| {
        for (key, text) in [("a", "a"), ("b", "b"), ("x", "x")] {
            let o = held(s, Arc::new(text.into()));
            set(s, key, o.into());
        }
        let f = glue::function_template(s, nested, 1, None);
        let f = f.get_function(s).expect("функция");
        set(s, "clone", f.into());
        let ser = serialize(s, "({a, get m() { globalThis.inner = clone([x, b]); return b; }, x})", false);
        let copy = ser.deserialize(cx(s));
        set(s, "c", glue::value_local(copy));
        for (src, want) in [("c.a", "a"), ("c.m", "b"), ("c.x", "x"), ("inner[0]", "x"), ("inner[1]", "b")] {
            assert_eq!(content(s, src).as_deref(), Some(want), "{src}");
        }
    });
}

/// Отказ шагов (`Serialized::refuse_object`) прерывает запись на объекте: `DataCloneError` с его
/// текстом, следующий геттер не исполняется, буфер списка переноса цел. Отказ вложенной записи
/// внешнюю не трогает.
#[test]
fn steps_refuse_object() {
    page(|s| {
        for (key, text) in [("no", "отказ объекта"), ("ok", "да")] {
            let o = held(s, Arc::new(text.into()));
            set(s, key, o.into());
        }
        let f = glue::function_template(s, nested, 1, None);
        let f = f.get_function(s).expect("функция");
        set(s, "clone", f.into());
        #[track_caller]
        fn refused(r: untra_js::Fallible<Serialized>) {
            match r {
                Err(Error::Dom { name, message }) => assert_eq!((name, &*message), ("DataCloneError", "отказ объекта")),
                r => panic!("{:?}", r.err()),
            }
        }
        let v = glue::js_value(eval(s, "globalThis.ran = 0; globalThis.buf = new ArrayBuffer(8); ({buf, no, get x() { ran++; throw 1; }})"));
        let buf = glue::js_object(eval(s, "buf").try_into().unwrap());
        refused(Serialized::serialize_transfer(cx(s), v, &[buf]));
        assert_eq!(eval(s, "ran + ' ' + buf.byteLength").to_rust_string_lossy(s), "0 8");
        let v = glue::js_value(eval(s, "[ok, no]"));
        refused(Serialized::serialize(cx(s), v, true));
        let ser = serialize(s, "({ok, get x() { try { clone(no); return 'клон'; } catch (e) { return ok; } }})", false);
        let copy = ser.deserialize(cx(s));
        set(s, "c", glue::value_local(copy));
        assert_eq!((content(s, "c.ok"), content(s, "c.x")), (Some("да".into()), Some("да".into())));
        let v = glue::js_value(eval(s, "[{get x() { return clone(ok); }}, no]"));
        refused(Serialized::serialize(cx(s), v, false));
        // Вне шагов отказ ни к чему не относится.
        Serialized::refuse_object("отказ вне шагов");
        serialize(s, "[ok]", false);
    });
}

/// Клон для хранения вложений не держит: содержимое в байтах, они читаются без клона.
#[test]
fn storage_has_no_attachments() {
    page(|s| {
        let file = Arc::new("на диск".to_string());
        let weak = Arc::downgrade(&file);
        let o = held(s, file);
        set(s, "h", o.into());
        let before = weak.strong_count();
        let ser = serialize(s, "[h]", true);
        assert_eq!(weak.strong_count(), before);
        let bytes = ser.to_bytes().expect("байты").to_vec();
        let copy = Serialized::from_bytes(bytes).deserialize(cx(s));
        set(s, "c", glue::value_local(copy));
        assert_eq!(content(s, "c[0]").as_deref(), Some("на диск"));
        assert_eq!(weak.strong_count(), before);
    });
}
