//! UI Events и родственные (`UIEvent`, `FocusEvent`, `MouseEvent`, `KeyboardEvent`,
//! `CompositionEvent`, `ProgressEvent`, `PageTransitionEvent`): конструкторы со словарями,
//! атрибуты и `init*Event` (значения как у Chrome 157, сверено `./x chrome`). Все события —
//! тот же тип [`Event`] (вид — [`EventKind`], данные — [`UiData`]). Синтетическому событию
//! раскладка недоступна: координаты — из словаря (дробные — вниз, `offsetX` — округляются).

use crate::Dom;
use crate::events::{Event, EventKind, UiData};
use untra_bindings::{
    CompositionEventMethods, EventModifierInit, FocusEventMethods, InputEventMethods, KeyboardEventMethods,
    MouseEventMethods, PageTransitionEventMethods, PointerEventMethods, ProgressEventMethods, TextEventMethods, UIEventInit,
    UIEventMethods, WheelEventMethods,
};
use untra_js::{AnyGc, Fallible, Gc, Scope};

pub(crate) const CTRL: u16 = 1;
pub(crate) const SHIFT: u16 = 1 << 1;
pub(crate) const ALT: u16 = 1 << 2;
pub(crate) const META: u16 = 1 << 3;
const ALT_GRAPH: u16 = 1 << 4;
const CAPS_LOCK: u16 = 1 << 5;
const FN: u16 = 1 << 6;
const NUM_LOCK: u16 = 1 << 7;
const SCROLL_LOCK: u16 = 1 << 8;
const SYMBOL: u16 = 1 << 9;

fn mods_of(m: &EventModifierInit<'_, Dom>) -> u16 {
    [
        (m.ctrl_key, CTRL),
        (m.shift_key, SHIFT),
        (m.alt_key, ALT),
        (m.meta_key, META),
        (m.modifier_alt_graph, ALT_GRAPH),
        (m.modifier_caps_lock, CAPS_LOCK),
        (m.modifier_fn, FN),
        (m.modifier_num_lock, NUM_LOCK),
        (m.modifier_scroll_lock, SCROLL_LOCK),
        (m.modifier_symbol, SYMBOL),
    ]
    .iter()
    .fold(0, |acc, (on, bit)| if *on { acc | bit } else { acc })
}

/// DOM «getModifierState»: имена клавиш-модификаторов UI Events.
fn modifier_state(mods: u16, key: &str) -> bool {
    let bit = match key {
        "Control" => CTRL,
        "Shift" => SHIFT,
        "Alt" => ALT,
        "Meta" => META,
        "AltGraph" => ALT_GRAPH,
        "CapsLock" => CAPS_LOCK,
        "Fn" => FN,
        "NumLock" => NUM_LOCK,
        "ScrollLock" => SCROLL_LOCK,
        "Symbol" => SYMBOL,
        _ => return false,
    };
    mods & bit != 0
}

/// Новое UI-событие вида `kind` по базе `UIEventInit`.
fn make<'s>(cx: &mut Scope<'s, '_>, kind: EventKind, type_: String, ui: &UIEventInit<'s, Dom>) -> (Gc<'s, Event>, UiData) {
    let e = Event::new(cx, kind, type_, &ui.base, false);
    e.set_view(cx, ui.view);
    (e, UiData { detail: ui.detail, ..UiData::default() })
}

fn floor(v: f64) -> f64 {
    v.floor()
}

/// Blink `PointerEvent::ShouldHaveIntegerCoordinates`: у `PointerEvent`, кроме `click`,
/// `auxclick` и `contextmenu`, координаты дробные; у прочих `MouseEvent` — целые.
fn fractional(e: Gc<'_, Event>, cx: &mut Scope<'_, '_>) -> bool {
    e.kind() == EventKind::Pointer && !e.type_with(cx, |t| matches!(t, "click" | "auxclick" | "contextmenu"))
}

/// Координата `MouseEvent`: целая (`std::floor`) или дробная ([`fractional`]).
fn coord(e: Gc<'_, Event>, cx: &mut Scope<'_, '_>, v: f64) -> f64 {
    if fractional(e, cx) { v } else { v.floor() }
}

impl UIEventMethods<Dom> for Event {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, type_: String, init: UIEventInit<'s, Dom>) -> Fallible<Gc<'s, Self>> {
        let (e, u) = make(cx, EventKind::Ui, type_, &init);
        e.set_ui(cx, u);
        Ok(e)
    }

