//! Объекты с проверкой доступа V8 (ADR 058): `WindowProxy` и `Location` другого
//! происхождения (HTML «CrossOriginProperties», «CrossOriginGetOwnPropertyHelper»,
//! «CrossOriginPropertyFallback»). Как Blink (`interface.py`,
//! `make_cross_origin_property_callbacks_and_install_node`;
//! `v8_cross_origin_property_support.cc`): шаблон экземпляра получает проверку
//! доступа и перехватчики «неудачной проверки» (`SetAccessCheckCallbackAndHandler`);
//! V8 зовёт их, когда проверка отказала (у глобального прокси — только при разных
//! маркерах безопасности). Разрешённые члены — функции из своих шаблонов (не тех,
//! что у члена на объекте), созданные в текущем контексте: по одной на контекст.
//! Прочее — `SecurityError` (текст даёт клей), `then` и известные символы —
//! `undefined`.

use crate::callback::{Fallible, data_u32, protect, throw};
use crate::wrap::{registry, registry_ref, unwrap_any};
use crate::{AnyGc, Error, Scope, roots};
use std::panic::{AssertUnwindSafe, catch_unwind};
use v8::{
    Intercepted, Local, MapFnTo, Name, Object, PinScope, PropertyCallbackArguments, PropertyDescriptor,
    ReturnValue, Value,
};

/// Решение проверки доступа: окну `accessing` (объект за глобальным объектом
/// контекста вызывающего; `None` — не привязан) доступен объект `target`.
pub type AllowFn = for<'s, 'i> fn(&mut Scope<'s, 'i>, Option<AnyGc<'s>>, AnyGc<'s>) -> bool;

/// Текст `SecurityError` отказа: окно вызывающего, объект доступа (`None` — не
/// обёртка ядра), интерфейс таблицы и место отказа.
pub type DeniedFn =
    for<'s, 'i, 'a> fn(&mut Scope<'s, 'i>, Option<AnyGc<'s>>, Option<AnyGc<'s>>, &'static str, Access<'a>) -> String;

