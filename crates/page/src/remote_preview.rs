//! Превью и свойства удалённых объектов (V8 inspector `ValueMirror`: `buildObjectPreview`,
//! `buildPropertyPreview`, `buildEntryPreview`, `getProperties`, `getInternalProperties`;
//! `InjectedScript::getProperties`, `wrapTable`). Правила сверены с `value-mirror.cc` и
//! `injected-script.cc` (REVISION 30710815); несверенное — в SPEC. Код страницы исполняется только
//! там, где его исполняет и V8: встроенные геттеры (без скрипта) на цепочке прототипов, проверка
//! `instanceof Request`/`Response` для `body`.

use crate::frames::Frames;
use crate::remote::{NO_OBJECT, describe, lookup, wrap};
use crate::worlds::ContextId;
use crate::{Page, Remote, RemoteError, RemoteId, Thrown};
use std::collections::HashSet;
use untra_js_core::glue;
use untra_js_core::v8::{self, Local};

/// Превью объекта (CDP `Runtime.ObjectPreview`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectPreview {
    /// `type` CDP: `object`, `function`, примитивный тип у превью записи коллекции.
    pub kind: &'static str,
    pub subtype: Option<&'static str>,
    pub description: Option<String>,
    /// Свойств или записей больше, чем вошло.
    pub overflow: bool,
    pub properties: Vec<PropertyPreview>,
    /// Записи `Map`/`Set`/`WeakMap`/`WeakSet` и их итераторов (`None` — не коллекция).
    pub entries: Option<Vec<EntryPreview>>,
}

/// Свойство в превью (CDP `Runtime.PropertyPreview`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropertyPreview {
    pub name: String,
    /// `type` CDP; `accessor` — геттер без значения.
    pub kind: &'static str,
    /// Краткое значение (`None` у `accessor`).
    pub value: Option<String>,
    /// Превью значения-объекта (только у превью для `console.table`).
    pub value_preview: Option<Box<ObjectPreview>>,
    pub subtype: Option<&'static str>,
}

/// Запись коллекции в превью (CDP `Runtime.EntryPreview`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryPreview {
    /// Ключ (у `Map`, `WeakMap`, `entries()` итератора).
    pub key: Option<ObjectPreview>,
    pub value: ObjectPreview,
}

/// Свойство объекта (CDP `Runtime.PropertyDescriptor`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropertyDescriptor {
    /// Имя; у символа — `Symbol(описание)`.
    pub name: String,
    pub value: Option<Remote>,
    /// Есть вместе с `value`.
    pub writable: Option<bool>,
    pub get: Option<Remote>,
    pub set: Option<Remote>,
    pub configurable: bool,
    pub enumerable: bool,
    /// Чтение дескриптора бросило — `value` — брошенное.
    pub was_thrown: bool,
    pub is_own: bool,
    /// Символ-ключ.
    pub symbol: Option<Remote>,
}

/// Внутреннее свойство (CDP `Runtime.InternalPropertyDescriptor`): `[[Prototype]]`,
/// `[[PromiseState]]` и др.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InternalProperty {
    pub name: String,
    pub value: Remote,
}

/// Что вернуть (параметры CDP `Runtime.getProperties`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PropertyQuery {
    /// `ownProperties`: только свои, без цепочки прототипов.
    pub own: bool,
    /// `accessorPropertiesOnly`: только аксессоры, без внутренних свойств.
    pub accessor_only: bool,
    /// `nonIndexedPropertiesOnly`: без индексов.
    pub non_indexed: bool,
    /// `generatePreview`: превью у значений-объектов.
    pub preview: bool,
}

/// Ответ CDP `Runtime.getProperties`. `privateProperties` (`debug::GetPrivateMembers`) крейту
/// `v8` не выведены — их нет (SPEC, долги).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Properties {
    pub result: Vec<PropertyDescriptor>,
    pub internal: Vec<InternalProperty>,
    /// Перечисление свойств бросило (`exceptionDetails`); тогда `result` пуст.
    pub exception: Option<Thrown>,
}

/// Пределы превью (V8 `nameLimit`/`indexLimit`): у превью для таблицы — один общий счётчик.
struct Limits {
    names: u32,
    indices: u32,
    shared: bool,
}

impl Limits {
    /// Обычное превью: 5 имён, 100 индексов.
    const fn object() -> Self {
        Limits { names: 5, indices: 100, shared: false }
    }

