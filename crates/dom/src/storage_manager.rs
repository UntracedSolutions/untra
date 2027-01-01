// Copyright 2013 The Chromium Authors (Blink `modules/quota`; BSD-3-Clause, см. LICENSE
// Chromium). Перенос на Rust — Untra (ADR 010 п. 5).
//! `StorageManager` (`navigator.storage`), `DeprecatedStorageQuota`
//! (`navigator.webkitTemporaryStorage`, `webkitPersistentStorage`) и `DOMError`
//! (Blink `modules/quota/storage_manager.cc`, `deprecated_storage_quota.cc`, `dom_error.cc`).
//!
//! Ответ Blink приходит из браузерного процесса (`QuotaManagerHost`, `PermissionService`),
//! поэтому промисы и колбэки исполняются отдельной задачей цикла, а не в вызове.
//! Числа — только из профиля (`storage.quota_bytes`, `storage.usage_bytes`): диск хоста не
//! читается, шума нет. Квота Chrome 157 — `usage + статическая часть`
//! (`kStaticStorageQuota`, ADR 131): статическая часть профиля — `quota_bytes - usage_bytes`.
//! Занятое хранилищами страницы прибавляется к `usage` через [`live_usage`]; IndexedDB
//! брокера пока отдать объём не умеет (в `untra_web::idb` нет подсчёта байт), поэтому там 0.

use crate::permission_overrides::Permission;
use crate::{Dom, Window};
use std::sync::Arc;
use untra_bindings::{
    DOMErrorMethods, DeprecatedStorageQuotaMethods, PermissionState, StorageEstimate, StorageManagerMethods, StorageUsageDetails,
};
use untra_js::event_loop::{self, TaskSource, post_task};
use untra_js::{
    Error, Fallible, Gc, JsFunction, JsPromise, JsValue, Member, Root, Scope, Trace, TracedPromise, TracedRef, Wrappable,
    WrapperSlot,
};
use untra_profile::Profile;

const UNIQUE_ORIGIN: &str = "The operation is not supported in this context.";
const NOT_SUPPORTED: &str = "The implementation did not support the requested type of object or operation.";
const ABORT: &str = "The user aborted a request.";

/// Занятое хранилищами страницы, байты (Blink `UsageBreakdown`).
#[derive(Default, Clone, Copy)]
struct Breakdown {
    indexed_db: u64,
    caches: u64,
    service_workers: u64,
    file_system: u64,
}

/// Точка расширения: занятое хранилищами, которые умеют отдать объём. Cache API, Service
/// Worker и файловой системы нет; брокер IndexedDB объём не считает (`localStorage` в `usage`
/// не входит и в Chrome).
fn live_usage() -> Breakdown {
    Breakdown::default()
}

/// Ответ `QuotaManagerHost::QueryStorageUsageAndQuota`: (usage, quota, разбивка).
fn query(profile: &Profile) -> (u64, u64, Breakdown) {
    let b = live_usage();
    let s = &profile.storage;
    let usage = s.usage_bytes.saturating_add(b.indexed_db).saturating_add(b.caches).saturating_add(b.service_workers).saturating_add(b.file_system);
    // Статическая часть квоты (Chrome 157: 10 ГиБ) не зависит от занятого.
    let quota = usage.saturating_add(s.quota_bytes.saturating_sub(s.usage_bytes));
    (usage.min(i64::MAX as u64), quota.min(i64::MAX as u64), b)
}

/// Blink `StorageManager::PermissionRequestComplete`: разрешено ли `persistent-storage`.
fn persistent<'s>(cx: &mut Scope<'s, '_>, owner: &Owner) -> Fallible<bool> {
    let window = owner.window.get(cx);
    let durable = Permission { key: "persistent-storage", kind: "durableStorage" };
    Ok(crate::permission_overrides::state(cx, Some(&owner.profile), window, durable)?.state() == PermissionState::Granted)
}

/// Владелец объектов: окно или (у воркера) признак непрозрачного происхождения.
#[derive(Trace)]
struct Owner {
    #[no_trace]
    profile: Arc<Profile>,
    window: Member<Window>,
    #[no_trace]
    worker_opaque: bool,
}

impl Owner {
    /// `window` ставится после размещения в куче (`set_window`): `Member` вне объекта недопустим.
    fn new(profile: Arc<Profile>, worker_opaque: bool) -> Owner {
        Owner { profile, window: Member::empty(), worker_opaque }
    }

