// Copyright 2020 The Chromium Authors
//
// Use of this source code is governed by a BSD-style license that can be
// found in the Chromium LICENSE file (third_party/chromium-data/LICENSE).
//
// Цель и цепочка прокрутки колеса перенесены из Chromium 157.0.8103.78,
// cc/input/input_handler.cc (InputHandler::ScrollBegin, HitTestScrollNode, FindNodeToLatch,
// CanPropagate); доставка мыши и колеса подкадрам — third_party/blink/renderer/core/input/
// event_handler.cc (EventHandler::HandleMousePressEvent, HandleMouseMoveOrLeaveEvent,
// HandleMouseReleaseEvent, GetMouseEventTarget, ReleaseMouseCaptureFromCurrentFrame),
// mouse_wheel_event_manager.cc (MouseWheelEventManager::HandleWheelEvent).

//! Доверенный ввод мыши (ADR 015 п. 1–2): сырое событие устройства в координатах окна →
//! цель проверкой попадания ([`crate::style::elements_at_point`], та же, что у
//! `elementFromPoint`) → цепочка событий DOM, как у Blink 157 (`PointerEventManager::
//! SendMousePointerEvent`, `MouseEventManager`, `BoundaryEventDispatcher`,
//! `WebFrameWidgetImpl::HandleMouseDown`/`HandleMouseUp`). События создаёт движок —
//! `isTrusted` по построению; действия по умолчанию `click` — общая рассылка
//! ([`crate::activation`]). Шум и расписание — не здесь (ADR 016, крейт `input`).
//! Точка в блоке содержимого `iframe` — событие документу кадра в его координатах
//! ([`crate::frame_geometry`]), экранная точка общая; нажатие в кадре захватывает мышь кадром до
//! отпускания, уход из кадра снимает его `:hover` с событиями границ.

use crate::{Dom, Window};
use crate::events::{self, Event, EventKind, PointerData, Target, UiData};
use crate::node::{Node, window_of};
use crate::{frame_geometry, frames, submission};
use untra_bindings::EventInit;
use untra_js::{Gc, Root, Scope};
use untra_layout::{Child, ScrolledArea};

/// Биты модификаторов [`MouseInput::modifiers`].
pub const MOD_CTRL: u16 = crate::ui_events::CTRL;
pub const MOD_SHIFT: u16 = crate::ui_events::SHIFT;
pub const MOD_ALT: u16 = crate::ui_events::ALT;
pub const MOD_META: u16 = crate::ui_events::META;

/// Кнопка мыши события (`WebPointerProperties::Button`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    None,
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

impl MouseButton {
    /// `MouseEvent.button` (без кнопки — -1).
    pub(crate) fn code(self) -> i16 {
        match self {
            MouseButton::None => -1,
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            MouseButton::Back => 3,
            MouseButton::Forward => 4,
        }
    }

    /// Бит кнопки в `buttons`.
    pub fn bit(self) -> u16 {
        match self {
            MouseButton::None => 0,
            MouseButton::Left => 1,
            MouseButton::Right => 2,
            MouseButton::Middle => 4,
            MouseButton::Back => 8,
            MouseButton::Forward => 16,
        }
    }
}

/// Вид сырого события мыши.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Move,
    Down,
    Up,
}

/// Сырое событие мыши (CDP `Input.dispatchMouseEvent`, ADR 015 п. 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MouseInput {
    pub action: MouseAction,
    /// Точка в координатах окна просмотра, CSS px.
    pub x: f64,
    pub y: f64,
    pub button: MouseButton,
    /// Нажатые кнопки во время события (биты [`MouseButton::bit`]): у нажатия — с этой
    /// кнопкой, у отпускания — без неё.
    pub buttons: u16,
    /// Номер щелчка серии (`detail` у `mousedown`/`mouseup`/`click`; 2 — ещё `dblclick`).
    pub click_count: i32,
    /// Биты `MOD_*`.
    pub modifiers: u16,
    /// Сила нажатия (`pressure` при нажатых кнопках); `None` — неизвестна (0.5).
    pub force: Option<f32>,
}

/// Сырое событие колеса мыши (CDP `Input.dispatchMouseEvent` `mouseWheel`, Blink
/// `WebMouseWheelEvent`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelInput {
    /// Точка в координатах окна просмотра, CSS px.
    pub x: f64,
    pub y: f64,
    /// Прокрутка в CSS px со знаком DOM (`deltaX`/`deltaY`: вправо и вниз — больше нуля).
    pub delta_x: f64,
    pub delta_y: f64,
    /// Blink `wheel_ticks_x`/`wheel_ticks_y`: щелчки колеса (влево и вверх — больше нуля);
    /// 0 — без щелчков (`wheelDelta` 0).
    pub ticks_x: f64,
    pub ticks_y: f64,
    /// Нажатые кнопки (биты [`MouseButton::bit`]).
    pub buttons: u16,
    /// Биты `MOD_*`.
    pub modifiers: u16,
}

/// Доставляет сырое событие колеса `input` окну `window` (Blink `WheelEventManager::
/// HandleWheelEvent`): `wheel` у элемента под точкой; не отменено — прокрутка ближайшего
/// предка того, что под точкой, который прокручивается в эту сторону (цепочка прокрутки, из кадра —
/// дальше в документ его владельца). Точка над содержимым кадра — событие только его документу.
/// Возврат — сдвинулся ли какой-нибудь контейнер (для замкнутого контура вызывающего).
pub fn dispatch_wheel<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, input: &WheelInput) -> bool {
    let at = (input.x, input.y);
    let screen = screen_point(cx, top, at);
    let Some((window, point, target)) = wheel_target(cx, top, at) else { return false };
    // `WebMouseWheelEvent::IsCancelable`: браузер шлёт событие блокирующим, только если
    // страница вешала не пассивный слушатель (`kWheelEventBlocking`).
    let types = ["wheel", "mousewheel"];
    // Область блокирующих слушателей — у объектов раскладки (`InsideBlockingWheelEventHandler`
    // от родителя, pre_paint_tree_walk.cc:271-285) и проверяется составителем по точке
    // (`HasBlockingWheelEventHandlerAt`, input_handler_proxy.cc:1167-1173): предки по плоскому
    // дереву (через хозяина тени), но только узлы с боксом (`HasBlockingEventHandlerHelper` —
    // `LayoutObject::GetNode`, у `LayoutView` — ещё окно; pre_paint_tree_walk.cc:233-245). У корня
    // тени, `slot` и `display: contents` объекта раскладки нет: их слушатель область не даёт
    // (`EventHandlerRegistry::NotifyHandlersChanged` метит только `GetLayoutObject`,
    // event_handler_registry.cc:309-321). В документ кадра область переходит от владельца
    // (`PrePaintTreeWalkContext::ResetForNewFrame` её не сбрасывает, pre_paint_tree_walk.h:55-86).
    let blocking = blocking_at(cx, window, target, &types);
    // Неблокирующее событие приходит странице с кадром: прокрутка составителя (`cc`) уже
    // применена, событие ставится в очередь кадра (`MainThreadEventQueue::IsRafAlignedEvent`).
    // Блокирующее — до прокрутки, отмена её запрещает. Цель и смещение — после прокрутки.
    // Прокрутка по Shift без горизонтального сдвига идёт по горизонтали (`WebMouseWheelEvent::
    // GetPlatformSpecificDefaultEventAction`, `kScrollHorizontal`); поля события не
    // меняются. Chrome 157 linux по CDP: Shift + deltaY 100 — scrollX +100; deltaX 30 + deltaY 100 — обе
    // оси без перестановки.
    let delta = if input.modifiers & MOD_SHIFT != 0 && input.delta_x == 0.0 {
        (input.delta_y, 0.0)
    } else {
        (input.delta_x, input.delta_y)
    };
    let moved = !blocking && scroll_frames(cx, target, delta);
    let (window, (x, y), target) =
        if moved { wheel_target(cx, top, at) } else { None }.unwrap_or((window, point, target));
    let (sx, sy) = crate::style::window_scroll(cx, window);
    // `GetMouseEventInitForWheel`: всплывает, `composed`; кнопка — `kNoButton` (-1).
    let init = EventInit { bubbles: true, cancelable: blocking, composed: true };
    let e = Event::new(cx, EventKind::Wheel, "wheel".to_string(), &init, true);
    let scroll = (f64::from(sx), f64::from(sy));
    let offset = match crate::style::padding_origin(cx, target) {
        Some((ox, oy)) => (x - ox, y - oy),
        None => (x + scroll.0, y + scroll.1),
    };
    // `WheelEvent(const WebMouseWheelEvent&, LocalDOMWindow&)`: `wheelDelta` — щелчки × 120 (целое
    // с отбрасыванием дробной части); деление на `devicePixelRatio` снимает умножение щелчков
    // браузером на тот же масштаб. Chrome 157, `--force-device-scale-factor=2`: -120 на щелчок.
    let tick = |t: f64| (t * 120.0) as i32;
    e.set_ui(
        cx,
        UiData {
            mods: input.modifiers,
            screen_x: screen.0,
            screen_y: screen.1,
            client_x: x,
            client_y: y,
            scroll_x: scroll.0,
            scroll_y: scroll.1,
            offset: Some(offset),
            button: -1,
            buttons: input.buttons,
            wheel: events::WheelData {
                delta_x: input.delta_x,
                delta_y: input.delta_y,
                delta_z: 0.0,
                delta_mode: 0,
                wheel_delta_x: tick(input.ticks_x),
                wheel_delta_y: tick(input.ticks_y),
            },
            ..UiData::default()
        },
    );
    e.set_view(cx, Some(window));
    let allowed = events::dispatch(cx, Target::Node(target), e, None);
    if !(blocking && allowed) {
        return moved;
    }
    // Неотменённое блокирующее событие: жест прокрутки начинает составитель, и цель прокрутки он
    // ищет сам, заново по точке, а не по цели `wheel` (cc `InputHandler::ScrollBegin` →
    // `HitTestScrollNode` → `FindNodeToLatch`, cc/input/input_handler.cc:242,263): слушатель мог
    // снять или сдвинуть цель. Под точкой ничего прокручиваемого — окно (:1886-1897); точка над
    // полосой корня — тоже окно (цепочка от документа).
    let ((window, _, under), _) = descend(cx, top, at, floored(at));
    let under = match under {
        Some(n) => n,
        None => window.document(cx),
    };
    scroll_frames(cx, under, delta)
}