/// Место отказа (Blink `v8::ExceptionContext` перехватчика; префикс текста — у клея):
/// дескриптор и запрос — как чтение, определение — как запись; `Unknown` — колбэк
/// отказа V8 без перехватчика (текст без префикса).
#[derive(Clone, Copy, Debug)]
pub enum Access<'a> {
    Unknown,
    NamedGet(&'a str),
    NamedSet(&'a str),
    NamedDelete(&'a str),
    IndexedGet(u32),
    IndexedSet(u32),
    IndexedDelete(u32),
}

/// Хуки проверки доступа изолята ([`set_access_hooks`]).
#[derive(Clone, Copy)]
pub(crate) struct Hooks {
    allow: AllowFn,
    denied: DeniedFn,
}

type LengthFn = for<'s, 'i> fn(&mut PinScope<'s, 'i>, Local<'s, Object>, u32) -> Fallible<u32>;
type ItemFn = for<'s, 'i> fn(&mut PinScope<'s, 'i>, Local<'s, Object>, u32, u32) -> Fallible<Option<Local<'s, Value>>>;

/// Индексные свойства коллекции для доступа другого происхождения (кадры окна,
/// HTML «CrossOriginGetOwnPropertyHelper» шаг 2 у `WindowProxy`): её `length` и
/// элементы (`glue::collection` возвращает их у коллекции с индексами).
#[derive(Clone, Copy)]
pub struct CrossIndexed {
    pub(crate) length: LengthFn,
    pub(crate) item: ItemFn,
    pub(crate) data: u32,
}

impl CrossIndexed {
    pub(crate) fn of<C: crate::collection::Collection>(data: u32) -> Option<CrossIndexed> {
        C::INDEXED.then_some(CrossIndexed { length: C::length, item: C::item, data })
    }
}

/// Члены, доступные другому происхождению (HTML «CrossOriginProperties»), в
/// порядке перечисления: атрибуты — имя, шаблоны геттера и сеттера (нет — `None`),
/// операции — имя и шаблон функции.
pub struct CrossOrigin<'s> {
    /// Имя интерфейса (префикс текста `SecurityError`).
    pub interface: &'static str,
    pub attributes: Vec<(&'static str, Accessor<'s>, Accessor<'s>)>,
    pub operations: Vec<(&'static str, Local<'s, v8::FunctionTemplate>)>,
    pub indexed: Option<CrossIndexed>,
}

/// Шаблон геттера или сеттера атрибута (нет — `None`).
pub type Accessor<'s> = Option<Local<'s, v8::FunctionTemplate>>;

type Slot = Option<v8::Global<v8::FunctionTemplate>>;

/// Функции геттера и сеттера атрибута в текущем контексте.
type Pair<'s> = (Option<Local<'s, v8::Function>>, Option<Local<'s, v8::Function>>);

/// Таблица интерфейса в реестре изолята (номер — данные перехватчиков).
pub(crate) struct Table {
    interface: &'static str,
    attributes: Vec<(&'static str, Slot, Slot)>,
    operations: Vec<(&'static str, v8::Global<v8::FunctionTemplate>)>,
    indexed: Option<CrossIndexed>,
}

/// Хуки проверки доступа изолята (последний вызов действует) и колбэк отказа
/// проверки V8 (`SetFailedAccessCheckCallbackFunction`): `SecurityError` с текстом
/// `denied` там, где перехватчика нет (`defineProperty`, `setPrototypeOf`, `in` с
/// чужим именем, вызов члена без доступа к получателю).
pub fn set_access_hooks(scope: &mut PinScope<'_, '_, ()>, allow: AllowFn, denied: DeniedFn) {
    registry(scope).access = Some(Hooks { allow, denied });
    // SAFETY: `as_raw_isolate_ptr` — `repr(transparent)` над `v8::Isolate*`.
    let isolate: *mut std::ffi::c_void = unsafe { std::mem::transmute(scope.as_raw_isolate_ptr()) };
    // SAFETY: изолят — текущий изолят `scope`.
    unsafe { untra_set_failed_access_check(isolate, failed_access) };
}

/// Проверка доступа и перехватчики другого происхождения на шаблоне экземпляра
/// `inst` (до первого экземпляра). Не для снимка: колбэков нет в таблице внешних
/// ссылок — паника при построении снимка.
pub fn set_cross_origin<'s>(scope: &mut PinScope<'s, '_, ()>, inst: Local<'s, v8::ObjectTemplate>, spec: CrossOrigin<'s>) {
    assert!(!crate::snapshot::building(scope), "проверка доступа другого происхождения не входит в снимок");
    let g = |s: &mut PinScope<'s, '_, ()>, t: Option<Local<'s, v8::FunctionTemplate>>| t.map(|t| v8::Global::new(s, t));
    let attributes = spec.attributes.iter().map(|&(n, get, set)| (n, g(scope, get), g(scope, set))).collect();
    let operations = spec.operations.iter().map(|&(n, f)| (n, v8::Global::new(scope, f))).collect();
    let reg = registry(scope);
    let no = u32::try_from(reg.cross_origin.len()).expect("таблиц меньше 2^32");
    reg.cross_origin.push(Table { interface: spec.interface, attributes, operations, indexed: spec.indexed });
    let data: Local<Value> = v8::Integer::new_from_unsigned(scope, no).into();
    let ng: v8::NamedPropertyGetterCallback = named_getter.map_fn_to();
    let ns: v8::NamedPropertySetterCallback = named_setter.map_fn_to();
    let nq: v8::NamedPropertyQueryCallback = named_query.map_fn_to();
    let nd: v8::NamedPropertyDeleterCallback = named_deleter.map_fn_to();
    let ne: v8::NamedPropertyEnumeratorCallback = named_enumerator.map_fn_to();
    let ndf: v8::NamedPropertyDefinerCallback = named_definer.map_fn_to();
    let nds: v8::NamedPropertyDescriptorCallback = named_descriptor.map_fn_to();
    let ig: v8::IndexedPropertyGetterCallback = indexed_getter.map_fn_to();
    let is: v8::IndexedPropertySetterCallback = indexed_setter.map_fn_to();
    let id: v8::IndexedPropertyDeleterCallback = indexed_deleter.map_fn_to();
    let ie: v8::IndexedPropertyEnumeratorCallback = indexed_enumerator.map_fn_to();
    let idf: v8::IndexedPropertyDefinerCallback = indexed_definer.map_fn_to();
    let ids: v8::IndexedPropertyDescriptorCallback = indexed_descriptor.map_fn_to();
    // SAFETY: хендлы живы в `scope`; типы колбэков — те же, что крейт `v8` передаёт
    // `SetHandler` в `binding.cc` (объявления прослойки повторяют его сигнатуры).
    unsafe {
        untra_set_access_check(&*inst, access_check, ng, ns, nq, nd, ne, ndf, nds, ig, is, id, ie, idf, ids, &*data);
    }
}

/// `FunctionTemplate::SetAcceptAnyReceiver`: `false` — V8 проверяет доступ к
/// получателю вызова (объект с проверкой доступа) до колбэка, отказ — колбэк отказа
/// изолята (Blink: все члены, кроме доступных другому происхождению и статических).
pub fn set_accept_any_receiver(t: Local<'_, v8::FunctionTemplate>, value: bool) {
    // SAFETY: хендл шаблона жив у вызывающего; шаблон ещё не создавал функций
    // (иначе V8 остановит процесс `CHECK`, а не уйдёт в неопределённое поведение).
    unsafe { untra_accept_any_receiver(&*t, value) };
}

// Прослойка C++ `access_check.cc` (собирается `build.rs`, ADR 058).
unsafe extern "C" {
    #[allow(clippy::too_many_arguments)]
    fn untra_set_access_check(
        template: *const v8::ObjectTemplate,
        check: AccessCheck,
        named_getter: v8::NamedPropertyGetterCallback,
        named_setter: v8::NamedPropertySetterCallback,
        named_query: v8::NamedPropertyQueryCallback,
        named_deleter: v8::NamedPropertyDeleterCallback,
        named_enumerator: v8::NamedPropertyEnumeratorCallback,
        named_definer: v8::NamedPropertyDefinerCallback,
        named_descriptor: v8::NamedPropertyDescriptorCallback,
        indexed_getter: v8::IndexedPropertyGetterCallback,
        indexed_setter: v8::IndexedPropertySetterCallback,
        indexed_deleter: v8::IndexedPropertyDeleterCallback,
        indexed_enumerator: v8::IndexedPropertyEnumeratorCallback,
        indexed_definer: v8::IndexedPropertyDefinerCallback,
        indexed_descriptor: v8::IndexedPropertyDescriptorCallback,
        data: *const Value,
    );
    fn untra_set_failed_access_check(isolate: *mut std::ffi::c_void, callback: FailedAccess);
    fn untra_accept_any_receiver(template: *const v8::FunctionTemplate, value: bool);
    /// Текущий контекст текущего изолята (хендл — в его текущей области; пустой — `None`).
    fn untra_current_context() -> *const v8::Context;
}

/// `v8::AccessCheckCallback`: `Local<T>` C++ — один указатель (как у крейта `v8`);
/// `data` не читается (может быть пустым — сырой указатель).
type AccessCheck = extern "C" fn(Local<'_, v8::Context>, Local<'_, Object>, *const Value) -> bool;

/// `v8::FailedAccessCheckCallback` (`AccessType` — `enum`, `int`).
type FailedAccess = extern "C" fn(Local<'_, Object>, i32, *const Value);

/// Проверка доступа V8 (Blink `CrossOriginAccessCheckCallback`): контекст вызывающего
/// и контекст создания объекта с общим маркером безопасности — доступ без хука
/// (одно происхождение по маркеру, как у глобального прокси в самом V8); иначе — хук
/// [`AllowFn`]. Код страницы не исполняется; паника — отказ.
extern "C" fn access_check(accessing: Local<'_, v8::Context>, accessed: Local<'_, Object>, _data: *const Value) -> bool {
    v8::callback_scope!(unsafe s, accessing);
    let mark = roots::height();
    let r = catch_unwind(AssertUnwindSafe(|| {
        if let Some(c) = accessed.get_creation_context(s)
            && (c == accessing || c.get_security_token(s).strict_equals(accessing.get_security_token(s)))
        {
            return true;
        }
        let Some(hooks) = registry_ref(s).access else { return false };
        let Some(target) = unwrap_any(s, accessed) else { return false };
        let me = global_of(s, accessing);
        (hooks.allow)(Scope::from_pin(s), me, target)
    }));
    roots::truncate(mark);
    r.unwrap_or(false)
}

/// Объект за глобальным объектом контекста `ctx`, если прокси ведёт к нему.
fn global_of<'s>(s: &mut PinScope<'s, '_>, ctx: Local<'s, v8::Context>) -> Option<AnyGc<'s>> {
    if !crate::context::owns_global(s, ctx) {
        return None;
    }
    let g = ctx.global(s);
    unwrap_any(s, g)
}

/// Колбэк отказа проверки доступа изолята: `SecurityError` в текущем контексте.
extern "C" fn failed_access(target: Local<'_, Object>, _type: i32, _data: *const Value) {
    // SAFETY: V8 зовёт колбэк в изоляте и контексте вызывающего под своей областью
    // хендлов (`Isolate::ReportFailedAccessCheck`).
    let Some(ctx) = (unsafe { crate::console_sink::local(untra_current_context()) }) else { return };
    v8::callback_scope!(unsafe s, ctx);
    protect(s, |s| {
        let e = security_error(s, target, "", Access::Unknown);
        throw(s, e);
    });
}

/// `SecurityError` отказа доступа к `holder` (Blink `BindingSecurity::FailedAccessCheckFor`):
/// текст — хук клея по окну текущего контекста.
fn security_error<'s>(s: &mut PinScope<'s, '_>, holder: Local<'s, Object>, iface: &'static str, at: Access<'_>) -> Error {
    let message = match registry_ref(s).access {
        Some(h) => {
            let target = unwrap_any(s, holder);
            let ctx = s.get_current_context();
            let me = global_of(s, ctx);
            (h.denied)(Scope::from_pin(s), me, target, iface, at)
        }
        None => String::new(),
    };
    Error::Dom { name: "SecurityError", message }
}

/// Чтение, запись или удаление (место отказа именованного перехватчика).
#[derive(Clone, Copy)]
enum Op {
    Get,
    Set,
    Delete,
}

/// Отказ именованного перехватчика по ключу `key` (символ — его описание).
fn denied<'s>(s: &mut PinScope<'s, '_>, args: &PropertyCallbackArguments<'s>, op: Op, key: Local<'s, Name>) -> Error {
    let name = key_text(s, key);
    let at = match op {
        Op::Get => Access::NamedGet(&name),
        Op::Set => Access::NamedSet(&name),
        Op::Delete => Access::NamedDelete(&name),
    };
    denied_at(s, args, at)
}

/// Имя ключа в тексте отказа (V8 `Name::ToFunctionName`, им V8 называет свойство
/// перехватчика для Blink): строка; символ — `[описание]`, без описания — пусто.
fn key_text<'s>(s: &mut PinScope<'s, '_>, key: Local<'s, Name>) -> String {
    if let Ok(sym) = Local::<v8::Symbol>::try_from(key) {
        let d = sym.description(s);
        return if d.is_undefined() { String::new() } else { format!("[{}]", d.to_rust_string_lossy(s)) };
    }
    key.to_rust_string_lossy(s)
}

/// Отказ индексного перехватчика.
fn denied_at<'s>(s: &mut PinScope<'s, '_>, args: &PropertyCallbackArguments<'s>, at: Access<'_>) -> Error {
    let iface = table(s, args.data()).map_or("", |t| t.interface);
    security_error(s, args.holder(), iface, at)
}