    /// Превью для `console.table`: 1000 на всё.
    const fn table() -> Self {
        Limits { names: 1000, indices: 1000, shared: true }
    }

    fn take(&mut self, index: bool) -> bool {
        let n = if index && !self.shared { &mut self.indices } else { &mut self.names };
        if *n == 0 {
            return false;
        }
        *n -= 1;
        true
    }
}

/// Свойство при обходе (V8 `PropertyMirror`).
struct Prop<'s> {
    name: String,
    symbol: Option<Local<'s, v8::Value>>,
    index: bool,
    own: bool,
    writable: bool,
    configurable: bool,
    enumerable: bool,
    value: Option<Local<'s, v8::Value>>,
    get: Option<Local<'s, v8::Value>>,
    set: Option<Local<'s, v8::Value>>,
    accessor: bool,
    exception: Option<Local<'s, v8::Value>>,
}

const MAX_LENGTH: usize = 100;

/// V8 `abbreviateString`: длиннее 100 единиц UTF-16 — с многоточием в середине (`middle`) или в
/// конце.
fn abbreviate(s: &str, middle: bool) -> String {
    let u: Vec<u16> = s.encode_utf16().collect();
    if u.len() <= MAX_LENGTH {
        return s.to_owned();
    }
    let mut out: Vec<u16> = Vec::with_capacity(MAX_LENGTH);
    if middle {
        out.extend_from_slice(&u[..MAX_LENGTH / 2]);
        out.push(0x2026);
        out.extend_from_slice(&u[u.len() - MAX_LENGTH / 2 + 1..]);
    } else {
        out.extend_from_slice(&u[..MAX_LENGTH - 1]);
        out.push(0x2026);
    }
    String::from_utf16_lossy(&out)
}

/// Описание примитива (V8 `descriptionForPrimitiveType`, `descriptionForNumber`,
/// `descriptionForBigInt`, `descriptionForSymbol`) и его `type`/подтип.
fn primitive<'s>(scope: &mut v8::PinScope<'s, '_>, v: Local<'s, v8::Value>) -> Option<(&'static str, Option<&'static str>, String)> {
    if v.is_undefined() {
        return Some(("undefined", None, "undefined".into()));
    }
    if v.is_null() {
        return Some(("object", Some("null"), "null".into()));
    }
    if v.is_boolean() {
        return Some(("boolean", None, v.boolean_value(scope).to_string()));
    }
    if v.is_string() {
        return Some(("string", None, v.to_rust_string_lossy(scope)));
    }
    if v.is_number() {
        let n = v.number_value(scope).unwrap_or(f64::NAN);
        let d = if n == 0.0 && n.is_sign_negative() { "-0".into() } else { v.to_rust_string_lossy(scope) };
        return Some(("number", None, d));
    }
    if v.is_big_int() {
        return Some(("bigint", None, format!("{}n", v.to_rust_string_lossy(scope))));
    }
    if v.is_symbol() {
        return Some(("symbol", None, describe(scope, v).description.unwrap_or_default()));
    }
    None
}

/// V8 `buildPropertyPreview`: примитив — описание (строка — сокращённая в середине), функция —
/// пустая строка, объект — описание, сокращённое в конце (у `regexp` — в середине). `table` —
/// превью значения-объекта (`generatePreviewForTable`).
fn property_preview<'s>(scope: &mut v8::PinScope<'s, '_>, name: String, v: Local<'s, v8::Value>, table: bool) -> PropertyPreview {
    if let Some((kind, subtype, d)) = primitive(scope, v) {
        let value = if kind == "string" { abbreviate(&d, true) } else { d };
        return PropertyPreview { name, kind, value: Some(value), value_preview: None, subtype };
    }
    let d = describe(scope, v);
    if d.kind == "function" {
        return PropertyPreview { name, kind: "function", value: Some(String::new()), value_preview: None, subtype: None };
    }
    let value = abbreviate(d.description.as_deref().unwrap_or_default(), d.subtype == Some("regexp"));
    let value_preview = if table { object_preview(scope, v, &mut Limits::table(), false, false).map(Box::new) } else { None };
    PropertyPreview { name, kind: d.kind, value: Some(value), value_preview, subtype: d.subtype }
}