/// Область блокирующих слушателей `types` накрывает `target` окна `window` (см. [`dispatch_wheel`]).
pub(crate) fn blocking_at<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, target: Gc<'s, Node>, types: &[&str]) -> bool {
    let mut cur = Some((window, target));
    while let Some((w, t)) = cur {
        let doc = w.document(cx);
        if events::has_blocking_listener(cx, Target::Window(w), types)
            || events::has_blocking_listener(cx, Target::Node(doc), types)
        {
            return true;
        }
        let mut node = Some(t);
        while let Some(n) = node {
            if events::has_blocking_listener(cx, Target::Node(n), types) && has_box(cx, n) {
                return true;
            }
            node = crate::flat_tree::parent(cx, n);
        }
        cur = w.parent_window(cx).zip(frame_geometry::owner(cx, w));
    }
    false
}

/// Услышит ли кто-нибудь колесо в точке (`x`, `y`) окна `top`: есть слушатель `wheel`/`mousewheel`, хотя бы
/// пассивный, у цели, её предков (и корней тени), документа или окна. Для вызывающего, который решает, крутить ли дальше.
pub fn wheel_heard<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, x: f64, y: f64) -> bool {
    let Some((window, _, target)) = wheel_target(cx, top, (x, y)) else { return false };
    let hears = |cx: &mut Scope<'s, '_>, t: Target<'s>| {
        t.listeners_opt(cx).is_some_and(|l| ["wheel", "mousewheel"].iter().any(|ty| events::has_listener(cx, &l, ty)))
    };
    let doc = window.document(cx);
    if hears(cx, Target::Window(window)) || hears(cx, Target::Node(doc)) {
        return true;
    }
    let mut node = Some(target);
    while let Some(n) = node {
        // Корня тени в плоском дереве нет: он — родитель по дереву.
        if hears(cx, Target::Node(n)) || n.parent(cx).is_some_and(|p| hears(cx, Target::Node(p))) {
            return true;
        }
        node = crate::flat_tree::parent(cx, n);
    }
    false
}

/// Окно кадра, точка в нём и что под ней.
pub(crate) type Under<'s, T> = (Gc<'s, Window>, (f64, f64), T);

/// Целые координаты, по которым ищется цель колеса (Blink `MouseWheelEventManager::FindTargetNode`:
/// `ToFlooredPoint` в корневом кадре); поля события — от исходной точки.
fn floored(at: (f64, f64)) -> (f64, f64) {
    (at.0.floor(), at.1.floor())
}

/// Окно, точка в нём и цель `wheel` под точкой `at` окна `top`.
fn wheel_target<'s>(
    cx: &mut Scope<'s, '_>,
    top: Gc<'s, Window>,
    at: (f64, f64),
) -> Option<Under<'s, Gc<'s, Node>>> {
    let ((window, point, target), probe) = descend(cx, top, at, floored(at));
    if let Some(t) = target {
        return Some((window, point, t));
    }
    // Над полосой прокрутки корня проверка попадания узла не даёт; цель — корневой элемент, событие
    // шлётся и прокручивает документ. Chrome 157 linux по CDP (окно 800×600, `clientWidth` 785):
    // `mouseWheel` в x=795 — `wheel` у HTML, `clientX` 795, документ прокручен.
    let doc = window.document(cx);
    if !crate::style::point_over_root_scrollbar(cx, doc, probe.0, probe.1) {
        return None;
    }
    Some((window, point, crate::document::document_element(cx, doc)?))
}

/// Самое глубокое окно кадра под точкой `at` окна `top`, точка в нём и элемент под ней (Blink
/// `EventHandler::HitTestResultAtLocation` с `kAllowChildFrameContent`). Попадание проверяется в
/// точке `probe`; вторая часть возврата — она же в найденном окне.
pub(crate) fn descend<'s>(
    cx: &mut Scope<'s, '_>,
    top: Gc<'s, Window>,
    at: (f64, f64),
    probe: (f64, f64),
) -> (Under<'s, Option<Gc<'s, Node>>>, (f64, f64)) {
    let (mut window, mut at, mut probe) = (top, at, probe);
    loop {
        let doc = window.document(cx);
        let hits = crate::style::elements_at_mouse(cx, doc, probe.0, probe.1);
        let target = hits.and_then(|h| top_hit(cx, doc, &h));
        let Some((o, (w, p))) = target.and_then(|t| Some((t, subframe(cx, t, false, probe)?))) else {
            return ((window, at, target), probe);
        };
        at = frame_geometry::from_parent(cx, o, at).unwrap_or(p);
        (window, probe) = (w, p);
    }
}

/// Окно кадра владельца `target` и точка в нём для точки `at` окна владельца (Blink
/// `event_handling_util::GetTargetSubframe`): точка — в блоке содержимого, у захватившего мышь
/// (`captured`) — любая. Не владелец кадра — `None`.
fn subframe<'s>(
    cx: &mut Scope<'s, '_>,
    target: Gc<'s, Node>,
    captured: bool,
    at: (f64, f64),
) -> Option<(Gc<'s, Window>, (f64, f64))> {
    let w = frames::content_window(cx, target)?;
    let p = if captured { frame_geometry::from_parent(cx, target, at) } else { frame_geometry::inside(cx, target, at) }?;
    Some((w, p))
}

/// Точка окна `w` на экране: начало окна просмотра страницы и точка в нём.
pub(crate) fn screen_point<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, at: (f64, f64)) -> (f64, f64) {
    let top = submission::top(cx, w);
    let origin = top.viewport_screen_origin().unwrap_or((0.0, 0.0));
    let (x, y) = frame_geometry::to_root(cx, w, at);
    (origin.0 + x, origin.1 + y)
}

/// `select` открытого выпадающего списка страницы — в документе любого её кадра (Blink
/// `WebViewImpl::GetPagePopup`: список один на страницу).
pub(crate) fn page_popup<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<Gc<'s, Node>> {
    let top = submission::top(cx, w);
    let mut cur = Some(top);
    while let Some(w) = cur {
        let doc = w.document(cx);
        let select = crate::select_type::open_popup(cx, doc);
        if select.is_some() {
            return select;
        }
        cur = submission::next_frame(cx, w, top);
    }
    None
}

/// [`wheel_scroll`] от `target`, а если его документ жест не взял — от владельца кадра в документе
/// родителя и так до верхнего уровня (узлы прокрутки всех кадров — одно дерево `cc::ScrollTree`).
fn scroll_frames<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, delta: (f64, f64)) -> bool {
    let mut target = target;
    loop {
        match wheel_scroll(cx, target, delta) {
            Latch::Moved => return true,
            Latch::Held => return false,
            Latch::None => {}
        }
        let doc = if target.is_document() { Some(target) } else { Node::owner_document(target, cx) };
        let Some(owner) = doc.and_then(|d| window_of(cx, d)).and_then(|w| frame_geometry::owner(cx, w)) else {
            return false;
        };
        target = owner;
    }
}

/// Чем кончился поиск прокрутчика в документе ([`wheel_scroll`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Latch {
    /// Смещение изменилось.
    Moved,
    /// Жест защёлкнут на несдвинувшемся (`overscroll-behavior`).
    Held,
    /// Ни один не подошёл.
    None,
}

/// Прокрутка по умолчанию (жест прокрутки браузера, cc `InputHandler::FindNodeToLatch`,
/// cc/input/input_handler.cc:2337-2390): первый по цепочке прокрутки контейнер, который
/// пользователь может прокрутить и смещение которого изменилось. Как Blink
/// `ScrollableArea::UserScroll`, сдвиг по оси без `UserInputScrollable` отбрасывается —
/// у наклонной прокрутки каждая ось проверяется отдельно. Контейнер с `overscroll-behavior` не
/// `auto`/`chain` по оси сдвига (`CanPropagate`, :2332-2335) цепочку обрывает: жест защёлкнут на
/// нём, даже если он сам не сдвинулся; без прокрутки пользователем и с `auto` на обеих осях он
/// пропускается (:2357-2366). Окно — конец цепочки документа (`Viewport::ShouldScroll`, :2346-2352).
fn wheel_scroll<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, delta: (f64, f64)) -> Latch {
    for n in scroll_chain(cx, target) {
        let n = n.get(cx);
        let (h, v) = user_scrollable(cx, n);
        let (px, py) = overscroll_propagates(cx, n);
        if !h && !v && px && py {
            continue;
        }
        let (dx, dy) = scrollable_axis_delta(delta, h, v);
        if (dx != 0.0 || dy != 0.0) && crate::node_geometry::user_scroll(cx, n, dx, dy) {
            return Latch::Moved;
        }
        if !can_propagate(delta, px, py) {
            return Latch::Held;
        }
    }
    Latch::None
}

