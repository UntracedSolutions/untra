// Copyright 2013 The Chromium Authors (Blink `modules/service_worker`; BSD-3-Clause, см. LICENSE
// Chromium). Перенос на Rust — Untra (ADR 010 п. 5).
//! `navigator.serviceWorker` (`ServiceWorkerContainer`): перенос Blink 157
//! `modules/service_worker/{navigator_service_worker,service_worker_container}.cc` и проверок
//! `content/renderer/service_worker/web_service_worker_provider_impl.cc`.
//!
//! Воркеры не запускаются, регистраций нет: `getRegistration()` — `undefined`, `getRegistrations()`
//! — пустой список, `controller` — `null`, `ready` ждёт, как в Chrome без регистрации. Отказы
//! `register()`, которые Blink проверяет до запроса в процесс браузера, — его тексты; промис
//! скрипта, прошедшего проверки, отклоняется отказом процесса браузера «воркер не запустился»
//! ([`START_FAILED`]). Загрузка скрипта (404, MIME, перенаправление) — долг, см. SPEC.

use crate::event_target::EventTargetImpl;
use crate::node::dom_err;
use crate::{Dom, Window, address, csp};
use untra_bindings::{RegistrationOptions, ServiceWorkerContainerMethods, ServiceWorkerMethods, ServiceWorkerRegistrationMethods};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, JsObject, JsPromise, JsValue, Member, Root, Scope, Trace, TracedPromise};
use untra_url::Url;

const SANDBOXED: &str = "Service worker is disabled because the context is sandboxed and lacks the 'allow-same-origin' flag.";
const DENIED: &str = "Access to service workers is denied in this document origin.";
const INVALID_STATE: &str = "The document is in an invalid state.";
const REGISTER: &str = "Failed to register a ServiceWorker: ";
/// `ServiceWorkerStatusToString(kErrorStartWorkerFailed)`: у воркера с загруженным скриптом, который
/// не запустился, своего текста нет (`ServiceWorkerRegisterJob::OnStartWorkerFinished`).
const START_FAILED: &str = "ServiceWorker cannot be started";
const GET: &str = "Failed to get a ServiceWorkerRegistration: ";
const GET_ALL: &str = "Failed to get ServiceWorkerRegistration objects: ";
/// `url::kMaxURLChars`.
const MAX_URL_CHARS: usize = 2 * 1024 * 1024;

/// Состояние окна: контейнер и его `ready` (Blink `ServiceWorkerContainer::ready_`).
#[derive(Trace)]
pub(crate) struct State {
    container: Member<EventTargetImpl>,
    ready: TracedPromise,
}

fn state<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, State> {
    let extras = Window::ensure_extras(w, cx);
    if let Some(s) = extras.service_worker.get(cx) {
        return s;
    }
    let s = Gc::new(cx, State { container: Member::empty(), ready: TracedPromise::empty() });
    extras.service_worker.set(cx, Some(s));
    s
}

/// `navigator.serviceWorker` (Blink `NavigatorServiceWorker::serviceWorker`): один контейнер на
/// окно; непрозрачному происхождению — `SecurityError`.
pub(crate) fn container<'s>(cx: &mut Scope<'s, '_>, w: Option<Gc<'s, Window>>) -> Fallible<Gc<'s, EventTargetImpl>> {
    let denied = |why: &str| dom_err("SecurityError", format!("Failed to read the 'serviceWorker' property from 'Navigator': {why}"));
    let Some(w) = w else { return Err(denied(DENIED)) };
    if w.opaque(cx).is_some() {
        let text = if crate::frames::sandbox_of(cx, w).origin { SANDBOXED } else { DENIED };
        return Err(denied(text));
    }
    let s = state(cx, w);
    if let Some(c) = s.container.get(cx) {
        return Ok(c);
    }
    let c = EventTargetImpl::new(cx, "ServiceWorkerContainer");
    s.container.set(cx, Some(c));
    Ok(c)
}

/// Окно контейнера (`GetExecutionContext()`); у снятого документа — `None`.
fn window_of<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, EventTargetImpl>) -> Option<Gc<'s, Window>> {
    let obj = untra_js::to_js(cx, this);
    let w = untra_js::creation_global(cx, obj)?.downcast::<Window>()?;
    (!w.is_closed(cx)).then_some(w)
}