/// V8 `buildEntryPreview`: примитив и функция — превью без свойств, объект — превью записи с теми же
/// счётчиками `limits`, что у владельца (V8 передаёт `nameLimit`/`indexLimit` дальше).
fn entry_preview<'s>(scope: &mut v8::PinScope<'s, '_>, v: Local<'s, v8::Value>, limits: &mut Limits) -> Option<ObjectPreview> {
    let bare = |kind, subtype, description| ObjectPreview { kind, subtype, description, overflow: false, properties: Vec::new(), entries: None };
    if let Some((kind, subtype, d)) = primitive(scope, v) {
        return Some(bare(kind, subtype, Some(d)));
    }
    let d = describe(scope, v);
    if d.kind == "function" {
        return Some(bare("function", None, d.description));
    }
    object_preview(scope, v, limits, true, false)
}

/// V8 `ObjectMirror::buildObjectPreviewInternal`: у прокси — свойства цели; внутренние свойства
/// (без `[[Prototype]]`), затем свои свойства и вычисленные встроенные геттеры цепочки в пределах
/// `limits`, затем записи коллекции (до 5; у превью записи — только `overflow`). Функция и символ —
/// без превью.
fn object_preview<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    v: Local<'s, v8::Value>,
    limits: &mut Limits,
    for_entry: bool,
    table: bool,
) -> Option<ObjectPreview> {
    let d = describe(scope, v);
    if d.kind != "object" {
        return None;
    }
    let mut overflow = false;
    let mut properties = Vec::new();
    let mut entries = None;
    let mut target = v;
    while let Ok(o) = Local::<v8::Object>::try_from(target)
        && let Some(t) = glue::proxy_target(scope, o)
    {
        target = t;
    }
    if let Ok(o) = Local::<v8::Object>::try_from(target)
        && !o.is_proxy()
    {
        // `getInternalPropertiesForPreview`: только список разрешённых по виду объекта. `[[PrimitiveValue]]`,
        // `[[GeneratorState]]`, `[[WeakRefTarget]]`, `[[ModuleStatus]]` берутся из `v8::debug::GetInternalProperties`,
        // которого `untra-js-core` не выводит (SPEC, долг), — у Promise есть оба.
        let allowlist: &[&str] = if o.is_promise() { &["[[PromiseState]]", "[[PromiseResult]]"] } else { &[] };
        for (name, value) in internal_properties(scope, o) {
            if !allowlist.contains(&name) {
                continue;
            }
            if !limits.take(false) {
                overflow = true;
                break;
            }
            properties.push(property_preview(scope, name.into(), value, false));
        }
        let array_like = o.is_array() || (o.is_arguments_object() && d.subtype == Some("array"));
        // Блок-лист `getPropertiesForPreview`: `length` у массивоподобных, `constructor` всегда, `[[…Array]]` у буферов.
        let mut blocklist: Vec<&str> = vec!["constructor"];
        if array_like || o.is_string_object() || d.subtype == Some("array") {
            blocklist.push("length");
        }
        if o.is_array_buffer() || o.is_shared_array_buffer() {
            blocklist.extend(["[[Int8Array]]", "[[Uint8Array]]", "[[Int16Array]]", "[[Int32Array]]"]);
        }
        let mut skip = if o.is_string_object() { string_object_length(scope, o).map(|n| n + 1) } else { None };
        let mut found = Vec::new();
        let _ = walk(scope, o, false, false, false, &mut |p: Prop<'s>| {
            if p.exception.is_some() || (p.value.is_none() && !p.get.is_some_and(|g| g.is_function())) {
                return true;
            }
            let synthetic = p.accessor && p.value.is_some();
            if !p.own && !synthetic {
                return true;
            }
            if blocklist.contains(&p.name.as_str()) {
                return true;
            }
            if p.index
                && let Some(n) = skip.as_mut()
            {
                *n -= 1;
                if *n > 0 {
                    return true;
                }
            }
            if !limits.take(p.index) {
                overflow = true;
                return false;
            }
            found.push(p);
            true
        });
        for p in found {
            properties.push(match p.value {
                Some(value) => property_preview(scope, p.name, value, table),
                None => PropertyPreview { name: p.name, kind: "accessor", value: None, value_preview: None, subtype: None },
            });
        }
        if let (Some(list), key_value) = o.preview_entries(scope) {
            let mut out = Vec::new();
            let step = if key_value { 2 } else { 1 };
            let mut i = 0;
            while i < list.length() {
                let key = if key_value { list.get_index(scope, i) } else { None };
                let Some(value) = list.get_index(scope, i + step - 1) else {
                    i += step;
                    continue;
                };
                if out.len() == 5 {
                    overflow = true;
                    break;
                }
                out.push((key, value));
                i += step;
            }
            if for_entry {
                overflow = true;
            } else {
                let mut previews = Vec::new();
                for (key, value) in out {
                    let Some(value) = entry_preview(scope, value, limits) else { continue };
                    let key = match key {
                        Some(k) => match entry_preview(scope, k, limits) {
                            Some(k) => Some(k),
                            None => continue,
                        },
                        None => None,
                    };
                    previews.push(EntryPreview { key, value });
                }
                entries = Some(previews);
            }
        }
    }
    Some(ObjectPreview { kind: d.kind, subtype: d.subtype, description: d.description, overflow, properties, entries })
}