/// cc `OverscrollBehavior::PropagatesXScroll`/`PropagatesYScroll` (cc/input/overscroll_behavior.h:
/// 38-43): `overscroll-behavior-x`/`-y` элемента — `auto` или `chain`.
pub(crate) fn overscroll_propagates<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> (bool, bool) {
    let style = crate::style::computed_style(cx, el);
    let axis = |prop: &str| style.as_ref().and_then(|v| v.value(prop)).is_none_or(|o| o == "auto" || o == "chain");
    (axis("overscroll-behavior-x"), axis("overscroll-behavior-y"))
}

/// cc `InputHandler::CanPropagate` (input_handler.cc:2332-2335): сдвиг по оси уходит дальше по
/// цепочке, только если ось его пропускает.
pub(crate) fn can_propagate(delta: (f64, f64), x: bool, y: bool) -> bool {
    (delta.0 == 0.0 || x) && (delta.1 == 0.0 || y)
}

/// У узла есть объект раскладки (бокс элемента; у документа — `LayoutView`).
pub(crate) fn has_box<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    n.is_document() || crate::style::element_layout(cx, n, |l, _, _, i| l.border_box(i).is_some()) == Some(true)
}

/// Цепочка прокрутки от цели колеса (Blink `ScrollManager::RecomputeScrollChain`): бокс цели,
/// если он контейнер прокрутки, затем контейнеры прокрутки по содержащим блокам раскладки
/// (`LayoutBox::ContainingBlock`, через тень — раскладка идёт по плоскому дереву; бокс, вырвавшийся
/// из `overflow`-предка, не его содержащего блока, этот предок не крутит), в конце — элемент
/// прокрутки документа (окно; `fixed` без контейнера прокрутки — тоже окно, его содержащий блок —
/// `LayoutView`). Цель — результат проверки попадания в точке колеса (cc `HitTestScrollNode`,
/// cc/input/input_handler.cc:1831-1897); документ или элемент без бокса — сразу окно: точка не
/// попала ни в один прокрутчик, составитель берёт узел окна (`InnerViewportScrollNode`, :1891-1893).
pub(crate) fn scroll_chain<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) -> Vec<Root<Node>> {
    let Some(doc) = Node::owner_document(target, cx).or_else(|| target.is_document().then_some(target)) else {
        return Vec::new();
    };
    let start = if target.is_element() { Some(target) } else { crate::document::document_element(cx, doc) };
    let Some(start) = start else { return Vec::new() };
    let indices = crate::style::element_layout(cx, start, |l, tree, _, i| {
        let mut chain = Vec::new();
        if l.is_scroll_container(i) {
            chain.push(i);
        }
        let mut cur = i;
        while let Some(ScrolledArea::Element(next)) = l.scroll_area(Child::Element(cur)) {
            chain.push(next);
            cur = next;
        }
        chain.extend(l.scrolling_element(tree).filter(|s| !chain.contains(s)));
        chain
    });
    let Some(indices) = indices else {
        return crate::node_geometry::scrolling_element(cx, doc).map(Root::new).into_iter().collect();
    };
    indices.into_iter().filter_map(|i| crate::style::style_element(cx, doc, i).map(Root::new)).collect()
}

/// Верхний элемент под точкой окна просмотра (`elementFromPoint`, та же проверка попадания, что
/// у цели доверенного ввода): в окне без элемента — корень, вне окна — нет. Для замкнутого контура
/// вызывающего (ADR 016 п. 5).
pub fn hit_test<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, x: f64, y: f64) -> Option<Gc<'s, Node>> {
    let doc = window.document(cx);
    hit(cx, doc, x, y)
}

/// Размер окна просмотра (`innerWidth`, `innerHeight`) для вызывающего ввод: траектории не
/// выходят за окно, видимая часть цели — пересечение с ним. Нет профиля — `None`.
pub fn viewport_size<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) -> Option<(u32, u32)> {
    Window::viewport_size(window, cx)
}

/// Оси элемента (`x`, `y`), прокручиваемые пользователем: `overflow` не `hidden` и не `clip`
/// (Blink `ScrollableArea::UserInputScrollable`).
pub(crate) fn user_scrollable<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> (bool, bool) {
    let style = crate::style::computed_style(cx, el);
    let axis = |prop: &str| {
        style.as_ref().and_then(|v| v.value(prop)).is_none_or(|o| o != "hidden" && o != "clip")
    };
    (axis("overflow-x"), axis("overflow-y"))
}

/// Blink `ScrollableArea::UserScroll`: `scrollable_axis_delta` — сдвиг только по осям,
/// прокручиваемым пользователем.
pub(crate) fn scrollable_axis_delta(delta: (f64, f64), horizontal: bool, vertical: bool) -> (f64, f64) {
    (if horizontal { delta.0 } else { 0.0 }, if vertical { delta.1 } else { 0.0 })
}

/// Состояние указателя документа между событиями.
#[derive(Clone, Copy, Default)]
pub(crate) struct PointerState {
    /// Последняя точка указателя на экране (`movementX`); `None` — неизвестна.
    last: Option<(f64, f64)>,
    /// Blink `prevent_mouse_event_for_pointer_type_`: `pointerdown` отменён — совместимые
    /// события мыши не рассылаются до `pointerup` (или движения без кнопок).
    prevent_mouse: bool,
    /// Blink `PointerEventFactory::IsActiveButtonsState`: у последнего события мыши документа есть
    /// нажатая кнопка — захват возможен.
    active_buttons: bool,
    /// Blink `original_element_under_pointer_removed_` и `original_element_under_mouse_removed_`:
    /// элемент под указателем (под мышью) снят из дерева, вместо него — оставшийся предок
    /// ([`subtree_removed`]).
    pointer_removed: bool,
    mouse_removed: bool,
    /// Выделение мышью (`mouse_select.rs`).
    pub(crate) select: crate::mouse_select::MouseSelect,
}

/// Общее для событий одного сырого события.
#[derive(Clone, Copy)]
pub(crate) struct Ctx {
    pub(crate) input: MouseInput,
    pub(crate) screen: (f64, f64),
    pub(crate) scroll: (f64, f64),
    movement: (i32, i32),
    /// Событие — от касания ([`crate::touch::dispatch_touch`]): поля `PointerEvent` его точки.
    pub(crate) touch: Option<crate::touch::TouchFields>,
    /// Профиль — Windows (`contextmenu` при отпускании правой).
    windows: bool,
}

/// Какое событие и с какими полями.
#[derive(Clone, Copy)]
pub(crate) struct Spec<'a> {
    pub(crate) ty: &'a str,
    pub(crate) kind: EventKind,
    pub(crate) button: i16,
    pub(crate) detail: i32,
    /// Поля `PointerEvent` фабрики указателя (`pointerdown`, `pointermove`, границы).
    pub(crate) factory: bool,
    /// Путь обрывается на выключенном элементе управления (Blink
    /// `AdjustForDisabledFormControl`).
    pub(crate) cut: bool,
    /// `pointerId` 0 и пустой `pointerType` (`PointerEventFactory::kInvalidId`).
    pub(crate) no_pointer: bool,
}

/// Доставляет сырое событие мыши `input` окну `window`: точка — в его координатах. Цель — верхний
/// элемент под точкой (вне окна — нет цели, событий нет, кроме ухода указателя); над содержимым
/// кадра событие получает документ кадра.
pub fn dispatch_mouse<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, input: &MouseInput) {
    // Blink `NavigationPolicyFromCurrentEvent`: кнопка `kMouseUp` (`WebPointerProperties::Button`).
    let button = (input.action == MouseAction::Up).then(|| input.button.code());
    let _input = crate::top_navigation::InputScope::enter(crate::top_navigation::CurrentInput { button, mods: input.modifiers });
    let screen = screen_point(cx, window, (input.x, input.y));
    if input.action == MouseAction::Move {
        mouse_move(cx, window, input, screen, false);
        return;
    }
    // Blink `WebFrameWidgetImpl::HandleMouseDown`: нажатие левой сначала закрывает открытый
    // выпадающий список (`CancelPagePopup`).
    let cancelled = if input.action == MouseAction::Down && input.button == MouseButton::Left {
        page_popup(cx, window).inspect(|&s| crate::select_type::hide_popup(cx, s))
    } else {
        None
    };
    press(cx, window, input, screen, cancelled);
    // Blink `EventHandler::HandleMouseReleaseEvent`: кнопок больше нет — захват снят во всех кадрах.
    if input.action == MouseAction::Up && input.buttons == 0 {
        let top = submission::top(cx, window);
        release_capture(cx, top);
    }
}

/// Поля событий мыши документа окна `window`; `movement` — от прошлой точки указателя в нём.
pub(crate) fn context<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, input: &MouseInput, screen: (f64, f64), movement: (i32, i32)) -> Ctx {
    let os = window.profile().map(|p| p.meta.os.family);
    let (sx, sy) = crate::style::window_scroll(cx, window);
    Ctx {
        input: *input,
        screen,
        scroll: (f64::from(sx), f64::from(sy)),
        movement,
        touch: None,
        windows: os == Some(untra_profile::types::OsFamily::Windows),
    }
}

