// Copyright 2014 The Chromium Authors (`third_party/blink/renderer/modules/battery/
// battery_manager.cc`, `battery_status.h`; BSD-3-Clause, см. LICENSE Chromium). Перенос на Rust —
// Untra (ADR 010 п. 5).
//! `navigator.getBattery()` и `BatteryManager`: состояние — `features.battery` профиля, оно не
//! меняется, событий нет.

use crate::event_target::EventTargetImpl;
use crate::navigator_modules::NavigatorModules;
use crate::{Dom, Navigator};
use std::cell::Cell;
use untra_bindings::BatteryManagerMethods;
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{
    Error, Fallible, Gc, JsObject, JsPromise, JsValue, Member, MemberVec, Root, Scope, Trace, TracedPromise, WorldId,
    current_world, to_js, with_context_of,
};
use untra_profile::types::Battery;

/// Blink `BatteryManager::battery_property_` (`ScriptPromiseProperty`): объект один на
/// навигатор, промис — один на мир.
#[derive(Trace)]
pub(crate) struct State {
    /// Нет, пока состояние не запрошено или его нет в профиле.
    manager: Member<EventTargetImpl>,
    promises: MemberVec<WorldPromise>,
    /// Ответ пришёл: промис нового мира исполняется сразу.
    #[no_trace]
    resolved: Cell<bool>,
}

#[derive(Trace)]
struct WorldPromise {
    #[no_trace]
    world: WorldId,
    promise: TracedPromise,
}

/// `BatteryManager::getBattery`: промис принадлежит realm навигатора, а не вызывающей функции.
/// Документ навигатора снят — промис без исхода (SPEC, «Батарея»).
pub(crate) fn get_battery<'s>(
    cx: &mut Scope<'s, '_>,
    modules: &NavigatorModules,
    battery: Option<&Battery>,
    navigator: Gc<'s, Navigator>,
) -> Fallible<JsPromise<'s>> {
    let receiver = to_js(cx, navigator);
    match with_context_of(cx, receiver, |cx| start_request(cx, modules, battery)) {
        Some(p) => p,
        None => JsPromise::new(cx).ok_or(Error::Thrown),
    }
}

/// `BatteryManager::StartRequest` и `ScriptPromiseProperty::Promise` в realm навигатора.
fn start_request<'s>(cx: &mut Scope<'s, '_>, modules: &NavigatorModules, battery: Option<&Battery>) -> Fallible<JsPromise<'s>> {
    let state = match modules.battery.get(cx) {
        Some(s) => s,
        None => {
            let s = Gc::new(cx, State { manager: Member::empty(), promises: MemberVec::new(), resolved: Cell::new(false) });
            modules.battery.set(cx, Some(s));
            s
        }
    };
    let world = current_world(cx);
    for i in 0..state.promises.len(cx) {
        if let Some(p) = state.promises.get(cx, i).filter(|p| p.world == world) {
            return Ok(p.promise.get(cx).expect("промис мира"));
        }
    }
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let entry = Gc::new(cx, WorldPromise { world, promise: TracedPromise::empty() });
    entry.promise.set(cx, Some(promise));
    state.promises.push(cx, entry);
    if state.resolved.get() {
        resolve(cx, state, promise).map_err(|e| Error::value(cx, e))?;
    } else if state.manager.get(cx).is_none()
        && let Some(battery) = battery
    {
        let manager = EventTargetImpl::new_battery(cx, battery.clone());
        state.manager.set(cx, Some(manager));
        let state = Root::new(state);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let state = state.get(cx);
            state.resolved.set(true);
            for i in 0..state.promises.len(cx) {
                let promise = state.promises.get(cx, i).and_then(|p| p.promise.get(cx)).expect("промис мира");
                resolve(cx, state, promise)?;
            }
            Ok(())
        });
    }
    Ok(promise)
}

/// Исполняет промис в его realm обёрткой объекта того же мира.
fn resolve<'s>(cx: &mut Scope<'s, '_>, state: Gc<'s, State>, promise: JsPromise<'s>) -> Result<(), JsValue<'s>> {
    let manager = state.manager.get(cx).expect("BatteryManager");
    let object = JsValue::from(promise).as_object().expect("промис — объект");
    with_context_of(cx, object, |cx| {
        let v = to_js(cx, manager).into();
        promise.resolve(cx, v)
    })
    .unwrap_or(Ok(()))
}

/// `BatteryStatus::EnsureTwoSignificantDigits`.
fn two_digits(level: f64) -> f64 {
    (level * 100.0).round() / 100.0
}

impl EventTargetImpl {
    fn status(&self) -> &Battery {
        self.battery.as_ref().expect("состояние BatteryManager")
    }
}

impl BatteryManagerMethods<Dom> for EventTargetImpl {
    fn charging<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.status().charging
    }
    fn charging_time<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        this.status().charging_time.unwrap_or(f64::INFINITY)
    }
    fn discharging_time<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        this.status().discharging_time.unwrap_or(f64::INFINITY)
    }
    fn level<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        two_digits(this.status().level)
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        crate::events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        crate::events::set_event_handler(cx, &this.listeners, name, value);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn level_has_two_digits() {
        assert_eq!([0.0, 0.876, 0.29, 1.0].map(super::two_digits), [0.0, 0.88, 0.29, 1.0]);
    }
}