/// Длина строки обёртки `String` — собственное `length` (не геттер).
fn string_object_length<'s>(scope: &mut v8::PinScope<'s, '_>, o: Local<'s, v8::Object>) -> Option<u32> {
    let k = v8::String::new(scope, "length")?;
    let d = Local::<v8::Object>::try_from(o.get_own_property_descriptor(scope, k.into())?).ok()?;
    let v = own(scope, d, "value")?;
    v.uint32_value(scope)
}

/// Собственное поле дескриптора `d` (`FromPropertyDescriptor` — простой объект; отсутствующее
/// поле не ищется по прототипу).
fn own<'s>(scope: &mut v8::PinScope<'s, '_>, d: Local<'s, v8::Object>, key: &str) -> Option<Local<'s, v8::Value>> {
    let k = v8::String::new(scope, key)?;
    if d.has_own_property(scope, k.into()) != Some(true) {
        return None;
    }
    d.get(scope, k.into())
}

/// V8 `doesAttributeHaveObservableSideEffectOnGet`: `body` у `Request`/`Response` контекста.
fn side_effect_on_get<'s>(scope: &mut v8::PinScope<'s, '_>, o: Local<'s, v8::Object>, name: &str) -> bool {
    if name != "body" {
        return false;
    }
    let global = scope.get_current_context().global(scope);
    for class in ["Request", "Response"] {
        v8::tc_scope!(let tc, scope);
        let Some(k) = v8::String::new(tc, class) else { continue };
        if let Some(c) = global.get_real_named_property(tc, k.into())
            && let Ok(c) = Local::<v8::Object>::try_from(c)
            && o.instance_of(tc, c) == Some(true)
        {
            return true;
        }
    }
    false
}

/// Исключение перечисления: значение и место первого кадра (строка и столбец с 0; без кадра — 0, 0).
struct Raised<'s> {
    value: Local<'s, v8::Value>,
    line: u32,
    column: u32,
}