/// Запоминает точку указателя документа окна; возврат — сдвиг от прошлой (`movementX`/`Y`; Blink
/// `UpdateMouseMovementXY`, mouse_event_manager.cc:59: разность целых частей `PositionInScreen`, её
/// `TranslateAndScaleWebInputEvent` на масштаб устройства не умножает).
fn moved_to<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, input: &MouseInput, screen: (f64, f64)) -> (i32, i32) {
    let rare = window.document(cx).ensure_rare(cx);
    let mut state = rare.pointer.get(cx);
    state.active_buttons = input.buttons != 0;
    let last = state.last.replace(screen);
    rare.pointer.set(cx, state);
    last.map_or((0, 0), |last| {
        (screen.0 as i32 - last.0 as i32, screen.1 as i32 - last.1 as i32)
    })
}

/// Владелец кадра, захватившего мышь в документе окна `w` (Blink `capturing_subframe_element_` с
/// проверкой `SubframeForTargetNode`: у владельца без бокса захвата нет).
fn capturing<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<Gc<'s, Node>> {
    let owner = w.frames_state(cx)?.capturing.get(cx)?;
    frames::content_window(cx, owner)?;
    frame_geometry::has_box(cx, owner).then_some(owner)
}

/// Blink `EventHandler::ReleaseMouseCaptureFromCurrentFrame`: захват снят в окне и ниже.
fn release_capture<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let mut cur = Some(w);
    while let Some(w) = cur {
        let owner = capturing(cx, w);
        let doc = w.document(cx);
        crate::user_state::set_pending_capture(cx, doc, None);
        if let Some(f) = w.frames_state(cx) {
            f.capturing.set(cx, None);
        }
        cur = owner.and_then(|o| frames::content_window(cx, o));
    }
}

/// Движение мыши в окне кадра (Blink `EventHandler::HandleMouseMoveOrLeaveEvent`,
/// event_handler.cc:1072-1259): кадр, из которого мышь ушла, получает уход первым; у кадра под
/// точкой или захватившего мышь — события границ его владельцу, затем движение документу кадра, а
/// `pointermove`/`mousemove` этому документу не шлются. `fake` — поддельное движение
/// ([`fake_move`]).
fn mouse_move<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, input: &MouseInput, screen: (f64, f64), fake: bool) {
    let doc = window.document(cx);
    let at = (input.x, input.y);
    if !fake && input.button == MouseButton::None {
        release_capture(cx, window);
    }
    let captured = capturing(cx, window);
    let held = if captured.is_none() { crate::user_state::pending_capture(cx, doc) } else { None };
    let target = match captured.or(held) {
        Some(o) => Some(o),
        None => mouse_hit(cx, window, input),
    };
    let inner = match target {
        Some(t) if input.button == MouseButton::Left && !fake => {
            Some(crate::mouse_select::inner_node(cx, t, input.x, input.y))
        }
        _ => None,
    };
    crate::user_state::hit_tested(cx, window, input, target);
    // У `iframe`, захватившего указатель сам, движение остаётся документу владельца.
    let owner = target.filter(|&t| held.is_none() && subframe(cx, t, captured.is_some(), at).is_some());
    let last = window.frames_state(cx).and_then(|f| f.mouse_frame.get(cx));
    if let Some(last) = last.filter(|&l| !owner.is_some_and(|o| Gc::ptr_eq(o, l))) {
        leave_frame(cx, last, input, screen);
    }
    if let Some(f) = window.frames_state(cx) {
        f.mouse_frame.set(cx, owner);
    }
    // Точку запоминает и поддельное движение (Blink `PointerEventFactory::Create`, `SetLastPosition`).
    let movement = moved_to(cx, window, input, screen);
    let ctx = context(cx, window, input, screen, movement);
    // Blink `SendMouseAndPointerBoundaryEvents`: проход в кадр снимает запрет и при поддельном
    // движении, `SendMousePointerEvent` своему документу — только при настоящем.
    if input.buttons == 0 && (owner.is_some() || !fake) {
        set_prevent(cx, doc, false);
    }
    // Кнопку отпустили вне страницы: захват снят.
    if input.buttons == 0 && owner.is_none() && !fake {
        crate::user_state::set_pending_capture(cx, doc, None);
    }
    let receiver = position(cx, &ctx, doc, target);
    if let Some(o) = owner {
        // Обработчики событий границ могли снять кадр или сдвинуть владельца.
        if let Some(w) = frames::content_window(cx, o)
            && let Some((x, y)) = frame_geometry::from_parent(cx, o, at)
        {
            mouse_move(cx, w, &MouseInput { x, y, ..*input }, screen, fake);
        }
        return;
    }
    let Some(receiver) = receiver.filter(|_| !fake) else { return };
    fire(cx, &ctx, pointer_spec("pointermove", -1), receiver, None);
    if !prevented(cx, doc)
        && let Some(under) = under_mouse(cx, doc)
        && fire(cx, &ctx, mouse_spec("mousemove", input.button.code(), 0), under, None)
    {
        crate::range_input::mouse_move(cx, under, (input.x, input.y));
        if input.button == MouseButton::Left && input.buttons & MouseButton::Left.bit() != 0 {
            // Blink `ListBoxSelectType::DefaultEventHandler`: выбор протяжкой.
            crate::select_type::mouse_move(cx, under);
        }
    }
    // Blink `MouseEventManager::HandleMouseDraggedEvent`: после `mousemove` (и при его
    // отмене), только у движения с кнопкой события `Left` (у встраивающего — нажатая
    // кнопка; CDP `mouseMoved` с `button: none` выделение не тянет).
    if let Some((target, inner)) = target.zip(inner) {
        crate::mouse_select::drag(cx, doc, target, inner, input.x, input.y);
    }
}

/// Мышь ушла из кадра владельца `owner`; `input` — в координатах окна владельца (Blink
/// `EventHandler::HandleMouseLeaveEvent`, затем `SetLastMousePositionAsUnknown`): `:hover` снят без
/// проверки попадания, события границ — изнутри наружу.
fn leave_frame<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>, input: &MouseInput, screen: (f64, f64)) {
    let Some(window) = frames::content_window(cx, owner) else { return };
    let (x, y) = frame_geometry::from_parent(cx, owner, (input.x, input.y)).unwrap_or((input.x, input.y));
    let input = MouseInput { x, y, ..*input };
    crate::user_state::left(cx, window);
    if let Some(f) = window.frames_state(cx) {
        let last = f.mouse_frame.get(cx);
        f.mouse_frame.set(cx, None);
        if let Some(last) = last {
            leave_frame(cx, last, &input, screen);
        }
    }
    let ctx = context(cx, window, &input, screen, (0, 0));
    let doc = window.document(cx);
    if input.buttons == 0 {
        crate::user_state::set_pending_capture(cx, doc, None);
    }
    position(cx, &ctx, doc, None);
    // `PointerEventManager::RemoveLastMousePosition`: `movementX`/`Y` после возвращения — с нуля.
    let rare = doc.ensure_rare(cx);
    let mut state = rare.pointer.get(cx);
    state.active_buttons = input.buttons != 0;
    state.last = None;
    rare.pointer.set(cx, state);
}

/// Нажатие или отпускание кнопки в окне кадра (Blink `EventHandler::HandleMousePressEvent`,
/// event_handler.cc:859-1000, и `HandleMouseReleaseEvent`, :1262-1350). Над содержимым кадра
/// событие целиком у него: документ владельца получает только `:hover`/`:active`; после нажатия
/// кадр держит мышь до отпускания. `cancelled` — `select`, чей список закрыло это нажатие.
fn press<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, input: &MouseInput, screen: (f64, f64), cancelled: Option<Gc<'s, Node>>) {
    let doc = window.document(cx);
    let at = (input.x, input.y);
    let is_down = input.action == MouseAction::Down;
    // Blink `GetMouseEventTarget`: нажатие идёт по точке, захват прежней кнопки остаётся.
    let captured = if is_down { None } else { capturing(cx, window) };
    let held = if is_down || captured.is_some() { None } else { crate::user_state::pending_capture(cx, doc) };
    let target = match captured.or(held) {
        Some(o) => Some(o),
        None => mouse_hit(cx, window, input),
    };
    crate::user_state::hit_tested(cx, window, input, target);
    if held.is_none()
        && let Some(owner) = target
        && let Some((w, (x, y))) = subframe(cx, owner, captured.is_some(), at)
    {
        if is_down {
            // `MouseEventManager::InvalidateClick`.
            doc.ensure_rare(cx).mouse_down.set(cx, None);
        }
        press(cx, w, &MouseInput { x, y, ..*input }, screen, cancelled);
        if is_down && crate::user_state::pressed(window) {
            Window::ensure_frames(window, cx).capturing.set(cx, Some(owner));
        }
        return;
    }
    if is_down {
        // Blink `SetMouseDownElement` — до событий границ и `pointerdown`: их обработчик мог снять
        // узел, тогда `click` не будет.
        doc.ensure_rare(cx).mouse_down.set(cx, target);
    }
    moved_to(cx, window, input, screen);
    let ctx = context(cx, window, input, screen, (0, 0));
    let target = position(cx, &ctx, doc, target);
    if !is_down {
        if let Some(target) = target {
            up(cx, window, &ctx, doc, target);
        }
        // Blink `HandleMouseReleaseEventUpdateStates` → `InvalidateClick`: второе отпускание (и
        // отпускание другой кнопки аккорда) без своего нажатия `click` не даёт.
        doc.ensure_rare(cx).mouse_down.set(cx, None);
        return;
    }
    let Some(target) = target else { return };
    // Blink `EventHandler::HandleMousePressEvent`: активация пользователя до `pointerdown`.
    crate::user_activation::notify(cx, window);
    down(cx, &ctx, doc, target);
    if let Some(s) = cancelled {
        // Нажатие открыло тот же список, что закрыло, — он закрывается.
        crate::select_type::hide_popup(cx, s);
    }
}