/// Тело перехватчика: `Ok(true)` — перехвачено, `Ok(false)` — нет; ошибка и
/// паника — исключение, перехвачено (как `collection.rs`).
macro_rules! intercept {
    ($scope:ident, |$s:ident| $body:block) => {{
        let hit = std::cell::Cell::new(Intercepted::kYes);
        protect($scope, |scope| {
            v8::scope!(let $s, scope);
            #[allow(clippy::redundant_closure_call)]
            let r: Fallible<bool> = (|| -> Fallible<bool> { $body })();
            match r {
                Ok(true) => {}
                Ok(false) => hit.set(Intercepted::kNo),
                Err(e) => throw($s, e),
            }
        });
        hit.get()
    }};
}

/// Таблица перехватчика по его данным.
fn table<'a>(s: &'a PinScope<'_, '_>, data: Local<'_, Value>) -> Fallible<&'a Table> {
    let no = data_u32(data)? as usize;
    registry_ref(s)
        .cross_origin
        .get(no)
        .ok_or_else(|| Error::Error("untra internal error: cross-origin table".into()))
}

/// Член таблицы по имени.
enum Found {
    /// Геттер и сеттер (номер атрибута).
    Attribute(usize),
    Operation(usize),
    None,
}

fn find(t: &Table, name: &str) -> Found {
    if let Some(i) = t.attributes.iter().position(|(n, _, _)| *n == name) {
        return Found::Attribute(i);
    }
    match t.operations.iter().position(|(n, _)| *n == name) {
        Some(i) => Found::Operation(i),
        None => Found::None,
    }
}

