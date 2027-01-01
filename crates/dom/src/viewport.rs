//! `VisualViewport` (CSSOM View §7): визуальная область просмотра окна. Масштаба
//! (pinch-zoom) нет — смещения 0, `scale` 1; прокрутка окна в `pageLeft`/`pageTop` не учтена
//! (долг SPEC); размеры — окно просмотра окна
//! (`Window::viewport_size`: у верхнего уровня — профиль с переопределением DevTools, ADR 059,
//! у кадра — размер его вида; полосы прокрутки классического вида не вычитаются, долг
//! SPEC). Один объект на окно.

use crate::events::{self, Listeners, Target};
use crate::Dom;
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EventTargetMethods,
    VisualViewportMethods,
};
use untra_js::{Fallible, Gc, JsObject, Member, MemberVec, Scope, Trace, Wrappable, WrapperSlot};

#[derive(Trace)]
pub struct VisualViewport {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    /// Окно: размеры — `innerWidth`/`innerHeight`; нет профиля — заглушки.
    window: Member<crate::Window>,
}

impl VisualViewport {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, crate::Window>) -> Gc<'s, VisualViewport> {
        let v = Gc::new(
            cx,
            VisualViewport {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                window: Member::empty(),
            },
        );
        v.window.set(cx, Some(window));
        v
    }
}

impl VisualViewport {
    /// `(innerWidth, innerHeight)` окна сейчас.
    fn size<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<(u32, u32)> {
        let w = self.window.get(cx)?;
        crate::Window::viewport_size(w, cx)
    }
}

impl Wrappable for VisualViewport {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "VisualViewport"
    }
}

impl EventTargetMethods<Dom> for VisualViewport {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Viewport(this), type_, listener, options);
    }
    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Viewport(this), &type_, listener, options);
    }
    fn dispatch_event<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        event: Gc<'s, crate::Event>,
    ) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Viewport(this), event)
    }
}

impl VisualViewportMethods<Dom> for VisualViewport {
    /// Масштаба нет: визуальная область совпадает с макетной — смещение 0.
    fn offset_left<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        0.0
    }
    fn offset_top<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        0.0
    }
    /// Прокрутка окна (`scrollX`) не учтена (долг SPEC) — всегда 0.
    fn page_left<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        0.0
    }
    fn page_top<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        0.0
    }
    fn width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<f64> {
        this.size(cx).map(|(w, _)| f64::from(w))
    }
    fn height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<f64> {
        this.size(cx).map(|(_, h)| f64::from(h))
    }
    fn scale<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        1.0
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: &'static str,
        value: Option<JsObject<'s>>,
    ) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}