/// V8 `ValueMirror::getProperties`: свойства `o` и (без `own_only`) его цепочки прототипов до
/// прокси или `null` — без повторов имён, в порядке ключей каждого объекта; встроенный геттер
/// (без скрипта, кроме `__proto__` и `body` у `Request`/`Response`) вычисляется с приёмником `o`.
/// `add` → `false` — стоп. `Err` — перечисление ключей бросило.
fn walk<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    o: Local<'s, v8::Object>,
    own_only: bool,
    accessor_only: bool,
    non_indexed: bool,
    add: &mut dyn FnMut(Prop<'s>) -> bool,
) -> Result<(), Raised<'s>> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut symbols: Vec<Local<'s, v8::Value>> = Vec::new();
    let mut cur = o;
    let mut is_own = true;
    loop {
        if cur.is_proxy() {
            return Ok(());
        }
        // Порядок V8 `KeyAccumulator`: индексы, строки, затем символы.
        let keys = {
            v8::tc_scope!(let tc, scope);
            let names = glue::own_property_names(tc, cur);
            let syms = names.and_then(|_| glue::own_property_symbols(tc, cur));
            match names.zip(syms) {
                Some(k) => k,
                None => {
                    // Место — из сообщения V8: строка там с 1, в CDP с 0.
                    let (line, column) = tc.message().map_or((0, 0), |m| {
                        let line = m.get_line_number(tc).unwrap_or(1).saturating_sub(1);
                        (u32::try_from(line).unwrap_or(u32::MAX), u32::try_from(m.get_start_column()).unwrap_or(u32::MAX))
                    });
                    let value = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                    return Err(Raised { value, line, column });
                }
            }
        };
        let mut all: Vec<Local<'s, v8::Value>> = Vec::new();
        for list in [keys.0, keys.1] {
            for i in 0..list.length() {
                all.extend(list.get_index(scope, i));
            }
        }
        for key in all {
            let index = !key.is_symbol() && is_array_index(&key.to_rust_string_lossy(scope));
            if non_indexed && index {
                continue;
            }
            let (name, symbol) = if key.is_symbol() {
                if symbols.iter().any(|s| s.strict_equals(key)) {
                    continue;
                }
                symbols.push(key);
                (describe(scope, key).description.unwrap_or_default(), Some(key))
            } else {
                let n = key.to_rust_string_lossy(scope);
                if !seen.insert(n.clone()) {
                    continue;
                }
                (n, None)
            };
            let Some(prop) = descriptor(scope, o, cur, key, name, symbol, index, is_own) else { continue };
            if accessor_only && !prop.accessor {
                continue;
            }
            if !add(prop) {
                return Ok(());
            }
        }
        if own_only {
            return Ok(());
        }
        match cur.get_prototype(scope).map(Local::<v8::Object>::try_from) {
            Some(Ok(p)) => cur = p,
            _ => return Ok(()),
        }
        is_own = false;
    }
}

/// Индекс массива (ECMAScript «array index»): каноническая десятичная запись числа меньше 2³² − 1.
fn is_array_index(n: &str) -> bool {
    n.parse::<u32>().is_ok_and(|i| i != u32::MAX && i.to_string() == n)
}

/// Дескриптор свойства `key` объекта цепочки `holder` (приёмник геттера — `o`). `None` — свойства
/// уже нет.
#[allow(clippy::too_many_arguments)]
fn descriptor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    o: Local<'s, v8::Object>,
    holder: Local<'s, v8::Object>,
    key: Local<'s, v8::Value>,
    name: String,
    symbol: Option<Local<'s, v8::Value>>,
    index: bool,
    own_prop: bool,
) -> Option<Prop<'s>> {
    let mut p = Prop {
        name,
        symbol,
        index,
        own: own_prop,
        writable: false,
        configurable: false,
        enumerable: false,
        value: None,
        get: None,
        set: None,
        accessor: false,
        exception: None,
    };
    let name_key: Local<'s, v8::Name> = match Local::<v8::Name>::try_from(key) {
        Ok(n) => n,
        Err(_) => key.to_string(scope)?.into(),
    };
    let d = {
        v8::tc_scope!(let tc, scope);
        match holder.get_own_property_descriptor(tc, name_key) {
            Some(d) => Ok(d),
            None => Err(tc.exception()),
        }
    };
    let d = match d {
        Ok(d) => d,
        Err(e) => {
            p.exception = Some(e.unwrap_or_else(|| v8::undefined(scope).into()));
            return Some(p);
        }
    };
    let d = Local::<v8::Object>::try_from(d).ok()?;
    let flag = |scope: &mut v8::PinScope<'s, '_>, k: &str| own(scope, d, k).is_some_and(|v| v.boolean_value(scope));
    p.writable = flag(scope, "writable");
    p.enumerable = flag(scope, "enumerable");
    p.configurable = flag(scope, "configurable");
    p.value = own(scope, d, "value");
    p.get = own(scope, d, "get");
    p.set = own(scope, d, "set");
    p.accessor = p.get.is_some() || p.set.is_some();
    if let Some(g) = p.get
        && let Ok(f) = Local::<v8::Function>::try_from(g)
        && f.script_id() == 0
        && p.name != "__proto__"
        && !side_effect_on_get(scope, o, &p.name)
    {
        let got = {
            v8::tc_scope!(let tc, scope);
            o.get(tc, name_key.into())
        };
        if let Some(v) = got {
            match Local::<v8::Promise>::try_from(v) {
                Ok(pr) if pr.state() == v8::PromiseState::Rejected => pr.mark_as_handled(),
                _ => {
                    p.value = Some(v);
                    p.get = None;
                    p.set = None;
                }
            }
        }
    }
    Some(p)
}

