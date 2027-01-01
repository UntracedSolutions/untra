//! Объект наблюдаемого массива (WebIDL §3.10.24 «observable array exotic object»;
//! перенос Blink 157 `observable_array_exotic_object_handler.h` и
//! `ObservableArrayExoticObject::Wrap`): `Proxy` над пустым массивом-целью, на цели —
//! закрытая ссылка на держателя (объект платформы с атрибутом `ObservableArray<T>`),
//! обработчик с прототипом `null` и ловушками `defineProperty`, `deleteProperty`, `get`,
//! `getOwnPropertyDescriptor`, `has`, `ownKeys`, `preventExtensions`, `set`. Список-основа —
//! у реализации держателя ([`Backing`], тело — сгенерированный код атрибута); ловушки
//! проверяют индекс и длину и зовут алгоритмы установки и удаления через [`Backing`].
//! Исключения ловушек — без префикса члена (Blink `PassThroughException`).

use untra_js::{Error, Fallible};
use untra_js_core::glue;
use untra_js_core::v8::{self, Local, PinScope as Scope, Value};

/// Список-основа атрибута у держателя `holder` (обёртка объекта платформы).
pub trait Backing: 'static {
    /// Размер списка.
    fn length<'s>(scope: &mut Scope<'s, '_>, holder: Local<'s, v8::Object>) -> Fallible<u32>;
    /// Элемент `index < length` как значение JS.
    fn item<'s>(scope: &mut Scope<'s, '_>, holder: Local<'s, v8::Object>, index: u32) -> Fallible<Local<'s, Value>>;
    /// WebIDL «set the indexed value» при `index <= length`: преобразование `value` в тип
    /// элемента, алгоритм удаления заменяемого, алгоритм установки, запись.
    fn set<'s>(scope: &mut Scope<'s, '_>, holder: Local<'s, v8::Object>, index: u32, value: Local<'s, Value>) -> Fallible<()>;
    /// Алгоритм удаления последнего элемента и его снятие (список не пуст).
    fn pop<'s>(scope: &mut Scope<'s, '_>, holder: Local<'s, v8::Object>) -> Fallible<()>;
}

/// Закрытый ключ ссылки цели на держателя (Blink `kV8ProxyTargetToV8WrapperKey`).
const HOLDER: &str = "untra.ObservableArray.holder";

/// Новый объект наблюдаемого массива держателя `holder` в текущем контексте.
pub fn create<'s, B: Backing>(scope: &mut Scope<'s, '_>, holder: Local<'s, v8::Object>) -> Fallible<Local<'s, Value>> {
    let target = v8::Array::new(scope, 0);
    if !glue::set_cached(scope, target.into(), HOLDER, holder.into()) {
        return Err(Error::Thrown);
    }
    let handler = v8::Object::new(scope);
    let null = v8::null(scope).into();
    handler.set_prototype(scope, null).ok_or(Error::Thrown)?;
    let traps: [(&str, Option<Local<'s, v8::Function>>); 8] = [
        ("defineProperty", glue::function(scope, define_property::<B>, 3)),
        ("deleteProperty", glue::function(scope, delete_property::<B>, 2)),
        ("get", glue::function(scope, get::<B>, 3)),
        ("getOwnPropertyDescriptor", glue::function(scope, get_own_property_descriptor::<B>, 2)),
        ("has", glue::function(scope, has::<B>, 2)),
        ("ownKeys", glue::function(scope, own_keys::<B>, 1)),
        ("preventExtensions", glue::function(scope, prevent_extensions, 1)),
        ("set", glue::function(scope, set::<B>, 4)),
    ];
    for (name, f) in traps {
        let f = f.ok_or(Error::Thrown)?;
        let key = crate::conv::name(scope, name);
        handler.create_data_property(scope, key.into(), f.into()).ok_or(Error::Thrown)?;
    }
    let proxy = glue::proxy(scope, target.into(), handler).ok_or(Error::Thrown)?;
    Ok(proxy.into())
}