/// Поддельное движение мыши в последнюю известную точку `(x, y)` окна верхнего уровня, в кадре под
/// точкой — его документу (Blink `MouseEventManager::
/// RecomputeMouseHoverStateIfNeeded`, mouse_event_manager.cc:415-429): `kMouseMove` с
/// `kRelativeMotionEvent`; мышь нажата — кнопка `kLeft` и `kLeftButtonDown`, иначе без кнопки;
/// модификаторы — `KeyboardEventManager::GetCurrentModifierState` (0, keyboard_event_manager.cc:693-696).
/// Путь `EventHandler::HandleMouseMoveOrLeaveEvent` (event_handler.cc:1072-1259): проверка
/// попадания ставит `:hover`/`:active` (`kMove`, при нажатой — `kActive`), затем события границ
/// указателя и мыши, как у настоящего движения (`ProcessCaptureAndPositionOfPointerEvent`,
/// pointer_event_manager.cc:1150-1155). Сами `pointermove`/`mousemove` не шлются (:1157-1159),
/// `prevent_mouse_event_for_pointer_type_` не сбрасывается (:1141), выделение протяжкой не
/// тянется (`kHandledSuppressed` — без `HandleMouseDraggedEvent`, event_handler.cc:1248-1256).
pub(crate) fn fake_move<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, x: f64, y: f64, pressed: bool) {
    let (button, buttons) = if pressed { (MouseButton::Left, MouseButton::Left.bit()) } else { (MouseButton::None, 0) };
    let input = MouseInput { action: MouseAction::Move, x, y, button, buttons, click_count: 0, modifiers: 0, force: None };
    let screen = screen_point(cx, window, (x, y));
    mouse_move(cx, window, &input, screen, true);
}

fn down<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, doc: Gc<'s, Node>, target: Gc<'s, Node>) {
    let input = ctx.input;
    let button = input.button.code();
    let scrollbar = crate::style::point_over_root_scrollbar(cx, doc, input.x, input.y);
    // Аккорд кнопок: при уже нажатой другой кнопке — `pointermove`.
    let chord = input.buttons & !input.button.bit() != 0;
    let ty = if chord { "pointermove" } else { "pointerdown" };
    let pointer_ok = fire(cx, ctx, pointer_spec(ty, button), target, None);
    if !chord {
        crate::top_layer::pointer_target(cx, doc, true, target, (input.x, input.y));
    }
    if !chord && !pointer_ok {
        set_prevent(cx, doc, true);
    }
    let mut mouse_ok = true;
    if !prevented(cx, doc)
        && let Some(under) = under_mouse(cx, doc)
    {
        mouse_ok = fire(cx, ctx, Spec { cut: true, ..mouse_spec("mousedown", button, input.click_count) }, under, None);
        // Обработчик по умолчанию `select` (Blink `HTMLSelectElement::DefaultEventHandler`):
        // обработанное нажатие — не `kNotCanceled`, `HandleMouseFocus` не идёт.
        let left = input.button == MouseButton::Left;
        if mouse_ok && left {
            crate::range_input::mouse_down(cx, under, (input.x, input.y));
            crate::date_edit::mouse_down(cx, under, (input.x, input.y));
        }
        if mouse_ok && crate::select_type::mouse_down(cx, under, left, input.modifiers) {
            mouse_ok = false;
        }
    }
    if !chord {
        crate::mouse_select::initialize(cx, doc);
    }
    if scrollbar {
        // Полоса прокрутки окна: фокус и выделение не меняются (mouse_event_manager.cc:535,
        // event_handler.cc:1008), отпускание даёт `mouseup` без `click` (:1301 `InvalidateClick`).
        doc.ensure_rare(cx).mouse_down.set(cx, None);
        mouse_ok = false;
    }
    // Blink `HandleMousePressEvent` → `MouseEventManager::HandleMouseFocus`, если нажатие не
    // отменено.
    if pointer_ok && mouse_ok {
        // `HandleMouseFocus` идёт от элемента под мышью: после снятия цели — от её предка.
        if let Some(under) = under_mouse(cx, doc) {
            let before = crate::mouse_select::before_focus(cx, doc, under);
            mouse_focus(cx, doc, under);
            if let Some(before) = before {
                crate::mouse_select::after_focus(cx, doc, under, before);
            }
        } else {
            focus_none(cx, doc);
        }
        // Blink `MouseEventManager::HandleMousePressEvent` → `SelectionController`.
        if !chord && connected(cx, target) {
            let (shift, alt) = (input.modifiers & MOD_SHIFT != 0, input.modifiers & MOD_ALT != 0);
            let left = input.button == MouseButton::Left;
            crate::mouse_select::press(cx, doc, target, input.x, input.y, left, input.click_count, shift, alt);
        }
    }
    // `WebFrameWidgetImpl::HandleMouseDown`: вне Windows меню — по нажатию правой.
    if input.button == MouseButton::Right && !ctx.windows {
        context_menu(cx, ctx, doc);
    }
}

fn up<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, ctx: &Ctx, doc: Gc<'s, Node>, target: Gc<'s, Node>) {
    let input = ctx.input;
    let button = input.button.code();
    let chord = input.buttons != 0;
    let ty = if chord { "pointermove" } else { "pointerup" };
    let path = if chord { Vec::new() } else { ancestor_chain(cx, Some(target)) };
    fire(cx, ctx, pointer_spec(ty, button), target, None);
    if !chord {
        crate::top_layer::pointer_target(cx, doc, false, target, (input.x, input.y));
    }
    let mut up_ok = true;
    // Blink `SendMousePointerEvent`, `mouse_target`: он же — цель отпускания для `click`.
    let under = under_mouse(cx, doc);
    if !prevented(cx, doc)
        && let Some(under) = under
    {
        up_ok = fire(cx, ctx, Spec { cut: true, ..mouse_spec("mouseup", button, input.click_count) }, under, None);
        if up_ok && input.button == MouseButton::Left {
            crate::range_input::mouse_up(cx, under);
            crate::select_type::mouse_up(cx, under);
        }
    }
    // Blink `captured_click_target`: `click` получает захвативший указатель, а не общий предок.
    let captured = crate::user_state::capture(cx, doc);
    let mut next = Some(target);
    if !chord {
        crate::user_state::set_pending_capture(cx, doc, None);
        set_prevent(cx, doc, false);
        next = if captured.is_some() {
            // Захват сейчас снимется — элемент под указателем ищется заново.
            let hit = mouse_hit(cx, window, &input);
            crate::user_state::hit_tested(cx, window, &input, hit);
            hit
        } else {
            remaining(cx, &path, next)
        };
    }
    if under.is_some() {
        // `lostpointercapture` — до `click`.
        process_capture(cx, ctx, doc);
    }
    // `MouseEventManager::DispatchMouseClickIfNeeded`.
    let down = doc.rare(cx).and_then(|r| r.mouse_down.get(cx));
    if input.click_count > 0
        && let Some(down) = down
        && connected(cx, down)
        && let Some(under) = under
        && let Some(click_target) = captured.or_else(|| common_ancestor(cx, down, under))
    {
        let ty = if input.button == MouseButton::Left { "click" } else { "auxclick" };
        let spec = Spec { kind: EventKind::Pointer, cut: true, ..mouse_spec(ty, button, input.click_count) };
        if ty == "click" {
            crate::top_layer::light_dismiss_for_click(cx, doc);
        }
        let ok = fire(cx, ctx, spec, click_target, None);
        // Blink `HTMLAnchorElementBase::DefaultEventHandler`: `auxclick` средней кнопкой по ссылке.
        if ok && input.button == MouseButton::Middle {
            crate::activation::aux_link_click(cx, click_target, button, input.modifiers);
        }
        // Blink `MouseEvent::DispatchEvent`: после `click` с `detail` 2 — `dblclick`.
        if ty == "click" && input.click_count == 2 {
            fire(cx, ctx, Spec { cut: true, ..mouse_spec("dblclick", button, 2) }, click_target, None);
        }
    }
    if !chord {
        // Blink `SendMousePointerEvent` после `pointerup`: границы — ещё раз.
        if under.is_some() {
            next = remaining(cx, &path, next);
        }
        position(cx, ctx, doc, next);
    }
    // Blink `EventHandler::HandleMouseReleaseEvent`: после `click` — `SelectionController`,
    // если `mouseup` не отменён.
    if !chord {
        let at = (up_ok && connected(cx, target)).then_some(target);
        crate::mouse_select::release(cx, doc, at, input.x, input.y, input.button == MouseButton::Right);
    }
    if ctx.windows && input.button == MouseButton::Right {
        context_menu(cx, ctx, doc);
    }
}

/// Blink `NonDeletedElementTarget`: `target` или, если его в документе нет, первый оставшийся в нём
/// элемент пути `path`.
fn remaining<'s>(cx: &mut Scope<'s, '_>, path: &[Root<Node>], target: Option<Gc<'s, Node>>) -> Option<Gc<'s, Node>> {
    if target.is_some_and(|t| connected(cx, t)) {
        return target;
    }
    let left = path.iter().find_map(|n| {
        let n = n.get(cx);
        (n.is_element() && connected(cx, n)).then_some(n)
    });
    left.or(target)
}

