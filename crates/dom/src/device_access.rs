//! `navigator.bluetooth` (`Bluetooth.getAvailability`): промис, который у Chrome исполняет
//! браузерный процесс (ответ приходит задачей цикла). WebGPU — в `webgpu.rs`.

use crate::Dom;
use crate::event_target::EventTargetImpl;
use untra_bindings::BluetoothMethods;
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, JsObject, JsPromise, JsValue, Root, Scope, Trace, TracedPromise};

/// Промис, который исполнит задача цикла (Chrome: ответ браузерного процесса).
#[derive(Trace)]
struct Later {
    promise: TracedPromise,
}

/// Промис с исходом `value`.
fn settle<'s>(cx: &mut Scope<'s, '_>, value: bool) -> Fallible<JsPromise<'s>> {
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let later = Gc::new(cx, Later { promise: TracedPromise::empty() });
    later.promise.set(cx, Some(promise));
    let later = Root::new(later);
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let promise = later.get(cx).promise.get(cx).expect("промис");
        let v = JsValue::boolean(cx, value);
        promise.resolve(cx, v)
    });
    Ok(promise)
}

impl BluetoothMethods<Dom> for EventTargetImpl {
    /// Web Bluetooth `getAvailability`: ответ профиля (`features.bluetooth.availability`; без
    /// `features.bluetooth` — эталон без `navigator.bluetooth` — как у хоста без радиомодуля).
    fn get_availability<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        settle(cx, this.bluetooth_availability.unwrap_or(false))
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        crate::events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        crate::events::set_event_handler(cx, &this.listeners, name, value);
    }
}
