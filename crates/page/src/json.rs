//! Значение V8 → JSON для `Page::evaluate_json`: нативный обход значения (у
//! `untra_js_core::v8` нет `v8::json`, а `JSON` страницы подменяем: брать его
//! нельзя). Правила `JSON.stringify`: свойства-функции, `undefined` и символы
//! в объекте пропускаются, в массиве — `null`; конечные числа как есть,
//! `NaN`/`Infinity` вложенные — `null`; метод `toJSON` вызывается. Отличия:
//! обёртки `String`/`Number`/`Boolean` — как объекты, `BigInt` — отказ, предел
//! глубины ([`MAX_DEPTH`], он же ловит циклы) и размера ([`MAX_BYTES`]).

use untra_js_core::glue;
use untra_js_core::v8::{self, Local};

/// Предел глубины вложенности значения (циклы упираются в него).
pub const MAX_DEPTH: usize = 64;
/// Предел размера JSON, байт.
pub const MAX_BYTES: usize = 4 << 20;

pub(crate) fn escape(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Пишет значение; `Ok(false)` — значение в JSON не попадает (`undefined`,
/// функция, символ); `Err` — отказ с причиной.
pub fn write<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    v: Local<'s, v8::Value>,
    depth: usize,
    out: &mut String,
) -> Result<bool, String> {
    if out.len() > MAX_BYTES {
        return Err(format!("larger than {MAX_BYTES} bytes"));
    }
    if v.is_undefined() || v.is_function() || v.is_symbol() {
        return Ok(false);
    }
    if v.is_null() {
        out.push_str("null");
        return Ok(true);
    }
    if v.is_boolean() {
        out.push_str(if v.boolean_value(scope) { "true" } else { "false" });
        return Ok(true);
    }
    if v.is_big_int() {
        return Err("contains a bigint".into());
    }
    if v.is_number() {
        let n = v.number_value(scope).unwrap_or(f64::NAN);
        if n.is_finite() {
            // `Number::toString` V8 (целые без дробной части, экспонента как у JS).
            let s = v.to_rust_string_lossy(scope);
            out.push_str(&s);
        } else {
            out.push_str("null");
        }
        return Ok(true);
    }
    if v.is_string() {
        escape(&v.to_rust_string_lossy(scope), out);
        return Ok(true);
    }
    let Ok(obj) = Local::<v8::Object>::try_from(v) else {
        return Ok(false);
    };
    if depth >= MAX_DEPTH {
        return Err("too deep or circular".into());
    }
    // `toJSON`: метод значения (код страницы под сторожем входа).
    let to_json = v8::String::new(scope, "toJSON").ok_or("toJSON")?;
    let method = obj.get(scope, to_json.into()).ok_or("toJSON threw")?;
    if let Ok(f) = Local::<v8::Function>::try_from(method) {
        let key = v8::String::empty(scope);
        let r = f.call(scope, v, &[key.into()]).ok_or("toJSON threw")?;
        return write(scope, r, depth + 1, out);
    }
    if let Ok(arr) = Local::<v8::Array>::try_from(v) {
        out.push('[');
        for i in 0..arr.length() {
            if i > 0 {
                out.push(',');
            }
            let item = arr.get_index(scope, i).ok_or("property read threw")?;
            if !write(scope, item, depth + 1, out)? {
                out.push_str("null");
            }
        }
        out.push(']');
        return Ok(true);
    }
    let keys = glue::own_keys(scope, obj).ok_or("property read threw")?;
    out.push('{');
    let mut first = true;
    for i in 0..keys.length() {
        let key = keys.get_index(scope, i).ok_or("property read threw")?;
        if !glue::own_enumerable(scope, obj, key).ok_or("property read threw")? {
            continue;
        }
        let item = obj.get(scope, key).ok_or("property read threw")?;
        let mark = out.len();
        if !first {
            out.push(',');
        }
        escape(&key.to_rust_string_lossy(scope), out);
        out.push(':');
        if write(scope, item, depth + 1, out)? {
            first = false;
        } else {
            out.truncate(mark);
        }
    }
    out.push('}');
    Ok(true)
}

/// Предел глубины значения по значению (V8 `kMaxProtocolDepth`).
pub const MAX_PROTOCOL_DEPTH: usize = 1000;

/// Индекс массива (`0`…`2³²−2`) строкой: такие ключи V8 отдаёт числами и
/// `HasRealNamedProperty` к ним не применяет.
fn is_index(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| b.is_ascii_digit())
        && (s == "0" || !s.starts_with('0'))
        && s.parse::<u64>().is_ok_and(|n| n < u64::from(u32::MAX))
}