/// `click` у `select` после выбора в выпадающем списке (Blink `InternalPopupMenu::
/// SetValueAndClosePopup`, `ExternalPopupMenu::DidAcceptIndices` → `HandleTargetedMouseEvent`):
/// `WebMouseEvent` по умолчанию с точкой виджета — левым верхним углом рамки `select` в
/// координатах документа (`BoundingBox`): без кнопки, `detail` 0, экран (0, 0), без
/// модификаторов, `pointerId` 0 и пустой `pointerType`.
pub(crate) fn popup_click<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) {
    let Some(doc) = <Node as untra_bindings::NodeMethods<Dom>>::owner_document(select, cx) else { return };
    let Some(window) = window_of(cx, doc) else { return };
    let r = crate::style::element_layout(cx, select, |l, _, s, i| l.bounding_client_rect(s, i)).unwrap_or_default();
    let [x, y, _, _] = crate::geometry::rect_values(r);
    let (sx, sy) = crate::style::window_scroll(cx, window);
    let scroll = (f64::from(sx), f64::from(sy));
    let input = MouseInput {
        action: MouseAction::Up,
        x: x + scroll.0,
        y: y + scroll.1,
        button: MouseButton::None,
        buttons: 0,
        click_count: 0,
        modifiers: 0,
        force: None,
    };
    let windows = window.profile().is_some_and(|p| p.meta.os.family == untra_profile::types::OsFamily::Windows);
    let ctx = Ctx { input, screen: (0.0, 0.0), scroll, movement: (0, 0), touch: None, windows };
    let spec = Spec { kind: EventKind::Pointer, cut: true, no_pointer: true, ..mouse_spec("click", -1, 0) };
    fire(cx, &ctx, spec, select, None);
}

/// Blink `WebFrameWidgetImpl::MouseContextMenu` (web_frame_widget_impl.cc:1210) →
/// `EventHandler::SendContextMenuEvent`: кадр — под точкой от окна верхнего уровня (нажатие могло
/// захватить мышь другим), цель — элемент под точкой, перед событием — события границ;
/// `contextmenu` — `PointerEvent` с `detail` 0.
fn context_menu<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, doc: Gc<'s, Node>) {
    crate::mouse_select::release_press(cx, doc);
    let Some(window) = window_of(cx, doc) else { return };
    let top = submission::top(cx, window);
    let at = frame_geometry::to_root(cx, window, (ctx.input.x, ctx.input.y));
    let ((w, (x, y), target), _) = descend(cx, top, at, at);
    if !Gc::ptr_eq(w, window) {
        let ctx = context(cx, w, &MouseInput { x, y, ..ctx.input }, ctx.screen, (0, 0));
        let doc = w.document(cx);
        menu_event(cx, &ctx, doc, target);
        return;
    }
    menu_event(cx, ctx, doc, target);
}

pub(crate) fn menu_event<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, doc: Gc<'s, Node>, target: Option<Gc<'s, Node>>) {
    // Blink `EffectiveMouseEventTargetElement`: при захвате — захвативший указатель.
    let target = crate::user_state::pending_capture(cx, doc).or(target);
    update_hover(cx, ctx, doc, target);
    if let Some(t) = target {
        let spec = Spec { kind: EventKind::Pointer, ..mouse_spec("contextmenu", ctx.input.button.code(), 0) };
        fire(cx, ctx, spec, t, None);
    }
}

pub(crate) fn pointer_spec(ty: &str, button: i16) -> Spec<'_> {
    Spec { ty, kind: EventKind::Pointer, button, detail: 0, factory: true, cut: false, no_pointer: false }
}

pub(crate) fn mouse_spec(ty: &str, button: i16, detail: i32) -> Spec<'_> {
    Spec { ty, kind: EventKind::Mouse, button, detail, factory: false, cut: false, no_pointer: false }
}

/// Узел подключён к документу, в том числе в тени (Blink `Node::isConnected`).
pub(crate) fn connected<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    crate::shadow::is_connected(cx, n)
}

fn prevented<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    doc.rare(cx).is_some_and(|r| r.pointer.get(cx).prevent_mouse)
}

pub(crate) fn set_prevent<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, on: bool) {
    let rare = doc.ensure_rare(cx);
    let mut st = rare.pointer.get(cx);
    st.prevent_mouse = on;
    rare.pointer.set(cx, st);
}

/// Верхний элемент под точкой окна (`elementFromPoint`): в окне без элемента — корень, вне
/// окна — нет.
pub(crate) fn hit<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, x: f64, y: f64) -> Option<Gc<'s, Node>> {
    let hits = crate::style::elements_at_point(cx, doc, x, y)?;
    top_hit(cx, doc, &hits)
}

fn top_hit<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, hits: &[u32]) -> Option<Gc<'s, Node>> {
    match hits.first() {
        Some(&i) => crate::style::style_element(cx, doc, i),
        None => crate::document::document_element(cx, doc),
    }
}

/// [`hit`] события мыши `input` в окне кадра; точка — без округления до пикселя. Вне окна кадра при нажатой кнопке — корневой элемент
/// (Blink `PaintLayer::HitTest`, paint_layer.cc:1061-1088: `Active`/`Release` — попадание в
/// `LayoutView`): протяжка и отпускание за краем кадра идут его документу. Над полосой прокрутки
/// окна — корневой элемент (снято в Chrome 157).
fn mouse_hit<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, input: &MouseInput) -> Option<Gc<'s, Node>> {
    let doc = window.document(cx);
    let hits = crate::style::elements_at_mouse(cx, doc, input.x, input.y);
    let target = hits.and_then(|h| top_hit(cx, doc, &h));
    let active = input.action != MouseAction::Move || crate::user_state::pressed(window);
    if target.is_some() {
        return target;
    }
    let captured = active && window.parent_window(cx).is_some();
    if !captured && !crate::style::point_over_root_scrollbar(cx, doc, input.x, input.y) {
        return None;
    }
    crate::document::document_element(cx, doc)
}

/// Число узлов плоского дерева от узла до корня включительно.
fn chain_len<'s>(cx: &mut Scope<'s, '_>, n: Option<Gc<'s, Node>>) -> usize {
    let mut len = 0;
    let mut cur = n;
    while let Some(c) = cur {
        len += 1;
        cur = crate::flat_tree::parent(cx, c);
    }
    len
}

/// `n`-й предок в плоском дереве (`0` — сам узел).
fn ancestor<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, n: usize) -> Gc<'s, Node> {
    let mut cur = node;
    for _ in 0..n {
        cur = crate::flat_tree::parent(cx, cur).expect("предок в пределах цепочки");
    }
    cur
}

/// Число общих предков цепочек `a` и `b` (с корня).
fn common_len<'s>(cx: &mut Scope<'s, '_>, a: Option<Gc<'s, Node>>, b: Option<Gc<'s, Node>>) -> usize {
    let (Some(a), Some(b)) = (a, b) else { return 0 };
    let (la, lb) = (chain_len(cx, Some(a)), chain_len(cx, Some(b)));
    let mut common = 0;
    while common < la.min(lb) {
        let x = ancestor(cx, a, la - 1 - common);
        let y = ancestor(cx, b, lb - 1 - common);
        if !Gc::ptr_eq(x, y) {
            break;
        }
        common += 1;
    }
    common
}

/// Blink `Node::CommonAncestor` с `ParentForClickEvent` (цель `click`): ближайший общий предок в
/// плоском дереве — у корня тени это хозяин, у узла в слоте — слот; `None` — разные деревья.
pub(crate) fn common_ancestor<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Node>, b: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let common = common_len(cx, Some(a), Some(b));
    if common == 0 {
        return None;
    }
    let la = chain_len(cx, Some(a));
    Some(ancestor(cx, a, la - common))
}

/// Blink `MouseEventManager::GetElementUnderMouse`: цель событий мыши; после снятия элемента
/// обработчиком — его оставшийся предок.
fn under_mouse<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    doc.rare(cx)?.hovered.get(cx)
}

/// Перед снятием `n` из документа `doc` (с `children_only` — только детей `n`): место снятого
/// элемента под указателем и под мышью занимает оставшийся предок или хозяин тени с отметкой о
/// снятии, нажатый узел забывается — `click` не будет, даже если узел вернут (Blink
/// `PointerEventManager::HandleRemoveSubtree`, pointer_event_manager.cc:352, и
/// `MouseEventManager::HandleRemoveSubtree`, mouse_event_manager.cc:495).
pub(crate) fn subtree_removed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, n: Gc<'s, Node>, children_only: bool) {
    let Some(rare) = doc.rare(cx) else { return };
    let inside = |cx: &mut Scope<'s, '_>, e: Option<Gc<'s, Node>>| e.is_some_and(|e| crate::shadow::host_including_ancestor(cx, n, e));
    let down = rare.mouse_down.get(cx);
    let mouse = rare.hovered.get(cx);
    let split = crate::user_state::pointer_under(cx, doc);
    let down_gone = inside(cx, down);
    let mouse_gone = inside(cx, mouse);
    let pointer_gone = split.map_or(mouse_gone, |under| inside(cx, under));
    let capture = crate::user_state::pending_capture(cx, doc);
    let capture_gone = inside(cx, capture);
    if !(down_gone || mouse_gone || pointer_gone || capture_gone) || !connected(cx, n) {
        return;
    }
    let itself = |e| children_only && same(e, Some(n));
    if down_gone && !itself(down) {
        rare.mouse_down.set(cx, None);
    }
    // Blink `PointerEventManager::ElementRemoved`: стирается только ожидающий захват,
    // `lostpointercapture` придёт со следующим событием мыши.
    if capture_gone && !itself(capture) {
        crate::user_state::set_pending_capture(cx, doc, None);
    }
    let left = if children_only { Some(n) } else { n.parent(cx) };
    let left = left.and_then(|p| if p.is_element() { Some(p) } else { crate::shadow::host_of(cx, p) });
    let mut state = rare.pointer.get(cx);
    if pointer_gone {
        // У указателя, в отличие от мыши, отметку даёт и снятие детей самого элемента (так в Blink).
        state.pointer_removed = true;
        if split.is_some() {
            crate::user_state::set_pointer_under(cx, doc, left);
        }
    }
    if mouse_gone && !itself(mouse) {
        state.mouse_removed = true;
        rare.hovered.set(cx, left);
    }
    rare.pointer.set(cx, state);
}