    fn view<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, crate::Window>> {
        Event::view(&this, cx)
    }

    fn detail<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.ui(cx).detail
    }

    /// `which`: у мыши — `button + 1`, у клавиатуры — `keyCode`, иначе 0.
    fn which<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        let u = this.ui(cx);
        match this.kind() {
            EventKind::Mouse | EventKind::Pointer | EventKind::Wheel => u32::try_from(i32::from(u.button) + 1).unwrap_or(0),
            EventKind::Keyboard => u.key_code,
            _ => 0,
        }
    }

    fn init_ui_event<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        bubbles: bool,
        cancelable: bool,
        view: Option<Gc<'s, crate::Window>>,
        detail: i32,
    ) {
        if this.re_init(cx, type_, bubbles, cancelable) {
            this.set_view(cx, view);
            let mut u = this.ui(cx);
            u.detail = detail;
            this.set_ui(cx, u);
        }
    }
}

impl FocusEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: untra_bindings::FocusEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let (e, u) = make(cx, EventKind::Focus, type_, &init.base);
        e.set_ui(cx, u);
        e.set_related(cx, init.related_target);
        Ok(e)
    }

    fn related_target<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<AnyGc<'s>> {
        this.related(cx)
    }
}

/// Поля `MouseEventInit` в данные события.
fn mouse_data(u: &mut UiData, init: &untra_bindings::MouseEventInit<'_, Dom>) {
    u.mods = mods_of(&init.base);
    u.screen_x = init.screen_x;
    u.screen_y = init.screen_y;
    u.client_x = init.client_x;
    u.client_y = init.client_y;
    u.button = init.button;
    u.buttons = init.buttons;
    u.movement_x = init.movement_x;
    u.movement_y = init.movement_y;
}

impl MouseEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: untra_bindings::MouseEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let (e, mut u) = make(cx, EventKind::Mouse, type_, &init.base.base);
        mouse_data(&mut u, &init);
        e.set_ui(cx, u);
        e.set_related(cx, init.related_target);
        Ok(e)
    }

    fn screen_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let v = this.ui(cx).screen_x;
        coord(this, cx, v)
    }
    fn screen_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let v = this.ui(cx).screen_y;
        coord(this, cx, v)
    }
    fn client_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let v = this.ui(cx).client_x;
        coord(this, cx, v)
    }
    fn client_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let v = this.ui(cx).client_y;
        coord(this, cx, v)
    }
    /// Blink `MouseEvent::pageX`: клиентская координата плюс прокрутка окна на момент создания
    /// доверенного события (у созданного скриптом прокрутки нет — 0).
    fn page_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let u = this.ui(cx);
        coord(this, cx, u.client_x + u.scroll_x)
    }
    fn page_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let u = this.ui(cx);
        coord(this, cx, u.client_y + u.scroll_y)
    }
    fn x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        <Self as MouseEventMethods<Dom>>::client_x(this, cx)
    }
    fn y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        <Self as MouseEventMethods<Dom>>::client_y(this, cx)
    }
    /// Доверенное событие — смещение от края поля отступа цели (Blink
    /// `MouseEvent::ComputeRelativePosition`, считается при создании); созданному скриптом
    /// раскладка недоступна — округлённая клиентская координата.
    fn offset_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let u = this.ui(cx);
        match u.offset {
            Some((x, _)) if fractional(this, cx) => x,
            Some((x, _)) => x.round(),
            None => u.client_x.round(),
        }
    }
    fn offset_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let u = this.ui(cx);
        match u.offset {
            Some((_, y)) if fractional(this, cx) => y,
            Some((_, y)) => y.round(),
            None => u.client_y.round(),
        }
    }
    fn layer_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        floor(this.ui(cx).client_x) as i32
    }
    fn layer_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        floor(this.ui(cx).client_y) as i32
    }
    fn movement_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.ui(cx).movement_x
    }
    fn movement_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.ui(cx).movement_y
    }
    fn ctrl_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).mods & CTRL != 0
    }
    fn shift_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).mods & SHIFT != 0
    }
    fn alt_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).mods & ALT != 0
    }
    fn meta_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).mods & META != 0
    }
    /// Blink `MouseEvent::button`: у `mousemove` и событий границ и без кнопки (-1) — 0;
    /// `PointerEvent::button` — как есть (`RawButton`, у `pointermove` -1).
    fn button<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i16 {
        let b = this.ui(cx).button;
        if this.kind() == EventKind::Pointer {
            return b;
        }
        let boundary = this.type_with(cx, |t| matches!(t, "mousemove" | "mouseleave" | "mouseenter" | "mouseover" | "mouseout"));
        if b == -1 || boundary { 0 } else { b }
    }
    fn buttons<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        this.ui(cx).buttons
    }
    fn related_target<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<AnyGc<'s>> {
        this.related(cx)
    }
    fn get_modifier_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key_arg: String) -> bool {
        modifier_state(this.ui(cx).mods, &key_arg)
    }

    #[allow(clippy::too_many_arguments)]
    fn init_mouse_event<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        bubbles: bool,
        cancelable: bool,
        view: Option<Gc<'s, crate::Window>>,
        detail: i32,
        screen_x: i32,
        screen_y: i32,
        client_x: i32,
        client_y: i32,
        ctrl_key: bool,
        alt_key: bool,
        shift_key: bool,
        meta_key: bool,
        button: u16,
        related_target: Option<AnyGc<'s>>,
    ) {
        if !this.re_init(cx, type_, bubbles, cancelable) {
            return;
        }
        this.set_view(cx, view);
        let mut u = this.ui(cx);
        u.detail = detail;
        u.screen_x = f64::from(screen_x);
        u.screen_y = f64::from(screen_y);
        u.client_x = f64::from(client_x);
        u.client_y = f64::from(client_y);
        u.mods = [(ctrl_key, CTRL), (alt_key, ALT), (shift_key, SHIFT), (meta_key, META)]
            .iter()
            .fold(0, |a, (on, b)| if *on { a | b } else { a });
        u.button = button as i16;
        this.set_ui(cx, u);
        this.set_related(cx, related_target);
    }
}

