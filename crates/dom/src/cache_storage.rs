// Copyright 2014 The Chromium Authors (Blink `modules/cache_storage`; BSD-3-Clause, см. LICENSE
// Chromium). Перенос на Rust — Untra (ADR 010 п. 5).
//! `caches` (`CacheStorage`): перенос Blink 157
//! `modules/cache_storage/{global_cache_storage,cache_storage}.cc`.
//!
//! Хранилища нет, поэтому оно всегда пустое: `keys()` — `[]`, `has()` и `delete()` — `false`,
//! `match()` — `undefined`. `open()` отклоняется ошибкой хранилища Blink (`kErrorStorage`) — ответ
//! Chrome, когда кэш нельзя создать; выдать `Cache`, который не хранит записанное, нельзя.

use crate::node::dom_err;
use crate::service_worker::{Answer, answer};
use crate::{Dom, Window, WorkerScope};
use untra_bindings::{CacheMethods, CacheStorageMethods, MultiCacheQueryOptions, RequestOrString};
use untra_js::{Error, Fallible, Gc, JsPromise, JsValue, Member, Scope, Trace, Wrappable, WrapperSlot};
use untra_web::{InitData, Request, RequestInput};

const SANDBOXED: &str = "Cache storage is disabled because the context is sandboxed and lacks the 'allow-same-origin' flag.";
const DATA_URL: &str = "Cache storage is disabled inside 'data:' URLs.";
const DENIED: &str = "Access to cache storage is denied.";
const DETACHED: &str = "Cache storage isn't available on detached context. No browser interface broker.";
const STORAGE_ERROR: &str = "Failed to execute 'open' on 'CacheStorage': Unexpected internal error.";

/// Объект `caches`.
#[derive(Trace)]
pub struct CacheStorage {
    wrapper: WrapperSlot,
}

impl Wrappable for CacheStorage {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "CacheStorage"
    }
}

/// `Cache`: `open` отклоняется, экземпляров нет.
#[derive(Trace)]
pub struct Cache {
    wrapper: WrapperSlot,
}

impl Wrappable for Cache {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Cache"
    }
}

impl CacheMethods<Dom> for Cache {}

/// Объект из `slot`; нет — новый.
pub(crate) fn object<'s>(cx: &mut Scope<'s, '_>, slot: &Member<CacheStorage>) -> Gc<'s, CacheStorage> {
    if let Some(c) = slot.get(cx) {
        return c;
    }
    let c = Gc::new(cx, CacheStorage { wrapper: WrapperSlot::new() });
    slot.set(cx, Some(c));
    c
}

fn security(interface: &str, why: &str) -> Error {
    dom_err("SecurityError", format!("Failed to read the 'caches' property from '{interface}': {why}"))
}

/// Отказ непрозрачному происхождению (Blink `GlobalCacheStorage::CanCreateCacheStorage`).
fn denied(interface: &str, sandboxed: bool, data_url: bool) -> Error {
    let text = if sandboxed {
        SANDBOXED
    } else if data_url {
        DATA_URL
    } else {
        DENIED
    };
    security(interface, text)
}

/// `caches` воркера: те же проверки, песочница — от создателя.
pub(crate) fn of_worker<'s>(cx: &mut Scope<'s, '_>, s: Gc<'s, WorkerScope>) -> Fallible<Gc<'s, CacheStorage>> {
    if s.origin() == "null" {
        return Err(denied("WorkerGlobalScope", s.sandboxed, s.url().protocol_is("data")));
    }
    Ok(object(cx, &s.cache_storage))
}

/// `window.caches` (Blink `GlobalCacheStorage::Caches`).
pub(crate) fn of_window<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Fallible<Gc<'s, CacheStorage>> {
    if w.opaque(cx).is_some() {
        let sandboxed = crate::frames::sandbox_of(cx, w).origin;
        return Err(denied("Window", sandboxed, w.url(cx).scheme() == "data"));
    }
    if w.is_closed(cx) && w.extras(cx).is_none_or(|e| e.cache_storage.get(cx).is_none()) {
        return Err(security("Window", DETACHED));
    }
    let extras = Window::ensure_extras(w, cx);
    Ok(object(cx, &extras.cache_storage))
}

/// Ответ хранилища; у снятого контекста промис не исполняется (Blink `OnCacheStorageAllowed`:
/// `!ContextIsValid()` — возврат).
fn reply<'s>(cx: &mut Scope<'s, '_>, a: Answer) -> Fallible<JsPromise<'s>> {
    if untra_js::current_context_detached(cx) {
        return JsPromise::new(cx).ok_or(Error::Thrown);
    }
    answer(cx, a)
}

impl CacheStorageMethods<Dom> for CacheStorage {
    fn match_<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        request: RequestOrString<'s, Dom>,
        options: MultiCacheQueryOptions,
    ) -> Fallible<JsPromise<'s>> {
        let request = match request {
            RequestOrString::Request(r) => r,
            RequestOrString::String(s) => Request::create(cx, RequestInput::Url(s), InitData::default())?,
        };
        let method = <Request as untra_bindings::RequestMethods<Dom>>::method(request, cx);
        if method != "GET" && !options.base.ignore_method {
            let p = JsPromise::new(cx).ok_or(Error::Thrown)?;
            let v = JsValue::undefined(cx);
            let _ = p.resolve(cx, v);
            return Ok(p);
        }
        reply(cx, Answer::Undefined)
    }

    fn has<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, _cache_name: String) -> Fallible<JsPromise<'s>> {
        reply(cx, Answer::False)
    }

    fn open<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, _cache_name: String) -> Fallible<JsPromise<'s>> {
        reply(cx, Answer::Fail("UnknownError", STORAGE_ERROR.into()))
    }

    fn delete<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, _cache_name: String) -> Fallible<JsPromise<'s>> {
        reply(cx, Answer::False)
    }

    fn keys<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        reply(cx, Answer::EmptyList)
    }
}