fn invalid() -> Error {
    Error::Type("Invalid argument.".into())
}

/// Цель и держатель ловушки; цель — не массив или ключ не имя — `TypeError`.
fn target_of<'s>(
    scope: &mut Scope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    key: bool,
) -> Fallible<(Local<'s, v8::Object>, Local<'s, v8::Object>)> {
    let t = args.get(0);
    if !t.is_array() || (key && !args.get(1).is_name()) {
        return Err(invalid());
    }
    let target: Local<v8::Object> = t.try_into().map_err(|_| invalid())?;
    // Цель создаёт только [`create`], ключ на ней — всегда.
    let holder = glue::cached(scope, target, HOLDER)
        .and_then(|h| Local::<v8::Object>::try_from(h).ok())
        .expect("цель наблюдаемого массива без держателя");
    Ok((target, holder))
}

/// Индекс массива (V8 `Value::ToArrayIndex` строки: каноническая запись `0..2³²−2`); иное — `None`.
fn array_index(scope: &mut Scope<'_, '_>, key: Local<'_, Value>) -> Option<u32> {
    if !key.is_string() {
        return None;
    }
    let s = key.to_rust_string_lossy(scope);
    let b = s.as_bytes();
    if b.is_empty() || b.len() > 10 || !b.iter().all(u8::is_ascii_digit) || (b.len() > 1 && b[0] == b'0') {
        return None;
    }
    s.parse::<u64>().ok().filter(|&n| n < u64::from(u32::MAX)).and_then(|n| u32::try_from(n).ok())
}

fn is_length(scope: &mut Scope<'_, '_>, key: Local<'_, Value>) -> bool {
    key.is_string() && key.to_rust_string_lossy(scope) == "length"
}

fn bool_value<'s>(scope: &mut Scope<'s, '_>, b: bool) -> Fallible<Option<Local<'s, Value>>> {
    Ok(Some(v8::Boolean::new(scope, b).into()))
}

/// WebIDL «set the indexed value»: индекс за концом — `false`.
fn set_indexed<'s, B: Backing>(
    scope: &mut Scope<'s, '_>,
    holder: Local<'s, v8::Object>,
    index: u32,
    value: Local<'s, Value>,
) -> Fallible<bool> {
    if B::length(scope, holder)? < index {
        return Ok(false);
    }
    B::set(scope, holder, index, value)?;
    Ok(true)
}

/// WebIDL «set the length» со значением JS: `ToUint32` ≠ `ToNumber` — `RangeError`.
fn set_length_value<'s, B: Backing>(
    scope: &mut Scope<'s, '_>,
    holder: Local<'s, v8::Object>,
    value: Local<'s, Value>,
) -> Fallible<bool> {
    let n32 = value.to_uint32(scope).ok_or(Error::Thrown)?.value();
    let num = value.to_number(scope).ok_or(Error::Thrown)?.value();
    if f64::from(n32) != num {
        return Err(Error::Range("The provided length is invalid.".into()));
    }
    set_length::<B>(scope, holder, n32)
}

/// WebIDL «set the length»: длиннее списка — `false`, иначе удаление с конца до `length`.
pub fn set_length<'s, B: Backing>(scope: &mut Scope<'s, '_>, holder: Local<'s, v8::Object>, length: u32) -> Fallible<bool> {
    let mut size = B::length(scope, holder)?;
    if size < length {
        return Ok(false);
    }
    while size > length {
        B::pop(scope, holder)?;
        size -= 1;
    }
    Ok(true)
}