impl KeyboardEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: untra_bindings::KeyboardEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let (e, mut u) = make(cx, EventKind::Keyboard, type_, &init.base.base);
        u.mods = mods_of(&init.base);
        u.key = init.key;
        u.code = init.code;
        u.location = init.location;
        u.repeat = init.repeat;
        u.is_composing = init.is_composing;
        u.char_code = init.char_code;
        u.key_code = init.key_code;
        e.set_ui(cx, u);
        Ok(e)
    }

    fn key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.ui(cx).key
    }
    fn code<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.ui(cx).code
    }
    fn location<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.ui(cx).location
    }
    fn ctrl_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).mods & CTRL != 0
    }
    fn shift_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).mods & SHIFT != 0
    }
    fn alt_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).mods & ALT != 0
    }
    fn meta_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).mods & META != 0
    }
    fn repeat<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).repeat
    }
    fn is_composing<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).is_composing
    }
    fn char_code<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.ui(cx).char_code as i32
    }
    fn key_code<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.ui(cx).key_code as i32
    }
    fn get_modifier_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key_arg: String) -> bool {
        modifier_state(this.ui(cx).mods, &key_arg)
    }

    #[allow(clippy::too_many_arguments)]
    fn init_keyboard_event<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        bubbles: bool,
        cancelable: bool,
        view: Option<Gc<'s, crate::Window>>,
        _key_identifier: String,
        location: u32,
        ctrl_key: bool,
        alt_key: bool,
        shift_key: bool,
        meta_key: bool,
    ) {
        if !this.re_init(cx, type_, bubbles, cancelable) {
            return;
        }
        this.set_view(cx, view);
        let mut u = this.ui(cx);
        u.location = location;
        u.mods = [(ctrl_key, CTRL), (alt_key, ALT), (shift_key, SHIFT), (meta_key, META)]
            .iter()
            .fold(0, |a, (on, b)| if *on { a | b } else { a });
        this.set_ui(cx, u);
    }
}

impl CompositionEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: untra_bindings::CompositionEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let (e, mut u) = make(cx, EventKind::Composition, type_, &init.base);
        u.data = init.data;
        e.set_ui(cx, u);
        Ok(e)
    }

    fn data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.ui(cx).data
    }

    fn init_composition_event<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        bubbles: bool,
        cancelable: bool,
        view: Option<Gc<'s, crate::Window>>,
        data: String,
    ) {
        if this.re_init(cx, type_, bubbles, cancelable) {
            this.set_view(cx, view);
            let mut u = this.ui(cx);
            u.data = data;
            this.set_ui(cx, u);
        }
    }
}

