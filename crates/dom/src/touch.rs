// Copyright 2014 The Chromium Authors
//
// Use of this source code is governed by a BSD-style license that can be
// found in the Chromium LICENSE file (third_party/chromium-data/LICENSE).
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/: input/touch.cc,
// input/touch_list.cc, events/touch_event.cc, dom/events/event_path.cc
// (EventPath::AdjustForTouchEvent), input/pointer_event_manager.cc, input/touch_event_manager.cc,
// input/gesture_manager.cc (HandleGestureTap), css/resolver/style_adjuster.cc
// (AdjustEffectiveTouchAction); ui/events/gesture_detection/: gesture_provider.cc,
// snap_scroll_controller.cc.

//! Touch Events: `Touch`, `TouchList` и списки касаний `TouchEvent` (само событие — [`Event`] с
//! видом [`EventKind::Touch`]). Доставка доверенного касания ([`dispatch_touch`]): указатели с неявным
//! захватом, события касания, затем жесты — тап с совместимыми событиями мыши и прокрутка.

use std::f64::consts::FRAC_PI_2;
use std::time::Duration;

use crate::events::{self, Event, EventKind, HeldTarget, PointerData, Target, UiData};
use crate::node::{self, Node};
use crate::pointer::{self, Ctx, MouseAction, MouseButton, MouseInput, Spec, fire, mouse_spec, pointer_spec, same};
use crate::ui_events::{ALT, CTRL, META, SHIFT};
use crate::{Dom, Window, frame_geometry, frames};
use untra_bindings::{EventInit, TouchEventInit, TouchEventMethods, TouchInit, TouchListMethods, TouchMethods};
use untra_js::event_loop::{self, TaskSource};
use untra_js::{AnyGc, Fallible, Gc, GcCell, Member, MemberVec, Root, Scope, Trace, Wrappable, WrapperSlot};

/// Числа касания (CSS px). Точность — одинарная (Blink `Touch`: `gfx::PointF`, `gfx::SizeF`), в том
/// числе у касания из `TouchInit`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct TouchData {
    pub identifier: i32,
    pub screen: (f32, f32),
    pub client: (f32, f32),
    pub page: (f32, f32),
    pub radius: (f32, f32),
    pub rotation_angle: f32,
    pub force: f32,
}

/// `Touch` (Blink `Touch`).
#[derive(Trace)]
pub struct Touch {
    wrapper: WrapperSlot,
    target: HeldTarget,
    #[no_trace]
    data: TouchData,
}

impl Touch {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, target: Option<Target<'s>>, data: TouchData) -> Gc<'s, Touch> {
        let t = Gc::new(cx, Touch { wrapper: WrapperSlot::new(), target: HeldTarget::empty(), data });
        t.target.set(cx, target);
        t
    }
}

impl Wrappable for Touch {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Touch"
    }
}

impl TouchMethods<Dom> for Touch {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, init: TouchInit<'s>) -> Fallible<Gc<'s, Self>> {
        let data = TouchData {
            identifier: init.identifier,
            screen: (init.screen_x as f32, init.screen_y as f32),
            client: (init.client_x as f32, init.client_y as f32),
            page: (init.page_x as f32, init.page_y as f32),
            radius: (init.radius_x, init.radius_y),
            rotation_angle: init.rotation_angle,
            force: init.force,
        };
        Ok(Touch::new(cx, Target::from_any(init.target), data))
    }
    fn identifier<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> i32 {
        this.data.identifier
    }
    fn target<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<AnyGc<'s>> {
        this.target.any(cx)
    }
    fn screen_x<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        f64::from(this.data.screen.0)
    }
    fn screen_y<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        f64::from(this.data.screen.1)
    }
    fn client_x<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        f64::from(this.data.client.0)
    }
    fn client_y<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        f64::from(this.data.client.1)
    }
    fn page_x<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        f64::from(this.data.page.0)
    }
    fn page_y<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        f64::from(this.data.page.1)
    }
    fn radius_x<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f32 {
        this.data.radius.0
    }
    fn radius_y<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f32 {
        this.data.radius.1
    }
    fn rotation_angle<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f32 {
        this.data.rotation_angle
    }
    fn force<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f32 {
        this.data.force
    }
}

/// `TouchList` (Blink `TouchList`).
#[derive(Trace)]
pub struct TouchList {
    wrapper: WrapperSlot,
    items: MemberVec<Touch>,
}

impl TouchList {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, TouchList> {
        Gc::new(cx, TouchList { wrapper: WrapperSlot::new(), items: MemberVec::new() })
    }

    pub(crate) fn push<'s>(&self, cx: &mut Scope<'s, '_>, t: Gc<'s, Touch>) {
        self.items.push(cx, t);
    }

    /// Список `sequence<Touch>` словаря.
    fn of<'s>(cx: &mut Scope<'s, '_>, items: &[AnyGc<'s>]) -> Gc<'s, TouchList> {
        let list = TouchList::new(cx);
        for t in items.iter().filter_map(|t| t.downcast::<Touch>()) {
            list.items.push(cx, t);
        }
        list
    }

    /// Blink `AdjustTouchList`: копии касаний с целью, видимой из области узла `scope`; касание,
    /// чья цель не узел, в список не входит.
    fn adjusted<'s>(&self, cx: &mut Scope<'s, '_>, scope: Gc<'s, crate::Node>) -> Gc<'s, TouchList> {
        let list = TouchList::new(cx);
        for i in 0..self.items.len(cx) {
            let Some(t) = self.items.get(cx, i) else { continue };
            let Some(Target::Node(n)) = t.target.get(cx) else { continue };
            let n = crate::shadow::retarget(cx, n, scope);
            let copy = Touch::new(cx, Some(Target::Node(n)), t.data);
            list.items.push(cx, copy);
        }
        list
    }
}

impl Wrappable for TouchList {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TouchList"
    }
}

impl TouchListMethods<Dom> for TouchList {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        u32::try_from(this.items.len(cx)).unwrap_or(u32::MAX)
    }
    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Touch>> {
        this.items.get(cx, index as usize)
    }
}

/// Списки касаний события.
#[derive(Trace)]
pub(crate) struct TouchLists {
    touches: Member<TouchList>,
    target_touches: Member<TouchList>,
    changed: Member<TouchList>,
    /// Blink `TreeScopeEventContext::GetTouchEventContext`: списки области узла пути, под номером
    /// этого узла; свои — только у первого узла области ([`Event::first_of_tree`]), у прочих —
    /// пустышка.
    by_path: MemberVec<TouchLists>,
}

impl TouchLists {
    pub(crate) fn new<'s>(
        cx: &mut Scope<'s, '_>,
        touches: Option<Gc<'s, TouchList>>,
        target_touches: Option<Gc<'s, TouchList>>,
        changed: Option<Gc<'s, TouchList>>,
    ) -> Gc<'s, TouchLists> {
        let l = Gc::new(
            cx,
            TouchLists {
                touches: Member::empty(),
                target_touches: Member::empty(),
                changed: Member::empty(),
                by_path: MemberVec::new(),
            },
        );
        l.touches.set(cx, touches);
        l.target_touches.set(cx, target_touches);
        l.changed.set(cx, changed);
        l
    }

    /// Списки по пути живут, пока жив путь (Blink `TreeScopeEventContext`).
    pub(crate) fn clear_path(&self, cx: &mut Scope<'_, '_>) {
        while !self.by_path.is_empty(cx) {
            let last = self.by_path.len(cx) - 1;
            self.by_path.remove(cx, last);
        }
    }
}

/// Blink `EventPath::AdjustForTouchEvent`: каждой области деревьев пути — свои списки с целями,
/// видимыми из неё.
pub(crate) fn adjust_for_path<'s>(cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) {
    let Some(lists) = event.touch.get(cx) else { return };
    let mut i = 0;
    while let Some(scope) = event.path_node(cx, i) {
        let own = if event.first_of_tree(cx, i) == i {
            let mut part = |m: &Member<TouchList>| m.get(cx).map(|l| l.adjusted(cx, scope));
            let (t, tt, c) = (part(&lists.touches), part(&lists.target_touches), part(&lists.changed));
            TouchLists::new(cx, t, tt, c)
        } else {
            TouchLists::new(cx, None, None, None)
        };
        lists.by_path.push(cx, own);
        i += 1;
    }
}