/// Внутренние свойства (V8 `Runtime::GetInternalProperties`, `ValueMirror::getInternalProperties`):
/// `[[Prototype]]` (не `null`), `[[IsGenerator]]` у генераторной функции, `[[Handler]]`/`[[Target]]`/
/// `[[IsRevoked]]` у прокси, `[[PromiseState]]`/`[[PromiseResult]]` у промиса. Прочие (`[[PrimitiveValue]]`
/// обёртки — `NumberObject::ValueOf` и др. не выведены `untra-js-core`, а `valueOf` страницы исполнять нельзя;
/// `[[FunctionLocation]]`, `[[Scopes]]`, `[[Entries]]`, `[[BoundThis]]`…) — долг.
fn internal_properties<'s>(scope: &mut v8::PinScope<'s, '_>, o: Local<'s, v8::Object>) -> Vec<(&'static str, Local<'s, v8::Value>)> {
    let mut out = Vec::new();
    // `[[Handler]]` — долг: `v8::Proxy::GetHandler` крейтом `untra-js-core` не выведен (SPEC). Отозванный прокси —
    // цель `null` (`JSProxy::Revoke` обнуляет цель и обработчик).
    if let Some(t) = glue::proxy_target(scope, o) {
        out.push(("[[Target]]", t));
        out.push(("[[IsRevoked]]", v8::Boolean::new(scope, t.is_null()).into()));
        return out;
    }
    if let Some(proto) = o.get_prototype(scope)
        && !proto.is_null()
    {
        out.push(("[[Prototype]]", proto));
    }
    if o.is_generator_function() {
        out.push(("[[IsGenerator]]", v8::Boolean::new(scope, true).into()));
    }
    if let Ok(p) = Local::<v8::Promise>::try_from(o) {
        let (state, result) = match p.state() {
            v8::PromiseState::Pending => ("pending", v8::undefined(scope).into()),
            v8::PromiseState::Fulfilled => ("fulfilled", p.result(scope)),
            v8::PromiseState::Rejected => ("rejected", p.result(scope)),
        };
        let Some(s) = v8::String::new(scope, state) else { return out };
        out.push(("[[PromiseState]]", s.into()));
        out.push(("[[PromiseResult]]", result));
    }
    out
}

/// Дескриптор с превью объекта (V8 `wrapObject` в режиме `kPreview`): у объектов (не функций и не
/// символов) — [`ObjectPreview`] с пределами 5 имён и 100 индексов.
pub(crate) fn wrap_preview<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frames: &Frames,
    ctx: ContextId,
    group: Option<&str>,
    v: Local<'s, v8::Value>,
) -> Result<Remote, String> {
    let mut r = wrap(scope, frames, ctx, group, v, false)?;
    if let Remote::Object(o) = &mut r {
        let p = {
            v8::tc_scope!(let tc, scope);
            object_preview(tc, v, &mut Limits::object(), false, false)
        };
        glue::microtask_checkpoint(scope);
        o.preview = p.map(Box::new);
    }
    Ok(r)
}

/// Аргумент `console.table` (V8 `InjectedScript::wrapTable`): дескриптор группы `console` с превью
/// для таблицы (предел 1000, у значений-объектов — свои превью); `columns` — оставить в превью строк
/// только эти свойства, в порядке `columns`.
pub(crate) fn wrap_table<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frames: &Frames,
    ctx: ContextId,
    table: Local<'s, v8::Value>,
    columns: Option<Local<'s, v8::Value>>,
) -> Result<Remote, String> {
    let mut selectors: Vec<String> = Vec::new();
    if let Some(c) = columns {
        if let Ok(a) = Local::<v8::Array>::try_from(c) {
            for i in 0..a.length() {
                if let Some(v) = a.get_index(scope, i)
                    && v.is_string()
                {
                    let name = v.to_rust_string_lossy(scope);
                    if !selectors.contains(&name) {
                        selectors.push(name);
                    }
                }
            }
        } else if c.is_string() {
            selectors.push(c.to_rust_string_lossy(scope));
        }
    }
    let mut r = wrap(scope, frames, ctx, Some("console"), table, false)?;
    let preview = {
        v8::tc_scope!(let tc, scope);
        object_preview(tc, table, &mut Limits::table(), false, true)
    };
    glue::microtask_checkpoint(scope);
    let Some(mut preview) = preview else { return Err("table".into()) };
    if !selectors.is_empty() {
        for row in &mut preview.properties {
            if let Some(cols) = row.value_preview.as_mut() {
                let mut kept = Vec::new();
                for s in &selectors {
                    if let Some(p) = cols.properties.iter().find(|p| &p.name == s) {
                        kept.push(p.clone());
                    }
                }
                cols.properties = kept;
            }
        }
    }
    if let Remote::Object(o) = &mut r {
        o.preview = Some(Box::new(preview));
    }
    Ok(r)
}