impl ProgressEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: untra_bindings::ProgressEventInit,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::Progress, type_, &init.base, false);
        e.set_ui(
            cx,
            UiData {
                length_computable: init.length_computable,
                loaded: init.loaded,
                total: init.total,
                ..UiData::default()
            },
        );
        Ok(e)
    }

    fn length_computable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).length_computable
    }
    fn loaded<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.ui(cx).loaded
    }
    fn total<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.ui(cx).total
    }
}

impl PageTransitionEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: untra_bindings::PageTransitionEventInit,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::PageTransition, type_, &init.base, false);
        e.set_ui(cx, UiData { persisted: init.persisted.unwrap_or(false), ..UiData::default() });
        Ok(e)
    }

    fn persisted<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).persisted
    }
}

/// Pointer Events 3 «converting between tiltX/tiltY and altitudeAngle/azimuthAngle»
/// (Blink `PointerEventUtil`): наклоны в градусах, углы в радианах.
fn altitude_from_tilt(tilt_x: f64, tilt_y: f64) -> f64 {
    use std::f64::consts::FRAC_PI_2;
    if tilt_x == 0.0 && tilt_y == 0.0 {
        return FRAC_PI_2;
    }
    if tilt_x.abs() == 90.0 || tilt_y.abs() == 90.0 {
        return 0.0;
    }
    if tilt_x == 0.0 {
        return FRAC_PI_2 - tilt_y.to_radians().abs();
    }
    if tilt_y == 0.0 {
        return FRAC_PI_2 - tilt_x.to_radians().abs();
    }
    let (tx, ty) = (tilt_x.to_radians().tan(), tilt_y.to_radians().tan());
    (1.0 / (tx * tx + ty * ty).sqrt()).atan()
}

fn azimuth_from_tilt(tilt_x: f64, tilt_y: f64) -> f64 {
    use std::f64::consts::{FRAC_PI_2, PI};
    if tilt_x == 0.0 {
        return if tilt_y > 0.0 {
            FRAC_PI_2
        } else if tilt_y < 0.0 {
            3.0 * FRAC_PI_2
        } else {
            0.0
        };
    }
    if tilt_y == 0.0 {
        return if tilt_x < 0.0 { PI } else { 0.0 };
    }
    if tilt_x.abs() == 90.0 || tilt_y.abs() == 90.0 {
        return 0.0;
    }
    let a = tilt_y.to_radians().tan().atan2(tilt_x.to_radians().tan());
    if a < 0.0 { a + 2.0 * PI } else { a }
}

/// Наклон (`tiltX`, `tiltY`) по углам: округление до целых градусов.
fn tilt_from_angles(azimuth: f64, altitude: f64) -> (i32, i32) {
    use std::f64::consts::PI;
    if altitude == 0.0 {
        let x = if azimuth == 0.0 || azimuth == 2.0 * PI { 90 } else if azimuth == PI { -90 } else { 0 };
        let y = if azimuth == PI / 2.0 { 90 } else if azimuth == 3.0 * PI / 2.0 { -90 } else { 0 };
        return (x, y);
    }
    let t = altitude.tan();
    let x = (azimuth.cos() / t).atan().to_degrees().round() as i32;
    let y = (azimuth.sin() / t).atan().to_degrees().round() as i32;
    (x, y)
}