/// HTML «CrossOriginPropertyFallback»: `then`, `@@toStringTag`, `@@hasInstance`,
/// `@@isConcatSpreadable`.
fn fallback<'s>(s: &mut PinScope<'s, '_>, key: Local<'s, Name>) -> bool {
    if key.is_string() {
        return key.to_rust_string_lossy(s) == "then";
    }
    let k: Local<Value> = key.into();
    [v8::Symbol::get_to_string_tag(s), v8::Symbol::get_has_instance(s), v8::Symbol::get_is_concat_spreadable(s)]
        .iter()
        .any(|w| k.strict_equals((*w).into()))
}

/// Имя таблицы для ключа (символ — `None`).
fn lookup<'s>(s: &mut PinScope<'s, '_>, key: Local<'s, Name>, data: Local<'s, Value>) -> Fallible<Found> {
    if !key.is_string() {
        return Ok(Found::None);
    }
    let name = key.to_rust_string_lossy(s);
    Ok(find(table(s, data)?, &name))
}

/// Шаблоны атрибута `i` (геттер, сеттер) в локальных хендлах.
fn attribute<'s>(
    s: &mut PinScope<'s, '_>,
    data: Local<'s, Value>,
    i: usize,
) -> Fallible<Pair<'s>> {
    let (get, set) = {
        let t = table(s, data)?;
        let (_, g, st) = &t.attributes[i];
        (g.as_ref().map(|g| Local::new(s, g)), st.as_ref().map(|x| Local::new(s, x)))
    };
    let get = match get {
        Some(t) => Some(t.get_function(s).ok_or(Error::Thrown)?),
        None => None,
    };
    let set = match set {
        Some(t) => Some(t.get_function(s).ok_or(Error::Thrown)?),
        None => None,
    };
    Ok((get, set))
}