/// Значение по значению для удалённых объектов (CDP `returnByValue`, V8 inspector
/// `toProtocolValue`): `null`/`undefined` — `null`; числа, строки, логические как есть
/// (неконечные — `null`, как у кодировщика JSON протокола); массив — по индексам до `length`
/// (`undefined` — `null`); прочий объект (и функция) — собственные перечислимые строковые
/// ключи с настоящим свойством (`HasRealNamedProperty`, перехватчики — мимо), значения
/// `undefined` пропускаются; `toJSON` не вызывается. Символ и `BigInt` внутри — отказ
/// `Object couldn't be returned by value`; глубже `depth_left` — `Object reference chain is too
/// long`; брошенное геттером — `Internal error`. Сверх V8 — предел размера [`MAX_BYTES`]
/// (широкие циклы растут экспоненциально).
pub fn write_protocol<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    v: Local<'s, v8::Value>,
    depth_left: usize,
    out: &mut String,
) -> Result<(), String> {
    const INTERNAL: &str = "Internal error";
    if depth_left == 0 {
        return Err("Object reference chain is too long".into());
    }
    if out.len() > MAX_BYTES {
        return Err(format!("Object larger than {MAX_BYTES} bytes couldn't be returned by value"));
    }
    if v.is_null_or_undefined() {
        out.push_str("null");
    } else if v.is_boolean() {
        out.push_str(if v.boolean_value(scope) { "true" } else { "false" });
    } else if v.is_number() {
        let n = v.number_value(scope).unwrap_or(f64::NAN);
        if n.is_finite() {
            out.push_str(&v.to_rust_string_lossy(scope));
        } else {
            out.push_str("null");
        }
    } else if v.is_string() {
        escape(&v.to_rust_string_lossy(scope), out);
    } else if let Ok(arr) = Local::<v8::Array>::try_from(v) {
        out.push('[');
        for i in 0..arr.length() {
            if i > 0 {
                out.push(',');
            }
            let item = arr.get_index(scope, i).ok_or(INTERNAL)?;
            write_protocol(scope, item, depth_left - 1, out)?;
        }
        out.push(']');
    } else if let Ok(obj) = Local::<v8::Object>::try_from(v) {
        let keys = glue::own_keys(scope, obj).ok_or(INTERNAL)?;
        out.push('{');
        let mut first = true;
        for i in 0..keys.length() {
            let key = keys.get_index(scope, i).ok_or(INTERNAL)?;
            let Ok(name) = Local::<v8::String>::try_from(key) else { continue };
            if !glue::own_enumerable(scope, obj, key).ok_or(INTERNAL)? {
                continue;
            }
            let text = name.to_rust_string_lossy(scope);
            if !is_index(&text) && obj.has_real_named_property(scope, name.into()) != Some(true) {
                continue;
            }
            let item = obj.get(scope, key).ok_or(INTERNAL)?;
            if item.is_undefined() {
                continue;
            }
            if !first {
                out.push(',');
            }
            first = false;
            escape(&text, out);
            out.push(':');
            write_protocol(scope, item, depth_left - 1, out)?;
        }
        out.push('}');
    } else {
        return Err("Object couldn't be returned by value".into());
    }
    Ok(())
}
