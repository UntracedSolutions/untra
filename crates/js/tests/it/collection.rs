//! Перехватчики коллекций клея (`glue::collection`, WebIDL §3.9): индексы и
//! имена для страницы, отказ записи и удаления, перечислимость, видимость имён,
//! `[LegacyOverrideBuiltIns]`, ошибки и паника тела; замороженный массив и
//! запомненное значение (`glue::frozen_array`, `glue::cached`).
#![forbid(unsafe_code)]

use std::cell::Cell;
use untra_js::{Error, Fallible, Gc, GcCell, Trace, Wrappable, WrapperSlot, testing};
use untra_js_core::glue;
use untra_js_core::v8::{self, FunctionCallbackArguments, Local, PinScope, Value};

thread_local! {
    /// Режим тела: 0 — обычный, 1 — паника, 2 — `Err`.
    static MODE: Cell<u32> = const { Cell::new(0) };
    /// Вызовы тела `names`.
    static MAP_NAMES: Cell<u32> = const { Cell::new(0) };
}

#[derive(Trace)]
struct Bag {
    wrapper: WrapperSlot,
    #[no_trace]
    iface: &'static str,
    #[no_trace]
    items: GcCell<Vec<String>>,
    #[no_trace]
    names: GcCell<Vec<String>>,
}

impl Wrappable for Bag {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        self.iface
    }
}

fn bag<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, v8::Object>) -> Option<Gc<'s, Bag>> {
    glue::unwrap_any(scope, holder).and_then(|a| a.downcast::<Bag>())
}

fn mode() -> Fallible<()> {
    match MODE.with(Cell::get) {
        1 => panic!("тело коллекции упало"),
        2 => Err(Error::Range("тело коллекции".into())),
        _ => Ok(()),
    }
}

fn text<'s>(scope: &mut PinScope<'s, '_>, s: &str) -> Local<'s, Value> {
    v8::String::new(scope, s).unwrap().into()
}

/// Коллекция: `INDEXED`/`NAMED`, перечислимость имён, `[LegacyOverrideBuiltIns]`; элемент
/// `"hole"` — `None`.
struct Coll<const I: bool, const N: bool, const E: bool, const O: bool>;

impl<const I: bool, const N: bool, const E: bool, const O: bool> glue::Collection for Coll<I, N, E, O> {
    const INTERFACE: &'static str = "Bag";
    const INDEXED: bool = I;
    const NAMED: bool = N;
    const NAMED_ENUMERABLE: bool = E;
    const OVERRIDE_BUILTINS: bool = O;

    fn length<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, v8::Object>, _data: u32) -> Fallible<u32> {
        mode()?;
        let Some(b) = bag(scope, holder) else { return Ok(0) };
        Ok(b.items.with(glue::cx(scope), |v| v.len() as u32))
    }

    fn item<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, v8::Object>,
        index: u32,
        data: u32,
    ) -> Fallible<Option<Local<'s, Value>>> {
        let Some(b) = bag(scope, holder) else { return Ok(None) };
        // Выделение в куче cppgc посреди тела: стек корней усекается на выходе.
        let _tmp = Gc::new(glue::cx(scope), Bag::new("Tmp", &[], &[]));
        let v = b.items.with(glue::cx(scope), |v| v.get(index as usize).filter(|v| *v != "hole").cloned());
        Ok(v.map(|v| text(scope, &format!("{v}#{data}"))))
    }

    fn names<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, v8::Object>, _data: u32) -> Fallible<Vec<String>> {
        mode()?;
        let Some(b) = bag(scope, holder) else { return Ok(Vec::new()) };
        Ok(b.names.with(glue::cx(scope), |v| v.clone()))
    }

    fn named<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, v8::Object>,
        name: &str,
        data: u32,
    ) -> Fallible<Option<Local<'s, Value>>> {
        mode()?;
        let Some(b) = bag(scope, holder) else { return Ok(None) };
        let found = b.names.with(glue::cx(scope), |v| v.iter().any(|n| n == name));
        Ok(found.then(|| text(scope, &format!("named:{name}#{data}"))))
    }
}

/// Карта с именованными сеттером и удалителем (`DOMStringMap`): имя
/// `names[i]` — значение `items[i]`; запись `"bad"` — ошибка, `keep` не удаляется.
struct Map<const O: bool>;

impl<const O: bool> glue::Collection for Map<O> {
    const INTERFACE: &'static str = "Bag";
    const INDEXED: bool = false;
    const NAMED: bool = true;
    const OVERRIDE_BUILTINS: bool = O;
    const NAMED_SETTER: bool = true;
    const NAMED_DELETER: bool = true;

    fn names<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, v8::Object>, _data: u32) -> Fallible<Vec<String>> {
        MAP_NAMES.with(|c| c.set(c.get() + 1));
        let Some(b) = bag(scope, holder) else { return Ok(Vec::new()) };
        Ok(b.names.with(glue::cx(scope), |v| v.clone()))
    }

    /// Проверка имени без перечня (как `Storage::Contains`): запросы ядра не
    /// копируют имена.
    fn has_name<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, v8::Object>, name: &str, _data: u32) -> Fallible<bool> {
        let Some(b) = bag(scope, holder) else { return Ok(false) };
        Ok(b.names.with(glue::cx(scope), |v| v.iter().any(|n| n == name)))
    }

    fn named<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, v8::Object>,
        name: &str,
        _data: u32,
    ) -> Fallible<Option<Local<'s, Value>>> {
        let Some(b) = bag(scope, holder) else { return Ok(None) };
        let i = b.names.with(glue::cx(scope), |v| v.iter().position(|n| n == name));
        let v = i.map(|i| b.items.with(glue::cx(scope), |v| v[i].clone()));
        Ok(v.map(|v| text(scope, &v)))
    }

    fn named_set<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, v8::Object>,
        name: &str,
        value: Local<'s, Value>,
        data: u32,
    ) -> Fallible<glue::Intercept> {
        let Some(b) = bag(scope, holder) else { return Ok(glue::Intercept::Intercepted) };
        let value = format!("{}#{data}", value.to_rust_string_lossy(scope));
        if value.starts_with("bad") {
            return Err(Error::Range("запись карты".into()));
        }
        // Имя не берётся (как неизвестное свойство у Blink `CSSStyleDeclaration`).
        if name.starts_with("skip") {
            return Ok(glue::Intercept::DidNotIntercept);
        }
        match b.names.with(glue::cx(scope), |v| v.iter().position(|n| n == name)) {
            Some(i) => b.items.with(glue::cx(scope), |v| v[i] = value),
            None => {
                b.names.with(glue::cx(scope), |v| v.push(name.into()));
                b.items.with(glue::cx(scope), |v| v.push(value));
            }
        }
        Ok(glue::Intercept::Intercepted)
    }

    fn named_delete<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, v8::Object>, name: &str, _data: u32) -> Fallible<bool> {
        let Some(b) = bag(scope, holder) else { return Ok(true) };
        if name == "keep" {
            return Ok(false);
        }
        if let Some(i) = b.names.with(glue::cx(scope), |v| v.iter().position(|n| n == name)) {
            b.names.with(glue::cx(scope), |v| v.remove(i));
            b.items.with(glue::cx(scope), |v| v.remove(i));
        }
        Ok(true)
    }
}