/// Blink `TouchEventContext::HandleLocalEvents`: событию у узла пути `i` — списки его области.
pub(crate) fn lists_at<'s>(cx: &mut Scope<'s, '_>, event: Gc<'s, Event>, i: usize) {
    let Some(lists) = event.touch.get(cx) else { return };
    let first = event.first_of_tree(cx, i);
    let Some(own) = lists.by_path.get(cx, first) else { return };
    for (to, from) in
        [(&lists.touches, &own.touches), (&lists.target_touches, &own.target_touches), (&lists.changed, &own.changed)]
    {
        let l = from.get(cx);
        to.set(cx, l);
    }
}

impl TouchEventMethods<Dom> for Event {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, type_: String, init: TouchEventInit<'s, Dom>) -> Fallible<Gc<'s, Self>> {
        let (m, ui) = (&init.base, &init.base.base);
        // Прочие клавиши словаря `TouchEvent` не показывает (`getModifierState` у него нет).
        let mods = [(m.ctrl_key, CTRL), (m.shift_key, SHIFT), (m.alt_key, ALT), (m.meta_key, META)]
            .iter()
            .fold(0, |acc, (on, bit)| if *on { acc | bit } else { acc });
        let e = Event::new(cx, EventKind::Touch, type_, &ui.base, false);
        e.set_view(cx, ui.view);
        e.set_ui(cx, UiData { detail: ui.detail, mods, ..UiData::default() });
        let touches = TouchList::of(cx, &init.touches);
        let target_touches = TouchList::of(cx, &init.target_touches);
        let changed = TouchList::of(cx, &init.changed_touches);
        let lists = TouchLists::new(cx, Some(touches), Some(target_touches), Some(changed));
        e.touch.set(cx, Some(lists));
        Ok(e)
    }
    fn touches<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, TouchList>> {
        this.touch.get(cx).and_then(|l| l.touches.get(cx))
    }
    fn target_touches<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, TouchList>> {
        this.touch.get(cx).and_then(|l| l.target_touches.get(cx))
    }
    fn changed_touches<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, TouchList>> {
        this.touch.get(cx).and_then(|l| l.changed.get(cx))
    }
    fn alt_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).mods & ALT != 0
    }
    fn meta_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).mods & META != 0
    }
    fn ctrl_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).mods & CTRL != 0
    }
    fn shift_key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.ui(cx).mods & SHIFT != 0
    }
}

/// Вид сырого события касания (Blink `WebInputEvent::Type::kTouch*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchAction {
    Start,
    Move,
    End,
    Cancel,
}

/// Точка касания (Blink `WebTouchPoint`): координаты окна просмотра, CSS px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TouchPoint {
    /// Номер точки у источника (не `pointerId`).
    pub id: i32,
    pub x: f32,
    pub y: f32,
    pub radius_x: f32,
    pub radius_y: f32,
    pub rotation_angle: f32,
    pub force: f32,
    pub tangential_pressure: f32,
    pub tilt_x: i32,
    pub tilt_y: i32,
    pub twist: i32,
}

/// Сырое событие касания: `points` — только изменённые точки.
#[derive(Clone, Debug, PartialEq)]
pub struct TouchInput {
    pub action: TouchAction,
    pub points: Vec<TouchPoint>,
    /// Биты `MOD_*`.
    pub modifiers: u16,
}

/// Порог, после которого касание — движение, CSS px (`GestureDetector::Config::touch_slop` и
/// погрешность сравнения). Chrome 157: путь 150 px прокручивает на 135.
const SLOP: f64 = 15.05;
/// Повторный тап: не позже после прошлого и не дальше от него (`double_tap_timeout`,
/// `double_tap_slop`).
const REPEAT: (Duration, f64) = (Duration::from_millis(400), 20.0);
/// `:active` держится после тапа (Blink `EventHandler::kMinimumActiveInterval`).
const MIN_ACTIVE: Duration = Duration::from_millis(150);
/// Неотменяемые `touchmove`, пока прокрутка ничего не сдвинула, — не чаще (Blink
/// `MainThreadEventQueue`, `kAsyncTouchMoveInterval`).
const ASYNC_MOVE: Duration = Duration::from_millis(200);

/// Направления прокрутки `touch-action` (Blink `TouchAction::kPan*`).
const PAN_LEFT: u8 = 1;
const PAN_RIGHT: u8 = 2;
const PAN_UP: u8 = 4;
const PAN_DOWN: u8 = 8;
const PAN_X: u8 = PAN_LEFT | PAN_RIGHT;
const PAN_Y: u8 = PAN_UP | PAN_DOWN;
const PAN: u8 = PAN_X | PAN_Y;

/// Поля `PointerEvent` касания для [`pointer::fire`].
#[derive(Clone, Copy)]
pub(crate) struct TouchFields {
    pointer_id: i32,
    primary: bool,
    point: TouchPoint,
    /// `pointerup` и события после него: размер точки неизвестен.
    up: bool,
    /// Отмена из-за прокрутки (`WebPointerEvent::CreatePointerCausesUaActionEvent`): полей точки нет.
    bare: bool,
}

impl TouchFields {
    /// `factory` ложно — `click`: только `pointerId` и `pointerType`.
    pub(crate) fn pointer(&self, factory: bool, buttons: u16) -> PointerData {
        let base = PointerData {
            pointer_id: self.pointer_id,
            width: 1.0,
            height: 1.0,
            altitude_angle: FRAC_PI_2,
            pointer_type: "touch".into(),
            ..PointerData::default()
        };
        if !factory {
            return base;
        }
        if self.bare {
            return PointerData { is_primary: self.primary, persistent_device_id: -1, ..base };
        }
        let p = &self.point;
        let size = |r: f32| if self.up { 1.0 } else { f64::from(r * 2.0) };
        let (tx, ty) = (f64::from(p.tilt_x), f64::from(p.tilt_y));
        PointerData {
            width: size(p.radius_x),
            height: size(p.radius_y),
            pressure: if buttons == 0 { 0.0 } else { p.force },
            tangential_pressure: p.tangential_pressure,
            tilt_x: p.tilt_x,
            tilt_y: p.tilt_y,
            twist: p.twist,
            altitude_angle: altitude_from_tilt(tx, ty),
            azimuth_angle: azimuth_from_tilt(tx, ty),
            is_primary: self.primary,
            ..base
        }
    }
}

/// Углы пера по наклону (Blink `PointerEventUtil::AltitudeFromTilt`, `AzimuthFromTilt`).
fn altitude_from_tilt(tilt_x: f64, tilt_y: f64) -> f64 {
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
    use std::f64::consts::PI;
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

/// Числа точки касания. Координаты — окна верхнего уровня, CSS px.
#[derive(Clone, Copy)]
struct Spot {
    /// Номер точки у источника (`Touch.identifier`).
    id: i32,
    /// `pointerId`; 0 — указателя нет (отменён прокруткой).
    pointer: i32,
    primary: bool,
    /// Последнее событие указателя — не отпускание и не отмена (Blink `PointerAttributes::
    /// is_active_buttons`): захват ставится только тогда.
    pressed: bool,
    /// Прошлая точка указателя на экране (`movementX`).
    last: Option<(f64, f64)>,
    /// Точка и вид последнего доставленного события.
    point: TouchPoint,
    action: TouchAction,
    /// Событие касания о точке уже разослано (Blink `TouchPointAttributes::stale_`).
    stale: bool,
    /// Где точка нажата и где она сейчас.
    down: (f64, f64),
    at: (f64, f64),
    /// Под нажатой точкой был блокирующий слушатель — до рассылки событий нажатия (Blink
    /// `InputHandlerProxy::HitTestTouchEvent`).
    blocking: bool,
}

/// Точка касания на экране.
#[derive(Trace)]
pub(crate) struct Contact {
    /// Blink `PointerEventManager::element_under_pointer_`.
    under: Member<Node>,
    /// Захват указателя: действующий и ожидающий (`pointer_capture_target_`,
    /// `pending_pointer_capture_target_`).
    capture: Member<Node>,
    pending: Member<Node>,
    /// Цель событий касания.
    target: Member<Node>,
    #[no_trace]
    spot: GcCell<Spot>,
}

impl Contact {
    /// Элемент под указателем.
    pub(crate) fn under<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        self.under.get(cx)
    }

    /// Ожидающий захват: кому достанется следующее событие.
    pub(crate) fn pending<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        self.pending.get(cx)
    }

    /// Ставит или снимает ожидающий захват; отпущенному указателю новый не ставится (Blink
    /// `PointerEventManager::SetPointerCapture`).
    pub(crate) fn set_pending<'s>(&self, cx: &mut Scope<'s, '_>, el: Option<Gc<'s, Node>>) {
        if el.is_none() || self.spot.get(cx).pressed {
            self.pending.set(cx, el);
        }
    }
}

