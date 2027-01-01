// Copyright 2012 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file of Chromium.
//
// Перенесено из Chromium 157.0.8103.78: chrome/renderer/loadtimes_extension_bindings.cc
//   (`LoadtimesExtensionWrapper`), chrome/renderer/extensions/api/app_hooks_delegate.cc
//   (`AppHooksDelegate`), chrome/common/extensions/api/app.json (`chrome.app`),
//   extensions/renderer/bindings/api_signature.cc (`ParseArgumentsToV8` — текст ошибки).

//! `window.chrome` контекста окна: `loadTimes` и `csi` (расширение V8 `LoadTimes`: функции
//! без имени, допускающие `new`) и `chrome.app` (привязки расширений: встроенные функции с
//! именем). Значения — из записи навигации окна (`untra_dom::chrome_load_times`,
//! `untra_dom::chrome_csi`); приложений нет: `getDetails` — `null`, `getIsInstalled` —
//! `false`, `runningState` — `cannot_run`, `installState` — `not_installed`.

use untra_dom::Window;
use untra_js::event_loop::{self, TaskSource};
use untra_js::{Args, Error, Fallible, Gc, JsFunction, JsObject, JsValue, Scope, ValueKind};
use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::v8;

/// Ставит `chrome` на глобальный объект `global` текущего контекста (свойство данных,
/// записываемое, перечислимое, настраиваемое): до интерфейсов WebIDL, после встроенных
/// объектов V8, как расширение V8 Chrome.
pub(crate) fn install<'s>(scope: &mut v8::PinScope<'s, '_>, global: v8::Local<'s, v8::Object>) {
    let load_times = glue::function(scope, load_times, 0).expect("chrome.loadTimes");
    let csi = glue::function(scope, csi, 0).expect("chrome.csi");
    let cx = glue::cx(scope);
    let built = (|| -> Fallible<v8::Local<'s, v8::Object>> {
        let chrome = JsObject::object(cx);
        put(cx, chrome, "loadTimes", glue::js_function(load_times).into())?;
        put(cx, chrome, "csi", glue::js_function(csi).into())?;
        let app = app(cx)?;
        put(cx, chrome, "app", app.into())?;
        Ok(glue::object_local(chrome))
    })();
    let chrome = built.expect("window.chrome");
    // Как у эталона Chrome 157 (`./x surface`: `chrome` — wec): записываемое, перечислимое, настраиваемое.
    let key = v8::String::new(scope, "chrome").expect("ключ chrome");
    let done = global.define_own_property(scope, key.into(), chrome.into(), v8::PropertyAttribute::NONE);
    assert_eq!(done, Some(true), "window.chrome");
}

fn put<'s>(cx: &mut Scope<'s, '_>, o: JsObject<'s>, key: &str, v: JsValue<'s>) -> Fallible<()> {
    match o.create_data_property(cx, key, v) {
        Ok(_) => Ok(()),
        Err(e) => Err(Error::value(cx, e)),
    }
}

fn window<'s>(cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Window>> {
    untra_js::current_global(cx).and_then(|g| g.downcast::<Window>())
}

/// `chrome.loadTimes()`: окна текущего контекста нет — `null` (`SetNull`).
fn load_times<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _: v8::FunctionCallbackArguments<'s>,
) -> Fallible<Option<v8::Local<'s, v8::Value>>> {
    let cx = glue::cx(scope);
    let Some(w) = window(cx) else { return Ok(Some(v8::null(scope).into())) };
    let t = untra_dom::chrome_load_times(cx, &w);
    let o = JsObject::object(cx);
    let numbers = [
        ("requestTime", t.request_time),
        ("startLoadTime", t.start_load_time),
        ("commitLoadTime", t.commit_load_time),
        ("finishDocumentLoadTime", t.finish_document_load_time),
        ("finishLoadTime", t.finish_load_time),
        ("firstPaintTime", t.first_paint_time),
        ("firstPaintAfterLoadTime", t.first_paint_after_load_time),
    ];
    for (k, v) in numbers {
        let v = JsValue::number(cx, v);
        put(cx, o, k, v)?;
    }
    let v = JsValue::string(cx, t.navigation_type);
    put(cx, o, "navigationType", v)?;
    let v = JsValue::boolean(cx, t.was_fetched_via_spdy);
    put(cx, o, "wasFetchedViaSpdy", v)?;
    let v = JsValue::boolean(cx, t.was_npn_negotiated);
    put(cx, o, "wasNpnNegotiated", v)?;
    let v = JsValue::string(cx, &t.npn_negotiated_protocol);
    put(cx, o, "npnNegotiatedProtocol", v)?;
    let v = JsValue::boolean(cx, t.was_alternate_protocol_available);
    put(cx, o, "wasAlternateProtocolAvailable", v)?;
    let v = JsValue::string(cx, &t.connection_info);
    put(cx, o, "connectionInfo", v)?;
    Ok(Some(glue::object_local(o).into()))
}

