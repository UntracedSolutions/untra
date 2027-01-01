// Copyright 2013 The Chromium Authors (Blink `idb_key_range.cc`, `idb_record.cc`; BSD-3-Clause).
// Перенос на Rust — Untra (ADR 010 п. 5).
//! `IDBKeyRange` (границы — ключи `untra_web::idb::KeyRange`) и `IDBRecord` (`getAllRecords`).

use untra_bindings::{IDBKeyRangeMethods, IDBRecordMethods};
use untra_js::{Fallible, Gc, GcCell, JsValue, Scope, Trace, Wrappable, WrapperSlot};
use untra_web::idb::{IdbKey, KeyRange, Value};

use super::value::{key_to_js, valid_key, value_to_js};
use crate::Dom;

#[derive(Trace)]
pub struct IdbKeyRange {
    wrapper: WrapperSlot,
    #[no_trace]
    pub(crate) range: KeyRange,
}

impl Wrappable for IdbKeyRange {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "IDBKeyRange"
    }
}

impl IdbKeyRange {
    fn new<'s>(cx: &mut Scope<'s, '_>, range: KeyRange) -> Gc<'s, Self> {
        Gc::new(cx, IdbKeyRange { wrapper: WrapperSlot::new(), range })
    }
}

fn bound_js<'s>(cx: &mut Scope<'s, '_>, k: Option<&IdbKey>) -> JsValue<'s> {
    match k {
        Some(k) => key_to_js(cx, k),
        None => JsValue::undefined(cx),
    }
}

impl IDBKeyRangeMethods<Dom> for IdbKeyRange {
    fn lower<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        bound_js(cx, this.range.lower.as_ref())
    }

    fn upper<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        bound_js(cx, this.range.upper.as_ref())
    }

    fn lower_open<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.range.lower_open
    }

    fn upper_open<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.range.upper_open
    }

    fn only<'s>(cx: &mut Scope<'s, '_>, value: JsValue<'s>) -> Fallible<Gc<'s, Self>> {
        let k = valid_key(cx, value)?;
        Ok(Self::new(cx, KeyRange::only(k)))
    }

    fn lower_bound<'s>(cx: &mut Scope<'s, '_>, bound: JsValue<'s>, open: bool) -> Fallible<Gc<'s, Self>> {
        let k = valid_key(cx, bound)?;
        Ok(Self::new(cx, KeyRange::lower_bound(k, open)))
    }

    fn upper_bound<'s>(cx: &mut Scope<'s, '_>, bound: JsValue<'s>, open: bool) -> Fallible<Gc<'s, Self>> {
        let k = valid_key(cx, bound)?;
        Ok(Self::new(cx, KeyRange::upper_bound(k, open)))
    }

    fn bound<'s>(
        cx: &mut Scope<'s, '_>,
        lower: JsValue<'s>,
        upper: JsValue<'s>,
        lower_open: bool,
        upper_open: bool,
    ) -> Fallible<Gc<'s, Self>> {
        let lo = valid_key(cx, lower)?;
        let hi = valid_key(cx, upper)?;
        let r = KeyRange::bound(lo, hi, lower_open, upper_open).map_err(untra_js::Error::from)?;
        Ok(Self::new(cx, r))
    }

    fn includes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: JsValue<'s>) -> Fallible<bool> {
        let k = valid_key(cx, key)?;
        Ok(this.range.includes(&k))
    }
}

pub(crate) struct RecordState {
    key: IdbKey,
    primary_key: IdbKey,
    value: Value,
    key_dirty: bool,
    primary_key_dirty: bool,
    value_dirty: bool,
}

/// Запись `getAllRecords` (Blink `IDBRecord`): поля переводятся в JS при чтении.
#[derive(Trace)]
pub struct IdbRecord {
    wrapper: WrapperSlot,
    #[no_trace]
    state: GcCell<RecordState>,
}

impl Wrappable for IdbRecord {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "IDBRecord"
    }
}

impl IdbRecord {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, key: IdbKey, primary_key: IdbKey, value: Value) -> Gc<'s, Self> {
        let state = RecordState { key, primary_key, value, key_dirty: true, primary_key_dirty: true, value_dirty: true };
        Gc::new(cx, IdbRecord { wrapper: WrapperSlot::new(), state: GcCell::new(state) })
    }
}

impl IDBRecordMethods<Dom> for IdbRecord {
    fn key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        let k = this.state.with(cx, |s| {
            s.key_dirty = false;
            s.key.clone()
        });
        key_to_js(cx, &k)
    }

    fn is_key_dirty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.key_dirty)
    }

    fn primary_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        let k = this.state.with(cx, |s| {
            s.primary_key_dirty = false;
            s.primary_key.clone()
        });
        key_to_js(cx, &k)
    }

    fn is_primary_key_dirty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.primary_key_dirty)
    }

    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        let v = this.state.with(cx, |s| {
            s.value_dirty = false;
            s.value.clone()
        });
        value_to_js(cx, &v)
    }

    fn is_value_dirty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.value_dirty)
    }
}