/// Объект именованных свойств (`WindowProperties`): имена — как у [`Coll`]; `names`
/// ядро не зовёт.
struct Props;

impl glue::Collection for Props {
    const INTERFACE: &'static str = "Bag";
    const INDEXED: bool = false;
    const NAMED: bool = true;
    const NAMED_PROPERTIES_OBJECT: bool = true;

    fn names<'s>(_scope: &mut PinScope<'s, '_>, _holder: Local<'s, v8::Object>, _data: u32) -> Fallible<Vec<String>> {
        panic!("names у объекта именованных свойств")
    }

    fn named<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, v8::Object>,
        name: &str,
        data: u32,
    ) -> Fallible<Option<Local<'s, Value>>> {
        <Coll<false, true, true, false> as glue::Collection>::named(scope, holder, name, data)
    }
}

/// `[NotEnumerable]` у именованного геттера (`StyleSheetList`, `HTMLFormElement` при
/// `I`; `HTMLEmbedElement`, `HTMLObjectElement` без `I`): тела — как у [`Coll`].
struct NotEnum<const I: bool>;

impl<const I: bool> glue::Collection for NotEnum<I> {
    const INTERFACE: &'static str = "Bag";
    const INDEXED: bool = I;
    const NAMED: bool = true;
    const NAMED_NOT_ENUMERABLE: bool = true;

    fn length<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, v8::Object>, data: u32) -> Fallible<u32> {
        <Coll<I, true, true, false> as glue::Collection>::length(scope, holder, data)
    }

    fn item<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, v8::Object>,
        index: u32,
        data: u32,
    ) -> Fallible<Option<Local<'s, Value>>> {
        <Coll<I, true, true, false> as glue::Collection>::item(scope, holder, index, data)
    }

    fn names<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, v8::Object>, data: u32) -> Fallible<Vec<String>> {
        <Coll<I, true, true, false> as glue::Collection>::names(scope, holder, data)
    }

    fn named<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, v8::Object>,
        name: &str,
        data: u32,
    ) -> Fallible<Option<Local<'s, Value>>> {
        <Coll<I, true, true, false> as glue::Collection>::named(scope, holder, name, data)
    }
}

/// `[NotEnumerable]` с именованными сеттером и удалителем: тела — как у [`Map`].
struct NotEnumMap;

impl glue::Collection for NotEnumMap {
    const INTERFACE: &'static str = "Bag";
    const INDEXED: bool = false;
    const NAMED: bool = true;
    const NAMED_NOT_ENUMERABLE: bool = true;
    const NAMED_SETTER: bool = true;
    const NAMED_DELETER: bool = true;

    fn names<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, v8::Object>, data: u32) -> Fallible<Vec<String>> {
        <Map<false> as glue::Collection>::names(scope, holder, data)
    }

    fn named<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, v8::Object>,
        name: &str,
        data: u32,
    ) -> Fallible<Option<Local<'s, Value>>> {
        <Map<false> as glue::Collection>::named(scope, holder, name, data)
    }

    fn named_set<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, v8::Object>,
        name: &str,
        value: Local<'s, Value>,
        data: u32,
    ) -> Fallible<glue::Intercept> {
        <Map<false> as glue::Collection>::named_set(scope, holder, name, value, data)
    }

    fn named_delete<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, v8::Object>, name: &str, data: u32) -> Fallible<bool> {
        <Map<false> as glue::Collection>::named_delete(scope, holder, name, data)
    }
}

/// Список с индексным сеттером (`HTMLOptionsCollection`): запись за `length`
/// дополняет `"pad"`, `null` удаляет элемент, `"bad"` — ошибка.
struct List;

impl glue::Collection for List {
    const INTERFACE: &'static str = "Bag";
    const INDEXED: bool = true;
    const NAMED: bool = false;
    const INDEXED_SETTER: bool = true;

    fn length<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, v8::Object>, _data: u32) -> Fallible<u32> {
        let Some(b) = bag(scope, holder) else { return Ok(0) };
        Ok(b.items.with(glue::cx(scope), |v| v.len() as u32))
    }

    fn item<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, v8::Object>,
        index: u32,
        _data: u32,
    ) -> Fallible<Option<Local<'s, Value>>> {
        let Some(b) = bag(scope, holder) else { return Ok(None) };
        let v = b.items.with(glue::cx(scope), |v| v.get(index as usize).cloned());
        Ok(v.map(|v| text(scope, &v)))
    }

    fn indexed_set<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, v8::Object>,
        index: u32,
        value: Local<'s, Value>,
        data: u32,
    ) -> Fallible<()> {
        let Some(b) = bag(scope, holder) else { return Ok(()) };
        let i = index as usize;
        if value.is_null() {
            b.items.with(glue::cx(scope), |v| if i < v.len() { v.remove(i); });
            return Ok(());
        }
        let value = format!("{}#{data}", value.to_rust_string_lossy(scope));
        if value.starts_with("bad") {
            return Err(Error::Range("запись списка".into()));
        }
        b.items.with(glue::cx(scope), |v| {
            if i >= v.len() {
                v.resize(i + 1, "pad".into());
            }
            v[i] = value;
        });
        Ok(())
    }
}