/// Точка с живым указателем `pointer` в окне верхнего уровня `top`.
pub(crate) fn contact<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, pointer: i32) -> Option<Gc<'s, Contact>> {
    let s = crate::user_state::known_touches(cx, top)?;
    let i = (0..s.points.len(cx))
        .find(|&i| pointer != 0 && s.points.get(cx, i).is_some_and(|c| c.spot.get(cx).pointer == pointer))?;
    s.points.get(cx, i)
}

/// Перед снятием `n` (с `children_only` — только его детей) из документа окна под `top`: ожидающий
/// захват снимаемых элементов стирается (Blink `PointerEventManager::ElementRemoved`).
pub(crate) fn subtree_removed<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, n: Gc<'s, Node>, children_only: bool) {
    let Some(s) = crate::user_state::known_touches(cx, top) else { return };
    for i in 0..s.points.len(cx) {
        let Some(c) = s.points.get(cx, i) else { continue };
        let Some(el) = c.pending.get(cx) else { continue };
        if !(children_only && Gc::ptr_eq(el, n)) && crate::shadow::host_including_ancestor(cx, n, el) {
            c.pending.set(cx, None);
        }
    }
}

/// Привязка прокрутки к оси (`SnapScrollController`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rail {
    Pending,
    Horizontal,
    Vertical,
    None,
}

/// Ряд касаний (от первой точки до снятия последней) и память между рядами.
#[derive(Clone, Copy)]
struct Gesture {
    /// Следующий `pointerId` (Blink `PointerEventFactory::current_id_`).
    next_pointer: i32,
    /// Указатели ряда отменены прокруткой (`in_canceled_state_for_pointer_type_touch_`).
    canceled: bool,
    /// `pointerdown` основного указателя отменён: совместимых событий мыши нет.
    no_mouse: bool,
    /// Blink `suppressing_touchmoves_within_slop_`.
    hold_moves: bool,
    /// `touchstart` ряда отменяем; `touchmove` — решается на первом.
    start_blocking: bool,
    move_blocking: Option<bool>,
    /// Страница отменила `touchstart` ряда.
    start_eaten: bool,
    /// Ряд ещё может стать тапом.
    tap: bool,
    /// Порог пройден; прошлая точка жеста (середина точек).
    beyond: bool,
    focus: (f64, f64),
    /// Прокрутка начата (`GestureScrollBegin`), её начало отменено страницей, разрешена ли она
    /// `touch-action`, сдвинула ли что-нибудь.
    scrolling: bool,
    dropped: bool,
    allowed: bool,
    consumed: bool,
    /// Время последнего неотменяемого `touchmove`.
    moved: Duration,
    /// Направления, разрешённые `touch-action` всех точек.
    pan: u8,
    rail: Rail,
    /// Накопленный сдвиг по осям (`accumulated_distance_`).
    rail_sum: (f64, f64),
    /// Прошлый тап: когда, где, сколько подряд до него.
    last_tap: Option<(Duration, (f64, f64))>,
    taps: i32,
    down_time: Duration,
    /// Номер тапа: снятие `:active` относится только к своему.
    press: u32,
    /// Уже нажатая точка нажата снова: указатель у неё прежний, а жест его не находит.
    again: bool,
}

impl Gesture {
    fn new() -> Self {
        Gesture {
            next_pointer: 2,
            canceled: false,
            no_mouse: false,
            hold_moves: false,
            start_blocking: false,
            move_blocking: None,
            start_eaten: false,
            tap: true,
            beyond: false,
            focus: (0.0, 0.0),
            scrolling: false,
            dropped: false,
            allowed: true,
            consumed: false,
            moved: Duration::ZERO,
            pan: PAN,
            rail: Rail::Pending,
            rail_sum: (0.0, 0.0),
            last_tap: None,
            taps: 0,
            down_time: Duration::ZERO,
            press: 0,
            again: false,
        }
    }

    /// Новый ряд касаний.
    fn restart(self, now: Duration) -> Self {
        let Gesture { next_pointer, last_tap, taps, press, .. } = self;
        Gesture { next_pointer, last_tap, taps, press, down_time: now, ..Gesture::new() }
    }

    /// Blink `PointerEventFactory::GetNextAvailablePointerid`.
    fn pointer_id(&mut self) -> i32 {
        self.next_pointer += 1;
        self.next_pointer - 1
    }

    /// `SnapScrollController::SetSnapScrollMode`: путь `(dx, dy)` от нажатия.
    fn snap(&mut self, (dx, dy): (f64, f64)) {
        if self.rail != Rail::Pending {
            return;
        }
        let (dx, dy) = (dx.abs(), dy.abs());
        let max = SLOP * 2.0;
        if dx.hypot(dy) > SLOP {
            if dy == 0.0 || (dx / dy > 1.25 && dy < max) {
                self.rail = Rail::Horizontal;
            } else if dx == 0.0 || (dy / dx > 1.25 && dx < max) {
                self.rail = Rail::Vertical;
            }
        }
        if self.rail == Rail::Pending && dx > max && dy > max {
            self.rail = Rail::None;
        }
    }

    /// `SnapScrollController::UpdateSnapScrollMode` и сдвиг по оси: `diagonal` — диагональ экрана.
    fn railed(&mut self, (dx, dy): (f64, f64), diagonal: f64) -> (f64, f64) {
        if matches!(self.rail, Rail::Pending | Rail::None) {
            return (dx, dy);
        }
        let min = SLOP * 1.5;
        let channel = (diagonal * min / 480.0).clamp(min, min * 3.0);
        self.rail_sum = (self.rail_sum.0 + dx.abs(), self.rail_sum.1 + dy.abs());
        let horizontal = self.rail == Rail::Horizontal;
        let (along, across) = if horizontal { self.rail_sum } else { (self.rail_sum.1, self.rail_sum.0) };
        if across > channel {
            self.rail = Rail::None;
            return (dx, dy);
        }
        if along > channel {
            self.rail_sum = (0.0, 0.0);
        }
        if horizontal { (dx, 0.0) } else { (0.0, dy) }
    }
}

/// Сдвиг за вычетом порога (`GestureProvider::SubtractSlopRegion`).
fn without_slop((dx, dy): (f64, f64)) -> (f64, f64) {
    let d = dx.hypot(dy);
    if d <= 1e-3 {
        return (dx, dy);
    }
    let k = (d - SLOP).max(0.0) / d;
    (dx * k, dy * k)
}

/// Прокрутка на `(dx, dy)` разрешена направлениями `pan` (`TouchActionFilter::
/// ShouldSuppressScrolling`): по большей оси, по диагонали — хоть одной.
fn pan_allowed(pan: u8, (dx, dy): (f64, f64)) -> bool {
    let mut need = 0;
    if dx != 0.0 && dx.abs() >= dy.abs() {
        need |= if dx < 0.0 { PAN_LEFT } else { PAN_RIGHT };
    }
    if dy != 0.0 && dy.abs() >= dx.abs() {
        need |= if dy < 0.0 { PAN_UP } else { PAN_DOWN };
    }
    need == 0 || pan & need != 0
}

/// Значение `touch-action`.
fn parse_pan(value: &str) -> u8 {
    value.split_ascii_whitespace().fold(0, |acc, w| {
        acc | match w {
            "auto" | "manipulation" => PAN,
            "pan-x" => PAN_X,
            "pan-y" => PAN_Y,
            "pan-left" => PAN_LEFT,
            "pan-right" => PAN_RIGHT,
            "pan-up" => PAN_UP,
            "pan-down" => PAN_DOWN,
            _ => 0,
        }
    })
}

/// Касания окна верхнего уровня (Blink `PointerEventManager`, `TouchEventManager`,
/// `GestureManager` и распознавание жестов браузером).
#[derive(Trace)]
pub(crate) struct TouchState {
    points: MemberVec<Contact>,
    /// Документ ряда: события касания получает только он (`touch_sequence_document_`).
    doc: Member<Node>,
    /// Прокрутчик, за которым закреплён жест.
    scroller: Member<Node>,
    /// `select`, чей список закрыло это касание (`last_hidden_page_popup_`).
    popup: Member<Node>,
    #[no_trace]
    gesture: GcCell<Gesture>,
}

impl TouchState {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, TouchState> {
        Gc::new(
            cx,
            TouchState {
                points: MemberVec::new(),
                doc: Member::empty(),
                scroller: Member::empty(),
                popup: Member::empty(),
                gesture: GcCell::new(Gesture::new()),
            },
        )
    }

