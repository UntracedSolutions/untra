// Copyright 2023 The Chromium Authors (Blink `modules/storage_access/document_storage_access.cc`;
// BSD-3-Clause, см. LICENSE Chromium). Перенос на Rust — Untra (ADR 010 п. 5).
//! Storage Access API документа: `hasStorageAccess`, `hasUnpartitionedCookieAccess`,
//! `requestStorageAccess`.
//!
//! Сторонние cookie в Untra разрешены всегда (как у Chrome по умолчанию), поэтому доступ кадра
//! есть сразу (`hasStorageAccess` — `navigator.cookieEnabled`), а запрос кадра без замены
//! `storage-access` выдаётся без жеста и без окна (снято с CfT 157 headless). Замена
//! автоматизации решает сама: `granted` — выдано, иное — отказ с расходом активации.
//! Перегрузка `requestStorageAccess(types)` и `StorageAccessHandle` не реализованы: аргумент не
//! читается, вызов идёт как без него.

use crate::Window;
use crate::node::{self, Node};
use crate::permission_overrides::{self, Answer, Permission};
use crate::submission;
use untra_bindings::PermissionState;
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, JsPromise, JsValue, Member, Root, Scope, Trace, TracedPromise};

const DENIED: &str = "requestStorageAccess not allowed";

/// Окно документа в кадре (Blink `GetFrame()`): у документа без окна и снятого кадра его нет.
fn frame<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, method: &str) -> Fallible<Gc<'s, Window>> {
    match node::window_of(cx, doc) {
        Some(w) => Ok(w),
        None => Err(Error::Dom {
            name: "InvalidStateError",
            message: format!("{method}: Cannot be used unless the document is fully active."),
        }),
    }
}

fn cookies_enabled(w: Gc<'_, Window>) -> bool {
    w.profile().is_some_and(|p| p.navigator.cookie_enabled)
}

pub(crate) fn has<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Fallible<bool> {
    let w = frame(cx, doc, "hasStorageAccess")?;
    let top = submission::top(cx, w);
    Ok(w.origin_text(cx) != "null" && w.secure_context(cx) && top.origin_text(cx) != "null" && cookies_enabled(w))
}

#[derive(Trace)]
struct Pending {
    promise: TracedPromise,
    /// Окно документа: активация расходуется у его дерева, а не у вызвавшего.
    window: Member<Window>,
}

fn refusal(message: &str) -> Error {
    crate::top_navigation::console_error(crate::ConsoleSource::Security, format!("requestStorageAccess: {message}"));
    Error::Dom { name: "NotAllowedError", message: DENIED.into() }
}

/// Blink `RequestStorageAccessImpl`. Отказы до запроса права и ответ верхнему документу — сразу,
/// ответ на запрос права — задачей.
pub(crate) fn request<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Fallible<JsPromise<'s>> {
    let w = frame(cx, doc, "requestStorageAccess")?;
    if !w.secure_context(cx) {
        return Err(refusal("May not be used in an insecure context."));
    }
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    if w.parent_window(cx).is_none() {
        let v = JsValue::undefined(cx);
        promise.resolve(cx, v).map_err(|e| Error::value(cx, e))?;
        return Ok(promise);
    }
    if w.opaque(cx).is_some() {
        return Err(refusal("Cannot be used by opaque origins."));
    }
    if crate::frames::sandbox_of(cx, w).storage_access {
        return Err(refusal(
            "Refused to execute request. The document is sandboxed, and the 'allow-storage-access-by-user-activation' keyword is not set.",
        ));
    }
    let profile = w.profile().cloned();
    let permission = Permission { key: "storage-access", kind: "storageAccess" };
    let granted = match permission_overrides::state(cx, profile.as_deref(), Some(w), permission)? {
        Answer::Override(s) => s == PermissionState::Granted,
        // Cookie и так доступны — Chrome выдаёт, хотя `permissions.query` кадра отвечает `prompt`.
        Answer::Profile(_) => cookies_enabled(w),
    };
    let pending = Gc::new(cx, Pending { promise: TracedPromise::empty(), window: Member::empty() });
    pending.promise.set(cx, Some(promise));
    pending.window.set(cx, Some(w));
    let pending = Root::new(pending);
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let pending = pending.get(cx);
        let w = pending.window.get(cx).expect("окно");
        // Кадр сняли до ответа: контекст resolver уничтожен, Blink не решает промис и не
        // расходует активацию (`ScriptPromiseResolverBase::PrepareToResolveOrReject`).
        if w.is_closed(cx) {
            return Ok(());
        }
        let promise = pending.promise.get(cx).expect("промис");
        if granted {
            let v = JsValue::undefined(cx);
            return promise.resolve(cx, v);
        }
        crate::user_activation::consume(cx, w);
        let v = refusal("Permission denied.").into_value(cx).unwrap_or_else(|| JsValue::undefined(cx));
        promise.reject(cx, v)
    });
    Ok(promise)
}

macro_rules! storage_access_methods {
    () => {
        fn has_storage_access<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<bool> {
            crate::storage_access::has(cx, this)
        }
        fn has_unpartitioned_cookie_access<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<bool> {
            crate::storage_access::has(cx, this)
        }
        fn request_storage_access<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<untra_js::JsPromise<'s>> {
            crate::storage_access::request(cx, this)
        }
    };
}
pub(crate) use storage_access_methods;