/// Отметка о снятии элемента под указателем (`pointer`) или под мышью; новый элемент её сбрасывает.
fn take_removed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, pointer: bool) -> bool {
    let rare = doc.ensure_rare(cx);
    let mut state = rare.pointer.get(cx);
    let flag = if pointer { &mut state.pointer_removed } else { &mut state.mouse_removed };
    let removed = std::mem::take(flag);
    if removed {
        rare.pointer.set(cx, state);
    }
    removed
}

/// Blink `ProcessCaptureAndPositionOfPointerEvent`: ожидающий захват вступает в силу, под указателем и
/// под мышью — захвативший элемент или `target`; возврат — он же, получатель события.
fn position<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, doc: Gc<'s, Node>, target: Option<Gc<'s, Node>>) -> Option<Gc<'s, Node>> {
    process_capture(cx, ctx, doc);
    let target = crate::user_state::capture(cx, doc).or(target);
    update_hover(cx, ctx, doc, target);
    target
}

/// Blink `ProcessPendingPointerCapture`: `lostpointercapture` прежнему захватившему,
/// `gotpointercapture` новому.
fn process_capture<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, doc: Gc<'s, Node>) {
    let old = crate::user_state::capture(cx, doc);
    let pending = crate::user_state::pending_capture(cx, doc);
    if same(old, pending) {
        return;
    }
    if let Some(old) = old {
        crate::user_state::set_capture(cx, doc, None);
        lost_capture(cx, ctx, old);
    }
    let Some(pending) = pending.filter(|&n| connected(cx, n)) else { return };
    set_under_pointer(cx, ctx, doc, Some(pending));
    fire(cx, ctx, pointer_spec("gotpointercapture", capture_button(ctx)), pending, None);
    if connected(cx, pending) {
        crate::user_state::set_capture(cx, doc, Some(pending));
    } else {
        lost_capture(cx, ctx, pending);
    }
}

/// `lostpointercapture` элементу `n`; снятому из документа — его документу.
fn lost_capture<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, n: Gc<'s, Node>) {
    let to = if connected(cx, n) { Some(n) } else { crate::node::doc_of(cx, n) };
    if let Some(to) = to
        && fire(cx, ctx, pointer_spec("lostpointercapture", capture_button(ctx)), to, None)
    {
        crate::range_input::lost_capture(cx, to);
    }
}

/// `button` событий захвата — как у события указателя, при котором они идут
/// (`CreatePointerCaptureEvent`): у движения −1.
fn capture_button(ctx: &Ctx) -> i16 {
    if ctx.input.action == MouseAction::Move { -1 } else { ctx.input.button.code() }
}

/// Смена элемента под указателем (`SetElementUnderPointer`, затем `SetElementUnderMouse`):
/// события границ указателя, затем мыши (Blink `BoundaryEventDispatcher::SendBoundaryEvents`).
fn update_hover<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, doc: Gc<'s, Node>, new: Option<Gc<'s, Node>>) {
    if !same(under_pointer(cx, doc), new) || !same(under_mouse(cx, doc), new) {
        crate::rendering::pseudo_state_changed(cx, doc);
    }
    set_under_pointer(cx, ctx, doc, new);
    if let Some(now) = crate::user_state::take_pointer_under(cx, doc)
        && !same(now, new)
    {
        crate::user_state::keep_pointer_under(cx, doc, now);
    }
    set_under_mouse(cx, ctx, doc, new);
}

/// Элемент под указателем мыши; после касания и на время событий границ он не тот, что под мышью
/// ([`mouse_under`]).
fn under_pointer<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    crate::user_state::pointer_under(cx, doc).unwrap_or_else(|| under_mouse(cx, doc))
}

/// Blink `PointerEventManager::SetElementUnderPointer`: события границ указателя; под мышью ещё
/// прежний элемент — обработчик может снять и его, и новый.
fn set_under_pointer<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, doc: Gc<'s, Node>, new: Option<Gc<'s, Node>>) {
    let old = under_pointer(cx, doc);
    let removed = take_removed(cx, doc, true);
    if same(old, new) && !removed {
        return;
    }
    crate::user_state::take_pointer_under(cx, doc);
    crate::user_state::keep_pointer_under(cx, doc, new);
    boundary_after(cx, ctx, (old, removed), new, ["pointerout", "pointerleave", "pointerover", "pointerenter"], true);
}

/// Blink `MouseEventManager::SetElementUnderMouse`: элемент под мышью и события границ мыши.
fn set_under_mouse<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, doc: Gc<'s, Node>, new: Option<Gc<'s, Node>>) {
    let rare = doc.ensure_rare(cx);
    let old = rare.hovered.get(cx);
    let removed = take_removed(cx, doc, false);
    if same(old, new) && !removed {
        return;
    }
    rare.hovered.set(cx, new);
    // Узел, ушедший в другой документ, событий не получает.
    let old = old.filter(|&o| same(crate::node::doc_of(cx, o), Some(doc)));
    boundary_after(cx, ctx, (old, removed), new, ["mouseout", "mouseleave", "mouseover", "mouseenter"], false);
}

/// Совместимое событие мыши касания (Blink `MouseEventManager::SetElementUnderMouse` без
/// `SetElementUnderPointer`): события границ только мыши; элемент под указателем мыши остаётся
/// прежним до её настоящего движения.
pub(crate) fn mouse_under<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, doc: Gc<'s, Node>, new: Option<Gc<'s, Node>>) {
    let under = under_mouse(cx, doc);
    crate::user_state::keep_pointer_under(cx, doc, under);
    set_under_mouse(cx, ctx, doc, new);
}

/// `pointerId` мыши (Blink `PointerEventFactory::kMouseId`): указатель активен всегда.
const MOUSE_ID: i32 = 1;

/// Где хранится захват указателя.
enum Tracker<'s> {
    /// У документа — мышь.
    Mouse(Gc<'s, Node>),
    /// У точки касания окна верхнего уровня.
    Touch(Gc<'s, crate::touch::Contact>),
}

/// Указатель `id` для документа `doc` (Blink `EventHandler::IsPointerEventActive` и
/// `DetermineActivePointerTrackerFrame`). Касания отслеживает окно верхнего уровня: ему активно любое,
/// кадру — только то, под которым элемент этого кадра. Активен, но элемент под ним чужой — `None`,
/// захвата не будет.
fn tracker<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, id: i32) -> Result<Option<Tracker<'s>>, untra_js::Error> {
    if id == MOUSE_ID {
        return Ok(under_pointer(cx, doc).map(|_| Tracker::Mouse(doc)));
    }
    if let Some(window) = window_of(cx, doc) {
        let top = submission::top(cx, window);
        if let Some(c) = crate::touch::contact(cx, top, id) {
            let under = c.under(cx).and_then(|u| crate::node::doc_of(cx, u));
            if same(under, Some(doc)) {
                return Ok(Some(Tracker::Touch(c)));
            }
            if Gc::ptr_eq(window, top) {
                return Ok(None);
            }
        }
    }
    Err(crate::node::dom_err("NotFoundError", "No active pointer with the given id is found."))
}

/// Документ элемента, если он в окне.
fn framed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    crate::node::doc_of(cx, el).filter(|&d| window_of(cx, d).is_some())
}

/// Pointer Events `setPointerCapture` (Blink `Element::setPointerCapture`, `PointerEventManager::
/// SetPointerCapture`): без нажатой кнопки — ничего. Замка указателя (`requestPointerLock`) нет.
pub(crate) fn set_pointer_capture<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, id: i32) -> Result<(), untra_js::Error> {
    let Some(doc) = framed(cx, el) else { return Ok(()) };
    let tracker = tracker(cx, doc, id)?;
    if !connected(cx, el) {
        return Err(crate::node::dom_err("InvalidStateError", "InvalidStateError"));
    }
    match tracker {
        Some(Tracker::Mouse(doc)) if doc.rare(cx).is_some_and(|r| r.pointer.get(cx).active_buttons) => {
            crate::user_state::set_pending_capture(cx, doc, Some(el));
        }
        Some(Tracker::Touch(c)) => c.set_pending(cx, Some(el)),
        _ => {}
    }
    Ok(())
}

/// Pointer Events `releasePointerCapture` (Blink `PointerEventManager::ReleasePointerCapture`):
/// снимает только тот, кто получил бы следующее событие.
pub(crate) fn release_pointer_capture<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, id: i32) -> Result<(), untra_js::Error> {
    let Some(doc) = framed(cx, el) else { return Ok(()) };
    let Some(tracker) = tracker(cx, doc, id)? else { return Ok(()) };
    if same(pending(cx, &tracker), Some(el)) {
        match tracker {
            Tracker::Mouse(doc) => crate::user_state::set_pending_capture(cx, doc, None),
            Tracker::Touch(c) => c.set_pending(cx, None),
        }
    }
    Ok(())
}

/// Pointer Events `hasPointerCapture`: ожидающий захват — у этого элемента.
pub(crate) fn has_pointer_capture<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, id: i32) -> bool {
    let Some(doc) = framed(cx, el) else { return false };
    match tracker(cx, doc, id) {
        Ok(Some(t)) => same(pending(cx, &t), Some(el)),
        _ => false,
    }
}