/// Функция операции `i` в текущем контексте (V8 кэширует её по контексту шаблона:
/// тождество при повторном чтении).
fn operation<'s>(s: &mut PinScope<'s, '_>, data: Local<'s, Value>, i: usize) -> Fallible<Local<'s, v8::Function>> {
    let t = {
        let tb = table(s, data)?;
        Local::new(s, &tb.operations[i].1)
    };
    t.get_function(s).ok_or(Error::Thrown)
}

/// HTML «CrossOriginGet»: геттер атрибута, функция операции; иначе — запасные
/// имена (`undefined`) или `SecurityError`.
fn named_getter<'s>(
    scope: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, Value>,
) -> Intercepted {
    intercept!(scope, |s| {
        let (h, d) = (args.holder(), args.data());
        match lookup(s, key, d)? {
            Found::Attribute(i) => {
                let Some(get) = attribute(s, d, i)?.0 else { return Err(denied(s, &args, Op::Get, key)) };
                let v = get.call(s, h.into(), &[]).ok_or(Error::Thrown)?;
                rv.set(v);
                Ok(true)
            }
            Found::Operation(i) => {
                rv.set(operation(s, d, i)?.into());
                Ok(true)
            }
            Found::None if fallback(s, key) => {
                rv.set_undefined();
                Ok(true)
            }
            Found::None => Err(denied(s, &args, Op::Get, key)),
        }
    })
}

/// HTML «CrossOriginSet»: сеттер атрибута; иначе — `SecurityError`.
fn named_setter<'s>(
    scope: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    value: Local<'s, Value>,
    args: PropertyCallbackArguments<'s>,
    _rv: ReturnValue<'_, v8::Boolean>,
) -> Intercepted {
    intercept!(scope, |s| {
        let (h, d) = (args.holder(), args.data());
        if let Found::Attribute(i) = lookup(s, key, d)?
            && let Some(set) = attribute(s, d, i)?.1
        {
            set.call(s, h.into(), &[value]).ok_or(Error::Thrown)?;
            return Ok(true);
        }
        Err(denied(s, &args, Op::Set, key))
    })
}