impl Bag {
    fn new(iface: &'static str, items: &[&str], names: &[&str]) -> Bag {
        Bag {
            wrapper: WrapperSlot::new(),
            iface,
            items: GcCell::new(items.iter().map(|s| s.to_string()).collect()),
            names: GcCell::new(names.iter().map(|s| s.to_string()).collect()),
        }
    }
}

fn noop<'s>(
    _scope: &mut PinScope<'s, '_>,
    _args: FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    Ok(None)
}

/// Шаблон интерфейса `iface` с коллекцией `C`; на прототипе — `item` и `proto`.
fn template<C: glue::Collection>(s: &mut PinScope<'_, '_>, iface: &'static str) {
    let t = glue::function_template(s, noop, 0, None);
    t.set_class_name(v8::String::new(s, iface).unwrap());
    let proto = t.prototype_template(s);
    for k in ["item", "proto"] {
        let k = v8::String::new(s, k).unwrap();
        proto.set(k.into(), v8::String::new(s, "из прототипа").unwrap().into());
    }
    let inst = t.instance_template(s);
    glue::collection::<C>(s, inst, 7);
    glue::register_interface(s, iface, t);
}

fn with_scope(f: impl FnOnce(&mut PinScope<'_, '_>)) {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        MODE.with(|m| m.set(0));
        template::<Coll<true, true, true, false>>(s, "Enum");
        template::<Coll<true, true, false, false>>(s, "Hidden");
        template::<Coll<false, true, true, true>>(s, "Over");
        template::<Coll<true, false, true, false>>(s, "Only");
        template::<Map<true>>(s, "MapOver");
        template::<Map<false>>(s, "MapPlain");
        template::<List>(s, "List");
        template::<Props>(s, "Props");
        template::<NotEnum<true>>(s, "Sheets");
        template::<NotEnum<false>>(s, "Embed");
        template::<NotEnumMap>(s, "NotEnumMap");
        // Собственное свойство из шаблона (у Blink — `@@toStringTag` `WindowProperties`).
        let t = glue::interface_template(s, "Props").unwrap();
        let k = v8::String::new(s, "own").unwrap();
        t.instance_template(s).set(k.into(), v8::String::new(s, "своё").unwrap().into());
        f(s);
    });
}

/// `globalThis[name]` — обёртка нового `Bag`.
fn put(s: &mut PinScope<'_, '_>, name: &str, iface: &'static str, items: &[&str], names: &[&str]) {
    let g = Gc::new(glue::cx(s), Bag::new(iface, items, names));
    let o = glue::to_js(s, g);
    let global = s.get_current_context().global(s);
    let k = v8::String::new(s, name).unwrap();
    global.set(s, k.into(), o.into());
}

/// Добавляет `name` к именам коллекции `globalThis[var]`.
fn add_name(s: &mut PinScope<'_, '_>, var: &str, name: &str) {
    let global = s.get_current_context().global(s);
    let k = v8::String::new(s, var).unwrap();
    let o: Local<v8::Object> = global.get(s, k.into()).unwrap().try_into().unwrap();
    let b = bag(s, o).unwrap();
    b.names.with(glue::cx(s), |v| v.push(name.into()));
}

fn ev(scope: &mut PinScope<'_, '_>, src: &str) -> String {
    v8::tc_scope!(let tc, scope);
    let s = v8::String::new(tc, src).unwrap();
    match v8::Script::compile(tc, s, None).and_then(|s| s.run(tc)) {
        Some(v) => v.to_rust_string_lossy(tc),
        None => {
            let e = tc.exception().map(|e| e.to_rust_string_lossy(tc));
            panic!("{src}: исключение {e:?}")
        }
    }
}

/// Исход выражения: `String(v)` или `Имя:сообщение`.
fn out(s: &mut PinScope<'_, '_>, expr: &str) -> String {
    ev(
        s,
        &format!("try {{ String({expr}) }} catch (e) {{ e.constructor.name + ':' + e.message }}"),
    )
}

fn check(s: &mut PinScope<'_, '_>, cases: &[(&str, &str)]) {
    let mut bad = Vec::new();
    for (expr, want) in cases {
        let got = out(s, expr);
        if got != *want {
            bad.push(format!("{expr}\n  получено: {got}\n  ожидалось: {want}"));
        }
    }
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}

const STRICT: &str = "(function () { 'use strict'; ";