fn pending<'s>(cx: &mut Scope<'s, '_>, tracker: &Tracker<'s>) -> Option<Gc<'s, Node>> {
    match tracker {
        Tracker::Mouse(doc) => crate::user_state::pending_capture(cx, *doc),
        Tracker::Touch(c) => c.pending(cx),
    }
}

/// Один и тот же узел или оба отсутствуют.
pub(crate) fn same<'s>(a: Option<Gc<'s, Node>>, b: Option<Gc<'s, Node>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Gc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

pub(crate) fn boundary<'s>(
    cx: &mut Scope<'s, '_>,
    ctx: &Ctx,
    old: Option<Gc<'s, Node>>,
    new: Option<Gc<'s, Node>>,
    types: [&str; 4],
    pointer: bool,
) {
    boundary_after(cx, ctx, (old, false), new, types, pointer);
}

/// Blink `SendBoundaryEvents(exited, original_exited_target_removed, entered)`: с `removed` прежний
/// элемент снят, `old` — его оставшийся предок. Ему `out` не шлётся, а `over` получает и он сам, если
/// указатель теперь над ним.
fn boundary_after<'s>(
    cx: &mut Scope<'s, '_>,
    ctx: &Ctx,
    (old, removed): (Option<Gc<'s, Node>>, bool),
    new: Option<Gc<'s, Node>>,
    [out, leave, over, enter]: [&str; 4],
    pointer: bool,
) {
    let spec = |ty| {
        // Blink `CreatePointerEventFrom`: у касания `button` исходного события.
        let button = if pointer && ctx.touch.is_none() { -1 } else { ctx.input.button.code() };
        if pointer { pointer_spec(ty, button) } else { mouse_spec(ty, button, 0) }
    };
    // Blink `SendBoundaryEventsSameOrigin`: `out`, затем цепочки предков и их общая часть.
    // `out` — только узлу в документе (`IsInDocument`): обработчики событий границ указателя могли
    // его снять до событий мыши.
    if let Some(o) = old.filter(|&o| !removed && connected(cx, o)) {
        fire(cx, ctx, spec(out), o, new);
    }
    // Blink `BuildAncestorChainsAndFindCommonAncestors` (после `out`): цепочки предков (от узла
    // до корня, документ включён) — снимок до рассылки `leave`/`enter`; события идут по нему, даже
    // если обработчик снял или переставил узлы. Узел вне документа цепочки не даёт (`IsInDocument`).
    let exited = ancestor_chain(cx, old);
    let entered = ancestor_chain(cx, new);
    let (mut exited_common, mut entered_common) = (exited.len(), entered.len());
    while exited_common > 0
        && entered_common > 0
        && Gc::ptr_eq(exited[exited_common - 1].get(cx), entered[entered_common - 1].get(cx))
    {
        exited_common -= 1;
        entered_common -= 1;
    }
    // `leave` — от ушедшего вверх до общего предка (не включая); узлу — только если у него есть
    // слушатель этого типа или у кого-то из цепочки (окно не входит) есть перехватывающий (Blink:
    // иначе событие не создаётся и окну не видно).
    let any_capture = exited.iter().any(|a| events::node_has_listener(cx, a.get(cx), leave, true));
    for a in &exited[..exited_common] {
        let a = a.get(cx);
        if any_capture || events::node_has_listener(cx, a, leave, false) {
            fire(cx, ctx, spec(leave), a, new);
        }
    }
    if let Some(nw) = new
        && connected(cx, nw)
    {
        fire(cx, ctx, spec(over), nw, old);
    }
    // `enter` — от общего предка (не включая) вниз; перехватывающие ищутся после `leave` (их
    // обработчики могли добавить такой слушатель).
    let any_capture = entered.iter().any(|a| events::node_has_listener(cx, a.get(cx), enter, true));
    for a in entered[..entered_common].iter().rev() {
        let a = a.get(cx);
        if any_capture || events::node_has_listener(cx, a, enter, false) {
            fire(cx, ctx, spec(enter), a, old);
        }
    }
}

/// Blink `BuildAncestorChain`: узел и его предки по плоскому дереву (`FlatTreeTraversal::Parent`);
/// узел вне документа — пусто. Корни держат узлы снимка, пока обработчики меняют дерево.
fn ancestor_chain<'s>(cx: &mut Scope<'s, '_>, n: Option<Gc<'s, Node>>) -> Vec<Root<Node>> {
    let mut chain = Vec::new();
    let mut cur = n.filter(|&n| connected(cx, n));
    while let Some(c) = cur {
        chain.push(Root::new(c));
        cur = crate::flat_tree::parent(cx, c);
    }
    chain
}

/// Blink `MouseEventManager::HandleMouseFocus`: фокус — первому от цели вверх по плоскому дереву
/// фокусируемому элементу или области фокуса хозяина с `delegatesFocus`; такого нет — фокус
/// снимается.
pub(crate) fn mouse_focus<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, target: Gc<'s, Node>) {
    let mut cur = Some(target);
    while let Some(n) = cur {
        if n.is_element() && crate::focus::focusable(cx, n) {
            crate::focus::focus(cx, n);
            return;
        }
        if n.is_element() && crate::shadow::delegates_focus(cx, n) {
            if let Some(t) = crate::focus::focusable_area(cx, n) {
                crate::focus::focus(cx, t);
                return;
            }
            break;
        }
        cur = crate::flat_tree::parent(cx, n);
    }
    focus_none(cx, doc);
}

/// `SetFocusedElement(nullptr, frame_)`: фокус страницы — у кадра и без элемента.
fn focus_none<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    crate::focus::enter_document(cx, doc);
    crate::focus::clear_focused(cx, doc);
}

/// Создаёт и рассылает доверенное событие; возврат — не отменено.
pub(crate) fn fire<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, spec: Spec<'_>, target: Gc<'s, Node>, related: Option<Gc<'s, Node>>) -> bool {
    let enter_leave = matches!(spec.ty, "mouseenter" | "mouseleave" | "pointerenter" | "pointerleave");
    // Blink `PointerEventFactory::SetEventSpecificFields`.
    let fixed = enter_leave || matches!(spec.ty, "pointercancel" | "gotpointercapture" | "lostpointercapture");
    let init = EventInit { bubbles: !enter_leave, cancelable: !fixed, composed: !enter_leave };
    let e = Event::new(cx, spec.kind, spec.ty.to_string(), &init, true);
    let input = ctx.input;
    let movement = if matches!(spec.ty, "mousemove" | "pointermove") { ctx.movement } else { (0, 0) };
    let (cx_, cy_) = (input.x, input.y);
    let offset = match crate::style::padding_origin(cx, target) {
        Some((ox, oy)) => (cx_ - ox, cy_ - oy),
        // Blink: без бокса смещение — точка страницы.
        None => (cx_ + ctx.scroll.0, cy_ + ctx.scroll.1),
    };
    let pointer = if spec.kind != EventKind::Pointer {
        PointerData::default()
    } else if let Some(t) = ctx.touch {
        t.pointer(spec.factory, input.buttons)
    } else if spec.factory {
        PointerData {
            pointer_id: 1,
            width: 1.0,
            height: 1.0,
            pressure: if input.buttons == 0 { 0.0 } else { input.force.unwrap_or(0.5) },
            altitude_angle: std::f64::consts::FRAC_PI_2,
            pointer_type: "mouse".into(),
            is_primary: true,
            persistent_device_id: 1,
            ..PointerData::default()
        }
    } else {
        // `click`/`auxclick`/`contextmenu` (`MouseEventManager::DispatchMouseEvent`): только
        // `pointerId` и `pointerType`.
        PointerData {
            pointer_id: if spec.no_pointer { 0 } else { 1 },
            width: 1.0,
            height: 1.0,
            altitude_angle: std::f64::consts::FRAC_PI_2,
            pointer_type: if spec.no_pointer { String::new() } else { "mouse".into() },
            ..PointerData::default()
        }
    };
    e.set_ui(
        cx,
        UiData {
            detail: spec.detail,
            mods: input.modifiers,
            screen_x: ctx.screen.0,
            screen_y: ctx.screen.1,
            client_x: input.x,
            client_y: input.y,
            scroll_x: ctx.scroll.0,
            scroll_y: ctx.scroll.1,
            offset: Some(offset),
            button: spec.button,
            buttons: input.buttons,
            movement_x: movement.0,
            movement_y: movement.1,
            pointer,
            ..UiData::default()
        },
    );
    let view = Node::owner_document(target, cx).and_then(|d| window_of(cx, d));
    e.set_view(cx, view);
    e.set_related(cx, related.map(Into::into));
    if spec.cut {
        e.cut_at_disabled_control(cx);
    }
    events::dispatch(cx, Target::Node(target), e, None)
}

#[cfg(test)]
mod tests {
    use super::scrollable_axis_delta;

    /// Наклонная прокрутка: ось без `UserInputScrollable` не прокручивается, другая — да.
    #[test]
    fn diagonal_wheel_per_axis() {
        assert_eq!(scrollable_axis_delta((30.0, 40.0), true, true), (30.0, 40.0));
        assert_eq!(scrollable_axis_delta((30.0, 40.0), false, true), (0.0, 40.0));
        assert_eq!(scrollable_axis_delta((30.0, 40.0), true, false), (30.0, 0.0));
        assert_eq!(scrollable_axis_delta((30.0, 40.0), false, false), (0.0, 0.0));
    }
}