impl PointerEventMethods<Dom> for Event {
    /// Наклон и углы: заданное — как есть; заданы только наклоны — углы по ним, только
    /// углы — наклоны по ним (как Blink `PointerEvent`); ничего — 0, π/2, 0.
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: untra_bindings::PointerEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let (e, mut u) = make(cx, EventKind::Pointer, type_, &init.base.base.base);
        mouse_data(&mut u, &init.base);
        let tilt_given = init.tilt_x.is_some() || init.tilt_y.is_some();
        let angles_given = init.azimuth_angle.is_some() || init.altitude_angle.is_some();
        let (mut tx, mut ty) = (init.tilt_x.unwrap_or(0), init.tilt_y.unwrap_or(0));
        let mut az = init.azimuth_angle.unwrap_or(0.0);
        let mut alt = init.altitude_angle.unwrap_or(std::f64::consts::FRAC_PI_2);
        if tilt_given && !angles_given {
            az = azimuth_from_tilt(f64::from(tx), f64::from(ty));
            alt = altitude_from_tilt(f64::from(tx), f64::from(ty));
        } else if angles_given && !tilt_given {
            (tx, ty) = tilt_from_angles(az, alt);
        }
        u.pointer = crate::events::PointerData {
            pointer_id: init.pointer_id,
            width: init.width,
            height: init.height,
            pressure: init.pressure,
            tangential_pressure: init.tangential_pressure,
            tilt_x: tx,
            tilt_y: ty,
            twist: init.twist,
            altitude_angle: alt,
            azimuth_angle: az,
            pointer_type: init.pointer_type,
            is_primary: init.is_primary,
            persistent_device_id: init.persistent_device_id,
        };
        e.set_ui(cx, u);
        e.set_related(cx, init.base.related_target);
        Ok(e)
    }

    fn pointer_id<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.ui(cx).pointer.pointer_id
    }
    fn width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.ui(cx).pointer.width
    }
    fn height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.ui(cx).pointer.height
    }
    fn pressure<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f32 {
        this.ui(cx).pointer.pressure
    }
    fn tilt_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.ui(cx).pointer.tilt_x
    }
    fn tilt_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.ui(cx).pointer.tilt_y
    }
    fn azimuth_angle<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.ui(cx).pointer.azimuth_angle
    }
    fn altitude_angle<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.ui(cx).pointer.altitude_angle
    }
    fn tangential_pressure<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f32 {
        this.ui(cx).pointer.tangential_pressure
    }
    fn twist<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.ui(cx).pointer.twist
    }
    fn pointer_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.ui(cx).pointer.pointer_type
    }
    fn is_primary<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).pointer.is_primary
    }
    fn persistent_device_id<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.ui(cx).pointer.persistent_device_id
    }
}

/// HTML «fire a synthetic pointer event» `click` (`HTMLElement.click()`; с `trusted` — Blink
/// `DispatchSimulatedClick` из клавиатуры, `SimulatedClickCreationScope::kFromUserAgent`):
/// `PointerEvent`, всплывает, отменяемое, `composed`, `view` — окно; поля — как у Chrome 157
/// (`pointerId` −1, `width`/`height` 1, модификаторы `mods` исходного события, остальное — 0 и
/// пусто).
pub(crate) fn fire_click<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, crate::node::Node>, trusted: bool, mods: u16) {
    let e = Event::new(
        cx,
        EventKind::Pointer,
        "click".into(),
        &untra_bindings::EventInit { bubbles: true, cancelable: true, composed: true },
        trusted,
    );
    let pointer = crate::events::PointerData {
        pointer_id: -1,
        width: 1.0,
        height: 1.0,
        altitude_angle: std::f64::consts::FRAC_PI_2,
        ..Default::default()
    };
    e.set_ui(cx, UiData { pointer, mods, ..UiData::default() });
    let view = crate::node::Node::owner_document(target, cx).and_then(|d| crate::node::window_of(cx, d));
    e.set_view(cx, view);
    crate::events::dispatch(cx, crate::events::Target::Node(target), e, None);
}

/// Blink `EventDispatcher::DispatchSimulatedClick` с исходным событием `under`
/// (`SimulatedClickCreationScope::kFromUserAgent`, `SimulatedEventUtil::CreateEvent`): `click` —
/// `PointerEvent`, всплывает, отменяемое, `composed`, `view` — окно документа цели; доверенный,
/// если доверено исходное. Модификаторы — исходного, `buttons` 0; у исходного `MouseEvent` —
/// его `screenX/Y` и `clientX/Y` (`InitCoordinates`: `pageX/Y` — с прокруткой окна сейчас,
/// `offsetX/Y` — от поля отступа цели); у исходного `PointerEvent` — его `pointerId`,
/// `pointerType`, `isPrimary`, `detail`, иначе `pointerId` −1.
pub(crate) fn fire_click_from<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, crate::node::Node>, under: Gc<'s, Event>) {
    let trusted = <Event as untra_bindings::EventMethods<Dom>>::is_trusted(under, cx);
    let e = Event::new(
        cx,
        EventKind::Pointer,
        "click".into(),
        &untra_bindings::EventInit { bubbles: true, cancelable: true, composed: true },
        trusted,
    );
    let src = under.ui(cx);
    let view = crate::node::Node::owner_document(target, cx).and_then(|d| crate::node::window_of(cx, d));
    let mut pointer = crate::events::PointerData {
        pointer_id: -1,
        width: 1.0,
        height: 1.0,
        altitude_angle: std::f64::consts::FRAC_PI_2,
        ..Default::default()
    };
    let mut u = UiData { mods: src.mods, ..UiData::default() };
    if under.kind() == EventKind::Pointer {
        pointer.pointer_id = src.pointer.pointer_id;
        pointer.pointer_type = src.pointer.pointer_type.clone();
        pointer.is_primary = src.pointer.is_primary;
        u.detail = src.detail;
    }
    if matches!(under.kind(), EventKind::Mouse | EventKind::Pointer | EventKind::Wheel) {
        u.screen_x = src.screen_x;
        u.screen_y = src.screen_y;
        u.client_x = src.client_x;
        u.client_y = src.client_y;
        if let Some(w) = view {
            let (sx, sy) = crate::style::window_scroll(cx, w);
            (u.scroll_x, u.scroll_y) = (f64::from(sx), f64::from(sy));
        }
        u.offset = Some(match crate::style::padding_origin(cx, target) {
            Some((ox, oy)) => (u.client_x - ox, u.client_y - oy),
            None => (u.client_x + u.scroll_x, u.client_y + u.scroll_y),
        });
    }
    u.pointer = pointer;
    e.set_ui(cx, u);
    e.set_view(cx, view);
    crate::events::dispatch(cx, crate::events::Target::Node(target), e, None);
}