/// `chrome.csi()`: окна текущего контекста нет — `null` (`SetNull`).
fn csi<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _: v8::FunctionCallbackArguments<'s>,
) -> Fallible<Option<v8::Local<'s, v8::Value>>> {
    let cx = glue::cx(scope);
    let Some(w) = window(cx) else { return Ok(Some(v8::null(scope).into())) };
    let c = untra_dom::chrome_csi(cx, &w);
    let o = JsObject::object(cx);
    for (k, v) in [("startE", c.start_e), ("onloadT", c.onload_t), ("pageT", c.page_t), ("tran", f64::from(c.tran))] {
        let v = JsValue::number(cx, v);
        put(cx, o, k, v)?;
    }
    Ok(Some(glue::object_local(o).into()))
}

/// `chrome.app`: свойства в порядке `app.json` после `isInstalled` привязок.
fn app<'s>(cx: &mut Scope<'s, '_>) -> Fallible<JsObject<'s>> {
    let o = JsObject::object(cx);
    let f = JsValue::boolean(cx, false);
    put(cx, o, "isInstalled", f)?;
    let methods = [
        ("getDetails", JsFunction::native(cx, get_details, "getDetails", 0)),
        ("getIsInstalled", JsFunction::native(cx, get_is_installed, "getIsInstalled", 0)),
        ("installState", JsFunction::native(cx, install_state, "installState", 0)),
        ("runningState", JsFunction::native(cx, running_state, "runningState", 0)),
    ];
    for (name, f) in methods {
        put(cx, o, name, f.ok_or(Error::Thrown)?.into())?;
    }
    let enums: [(&str, [(&str, &str); 3]); 2] = [
        ("InstallState", [("DISABLED", "disabled"), ("INSTALLED", "installed"), ("NOT_INSTALLED", "not_installed")]),
        ("RunningState", [("CANNOT_RUN", "cannot_run"), ("READY_TO_RUN", "ready_to_run"), ("RUNNING", "running")]),
    ];
    for (name, values) in enums {
        let e = JsObject::object(cx);
        for (k, v) in values {
            let v = JsValue::string(cx, v);
            put(cx, e, k, v)?;
        }
        put(cx, o, name, e.into())?;
    }
    Ok(o)
}

/// Аргументы не подошли к сигнатуре (`api_errors::InvocationError`:
/// «Error in invocation of app.m(сигнатура): причина»).
fn invocation(method: &str, signature: &str, reason: &str) -> Error {
    Error::Type(format!("Error in invocation of app.{method}({signature}): {reason}"))
}

/// `api_errors::TooManyArguments`.
const TOO_MANY: &str = "Too many arguments.";

/// Имя типа значения в тексте ошибки (`ArgumentSpec::GetV8ArgumentType`).
fn v8_type<'s>(cx: &mut Scope<'s, '_>, a: JsValue<'s>) -> &'static str {
    match a.kind(cx) {
        ValueKind::Undefined => "undefined",
        ValueKind::Null => "null",
        ValueKind::Boolean => "boolean",
        ValueKind::Number if a.to_string_lossy(cx).parse::<i32>().is_ok() => "integer",
        ValueKind::Number => "number",
        ValueKind::String => "string",
        _ => "object",
    }
}

fn no_args(args: &Args<'_>, method: &str) -> Fallible<()> {
    if args.is_empty() { Ok(()) } else { Err(invocation(method, "", TOO_MANY)) }
}

fn get_details<'s>(cx: &mut Scope<'s, '_>, args: &Args<'s>) -> Fallible<JsValue<'s>> {
    no_args(args, "getDetails")?;
    Ok(JsValue::null(cx))
}

fn get_is_installed<'s>(cx: &mut Scope<'s, '_>, args: &Args<'s>) -> Fallible<JsValue<'s>> {
    no_args(args, "getIsInstalled")?;
    Ok(JsValue::boolean(cx, false))
}

fn running_state<'s>(cx: &mut Scope<'s, '_>, args: &Args<'s>) -> Fallible<JsValue<'s>> {
    no_args(args, "runningState")?;
    Ok(JsValue::string(cx, "cannot_run"))
}

/// `installState(optional function callback)`: ответ браузера приходит задачей — колбэк
/// получает `not_installed`.
fn install_state<'s>(cx: &mut Scope<'s, '_>, args: &Args<'s>) -> Fallible<JsValue<'s>> {
    let sig = "optional function callback";
    if args.len() > 1 {
        return Err(invocation("installState", sig, TOO_MANY));
    }
    let a = args.get(0);
    if !a.is_undefined() && !a.is_null() {
        let f = a.as_function().ok_or_else(|| {
            let reason = format!("Error at parameter 'callback': Invalid type: expected function, found {}.", v8_type(cx, a));
            invocation("installState", sig, &reason)
        })?;
        let callback = GlobalRef::new(glue::pin(cx), glue::function_local(f));
        event_loop::post_task(cx, TaskSource::Networking, move |cx| {
            let f = glue::js_function(callback.get(glue::pin(cx)));
            let this = JsValue::undefined(cx);
            let state = JsValue::string(cx, "not_installed");
            f.call(cx, this, &[state]).map(drop)
        });
    }
    Ok(JsValue::undefined(cx))
}
