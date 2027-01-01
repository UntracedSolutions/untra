// Copyright 2013 The Chromium Authors (Blink `v8_binding_for_modules.cc`, `idb_key.cc`,
// `idb_key_range.cc`, `idb_value_wrapping.cc`; BSD-3-Clause). Перенос на Rust — Untra (ADR 010 п. 5).
//! Клей значений JS для IndexedDB: [`KeyValue`] над V8 (алгоритмы ключей — в
//! `untra_web::idb::key_path`), ключ в значение JS (Blink `IDBKey::ToV8`), диапазон из значения
//! (Blink `IDBKeyRange::FromScriptValue`), клон значения для хранения (Blink `IDBValueWrapper`) и
//! значение записи из байт (Blink `DeserializeIDBValue` с `InjectV8KeyIntoV8Value`).

use std::cell::RefCell;

use untra_js::{BufferKind, Fallible, JsBuffer, JsObject, JsValue, Scope, Serialized, ValueKind};
use untra_web::idb::{IdbKey, KeyError, KeyRange, KeyValue, NOT_VALID_KEY, Shape, Value, inject_key, value_to_key};

use super::IdbKeyRange;

/// Значение JS для алгоритмов ключей: область — общая ячейка (трейт без области).
pub(crate) struct Kv<'r, 'c, 's, 'i> {
    cx: &'r RefCell<&'c mut Scope<'s, 'i>>,
    pub v: JsValue<'s>,
}

impl Clone for Kv<'_, '_, '_, '_> {
    fn clone(&self) -> Self {
        Kv { cx: self.cx, v: self.v }
    }
}

/// `f` над значением `v` как [`KeyValue`].
pub(crate) fn with_kv<'s, 'i, R>(cx: &mut Scope<'s, 'i>, v: JsValue<'s>, f: impl for<'r, 'c> FnOnce(&Kv<'r, 'c, 's, 'i>) -> R) -> R {
    let cell = RefCell::new(cx);
    f(&Kv { cx: &cell, v })
}

fn shape_of<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>) -> Shape {
    match v.kind(cx) {
        ValueKind::Number => Shape::Number(v.to_number(cx).unwrap_or(f64::NAN)),
        ValueKind::String => Shape::String(v.to_string_utf16(cx).unwrap_or_default()),
        ValueKind::Function => Shape::Other { object: true },
        ValueKind::Object => {
            let Some(o) = v.as_object() else { return Shape::Other { object: false } };
            if let Some(t) = o.date_value() {
                return Shape::Date(t);
            }
            if let Some(b) = v.as_buffer() {
                let view = b.kind() != BufferKind::ArrayBuffer;
                let detached = b.is_detached(cx);
                return Shape::Buffer { bytes: (!detached).then(|| b.to_vec(cx)), view };
            }
            if let Some(n) = o.array_length() {
                return Shape::Array(n);
            }
            if let Some(b) = v.downcast::<untra_web::Blob>(cx) {
                let size = b.byte_len() as f64;
                let type_: Vec<u16> = b.content_type().encode_utf16().collect();
                return match b.file_info() {
                    Some((name, modified)) => {
                        Shape::File { size, type_, name: name.encode_utf16().collect(), last_modified: modified as f64 }
                    }
                    None => Shape::Blob { size, type_ },
                };
            }
            Shape::Object
        }
        _ => Shape::Other { object: false },
    }
}

impl<'s> KeyValue for Kv<'_, '_, 's, '_> {
    type Error = JsValue<'s>;

    fn shape(&self) -> Shape {
        let mut cx = self.cx.borrow_mut();
        shape_of(&mut cx, self.v)
    }

    fn has_own(&self, name: &str) -> Result<bool, JsValue<'s>> {
        let mut cx = self.cx.borrow_mut();
        match self.v.as_object() {
            Some(o) => o.has_own_property(&mut cx, name),
            None => Ok(false),
        }
    }

    fn get(&self, name: &str) -> Result<Self, JsValue<'s>> {
        let mut cx = self.cx.borrow_mut();
        let v = match self.v.as_object() {
            Some(o) => o.get(&mut cx, name)?,
            None => JsValue::undefined(&mut cx),
        };
        Ok(Kv { cx: self.cx, v })
    }

    fn same(&self, other: &Self) -> bool {
        self.v == other.v
    }

    fn create_object_property(&self, name: &str) -> Result<Option<Self>, JsValue<'s>> {
        let mut cx = self.cx.borrow_mut();
        let Some(o) = self.v.as_object() else { return Ok(None) };
        let n = JsObject::object(&mut cx);
        Ok(o.create_data_property(&mut cx, name, n.into())?.then(|| Kv { cx: self.cx, v: n.into() }))
    }

    fn create_key_property(&self, name: &str, key: &IdbKey) -> Result<bool, JsValue<'s>> {
        let mut cx = self.cx.borrow_mut();
        let Some(o) = self.v.as_object() else { return Ok(false) };
        let k = key_to_js(&mut cx, key);
        o.create_data_property(&mut cx, name, k)
    }
}