/// Blink `V8ObjectToPropertyDescriptor`: порядок чтения и тексты ошибок.
fn to_desc<'s>(scope: &mut Scope<'s, '_>, v: Local<'s, Value>) -> Fallible<glue::DescriptorBag<'s>> {
    let o: Local<v8::Object> = v.try_into().map_err(|_| Error::Type("Property description must be an object.".into()))?;
    let field = |scope: &mut Scope<'s, '_>, name: &str| -> Fallible<Option<Local<'s, Value>>> {
        let k = crate::conv::name(scope, name);
        if !o.has(scope, k.into()).ok_or(Error::Thrown)? {
            return Ok(None);
        }
        o.get(scope, k.into()).map(Some).ok_or(Error::Thrown)
    };
    let enumerable = field(scope, "enumerable")?.map(|v| v.boolean_value(scope));
    let configurable = field(scope, "configurable")?.map(|v| v.boolean_value(scope));
    let value = field(scope, "value")?;
    let writable = field(scope, "writable")?.map(|v| v.boolean_value(scope));
    let get = field(scope, "get")?;
    if get.is_some_and(|g| !g.is_undefined() && !g.is_function()) {
        return Err(Error::Type("Getter must be a function.".into()));
    }
    let set = field(scope, "set")?;
    if set.is_some_and(|s| !s.is_undefined() && !s.is_function()) {
        return Err(Error::Type("Setter must be a function.".into()));
    }
    if (get.is_some() || set.is_some()) && (value.is_some() || writable.is_some()) {
        return Err(Error::Type(
            "Invalid property descriptor. Cannot both specify accessors and a value or writable attribute".into(),
        ));
    }
    Ok(glue::DescriptorBag { enumerable, configurable, value, writable, get, set })
}

fn define_property<'s, B: Backing>(
    scope: &mut Scope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    let (target, holder) = target_of(scope, &args, true)?;
    if !args.get(2).is_object() {
        return Err(invalid());
    }
    let key = args.get(1);
    let d = to_desc(scope, args.get(2))?;
    let undefined: Local<Value> = v8::undefined(scope).into();
    let accessor = d.get.is_some() || d.set.is_some();
    if let Some(index) = array_index(scope, key) {
        if accessor || d.configurable == Some(false) || d.enumerable == Some(false) || d.writable == Some(false) {
            return bool_value(scope, false);
        }
        // Как Blink: исход «set the indexed value» не возвращается.
        set_indexed::<B>(scope, holder, index, d.value.unwrap_or(undefined))?;
        return bool_value(scope, true);
    }
    if is_length(scope, key) {
        if accessor || d.configurable == Some(true) || d.enumerable == Some(true) || d.writable == Some(false) {
            return bool_value(scope, false);
        }
        set_length_value::<B>(scope, holder, d.value.unwrap_or(undefined))?;
        return bool_value(scope, true);
    }
    let name: Local<v8::Name> = key.try_into().map_err(|_| invalid())?;
    let done = glue::define_property_bag(scope, target, name, &d).ok_or(Error::Thrown)?;
    bool_value(scope, done)
}

fn delete_property<'s, B: Backing>(
    scope: &mut Scope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    let (target, holder) = target_of(scope, &args, true)?;
    let key = args.get(1);
    if let Some(index) = array_index(scope, key) {
        let size = B::length(scope, holder)?;
        if size == 0 || index != size - 1 {
            return bool_value(scope, false);
        }
        B::pop(scope, holder)?;
        return bool_value(scope, true);
    }
    if is_length(scope, key) {
        return bool_value(scope, false);
    }
    let done = target.delete(scope, key).ok_or(Error::Thrown)?;
    bool_value(scope, done)
}

fn get<'s, B: Backing>(scope: &mut Scope<'s, '_>, args: v8::FunctionCallbackArguments<'s>) -> Fallible<Option<Local<'s, Value>>> {
    let (target, holder) = target_of(scope, &args, true)?;
    let key = args.get(1);
    if let Some(index) = array_index(scope, key) {
        if B::length(scope, holder)? <= index {
            return Ok(Some(v8::undefined(scope).into()));
        }
        return B::item(scope, holder, index).map(Some);
    }
    if is_length(scope, key) {
        let n = B::length(scope, holder)?;
        return Ok(Some(v8::Integer::new_from_unsigned(scope, n).into()));
    }
    target.get(scope, key).map(Some).ok_or(Error::Thrown)
}