/// Промис, отклонённый в вызове с текстом как есть: Blink отклоняет резолвер готовым исключением,
/// без приставки `Failed to execute …`.
fn rejected<'s>(cx: &mut Scope<'s, '_>, e: Error) -> Fallible<JsPromise<'s>> {
    let p = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let v = e.into_value(cx).ok_or(Error::Thrown)?;
    let _ = p.reject(cx, v);
    Ok(p)
}

/// Ответ процесса браузера.
pub(crate) enum Answer {
    Undefined,
    False,
    EmptyList,
    /// `DOMException`: имя и полный текст.
    Fail(&'static str, String),
    /// `TypeError` с полным текстом (`ServiceWorkerErrorType::kType`).
    TypeError(String),
}

#[derive(Trace)]
struct Pending {
    promise: TracedPromise,
}

fn reject<'s>(cx: &mut Scope<'s, '_>, p: JsPromise<'s>, e: Error) -> Result<(), JsValue<'s>> {
    let v = e.into_value(cx).unwrap_or_else(|| JsValue::undefined(cx));
    p.reject(cx, v)
}

/// Промис, который исполняет ответ браузера: запрос по mojo и ответ — два прыжка цикла, как у
/// `Clipboard`.
pub(crate) fn answer<'s>(cx: &mut Scope<'s, '_>, a: Answer) -> Fallible<JsPromise<'s>> {
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let pending = Gc::new(cx, Pending { promise: TracedPromise::empty() });
    pending.promise.set(cx, Some(promise));
    let pending = Root::new(pending);
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let p = pending.get(cx).promise.get(cx).expect("промис");
            let v = match a {
                Answer::Undefined => JsValue::undefined(cx),
                Answer::False => JsValue::boolean(cx, false),
                Answer::EmptyList => JsObject::array(cx, &[]).into(),
                Answer::Fail(name, text) => return reject(cx, p, dom_err(name, text)),
                Answer::TypeError(text) => return reject(cx, p, Error::Type(text)),
            };
            p.resolve(cx, v)
        });
        Ok(())
    });
    Ok(promise)
}

/// `SchemeRegistry::ShouldTreatURLSchemeAsAllowingServiceWorkers` по сериализации происхождения.
fn origin_allowed(origin: &str) -> bool {
    origin.starts_with("https://") || origin.starts_with("http://")
}

/// `ServiceWorkerScopeOrScriptUrlContainsDisallowedCharacter` (`service_worker_scope_match.cc`).
fn has_escaped_slash(u: &Url) -> bool {
    let path = u.path();
    ["%2f", "%2F", "%5c", "%5C"].iter().any(|e| path.contains(e))
}

/// Проверки `ServiceWorkerContainer::registerServiceWorker` до запроса регистрации, в порядке
/// Blink; `Ok` — адреса скрипта и области, `Err` — причина отказа с полным текстом.
fn check_register<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, url: &str, scope: Option<&str>) -> Result<(Url, Url), Error> {
    let type_err = |m: String| Err(Error::Type(format!("{REGISTER}{m}")));
    let security = |m: String| Err(dom_err("SecurityError", format!("{REGISTER}{m}")));
    let origin = w.origin_text(cx);
    if !origin_allowed(&origin) {
        return type_err(format!("The URL protocol of the current origin ('{origin}') is not supported."));
    }
    let base = Window::base_url(w, cx);
    let mut script = Url::join(&base, url);
    script.remove_fragment_identifier();
    if !script.protocol_is_in_http_family() {
        return type_err(format!("The URL protocol of the script ('{}') is not supported.", script.as_str()));
    }
    let script_origin = address::url_origin(&script);
    if script_origin != origin {
        return security(format!(
            "The origin of the provided scriptURL ('{script_origin}') does not match the current origin ('{origin}')."
        ));
    }
    let mut scope = match scope {
        Some(s) => Url::join(&base, s),
        None => Url::join(&script, "./"),
    };
    scope.remove_fragment_identifier();
    if !scope.protocol_is_in_http_family() {
        return type_err(format!("The URL protocol of the scope ('{}') is not supported.", scope.as_str()));
    }
    let scope_origin = address::url_origin(&scope);
    if scope_origin != origin {
        return security(format!(
            "The origin of the provided scope ('{scope_origin}') does not match the current origin ('{origin}')."
        ));
    }
    if has_escaped_slash(&scope) || has_escaped_slash(&script) {
        return type_err(format!(
            "The provided scope ('{}') or scriptURL ('{}') includes a disallowed escape character.",
            scope.as_str(),
            script.as_str()
        ));
    }
    let allowed = address::to_boundary(&script)
        .is_none_or(|u| csp::allow_request(cx, w, &csp::Check::url(csp::Directive::WorkerSrc, &u), false));
    if !allowed {
        return security(format!("The provided scriptURL ('{}') violates the Content Security Policy.", script.as_str()));
    }
    if scope.as_str().len() > MAX_URL_CHARS || script.as_str().len() > MAX_URL_CHARS {
        return security("The provided scriptURL or scope is too long.".into());
    }
    Ok((script, scope))
}