    fn with<R>(&self, cx: &mut Scope<'_, '_>, f: impl FnOnce(&mut Gesture) -> R) -> R {
        self.gesture.with(cx, f)
    }

    fn find<'s>(&self, cx: &mut Scope<'s, '_>, id: i32) -> Option<Gc<'s, Contact>> {
        let i = (0..self.points.len(cx)).find(|&i| self.points.get(cx, i).is_some_and(|c| c.spot.get(cx).id == id))?;
        self.points.get(cx, i)
    }

    /// Точки по возрастанию номера.
    fn contacts<'s>(&self, cx: &mut Scope<'s, '_>) -> Vec<Root<Contact>> {
        let mut v: Vec<(i32, Root<Contact>)> = Vec::new();
        for i in 0..self.points.len(cx) {
            if let Some(c) = self.points.get(cx, i) {
                v.push((c.spot.get(cx).id, Root::new(c)));
            }
        }
        v.sort_by_key(|(id, _)| *id);
        v.into_iter().map(|(_, c)| c).collect()
    }

    fn drop_point(&self, cx: &mut Scope<'_, '_>, id: i32) {
        let found = (0..self.points.len(cx)).find(|&i| self.points.get(cx, i).is_some_and(|c| c.spot.get(cx).id == id));
        if let Some(i) = found {
            self.points.remove(cx, i);
        }
    }

    /// Середина точек (`GestureDetector`: `focus_x`, `focus_y`), кроме отпускаемых `without`.
    fn focus(&self, cx: &mut Scope<'_, '_>, without: &[TouchPoint]) -> Option<(f64, f64)> {
        let at: Vec<(f64, f64)> = self
            .contacts(cx)
            .iter()
            .map(|c| c.get(cx).spot.get(cx))
            .filter(|s| !without.iter().any(|p| p.id == s.id))
            .map(|s| s.at)
            .collect();
        let n = at.len() as f64;
        (!at.is_empty()).then(|| (at.iter().map(|p| p.0).sum::<f64>() / n, at.iter().map(|p| p.1).sum::<f64>() / n))
    }
}

fn root_point(p: &TouchPoint) -> (f64, f64) {
    (f64::from(p.x), f64::from(p.y))
}

/// Точка окна верхнего уровня — в окне кадра `w`.
fn point_in<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, at: (f64, f64)) -> (f64, f64) {
    let Some((parent, owner)) = w.parent_window(cx).zip(frame_geometry::owner(cx, w)) else { return at };
    let p = point_in(cx, parent, at);
    frame_geometry::from_parent(cx, owner, p).unwrap_or(p)
}

/// Окно документа узла `n`.
fn window_of_node<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Window>> {
    let doc = node::doc_of(cx, n)?;
    node::window_of(cx, doc)
}

/// Окна от верхнего до `w`; у каждого, кроме `w`, — владелец следующего.
fn frames_to<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Vec<(Root<Window>, Option<Root<Node>>)> {
    let mut v = vec![(Root::new(w), None)];
    let mut cur = w;
    while let Some((parent, owner)) = cur.parent_window(cx).zip(frame_geometry::owner(cx, cur)) {
        v.push((Root::new(parent), Some(Root::new(owner))));
        cur = parent;
    }
    v.reverse();
    v
}

/// Доставляет сырое событие касания окну верхнего уровня `top` (Blink `PointerEventManager::
/// HandlePointerEvent` и `FlushEvents`, затем жесты браузера).
pub fn dispatch_touch<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, input: &TouchInput) {
    let _input = crate::top_navigation::InputScope::enter(crate::top_navigation::CurrentInput { button: None, mods: input.modifiers });
    let s = crate::user_state::touches(cx, top);
    // Точки нажаты в прежнем документе страницы: новому о них неизвестно, событий и тапа нет.
    if input.action != TouchAction::Start && input.points.iter().all(|p| s.find(cx, p.id).is_none()) {
        return;
    }
    let now = event_loop::now(cx);
    if s.points.is_empty(cx) {
        s.doc.set(cx, None);
        s.scroller.set(cx, None);
        s.with(cx, |g| *g = g.restart(now));
    }
    let before = s.gesture.get(cx);
    let mut scrolled = false;
    let mut late = false;
    if input.action == TouchAction::Move {
        for p in &input.points {
            if let Some(c) = s.find(cx, p.id) {
                c.spot.with(cx, |x| x.at = root_point(p));
            }
        }
        // Составитель прокручивает раньше, чем событие доходит до страницы.
        if before.scrolling {
            scrolled = scroll_step(cx, top, s);
            let g = s.gesture.get(cx);
            late = g.allowed && !g.consumed && now.saturating_sub(g.moved) < ASYNC_MOVE;
            if !late {
                s.with(cx, |g| g.moved = now);
            }
        }
    }
    let mut eaten = false;
    if late {
        // Событие до страницы не дошло; следующее покажет последнюю точку.
        for p in &input.points {
            if let Some(c) = s.find(cx, p.id) {
                c.spot.with(cx, |x| x.point = *p);
            }
        }
    } else {
        let mut last = None;
        for p in &input.points {
            last = pointer_event(cx, top, s, input, p).or(last);
        }
        eaten = flush(cx, top, s, input);
        if input.action == TouchAction::End {
            release(cx, top, s, input, eaten, last);
        }
    }
    match input.action {
        TouchAction::Start => pressed(cx, top, s, eaten),
        TouchAction::Move if !before.scrolling => scrolled = scroll_begin(cx, top, s, eaten, now),
        TouchAction::Move | TouchAction::End => {}
        TouchAction::Cancel => s.with(cx, |g| g.tap = false),
    }
    if scrolled {
        cancel_pointers(cx, s);
    }
}

/// Нажатие точки для жестов (`GestureDetector`: DOWN, POINTER_DOWN).
fn pressed<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, s: Gc<'s, TouchState>, eaten: bool) {
    let focus = s.focus(cx, &[]);
    let single = s.points.len(cx) == 1;
    let start_eaten = s.with(cx, |g| {
        g.focus = focus.unwrap_or(g.focus);
        g.start_eaten |= eaten;
        if !single {
            g.tap = false;
            g.beyond = true;
        }
        g.start_eaten
    });
    if single && !start_eaten {
        // `WebFrameWidgetImpl::HandleGestureEvent`, `kGestureTapDown`.
        let popup = pointer::page_popup(cx, top);
        if let Some(p) = popup {
            crate::select_type::hide_popup(cx, p);
        }
        s.popup.set(cx, popup);
    }
}

/// Отпускание точки: последняя завершает тап, иначе середина считается без неё.
fn release<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, s: Gc<'s, TouchState>, input: &TouchInput, eaten: bool, fields: Option<TouchFields>) {
    if let Some(focus) = s.focus(cx, &input.points) {
        s.with(cx, |g| g.focus = focus);
        return;
    }
    let g = s.gesture.get(cx);
    let Some(at) = input.points.first().map(root_point).filter(|_| g.tap) else { return };
    let now = event_loop::now(cx);
    let repeat = g.last_tap.is_some_and(|(t, p)| {
        g.down_time.saturating_sub(t) <= REPEAT.0 && (p.0 - at.0).hypot(p.1 - at.1) <= REPEAT.1
    });
    let taps = if repeat { (1 + g.taps) % 3 } else { 0 };
    s.with(cx, |g| {
        g.last_tap = Some((now, at));
        g.taps = taps;
    });
    if g.start_eaten || eaten {
        return;
    }
    let mut fields = fields;
    if let Some(f) = fields.as_mut().filter(|_| g.again) {
        // Blink `PointerEventFactory::GetPointerIdForTouchGesture`: указатель помнит первое нажатие.
        f.pointer_id = s.with(cx, Gesture::pointer_id);
    }
    tap(cx, top, s, at, 1 + taps, input.modifiers, fields);
}

