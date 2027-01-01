//! `Screen` (CSSOM View §4.3) и `ScreenOrientation` (Screen Orientation): значения —
//! из профиля устройства. Оба — `EventTarget` без родителя в пути события; один тип
//! Rust, вид — [`ScreenKind`]. Есть только у окна с профилем, создаются первым
//! обращением.

use crate::events::{self, Listeners, Target};
use crate::{Dom, Event};
use std::sync::Arc;
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EventTargetMethods,
    OrientationType, ScreenMethods, ScreenOrientationMethods,
};
use untra_js::{Fallible, Gc, JsObject, Member, MemberVec, Scope, Trace, Wrappable, WrapperSlot};
use untra_profile::types::OrientationType as ProfileOrientation;
use untra_profile::{Profile, derive};

/// Вид объекта [`Screen`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ScreenKind {
    /// `window.screen`.
    Screen,
    /// `screen.orientation`.
    Orientation,
}

/// `Screen` или `ScreenOrientation` (вид — [`ScreenKind`]).
#[derive(Trace)]
pub struct Screen {
    wrapper: WrapperSlot,
    #[no_trace]
    kind: ScreenKind,
    pub(crate) listeners: Listeners,
    #[no_trace]
    profile: Arc<Profile>,
    /// `screen.orientation` — один объект на `Screen` (создаётся первым обращением).
    orientation: Member<Screen>,
}

impl Screen {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, kind: ScreenKind, profile: Arc<Profile>) -> Gc<'s, Screen> {
        Gc::new(
            cx,
            Screen {
                wrapper: WrapperSlot::new(),
                kind,
                listeners: MemberVec::new(),
                profile,
                orientation: Member::empty(),
            },
        )
    }
}

impl Wrappable for Screen {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        match self.kind {
            ScreenKind::Screen => "Screen",
            ScreenKind::Orientation => "ScreenOrientation",
        }
    }
}

/// `long` IDL из размера профиля.
fn long(x: u32) -> i32 {
    i32::try_from(x).unwrap_or(i32::MAX)
}

impl EventTargetMethods<Dom> for Screen {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Screen(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Screen(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Screen(this), event)
    }
}

impl ScreenMethods<Dom> for Screen {
    fn avail_width<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> i32 {
        long(crate::emulation::screen(&this.profile).avail_width)
    }
    fn avail_height<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> i32 {
        long(crate::emulation::screen(&this.profile).avail_height)
    }
    fn width<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> i32 {
        long(crate::emulation::screen(&this.profile).width)
    }
    fn height<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> i32 {
        long(crate::emulation::screen(&this.profile).height)
    }
    fn color_depth<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        this.profile.screen.color_depth
    }
    fn pixel_depth<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        derive::screen_pixel_depth(&this.profile)
    }
    fn avail_left<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> i32 {
        crate::emulation::screen(&this.profile).avail_left
    }
    fn avail_top<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> i32 {
        crate::emulation::screen(&this.profile).avail_top
    }
    fn orientation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Screen> {
        if let Some(o) = this.orientation.get(cx) {
            return o;
        }
        let o = Screen::new(cx, ScreenKind::Orientation, this.profile.clone());
        this.orientation.set(cx, Some(o));
        o
    }
}

impl ScreenOrientationMethods<Dom> for Screen {
    fn angle<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u16 {
        u16::try_from(crate::emulation::screen(&this.profile).orientation.angle).unwrap_or(u16::MAX)
    }
    fn type_<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> OrientationType {
        match crate::emulation::screen(&this.profile).orientation.kind {
            ProfileOrientation::LandscapePrimary => OrientationType::LandscapePrimary,
            ProfileOrientation::LandscapeSecondary => OrientationType::LandscapeSecondary,
            ProfileOrientation::PortraitPrimary => OrientationType::PortraitPrimary,
            ProfileOrientation::PortraitSecondary => OrientationType::PortraitSecondary,
        }
    }
}
