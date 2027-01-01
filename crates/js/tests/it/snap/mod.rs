//! Общее для тестов снимка: клей, который ставит шаблоны и свойства одинаково
//! в снимке и без него, и сценарий страницы, дающий строку для сравнения.
#![allow(dead_code)]

use untra_js::{Fallible, Gc, Trace, Wrappable, WrapperSlot};
use untra_js_core::glue::{self, snapshot::ExternalRefs};
use untra_js_core::v8::{
    self, FunctionCallbackArguments, Local, Name, PinScope, PropertyAttribute as A, Value,
};

/// Интерфейсы: первый — с операцией и аксессором, остальные — пустые.
pub const IFACES: [&str; 10] = [
    "Thing", "T1", "T2", "T3", "T4", "T5", "T6", "T7", "T8", "T9",
];

pub fn ctor<'s>(
    _s: &mut PinScope<'s, '_>,
    _a: FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    Ok(None)
}

/// `data * 2 + аргумент`.
pub fn twice<'s>(
    s: &mut PinScope<'s, '_>,
    a: FunctionCallbackArguments<'s>,
    data: u32,
) -> Fallible<Option<Local<'s, Value>>> {
    let x = a.get(0).int32_value(s).unwrap_or(0);
    Ok(Some(v8::Integer::new(s, data as i32 * 2 + x).into()))
}

pub fn getter<'s>(
    s: &mut PinScope<'s, '_>,
    a: FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    let this = a.this();
    let k = v8::String::new(s, "tag").unwrap();
    let tag = this
        .get(s, k.into())
        .map(|v| v.to_rust_string_lossy(s))
        .unwrap_or_default();
    Ok(Some(v8::String::new(s, &format!("got:{tag}")).unwrap().into()))
}

/// Ленивое значение: `имя:data`.
pub fn lazy_value<'s>(
    s: &mut PinScope<'s, '_>,
    name: Local<'s, Name>,
    data: u32,
) -> Fallible<Option<Local<'s, Value>>> {
    let n = name.to_rust_string_lossy(s);
    Ok(Some(v8::String::new(s, &format!("{n}:{data}")).unwrap().into()))
}

/// Коллекция (`glue::collection`): индексы `0..2` — `i0`, `i1`; имя `n`; значения
/// с числом установки.
pub struct Coll;

impl glue::Collection for Coll {
    const INTERFACE: &'static str = "Coll";
    const INDEXED: bool = true;
    const NAMED: bool = true;
    const NAMED_ENUMERABLE: bool = false;

    fn length<'s>(_s: &mut PinScope<'s, '_>, _h: Local<'s, v8::Object>, _d: u32) -> Fallible<u32> {
        Ok(2)
    }
    fn item<'s>(s: &mut PinScope<'s, '_>, _h: Local<'s, v8::Object>, i: u32, d: u32) -> Fallible<Option<Local<'s, Value>>> {
        Ok(Some(v8::String::new(s, &format!("i{i}:{d}")).unwrap().into()))
    }
    fn names<'s>(_s: &mut PinScope<'s, '_>, _h: Local<'s, v8::Object>, _d: u32) -> Fallible<Vec<String>> {
        Ok(vec!["n".into()])
    }
    fn named<'s>(s: &mut PinScope<'s, '_>, _h: Local<'s, v8::Object>, n: &str, d: u32) -> Fallible<Option<Local<'s, Value>>> {
        Ok((n == "n").then(|| v8::String::new(s, &format!("{n}:{d}")).unwrap().into()))
    }
}

/// Вторая коллекция: только индексы (общие колбэки отказа записи повторяются в
/// таблице внешних ссылок).
pub struct Coll2;

impl glue::Collection for Coll2 {
    const INTERFACE: &'static str = "Coll2";
    const INDEXED: bool = true;
    const NAMED: bool = false;

    fn length<'s>(_s: &mut PinScope<'s, '_>, _h: Local<'s, v8::Object>, d: u32) -> Fallible<u32> {
        Ok(d)
    }
    fn item<'s>(_s: &mut PinScope<'s, '_>, _h: Local<'s, v8::Object>, i: u32, _d: u32) -> Fallible<Option<Local<'s, Value>>> {
        Ok(Some(v8::Integer::new_from_unsigned(_s, i * 10).into()))
    }
}

/// Что видит страница у обёртки коллекции `c`.
pub const COLL_PAGE: &str = "[c[0], c[1], c[2], c.n, Object.keys(c), Object.getOwnPropertyNames(c), delete c[0], 1 in c, Object.keys(d), d[2], (d[0] = 5, d[0])].join('|')";

/// Таблица внешних ссылок клея тестов: один список на построение и запуск.
pub fn refs() -> ExternalRefs {
    ExternalRefs::new()
        .callback(ctor)
        .data_callback(twice)
        .callback(getter)
        .lazy(lazy_value)
        .collection::<Coll>()
        .collection::<Coll2>()
}

fn name<'s>(s: &mut PinScope<'s, '_, ()>, n: &str) -> Local<'s, Name> {
    v8::String::new(s, n).unwrap().into()
}