/// Отказ алгоритма ключей: `DataError` или исключение страницы как есть.
pub(crate) fn key_error<'s>(cx: &mut Scope<'s, '_>, e: KeyError<JsValue<'s>>) -> untra_js::Error {
    match e {
        KeyError::Dom(d) => d.into(),
        KeyError::Thrown(v) => untra_js::Error::value(cx, v),
    }
}

/// Blink `IDBKey::ToV8`: число, `Date`, строка, `ArrayBuffer`, массив.
pub(crate) fn key_to_js<'s>(cx: &mut Scope<'s, '_>, key: &IdbKey) -> JsValue<'s> {
    match key {
        IdbKey::Number(n) => JsValue::number(cx, *n),
        IdbKey::Date(t) => match JsObject::date(cx, *t) {
            Some(d) => d.into(),
            None => JsValue::undefined(cx),
        },
        IdbKey::String(s) => JsValue::string_utf16(cx, s),
        IdbKey::Binary(b) => match JsBuffer::new(cx, BufferKind::ArrayBuffer, b.clone()) {
            Some(b) => b.into(),
            None => JsValue::undefined(cx),
        },
        IdbKey::Array(items) => {
            let items: Vec<JsValue<'s>> = items.iter().map(|k| key_to_js(cx, k)).collect();
            JsObject::array(cx, &items).into()
        }
    }
}

/// §7.1 «Convert a value to a key» с отказом `DataError` (`kNotValidKeyErrorMessage`).
pub(crate) fn valid_key<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>) -> Fallible<IdbKey> {
    match with_kv(cx, v, |kv| value_to_key(kv)) {
        Ok(Some(k)) => Ok(k),
        Ok(None) => Err(super::err("DataError", NOT_VALID_KEY)),
        Err(e) => Err(key_error(cx, e)),
    }
}

/// Blink `CreateIDBKeyFromValue`: ключ или `None` (невалидный ключ — проверка у вызывающего).
pub(crate) fn any_key<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>) -> Fallible<Option<IdbKey>> {
    with_kv(cx, v, |kv| value_to_key(kv)).map_err(|e| key_error(cx, e))
}

/// Blink `IDBKeyRange::FromScriptValue`: `undefined`/`null` — `None`, `IDBKeyRange` — он сам,
/// иначе ключ (`only`).
pub(crate) fn range_from_value<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>) -> Fallible<Option<KeyRange>> {
    if v.is_undefined() || v.is_null() {
        return Ok(None);
    }
    if let Some(r) = v.downcast::<IdbKeyRange>(cx) {
        return Ok(Some(r.range.clone()));
    }
    Ok(Some(KeyRange::only(valid_key(cx, v)?)))
}

/// Клон значения для хранения (Blink `IDBValueWrapper`): байты и копия значения для путей ключей.
pub(crate) fn clone_for_storage<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>) -> Fallible<(Vec<u8>, JsValue<'s>)> {
    let s = Serialized::serialize(cx, v, true)?;
    let bytes = s.to_bytes().map(<[u8]>::to_vec).unwrap_or_default();
    let clone = s.deserialize(cx);
    Ok((bytes, clone))
}

/// Значение записи (Blink `DeserializeIDBValue`): клон из байт и ключ, вставленный по пути
/// хранилища с генератором.
pub(crate) fn value_to_js<'s>(cx: &mut Scope<'s, '_>, v: &Value) -> JsValue<'s> {
    let js = Serialized::from_bytes(v.bytes.clone()).deserialize(cx);
    if let Some(path) = &v.inject {
        let _ = with_kv(cx, js, |kv| inject_key(kv, path, &v.primary_key));
    }
    js
}