    fn set_window<'s>(&self, cx: &mut Scope<'s, '_>, window: Option<Gc<'s, Window>>) {
        if let Some(w) = window {
            self.window.set(cx, Some(w));
        }
    }

    /// `SecurityOrigin::IsOpaque()` глобального объекта.
    fn opaque<'s>(&self, cx: &mut Scope<'s, '_>) -> bool {
        match self.window.get(cx) {
            Some(w) => w.origin_text(cx) == "null",
            None => self.worker_opaque,
        }
    }
}

// ---------------------------------------------------------------- StorageManager

/// Объект `navigator.storage`.
#[derive(Trace)]
pub struct StorageManager {
    wrapper: WrapperSlot,
    owner: Owner,
}

impl StorageManager {
    pub(crate) fn new<'s>(
        cx: &mut Scope<'s, '_>,
        profile: Arc<Profile>,
        window: Option<Gc<'s, Window>>,
        worker_opaque: bool,
    ) -> Gc<'s, StorageManager> {
        let m = Gc::new(cx, StorageManager { wrapper: WrapperSlot::new(), owner: Owner::new(profile, worker_opaque) });
        m.owner.set_window(cx, window);
        m
    }
}

impl Wrappable for StorageManager {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "StorageManager"
    }
}

/// Промис до задачи, которая его исполнит.
#[derive(Trace)]
struct Pending {
    promise: TracedPromise,
    manager: Member<StorageManager>,
}

#[derive(Clone, Copy)]
enum Kind {
    Estimate,
    /// Значение ответа `PermissionService` (проверено при вызове: профиль без состояния — ошибка).
    Persist(bool),
}

impl StorageManager {
    /// Общая часть операций: непрозрачное происхождение — `TypeError` вызова (отклонённый
    /// промис), иначе промис исполняет задача (ответ браузерного процесса).
    fn start<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, persist: bool) -> Fallible<JsPromise<'s>> {
        if this.owner.opaque(cx) {
            return Err(Error::Type(UNIQUE_ORIGIN.into()));
        }
        let kind = if persist { Kind::Persist(persistent(cx, &this.owner)?) } else { Kind::Estimate };
        let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
        let pending = Gc::new(cx, Pending { promise: TracedPromise::empty(), manager: Member::empty() });
        pending.promise.set(cx, Some(promise));
        pending.manager.set(cx, Some(this));
        let pending = Root::new(pending);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let p = pending.get(cx);
            let manager = p.manager.get(cx).expect("менеджер");
            let promise = p.promise.get(cx).expect("промис");
            match kind {
                Kind::Estimate => {
                    let (usage, quota, b) = query(&manager.owner.profile);
                    let nonzero = |v: u64| (v != 0).then_some(v);
                    let details = StorageUsageDetails {
                        indexed_db: nonzero(b.indexed_db),
                        caches: nonzero(b.caches),
                        service_worker_registrations: nonzero(b.service_workers),
                        file_system: nonzero(b.file_system),
                    };
                    let estimate = StorageEstimate { usage: Some(usage), quota: Some(quota), usage_details: Some(details) };
                    let v = estimate.to_object(cx);
                    promise.resolve(cx, v.into())
                }
                Kind::Persist(b) => {
                    let v = JsValue::boolean(cx, b);
                    promise.resolve(cx, v)
                }
            }
        });
        Ok(promise)
    }
}

impl StorageManagerMethods<Dom> for StorageManager {
    fn persisted<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        Self::start(this, cx, true)
    }
    /// Chrome без подсказки отказывает свежему сайту: состояние разрешения не меняется,
    /// ответ — то же значение, что у `persisted()`.
    fn persist<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        Self::start(this, cx, true)
    }
    fn estimate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        Self::start(this, cx, false)
    }
}

// ---------------------------------------------------------------- DeprecatedStorageQuota

/// Объект `navigator.webkitTemporaryStorage` (он же `webkitPersistentStorage`).
#[derive(Trace)]
pub struct DeprecatedStorageQuota {
    wrapper: WrapperSlot,
    owner: Owner,
}

impl DeprecatedStorageQuota {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, profile: Arc<Profile>, window: Option<Gc<'s, Window>>) -> Gc<'s, DeprecatedStorageQuota> {
        let q = Gc::new(cx, DeprecatedStorageQuota { wrapper: WrapperSlot::new(), owner: Owner::new(profile, false) });
        q.owner.set_window(cx, window);
        q
    }
}

impl Wrappable for DeprecatedStorageQuota {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "DeprecatedStorageQuota"
    }
}

/// Колбэки вызова до задачи, которая их позовёт.
#[derive(Trace)]
struct Callbacks {
    success: TracedRef,
    error: TracedRef,
    quota: Member<DeprecatedStorageQuota>,
}