/// Событие указателя точки `p` (Blink `PointerEventManager::HandlePointerEvent`); возврат — поля
/// указателя, если событие разослано.
fn pointer_event<'s>(
    cx: &mut Scope<'s, '_>,
    top: Gc<'s, Window>,
    s: Gc<'s, TouchState>,
    input: &TouchInput,
    p: &TouchPoint,
) -> Option<TouchFields> {
    let root = root_point(p);
    let action = input.action;
    let known = s.find(cx, p.id);
    let captured = known.and_then(|c| c.pending.get(cx)).filter(|&n| pointer::connected(cx, n));
    let (window, at, target) = match captured.and_then(|n| Some((window_of_node(cx, n)?, n))) {
        Some((w, n)) if action != TouchAction::Start => {
            let at = point_in(cx, w, root);
            (w, at, n)
        }
        _ => {
            let ((w, at, under), _) = pointer::descend(cx, top, root, root);
            let doc = w.document(cx);
            let n = match under {
                Some(n) => n,
                None => crate::document::document_element(cx, doc)?,
            };
            (w, at, n)
        }
    };
    let canceled = s.gesture.get(cx).canceled;
    let contact = if action == TouchAction::Start {
        s.drop_point(cx, p.id);
        let old = known.filter(|c| c.spot.get(cx).pointer != 0);
        new_contact(cx, s, window, target, p, canceled, old)
    } else {
        known?
    };
    if action == TouchAction::End && !canceled {
        crate::user_activation::notify(cx, window);
    }
    let mut spot = contact.spot.get(cx);
    (spot.point, spot.action, spot.stale) = (*p, action, false);
    contact.spot.set(cx, spot);
    if spot.pointer == 0 {
        return None;
    }
    let fields = TouchFields {
        pointer_id: spot.pointer,
        primary: spot.primary,
        point: *p,
        up: action == TouchAction::End,
        bare: false,
    };
    let screen = pointer::screen_point(cx, window, at);
    let ok = send(cx, contact, window, Sent { at, screen, action, mods: input.modifiers, fields }, target);
    if action == TouchAction::Start && spot.primary && !ok {
        s.with(cx, |g| g.no_mouse = true);
    }
    Some(fields)
}

/// Новая точка `p` над `target` окна `window`: указатель, документ ряда, цель касания и
/// `touch-action` (Blink `GetTouchPointerNode`, `UpdateTouchAttributeMapsForPointerDown`). `old` — та же
/// точка, нажатая прежде и не отпущенная: указатель, элемент под ним и захват остаются её
/// (`PointerEventFactory::AddOrUpdateIdAndActiveButtons`).
fn new_contact<'s>(
    cx: &mut Scope<'s, '_>,
    s: Gc<'s, TouchState>,
    window: Gc<'s, Window>,
    target: Gc<'s, Node>,
    p: &TouchPoint,
    canceled: bool,
    old: Option<Gc<'s, Contact>>,
) -> Gc<'s, Contact> {
    let root = root_point(p);
    let was = old.map(|c| c.spot.get(cx));
    let primary = was.map_or_else(|| !s.contacts(cx).iter().any(|c| c.get(cx).spot.get(cx).pointer != 0), |w| w.primary);
    let pointer = match was {
        _ if canceled => 0,
        Some(w) => w.pointer,
        None => s.with(cx, Gesture::pointer_id),
    };
    s.with(cx, |g| g.again |= was.is_some());
    let doc = window.document(cx);
    let sequence = s.doc.get(cx).unwrap_or(doc);
    s.doc.set(cx, Some(sequence));
    let touched = if Gc::ptr_eq(sequence, doc) {
        Some(target)
    } else {
        match node::window_of(cx, sequence) {
            Some(w) => {
                let (x, y) = point_in(cx, w, root);
                pointer::hit(cx, sequence, x, y)
            }
            None => None,
        }
    };
    let pan = effective_pan(cx, target);
    s.with(cx, |g| g.pan &= pan);
    let blocking = node::window_of(cx, sequence).is_some_and(|w| listened(cx, w, touched.unwrap_or(sequence)));
    let spot = Spot {
        id: p.id,
        pointer,
        primary,
        pressed: true,
        last: was.and_then(|w| w.last),
        point: *p,
        action: TouchAction::Start,
        stale: false,
        down: root,
        at: root,
        blocking,
    };
    let c = Gc::new(
        cx,
        Contact {
            under: Member::empty(),
            capture: Member::empty(),
            pending: Member::empty(),
            target: Member::empty(),
            spot: GcCell::new(spot),
        },
    );
    c.target.set(cx, touched);
    if let Some(old) = old {
        for (to, from) in [(&c.under, &old.under), (&c.capture, &old.capture), (&c.pending, &old.pending)] {
            let n = from.get(cx);
            to.set(cx, n);
        }
    }
    s.points.push(cx, c);
    c
}

/// Действующий `touch-action` элемента (Blink `StyleAdjuster::AdjustEffectiveTouchAction`):
/// пересечение значений предков; прокрутчик (по своей оси) и корень документа кадра разрешают
/// прокрутку заново.
fn effective_pan<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) -> u8 {
    let mut chain = Vec::new();
    let mut cur = Some(target);
    while let Some(n) = cur {
        if n.is_element() {
            chain.push(Root::new(n));
        }
        cur = crate::flat_tree::parent(cx, n);
    }
    let mut pan = PAN;
    for n in chain.iter().rev() {
        let n = n.get(cx);
        let Some(style) = crate::style::computed_style(cx, n) else { continue };
        let value = |p: &str| style.value(p).unwrap_or_default();
        let scrolls = |p: &str| matches!(value(p).as_str(), "auto" | "scroll");
        if scrolls("overflow-x") {
            pan |= PAN_X;
        }
        if scrolls("overflow-y") {
            pan |= PAN_Y;
        }
        let display = value("display");
        let inline = crate::resize_observer::is_inline_display(&display) && !crate::resize_observer::is_replaced(&n);
        let table = matches!(
            display.as_str(),
            "table-row" | "table-row-group" | "table-header-group" | "table-footer-group" | "table-column" | "table-column-group"
        );
        if !inline && !table && !matches!(display.as_str(), "none" | "contents") {
            pan &= parse_pan(&value("touch-action"));
        }
    }
    pan
}

/// Событие указателя точки: где, какое и с какими полями.
#[derive(Clone, Copy)]
struct Sent {
    at: (f64, f64),
    screen: (f64, f64),
    action: TouchAction,
    mods: u16,
    fields: TouchFields,
}

/// Рассылает событие указателя (Blink `PointerEventManager::SendTouchPointerEvent`): захват, само
/// событие, после отпускания или отмены — снятие захвата и уход. Возврат — не отменено.
fn send<'s>(cx: &mut Scope<'s, '_>, c: Gc<'s, Contact>, window: Gc<'s, Window>, e: Sent, target: Gc<'s, Node>) -> bool {
    let doc = window.document(cx);
    let mut spot = c.spot.get(cx);
    let under = c.under.get(cx);
    let here = under.and_then(|u| node::doc_of(cx, u)).is_some_and(|d| Gc::ptr_eq(d, doc));
    let movement = match spot.last.filter(|_| here) {
        Some(l) => (e.screen.0 as i32 - l.0 as i32, e.screen.1 as i32 - l.1 as i32),
        None => (0, 0),
    };
    let pressed = matches!(e.action, TouchAction::Start | TouchAction::Move);
    (spot.last, spot.pressed) = (Some(e.screen), pressed);
    c.spot.set(cx, spot);
    let input = MouseInput {
        action: MouseAction::Move,
        x: e.at.0,
        y: e.at.1,
        button: if e.fields.bare || matches!(e.action, TouchAction::Start | TouchAction::End) {
            MouseButton::Left
        } else {
            MouseButton::None
        },
        buttons: u16::from(pressed),
        click_count: 0,
        modifiers: e.mods,
        force: None,
    };
    let mut ctx = pointer::context(cx, window, &input, e.screen, movement);
    ctx.touch = Some(e.fields);
    capture(cx, &ctx, c, Some(target));
    let target = c.capture.get(cx).unwrap_or(target);
    if e.action == TouchAction::Start {
        c.pending.set(cx, Some(target));
    }
    let ty = match e.action {
        TouchAction::Start => "pointerdown",
        TouchAction::Move => "pointermove",
        TouchAction::End => "pointerup",
        TouchAction::Cancel => "pointercancel",
    };
    let ok = fire(cx, &ctx, pointer_spec(ty, input.button.code()), target, None);
    if matches!(e.action, TouchAction::Start | TouchAction::End) {
        crate::top_layer::pointer_target(cx, doc, e.action == TouchAction::Start, target, e.at);
    }
    if !pressed {
        c.pending.set(cx, None);
        capture(cx, &ctx, c, None);
        c.spot.with(cx, |s| s.pointer = 0);
    }
    ok
}