/// Шаблоны `IFACES` в реестре изолята.
pub fn templates(s: &mut PinScope<'_, '_, ()>) {
    for (i, iface) in IFACES.iter().enumerate() {
        let t = glue::function_template(s, ctor, 0, None);
        let cn = v8::String::new(s, iface).unwrap();
        t.set_class_name(cn);
        if i == 0 {
            let sig = v8::Signature::new(s, t);
            let op = glue::function_template_with_data(s, twice, 7, 1, Some(sig));
            let proto = t.prototype_template(s);
            let k = name(s, "twice");
            proto.set_with_attr(k, op.into(), A::NONE);
            let g = glue::function_template(s, getter, 0, Some(sig));
            let k = name(s, "name");
            proto.set_accessor_property(k, Some(g), None, A::DONT_ENUM);
            let k = name(s, "values");
            proto.set_intrinsic_data_property(k, v8::Intrinsic::ArrayProtoValues, A::DONT_ENUM);
        }
        glue::register_interface(s, iface, t);
    }
    let t = glue::function_template(s, ctor, 0, None);
    let cn = v8::String::new(s, "Coll").unwrap();
    t.set_class_name(cn);
    let inst = t.instance_template(s);
    glue::collection::<Coll>(s, inst, 5);
    glue::register_interface(s, "Coll", t);
    let t = glue::function_template(s, ctor, 0, None);
    let cn = v8::String::new(s, "Coll2").unwrap();
    t.set_class_name(cn);
    let inst = t.instance_template(s);
    glue::collection::<Coll2>(s, inst, 3);
    glue::register_interface(s, "Coll2", t);
}

/// Доводка контекста: конструкторы на глобальном объекте, `lazy` ленивых
/// свойств, аксессор `acc`, интринсик, отметка 1.
pub fn finish(s: &mut PinScope<'_, '_>, lazy: u32) {
    let ctx = s.get_current_context();
    let global = ctx.global(s);
    for iface in IFACES {
        let t = glue::interface_template(s, iface).unwrap();
        let f = t.get_function(s).unwrap();
        let k = name(s, iface);
        global.define_own_property(s, k, f.into(), A::DONT_ENUM);
    }
    for i in 0..lazy {
        let k = name(s, &format!("lazy{i}"));
        glue::lazy_data_property(s, global, k, lazy_value, i, A::DONT_ENUM).unwrap();
    }
    let g = glue::function(s, getter, 0).unwrap();
    let k = name(s, "acc");
    glue::define_accessor(s, global, k, Some(g), None, A::DONT_ENUM).unwrap();
    let v = glue::intrinsic(s, v8::Intrinsic::ArrayProtoValues).unwrap();
    let k = name(s, "origValues");
    global.define_own_property(s, k, v, A::DONT_ENUM);
    assert!(!glue::context_mark(s, 1));
}

/// Контекст клея: шаблоны (если их ещё нет) и доводка.
pub fn context<'s>(s: &mut PinScope<'s, '_, ()>, lazy: u32) -> Local<'s, v8::Context> {
    if glue::interface_template(s, IFACES[0]).is_none() {
        templates(s);
    }
    let ctx = glue::new_context(s, None);
    let cs = &mut v8::ContextScope::new(s, ctx);
    finish(cs, lazy);
    ctx
}

pub fn run<'s>(s: &mut PinScope<'s, '_>, src: &str) -> Local<'s, Value> {
    let src = v8::String::new(s, src).unwrap();
    v8::Script::compile(s, src, None).unwrap().run(s).unwrap()
}

pub fn ev(s: &mut PinScope<'_, '_>, src: &str) -> String {
    run(s, src).to_rust_string_lossy(s)
}

/// Что видит страница: одинаково в снимке и без.
pub const PAGE: &str = r#"(() => {
  const r = [];
  const d = Object.getOwnPropertyDescriptor(globalThis, 'lazy3');
  r.push(JSON.stringify(d));
  r.push(Object.getOwnPropertyNames(globalThis).filter(k => /^(lazy|T\d|Thing|acc|orig)/.test(k)).join());
  r.push(lazy3, lazy0, lazy9);
  r.push(JSON.stringify(Object.getOwnPropertyDescriptor(globalThis, 'lazy3')));
  const t = new Thing();
  t.tag = 'x';
  r.push(t instanceof Thing, Object.getPrototypeOf(t) === Thing.prototype);
  r.push(t.twice(3), t.name, Thing.name, Thing.length, String(Thing.prototype.twice.length));
  try { Thing.prototype.twice.call({}); r.push('no'); } catch (e) { r.push(e.constructor.name); }
  r.push(t.values === Array.prototype.values, origValues === Array.prototype.values);
  Array.prototype.values = function () {};
  r.push(t.values === origValues, origValues === Array.prototype.values);
  globalThis.tag = 'g';
  r.push(acc, JSON.stringify(Object.getOwnPropertyDescriptor(globalThis, 'acc').set));
  r.push(typeof T9, T9.name, new T9() instanceof T9);
  delete globalThis.lazy5;
  r.push(typeof globalThis.lazy5);
  return r.join('|');
})()"#;

#[derive(Trace)]
pub struct Item {
    pub wrapper: WrapperSlot,
    #[no_trace]
    pub iface: &'static str,
}

impl Wrappable for Item {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        self.iface
    }
}

pub fn item<'s>(s: &mut PinScope<'s, '_>, iface: &'static str) -> Gc<'s, Item> {
    Gc::new(
        glue::cx(s),
        Item {
            wrapper: WrapperSlot::new(),
            iface,
        },
    )
}