#[test]
fn indexed_properties() {
    with_scope(|s| {
        put(s, "o", "Enum", &["a", "b", "c"], &[]);
        check(
            s,
            &[
                ("[o[0], o[2], o[3]].join()", "a#7,c#7,"),
                ("o['1']", "b#7"),
                ("[0 in o, 2 in o, 3 in o, '-0' in o].join()", "true,true,false,false"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(o, 1))",
                 r#"{"value":"b#7","writable":false,"enumerable":true,"configurable":true}"#),
                ("Object.getOwnPropertyDescriptor(o, 3)", "undefined"),
                ("o.hasOwnProperty(2) + ',' + o.hasOwnProperty(3)", "true,false"),
                // Индексного запроса атрибутов нет (как у Blink): V8 берёт атрибуты из геттера
                // (`DONT_ENUM`, не `READ_ONLY`), дескриптор же — из колбэка дескриптора.
                ("o.propertyIsEnumerable(0)", "false"),
                ("[Reflect.has(Object.create(o), 0), Reflect.has(Object.create(o), 3)].join()", "true,false"),
                // [[Set]] с иным получателем — свойство получателя (не отказ по `writable: false`).
                ("(() => { const c = Object.create(o); c[0] = 'x'; return [c.hasOwnProperty(0), c[0], o[0]].join(); })()",
                 "true,x,a#7"),
                (&format!("{STRICT}const c = Object.create(o); c[1] = 'y'; return c[1]; }})()"), "y"),
                ("(() => { const r = {}; return [Reflect.set(o, 2, 'z', r), r[2]].join(); })()", "true,z"),
                // Ловушки Proxy: получатель-Proxy и Proxy поверх коллекции.
                ("(() => { const log = []; const h = new Proxy({}, {get(t, k) { log.push(k); return Reflect[k]; }}); \
                  const r = Reflect.set(o, 0, 1, new Proxy({}, h)); return r + '|' + log.join(); })()",
                 "true|getOwnPropertyDescriptor,defineProperty"),
                ("(() => { const log = []; const h = new Proxy({}, {get(t, k) { log.push(k); return Reflect[k]; }}); \
                  const p = new Proxy(o, h); const r = [Reflect.set(p, 0, 1), Reflect.set(p, 5, 1), 0 in p, p.propertyIsEnumerable(0)]; \
                  return r.join() + '|' + log.join(); })()",
                 "false,true,true,true|set,getOwnPropertyDescriptor,set,getOwnPropertyDescriptor,defineProperty,has,get,getOwnPropertyDescriptor"),
                ("Object.keys(o).join()", "0,1,2"),
                ("Array.prototype.slice.call(Object.assign(o, {}), 0).length", "0"),
                ("Array.prototype.map.call({length: 3, __proto__: o}, x => x).join()", "a#7,b#7,c#7"),
                // §3.9.2, §3.9.3: без индексного сеттера индекс не определяется; в строгом
                // режиме — `TypeError` с текстом Blink, иначе тихо, исход `true`.
                ("(o[0] = 'x', o[0])", "a#7"),
                ("(o[5] = 'x', o[5])", "undefined"),
                (&format!("{STRICT}o[0] = 'x'; }})()"),
                 "TypeError:Failed to set an indexed property [0] on 'Bag': Indexed property setter is not supported."),
                (&format!("{STRICT}o[9] = 'x'; }})()"),
                 "TypeError:Failed to set an indexed property [9] on 'Bag': Indexed property setter is not supported."),
                ("Object.defineProperty(o, 1, {value: 1})",
                 "TypeError:Failed to set an indexed property [1] on 'Bag': Index property setter is not supported."),
                ("Object.defineProperty(o, 1, {get() {}})",
                 "TypeError:Failed to set an indexed property [1] on 'Bag': Accessor properties are not allowed."),
                ("Reflect.defineProperty(o, 4, {value: 1})", "true"),
                ("[Reflect.set(o, 0, 1), o[0], 4 in o].join()", "true,a#7,false"),
                // §3.9.4: поддержанный индекс не удаляется, иной — `true`.
                ("delete o[0]", "false"),
                ("delete o[7]", "true"),
                (&format!("{STRICT}return delete o[1]; }})()"),
                 "TypeError:Failed to delete an indexed property [1] from 'Bag': Index property deleter is not supported."),
                (&format!("{STRICT}return delete o[8]; }})()"), "true"),
                ("o[0] + o[1]", "a#7b#7"),
                // Обычные свойства объекта не тронуты.
                ("(o.extra = 1, Object.keys(o).join())", "0,1,2,extra"),
                ("o.proto", "из прототипа"),
            ],
        );
        // Индексный перехватчик без именованного: имена — обычные свойства.
        put(s, "p", "Only", &["z"], &["x"]);
        check(s, &[("[p[0], p.x, 'x' in p].join()", "z#7,,false")]);
        // Индекс `< length` без элемента — `null`, перехвачено (nullable-геттер Blink).
        put(s, "q", "Only", &["hole"], &[]);
        check(
            s,
            &[("[String(q[0]), 0 in q, JSON.stringify(Object.getOwnPropertyDescriptor(q, 0))].join()",
               r#"null,true,{"value":null,"writable":false,"enumerable":true,"configurable":true}"#)],
        );
    });
}

#[test]
fn named_properties() {
    with_scope(|s| {
        put(s, "e", "Enum", &["a"], &["x", "item", "proto2"]);
        put(s, "h", "Hidden", &["a"], &["x", "item"]);
        put(s, "v", "Over", &[], &["x", "item", "0"]);
        check(
            s,
            &[
                ("e.x", "named:x#7"),
                ("e.y", "undefined"),
                ("['x' in e, 'y' in e].join()", "true,false"),
                // Без `[LegacyOverrideBuiltIns]` имя не затеняет прототип.
                ("e.item", "из прототипа"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(e, 'x'))",
                 r#"{"value":"named:x#7","writable":false,"enumerable":true,"configurable":true}"#),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(h, 'x'))",
                 r#"{"value":"named:x#7","writable":false,"enumerable":false,"configurable":true}"#),
                // Имя из цепочки прототипов не описывается (колбэк дескриптора Blink) и не
                // собственное (собственный поиск V8 с `NON_MASKING`).
                ("Object.getOwnPropertyDescriptor(e, 'item')", "undefined"),
                ("e.hasOwnProperty('item')", "false"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(v, 'item'))",
                 r#"{"value":"named:item#7","writable":false,"enumerable":true,"configurable":true}"#),
                // Ключи: индексы, затем имена (сборщик ключей V8, как в Chrome).
                ("Object.getOwnPropertyNames(e).join()", "0,x,item,proto2"),
                ("Object.keys(e).join()", "0,x,item,proto2"),
                ("Object.keys(h).join()", "0"),
                ("Object.getOwnPropertyNames(h).join()", "0,x,item"),
                ("(() => { const k = []; for (const x in h) k.push(x); return k.join(); })()", "0,item,proto"),
                // Присваивание имени без сеттера — отказ, иного — обычный [[Set]].
                ("(e.x = 1, e.x)", "named:x#7"),
                (&format!("{STRICT}e.x = 1; }})()"), "TypeError:Failed to set a named property 'x' on 'Bag': Named property setter is not supported."),
                ("(e.y = 2, e.y)", "2"),
                ("Object.defineProperty(e, 'x', {value: 1})",
                 "TypeError:Failed to set a named property 'x' on 'Bag': Named property setter is not supported."),
                ("[Reflect.defineProperty(e, 'x', {value: 1}), Reflect.set(e, 'x', 1), e.x].join()", "true,true,named:x#7"),
                ("(Object.defineProperty(e, 'z', {value: 3}), e.z)", "3"),
                ("delete e.x", "false"),
                (&format!("{STRICT}return delete e.x; }})()"),
                 "TypeError:Failed to delete a named property 'x' from 'Bag': Named property deleter is not supported."),
                ("delete e.y", "true"),
                ("e.y", "undefined"),
                ("e.x", "named:x#7"),
                // Символы не перехватываются.
                ("e[Symbol.iterator]", "undefined"),
                // `[LegacyOverrideBuiltIns]`: имя затеняет прототип.
                ("v.item", "named:item#7"),
                ("v.proto", "из прототипа"),
                // Ключ-индекс коллекции только с именами: приставка — индексного перехватчика.
                (&format!("{STRICT}v[0] = 1; }})()"),
                 "TypeError:Failed to set an indexed property [0] on 'Bag': Named property setter is not supported."),
                (&format!("{STRICT}return delete v[0]; }})()"),
                 "TypeError:Failed to delete an indexed property [0] from 'Bag': Named property deleter is not supported."),
                // Наследник: ключ-индекс — атрибуты по индексному геттеру (запись — свойство
                // получателя), имя — по именованному запросу (`READ_ONLY`, отказ).
                ("(() => { const c = Object.create(v); c[0] = 1; c.x = 2; \
                  return [c.hasOwnProperty(0), c[0], c.hasOwnProperty('x'), c.x].join(); })()",
                 "true,1,false,named:x#7"),
            ],
        );
    });
}

/// Запросы имени (`in`, дескриптор, `delete`, ключи) идут через `has_name`:
/// перечень имён — один раз на `Object.keys`, а не на каждый ключ.
#[test]
fn has_name_avoids_names_per_key() {
    with_scope(|s| {
        put(s, "m", "MapPlain", &["1", "2", "3"], &["a", "b", "c"]);
        MAP_NAMES.with(|c| c.set(0));
        check(
            s,
            &[
                ("['a' in m, 'z' in m, m.hasOwnProperty('b'), delete m.z].join()", "true,false,true,true"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(m, 'c'))", r#"{"value":"3","writable":true,"enumerable":true,"configurable":true}"#),
            ],
        );
        assert_eq!(MAP_NAMES.with(Cell::get), 0, "запросы имени без перечня");
        check(s, &[("Object.keys(m).join()", "a,b,c")]);
        assert_eq!(MAP_NAMES.with(Cell::get), 1, "перечень — один раз на Object.keys");
    });
}

/// WebIDL §3.9.2–§3.9.4 с именованными сеттером и удалителем.
#[test]
fn named_setter_and_deleter() {
    with_scope(|s| {
        put(s, "m", "MapOver", &["1", "2"], &["a", "item"]);
        put(s, "p", "MapPlain", &["1", "2"], &["a", "item"]);
        check(
            s,
            &[
                ("JSON.stringify(Object.getOwnPropertyDescriptor(m, 'a'))",
                 r#"{"value":"1","writable":true,"enumerable":true,"configurable":true}"#),
                // [[Set]]: сеттер для любой строки, в том числе нового имени.
                ("(m.a = 'x', m.a)", "x#7"),
                ("(m.b = 5, m.b)", "5#7"),
                ("Object.keys(m).join()", "a,item,b"),
                ("m.hasOwnProperty('b')", "true"),
                // Ключ-индекс у карты — имя.
                ("(m[0] = 'z', m[0] + m['0'])", "z#7z#7"),
                ("0 in m", "true"),
                // Ключ-индекс: атрибуты — по индексному геттеру (`DONT_ENUM`), имя — по запросу.
                ("m.propertyIsEnumerable(0) + ',' + m.propertyIsEnumerable('a')", "false,true"),
                ("Object.keys(m).join()", "a,item,b,0"),
                ("delete m[0]", "true"),
                ("0 in m", "false"),
                // Ошибка сеттера — исключение.
                ("m.a = 'bad'", "RangeError:запись карты"),
                ("m.a", "x#7"),
                // Сеттер не перехватил: обычные [[Set]] и [[DefineOwnProperty]] — собственное
                // свойство, не имя карты; повторная запись — по нему.
                ("(m.skip1 = 5, [m.skip1, 'skip1' in m, Object.keys(m).includes('skip1')].join())", "5,true,true"),
                ("(m.skip1 = 6, m.skip1)", "6"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(m, 'skip1'))",
                 r#"{"value":6,"writable":true,"enumerable":true,"configurable":true}"#),
                ("(Object.defineProperty(m, 'skip2', {value: 3}), [m.skip2, 'skip2' in m].join())", "3,true"),
                ("(Object.defineProperty(p, 'skip3', {value: 4}), JSON.stringify(Object.getOwnPropertyDescriptor(p, 'skip3')))",
                 r#"{"value":4,"writable":false,"enumerable":false,"configurable":false}"#),
                (&format!("{STRICT}m.skip4 = 1; return m.skip4; }})()"), "1"),
                // Символ — не имя: обычный [[Set]], сеттер не зовётся.
                ("(() => { const k = Symbol('s'); m[k] = 'bad'; return m[k] + ',' + Object.keys(m).includes(k); })()",
                 "bad,false"),
                // Получатель — не сам объект: обычный [[Set]] на получателе.
                ("(() => { const o = Object.create(m); o.c = 1; return [o.hasOwnProperty('c'), 'c' in m].join(); })()",
                 "true,false"),
                ("(() => { const o = {}; Reflect.set(m, 'd', 1, o); return [o.d, 'd' in m].join(); })()", "1,false"),
                // [[DefineOwnProperty]]: данные — сеттер, доступ — отказ.
                ("(Object.defineProperty(m, 'e', {value: 'v'}), m.e)", "v#7"),
                ("[Reflect.defineProperty(m, 'e', {get() { return 1; }}), m.e].join()", "true,v#7"),
                ("Object.defineProperty(m, 'e', {get() {}})",
                 "TypeError:Failed to set a named property 'e' on 'Bag': Accessor properties are not allowed."),
                // Общий дескриптор — сеттер с `undefined` (Blink отказывает только `get`/`set`).
                ("Reflect.defineProperty(m, 'f', {enumerable: false})", "true"),
                ("['f' in m, m.f].join()", "true,undefined#7"),
                ("(Object.defineProperty(m, 'f', {writable: true}), m.f)", "undefined#7"),
                // `[LegacyOverrideBuiltIns]`: имя затеняет прототип, запись идёт в карту.
                ("m.item", "2"),
                ("(m.item = 'i', m.item)", "i#7"),
                ("(m.proto = 'q', m.proto)", "q#7"),
                // [[Delete]]: удалитель; его `false` — исход `delete`.
                ("delete m.a", "true"),
                ("'a' in m", "false"),
                ("(m.keep = 1, delete m.keep)", "false"),
                (&format!("{STRICT}return delete m.keep; }})()"),
                 "TypeError:Cannot delete property 'keep' of #<MapOver>"),
                ("delete m.nothing", "true"),
                // Без `[LegacyOverrideBuiltIns]` прототип и собственные свойства не затенены.
                ("p.item", "из прототипа"),
                ("(p.a = 'x', p.a)", "x#7"),
                ("(p.n = 'y', p.n)", "y#7"),
                ("(Object.defineProperty(p, 'own', {value: 1, writable: false}), p.own)", "1#7"),
                ("Object.getOwnPropertyDescriptor(p, 'item')", "undefined"),
                // Ключ-индекс — имя и для дескриптора: из прототипа не описывается.
                ("(() => { Object.prototype[9] = 0; p[9] = 'n'; const d = Object.getOwnPropertyDescriptor(p, 9); \
                  delete Object.prototype[9]; return String(d) + ' ' + JSON.stringify(Object.getOwnPropertyDescriptor(p, 9)); })()",
                 r#"undefined {"value":"n#7","writable":true,"enumerable":true,"configurable":true}"#),
            ],
        );
    });
}

/// `[NotEnumerable]` у именованного геттера (Blink: перехватчик без запроса и
/// перечислителя, без удалителя `delete` не перехватывается).
#[test]
fn named_not_enumerable() {
    with_scope(|s| {
        put(s, "c", "Sheets", &["a"], &["x", "item"]);
        put(s, "e", "Embed", &[], &["x", "0"]);
        put(s, "m", "NotEnumMap", &["1"], &["a"]);
        check(
            s,
            &[
                ("[c[0], c.x, c.y, 'x' in c, 'y' in c].join()", "a#7,named:x#7,,true,false"),
                ("c.hasOwnProperty('x') + ',' + c.propertyIsEnumerable('x')", "true,false"),
                ("c.item", "из прототипа"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(c, 'x'))",
                 r#"{"value":"named:x#7","writable":false,"enumerable":false,"configurable":true}"#),
                ("Object.getOwnPropertyDescriptor(c, 'item')", "undefined"),
                // Перечислителя нет: только индексы и собственные свойства.
                ("Object.getOwnPropertyNames(c).join()", "0"),
                ("Object.keys(c).join()", "0"),
                ("(() => { const k = []; for (const x in c) k.push(x); return k.join(); })()", "0,item,proto"),
                // Без удалителя `delete` не перехватывается: обычное удаление, имя остаётся.
                ("[delete c.x, delete c.y, Reflect.deleteProperty(c, 'x')].join()", "true,true,true"),
                (&format!("{STRICT}return delete c.x; }})()"), "true"),
                ("c.x", "named:x#7"),
                ("[delete c[0], c[0]].join()", "false,a#7"),
                // Определение поддержанного имени — отказ, нового — обычное свойство.
                ("Object.defineProperty(c, 'x', {value: 1})",
                 "TypeError:Failed to set a named property 'x' on 'Bag': Named property setter is not supported."),
                ("(Object.defineProperty(c, 'z', {value: 3}), [c.z, Object.keys(c).join()].join('|'))", "3|0"),
                // Атрибуты имени — по геттеру (`DONT_ENUM`, не `READ_ONLY`): [[Set]] наследника
                // определяет свойство на нём.
                ("(() => { const o = Object.create(c); o.x = 2; return [o.hasOwnProperty('x'), o.x, c.x].join(); })()",
                 "true,2,named:x#7"),
                // Коллекция только с именами: ключ-индекс — имя, тоже неперечислимое.
                ("[e[0], e['0'], 0 in e, e.x, e[1], 1 in e].join()", "named:0#7,named:0#7,true,named:x#7,,false"),
                ("e.hasOwnProperty(0) + ',' + e.propertyIsEnumerable(0)", "true,false"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(e, 0))",
                 r#"{"value":"named:0#7","writable":false,"enumerable":false,"configurable":true}"#),
                ("Object.getOwnPropertyNames(e).length", "0"),
                ("[delete e[0], delete e.x, e[0], e.x].join()", "true,true,named:0#7,named:x#7"),
                // С удалителем и сеттером: они зовутся, имена не перечисляются.
                ("JSON.stringify(Object.getOwnPropertyDescriptor(m, 'a'))",
                 r#"{"value":"1","writable":true,"enumerable":false,"configurable":true}"#),
                ("(m.b = 5, [m.b, m.hasOwnProperty('b'), Object.keys(m).length].join())", "5#7,true,0"),
                ("[delete m.a, 'a' in m].join()", "true,false"),
                ("(m.keep = 1, delete m.keep)", "false"),
            ],
        );
        // Собственное свойство до появления имени: определитель зовётся только для
        // ключа-индекса (индексный перехватчик без `NON_MASKING`), имя-строку собственный
        // поиск V8 находит раньше.
        ev(s, "Object.defineProperty(e, 5, {value: 1, configurable: true}); Object.defineProperty(e, 'y', {value: 1, configurable: true})");
        add_name(s, "e", "5");
        add_name(s, "e", "y");
        check(
            s,
            &[
                ("[e[5], e.y].join()", "named:5#7,1"),
                ("Object.defineProperty(e, 5, {value: 2})",
                 "TypeError:Failed to set an indexed property [5] on 'Bag': Named property setter is not supported."),
                ("(Object.defineProperty(e, 'y', {value: 2}), e.y)", "2"),
            ],
        );
    });
}

/// WebIDL §3.7.4: объект именованных свойств (`WindowProperties` Chrome).
#[test]
fn named_properties_object() {
    with_scope(|s| {
        put(s, "w", "Props", &[], &["a", "item", "valueOf", "0"]);
        check(
            s,
            &[
                ("[w.a, w.zz, 'a' in w, 'zz' in w].join()", "named:a#7,,true,false"),
                ("w.hasOwnProperty('a') + ',' + w.propertyIsEnumerable('a')", "true,false"),
                // Перехватчик не маскирующий: прототип и собственные свойства — раньше.
                ("w.item", "из прототипа"),
                ("w.own", "своё"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(w, 'a'))",
                 r#"{"value":"named:a#7","writable":true,"enumerable":false,"configurable":true}"#),
                ("Object.getOwnPropertyDescriptor(w, 'zz')", "undefined"),
                // §3.7.4.1: имя из цепочки прототипов (ближней и дальней) не описывается,
                // как `addEventListener` у `WindowProperties` Chrome.
                ("[Object.getOwnPropertyDescriptor(w, 'item'), Object.getOwnPropertyDescriptor(w, 'valueOf')].join()", ","),
                ("w.hasOwnProperty('item')", "false"),
                // Ни запроса, ни перечислителя: имена не перечисляются.
                ("Object.getOwnPropertyNames(w).join()", "own"),
                ("Object.keys(w).join()", "own"),
                // §3.7.4.2 [[DefineOwnProperty]]: отказ; бросает при ShouldThrowOnError.
                ("Object.defineProperty(w, 'a', {value: 1})",
                 "TypeError:Named property setter is not supported."),
                ("Object.defineProperty(w, 'zz', {value: 1})",
                 "TypeError:Named property setter is not supported."),
                ("Reflect.defineProperty(w, 'zz', {value: 1})", "true"),
                ("'zz' in w", "false"),
                // [[Set]] самого объекта — тот же отказ.
                ("(w.a = 1, w.zz = 2, [w.a, w.zz].join())", "named:a#7,"),
                (&format!("{STRICT}w.zz = 1; }})()"),
                 "TypeError:Named property setter is not supported."),
                (&format!("{STRICT}w.a = 1; }})()"),
                 "TypeError:Named property setter is not supported."),
                ("Reflect.set(w, 'zz', 1)", "true"),
                ("'zz' in w", "false"),
                // §3.7.4.3 [[Delete]]: `false`; в строгом режиме — `TypeError`.
                ("[delete w.a, delete w.zz, Reflect.deleteProperty(w, 'zz')].join()", "false,false,false"),
                (&format!("{STRICT}return delete w.zz; }})()"),
                 "TypeError:Named property deleter is not supported."),
                ("w.a", "named:a#7"),
                // Ключ-индекс — имя строкой (индексный перехватчик Blink `WindowProperties`);
                // символы не перехватываются.
                ("[w[0], w['0'], 0 in w, '0' in w, w[1], 1 in w, w[Symbol.iterator]].join()",
                 "named:0#7,named:0#7,true,true,,false,"),
                ("w.hasOwnProperty(0) + ',' + w.propertyIsEnumerable(0)", "true,false"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(w, 0))",
                 r#"{"value":"named:0#7","writable":true,"enumerable":false,"configurable":true}"#),
                ("Object.getOwnPropertyDescriptor(w, 1)", "undefined"),
                ("Object.getOwnPropertyNames(w).join()", "own"),
                ("Object.defineProperty(w, 0, {value: 1})",
                 "TypeError:Named property setter is not supported."),
                ("Object.defineProperty(w, 1, {get() {}})",
                 "TypeError:Named property setter is not supported."),
                ("Reflect.defineProperty(w, 1, {value: 1})", "true"),
                ("(w[0] = 1, w[1] = 2, [w[0], w[1], 1 in w].join())", "named:0#7,,false"),
                (&format!("{STRICT}w[1] = 1; }})()"),
                 "TypeError:Named property setter is not supported."),
                ("[delete w[0], delete w[1], Reflect.deleteProperty(w, 1)].join()", "false,false,false"),
                (&format!("{STRICT}return delete w[1]; }})()"),
                 "TypeError:Named property deleter is not supported."),
                ("(() => { const o = Object.create(w); o[0] = 1; o[1] = 2; return [o.hasOwnProperty(0), o[0], o[1], 1 in w].join(); })()",
                 "true,1,2,false"),
                // Получатель — наследник: обычный [[Set]] на нём.
                ("(() => { const o = Object.create(w); o.a = 1; o.n = 2; return [o.hasOwnProperty('a'), o.a, o.n, 'n' in w].join(); })()",
                 "true,1,2,false"),
                // Собственное свойство удаляется как обычно.
                ("delete w.own", "true"),
                ("Object.getOwnPropertyNames(w).length", "0"),
            ],
        );
        // В цепочке прототипов глобального объекта (как `WindowProperties` у `Window`):
        // имена видны, присваивание создаёт собственное свойство глобального объекта.
        ev(s, "Object.setPrototypeOf(globalThis, w)");
        check(
            s,
            &[
                ("a", "named:a#7"),
                ("typeof zz", "undefined"),
                ("[globalThis[0], globalThis[1]].join()", "named:0#7,"),
                ("(globalThis[1] = 1, [globalThis[1], globalThis.hasOwnProperty(1), 1 in w].join())", "1,true,false"),
                ("(foo = 1, [foo, globalThis.hasOwnProperty('foo'), 'foo' in w].join())", "1,true,false"),
                // Строгая контекстная запись имени из прототипа — решение V8 (перехватчик
                // записи не зовётся: получатель — не объект именованных свойств).
                (&format!("{STRICT}a = 5; }})()"), "ReferenceError:a is not defined"),
                ("(a = 5, [a, globalThis.hasOwnProperty('a'), w.a].join())", "5,true,named:a#7"),
                (&format!("{STRICT}var_free = 1; }})()"), "ReferenceError:var_free is not defined"),
            ],
        );
    });
}

#[test]
fn indexed_setter() {
    with_scope(|s| {
        put(s, "l", "List", &["a", "b"], &[]);
        check(
            s,
            &[
                // §3.9.1: при индексном сеттере индекс `writable`.
                ("JSON.stringify(Object.getOwnPropertyDescriptor(l, 0))",
                 r#"{"value":"a","writable":true,"enumerable":true,"configurable":true}"#),
                // §3.9.2 [[Set]]: сеттер для любого индекса, в том числе за `length`.
                ("(l[1] = 'x', l[1])", "x#7"),
                ("(l[3] = 'y', Object.keys(l).join() + '|' + l[2] + l[3])", "0,1,2,3|pady#7"),
                ("Reflect.set(l, 0, 'r')", "true"),
                (&format!("{STRICT}l[0] = 's'; return l[0]; }})()"), "s#7"),
                ("(l[3] = null, Object.keys(l).join())", "0,1,2"),
                // Ошибка сеттера — исключение; значение не тронуто.
                ("l[0] = 'bad'", "RangeError:запись списка"),
                ("l[9] = 'bad'", "RangeError:запись списка"),
                ("l[0]", "s#7"),
                // Получатель — не сам объект: обычный [[Set]] на получателе.
                ("(() => { const o = Object.create(l); o[0] = 1; return [o.hasOwnProperty(0), l[0]].join(); })()",
                 "true,s#7"),
                ("(() => { const o = {}; Reflect.set(l, 5, 1, o); return [o[5], 5 in l].join(); })()", "1,false"),
                // §3.9.3 [[DefineOwnProperty]]: данные — сеттер, доступ — отказ.
                ("(Object.defineProperty(l, 1, {value: 'd'}), l[1])", "d#7"),
                ("(Object.defineProperty(l, 4, {value: 'e'}), l[3] + l[4])", "pade#7"),
                ("Reflect.defineProperty(l, 0, {get() { return 1; }})", "true"),
                ("Object.defineProperty(l, 0, {set(v) {}})",
                 "TypeError:Failed to set an indexed property [0] on 'Bag': Accessor properties are not allowed."),
                ("(Reflect.defineProperty(l, 0, {enumerable: false}) + l[0])", "trueundefined#7"),
                ("(Object.defineProperty(l, 0, {writable: true}), l[0])", "undefined#7"),
                ("(Object.defineProperty(l, 0, {value: null}), l[0])", "d#7"),
                // §3.9.4: индексного удалителя нет — поддержанный индекс не удаляется.
                ("delete l[0]", "false"),
                ("delete l[40]", "true"),
                ("Object.keys(l).join()", "0,1,2,3"),
                ("l.length", "undefined"),
            ],
        );
    });
}

#[test]
fn body_errors_and_panics_become_exceptions() {
    with_scope(|s| {
        put(s, "o", "Enum", &["a"], &["x"]);
        let base = testing::root_count();
        MODE.with(|m| m.set(1));
        for expr in ["o[0]", "0 in o", "o.x", "Object.keys(o)", "delete o[0]"] {
            assert_eq!(out(s, expr), "Error:untra internal error: тело коллекции упало", "{expr}");
        }
        MODE.with(|m| m.set(2));
        for expr in ["o[0]", "'x' in o", "Object.getOwnPropertyNames(o)", "delete o.x"] {
            assert_eq!(out(s, expr), "RangeError:тело коллекции", "{expr}");
        }
        MODE.with(|m| m.set(0));
        assert_eq!(out(s, "o[0] + o.x"), "a#7named:x#7");
        assert_eq!(testing::root_count(), base, "стек корней не усечён");
    });
}

#[test]
fn empty_instance_has_no_items() {
    with_scope(|s| {
        // Экземпляр шаблона без объекта Rust (пустой экземпляр): индексов и имён нет.
        let t = glue::interface_template(s, "Enum").unwrap();
        let o = t.instance_template(s).new_instance(s).unwrap();
        let g = s.get_current_context().global(s);
        let k = v8::String::new(s, "o").unwrap();
        g.set(s, k.into(), o.into());
        check(s, &[("[o[0], o.x, Object.keys(o).length].join()", ",,0"), ("delete o[0]", "true")]);
    });
}

#[test]
fn collection_survives_gc() {
    with_scope(|s| {
        put(s, "o", "Enum", &["a", "b"], &["x"]);
        let base = testing::root_count();
        testing::collect_garbage(glue::cx(s));
        testing::collect_garbage(glue::cx(s));
        assert_eq!(out(s, "[o[0], o[1]].join() + o.x"), "a#7,b#7named:x#7");
        assert_eq!(testing::root_count(), base, "стек корней не усечён");
    });
}

#[test]
fn frozen_array_and_cached_value() {
    with_scope(|s| {
        let items = [text(s, "a"), text(s, "b")];
        let a = glue::frozen_array(s, &items).unwrap();
        let g = s.get_current_context().global(s);
        let k = v8::String::new(s, "a").unwrap();
        g.set(s, k.into(), a.into());
        check(
            s,
            &[
                ("Array.isArray(a) && Object.isFrozen(a)", "true"),
                ("a.join()", "a,b"),
                ("(a[0] = 'x', a[0])", "a"),
                (&format!("{STRICT}a.push('c'); }})()"), "TypeError:Cannot add property 2, object is not extensible"),
            ],
        );
        let o = v8::Object::new(s);
        assert!(glue::cached(s, o, "Test.cached").is_none());
        assert!(glue::set_cached(s, o, "Test.cached", a.into()));
        assert!(glue::cached(s, o, "Test.cached").is_some_and(|v| v == a));
        assert!(glue::cached(s, o, "Test.other").is_none());
        // Странице ключ не виден, на замороженном объекте значение тоже запоминается.
        let k = v8::String::new(s, "o").unwrap();
        g.set(s, k.into(), o.into());
        check(
            s,
            &[
                ("Reflect.ownKeys(o).length", "0"),
                ("JSON.stringify(o)", "{}"),
                ("(Object.freeze(o), Object.isFrozen(o))", "true"),
            ],
        );
        let b = v8::Object::new(s);
        assert!(glue::set_cached(s, o, "Test.frozen", b.into()));
        assert!(glue::cached(s, o, "Test.frozen").is_some_and(|v| v == b));
        assert!(glue::freeze(s, b) == Some(true));
    });
}