impl InputEventMethods<Dom> for Event {
    /// `dataTransfer` и `targetRanges` читаются и проверяются привязками; хранения нет
    /// (`getTargetRanges`, `dataTransfer` — заглушки, SPEC «Долги»).
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: untra_bindings::InputEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let (e, mut u) = make(cx, EventKind::Input, type_, &init.base);
        u.is_composing = init.is_composing;
        u.input_data = init.data.flatten();
        u.input_type = init.input_type;
        e.set_ui(cx, u);
        Ok(e)
    }

    fn data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<String> {
        this.ui(cx).input_data
    }
    fn is_composing<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).is_composing
    }
    fn input_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.ui(cx).input_type
    }
}

/// `TextEvent` (Blink `TextEvent`, нестандартное `textInput`): только `initTextEvent`,
/// конструктора нет.
impl TextEventMethods<Dom> for Event {
    fn data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.ui(cx).data
    }

    /// Blink `TextEvent::initTextEvent`: `initUIEvent` (`detail` 0), затем данные.
    fn init_text_event<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        bubbles: bool,
        cancelable: bool,
        view: Option<Gc<'s, crate::Window>>,
        data: String,
    ) {
        if this.re_init(cx, type_, bubbles, cancelable) {
            this.set_view(cx, view);
            let mut u = this.ui(cx);
            u.detail = 0;
            u.data = data;
            this.set_ui(cx, u);
        }
    }
}

/// `WheelEvent` (UI Events §3.6). Конструктор — Blink `WheelEvent(type, WheelEventInit)`
/// (crbug.com/1173525): незаданное `wheelDelta*` — из `delta*` (усечение до `long`), незаданное
/// `delta*` — из `-wheelDelta*`.
impl WheelEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: untra_bindings::WheelEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let (e, mut u) = make(cx, EventKind::Wheel, type_, &init.base.base.base);
        mouse_data(&mut u, &init.base);
        let pick = |w: i32, d: f64| if w != 0 { w } else { d as i32 };
        let back = |d: f64, w: i32| if d != 0.0 { d } else { f64::from((-f64::from(w)) as i32) };
        u.wheel = crate::events::WheelData {
            wheel_delta_x: pick(init.wheel_delta_x, init.delta_x),
            wheel_delta_y: pick(init.wheel_delta_y, init.delta_y),
            delta_x: back(init.delta_x, init.wheel_delta_x),
            delta_y: back(init.delta_y, init.wheel_delta_y),
            delta_z: init.delta_z,
            delta_mode: init.delta_mode,
        };
        e.set_ui(cx, u);
        e.set_related(cx, init.base.related_target);
        Ok(e)
    }

    fn delta_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.ui(cx).wheel.delta_x
    }
    fn delta_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.ui(cx).wheel.delta_y
    }
    fn delta_z<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.ui(cx).wheel.delta_z
    }
    fn delta_mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.ui(cx).wheel.delta_mode
    }
    fn wheel_delta_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.ui(cx).wheel.wheel_delta_x
    }
    fn wheel_delta_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.ui(cx).wheel.wheel_delta_y
    }
    /// Blink `WheelEvent::wheelDelta`: вертикальное, если не 0, иначе горизонтальное.
    fn wheel_delta<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        let w = this.ui(cx).wheel;
        if w.wheel_delta_y != 0 { w.wheel_delta_y } else { w.wheel_delta_x }
    }
}