/// Blink `ProcessCaptureAndPositionOfPointerEvent`: ожидающий захват вступает в силу, прежний
/// снимается; затем события границ элемента под указателем — захватившего или `target`.
fn capture<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, c: Gc<'s, Contact>, target: Option<Gc<'s, Node>>) {
    let pending = c.pending.get(cx).filter(|&n| pointer::connected(cx, n));
    let old = c.capture.get(cx);
    if !same(old, pending) {
        if let Some(o) = old {
            c.capture.set(cx, None);
            lost(cx, ctx, o);
        }
        if let Some(p) = pending {
            set_under(cx, ctx, c, Some(p));
            fire(cx, ctx, pointer_spec("gotpointercapture", ctx.input.button.code()), p, None);
            if pointer::connected(cx, p) {
                c.capture.set(cx, Some(p));
            } else {
                lost(cx, ctx, p);
            }
        }
    }
    let under = c.capture.get(cx).or(target);
    set_under(cx, ctx, c, under);
}

/// `lostpointercapture` элементу `n`, снятому из документа — его документу.
fn lost<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, n: Gc<'s, Node>) {
    let to = if pointer::connected(cx, n) { Some(n) } else { node::doc_of(cx, n) };
    if let Some(to) = to {
        fire(cx, ctx, pointer_spec("lostpointercapture", ctx.input.button.code()), to, None);
    }
}

fn set_under<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, c: Gc<'s, Contact>, new: Option<Gc<'s, Node>>) {
    let old = c.under.get(cx).filter(|&o| pointer::connected(cx, o));
    c.under.set(cx, new);
    if !same(old, new) {
        pointer::boundary(cx, ctx, old, new, ["pointerout", "pointerleave", "pointerover", "pointerenter"], true);
    }
}

/// Прокрутка забрала касание (Blink `PointerEventManager::HandlePointerInterruption`): указатели
/// отменяются, до конца ряда их событий нет.
fn cancel_pointers<'s>(cx: &mut Scope<'s, '_>, s: Gc<'s, TouchState>) {
    if s.with(cx, |g| std::mem::replace(&mut g.canceled, true)) {
        return;
    }
    for c in s.contacts(cx) {
        let c = c.get(cx);
        let spot = c.spot.get(cx);
        let Some(target) = c.capture.get(cx).or_else(|| c.under.get(cx)).filter(|_| spot.pointer != 0) else { continue };
        let Some(window) = window_of_node(cx, target) else { continue };
        let fields = TouchFields { pointer_id: spot.pointer, primary: spot.primary, point: spot.point, up: false, bare: true };
        let e = Sent { at: (0.0, 0.0), screen: (0.0, 0.0), action: TouchAction::Cancel, mods: 0, fields };
        send(cx, c, window, e, target);
    }
}

/// Рассылает накопленные события касания (Blink `TouchEventManager::FlushEvents`); возврат —
/// страница отменила событие.
fn flush<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, s: Gc<'s, TouchState>, input: &TouchInput) -> bool {
    let eaten = match s.doc.get(cx) {
        Some(doc) => match node::window_of(cx, doc) {
            Some(w) if Gc::ptr_eq(w.document(cx), doc) => dispatch_lists(cx, top, s, input, w, doc),
            _ => false,
        },
        None => false,
    };
    for c in s.contacts(cx) {
        let c = c.get(cx);
        let spot = c.spot.get(cx);
        if matches!(spot.action, TouchAction::End | TouchAction::Cancel) {
            s.drop_point(cx, spot.id);
        } else {
            c.spot.with(cx, |x| x.stale = true);
        }
    }
    if s.points.is_empty(cx) {
        s.doc.set(cx, None);
    }
    eaten
}

/// Точка на время рассылки: её `Touch`, цель, своя ли цель у документа ряда.
struct Listed {
    touch: Root<Touch>,
    target: Root<Node>,
    known: bool,
    spot: Spot,
}

/// Blink `DispatchTouchEventFromAccumulatdTouchPoints`.
fn dispatch_lists<'s>(
    cx: &mut Scope<'s, '_>,
    top: Gc<'s, Window>,
    s: Gc<'s, TouchState>,
    input: &TouchInput,
    window: Gc<'s, Window>,
    doc: Gc<'s, Node>,
) -> bool {
    let contacts = s.contacts(cx);
    let spots: Vec<Spot> = contacts.iter().map(|c| c.get(cx).spot.get(cx)).collect();
    if spots.iter().all(|x| x.stale) {
        return false;
    }
    if spots.len() > 1 || spots.iter().any(|x| matches!(x.action, TouchAction::End | TouchAction::Cancel)) {
        s.with(cx, |g| g.hold_moves = false);
    }
    if s.gesture.get(cx).hold_moves && spots[0].action == TouchAction::Move {
        if (spots[0].at.0 - spots[0].down.0).hypot(spots[0].at.1 - spots[0].down.1) <= SLOP {
            return false;
        }
        s.with(cx, |g| g.hold_moves = false);
    }
    let cancelable = cancelable(cx, s, input.action, window, doc, &contacts);
    let mut listed = Vec::new();
    for (c, spot) in contacts.iter().zip(spots.iter().copied()) {
        let c = c.get(cx);
        let own = c.target.get(cx).filter(|&t| node::doc_of(cx, t).is_some_and(|d| Gc::ptr_eq(d, doc)));
        let target = own.unwrap_or(doc);
        let root = root_point(&spot.point);
        let client = point_in(cx, window, root);
        let screen = pointer::screen_point(cx, top, root);
        let (sx, sy) = crate::style::window_scroll(cx, window);
        let data = TouchData {
            identifier: spot.id,
            screen: (screen.0 as f32, screen.1 as f32),
            client: (client.0 as f32, client.1 as f32),
            page: ((client.0 + f64::from(sx)) as f32, (client.1 + f64::from(sy)) as f32),
            radius: (spot.point.radius_x, spot.point.radius_y),
            rotation_angle: spot.point.rotation_angle,
            force: spot.point.force,
        };
        let touch = Touch::new(cx, Some(Target::Node(target)), data);
        listed.push(Listed { touch: Root::new(touch), target: Root::new(target), known: own.is_some(), spot });
    }
    let on_screen = |l: &&Listed| !matches!(l.spot.action, TouchAction::End | TouchAction::Cancel);
    let mut eaten = false;
    for (action, ty) in [
        (TouchAction::Start, "touchstart"),
        (TouchAction::End, "touchend"),
        (TouchAction::Move, "touchmove"),
        (TouchAction::Cancel, "touchcancel"),
    ] {
        let changed: Vec<&Listed> = listed.iter().filter(|l| !l.spot.stale && l.known && l.spot.action == action).collect();
        for (i, l) in changed.iter().enumerate() {
            let target = l.target.get(cx);
            // Одно событие на цель.
            if changed[..i].iter().any(|b| Gc::ptr_eq(b.target.get(cx), target)) {
                continue;
            }
            let touches = list_of(cx, listed.iter().filter(on_screen));
            let mine: Vec<&Listed> = listed.iter().filter(on_screen).filter(|b| Gc::ptr_eq(b.target.get(cx), target)).collect();
            let own = list_of(cx, mine.into_iter());
            let part = list_of(cx, changed.iter().copied());
            let init = EventInit { bubbles: true, cancelable, composed: true };
            let e = Event::new(cx, EventKind::Touch, ty.to_string(), &init, true);
            e.set_ui(cx, UiData { mods: input.modifiers, ..UiData::default() });
            e.set_view(cx, Some(window));
            let lists = TouchLists::new(cx, Some(touches), Some(own), Some(part));
            e.touch.set(cx, Some(lists));
            eaten |= !events::dispatch(cx, Target::Node(target), e, None);
        }
    }
    if !eaten && spots.iter().all(|x| x.action == TouchAction::Start) {
        s.with(cx, |g| g.hold_moves = true);
    }
    eaten
}

fn list_of<'a, 's>(cx: &mut Scope<'s, '_>, items: impl Iterator<Item = &'a Listed>) -> Gc<'s, TouchList> {
    let list = TouchList::new(cx);
    for l in items {
        let t = l.touch.get(cx);
        list.push(cx, t);
    }
    list
}

/// Есть ли на пути цели `t` блокирующий слушатель начала касания или сдвига.
fn listened<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, t: Gc<'s, Node>) -> bool {
    pointer::blocking_at(cx, window, t, &["touchstart", "touchmove"])
}