/// Исход вызова: что делает задача.
#[derive(Clone, Copy)]
enum Outcome {
    /// `queryUsageAndQuota`: успех — `(usage, quota)`.
    Usage,
    /// `requestQuota(requested)`: успех — `min(requested, quota)`.
    Request(u64),
    /// Ошибка с именем и текстом `DOMError`.
    Fail(&'static str, &'static str),
}

/// Blink `InvokeAndReportException(nullptr, …)`: `this` — `undefined`, исключение — отчёт.
fn invoke<'s>(cx: &mut Scope<'s, '_>, f: Option<JsValue<'s>>, args: &[JsValue<'s>]) {
    let Some(f) = f.and_then(|f| f.as_function()) else { return };
    let this = JsValue::undefined(cx);
    if let Err(c) = f.call_caught(cx, this, args) {
        event_loop::report_caught(cx, c);
    }
}

impl DeprecatedStorageQuota {
    /// Кладёт колбэки и ставит задачу, исполняющую `outcome`.
    fn schedule<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        success: Option<JsFunction<'s>>,
        error: Option<JsFunction<'s>>,
        outcome: Outcome,
    ) {
        let held = Gc::new(cx, Callbacks { success: TracedRef::empty(), error: TracedRef::empty(), quota: Member::empty() });
        held.success.set(cx, success.map(Into::into));
        held.error.set(cx, error.map(Into::into));
        held.quota.set(cx, Some(this));
        let held = Root::new(held);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let h = held.get(cx);
            let owner = h.quota.get(cx).expect("объект квоты");
            let (success, error) = (h.success.get(cx), h.error.get(cx));
            match outcome {
                Outcome::Usage => {
                    let (usage, quota, _) = query(&owner.owner.profile);
                    let args = [JsValue::number(cx, usage as f64), JsValue::number(cx, quota as f64)];
                    invoke(cx, success, &args);
                }
                Outcome::Request(requested) => {
                    let (_, quota, _) = query(&owner.owner.profile);
                    let granted = requested.min(i64::MAX as u64).min(quota);
                    let args = [JsValue::number(cx, granted as f64)];
                    invoke(cx, success, &args);
                }
                Outcome::Fail(name, message) => {
                    let e = DomError::new(cx, name, message);
                    let v = untra_js::to_js(cx, e).into();
                    invoke(cx, error, &[v]);
                }
            }
            Ok(())
        });
    }
}

impl DeprecatedStorageQuotaMethods<Dom> for DeprecatedStorageQuota {
    fn query_usage_and_quota<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        usage_callback: JsFunction<'s>,
        error_callback: Option<Option<JsFunction<'s>>>,
    ) {
        let outcome = if this.owner.opaque(cx) { Outcome::Fail("NotSupportedError", NOT_SUPPORTED) } else { Outcome::Usage };
        Self::schedule(this, cx, Some(usage_callback), error_callback.flatten(), outcome);
    }

    fn request_quota<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        new_quota_in_bytes: u64,
        quota_callback: Option<Option<JsFunction<'s>>>,
        error_callback: Option<Option<JsFunction<'s>>>,
    ) {
        let (quota_callback, error_callback) = (quota_callback.flatten(), error_callback.flatten());
        if this.owner.opaque(cx) {
            // Blink: уникальное происхождение — ошибка сразу, в вызове (`callback.Run`).
            let e = DomError::new(cx, "AbortError", ABORT);
            let v = untra_js::to_js(cx, e).into();
            invoke(cx, error_callback.map(Into::into), &[v]);
            return;
        }
        Self::schedule(this, cx, quota_callback, error_callback, Outcome::Request(new_quota_in_bytes));
    }
}

// ---------------------------------------------------------------- DOMError

/// `DOMError` (Blink `modules/quota/dom_error.h`): имя и сообщение.
#[derive(Trace)]
pub struct DomError {
    wrapper: WrapperSlot,
    #[no_trace]
    name: String,
    #[no_trace]
    message: String,
}

impl DomError {
    fn new<'s>(cx: &mut Scope<'s, '_>, name: &str, message: &str) -> Gc<'s, DomError> {
        Gc::new(cx, DomError { wrapper: WrapperSlot::new(), name: name.into(), message: message.into() })
    }
}

impl Wrappable for DomError {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "DOMError"
    }
}

impl DOMErrorMethods<Dom> for DomError {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, name: String, message: Option<String>) -> Fallible<Gc<'s, Self>> {
        Ok(DomError::new(cx, &name, message.as_deref().unwrap_or("")))
    }
    fn name<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.name.clone()
    }
    fn message<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.message.clone()
    }
}