/// Атрибуты свойства (Blink `CrossOriginNamedQueryCallback`): атрибут — `DontEnum`
/// (без сеттера — и `ReadOnly`), операция и запасное имя — `DontEnum | ReadOnly`;
/// иное — не перехвачено (V8 сообщит об отказе).
fn named_query<'s>(
    scope: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, v8::Integer>,
) -> Intercepted {
    const READ_ONLY: i32 = 1;
    const DONT_ENUM: i32 = 2;
    intercept!(scope, |s| {
        let d = args.data();
        let a = match lookup(s, key, d)? {
            Found::Attribute(i) => {
                let has_set = table(s, d)?.attributes[i].2.is_some();
                if has_set { DONT_ENUM } else { DONT_ENUM | READ_ONLY }
            }
            Found::Operation(_) => DONT_ENUM | READ_ONLY,
            Found::None if fallback(s, key) => DONT_ENUM | READ_ONLY,
            Found::None => return Ok(false),
        };
        rv.set_int32(a);
        Ok(true)
    })
}

/// `delete` и `defineProperty` — `SecurityError` (HTML «[[Delete]]», «[[DefineOwnProperty]]»).
fn named_deleter<'s>(
    scope: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    args: PropertyCallbackArguments<'s>,
    _rv: ReturnValue<'_, v8::Boolean>,
) -> Intercepted {
    intercept!(scope, |s| { Err(denied(s, &args, Op::Delete, key)) })
}

fn named_definer<'s>(
    scope: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    _desc: &PropertyDescriptor,
    args: PropertyCallbackArguments<'s>,
    _rv: ReturnValue<'_, v8::Boolean>,
) -> Intercepted {
    intercept!(scope, |s| { Err(denied(s, &args, Op::Set, key)) })
}

/// HTML «CrossOriginGetOwnPropertyHelper»: атрибут — свойство-аксессор (геттер и
/// сеттер — функции текущего контекста или `undefined`), операция — данные без
/// записи; оба неперечислимые и настраиваемые; запасное имя — `undefined`.
fn named_descriptor<'s>(
    scope: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, Value>,
) -> Intercepted {
    intercept!(scope, |s| {
        let d = args.data();
        let fields: Vec<(&str, Local<Value>)> = match lookup(s, key, d)? {
            Found::Attribute(i) => {
                let (get, set) = attribute(s, d, i)?;
                let u = v8::undefined(s).into();
                vec![("get", get.map_or(u, Into::into)), ("set", set.map_or(u, Into::into))]
            }
            Found::Operation(i) => {
                let f = operation(s, d, i)?;
                vec![("value", f.into()), ("writable", v8::Boolean::new(s, false).into())]
            }
            Found::None if fallback(s, key) => {
                vec![("value", v8::undefined(s).into()), ("writable", v8::Boolean::new(s, false).into())]
            }
            Found::None => return Err(denied(s, &args, Op::Get, key)),
        };
        rv.set(descriptor(s, &fields, false)?.into());
        Ok(true)
    })
}

/// Объект дескриптора: поля `fields`, затем `enumerable`, `configurable: true`.
fn descriptor<'s>(s: &mut PinScope<'s, '_>, fields: &[(&str, Local<'s, Value>)], enumerable: bool) -> Fallible<Local<'s, Object>> {
    let o = Object::new(s);
    let e = v8::Boolean::new(s, enumerable).into();
    let c = v8::Boolean::new(s, true).into();
    for &(k, v) in fields.iter().chain([("enumerable", e), ("configurable", c)].iter()) {
        let k = v8::String::new(s, k).ok_or_else(|| Error::Range("Invalid string length".into()))?;
        o.create_data_property(s, k.into(), v).ok_or(Error::Thrown)?;
    }
    Ok(o)
}