/// Ждёт ли браузер ответа страницы (`WebTouchEvent::IsCancelable`): `touchstart` — под точкой есть
/// блокирующий слушатель или `touch-action` запрещает прокрутку, `touchmove` — решение первого
/// в ряду; после начала прокрутки ответа не ждут.
fn cancelable<'s>(
    cx: &mut Scope<'s, '_>,
    s: Gc<'s, TouchState>,
    action: TouchAction,
    window: Gc<'s, Window>,
    doc: Gc<'s, Node>,
    contacts: &[Root<Contact>],
) -> bool {
    let g = s.gesture.get(cx);
    match action {
        TouchAction::Cancel => false,
        _ if g.scrolling => false,
        TouchAction::End => true,
        TouchAction::Start => {
            let on = g.pan == 0 || contacts.iter().any(|c| c.get(cx).spot.get(cx).blocking);
            s.with(cx, |g| g.start_blocking |= on);
            on
        }
        TouchAction::Move => {
            if g.start_blocking {
                return true;
            }
            if let Some(on) = g.move_blocking {
                return on;
            }
            let on = contacts.iter().any(|c| {
                let t = c.get(cx).target.get(cx).filter(|&t| pointer::connected(cx, t)).unwrap_or(doc);
                listened(cx, window, t)
            });
            s.with(cx, |g| g.move_blocking = Some(on));
            on
        }
    }
}

/// `preventDefault` неотменяемого события касания (Blink `TouchEvent::preventDefault`).
pub(crate) fn prevent_ignored(type_: &str) {
    crate::top_navigation::console_error(
        crate::ConsoleSource::Intervention,
        format!(
            "Ignored attempt to cancel a {type_} event with cancelable=false, for example because scrolling is in progress and cannot be interrupted."
        ),
    );
}

/// Движение, ещё не ставшее прокруткой: порог, ось, `touch-action` (`GestureDetector`,
/// `GestureListenerImpl::OnScroll`). `eaten` — страница отменила `touchmove`. Возврат — первый
/// непустой сдвиг отдан прокрутке.
fn scroll_begin<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, s: Gc<'s, TouchState>, eaten: bool, now: Duration) -> bool {
    let spots: Vec<Spot> = s.contacts(cx).iter().map(|c| c.get(cx).spot.get(cx)).collect();
    let Some(focus) = s.focus(cx, &[]) else { return false };
    let path = |x: &Spot| (x.down.0 - x.at.0, x.down.1 - x.at.1);
    let g = s.gesture.get(cx);
    if g.dropped {
        return false;
    }
    if !g.beyond && !spots.iter().any(|x| path(x).0.hypot(path(x).1) > SLOP) {
        return false;
    }
    let still = (g.focus.0 - focus.0).abs() <= 0.1 && (g.focus.1 - focus.1).abs() <= 0.1;
    s.with(cx, |g| {
        g.beyond = true;
        g.tap = false;
        g.taps = 0;
        g.last_tap = None;
    });
    if still {
        return false;
    }
    // `ComputeFirstScrollDelta`: среднее путей точек за вычетом порога.
    let n = spots.len() as f64;
    let sum = spots.iter().map(|x| if n < 3.0 { without_slop(path(x)) } else { path(x) }).fold((0.0, 0.0), |a, d| (a.0 + d.0, a.1 + d.1));
    let first = (sum.0 / n, sum.1 / n);
    let diagonal = screen_diagonal(top);
    let delta = s.with(cx, |g| {
        g.focus = focus;
        if g.start_eaten || eaten {
            g.dropped = true;
            return None;
        }
        g.snap(path(&spots[0]));
        let delta = g.railed(first, diagonal);
        g.scrolling = true;
        g.moved = now;
        g.allowed = pan_allowed(g.pan, delta);
        Some(delta)
    });
    delta.is_some_and(|d| scroll(cx, top, s, d, spots[0].down))
}

/// Очередной сдвиг начатой прокрутки.
fn scroll_step<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, s: Gc<'s, TouchState>) -> bool {
    let Some(focus) = s.focus(cx, &[]) else { return false };
    let diagonal = screen_diagonal(top);
    let delta = s.with(cx, |g| {
        let raw = (g.focus.0 - focus.0, g.focus.1 - focus.1);
        g.focus = focus;
        g.railed(raw, diagonal)
    });
    let down = s.contacts(cx).first().map(|c| c.get(cx).spot.get(cx).down).unwrap_or(focus);
    scroll(cx, top, s, delta, down)
}

fn screen_diagonal(top: Gc<'_, Window>) -> f64 {
    top.profile().map_or(0.0, |p| {
        let s = crate::emulation::screen(p);
        f64::from(s.width).hypot(f64::from(s.height))
    })
}

/// Прокрутка касанием на `delta`: жест закреплён за первым прокрутчиком от точки нажатия `down`,
/// который сдвинулся, а если не сдвинулся никто — за первым прокручиваемым (cc
/// `InputHandler::FindNodeToLatch`). Возврат — сдвиг не пуст и разрешён `touch-action`.
fn scroll<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, s: Gc<'s, TouchState>, delta: (f64, f64), down: (f64, f64)) -> bool {
    let g = s.gesture.get(cx);
    let delta = (if g.pan & PAN_X != 0 { delta.0 } else { 0.0 }, if g.pan & PAN_Y != 0 { delta.1 } else { 0.0 });
    if !g.allowed || delta == (0.0, 0.0) {
        return false;
    }
    let moved = match s.scroller.get(cx) {
        Some(n) => scroll_node(cx, n, delta),
        None => latch(cx, top, s, delta, down),
    };
    if moved {
        s.with(cx, |g| g.consumed = true);
    }
    true
}

fn scroll_node<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, delta: (f64, f64)) -> bool {
    let (h, v) = pointer::user_scrollable(cx, n);
    let (dx, dy) = pointer::scrollable_axis_delta(delta, h, v);
    (dx != 0.0 || dy != 0.0) && crate::node_geometry::user_scroll(cx, n, dx, dy)
}

fn latch<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, s: Gc<'s, TouchState>, delta: (f64, f64), down: (f64, f64)) -> bool {
    let ((window, _, under), _) = pointer::descend(cx, top, down, down);
    let mut target = match under {
        Some(n) => n,
        None => window.document(cx),
    };
    let mut first = None;
    loop {
        for n in pointer::scroll_chain(cx, target) {
            let n = n.get(cx);
            let (h, v) = pointer::user_scrollable(cx, n);
            let (px, py) = pointer::overscroll_propagates(cx, n);
            if !h && !v && px && py {
                continue;
            }
            let moved = scroll_node(cx, n, delta);
            if moved || !pointer::can_propagate(delta, px, py) {
                s.scroller.set(cx, Some(n));
                return moved;
            }
            first.get_or_insert_with(|| Root::new(n));
        }
        let Some(owner) = window_of_node(cx, target).and_then(|w| frame_geometry::owner(cx, w)) else { break };
        target = owner;
    }
    let first = first.map(|n| n.get(cx));
    s.scroller.set(cx, first);
    false
}

/// Элемент или предок отвечает на тап (Blink `touch_adjustment::NodeRespondsToTapGesture`).
fn responds<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) -> bool {
    let types = ["click", "mousedown", "mouseup", "dblclick", "auxclick", "mousemove", "mouseover", "mouseout"];
    let mut cur = Some(target);
    while let Some(n) = cur {
        if n.is_element() && !crate::html_element::is_disabled_form_control(cx, n) {
            let link = (n.is_html_element("a") || n.is_html_element("area")) && n.attribute(cx, "href").is_some();
            if link
                || n.is_html_element("label")
                || n.is_html_element("summary")
                || types.iter().any(|t| events::node_has_listener(cx, n, t, false))
                || crate::small_members::is_editable_or_editing_host(cx, n)
                || crate::text_edit::is_editable(cx, n)
                || (!n.is_html_element("iframe") && crate::focus::focusable(cx, n))
            {
                return true;
            }
        }
        cur = crate::flat_tree::parent(cx, n);
    }
    false
}