/// Дескриптор свойства данных (Blink `CreatePropertyDescriptorObject`).
fn data_desc<'s>(scope: &mut Scope<'s, '_>, value: Local<'s, Value>, enumerable: bool, configurable: bool) -> Fallible<Local<'s, Value>> {
    let o = v8::Object::new(scope);
    let t: Local<Value> = v8::Boolean::new(scope, true).into();
    let e: Local<Value> = v8::Boolean::new(scope, enumerable).into();
    let c: Local<Value> = v8::Boolean::new(scope, configurable).into();
    for (name, v) in [("value", value), ("writable", t), ("enumerable", e), ("configurable", c)] {
        let k = crate::conv::name(scope, name);
        o.create_data_property(scope, k.into(), v).ok_or(Error::Thrown)?;
    }
    Ok(o.into())
}

fn get_own_property_descriptor<'s, B: Backing>(
    scope: &mut Scope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    let (target, holder) = target_of(scope, &args, true)?;
    let key = args.get(1);
    if let Some(index) = array_index(scope, key) {
        if B::length(scope, holder)? <= index {
            return Ok(Some(v8::undefined(scope).into()));
        }
        let v = B::item(scope, holder, index)?;
        return data_desc(scope, v, true, true).map(Some);
    }
    if is_length(scope, key) {
        let n = B::length(scope, holder)?;
        let v = v8::Integer::new_from_unsigned(scope, n).into();
        return data_desc(scope, v, false, false).map(Some);
    }
    let name: Local<v8::Name> = key.try_into().map_err(|_| invalid())?;
    target.get_own_property_descriptor(scope, name).map(Some).ok_or(Error::Thrown)
}

fn has<'s, B: Backing>(scope: &mut Scope<'s, '_>, args: v8::FunctionCallbackArguments<'s>) -> Fallible<Option<Local<'s, Value>>> {
    let (target, holder) = target_of(scope, &args, true)?;
    let key = args.get(1);
    if let Some(index) = array_index(scope, key) {
        let n = B::length(scope, holder)?;
        return bool_value(scope, index < n);
    }
    if is_length(scope, key) {
        return bool_value(scope, true);
    }
    let found = target.has(scope, key).ok_or(Error::Thrown)?;
    bool_value(scope, found)
}

fn own_keys<'s, B: Backing>(scope: &mut Scope<'s, '_>, args: v8::FunctionCallbackArguments<'s>) -> Fallible<Option<Local<'s, Value>>> {
    let (target, holder) = target_of(scope, &args, false)?;
    let n = B::length(scope, holder)?;
    let mut keys: Vec<Local<Value>> = Vec::new();
    for i in 0..n {
        let s = v8::String::new(scope, &i.to_string()).ok_or(Error::Thrown)?;
        keys.push(s.into());
    }
    let own = glue::own_keys(scope, target)
        .ok_or(Error::Thrown)?;
    for i in 0..own.length() {
        keys.push(own.get_index(scope, i).ok_or(Error::Thrown)?);
    }
    Ok(Some(v8::Array::new_with_elements(scope, &keys).into()))
}

fn prevent_extensions<'s>(scope: &mut Scope<'s, '_>, _args: v8::FunctionCallbackArguments<'s>) -> Fallible<Option<Local<'s, Value>>> {
    bool_value(scope, false)
}

fn set<'s, B: Backing>(scope: &mut Scope<'s, '_>, args: v8::FunctionCallbackArguments<'s>) -> Fallible<Option<Local<'s, Value>>> {
    let (target, holder) = target_of(scope, &args, true)?;
    let key = args.get(1);
    let value = args.get(2);
    if let Some(index) = array_index(scope, key) {
        let done = set_indexed::<B>(scope, holder, index, value)?;
        return bool_value(scope, done);
    }
    if is_length(scope, key) {
        let done = set_length_value::<B>(scope, holder, value)?;
        return bool_value(scope, done);
    }
    let done = target.set(scope, key, value).ok_or(Error::Thrown)?;
    bool_value(scope, done)
}