/// Имена таблицы и запасные (Blink `EnumerateCrossOriginProperties`).
fn named_enumerator<'s>(scope: &mut PinScope<'s, '_>, args: PropertyCallbackArguments<'s>, mut rv: ReturnValue<'_, v8::Array>) {
    protect(scope, |scope| {
        v8::scope!(let s, scope);
        let r = (|| -> Fallible<Local<'_, v8::Array>> {
            let names: Vec<&'static str> = {
                let t = table(s, args.data())?;
                t.attributes.iter().map(|a| a.0).chain(t.operations.iter().map(|o| o.0)).chain(["then"]).collect()
            };
            let mut items: Vec<Local<Value>> = Vec::with_capacity(names.len() + 3);
            for n in names {
                items.push(v8::String::new(s, n).ok_or(Error::Thrown)?.into());
            }
            items.push(v8::Symbol::get_to_string_tag(s).into());
            items.push(v8::Symbol::get_has_instance(s).into());
            items.push(v8::Symbol::get_is_concat_spreadable(s).into());
            Ok(v8::Array::new_with_elements(s, &items))
        })();
        match r {
            Ok(a) => rv.set(a),
            Err(e) => throw(s, e),
        }
    });
}

/// Элемент `index` индексных свойств держателя (`index < length`), иначе `None`.
fn indexed_item<'s>(s: &mut PinScope<'s, '_>, args: &PropertyCallbackArguments<'s>, index: u32) -> Fallible<Option<Local<'s, Value>>> {
    let Some(ix) = table(s, args.data())?.indexed else { return Ok(None) };
    let h = args.holder();
    if index >= (ix.length)(s, h, ix.data)? {
        return Ok(None);
    }
    (ix.item)(s, h, index, ix.data)
}

/// Индексный кадр (HTML «CrossOriginGetOwnPropertyHelper» шаг 2 у `WindowProxy`);
/// иное — `SecurityError` (Blink `CrossOriginIndexedGetterCallback`).
fn indexed_getter<'s>(
    scope: &mut PinScope<'s, '_>,
    index: u32,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, Value>,
) -> Intercepted {
    intercept!(scope, |s| {
        match indexed_item(s, &args, index)? {
            Some(v) => {
                rv.set(v);
                Ok(true)
            }
            None => Err(denied_at(s, &args, Access::IndexedGet(index))),
        }
    })
}

fn indexed_descriptor<'s>(
    scope: &mut PinScope<'s, '_>,
    index: u32,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, Value>,
) -> Intercepted {
    intercept!(scope, |s| {
        let Some(v) = indexed_item(s, &args, index)? else { return Err(denied_at(s, &args, Access::IndexedGet(index))) };
        let w = v8::Boolean::new(s, false).into();
        rv.set(descriptor(s, &[("value", v), ("writable", w)], true)?.into());
        Ok(true)
    })
}

fn indexed_setter<'s>(
    scope: &mut PinScope<'s, '_>,
    index: u32,
    _value: Local<'s, Value>,
    args: PropertyCallbackArguments<'s>,
    _rv: ReturnValue<'_, v8::Boolean>,
) -> Intercepted {
    intercept!(scope, |s| { Err(denied_at(s, &args, Access::IndexedSet(index))) })
}

fn indexed_deleter<'s>(
    scope: &mut PinScope<'s, '_>,
    index: u32,
    args: PropertyCallbackArguments<'s>,
    _rv: ReturnValue<'_, v8::Boolean>,
) -> Intercepted {
    intercept!(scope, |s| { Err(denied_at(s, &args, Access::IndexedDelete(index))) })
}

fn indexed_definer<'s>(
    scope: &mut PinScope<'s, '_>,
    index: u32,
    _desc: &PropertyDescriptor,
    args: PropertyCallbackArguments<'s>,
    _rv: ReturnValue<'_, v8::Boolean>,
) -> Intercepted {
    intercept!(scope, |s| { Err(denied_at(s, &args, Access::IndexedSet(index))) })
}

/// Индексы `0..length` (у объекта без индексных свойств — пусто).
fn indexed_enumerator<'s>(scope: &mut PinScope<'s, '_>, args: PropertyCallbackArguments<'s>, mut rv: ReturnValue<'_, v8::Array>) {
    protect(scope, |scope| {
        v8::scope!(let s, scope);
        let r = (|| -> Fallible<Local<'_, v8::Array>> {
            let n = match table(s, args.data())?.indexed {
                Some(ix) => (ix.length)(s, args.holder(), ix.data)?,
                None => 0,
            };
            let items: Vec<Local<Value>> = (0..n).map(|i| v8::Integer::new_from_unsigned(s, i).into()).collect();
            Ok(v8::Array::new_with_elements(s, &items))
        })();
        match r {
            Ok(a) => rv.set(a),
            Err(e) => throw(s, e),
        }
    });
}