/// Тап: совместимые события мыши и `click` (Blink `GestureManager::HandleGestureTap`).
fn tap<'s>(
    cx: &mut Scope<'s, '_>,
    top: Gc<'s, Window>,
    s: Gc<'s, TouchState>,
    root: (f64, f64),
    count: i32,
    mods: u16,
    fields: Option<TouchFields>,
) {
    // Точка тапа целая: у элемента, отвечающего на тап, — ближайшая (`touch_adjustment`), иначе —
    // без дробной части.
    let ((_, _, under), _) = pointer::descend(cx, top, root, root);
    let half = if under.is_some_and(|u| responds(cx, u)) { 0.5 } else { 0.0 };
    let root = ((root.0 + half).floor(), (root.1 + half).floor());
    let ((window, _, target), _) = pointer::descend(cx, top, root, root);
    let Some(target) = target else { return };
    let doc = window.document(cx);
    let g = s.gesture.get(cx);
    show_press(cx, s, window, target);
    let ctx = |cx: &mut Scope<'s, '_>, buttons: u16, count: i32| {
        let (x, y) = point_in(cx, window, root);
        let screen = pointer::screen_point(cx, top, root);
        let input = MouseInput {
            action: if buttons == 0 { MouseAction::Up } else { MouseAction::Down },
            x: x.floor(),
            y: y.floor(),
            button: MouseButton::Left,
            buttons,
            click_count: count,
            modifiers: mods,
            force: None,
        };
        let mut c = pointer::context(cx, window, &input, screen, (0, 0));
        c.touch = fields;
        c
    };
    enter_frames(cx, window, root, mods);
    let at = |cx: &mut Scope<'s, '_>, c: &Ctx| pointer::hit(cx, doc, c.input.x, c.input.y);
    if !g.no_mouse {
        let c = ctx(cx, 0, 0);
        pointer::mouse_under(cx, &c, doc, Some(target));
        fire(cx, &c, mouse_spec("mousemove", 0, 0), target, None);
    }
    let c = ctx(cx, 1, count);
    let tapped = at(cx, &c);
    crate::user_activation::notify(cx, window);
    doc.ensure_rare(cx).mouse_down.set(cx, tapped);
    if let Some(t) = tapped.filter(|_| !g.no_mouse) {
        mouse_down(cx, &c, doc, t);
    }
    // `kGestureTap`: касание снова открыло тот же список, что закрыло, — он закрывается.
    let reopened = pointer::page_popup(cx, top);
    if let Some(p) = s.popup.get(cx).filter(|_| same(s.popup.get(cx), reopened)) {
        crate::select_type::hide_popup(cx, p);
    }
    s.popup.set(cx, None);
    let c = ctx(cx, 0, count);
    let up = at(cx, &c);
    let mut up_ok = !g.no_mouse;
    if let Some(u) = up.filter(|_| !g.no_mouse) {
        pointer::mouse_under(cx, &c, doc, Some(u));
        up_ok = fire(cx, &c, Spec { cut: true, ..mouse_spec("mouseup", 0, count) }, u, None);
        if up_ok {
            crate::select_type::mouse_up(cx, u);
        }
    }
    if let (Some(t), Some(u)) = (tapped, up)
        && pointer::connected(cx, t)
        && let Some(click) = pointer::common_ancestor(cx, t, u)
    {
        crate::top_layer::light_dismiss_for_click(cx, doc);
        pointer::mouse_under(cx, &c, doc, Some(click));
        fire(cx, &c, Spec { kind: EventKind::Pointer, cut: true, ..mouse_spec("click", 0, count) }, click, None);
        if count == 2 {
            fire(cx, &c, Spec { cut: true, ..mouse_spec("dblclick", 0, 2) }, click, None);
        }
    }
    doc.ensure_rare(cx).mouse_down.set(cx, None);
    if up_ok {
        let u = up.filter(|&u| pointer::connected(cx, u));
        crate::mouse_select::release(cx, doc, u, c.input.x, c.input.y, false);
    }
}

/// `mousedown` тапа, фокус и выделение.
fn mouse_down<'s>(cx: &mut Scope<'s, '_>, c: &Ctx, doc: Gc<'s, Node>, target: Gc<'s, Node>) {
    let input = c.input;
    pointer::mouse_under(cx, c, doc, Some(target));
    let mut ok = fire(cx, c, Spec { cut: true, ..mouse_spec("mousedown", 0, input.click_count) }, target, None);
    if ok && crate::select_type::mouse_down(cx, target, true, input.modifiers) {
        ok = false;
    }
    crate::mouse_select::initialize(cx, doc);
    if !ok {
        return;
    }
    let before = crate::mouse_select::before_focus(cx, doc, target);
    pointer::mouse_focus(cx, doc, target);
    if let Some(before) = before {
        crate::mouse_select::after_focus(cx, doc, target, before);
    }
    if pointer::connected(cx, target) {
        let (shift, alt) = (input.modifiers & SHIFT != 0, input.modifiers & ALT != 0);
        crate::mouse_select::press(cx, doc, target, input.x, input.y, true, input.click_count, shift, alt);
    }
}

/// События границ мыши владельцам кадров на пути к `window` (Blink `EventHandler::
/// UpdateGestureTargetNodeForMouseEvent`): кадр, где мышь была прежде, она покидает.
fn enter_frames<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, root: (f64, f64), mods: u16) {
    for (w, owner) in frames_to(cx, window) {
        let w = w.get(cx);
        let owner = owner.map(|o| o.get(cx));
        let last = w.frames_state(cx).and_then(|f| f.mouse_frame.get(cx));
        if let Some(l) = last.filter(|_| !same(last, owner)) {
            leave_frame(cx, l, root, mods);
        }
        if last.is_some() || owner.is_some() {
            Window::ensure_frames(w, cx).mouse_frame.set(cx, owner);
        }
        if let Some(o) = owner {
            let doc = w.document(cx);
            let c = frame_ctx(cx, w, root, mods);
            pointer::mouse_under(cx, &c, doc, Some(o));
        }
    }
}

fn leave_frame<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>, root: (f64, f64), mods: u16) {
    let Some(w) = frames::content_window(cx, owner) else { return };
    if let Some(f) = w.frames_state(cx)
        && let Some(inner) = f.mouse_frame.get(cx)
    {
        f.mouse_frame.set(cx, None);
        leave_frame(cx, inner, root, mods);
    }
    let doc = w.document(cx);
    let c = frame_ctx(cx, w, root, mods);
    pointer::mouse_under(cx, &c, doc, None);
}

/// Поля событий границ мыши в окне `w`.
fn frame_ctx<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, root: (f64, f64), mods: u16) -> Ctx {
    let (x, y) = point_in(cx, w, root);
    let input = MouseInput {
        action: MouseAction::Move,
        x: x.floor(),
        y: y.floor(),
        button: MouseButton::Left,
        buttons: 0,
        click_count: 0,
        modifiers: mods,
        force: None,
    };
    let screen = pointer::screen_point(cx, w, (x, y));
    pointer::context(cx, w, &input, screen, (0, 0))
}

/// `:hover` и `:active` под тапом (`kGestureShowPress`); `:active` снимается через [`MIN_ACTIVE`].
fn show_press<'s>(cx: &mut Scope<'s, '_>, s: Gc<'s, TouchState>, window: Gc<'s, Window>, target: Gc<'s, Node>) {
    let press = s.with(cx, |g| {
        g.press = g.press.wrapping_add(1);
        g.press
    });
    let frames = frames_to(cx, window);
    for (w, owner) in &frames {
        let w = w.get(cx);
        let n = owner.as_ref().map_or(target, |o| o.get(cx));
        // Прежняя цепочка `:active` снимается, чтобы новая встала на своё место.
        crate::user_state::touched(cx, w, false, Some(n));
        crate::user_state::touched(cx, w, true, Some(n));
    }
    let s = Root::new(s);
    event_loop::post_delayed_task(cx, TaskSource::UserInteraction, MIN_ACTIVE, move |cx| {
        if s.get(cx).gesture.get(cx).press == press {
            for (w, _) in &frames {
                let w = w.get(cx);
                crate::user_state::press_over(cx, w);
            }
        }
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_action_directions() {
        assert_eq!(parse_pan("auto"), PAN);
        assert_eq!(parse_pan("none"), 0);
        assert_eq!(parse_pan("pan-x pinch-zoom"), PAN_X);
        assert!(pan_allowed(PAN_Y, (3.0, 10.0)));
        assert!(!pan_allowed(PAN_Y, (10.0, 3.0)));
        assert!(pan_allowed(PAN_Y, (10.0, 10.0)));
        assert!(!pan_allowed(PAN_UP, (0.0, 10.0)));
        assert!(pan_allowed(0, (0.0, 0.0)));
    }

    /// Наклонное движение держится оси, пока поперечный сдвиг в пределах канала.
    #[test]
    fn scroll_keeps_axis() {
        let mut g = Gesture::new();
        g.snap((2.0, 30.0));
        assert_eq!(g.rail, Rail::Vertical);
        assert_eq!(g.railed((2.0, 15.0), 800.0), (0.0, 15.0));
        assert_eq!(g.railed((60.0, 1.0), 800.0), (60.0, 1.0));
        assert_eq!(g.railed((1.0, 1.0), 800.0), (1.0, 1.0));
    }

    #[test]
    fn slop_is_removed_once() {
        assert_eq!(without_slop((0.0, 10.0)), (0.0, 0.0));
        let (x, y) = without_slop((0.0, 50.0));
        assert!(x == 0.0 && (y - 34.95).abs() < 1e-9);
    }
}