impl ServiceWorkerContainerMethods<Dom> for EventTargetImpl {
    /// Документом никто не управляет: воркеров нет.
    fn controller<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<Gc<'s, EventTargetImpl>> {
        None
    }

    /// Один промис на контейнер; без активной регистрации ждёт, как в Chrome.
    /// Долг: у снятого документа Chrome отдаёт `undefined`, клей атрибута `Promise<T>` этого не умеет.
    fn ready<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        let Some(w) = window_of(cx, this) else {
            return JsPromise::new(cx).ok_or(Error::Thrown);
        };
        if !untra_js::current_world(cx).is_main() {
            return Err(dom_err("NotSupportedError", "'ready' is only supported in pages."));
        }
        let s = state(cx, w);
        if let Some(p) = s.ready.get(cx) {
            return Ok(p);
        }
        let p = JsPromise::new(cx).ok_or(Error::Thrown)?;
        s.ready.set(cx, Some(p));
        Ok(p)
    }

    fn register<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        url: String,
        options: RegistrationOptions,
    ) -> Fallible<JsPromise<'s>> {
        if untra_js::current_context_detached(cx) {
            return Err(dom_err("InvalidStateError", INVALID_STATE));
        }
        let Some(w) = window_of(cx, this) else {
            return rejected(cx, dom_err("InvalidStateError", format!("{REGISTER}{INVALID_STATE}")));
        };
        match check_register(cx, w, &url, options.scope.as_deref()) {
            Err(e) => rejected(cx, e),
            // `ServiceWorkerConsts::kServiceWorkerRegisterErrorPrefix` и текст статуса.
            Ok((script, scope)) => answer(
                cx,
                Answer::TypeError(format!(
                    "Failed to register a ServiceWorker for scope ('{}') with script ('{}'): {START_FAILED}",
                    scope.as_str(),
                    script.as_str()
                )),
            ),
        }
    }

    fn get_registration<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, document_url: String) -> Fallible<JsPromise<'s>> {
        // Chrome 157: у снятого документа промис не исполняется.
        let Some(w) = window_of(cx, this) else {
            return JsPromise::new(cx).ok_or(Error::Thrown);
        };
        let origin = w.origin_text(cx);
        let security = |m: String| dom_err("SecurityError", format!("{GET}{m}"));
        if !origin_allowed(&origin) {
            return rejected(cx, security(format!("The URL protocol of the current origin ('{origin}') is not supported.")));
        }
        let base = Window::base_url(w, cx);
        let mut url = Url::join(&base, &document_url);
        url.remove_fragment_identifier();
        let url_origin = address::url_origin(&url);
        if url_origin != origin {
            return rejected(
                cx,
                security(format!(
                    "The origin of the provided documentURL ('{url_origin}') does not match the current origin ('{origin}')."
                )),
            );
        }
        if url.as_str().len() > MAX_URL_CHARS {
            return rejected(cx, security("The provided documentURL is too long.".into()));
        }
        answer(cx, Answer::Undefined)
    }

    fn get_registrations<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        // Chrome 157: у снятого документа промис не исполняется.
        let Some(w) = window_of(cx, this) else {
            return JsPromise::new(cx).ok_or(Error::Thrown);
        };
        let origin = w.origin_text(cx);
        if !origin_allowed(&origin) {
            let text = format!("{GET_ALL}The URL protocol of the current origin ('{origin}') is not supported.");
            return rejected(cx, dom_err("SecurityError", text));
        }
        answer(cx, Answer::EmptyList)
    }

    /// Очередь сообщений клиента пуста: слать их некому.
    fn start_messages<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) {}

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        crate::events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        crate::events::set_event_handler(cx, &this.listeners, name, value);
    }
}

/// `ServiceWorker` в срезе ради типа `controller`: экземпляров нет.
impl ServiceWorkerMethods<Dom> for EventTargetImpl {}

impl ServiceWorkerRegistrationMethods<Dom> for EventTargetImpl {}