impl Page {
    /// CDP `Runtime.getProperties` дескриптора `handle` (V8 `V8RuntimeAgentImpl::getProperties`):
    /// свойства по [`walk`] — значения, геттеры, сеттеры и символы дескрипторами в группе объекта
    /// (с превью при `query.preview`); внутренние свойства — без `accessor_only`. Не объект —
    /// `Value with given id is not an object`; нет дескриптора — `Could not find object with given
    /// id`. Перечисление под сторожем.
    pub fn get_properties(&mut self, handle: RemoteId, query: PropertyQuery) -> Result<Properties, RemoteError> {
        let fail = RemoteError::Failed;
        let ctx = self.remote_context(handle).ok_or_else(|| fail(NO_OBJECT.into()))?;
        let group = self.frames.state().remotes.group_of(handle);
        let frames = self.frames.clone();
        let timeout = self.script_timeout;
        let r = self.with_scope_in(Some(ctx), |scope| {
            glue::watched(scope, |scope| {
                let v = lookup(scope, &frames, ctx, handle)?;
                let Ok(o) = Local::<v8::Object>::try_from(v) else {
                    return Err("Value with given id is not an object".to_string());
                };
                let r = properties(scope, &frames, ctx, group.as_deref(), o, query);
                glue::microtask_checkpoint(scope);
                r
            })
        });
        match r.map_err(fail)? {
            (r, false) => r.map_err(fail),
            (_, true) => Err(fail(crate::interrupted("getProperties", timeout))),
        }
    }
}

fn properties<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frames: &Frames,
    ctx: ContextId,
    group: Option<&str>,
    o: Local<'s, v8::Object>,
    q: PropertyQuery,
) -> Result<Properties, String> {
    let mut found = Vec::new();
    let walked = walk(scope, o, q.own, q.accessor_only, q.non_indexed, &mut |p| {
        found.push(p);
        true
    });
    if let Err(e) = walked {
        let exception = wrap(scope, frames, ctx, group, e.value, false)?;
        return Ok(Properties {
            result: Vec::new(),
            internal: Vec::new(),
            exception: Some(Thrown {
                text: "Uncaught".into(),
                line: i32::try_from(e.line).unwrap_or(i32::MAX),
                column: i32::try_from(e.column).unwrap_or(i32::MAX),
                script_id: None,
                stack: Vec::new(),
                exception,
                result: None,
            }),
        });
    }
    let value = |scope: &mut v8::PinScope<'s, '_>, v: Local<'s, v8::Value>| {
        if q.preview { wrap_preview(scope, frames, ctx, group, v) } else { wrap(scope, frames, ctx, group, v, false) }
    };
    let mut result = Vec::with_capacity(found.len());
    for p in found {
        let mut d = PropertyDescriptor {
            name: p.name,
            value: None,
            writable: None,
            get: None,
            set: None,
            configurable: p.configurable,
            enumerable: p.enumerable,
            was_thrown: false,
            is_own: p.own,
            symbol: None,
        };
        if let Some(v) = p.value {
            d.value = Some(value(scope, v)?);
            d.writable = Some(p.writable);
        }
        if let Some(g) = p.get {
            d.get = Some(value(scope, g)?);
        }
        if let Some(s) = p.set {
            d.set = Some(value(scope, s)?);
        }
        if let Some(s) = p.symbol {
            d.symbol = Some(value(scope, s)?);
        }
        if let Some(e) = p.exception {
            d.value = Some(value(scope, e)?);
            d.was_thrown = true;
        }
        result.push(d);
    }
    let mut internal = Vec::new();
    if !q.accessor_only {
        for (name, v) in internal_properties(scope, o) {
            internal.push(InternalProperty { name: name.into(), value: wrap(scope, frames, ctx, group, v, false)? });
        }
    }
    Ok(Properties { result, internal, exception: None })
}
