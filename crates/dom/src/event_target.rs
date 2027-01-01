//! Самостоятельная цель событий (DOM §2.7 `EventTarget`): `new EventTarget()` и
//! цель пустого экземпляра наследника `EventTarget` без объекта реализации
//! (`window.navigation`, `navigator.connection` — уточнение ADR 018 п. 2, ADR 100).
//! Родителя в пути события нет; интерфейс обёртки — тот, для которого создана.

use crate::Dom;
use crate::events::{self, Listeners, Target};
use untra_bindings::{AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EventTargetMethods};
use untra_js::{Fallible, Gc, JsObject, Member, MemberVec, Scope, Trace, Wrappable, WrapperSlot};

/// Цель событий без иного поведения.
#[derive(Trace)]
pub struct EventTargetImpl {
    wrapper: WrapperSlot,
    /// Интерфейс обёртки: `EventTarget` или наследник без реализации.
    #[no_trace]
    iface: &'static str,
    pub(crate) listeners: Listeners,
    /// `PermissionStatus`: `name` и `state`, общие у статусов одного вида (у остальных пусто).
    pub(crate) permission: Member<crate::permission_overrides::Listener>,
    /// `Bluetooth`: ответ `getAvailability` из профиля (у остальных пусто).
    #[no_trace]
    pub(crate) bluetooth_availability: Option<bool>,
    /// `BatteryManager`: состояние из профиля (у остальных пусто).
    #[no_trace]
    pub(crate) battery: Option<Box<untra_profile::types::Battery>>,
    /// `OffscreenCanvas`: размер и контекст (у остальных пусто).
    pub(crate) offscreen: Member<crate::offscreen_canvas::State>,
}

impl EventTargetImpl {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, iface: &'static str) -> Gc<'s, EventTargetImpl> {
        Gc::new(cx, EventTargetImpl { wrapper: WrapperSlot::new(), iface, listeners: MemberVec::new(), permission: Member::empty(), bluetooth_availability: None, battery: None, offscreen: Member::empty() })
    }

    /// `Bluetooth` (Web Bluetooth) с ответом `getAvailability` из профиля.
    pub(crate) fn new_bluetooth<'s>(cx: &mut Scope<'s, '_>, availability: bool) -> Gc<'s, EventTargetImpl> {
        Gc::new(
            cx,
            EventTargetImpl {
                wrapper: WrapperSlot::new(),
                iface: "Bluetooth",
                listeners: MemberVec::new(),
                permission: Member::empty(),
                bluetooth_availability: Some(availability),
                battery: None,
                offscreen: Member::empty(),
            },
        )
    }

    /// `BatteryManager` (Battery Status API) с состоянием из профиля.
    pub(crate) fn new_battery<'s>(cx: &mut Scope<'s, '_>, battery: untra_profile::types::Battery) -> Gc<'s, EventTargetImpl> {
        Gc::new(
            cx,
            EventTargetImpl {
                wrapper: WrapperSlot::new(),
                iface: "BatteryManager",
                listeners: MemberVec::new(),
                permission: Member::empty(),
                bluetooth_availability: None,
                battery: Some(Box::new(battery)),
                offscreen: Member::empty(),
            },
        )
    }

    /// `PermissionStatus` (Permissions API) с именем и состоянием разрешения.
    pub(crate) fn new_permission<'s>(
        cx: &mut Scope<'s, '_>,
        listener: Gc<'s, crate::permission_overrides::Listener>,
    ) -> Gc<'s, EventTargetImpl> {
        let status = Gc::new(
            cx,
            EventTargetImpl {
                wrapper: WrapperSlot::new(),
                iface: "PermissionStatus",
                listeners: MemberVec::new(),
                permission: Member::empty(),
                bluetooth_availability: None,
                battery: None,
                offscreen: Member::empty(),
            },
        );
        status.permission.set(cx, Some(listener));
        status
    }
}

impl Wrappable for EventTargetImpl {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        self.iface
    }
}

impl EventTargetMethods<Dom> for EventTargetImpl {
    /// DOM §2.7 «The `new EventTarget()` constructor steps are to do nothing».
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(EventTargetImpl::new(cx, "EventTarget"))
    }

    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Plain(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Plain(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, crate::Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Plain(this), event)
    }
}
